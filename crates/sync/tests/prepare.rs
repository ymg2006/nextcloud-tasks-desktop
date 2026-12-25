use chrono::{TimeZone, Utc};
use tasks_core::Store;

#[test]
fn monthly_and_yearly_creation_prepares_valid_series() {
    for frequency in ["MONTHLY", "YEARLY"] {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        let id = store
            .create_recurring_task(&list, "Repeat", "2024-02-29", frequency, 3)
            .unwrap();
        let rule = format!("FREQ={frequency};COUNT=3");
        store
            .set_unsent_task_recurrence(&id, Some(&rule), Some(&rule))
            .unwrap();
        let operation = store
            .pending_mutations(&account)
            .unwrap()
            .into_iter()
            .find(|m| m.entity_id == id && m.state == "pending")
            .unwrap()
            .id;
        let stamp = Utc.with_ymd_and_hms(2024, 2, 29, 0, 0, 0).unwrap();
        let body =
            tasks_sync::prepare_local_creation(&mut store, &account, &operation, false, stamp)
                .unwrap()
                .body;
        assert_eq!(
            tasks_ical::parse_resource(&body).unwrap()[0]
                .recurrence_rule
                .as_deref(),
            Some(rule.as_str())
        );
    }
}

#[test]
fn recurring_creation_prepares_an_all_day_series() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store
        .register_discovered_lists(
            &account,
            &[(
                "https://example.test/tasks/",
                "Tasks",
                Some(true),
                Some(true),
            )],
        )
        .unwrap()
        .remove(0);
    store
        .create_recurring_task(&list, "Repeat", "2026-12-24", "WEEKLY", 3)
        .unwrap();
    let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
    let stamp = Utc.with_ymd_and_hms(2026, 12, 24, 0, 0, 0).unwrap();
    let attempt =
        tasks_sync::prepare_local_creation(&mut store, &account, &operation, false, stamp).unwrap();
    let parsed = tasks_ical::parse_resource(&attempt.body).unwrap();
    assert_eq!(
        parsed[0].recurrence_rule.as_deref(),
        Some("FREQ=WEEKLY;COUNT=3")
    );
    assert_eq!(parsed[0].start.as_ref().unwrap().value, "20261224");
}

#[test]
fn legacy_edit_rejects_frozen_remote_creation_without_losing_data() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store
        .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
        .unwrap();
    let task = store.create_task(&list, "Original").unwrap();
    store.record_remote_inventory(&account, &list, &[]).unwrap();
    let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
    let stamp = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
    let attempt =
        tasks_sync::prepare_local_creation(&mut store, &account, &operation, false, stamp).unwrap();
    assert!(matches!(
        store.set_task(&task, "Lost", true),
        Err(tasks_core::Error::InvalidUploadState)
    ));
    assert_eq!(store.tasks(&list).unwrap()[0].title, "Original");
    assert_eq!(
        store.upload_attempt(&account, &operation).unwrap().body,
        attempt.body
    );
    store
        .edit_unsent_creation_title(&task, "Original", "Changed")
        .unwrap();
    let replacement = store.pending_mutations(&account).unwrap()[0].id.clone();
    tasks_sync::prepare_local_creation(&mut store, &account, &replacement, false, stamp).unwrap();
    store.begin_upload(&account, &replacement).unwrap();
    assert!(matches!(
        store.set_task(&task, "Lost", true),
        Err(tasks_core::Error::InvalidUploadState)
    ));
    assert!(
        store
            .edit_unsent_creation_title(&task, "Changed", "Lost")
            .is_err()
    );
    assert_eq!(store.tasks(&list).unwrap()[0].title, "Changed");
}

