//! Local persistence primitives. No network synchronization is implemented yet.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use thiserror::Error;
use uuid::Uuid;

mod property;
pub use property::PropertyDraft;
mod server_reminder;
pub use server_reminder::{ServerReminderDraft, ServerReminderInput};

#[derive(Debug, Error)]
pub enum Error {
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("title must not be empty")]
    EmptyTitle,
    #[error("entity not found")]
    NotFound,
    #[error("database schema version {0} is newer than this application supports")]
    NewerSchema(i64),
    #[error("Enter a unique status name of up to 32 characters.")]
    InvalidStatusName,
    #[error("invalid remote resource")]
    InvalidRemoteResource,
    #[error("the server returned different bytes for the same resource ETag")]
    InconsistentRemoteResource,
    #[error("upload attempt is not in the required state or its dependency is unavailable")]
    InvalidUploadState,
    #[error("invalid page size or offset")]
    InvalidPage,
    #[error("this action is unavailable without remote list permission")]
    RemotePermissionsUnknown,
    #[error("task changed locally; reload it before editing")]
    StaleTask,
    #[error("remove or move the task's subtasks first")]
    HasSubtasks,
    #[error(
        "account has pending changes or local-only data; synchronize or preserve it before removal"
    )]
    AccountHasLocalChanges,
    #[error("This account is already connected. Choose Sign in again to reconnect.")]
    DuplicateAccount,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TaskFilter {
    #[default]
    All,
    Doing,
    Planned,
    Done,
    Cancelled,
    Custom(i64),
}
impl TaskFilter {
    pub fn from_status(s: &str) -> Self {
        match s.to_ascii_uppercase().as_str() {
            "COMPLETED" => Self::Done,
            "IN-PROCESS" => Self::Doing,
            "CANCELLED" => Self::Cancelled,
            _ => Self::Planned,
        }
    }
    pub fn wire(self) -> &'static str {
        match self {
            Self::Done => "COMPLETED",
            Self::Doing => "IN-PROCESS",
            Self::Cancelled => "CANCELLED",
            _ => "NEEDS-ACTION",
        }
    }
    fn id(self) -> i64 {
        match self {
            Self::All => 0,
            Self::Planned => 1,
            Self::Doing => 2,
            Self::Done => 3,
            Self::Cancelled => 4,
            Self::Custom(id) => id,
        }
    }
    fn from_id(id: i64) -> Self {
        match id {
            1 => Self::Planned,
            2 => Self::Doing,
            3 => Self::Done,
            4 => Self::Cancelled,
            _ => Self::Custom(id),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusDefinition {
    pub filter: TaskFilter,
    pub name: String,
}
impl StatusDefinition {
    pub fn defaults() -> Vec<Self> {
        [
            (TaskFilter::Planned, "Planned"),
            (TaskFilter::Doing, "Doing"),
            (TaskFilter::Done, "Done"),
            (TaskFilter::Cancelled, "Cancelled"),
        ]
        .into_iter()
        .map(|(filter, name)| Self {
            filter,
            name: name.into(),
        })
        .collect()
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub workflow_status: TaskFilter,
    pub id: String,
    pub list_id: String,
    pub title: String,
    pub completed: bool,
    pub priority: u8,
    /// An all-day due date in ISO YYYY-MM-DD format, if set locally.
    pub due_date: Option<String>,
    pub recurrence_rule: Option<String>,
    pub description: String,
    pub parent_id: Option<String>,
    pub parent_remote_url: Option<String>,
    pub local_reminder_at: Option<i64>,
}

/// Details retained for tasks in local-only lists.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TaskDetails {
    pub start_date: Option<String>,
    pub status: String,
    pub percent: u8,
    pub location: String,
    pub tags: String,
    pub url: String,
    pub class: String,
    pub parent_id: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct RelatedTask {
    pub id: String,
    pub title: String,
    pub is_parent: bool,
    pub offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalReminder {
    pub task_id: String,
    pub list_id: String,
    pub list_title: String,
    pub title: String,
    pub fire_at: i64,
    pub revision: i64,
    pub remote_url: Option<String>,
    pub uid: String,
    pub remote_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReminderTarget {
    pub list_id: String,
    pub task_id: Option<String>,
    pub remote_url: Option<String>,
    pub uid: String,
}

#[derive(Debug, Clone)]
pub struct ReminderGuard {
    pub id: String,
    pub revision: i64,
    pub uid: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotificationSettings {
    pub enabled: bool,
    pub privacy_mode: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub server_url: String,
    pub username: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskList {
    pub id: String,
    pub account_id: String,
    pub title: String,
    pub local_only: bool,
    pub can_create: Option<bool>,
    pub writable: Option<bool>,
    pub can_delete: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSummaryDraft {
    pub id: String,
    pub list_id: String,
    pub remote_url: String,
    pub base: RemoteResource,
    pub summary: String,
    pub revision: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCompletionDraft {
    pub id: String,
    pub list_id: String,
    pub remote_url: String,
    pub base: RemoteResource,
    /// UTC iCalendar timestamp, or None for reopening.
    pub completed_at: Option<String>,
    pub revision: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePriorityDraft {
    pub id: String,
    pub list_id: String,
    pub remote_url: String,
    pub base: RemoteResource,
    pub priority: u8,
    pub revision: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteDueDateDraft {
    pub id: String,
    pub list_id: String,
    pub remote_url: String,
    pub base: RemoteResource,
    pub due_date: Option<String>,
    pub revision: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteDescriptionDraft {
    pub id: String,
    pub list_id: String,
    pub remote_url: String,
    pub base: RemoteResource,
    pub description: String,
    pub revision: i64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RemoteUpdateKind {
    Summary,
    Completion,
    Priority,
    DueDate,
    Description,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteDeletionDraft {
    pub id: String,
    pub list_id: String,
    pub remote_url: String,
    pub base: RemoteResource,
    pub state: String,
    pub observation: Option<DeletionObservation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletionObservation {
    pub id: String,
    pub status: String,
    pub observed_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingMutation {
    pub id: String,
    pub entity_id: String,
    pub kind: String,
    pub payload: Option<String>,
    pub base_etag: Option<String>,
    pub depends_on_entity: Option<String>,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteResource {
    pub url: String,
    pub etag: String,
    pub icalendar: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadAttempt {
    pub operation_id: String,
    pub resource_url: String,
    pub body: Vec<u8>,
    pub state: String,
    pub if_match: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncConflict {
    pub operation_id: String,
    pub entity_id: String,
    pub reason: String,
    pub local_payload: String,
    pub local_body: Vec<u8>,
    pub remote_url: String,
    pub remote_etag: String,
    pub remote_body: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SummaryResolution {
    UseServer,
    KeepLocal,
}

pub struct Store {
    db: Connection,
}

type ListRegistration<'a> = (&'a str, &'a str, Option<bool>, Option<bool>, Option<bool>);

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        Self::initialize(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Self, Error> {
        Self::initialize(Connection::open_in_memory()?)
    }

    fn initialize(mut db: Connection) -> Result<Self, Error> {
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        db.execute_batch(
            "PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;",
        )?;
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > 34 {
            return Err(Error::NewerSchema(version));
        }
        if version == 0 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("schema.sql"))?;
            tx.pragma_update(None, "user_version", 1)?;
            tx.commit()?;
        }
        if version < 2 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_2.sql"))?;
            tx.pragma_update(None, "user_version", 2)?;
            tx.commit()?;
        }
        if version < 3 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_3.sql"))?;
            tx.pragma_update(None, "user_version", 3)?;
            tx.commit()?;
        }
        if version < 4 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_4.sql"))?;
            tx.pragma_update(None, "user_version", 4)?;
            tx.commit()?;
        }
        if version < 5 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_5.sql"))?;
            tx.pragma_update(None, "user_version", 5)?;
            tx.commit()?;
        }
        if version < 6 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_6.sql"))?;
            tx.pragma_update(None, "user_version", 6)?;
            tx.commit()?;
        }
        if version < 7 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_7.sql"))?;
            tx.pragma_update(None, "user_version", 7)?;
            tx.commit()?;
        }
        if version < 8 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_8.sql"))?;
            tx.pragma_update(None, "user_version", 8)?;
            tx.commit()?;
        }
        if version < 9 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_9.sql"))?;
            tx.pragma_update(None, "user_version", 9)?;
            tx.commit()?;
        }
        if version < 10 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_10.sql"))?;
            tx.pragma_update(None, "user_version", 10)?;
            tx.commit()?;
        }
        if version < 11 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_11.sql"))?;
            tx.pragma_update(None, "user_version", 11)?;
            tx.commit()?;
        }
        if version < 12 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_12.sql"))?;
            tx.pragma_update(None, "user_version", 12)?;
            tx.commit()?;
        }
        if version < 13 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_13.sql"))?;
            tx.pragma_update(None, "user_version", 13)?;
            tx.commit()?;
        }
        if version < 14 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_14.sql"))?;
            tx.pragma_update(None, "user_version", 14)?;
            tx.commit()?;
        }
        if version < 15 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_15.sql"))?;
            tx.pragma_update(None, "user_version", 15)?;
            tx.commit()?;
        }
        if version < 16 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_16.sql"))?;
            tx.pragma_update(None, "user_version", 16)?;
            tx.commit()?;
        }
        if version < 17 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_17.sql"))?;
            tx.pragma_update(None, "user_version", 17)?;
            tx.commit()?;
        }
        if version < 18 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_18.sql"))?;
            tx.pragma_update(None, "user_version", 18)?;
            tx.commit()?;
        }
        if version < 19 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_19.sql"))?;
            tx.pragma_update(None, "user_version", 19)?;
            tx.commit()?;
        }
        if version < 20 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_20.sql"))?;
            tx.pragma_update(None, "user_version", 20)?;
            tx.commit()?;
        }
        if version < 21 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_21.sql"))?;
            tx.pragma_update(None, "user_version", 21)?;
            tx.commit()?;
        }
        if version < 22 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_22.sql"))?;
            tx.pragma_update(None, "user_version", 22)?;
            tx.commit()?;
        }
        if version < 23 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_23.sql"))?;
            tx.pragma_update(None, "user_version", 23)?;
            tx.commit()?;
        }
        if version < 24 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_24.sql"))?;
            tx.pragma_update(None, "user_version", 24)?;
            tx.commit()?;
        }
        if version < 25 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_25.sql"))?;
            tx.pragma_update(None, "user_version", 25)?;
            tx.commit()?;
        }
        if version < 26 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_26.sql"))?;
            tx.pragma_update(None, "user_version", 26)?;
            tx.commit()?;
        }
        if version < 27 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_27.sql"))?;
            tx.pragma_update(None, "user_version", 27)?;
            tx.commit()?;
        }
        if version < 28 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_28.sql"))?;
            tx.pragma_update(None, "user_version", 28)?;
            tx.commit()?;
        }
        if version < 29 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_29.sql"))?;
            tx.pragma_update(None, "user_version", 29)?;
            tx.commit()?;
        }
        if version < 30 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_30.sql"))?;
            tx.pragma_update(None, "user_version", 30)?;
            tx.commit()?;
        }
        if version < 31 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_31.sql"))?;
            tx.pragma_update(None, "user_version", 31)?;
            tx.commit()?;
        }
        if version < 32 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_32.sql"))?;
            tx.pragma_update(None, "user_version", 32)?;
            tx.commit()?;
        }
        if version < 33 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_33.sql"))?;
            tx.pragma_update(None, "user_version", 33)?;
            tx.commit()?;
        }
        if version < 34 {
            let tx = db.transaction()?;
            tx.execute_batch(include_str!("migration_34.sql"))?;
            tx.pragma_update(None, "user_version", 34)?;
            tx.commit()?;
        }
        Ok(Self { db })
    }

    /// Compare only on the same connection. SQLite tracks writes by other
    /// connections separately from changes made through this store.
    pub fn change_stamp(&self) -> Result<(u64, i64), Error> {
        Ok((
            self.db.total_changes(),
            self.db
                .pragma_query_value(None, "data_version", |r| r.get(0))?,
        ))
    }

    pub fn notification_settings(&self) -> Result<NotificationSettings, Error> {
        Ok(self.db.query_row(
            "SELECT enabled, privacy_mode FROM notification_settings WHERE id=1",
            [],
            |r| {
                Ok(NotificationSettings {
                    enabled: r.get(0)?,
                    privacy_mode: r.get(1)?,
                })
            },
        )?)
    }

    pub fn set_notification_settings(
        &mut self,
        settings: NotificationSettings,
    ) -> Result<(), Error> {
        self.db.execute(
            "UPDATE notification_settings SET enabled=?1, privacy_mode=?2 WHERE id=1",
            params![settings.enabled, settings.privacy_mode],
        )?;
        Ok(())
    }

    /// Creates a local account identity. Credentials must never be passed here.
    pub fn create_account(&mut self, server_url: &str, username: &str) -> Result<String, Error> {
        let id = self.account_id(server_url, username)?;
        self.insert_account(&id, server_url, username)?;
        Ok(id)
    }

    /// Scope vault keys to this profile so independent installations never share credentials.
    pub fn account_id(&self, server_url: &str, username: &str) -> Result<String, Error> {
        let namespace: [u8; 16] =
            self.db
                .query_row("SELECT namespace FROM account_namespace", [], |row| {
                    row.get(0)
                })?;
        let key = format!(
            "{}\0{}",
            server_url.trim_end_matches('/'),
            username.trim().to_ascii_lowercase()
        );
        Ok(Uuid::new_v5(&Uuid::from_bytes(namespace), key.as_bytes()).to_string())
    }

    pub fn set_signed_out(&mut self, id: &str, signed_out: bool) -> Result<(), Error> {
        if self.db.execute(
            "UPDATE accounts SET signed_out=?2 WHERE id=?1 AND signed_out<>?2",
            params![id, signed_out],
        )? != 1
        {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    /// The caller can allocate an identity before storing its credential in the OS vault.
    pub fn insert_account(
        &mut self,
        id: &str,
        server_url: &str,
        username: &str,
    ) -> Result<(), Error> {
        // Check and insert in one SQLite write statement, including when two
        // sign-in workers finish together. Preserve any legacy duplicate rows.
        let inserted = self.db.execute(
            "INSERT INTO accounts(id,server_url,username)
             SELECT ?1,?2,?3 WHERE NOT EXISTS (
               SELECT 1 FROM accounts WHERE rtrim(server_url,'/')=rtrim(?2,'/')
               AND trim(username)=trim(?3) COLLATE NOCASE
             )",
            params![id, server_url, username],
        )?;
        if inserted == 0 {
            return Err(Error::DuplicateAccount);
        }
        Ok(())
    }

    pub fn accounts(&self) -> Result<Vec<Account>, Error> {
        self.accounts_by_state(false)
    }

    pub fn accounts_by_state(&self, signed_out: bool) -> Result<Vec<Account>, Error> {
        let mut statement = self.db.prepare(
            "SELECT id,server_url,username FROM accounts WHERE signed_out=?1 ORDER BY rowid",
        )?;
        let rows = statement.query_map([signed_out], |r| {
            Ok(Account {
                id: r.get(0)?,
                server_url: r.get(1)?,
                username: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Validate removal without discarding pending changes or local-only data.
    pub fn check_account_removal(&self, account_id: &str) -> Result<(), Error> {
        ensure_account_removable(&self.db, account_id)
    }

    /// Capture the exact device-local reminders that a user may choose to discard.
    pub fn account_local_reminders(
        &self,
        account_id: &str,
    ) -> Result<Vec<(String, i64, i64)>, Error> {
        account_reminder_snapshot(&self.db, account_id)
    }

    /// Discard only the confirmed snapshot; concurrent edits require confirmation again.
    pub fn clear_account_local_reminders(
        &mut self,
        account_id: &str,
        expected: &[(String, i64, i64)],
    ) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if account_reminder_snapshot(&tx, account_id)? != expected {
            return Err(Error::StaleTask);
        }
        tx.execute("DELETE FROM local_reminders WHERE task_id IN (SELECT t.id FROM tasks t JOIN task_lists l ON l.id=t.list_id WHERE l.account_id=?1)", [account_id])?;
        tx.execute("DELETE FROM remote_local_reminders WHERE list_id IN (SELECT id FROM task_lists WHERE account_id=?1)", [account_id])?;
        tx.commit()?;
        Ok(())
    }

    /// Remove one clean account and its cached metadata atomically.
    pub fn remove_clean_account(&mut self, account_id: &str) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure_account_removable(&tx, account_id)?;
        tx.execute("DELETE FROM remote_deletion_observations WHERE operation_id IN (SELECT id FROM mutation_queue WHERE account_id=?1)", [account_id])?;
        tx.execute(
            "DELETE FROM sync_conflicts WHERE account_id=?1",
            [account_id],
        )?;
        tx.execute(
            "DELETE FROM upload_attempts WHERE account_id=?1",
            [account_id],
        )?;
        tx.execute(
            "DELETE FROM remote_deletion_drafts WHERE account_id=?1",
            [account_id],
        )?;
        tx.execute(
            "DELETE FROM remote_priority_drafts WHERE account_id=?1",
            [account_id],
        )?;
        tx.execute(
            "DELETE FROM remote_due_date_drafts WHERE account_id=?1",
            [account_id],
        )?;
        tx.execute(
            "DELETE FROM remote_completion_drafts WHERE account_id=?1",
            [account_id],
        )?;
        tx.execute(
            "DELETE FROM remote_summary_drafts WHERE account_id=?1",
            [account_id],
        )?;
        tx.execute(
            "DELETE FROM remote_description_drafts WHERE account_id=?1",
            [account_id],
        )?;
        tx.execute("DELETE FROM remote_inventory_items WHERE list_id IN (SELECT id FROM task_lists WHERE account_id=?1)", [account_id])?;
        tx.execute("DELETE FROM remote_inventory WHERE list_id IN (SELECT id FROM task_lists WHERE account_id=?1)", [account_id])?;
        tx.execute("DELETE FROM remote_resource_heads WHERE list_id IN (SELECT id FROM task_lists WHERE account_id=?1)", [account_id])?;
        tx.execute("DELETE FROM remote_resource_versions WHERE list_id IN (SELECT id FROM task_lists WHERE account_id=?1)", [account_id])?;
        tx.execute("DELETE FROM local_reminders WHERE task_id IN (SELECT t.id FROM tasks t JOIN task_lists l ON l.id=t.list_id WHERE l.account_id=?1)", [account_id])?;
        tx.execute("DELETE FROM remote_local_reminders WHERE list_id IN (SELECT id FROM task_lists WHERE account_id=?1)", [account_id])?;
        tx.execute(
            "DELETE FROM tasks WHERE list_id IN (SELECT id FROM task_lists WHERE account_id=?1)",
            [account_id],
        )?;
        tx.execute("DELETE FROM task_lists WHERE account_id=?1", [account_id])?;
        tx.execute(
            "DELETE FROM mutation_queue WHERE account_id=?1",
            [account_id],
        )?;
        tx.execute("DELETE FROM accounts WHERE id=?1", [account_id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn lists(&self, account_id: &str) -> Result<Vec<TaskList>, Error> {
        let mut statement = self.db.prepare(
            "SELECT id,account_id,title,remote_url IS NULL,can_create,writable,can_delete FROM task_lists WHERE account_id=?1 ORDER BY rowid",
        )?;
        let rows = statement.query_map([account_id], |r| {
            Ok(TaskList {
                id: r.get(0)?,
                account_id: r.get(1)?,
                title: r.get(2)?,
                local_only: r.get(3)?,
                can_create: r.get(4)?,
                writable: r.get(5)?,
                can_delete: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn create_list(&mut self, account_id: &str, title: &str) -> Result<String, Error> {
        validate_title(title)?;
        let id = Uuid::new_v4().to_string();
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO task_lists(id,account_id,title) VALUES(?1,?2,?3)",
            params![id, account_id, title],
        )?;
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,payload,state) VALUES(?1,?2,?3,'create_list',json_object('id',?3,'title',?4),'pending')", params![Uuid::new_v4().to_string(), account_id, id, title])?;
        tx.commit()?;
        Ok(id)
    }

    /// Register a discovered remote list without creating an upload mutation.
    /// Existing local data and names are retained on repeated discovery.
    pub fn register_remote_list(
        &mut self,
        account_id: &str,
        remote_url: &str,
        title: &str,
    ) -> Result<String, Error> {
        Ok(self
            .register_remote_lists(account_id, &[(remote_url, title)])?
            .remove(0))
    }

    /// Atomically register one complete discovery response. No missing list is deleted.
    pub fn register_remote_lists(
        &mut self,
        account_id: &str,
        lists: &[(&str, &str)],
    ) -> Result<Vec<String>, Error> {
        let lists: Vec<_> = lists
            .iter()
            .map(|(url, title)| (*url, *title, None, None, None))
            .collect();
        self.register_remote_lists_inner(account_id, &lists, false)
    }

    /// Persist the latest discovered creation permissions with the list identities.
    pub fn register_discovered_lists(
        &mut self,
        account_id: &str,
        lists: &[(&str, &str, Option<bool>, Option<bool>)],
    ) -> Result<Vec<String>, Error> {
        let lists: Vec<_> = lists
            .iter()
            .map(|(url, title, create, write)| (*url, *title, *create, *write, None))
            .collect();
        self.register_remote_lists_inner(account_id, &lists, true)
    }

    pub fn register_discovered_lists_with_delete(
        &mut self,
        account_id: &str,
        lists: &[ListRegistration<'_>],
    ) -> Result<Vec<String>, Error> {
        self.register_remote_lists_inner(account_id, lists, true)
    }

    fn register_remote_lists_inner(
        &mut self,
        account_id: &str,
        lists: &[ListRegistration<'_>],
        update_permissions: bool,
    ) -> Result<Vec<String>, Error> {
        for (remote_url, title, _, _, _) in lists {
            validate_title(title)?;
            if remote_url.is_empty() {
                return Err(Error::InvalidRemoteResource);
            }
        }
        let tx = self.db.transaction()?;
        let mut ids = Vec::with_capacity(lists.len());
        for (remote_url, title, can_create, writable, can_delete) in lists {
            // An indeterminate MKCALENDAR may already have created this URL.
            // Keep the local identity intact until the user reviews it.
            let unresolved: Option<String> = tx.query_row("SELECT q.entity_id FROM mutation_queue q JOIN upload_attempts a ON a.operation_id=q.id JOIN task_lists l ON l.id=q.entity_id WHERE q.account_id=?1 AND q.kind='create_list' AND q.state IN ('unknown','acknowledged') AND a.account_id=q.account_id AND a.state='unknown' AND a.resource_url=?2 AND l.account_id=q.account_id AND l.remote_url IS NULL LIMIT 1", params![account_id,remote_url], |r| r.get(0)).optional()?;
            if let Some(id) = unresolved {
                ids.push(id);
                continue;
            }
            let existing: Option<String> = tx
                .query_row(
                    "SELECT id FROM task_lists WHERE account_id=?1 AND remote_url=?2",
                    params![account_id, remote_url],
                    |r| r.get(0),
                )
                .optional()?;
            let id = if let Some(id) = existing {
                id
            } else {
                let id = Uuid::new_v4().to_string();
                tx.execute(
                    "INSERT INTO task_lists(id,account_id,title,remote_url) VALUES(?1,?2,?3,?4)",
                    params![id, account_id, title, remote_url],
                )?;
                id
            };
            if update_permissions {
                tx.execute(
                    "UPDATE task_lists SET can_create=?1,writable=?2,can_delete=?3 WHERE id=?4",
                    params![can_create, writable, can_delete, id],
                )?;
            }
            ids.push(id);
        }
        tx.commit()?;
        Ok(ids)
    }

    pub fn remote_list_url(&self, account_id: &str, list_id: &str) -> Result<String, Error> {
        self.db.query_row("SELECT remote_url FROM task_lists WHERE id=?1 AND account_id=?2 AND remote_url IS NOT NULL", params![list_id,account_id], |r| r.get(0)).optional()?.ok_or(Error::NotFound)
    }

    /// Append immutable server versions; never update local task or queue rows.
    /// Incomplete fetches must not be passed to this method as a successful batch.
    pub fn record_remote_resources(
        &mut self,
        account_id: &str,
        list_id: &str,
        resources: &[RemoteResource],
    ) -> Result<(), Error> {
        self.record_remote_resources_inner(account_id, list_id, resources, false)
    }

    /// Record a complete observed inventory atomically, retaining all prior versions.
    /// An inventory is an observation, not an atomic snapshot of the remote server.
    pub fn record_remote_inventory(
        &mut self,
        account_id: &str,
        list_id: &str,
        resources: &[RemoteResource],
    ) -> Result<(), Error> {
        self.record_remote_resources_inner(account_id, list_id, resources, true)
    }

    fn record_remote_resources_inner(
        &mut self,
        account_id: &str,
        list_id: &str,
        resources: &[RemoteResource],
        inventory: bool,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let exists: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM task_lists WHERE id=?1 AND account_id=?2 AND remote_url IS NOT NULL)", params![list_id,account_id], |r| r.get(0))?;
        if !exists {
            return Err(Error::NotFound);
        }
        if inventory {
            tx.execute(
                "INSERT OR IGNORE INTO remote_inventory(list_id) VALUES(?1)",
                [list_id],
            )?;
            tx.execute(
                "DELETE FROM remote_inventory_items WHERE list_id=?1",
                [list_id],
            )?;
        }
        for item in resources {
            if item.url.is_empty() || item.etag.is_empty() || item.icalendar.is_empty() {
                return Err(Error::InvalidRemoteResource);
            }
            let previous: Option<Vec<u8>> = tx.query_row("SELECT icalendar FROM remote_resource_versions WHERE list_id=?1 AND remote_url=?2 AND etag=?3", params![list_id,item.url,item.etag], |r| r.get(0)).optional()?;
            match previous {
                Some(bytes) if bytes != item.icalendar => {
                    return Err(Error::InconsistentRemoteResource);
                }
                Some(_) => {}
                None => {
                    tx.execute("INSERT INTO remote_resource_versions(list_id,remote_url,etag,icalendar) VALUES(?1,?2,?3,?4)", params![list_id,item.url,item.etag,item.icalendar])?;
                }
            }
            tx.execute("INSERT INTO remote_resource_heads(list_id,remote_url,version_sequence) SELECT list_id,remote_url,sequence FROM remote_resource_versions WHERE list_id=?1 AND remote_url=?2 AND etag=?3 ON CONFLICT(list_id,remote_url) DO UPDATE SET version_sequence=excluded.version_sequence", params![list_id,item.url,item.etag])?;
            if inventory {
                tx.execute("INSERT INTO remote_inventory_items(list_id,remote_url,version_sequence) SELECT list_id,remote_url,sequence FROM remote_resource_versions WHERE list_id=?1 AND remote_url=?2 AND etag=?3", params![list_id,item.url,item.etag])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Return the last observed inventory; older databases fall back to retained heads.
    pub fn observed_remote_resources(&self, list_id: &str) -> Result<Vec<RemoteResource>, Error> {
        let has_inventory: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?1)",
            [list_id],
            |r| r.get(0),
        )?;
        if !has_inventory {
            return self.current_remote_resources(list_id);
        }
        let mut statement = self.db.prepare("SELECT v.remote_url,v.etag,v.icalendar FROM remote_inventory_items i JOIN remote_resource_versions v ON v.sequence=i.version_sequence WHERE i.list_id=?1 ORDER BY v.remote_url")?;
        let rows = statement.query_map([list_id], |r| {
            Ok(RemoteResource {
                url: r.get(0)?,
                etag: r.get(1)?,
                icalendar: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Durable local overlays retain the immutable server version on which editing began.
    pub fn remote_summary_drafts(&self, list_id: &str) -> Result<Vec<RemoteSummaryDraft>, Error> {
        let mut statement = self.db.prepare("SELECT d.id,d.list_id,d.remote_url,v.etag,v.icalendar,d.summary,d.revision FROM remote_summary_drafts d JOIN remote_resource_versions v ON v.sequence=d.base_sequence WHERE d.list_id=?1 ORDER BY d.rowid")?;
        let rows = statement.query_map([list_id], |r| {
            let url: String = r.get(2)?;
            Ok(RemoteSummaryDraft {
                id: r.get(0)?,
                list_id: r.get(1)?,
                remote_url: url.clone(),
                base: RemoteResource {
                    url,
                    etag: r.get(3)?,
                    icalendar: r.get(4)?,
                },
                summary: r.get(5)?,
                revision: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn remote_description_drafts(
        &self,
        list_id: &str,
    ) -> Result<Vec<RemoteDescriptionDraft>, Error> {
        let mut statement = self.db.prepare("SELECT d.id,d.list_id,d.remote_url,v.etag,v.icalendar,d.description,d.revision FROM remote_description_drafts d JOIN remote_resource_versions v ON v.sequence=d.base_sequence WHERE d.list_id=?1 ORDER BY d.rowid")?;
        let rows = statement.query_map([list_id], |r| {
            let url: String = r.get(2)?;
            Ok(RemoteDescriptionDraft {
                id: r.get(0)?,
                list_id: r.get(1)?,
                remote_url: url.clone(),
                base: RemoteResource {
                    url,
                    etag: r.get(3)?,
                    icalendar: r.get(4)?,
                },
                description: r.get(5)?,
                revision: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn remote_completion_drafts(
        &self,
        list_id: &str,
    ) -> Result<Vec<RemoteCompletionDraft>, Error> {
        let mut statement = self.db.prepare("SELECT d.id,d.list_id,d.remote_url,v.etag,v.icalendar,d.completed_at,d.revision FROM remote_completion_drafts d JOIN remote_resource_versions v ON v.sequence=d.base_sequence WHERE d.list_id=?1 ORDER BY d.rowid")?;
        let rows = statement.query_map([list_id], |r| {
            let url: String = r.get(2)?;
            Ok(RemoteCompletionDraft {
                id: r.get(0)?,
                list_id: r.get(1)?,
                remote_url: url.clone(),
                base: RemoteResource {
                    url,
                    etag: r.get(3)?,
                    icalendar: r.get(4)?,
                },
                completed_at: r.get(5)?,
                revision: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn remote_priority_drafts(&self, list_id: &str) -> Result<Vec<RemotePriorityDraft>, Error> {
        let mut statement = self.db.prepare("SELECT d.id,d.list_id,d.remote_url,v.etag,v.icalendar,d.priority,d.revision FROM remote_priority_drafts d JOIN remote_resource_versions v ON v.sequence=d.base_sequence WHERE d.list_id=?1 ORDER BY d.rowid")?;
        let rows = statement.query_map([list_id], |r| {
            let url: String = r.get(2)?;
            Ok(RemotePriorityDraft {
                id: r.get(0)?,
                list_id: r.get(1)?,
                remote_url: url.clone(),
                base: RemoteResource {
                    url,
                    etag: r.get(3)?,
                    icalendar: r.get(4)?,
                },
                priority: r.get(5)?,
                revision: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn remote_due_date_drafts(&self, list_id: &str) -> Result<Vec<RemoteDueDateDraft>, Error> {
        let mut statement = self.db.prepare("SELECT d.id,d.list_id,d.remote_url,v.etag,v.icalendar,d.due_date,d.revision FROM remote_due_date_drafts d JOIN remote_resource_versions v ON v.sequence=d.base_sequence WHERE d.list_id=?1 ORDER BY d.rowid")?;
        let rows = statement.query_map([list_id], |r| {
            let url: String = r.get(2)?;
            Ok(RemoteDueDateDraft {
                id: r.get(0)?,
                list_id: r.get(1)?,
                remote_url: url.clone(),
                base: RemoteResource {
                    url,
                    etag: r.get(3)?,
                    icalendar: r.get(4)?,
                },
                due_date: r.get(5)?,
                revision: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn remote_deletion_drafts(&self, list_id: &str) -> Result<Vec<RemoteDeletionDraft>, Error> {
        let mut statement = self.db.prepare("SELECT d.id,d.list_id,d.remote_url,v.etag,v.icalendar,q.state,o.observation_id,o.status,o.observed_at FROM remote_deletion_drafts d JOIN remote_resource_versions v ON v.sequence=d.base_sequence JOIN mutation_queue q ON q.id=d.id LEFT JOIN remote_deletion_observations o ON o.operation_id=d.id AND o.accepted_at IS NULL WHERE d.list_id=?1 ORDER BY d.rowid")?;
        let rows = statement.query_map([list_id], |r| {
            let url: String = r.get(2)?;
            Ok(RemoteDeletionDraft {
                id: r.get(0)?,
                list_id: r.get(1)?,
                remote_url: url.clone(),
                base: RemoteResource {
                    url,
                    etag: r.get(3)?,
                    icalendar: r.get(4)?,
                },
                state: r.get(5)?,
                observation: match r.get::<_, Option<String>>(6)? {
                    Some(id) => Some(DeletionObservation {
                        id,
                        status: r.get(7)?,
                        observed_at: r.get(8)?,
                    }),
                    None => None,
                },
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Queue removal without discarding any other local drafts or mutations.
    pub fn queue_remote_deletion(
        &mut self,
        account_id: &str,
        list_id: &str,
        remote_url: &str,
        expected_etag: &str,
    ) -> Result<String, Error> {
        if !is_strong_etag(expected_etag) {
            return Err(Error::InvalidRemoteResource);
        }
        let tx = self.db.transaction()?;
        let allowed: Option<bool> = tx.query_row("SELECT can_delete FROM task_lists WHERE id=?1 AND account_id=?2 AND remote_url IS NOT NULL", params![list_id,account_id], |r| r.get(0)).optional()?.ok_or(Error::NotFound)?;
        if allowed != Some(true) {
            return Err(Error::RemotePermissionsUnknown);
        }
        let observed: Option<(i64,String)> = tx.query_row("SELECT v.sequence,v.etag FROM remote_resource_versions v WHERE v.list_id=?1 AND v.remote_url=?2 AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?1) AND v.sequence=(SELECT version_sequence FROM remote_inventory_items WHERE list_id=?1 AND remote_url=?2)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?1) AND v.sequence=(SELECT version_sequence FROM remote_resource_heads WHERE list_id=?1 AND remote_url=?2)))", params![list_id,remote_url], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
        let (base_sequence, etag) = observed.ok_or(Error::StaleTask)?;
        if etag != expected_etag {
            return Err(Error::StaleTask);
        }
        let has_local_changes: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM property_drafts WHERE list_id=?1 AND remote_url=?2 UNION ALL SELECT 1 FROM remote_summary_drafts WHERE list_id=?1 AND remote_url=?2 UNION ALL SELECT 1 FROM remote_description_drafts WHERE list_id=?1 AND remote_url=?2 UNION ALL SELECT 1 FROM remote_completion_drafts WHERE list_id=?1 AND remote_url=?2 UNION ALL SELECT 1 FROM remote_priority_drafts WHERE list_id=?1 AND remote_url=?2 UNION ALL SELECT 1 FROM remote_due_date_drafts WHERE list_id=?1 AND remote_url=?2 UNION ALL SELECT 1 FROM server_reminder_drafts WHERE list_id=?1 AND remote_url=?2 UNION ALL SELECT 1 FROM remote_deletion_drafts WHERE list_id=?1 AND remote_url=?2 UNION ALL SELECT 1 FROM tasks t JOIN mutation_queue q ON q.entity_id=t.id WHERE t.list_id=?1 AND t.remote_url=?2 AND q.state<>'acknowledged')", params![list_id,remote_url], |r| r.get(0))?;
        if has_local_changes {
            return Err(Error::StaleTask);
        }
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM tasks parent JOIN tasks child ON child.parent_id=parent.id WHERE parent.list_id=?1 AND parent.remote_url=?2 AND child.deleted=0 UNION ALL SELECT 1 FROM tasks child WHERE child.list_id=?1 AND child.parent_remote_url=?2 AND child.deleted=0)", params![list_id,remote_url], |r| r.get::<_, bool>(0))? { return Err(Error::HasSubtasks); }
        let id = Uuid::new_v4().to_string();
        tx.execute("INSERT INTO remote_deletion_drafts(id,account_id,list_id,remote_url,base_sequence) VALUES(?1,?2,?3,?4,?5)", params![id,account_id,list_id,remote_url,base_sequence])?;
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,base_etag,payload,state) VALUES(?1,?2,?1,'delete_remote_resource',?3,?4,json_object('id',?1,'list_id',?3,'remote_url',?5),'pending')", params![id,account_id,list_id,etag,remote_url])?;
        tx.commit()?;
        Ok(id)
    }

    /// Cancel only an unsent delete; dispatched or uncertain deletes require recovery.
    pub fn cancel_remote_deletion(
        &mut self,
        account_id: &str,
        operation_id: &str,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let eligible: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM remote_deletion_drafts d JOIN mutation_queue q ON q.id=d.id WHERE d.id=?1 AND d.account_id=?2 AND q.account_id=?2 AND q.kind='delete_remote_resource' AND ((q.state='pending' AND NOT EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id)) OR (q.state='prepared' AND EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id AND a.state='prepared'))))", params![operation_id,account_id], |r| r.get(0))?;
        if !eligible {
            return Err(Error::InvalidUploadState);
        }
        tx.execute(
            "DELETE FROM remote_deletion_drafts WHERE id=?1",
            [operation_id],
        )?;
        tx.execute(
            "UPDATE mutation_queue SET state='acknowledged' WHERE id=?1",
            [operation_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Invalidate old evidence before starting a new verification request.
    pub fn clear_deletion_observation(
        &mut self,
        account_id: &str,
        operation_id: &str,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let eligible: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM remote_deletion_drafts d JOIN mutation_queue q ON q.id=d.id JOIN upload_attempts a ON a.operation_id=q.id WHERE d.id=?1 AND d.account_id=?2 AND q.account_id=?2 AND a.account_id=?2 AND q.kind='delete_remote_resource' AND q.state='unknown' AND a.state='unknown')", params![operation_id,account_id], |r| r.get(0))?;
        if !eligible {
            return Err(Error::InvalidUploadState);
        }
        tx.execute("DELETE FROM remote_deletion_observations WHERE operation_id=?1 AND accepted_at IS NULL", [operation_id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn record_deletion_observation(
        &mut self,
        account_id: &str,
        operation_id: &str,
        missing: bool,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let eligible: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM remote_deletion_drafts d JOIN mutation_queue q ON q.id=d.id JOIN upload_attempts a ON a.operation_id=q.id WHERE d.id=?1 AND d.account_id=?2 AND q.account_id=?2 AND a.account_id=?2 AND q.kind='delete_remote_resource' AND q.state='unknown' AND a.state='unknown')", params![operation_id,account_id], |r| r.get(0))?;
        if !eligible {
            return Err(Error::InvalidUploadState);
        }
        tx.execute("INSERT INTO remote_deletion_observations(operation_id,observation_id,status) VALUES(?1,?2,?3) ON CONFLICT(operation_id) DO UPDATE SET observation_id=excluded.observation_id,status=excluded.status,observed_at=CURRENT_TIMESTAMP,accepted_at=NULL", params![operation_id,Uuid::new_v4().to_string(),if missing { "missing" } else { "unchanged" }])?;
        tx.commit()?;
        Ok(())
    }

    /// A user may explicitly accept an observed 404 without asserting why it occurred.
    pub fn accept_missing_deletion(
        &mut self,
        account_id: &str,
        operation_id: &str,
        observation_id: &str,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let (list,url,base): (String,String,i64) = tx.query_row("SELECT d.list_id,d.remote_url,d.base_sequence FROM remote_deletion_drafts d JOIN mutation_queue q ON q.id=d.id JOIN upload_attempts a ON a.operation_id=q.id JOIN remote_deletion_observations o ON o.operation_id=q.id WHERE d.id=?1 AND d.account_id=?2 AND q.account_id=?2 AND a.account_id=?2 AND q.kind='delete_remote_resource' AND q.state='unknown' AND a.state='unknown' AND o.observation_id=?3 AND o.status='missing' AND o.accepted_at IS NULL", params![operation_id,account_id,observation_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or(Error::StaleTask)?;
        tx.execute("DELETE FROM remote_inventory_items WHERE list_id=?1 AND remote_url=?2 AND version_sequence=?3", params![list,url,base])?;
        tx.execute("DELETE FROM remote_resource_heads WHERE list_id=?1 AND remote_url=?2 AND version_sequence=?3", params![list,url,base])?;
        tx.execute("UPDATE remote_deletion_observations SET accepted_at=CURRENT_TIMESTAMP WHERE operation_id=?1", [operation_id])?;
        tx.execute(
            "DELETE FROM remote_deletion_drafts WHERE id=?1",
            [operation_id],
        )?;
        tx.execute(
            "UPDATE mutation_queue SET state='acknowledged' WHERE id=?1",
            [operation_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// An explicit retry after an unchanged readback creates a new request while
    /// retaining the prior unknown attempt. A later send still uses If-Match.
    pub fn retry_unchanged_deletion(
        &mut self,
        account_id: &str,
        operation_id: &str,
        observation_id: &str,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let (list,url,etag,allowed): (String,String,String,Option<bool>) = tx.query_row("SELECT d.list_id,d.remote_url,v.etag,l.can_delete FROM remote_deletion_drafts d JOIN mutation_queue q ON q.id=d.id JOIN upload_attempts a ON a.operation_id=q.id JOIN remote_deletion_observations o ON o.operation_id=q.id JOIN remote_resource_versions v ON v.sequence=d.base_sequence JOIN task_lists l ON l.id=d.list_id WHERE d.id=?1 AND d.account_id=?2 AND q.account_id=?2 AND a.account_id=?2 AND q.kind='delete_remote_resource' AND q.state='unknown' AND a.state='unknown' AND o.observation_id=?3 AND o.status='unchanged' AND o.accepted_at IS NULL AND a.resource_url=d.remote_url AND a.if_match=v.etag AND a.body=v.icalendar", params![operation_id,account_id,observation_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?.ok_or(Error::StaleTask)?;
        if allowed != Some(true) {
            return Err(Error::RemotePermissionsUnknown);
        }
        let new_id = Uuid::new_v4().to_string();
        tx.execute("UPDATE remote_deletion_observations SET accepted_at=CURRENT_TIMESTAMP WHERE operation_id=?1", [operation_id])?;
        tx.execute(
            "UPDATE mutation_queue SET state='acknowledged' WHERE id=?1",
            [operation_id],
        )?;
        tx.execute(
            "UPDATE remote_deletion_drafts SET id=?2 WHERE id=?1",
            params![operation_id, new_id],
        )?;
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,base_etag,payload,state) VALUES(?1,?2,?1,'delete_remote_resource',?3,?4,json_object('id',?1,'list_id',?3,'remote_url',?5),'pending')", params![new_id,account_id,list,etag,url])?;
        tx.commit()?;
        Ok(())
    }

    /// Save a non-recurring completion change and its queue snapshot atomically.
    #[allow(clippy::too_many_arguments)] // The account, resource and revision guards are explicit.
    pub fn save_remote_completion(
        &mut self,
        account_id: &str,
        list_id: &str,
        remote_url: &str,
        expected_etag: &str,
        expected_revision: Option<i64>,
        completed_at: Option<&str>,
    ) -> Result<i64, Error> {
        self.save_remote_completion_guarded(
            account_id,
            list_id,
            remote_url,
            expected_etag,
            expected_revision,
            completed_at,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save_remote_completion_guarded(
        &mut self,
        account_id: &str,
        list_id: &str,
        remote_url: &str,
        expected_etag: &str,
        expected_revision: Option<i64>,
        completed_at: Option<&str>,
        reminder: Option<&ReminderGuard>,
        uid: Option<&str>,
    ) -> Result<i64, Error> {
        if completed_at.is_some_and(|value| {
            let b = value.as_bytes();
            b.len() != 16
                || b[8] != b'T'
                || b[15] != b'Z'
                || b.iter()
                    .enumerate()
                    .any(|(i, c)| i != 8 && i != 15 && !c.is_ascii_digit())
        }) {
            return Err(Error::InvalidRemoteResource);
        }
        let tx = self.db.transaction()?;
        if let Some(guard) = reminder {
            check_reminder_guard(&tx, guard, list_id, Some(remote_url), None)?;
        }
        let deleting: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM remote_deletion_drafts WHERE list_id=?1 AND remote_url=?2)", params![list_id,remote_url], |r| r.get(0))?;
        if deleting {
            return Err(Error::StaleTask);
        }
        let writable: Option<bool> = tx.query_row("SELECT writable FROM task_lists WHERE id=?1 AND account_id=?2 AND remote_url IS NOT NULL", params![list_id,account_id], |r| r.get(0)).optional()?.ok_or(Error::NotFound)?;
        if writable != Some(true) {
            return Err(Error::RemotePermissionsUnknown);
        }
        let observed: Option<(i64,String)> = tx.query_row("SELECT v.sequence,v.etag FROM remote_resource_versions v WHERE v.list_id=?1 AND v.remote_url=?2 AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?1) AND v.sequence=(SELECT version_sequence FROM remote_inventory_items WHERE list_id=?1 AND remote_url=?2)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?1) AND v.sequence=(SELECT version_sequence FROM remote_resource_heads WHERE list_id=?1 AND remote_url=?2)))", params![list_id,remote_url], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
        let (base_sequence, observed_etag) = observed.ok_or(Error::StaleTask)?;
        if observed_etag != expected_etag {
            return Err(Error::StaleTask);
        }
        let draft: Option<(String,i64,String)> = tx.query_row("SELECT d.id,d.revision,q.state FROM remote_completion_drafts d JOIN mutation_queue q ON q.id=d.id WHERE d.list_id=?1 AND d.remote_url=?2 AND d.account_id=?3", params![list_id,remote_url,account_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let revision = match draft {
            Some((id, revision, state))
                if Some(revision) == expected_revision && state == "pending" =>
            {
                let next = revision.checked_add(1).ok_or(Error::StaleTask)?;
                tx.execute(
                    "UPDATE remote_completion_drafts SET completed_at=?1,revision=?2 WHERE id=?3",
                    params![completed_at, next, id],
                )?;
                tx.execute("UPDATE mutation_queue SET payload=json_object('id',?1,'list_id',?2,'remote_url',?3,'completed_at',?4,'revision',?5) WHERE id=?1 AND state='pending'", params![id,list_id,remote_url,completed_at,next])?;
                next
            }
            Some(_) => return Err(Error::StaleTask),
            None if expected_revision.is_none() => {
                let id = Uuid::new_v4().to_string();
                tx.execute("INSERT INTO remote_completion_drafts(id,account_id,list_id,remote_url,base_sequence,completed_at,revision) VALUES(?1,?2,?3,?4,?5,?6,1)", params![id,account_id,list_id,remote_url,base_sequence,completed_at])?;
                tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,base_etag,payload,state) VALUES(?1,?2,?1,'update_remote_completion',?3,?4,json_object('id',?1,'list_id',?3,'remote_url',?5,'completed_at',?6,'revision',1),'pending')", params![id,account_id,list_id,observed_etag,remote_url,completed_at])?;
                1
            }
            None => return Err(Error::StaleTask),
        };
        if let Some(uid) = uid {
            tx.execute(
                "DELETE FROM custom_task_status WHERE account_id=?1 AND uid=?2",
                params![account_id, uid],
            )?;
        }
        tx.commit()?;
        Ok(revision)
    }

    /// Atomically save a summary overlay and coalesce its unsent queue entry.
    /// `expected_revision` prevents one editor from overwriting another's draft.
    #[allow(clippy::too_many_arguments)] // Account, list, resource and both version guards are explicit.
    pub fn save_remote_summary(
        &mut self,
        account_id: &str,
        list_id: &str,
        remote_url: &str,
        expected_etag: &str,
        expected_revision: Option<i64>,
        summary: &str,
    ) -> Result<i64, Error> {
        validate_title(summary)?;
        let tx = self.db.transaction()?;
        let deleting: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM remote_deletion_drafts WHERE list_id=?1 AND remote_url=?2)", params![list_id,remote_url], |r| r.get(0))?;
        if deleting {
            return Err(Error::StaleTask);
        }
        let writable: Option<bool> = tx.query_row("SELECT writable FROM task_lists WHERE id=?1 AND account_id=?2 AND remote_url IS NOT NULL", params![list_id,account_id], |r| r.get(0)).optional()?.ok_or(Error::NotFound)?;
        if writable != Some(true) {
            return Err(Error::RemotePermissionsUnknown);
        }
        let observed: Option<(i64, String)> = tx.query_row("SELECT v.sequence,v.etag FROM remote_resource_versions v WHERE v.list_id=?1 AND v.remote_url=?2 AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?1) AND v.sequence=(SELECT version_sequence FROM remote_inventory_items WHERE list_id=?1 AND remote_url=?2)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?1) AND v.sequence=(SELECT version_sequence FROM remote_resource_heads WHERE list_id=?1 AND remote_url=?2)))", params![list_id, remote_url], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
        let (base_sequence, observed_etag) = observed.ok_or(Error::StaleTask)?;
        if observed_etag != expected_etag {
            return Err(Error::StaleTask);
        }
        let draft: Option<(String, i64, String)> = tx.query_row("SELECT d.id,d.revision,q.state FROM remote_summary_drafts d JOIN mutation_queue q ON q.id=d.id WHERE d.list_id=?1 AND d.remote_url=?2 AND d.account_id=?3", params![list_id, remote_url, account_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let revision = match draft {
            Some((id, revision, state))
                if Some(revision) == expected_revision && state == "pending" =>
            {
                let next = revision.checked_add(1).ok_or(Error::StaleTask)?;
                tx.execute(
                    "UPDATE remote_summary_drafts SET summary=?1,revision=?2 WHERE id=?3",
                    params![summary, next, id],
                )?;
                tx.execute("UPDATE mutation_queue SET payload=json_object('id',?1,'list_id',?2,'remote_url',?3,'summary',?4,'revision',?5) WHERE id=?1 AND state='pending'", params![id,list_id,remote_url,summary,next])?;
                next
            }
            Some(_) => return Err(Error::StaleTask),
            None if expected_revision.is_none() => {
                let id = Uuid::new_v4().to_string();
                tx.execute("INSERT INTO remote_summary_drafts(id,account_id,list_id,remote_url,base_sequence,summary,revision) VALUES(?1,?2,?3,?4,?5,?6,1)", params![id,account_id,list_id,remote_url,base_sequence,summary])?;
                tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,base_etag,payload,state) VALUES(?1,?2,?1,'update_remote_summary',?3,?4,json_object('id',?1,'list_id',?3,'remote_url',?5,'summary',?6,'revision',1),'pending')", params![id,account_id,list_id,observed_etag,remote_url,summary])?;
                1
            }
            None => return Err(Error::StaleTask),
        };
        tx.commit()?;
        Ok(revision)
    }

    #[allow(clippy::too_many_arguments)] // Account, resource and revision guards remain explicit.
    pub fn save_remote_description(
        &mut self,
        account_id: &str,
        list_id: &str,
        remote_url: &str,
        expected_etag: &str,
        expected_revision: Option<i64>,
        description: &str,
    ) -> Result<i64, Error> {
        if description.len() > 262_144
            || description
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t')
        {
            return Err(Error::InvalidRemoteResource);
        }
        let tx = self.db.transaction()?;
        let deleting: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM remote_deletion_drafts WHERE list_id=?1 AND remote_url=?2)", params![list_id,remote_url], |r| r.get(0))?;
        if deleting {
            return Err(Error::StaleTask);
        }
        let writable: Option<bool> = tx.query_row("SELECT writable FROM task_lists WHERE id=?1 AND account_id=?2 AND remote_url IS NOT NULL", params![list_id,account_id], |r| r.get(0)).optional()?.ok_or(Error::NotFound)?;
        if writable != Some(true) {
            return Err(Error::RemotePermissionsUnknown);
        }
        let observed: Option<(i64, String)> = tx.query_row("SELECT v.sequence,v.etag FROM remote_resource_versions v WHERE v.list_id=?1 AND v.remote_url=?2 AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?1) AND v.sequence=(SELECT version_sequence FROM remote_inventory_items WHERE list_id=?1 AND remote_url=?2)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?1) AND v.sequence=(SELECT version_sequence FROM remote_resource_heads WHERE list_id=?1 AND remote_url=?2)))", params![list_id, remote_url], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
        let (base_sequence, observed_etag) = observed.ok_or(Error::StaleTask)?;
        if observed_etag != expected_etag {
            return Err(Error::StaleTask);
        }
        let draft: Option<(String, i64, String)> = tx.query_row("SELECT d.id,d.revision,q.state FROM remote_description_drafts d JOIN mutation_queue q ON q.id=d.id WHERE d.list_id=?1 AND d.remote_url=?2 AND d.account_id=?3", params![list_id, remote_url, account_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let revision = match draft {
            Some((id, revision, state))
                if Some(revision) == expected_revision && state == "pending" =>
            {
                let next = revision.checked_add(1).ok_or(Error::StaleTask)?;
                tx.execute(
                    "UPDATE remote_description_drafts SET description=?1,revision=?2 WHERE id=?3",
                    params![description, next, id],
                )?;
                tx.execute("UPDATE mutation_queue SET payload=json_object('id',?1,'list_id',?2,'remote_url',?3,'description',?4,'revision',?5) WHERE id=?1 AND state='pending'", params![id,list_id,remote_url,description,next])?;
                next
            }
            Some(_) => return Err(Error::StaleTask),
            None if expected_revision.is_none() => {
                let id = Uuid::new_v4().to_string();
                tx.execute("INSERT INTO remote_description_drafts(id,account_id,list_id,remote_url,base_sequence,description,revision) VALUES(?1,?2,?3,?4,?5,?6,1)", params![id,account_id,list_id,remote_url,base_sequence,description])?;
                tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,base_etag,payload,state) VALUES(?1,?2,?1,'update_remote_description',?3,?4,json_object('id',?1,'list_id',?3,'remote_url',?5,'description',?6,'revision',1),'pending')", params![id,account_id,list_id,observed_etag,remote_url,description])?;
                1
            }
            None => return Err(Error::StaleTask),
        };
        tx.commit()?;
        Ok(revision)
    }

    /// Save a priority draft against the observed resource and editor revision.
    pub fn save_remote_priority(
        &mut self,
        account_id: &str,
        list_id: &str,
        remote_url: &str,
        expected_etag: &str,
        expected_revision: Option<i64>,
        priority: u8,
    ) -> Result<i64, Error> {
        if priority > 9 {
            return Err(Error::InvalidRemoteResource);
        }
        let tx = self.db.transaction()?;
        let deleting: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM remote_deletion_drafts WHERE list_id=?1 AND remote_url=?2)", params![list_id,remote_url], |r| r.get(0))?;
        if deleting {
            return Err(Error::StaleTask);
        }
        let writable: Option<bool> = tx.query_row("SELECT writable FROM task_lists WHERE id=?1 AND account_id=?2 AND remote_url IS NOT NULL", params![list_id,account_id], |r| r.get(0)).optional()?.ok_or(Error::NotFound)?;
        if writable != Some(true) {
            return Err(Error::RemotePermissionsUnknown);
        }
        let observed: Option<(i64,String)> = tx.query_row("SELECT v.sequence,v.etag FROM remote_resource_versions v WHERE v.list_id=?1 AND v.remote_url=?2 AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?1) AND v.sequence=(SELECT version_sequence FROM remote_inventory_items WHERE list_id=?1 AND remote_url=?2)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?1) AND v.sequence=(SELECT version_sequence FROM remote_resource_heads WHERE list_id=?1 AND remote_url=?2)))", params![list_id,remote_url], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
        let (base_sequence, etag) = observed.ok_or(Error::StaleTask)?;
        if etag != expected_etag {
            return Err(Error::StaleTask);
        }
        let draft: Option<(String,i64,String)> = tx.query_row("SELECT d.id,d.revision,q.state FROM remote_priority_drafts d JOIN mutation_queue q ON q.id=d.id WHERE d.list_id=?1 AND d.remote_url=?2 AND d.account_id=?3", params![list_id,remote_url,account_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let revision = match draft {
            Some((id, revision, state))
                if Some(revision) == expected_revision && state == "pending" =>
            {
                let next = revision.checked_add(1).ok_or(Error::StaleTask)?;
                tx.execute(
                    "UPDATE remote_priority_drafts SET priority=?1,revision=?2 WHERE id=?3",
                    params![priority, next, id],
                )?;
                tx.execute("UPDATE mutation_queue SET payload=json_object('id',?1,'list_id',?2,'remote_url',?3,'priority',?4,'revision',?5) WHERE id=?1 AND state='pending'", params![id,list_id,remote_url,priority,next])?;
                next
            }
            Some(_) => return Err(Error::StaleTask),
            None if expected_revision.is_none() => {
                let id = Uuid::new_v4().to_string();
                tx.execute("INSERT INTO remote_priority_drafts(id,account_id,list_id,remote_url,base_sequence,priority,revision) VALUES(?1,?2,?3,?4,?5,?6,1)", params![id,account_id,list_id,remote_url,base_sequence,priority])?;
                tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,base_etag,payload,state) VALUES(?1,?2,?1,'update_remote_priority',?3,?4,json_object('id',?1,'list_id',?3,'remote_url',?5,'priority',?6,'revision',1),'pending')", params![id,account_id,list_id,etag,remote_url,priority])?;
                1
            }
            None => return Err(Error::StaleTask),
        };
        tx.commit()?;
        Ok(revision)
    }

    /// Save a due_date draft against the observed resource and editor revision.
    pub fn save_remote_due_date(
        &mut self,
        account_id: &str,
        list_id: &str,
        remote_url: &str,
        expected_etag: &str,
        expected_revision: Option<i64>,
        due_date: Option<&str>,
    ) -> Result<i64, Error> {
        if let Some(value) = due_date {
            let date = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
                .map_err(|_| Error::InvalidRemoteResource)?;
            if date.format("%Y-%m-%d").to_string() != value {
                return Err(Error::InvalidRemoteResource);
            }
        }
        let tx = self.db.transaction()?;
        let deleting: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM remote_deletion_drafts WHERE list_id=?1 AND remote_url=?2)", params![list_id,remote_url], |r| r.get(0))?;
        if deleting {
            return Err(Error::StaleTask);
        }
        let writable: Option<bool> = tx.query_row("SELECT writable FROM task_lists WHERE id=?1 AND account_id=?2 AND remote_url IS NOT NULL", params![list_id,account_id], |r| r.get(0)).optional()?.ok_or(Error::NotFound)?;
        if writable != Some(true) {
            return Err(Error::RemotePermissionsUnknown);
        }
        let observed: Option<(i64,String)> = tx.query_row("SELECT v.sequence,v.etag FROM remote_resource_versions v WHERE v.list_id=?1 AND v.remote_url=?2 AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?1) AND v.sequence=(SELECT version_sequence FROM remote_inventory_items WHERE list_id=?1 AND remote_url=?2)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?1) AND v.sequence=(SELECT version_sequence FROM remote_resource_heads WHERE list_id=?1 AND remote_url=?2)))", params![list_id,remote_url], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
        let (base_sequence, etag) = observed.ok_or(Error::StaleTask)?;
        if etag != expected_etag {
            return Err(Error::StaleTask);
        }
        let draft: Option<(String,i64,String)> = tx.query_row("SELECT d.id,d.revision,q.state FROM remote_due_date_drafts d JOIN mutation_queue q ON q.id=d.id WHERE d.list_id=?1 AND d.remote_url=?2 AND d.account_id=?3", params![list_id,remote_url,account_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let revision = match draft {
            Some((id, revision, state))
                if Some(revision) == expected_revision && state == "pending" =>
            {
                let next = revision.checked_add(1).ok_or(Error::StaleTask)?;
                tx.execute(
                    "UPDATE remote_due_date_drafts SET due_date=?1,revision=?2 WHERE id=?3",
                    params![due_date, next, id],
                )?;
                tx.execute("UPDATE mutation_queue SET payload=json_object('id',?1,'list_id',?2,'remote_url',?3,'due_date',?4,'revision',?5) WHERE id=?1 AND state='pending'", params![id,list_id,remote_url,due_date,next])?;
                next
            }
            Some(_) => return Err(Error::StaleTask),
            None if expected_revision.is_none() => {
                let id = Uuid::new_v4().to_string();
                tx.execute("INSERT INTO remote_due_date_drafts(id,account_id,list_id,remote_url,base_sequence,due_date,revision) VALUES(?1,?2,?3,?4,?5,?6,1)", params![id,account_id,list_id,remote_url,base_sequence,due_date])?;
                tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,base_etag,payload,state) VALUES(?1,?2,?1,'update_remote_due_date',?3,?4,json_object('id',?1,'list_id',?3,'remote_url',?5,'due_date',?6,'revision',1),'pending')", params![id,account_id,list_id,etag,remote_url,due_date])?;
                1
            }
            None => return Err(Error::StaleTask),
        };
        tx.commit()?;
        Ok(revision)
    }

    pub fn remote_resource_versions(&self, list_id: &str) -> Result<Vec<RemoteResource>, Error> {
        let mut statement = self.db.prepare("SELECT remote_url,etag,icalendar FROM remote_resource_versions WHERE list_id=?1 ORDER BY sequence")?;
        let rows = statement.query_map([list_id], |r| {
            Ok(RemoteResource {
                url: r.get(0)?,
                etag: r.get(1)?,
                icalendar: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Most recently observed version per resource; absent resources are not deleted.
    pub fn current_remote_resources(&self, list_id: &str) -> Result<Vec<RemoteResource>, Error> {
        let mut statement = self.db.prepare("SELECT v.remote_url,v.etag,v.icalendar FROM remote_resource_heads h JOIN remote_resource_versions v ON v.sequence=h.version_sequence WHERE h.list_id=?1 ORDER BY v.remote_url")?;
        let rows = statement.query_map([list_id], |r| {
            Ok(RemoteResource {
                url: r.get(0)?,
                etag: r.get(1)?,
                icalendar: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn create_task(&mut self, list_id: &str, title: &str) -> Result<String, Error> {
        self.create_task_checked(list_id, title, false, None)
    }

    /// Create locally only when a discovered remote list grants DAV:bind.
    pub fn create_local_task(&mut self, list_id: &str, title: &str) -> Result<String, Error> {
        self.create_task_checked(list_id, title, true, None)
    }

    /// Atomically queue a finite all-day series before it can be dispatched.
    pub fn create_recurring_task(
        &mut self,
        list_id: &str,
        title: &str,
        due_date: &str,
        frequency: &str,
        count: u32,
    ) -> Result<String, Error> {
        validate_title(title)?;
        let date = chrono::NaiveDate::parse_from_str(due_date, "%Y-%m-%d")
            .map_err(|_| Error::InvalidRemoteResource)?;
        if date.format("%Y-%m-%d").to_string() != due_date
            || count == 0
            || !matches!(frequency, "DAILY" | "WEEKLY" | "MONTHLY" | "YEARLY")
        {
            return Err(Error::InvalidRemoteResource);
        }
        let rule = format!("FREQ={frequency};COUNT={count}");
        let id = Uuid::new_v4().to_string();
        let uid = Uuid::new_v4().to_string();
        let tx = self.db.transaction()?;
        let account: String = tx.query_row("SELECT account_id FROM task_lists WHERE id=?1 AND remote_url IS NOT NULL AND can_create=1", [list_id], |r| r.get(0)).optional()?.ok_or(Error::RemotePermissionsUnknown)?;
        tx.execute("INSERT INTO tasks(id,list_id,ical_uid,title,due_date,recurrence_rule) VALUES(?1,?2,?3,?4,?5,?6)", params![id,list_id,uid,title,due_date,rule])?;
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,payload,state) VALUES(?1,?2,?3,'create_task',?4,json_object('id',?3,'list_id',?4,'uid',?5,'title',?6,'completed',json('false'),'due_date',?7,'recurrence_rule',?8),'pending')", params![Uuid::new_v4().to_string(),account,id,list_id,uid,title,due_date,rule])?;
        tx.commit()?;
        Ok(id)
    }

    /// Create a child of a locally known task in the same list.
    pub fn create_local_subtask(
        &mut self,
        list_id: &str,
        parent_id: &str,
        title: &str,
    ) -> Result<String, Error> {
        self.create_task_checked(list_id, title, true, Some(parent_id))
    }

    /// Queue a child of an observed server resource. The caller must parse and
    /// validate the resource's UID; the exact observation is checked again here.
    pub fn create_remote_subtask(
        &mut self,
        account_id: &str,
        list_id: &str,
        parent: &RemoteResource,
        parent_uid: &str,
        title: &str,
    ) -> Result<String, Error> {
        validate_title(title)?;
        if parent_uid.is_empty()
            || parent_uid.len() > 4096
            || parent_uid.chars().any(|c| c.is_control())
        {
            return Err(Error::InvalidRemoteResource);
        }
        let id = Uuid::new_v4().to_string();
        let uid = Uuid::new_v4().to_string();
        let tx = self.db.transaction()?;
        let allowed: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM task_lists l JOIN remote_resource_versions v ON v.list_id=l.id AND v.remote_url=?3 WHERE l.id=?1 AND l.account_id=?2 AND l.remote_url IS NOT NULL AND l.can_create=1 AND v.etag=?4 AND v.icalendar=?5 AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=l.id) AND v.sequence=(SELECT version_sequence FROM remote_inventory_items WHERE list_id=l.id AND remote_url=?3)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=l.id) AND v.sequence=(SELECT version_sequence FROM remote_resource_heads WHERE list_id=l.id AND remote_url=?3))) AND NOT EXISTS(SELECT 1 FROM remote_deletion_drafts d WHERE d.list_id=l.id AND d.remote_url=?3))", params![list_id,account_id,parent.url,parent.etag,parent.icalendar], |r| r.get(0))?;
        if !allowed {
            return Err(Error::StaleTask);
        }
        tx.execute("INSERT INTO tasks(id,list_id,ical_uid,title,parent_remote_url,parent_remote_uid) VALUES(?1,?2,?3,?4,?5,?6)", params![id,list_id,uid,title,parent.url,parent_uid])?;
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,payload,state) VALUES(?1,?2,?3,'create_task',?4,json_object('id',?3,'list_id',?4,'uid',?5,'title',?6,'completed',json('false'),'parent_uid',?7),'pending')", params![Uuid::new_v4().to_string(),account_id,id,list_id,uid,title,parent_uid])?;
        tx.commit()?;
        Ok(id)
    }

    fn create_task_checked(
        &mut self,
        list_id: &str,
        title: &str,
        require_local: bool,
        parent_id: Option<&str>,
    ) -> Result<String, Error> {
        let tx = self.db.transaction()?;
        let id = Self::insert_task(&tx, list_id, title, require_local, parent_id)?;
        tx.commit()?;
        Ok(id)
    }

    /// All task rows and their queued creations are saved together.
    pub fn create_tasks(&mut self, list_id: &str, titles: &[&str]) -> Result<(), Error> {
        if titles.is_empty() {
            return Err(Error::EmptyTitle);
        }
        let tx = self.db.transaction()?;
        for title in titles {
            Self::insert_task(&tx, list_id, title, true, None)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn insert_task(
        tx: &rusqlite::Transaction<'_>,
        list_id: &str,
        title: &str,
        require_local: bool,
        parent_id: Option<&str>,
    ) -> Result<String, Error> {
        validate_title(title)?;
        let id = Uuid::new_v4().to_string();
        let uid = Uuid::new_v4().to_string();

        let (account, is_local, can_create): (String, bool, Option<bool>) = tx
            .query_row(
                "SELECT account_id,remote_url IS NULL,can_create FROM task_lists WHERE id=?1",
                [list_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        if require_local && !is_local && can_create != Some(true) {
            return Err(Error::RemotePermissionsUnknown);
        }
        let parent_uid: Option<String> = match parent_id {
            Some(parent_id) => Some(
                tx.query_row(
                    "SELECT ical_uid FROM tasks WHERE id=?1 AND list_id=?2 AND deleted=0",
                    params![parent_id, list_id],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or(Error::NotFound)?,
            ),
            None => None,
        };
        tx.execute(
            "INSERT INTO tasks(id,list_id,ical_uid,title,parent_id) VALUES(?1,?2,?3,?4,?5)",
            params![id, list_id, uid, title, parent_id],
        )?;
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,payload,state) VALUES(?1,?2,?3,'create_task',?4,json_object('id',?3,'list_id',?4,'uid',?5,'title',?6,'completed',json('false'),'parent_uid',?7),'pending')", params![Uuid::new_v4().to_string(), account, id, list_id, uid, title, parent_uid])?;

        Ok(id)
    }

    pub fn set_task(&mut self, id: &str, title: &str, completed: bool) -> Result<(), Error> {
        validate_title(title)?;
        let tx = self.db.transaction()?;
        let account: String = tx.query_row("SELECT l.account_id FROM tasks t JOIN task_lists l ON l.id=t.list_id WHERE t.id=?1 AND t.deleted=0", [id], |r| r.get(0)).optional()?.ok_or(Error::NotFound)?;
        // This legacy API cannot safely rebase edits onto an immutable request.
        // Callers editing an unsent remote creation should use the guarded APIs.
        let frozen: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM tasks t JOIN task_lists l ON l.id=t.list_id JOIN mutation_queue q ON q.entity_id=t.id WHERE t.id=?1 AND l.remote_url IS NOT NULL AND q.kind='create_task' AND q.state IN ('prepared','in_flight','unknown'))", [id], |r| r.get(0))?;
        if frozen {
            return Err(Error::InvalidUploadState);
        }
        tx.execute(
            "UPDATE tasks SET title=?2,completed=?3 WHERE id=?1",
            params![id, title, completed],
        )?;
        if completed {
            tx.execute("DELETE FROM local_reminders WHERE task_id=?1", [id])?;
        }
        // Keep each edit durable until a synchronization protocol can safely coalesce it.
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,base_etag,payload,state) SELECT ?1,?2,id,'update_task',etag,json_object('id',id,'list_id',list_id,'uid',ical_uid,'title',title,'completed',json(CASE WHEN completed THEN 'true' ELSE 'false' END),'priority',priority,'due_date',due_date,'recurrence_rule',recurrence_rule,'description',description),'pending' FROM tasks WHERE id=?3", params![Uuid::new_v4().to_string(),account,id])?;
        tx.commit()?;
        Ok(())
    }

    /// Change completion for a task in a locally created list. Remote lists
    /// remain unavailable until their access rights are persisted and checked.
    pub fn set_local_task_completion(
        &mut self,
        id: &str,
        expected_completed: bool,
        completed: bool,
    ) -> Result<(), Error> {
        self.set_local_task_completion_guarded(id, expected_completed, completed, None)
    }

    pub fn set_local_task_completion_guarded(
        &mut self,
        id: &str,
        expected_completed: bool,
        completed: bool,
        reminder: Option<&ReminderGuard>,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        if let Some(guard) = reminder {
            let list_id: String = tx
                .query_row("SELECT list_id FROM tasks WHERE id=?1", [id], |r| r.get(0))
                .optional()?
                .ok_or(Error::NotFound)?;
            check_reminder_guard(&tx, guard, &list_id, None, Some(id))?;
        }
        let (account, is_local, current): (String, bool, bool) = tx.query_row("SELECT l.account_id,l.remote_url IS NULL AND t.remote_url IS NULL,t.completed FROM tasks t JOIN task_lists l ON l.id=t.list_id WHERE t.id=?1 AND t.deleted=0", [id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or(Error::NotFound)?;
        if !is_local {
            return Err(Error::RemotePermissionsUnknown);
        }
        if current != expected_completed {
            return Err(Error::StaleTask);
        }
        if current == completed {
            return Ok(());
        }
        tx.execute(
            "UPDATE tasks SET completed=?2 WHERE id=?1",
            params![id, completed],
        )?;
        tx.execute("UPDATE task_details SET status=CASE WHEN ?2 THEN 'COMPLETED' ELSE 'NEEDS-ACTION' END,percent=CASE WHEN ?2 THEN 100 ELSE 0 END WHERE task_id=?1", params![id,completed])?;
        if completed {
            tx.execute("DELETE FROM local_reminders WHERE task_id=?1", [id])?;
        }
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,base_etag,payload,state) SELECT ?1,?2,id,'update_task',etag,json_object('id',id,'list_id',list_id,'uid',ical_uid,'title',title,'completed',json(CASE WHEN completed THEN 'true' ELSE 'false' END),'priority',priority,'due_date',due_date,'recurrence_rule',recurrence_rule,'description',description),'pending' FROM tasks WHERE id=?3", params![Uuid::new_v4().to_string(),account,id])?;
        tx.commit()?;
        Ok(())
    }

    /// Edit a local-list task only if its displayed title is still current.
    pub fn set_local_task_title(
        &mut self,
        id: &str,
        expected_title: &str,
        title: &str,
    ) -> Result<(), Error> {
        validate_title(title)?;
        let tx = self.db.transaction()?;
        let (account, is_local, current): (String, bool, String) = tx
            .query_row("SELECT l.account_id,l.remote_url IS NULL AND t.remote_url IS NULL,t.title FROM tasks t JOIN task_lists l ON l.id=t.list_id WHERE t.id=?1 AND t.deleted=0", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?.ok_or(Error::NotFound)?;
        if !is_local {
            return Err(Error::RemotePermissionsUnknown);
        }
        if current != expected_title {
            return Err(Error::StaleTask);
        }
        if current == title {
            return Ok(());
        }
        tx.execute("UPDATE tasks SET title=?2 WHERE id=?1", params![id, title])?;
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,base_etag,payload,state) SELECT ?1,?2,id,'update_task',etag,json_object('id',id,'list_id',list_id,'uid',ical_uid,'title',title,'completed',json(CASE WHEN completed THEN 'true' ELSE 'false' END),'priority',priority,'due_date',due_date,'recurrence_rule',recurrence_rule,'description',description),'pending' FROM tasks WHERE id=?3", params![Uuid::new_v4().to_string(), account, id])?;
        tx.commit()?;
        Ok(())
    }

    /// Replace a creation snapshot before sending. Prepared bytes are retained
    /// as retired history; in-flight attempts remain immutable.
    pub fn edit_unsent_creation_title(
        &mut self,
        id: &str,
        expected_title: &str,
        title: &str,
    ) -> Result<(), Error> {
        validate_title(title)?;
        let tx = self.db.transaction()?;
        let (operation, account, list, current): (String, String, String, String) = tx.query_row(
            "SELECT q.id,q.account_id,t.list_id,t.title FROM tasks t JOIN task_lists l ON l.id=t.list_id JOIN mutation_queue q ON q.entity_id=t.id AND q.account_id=l.account_id WHERE t.id=?1 AND t.remote_url IS NULL AND t.deleted=0 AND l.remote_url IS NOT NULL AND q.kind='create_task' AND ((q.state='pending' AND NOT EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id)) OR (q.state='prepared' AND EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id AND a.account_id=q.account_id AND a.state='prepared'))) AND q.depends_on_entity=t.list_id AND json_valid(q.payload) AND json_extract(q.payload,'$.id')=t.id AND json_extract(q.payload,'$.uid')=t.ical_uid AND json_extract(q.payload,'$.list_id')=t.list_id AND json_extract(q.payload,'$.title')=t.title AND json_extract(q.payload,'$.completed')=t.completed AND COALESCE(json_extract(q.payload,'$.priority'),0)=t.priority AND json_extract(q.payload,'$.due_date') IS t.due_date AND json_extract(q.payload,'$.recurrence_rule') IS t.recurrence_rule AND COALESCE(json_extract(q.payload,'$.description'),'')=t.description AND json_extract(q.payload,'$.parent_uid') IS COALESCE(t.parent_remote_uid,(SELECT p.ical_uid FROM tasks p WHERE p.id=t.parent_id AND p.list_id=t.list_id AND p.deleted=0)) AND NOT EXISTS(SELECT 1 FROM mutation_queue other WHERE other.entity_id=t.id AND other.id<>q.id AND other.state<>'acknowledged')",
            [id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
        ).optional()?.ok_or(Error::InvalidUploadState)?;
        if current != expected_title {
            return Err(Error::StaleTask);
        }
        if current == title {
            return Ok(());
        }
        tx.execute("UPDATE upload_attempts SET state='acknowledged' WHERE operation_id=?1 AND state='prepared'", [&operation])?;
        tx.execute("UPDATE mutation_queue SET state='acknowledged',last_error='Superseded by an unsent local edit' WHERE id=?1", [&operation])?;
        tx.execute("UPDATE tasks SET title=?2 WHERE id=?1", params![id, title])?;
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,payload,state) SELECT ?1,?2,?3,'create_task',?4,json_set(payload,'$.title',?5),'pending' FROM mutation_queue WHERE id=?6", params![Uuid::new_v4().to_string(),account,id,list,title,operation])?;
        tx.commit()?;
        Ok(())
    }

    /// Set a finite daily or weekly recurrence on an unsent remote task.
    /// The due date is used as the all-day start of the series.
    pub fn set_unsent_task_recurrence(
        &mut self,
        id: &str,
        expected: Option<&str>,
        rule: Option<&str>,
    ) -> Result<(), Error> {
        if let Some(rule) = rule {
            let count = rule
                .strip_prefix("FREQ=DAILY;COUNT=")
                .or_else(|| rule.strip_prefix("FREQ=WEEKLY;COUNT="))
                .or_else(|| rule.strip_prefix("FREQ=MONTHLY;COUNT="))
                .or_else(|| rule.strip_prefix("FREQ=YEARLY;COUNT="))
                .ok_or(Error::InvalidRemoteResource)?;
            let parsed = count
                .parse::<u32>()
                .map_err(|_| Error::InvalidRemoteResource)?;
            if parsed == 0 || parsed.to_string() != count {
                return Err(Error::InvalidRemoteResource);
            }
        }
        let tx = self.db.transaction()?;
        let (operation, account, list, current): (String, String, String, Option<String>) = tx.query_row(
            "SELECT q.id,q.account_id,t.list_id,t.recurrence_rule FROM tasks t JOIN task_lists l ON l.id=t.list_id JOIN mutation_queue q ON q.entity_id=t.id AND q.account_id=l.account_id WHERE t.id=?1 AND t.remote_url IS NULL AND t.deleted=0 AND t.completed=0 AND t.due_date IS NOT NULL AND l.remote_url IS NOT NULL AND q.kind='create_task' AND q.depends_on_entity=t.list_id AND ((q.state='pending' AND NOT EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id)) OR (q.state='prepared' AND EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id AND a.account_id=q.account_id AND a.state='prepared'))) AND json_valid(q.payload) AND json_extract(q.payload,'$.id')=t.id AND json_extract(q.payload,'$.uid')=t.ical_uid AND json_extract(q.payload,'$.list_id')=t.list_id AND json_extract(q.payload,'$.title')=t.title AND json_extract(q.payload,'$.completed')=t.completed AND COALESCE(json_extract(q.payload,'$.priority'),0)=t.priority AND json_extract(q.payload,'$.due_date') IS t.due_date AND json_extract(q.payload,'$.recurrence_rule') IS t.recurrence_rule AND COALESCE(json_extract(q.payload,'$.description'),'')=t.description AND json_extract(q.payload,'$.parent_uid') IS COALESCE(t.parent_remote_uid,(SELECT p.ical_uid FROM tasks p WHERE p.id=t.parent_id AND p.list_id=t.list_id AND p.deleted=0)) AND NOT EXISTS(SELECT 1 FROM mutation_queue other WHERE other.entity_id=t.id AND other.id<>q.id AND other.state<>'acknowledged')",
            [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        ).optional()?.ok_or(Error::InvalidUploadState)?;
        if current.as_deref() != expected {
            return Err(Error::StaleTask);
        }
        if current.as_deref() == rule {
            return Ok(());
        }
        tx.execute("UPDATE upload_attempts SET state='acknowledged' WHERE operation_id=?1 AND state='prepared'", [&operation])?;
        tx.execute("UPDATE mutation_queue SET state='acknowledged',last_error='Superseded by an unsent local edit' WHERE id=?1", [&operation])?;
        tx.execute(
            "UPDATE tasks SET recurrence_rule=?2 WHERE id=?1",
            params![id, rule],
        )?;
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,payload,state) SELECT ?1,?2,?3,'create_task',?4,json_set(payload,'$.recurrence_rule',?5),'pending' FROM mutation_queue WHERE id=?6", params![Uuid::new_v4().to_string(), account, id, list, rule, operation])?;
        tx.commit()?;
        Ok(())
    }

    /// Change an all-day due date on a task that has not been uploaded.
    /// ISO dates are stored without a timezone; empty means no due date.
    pub fn set_unsent_task_due_date(
        &mut self,
        id: &str,
        expected: Option<&str>,
        due_date: Option<&str>,
    ) -> Result<(), Error> {
        if let Some(value) = due_date {
            let parsed = chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
                .map_err(|_| Error::InvalidRemoteResource)?;
            if parsed.format("%Y-%m-%d").to_string() != value {
                return Err(Error::InvalidRemoteResource);
            }
        }
        let tx = self.db.transaction()?;
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM task_details WHERE task_id=?1 AND start_date>?2)",
            params![id, due_date],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::InvalidRemoteResource);
        }
        if due_date.is_none()
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND recurrence_rule IS NOT NULL)",
                [id],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(Error::InvalidUploadState);
        }
        let (account,list,local,current): (String,String,bool,Option<String>) = tx.query_row("SELECT l.account_id,t.list_id,l.remote_url IS NULL,t.due_date FROM tasks t JOIN task_lists l ON l.id=t.list_id WHERE t.id=?1 AND t.remote_url IS NULL AND t.deleted=0", [id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?.ok_or(Error::NotFound)?;
        if current.as_deref() != expected {
            return Err(Error::StaleTask);
        }
        if current.as_deref() == due_date {
            return Ok(());
        }
        if local {
            tx.execute(
                "UPDATE tasks SET due_date=?2 WHERE id=?1",
                params![id, due_date],
            )?;
            tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,base_etag,payload,state) SELECT ?1,?2,id,'update_task',etag,json_object('id',id,'list_id',list_id,'uid',ical_uid,'title',title,'completed',json(CASE WHEN completed THEN 'true' ELSE 'false' END),'priority',priority,'due_date',due_date,'recurrence_rule',recurrence_rule,'description',description),'pending' FROM tasks WHERE id=?3", params![Uuid::new_v4().to_string(),account,id])?;
        } else {
            let operation: String = tx.query_row("SELECT q.id FROM tasks t JOIN mutation_queue q ON q.entity_id=t.id AND q.account_id=?2 WHERE t.id=?1 AND q.kind='create_task' AND q.depends_on_entity=t.list_id AND ((q.state='pending' AND NOT EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id)) OR (q.state='prepared' AND EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id AND a.account_id=q.account_id AND a.state='prepared'))) AND json_valid(q.payload) AND json_extract(q.payload,'$.id')=t.id AND json_extract(q.payload,'$.uid')=t.ical_uid AND json_extract(q.payload,'$.list_id')=t.list_id AND json_extract(q.payload,'$.title')=t.title AND json_extract(q.payload,'$.completed')=t.completed AND COALESCE(json_extract(q.payload,'$.priority'),0)=t.priority AND json_extract(q.payload,'$.due_date') IS t.due_date AND json_extract(q.payload,'$.recurrence_rule') IS t.recurrence_rule AND COALESCE(json_extract(q.payload,'$.description'),'')=t.description AND json_extract(q.payload,'$.parent_uid') IS COALESCE(t.parent_remote_uid,(SELECT p.ical_uid FROM tasks p WHERE p.id=t.parent_id AND p.list_id=t.list_id AND p.deleted=0)) AND NOT EXISTS(SELECT 1 FROM mutation_queue other WHERE other.entity_id=t.id AND other.id<>q.id AND other.state<>'acknowledged')", params![id,account], |r| r.get(0)).optional()?.ok_or(Error::InvalidUploadState)?;
            tx.execute("UPDATE upload_attempts SET state='acknowledged' WHERE operation_id=?1 AND state='prepared'", [&operation])?;
            tx.execute("UPDATE mutation_queue SET state='acknowledged',last_error='Superseded by an unsent local edit' WHERE id=?1", [&operation])?;
            tx.execute(
                "UPDATE tasks SET due_date=?2 WHERE id=?1",
                params![id, due_date],
            )?;
            tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,payload,state) SELECT ?1,?2,?3,'create_task',?4,json_set(payload,'$.due_date',?5),'pending' FROM mutation_queue WHERE id=?6", params![Uuid::new_v4().to_string(),account,id,list,due_date,operation])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Change multiline text on a task that has not been uploaded.
    pub fn set_unsent_task_description(
        &mut self,
        id: &str,
        expected: &str,
        description: &str,
    ) -> Result<(), Error> {
        if description.len() > 262_144
            || description
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\t')
        {
            return Err(Error::InvalidRemoteResource);
        }
        let tx = self.db.transaction()?;
        let (account,list,local,current): (String,String,bool,String) = tx.query_row("SELECT l.account_id,t.list_id,l.remote_url IS NULL,t.description FROM tasks t JOIN task_lists l ON l.id=t.list_id WHERE t.id=?1 AND t.remote_url IS NULL AND t.deleted=0", [id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?.ok_or(Error::NotFound)?;
        if current != expected {
            return Err(Error::StaleTask);
        }
        if current == description {
            return Ok(());
        }
        if local {
            tx.execute(
                "UPDATE tasks SET description=?2 WHERE id=?1",
                params![id, description],
            )?;
            tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,base_etag,payload,state) SELECT ?1,?2,id,'update_task',etag,json_object('id',id,'list_id',list_id,'uid',ical_uid,'title',title,'completed',json(CASE WHEN completed THEN 'true' ELSE 'false' END),'priority',priority,'due_date',due_date,'recurrence_rule',recurrence_rule,'description',description),'pending' FROM tasks WHERE id=?3", params![Uuid::new_v4().to_string(),account,id])?;
        } else {
            let operation: String = tx.query_row("SELECT q.id FROM tasks t JOIN mutation_queue q ON q.entity_id=t.id AND q.account_id=?2 WHERE t.id=?1 AND q.kind='create_task' AND q.depends_on_entity=t.list_id AND ((q.state='pending' AND NOT EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id)) OR (q.state='prepared' AND EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id AND a.account_id=q.account_id AND a.state='prepared'))) AND json_valid(q.payload) AND json_extract(q.payload,'$.id')=t.id AND json_extract(q.payload,'$.uid')=t.ical_uid AND json_extract(q.payload,'$.list_id')=t.list_id AND json_extract(q.payload,'$.title')=t.title AND json_extract(q.payload,'$.completed')=t.completed AND COALESCE(json_extract(q.payload,'$.priority'),0)=t.priority AND json_extract(q.payload,'$.due_date') IS t.due_date AND json_extract(q.payload,'$.recurrence_rule') IS t.recurrence_rule AND COALESCE(json_extract(q.payload,'$.description'),'')=t.description AND json_extract(q.payload,'$.parent_uid') IS COALESCE(t.parent_remote_uid,(SELECT p.ical_uid FROM tasks p WHERE p.id=t.parent_id AND p.list_id=t.list_id AND p.deleted=0)) AND NOT EXISTS(SELECT 1 FROM mutation_queue other WHERE other.entity_id=t.id AND other.id<>q.id AND other.state<>'acknowledged')", params![id,account], |r| r.get(0)).optional()?.ok_or(Error::InvalidUploadState)?;
            tx.execute("UPDATE upload_attempts SET state='acknowledged' WHERE operation_id=?1 AND state='prepared'", [&operation])?;
            tx.execute("UPDATE mutation_queue SET state='acknowledged',last_error='Superseded by an unsent local edit' WHERE id=?1", [&operation])?;
            tx.execute(
                "UPDATE tasks SET description=?2 WHERE id=?1",
                params![id, description],
            )?;
            tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,payload,state) SELECT ?1,?2,?3,'create_task',?4,json_set(payload,'$.description',?5),'pending' FROM mutation_queue WHERE id=?6", params![Uuid::new_v4().to_string(),account,id,list,description,operation])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Change a local-list priority and keep the edit in the durable queue.
    pub fn set_local_task_priority(
        &mut self,
        id: &str,
        expected: u8,
        priority: u8,
    ) -> Result<(), Error> {
        if priority > 9 {
            return Err(Error::InvalidRemoteResource);
        }
        let tx = self.db.transaction()?;
        let (account, local, current): (String, bool, u8) = tx.query_row("SELECT l.account_id,l.remote_url IS NULL AND t.remote_url IS NULL,t.priority FROM tasks t JOIN task_lists l ON l.id=t.list_id WHERE t.id=?1 AND t.deleted=0", [id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or(Error::NotFound)?;
        if !local {
            return Err(Error::RemotePermissionsUnknown);
        }
        if current != expected {
            return Err(Error::StaleTask);
        }
        if current == priority {
            return Ok(());
        }
        tx.execute(
            "UPDATE tasks SET priority=?2 WHERE id=?1",
            params![id, priority],
        )?;
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,base_etag,payload,state) SELECT ?1,?2,id,'update_task',etag,json_object('id',id,'list_id',list_id,'uid',ical_uid,'title',title,'completed',json(CASE WHEN completed THEN 'true' ELSE 'false' END),'priority',priority,'due_date',due_date,'recurrence_rule',recurrence_rule,'description',description),'pending' FROM tasks WHERE id=?3", params![Uuid::new_v4().to_string(),account,id])?;
        tx.commit()?;
        Ok(())
    }

    /// Change a creation snapshot before its request enters flight.
    pub fn set_unsent_creation_priority(
        &mut self,
        id: &str,
        expected: u8,
        priority: u8,
    ) -> Result<(), Error> {
        if priority > 9 {
            return Err(Error::InvalidRemoteResource);
        }
        let tx = self.db.transaction()?;
        let (operation,account,list,current): (String,String,String,u8) = tx.query_row("SELECT q.id,q.account_id,t.list_id,t.priority FROM tasks t JOIN task_lists l ON l.id=t.list_id JOIN mutation_queue q ON q.entity_id=t.id AND q.account_id=l.account_id WHERE t.id=?1 AND t.remote_url IS NULL AND t.deleted=0 AND l.remote_url IS NOT NULL AND q.kind='create_task' AND ((q.state='pending' AND NOT EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id)) OR (q.state='prepared' AND EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id AND a.account_id=q.account_id AND a.state='prepared'))) AND q.depends_on_entity=t.list_id AND json_valid(q.payload) AND json_extract(q.payload,'$.id')=t.id AND json_extract(q.payload,'$.uid')=t.ical_uid AND json_extract(q.payload,'$.list_id')=t.list_id AND json_extract(q.payload,'$.title')=t.title AND json_extract(q.payload,'$.completed')=t.completed AND COALESCE(json_extract(q.payload,'$.priority'),0)=t.priority AND json_extract(q.payload,'$.due_date') IS t.due_date AND json_extract(q.payload,'$.recurrence_rule') IS t.recurrence_rule AND COALESCE(json_extract(q.payload,'$.description'),'')=t.description AND json_extract(q.payload,'$.parent_uid') IS COALESCE(t.parent_remote_uid,(SELECT p.ical_uid FROM tasks p WHERE p.id=t.parent_id AND p.list_id=t.list_id AND p.deleted=0)) AND NOT EXISTS(SELECT 1 FROM mutation_queue other WHERE other.entity_id=t.id AND other.id<>q.id AND other.state<>'acknowledged')", [id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?.ok_or(Error::InvalidUploadState)?;
        if current != expected {
            return Err(Error::StaleTask);
        }
        if current == priority {
            return Ok(());
        }
        tx.execute("UPDATE upload_attempts SET state='acknowledged' WHERE operation_id=?1 AND state='prepared'", [&operation])?;
        tx.execute("UPDATE mutation_queue SET state='acknowledged',last_error='Superseded by an unsent local edit' WHERE id=?1", [&operation])?;
        tx.execute(
            "UPDATE tasks SET priority=?2 WHERE id=?1",
            params![id, priority],
        )?;
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,payload,state) SELECT ?1,?2,?3,'create_task',?4,json_set(payload,'$.priority',?5),'pending' FROM mutation_queue WHERE id=?6", params![Uuid::new_v4().to_string(),account,id,list,priority,operation])?;
        tx.commit()?;
        Ok(())
    }

    /// Replace an unsent creation snapshot with a completion change.
    pub fn set_unsent_creation_completion(
        &mut self,
        id: &str,
        expected_completed: bool,
        completed_at: Option<&str>,
    ) -> Result<(), Error> {
        self.set_unsent_creation_completion_guarded(id, expected_completed, completed_at, None)
    }

    pub fn set_unsent_creation_completion_guarded(
        &mut self,
        id: &str,
        expected_completed: bool,
        completed_at: Option<&str>,
        reminder: Option<&ReminderGuard>,
    ) -> Result<(), Error> {
        if let Some(value) = completed_at
            && (value.len() != 16
                || chrono::NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%SZ").is_err())
        {
            return Err(Error::InvalidRemoteResource);
        }
        let tx = self.db.transaction()?;
        if let Some(guard) = reminder {
            let list_id: String = tx
                .query_row("SELECT list_id FROM tasks WHERE id=?1", [id], |r| r.get(0))
                .optional()?
                .ok_or(Error::NotFound)?;
            check_reminder_guard(&tx, guard, &list_id, None, Some(id))?;
        }
        let (operation, account, list, current): (String, String, String, bool) = tx.query_row(
            "SELECT q.id,q.account_id,t.list_id,t.completed FROM tasks t JOIN task_lists l ON l.id=t.list_id JOIN mutation_queue q ON q.entity_id=t.id AND q.account_id=l.account_id WHERE t.id=?1 AND t.remote_url IS NULL AND t.deleted=0 AND l.remote_url IS NOT NULL AND q.kind='create_task' AND ((q.state='pending' AND NOT EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id)) OR (q.state='prepared' AND EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id AND a.account_id=q.account_id AND a.state='prepared'))) AND q.depends_on_entity=t.list_id AND json_valid(q.payload) AND json_extract(q.payload,'$.id')=t.id AND json_extract(q.payload,'$.uid')=t.ical_uid AND json_extract(q.payload,'$.list_id')=t.list_id AND json_extract(q.payload,'$.title')=t.title AND json_extract(q.payload,'$.completed')=t.completed AND COALESCE(json_extract(q.payload,'$.priority'),0)=t.priority AND json_extract(q.payload,'$.due_date') IS t.due_date AND json_extract(q.payload,'$.recurrence_rule') IS t.recurrence_rule AND COALESCE(json_extract(q.payload,'$.description'),'')=t.description AND json_extract(q.payload,'$.parent_uid') IS COALESCE(t.parent_remote_uid,(SELECT p.ical_uid FROM tasks p WHERE p.id=t.parent_id AND p.list_id=t.list_id AND p.deleted=0)) AND NOT EXISTS(SELECT 1 FROM mutation_queue other WHERE other.entity_id=t.id AND other.id<>q.id AND other.state<>'acknowledged')",
            [id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
        ).optional()?.ok_or(Error::InvalidUploadState)?;
        if current != expected_completed {
            return Err(Error::StaleTask);
        }
        let completed = completed_at.is_some();
        if completed
            && tx.query_row(
                "SELECT recurrence_rule IS NOT NULL FROM tasks WHERE id=?1",
                [id],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(Error::InvalidUploadState);
        }
        if current == completed {
            return Ok(());
        }
        tx.execute("UPDATE upload_attempts SET state='acknowledged' WHERE operation_id=?1 AND state='prepared'", [&operation])?;
        tx.execute("UPDATE mutation_queue SET state='acknowledged',last_error='Superseded by an unsent local edit' WHERE id=?1", [&operation])?;
        tx.execute(
            "UPDATE tasks SET completed=?2 WHERE id=?1",
            params![id, completed],
        )?;
        tx.execute("UPDATE task_details SET status=CASE WHEN ?2 THEN 'COMPLETED' ELSE 'NEEDS-ACTION' END,percent=CASE WHEN ?2 THEN 100 ELSE 0 END WHERE task_id=?1", params![id,completed])?;
        if completed {
            tx.execute("DELETE FROM local_reminders WHERE task_id=?1", [id])?;
        }
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,payload,state) SELECT ?1,?2,?3,'create_task',?4,json_set(payload,'$.completed',json(CASE WHEN ?5 THEN 'true' ELSE 'false' END),'$.completed_at',?6,'$.status',CASE WHEN ?5 THEN 'COMPLETED' ELSE 'NEEDS-ACTION' END,'$.percent',CASE WHEN ?5 THEN 100 ELSE 0 END),'pending' FROM mutation_queue WHERE id=?7", params![Uuid::new_v4().to_string(),account,id,list,completed,completed_at,operation])?;
        tx.commit()?;
        Ok(())
    }

    /// Cancel a creation that has never been sent. Keep its
    /// snapshot and a local tombstone so cancellation remains auditable.
    pub fn cancel_unsent_creation(&mut self, expected: &Task) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE parent_id=?1 AND deleted=0)",
            [&expected.id],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::HasSubtasks);
        }
        let (operation, title, completed, priority, due_date, description, recurrence): (String, String, bool, u8, Option<String>, String, Option<String>) = tx.query_row(
            "SELECT q.id,t.title,t.completed,t.priority,t.due_date,t.description,t.recurrence_rule FROM tasks t JOIN task_lists l ON l.id=t.list_id JOIN mutation_queue q ON q.entity_id=t.id AND q.account_id=l.account_id WHERE t.id=?1 AND t.list_id=?2 AND t.remote_url IS NULL AND t.deleted=0 AND l.remote_url IS NOT NULL AND q.kind='create_task' AND ((q.state='pending' AND NOT EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id)) OR (q.state='prepared' AND EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id AND a.account_id=q.account_id AND a.state='prepared'))) AND q.depends_on_entity=t.list_id AND json_valid(q.payload) AND json_extract(q.payload,'$.id')=t.id AND json_extract(q.payload,'$.uid')=t.ical_uid AND json_extract(q.payload,'$.list_id')=t.list_id AND json_extract(q.payload,'$.title')=t.title AND json_extract(q.payload,'$.completed')=t.completed AND COALESCE(json_extract(q.payload,'$.priority'),0)=t.priority AND json_extract(q.payload,'$.due_date') IS t.due_date AND json_extract(q.payload,'$.recurrence_rule') IS t.recurrence_rule AND COALESCE(json_extract(q.payload,'$.description'),'')=t.description AND json_extract(q.payload,'$.parent_uid') IS COALESCE(t.parent_remote_uid,(SELECT p.ical_uid FROM tasks p WHERE p.id=t.parent_id AND p.list_id=t.list_id AND p.deleted=0)) AND NOT EXISTS(SELECT 1 FROM mutation_queue other WHERE other.entity_id=t.id AND other.id<>q.id AND other.state<>'acknowledged')",
            params![expected.id,expected.list_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?)),
        ).optional()?.ok_or(Error::InvalidUploadState)?;
        if title != expected.title
            || completed != expected.completed
            || priority != expected.priority
            || due_date != expected.due_date
            || recurrence != expected.recurrence_rule
            || description != expected.description
        {
            return Err(Error::StaleTask);
        }
        tx.execute("UPDATE upload_attempts SET state='acknowledged' WHERE operation_id=?1 AND state='prepared'", [&operation])?;
        tx.execute("UPDATE mutation_queue SET state='acknowledged',last_error='Canceled before upload by user' WHERE id=?1", [&operation])?;
        tx.execute("UPDATE tasks SET deleted=1 WHERE id=?1", [&expected.id])?;
        tx.commit()?;
        Ok(())
    }

    /// Delete only the displayed version of a task in a local list.
    pub fn delete_local_task(&mut self, expected: &Task) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE parent_id=?1 AND deleted=0)",
            [&expected.id],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::HasSubtasks);
        }
        let (account, local, title, completed, priority, due_date, description): (String, bool, String, bool, u8, Option<String>, String) = tx.query_row("SELECT l.account_id,l.remote_url IS NULL AND t.remote_url IS NULL,t.title,t.completed,t.priority,t.due_date,t.description FROM tasks t JOIN task_lists l ON l.id=t.list_id WHERE t.id=?1 AND t.list_id=?2 AND t.deleted=0", params![expected.id,expected.list_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).optional()?.ok_or(Error::NotFound)?;
        if !local {
            return Err(Error::RemotePermissionsUnknown);
        }
        if title != expected.title
            || completed != expected.completed
            || priority != expected.priority
            || due_date != expected.due_date
            || description != expected.description
        {
            return Err(Error::StaleTask);
        }
        tx.execute("UPDATE tasks SET deleted=1 WHERE id=?1", [&expected.id])?;
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,base_etag,payload,state) SELECT ?1,?2,id,'delete_task',etag,json_object('id',id,'list_id',list_id,'uid',ical_uid,'remote_url',remote_url),'pending' FROM tasks WHERE id=?3", params![Uuid::new_v4().to_string(),account,expected.id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_task(&mut self, id: &str) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE parent_id=?1 AND deleted=0)",
            [id],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::HasSubtasks);
        }
        let account: String = tx.query_row("SELECT l.account_id FROM tasks t JOIN task_lists l ON l.id=t.list_id WHERE t.id=?1 AND t.deleted=0", [id], |r| r.get(0)).optional()?.ok_or(Error::NotFound)?;
        tx.execute("UPDATE tasks SET deleted=1 WHERE id=?1", [id])?;
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,base_etag,payload,state) SELECT ?1,?2,id,'delete_task',etag,json_object('id',id,'list_id',list_id,'uid',ical_uid,'remote_url',remote_url),'pending' FROM tasks WHERE id=?3", params![Uuid::new_v4().to_string(),account,id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn has_remote_pending_work(
        &self,
        account_id: &str,
        list_id: &str,
        remote_url: &str,
    ) -> Result<bool, Error> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM task_lists l WHERE l.id=?2 AND l.account_id=?1 AND (EXISTS(SELECT 1 FROM property_drafts WHERE list_id=?2 AND remote_url=?3) OR EXISTS(SELECT 1 FROM remote_summary_drafts WHERE list_id=?2 AND remote_url=?3) OR EXISTS(SELECT 1 FROM remote_description_drafts WHERE list_id=?2 AND remote_url=?3) OR EXISTS(SELECT 1 FROM remote_completion_drafts WHERE list_id=?2 AND remote_url=?3) OR EXISTS(SELECT 1 FROM remote_priority_drafts WHERE list_id=?2 AND remote_url=?3) OR EXISTS(SELECT 1 FROM remote_due_date_drafts WHERE list_id=?2 AND remote_url=?3) OR EXISTS(SELECT 1 FROM server_reminder_drafts WHERE list_id=?2 AND remote_url=?3) OR EXISTS(SELECT 1 FROM remote_deletion_drafts WHERE list_id=?2 AND remote_url=?3) OR EXISTS(SELECT 1 FROM tasks t JOIN mutation_queue q ON q.entity_id=t.id WHERE t.list_id=?2 AND t.remote_url=?3 AND q.state<>'acknowledged'))) ", params![account_id,list_id,remote_url], |r| r.get(0))?)
    }

    pub fn task_details(&self, id: &str) -> Result<TaskDetails, Error> {
        self.db.query_row("SELECT d.start_date,CASE WHEN t.completed THEN 'COMPLETED' ELSE COALESCE(NULLIF(d.status,'COMPLETED'),'NEEDS-ACTION') END,CASE WHEN t.completed THEN 100 ELSE COALESCE(d.percent,0) END,COALESCE(d.location,''),COALESCE(d.tags,''),COALESCE(d.url,''),COALESCE(d.class,''),t.parent_id FROM tasks t LEFT JOIN task_details d ON d.task_id=t.id WHERE t.id=?1 AND t.deleted=0", [id], |r| Ok(TaskDetails { start_date:r.get(0)?, status:r.get(1)?, percent:r.get(2)?, location:r.get(3)?, tags:r.get(4)?, url:r.get(5)?, class:r.get(6)?, parent_id:r.get(7)? })).optional()?.ok_or(Error::NotFound)
    }

    /// Apply a guarded, atomic edit to a local-only task.
    pub fn set_local_task_details(
        &mut self,
        id: &str,
        expected: &TaskDetails,
        details: &TaskDetails,
    ) -> Result<(), Error> {
        self.set_local_task_details_inner(id, expected, details, None)
    }

    fn set_local_task_details_inner(
        &mut self,
        id: &str,
        expected: &TaskDetails,
        details: &TaskDetails,
        workflow: Option<TaskFilter>,
    ) -> Result<(), Error> {
        if let Some(date) = &details.start_date {
            let parsed = chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
                .map_err(|_| Error::InvalidRemoteResource)?;
            if parsed.format("%Y-%m-%d").to_string() != *date {
                return Err(Error::InvalidRemoteResource);
            }
        }
        if !matches!(
            details.status.as_str(),
            "NEEDS-ACTION" | "IN-PROCESS" | "COMPLETED" | "CANCELLED"
        ) || details.percent > 100
            || (details.status == "COMPLETED") != (details.percent == 100)
            || !matches!(
                details.class.as_str(),
                "" | "PUBLIC" | "PRIVATE" | "CONFIDENTIAL"
            )
            || [&details.location, &details.tags, &details.url]
                .iter()
                .any(|v| v.len() > 8192 || v.chars().any(char::is_control))
        {
            return Err(Error::InvalidRemoteResource);
        }
        if self.task_details(id)? != *expected {
            return Err(Error::StaleTask);
        }
        let tx = self.db.transaction()?;
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND due_date<?2)",
            params![id, details.start_date],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::InvalidRemoteResource);
        }
        let (account,list,local,completed): (String,String,bool,bool) = tx.query_row("SELECT l.account_id,t.list_id,l.remote_url IS NULL,t.completed FROM tasks t JOIN task_lists l ON l.id=t.list_id WHERE t.id=?1 AND t.deleted=0 AND t.remote_url IS NULL", [id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?.ok_or(Error::NotFound)?;
        // A change between custom labels on the same underlying state is
        // device-only. Keep any existing upload snapshot and queue entry intact.
        if let Some(filter) = workflow
            && expected == details
        {
            let uid: String =
                tx.query_row("SELECT ical_uid FROM tasks WHERE id=?1", [id], |row| {
                    row.get(0)
                })?;
            write_status_assignment(&tx, &account, &uid, filter)?;
            tx.commit()?;
            return Ok(());
        }
        let operation: Option<String> = if local {
            None
        } else {
            Some(tx.query_row("SELECT q.id FROM tasks t JOIN mutation_queue q ON q.entity_id=t.id AND q.account_id=?2 WHERE t.id=?1 AND q.kind='create_task' AND q.depends_on_entity=t.list_id AND ((q.state='pending' AND NOT EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id)) OR (q.state='prepared' AND EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id AND a.account_id=q.account_id AND a.state='prepared'))) AND json_valid(q.payload) AND json_extract(q.payload,'$.id')=t.id AND json_extract(q.payload,'$.uid')=t.ical_uid AND json_extract(q.payload,'$.list_id')=t.list_id AND json_extract(q.payload,'$.title')=t.title AND json_extract(q.payload,'$.completed')=t.completed AND COALESCE(json_extract(q.payload,'$.priority'),0)=t.priority AND json_extract(q.payload,'$.due_date') IS t.due_date AND json_extract(q.payload,'$.recurrence_rule') IS t.recurrence_rule AND COALESCE(json_extract(q.payload,'$.description'),'')=t.description AND json_extract(q.payload,'$.parent_uid') IS COALESCE(t.parent_remote_uid,(SELECT p.ical_uid FROM tasks p WHERE p.id=t.parent_id AND p.list_id=t.list_id AND p.deleted=0)) AND t.parent_remote_uid IS NULL AND NOT EXISTS(SELECT 1 FROM mutation_queue other WHERE other.entity_id=t.id AND other.id<>q.id AND other.state<>'acknowledged')", params![id,account], |r| r.get(0)).optional()?.ok_or(Error::InvalidUploadState)?)
        };
        if let Some(parent) = &details.parent_id {
            let valid: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND list_id=?2 AND deleted=0 AND remote_url IS NULL) AND NOT EXISTS(WITH RECURSIVE ancestors(id) AS (SELECT ?1 UNION SELECT t.parent_id FROM tasks t JOIN ancestors a ON t.id=a.id WHERE t.parent_id IS NOT NULL) SELECT 1 FROM ancestors WHERE id=?3)", params![parent,list,id], |r| r.get(0))?;
            if !valid {
                return Err(Error::InvalidRemoteResource);
            }
        }
        let new_completed = details.status == "COMPLETED";
        if new_completed
            && tx.query_row(
                "SELECT recurrence_rule IS NOT NULL FROM tasks WHERE id=?1",
                [id],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(Error::InvalidUploadState);
        }
        tx.execute("UPDATE tasks SET parent_id=?2,parent_remote_uid=NULL,parent_remote_url=NULL,completed=?3 WHERE id=?1", params![id,details.parent_id,new_completed])?;
        tx.execute("INSERT INTO task_details(task_id,start_date,status,percent,location,tags,url,class) VALUES (?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(task_id) DO UPDATE SET start_date=excluded.start_date,status=excluded.status,percent=excluded.percent,location=excluded.location,tags=excluded.tags,url=excluded.url,class=excluded.class", params![id,details.start_date,details.status,details.percent,details.location,details.tags,details.url,details.class])?;
        if details.start_date.is_none()
            && details.location.is_empty()
            && details.tags.is_empty()
            && details.url.is_empty()
            && details.class.is_empty()
            && ((details.status == "NEEDS-ACTION" && details.percent == 0)
                || (details.status == "COMPLETED" && details.percent == 100))
        {
            tx.execute("DELETE FROM task_details WHERE task_id=?1", [id])?;
        }
        if new_completed && !completed {
            tx.execute("DELETE FROM local_reminders WHERE task_id=?1", [id])?;
        }
        if let Some(operation) = operation {
            tx.execute("UPDATE upload_attempts SET state='acknowledged' WHERE operation_id=?1 AND state='prepared'", [&operation])?;
            tx.execute("UPDATE mutation_queue SET state='acknowledged',last_error='Superseded by an unsent local edit' WHERE id=?1", [&operation])?;
            tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,payload,state) SELECT ?1,?2,?3,'create_task',?4,json_set(payload,'$.start_date',?5,'$.status',?6,'$.percent',?7,'$.location',?8,'$.tags',?9,'$.url',?10,'$.class',?11,'$.parent_uid',(SELECT ical_uid FROM tasks WHERE id=?12),'$.completed',json(CASE WHEN ?13 THEN 'true' ELSE 'false' END),'$.completed_at',CASE WHEN ?13 THEN COALESCE(json_extract(payload,'$.completed_at'),strftime('%Y%m%dT%H%M%SZ','now')) ELSE NULL END),'pending' FROM mutation_queue WHERE id=?14", params![Uuid::new_v4().to_string(),account,id,list,details.start_date,details.status,details.percent,details.location,details.tags,details.url,details.class,details.parent_id,new_completed,operation])?;
        } else {
            tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,base_etag,payload,state) SELECT ?1,?2,id,'update_task',etag,json_object('id',id,'list_id',list_id,'uid',ical_uid,'title',title,'completed',json(CASE WHEN completed THEN 'true' ELSE 'false' END),'priority',priority,'due_date',due_date,'recurrence_rule',recurrence_rule,'description',description),'pending' FROM tasks WHERE id=?3", params![Uuid::new_v4().to_string(),account,id])?;
        }
        if let Some(filter) = workflow {
            let uid: String =
                tx.query_row("SELECT ical_uid FROM tasks WHERE id=?1", [id], |r| r.get(0))?;
            write_status_assignment(&tx, &account, &uid, filter)?;
        } else if details.status != expected.status || details.percent != expected.percent {
            tx.execute("DELETE FROM custom_task_status WHERE account_id=?1 AND uid=(SELECT ical_uid FROM tasks WHERE id=?2)",params![account,id])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn tasks(&self, list_id: &str) -> Result<Vec<Task>, Error> {
        let mut statement = self.db.prepare("SELECT id,list_id,title,completed,priority,due_date,description,parent_id,parent_remote_url,(SELECT fire_at FROM local_reminders WHERE task_id=tasks.id),recurrence_rule,(SELECT status_id FROM task_workflow WHERE task_id=tasks.id) FROM tasks WHERE list_id=?1 AND deleted=0 ORDER BY rowid")?;
        let rows = statement.query_map([list_id], |r| {
            Ok(Task {
                workflow_status: TaskFilter::from_id(r.get(11)?),
                id: r.get(0)?,
                list_id: r.get(1)?,
                title: r.get(2)?,
                completed: r.get(3)?,
                priority: r.get(4)?,
                due_date: r.get(5)?,
                description: r.get(6)?,
                parent_id: r.get(7)?,
                parent_remote_url: r.get(8)?,
                local_reminder_at: r.get(9)?,
                recurrence_rule: r.get(10)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Fetch a bounded page in stable insertion order, excluding tombstones.
    /// Resolve a local child's parent using its immutable UID, including the
    /// transition where the parent's creation has already been acknowledged.
    pub fn parent_uid(&self, list_id: &str, child_id: &str) -> Result<Option<String>, Error> {
        Ok(self
            .db
            .query_row(
                "SELECT COALESCE(c.parent_remote_uid,p.ical_uid) FROM tasks c
             LEFT JOIN tasks p ON p.id=c.parent_id AND p.list_id=c.list_id AND p.deleted=0
             WHERE c.id=?1 AND c.list_id=?2 AND c.deleted=0",
                params![child_id, list_id],
                |r| r.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten())
    }

    /// Return local relatives at the same offsets used by the task pager.
    /// Uploaded tasks are resolved from the server cache by the caller.
    pub fn related_local_tasks(
        &self,
        list_id: &str,
        local_id: Option<&str>,
        remote_uid: Option<&str>,
    ) -> Result<Vec<RelatedTask>, Error> {
        let mut query = self.db.prepare(
            "WITH visible AS (
                SELECT id,title,parent_id,parent_remote_uid,
                       ROW_NUMBER() OVER (ORDER BY rowid)-1 AS position
                FROM tasks WHERE list_id=?1 AND deleted=0 AND remote_url IS NULL
             )
             SELECT id,title,id IS (SELECT parent_id FROM visible WHERE id=?2) AS is_parent,position
             FROM visible WHERE id<>COALESCE(?2,'') AND (
                 id=(SELECT parent_id FROM visible WHERE id=?2) OR parent_id=?2 OR
                 parent_remote_uid=?3 OR parent_id IN
                    (SELECT id FROM tasks WHERE list_id=?1 AND ical_uid=?3 AND deleted=0)
             ) ORDER BY is_parent DESC, position",
        )?;
        let rows = query.query_map(params![list_id, local_id, remote_uid], |row| {
            Ok(RelatedTask {
                id: row.get(0)?,
                title: row.get(1)?,
                is_parent: row.get(2)?,
                offset: row.get::<_, i64>(3)? as u64,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn tasks_page(&self, list_id: &str, limit: u32, offset: u64) -> Result<Vec<Task>, Error> {
        self.filtered_tasks_page(list_id, limit, offset, false, TaskFilter::All)
    }

    pub fn unuploaded_tasks_page(
        &self,
        list_id: &str,
        limit: u32,
        offset: u64,
    ) -> Result<Vec<Task>, Error> {
        self.filtered_tasks_page(list_id, limit, offset, true, TaskFilter::All)
    }

    /// Stream just the local fields needed for navigation counts. Uploaded
    /// tasks on synced lists are counted from the effective server drafts.
    pub fn visit_local_task_states(
        &self,
        mut visit: impl FnMut(&str, bool, u8, Option<&str>, Option<&str>),
    ) -> Result<(), Error> {
        let mut statement=self.db.prepare_cached(
            "SELECT t.list_id,t.completed OR COALESCE(d.status='CANCELLED',0),t.priority,d.start_date,t.due_date
             FROM tasks t JOIN task_lists l ON l.id=t.list_id
             LEFT JOIN task_details d ON d.task_id=t.id
             WHERE t.deleted=0 AND (l.remote_url IS NULL OR t.remote_url IS NULL)")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let list: String = row.get(0)?;
            let start: Option<String> = row.get(3)?;
            let due: Option<String> = row.get(4)?;
            visit(
                &list,
                row.get(1)?,
                row.get(2)?,
                start.as_deref(),
                due.as_deref(),
            );
        }
        Ok(())
    }

    pub fn status_definitions(&self) -> Result<Vec<StatusDefinition>, Error> {
        let mut st = self
            .db
            .prepare("SELECT id,name FROM status_definitions ORDER BY position,id")?;
        Ok(st
            .query_map([], |r| {
                Ok(StatusDefinition {
                    filter: TaskFilter::from_id(r.get(0)?),
                    name: r.get(1)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?)
    }
    pub fn save_status(&mut self, filter: Option<TaskFilter>, name: &str) -> Result<(), Error> {
        let name = name.trim();
        if matches!(filter, Some(TaskFilter::All | TaskFilter::Custom(..=4)))
            || name.is_empty()
            || name.chars().count() > 32
            || name.chars().any(char::is_control)
            || name.eq_ignore_ascii_case("all")
        {
            return Err(Error::InvalidStatusName);
        }
        if self
            .status_definitions()?
            .iter()
            .any(|d| Some(d.filter) != filter && d.name.to_lowercase() == name.to_lowercase())
        {
            return Err(Error::InvalidStatusName);
        }
        match filter {
            None => {
                self.db.execute("INSERT INTO status_definitions(name,position) VALUES (?1,(SELECT COALESCE(MAX(position),0)+1 FROM status_definitions))",[name])?;
            }
            Some(f) => {
                if self.db.execute(
                    "UPDATE status_definitions SET name=?1 WHERE id=?2",
                    params![name, f.id()],
                )? == 0
                {
                    return Err(Error::NotFound);
                }
            }
        }
        Ok(())
    }
    pub fn move_status(&mut self, filter: TaskFilter, up: bool) -> Result<(), Error> {
        let mut defs = self.status_definitions()?;
        let i = defs
            .iter()
            .position(|d| d.filter == filter)
            .ok_or(Error::NotFound)?;
        let other = if up {
            i.checked_sub(1)
        } else {
            (i + 1 < defs.len()).then_some(i + 1)
        };
        if let Some(other) = other {
            defs.swap(i, other);
            let tx = self.db.transaction()?;
            for (position, definition) in defs.iter().enumerate() {
                tx.execute(
                    "UPDATE status_definitions SET position=?1 WHERE id=?2",
                    params![position as i64, definition.filter.id()],
                )?;
            }
            tx.commit()?;
        }
        Ok(())
    }
    pub fn remove_status(&mut self, filter: TaskFilter) -> Result<(), Error> {
        let TaskFilter::Custom(id @ 5..) = filter else {
            return Err(Error::InvalidStatusName);
        };
        // ON DELETE CASCADE removes only assignments for this custom status.
        if self
            .db
            .execute("DELETE FROM status_definitions WHERE id=?1", [id])?
            == 0
        {
            return Err(Error::NotFound);
        }
        Ok(())
    }
    pub fn custom_statuses(
        &self,
        list_id: &str,
    ) -> Result<std::collections::HashMap<String, TaskFilter>, Error> {
        let mut st=self.db.prepare("SELECT c.uid,c.status_id FROM custom_task_status c JOIN task_lists l ON l.account_id=c.account_id WHERE l.id=?1")?;
        Ok(st
            .query_map([list_id], |r| {
                Ok((r.get(0)?, TaskFilter::from_id(r.get(1)?)))
            })?
            .collect::<Result<_, _>>()?)
    }
    pub fn set_custom_status(
        &mut self,
        list_id: &str,
        uid: &str,
        filter: TaskFilter,
    ) -> Result<(), Error> {
        let account: String = self
            .db
            .query_row(
                "SELECT account_id FROM task_lists WHERE id=?1",
                [list_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        write_status_assignment(&self.db, &account, uid, filter)
    }

    pub fn task_status(&self, id: &str) -> Result<TaskFilter, Error> {
        let id = self
            .db
            .query_row(
                "SELECT status_id FROM task_workflow WHERE task_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        Ok(TaskFilter::from_id(id))
    }
    pub fn set_local_task_status(
        &mut self,
        id: &str,
        expected: &TaskDetails,
        filter: TaskFilter,
    ) -> Result<(), Error> {
        if filter == TaskFilter::All {
            return Err(Error::InvalidStatusName);
        }
        let mut details = expected.clone();
        details.status = filter.wire().into();
        details.percent = match filter {
            TaskFilter::Done => 100,
            TaskFilter::Doing => details.percent.clamp(1, 99),
            _ => 0,
        };
        self.set_local_task_details_inner(id, expected, &details, Some(filter))
    }

    pub fn task_filter_counts(
        &self,
        list_id: &str,
        unuploaded: bool,
    ) -> Result<std::collections::HashMap<TaskFilter, u64>, Error> {
        let mut counts = std::collections::HashMap::new();
        let mut st=self.db.prepare("SELECT w.status_id,count(*) FROM tasks t JOIN task_workflow w ON w.task_id=t.id WHERE t.list_id=?1 AND t.deleted=0 AND (?2=0 OR t.remote_url IS NULL) GROUP BY w.status_id")?;
        let rows = st.query_map(params![list_id, unuploaded], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? as u64))
        })?;
        for row in rows {
            let (id, count) = row?;
            *counts.entry(TaskFilter::All).or_insert(0) += count;
            counts.insert(TaskFilter::from_id(id), count);
        }
        Ok(counts)
    }

    pub fn filtered_tasks_page(
        &self,
        list_id: &str,
        limit: u32,
        offset: u64,
        unuploaded: bool,
        filter: TaskFilter,
    ) -> Result<Vec<Task>, Error> {
        if limit == 0 || limit > 100 || offset > i64::MAX as u64 {
            return Err(Error::InvalidPage);
        }
        let mut statement = self.db.prepare_cached(
            "SELECT t.id,t.list_id,t.title,t.completed,t.priority,t.due_date,t.description,t.parent_id,t.parent_remote_url,
                (SELECT fire_at FROM local_reminders WHERE task_id=t.id),t.recurrence_rule,w.status_id
             FROM tasks t JOIN task_workflow w ON w.task_id=t.id
             WHERE t.list_id=?1 AND t.deleted=0 AND (?4=0 OR t.remote_url IS NULL)
             AND (?5=0 OR w.status_id=?5) ORDER BY t.rowid LIMIT ?2 OFFSET ?3"
        )?;
        let rows = statement.query_map(
            params![list_id, limit, offset as i64, unuploaded, filter.id()],
            |r| {
                Ok(Task {
                    workflow_status: TaskFilter::from_id(r.get(11)?),
                    id: r.get(0)?,
                    list_id: r.get(1)?,
                    title: r.get(2)?,
                    completed: r.get(3)?,
                    priority: r.get(4)?,
                    due_date: r.get(5)?,
                    description: r.get(6)?,
                    parent_id: r.get(7)?,
                    parent_remote_url: r.get(8)?,
                    local_reminder_at: r.get(9)?,
                    recurrence_rule: r.get(10)?,
                })
            },
        )?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn task_count(&self, list_id: &str) -> Result<u64, Error> {
        let count: i64 = self.db.query_row(
            "SELECT count(*) FROM tasks WHERE list_id=?1 AND deleted=0",
            [list_id],
            |r| r.get(0),
        )?;
        Ok(count as u64)
    }

    /// Set or clear a device-local reminder using the displayed value as a
    /// stale-edit guard. Scheduling does not mutate the server task.
    pub fn set_local_reminder(
        &mut self,
        task_id: &str,
        expected: Option<i64>,
        fire_at: Option<i64>,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let (completed, current): (bool,Option<i64>) = tx.query_row("SELECT t.completed,r.fire_at FROM tasks t LEFT JOIN local_reminders r ON r.task_id=t.id WHERE t.id=?1 AND t.deleted=0 AND t.remote_url IS NULL", [task_id], |r| Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or(Error::NotFound)?;
        if current != expected {
            return Err(Error::StaleTask);
        }
        if current == fire_at {
            return Ok(());
        }
        if completed && fire_at.is_some() {
            return Err(Error::InvalidRemoteResource);
        }
        match fire_at {
            Some(fire_at) => {
                let revision: i64 = tx.query_row("UPDATE local_reminder_sequence SET revision=revision+1 WHERE id=1 RETURNING revision", [], |r| r.get(0))?;
                tx.execute("INSERT INTO local_reminders(task_id,fire_at,revision,requested_at) VALUES(?1,?2,?3,NULL) ON CONFLICT(task_id) DO UPDATE SET fire_at=excluded.fire_at,revision=excluded.revision,requested_at=NULL", params![task_id,fire_at,revision])?;
            }
            None => {
                tx.execute("DELETE FROM local_reminders WHERE task_id=?1", [task_id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Find a locally created task that is now represented by a remote resource.
    pub fn linked_local_reminder(
        &self,
        list_id: &str,
        remote_url: &str,
        uid: &str,
    ) -> Result<Option<(String, Option<i64>)>, Error> {
        Ok(self.db.query_row("SELECT t.id,r.fire_at FROM tasks t LEFT JOIN local_reminders r ON r.task_id=t.id WHERE t.list_id=?1 AND t.remote_url=?2 AND t.ical_uid=?3 AND t.deleted=0", params![list_id,remote_url,uid], |r| Ok((r.get(0)?,r.get(1)?))).optional()?)
    }

    /// Return the reminder for a server-created task, rejecting a reused URL.
    pub fn remote_local_reminder(
        &self,
        list_id: &str,
        remote_url: &str,
        uid: &str,
    ) -> Result<Option<i64>, Error> {
        let row: Option<(String, i64)> = self.db.query_row("SELECT ical_uid,fire_at FROM remote_local_reminders WHERE list_id=?1 AND remote_url=?2", params![list_id,remote_url], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
        match row {
            Some((stored_uid, fire_at)) if stored_uid == uid => Ok(Some(fire_at)),
            Some(_) => Err(Error::StaleTask),
            None => Ok(None),
        }
    }

    /// Set a reminder for a server-created task without creating a local task or server mutation.
    #[allow(clippy::too_many_arguments)]
    pub fn set_server_local_reminder(
        &mut self,
        account_id: &str,
        list_id: &str,
        remote: &RemoteResource,
        uid: &str,
        title: &str,
        expected: Option<i64>,
        fire_at: Option<i64>,
    ) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let valid: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM task_lists l JOIN remote_resource_versions v ON v.list_id=l.id WHERE l.id=?1 AND l.account_id=?2 AND v.remote_url=?3 AND v.etag=?4 AND v.icalendar=?5 AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=l.id) AND v.sequence=(SELECT version_sequence FROM remote_inventory_items WHERE list_id=l.id AND remote_url=v.remote_url)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=l.id) AND v.sequence=(SELECT version_sequence FROM remote_resource_heads WHERE list_id=l.id AND remote_url=v.remote_url))) AND NOT EXISTS(SELECT 1 FROM tasks t WHERE t.list_id=l.id AND t.remote_url=v.remote_url AND t.deleted=0) AND NOT EXISTS(SELECT 1 FROM remote_deletion_drafts d WHERE d.list_id=l.id AND d.remote_url=v.remote_url) AND (?6 IS NULL OR NOT EXISTS(SELECT 1 FROM remote_completion_drafts d WHERE d.list_id=l.id AND d.remote_url=v.remote_url AND d.completed_at IS NOT NULL)))", params![list_id,account_id,remote.url,remote.etag,remote.icalendar,fire_at], |r| r.get(0))?;
        if !valid {
            return Err(Error::StaleTask);
        }
        let current: Option<(String, i64)> = tx.query_row("SELECT ical_uid,fire_at FROM remote_local_reminders WHERE list_id=?1 AND remote_url=?2", params![list_id,remote.url], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
        if current
            .as_ref()
            .is_some_and(|(stored_uid, _)| stored_uid != uid)
            || current.as_ref().map(|(_, time)| *time) != expected
        {
            return Err(Error::StaleTask);
        }
        if expected == fire_at {
            return Ok(());
        }
        if let Some(fire_at) = fire_at {
            let revision: i64 = tx.query_row("UPDATE local_reminder_sequence SET revision=revision+1 WHERE id=1 RETURNING revision", [], |r| r.get(0))?;
            tx.execute("INSERT INTO remote_local_reminders(id,list_id,remote_url,ical_uid,title,fire_at,revision,requested_at) VALUES(?1,?2,?3,?4,?5,?6,?7,NULL) ON CONFLICT(list_id,remote_url) DO UPDATE SET title=excluded.title,fire_at=excluded.fire_at,revision=excluded.revision,requested_at=NULL", params![Uuid::new_v4().to_string(),list_id,remote.url,uid,title,fire_at,revision])?;
        } else {
            tx.execute("DELETE FROM remote_local_reminders WHERE list_id=?1 AND remote_url=?2 AND ical_uid=?3", params![list_id,remote.url,uid])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Edit a local reminder on a previously uploaded local task while guarding
    /// the exact observed server version and displayed reminder value.
    #[allow(clippy::too_many_arguments)]
    pub fn set_linked_remote_reminder(
        &mut self,
        account_id: &str,
        list_id: &str,
        remote: &RemoteResource,
        uid: &str,
        expected: Option<i64>,
        fire_at: Option<i64>,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let (task_id,current): (String,Option<i64>) = tx.query_row("SELECT t.id,r.fire_at FROM tasks t JOIN task_lists l ON l.id=t.list_id JOIN remote_resource_versions v ON v.list_id=t.list_id AND v.remote_url=t.remote_url LEFT JOIN local_reminders r ON r.task_id=t.id WHERE l.account_id=?1 AND t.list_id=?2 AND t.remote_url=?3 AND t.ical_uid=?4 AND t.deleted=0 AND v.etag=?5 AND v.icalendar=?6 AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=t.list_id) AND v.sequence=(SELECT version_sequence FROM remote_inventory_items WHERE list_id=t.list_id AND remote_url=t.remote_url)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=t.list_id) AND v.sequence=(SELECT version_sequence FROM remote_resource_heads WHERE list_id=t.list_id AND remote_url=t.remote_url))) AND NOT EXISTS(SELECT 1 FROM remote_deletion_drafts d WHERE d.list_id=t.list_id AND d.remote_url=t.remote_url) AND (?7 IS NULL OR NOT EXISTS(SELECT 1 FROM remote_completion_drafts d WHERE d.list_id=t.list_id AND d.remote_url=t.remote_url AND d.completed_at IS NOT NULL))", params![account_id,list_id,remote.url,uid,remote.etag,remote.icalendar,fire_at], |r| Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or(Error::StaleTask)?;
        if current != expected {
            return Err(Error::StaleTask);
        }
        if current == fire_at {
            return Ok(());
        }
        match fire_at {
            Some(fire_at) => {
                let revision: i64 = tx.query_row("UPDATE local_reminder_sequence SET revision=revision+1 WHERE id=1 RETURNING revision", [], |r| r.get(0))?;
                tx.execute("INSERT INTO local_reminders(task_id,fire_at,revision,requested_at) VALUES(?1,?2,?3,NULL) ON CONFLICT(task_id) DO UPDATE SET fire_at=excluded.fire_at,revision=excluded.revision,requested_at=NULL", params![task_id,fire_at,revision])?;
            }
            None => {
                tx.execute("DELETE FROM local_reminders WHERE task_id=?1", [task_id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Return a bounded batch of due reminders without claiming delivery.
    pub fn due_local_reminders(&self, now: i64) -> Result<Vec<LocalReminder>, Error> {
        self.due_local_reminders_page(now, 0)
    }

    /// Resolve only a still-current notification request, never an old revision.
    pub fn reminder_target(
        &self,
        id: &str,
        revision: i64,
    ) -> Result<Option<ReminderTarget>, Error> {
        Ok(self.db.query_row("SELECT * FROM (SELECT t.list_id,t.id,t.remote_url,t.ical_uid FROM local_reminders r JOIN tasks t ON t.id=r.task_id WHERE r.task_id=?1 AND r.revision=?2 AND r.requested_at IS NOT NULL AND t.deleted=0 AND (t.remote_url IS NOT NULL OR t.completed=0) UNION ALL SELECT r.list_id,NULL,r.remote_url,r.ical_uid FROM remote_local_reminders r WHERE r.id=?1 AND r.revision=?2 AND r.requested_at IS NOT NULL) WHERE list_id IN (SELECT l.id FROM task_lists l JOIN accounts a ON a.id=l.account_id WHERE a.signed_out=0) LIMIT 1", params![id,revision], |r| Ok(ReminderTarget { list_id:r.get(0)?, task_id:r.get(1)?, remote_url:r.get(2)?, uid:r.get(3)? })).optional()?)
    }

    /// Reschedule an already requested notification only while its revision and
    /// cached task version remain current. A failed check leaves it unchanged.
    pub fn snooze_reminder(
        &mut self,
        id: &str,
        revision: i64,
        fire_at: i64,
        observed_etag: Option<&str>,
    ) -> Result<bool, Error> {
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let next: i64 = tx.query_row(
            "UPDATE local_reminder_sequence SET revision=revision+1 WHERE id=1 RETURNING revision",
            [],
            |r| r.get(0),
        )?;
        let changed = tx.execute("UPDATE local_reminders SET fire_at=?3,revision=?4,requested_at=NULL WHERE task_id=?1 AND revision=?2 AND requested_at IS NOT NULL AND EXISTS(SELECT 1 FROM tasks t WHERE t.id=?1 AND t.deleted=0 AND ((t.remote_url IS NULL AND ?5 IS NULL AND t.completed=0) OR (t.remote_url IS NOT NULL AND ?5 IS NOT NULL AND NOT EXISTS(SELECT 1 FROM remote_deletion_drafts d WHERE d.list_id=t.list_id AND d.remote_url=t.remote_url) AND NOT EXISTS(SELECT 1 FROM remote_completion_drafts d WHERE d.list_id=t.list_id AND d.remote_url=t.remote_url AND d.completed_at IS NOT NULL) AND EXISTS(SELECT 1 FROM remote_resource_versions v WHERE v.list_id=t.list_id AND v.remote_url=t.remote_url AND v.etag=?5 AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=t.list_id) AND v.sequence=(SELECT version_sequence FROM remote_inventory_items WHERE list_id=t.list_id AND remote_url=t.remote_url)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=t.list_id) AND v.sequence=(SELECT version_sequence FROM remote_resource_heads WHERE list_id=t.list_id AND remote_url=t.remote_url)))))))", params![id,revision,fire_at,next,observed_etag])?;
        let changed = if changed == 0 {
            tx.execute("UPDATE remote_local_reminders SET fire_at=?3,revision=?4,requested_at=NULL WHERE id=?1 AND revision=?2 AND requested_at IS NOT NULL AND ?5 IS NOT NULL AND NOT EXISTS(SELECT 1 FROM remote_deletion_drafts d WHERE d.list_id=remote_local_reminders.list_id AND d.remote_url=remote_local_reminders.remote_url) AND NOT EXISTS(SELECT 1 FROM remote_completion_drafts d WHERE d.list_id=remote_local_reminders.list_id AND d.remote_url=remote_local_reminders.remote_url AND d.completed_at IS NOT NULL) AND EXISTS(SELECT 1 FROM remote_resource_versions v WHERE v.list_id=remote_local_reminders.list_id AND v.remote_url=remote_local_reminders.remote_url AND v.etag=?5 AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=v.list_id) AND v.sequence=(SELECT version_sequence FROM remote_inventory_items WHERE list_id=v.list_id AND remote_url=v.remote_url)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=v.list_id) AND v.sequence=(SELECT version_sequence FROM remote_resource_heads WHERE list_id=v.list_id AND remote_url=v.remote_url))))", params![id,revision,fire_at,next,observed_etag])?
        } else {
            changed
        };
        if changed != 1 {
            return Ok(false);
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn due_local_reminders_page(
        &self,
        now: i64,
        offset: u64,
    ) -> Result<Vec<LocalReminder>, Error> {
        if offset > i64::MAX as u64 {
            return Err(Error::InvalidPage);
        }
        let mut statement = self.db.prepare("SELECT * FROM (SELECT t.id,t.list_id,t.title,r.fire_at,r.revision,t.remote_url,t.ical_uid,l.title,0 FROM local_reminders r JOIN tasks t ON t.id=r.task_id JOIN task_lists l ON l.id=t.list_id WHERE l.account_id IN (SELECT id FROM accounts WHERE signed_out=0) AND r.fire_at<=?1 AND r.requested_at IS NULL AND t.deleted=0 AND (t.remote_url IS NOT NULL OR t.completed=0) AND NOT EXISTS(SELECT 1 FROM remote_deletion_drafts d WHERE d.list_id=t.list_id AND d.remote_url=t.remote_url) AND NOT EXISTS(SELECT 1 FROM remote_completion_drafts d WHERE d.list_id=t.list_id AND d.remote_url=t.remote_url AND d.completed_at IS NOT NULL) UNION ALL SELECT r.id,r.list_id,r.title,r.fire_at,r.revision,r.remote_url,r.ical_uid,l.title,1 FROM remote_local_reminders r JOIN task_lists l ON l.id=r.list_id WHERE l.account_id IN (SELECT id FROM accounts WHERE signed_out=0) AND r.fire_at<=?1 AND r.requested_at IS NULL AND NOT EXISTS(SELECT 1 FROM remote_deletion_drafts d WHERE d.list_id=r.list_id AND d.remote_url=r.remote_url) AND NOT EXISTS(SELECT 1 FROM remote_completion_drafts d WHERE d.list_id=r.list_id AND d.remote_url=r.remote_url AND d.completed_at IS NOT NULL)) ORDER BY 4,1 LIMIT 100 OFFSET ?2")?;
        let rows = statement.query_map(params![now, offset as i64], |r| {
            Ok(LocalReminder {
                task_id: r.get(0)?,
                list_id: r.get(1)?,
                list_title: r.get(7)?,
                title: r.get(2)?,
                fire_at: r.get(3)?,
                revision: r.get(4)?,
                remote_url: r.get(5)?,
                uid: r.get(6)?,
                remote_only: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Atomically record an OS notification request only if the task and the
    /// observed remote version still match the worker's preflight.
    pub fn claim_local_reminder(
        &mut self,
        reminder: &LocalReminder,
        now: i64,
        observed_etag: Option<&str>,
    ) -> Result<bool, Error> {
        if reminder.remote_only {
            let changed = self.db.execute("UPDATE remote_local_reminders SET requested_at=?4 WHERE ?5 IN (SELECT l.id FROM task_lists l JOIN accounts a ON a.id=l.account_id WHERE a.signed_out=0) AND EXISTS(SELECT 1 FROM notification_settings WHERE id=1 AND enabled=1) AND id=?1 AND fire_at=?2 AND revision=?3 AND requested_at IS NULL AND fire_at<=?4 AND list_id=?5 AND ical_uid=?6 AND remote_url=?7 AND ?8 IS NOT NULL AND NOT EXISTS(SELECT 1 FROM remote_deletion_drafts d WHERE d.list_id=?5 AND d.remote_url=?7) AND NOT EXISTS(SELECT 1 FROM remote_completion_drafts d WHERE d.list_id=?5 AND d.remote_url=?7 AND d.completed_at IS NOT NULL) AND EXISTS(SELECT 1 FROM remote_resource_versions v WHERE v.list_id=?5 AND v.remote_url=?7 AND v.etag=?8 AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?5) AND v.sequence=(SELECT version_sequence FROM remote_inventory_items WHERE list_id=?5 AND remote_url=?7)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?5) AND v.sequence=(SELECT version_sequence FROM remote_resource_heads WHERE list_id=?5 AND remote_url=?7))))", params![reminder.task_id,reminder.fire_at,reminder.revision,now,reminder.list_id,reminder.uid,reminder.remote_url,observed_etag])?;
            return Ok(changed == 1);
        }
        let changed = self.db.execute("UPDATE local_reminders SET requested_at=?4 WHERE ?5 IN (SELECT l.id FROM task_lists l JOIN accounts a ON a.id=l.account_id WHERE a.signed_out=0) AND EXISTS(SELECT 1 FROM notification_settings WHERE id=1 AND enabled=1) AND task_id=?1 AND fire_at=?2 AND revision=?3 AND requested_at IS NULL AND fire_at<=?4 AND EXISTS(SELECT 1 FROM tasks t WHERE t.id=?1 AND t.list_id=?5 AND t.ical_uid=?6 AND t.title=?7 AND t.deleted=0 AND ((t.remote_url IS NULL AND ?8 IS NULL AND t.completed=0) OR (t.remote_url=?9 AND ?8 IS NOT NULL AND NOT EXISTS(SELECT 1 FROM remote_deletion_drafts d WHERE d.list_id=t.list_id AND d.remote_url=t.remote_url) AND NOT EXISTS(SELECT 1 FROM remote_completion_drafts d WHERE d.list_id=t.list_id AND d.remote_url=t.remote_url AND d.completed_at IS NOT NULL) AND EXISTS(SELECT 1 FROM remote_resource_versions v WHERE v.list_id=t.list_id AND v.remote_url=t.remote_url AND v.etag=?8 AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=t.list_id) AND v.sequence=(SELECT version_sequence FROM remote_inventory_items WHERE list_id=t.list_id AND remote_url=t.remote_url)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=t.list_id) AND v.sequence=(SELECT version_sequence FROM remote_resource_heads WHERE list_id=t.list_id AND remote_url=t.remote_url)))))))", params![reminder.task_id,reminder.fire_at,reminder.revision,now,reminder.list_id,reminder.uid,reminder.title,observed_etag,reminder.remote_url])?;
        Ok(changed == 1)
    }

    /// Cancel a reminder only for the exact cached remote version that was
    /// verified as completed, unless the user has a pending reopen draft.
    pub fn clear_completed_local_reminder(
        &mut self,
        reminder: &LocalReminder,
        observed_etag: &str,
    ) -> Result<bool, Error> {
        if reminder.remote_only {
            let changed = self.db.execute("DELETE FROM remote_local_reminders WHERE id=?1 AND fire_at=?2 AND revision=?3 AND requested_at IS NULL AND list_id=?4 AND ical_uid=?5 AND remote_url=?6 AND NOT EXISTS(SELECT 1 FROM remote_completion_drafts d WHERE d.list_id=?4 AND d.remote_url=?6 AND d.completed_at IS NULL) AND EXISTS(SELECT 1 FROM remote_resource_versions v WHERE v.list_id=?4 AND v.remote_url=?6 AND v.etag=?7 AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?4) AND v.sequence=(SELECT version_sequence FROM remote_inventory_items WHERE list_id=?4 AND remote_url=?6)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?4) AND v.sequence=(SELECT version_sequence FROM remote_resource_heads WHERE list_id=?4 AND remote_url=?6))))", params![reminder.task_id,reminder.fire_at,reminder.revision,reminder.list_id,reminder.uid,reminder.remote_url,observed_etag])?;
            return Ok(changed == 1);
        }
        let changed = self.db.execute("DELETE FROM local_reminders WHERE task_id=?1 AND fire_at=?2 AND revision=?3 AND requested_at IS NULL AND EXISTS(SELECT 1 FROM tasks t JOIN remote_resource_versions v ON v.list_id=t.list_id AND v.remote_url=t.remote_url WHERE t.id=?1 AND t.list_id=?4 AND t.ical_uid=?5 AND t.remote_url=?6 AND t.deleted=0 AND v.etag=?7 AND NOT EXISTS(SELECT 1 FROM remote_completion_drafts d WHERE d.list_id=t.list_id AND d.remote_url=t.remote_url AND d.completed_at IS NULL) AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=t.list_id) AND v.sequence=(SELECT version_sequence FROM remote_inventory_items WHERE list_id=t.list_id AND remote_url=t.remote_url)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=t.list_id) AND v.sequence=(SELECT version_sequence FROM remote_resource_heads WHERE list_id=t.list_id AND remote_url=t.remote_url))))", params![reminder.task_id,reminder.fire_at,reminder.revision,reminder.list_id,reminder.uid,reminder.remote_url,observed_etag])?;
        Ok(changed == 1)
    }

    pub fn unuploaded_task_count(&self, list_id: &str) -> Result<u64, Error> {
        let count: i64 = self.db.query_row(
            "SELECT count(*) FROM tasks WHERE list_id=?1 AND deleted=0 AND remote_url IS NULL",
            [list_id],
            |r| r.get(0),
        )?;
        Ok(count as u64)
    }

    pub fn pending_count(&self) -> Result<i64, Error> {
        Ok(self.db.query_row(
            "SELECT count(*) + (SELECT count(*) FROM property_drafts WHERE account_id IN (SELECT id FROM accounts WHERE signed_out=0)) FROM mutation_queue WHERE state != 'acknowledged' AND account_id IN (SELECT id FROM accounts WHERE signed_out=0)",
            [],
            |r| r.get(0),
        )?)
    }

    pub fn pending_mutations(&self, account_id: &str) -> Result<Vec<PendingMutation>, Error> {
        let mut statement = self.db.prepare("SELECT id,entity_id,kind,payload,base_etag,depends_on_entity,state FROM mutation_queue WHERE account_id=?1 AND state != 'acknowledged' ORDER BY sequence")?;
        let rows = statement.query_map([account_id], |r| {
            Ok(PendingMutation {
                id: r.get(0)?,
                entity_id: r.get(1)?,
                kind: r.get(2)?,
                payload: r.get(3)?,
                base_etag: r.get(4)?,
                depends_on_entity: r.get(5)?,
                state: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Only creation attempts that can be sent or safely inspected are actionable.
    pub fn has_actionable_creations(&self, account_id: &str, list_id: &str) -> Result<bool, Error> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM mutation_queue WHERE account_id=?1 AND depends_on_entity=?2 AND kind='create_task' AND state IN ('pending','prepared','unknown'))",
            params![account_id, list_id], |r| r.get(0),
        )?)
    }

    pub fn has_actionable_changes(&self, account_id: &str, list_id: &str) -> Result<bool, Error> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM property_drafts WHERE account_id=?1 AND list_id=?2 AND blocked=0) OR EXISTS(SELECT 1 FROM mutation_queue WHERE account_id=?1 AND depends_on_entity=?2 AND kind IN ('create_task','update_remote_summary','update_remote_description','update_remote_completion','update_remote_priority','update_remote_due_date','delete_remote_resource') AND state IN ('pending','prepared','unknown'))",
            params![account_id, list_id], |r| r.get(0),
        )?)
    }

    /// A child can be sent only after its exact local parent identity has a
    /// confirmed remote resource. Unknown parent writes never unblock it.
    pub fn creation_parent_ready(
        &self,
        account_id: &str,
        operation_id: &str,
    ) -> Result<bool, Error> {
        let is_remote_parent: bool = self.db.query_row("SELECT EXISTS(SELECT 1 FROM mutation_queue q JOIN tasks t ON t.id=q.entity_id WHERE q.id=?1 AND q.account_id=?2 AND t.parent_remote_url IS NOT NULL)", params![operation_id,account_id], |r| r.get(0))?;
        if is_remote_parent {
            return Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM mutation_queue q JOIN tasks t ON t.id=q.entity_id JOIN task_lists l ON l.id=t.list_id WHERE q.id=?1 AND q.account_id=?2 AND q.kind='create_task' AND q.state IN ('pending','prepared') AND l.account_id=q.account_id AND q.depends_on_entity=t.list_id AND t.parent_id IS NULL AND t.parent_remote_url IS NOT NULL AND t.parent_remote_uid IS NOT NULL AND json_valid(q.payload) AND json_extract(q.payload,'$.parent_uid')=t.parent_remote_uid AND NOT EXISTS(SELECT 1 FROM remote_deletion_drafts d WHERE d.list_id=t.list_id AND d.remote_url=t.parent_remote_url) AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=t.list_id) AND EXISTS(SELECT 1 FROM remote_inventory_items WHERE list_id=t.list_id AND remote_url=t.parent_remote_url)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=t.list_id) AND EXISTS(SELECT 1 FROM remote_resource_heads WHERE list_id=t.list_id AND remote_url=t.parent_remote_url))))", params![operation_id,account_id], |r| r.get(0))?);
        }
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM mutation_queue q JOIN tasks t ON t.id=q.entity_id JOIN task_lists l ON l.id=t.list_id WHERE q.id=?1 AND q.account_id=?2 AND q.kind='create_task' AND q.state IN ('pending','prepared') AND l.account_id=q.account_id AND q.depends_on_entity=t.list_id AND json_valid(q.payload) AND ((t.parent_id IS NULL AND json_extract(q.payload,'$.parent_uid') IS NULL) OR EXISTS(SELECT 1 FROM tasks p JOIN mutation_queue parent_q ON parent_q.entity_id=p.id AND parent_q.account_id=q.account_id AND parent_q.kind='create_task' AND parent_q.state='acknowledged' JOIN upload_attempts a ON a.operation_id=parent_q.id AND a.account_id=q.account_id AND a.state='acknowledged' AND a.resource_url=p.remote_url WHERE p.id=t.parent_id AND p.list_id=t.list_id AND p.deleted=0 AND p.remote_url IS NOT NULL AND p.ical_uid=json_extract(q.payload,'$.parent_uid') AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=t.list_id) AND EXISTS(SELECT 1 FROM remote_inventory_items WHERE list_id=t.list_id AND remote_url=p.remote_url)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=t.list_id) AND EXISTS(SELECT 1 FROM remote_resource_heads WHERE list_id=t.list_id AND remote_url=p.remote_url))))))", params![operation_id,account_id], |r| r.get(0))?)
    }

    /// Return the currently observed parent for identity verification before a child upload.
    pub fn creation_parent_observation(
        &self,
        account_id: &str,
        operation_id: &str,
    ) -> Result<Option<(String, RemoteResource)>, Error> {
        let (list, parent_id, parent_url, parent_uid): (String,Option<String>,Option<String>,Option<String>) = self.db.query_row("SELECT t.list_id,t.parent_id,COALESCE(t.parent_remote_url,p.remote_url),COALESCE(t.parent_remote_uid,p.ical_uid) FROM mutation_queue q JOIN tasks t ON t.id=q.entity_id JOIN task_lists l ON l.id=t.list_id LEFT JOIN tasks p ON p.id=t.parent_id AND p.list_id=t.list_id WHERE q.id=?1 AND q.account_id=?2 AND q.kind='create_task' AND l.account_id=q.account_id", params![operation_id,account_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?.ok_or(Error::NotFound)?;
        if parent_id.is_none() && parent_url.is_none() && parent_uid.is_none() {
            return Ok(None);
        }
        let url = parent_url.ok_or(Error::InvalidUploadState)?;
        let uid = parent_uid.ok_or(Error::InvalidUploadState)?;
        let resource = self
            .observed_remote_resources(&list)?
            .into_iter()
            .find(|resource| resource.url == url)
            .ok_or(Error::InvalidUploadState)?;
        Ok(Some((uid, resource)))
    }

    /// Persist the exact request bytes before any network request is permitted.
    /// Preparing the same operation again is allowed only with identical bytes and URL.
    pub fn prepare_task_creation(
        &mut self,
        account_id: &str,
        operation_id: &str,
        resource_url: &str,
        body: &[u8],
    ) -> Result<(), Error> {
        if resource_url.is_empty() || body.is_empty() {
            return Err(Error::InvalidRemoteResource);
        }
        let tx = self.db.transaction()?;
        let existing: Option<(String, Vec<u8>, String)> = tx.query_row("SELECT resource_url,body,state FROM upload_attempts WHERE operation_id=?1 AND account_id=?2", params![operation_id,account_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        if let Some((url, bytes, state)) = existing {
            if url != resource_url || bytes != body || state != "prepared" {
                return Err(Error::InvalidUploadState);
            }
        } else {
            let eligible: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM mutation_queue q JOIN tasks t ON t.id=q.entity_id JOIN task_lists l ON l.id=t.list_id WHERE q.id=?1 AND q.account_id=?2 AND q.kind='create_task' AND q.state='pending' AND l.account_id=q.account_id AND l.remote_url IS NOT NULL AND t.remote_url IS NULL  AND json_valid(q.payload) AND json_extract(q.payload,'$.id')=t.id AND json_extract(q.payload,'$.list_id')=t.list_id AND json_extract(q.payload,'$.uid')=t.ical_uid AND json_extract(q.payload,'$.recurrence_rule') IS t.recurrence_rule AND json_extract(q.payload,'$.start_date') IS (SELECT start_date FROM task_details WHERE task_id=t.id) AND COALESCE(json_extract(q.payload,'$.status'),CASE WHEN t.completed THEN 'COMPLETED' ELSE 'NEEDS-ACTION' END)=COALESCE((SELECT status FROM task_details WHERE task_id=t.id),CASE WHEN t.completed THEN 'COMPLETED' ELSE 'NEEDS-ACTION' END) AND COALESCE(json_extract(q.payload,'$.percent'),CASE WHEN t.completed THEN 100 ELSE 0 END)=COALESCE((SELECT percent FROM task_details WHERE task_id=t.id),CASE WHEN t.completed THEN 100 ELSE 0 END) AND COALESCE(json_extract(q.payload,'$.location'),'')=COALESCE((SELECT location FROM task_details WHERE task_id=t.id),'') AND COALESCE(json_extract(q.payload,'$.tags'),'')=COALESCE((SELECT tags FROM task_details WHERE task_id=t.id),'') AND COALESCE(json_extract(q.payload,'$.url'),'')=COALESCE((SELECT url FROM task_details WHERE task_id=t.id),'') AND COALESCE(json_extract(q.payload,'$.class'),'')=COALESCE((SELECT class FROM task_details WHERE task_id=t.id),''))", params![operation_id,account_id], |r| r.get(0))?;
            if !eligible {
                return Err(Error::InvalidUploadState);
            }
            tx.execute("INSERT INTO upload_attempts(operation_id,account_id,resource_url,body,state) VALUES(?1,?2,?3,?4,'prepared')", params![operation_id,account_id,resource_url,body])?;
            tx.execute(
                "UPDATE mutation_queue SET state='prepared' WHERE id=?1",
                [operation_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Persist the exact MKCALENDAR request before it may be sent.
    pub fn prepare_list_creation(
        &mut self,
        account_id: &str,
        operation_id: &str,
        resource_url: &str,
        body: &[u8],
    ) -> Result<(), Error> {
        if resource_url.is_empty() || body.is_empty() {
            return Err(Error::InvalidRemoteResource);
        }
        let tx = self.db.transaction()?;
        let existing: Option<(String, Vec<u8>, String)> = tx.query_row("SELECT a.resource_url,a.body,a.state FROM upload_attempts a JOIN mutation_queue q ON q.id=a.operation_id WHERE a.operation_id=?1 AND a.account_id=?2 AND q.account_id=?2 AND q.kind='create_list' AND q.state='prepared'", params![operation_id,account_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        if let Some((url, bytes, state)) = existing {
            if url != resource_url || bytes != body || state != "prepared" {
                return Err(Error::InvalidUploadState);
            }
        } else {
            let eligible: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM mutation_queue q JOIN task_lists l ON l.id=q.entity_id WHERE q.id=?1 AND q.account_id=?2 AND q.kind='create_list' AND q.state='pending' AND l.account_id=q.account_id AND l.remote_url IS NULL  AND json_valid(q.payload) AND json_extract(q.payload,'$.id')=l.id AND json_extract(q.payload,'$.title')=l.title AND NOT EXISTS(SELECT 1 FROM upload_attempts a WHERE a.operation_id=q.id))", params![operation_id,account_id], |r| r.get(0))?;
            if !eligible {
                return Err(Error::InvalidUploadState);
            }
            let changed_retry: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM mutation_queue current JOIN mutation_queue previous ON previous.entity_id=current.entity_id AND previous.account_id=current.account_id JOIN upload_attempts a ON a.operation_id=previous.id WHERE current.id=?1 AND current.account_id=?2 AND previous.kind='create_list' AND a.state='unknown' AND (a.resource_url<>?3 OR a.body<>?4))", params![operation_id,account_id,resource_url,body], |r| r.get(0))?;
            if changed_retry {
                return Err(Error::InvalidUploadState);
            }
            tx.execute("INSERT INTO upload_attempts(operation_id,account_id,resource_url,body,state) VALUES(?1,?2,?3,?4,'prepared')", params![operation_id,account_id,resource_url,body])?;
            tx.execute(
                "UPDATE mutation_queue SET state='prepared' WHERE id=?1",
                [operation_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Bind a local list only after a confirmed successful creation response.
    pub fn acknowledge_list_creation(
        &mut self,
        account_id: &str,
        operation_id: &str,
    ) -> Result<(), Error> {
        self.bind_created_list(account_id, operation_id, "in_flight", None)
    }

    /// Bind an uncertain collection only after explicit user confirmation of
    /// a fresh server observation. This never claims the collection is ours.
    pub fn confirm_observed_list_creation(
        &mut self,
        account_id: &str,
        operation_id: &str,
        observed_url: &str,
    ) -> Result<(), Error> {
        self.bind_created_list(account_id, operation_id, "unknown", Some(observed_url))
    }

    /// Queue a user-requested retry while preserving the original uncertain attempt.
    pub fn retry_unknown_list_creation(
        &mut self,
        account_id: &str,
        operation_id: &str,
        expected_url: &str,
    ) -> Result<String, Error> {
        let tx = self.db.transaction()?;
        let (entity,payload): (String,String) = tx.query_row("SELECT q.entity_id,q.payload FROM mutation_queue q JOIN upload_attempts a ON a.operation_id=q.id JOIN task_lists l ON l.id=q.entity_id WHERE q.id=?1 AND q.account_id=?2 AND q.kind='create_list' AND q.state='unknown' AND a.account_id=q.account_id AND a.state='unknown' AND a.resource_url=?3 AND l.account_id=q.account_id AND l.remote_url IS NULL AND json_valid(q.payload) AND json_extract(q.payload,'$.id')=l.id AND json_extract(q.payload,'$.title')=l.title AND NOT EXISTS(SELECT 1 FROM mutation_queue other WHERE other.entity_id=q.entity_id AND other.account_id=q.account_id AND other.kind='create_list' AND other.id<>q.id AND other.state<>'acknowledged')", params![operation_id,account_id,expected_url], |r| Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or(Error::InvalidUploadState)?;
        let new_id = Uuid::new_v4().to_string();
        tx.execute("UPDATE mutation_queue SET state='acknowledged',last_error='User requested conditional retry; outcome remains unknown' WHERE id=?1", [operation_id])?;
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,payload,state) VALUES(?1,?2,?3,'create_list',?4,'pending')", params![new_id,account_id,entity,payload])?;
        tx.commit()?;
        Ok(new_id)
    }

    fn bind_created_list(
        &mut self,
        account_id: &str,
        operation_id: &str,
        required_state: &str,
        observed_url: Option<&str>,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let (list_id,url): (String,String) = tx.query_row("SELECT q.entity_id,a.resource_url FROM mutation_queue q JOIN upload_attempts a ON a.operation_id=q.id JOIN task_lists l ON l.id=q.entity_id WHERE q.id=?1 AND q.account_id=?2 AND q.kind='create_list' AND q.state=?3 AND a.account_id=q.account_id AND a.state=?3 AND l.account_id=q.account_id AND l.remote_url IS NULL AND (?4 IS NULL OR a.resource_url=?4) AND NOT EXISTS(SELECT 1 FROM task_lists other WHERE other.account_id=q.account_id AND other.remote_url=a.resource_url AND other.id<>l.id)", params![operation_id,account_id,required_state,observed_url], |r| Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or(Error::InvalidUploadState)?;
        tx.execute("UPDATE task_lists SET remote_url=?2,can_create=NULL,writable=NULL,can_delete=NULL WHERE id=?1", params![list_id,url])?;
        tx.execute(
            "UPDATE upload_attempts SET state='acknowledged' WHERE operation_id=?1",
            [operation_id],
        )?;
        tx.execute(
            "UPDATE mutation_queue SET state='acknowledged',last_error=?2 WHERE id=?1",
            params![
                operation_id,
                observed_url.map(|_| "User confirmed observed collection")
            ],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Consolidate legacy edits for newly uploaded lists or discovered lists with create permission.
    /// Existing queue rows remain as acknowledged history. Any ambiguous or
    /// previously attempted task is left untouched for explicit review.
    pub fn consolidate_offline_list_tasks(
        &mut self,
        account_id: &str,
        list_id: &str,
    ) -> Result<usize, Error> {
        let tx = self.db.transaction()?;
        let eligible_list: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM task_lists l JOIN mutation_queue q ON q.entity_id=l.id AND q.account_id=l.account_id JOIN upload_attempts a ON a.operation_id=q.id AND a.account_id=q.account_id WHERE l.id=?1 AND l.account_id=?2 AND l.remote_url IS NOT NULL AND q.kind='create_list' AND q.state='acknowledged' AND a.state='acknowledged' AND a.resource_url=l.remote_url) OR EXISTS(SELECT 1 FROM task_lists l WHERE l.id=?1 AND l.account_id=?2 AND l.remote_url IS NOT NULL AND l.can_create=1 AND NOT EXISTS(SELECT 1 FROM mutation_queue q WHERE q.entity_id=l.id AND q.kind='create_list'))", params![list_id,account_id], |r| r.get(0))?;
        if !eligible_list {
            return Ok(0);
        }
        let candidates: Vec<String> = {
            let mut statement = tx.prepare("SELECT t.id FROM tasks t WHERE t.list_id=?1 AND t.remote_url IS NULL AND (SELECT COUNT(*) FROM mutation_queue q WHERE q.entity_id=t.id AND q.state<>'acknowledged')>1")?;
            let rows = statement.query_map([list_id], |r| r.get(0))?;
            rows.collect::<Result<_, _>>()?
        };
        let mut consolidated = 0;
        for id in candidates {
            let safe: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM tasks t WHERE t.id=?1 AND t.list_id=?2 AND t.remote_url IS NULL AND (SELECT COUNT(*) FROM mutation_queue q WHERE q.entity_id=t.id AND q.state<>'acknowledged' AND q.kind='create_task')=1 AND NOT EXISTS(SELECT 1 FROM mutation_queue q LEFT JOIN upload_attempts a ON a.operation_id=q.id WHERE q.entity_id=t.id AND (a.operation_id IS NOT NULL OR (q.state<>'acknowledged' AND (q.state<>'pending' OR q.account_id<>?3 OR q.kind NOT IN ('create_task','update_task','delete_task') OR NOT json_valid(q.payload) OR json_extract(q.payload,'$.id') IS NOT t.id OR json_extract(q.payload,'$.list_id') IS NOT t.list_id OR json_extract(q.payload,'$.uid') IS NOT t.ical_uid)))) AND EXISTS(SELECT 1 FROM mutation_queue q WHERE q.entity_id=t.id AND q.state='pending' AND q.kind IN ('create_task','update_task') AND q.sequence=(SELECT MAX(x.sequence) FROM mutation_queue x WHERE x.entity_id=t.id AND x.state='pending' AND x.kind IN ('create_task','update_task')) AND json_extract(q.payload,'$.title') IS t.title AND json_extract(q.payload,'$.completed') IS t.completed AND COALESCE(json_extract(q.payload,'$.priority'),0)=t.priority AND json_extract(q.payload,'$.due_date') IS t.due_date AND json_extract(q.payload,'$.recurrence_rule') IS t.recurrence_rule AND COALESCE(json_extract(q.payload,'$.description'),'')=t.description) AND (SELECT kind FROM mutation_queue q WHERE q.entity_id=t.id AND q.state='pending' ORDER BY q.sequence DESC LIMIT 1)=CASE WHEN t.deleted=1 THEN 'delete_task' ELSE (SELECT kind FROM mutation_queue q WHERE q.entity_id=t.id AND q.state='pending' AND q.kind IN ('create_task','update_task') ORDER BY q.sequence DESC LIMIT 1) END)", params![id,list_id,account_id], |r| r.get(0))?;
            if !safe {
                continue;
            }
            let deleted: bool =
                tx.query_row("SELECT deleted FROM tasks WHERE id=?1", [&id], |r| r.get(0))?;
            let completed_at: Option<String> = tx.query_row("SELECT CASE WHEN t.completed=0 THEN NULL ELSE (SELECT strftime('%Y%m%dT%H%M%SZ', q.created_at) FROM mutation_queue q WHERE q.entity_id=t.id AND q.state='pending' AND q.kind IN ('create_task','update_task') AND json_extract(q.payload,'$.completed')=1 AND q.sequence>COALESCE((SELECT MAX(x.sequence) FROM mutation_queue x WHERE x.entity_id=t.id AND x.state='pending' AND x.kind IN ('create_task','update_task') AND json_extract(x.payload,'$.completed')=0),0) ORDER BY q.sequence LIMIT 1) END FROM tasks t WHERE t.id=?1", [&id], |r| r.get(0))?;
            if !deleted {
                let completed: bool =
                    tx.query_row("SELECT completed FROM tasks WHERE id=?1", [&id], |r| {
                        r.get(0)
                    })?;
                if completed && completed_at.is_none() {
                    continue;
                }
            }
            tx.execute("UPDATE mutation_queue SET state='acknowledged',last_error='Consolidated unsent offline edits' WHERE entity_id=?1 AND state='pending'", [&id])?;
            if !deleted {
                tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,payload,state) SELECT ?1,?2,t.id,'create_task',t.list_id,json_object('id',t.id,'list_id',t.list_id,'uid',t.ical_uid,'title',t.title,'completed',json(CASE WHEN t.completed THEN 'true' ELSE 'false' END),'completed_at',?3,'priority',t.priority,'due_date',t.due_date,'recurrence_rule',t.recurrence_rule,'description',t.description,'start_date',(SELECT start_date FROM task_details WHERE task_id=t.id),'status',COALESCE((SELECT status FROM task_details WHERE task_id=t.id),CASE WHEN t.completed THEN 'COMPLETED' ELSE 'NEEDS-ACTION' END),'percent',COALESCE((SELECT percent FROM task_details WHERE task_id=t.id),CASE WHEN t.completed THEN 100 ELSE 0 END),'location',COALESCE((SELECT location FROM task_details WHERE task_id=t.id),''),'tags',COALESCE((SELECT tags FROM task_details WHERE task_id=t.id),''),'url',COALESCE((SELECT url FROM task_details WHERE task_id=t.id),''),'class',COALESCE((SELECT class FROM task_details WHERE task_id=t.id),''),'parent_uid',COALESCE(t.parent_remote_uid,(SELECT p.ical_uid FROM tasks p WHERE p.id=t.parent_id AND p.list_id=t.list_id AND p.deleted=0))),'pending' FROM tasks t WHERE t.id=?4", params![Uuid::new_v4().to_string(),account_id,completed_at,id])?;
            }
            consolidated += 1;
        }
        tx.commit()?;
        Ok(consolidated)
    }

    pub fn upload_attempt(
        &self,
        account_id: &str,
        operation_id: &str,
    ) -> Result<UploadAttempt, Error> {
        self.db.query_row("SELECT operation_id,resource_url,body,state,if_match FROM upload_attempts WHERE account_id=?1 AND operation_id=?2", params![account_id,operation_id], |r| Ok(UploadAttempt { operation_id:r.get(0)?, resource_url:r.get(1)?, body:r.get(2)?, state:r.get(3)?, if_match:r.get(4)? })).optional()?.ok_or(Error::NotFound)
    }

    /// Freeze the exact original bytes and strong ETag before sending DELETE.
    pub fn prepare_remote_deletion(
        &mut self,
        account_id: &str,
        operation_id: &str,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let (url,etag,body): (String,String,Vec<u8>) = tx.query_row("SELECT d.remote_url,v.etag,v.icalendar FROM remote_deletion_drafts d JOIN mutation_queue q ON q.id=d.id JOIN task_lists l ON l.id=d.list_id JOIN remote_resource_versions v ON v.sequence=d.base_sequence WHERE d.id=?1 AND d.account_id=?2 AND q.account_id=d.account_id AND q.kind='delete_remote_resource' AND q.state IN ('pending','prepared') AND l.account_id=d.account_id AND l.can_delete=1", params![operation_id,account_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or(Error::InvalidUploadState)?;
        if !is_strong_etag(&etag) || body.is_empty() {
            return Err(Error::InvalidRemoteResource);
        }
        let existing: Option<(String,Option<String>,Vec<u8>,String)> = tx.query_row("SELECT resource_url,if_match,body,state FROM upload_attempts WHERE operation_id=?1 AND account_id=?2", params![operation_id,account_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        if let Some((old_url, old_etag, old_body, state)) = existing {
            if old_url != url
                || old_etag.as_deref() != Some(etag.as_str())
                || old_body != body
                || state != "prepared"
            {
                return Err(Error::InvalidUploadState);
            }
        } else {
            tx.execute("INSERT INTO upload_attempts(operation_id,account_id,resource_url,body,state,if_match) VALUES(?1,?2,?3,?4,'prepared',?5)", params![operation_id,account_id,url,body,etag])?;
            tx.execute(
                "UPDATE mutation_queue SET state='prepared' WHERE id=?1 AND state='pending'",
                [operation_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Confirm only a successful DELETE; absence after a lost response stays unknown.
    pub fn acknowledge_remote_deletion(
        &mut self,
        account_id: &str,
        operation_id: &str,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let (list,url,base): (String,String,i64) = tx.query_row("SELECT d.list_id,d.remote_url,d.base_sequence FROM remote_deletion_drafts d JOIN mutation_queue q ON q.id=d.id JOIN upload_attempts a ON a.operation_id=q.id WHERE d.id=?1 AND d.account_id=?2 AND q.account_id=?2 AND a.account_id=?2 AND q.kind='delete_remote_resource' AND q.state='in_flight' AND a.state='in_flight' AND a.resource_url=d.remote_url", params![operation_id,account_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?.ok_or(Error::InvalidUploadState)?;
        tx.execute("DELETE FROM remote_inventory_items WHERE list_id=?1 AND remote_url=?2 AND version_sequence=?3", params![list,url,base])?;
        tx.execute("DELETE FROM remote_resource_heads WHERE list_id=?1 AND remote_url=?2 AND version_sequence=?3", params![list,url,base])?;
        tx.execute(
            "DELETE FROM upload_attempts WHERE operation_id=?1 AND state='prepared'",
            [operation_id],
        )?;
        tx.execute(
            "DELETE FROM remote_deletion_drafts WHERE id=?1",
            [operation_id],
        )?;
        tx.execute(
            "UPDATE upload_attempts SET state='acknowledged' WHERE operation_id=?1",
            [operation_id],
        )?;
        tx.execute(
            "UPDATE mutation_queue SET state='acknowledged' WHERE id=?1",
            [operation_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn record_deletion_conflict(
        &mut self,
        account_id: &str,
        operation_id: &str,
        remote: &RemoteResource,
    ) -> Result<(), Error> {
        if !is_strong_etag(&remote.etag) || remote.icalendar.is_empty() {
            return Err(Error::InvalidRemoteResource);
        }
        let tx = self.db.transaction()?;
        let (list,url,payload,body): (String,String,String,Vec<u8>) = tx.query_row("SELECT d.list_id,d.remote_url,q.payload,a.body FROM remote_deletion_drafts d JOIN mutation_queue q ON q.id=d.id JOIN upload_attempts a ON a.operation_id=q.id WHERE d.id=?1 AND d.account_id=?2 AND q.account_id=?2 AND a.account_id=?2 AND q.kind='delete_remote_resource' AND q.state IN ('prepared','unknown') AND a.state=q.state", params![operation_id,account_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?.ok_or(Error::InvalidUploadState)?;
        if url != remote.url {
            return Err(Error::InvalidRemoteResource);
        }
        let previous: Option<Vec<u8>> = tx.query_row("SELECT icalendar FROM remote_resource_versions WHERE list_id=?1 AND remote_url=?2 AND etag=?3", params![list,url,remote.etag], |r| r.get(0)).optional()?;
        match previous {
            Some(bytes) if bytes != remote.icalendar => {
                return Err(Error::InconsistentRemoteResource);
            }
            Some(_) => {}
            None => {
                tx.execute("INSERT INTO remote_resource_versions(list_id,remote_url,etag,icalendar) VALUES(?1,?2,?3,?4)", params![list,url,remote.etag,remote.icalendar])?;
            }
        }
        tx.execute("INSERT INTO sync_conflicts(operation_id,account_id,entity_id,reason,local_payload,local_body,remote_url,remote_etag,remote_body) VALUES(?1,?2,?1,'deletion_conflict',?3,?4,?5,?6,?7)", params![operation_id,account_id,payload,body,url,remote.etag,remote.icalendar])?;
        tx.execute(
            "UPDATE mutation_queue SET state='conflict' WHERE id=?1",
            [operation_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Freeze a validated, merged request before an update can be sent.
    pub fn prepare_summary_update(
        &mut self,
        account_id: &str,
        operation_id: &str,
        revision: i64,
        if_match: &str,
        body: &[u8],
    ) -> Result<(), Error> {
        self.prepare_remote_update(
            account_id,
            operation_id,
            revision,
            if_match,
            body,
            RemoteUpdateKind::Summary,
        )
    }

    pub fn prepare_description_update(
        &mut self,
        account_id: &str,
        operation_id: &str,
        revision: i64,
        if_match: &str,
        body: &[u8],
    ) -> Result<(), Error> {
        self.prepare_remote_update(
            account_id,
            operation_id,
            revision,
            if_match,
            body,
            RemoteUpdateKind::Description,
        )
    }

    pub fn prepare_completion_update(
        &mut self,
        account_id: &str,
        operation_id: &str,
        revision: i64,
        if_match: &str,
        body: &[u8],
    ) -> Result<(), Error> {
        self.prepare_remote_update(
            account_id,
            operation_id,
            revision,
            if_match,
            body,
            RemoteUpdateKind::Completion,
        )
    }

    pub fn prepare_priority_update(
        &mut self,
        account_id: &str,
        operation_id: &str,
        revision: i64,
        if_match: &str,
        body: &[u8],
    ) -> Result<(), Error> {
        self.prepare_remote_update(
            account_id,
            operation_id,
            revision,
            if_match,
            body,
            RemoteUpdateKind::Priority,
        )
    }

    pub fn prepare_due_date_update(
        &mut self,
        account_id: &str,
        operation_id: &str,
        revision: i64,
        if_match: &str,
        body: &[u8],
    ) -> Result<(), Error> {
        self.prepare_remote_update(
            account_id,
            operation_id,
            revision,
            if_match,
            body,
            RemoteUpdateKind::DueDate,
        )
    }

    fn prepare_remote_update(
        &mut self,
        account_id: &str,
        operation_id: &str,
        revision: i64,
        if_match: &str,
        body: &[u8],
        update_kind: RemoteUpdateKind,
    ) -> Result<(), Error> {
        if !is_strong_etag(if_match) || body.is_empty() {
            return Err(Error::InvalidRemoteResource);
        }
        let tx = self.db.transaction()?;
        let kind = match update_kind {
            RemoteUpdateKind::Completion => "update_remote_completion",
            RemoteUpdateKind::Summary => "update_remote_summary",
            RemoteUpdateKind::Description => "update_remote_description",
            RemoteUpdateKind::Priority => "update_remote_priority",
            RemoteUpdateKind::DueDate => "update_remote_due_date",
        };
        let existing: Option<(String, Vec<u8>, String)> = tx.query_row("SELECT a.if_match,a.body,a.state FROM upload_attempts a JOIN mutation_queue q ON q.id=a.operation_id WHERE a.operation_id=?1 AND a.account_id=?2 AND q.kind=?3", params![operation_id,account_id,kind], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        if let Some((etag, bytes, state)) = existing {
            if etag != if_match || bytes != body || state != "prepared" {
                return Err(Error::InvalidUploadState);
            }
        } else {
            let query = if update_kind == RemoteUpdateKind::DueDate {
                "SELECT d.remote_url FROM remote_due_date_drafts d JOIN mutation_queue q ON q.id=d.id JOIN task_lists l ON l.id=d.list_id WHERE d.id=?1 AND d.account_id=?2 AND d.revision=?3 AND q.account_id=d.account_id AND q.entity_id=d.id AND q.kind='update_remote_due_date' AND q.state='pending' AND l.account_id=d.account_id AND l.writable=1"
            } else if update_kind == RemoteUpdateKind::Priority {
                "SELECT d.remote_url FROM remote_priority_drafts d JOIN mutation_queue q ON q.id=d.id JOIN task_lists l ON l.id=d.list_id WHERE d.id=?1 AND d.account_id=?2 AND d.revision=?3 AND q.account_id=d.account_id AND q.entity_id=d.id AND q.kind='update_remote_priority' AND q.state='pending' AND l.account_id=d.account_id AND l.writable=1"
            } else if update_kind == RemoteUpdateKind::Completion {
                "SELECT d.remote_url FROM remote_completion_drafts d JOIN mutation_queue q ON q.id=d.id JOIN task_lists l ON l.id=d.list_id WHERE d.id=?1 AND d.account_id=?2 AND d.revision=?3 AND q.account_id=d.account_id AND q.entity_id=d.id AND q.kind='update_remote_completion' AND q.state='pending' AND l.account_id=d.account_id AND l.writable=1"
            } else if update_kind == RemoteUpdateKind::Description {
                "SELECT d.remote_url FROM remote_description_drafts d JOIN mutation_queue q ON q.id=d.id JOIN task_lists l ON l.id=d.list_id WHERE d.id=?1 AND d.account_id=?2 AND d.revision=?3 AND q.account_id=d.account_id AND q.entity_id=d.id AND q.kind='update_remote_description' AND q.state='pending' AND l.account_id=d.account_id AND l.writable=1"
            } else {
                "SELECT d.remote_url FROM remote_summary_drafts d JOIN mutation_queue q ON q.id=d.id JOIN task_lists l ON l.id=d.list_id WHERE d.id=?1 AND d.account_id=?2 AND d.revision=?3 AND q.account_id=d.account_id AND q.entity_id=d.id AND q.kind='update_remote_summary' AND q.state='pending' AND l.account_id=d.account_id AND l.writable=1"
            };
            let url: String = tx
                .query_row(query, params![operation_id, account_id, revision], |r| {
                    r.get(0)
                })
                .optional()?
                .ok_or(Error::InvalidUploadState)?;
            tx.execute("INSERT INTO upload_attempts(operation_id,account_id,resource_url,body,state,if_match) VALUES(?1,?2,?3,?4,'prepared',?5)", params![operation_id,account_id,url,body,if_match])?;
            tx.execute(
                "UPDATE mutation_queue SET state='prepared' WHERE id=?1",
                [operation_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Acknowledge only a confirmed PUT or an exact readback of an unknown PUT.
    pub fn acknowledge_summary_update(
        &mut self,
        account_id: &str,
        operation_id: &str,
        etag: &str,
        observed_body: Option<&[u8]>,
    ) -> Result<(), Error> {
        self.acknowledge_remote_update(
            account_id,
            operation_id,
            etag,
            observed_body,
            RemoteUpdateKind::Summary,
        )
    }

    pub fn acknowledge_description_update(
        &mut self,
        account_id: &str,
        operation_id: &str,
        etag: &str,
        observed_body: Option<&[u8]>,
    ) -> Result<(), Error> {
        self.acknowledge_remote_update(
            account_id,
            operation_id,
            etag,
            observed_body,
            RemoteUpdateKind::Description,
        )
    }

    pub fn acknowledge_completion_update(
        &mut self,
        account_id: &str,
        operation_id: &str,
        etag: &str,
        observed_body: Option<&[u8]>,
    ) -> Result<(), Error> {
        self.acknowledge_remote_update(
            account_id,
            operation_id,
            etag,
            observed_body,
            RemoteUpdateKind::Completion,
        )
    }

    pub fn acknowledge_priority_update(
        &mut self,
        account_id: &str,
        operation_id: &str,
        etag: &str,
        observed_body: Option<&[u8]>,
    ) -> Result<(), Error> {
        self.acknowledge_remote_update(
            account_id,
            operation_id,
            etag,
            observed_body,
            RemoteUpdateKind::Priority,
        )
    }

    pub fn acknowledge_due_date_update(
        &mut self,
        account_id: &str,
        operation_id: &str,
        etag: &str,
        observed_body: Option<&[u8]>,
    ) -> Result<(), Error> {
        self.acknowledge_remote_update(
            account_id,
            operation_id,
            etag,
            observed_body,
            RemoteUpdateKind::DueDate,
        )
    }

    fn acknowledge_remote_update(
        &mut self,
        account_id: &str,
        operation_id: &str,
        etag: &str,
        observed_body: Option<&[u8]>,
        update_kind: RemoteUpdateKind,
    ) -> Result<(), Error> {
        if !is_strong_etag(etag) {
            return Err(Error::InvalidRemoteResource);
        }
        let required = if observed_body.is_some() {
            "unknown"
        } else {
            "in_flight"
        };
        let tx = self.db.transaction()?;
        let query = if update_kind == RemoteUpdateKind::DueDate {
            "SELECT d.list_id,a.resource_url,a.body FROM upload_attempts a JOIN mutation_queue q ON q.id=a.operation_id JOIN remote_due_date_drafts d ON d.id=q.entity_id WHERE a.account_id=?1 AND a.operation_id=?2 AND a.state=?3 AND q.state=?3 AND q.kind='update_remote_due_date' AND d.account_id=?1 AND d.remote_url=a.resource_url"
        } else if update_kind == RemoteUpdateKind::Priority {
            "SELECT d.list_id,a.resource_url,a.body FROM upload_attempts a JOIN mutation_queue q ON q.id=a.operation_id JOIN remote_priority_drafts d ON d.id=q.entity_id WHERE a.account_id=?1 AND a.operation_id=?2 AND a.state=?3 AND q.state=?3 AND q.kind='update_remote_priority' AND d.account_id=?1 AND d.remote_url=a.resource_url"
        } else if update_kind == RemoteUpdateKind::Completion {
            "SELECT d.list_id,a.resource_url,a.body FROM upload_attempts a JOIN mutation_queue q ON q.id=a.operation_id JOIN remote_completion_drafts d ON d.id=q.entity_id WHERE a.account_id=?1 AND a.operation_id=?2 AND a.state=?3 AND q.state=?3 AND q.kind='update_remote_completion' AND d.account_id=?1 AND d.remote_url=a.resource_url"
        } else if update_kind == RemoteUpdateKind::Description {
            "SELECT d.list_id,a.resource_url,a.body FROM upload_attempts a JOIN mutation_queue q ON q.id=a.operation_id JOIN remote_description_drafts d ON d.id=q.entity_id WHERE a.account_id=?1 AND a.operation_id=?2 AND a.state=?3 AND q.state=?3 AND q.kind='update_remote_description' AND d.account_id=?1 AND d.remote_url=a.resource_url"
        } else {
            "SELECT d.list_id,a.resource_url,a.body FROM upload_attempts a JOIN mutation_queue q ON q.id=a.operation_id JOIN remote_summary_drafts d ON d.id=q.entity_id WHERE a.account_id=?1 AND a.operation_id=?2 AND a.state=?3 AND q.state=?3 AND q.kind='update_remote_summary' AND d.account_id=?1 AND d.remote_url=a.resource_url"
        };
        let (list_id, url, body): (String, String, Vec<u8>) = tx
            .query_row(query, params![account_id, operation_id, required], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?
            .ok_or(Error::InvalidUploadState)?;
        if observed_body.is_some_and(|observed| observed != body) {
            return Err(Error::InconsistentRemoteResource);
        }
        let previous: Option<Vec<u8>> = tx.query_row("SELECT icalendar FROM remote_resource_versions WHERE list_id=?1 AND remote_url=?2 AND etag=?3", params![list_id,url,etag], |r| r.get(0)).optional()?;
        match previous {
            Some(bytes) if bytes != body => return Err(Error::InconsistentRemoteResource),
            Some(_) => {}
            None => {
                tx.execute("INSERT INTO remote_resource_versions(list_id,remote_url,etag,icalendar) VALUES(?1,?2,?3,?4)", params![list_id,url,etag,body])?;
            }
        }
        tx.execute("INSERT INTO remote_resource_heads(list_id,remote_url,version_sequence) SELECT list_id,remote_url,sequence FROM remote_resource_versions WHERE list_id=?1 AND remote_url=?2 AND etag=?3 ON CONFLICT(list_id,remote_url) DO UPDATE SET version_sequence=excluded.version_sequence", params![list_id,url,etag])?;
        tx.execute("INSERT INTO remote_inventory_items(list_id,remote_url,version_sequence) SELECT v.list_id,v.remote_url,v.sequence FROM remote_resource_versions v JOIN remote_inventory i ON i.list_id=v.list_id WHERE v.list_id=?1 AND v.remote_url=?2 AND v.etag=?3 ON CONFLICT(list_id,remote_url) DO UPDATE SET version_sequence=excluded.version_sequence", params![list_id,url,etag])?;
        if update_kind == RemoteUpdateKind::Completion {
            tx.execute("DELETE FROM local_reminders WHERE task_id IN (SELECT t.id FROM tasks t JOIN remote_completion_drafts d ON d.list_id=t.list_id AND d.remote_url=t.remote_url WHERE d.id=?1 AND d.account_id=?2 AND d.completed_at IS NOT NULL)", params![operation_id,account_id])?;
            tx.execute("DELETE FROM remote_local_reminders WHERE EXISTS(SELECT 1 FROM remote_completion_drafts d WHERE d.list_id=remote_local_reminders.list_id AND d.remote_url=remote_local_reminders.remote_url AND d.id=?1 AND d.account_id=?2 AND d.completed_at IS NOT NULL)", params![operation_id,account_id])?;
        }
        let delete = if update_kind == RemoteUpdateKind::DueDate {
            "DELETE FROM remote_due_date_drafts WHERE id=?1 AND account_id=?2"
        } else if update_kind == RemoteUpdateKind::Priority {
            "DELETE FROM remote_priority_drafts WHERE id=?1 AND account_id=?2"
        } else if update_kind == RemoteUpdateKind::Completion {
            "DELETE FROM remote_completion_drafts WHERE id=?1 AND account_id=?2"
        } else if update_kind == RemoteUpdateKind::Description {
            "DELETE FROM remote_description_drafts WHERE id=?1 AND account_id=?2"
        } else {
            "DELETE FROM remote_summary_drafts WHERE id=?1 AND account_id=?2"
        };
        tx.execute(delete, params![operation_id, account_id])?;
        tx.execute(
            "UPDATE upload_attempts SET state='acknowledged' WHERE operation_id=?1",
            [operation_id],
        )?;
        tx.execute(
            "UPDATE mutation_queue SET state='acknowledged' WHERE id=?1",
            [operation_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Preserve both sides when a summary merge or uncertain readback diverges.
    pub fn record_summary_conflict(
        &mut self,
        account_id: &str,
        operation_id: &str,
        revision: i64,
        local_body: &[u8],
        remote: &RemoteResource,
    ) -> Result<(), Error> {
        self.record_remote_update_conflict(
            account_id,
            operation_id,
            revision,
            local_body,
            remote,
            RemoteUpdateKind::Summary,
        )
    }

    pub fn record_description_conflict(
        &mut self,
        account_id: &str,
        operation_id: &str,
        revision: i64,
        local_body: &[u8],
        remote: &RemoteResource,
    ) -> Result<(), Error> {
        self.record_remote_update_conflict(
            account_id,
            operation_id,
            revision,
            local_body,
            remote,
            RemoteUpdateKind::Description,
        )
    }

    pub fn record_completion_conflict(
        &mut self,
        account_id: &str,
        operation_id: &str,
        revision: i64,
        local_body: &[u8],
        remote: &RemoteResource,
    ) -> Result<(), Error> {
        self.record_remote_update_conflict(
            account_id,
            operation_id,
            revision,
            local_body,
            remote,
            RemoteUpdateKind::Completion,
        )
    }

    pub fn record_priority_conflict(
        &mut self,
        account_id: &str,
        operation_id: &str,
        revision: i64,
        local_body: &[u8],
        remote: &RemoteResource,
    ) -> Result<(), Error> {
        self.record_remote_update_conflict(
            account_id,
            operation_id,
            revision,
            local_body,
            remote,
            RemoteUpdateKind::Priority,
        )
    }

    pub fn record_due_date_conflict(
        &mut self,
        account_id: &str,
        operation_id: &str,
        revision: i64,
        local_body: &[u8],
        remote: &RemoteResource,
    ) -> Result<(), Error> {
        self.record_remote_update_conflict(
            account_id,
            operation_id,
            revision,
            local_body,
            remote,
            RemoteUpdateKind::DueDate,
        )
    }

    fn record_remote_update_conflict(
        &mut self,
        account_id: &str,
        operation_id: &str,
        revision: i64,
        local_body: &[u8],
        remote: &RemoteResource,
        update_kind: RemoteUpdateKind,
    ) -> Result<(), Error> {
        if !is_strong_etag(&remote.etag) || local_body.is_empty() || remote.icalendar.is_empty() {
            return Err(Error::InvalidRemoteResource);
        }
        let tx = self.db.transaction()?;
        let query = if update_kind == RemoteUpdateKind::DueDate {
            "SELECT d.list_id,d.remote_url,q.payload,q.state FROM remote_due_date_drafts d JOIN mutation_queue q ON q.id=d.id WHERE d.id=?1 AND d.account_id=?2 AND d.revision=?3 AND q.account_id=d.account_id AND q.kind='update_remote_due_date' AND q.state IN ('pending','unknown')"
        } else if update_kind == RemoteUpdateKind::Priority {
            "SELECT d.list_id,d.remote_url,q.payload,q.state FROM remote_priority_drafts d JOIN mutation_queue q ON q.id=d.id WHERE d.id=?1 AND d.account_id=?2 AND d.revision=?3 AND q.account_id=d.account_id AND q.kind='update_remote_priority' AND q.state IN ('pending','unknown')"
        } else if update_kind == RemoteUpdateKind::Completion {
            "SELECT d.list_id,d.remote_url,q.payload,q.state FROM remote_completion_drafts d JOIN mutation_queue q ON q.id=d.id WHERE d.id=?1 AND d.account_id=?2 AND d.revision=?3 AND q.account_id=d.account_id AND q.kind='update_remote_completion' AND q.state IN ('pending','unknown')"
        } else if update_kind == RemoteUpdateKind::Description {
            "SELECT d.list_id,d.remote_url,q.payload,q.state FROM remote_description_drafts d JOIN mutation_queue q ON q.id=d.id WHERE d.id=?1 AND d.account_id=?2 AND d.revision=?3 AND q.account_id=d.account_id AND q.kind='update_remote_description' AND q.state IN ('pending','unknown')"
        } else {
            "SELECT d.list_id,d.remote_url,q.payload,q.state FROM remote_summary_drafts d JOIN mutation_queue q ON q.id=d.id WHERE d.id=?1 AND d.account_id=?2 AND d.revision=?3 AND q.account_id=d.account_id AND q.kind='update_remote_summary' AND q.state IN ('pending','unknown')"
        };
        let (list_id, url, payload, state): (String, String, String, String) = tx
            .query_row(query, params![operation_id, account_id, revision], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?
            .ok_or(Error::InvalidUploadState)?;
        if url != remote.url {
            return Err(Error::InvalidRemoteResource);
        }
        if state == "unknown" {
            let attempted: Vec<u8> = tx.query_row("SELECT body FROM upload_attempts WHERE operation_id=?1 AND account_id=?2 AND state='unknown'", params![operation_id,account_id], |r| r.get(0)).optional()?.ok_or(Error::InvalidUploadState)?;
            if attempted != local_body || attempted == remote.icalendar {
                return Err(Error::InvalidRemoteResource);
            }
        }
        let previous: Option<Vec<u8>> = tx.query_row("SELECT icalendar FROM remote_resource_versions WHERE list_id=?1 AND remote_url=?2 AND etag=?3", params![list_id,url,remote.etag], |r| r.get(0)).optional()?;
        match previous {
            Some(body) if body != remote.icalendar => {
                return Err(Error::InconsistentRemoteResource);
            }
            Some(_) => {}
            None => {
                tx.execute("INSERT INTO remote_resource_versions(list_id,remote_url,etag,icalendar) VALUES(?1,?2,?3,?4)", params![list_id,url,remote.etag,remote.icalendar])?;
            }
        }
        let reason = match update_kind {
            RemoteUpdateKind::Summary => "summary_conflict",
            RemoteUpdateKind::Description => "description_conflict",
            RemoteUpdateKind::Completion => "completion_conflict",
            RemoteUpdateKind::Priority => "priority_conflict",
            RemoteUpdateKind::DueDate => "due_date_conflict",
        };
        tx.execute("INSERT INTO sync_conflicts(operation_id,account_id,entity_id,reason,local_payload,local_body,remote_url,remote_etag,remote_body) VALUES(?1,?2,?1,?8,?3,?4,?5,?6,?7)", params![operation_id,account_id,payload,local_body,url,remote.etag,remote.icalendar,reason])?;
        tx.execute(
            "UPDATE mutation_queue SET state='conflict' WHERE id=?1",
            [operation_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Persist both sides of a divergent creation readback and block the queue item.
    pub fn record_creation_conflict(
        &mut self,
        account_id: &str,
        operation_id: &str,
        remote: &RemoteResource,
    ) -> Result<(), Error> {
        if remote.url.is_empty() || remote.etag.is_empty() {
            return Err(Error::InvalidRemoteResource);
        }
        let tx = self.db.transaction()?;
        let (entity_id, list_id, local_payload, local_body, expected_url): (String, String, String, Vec<u8>, String) = tx.query_row("SELECT q.entity_id,t.list_id,q.payload,a.body,a.resource_url FROM mutation_queue q JOIN upload_attempts a ON a.operation_id=q.id JOIN tasks t ON t.id=q.entity_id WHERE q.account_id=?1 AND a.account_id=?1 AND q.id=?2 AND q.kind='create_task' AND q.state='unknown' AND a.state='unknown'", params![account_id,operation_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?.ok_or(Error::InvalidUploadState)?;
        if expected_url != remote.url || local_body == remote.icalendar {
            return Err(Error::InvalidRemoteResource);
        }
        let previous: Option<Vec<u8>> = tx.query_row("SELECT icalendar FROM remote_resource_versions WHERE list_id=?1 AND remote_url=?2 AND etag=?3", params![list_id,remote.url,remote.etag], |r| r.get(0)).optional()?;
        match previous {
            Some(body) if body != remote.icalendar => {
                return Err(Error::InconsistentRemoteResource);
            }
            Some(_) => {}
            None => {
                tx.execute("INSERT INTO remote_resource_versions(list_id,remote_url,etag,icalendar) VALUES(?1,?2,?3,?4)", params![list_id,remote.url,remote.etag,remote.icalendar])?;
            }
        }
        tx.execute("INSERT INTO remote_resource_heads(list_id,remote_url,version_sequence) SELECT list_id,remote_url,sequence FROM remote_resource_versions WHERE list_id=?1 AND remote_url=?2 AND etag=?3 ON CONFLICT(list_id,remote_url) DO UPDATE SET version_sequence=excluded.version_sequence", params![list_id,remote.url,remote.etag])?;
        tx.execute("INSERT INTO sync_conflicts(operation_id,account_id,entity_id,reason,local_payload,local_body,remote_url,remote_etag,remote_body) VALUES(?1,?2,?3,'creation_readback_differs',?4,?5,?6,?7,?8)", params![operation_id,account_id,entity_id,local_payload,local_body,remote.url,remote.etag,remote.icalendar])?;
        tx.execute(
            "UPDATE mutation_queue SET state='conflict' WHERE id=?1",
            [operation_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn conflicts(&self, account_id: &str) -> Result<Vec<SyncConflict>, Error> {
        let mut statement = self.db.prepare("SELECT operation_id,entity_id,reason,local_payload,local_body,remote_url,remote_etag,remote_body FROM sync_conflicts WHERE account_id=?1 AND resolution IS NULL ORDER BY rowid")?;
        let rows = statement.query_map([account_id], |r| {
            Ok(SyncConflict {
                operation_id: r.get(0)?,
                entity_id: r.get(1)?,
                reason: r.get(2)?,
                local_payload: r.get(3)?,
                local_body: r.get(4)?,
                remote_url: r.get(5)?,
                remote_etag: r.get(6)?,
                remote_body: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn summary_conflicts_for_list(&self, list_id: &str) -> Result<Vec<SyncConflict>, Error> {
        let mut statement = self.db.prepare("SELECT c.operation_id,c.entity_id,c.reason,c.local_payload,c.local_body,c.remote_url,c.remote_etag,c.remote_body FROM sync_conflicts c JOIN remote_summary_drafts d ON d.id=c.operation_id WHERE d.list_id=?1 AND c.reason='summary_conflict' AND c.resolution IS NULL ORDER BY c.rowid")?;
        let rows = statement.query_map([list_id], |r| {
            Ok(SyncConflict {
                operation_id: r.get(0)?,
                entity_id: r.get(1)?,
                reason: r.get(2)?,
                local_payload: r.get(3)?,
                local_body: r.get(4)?,
                remote_url: r.get(5)?,
                remote_etag: r.get(6)?,
                remote_body: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn description_conflicts_for_list(
        &self,
        list_id: &str,
    ) -> Result<Vec<SyncConflict>, Error> {
        let mut statement = self.db.prepare("SELECT c.operation_id,c.entity_id,c.reason,c.local_payload,c.local_body,c.remote_url,c.remote_etag,c.remote_body FROM sync_conflicts c JOIN remote_description_drafts d ON d.id=c.operation_id WHERE d.list_id=?1 AND c.reason='description_conflict' AND c.resolution IS NULL ORDER BY c.rowid")?;
        let rows = statement.query_map([list_id], |r| {
            Ok(SyncConflict {
                operation_id: r.get(0)?,
                entity_id: r.get(1)?,
                reason: r.get(2)?,
                local_payload: r.get(3)?,
                local_body: r.get(4)?,
                remote_url: r.get(5)?,
                remote_etag: r.get(6)?,
                remote_body: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn completion_conflicts_for_list(&self, list_id: &str) -> Result<Vec<SyncConflict>, Error> {
        let mut statement = self.db.prepare("SELECT c.operation_id,c.entity_id,c.reason,c.local_payload,c.local_body,c.remote_url,c.remote_etag,c.remote_body FROM sync_conflicts c JOIN remote_completion_drafts d ON d.id=c.operation_id WHERE d.list_id=?1 AND c.reason='completion_conflict' AND c.resolution IS NULL ORDER BY c.rowid")?;
        let rows = statement.query_map([list_id], |r| {
            Ok(SyncConflict {
                operation_id: r.get(0)?,
                entity_id: r.get(1)?,
                reason: r.get(2)?,
                local_payload: r.get(3)?,
                local_body: r.get(4)?,
                remote_url: r.get(5)?,
                remote_etag: r.get(6)?,
                remote_body: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn priority_conflicts_for_list(&self, list_id: &str) -> Result<Vec<SyncConflict>, Error> {
        let mut statement = self.db.prepare("SELECT c.operation_id,c.entity_id,c.reason,c.local_payload,c.local_body,c.remote_url,c.remote_etag,c.remote_body FROM sync_conflicts c JOIN remote_priority_drafts d ON d.id=c.operation_id WHERE d.list_id=?1 AND c.reason='priority_conflict' AND c.resolution IS NULL ORDER BY c.rowid")?;
        let rows = statement.query_map([list_id], |r| {
            Ok(SyncConflict {
                operation_id: r.get(0)?,
                entity_id: r.get(1)?,
                reason: r.get(2)?,
                local_payload: r.get(3)?,
                local_body: r.get(4)?,
                remote_url: r.get(5)?,
                remote_etag: r.get(6)?,
                remote_body: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn due_date_conflicts_for_list(&self, list_id: &str) -> Result<Vec<SyncConflict>, Error> {
        let mut statement = self.db.prepare("SELECT c.operation_id,c.entity_id,c.reason,c.local_payload,c.local_body,c.remote_url,c.remote_etag,c.remote_body FROM sync_conflicts c JOIN remote_due_date_drafts d ON d.id=c.operation_id WHERE d.list_id=?1 AND c.reason='due_date_conflict' AND c.resolution IS NULL ORDER BY c.rowid")?;
        let rows = statement.query_map([list_id], |r| {
            Ok(SyncConflict {
                operation_id: r.get(0)?,
                entity_id: r.get(1)?,
                reason: r.get(2)?,
                local_payload: r.get(3)?,
                local_body: r.get(4)?,
                remote_url: r.get(5)?,
                remote_etag: r.get(6)?,
                remote_body: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn deletion_conflicts_for_list(&self, list_id: &str) -> Result<Vec<SyncConflict>, Error> {
        let mut statement = self.db.prepare("SELECT c.operation_id,c.entity_id,c.reason,c.local_payload,c.local_body,c.remote_url,c.remote_etag,c.remote_body FROM sync_conflicts c JOIN remote_deletion_drafts d ON d.id=c.operation_id WHERE d.list_id=?1 AND c.reason='deletion_conflict' AND c.resolution IS NULL ORDER BY c.rowid")?;
        let rows = statement.query_map([list_id], |r| {
            Ok(SyncConflict {
                operation_id: r.get(0)?,
                entity_id: r.get(1)?,
                reason: r.get(2)?,
                local_payload: r.get(3)?,
                local_body: r.get(4)?,
                remote_url: r.get(5)?,
                remote_etag: r.get(6)?,
                remote_body: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn resolve_deletion_conflict(
        &mut self,
        account_id: &str,
        operation_id: &str,
        expected_remote_etag: &str,
        resolution: SummaryResolution,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let (list,url,sequence,allowed,base): (String,String,i64,Option<bool>,i64) = tx.query_row("SELECT d.list_id,d.remote_url,v.sequence,l.can_delete,d.base_sequence FROM remote_deletion_drafts d JOIN mutation_queue q ON q.id=d.id JOIN sync_conflicts c ON c.operation_id=q.id JOIN task_lists l ON l.id=d.list_id JOIN remote_resource_versions v ON v.list_id=d.list_id AND v.remote_url=d.remote_url AND v.etag=c.remote_etag AND v.icalendar=c.remote_body WHERE d.id=?1 AND d.account_id=?2 AND q.account_id=?2 AND q.kind='delete_remote_resource' AND q.state='conflict' AND c.account_id=?2 AND c.reason='deletion_conflict' AND c.resolution IS NULL AND c.remote_etag=?3", params![operation_id,account_id,expected_remote_etag], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?.ok_or(Error::StaleTask)?;
        if resolution == SummaryResolution::KeepLocal && allowed != Some(true) {
            return Err(Error::RemotePermissionsUnknown);
        }
        tx.execute("UPDATE sync_conflicts SET resolution=?2,resolved_at=CURRENT_TIMESTAMP WHERE operation_id=?1", params![operation_id,if resolution == SummaryResolution::UseServer { "server" } else { "local" }])?;
        tx.execute(
            "UPDATE mutation_queue SET state='acknowledged' WHERE id=?1",
            [operation_id],
        )?;
        match resolution {
            SummaryResolution::UseServer => {
                tx.execute("UPDATE remote_inventory_items SET version_sequence=?3 WHERE list_id=?1 AND remote_url=?2 AND version_sequence=?4", params![list,url,sequence,base])?;
                tx.execute("UPDATE remote_resource_heads SET version_sequence=?3 WHERE list_id=?1 AND remote_url=?2 AND version_sequence=?4", params![list,url,sequence,base])?;
                tx.execute(
                    "DELETE FROM remote_deletion_drafts WHERE id=?1",
                    [operation_id],
                )?;
            }
            SummaryResolution::KeepLocal => {
                let id = Uuid::new_v4().to_string();
                tx.execute(
                    "UPDATE remote_deletion_drafts SET id=?2,base_sequence=?3 WHERE id=?1",
                    params![operation_id, id, sequence],
                )?;
                tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,base_etag,payload,state) VALUES(?1,?2,?1,'delete_remote_resource',?3,?4,json_object('id',?1,'list_id',?3,'remote_url',?5),'pending')", params![id,account_id,list,expected_remote_etag,url])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn resolve_completion_conflict(
        &mut self,
        account_id: &str,
        operation_id: &str,
        expected_remote_etag: &str,
        resolution: SummaryResolution,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let (list_id,url,completed_at,revision,sequence,writable,base_sequence): (String,String,Option<String>,i64,i64,Option<bool>,i64) = tx.query_row("SELECT d.list_id,d.remote_url,d.completed_at,d.revision,v.sequence,l.writable,d.base_sequence FROM remote_completion_drafts d JOIN mutation_queue q ON q.id=d.id JOIN sync_conflicts c ON c.operation_id=q.id JOIN task_lists l ON l.id=d.list_id JOIN remote_resource_versions v ON v.list_id=d.list_id AND v.remote_url=d.remote_url AND v.etag=c.remote_etag AND v.icalendar=c.remote_body WHERE d.id=?1 AND d.account_id=?2 AND q.account_id=?2 AND q.kind='update_remote_completion' AND q.state='conflict' AND c.account_id=?2 AND c.reason='completion_conflict' AND c.resolution IS NULL AND c.remote_etag=?3", params![operation_id,account_id,expected_remote_etag], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).optional()?.ok_or(Error::StaleTask)?;
        if resolution == SummaryResolution::KeepLocal && writable != Some(true) {
            return Err(Error::RemotePermissionsUnknown);
        }
        tx.execute("UPDATE sync_conflicts SET resolution=?2,resolved_at=CURRENT_TIMESTAMP WHERE operation_id=?1", params![operation_id,if resolution == SummaryResolution::UseServer { "server" } else { "local" }])?;
        tx.execute(
            "UPDATE mutation_queue SET state='acknowledged' WHERE id=?1",
            [operation_id],
        )?;
        match resolution {
            SummaryResolution::UseServer => {
                tx.execute("UPDATE remote_inventory_items SET version_sequence=?3 WHERE list_id=?1 AND remote_url=?2 AND version_sequence=?4", params![list_id,url,sequence,base_sequence])?;
                tx.execute("UPDATE remote_resource_heads SET version_sequence=?3 WHERE list_id=?1 AND remote_url=?2 AND version_sequence=?4", params![list_id,url,sequence,base_sequence])?;
                tx.execute(
                    "DELETE FROM remote_completion_drafts WHERE id=?1",
                    [operation_id],
                )?;
            }
            SummaryResolution::KeepLocal => {
                let new_id = Uuid::new_v4().to_string();
                let next_revision = revision.checked_add(1).ok_or(Error::StaleTask)?;
                tx.execute("UPDATE remote_completion_drafts SET id=?2,base_sequence=?3,revision=?4 WHERE id=?1", params![operation_id,new_id,sequence,next_revision])?;
                tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,base_etag,payload,state) VALUES(?1,?2,?1,'update_remote_completion',?3,?4,json_object('id',?1,'list_id',?3,'remote_url',?5,'completed_at',?6,'revision',?7),'pending')", params![new_id,account_id,list_id,expected_remote_etag,url,completed_at,next_revision])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn resolve_priority_conflict(
        &mut self,
        account_id: &str,
        operation_id: &str,
        expected_remote_etag: &str,
        resolution: SummaryResolution,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let (list_id,url,priority,revision,sequence,writable,base_sequence): (String,String,u8,i64,i64,Option<bool>,i64) = tx.query_row("SELECT d.list_id,d.remote_url,d.priority,d.revision,v.sequence,l.writable,d.base_sequence FROM remote_priority_drafts d JOIN mutation_queue q ON q.id=d.id JOIN sync_conflicts c ON c.operation_id=q.id JOIN task_lists l ON l.id=d.list_id JOIN remote_resource_versions v ON v.list_id=d.list_id AND v.remote_url=d.remote_url AND v.etag=c.remote_etag AND v.icalendar=c.remote_body WHERE d.id=?1 AND d.account_id=?2 AND q.account_id=?2 AND q.kind='update_remote_priority' AND q.state='conflict' AND c.account_id=?2 AND c.reason='priority_conflict' AND c.resolution IS NULL AND c.remote_etag=?3", params![operation_id,account_id,expected_remote_etag], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).optional()?.ok_or(Error::StaleTask)?;
        if resolution == SummaryResolution::KeepLocal && writable != Some(true) {
            return Err(Error::RemotePermissionsUnknown);
        }
        tx.execute("UPDATE sync_conflicts SET resolution=?2,resolved_at=CURRENT_TIMESTAMP WHERE operation_id=?1", params![operation_id,if resolution == SummaryResolution::UseServer { "server" } else { "local" }])?;
        tx.execute(
            "UPDATE mutation_queue SET state='acknowledged' WHERE id=?1",
            [operation_id],
        )?;
        match resolution {
            SummaryResolution::UseServer => {
                tx.execute("UPDATE remote_inventory_items SET version_sequence=?3 WHERE list_id=?1 AND remote_url=?2 AND version_sequence=?4", params![list_id,url,sequence,base_sequence])?;
                tx.execute("UPDATE remote_resource_heads SET version_sequence=?3 WHERE list_id=?1 AND remote_url=?2 AND version_sequence=?4", params![list_id,url,sequence,base_sequence])?;
                tx.execute(
                    "DELETE FROM remote_priority_drafts WHERE id=?1",
                    [operation_id],
                )?;
            }
            SummaryResolution::KeepLocal => {
                let new_id = Uuid::new_v4().to_string();
                let next_revision = revision.checked_add(1).ok_or(Error::StaleTask)?;
                tx.execute("UPDATE remote_priority_drafts SET id=?2,base_sequence=?3,revision=?4 WHERE id=?1", params![operation_id,new_id,sequence,next_revision])?;
                tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,base_etag,payload,state) VALUES(?1,?2,?1,'update_remote_priority',?3,?4,json_object('id',?1,'list_id',?3,'remote_url',?5,'priority',?6,'revision',?7),'pending')", params![new_id,account_id,list_id,expected_remote_etag,url,priority,next_revision])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn resolve_due_date_conflict(
        &mut self,
        account_id: &str,
        operation_id: &str,
        expected_remote_etag: &str,
        resolution: SummaryResolution,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let (list_id,url,due_date,revision,sequence,writable,base_sequence): (String,String,Option<String>,i64,i64,Option<bool>,i64) = tx.query_row("SELECT d.list_id,d.remote_url,d.due_date,d.revision,v.sequence,l.writable,d.base_sequence FROM remote_due_date_drafts d JOIN mutation_queue q ON q.id=d.id JOIN sync_conflicts c ON c.operation_id=q.id JOIN task_lists l ON l.id=d.list_id JOIN remote_resource_versions v ON v.list_id=d.list_id AND v.remote_url=d.remote_url AND v.etag=c.remote_etag AND v.icalendar=c.remote_body WHERE d.id=?1 AND d.account_id=?2 AND q.account_id=?2 AND q.kind='update_remote_due_date' AND q.state='conflict' AND c.account_id=?2 AND c.reason='due_date_conflict' AND c.resolution IS NULL AND c.remote_etag=?3", params![operation_id,account_id,expected_remote_etag], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).optional()?.ok_or(Error::StaleTask)?;
        if resolution == SummaryResolution::KeepLocal && writable != Some(true) {
            return Err(Error::RemotePermissionsUnknown);
        }
        tx.execute("UPDATE sync_conflicts SET resolution=?2,resolved_at=CURRENT_TIMESTAMP WHERE operation_id=?1", params![operation_id,if resolution == SummaryResolution::UseServer { "server" } else { "local" }])?;
        tx.execute(
            "UPDATE mutation_queue SET state='acknowledged' WHERE id=?1",
            [operation_id],
        )?;
        match resolution {
            SummaryResolution::UseServer => {
                tx.execute("UPDATE remote_inventory_items SET version_sequence=?3 WHERE list_id=?1 AND remote_url=?2 AND version_sequence=?4", params![list_id,url,sequence,base_sequence])?;
                tx.execute("UPDATE remote_resource_heads SET version_sequence=?3 WHERE list_id=?1 AND remote_url=?2 AND version_sequence=?4", params![list_id,url,sequence,base_sequence])?;
                tx.execute(
                    "DELETE FROM remote_due_date_drafts WHERE id=?1",
                    [operation_id],
                )?;
            }
            SummaryResolution::KeepLocal => {
                let new_id = Uuid::new_v4().to_string();
                let next_revision = revision.checked_add(1).ok_or(Error::StaleTask)?;
                tx.execute("UPDATE remote_due_date_drafts SET id=?2,base_sequence=?3,revision=?4 WHERE id=?1", params![operation_id,new_id,sequence,next_revision])?;
                tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,base_etag,payload,state) VALUES(?1,?2,?1,'update_remote_due_date',?3,?4,json_object('id',?1,'list_id',?3,'remote_url',?5,'due_date',?6,'revision',?7),'pending')", params![new_id,account_id,list_id,expected_remote_etag,url,due_date,next_revision])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn creation_conflicts_for_list(&self, list_id: &str) -> Result<Vec<SyncConflict>, Error> {
        let mut statement = self.db.prepare("SELECT c.operation_id,c.entity_id,c.reason,c.local_payload,c.local_body,c.remote_url,c.remote_etag,c.remote_body FROM sync_conflicts c JOIN mutation_queue q ON q.id=c.operation_id JOIN tasks t ON t.id=q.entity_id WHERE t.list_id=?1 AND c.reason='creation_readback_differs' AND c.resolution IS NULL ORDER BY c.rowid")?;
        let rows = statement.query_map([list_id], |r| {
            Ok(SyncConflict {
                operation_id: r.get(0)?,
                entity_id: r.get(1)?,
                reason: r.get(2)?,
                local_payload: r.get(3)?,
                local_body: r.get(4)?,
                remote_url: r.get(5)?,
                remote_etag: r.get(6)?,
                remote_body: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Preserve the conflicting resource and historical request, then create a
    /// separate task identity. Never discard later queued edits or deletions.
    pub fn retry_creation_conflict_as_copy(
        &mut self,
        account_id: &str,
        operation_id: &str,
        expected_remote_etag: &str,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let (task_id,list_id,allowed,completed,completed_at): (String,String,Option<bool>,bool,Option<String>) = tx.query_row("SELECT t.id,t.list_id,l.can_create,t.completed,json_extract(q.payload,'$.completed_at') FROM mutation_queue q JOIN tasks t ON t.id=q.entity_id JOIN task_lists l ON l.id=t.list_id JOIN sync_conflicts c ON c.operation_id=q.id WHERE q.id=?1 AND q.account_id=?2 AND q.kind='create_task' AND q.state='conflict' AND c.account_id=?2 AND c.reason='creation_readback_differs' AND c.resolution IS NULL AND c.remote_etag=?3 AND l.account_id=?2 AND l.remote_url IS NOT NULL AND t.remote_url IS NULL AND t.deleted=0 AND json_valid(q.payload) AND json_extract(q.payload,'$.id')=t.id AND json_extract(q.payload,'$.list_id')=t.list_id AND json_extract(q.payload,'$.uid')=t.ical_uid AND json_extract(q.payload,'$.title')=t.title AND json_extract(q.payload,'$.completed')=t.completed AND COALESCE(json_extract(q.payload,'$.priority'),0)=t.priority AND json_extract(q.payload,'$.due_date') IS t.due_date AND json_extract(q.payload,'$.recurrence_rule') IS t.recurrence_rule AND COALESCE(json_extract(q.payload,'$.description'),'')=t.description AND json_extract(q.payload,'$.parent_uid') IS COALESCE(t.parent_remote_uid,(SELECT p.ical_uid FROM tasks p WHERE p.id=t.parent_id AND p.list_id=t.list_id AND p.deleted=0)) AND NOT EXISTS(SELECT 1 FROM mutation_queue other WHERE other.entity_id=t.id AND other.id<>q.id AND other.state<>'acknowledged')", params![operation_id,account_id,expected_remote_etag], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?.ok_or(Error::StaleTask)?;
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE parent_id=?1 AND deleted=0)",
            [&task_id],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::HasSubtasks);
        }
        if allowed != Some(true) {
            return Err(Error::RemotePermissionsUnknown);
        }
        match (completed, completed_at.as_deref()) {
            (false, None) => {}
            (true, Some(value))
                if value.len() == 16
                    && chrono::NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%SZ").is_ok() => {}
            _ => return Err(Error::InvalidRemoteResource),
        }
        let new_uid = Uuid::new_v4().to_string();
        let new_operation = Uuid::new_v4().to_string();
        tx.execute("UPDATE sync_conflicts SET resolution='local',resolved_at=CURRENT_TIMESTAMP WHERE operation_id=?1", [operation_id])?;
        tx.execute(
            "UPDATE mutation_queue SET state='acknowledged' WHERE id=?1",
            [operation_id],
        )?;
        tx.execute(
            "UPDATE tasks SET ical_uid=?2 WHERE id=?1",
            params![task_id, new_uid],
        )?;
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,payload,state) SELECT ?1,?2,?3,'create_task',?4,json_set(payload,'$.uid',?5),'pending' FROM mutation_queue WHERE id=?6", params![new_operation,account_id,task_id,list_id,new_uid,operation_id])?;
        tx.commit()?;
        Ok(())
    }

    /// Resolve only the exact conflict shown to the user. Historical versions,
    /// the conflict and any prior request remain retained for audit/recovery.
    pub fn resolve_summary_conflict(
        &mut self,
        account_id: &str,
        operation_id: &str,
        expected_remote_etag: &str,
        resolution: SummaryResolution,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let (list_id,url,summary,revision,sequence,writable,base_sequence): (String,String,String,i64,i64,Option<bool>,i64) = tx.query_row("SELECT d.list_id,d.remote_url,d.summary,d.revision,v.sequence,l.writable,d.base_sequence FROM remote_summary_drafts d JOIN mutation_queue q ON q.id=d.id JOIN sync_conflicts c ON c.operation_id=q.id JOIN task_lists l ON l.id=d.list_id JOIN remote_resource_versions v ON v.list_id=d.list_id AND v.remote_url=d.remote_url AND v.etag=c.remote_etag AND v.icalendar=c.remote_body WHERE d.id=?1 AND d.account_id=?2 AND q.account_id=?2 AND q.kind='update_remote_summary' AND q.state='conflict' AND c.account_id=?2 AND c.reason='summary_conflict' AND c.resolution IS NULL AND c.remote_etag=?3", params![operation_id,account_id,expected_remote_etag], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).optional()?.ok_or(Error::StaleTask)?;
        if resolution == SummaryResolution::KeepLocal && writable != Some(true) {
            return Err(Error::RemotePermissionsUnknown);
        }
        tx.execute("UPDATE sync_conflicts SET resolution=?2,resolved_at=CURRENT_TIMESTAMP WHERE operation_id=?1", params![operation_id, if resolution == SummaryResolution::UseServer { "server" } else { "local" }])?;
        tx.execute(
            "UPDATE mutation_queue SET state='acknowledged' WHERE id=?1",
            [operation_id],
        )?;
        match resolution {
            SummaryResolution::UseServer => {
                tx.execute("UPDATE remote_inventory_items SET version_sequence=?3 WHERE list_id=?1 AND remote_url=?2 AND version_sequence=?4", params![list_id,url,sequence,base_sequence])?;
                tx.execute("UPDATE remote_resource_heads SET version_sequence=?3 WHERE list_id=?1 AND remote_url=?2 AND version_sequence=?4", params![list_id,url,sequence,base_sequence])?;
                tx.execute(
                    "DELETE FROM remote_summary_drafts WHERE id=?1",
                    [operation_id],
                )?;
            }
            SummaryResolution::KeepLocal => {
                let new_id = Uuid::new_v4().to_string();
                let next_revision = revision.checked_add(1).ok_or(Error::StaleTask)?;
                tx.execute("UPDATE remote_summary_drafts SET id=?2,base_sequence=?3,revision=?4 WHERE id=?1", params![operation_id,new_id,sequence,next_revision])?;
                tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,base_etag,payload,state) VALUES(?1,?2,?1,'update_remote_summary',?3,?4,json_object('id',?1,'list_id',?3,'remote_url',?5,'summary',?6,'revision',?7),'pending')", params![new_id,account_id,list_id,expected_remote_etag,url,summary,next_revision])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn resolve_description_conflict(
        &mut self,
        account_id: &str,
        operation_id: &str,
        expected_remote_etag: &str,
        resolution: SummaryResolution,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let (list_id,url,description,revision,sequence,writable,base_sequence): (String,String,String,i64,i64,Option<bool>,i64) = tx.query_row("SELECT d.list_id,d.remote_url,d.description,d.revision,v.sequence,l.writable,d.base_sequence FROM remote_description_drafts d JOIN mutation_queue q ON q.id=d.id JOIN sync_conflicts c ON c.operation_id=q.id JOIN task_lists l ON l.id=d.list_id JOIN remote_resource_versions v ON v.list_id=d.list_id AND v.remote_url=d.remote_url AND v.etag=c.remote_etag AND v.icalendar=c.remote_body WHERE d.id=?1 AND d.account_id=?2 AND q.account_id=?2 AND q.kind='update_remote_description' AND q.state='conflict' AND c.account_id=?2 AND c.reason='description_conflict' AND c.resolution IS NULL AND c.remote_etag=?3", params![operation_id,account_id,expected_remote_etag], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).optional()?.ok_or(Error::StaleTask)?;
        if resolution == SummaryResolution::KeepLocal && writable != Some(true) {
            return Err(Error::RemotePermissionsUnknown);
        }
        tx.execute("UPDATE sync_conflicts SET resolution=?2,resolved_at=CURRENT_TIMESTAMP WHERE operation_id=?1", params![operation_id, if resolution == SummaryResolution::UseServer { "server" } else { "local" }])?;
        tx.execute(
            "UPDATE mutation_queue SET state='acknowledged' WHERE id=?1",
            [operation_id],
        )?;
        match resolution {
            SummaryResolution::UseServer => {
                tx.execute("UPDATE remote_inventory_items SET version_sequence=?3 WHERE list_id=?1 AND remote_url=?2 AND version_sequence=?4", params![list_id,url,sequence,base_sequence])?;
                tx.execute("UPDATE remote_resource_heads SET version_sequence=?3 WHERE list_id=?1 AND remote_url=?2 AND version_sequence=?4", params![list_id,url,sequence,base_sequence])?;
                tx.execute(
                    "DELETE FROM remote_description_drafts WHERE id=?1",
                    [operation_id],
                )?;
            }
            SummaryResolution::KeepLocal => {
                let new_id = Uuid::new_v4().to_string();
                let next_revision = revision.checked_add(1).ok_or(Error::StaleTask)?;
                tx.execute("UPDATE remote_description_drafts SET id=?2,base_sequence=?3,revision=?4 WHERE id=?1", params![operation_id,new_id,sequence,next_revision])?;
                tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,base_etag,payload,state) VALUES(?1,?2,?1,'update_remote_description',?3,?4,json_object('id',?1,'list_id',?3,'remote_url',?5,'description',?6,'revision',?7),'pending')", params![new_id,account_id,list_id,expected_remote_etag,url,description,next_revision])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Durably claim an attempt before dispatch. Never blindly resend `unknown`.
    pub fn begin_upload(&mut self, account_id: &str, operation_id: &str) -> Result<(), Error> {
        self.transition_upload(account_id, operation_id, "prepared", "in_flight")
    }

    /// Called only when no request from a previous process can still be active.
    pub fn recover_interrupted_uploads(&mut self) -> Result<usize, Error> {
        let tx = self.db.transaction()?;
        let count = tx.execute(
            "UPDATE upload_attempts SET state='unknown' WHERE state='in_flight'",
            [],
        )?;
        tx.execute("UPDATE mutation_queue SET state='unknown' WHERE state='in_flight' AND id IN (SELECT operation_id FROM upload_attempts WHERE state='unknown')", [])?;
        tx.commit()?;
        Ok(count)
    }

    pub fn mark_upload_unknown(
        &mut self,
        account_id: &str,
        operation_id: &str,
    ) -> Result<(), Error> {
        self.transition_upload(account_id, operation_id, "in_flight", "unknown")
    }

    /// Record a confirmed creation without changing subsequent local edits.
    /// Call only after a successful conditional PUT with a strong response ETag.
    pub fn acknowledge_created_upload(
        &mut self,
        account_id: &str,
        operation_id: &str,
        etag: &str,
    ) -> Result<(), Error> {
        self.acknowledge_creation(account_id, operation_id, etag, "in_flight", None)
    }

    /// Resolve an unknown creation only when readback matches the saved request bytes.
    pub fn acknowledge_verified_creation(
        &mut self,
        account_id: &str,
        operation_id: &str,
        etag: &str,
        observed_body: &[u8],
    ) -> Result<(), Error> {
        self.acknowledge_creation(
            account_id,
            operation_id,
            etag,
            "unknown",
            Some(observed_body),
        )
    }

    fn acknowledge_creation(
        &mut self,
        account_id: &str,
        operation_id: &str,
        etag: &str,
        required_state: &str,
        observed_body: Option<&[u8]>,
    ) -> Result<(), Error> {
        let bytes = etag.as_bytes();
        if bytes.len() < 2
            || bytes[0] != b'"'
            || bytes[bytes.len() - 1] != b'"'
            || !bytes[1..bytes.len() - 1]
                .iter()
                .all(|b| *b == 0x21 || (0x23..=0x7e).contains(b))
        {
            return Err(Error::InvalidRemoteResource);
        }
        let tx = self.db.transaction()?;
        let (entity_id, list_id, url, body): (String, String, String, Vec<u8>) = tx.query_row("SELECT q.entity_id,t.list_id,a.resource_url,a.body FROM upload_attempts a JOIN mutation_queue q ON q.id=a.operation_id JOIN tasks t ON t.id=q.entity_id WHERE a.account_id=?1 AND a.operation_id=?2 AND a.state=?3 AND q.state=?3 AND q.kind='create_task'", params![account_id,operation_id,required_state], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?.ok_or(Error::InvalidUploadState)?;
        if observed_body.is_some_and(|observed| observed != body) {
            return Err(Error::InconsistentRemoteResource);
        }
        let previous: Option<Vec<u8>> = tx.query_row("SELECT icalendar FROM remote_resource_versions WHERE list_id=?1 AND remote_url=?2 AND etag=?3", params![list_id,url,etag], |r| r.get(0)).optional()?;
        match previous {
            Some(bytes) if bytes != body => return Err(Error::InconsistentRemoteResource),
            Some(_) => {}
            None => {
                tx.execute("INSERT INTO remote_resource_versions(list_id,remote_url,etag,icalendar) VALUES(?1,?2,?3,?4)", params![list_id,url,etag,body])?;
            }
        }
        tx.execute("INSERT INTO remote_resource_heads(list_id,remote_url,version_sequence) SELECT list_id,remote_url,sequence FROM remote_resource_versions WHERE list_id=?1 AND remote_url=?2 AND etag=?3 ON CONFLICT(list_id,remote_url) DO UPDATE SET version_sequence=excluded.version_sequence", params![list_id,url,etag])?;
        tx.execute("INSERT INTO remote_inventory_items(list_id,remote_url,version_sequence) SELECT v.list_id,v.remote_url,v.sequence FROM remote_resource_versions v JOIN remote_inventory i ON i.list_id=v.list_id WHERE v.list_id=?1 AND v.remote_url=?2 AND v.etag=?3 ON CONFLICT(list_id,remote_url) DO UPDATE SET version_sequence=excluded.version_sequence", params![list_id,url,etag])?;
        let changed = tx.execute("UPDATE tasks SET remote_url=?2,etag=?3 WHERE id=?1 AND (remote_url IS NULL OR remote_url=?2)", params![entity_id,url,etag])?;
        if changed != 1 {
            return Err(Error::InvalidUploadState);
        }
        tx.execute(
            "UPDATE upload_attempts SET state='acknowledged' WHERE operation_id=?1",
            [operation_id],
        )?;
        tx.execute(
            "UPDATE mutation_queue SET state='acknowledged' WHERE id=?1",
            [operation_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    fn transition_upload(
        &mut self,
        account_id: &str,
        operation_id: &str,
        from: &str,
        to: &str,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let changed = tx.execute("UPDATE upload_attempts SET state=?4 WHERE account_id=?1 AND operation_id=?2 AND state=?3", params![account_id,operation_id,from,to])?;
        if changed != 1 {
            return Err(Error::InvalidUploadState);
        }
        tx.execute(
            "UPDATE mutation_queue SET state=?2 WHERE id=?1",
            params![operation_id, to],
        )?;
        tx.commit()?;
        Ok(())
    }
}

fn check_reminder_guard(
    db: &Connection,
    guard: &ReminderGuard,
    list_id: &str,
    remote_url: Option<&str>,
    local_task_id: Option<&str>,
) -> Result<(), Error> {
    let valid: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM local_reminders r JOIN tasks t ON t.id=r.task_id WHERE r.task_id=?1 AND r.revision=?2 AND r.requested_at IS NOT NULL AND t.ical_uid=?3 AND t.list_id=?4 AND t.remote_url IS ?5 AND (?6 IS NULL OR t.id=?6) AND t.deleted=0 UNION ALL SELECT 1 FROM remote_local_reminders r WHERE r.id=?1 AND r.revision=?2 AND r.requested_at IS NOT NULL AND r.ical_uid=?3 AND r.list_id=?4 AND r.remote_url IS ?5 AND ?6 IS NULL)", params![guard.id,guard.revision,guard.uid,list_id,remote_url,local_task_id], |r| r.get(0))?;
    if valid { Ok(()) } else { Err(Error::StaleTask) }
}

fn account_reminder_snapshot(
    db: &Connection,
    account_id: &str,
) -> Result<Vec<(String, i64, i64)>, Error> {
    let mut statement = db.prepare("SELECT * FROM (SELECT 'local:' || r.task_id,r.fire_at,r.revision FROM local_reminders r JOIN tasks t ON t.id=r.task_id JOIN task_lists l ON l.id=t.list_id WHERE l.account_id=?1 UNION ALL SELECT 'remote:' || r.id,r.fire_at,r.revision FROM remote_local_reminders r JOIN task_lists l ON l.id=r.list_id WHERE l.account_id=?1) ORDER BY 1")?;
    let rows = statement.query_map([account_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn ensure_account_removable(db: &Connection, account_id: &str) -> Result<(), Error> {
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM accounts WHERE id=?1)",
        [account_id],
        |r| r.get(0),
    )?;
    if !exists {
        return Err(Error::NotFound);
    }
    let unsafe_to_remove: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM mutation_queue WHERE account_id=?1 AND state<>'acknowledged' UNION ALL SELECT 1 FROM task_lists WHERE account_id=?1 AND remote_url IS NULL UNION ALL SELECT 1 FROM tasks t JOIN task_lists l ON l.id=t.list_id WHERE l.account_id=?1 AND t.remote_url IS NULL AND t.deleted=0 UNION ALL SELECT 1 FROM local_reminders r JOIN tasks t ON t.id=r.task_id JOIN task_lists l ON l.id=t.list_id WHERE l.account_id=?1 UNION ALL SELECT 1 FROM remote_local_reminders r JOIN task_lists l ON l.id=r.list_id WHERE l.account_id=?1 UNION ALL SELECT 1 FROM remote_summary_drafts WHERE account_id=?1 UNION ALL SELECT 1 FROM remote_description_drafts WHERE account_id=?1 UNION ALL SELECT 1 FROM remote_completion_drafts WHERE account_id=?1 UNION ALL SELECT 1 FROM remote_priority_drafts WHERE account_id=?1 UNION ALL SELECT 1 FROM remote_due_date_drafts WHERE account_id=?1 UNION ALL SELECT 1 FROM remote_deletion_drafts WHERE account_id=?1 UNION ALL SELECT 1 FROM property_drafts WHERE account_id=?1)", [account_id], |r| r.get(0))?;
    if unsafe_to_remove {
        return Err(Error::AccountHasLocalChanges);
    }
    Ok(())
}

fn write_status_assignment(
    db: &Connection,
    account: &str,
    uid: &str,
    filter: TaskFilter,
) -> Result<(), Error> {
    if filter == TaskFilter::All {
        return Err(Error::InvalidStatusName);
    }
    if let TaskFilter::Custom(id) = filter {
        if id <= 4 {
            return Err(Error::InvalidStatusName);
        }
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM status_definitions WHERE id=?1)",
            [id],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::NotFound);
        }
        db.execute("INSERT INTO custom_task_status(account_id,uid,status_id) VALUES (?1,?2,?3) ON CONFLICT(account_id,uid) DO UPDATE SET status_id=excluded.status_id",params![account,uid,id])?;
    } else {
        db.execute(
            "DELETE FROM custom_task_status WHERE account_id=?1 AND uid=?2",
            params![account, uid],
        )?;
    }
    Ok(())
}

fn validate_title(title: &str) -> Result<(), Error> {
    if title.trim().is_empty() {
        Err(Error::EmptyTitle)
    } else {
        Ok(())
    }
}

fn is_strong_etag(etag: &str) -> bool {
    let bytes = etag.as_bytes();
    bytes.len() >= 2
        && bytes[0] == b'"'
        && bytes[bytes.len() - 1] == b'"'
        && bytes[1..bytes.len() - 1]
            .iter()
            .all(|b| *b == 0x21 || (0x23..=0x7e).contains(b))
}
