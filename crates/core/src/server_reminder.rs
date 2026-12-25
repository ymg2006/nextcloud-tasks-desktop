use super::{Error, Store, is_strong_etag};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

pub struct ServerReminderInput<'a> {
    pub account_id: &'a str,
    pub list_id: &'a str,
    pub remote_url: &'a str,
    pub expected_etag: &'a str,
    pub uid: &'a str,
    pub fire_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct ServerReminderDraft {
    pub id: String,
    pub account_id: String,
    pub list_id: String,
    pub remote_url: String,
    pub uid: String,
    pub base_etag: String,
    pub base_body: Vec<u8>,
    pub fire_at: Option<i64>,
    pub state: String,
    pub remote_etag: Option<String>,
    pub remote_body: Option<Vec<u8>>,
}

impl Store {
    pub fn server_reminder_drafts(&self, list_id: &str) -> Result<Vec<ServerReminderDraft>, Error> {
        let mut stmt = self.db.prepare("SELECT d.id,d.account_id,d.list_id,d.remote_url,d.uid,v.etag,v.icalendar,d.fire_at,q.state,d.remote_etag,d.remote_body FROM server_reminder_drafts d JOIN mutation_queue q ON q.id=d.id JOIN remote_resource_versions v ON v.sequence=d.base_sequence WHERE d.list_id=?1 ORDER BY q.sequence")?;
        let rows = stmt.query_map([list_id], |r| {
            Ok(ServerReminderDraft {
                id: r.get(0)?,
                account_id: r.get(1)?,
                list_id: r.get(2)?,
                remote_url: r.get(3)?,
                uid: r.get(4)?,
                base_etag: r.get(5)?,
                base_body: r.get(6)?,
                fire_at: r.get(7)?,
                state: r.get(8)?,
                remote_etag: r.get(9)?,
                remote_body: r.get(10)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn queue_server_reminder(
        &mut self,
        input: ServerReminderInput<'_>,
    ) -> Result<String, Error> {
        if !is_strong_etag(input.expected_etag) || input.uid.is_empty() {
            return Err(Error::InvalidRemoteResource);
        }
        let tx = self.db.transaction()?;
        let base: Option<i64> = tx.query_row("SELECT v.sequence FROM task_lists l JOIN remote_resource_versions v ON v.list_id=l.id AND v.remote_url=?3 WHERE l.id=?1 AND l.account_id=?2 AND l.remote_url IS NOT NULL AND l.writable=1 AND v.etag=?4 AND ((EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=l.id) AND v.sequence=(SELECT version_sequence FROM remote_inventory_items WHERE list_id=l.id AND remote_url=?3)) OR (NOT EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=l.id) AND v.sequence=(SELECT version_sequence FROM remote_resource_heads WHERE list_id=l.id AND remote_url=?3))) AND NOT EXISTS(SELECT 1 FROM remote_deletion_drafts WHERE list_id=l.id AND remote_url=?3)", params![input.list_id,input.account_id,input.remote_url,input.expected_etag], |r| r.get(0)).optional()?;
        let base = base.ok_or(Error::StaleTask)?;
        let exists: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM server_reminder_drafts WHERE list_id=?1 AND remote_url=?2)", params![input.list_id,input.remote_url], |r| r.get(0))?;
        if exists {
            return Err(Error::StaleTask);
        }
        let id = Uuid::new_v4().to_string();
        tx.execute("INSERT INTO mutation_queue(id,account_id,entity_id,kind,depends_on_entity,base_etag,state) VALUES(?1,?2,?1,'server_reminder',?3,?4,'pending')", params![id,input.account_id,input.list_id,input.expected_etag])?;
        tx.execute("INSERT INTO server_reminder_drafts(id,account_id,list_id,remote_url,uid,base_sequence,fire_at) VALUES(?1,?2,?3,?4,?5,?6,?7)", params![id,input.account_id,input.list_id,input.remote_url,input.uid,base,input.fire_at])?;
        tx.commit()?;
        Ok(id)
    }

    pub fn prepare_server_reminder(
        &mut self,
        account: &str,
        id: &str,
        body: &[u8],
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let row: Option<(String,String)> = tx.query_row("SELECT d.remote_url,v.etag FROM server_reminder_drafts d JOIN mutation_queue q ON q.id=d.id JOIN task_lists l ON l.id=d.list_id JOIN remote_resource_versions v ON v.sequence=d.base_sequence WHERE d.id=?1 AND d.account_id=?2 AND q.account_id=?2 AND q.state='pending' AND q.kind='server_reminder' AND l.writable=1", params![id,account], |r| Ok((r.get(0)?,r.get(1)?))).optional()?;
        let (url, etag) = row.ok_or(Error::InvalidUploadState)?;
        if !is_strong_etag(&etag) || body.is_empty() {
            return Err(Error::InvalidRemoteResource);
        }
        tx.execute("INSERT INTO upload_attempts(operation_id,account_id,resource_url,body,state,if_match) VALUES(?1,?2,?3,?4,'prepared',?5)", params![id,account,url,body,etag])?;
        tx.execute(
            "UPDATE mutation_queue SET state='prepared' WHERE id=?1",
            [id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn finish_server_reminder(
        &mut self,
        account: &str,
        id: &str,
        state: &str,
        confirmed_etag: &str,
        observed_body: Option<&[u8]>,
    ) -> Result<(), Error> {
        if !is_strong_etag(confirmed_etag) || (state == "unknown" && observed_body.is_none()) {
            return Err(Error::InvalidUploadState);
        }
        let tx = self.db.transaction()?;
        let found: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM server_reminder_drafts d JOIN mutation_queue q ON q.id=d.id JOIN upload_attempts a ON a.operation_id=q.id WHERE d.id=?1 AND d.account_id=?2 AND q.state=?3 AND a.state=?3 AND q.kind='server_reminder' AND (?3<>'unknown' OR a.body=?4))", params![id,account,state,observed_body], |r| r.get(0))?;
        if !found || !matches!(state, "in_flight" | "unknown") {
            return Err(Error::InvalidUploadState);
        }
        tx.execute(
            "UPDATE mutation_queue SET state='acknowledged' WHERE id=?1",
            [id],
        )?;
        tx.execute(
            "UPDATE upload_attempts SET state='acknowledged' WHERE operation_id=?1",
            [id],
        )?;
        tx.execute("DELETE FROM server_reminder_drafts WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn review_server_reminder(
        &mut self,
        account: &str,
        id: &str,
        expected_state: &str,
        etag: Option<&str>,
        body: Option<&[u8]>,
    ) -> Result<(), Error> {
        if !matches!(expected_state, "pending" | "prepared" | "unknown")
            || etag.is_some_and(|e| !is_strong_etag(e))
            || etag.is_some() != body.is_some()
        {
            return Err(Error::InvalidUploadState);
        }
        let tx = self.db.transaction()?;
        let changed = tx.execute("UPDATE mutation_queue SET state='conflict' WHERE id=?1 AND account_id=?2 AND kind='server_reminder' AND state=?3", params![id,account,expected_state])?;
        if changed != 1 {
            return Err(Error::InvalidUploadState);
        }
        tx.execute("UPDATE server_reminder_drafts SET remote_etag=?1,remote_body=?2 WHERE id=?3 AND account_id=?4", params![etag,body,id,account])?;
        tx.commit()?;
        Ok(())
    }

    pub fn cancel_server_reminder(&mut self, account: &str, id: &str) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let state: Option<String> = tx.query_row("SELECT q.state FROM mutation_queue q JOIN server_reminder_drafts d ON d.id=q.id WHERE q.id=?1 AND q.account_id=?2 AND d.account_id=?2 AND q.kind='server_reminder'", params![id,account], |r| r.get(0)).optional()?;
        if !matches!(state.as_deref(), Some("pending" | "prepared" | "conflict")) {
            return Err(Error::InvalidUploadState);
        }
        tx.execute("DELETE FROM server_reminder_drafts WHERE id=?1", [id])?;
        tx.execute("UPDATE upload_attempts SET state='acknowledged' WHERE operation_id=?1 AND state IN ('prepared','unknown')", [id])?;
        tx.execute("UPDATE mutation_queue SET state='acknowledged',last_error='Server reminder request cancelled after review' WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(())
    }
}