#[test]
fn subtask_creation_waits_for_confirmed_parent_and_serializes_parent_uid() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store
        .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
        .unwrap();
    let parent = store.create_task(&list, "Parent").unwrap();
    let child = store
        .create_local_subtask(&list, &parent, "Child")
        .unwrap_err();
    assert!(matches!(child, tasks_core::Error::RemotePermissionsUnknown));
    store
        .register_discovered_lists(
            &account,
            &[(
                "https://example.test/tasks/",
                "Tasks",
                Some(true),
                Some(true),
            )],
        )
        .unwrap();
    let child = store.create_local_subtask(&list, &parent, "Child").unwrap();
    store.record_remote_inventory(&account, &list, &[]).unwrap();
    let pending = store.pending_mutations(&account).unwrap();
    let parent_op = pending
        .iter()
        .find(|q| q.entity_id == parent)
        .unwrap()
        .id
        .clone();
    let child_op = pending
        .iter()
        .find(|q| q.entity_id == child)
        .unwrap()
        .id
        .clone();
    let stamp = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
    assert!(
        tasks_sync::prepare_local_creation(&mut store, &account, &child_op, false, stamp).is_err()
    );
    let parent_attempt =
        tasks_sync::prepare_local_creation(&mut store, &account, &parent_op, false, stamp).unwrap();
    let parent_uid = tasks_ical::parse_resource(&parent_attempt.body).unwrap()[0]
        .uid
        .clone();
    store.begin_upload(&account, &parent_op).unwrap();
    store
        .acknowledge_created_upload(&account, &parent_op, "\"v1\"")
        .unwrap();
    let attempt =
        tasks_sync::prepare_local_creation(&mut store, &account, &child_op, false, stamp).unwrap();
    let parsed = tasks_ical::parse_resource(&attempt.body).unwrap();
    assert_eq!(parsed[0].parent_uids, vec![parent_uid]);
}

#[test]
fn remote_parent_subtask_checks_current_identity_and_blocks_parent_deletion() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store
        .register_discovered_lists_with_delete(
            &account,
            &[(
                "https://example.test/tasks/",
                "Tasks",
                Some(true),
                Some(true),
                Some(true),
            )],
        )
        .unwrap()
        .remove(0);
    let parent = tasks_core::RemoteResource { url: "https://example.test/tasks/parent.ics".into(), etag: "\"v1\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:parent@example.test\r\nSUMMARY:Parent\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
    store
        .record_remote_inventory(&account, &list, std::slice::from_ref(&parent))
        .unwrap();
    assert!(
        tasks_sync::queue_remote_subtask(
            &mut store,
            &account,
            &list,
            &parent.url,
            "\"stale\"",
            "parent@example.test",
            "Child"
        )
        .is_err()
    );
    assert!(
        tasks_sync::queue_remote_subtask(
            &mut store,
            &account,
            &list,
            &parent.url,
            &parent.etag,
            "wrong",
            "Child"
        )
        .is_err()
    );
    let child = tasks_sync::queue_remote_subtask(
        &mut store,
        &account,
        &list,
        &parent.url,
        &parent.etag,
        "parent@example.test",
        "Child",
    )
    .unwrap();
    assert!(matches!(
        store.queue_remote_deletion(&account, &list, &parent.url, &parent.etag),
        Err(tasks_core::Error::HasSubtasks)
    ));
    let op = store
        .pending_mutations(&account)
        .unwrap()
        .into_iter()
        .find(|q| q.entity_id == child)
        .unwrap()
        .id;
    let stamp = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
    let changed = tasks_core::RemoteResource {
        etag: "\"v2\"".into(),
        icalendar: String::from_utf8(parent.icalendar.clone())
            .unwrap()
            .replace("parent@example.test", "different@example.test")
            .into_bytes(),
        ..parent.clone()
    };
    store
        .record_remote_inventory(&account, &list, &[changed])
        .unwrap();
    assert!(tasks_sync::prepare_local_creation(&mut store, &account, &op, false, stamp).is_err());
    assert_eq!(
        tasks_sync::sync_list_creations(&mut store, &account, &list, false, "unused")
            .unwrap()
            .skipped,
        1
    );
    store
        .record_remote_inventory(&account, &list, &[parent])
        .unwrap();
    let body = tasks_sync::prepare_local_creation(&mut store, &account, &op, false, stamp)
        .unwrap()
        .body;
    assert_eq!(
        tasks_ical::parse_resource(&body).unwrap()[0].parent_uids,
        vec!["parent@example.test"]
    );
}

