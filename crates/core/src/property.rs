use super::*;

#[derive(Clone, Debug)]
pub struct PropertyDraft {
    pub list_id: String,
    pub base: RemoteResource,
    pub revision: String,
    pub body: Vec<u8>,
    pub sent: Option<Vec<u8>>,
    pub destination: Option<String>,
    pub blocked: bool,
}

impl Store {
    /// One indexed lookup for an editor. Do not copy every calendar in the list.
    pub fn observed_resource(
        &self,
        list: &str,
        url: &str,
    ) -> Result<Option<RemoteResource>, Error> {
        Ok(self.db.query_row("SELECT remote_url,etag,icalendar FROM remote_resource_versions
            WHERE list_id=?1 AND remote_url=?2 AND sequence=CASE
            WHEN EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?1)
            THEN (SELECT version_sequence FROM remote_inventory_items WHERE list_id=?1 AND remote_url=?2)
            ELSE (SELECT version_sequence FROM remote_resource_heads WHERE list_id=?1 AND remote_url=?2) END",
            params![list,url],|r|Ok(RemoteResource{url:r.get(0)?,etag:r.get(1)?,icalendar:r.get(2)?})).optional()?)
    }

    pub fn property_draft(&self, list: &str, url: &str) -> Result<Option<PropertyDraft>, Error> {
        Ok(self.read_properties(list, Some(url))?.pop())
    }
    pub fn property_drafts(&self, list: &str) -> Result<Vec<PropertyDraft>, Error> {
        self.read_properties(list, None)
    }

    fn read_properties(&self, list: &str, url: Option<&str>) -> Result<Vec<PropertyDraft>, Error> {
        let mut stmt=self.db.prepare("SELECT d.list_id,d.remote_url,v.etag,v.icalendar,d.revision,d.body,d.sent,d.destination,d.blocked
            FROM property_drafts d JOIN remote_resource_versions v ON d.base_sequence=v.sequence
            WHERE (d.list_id=?1 OR (d.destination=?1 AND ?2 IS NULL)) AND (?2 IS NULL OR d.remote_url=?2) ORDER BY d.rowid")?;
        Ok(stmt
            .query_map(params![list, url], |r| {
                Ok(PropertyDraft {
                    list_id: r.get(0)?,
                    base: RemoteResource {
                        url: r.get(1)?,
                        etag: r.get(2)?,
                        icalendar: r.get(3)?,
                    },
                    revision: r.get(4)?,
                    body: r.get(5)?,
                    sent: r.get(6)?,
                    destination: r.get(7)?,
                    blocked: r.get(8)?,
                })
            })?
            .collect::<Result<_, _>>()?)
    }

    pub fn save_property_draft(
        &mut self,
        account: &str,
        draft: &PropertyDraft,
        status: Option<(&str, TaskFilter)>,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let list = &draft.list_id;
        let url = &draft.base.url;
        let allowed:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM task_lists WHERE id=?1 AND account_id=?2 AND
            ((?3 IS NULL AND writable=1) OR (can_delete=1 AND ?3<>id AND EXISTS(SELECT 1 FROM task_lists WHERE id=?3 AND account_id=?2 AND can_create=1 AND remote_url IS NOT NULL))))",
            params![list,account,draft.destination],|r|r.get(0))?;
        if !allowed {
            return Err(Error::RemotePermissionsUnknown);
        }
        let revision = Uuid::new_v4().to_string();
        let changed = if draft.revision.is_empty() {
            tx.execute("INSERT INTO property_drafts(list_id,account_id,remote_url,base_sequence,revision,body,destination)
                SELECT ?1,?2,?3,v.sequence,?4,?5,?6 FROM remote_resource_versions v
                WHERE v.list_id=?1 AND v.remote_url=?3 AND v.etag=?7 AND v.icalendar=?8 AND
                v.sequence=CASE WHEN EXISTS(SELECT 1 FROM remote_inventory WHERE list_id=?1)
                THEN (SELECT version_sequence FROM remote_inventory_items WHERE list_id=?1 AND remote_url=?3)
                ELSE (SELECT version_sequence FROM remote_resource_heads WHERE list_id=?1 AND remote_url=?3) END
                AND NOT EXISTS(SELECT 1 FROM remote_deletion_drafts WHERE list_id=?1 AND remote_url=?3)",
                params![list,account,url,revision,draft.body,draft.destination,draft.base.etag,draft.base.icalendar])?
        } else {
            tx.execute("UPDATE property_drafts SET body=?1,revision=?2,destination=?3 WHERE list_id=?4 AND remote_url=?5 AND revision=?6 AND blocked=0 AND destination IS NULL",
                params![draft.body,revision,draft.destination,list,url,draft.revision])?
        };
        if changed != 1 {
            return Err(Error::StaleTask);
        }
        if let Some((uid, filter)) = status {
            write_status_assignment(&tx, account, uid, filter)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn begin_property_upload(&self, draft: &PropertyDraft) -> Result<bool, Error> {
        Ok(self.db.execute(
            "UPDATE property_drafts SET sent=body WHERE revision=?1 AND blocked=0",
            [&draft.revision],
        )? == 1)
    }
    pub fn block_property(&self, draft: &PropertyDraft) -> Result<(), Error> {
        self.db.execute(
            "UPDATE property_drafts SET blocked=1 WHERE list_id=?1 AND remote_url=?2",
            params![draft.list_id, draft.base.url],
        )?;
        Ok(())
    }
    pub fn discard_blocked_property(&self, revision: &str) -> Result<(), Error> {
        if self.db.execute(
            "DELETE FROM property_drafts WHERE revision=?1 AND blocked=1",
            [revision],
        )? != 1
        {
            return Err(Error::StaleTask);
        }
        Ok(())
    }

    // Only retire the bytes that were confirmed. A newer edit keeps its place
    // and continues from the ETag returned for the preceding write.
    pub fn confirm_property(
        &mut self,
        draft: &PropertyDraft,
        resource: &RemoteResource,
    ) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        let seq:i64=tx.query_row("SELECT sequence FROM remote_resource_versions WHERE list_id=?1 AND remote_url=?2 AND etag=?3 AND icalendar=?4",
            params![draft.list_id,draft.base.url,resource.etag,resource.icalendar],|r|r.get(0))?;
        tx.execute("UPDATE remote_inventory_items SET version_sequence=?3 WHERE list_id=?1 AND remote_url=?2",params![draft.list_id,draft.base.url,seq])?;
        tx.execute("DELETE FROM property_drafts WHERE list_id=?1 AND remote_url=?2 AND body=?3 AND destination IS NULL",params![draft.list_id,draft.base.url,resource.icalendar])?;
        tx.execute("UPDATE property_drafts SET base_sequence=?3,sent=NULL WHERE list_id=?1 AND remote_url=?2",params![draft.list_id,draft.base.url,seq])?;
        tx.commit()?;
        Ok(())
    }
    pub fn confirm_move(&self, revision: &str) -> Result<(), Error> {
        self.db.execute(
            "DELETE FROM property_drafts WHERE revision=?1 AND destination IS NOT NULL",
            [revision],
        )?;
        Ok(())
    }
}
