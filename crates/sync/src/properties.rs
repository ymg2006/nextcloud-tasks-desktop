use super::*;
use tasks_core::{PropertyDraft, TaskFilter};
use tasks_ical::TaskEdit;

pub enum PropertyChange {
    Edit(TaskEdit),
    Status(TaskFilter),
    Move(String),
    Reminder {
        uid: String,
        at: Option<DateTime<Utc>>,
    },
}

pub fn queue_property(
    store: &mut Store,
    observed: ObservedTask<'_>,
    change: PropertyChange,
) -> Result<(), Error> {
    let ObservedTask {
        account_id,
        list_id,
        resource_url,
        expected_etag,
    } = observed;
    let mut draft = match store.property_draft(list_id, resource_url)? {
        Some(d) if d.blocked || d.destination.is_some() => return Err(Error::ObservationChanged),
        Some(d) => d,
        None => {
            let base = store
                .observed_resource(list_id, resource_url)?
                .filter(|r| r.etag == expected_etag)
                .ok_or(Error::ObservationChanged)?;
            PropertyDraft {
                list_id: list_id.into(),
                body: base.icalendar.clone(),
                base,
                revision: String::new(),
                sent: None,
                destination: None,
                blocked: false,
            }
        }
    };
    let tasks = tasks_ical::parse_resource(&draft.body)?;
    let [task] = tasks.as_slice() else {
        return Err(Error::ObservationChanged);
    };
    if task.recurrence_id.is_some() || task.recurrence_rule.is_some() || task.has_recurrence_dates {
        return Err(Error::ObservationChanged);
    }
    let mut status = None;
    match change {
        PropertyChange::Status(filter) => {
            if task.status.as_deref().unwrap_or("NEEDS-ACTION") == filter.wire() {
                store.set_custom_status(list_id, &task.uid, filter)?;
                return Ok(());
            }
            status = Some(filter);
            draft.body =
                tasks_ical::edit_task(&draft.body, &TaskEdit::Status(filter.wire().into()))?;
        }
        PropertyChange::Edit(edit) => {
            if matches!(&edit,TaskEdit::Parent(Some(parent)) if parent==&task.uid) {
                return Err(Error::ParentUnavailable);
            }
            if matches!(edit, TaskEdit::Percent(_) | TaskEdit::Status(_)) {
                status = Some(TaskFilter::Planned)
            }
            draft.body = tasks_ical::edit_task(&draft.body, &edit)?;
        }
        PropertyChange::Reminder { uid, at } => {
            if uid != task.uid
                || store
                    .server_reminder_drafts(list_id)?
                    .iter()
                    .any(|d| d.remote_url == resource_url)
            {
                return Err(Error::ObservationChanged);
            }
            draft.body = tasks_ical::replace_server_reminder(&draft.body, at)?;
        }
        PropertyChange::Move(dest) => {
            if !task.parent_uids.is_empty()
                || store
                    .remote_local_reminder(list_id, resource_url, &task.uid)?
                    .is_some()
                || store.has_remote_pending_work(account_id, list_id, resource_url)?
            {
                return Err(Error::ObservationChanged);
            }
            draft.destination = Some(dest);
        }
    }
    store.save_property_draft(
        account_id,
        &draft,
        status.map(|filter| (task.uid.as_str(), filter)),
    )?;
    Ok(())
}

pub fn sync_list_properties(
    store: &mut Store,
    account: &str,
    list: &str,
    allow_http: bool,
    password: &str,
) -> Result<CreationBatch, Error> {
    let mut batch = CreationBatch::default();
    let collection = store.remote_list_url(account, list)?;
    let drafts: Vec<_> = store
        .property_drafts(list)?
        .into_iter()
        .filter(|d| d.list_id == list && !d.blocked)
        .collect();
    if drafts.is_empty() {
        return Ok(batch);
    }
    let user = store
        .accounts()?
        .into_iter()
        .find(|a| a.id == account)
        .ok_or(Error::AccountNotFound)?;
    let server = ServerUrl::parse(&user.server_url, allow_http)?;
    let client = CalDav::new(&server, &user.username, password.to_owned())?;
    let writable = client
        .discover()?
        .into_iter()
        .any(|l| l.url == collection && l.writable == Some(true));
    for d in drafts {
        let result = if let Some(dest) = &d.destination {
            // A MOVE with a lost response must never be resubmitted blindly.
            if d.sent.is_some() {
                Ok(CreationOutcome::Conflict)
            } else {
                move_task(
                    store,
                    ObservedTask {
                        account_id: account,
                        list_id: list,
                        resource_url: &d.base.url,
                        expected_etag: &d.base.etag,
                    },
                    dest,
                    allow_http,
                    password.to_owned(),
                    Some(&d),
                )
            }
        } else if writable {
            upload(store, account, &client, &collection, &d)
        } else {
            Err(Error::NoWritePermission)
        };
        match result {
            Ok(CreationOutcome::Confirmed) => {
                if d.destination.is_some() {
                    store.confirm_move(&d.revision)?
                }
                batch.confirmed += 1;
            }
            Ok(CreationOutcome::NeedsReconciliation) if d.destination.is_none() => {
                batch.unresolved += 1
            }
            Ok(_)
            | Err(
                Error::ParentUnavailable
                | Error::ObservationChanged
                | Error::NoWritePermission
                | Error::NoCreatePermission
                | Error::NoDeletePermission,
            ) => {
                store.block_property(&d)?;
                batch.unresolved += 1;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(batch)
}

fn upload(
    store: &mut Store,
    account: &str,
    client: &CalDav,
    collection: &str,
    d: &PropertyDraft,
) -> Result<CreationOutcome, Error> {
    let url = &d.base.url;
    let Some(current) = client.read_resource(collection, url)? else {
        return Ok(CreationOutcome::Conflict);
    };
    let confirm = |store: &mut Store, item: tasks_caldav::CalendarResource| -> Result<_, Error> {
        let resource = RemoteResource {
            url: item.url,
            etag: item.etag,
            icalendar: item.icalendar,
        };
        store.record_remote_resources(account, &d.list_id, std::slice::from_ref(&resource))?;
        store.confirm_property(d, &resource)?;
        Ok(CreationOutcome::Confirmed)
    };
    if current.icalendar == d.body || d.sent.as_ref() == Some(&current.icalendar) {
        return confirm(store, current);
    }
    if current.etag != d.base.etag || current.icalendar != d.base.icalendar {
        return Ok(CreationOutcome::Conflict);
    }
    let tasks = tasks_ical::parse_resource(&d.body)?;
    let [task] = tasks.as_slice() else {
        return Err(Error::ObservationChanged);
    };
    if let Some(parent) = task.parent_uids.first() {
        check_parent(client.read_tasks(collection)?, &task.uid, parent)?;
    }
    if !store.begin_property_upload(d)? {
        return Ok(CreationOutcome::NeedsReconciliation);
    }
    match client.update_resource(collection, url, &current.etag, &d.body) {
        Ok(_) => {
            if let Some(item) = client.read_resource(collection, url)?
                && item.icalendar == d.body
            {
                confirm(store, item)
            } else {
                Ok(CreationOutcome::NeedsReconciliation)
            }
        }
        Err(WriteError::Conflict) => Ok(CreationOutcome::Conflict),
        Err(WriteError::Http(code)) => Ok(CreationOutcome::Rejected(code)),
        Err(_) => Ok(CreationOutcome::NeedsReconciliation),
    }
}