#[test]
fn unsent_priority_survives_other_edits_and_is_uploaded_in_creation_snapshot() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, list, task, operation);
    {
        let mut store = Store::open(&path).unwrap();
        account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        list = store
            .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
            .unwrap();
        task = store.create_task(&list, "Task").unwrap();
        store
            .set_unsent_task_due_date(&task, None, Some("2026-12-31"))
            .unwrap();
        store
            .set_unsent_task_description(&task, "", "offline\nnotes")
            .unwrap();
        store.set_unsent_creation_priority(&task, 0, 1).unwrap();
        assert!(store.set_unsent_creation_priority(&task, 0, 2).is_err());
        store
            .edit_unsent_creation_title(&task, "Task", "Updated")
            .unwrap();
        store
            .set_unsent_creation_completion(&task, false, Some("20261215T110203Z"))
            .unwrap();
        operation = store.pending_mutations(&account).unwrap()[0].id.clone();
    }
    {
        let mut store = Store::open(&path).unwrap();
        let saved = store.tasks(&list).unwrap().remove(0);
        assert_eq!(saved.priority, 1);
        assert!(saved.completed);
        assert_eq!(saved.due_date.as_deref(), Some("2026-12-31"));
        let stamp = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        let attempt =
            tasks_sync::prepare_local_creation(&mut store, &account, &operation, false, stamp)
                .unwrap();
        let parsed = tasks_ical::parse_resource(&attempt.body).unwrap();
        assert_eq!(parsed[0].priority.as_ref().unwrap().value, "1");
        assert_eq!(parsed[0].summary.as_deref(), Some("Updated"));
        assert_eq!(parsed[0].status.as_deref(), Some("COMPLETED"));
        assert_eq!(parsed[0].due.as_ref().unwrap().value, "20261231");
        assert_eq!(parsed[0].description.as_deref(), Some("offline\nnotes"));
        store.begin_upload(&account, &operation).unwrap();
        assert!(store.set_unsent_creation_priority(&task, 1, 2).is_err());
        assert!(
            store
                .set_unsent_task_due_date(&task, Some("2026-12-31"), None)
                .is_err()
        );
        assert!(
            store
                .set_unsent_task_description(&task, "offline\nnotes", "changed")
                .is_err()
        );
        assert_eq!(store.tasks(&list).unwrap()[0].priority, 1);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn prepared_creation_can_be_edited_or_canceled_before_send() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store
        .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
        .unwrap();
    let task = store.create_task(&list, "Original").unwrap();
    let stamp = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
    let first = store.pending_mutations(&account).unwrap()[0].id.clone();
    let first_attempt =
        tasks_sync::prepare_local_creation(&mut store, &account, &first, false, stamp).unwrap();
    store
        .edit_unsent_creation_title(&task, "Original", "Changed")
        .unwrap();
    assert!(store.begin_upload(&account, &first).is_err());
    let old = store.upload_attempt(&account, &first).unwrap();
    assert_eq!(old.state, "acknowledged");
    assert_eq!(old.body, first_attempt.body);
    let second = store.pending_mutations(&account).unwrap()[0].id.clone();
    let second_attempt =
        tasks_sync::prepare_local_creation(&mut store, &account, &second, false, stamp).unwrap();
    assert_eq!(
        tasks_ical::parse_resource(&second_attempt.body).unwrap()[0]
            .summary
            .as_deref(),
        Some("Changed")
    );
    store
        .set_unsent_creation_completion(&task, false, Some("20261215T110203Z"))
        .unwrap();
    assert!(store.begin_upload(&account, &second).is_err());
    let third = store.pending_mutations(&account).unwrap()[0].id.clone();
    let third_attempt =
        tasks_sync::prepare_local_creation(&mut store, &account, &third, false, stamp).unwrap();
    assert!(String::from_utf8_lossy(&third_attempt.body).contains("COMPLETED:20261215T110203Z"));
    let current = store.tasks(&list).unwrap().remove(0);
    store.cancel_unsent_creation(&current).unwrap();
    assert!(store.begin_upload(&account, &third).is_err());
    assert_eq!(store.pending_count().unwrap(), 0);
    assert!(store.tasks(&list).unwrap().is_empty());
}

