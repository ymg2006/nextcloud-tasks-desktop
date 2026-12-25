//! Background synchronization primitives and guarded task creation dispatch.
use chrono::{DateTime, Utc};
use serde::Deserialize;
use tasks_auth::ServerUrl;
use tasks_caldav::{CalDav, WriteError};
use tasks_core::{RemoteResource, Store};
use thiserror::Error;
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Storage(#[from] tasks_core::Error),
    #[error(transparent)]
    Authentication(#[from] tasks_auth::Error),
    #[error(transparent)]
    CalDav(#[from] tasks_caldav::Error),
    #[error("account not found")]
    AccountNotFound,
    #[error("invalid or unsupported creation snapshot")]
    InvalidCreation,
    #[error(transparent)]
    Icalendar(#[from] tasks_ical::Error),
    #[error("server did not confirm permission to create in this list")]
    NoCreatePermission,
    #[error("server did not confirm permission to edit in this list")]
    NoWritePermission,
    #[error("server did not confirm permission to delete from this list")]
    NoDeletePermission,
    #[error("the server list changed or disappeared; inspect it again before confirming")]
    ObservationChanged,
    #[error(
        "the parent task is missing or changed identity; refresh and review it before syncing the subtask"
    )]
    ParentUnavailable,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CreationOutcome {
    Confirmed,
    Conflict,
    Rejected(u16),
    /// A response was lost, lacked a strong ETag, or otherwise needs inspection.
    NeedsReconciliation,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReconciliationOutcome {
    Confirmed,
    RemoteDiffers,
    Missing,
}

/// Send an explicitly requested server alarm against the exact cached version.
/// No automatic retry is performed after an uncertain response.
pub struct ServerReminderRequest<'a> {
    pub account_id: &'a str,
    pub list_id: &'a str,
    pub resource_url: &'a str,
    pub expected_etag: &'a str,
    pub expected_uid: &'a str,
    pub at: Option<DateTime<Utc>>,
    pub allow_http: bool,
}

/// Persist an explicit reminder or clear request for later review and sending.
pub fn queue_server_reminder(
    store: &mut Store,
    request: ServerReminderRequest<'_>,
) -> Result<String, Error> {
    let cached = store
        .observed_remote_resources(request.list_id)?
        .into_iter()
        .find(|r| r.url == request.resource_url && r.etag == request.expected_etag)
        .ok_or(Error::ObservationChanged)?;
    let tasks = tasks_ical::parse_resource(&cached.icalendar)?;
    if tasks.len() != 1
        || tasks[0].uid != request.expected_uid
        || tasks[0].recurrence_id.is_some()
        || tasks[0].recurrence_rule.is_some()
        || tasks[0].has_recurrence_dates
    {
        return Err(Error::ObservationChanged);
    }
    tasks_ical::replace_server_reminder(&cached.icalendar, request.at)?;
    Ok(
        store.queue_server_reminder(tasks_core::ServerReminderInput {
            account_id: request.account_id,
            list_id: request.list_id,
            remote_url: request.resource_url,
            expected_etag: request.expected_etag,
            uid: request.expected_uid,
            fire_at: request.at.map(|at| at.timestamp()),
        })?,
    )
}

/// Send pending work once, or inspect an unknown outcome without sending.
pub fn process_server_reminder(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    id: &str,
    allow_http: bool,
    password: String,
) -> Result<CreationOutcome, Error> {
    let draft = store
        .server_reminder_drafts(list_id)?
        .into_iter()
        .find(|d| d.id == id && d.account_id == account_id)
        .ok_or(Error::ObservationChanged)?;
    if !matches!(draft.state.as_str(), "pending" | "prepared" | "unknown") {
        return Err(tasks_core::Error::InvalidUploadState.into());
    }
    let mut password = Zeroizing::new(password);
    let account = store
        .accounts()?
        .into_iter()
        .find(|a| a.id == account_id)
        .ok_or(Error::AccountNotFound)?;
    let collection = store.remote_list_url(account_id, list_id)?;
    let server = ServerUrl::parse(&account.server_url, allow_http)?;
    let client = CalDav::new(&server, &account.username, std::mem::take(&mut *password))?;
    if draft.state != "unknown"
        && !client
            .discover()?
            .into_iter()
            .any(|list| list.url == collection && list.writable == Some(true))
    {
        return Err(Error::NoWritePermission);
    }
    let current = client.read_resource(&collection, &draft.remote_url)?;
    if draft.state == "unknown" {
        let attempt = store.upload_attempt(account_id, id)?;
        if current
            .as_ref()
            .is_some_and(|remote| remote.icalendar == attempt.body)
        {
            let remote = current.as_ref().ok_or(Error::ObservationChanged)?;
            store.finish_server_reminder(
                account_id,
                id,
                "unknown",
                &remote.etag,
                Some(&remote.icalendar),
            )?;
            return Ok(CreationOutcome::Confirmed);
        }
        store.review_server_reminder(
            account_id,
            id,
            "unknown",
            current.as_ref().map(|r| r.etag.as_str()),
            current.as_ref().map(|r| r.icalendar.as_slice()),
        )?;
        return Ok(CreationOutcome::Conflict);
    }
    if !current
        .as_ref()
        .is_some_and(|remote| remote.etag == draft.base_etag && remote.icalendar == draft.base_body)
    {
        store.review_server_reminder(
            account_id,
            id,
            &draft.state,
            current.as_ref().map(|r| r.etag.as_str()),
            current.as_ref().map(|r| r.icalendar.as_slice()),
        )?;
        return Ok(CreationOutcome::Conflict);
    }
    if draft.state == "pending" {
        let at = draft
            .fire_at
            .map(|v| DateTime::from_timestamp(v, 0).ok_or(Error::InvalidCreation))
            .transpose()?;
        let body = tasks_ical::replace_server_reminder(&draft.base_body, at)?;
        store.prepare_server_reminder(account_id, id, &body)?;
    }
    let attempt = store.upload_attempt(account_id, id)?;
    store.begin_upload(account_id, id)?;
    match client.update_resource(
        &collection,
        &draft.remote_url,
        &draft.base_etag,
        &attempt.body,
    ) {
        Ok(receipt) if receipt.etag.is_some() => {
            if let Err(error) = store.finish_server_reminder(
                account_id,
                id,
                "in_flight",
                receipt.etag.as_deref().ok_or(Error::ObservationChanged)?,
                None,
            ) {
                let _ = store.mark_upload_unknown(account_id, id);
                return Err(error.into());
            }
            Ok(CreationOutcome::Confirmed)
        }
        result => {
            store.mark_upload_unknown(account_id, id)?;
            Ok(match result {
                Err(WriteError::Conflict) => CreationOutcome::Conflict,
                Err(WriteError::Http(code)) => CreationOutcome::Rejected(code),
                _ => CreationOutcome::NeedsReconciliation,
            })
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct CreationBatch {
    pub confirmed: usize,
    pub unresolved: usize,
    pub skipped: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SummaryOutcome {
    Confirmed,
    Conflict,
    Missing,
    NeedsVerification,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListCreationSnapshot {
    id: String,
    title: String,
}

/// Send a queued list creation once. Uncertain outcomes are never resent.
pub fn sync_list_creation(
    store: &mut Store,
    account_id: &str,
    operation_id: &str,
    allow_http: bool,
    password: String,
) -> Result<CreationOutcome, Error> {
    let mut password = Zeroizing::new(password);
    let account = store
        .accounts()?
        .into_iter()
        .find(|account| account.id == account_id)
        .ok_or(Error::AccountNotFound)?;
    let mutation = store
        .pending_mutations(account_id)?
        .into_iter()
        .find(|item| item.id == operation_id && item.kind == "create_list")
        .ok_or(Error::InvalidCreation)?;
    if mutation.state == "unknown" {
        return Ok(CreationOutcome::NeedsReconciliation);
    }
    if !matches!(mutation.state.as_str(), "pending" | "prepared") {
        return Err(tasks_core::Error::InvalidUploadState.into());
    }
    let snapshot: ListCreationSnapshot =
        serde_json::from_str(mutation.payload.as_deref().ok_or(Error::InvalidCreation)?)
            .map_err(|_| Error::InvalidCreation)?;
    let id = Uuid::parse_str(&snapshot.id).map_err(|_| Error::InvalidCreation)?;
    if id.to_string() != snapshot.id || snapshot.id != mutation.entity_id {
        return Err(Error::InvalidCreation);
    }
    let server = ServerUrl::parse(&account.server_url, allow_http)?;
    let client = CalDav::new(&server, &account.username, std::mem::take(&mut *password))?;
    let home = client.calendar_home()?;
    let collection = Url::parse(&home)
        .map_err(|_| Error::InvalidCreation)?
        .join(&format!("{}/", snapshot.id))
        .map_err(|_| Error::InvalidCreation)?;
    let body = tasks_caldav::task_list_body(&snapshot.title).map_err(|_| Error::InvalidCreation)?;
    store.prepare_list_creation(account_id, operation_id, collection.as_str(), &body)?;
    store.begin_upload(account_id, operation_id)?;
    match client.create_task_list(&home, &snapshot.id, &snapshot.title) {
        Ok(url) if url == collection.as_str() => {
            if let Err(error) = store.acknowledge_list_creation(account_id, operation_id) {
                let _ = store.mark_upload_unknown(account_id, operation_id);
                return Err(error.into());
            }
            Ok(CreationOutcome::Confirmed)
        }
        Ok(_) => {
            store.mark_upload_unknown(account_id, operation_id)?;
            Ok(CreationOutcome::NeedsReconciliation)
        }
        Err(error) => {
            store.mark_upload_unknown(account_id, operation_id)?;
            Ok(match error {
                WriteError::Conflict => CreationOutcome::Conflict,
                WriteError::Http(code) => CreationOutcome::Rejected(code),
                _ => CreationOutcome::NeedsReconciliation,
            })
        }
    }
}

/// Inspect the exact attempted URL without treating a matching collection as
/// proof that this client created it.
pub fn inspect_unknown_list_creation(
    store: &Store,
    account_id: &str,
    operation_id: &str,
    allow_http: bool,
    password: String,
) -> Result<Option<tasks_caldav::TaskList>, Error> {
    let password = Zeroizing::new(password);
    let account = store
        .accounts()?
        .into_iter()
        .find(|a| a.id == account_id)
        .ok_or(Error::AccountNotFound)?;
    let operation = store
        .pending_mutations(account_id)?
        .into_iter()
        .find(|q| q.id == operation_id && q.kind == "create_list" && q.state == "unknown")
        .ok_or(Error::InvalidCreation)?;
    let attempt = store.upload_attempt(account_id, &operation.id)?;
    if attempt.state != "unknown" {
        return Err(Error::InvalidCreation);
    }
    let server = ServerUrl::parse(&account.server_url, allow_http)?;
    let client = CalDav::new(&server, &account.username, password.to_string())?;
    Ok(client
        .discover()?
        .into_iter()
        .find(|list| list.url == attempt.resource_url))
}

/// After an explicit user choice, re-read the server and require the complete
/// observed properties to remain unchanged before binding the local list.
pub fn confirm_unknown_list_creation(
    store: &mut Store,
    account_id: &str,
    operation_id: &str,
    allow_http: bool,
    password: String,
    expected: &tasks_caldav::TaskList,
) -> Result<(), Error> {
    let observed =
        inspect_unknown_list_creation(store, account_id, operation_id, allow_http, password)?;
    if observed.as_ref() != Some(expected) {
        return Err(Error::ObservationChanged);
    }
    store.confirm_observed_list_creation(account_id, operation_id, &expected.url)?;
    Ok(())
}

/// A retry is an explicit choice and is queued only after a fresh discovery
/// still does not show the attempted collection. The eventual MKCALENDAR is
/// conditional and must use the exact original URL and request body.
pub fn retry_missing_list_creation(
    store: &mut Store,
    account_id: &str,
    operation_id: &str,
    allow_http: bool,
    password: String,
) -> Result<String, Error> {
    if inspect_unknown_list_creation(store, account_id, operation_id, allow_http, password)?
        .is_some()
    {
        return Err(Error::ObservationChanged);
    }
    let attempt = store.upload_attempt(account_id, operation_id)?;
    Ok(store.retry_unknown_list_creation(account_id, operation_id, &attempt.resource_url)?)
}

pub fn sync_list_deletions(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    allow_http: bool,
    password: &str,
) -> Result<CreationBatch, Error> {
    store.remote_list_url(account_id, list_id)?;
    let mut batch = CreationBatch::default();
    for mutation in store.pending_mutations(account_id)? {
        if mutation.kind != "delete_remote_resource"
            || mutation.depends_on_entity.as_deref() != Some(list_id)
        {
            continue;
        }
        if !matches!(mutation.state.as_str(), "pending" | "prepared" | "unknown") {
            batch.skipped += 1;
            continue;
        }
        match sync_remote_deletion(
            store,
            account_id,
            &mutation.id,
            allow_http,
            password.to_owned(),
        )? {
            SummaryOutcome::Confirmed => batch.confirmed += 1,
            SummaryOutcome::Conflict
            | SummaryOutcome::Missing
            | SummaryOutcome::NeedsVerification => batch.unresolved += 1,
        }
    }
    Ok(batch)
}

/// A lost DELETE response is never retried blindly, including when a later GET is 404.
pub fn sync_remote_deletion(
    store: &mut Store,
    account_id: &str,
    operation_id: &str,
    allow_http: bool,
    password: String,
) -> Result<SummaryOutcome, Error> {
    let mut password = Zeroizing::new(password);
    let account = store
        .accounts()?
        .into_iter()
        .find(|account| account.id == account_id)
        .ok_or(Error::AccountNotFound)?;
    let mutation = store
        .pending_mutations(account_id)?
        .into_iter()
        .find(|mutation| mutation.id == operation_id && mutation.kind == "delete_remote_resource")
        .ok_or(Error::InvalidCreation)?;
    let list_id = mutation.depends_on_entity.ok_or(Error::InvalidCreation)?;
    let draft = store
        .remote_deletion_drafts(&list_id)?
        .into_iter()
        .find(|draft| draft.id == operation_id)
        .ok_or(Error::InvalidCreation)?;
    let collection = store.remote_list_url(account_id, &list_id)?;
    let server = ServerUrl::parse(&account.server_url, allow_http)?;
    let client = CalDav::new(&server, &account.username, std::mem::take(&mut *password))?;
    if mutation.state == "unknown" {
        let attempt = store.upload_attempt(account_id, operation_id)?;
        store.clear_deletion_observation(account_id, operation_id)?;
        return match client.read_resource(&collection, &attempt.resource_url)? {
            None => {
                store.record_deletion_observation(account_id, operation_id, true)?;
                Ok(SummaryOutcome::Missing)
            }
            Some(remote)
                if Some(remote.etag.as_str()) == attempt.if_match.as_deref()
                    && remote.icalendar == attempt.body =>
            {
                store.record_deletion_observation(account_id, operation_id, false)?;
                Ok(SummaryOutcome::NeedsVerification)
            }
            Some(remote) => {
                store.record_deletion_conflict(
                    account_id,
                    operation_id,
                    &RemoteResource {
                        url: remote.url,
                        etag: remote.etag,
                        icalendar: remote.icalendar,
                    },
                )?;
                Ok(SummaryOutcome::Conflict)
            }
        };
    }
    if !matches!(mutation.state.as_str(), "pending" | "prepared") {
        return Err(tasks_core::Error::InvalidUploadState.into());
    }
    let allowed = client
        .discover()?
        .into_iter()
        .any(|list| list.url == collection && list.can_delete == Some(true));
    if !allowed {
        return Err(Error::NoDeletePermission);
    }
    store.prepare_remote_deletion(account_id, operation_id)?;
    let attempt = store.upload_attempt(account_id, operation_id)?;
    let if_match = attempt.if_match.as_deref().ok_or(Error::InvalidCreation)?;
    let Some(remote) = client.read_resource(&collection, &draft.remote_url)? else {
        return Ok(SummaryOutcome::Missing);
    };
    if remote.etag != if_match || remote.icalendar != attempt.body {
        store.record_deletion_conflict(
            account_id,
            operation_id,
            &RemoteResource {
                url: remote.url,
                etag: remote.etag,
                icalendar: remote.icalendar,
            },
        )?;
        return Ok(SummaryOutcome::Conflict);
    }
    store.begin_upload(account_id, operation_id)?;
    match client.delete_resource(&collection, &attempt.resource_url, if_match) {
        Ok(()) => {
            if let Err(error) = store.acknowledge_remote_deletion(account_id, operation_id) {
                let _ = store.mark_upload_unknown(account_id, operation_id);
                return Err(error.into());
            }
            Ok(SummaryOutcome::Confirmed)
        }
        Err(_) => {
            store.mark_upload_unknown(account_id, operation_id)?;
            Ok(SummaryOutcome::NeedsVerification)
        }
    }
}

pub fn sync_list_completions(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    allow_http: bool,
    password: &str,
) -> Result<CreationBatch, Error> {
    store.remote_list_url(account_id, list_id)?;
    let mut batch = CreationBatch::default();
    for mutation in store.pending_mutations(account_id)? {
        if mutation.kind != "update_remote_completion"
            || mutation.depends_on_entity.as_deref() != Some(list_id)
        {
            continue;
        }
        if !matches!(mutation.state.as_str(), "pending" | "prepared" | "unknown") {
            batch.skipped += 1;
            continue;
        }
        match sync_completion_update(
            store,
            account_id,
            &mutation.id,
            allow_http,
            password.to_owned(),
        )? {
            SummaryOutcome::Confirmed => batch.confirmed += 1,
            SummaryOutcome::Conflict
            | SummaryOutcome::Missing
            | SummaryOutcome::NeedsVerification => batch.unresolved += 1,
        }
    }
    Ok(batch)
}

/// Dispatch a completion update with a fixed timestamp and a three-way merge.
pub fn sync_completion_update(
    store: &mut Store,
    account_id: &str,
    operation_id: &str,
    allow_http: bool,
    password: String,
) -> Result<SummaryOutcome, Error> {
    let mut password = Zeroizing::new(password);
    let account = store
        .accounts()?
        .into_iter()
        .find(|account| account.id == account_id)
        .ok_or(Error::AccountNotFound)?;
    let mutation = store
        .pending_mutations(account_id)?
        .into_iter()
        .find(|mutation| mutation.id == operation_id && mutation.kind == "update_remote_completion")
        .ok_or(Error::InvalidCreation)?;
    let list_id = mutation.depends_on_entity.ok_or(Error::InvalidCreation)?;
    let draft = store
        .remote_completion_drafts(&list_id)?
        .into_iter()
        .find(|draft| draft.id == operation_id)
        .ok_or(Error::InvalidCreation)?;
    let timestamp = draft
        .completed_at
        .as_deref()
        .map(|value| {
            chrono::NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%SZ")
                .map(|date| date.and_utc())
                .map_err(|_| Error::InvalidCreation)
        })
        .transpose()?;
    let collection = store.remote_list_url(account_id, &list_id)?;
    let server = ServerUrl::parse(&account.server_url, allow_http)?;
    let client = CalDav::new(&server, &account.username, std::mem::take(&mut *password))?;
    if mutation.state == "unknown" {
        let attempt = store.upload_attempt(account_id, operation_id)?;
        return match client.read_resource(&collection, &attempt.resource_url)? {
            None => Ok(SummaryOutcome::Missing),
            Some(remote) if remote.icalendar == attempt.body => {
                store.acknowledge_completion_update(
                    account_id,
                    operation_id,
                    &remote.etag,
                    Some(&remote.icalendar),
                )?;
                Ok(SummaryOutcome::Confirmed)
            }
            Some(remote) => {
                store.record_completion_conflict(
                    account_id,
                    operation_id,
                    draft.revision,
                    &attempt.body,
                    &RemoteResource {
                        url: remote.url,
                        etag: remote.etag,
                        icalendar: remote.icalendar,
                    },
                )?;
                Ok(SummaryOutcome::Conflict)
            }
        };
    }
    if !matches!(mutation.state.as_str(), "pending" | "prepared") {
        return Err(tasks_core::Error::InvalidUploadState.into());
    }
    let allowed = client
        .discover()?
        .into_iter()
        .any(|list| list.url == collection && list.writable == Some(true));
    if !allowed {
        return Err(Error::NoWritePermission);
    }
    if mutation.state == "pending" {
        let Some(remote) = client.read_resource(&collection, &draft.remote_url)? else {
            return Ok(SummaryOutcome::Missing);
        };
        match tasks_ical::merge_master_completion(
            &draft.base.icalendar,
            timestamp,
            &remote.icalendar,
        )? {
            tasks_ical::CompletionMerge::Conflict => {
                let local =
                    tasks_ical::replace_master_completion(&draft.base.icalendar, timestamp)?;
                store.record_completion_conflict(
                    account_id,
                    operation_id,
                    draft.revision,
                    &local,
                    &RemoteResource {
                        url: remote.url,
                        etag: remote.etag,
                        icalendar: remote.icalendar,
                    },
                )?;
                return Ok(SummaryOutcome::Conflict);
            }
            tasks_ical::CompletionMerge::KeepRemote(body) => {
                store.prepare_completion_update(
                    account_id,
                    operation_id,
                    draft.revision,
                    &remote.etag,
                    &body,
                )?;
                store.begin_upload(account_id, operation_id)?;
                store.acknowledge_completion_update(
                    account_id,
                    operation_id,
                    &remote.etag,
                    None,
                )?;
                return Ok(SummaryOutcome::Confirmed);
            }
            tasks_ical::CompletionMerge::Merged(body) => store.prepare_completion_update(
                account_id,
                operation_id,
                draft.revision,
                &remote.etag,
                &body,
            )?,
        }
    }
    let attempt = store.upload_attempt(account_id, operation_id)?;
    let if_match = attempt.if_match.as_deref().ok_or(Error::InvalidCreation)?;
    store.begin_upload(account_id, operation_id)?;
    match client.update_resource(&collection, &attempt.resource_url, if_match, &attempt.body) {
        Ok(receipt) if receipt.etag.is_some() => {
            let etag = receipt.etag.as_deref().ok_or(Error::InvalidCreation)?;
            if let Err(error) =
                store.acknowledge_completion_update(account_id, operation_id, etag, None)
            {
                let _ = store.mark_upload_unknown(account_id, operation_id);
                return Err(error.into());
            }
            Ok(SummaryOutcome::Confirmed)
        }
        _ => {
            store.mark_upload_unknown(account_id, operation_id)?;
            Ok(SummaryOutcome::NeedsVerification)
        }
    }
}

pub fn sync_list_summaries(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    allow_http: bool,
    password: &str,
) -> Result<CreationBatch, Error> {
    store.remote_list_url(account_id, list_id)?;
    let mutations = store.pending_mutations(account_id)?;
    let mut batch = CreationBatch::default();
    for mutation in mutations {
        if mutation.kind != "update_remote_summary"
            || mutation.depends_on_entity.as_deref() != Some(list_id)
        {
            continue;
        }
        if !matches!(mutation.state.as_str(), "pending" | "prepared" | "unknown") {
            batch.skipped += 1;
            continue;
        }
        match sync_summary_update(
            store,
            account_id,
            &mutation.id,
            allow_http,
            password.to_owned(),
        )? {
            SummaryOutcome::Confirmed => batch.confirmed += 1,
            SummaryOutcome::Conflict
            | SummaryOutcome::Missing
            | SummaryOutcome::NeedsVerification => batch.unresolved += 1,
        }
    }
    Ok(batch)
}

/// Merge a queued title against the current resource and conditionally write it.
/// Prepared requests are immutable, and unknown outcomes are only read back.
pub fn sync_summary_update(
    store: &mut Store,
    account_id: &str,
    operation_id: &str,
    allow_http: bool,
    password: String,
) -> Result<SummaryOutcome, Error> {
    let mut password = Zeroizing::new(password);
    let account = store
        .accounts()?
        .into_iter()
        .find(|account| account.id == account_id)
        .ok_or(Error::AccountNotFound)?;
    let mutation = store
        .pending_mutations(account_id)?
        .into_iter()
        .find(|mutation| mutation.id == operation_id && mutation.kind == "update_remote_summary")
        .ok_or(Error::InvalidCreation)?;
    let list_id = mutation.depends_on_entity.ok_or(Error::InvalidCreation)?;
    let draft = store
        .remote_summary_drafts(&list_id)?
        .into_iter()
        .find(|draft| draft.id == operation_id)
        .ok_or(Error::InvalidCreation)?;
    let collection = store.remote_list_url(account_id, &list_id)?;
    let server = ServerUrl::parse(&account.server_url, allow_http)?;
    let client = CalDav::new(&server, &account.username, std::mem::take(&mut *password))?;
    if mutation.state == "unknown" {
        let attempt = store.upload_attempt(account_id, operation_id)?;
        return match client.read_resource(&collection, &attempt.resource_url)? {
            None => Ok(SummaryOutcome::Missing),
            Some(remote) if remote.icalendar == attempt.body => {
                store.acknowledge_summary_update(
                    account_id,
                    operation_id,
                    &remote.etag,
                    Some(&remote.icalendar),
                )?;
                Ok(SummaryOutcome::Confirmed)
            }
            Some(remote) => {
                store.record_summary_conflict(
                    account_id,
                    operation_id,
                    draft.revision,
                    &attempt.body,
                    &RemoteResource {
                        url: remote.url,
                        etag: remote.etag,
                        icalendar: remote.icalendar,
                    },
                )?;
                Ok(SummaryOutcome::Conflict)
            }
        };
    }
    if !matches!(mutation.state.as_str(), "pending" | "prepared") {
        return Err(tasks_core::Error::InvalidUploadState.into());
    }
    let allowed = client
        .discover()?
        .into_iter()
        .any(|list| list.url == collection && list.writable == Some(true));
    if !allowed {
        return Err(Error::NoWritePermission);
    }
    if mutation.state == "pending" {
        let Some(remote) = client.read_resource(&collection, &draft.remote_url)? else {
            return Ok(SummaryOutcome::Missing);
        };
        match tasks_ical::merge_master_summary(
            &draft.base.icalendar,
            &draft.summary,
            &remote.icalendar,
        )? {
            tasks_ical::SummaryMerge::Conflict { .. } => {
                let local =
                    tasks_ical::replace_master_summary(&draft.base.icalendar, &draft.summary)?;
                store.record_summary_conflict(
                    account_id,
                    operation_id,
                    draft.revision,
                    &local,
                    &RemoteResource {
                        url: remote.url,
                        etag: remote.etag,
                        icalendar: remote.icalendar,
                    },
                )?;
                return Ok(SummaryOutcome::Conflict);
            }
            tasks_ical::SummaryMerge::KeepRemote(body) => {
                store.prepare_summary_update(
                    account_id,
                    operation_id,
                    draft.revision,
                    &remote.etag,
                    &body,
                )?;
                store.begin_upload(account_id, operation_id)?;
                store.acknowledge_summary_update(account_id, operation_id, &remote.etag, None)?;
                return Ok(SummaryOutcome::Confirmed);
            }
            tasks_ical::SummaryMerge::Merged(body) => store.prepare_summary_update(
                account_id,
                operation_id,
                draft.revision,
                &remote.etag,
                &body,
            )?,
        }
    }
    let attempt = store.upload_attempt(account_id, operation_id)?;
    let if_match = attempt.if_match.as_deref().ok_or(Error::InvalidCreation)?;
    store.begin_upload(account_id, operation_id)?;
    match client.update_resource(&collection, &attempt.resource_url, if_match, &attempt.body) {
        Ok(receipt) if receipt.etag.is_some() => {
            let etag = receipt.etag.as_deref().ok_or(Error::InvalidCreation)?;
            if let Err(error) =
                store.acknowledge_summary_update(account_id, operation_id, etag, None)
            {
                let _ = store.mark_upload_unknown(account_id, operation_id);
                return Err(error.into());
            }
            Ok(SummaryOutcome::Confirmed)
        }
        _ => {
            store.mark_upload_unknown(account_id, operation_id)?;
            Ok(SummaryOutcome::NeedsVerification)
        }
    }
}

pub fn sync_list_descriptions(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    allow_http: bool,
    password: &str,
) -> Result<CreationBatch, Error> {
    store.remote_list_url(account_id, list_id)?;
    let mutations = store.pending_mutations(account_id)?;
    let mut batch = CreationBatch::default();
    for mutation in mutations {
        if mutation.kind != "update_remote_description"
            || mutation.depends_on_entity.as_deref() != Some(list_id)
        {
            continue;
        }
        if !matches!(mutation.state.as_str(), "pending" | "prepared" | "unknown") {
            batch.skipped += 1;
            continue;
        }
        match sync_description_update(
            store,
            account_id,
            &mutation.id,
            allow_http,
            password.to_owned(),
        )? {
            SummaryOutcome::Confirmed => batch.confirmed += 1,
            SummaryOutcome::Conflict
            | SummaryOutcome::Missing
            | SummaryOutcome::NeedsVerification => batch.unresolved += 1,
        }
    }
    Ok(batch)
}

/// Merge a queued title against the current resource and conditionally write it.
/// Prepared requests are immutable, and unknown outcomes are only read back.
pub fn sync_description_update(
    store: &mut Store,
    account_id: &str,
    operation_id: &str,
    allow_http: bool,
    password: String,
) -> Result<SummaryOutcome, Error> {
    let mut password = Zeroizing::new(password);
    let account = store
        .accounts()?
        .into_iter()
        .find(|account| account.id == account_id)
        .ok_or(Error::AccountNotFound)?;
    let mutation = store
        .pending_mutations(account_id)?
        .into_iter()
        .find(|mutation| {
            mutation.id == operation_id && mutation.kind == "update_remote_description"
        })
        .ok_or(Error::InvalidCreation)?;
    let list_id = mutation.depends_on_entity.ok_or(Error::InvalidCreation)?;
    let draft = store
        .remote_description_drafts(&list_id)?
        .into_iter()
        .find(|draft| draft.id == operation_id)
        .ok_or(Error::InvalidCreation)?;
    let collection = store.remote_list_url(account_id, &list_id)?;
    let server = ServerUrl::parse(&account.server_url, allow_http)?;
    let client = CalDav::new(&server, &account.username, std::mem::take(&mut *password))?;
    if mutation.state == "unknown" {
        let attempt = store.upload_attempt(account_id, operation_id)?;
        return match client.read_resource(&collection, &attempt.resource_url)? {
            None => Ok(SummaryOutcome::Missing),
            Some(remote) if remote.icalendar == attempt.body => {
                store.acknowledge_description_update(
                    account_id,
                    operation_id,
                    &remote.etag,
                    Some(&remote.icalendar),
                )?;
                Ok(SummaryOutcome::Confirmed)
            }
            Some(remote) => {
                store.record_description_conflict(
                    account_id,
                    operation_id,
                    draft.revision,
                    &attempt.body,
                    &RemoteResource {
                        url: remote.url,
                        etag: remote.etag,
                        icalendar: remote.icalendar,
                    },
                )?;
                Ok(SummaryOutcome::Conflict)
            }
        };
    }
    if !matches!(mutation.state.as_str(), "pending" | "prepared") {
        return Err(tasks_core::Error::InvalidUploadState.into());
    }
    let allowed = client
        .discover()?
        .into_iter()
        .any(|list| list.url == collection && list.writable == Some(true));
    if !allowed {
        return Err(Error::NoWritePermission);
    }
    if mutation.state == "pending" {
        let Some(remote) = client.read_resource(&collection, &draft.remote_url)? else {
            return Ok(SummaryOutcome::Missing);
        };
        match tasks_ical::merge_master_description(
            &draft.base.icalendar,
            &draft.description,
            &remote.icalendar,
        )? {
            tasks_ical::DescriptionMerge::Conflict { .. } => {
                let local = tasks_ical::replace_master_description(
                    &draft.base.icalendar,
                    &draft.description,
                )?;
                store.record_description_conflict(
                    account_id,
                    operation_id,
                    draft.revision,
                    &local,
                    &RemoteResource {
                        url: remote.url,
                        etag: remote.etag,
                        icalendar: remote.icalendar,
                    },
                )?;
                return Ok(SummaryOutcome::Conflict);
            }
            tasks_ical::DescriptionMerge::KeepRemote(body) => {
                store.prepare_description_update(
                    account_id,
                    operation_id,
                    draft.revision,
                    &remote.etag,
                    &body,
                )?;
                store.begin_upload(account_id, operation_id)?;
                store.acknowledge_description_update(
                    account_id,
                    operation_id,
                    &remote.etag,
                    None,
                )?;
                return Ok(SummaryOutcome::Confirmed);
            }
            tasks_ical::DescriptionMerge::Merged(body) => store.prepare_description_update(
                account_id,
                operation_id,
                draft.revision,
                &remote.etag,
                &body,
            )?,
        }
    }
    let attempt = store.upload_attempt(account_id, operation_id)?;
    let if_match = attempt.if_match.as_deref().ok_or(Error::InvalidCreation)?;
    store.begin_upload(account_id, operation_id)?;
    match client.update_resource(&collection, &attempt.resource_url, if_match, &attempt.body) {
        Ok(receipt) if receipt.etag.is_some() => {
            let etag = receipt.etag.as_deref().ok_or(Error::InvalidCreation)?;
            if let Err(error) =
                store.acknowledge_description_update(account_id, operation_id, etag, None)
            {
                let _ = store.mark_upload_unknown(account_id, operation_id);
                return Err(error.into());
            }
            Ok(SummaryOutcome::Confirmed)
        }
        _ => {
            store.mark_upload_unknown(account_id, operation_id)?;
            Ok(SummaryOutcome::NeedsVerification)
        }
    }
}

fn parse_due_date(value: Option<&str>) -> Result<Option<chrono::NaiveDate>, Error> {
    value
        .map(|value| {
            let date = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
                .map_err(|_| Error::InvalidCreation)?;
            if date.format("%Y-%m-%d").to_string() != value {
                return Err(Error::InvalidCreation);
            }
            Ok(date)
        })
        .transpose()
}

pub fn sync_list_priorities(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    allow_http: bool,
    password: &str,
) -> Result<CreationBatch, Error> {
    store.remote_list_url(account_id, list_id)?;
    let mutations = store.pending_mutations(account_id)?;
    let mut batch = CreationBatch::default();
    for mutation in mutations {
        if mutation.kind != "update_remote_priority"
            || mutation.depends_on_entity.as_deref() != Some(list_id)
        {
            continue;
        }
        if !matches!(mutation.state.as_str(), "pending" | "prepared" | "unknown") {
            batch.skipped += 1;
            continue;
        }
        match sync_priority_update(
            store,
            account_id,
            &mutation.id,
            allow_http,
            password.to_owned(),
        )? {
            SummaryOutcome::Confirmed => batch.confirmed += 1,
            SummaryOutcome::Conflict
            | SummaryOutcome::Missing
            | SummaryOutcome::NeedsVerification => batch.unresolved += 1,
        }
    }
    Ok(batch)
}

/// Merge a queued priority against the current resource and conditionally write it.
/// Prepared requests are immutable, and unknown outcomes are only read back.
pub fn sync_priority_update(
    store: &mut Store,
    account_id: &str,
    operation_id: &str,
    allow_http: bool,
    password: String,
) -> Result<SummaryOutcome, Error> {
    let mut password = Zeroizing::new(password);
    let account = store
        .accounts()?
        .into_iter()
        .find(|account| account.id == account_id)
        .ok_or(Error::AccountNotFound)?;
    let mutation = store
        .pending_mutations(account_id)?
        .into_iter()
        .find(|mutation| mutation.id == operation_id && mutation.kind == "update_remote_priority")
        .ok_or(Error::InvalidCreation)?;
    let list_id = mutation.depends_on_entity.ok_or(Error::InvalidCreation)?;
    let draft = store
        .remote_priority_drafts(&list_id)?
        .into_iter()
        .find(|draft| draft.id == operation_id)
        .ok_or(Error::InvalidCreation)?;
    let collection = store.remote_list_url(account_id, &list_id)?;
    let server = ServerUrl::parse(&account.server_url, allow_http)?;
    let client = CalDav::new(&server, &account.username, std::mem::take(&mut *password))?;
    if mutation.state == "unknown" {
        let attempt = store.upload_attempt(account_id, operation_id)?;
        return match client.read_resource(&collection, &attempt.resource_url)? {
            None => Ok(SummaryOutcome::Missing),
            Some(remote) if remote.icalendar == attempt.body => {
                store.acknowledge_priority_update(
                    account_id,
                    operation_id,
                    &remote.etag,
                    Some(&remote.icalendar),
                )?;
                Ok(SummaryOutcome::Confirmed)
            }
            Some(remote) => {
                store.record_priority_conflict(
                    account_id,
                    operation_id,
                    draft.revision,
                    &attempt.body,
                    &RemoteResource {
                        url: remote.url,
                        etag: remote.etag,
                        icalendar: remote.icalendar,
                    },
                )?;
                Ok(SummaryOutcome::Conflict)
            }
        };
    }
    if !matches!(mutation.state.as_str(), "pending" | "prepared") {
        return Err(tasks_core::Error::InvalidUploadState.into());
    }
    let allowed = client
        .discover()?
        .into_iter()
        .any(|list| list.url == collection && list.writable == Some(true));
    if !allowed {
        return Err(Error::NoWritePermission);
    }
    if mutation.state == "pending" {
        let Some(remote) = client.read_resource(&collection, &draft.remote_url)? else {
            return Ok(SummaryOutcome::Missing);
        };
        match tasks_ical::merge_master_priority(
            &draft.base.icalendar,
            draft.priority,
            &remote.icalendar,
        )? {
            tasks_ical::PriorityMerge::Conflict { .. } => {
                let local =
                    tasks_ical::replace_master_priority(&draft.base.icalendar, draft.priority)?;
                store.record_priority_conflict(
                    account_id,
                    operation_id,
                    draft.revision,
                    &local,
                    &RemoteResource {
                        url: remote.url,
                        etag: remote.etag,
                        icalendar: remote.icalendar,
                    },
                )?;
                return Ok(SummaryOutcome::Conflict);
            }
            tasks_ical::PriorityMerge::KeepRemote(body) => {
                store.prepare_priority_update(
                    account_id,
                    operation_id,
                    draft.revision,
                    &remote.etag,
                    &body,
                )?;
                store.begin_upload(account_id, operation_id)?;
                store.acknowledge_priority_update(account_id, operation_id, &remote.etag, None)?;
                return Ok(SummaryOutcome::Confirmed);
            }
            tasks_ical::PriorityMerge::Merged(body) => store.prepare_priority_update(
                account_id,
                operation_id,
                draft.revision,
                &remote.etag,
                &body,
            )?,
        }
    }
    let attempt = store.upload_attempt(account_id, operation_id)?;
    let if_match = attempt.if_match.as_deref().ok_or(Error::InvalidCreation)?;
    store.begin_upload(account_id, operation_id)?;
    match client.update_resource(&collection, &attempt.resource_url, if_match, &attempt.body) {
        Ok(receipt) if receipt.etag.is_some() => {
            let etag = receipt.etag.as_deref().ok_or(Error::InvalidCreation)?;
            if let Err(error) =
                store.acknowledge_priority_update(account_id, operation_id, etag, None)
            {
                let _ = store.mark_upload_unknown(account_id, operation_id);
                return Err(error.into());
            }
            Ok(SummaryOutcome::Confirmed)
        }
        _ => {
            store.mark_upload_unknown(account_id, operation_id)?;
            Ok(SummaryOutcome::NeedsVerification)
        }
    }
}

pub fn sync_list_due_dates(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    allow_http: bool,
    password: &str,
) -> Result<CreationBatch, Error> {
    store.remote_list_url(account_id, list_id)?;
    let mutations = store.pending_mutations(account_id)?;
    let mut batch = CreationBatch::default();
    for mutation in mutations {
        if mutation.kind != "update_remote_due_date"
            || mutation.depends_on_entity.as_deref() != Some(list_id)
        {
            continue;
        }
        if !matches!(mutation.state.as_str(), "pending" | "prepared" | "unknown") {
            batch.skipped += 1;
            continue;
        }
        match sync_due_date_update(
            store,
            account_id,
            &mutation.id,
            allow_http,
            password.to_owned(),
        )? {
            SummaryOutcome::Confirmed => batch.confirmed += 1,
            SummaryOutcome::Conflict
            | SummaryOutcome::Missing
            | SummaryOutcome::NeedsVerification => batch.unresolved += 1,
        }
    }
    Ok(batch)
}

/// Merge a queued due_date against the current resource and conditionally write it.
/// Prepared requests are immutable, and unknown outcomes are only read back.
pub fn sync_due_date_update(
    store: &mut Store,
    account_id: &str,
    operation_id: &str,
    allow_http: bool,
    password: String,
) -> Result<SummaryOutcome, Error> {
    let mut password = Zeroizing::new(password);
    let account = store
        .accounts()?
        .into_iter()
        .find(|account| account.id == account_id)
        .ok_or(Error::AccountNotFound)?;
    let mutation = store
        .pending_mutations(account_id)?
        .into_iter()
        .find(|mutation| mutation.id == operation_id && mutation.kind == "update_remote_due_date")
        .ok_or(Error::InvalidCreation)?;
    let list_id = mutation.depends_on_entity.ok_or(Error::InvalidCreation)?;
    let draft = store
        .remote_due_date_drafts(&list_id)?
        .into_iter()
        .find(|draft| draft.id == operation_id)
        .ok_or(Error::InvalidCreation)?;
    let collection = store.remote_list_url(account_id, &list_id)?;
    let server = ServerUrl::parse(&account.server_url, allow_http)?;
    let client = CalDav::new(&server, &account.username, std::mem::take(&mut *password))?;
    if mutation.state == "unknown" {
        let attempt = store.upload_attempt(account_id, operation_id)?;
        return match client.read_resource(&collection, &attempt.resource_url)? {
            None => Ok(SummaryOutcome::Missing),
            Some(remote) if remote.icalendar == attempt.body => {
                store.acknowledge_due_date_update(
                    account_id,
                    operation_id,
                    &remote.etag,
                    Some(&remote.icalendar),
                )?;
                Ok(SummaryOutcome::Confirmed)
            }
            Some(remote) => {
                store.record_due_date_conflict(
                    account_id,
                    operation_id,
                    draft.revision,
                    &attempt.body,
                    &RemoteResource {
                        url: remote.url,
                        etag: remote.etag,
                        icalendar: remote.icalendar,
                    },
                )?;
                Ok(SummaryOutcome::Conflict)
            }
        };
    }
    if !matches!(mutation.state.as_str(), "pending" | "prepared") {
        return Err(tasks_core::Error::InvalidUploadState.into());
    }
    let allowed = client
        .discover()?
        .into_iter()
        .any(|list| list.url == collection && list.writable == Some(true));
    if !allowed {
        return Err(Error::NoWritePermission);
    }
    if mutation.state == "pending" {
        let Some(remote) = client.read_resource(&collection, &draft.remote_url)? else {
            return Ok(SummaryOutcome::Missing);
        };
        match tasks_ical::merge_master_due_date(
            &draft.base.icalendar,
            parse_due_date(draft.due_date.as_deref())?,
            &remote.icalendar,
        )? {
            tasks_ical::DueDateMerge::Conflict { .. } => {
                let local = tasks_ical::replace_master_due_date(
                    &draft.base.icalendar,
                    parse_due_date(draft.due_date.as_deref())?,
                )?;
                store.record_due_date_conflict(
                    account_id,
                    operation_id,
                    draft.revision,
                    &local,
                    &RemoteResource {
                        url: remote.url,
                        etag: remote.etag,
                        icalendar: remote.icalendar,
                    },
                )?;
                return Ok(SummaryOutcome::Conflict);
            }
            tasks_ical::DueDateMerge::KeepRemote(body) => {
                store.prepare_due_date_update(
                    account_id,
                    operation_id,
                    draft.revision,
                    &remote.etag,
                    &body,
                )?;
                store.begin_upload(account_id, operation_id)?;
                store.acknowledge_due_date_update(account_id, operation_id, &remote.etag, None)?;
                return Ok(SummaryOutcome::Confirmed);
            }
            tasks_ical::DueDateMerge::Merged(body) => store.prepare_due_date_update(
                account_id,
                operation_id,
                draft.revision,
                &remote.etag,
                &body,
            )?,
        }
    }
    let attempt = store.upload_attempt(account_id, operation_id)?;
    let if_match = attempt.if_match.as_deref().ok_or(Error::InvalidCreation)?;
    store.begin_upload(account_id, operation_id)?;
    match client.update_resource(&collection, &attempt.resource_url, if_match, &attempt.body) {
        Ok(receipt) if receipt.etag.is_some() => {
            let etag = receipt.etag.as_deref().ok_or(Error::InvalidCreation)?;
            if let Err(error) =
                store.acknowledge_due_date_update(account_id, operation_id, etag, None)
            {
                let _ = store.mark_upload_unknown(account_id, operation_id);
                return Err(error.into());
            }
            Ok(SummaryOutcome::Confirmed)
        }
        _ => {
            store.mark_upload_unknown(account_id, operation_id)?;
            Ok(SummaryOutcome::NeedsVerification)
        }
    }
}

/// Validate a lossless summary edit before it enters the durable local queue.
pub fn queue_remote_summary(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    resource_url: &str,
    expected_etag: &str,
    expected_revision: Option<i64>,
    summary: &str,
) -> Result<i64, Error> {
    let draft = store
        .remote_summary_drafts(list_id)?
        .into_iter()
        .find(|draft| draft.remote_url == resource_url);
    let base = match draft {
        Some(draft) if Some(draft.revision) == expected_revision => draft.base,
        Some(_) => return Err(tasks_core::Error::StaleTask.into()),
        None if expected_revision.is_none() => store
            .observed_resource(list_id, resource_url)?
            .ok_or(tasks_core::Error::StaleTask)?,
        None => return Err(tasks_core::Error::StaleTask.into()),
    };
    tasks_ical::replace_master_summary(&base.icalendar, summary)?;
    Ok(store.save_remote_summary(
        account_id,
        list_id,
        resource_url,
        expected_etag,
        expected_revision,
        summary,
    )?)
}

pub fn queue_remote_description(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    resource_url: &str,
    expected_etag: &str,
    expected_revision: Option<i64>,
    description: &str,
) -> Result<i64, Error> {
    let draft = store
        .remote_description_drafts(list_id)?
        .into_iter()
        .find(|draft| draft.remote_url == resource_url);
    let base = match draft {
        Some(draft) if Some(draft.revision) == expected_revision => draft.base,
        Some(_) => return Err(tasks_core::Error::StaleTask.into()),
        None if expected_revision.is_none() => store
            .observed_resource(list_id, resource_url)?
            .ok_or(tasks_core::Error::StaleTask)?,
        None => return Err(tasks_core::Error::StaleTask.into()),
    };
    tasks_ical::replace_master_description(&base.icalendar, description)?;
    Ok(store.save_remote_description(
        account_id,
        list_id,
        resource_url,
        expected_etag,
        expected_revision,
        description,
    )?)
}

/// Validate a priority edit before saving its original base and local value.
pub fn queue_remote_priority(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    resource_url: &str,
    expected_etag: &str,
    expected_revision: Option<i64>,
    priority: u8,
) -> Result<i64, Error> {
    let draft = store
        .remote_priority_drafts(list_id)?
        .into_iter()
        .find(|draft| draft.remote_url == resource_url);
    let base = match draft {
        Some(draft) if Some(draft.revision) == expected_revision => draft.base,
        Some(_) => return Err(tasks_core::Error::StaleTask.into()),
        None if expected_revision.is_none() => store
            .observed_resource(list_id, resource_url)?
            .ok_or(tasks_core::Error::StaleTask)?,
        None => return Err(tasks_core::Error::StaleTask.into()),
    };
    tasks_ical::replace_master_priority(&base.icalendar, priority)?;
    Ok(store.save_remote_priority(
        account_id,
        list_id,
        resource_url,
        expected_etag,
        expected_revision,
        priority,
    )?)
}

pub fn queue_remote_due_date(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    resource_url: &str,
    expected_etag: &str,
    expected_revision: Option<i64>,
    due_date: Option<&str>,
) -> Result<i64, Error> {
    let draft = store
        .remote_due_date_drafts(list_id)?
        .into_iter()
        .find(|draft| draft.remote_url == resource_url);
    let base = match draft {
        Some(draft) if Some(draft.revision) == expected_revision => draft.base,
        Some(_) => return Err(tasks_core::Error::StaleTask.into()),
        None if expected_revision.is_none() => store
            .observed_resource(list_id, resource_url)?
            .ok_or(tasks_core::Error::StaleTask)?,
        None => return Err(tasks_core::Error::StaleTask.into()),
    };
    tasks_ical::replace_master_due_date(&base.icalendar, parse_due_date(due_date)?)?;
    Ok(store.save_remote_due_date(
        account_id,
        list_id,
        resource_url,
        expected_etag,
        expected_revision,
        due_date,
    )?)
}

/// Validate a non-recurring completion edit and retain its original base.
pub fn queue_remote_completion(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    resource_url: &str,
    expected_etag: &str,
    expected_revision: Option<i64>,
    completed_at: Option<DateTime<Utc>>,
) -> Result<i64, Error> {
    queue_remote_completion_guarded(
        store,
        account_id,
        list_id,
        resource_url,
        expected_etag,
        expected_revision,
        completed_at,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn queue_remote_completion_guarded(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    resource_url: &str,
    expected_etag: &str,
    expected_revision: Option<i64>,
    completed_at: Option<DateTime<Utc>>,
    reminder: Option<&tasks_core::ReminderGuard>,
) -> Result<i64, Error> {
    let draft = store
        .remote_completion_drafts(list_id)?
        .into_iter()
        .find(|draft| draft.remote_url == resource_url);
    let base = match draft {
        Some(draft) if Some(draft.revision) == expected_revision => draft.base,
        Some(_) => return Err(tasks_core::Error::StaleTask.into()),
        None if expected_revision.is_none() => store
            .observed_resource(list_id, resource_url)?
            .ok_or(tasks_core::Error::StaleTask)?,
        None => return Err(tasks_core::Error::StaleTask.into()),
    };
    let tasks = tasks_ical::parse_resource(&base.icalendar)?;
    if let Some(guard) = reminder
        && (tasks.len() != 1
            || tasks[0].uid != guard.uid
            || tasks[0].recurrence_id.is_some()
            || tasks[0].recurrence_rule.is_some()
            || tasks[0].has_recurrence_dates
            || tasks[0].status.as_deref().is_some_and(|s| {
                s.eq_ignore_ascii_case("COMPLETED") || s.eq_ignore_ascii_case("CANCELLED")
            })
            || tasks[0]
                .percent_complete
                .as_ref()
                .is_some_and(|p| p.value == "100"))
    {
        return Err(Error::InvalidCreation);
    }
    tasks_ical::replace_master_completion(&base.icalendar, completed_at)?;
    let timestamp = completed_at.map(|date| date.format("%Y%m%dT%H%M%SZ").to_string());
    Ok(store.save_remote_completion_guarded(
        account_id,
        list_id,
        resource_url,
        expected_etag,
        expected_revision,
        timestamp.as_deref(),
        reminder,
        tasks
            .iter()
            .find(|t| t.recurrence_id.is_none())
            .map(|t| t.uid.as_str()),
    )?)
}

/// Queue deletion of one observed, non-recurring VTODO resource. The core
/// transaction rechecks permission, ETag and absence of unsent local edits.
pub fn queue_remote_deletion(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    resource_url: &str,
    expected_etag: &str,
) -> Result<String, Error> {
    let resource = store
        .observed_remote_resources(list_id)?
        .into_iter()
        .find(|resource| resource.url == resource_url && resource.etag == expected_etag)
        .ok_or(tasks_core::Error::StaleTask)?;
    let tasks = tasks_ical::parse_resource(&resource.icalendar)?;
    if tasks.len() != 1
        || tasks[0].recurrence_id.is_some()
        || tasks[0].recurrence_rule.is_some()
        || tasks[0].has_recurrence_dates
    {
        return Err(tasks_ical::Error::Ambiguous.into());
    }
    Ok(store.queue_remote_deletion(account_id, list_id, resource_url, expected_etag)?)
}

/// A renewed delete is allowed only for the same non-recurring task identity.
pub fn resolve_deletion_conflict(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    operation_id: &str,
    expected_remote_etag: &str,
    resolution: tasks_core::SummaryResolution,
) -> Result<(), Error> {
    if resolution == tasks_core::SummaryResolution::KeepLocal {
        let draft = store
            .remote_deletion_drafts(list_id)?
            .into_iter()
            .find(|draft| draft.id == operation_id)
            .ok_or(tasks_core::Error::StaleTask)?;
        let conflict = store
            .deletion_conflicts_for_list(list_id)?
            .into_iter()
            .find(|conflict| {
                conflict.operation_id == operation_id
                    && conflict.remote_etag == expected_remote_etag
            })
            .ok_or(tasks_core::Error::StaleTask)?;
        let base = tasks_ical::parse_resource(&draft.base.icalendar)?;
        let remote = tasks_ical::parse_resource(&conflict.remote_body)?;
        if base.len() != 1
            || remote.len() != 1
            || base[0].uid != remote[0].uid
            || remote[0].recurrence_id.is_some()
            || remote[0].recurrence_rule.is_some()
            || remote[0].has_recurrence_dates
        {
            return Err(tasks_ical::Error::Ambiguous.into());
        }
    }
    store.resolve_deletion_conflict(account_id, operation_id, expected_remote_etag, resolution)?;
    Ok(())
}

/// Keep-local resolution requires the observed resource to remain the same task
/// and to support a lossless summary edit; the next upload still rechecks ETag.
pub fn resolve_summary_conflict(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    operation_id: &str,
    expected_remote_etag: &str,
    resolution: tasks_core::SummaryResolution,
) -> Result<(), Error> {
    if resolution == tasks_core::SummaryResolution::KeepLocal {
        let draft = store
            .remote_summary_drafts(list_id)?
            .into_iter()
            .find(|draft| draft.id == operation_id)
            .ok_or(tasks_core::Error::StaleTask)?;
        let conflict = store
            .summary_conflicts_for_list(list_id)?
            .into_iter()
            .find(|conflict| {
                conflict.operation_id == operation_id
                    && conflict.remote_etag == expected_remote_etag
            })
            .ok_or(tasks_core::Error::StaleTask)?;
        tasks_ical::merge_master_summary(
            &draft.base.icalendar,
            &draft.summary,
            &conflict.remote_body,
        )?;
        tasks_ical::replace_master_summary(&conflict.remote_body, &draft.summary)?;
    }
    store.resolve_summary_conflict(account_id, operation_id, expected_remote_etag, resolution)?;
    Ok(())
}

pub fn resolve_description_conflict(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    operation_id: &str,
    expected_remote_etag: &str,
    resolution: tasks_core::SummaryResolution,
) -> Result<(), Error> {
    if resolution == tasks_core::SummaryResolution::KeepLocal {
        let draft = store
            .remote_description_drafts(list_id)?
            .into_iter()
            .find(|draft| draft.id == operation_id)
            .ok_or(tasks_core::Error::StaleTask)?;
        let conflict = store
            .description_conflicts_for_list(list_id)?
            .into_iter()
            .find(|conflict| {
                conflict.operation_id == operation_id
                    && conflict.remote_etag == expected_remote_etag
            })
            .ok_or(tasks_core::Error::StaleTask)?;
        tasks_ical::merge_master_description(
            &draft.base.icalendar,
            &draft.description,
            &conflict.remote_body,
        )?;
        tasks_ical::replace_master_description(&conflict.remote_body, &draft.description)?;
    }
    store.resolve_description_conflict(
        account_id,
        operation_id,
        expected_remote_etag,
        resolution,
    )?;
    Ok(())
}

pub fn resolve_priority_conflict(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    operation_id: &str,
    expected_remote_etag: &str,
    resolution: tasks_core::SummaryResolution,
) -> Result<(), Error> {
    if resolution == tasks_core::SummaryResolution::KeepLocal {
        let draft = store
            .remote_priority_drafts(list_id)?
            .into_iter()
            .find(|draft| draft.id == operation_id)
            .ok_or(tasks_core::Error::StaleTask)?;
        let conflict = store
            .priority_conflicts_for_list(list_id)?
            .into_iter()
            .find(|conflict| {
                conflict.operation_id == operation_id
                    && conflict.remote_etag == expected_remote_etag
            })
            .ok_or(tasks_core::Error::StaleTask)?;
        tasks_ical::merge_master_priority(
            &draft.base.icalendar,
            draft.priority,
            &conflict.remote_body,
        )?;
        tasks_ical::replace_master_priority(&conflict.remote_body, draft.priority)?;
    }
    store.resolve_priority_conflict(account_id, operation_id, expected_remote_etag, resolution)?;
    Ok(())
}

pub fn resolve_due_date_conflict(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    operation_id: &str,
    expected_remote_etag: &str,
    resolution: tasks_core::SummaryResolution,
) -> Result<(), Error> {
    if resolution == tasks_core::SummaryResolution::KeepLocal {
        let draft = store
            .remote_due_date_drafts(list_id)?
            .into_iter()
            .find(|draft| draft.id == operation_id)
            .ok_or(tasks_core::Error::StaleTask)?;
        let conflict = store
            .due_date_conflicts_for_list(list_id)?
            .into_iter()
            .find(|conflict| {
                conflict.operation_id == operation_id
                    && conflict.remote_etag == expected_remote_etag
            })
            .ok_or(tasks_core::Error::StaleTask)?;
        tasks_ical::merge_master_due_date(
            &draft.base.icalendar,
            parse_due_date(draft.due_date.as_deref())?,
            &conflict.remote_body,
        )?;
        tasks_ical::replace_master_due_date(
            &conflict.remote_body,
            parse_due_date(draft.due_date.as_deref())?,
        )?;
    }
    store.resolve_due_date_conflict(account_id, operation_id, expected_remote_etag, resolution)?;
    Ok(())
}

pub fn resolve_completion_conflict(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    operation_id: &str,
    expected_remote_etag: &str,
    resolution: tasks_core::SummaryResolution,
) -> Result<(), Error> {
    if resolution == tasks_core::SummaryResolution::KeepLocal {
        let draft = store
            .remote_completion_drafts(list_id)?
            .into_iter()
            .find(|draft| draft.id == operation_id)
            .ok_or(tasks_core::Error::StaleTask)?;
        let conflict = store
            .completion_conflicts_for_list(list_id)?
            .into_iter()
            .find(|conflict| {
                conflict.operation_id == operation_id
                    && conflict.remote_etag == expected_remote_etag
            })
            .ok_or(tasks_core::Error::StaleTask)?;
        let timestamp = draft
            .completed_at
            .as_deref()
            .map(|value| {
                chrono::NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%SZ")
                    .map(|date| date.and_utc())
                    .map_err(|_| Error::InvalidCreation)
            })
            .transpose()?;
        tasks_ical::merge_master_completion(
            &draft.base.icalendar,
            timestamp,
            &conflict.remote_body,
        )?;
        tasks_ical::replace_master_completion(&conflict.remote_body, timestamp)?;
    }
    store.resolve_completion_conflict(
        account_id,
        operation_id,
        expected_remote_etag,
        resolution,
    )?;
    Ok(())
}

/// Process only independent task creations for one remote list. Unknown writes
/// are read back, never resent. In-flight writes are left alone because another
/// process may still own them. Later edits/deletions are retained for a future
/// synchronizer rather than publishing an obsolete creation snapshot.
fn creation_parent_is_ready(
    store: &Store,
    account_id: &str,
    operation_id: &str,
) -> Result<bool, Error> {
    if !store.creation_parent_ready(account_id, operation_id)? {
        return Ok(false);
    }
    let Some((uid, resource)) = store.creation_parent_observation(account_id, operation_id)? else {
        return Ok(true);
    };
    Ok(parent_resource_matches(&resource.icalendar, &uid))
}

fn parent_resource_matches(body: &[u8], uid: &str) -> bool {
    let Ok(tasks) = tasks_ical::parse_resource(body) else {
        return false;
    };
    tasks.len() == 1
        && tasks[0].recurrence_id.is_none()
        && tasks[0].recurrence_rule.is_none()
        && !tasks[0].has_recurrence_dates
        && tasks[0].uid == uid
}

/// Create a child of the exact observed non-recurring server task.
pub fn queue_remote_subtask(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    parent_url: &str,
    expected_etag: &str,
    expected_uid: &str,
    title: &str,
) -> Result<String, Error> {
    let parent = store
        .observed_remote_resources(list_id)?
        .into_iter()
        .find(|resource| resource.url == parent_url && resource.etag == expected_etag)
        .ok_or(tasks_core::Error::StaleTask)?;
    let tasks = tasks_ical::parse_resource(&parent.icalendar)?;
    if tasks.len() != 1
        || tasks[0].recurrence_id.is_some()
        || tasks[0].recurrence_rule.is_some()
        || tasks[0].has_recurrence_dates
        || tasks[0].uid != expected_uid
    {
        return Err(Error::InvalidCreation);
    }
    Ok(store.create_remote_subtask(account_id, list_id, &parent, expected_uid, title)?)
}

/// Edit a device-local reminder on a supported cached server task.
#[allow(clippy::too_many_arguments)]
pub fn set_linked_remote_reminder(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    resource_url: &str,
    expected_etag: &str,
    expected_uid: &str,
    expected: Option<i64>,
    fire_at: Option<i64>,
) -> Result<(), Error> {
    let resource = store
        .observed_remote_resources(list_id)?
        .into_iter()
        .find(|resource| resource.url == resource_url && resource.etag == expected_etag)
        .ok_or(tasks_core::Error::StaleTask)?;
    let tasks = tasks_ical::parse_resource(&resource.icalendar)?;
    if tasks.len() != 1
        || tasks[0].uid != expected_uid
        || tasks[0].recurrence_id.is_some()
        || tasks[0].recurrence_rule.is_some()
        || tasks[0].has_recurrence_dates
    {
        return Err(Error::InvalidCreation);
    }
    if fire_at.is_some()
        && (tasks[0].status.as_deref().is_some_and(|status| {
            status.eq_ignore_ascii_case("COMPLETED") || status.eq_ignore_ascii_case("CANCELLED")
        }) || tasks[0]
            .percent_complete
            .as_ref()
            .is_some_and(|value| value.value == "100"))
    {
        return Err(Error::InvalidCreation);
    }
    if store
        .linked_local_reminder(list_id, resource_url, expected_uid)?
        .is_some()
    {
        store.set_linked_remote_reminder(
            account_id,
            list_id,
            &resource,
            expected_uid,
            expected,
            fire_at,
        )?;
    } else {
        let title = tasks[0]
            .summary
            .as_deref()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or("Untitled task");
        store.set_server_local_reminder(
            account_id,
            list_id,
            &resource,
            expected_uid,
            title,
            expected,
            fire_at,
        )?;
    }
    Ok(())
}

pub fn sync_list_creations(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    allow_http: bool,
    password: &str,
) -> Result<CreationBatch, Error> {
    store.remote_list_url(account_id, list_id)?;
    store.consolidate_offline_list_tasks(account_id, list_id)?;
    let mutations = store.pending_mutations(account_id)?;
    let mut batch = CreationBatch::default();
    for mutation in &mutations {
        if mutation.kind != "create_task" || mutation.depends_on_entity.as_deref() != Some(list_id)
        {
            continue;
        }
        if matches!(mutation.state.as_str(), "pending" | "prepared")
            && mutations
                .iter()
                .any(|other| other.entity_id == mutation.entity_id && other.id != mutation.id)
        {
            batch.skipped += 1;
            continue;
        }
        if matches!(mutation.state.as_str(), "pending" | "prepared")
            && !creation_parent_is_ready(store, account_id, &mutation.id)?
        {
            batch.skipped += 1;
            continue;
        }
        match mutation.state.as_str() {
            "pending" | "prepared" => match dispatch_local_creation(
                store,
                account_id,
                &mutation.id,
                allow_http,
                password.to_owned(),
                Utc::now(),
            ) {
                Ok(CreationOutcome::Confirmed) => batch.confirmed += 1,
                Ok(
                    CreationOutcome::Conflict
                    | CreationOutcome::Rejected(_)
                    | CreationOutcome::NeedsReconciliation,
                )
                | Err(Error::ParentUnavailable) => batch.unresolved += 1,
                Err(error) => return Err(error),
            },
            "unknown" => match reconcile_unknown_creation(
                store,
                account_id,
                &mutation.id,
                allow_http,
                password.to_owned(),
            )? {
                ReconciliationOutcome::Confirmed => batch.confirmed += 1,
                ReconciliationOutcome::Missing | ReconciliationOutcome::RemoteDiffers => {
                    batch.unresolved += 1
                }
            },
            _ => batch.skipped += 1,
        }
    }
    Ok(batch)
}

/// Inspect an unknown creation without sending another write. A 404 remains
/// unresolved, and differing server bytes are retained for conflict resolution.
pub fn reconcile_unknown_creation(
    store: &mut Store,
    account_id: &str,
    operation_id: &str,
    allow_http: bool,
    password: String,
) -> Result<ReconciliationOutcome, Error> {
    let mut password = Zeroizing::new(password);
    let account = store
        .accounts()?
        .into_iter()
        .find(|a| a.id == account_id)
        .ok_or(Error::AccountNotFound)?;
    let attempt = store.upload_attempt(account_id, operation_id)?;
    if attempt.state != "unknown" {
        return Err(tasks_core::Error::InvalidUploadState.into());
    }
    let mutation = store
        .pending_mutations(account_id)?
        .into_iter()
        .find(|m| m.id == operation_id && m.kind == "create_task" && m.state == "unknown")
        .ok_or(Error::InvalidCreation)?;
    let list_id = mutation.depends_on_entity.ok_or(Error::InvalidCreation)?;
    let collection = store.remote_list_url(account_id, &list_id)?;
    let server = ServerUrl::parse(&account.server_url, allow_http)?;
    let client = CalDav::new(&server, &account.username, std::mem::take(&mut *password))?;
    match client.read_resource(&collection, &attempt.resource_url)? {
        None => Ok(ReconciliationOutcome::Missing),
        Some(remote) if remote.icalendar == attempt.body => {
            store.acknowledge_verified_creation(
                account_id,
                operation_id,
                &remote.etag,
                &remote.icalendar,
            )?;
            Ok(ReconciliationOutcome::Confirmed)
        }
        Some(remote) => {
            store.record_creation_conflict(
                account_id,
                operation_id,
                &RemoteResource {
                    url: remote.url,
                    etag: remote.etag,
                    icalendar: remote.icalendar,
                },
            )?;
            Ok(ReconciliationOutcome::RemoteDiffers)
        }
    }
}

/// Send a prepared creation once, after refreshing collection privileges.
/// Unknown or conflicting results are retained and never retried automatically.
pub fn dispatch_local_creation(
    store: &mut Store,
    account_id: &str,
    operation_id: &str,
    allow_http: bool,
    password: String,
    timestamp: DateTime<Utc>,
) -> Result<CreationOutcome, Error> {
    let mut password = Zeroizing::new(password);
    let attempt = prepare_local_creation(store, account_id, operation_id, allow_http, timestamp)?;
    let account = store
        .accounts()?
        .into_iter()
        .find(|a| a.id == account_id)
        .ok_or(Error::AccountNotFound)?;
    let mutation = store
        .pending_mutations(account_id)?
        .into_iter()
        .find(|m| m.id == operation_id)
        .ok_or(Error::InvalidCreation)?;
    let list_id = mutation.depends_on_entity.ok_or(Error::InvalidCreation)?;
    let collection = store.remote_list_url(account_id, &list_id)?;
    let server = ServerUrl::parse(&account.server_url, allow_http)?;
    let client = CalDav::new(&server, &account.username, std::mem::take(&mut *password))?;
    let allowed = client
        .discover()?
        .into_iter()
        .any(|list| list.url == collection && list.can_create == Some(true));
    if !allowed {
        return Err(Error::NoCreatePermission);
    }
    if let Some((parent_uid, observed)) =
        store.creation_parent_observation(account_id, operation_id)?
    {
        let current = client.read_resource(&collection, &observed.url)?;
        if !current
            .as_ref()
            .is_some_and(|resource| parent_resource_matches(&resource.icalendar, &parent_uid))
        {
            return Err(Error::ParentUnavailable);
        }
    }
    store.begin_upload(account_id, operation_id)?;
    let result = client.create_resource(&collection, &attempt.resource_url, &attempt.body);
    match result {
        Ok(receipt) if receipt.etag.is_some() => {
            let etag = receipt.etag.as_deref().ok_or(Error::InvalidCreation)?;
            if let Err(error) = store.acknowledge_created_upload(account_id, operation_id, etag) {
                // If this also fails, in-flight remains durable for startup recovery.
                let _ = store.mark_upload_unknown(account_id, operation_id);
                return Err(error.into());
            }
            Ok(CreationOutcome::Confirmed)
        }
        Ok(_) => {
            store.mark_upload_unknown(account_id, operation_id)?;
            Ok(CreationOutcome::NeedsReconciliation)
        }
        Err(error) => {
            store.mark_upload_unknown(account_id, operation_id)?;
            Ok(match error {
                WriteError::Conflict => CreationOutcome::Conflict,
                WriteError::Http(code) => CreationOutcome::Rejected(code),
                _ => CreationOutcome::NeedsReconciliation,
            })
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreationSnapshot {
    id: String,
    list_id: String,
    uid: String,
    title: String,
    completed: bool,
    #[serde(default)]
    priority: u8,
    #[serde(default)]
    completed_at: Option<String>,
    #[serde(default)]
    due_date: Option<String>,
    #[serde(default)]
    recurrence_rule: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    parent_uid: Option<String>,
    #[serde(default)]
    start_date: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    percent: Option<u8>,
    #[serde(default)]
    location: String,
    #[serde(default)]
    tags: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    class: String,
}

/// Prepare and retain an immutable request for a locally created task.
/// No request is sent. Call this from a background worker.
pub fn prepare_local_creation(
    store: &mut Store,
    account_id: &str,
    operation_id: &str,
    allow_http: bool,
    timestamp: DateTime<Utc>,
) -> Result<tasks_core::UploadAttempt, Error> {
    let account = store
        .accounts()?
        .into_iter()
        .find(|a| a.id == account_id)
        .ok_or(Error::AccountNotFound)?;
    let server = ServerUrl::parse(&account.server_url, allow_http)?;
    let base = Url::parse(server.as_str()).map_err(|_| Error::InvalidCreation)?;
    let mutation = store
        .pending_mutations(account_id)?
        .into_iter()
        .find(|m| m.id == operation_id)
        .ok_or(Error::InvalidCreation)?;
    if mutation.kind != "create_task" || !matches!(mutation.state.as_str(), "pending" | "prepared")
    {
        return Err(Error::InvalidCreation);
    }
    let snapshot: CreationSnapshot =
        serde_json::from_str(mutation.payload.as_deref().ok_or(Error::InvalidCreation)?)
            .map_err(|_| Error::InvalidCreation)?;
    if snapshot.id != mutation.entity_id
        || mutation.depends_on_entity.as_deref() != Some(snapshot.list_id.as_str())
    {
        return Err(Error::InvalidCreation);
    }
    if !creation_parent_is_ready(store, account_id, operation_id)? {
        return Err(tasks_core::Error::InvalidUploadState.into());
    }
    if snapshot.parent_uid.as_ref().is_some_and(|uid| {
        uid.is_empty() || uid.len() > 4096 || uid.chars().any(|c| c.is_control())
    }) {
        return Err(Error::InvalidCreation);
    }
    let completed_at = match (snapshot.completed, snapshot.completed_at.as_deref()) {
        (false, None) => None,
        (true, Some(value)) if value.len() == 16 => Some(
            chrono::NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%SZ")
                .map_err(|_| Error::InvalidCreation)?
                .and_utc(),
        ),
        _ => return Err(Error::InvalidCreation),
    };
    let uid = Uuid::parse_str(&snapshot.uid).map_err(|_| Error::InvalidCreation)?;
    if uid.to_string() != snapshot.uid {
        return Err(Error::InvalidCreation);
    }
    let collection = Url::parse(&store.remote_list_url(account_id, &snapshot.list_id)?)
        .map_err(|_| Error::InvalidCreation)?;
    if collection.origin() != base.origin()
        || !collection.username().is_empty()
        || collection.password().is_some()
        || collection.query().is_some()
        || collection.fragment().is_some()
        || !collection.path().ends_with('/')
    {
        return Err(Error::InvalidCreation);
    }
    let resource = collection
        .join(&format!("{uid}.ics"))
        .map_err(|_| Error::InvalidCreation)?;
    match store.upload_attempt(account_id, operation_id) {
        Ok(existing)
            if existing.state == "prepared"
                && existing.resource_url == resource.as_str()
                && mutation.state == "prepared" =>
        {
            return Ok(existing);
        }
        Ok(_) => return Err(tasks_core::Error::InvalidUploadState.into()),
        Err(tasks_core::Error::NotFound) if mutation.state == "pending" => {}
        Err(tasks_core::Error::NotFound) => return Err(Error::InvalidCreation),
        Err(error) => return Err(error.into()),
    }
    let due_date = snapshot
        .due_date
        .as_deref()
        .map(|value| {
            let date = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
                .map_err(|_| Error::InvalidCreation)?;
            if date.format("%Y-%m-%d").to_string() != value {
                return Err(Error::InvalidCreation);
            }
            Ok(date)
        })
        .transpose()?;
    let body = tasks_ical::serialize_new_task_with_details(
        &tasks_ical::NewTask {
            uid: &snapshot.uid,
            summary: &snapshot.title,
            timestamp,
            completed_at,
            priority: snapshot.priority,
            due_date,
            recurrence_rule: snapshot.recurrence_rule.as_deref(),
            description: &snapshot.description,
            parent_uid: snapshot.parent_uid.as_deref(),
        },
        &tasks_ical::NewTaskDetails {
            start_date: snapshot.start_date.as_deref(),
            status: snapshot.status.as_deref().unwrap_or(if snapshot.completed {
                "COMPLETED"
            } else {
                "NEEDS-ACTION"
            }),
            percent: snapshot
                .percent
                .unwrap_or(if snapshot.completed { 100 } else { 0 }),
            location: &snapshot.location,
            categories: snapshot
                .tags
                .split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .collect(),
            url: &snapshot.url,
            class: &snapshot.class,
        },
    )?;
    store.prepare_task_creation(account_id, operation_id, resource.as_str(), &body)?;
    Ok(store.upload_attempt(account_id, operation_id)?)
}

/// A failed projection leaves the corresponding raw resource available for diagnosis.
pub struct CapturedResource {
    pub server_reminder: Result<Option<i64>, tasks_ical::Error>,
    pub url: String,
    pub etag: String,
    pub tasks: Result<Vec<tasks_ical::Todo>, tasks_ical::Error>,
}

pub fn captured_tasks(store: &Store, list_id: &str) -> Result<Vec<CapturedResource>, Error> {
    Ok(store
        .observed_remote_resources(list_id)?
        .into_iter()
        .map(|r| CapturedResource {
            server_reminder: tasks_ical::server_reminder(&r.icalendar)
                .map(|at| at.map(|t| t.timestamp())),
            url: r.url,
            etag: r.etag,
            tasks: tasks_ical::parse_resource(&r.icalendar),
        })
        .collect())
}

/// Download and durably retain remote versions, without modifying local tasks.
/// A successful result is not proof of an atomic collection snapshot.
pub fn capture_remote_tasks(
    store: &mut Store,
    account_id: &str,
    list_id: &str,
    allow_http: bool,
    password: String,
) -> Result<usize, Error> {
    let account = store
        .accounts()?
        .into_iter()
        .find(|a| a.id == account_id)
        .ok_or(Error::AccountNotFound)?;
    let url = store.remote_list_url(account_id, list_id)?;
    let server = ServerUrl::parse(&account.server_url, allow_http)?;
    let client = CalDav::new(&server, &account.username, password)?;
    let resources = client.read_tasks(&url)?;
    let items: Vec<_> = resources
        .into_iter()
        .map(|r| RemoteResource {
            url: r.url,
            etag: r.etag,
            icalendar: r.icalendar,
        })
        .collect();
    store.record_remote_inventory(account_id, list_id, &items)?;
    reconcile_custom_statuses(store, list_id, &items)?;
    Ok(items.len())
}

// A confirmed change made in another client supersedes device-only status
// assignments. Never infer a change from a missing or unreadable resource.
fn reconcile_custom_statuses(
    store: &mut Store,
    list_id: &str,
    items: &[RemoteResource],
) -> Result<(), Error> {
    let custom = store.custom_statuses(list_id)?;
    if !custom.is_empty() {
        for item in items {
            let Ok(todos) = tasks_ical::parse_resource(&item.icalendar) else {
                continue;
            };
            for todo in todos {
                if todo.recurrence_id.is_none()
                    && custom.contains_key(&todo.uid)
                    && store.property_draft(list_id, &item.url)?.is_none()
                    && let Some(status) = todo.status.as_deref()
                    && matches!(status, "IN-PROCESS" | "COMPLETED" | "CANCELLED")
                {
                    store.set_custom_status(
                        list_id,
                        &todo.uid,
                        tasks_core::TaskFilter::from_status(status),
                    )?;
                }
            }
        }
    }
    Ok(())
}

#[test]
fn external_status_changes_supersede_custom_assignments() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store
        .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
        .unwrap();
    store.save_status(None, "Waiting").unwrap();
    let custom = store.status_definitions().unwrap()[4].filter;
    store.set_custom_status(&list, "one", custom).unwrap();
    let resource = |status: &str| {
        RemoteResource {
        url:"https://example.test/tasks/a.ics".into(),etag:"\"v1\"".into(),
        icalendar:format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSTATUS:{status}\r\nEND:VTODO\r\nEND:VCALENDAR\r\n").into_bytes(),
    }
    };
    reconcile_custom_statuses(&mut store, &list, &[resource("NEEDS-ACTION")]).unwrap();
    assert_eq!(store.custom_statuses(&list).unwrap()["one"], custom);
    reconcile_custom_statuses(&mut store, &list, &[resource("IN-PROCESS")]).unwrap();
    assert!(store.custom_statuses(&list).unwrap().is_empty());
}

pub struct ObservedTask<'a> {
    pub account_id: &'a str,
    pub list_id: &'a str,
    pub resource_url: &'a str,
    pub expected_etag: &'a str,
}
/// Apply one explicit online edit against the observed version. Uncertain writes
/// are reported for inspection and are never retried here.
pub fn edit_remote_task(
    store: &mut Store,
    observed: ObservedTask<'_>,
    edit: &tasks_ical::TaskEdit,
    allow_http: bool,
    password: String,
) -> Result<CreationOutcome, Error> {
    let ObservedTask {
        account_id,
        list_id,
        resource_url,
        expected_etag,
    } = observed;
    if store.has_remote_pending_work(account_id, list_id, resource_url)? {
        return Err(Error::ObservationChanged);
    }
    let cached = store
        .observed_remote_resources(list_id)?
        .into_iter()
        .find(|r| r.url == resource_url && r.etag == expected_etag)
        .ok_or(Error::ObservationChanged)?;
    let account = store
        .accounts()?
        .into_iter()
        .find(|a| a.id == account_id)
        .ok_or(Error::AccountNotFound)?;
    let collection = store.remote_list_url(account_id, list_id)?;
    let server = ServerUrl::parse(&account.server_url, allow_http)?;
    let client = CalDav::new(&server, &account.username, password)?;
    if !client
        .discover()?
        .into_iter()
        .any(|l| l.url == collection && l.writable == Some(true))
    {
        return Err(Error::NoWritePermission);
    }
    let current = client
        .read_resource(&collection, resource_url)?
        .ok_or(Error::ObservationChanged)?;
    if current.etag != cached.etag || current.icalendar != cached.icalendar {
        return Err(Error::ObservationChanged);
    }
    let tasks = tasks_ical::parse_resource(&cached.icalendar)?;
    if tasks.len() != 1
        || tasks[0].recurrence_id.is_some()
        || tasks[0].recurrence_rule.is_some()
        || tasks[0].has_recurrence_dates
    {
        return Err(Error::ObservationChanged);
    }
    if let tasks_ical::TaskEdit::Parent(Some(parent)) = edit {
        check_parent(client.read_tasks(&collection)?, &tasks[0].uid, parent)?;
    }
    let body = tasks_ical::edit_task(&cached.icalendar, edit)?;
    match client.update_resource(&collection, resource_url, expected_etag, &body) {
        Ok(_) => {
            let refreshed = match client.read_tasks(&collection) {
                Ok(r) => r,
                Err(_) => return Ok(CreationOutcome::NeedsReconciliation),
            };
            let items: Vec<_> = refreshed
                .into_iter()
                .map(|r| RemoteResource {
                    url: r.url,
                    etag: r.etag,
                    icalendar: r.icalendar,
                })
                .collect();
            if !items
                .iter()
                .any(|r| r.url == resource_url && r.icalendar == body)
            {
                return Ok(CreationOutcome::NeedsReconciliation);
            }
            store.record_remote_inventory(account_id, list_id, &items)?;
            Ok(CreationOutcome::Confirmed)
        }
        Err(WriteError::Conflict) => Ok(CreationOutcome::Conflict),
        Err(WriteError::Http(code)) => Ok(CreationOutcome::Rejected(code)),
        Err(_) => Ok(CreationOutcome::NeedsReconciliation),
    }
}

/// Move a standalone observed task once; uncertain responses require inspection.
pub fn move_remote_task(
    store: &mut Store,
    observed: ObservedTask<'_>,
    destination_list_id: &str,
    allow_http: bool,
    password: String,
) -> Result<CreationOutcome, Error> {
    move_task(
        store,
        observed,
        destination_list_id,
        allow_http,
        password,
        None,
    )
}

fn move_task(
    store: &mut Store,
    observed: ObservedTask<'_>,
    destination_list_id: &str,
    allow_http: bool,
    password: String,
    queued: Option<&tasks_core::PropertyDraft>,
) -> Result<CreationOutcome, Error> {
    let ObservedTask {
        account_id,
        list_id,
        resource_url,
        expected_etag,
    } = observed;
    if queued.is_none() && store.has_remote_pending_work(account_id, list_id, resource_url)? {
        return Err(Error::ObservationChanged);
    }
    let cached = store
        .observed_remote_resources(list_id)?
        .into_iter()
        .find(|r| r.url == resource_url && r.etag == expected_etag)
        .ok_or(Error::ObservationChanged)?;
    let parsed = tasks_ical::parse_resource(&cached.icalendar)?;
    if parsed.len() != 1
        || parsed[0].recurrence_id.is_some()
        || parsed[0].recurrence_rule.is_some()
        || parsed[0].has_recurrence_dates
        || !parsed[0].parent_uids.is_empty()
    {
        return Err(Error::ParentUnavailable);
    }
    if store
        .remote_local_reminder(list_id, resource_url, &parsed[0].uid)?
        .is_some()
    {
        return Err(Error::ObservationChanged);
    }
    let source_url = store.remote_list_url(account_id, list_id)?;
    let destination_url = store.remote_list_url(account_id, destination_list_id)?;
    let account = store
        .accounts()?
        .into_iter()
        .find(|a| a.id == account_id)
        .ok_or(Error::AccountNotFound)?;
    let server = ServerUrl::parse(&account.server_url, allow_http)?;
    let client = CalDav::new(&server, &account.username, password)?;
    let lists = client.discover()?;
    let source = lists
        .iter()
        .find(|l| l.url == source_url && l.can_delete == Some(true))
        .ok_or(Error::NoDeletePermission)?;
    let destination = lists
        .iter()
        .find(|l| l.url == destination_url && l.can_create == Some(true))
        .ok_or(Error::NoCreatePermission)?;
    let resources = client.read_tasks(&source_url)?;
    if !resources
        .iter()
        .any(|r| r.url == resource_url && r.etag == cached.etag && r.icalendar == cached.icalendar)
    {
        return Err(Error::ObservationChanged);
    }
    for r in &resources {
        for task in tasks_ical::parse_resource(&r.icalendar)? {
            if task.parent_uids.contains(&parsed[0].uid) {
                return Err(Error::ParentUnavailable);
            }
        }
    }
    let target = format!("{}.ics", Uuid::new_v4());
    let target_url = Url::parse(&destination_url)
        .map_err(|_| Error::ObservationChanged)?
        .join(&target)
        .map_err(|_| Error::ObservationChanged)?
        .to_string();
    if let Some(draft) = queued
        && !store.begin_property_upload(draft)?
    {
        return Err(Error::ObservationChanged);
    }
    match client.move_resource(source, resource_url, destination, &target, expected_etag) {
        Ok(()) => {
            let source_items = match client.read_tasks(&source_url) {
                Ok(v) => v,
                Err(_) => return Ok(CreationOutcome::NeedsReconciliation),
            };
            let destination_items = match client.read_tasks(&destination_url) {
                Ok(v) => v,
                Err(_) => return Ok(CreationOutcome::NeedsReconciliation),
            };
            if source_items.iter().any(|r| r.url == resource_url)
                || !destination_items
                    .iter()
                    .any(|r| r.url == target_url && r.icalendar == cached.icalendar)
            {
                return Ok(CreationOutcome::NeedsReconciliation);
            }
            let convert = |v: Vec<tasks_caldav::CalendarResource>| {
                v.into_iter()
                    .map(|r| RemoteResource {
                        url: r.url,
                        etag: r.etag,
                        icalendar: r.icalendar,
                    })
                    .collect::<Vec<_>>()
            };
            store.record_remote_inventory(account_id, list_id, &convert(source_items))?;
            store.record_remote_inventory(
                account_id,
                destination_list_id,
                &convert(destination_items),
            )?;
            Ok(CreationOutcome::Confirmed)
        }
        Err(WriteError::Conflict) => Ok(CreationOutcome::Conflict),
        Err(WriteError::Http(code)) => Ok(CreationOutcome::Rejected(code)),
        Err(_) => Ok(CreationOutcome::NeedsReconciliation),
    }
}

fn check_parent(
    resources: Vec<tasks_caldav::CalendarResource>,
    child: &str,
    parent: &str,
) -> Result<(), Error> {
    let mut graph = std::collections::HashMap::new();
    for resource in resources {
        let parsed = tasks_ical::parse_resource(&resource.icalendar)?;
        if parsed.len() != 1
            || graph
                .insert(parsed[0].uid.clone(), parsed[0].parent_uids.clone())
                .is_some()
        {
            return Err(Error::ParentUnavailable);
        }
    }
    let mut todo = vec![parent.to_owned()];
    let mut seen = std::collections::HashSet::new();
    while let Some(uid) = todo.pop() {
        if uid == child || !seen.insert(uid.clone()) {
            return Err(Error::ParentUnavailable);
        }
        todo.extend(
            graph
                .get(&uid)
                .ok_or(Error::ParentUnavailable)?
                .iter()
                .cloned(),
        );
    }
    Ok(())
}

mod properties;
pub use properties::{PropertyChange, queue_property, sync_list_properties};