#[test]
fn completed_creation_conflict_copy_preserves_time_and_uses_new_identity() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, list, task, original_id, original_attempt, copy_id);
    {
        let mut store = Store::open(&path).unwrap();
        account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        list = store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                )],
            )
            .unwrap()
            .remove(0);
        task = store.create_task(&list, "Finished").unwrap();
        store
            .set_unsent_creation_completion(&task, false, Some("20261215T110203Z"))
            .unwrap();
        original_id = store.pending_mutations(&account).unwrap()[0].id.clone();
        let stamp = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        original_attempt =
            tasks_sync::prepare_local_creation(&mut store, &account, &original_id, false, stamp)
                .unwrap();
        store.begin_upload(&account, &original_id).unwrap();
        store.mark_upload_unknown(&account, &original_id).unwrap();
        let remote = tasks_core::RemoteResource {
            url: original_attempt.resource_url.clone(),
            etag: "\"server\"".into(),
            icalendar: b"different bytes".to_vec(),
        };
        store
            .record_creation_conflict(&account, &original_id, &remote)
            .unwrap();
        store
            .retry_creation_conflict_as_copy(&account, &original_id, &remote.etag)
            .unwrap();
        copy_id = store.pending_mutations(&account).unwrap()[0].id.clone();
        assert_ne!(copy_id, original_id);
        assert_eq!(store.remote_resource_versions(&list).unwrap()[0], remote);
    }
    {
        let mut store = Store::open(&path).unwrap();
        assert!(store.tasks(&list).unwrap()[0].completed);
        assert_eq!(
            store.upload_attempt(&account, &original_id).unwrap().body,
            original_attempt.body
        );
        let stamp = Utc.with_ymd_and_hms(2026, 12, 17, 12, 0, 0).unwrap();
        let copy = tasks_sync::prepare_local_creation(&mut store, &account, &copy_id, false, stamp)
            .unwrap();
        assert_ne!(copy.resource_url, original_attempt.resource_url);
        let text = String::from_utf8_lossy(&copy.body);
        assert!(text.contains("SUMMARY:Finished"));
        assert!(text.contains("COMPLETED:20261215T110203Z"));
        assert!(text.contains("STATUS:COMPLETED"));
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn unsent_completion_survives_title_edit_and_is_serialized_with_original_time() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, list, task, operation);
    {
        let mut store = Store::open(&path).unwrap();
        account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        list = store
            .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
            .unwrap();
        task = store.create_task(&list, "First").unwrap();
        assert!(
            store
                .set_unsent_creation_completion(&task, false, Some("20260230T120000Z"))
                .is_err()
        );
        store
            .set_unsent_creation_completion(&task, false, Some("20261215T110203Z"))
            .unwrap();
        assert!(
            store
                .set_unsent_creation_completion(&task, false, None)
                .is_err()
        );
        store
            .edit_unsent_creation_title(&task, "First", "Finished")
            .unwrap();
        operation = store.pending_mutations(&account).unwrap()[0].id.clone();
    }
    {
        let mut store = Store::open(&path).unwrap();
        assert!(store.tasks(&list).unwrap()[0].completed);
        let stamp = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        let attempt =
            tasks_sync::prepare_local_creation(&mut store, &account, &operation, false, stamp)
                .unwrap();
        let parsed = tasks_ical::parse_resource(&attempt.body).unwrap();
        assert_eq!(parsed[0].summary.as_deref(), Some("Finished"));
        assert_eq!(parsed[0].status.as_deref(), Some("COMPLETED"));
        assert!(String::from_utf8_lossy(&attempt.body).contains("COMPLETED:20261215T110203Z"));
        store.begin_upload(&account, &operation).unwrap();
        assert!(
            store
                .set_unsent_creation_completion(&task, true, None)
                .is_err()
        );
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn cancel_unsent_creation_is_durable_and_cannot_cancel_inflight_upload() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, list, prepared_id, operation, attempt);
    {
        let mut store = Store::open(&path).unwrap();
        account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        list = store
            .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
            .unwrap();
        store.create_task(&list, "Unsent").unwrap();
        let current = store.tasks(&list).unwrap().remove(0);
        let mut stale = current.clone();
        stale.title = "Stale".into();
        assert!(store.cancel_unsent_creation(&stale).is_err());
        stale = current.clone();
        stale.completed = !stale.completed;
        assert!(store.cancel_unsent_creation(&stale).is_err());
        stale = current.clone();
        stale.priority = 1;
        assert!(store.cancel_unsent_creation(&stale).is_err());
        store.cancel_unsent_creation(&current).unwrap();
        assert_eq!(store.pending_count().unwrap(), 0);
        assert!(store.tasks(&list).unwrap().is_empty());
        assert!(store.check_account_removal(&account).is_ok());
        prepared_id = store.create_task(&list, "Preparing").unwrap();
        operation = store.pending_mutations(&account).unwrap()[0].id.clone();
        let stamp = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        attempt =
            tasks_sync::prepare_local_creation(&mut store, &account, &operation, false, stamp)
                .unwrap();
        store.begin_upload(&account, &operation).unwrap();
        let current = store.tasks(&list).unwrap().remove(0);
        assert!(store.cancel_unsent_creation(&current).is_err());
        assert_eq!(
            store.upload_attempt(&account, &operation).unwrap().body,
            attempt.body
        );
    }
    {
        let mut store = Store::open(&path).unwrap();
        assert_eq!(store.tasks(&list).unwrap().len(), 1);
        assert_eq!(store.tasks(&list).unwrap()[0].id, prepared_id);
        let current = store.tasks(&list).unwrap().remove(0);
        assert!(store.cancel_unsent_creation(&current).is_err());
        assert_eq!(
            store.upload_attempt(&account, &operation).unwrap().body,
            attempt.body
        );
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn edited_unsent_creation_uses_new_snapshot_and_freezes_in_flight() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, list, task, operation);
    {
        let mut store = Store::open(&path).unwrap();
        account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        list = store
            .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
            .unwrap();
        task = store.create_task(&list, "First").unwrap();
        let previous = store.pending_mutations(&account).unwrap()[0].id.clone();
        store
            .edit_unsent_creation_title(&task, "First", "Edited offline")
            .unwrap();
        assert!(
            store
                .edit_unsent_creation_title(&task, "First", "Stale")
                .is_err()
        );
        let pending = store.pending_mutations(&account).unwrap();
        assert_eq!(pending.len(), 1);
        operation = pending[0].id.clone();
        assert_ne!(previous, operation);
    }
    {
        let mut store = Store::open(&path).unwrap();
        assert_eq!(store.tasks(&list).unwrap()[0].title, "Edited offline");
        let stamp = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        let attempt =
            tasks_sync::prepare_local_creation(&mut store, &account, &operation, false, stamp)
                .unwrap();
        assert_eq!(
            tasks_ical::parse_resource(&attempt.body).unwrap()[0]
                .summary
                .as_deref(),
            Some("Edited offline")
        );
        store.begin_upload(&account, &operation).unwrap();
        assert!(
            store
                .edit_unsent_creation_title(&task, "Edited offline", "Too late")
                .is_err()
        );
        assert_eq!(
            store.upload_attempt(&account, &operation).unwrap().body,
            attempt.body
        );
        assert_eq!(store.tasks(&list).unwrap()[0].title, "Edited offline");
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn creation_request_is_stable_across_edits_and_restarts() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, operation, prepared);
    {
        let mut store = Store::open(&path).unwrap();
        account = store
            .create_account("https://example.test/cloud/", "alice")
            .unwrap();
        let list = store
            .register_remote_list(&account, "https://example.test/cloud/cal/tasks/", "Tasks")
            .unwrap();
        let id = store.create_task(&list, "ابتدا").unwrap();
        operation = store.pending_mutations(&account).unwrap()[0].id.clone();
        store.set_task(&id, "بعد", true).unwrap();
        let stamp = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        prepared =
            tasks_sync::prepare_local_creation(&mut store, &account, &operation, false, stamp)
                .unwrap();
        assert_eq!(prepared.state, "prepared");
        assert!(
            prepared
                .resource_url
                .starts_with("https://example.test/cloud/cal/tasks/")
        );
        let parsed = tasks_ical::parse_resource(&prepared.body).unwrap();
        assert_eq!(parsed[0].summary.as_deref(), Some("ابتدا"));
        assert!(parsed[0].status.is_none());
        assert_eq!(store.tasks(&list).unwrap()[0].title, "بعد");
        assert_eq!(store.pending_count().unwrap(), 2);
    }
    {
        let mut store = Store::open(&path).unwrap();
        let later = Utc.with_ymd_and_hms(2026, 12, 17, 12, 0, 0).unwrap();
        assert_eq!(
            tasks_sync::prepare_local_creation(&mut store, &account, &operation, false, later)
                .unwrap(),
            prepared
        );
        store.begin_upload(&account, &operation).unwrap();
        store.mark_upload_unknown(&account, &operation).unwrap();
        assert!(
            tasks_sync::prepare_local_creation(&mut store, &account, &operation, false, later)
                .is_err()
        );
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn rejects_cross_origin_or_uncreated_list() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let offline = store.create_list(&account, "Offline").unwrap();
    store.create_task(&offline, "Task").unwrap();
    let operation = store
        .pending_mutations(&account)
        .unwrap()
        .last()
        .unwrap()
        .id
        .clone();
    let stamp = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
    assert!(
        tasks_sync::prepare_local_creation(&mut store, &account, &operation, false, stamp).is_err()
    );
    let remote = store
        .register_remote_list(&account, "https://evil.test/list/", "Other")
        .unwrap();
    store.create_task(&remote, "Task").unwrap();
    let operation = store
        .pending_mutations(&account)
        .unwrap()
        .last()
        .unwrap()
        .id
        .clone();
    assert!(matches!(
        tasks_sync::prepare_local_creation(&mut store, &account, &operation, false, stamp),
        Err(tasks_sync::Error::InvalidCreation)
    ));
}
