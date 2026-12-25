use tasks_core::{Error, RemoteResource, Store, TaskFilter};
fn counts(values: &[(TaskFilter, u64)]) -> std::collections::HashMap<TaskFilter, u64> {
    values.iter().copied().collect()
}

#[test]
fn task_filters_count_and_page_the_entire_list_before_limiting_rows() {
    use tasks_core::TaskFilter::*;
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store.create_list(&account, "Work").unwrap();
    let other = store.create_list(&account, "Other").unwrap();
    store.create_task(&other, "Not in Work").unwrap();
    for i in 0..32 {
        store.create_task(&list, &format!("Open {i}")).unwrap();
    }
    let scheduled = store.create_task(&list, "Tomorrow").unwrap();
    let finished = store.create_task(&list, "Finished").unwrap();
    for task in [&scheduled, &finished] {
        store
            .set_unsent_task_due_date(task, None, Some("2028-02-29"))
            .unwrap();
    }
    store
        .set_local_task_completion(&finished, false, true)
        .unwrap();
    for unuploaded in [false, true] {
        assert_eq!(
            store.task_filter_counts(&list, unuploaded).unwrap(),
            counts(&[(All, 34), (Planned, 33), (Done, 1)])
        );
        let page = |filter, offset| {
            store
                .filtered_tasks_page(&list, 30, offset, unuploaded, filter)
                .unwrap()
        };
        assert_eq!(page(All, 0).len(), 30);
        assert_eq!(page(Planned, 30).len(), 3);
        assert_eq!(page(Planned, 30)[2].id, scheduled);
        assert!(page(Doing, 0).is_empty());
        assert_eq!(page(Done, 0)[0].id, finished);
    }
    store
        .set_local_task_completion(&finished, true, false)
        .unwrap();
    assert_eq!(
        store.task_filter_counts(&list, false).unwrap(),
        counts(&[(All, 34), (Planned, 34)])
    );
}

#[test]
fn snoozed_reminder_survives_restart_and_old_action_cannot_repeat() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (id, revision) = {
        let mut store = Store::open(&path).unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store.create_list(&account, "Tasks").unwrap();
        let task = store.create_task(&list, "Task").unwrap();
        store.set_local_reminder(&task, None, Some(100)).unwrap();
        let due = store.due_local_reminders(100).unwrap().remove(0);
        assert!(store.claim_local_reminder(&due, 100, None).unwrap());
        assert!(
            store
                .snooze_reminder(&due.task_id, due.revision, 401, None)
                .unwrap()
        );
        (due.task_id, due.revision)
    };
    {
        let mut store = Store::open(&path).unwrap();
        assert!(!store.snooze_reminder(&id, revision, 500, None).unwrap());
        assert!(store.due_local_reminders(400).unwrap().is_empty());
        let due = store.due_local_reminders(401).unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].fire_at, 401);
        assert_ne!(due[0].revision, revision);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn notification_settings_persist_and_default_to_private() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    {
        let mut store = Store::open(&path).unwrap();
        let settings = store.notification_settings().unwrap();
        assert!(settings.enabled);
        assert!(settings.privacy_mode);
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let list = store.create_list(&account, "Tasks").unwrap();
        let task = store.create_task(&list, "Task").unwrap();
        store.set_local_reminder(&task, None, Some(100)).unwrap();
        let due = store.due_local_reminders(100).unwrap().remove(0);
        store
            .set_notification_settings(tasks_core::NotificationSettings {
                enabled: false,
                privacy_mode: false,
            })
            .unwrap();
        assert!(!store.claim_local_reminder(&due, 100, None).unwrap());
        assert_eq!(store.due_local_reminders(100).unwrap().len(), 1);
    }
    {
        let mut store = Store::open(&path).unwrap();
        let settings = store.notification_settings().unwrap();
        assert!(!settings.enabled);
        assert!(!settings.privacy_mode);
        store
            .set_notification_settings(tasks_core::NotificationSettings {
                enabled: true,
                privacy_mode: false,
            })
            .unwrap();
        let due = store.due_local_reminders(100).unwrap().remove(0);
        assert!(store.claim_local_reminder(&due, 100, None).unwrap());
    }
    std::fs::remove_file(path).unwrap();
}

// Build the actual historical schema so future migrations cannot leak into a fixture.
fn historical_database(path: &std::path::Path, version: u32) -> rusqlite::Connection {
    let db = rusqlite::Connection::open(path).unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
    db.execute_batch(include_str!("../src/schema.sql")).unwrap();
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for n in 2..=version {
        let migration = std::fs::read_to_string(source.join(format!("migration_{n}.sql"))).unwrap();
        db.execute_batch(&migration).unwrap();
    }
    db.pragma_update(None, "user_version", version).unwrap();
    db.execute_batch("INSERT INTO accounts(id,server_url,username) VALUES ('account','https://example.test/','alice');
        INSERT INTO task_lists(id,account_id,title) VALUES ('list','account','Tasks');
        INSERT INTO tasks(id,list_id,ical_uid,title) VALUES ('task','list','uid','Kept');").unwrap();
    db
}

#[test]
fn reminder_revision_migration_preserves_existing_schedules() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, task) = ("account".to_owned(), "task".to_owned());
    {
        let db = historical_database(&path, 25);
        db.execute_batch(
            "INSERT INTO local_reminders(task_id,fire_at,revision) VALUES ('task',100,17)",
        )
        .unwrap();
    }
    {
        let mut store = Store::open(&path).unwrap();
        let before = store.account_local_reminders(&account).unwrap();
        assert_eq!(before[0].2, 17);
        store
            .set_local_reminder(&task, Some(100), Some(200))
            .unwrap();
        let after = store.account_local_reminders(&account).unwrap();
        assert_eq!(after[0].2, 18);
        assert_eq!(after[0].1, 200);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn discarding_account_reminders_requires_current_confirmation_and_preserves_other_data() {
    let mut store = Store::in_memory().unwrap();
    let alice = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let bob = store
        .create_account("https://example.test/", "bob")
        .unwrap();
    let alice_list = store.create_list(&alice, "Alice").unwrap();
    let bob_list = store.create_list(&bob, "Bob").unwrap();
    let alice_task = store.create_task(&alice_list, "Alice task").unwrap();
    let bob_task = store.create_task(&bob_list, "Bob task").unwrap();
    store
        .set_local_reminder(&alice_task, None, Some(100))
        .unwrap();
    store
        .set_local_reminder(&bob_task, None, Some(200))
        .unwrap();
    let old = store.account_local_reminders(&alice).unwrap();
    let old_due = store.due_local_reminders(100).unwrap().remove(0);
    store
        .set_local_reminder(&alice_task, Some(100), None)
        .unwrap();
    store
        .set_local_reminder(&alice_task, None, Some(100))
        .unwrap();
    assert!(!store.claim_local_reminder(&old_due, 100, None).unwrap());
    assert!(matches!(
        store.clear_account_local_reminders(&alice, &old),
        Err(Error::StaleTask)
    ));
    let old = store.account_local_reminders(&alice).unwrap();
    store
        .set_local_reminder(&alice_task, Some(100), Some(150))
        .unwrap();
    assert!(matches!(
        store.clear_account_local_reminders(&alice, &old),
        Err(Error::StaleTask)
    ));
    let current = store.account_local_reminders(&alice).unwrap();
    store
        .clear_account_local_reminders(&alice, &current)
        .unwrap();
    assert!(store.account_local_reminders(&alice).unwrap().is_empty());
    assert_eq!(store.account_local_reminders(&bob).unwrap().len(), 1);
    assert_eq!(store.tasks(&alice_list).unwrap().len(), 1);
    assert!(matches!(
        store.check_account_removal(&alice),
        Err(Error::AccountHasLocalChanges)
    ));
}

#[test]
fn account_removal_preserves_other_accounts_and_rejects_local_changes() {
    let mut store = Store::in_memory().unwrap();
    let alice = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let bob = store
        .create_account("https://example.test/", "bob")
        .unwrap();
    let list = store
        .register_discovered_lists_with_delete(
            &alice,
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
    let item = RemoteResource {
        url: "https://example.test/tasks/a.ics".into(),
        etag: "\"v1\"".into(),
        icalendar: b"remote".to_vec(),
    };
    store
        .record_remote_inventory(&alice, &list, std::slice::from_ref(&item))
        .unwrap();
    let bob_list = store.create_list(&bob, "Offline").unwrap();
    store.create_task(&bob_list, "Keep me").unwrap();
    assert!(matches!(
        store.remove_clean_account(&bob),
        Err(Error::AccountHasLocalChanges)
    ));
    let op = store
        .queue_remote_deletion(&alice, &list, &item.url, &item.etag)
        .unwrap();
    assert!(matches!(
        store.remove_clean_account(&alice),
        Err(Error::AccountHasLocalChanges)
    ));
    store.prepare_remote_deletion(&alice, &op).unwrap();
    store.begin_upload(&alice, &op).unwrap();
    store.mark_upload_unknown(&alice, &op).unwrap();
    store
        .record_deletion_observation(&alice, &op, true)
        .unwrap();
    let observation = store.remote_deletion_drafts(&list).unwrap()[0]
        .observation
        .clone()
        .unwrap();
    store
        .accept_missing_deletion(&alice, &op, &observation.id)
        .unwrap();
    store.remove_clean_account(&alice).unwrap();
    assert_eq!(store.accounts().unwrap().len(), 1);
    assert_eq!(store.accounts().unwrap()[0].id, bob);
    assert_eq!(store.tasks(&bob_list).unwrap()[0].title, "Keep me");
    assert_eq!(store.pending_count().unwrap(), 2);
    assert!(store.remote_resource_versions(&list).unwrap().is_empty());
}

#[test]
fn explicit_retry_requires_current_unchanged_observation_and_keeps_old_attempt() {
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
    let item = RemoteResource {
        url: "https://example.test/tasks/a.ics".into(),
        etag: "\"v1\"".into(),
        icalendar: b"original".to_vec(),
    };
    store
        .record_remote_inventory(&account, &list, std::slice::from_ref(&item))
        .unwrap();
    let operation = store
        .queue_remote_deletion(&account, &list, &item.url, &item.etag)
        .unwrap();
    store.prepare_remote_deletion(&account, &operation).unwrap();
    store.begin_upload(&account, &operation).unwrap();
    store.mark_upload_unknown(&account, &operation).unwrap();
    store
        .record_deletion_observation(&account, &operation, true)
        .unwrap();
    let missing = store.remote_deletion_drafts(&list).unwrap()[0]
        .observation
        .clone()
        .unwrap();
    assert!(
        store
            .retry_unchanged_deletion(&account, &operation, &missing.id)
            .is_err()
    );
    store
        .record_deletion_observation(&account, &operation, false)
        .unwrap();
    let unchanged = store.remote_deletion_drafts(&list).unwrap()[0]
        .observation
        .clone()
        .unwrap();
    assert!(
        store
            .retry_unchanged_deletion("other", &operation, &unchanged.id)
            .is_err()
    );
    store
        .retry_unchanged_deletion(&account, &operation, &unchanged.id)
        .unwrap();
    let next = store.remote_deletion_drafts(&list).unwrap().remove(0);
    assert_ne!(next.id, operation);
    assert_eq!(next.base, item);
    assert_eq!(next.state, "pending");
    assert_eq!(
        store.upload_attempt(&account, &operation).unwrap().state,
        "unknown"
    );
    assert_eq!(store.pending_count().unwrap(), 1);
    assert!(
        store
            .retry_unchanged_deletion(&account, &operation, &unchanged.id)
            .is_err()
    );
}

#[test]
fn missing_delete_observation_requires_explicit_current_choice() {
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
    let item = RemoteResource {
        url: "https://example.test/tasks/a.ics".into(),
        etag: "\"v1\"".into(),
        icalendar: b"original".to_vec(),
    };
    store
        .record_remote_inventory(&account, &list, std::slice::from_ref(&item))
        .unwrap();
    let operation = store
        .queue_remote_deletion(&account, &list, &item.url, &item.etag)
        .unwrap();
    store.prepare_remote_deletion(&account, &operation).unwrap();
    store.begin_upload(&account, &operation).unwrap();
    store.mark_upload_unknown(&account, &operation).unwrap();
    store
        .record_deletion_observation(&account, &operation, true)
        .unwrap();
    let old = store.remote_deletion_drafts(&list).unwrap()[0]
        .observation
        .clone()
        .unwrap();
    store
        .clear_deletion_observation(&account, &operation)
        .unwrap();
    assert!(
        store
            .accept_missing_deletion(&account, &operation, &old.id)
            .is_err()
    );
    store
        .record_deletion_observation(&account, &operation, false)
        .unwrap();
    let unchanged = store.remote_deletion_drafts(&list).unwrap()[0]
        .observation
        .clone()
        .unwrap();
    assert!(
        store
            .accept_missing_deletion(&account, &operation, &unchanged.id)
            .is_err()
    );
    store
        .record_deletion_observation(&account, &operation, true)
        .unwrap();
    let current = store.remote_deletion_drafts(&list).unwrap()[0]
        .observation
        .clone()
        .unwrap();
    assert!(
        store
            .accept_missing_deletion("other", &operation, &current.id)
            .is_err()
    );
    store
        .accept_missing_deletion(&account, &operation, &current.id)
        .unwrap();
    assert_eq!(store.pending_count().unwrap(), 0);
    assert!(store.remote_deletion_drafts(&list).unwrap().is_empty());
    assert_eq!(store.remote_resource_versions(&list).unwrap(), vec![item]);
    assert_eq!(
        store.upload_attempt(&account, &operation).unwrap().state,
        "unknown"
    );
    assert_eq!(store.recover_interrupted_uploads().unwrap(), 0);
    assert_eq!(store.pending_count().unwrap(), 0);
}

#[test]
fn remote_delete_attempt_requires_confirmation_and_preserves_versions() {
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
    let item = RemoteResource {
        url: "https://example.test/tasks/a.ics".into(),
        etag: "\"v1\"".into(),
        icalendar: b"original bytes".to_vec(),
    };
    store
        .record_remote_inventory(&account, &list, std::slice::from_ref(&item))
        .unwrap();
    let operation = store
        .queue_remote_deletion(&account, &list, &item.url, &item.etag)
        .unwrap();
    store.prepare_remote_deletion(&account, &operation).unwrap();
    store.begin_upload(&account, &operation).unwrap();
    assert!(store.cancel_remote_deletion(&account, &operation).is_err());
    assert_eq!(store.recover_interrupted_uploads().unwrap(), 1);
    assert!(
        store
            .acknowledge_remote_deletion(&account, &operation)
            .is_err()
    );
    assert_eq!(
        store.remote_deletion_drafts(&list).unwrap()[0].state,
        "unknown"
    );
    assert_eq!(
        store.observed_remote_resources(&list).unwrap(),
        vec![item.clone()]
    );
    let remote = RemoteResource {
        etag: "\"v2\"".into(),
        icalendar: b"changed remotely".to_vec(),
        ..item
    };
    store
        .record_deletion_conflict(&account, &operation, &remote)
        .unwrap();
    assert_eq!(
        store.deletion_conflicts_for_list(&list).unwrap()[0].remote_body,
        b"changed remotely"
    );
    store
        .resolve_deletion_conflict(
            &account,
            &operation,
            &remote.etag,
            tasks_core::SummaryResolution::UseServer,
        )
        .unwrap();
    assert!(store.remote_deletion_drafts(&list).unwrap().is_empty());
    assert_eq!(store.pending_count().unwrap(), 0);
    assert_eq!(store.remote_resource_versions(&list).unwrap().len(), 2);
    assert_eq!(store.recover_interrupted_uploads().unwrap(), 0);
    assert_eq!(store.pending_count().unwrap(), 0);
}

#[test]
fn remote_deletion_requires_unbind_and_preserves_pending_edits() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, list);
    let resource = RemoteResource {
        url: "https://example.test/tasks/a.ics".into(),
        etag: "\"v1\"".into(),
        icalendar: b"original bytes".to_vec(),
    };
    {
        let mut store = Store::open(&path).unwrap();
        account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        list = store
            .register_discovered_lists_with_delete(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(true),
                    Some(false),
                )],
            )
            .unwrap()
            .remove(0);
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&resource))
            .unwrap();
        assert!(matches!(
            store.queue_remote_deletion(&account, &list, &resource.url, &resource.etag),
            Err(Error::RemotePermissionsUnknown)
        ));
        store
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
            .unwrap();
        assert_eq!(store.lists(&account).unwrap()[0].can_delete, Some(true));
        assert!(
            store
                .queue_remote_deletion(&account, &list, &resource.url, "W/\"weak\"")
                .is_err()
        );
        assert!(
            store
                .queue_remote_deletion(&account, &list, &resource.url, "\"stale\"")
                .is_err()
        );
        store
            .save_remote_summary(
                &account,
                &list,
                &resource.url,
                &resource.etag,
                None,
                "local edit",
            )
            .unwrap();
        assert!(
            store
                .queue_remote_deletion(&account, &list, &resource.url, &resource.etag)
                .is_err()
        );
        assert_eq!(store.pending_count().unwrap(), 1);
    }
    {
        let store = Store::open(&path).unwrap();
        assert_eq!(
            store.remote_summary_drafts(&list).unwrap()[0].summary,
            "local edit"
        );
        assert!(store.remote_deletion_drafts(&list).unwrap().is_empty());
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn queued_remote_deletion_blocks_new_edits_and_survives_restart() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, list);
    let item = RemoteResource {
        url: "https://example.test/tasks/a.ics".into(),
        etag: "\"v1\"".into(),
        icalendar: b"original bytes".to_vec(),
    };
    {
        let mut store = Store::open(&path).unwrap();
        account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        list = store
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
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&item))
            .unwrap();
        store
            .queue_remote_deletion(&account, &list, &item.url, &item.etag)
            .unwrap();
        assert!(
            store
                .save_remote_summary(&account, &list, &item.url, &item.etag, None, "new title")
                .is_err()
        );
        assert!(
            store
                .save_remote_completion(&account, &list, &item.url, &item.etag, None, None)
                .is_err()
        );
        assert!(
            store
                .queue_remote_deletion(&account, &list, &item.url, &item.etag)
                .is_err()
        );
    }
    {
        let mut store = Store::open(&path).unwrap();
        let draft = store.remote_deletion_drafts(&list).unwrap().remove(0);
        assert_eq!(draft.base, item);
        assert_eq!(store.pending_count().unwrap(), 1);
        assert_eq!(
            store.pending_mutations(&account).unwrap()[0].kind,
            "delete_remote_resource"
        );
        assert!(
            store
                .cancel_remote_deletion("other-account", &draft.id)
                .is_err()
        );
        store.cancel_remote_deletion(&account, &draft.id).unwrap();
        assert!(store.remote_deletion_drafts(&list).unwrap().is_empty());
        assert_eq!(store.pending_count().unwrap(), 0);
        assert_eq!(store.observed_remote_resources(&list).unwrap()[0], item);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn creation_conflict_copy_preserves_history_and_never_discards_later_edits() {
    for later_edit in [false, true] {
        let mut store = Store::in_memory().unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let other = store
            .create_account("https://example.test/", "bob")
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
        let task = store.create_task(&list, "Local task").unwrap();
        let original = store.pending_mutations(&account).unwrap()[0].clone();
        store
            .prepare_task_creation(
                &account,
                &original.id,
                "https://example.test/tasks/original.ics",
                b"local bytes",
            )
            .unwrap();
        store.begin_upload(&account, &original.id).unwrap();
        store.mark_upload_unknown(&account, &original.id).unwrap();
        let remote = RemoteResource {
            url: "https://example.test/tasks/original.ics".into(),
            etag: "\"server\"".into(),
            icalendar: b"remote bytes".to_vec(),
        };
        store
            .record_creation_conflict(&account, &original.id, &remote)
            .unwrap();
        assert!(
            store
                .retry_creation_conflict_as_copy(&other, &original.id, &remote.etag)
                .is_err()
        );
        assert!(
            store
                .retry_creation_conflict_as_copy(&account, &original.id, "\"stale\"")
                .is_err()
        );
        if later_edit {
            store.set_task(&task, "Later edit", false).unwrap();
        }
        let result = store.retry_creation_conflict_as_copy(&account, &original.id, &remote.etag);
        if later_edit {
            assert!(result.is_err());
            assert_eq!(store.pending_count().unwrap(), 2);
            assert_eq!(store.tasks(&list).unwrap()[0].title, "Later edit");
            assert_eq!(store.conflicts(&account).unwrap().len(), 1);
        } else {
            result.unwrap();
            let pending = store.pending_mutations(&account).unwrap();
            assert_eq!(pending.len(), 1);
            assert_ne!(pending[0].id, original.id);
            assert_eq!(pending[0].entity_id, task);
            assert_ne!(pending[0].payload, original.payload);
            assert_eq!(
                store.upload_attempt(&account, &original.id).unwrap().body,
                b"local bytes"
            );
            assert!(store.conflicts(&account).unwrap().is_empty());
            assert_eq!(store.remote_resource_versions(&list).unwrap()[0], remote);
            assert!(
                store
                    .retry_creation_conflict_as_copy(&account, &original.id, &remote.etag)
                    .is_err()
            );
        }
    }
}

#[test]
fn summary_conflict_retains_original_draft_and_both_versions() {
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
    let original = RemoteResource {
        url: "https://example.test/tasks/a.ics".into(),
        etag: "\"old\"".into(),
        icalendar: b"base".to_vec(),
    };
    store
        .record_remote_inventory(&account, &list, std::slice::from_ref(&original))
        .unwrap();
    store
        .save_remote_summary(
            &account,
            &list,
            &original.url,
            &original.etag,
            None,
            "local",
        )
        .unwrap();
    let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
    let remote = RemoteResource {
        etag: "\"new\"".into(),
        icalendar: b"remote".to_vec(),
        ..original.clone()
    };
    assert!(
        store
            .record_summary_conflict(&account, &operation, 2, b"local bytes", &remote)
            .is_err()
    );
    store
        .record_summary_conflict(&account, &operation, 1, b"local bytes", &remote)
        .unwrap();
    let draft = store.remote_summary_drafts(&list).unwrap().remove(0);
    assert_eq!(draft.base, original);
    assert_eq!(draft.summary, "local");
    let conflict = store.conflicts(&account).unwrap().remove(0);
    assert_eq!(conflict.local_body, b"local bytes");
    assert_eq!(conflict.remote_body, b"remote");
    assert_eq!(
        store.pending_mutations(&account).unwrap()[0].state,
        "conflict"
    );
}

#[test]
fn summary_update_attempt_survives_restart_and_requires_exact_readback() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, list, operation);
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
        let old = RemoteResource {
            url: "https://example.test/tasks/a.ics".into(),
            etag: "\"old\"".into(),
            icalendar: b"old".to_vec(),
        };
        store
            .record_remote_inventory(&account, &list, &[old])
            .unwrap();
        store
            .save_remote_summary(
                &account,
                &list,
                "https://example.test/tasks/a.ics",
                "\"old\"",
                None,
                "new",
            )
            .unwrap();
        operation = store.pending_mutations(&account).unwrap()[0].id.clone();
        assert!(
            store
                .prepare_summary_update(&account, &operation, 1, "W/\"weak\"", b"new bytes")
                .is_err()
        );
        store
            .prepare_summary_update(&account, &operation, 1, "\"old\"", b"new bytes")
            .unwrap();
        assert!(
            store
                .prepare_summary_update(&account, &operation, 1, "\"old\"", b"different")
                .is_err()
        );
        assert!(matches!(
            store.save_remote_summary(
                &account,
                &list,
                "https://example.test/tasks/a.ics",
                "\"old\"",
                Some(1),
                "later"
            ),
            Err(Error::StaleTask)
        ));
        store.begin_upload(&account, &operation).unwrap();
    }
    {
        let mut store = Store::open(&path).unwrap();
        assert_eq!(store.recover_interrupted_uploads().unwrap(), 1);
        let attempt = store.upload_attempt(&account, &operation).unwrap();
        assert_eq!(attempt.state, "unknown");
        assert_eq!(attempt.if_match.as_deref(), Some("\"old\""));
        assert!(
            store
                .acknowledge_summary_update(&account, &operation, "\"new\"", Some(b"different"))
                .is_err()
        );
        assert_eq!(store.remote_summary_drafts(&list).unwrap().len(), 1);
        store
            .acknowledge_summary_update(&account, &operation, "\"new\"", Some(b"new bytes"))
            .unwrap();
        assert!(store.remote_summary_drafts(&list).unwrap().is_empty());
        assert_eq!(store.pending_count().unwrap(), 0);
        assert_eq!(
            store.observed_remote_resources(&list).unwrap()[0].icalendar,
            b"new bytes"
        );
        assert_eq!(store.remote_resource_versions(&list).unwrap().len(), 2);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn remote_summary_draft_is_durable_guarded_and_keeps_original_base() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, list);
    let original = RemoteResource {
        url: "https://example.test/tasks/a.ics".into(),
        etag: "v1".into(),
        icalendar: b"original bytes".to_vec(),
    };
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
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&original))
            .unwrap();
        assert_eq!(
            store
                .save_remote_summary(&account, &list, &original.url, "v1", None, "First")
                .unwrap(),
            1
        );
        assert!(matches!(
            store.save_remote_summary(&account, &list, &original.url, "v1", None, "Stale"),
            Err(Error::StaleTask)
        ));
        assert_eq!(
            store
                .save_remote_summary(&account, &list, &original.url, "v1", Some(1), "Second")
                .unwrap(),
            2
        );
        assert_eq!(store.pending_count().unwrap(), 1);
    }
    {
        let mut store = Store::open(&path).unwrap();
        let draft = store.remote_summary_drafts(&list).unwrap().remove(0);
        assert_eq!(draft.base, original);
        assert_eq!((draft.summary.as_str(), draft.revision), ("Second", 2));
        let next = RemoteResource {
            etag: "v2".into(),
            icalendar: b"changed remotely".to_vec(),
            ..original.clone()
        };
        store
            .record_remote_inventory(&account, &list, &[next])
            .unwrap();
        assert!(matches!(
            store.save_remote_summary(&account, &list, &original.url, "v1", Some(2), "Stale"),
            Err(Error::StaleTask)
        ));
        assert_eq!(
            store
                .save_remote_summary(&account, &list, &original.url, "v2", Some(2), "Third")
                .unwrap(),
            3
        );
        assert_eq!(
            store.remote_summary_drafts(&list).unwrap()[0].base,
            original
        );
        store
            .register_discovered_lists(
                &account,
                &[(
                    "https://example.test/tasks/",
                    "Tasks",
                    Some(true),
                    Some(false),
                )],
            )
            .unwrap();
        assert!(matches!(
            store.save_remote_summary(&account, &list, &original.url, "v2", Some(3), "Denied"),
            Err(Error::RemotePermissionsUnknown)
        ));
        assert_eq!(store.pending_count().unwrap(), 1);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn remote_creation_requires_latest_discovered_permission() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let url = "https://example.test/tasks/";
    let list = store.register_remote_list(&account, url, "Tasks").unwrap();
    assert!(!store.has_actionable_creations(&account, &list).unwrap());
    assert!(matches!(
        store.create_local_task(&list, "blocked"),
        Err(Error::RemotePermissionsUnknown)
    ));
    store
        .register_discovered_lists(&account, &[(url, "Tasks", Some(true), Some(true))])
        .unwrap();
    assert_eq!(store.lists(&account).unwrap()[0].can_create, Some(true));
    store
        .create_local_task(&list, "Queued while offline")
        .unwrap();
    assert!(store.has_actionable_creations(&account, &list).unwrap());
    assert_eq!(store.unuploaded_tasks_page(&list, 30, 0).unwrap().len(), 1);
    assert_eq!(store.pending_count().unwrap(), 1);
    store
        .register_discovered_lists(&account, &[(url, "Tasks", None, None)])
        .unwrap();
    assert!(matches!(
        store.create_local_task(&list, "blocked again"),
        Err(Error::RemotePermissionsUnknown)
    ));
    assert_eq!(store.pending_count().unwrap(), 1);
    store
        .register_discovered_lists(&account, &[(url, "Tasks", Some(false), Some(false))])
        .unwrap();
    assert!(matches!(
        store.create_local_task(&list, "denied"),
        Err(Error::RemotePermissionsUnknown)
    ));
    assert_eq!(store.pending_count().unwrap(), 1);
}

#[test]
fn observed_inventory_is_atomic_and_keeps_old_versions() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store
        .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
        .unwrap();
    let a = RemoteResource {
        url: "https://example.test/tasks/a.ics".into(),
        etag: "v1".into(),
        icalendar: b"one".to_vec(),
    };
    let b = RemoteResource {
        url: "https://example.test/tasks/b.ics".into(),
        etag: "v1".into(),
        icalendar: b"two".to_vec(),
    };
    store
        .record_remote_inventory(&account, &list, &[a.clone(), b.clone()])
        .unwrap();
    let mut inconsistent = b.clone();
    inconsistent.icalendar = b"different bytes".to_vec();
    assert!(
        store
            .record_remote_inventory(&account, &list, &[a.clone(), inconsistent])
            .is_err()
    );
    assert_eq!(
        store.observed_remote_resources(&list).unwrap(),
        vec![a.clone(), b.clone()]
    );
    store
        .record_remote_inventory(&account, &list, std::slice::from_ref(&a))
        .unwrap();
    assert_eq!(store.observed_remote_resources(&list).unwrap(), vec![a]);
    assert_eq!(store.remote_resource_versions(&list).unwrap().len(), 2);
    store.record_remote_inventory(&account, &list, &[]).unwrap();
    assert!(store.observed_remote_resources(&list).unwrap().is_empty());
    assert_eq!(store.remote_resource_versions(&list).unwrap().len(), 2);
}

#[test]
fn discovery_batch_is_atomic_and_keeps_existing_lists() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let existing = store
        .register_remote_list(&account, "https://example.test/a/", "Original")
        .unwrap();
    let bad = [("https://example.test/b/", "New"), ("", "Invalid")];
    assert!(store.register_remote_lists(&account, &bad).is_err());
    assert_eq!(store.lists(&account).unwrap().len(), 1);
    let batch = [
        ("https://example.test/a/", "Renamed"),
        ("https://example.test/b/", "New"),
    ];
    let ids = store.register_remote_lists(&account, &batch).unwrap();
    assert_eq!(ids[0], existing);
    assert_eq!(store.register_remote_lists(&account, &batch).unwrap(), ids);
    let lists = store.lists(&account).unwrap();
    assert_eq!(lists.len(), 2);
    assert_eq!(lists[0].title, "Original");
    assert_eq!(store.pending_count().unwrap(), 0);
}

#[test]
fn offline_edits_and_queue_survive_reopen() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let list;
    {
        let mut store = Store::open(&path).unwrap();
        let account = store
            .create_account("https://example.test/nextcloud", "alice")
            .unwrap();
        list = store.create_list(&account, "کارها").unwrap();
        let task = store.create_task(&list, "سلام دنیا").unwrap();
        store.set_task(&task, "ویرایش", true).unwrap();
        assert_eq!(store.pending_count().unwrap(), 3);
    }
    {
        let mut store = Store::open(&path).unwrap();
        let tasks = store.tasks(&list).unwrap();
        assert_eq!(tasks[0].title, "ویرایش");
        assert!(tasks[0].completed);
        assert_eq!(store.pending_count().unwrap(), 3);
        store.delete_task(&tasks[0].id).unwrap();
        assert!(store.tasks(&list).unwrap().is_empty());
        assert_eq!(store.pending_count().unwrap(), 4);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn invalid_mutations_do_not_enter_queue() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test", "alice")
        .unwrap();
    let list = store.create_list(&account, "List").unwrap();
    assert!(matches!(
        store.create_task(&list, "  "),
        Err(Error::EmptyTitle)
    ));
    assert!(matches!(
        store.create_task("missing", "Task"),
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store.set_task("missing", "Task", false),
        Err(Error::NotFound)
    ));
    assert_eq!(store.pending_count().unwrap(), 1);
}

#[test]
fn accounts_keep_credential_identity_across_reopen() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    {
        let mut store = Store::open(&path).unwrap();
        store
            .insert_account("credential-key", "https://example.test/cloud/", "alice")
            .unwrap();
    }
    {
        let store = Store::open(&path).unwrap();
        let accounts = store.accounts().unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].id, "credential-key");
        assert_eq!(accounts[0].server_url, "https://example.test/cloud/");
        assert_eq!(accounts[0].username, "alice");
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn mutations_preserve_each_edit_and_dependencies() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store.create_list(&account, "List").unwrap();
    let task = store.create_task(&list, "First").unwrap();
    store.set_task(&task, "Second", true).unwrap();
    store.set_task(&task, "Third", false).unwrap();
    store.delete_task(&task).unwrap();
    let items = store.pending_mutations(&account).unwrap();
    assert_eq!(items.len(), 5);
    assert_eq!(items[1].depends_on_entity.as_deref(), Some(list.as_str()));
    assert!(items.iter().all(|item| item.state == "pending"));
    assert!(items[1].payload.as_deref().unwrap().contains("First"));
    assert!(items[2].payload.as_deref().unwrap().contains("Second"));
    assert!(
        items[2]
            .payload
            .as_deref()
            .unwrap()
            .contains("\"completed\":true")
    );
    assert!(items[3].payload.as_deref().unwrap().contains("Third"));
    assert_eq!(items[4].kind, "delete_task");
}

#[test]
fn old_queue_entries_are_preserved_but_blocked() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(include_str!("../src/schema.sql")).unwrap();
        db.execute_batch("INSERT INTO accounts VALUES('a','https://example.test','alice'); INSERT INTO mutation_queue(id,account_id,entity_id,kind) VALUES('m','a','t','update_task'); PRAGMA user_version=1;").unwrap();
    }
    {
        let store = Store::open(&path).unwrap();
        let items = store.pending_mutations("a").unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].state, "legacy_blocked");
        assert_eq!(items[0].payload, None);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn remote_versions_are_immutable_atomic_and_do_not_touch_pending_edits() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let other = store
        .create_account("https://example.test/", "bob")
        .unwrap();
    let list = store
        .register_remote_list(&account, "https://example.test/list/", "Tasks")
        .unwrap();
    assert_eq!(
        list,
        store
            .register_remote_list(&account, "https://example.test/list/", "New name")
            .unwrap()
    );
    let task = store.create_task(&list, "Local edit").unwrap();
    let first = RemoteResource {
        url: "https://example.test/list/a.ics".into(),
        etag: "v1".into(),
        icalendar: b"first".to_vec(),
    };
    store
        .record_remote_resources(&account, &list, std::slice::from_ref(&first))
        .unwrap();
    store
        .record_remote_resources(&account, &list, std::slice::from_ref(&first))
        .unwrap();
    let next = RemoteResource {
        url: first.url.clone(),
        etag: "v2".into(),
        icalendar: b"second".to_vec(),
    };
    let corrupt = RemoteResource {
        icalendar: b"different".to_vec(),
        ..first.clone()
    };
    assert!(matches!(
        store.record_remote_resources(&account, &list, &[next.clone(), corrupt]),
        Err(Error::InconsistentRemoteResource)
    ));
    assert_eq!(store.remote_resource_versions(&list).unwrap(), vec![first]);
    assert!(matches!(
        store.record_remote_resources(&other, &list, &[next]),
        Err(Error::NotFound)
    ));
    assert_eq!(store.tasks(&list).unwrap()[0].id, task);
    assert_eq!(store.pending_count().unwrap(), 1);
}

#[test]
fn current_remote_version_tracks_reobserved_older_etag() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store
        .register_remote_list(&account, "https://example.test/list/", "Tasks")
        .unwrap();
    let first = RemoteResource {
        url: "https://example.test/list/a.ics".into(),
        etag: "v1".into(),
        icalendar: b"first".to_vec(),
    };
    let second = RemoteResource {
        etag: "v2".into(),
        icalendar: b"second".to_vec(),
        ..first.clone()
    };
    store
        .record_remote_resources(&account, &list, std::slice::from_ref(&first))
        .unwrap();
    store
        .record_remote_resources(&account, &list, &[second])
        .unwrap();
    store
        .record_remote_resources(&account, &list, std::slice::from_ref(&first))
        .unwrap();
    assert_eq!(store.current_remote_resources(&list).unwrap(), vec![first]);
    assert_eq!(store.remote_resource_versions(&list).unwrap().len(), 2);
}

#[test]
fn upload_attempt_survives_restart_and_inflight_is_never_retried_automatically() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, operation);
    {
        let mut store = Store::open(&path).unwrap();
        account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let other = store
            .create_account("https://example.test/", "bob")
            .unwrap();
        let offline = store.create_list(&account, "Offline").unwrap();
        store.create_task(&offline, "Waiting").unwrap();
        let offline_op = store
            .pending_mutations(&account)
            .unwrap()
            .last()
            .unwrap()
            .id
            .clone();
        assert!(matches!(
            store.prepare_task_creation(&account, &offline_op, "https://example.test/x.ics", b"x"),
            Err(Error::InvalidUploadState)
        ));
        let list = store
            .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
            .unwrap();
        store.create_task(&list, "Local").unwrap();
        operation = store
            .pending_mutations(&account)
            .unwrap()
            .last()
            .unwrap()
            .id
            .clone();
        let url = "https://example.test/tasks/stable.ics";
        assert!(matches!(
            store.prepare_task_creation(&other, &operation, url, b"payload"),
            Err(Error::InvalidUploadState)
        ));
        store
            .prepare_task_creation(&account, &operation, url, b"payload")
            .unwrap();
        store
            .prepare_task_creation(&account, &operation, url, b"payload")
            .unwrap();
        assert!(matches!(
            store.prepare_task_creation(&account, &operation, url, b"changed"),
            Err(Error::InvalidUploadState)
        ));
        store.begin_upload(&account, &operation).unwrap();
        assert!(matches!(
            store.begin_upload(&account, &operation),
            Err(Error::InvalidUploadState)
        ));
    }
    {
        let mut store = Store::open(&path).unwrap();
        assert_eq!(
            store.upload_attempt(&account, &operation).unwrap().state,
            "in_flight"
        );
        assert_eq!(store.recover_interrupted_uploads().unwrap(), 1);
        let attempt = store.upload_attempt(&account, &operation).unwrap();
        assert_eq!(attempt.state, "unknown");
        assert_eq!(attempt.body, b"payload");
        assert!(matches!(
            store.begin_upload(&account, &operation),
            Err(Error::InvalidUploadState)
        ));
        assert!(
            store
                .pending_mutations(&account)
                .unwrap()
                .iter()
                .any(|m| m.id == operation && m.state == "unknown")
        );
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn creation_conflict_is_durable_and_account_scoped() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, other, operation);
    {
        let mut store = Store::open(&path).unwrap();
        account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        other = store
            .create_account("https://example.test/", "bob")
            .unwrap();
        let list = store
            .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
            .unwrap();
        store.create_task(&list, "Local").unwrap();
        operation = store.pending_mutations(&account).unwrap()[0].id.clone();
        let url = "https://example.test/tasks/task.ics";
        store
            .prepare_task_creation(&account, &operation, url, b"local bytes")
            .unwrap();
        store.begin_upload(&account, &operation).unwrap();
        store.mark_upload_unknown(&account, &operation).unwrap();
        let remote = RemoteResource {
            url: url.into(),
            etag: "\"v1\"".into(),
            icalendar: b"remote bytes".to_vec(),
        };
        assert!(matches!(
            store.record_creation_conflict(&other, &operation, &remote),
            Err(Error::InvalidUploadState)
        ));
        store
            .record_creation_conflict(&account, &operation, &remote)
            .unwrap();
    }
    {
        let mut store = Store::open(&path).unwrap();
        assert_eq!(store.recover_interrupted_uploads().unwrap(), 0);
        let conflicts = store.conflicts(&account).unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].operation_id, operation);
        assert_eq!(conflicts[0].local_body, b"local bytes");
        assert_eq!(conflicts[0].remote_body, b"remote bytes");
        assert!(store.conflicts(&other).unwrap().is_empty());
        assert_eq!(
            store.pending_mutations(&account).unwrap()[0].state,
            "conflict"
        );
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn list_browsing_is_account_scoped_and_pages_exclude_deleted_tasks() {
    let mut store = Store::in_memory().unwrap();
    let alice = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let bob = store
        .create_account("https://example.test/", "bob")
        .unwrap();
    let list = store.create_list(&alice, "Alice list").unwrap();
    store.create_list(&bob, "Bob list").unwrap();
    assert_eq!(store.lists(&alice).unwrap().len(), 1);
    assert_eq!(store.lists(&alice).unwrap()[0].title, "Alice list");
    let first = store.create_task(&list, "First").unwrap();
    store.create_task(&list, "Second").unwrap();
    store.create_task(&list, "Third").unwrap();
    store.delete_task(&first).unwrap();
    assert_eq!(store.tasks_page(&list, 1, 0).unwrap()[0].title, "Second");
    assert_eq!(store.tasks_page(&list, 1, 1).unwrap()[0].title, "Third");
    assert!(matches!(
        store.tasks_page(&list, 101, 0),
        Err(Error::InvalidPage)
    ));
    assert!(matches!(
        store.tasks_page(&list, 1, u64::MAX),
        Err(Error::InvalidPage)
    ));
}

#[test]
fn local_completion_is_durable_and_rejects_stale_or_remote_edits() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (list, task, remote_task);
    {
        let mut store = Store::open(&path).unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        list = store.create_list(&account, "Offline").unwrap();
        task = store.create_task(&list, "Task").unwrap();
        let remote = store
            .register_remote_list(&account, "https://example.test/tasks/", "Remote")
            .unwrap();
        assert!(matches!(
            store.create_local_task(&remote, "blocked"),
            Err(Error::RemotePermissionsUnknown)
        ));
        remote_task = store.create_task(&remote, "Read only").unwrap();
        let before = store.pending_count().unwrap();
        assert!(matches!(
            store.set_local_task_completion(&remote_task, false, true),
            Err(Error::RemotePermissionsUnknown)
        ));
        assert_eq!(store.pending_count().unwrap(), before);
        store.set_local_task_completion(&task, false, true).unwrap();
        assert!(matches!(
            store.set_local_task_completion(&task, false, true),
            Err(Error::StaleTask)
        ));
        assert_eq!(store.pending_count().unwrap(), before + 1);
    }
    {
        let mut store = Store::open(&path).unwrap();
        assert!(store.tasks(&list).unwrap()[0].completed);
        store.set_local_task_completion(&task, true, false).unwrap();
    }
    {
        let store = Store::open(&path).unwrap();
        assert!(!store.tasks(&list).unwrap()[0].completed);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn local_title_edits_survive_reopen_and_reject_stale_or_remote_tasks() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (list, task);
    {
        let mut store = Store::open(&path).unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        list = store.create_list(&account, "Offline").unwrap();
        task = store.create_task(&list, "Original").unwrap();
        let remote = store
            .register_remote_list(&account, "https://example.test/tasks/", "Remote")
            .unwrap();
        let remote_task = store.create_task(&remote, "Remote").unwrap();
        let before = store.pending_count().unwrap();
        assert!(matches!(
            store.set_local_task_title(&remote_task, "Remote", "Changed"),
            Err(Error::RemotePermissionsUnknown)
        ));
        store
            .set_local_task_title(&task, "Original", "Changed")
            .unwrap();
        assert!(matches!(
            store.set_local_task_title(&task, "Original", "Lost edit"),
            Err(Error::StaleTask)
        ));
        assert!(store.set_local_task_title(&task, "Changed", "").is_err());
        assert_eq!(store.pending_count().unwrap(), before + 1);
    }
    {
        let mut store = Store::open(&path).unwrap();
        assert_eq!(store.tasks(&list).unwrap()[0].title, "Changed");
        let before = store.pending_count().unwrap();
        store
            .set_local_task_title(&task, "Changed", "Changed")
            .unwrap();
        assert_eq!(store.pending_count().unwrap(), before);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn local_priority_is_durable_and_stale_changes_are_rejected() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (list, task);
    {
        let mut store = Store::open(&path).unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        list = store.create_list(&account, "Offline").unwrap();
        task = store.create_task(&list, "Task").unwrap();
        store.set_local_task_priority(&task, 0, 3).unwrap();
        assert!(matches!(
            store.set_local_task_priority(&task, 0, 4),
            Err(Error::StaleTask)
        ));
        assert!(store.set_local_task_priority(&task, 3, 10).is_err());
        store
            .set_local_task_title(&task, "Task", "Renamed")
            .unwrap();
    }
    {
        let store = Store::open(&path).unwrap();
        let saved = store.tasks(&list).unwrap().remove(0);
        assert_eq!(saved.priority, 3);
        assert_eq!(saved.title, "Renamed");
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn local_deletion_is_durable_and_rejects_stale_or_remote_tasks() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (list, account);
    {
        let mut store = Store::open(&path).unwrap();
        account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        list = store.create_list(&account, "Offline").unwrap();
        let id = store.create_task(&list, "Task").unwrap();
        let stale = store.tasks(&list).unwrap().remove(0);
        store.set_local_task_title(&id, "Task", "Updated").unwrap();
        assert!(matches!(
            store.delete_local_task(&stale),
            Err(Error::StaleTask)
        ));
        let remote = store
            .register_remote_list(&account, "https://example.test/tasks/", "Remote")
            .unwrap();
        store.create_task(&remote, "Remote").unwrap();
        let remote_task = store.tasks(&remote).unwrap().remove(0);
        assert!(matches!(
            store.delete_local_task(&remote_task),
            Err(Error::RemotePermissionsUnknown)
        ));
        let current = store.tasks(&list).unwrap().remove(0);
        store.delete_local_task(&current).unwrap();
        assert!(store.tasks(&list).unwrap().is_empty());
    }
    {
        let store = Store::open(&path).unwrap();
        assert!(store.tasks(&list).unwrap().is_empty());
        assert!(
            store
                .pending_mutations(&account)
                .unwrap()
                .iter()
                .any(|item| item.kind == "delete_task")
        );
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn list_creation_attempt_survives_restart_and_unknown_is_not_acknowledged() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, list, operation);
    let url = "https://example.test/calendars/alice/list-id/";
    {
        let mut store = Store::open(&path).unwrap();
        account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        let other = store
            .create_account("https://example.test/", "bob")
            .unwrap();
        list = store.create_list(&account, "Offline").unwrap();
        store.create_task(&list, "Local task").unwrap();
        operation = store.pending_mutations(&account).unwrap()[0].id.clone();
        assert!(
            store
                .prepare_list_creation(&other, &operation, url, b"request")
                .is_err()
        );
        store
            .prepare_list_creation(&account, &operation, url, b"request")
            .unwrap();
        assert!(
            store
                .prepare_list_creation(&account, &operation, url, b"different")
                .is_err()
        );
        store.begin_upload(&account, &operation).unwrap();
    }
    {
        let mut store = Store::open(&path).unwrap();
        assert_eq!(store.recover_interrupted_uploads().unwrap(), 1);
        assert!(
            store
                .acknowledge_list_creation(&account, &operation)
                .is_err()
        );
        assert!(store.begin_upload(&account, &operation).is_err());
        assert_eq!(
            store.upload_attempt(&account, &operation).unwrap().state,
            "unknown"
        );
        assert!(store.lists(&account).unwrap()[0].local_only);
        assert_eq!(store.tasks(&list).unwrap()[0].title, "Local task");
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn confirmed_list_creation_preserves_local_tasks_and_requires_permission_refresh() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store.create_list(&account, "Offline").unwrap();
    store.create_task(&list, "Task").unwrap();
    let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
    let url = "https://example.test/calendars/alice/list-id/";
    store
        .prepare_list_creation(&account, &operation, url, b"request")
        .unwrap();
    assert!(
        store
            .acknowledge_list_creation(&account, &operation)
            .is_err()
    );
    store.begin_upload(&account, &operation).unwrap();
    store
        .acknowledge_list_creation(&account, &operation)
        .unwrap();
    let saved = store.lists(&account).unwrap().remove(0);
    assert!(!saved.local_only);
    assert_eq!(saved.can_create, None);
    assert_eq!(store.tasks(&list).unwrap()[0].title, "Task");
    assert_eq!(store.pending_count().unwrap(), 1);
}

#[test]
fn server_reminder_clear_request_survives_restart_and_unknown_needs_review() {
    let path = std::env::temp_dir().join(format!("server-reminder-{}.db", uuid::Uuid::new_v4()));
    let (account, list, operation);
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
        let resource = tasks_core::RemoteResource {
            url: "https://example.test/tasks/a.ics".into(),
            etag: "\"v1\"".into(),
            icalendar: b"resource".to_vec(),
        };
        store
            .record_remote_inventory(&account, &list, &[resource])
            .unwrap();
        operation = store
            .queue_server_reminder(tasks_core::ServerReminderInput {
                account_id: &account,
                list_id: &list,
                remote_url: "https://example.test/tasks/a.ics",
                expected_etag: "\"v1\"",
                uid: "one",
                fire_at: None,
            })
            .unwrap();
        store
            .prepare_server_reminder(&account, &operation, b"replacement")
            .unwrap();
        store.begin_upload(&account, &operation).unwrap();
    }
    {
        let mut store = Store::open(&path).unwrap();
        assert_eq!(store.recover_interrupted_uploads().unwrap(), 1);
        let draft = store.server_reminder_drafts(&list).unwrap().remove(0);
        assert_eq!(draft.fire_at, None);
        assert_eq!(draft.state, "unknown");
        assert!(
            store
                .finish_server_reminder(
                    &account,
                    &operation,
                    "prepared",
                    "\"v2\"",
                    Some(b"replacement")
                )
                .is_err()
        );
        assert!(
            store
                .finish_server_reminder(
                    &account,
                    &operation,
                    "unknown",
                    "W/\"v2\"",
                    Some(b"replacement")
                )
                .is_err()
        );
        assert!(
            store
                .finish_server_reminder(&account, &operation, "unknown", "\"v2\"", Some(b"wrong"))
                .is_err()
        );
        assert!(store.cancel_server_reminder(&account, &operation).is_err());
        store
            .review_server_reminder(
                &account,
                &operation,
                "unknown",
                Some("\"v2\""),
                Some(b"different"),
            )
            .unwrap();
        store.cancel_server_reminder(&account, &operation).unwrap();
        assert!(store.server_reminder_drafts(&list).unwrap().is_empty());
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn registered_remote_list_consolidates_unsent_task_edits() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store
        .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
        .unwrap();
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
    let task = store.create_task(&list, "Original").unwrap();
    store.set_task(&task, "Changed", false).unwrap();
    assert_eq!(
        store
            .consolidate_offline_list_tasks(&account, &list)
            .unwrap(),
        1
    );
    let pending = store.pending_mutations(&account).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].kind, "create_task");
    assert!(pending[0].payload.as_deref().unwrap().contains("Changed"));
    assert_eq!(
        store
            .consolidate_offline_list_tasks(&account, &list)
            .unwrap(),
        0
    );
}

#[test]
fn offline_list_edits_become_one_upload_and_deleted_tasks_are_cancelled() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store.create_list(&account, "Offline").unwrap();
    let task = store.create_task(&list, "Original").unwrap();
    store
        .set_local_task_title(&task, "Original", "Changed")
        .unwrap();
    store.set_local_task_completion(&task, false, true).unwrap();
    store.set_local_task_priority(&task, 0, 3).unwrap();
    let removed = store.create_task(&list, "Remove").unwrap();
    let removed_task = store
        .tasks(&list)
        .unwrap()
        .into_iter()
        .find(|t| t.id == removed)
        .unwrap();
    store.delete_local_task(&removed_task).unwrap();
    let operation = store
        .pending_mutations(&account)
        .unwrap()
        .into_iter()
        .find(|q| q.kind == "create_list")
        .unwrap()
        .id;
    let url = "https://example.test/calendars/alice/list-id/";
    assert_eq!(
        store
            .consolidate_offline_list_tasks(&account, &list)
            .unwrap(),
        0
    );
    store
        .prepare_list_creation(&account, &operation, url, b"request")
        .unwrap();
    store.begin_upload(&account, &operation).unwrap();
    store
        .acknowledge_list_creation(&account, &operation)
        .unwrap();
    assert_eq!(
        store
            .consolidate_offline_list_tasks(&account, &list)
            .unwrap(),
        2
    );
    assert_eq!(
        store
            .consolidate_offline_list_tasks(&account, &list)
            .unwrap(),
        0
    );
    let pending = store.pending_mutations(&account).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].entity_id, task);
    let json = pending[0].payload.as_deref().unwrap();
    let db = rusqlite::Connection::open_in_memory().unwrap();
    let (title, completed, priority, completed_at): (String, bool, u8, String) = db
        .query_row("SELECT json_extract(?1,'$.title'),json_extract(?1,'$.completed'),json_extract(?1,'$.priority'),json_extract(?1,'$.completed_at')", [json], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))
        .unwrap();
    assert_eq!(title, "Changed");
    assert!(completed);
    assert_eq!(priority, 3);
    assert_eq!(completed_at.len(), 16);
    assert_eq!(store.tasks(&list).unwrap().len(), 1);
}

#[test]
fn unknown_list_creation_requires_confirmation_and_discovery_keeps_local_identity() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let other = store
        .create_account("https://example.test/", "bob")
        .unwrap();
    let list = store.create_list(&account, "Offline").unwrap();
    let task = store.create_task(&list, "Local task").unwrap();
    let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
    let url = "https://example.test/calendars/alice/list-id/";
    store
        .prepare_list_creation(&account, &operation, url, b"request")
        .unwrap();
    store.begin_upload(&account, &operation).unwrap();
    store.mark_upload_unknown(&account, &operation).unwrap();
    let ids = store
        .register_discovered_lists(&account, &[(url, "Server list", Some(true), Some(true))])
        .unwrap();
    assert_eq!(ids, vec![list.clone()]);
    assert_eq!(store.lists(&account).unwrap().len(), 1);
    assert!(store.lists(&account).unwrap()[0].local_only);
    assert!(
        store
            .confirm_observed_list_creation(&other, &operation, url)
            .is_err()
    );
    assert!(
        store
            .confirm_observed_list_creation(&account, &operation, "https://example.test/wrong/")
            .is_err()
    );
    store
        .confirm_observed_list_creation(&account, &operation, url)
        .unwrap();
    assert!(!store.lists(&account).unwrap()[0].local_only);
    assert_eq!(store.lists(&account).unwrap()[0].can_create, None);
    assert_eq!(store.tasks(&list).unwrap()[0].id, task);
    assert!(
        store
            .confirm_observed_list_creation(&account, &operation, url)
            .is_err()
    );
}

#[test]
fn explicit_list_retry_preserves_unknown_attempt_and_freezes_target() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store.create_list(&account, "Offline").unwrap();
    let task = store.create_task(&list, "Task").unwrap();
    let original = store.pending_mutations(&account).unwrap()[0].id.clone();
    let url = "https://example.test/home/list/";
    store
        .prepare_list_creation(&account, &original, url, b"request")
        .unwrap();
    store.begin_upload(&account, &original).unwrap();
    store.mark_upload_unknown(&account, &original).unwrap();
    assert!(
        store
            .retry_unknown_list_creation(&account, &original, "https://example.test/other/")
            .is_err()
    );
    let retry = store
        .retry_unknown_list_creation(&account, &original, url)
        .unwrap();
    assert_eq!(
        store.upload_attempt(&account, &original).unwrap().state,
        "unknown"
    );
    assert!(
        store
            .retry_unknown_list_creation(&account, &original, url)
            .is_err()
    );
    assert!(
        store
            .prepare_list_creation(&account, &retry, "https://example.test/other/", b"request")
            .is_err()
    );
    assert!(
        store
            .prepare_list_creation(&account, &retry, url, b"changed")
            .is_err()
    );
    assert_eq!(
        store
            .register_discovered_lists(&account, &[(url, "Server", None, None)])
            .unwrap(),
        vec![list.clone()]
    );
    store
        .prepare_list_creation(&account, &retry, url, b"request")
        .unwrap();
    store.begin_upload(&account, &retry).unwrap();
    store.acknowledge_list_creation(&account, &retry).unwrap();
    assert_eq!(store.tasks(&list).unwrap()[0].id, task);
    assert_eq!(
        store.upload_attempt(&account, &original).unwrap().state,
        "unknown"
    );
}

#[test]
fn recurring_creation_is_atomic_and_survives_restart() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, list);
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
        assert!(
            store
                .create_recurring_task(&list, "Invalid", "2026-12-24", "DAILY", 0)
                .is_err()
        );
        assert!(store.pending_mutations(&account).unwrap().is_empty());
        store
            .create_recurring_task(&list, "Repeat", "2026-12-24", "WEEKLY", 5)
            .unwrap();
    }
    {
        let store = Store::open(&path).unwrap();
        let task = store.tasks(&list).unwrap().remove(0);
        assert_eq!(task.recurrence_rule.as_deref(), Some("FREQ=WEEKLY;COUNT=5"));
        let pending = store.pending_mutations(&account).unwrap();
        assert_eq!(pending.len(), 1);
        assert!(
            pending[0]
                .payload
                .as_deref()
                .unwrap()
                .contains("FREQ=WEEKLY;COUNT=5")
        );
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn migration_29_preserves_recurring_tasks_and_starts_without_server_requests() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    {
        let db = historical_database(&path, 29);
        db.execute_batch("UPDATE tasks SET due_date='2027-01-03',recurrence_rule='FREQ=WEEKLY;COUNT=4' WHERE id='task'").unwrap();
    }
    {
        let store = Store::open(&path).unwrap();
        let task = store.tasks("list").unwrap().remove(0);
        assert_eq!(task.title, "Kept");
        assert_eq!(task.recurrence_rule.as_deref(), Some("FREQ=WEEKLY;COUNT=4"));
        assert!(store.server_reminder_drafts("list").unwrap().is_empty());
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn migration_28_adds_nullable_recurrence_without_losing_tasks() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let list = "list".to_owned();
    drop(historical_database(&path, 28));
    {
        let store = Store::open(&path).unwrap();
        let task = store.tasks(&list).unwrap().remove(0);
        assert_eq!(task.title, "Kept");
        assert_eq!(task.recurrence_rule, None);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn unsent_recurrence_survives_restart_and_following_edits() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, task);
    {
        let mut store = Store::open(&path).unwrap();
        account = store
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
        task = store.create_local_task(&list, "Task").unwrap();
        store
            .set_unsent_task_due_date(&task, None, Some("2026-12-24"))
            .unwrap();
        assert!(
            store
                .set_unsent_task_recurrence(&task, None, Some("FREQ=DAILY;COUNT=0"))
                .is_err()
        );
        store
            .set_unsent_task_recurrence(&task, None, Some("FREQ=DAILY;COUNT=3"))
            .unwrap();
        assert!(
            store
                .set_unsent_task_due_date(&task, Some("2026-12-24"), None)
                .is_err()
        );
        assert!(
            store
                .set_unsent_creation_completion(&task, false, Some("20261224T120000Z"))
                .is_err()
        );
        store
            .set_unsent_task_description(&task, "", "Notes")
            .unwrap();
    }
    {
        let mut store = Store::open(&path).unwrap();
        let pending = store.pending_mutations(&account).unwrap();
        assert_eq!(pending.len(), 1);
        assert!(
            pending[0]
                .payload
                .as_deref()
                .unwrap()
                .contains("FREQ=DAILY;COUNT=3")
        );
        assert!(store.set_unsent_task_recurrence(&task, None, None).is_err());
        store
            .set_unsent_task_recurrence(&task, Some("FREQ=DAILY;COUNT=3"), None)
            .unwrap();
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn offline_due_date_survives_restart_and_rejects_stale_or_invalid_values() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (list, task);
    {
        let mut store = Store::open(&path).unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        list = store.create_list(&account, "Offline").unwrap();
        task = store.create_task(&list, "Task").unwrap();
        assert!(
            store
                .set_unsent_task_due_date(&task, None, Some("2026-02-29"))
                .is_err()
        );
        store
            .set_unsent_task_due_date(&task, None, Some("2028-02-29"))
            .unwrap();
        let stale = store.tasks(&list).unwrap().remove(0);
        store
            .set_unsent_task_description(&task, "", "یادداشت\nsecond")
            .unwrap();
        assert!(matches!(
            store.delete_local_task(&stale),
            Err(Error::StaleTask)
        ));
        assert!(matches!(
            store.set_unsent_task_due_date(&task, None, None),
            Err(Error::StaleTask)
        ));
        store
            .set_local_task_title(&task, "Task", "Renamed")
            .unwrap();
    }
    {
        let mut store = Store::open(&path).unwrap();
        assert_eq!(
            store.tasks(&list).unwrap()[0].due_date.as_deref(),
            Some("2028-02-29")
        );
        assert_eq!(
            store.tasks(&list).unwrap()[0].description,
            "یادداشت\nsecond"
        );
        store
            .set_unsent_task_due_date(&task, Some("2028-02-29"), None)
            .unwrap();
        assert_eq!(store.tasks(&list).unwrap()[0].due_date, None);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn remote_due_date_draft_preserves_base_and_editor_revision_across_restart() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, list);
    let resource = tasks_core::RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"v1\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Task\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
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
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&resource))
            .unwrap();
        assert!(
            store
                .save_remote_due_date(
                    &account,
                    &list,
                    &resource.url,
                    &resource.etag,
                    None,
                    Some("2026-02-29")
                )
                .is_err()
        );
        assert_eq!(
            store
                .save_remote_due_date(
                    &account,
                    &list,
                    &resource.url,
                    &resource.etag,
                    None,
                    Some("2028-02-29")
                )
                .unwrap(),
            1
        );
        assert!(
            store
                .save_remote_due_date(&account, &list, &resource.url, &resource.etag, None, None)
                .is_err()
        );
        assert_eq!(
            store
                .save_remote_due_date(
                    &account,
                    &list,
                    &resource.url,
                    &resource.etag,
                    Some(1),
                    None
                )
                .unwrap(),
            2
        );
    }
    {
        let store = Store::open(&path).unwrap();
        let draft = store.remote_due_date_drafts(&list).unwrap().remove(0);
        assert_eq!(draft.base, resource);
        assert_eq!(draft.due_date, None);
        assert_eq!(draft.revision, 2);
        assert!(
            store
                .pending_mutations(&account)
                .unwrap()
                .iter()
                .any(|q| q.kind == "update_remote_due_date")
        );
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn offline_subtask_requires_same_list_and_confirmed_parent_before_upload() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, list, parent, child, parent_op, child_op);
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
        let other = store.create_list(&account, "Other").unwrap();
        parent = store.create_local_task(&list, "Parent").unwrap();
        assert!(
            store
                .create_local_subtask(&other, &parent, "Wrong list")
                .is_err()
        );
        child = store.create_local_subtask(&list, &parent, "Child").unwrap();
        let tasks = store.tasks(&list).unwrap();
        assert_eq!(tasks[1].parent_id.as_deref(), Some(parent.as_str()));
        assert!(matches!(
            store.cancel_unsent_creation(&tasks[0]),
            Err(Error::HasSubtasks)
        ));
        let pending = store.pending_mutations(&account).unwrap();
        parent_op = pending
            .iter()
            .find(|q| q.entity_id == parent)
            .unwrap()
            .id
            .clone();
        child_op = pending
            .iter()
            .find(|q| q.entity_id == child)
            .unwrap()
            .id
            .clone();
        assert!(!store.creation_parent_ready(&account, &child_op).unwrap());
        store.record_remote_inventory(&account, &list, &[]).unwrap();
        store
            .prepare_task_creation(
                &account,
                &parent_op,
                "https://example.test/tasks/parent.ics",
                b"parent",
            )
            .unwrap();
        store.begin_upload(&account, &parent_op).unwrap();
        assert!(!store.creation_parent_ready(&account, &child_op).unwrap());
        store
            .acknowledge_created_upload(&account, &parent_op, "\"v1\"")
            .unwrap();
        assert!(store.creation_parent_ready(&account, &child_op).unwrap());
    }
    {
        let mut store = Store::open(&path).unwrap();
        assert!(store.creation_parent_ready(&account, &child_op).unwrap());
        store.record_remote_inventory(&account, &list, &[]).unwrap();
        assert!(!store.creation_parent_ready(&account, &child_op).unwrap());
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn local_reminders_survive_restart_and_claim_only_current_uncompleted_tasks() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (list, task);
    {
        let mut store = Store::open(&path).unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        list = store.create_list(&account, "Offline").unwrap();
        task = store.create_task(&list, "Task").unwrap();
        store.set_local_reminder(&task, None, Some(100)).unwrap();
        assert!(store.due_local_reminders(99).unwrap().is_empty());
        let stale = store.due_local_reminders(100).unwrap().remove(0);
        store
            .set_local_reminder(&task, Some(100), Some(200))
            .unwrap();
        assert!(!store.claim_local_reminder(&stale, 300, None).unwrap());
        assert!(store.set_local_reminder(&task, Some(100), None).is_err());
    }
    {
        let mut store = Store::open(&path).unwrap();
        assert_eq!(store.tasks(&list).unwrap()[0].local_reminder_at, Some(200));
        let reminder = store.due_local_reminders(200).unwrap().remove(0);
        assert!(store.claim_local_reminder(&reminder, 200, None).unwrap());
        assert!(!store.claim_local_reminder(&reminder, 200, None).unwrap());
        assert!(store.due_local_reminders(300).unwrap().is_empty());
        store
            .set_local_reminder(&task, Some(200), Some(400))
            .unwrap();
        store.set_local_task_completion(&task, false, true).unwrap();
        assert!(store.tasks(&list).unwrap()[0].local_reminder_at.is_none());
        store.set_local_task_completion(&task, true, false).unwrap();
        assert!(store.due_local_reminders(500).unwrap().is_empty());
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn local_details_survive_restart_and_guard_cycles_and_sync() {
    let path = std::env::temp_dir().join(format!("details-{}.db", uuid::Uuid::new_v4()));
    let (list, parent, child);
    {
        let mut store = Store::open(&path).unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        list = store.create_list(&account, "Offline").unwrap();
        parent = store.create_task(&list, "Parent").unwrap();
        child = store.create_task(&list, "Child").unwrap();
        let old = store.task_details(&child).unwrap();
        let mut details = old.clone();
        details.start_date = Some("2026-12-25".into());
        details.parent_id = Some(parent.clone());
        details.location = "Office".into();
        store
            .set_local_task_details(&child, &old, &details)
            .unwrap();
        assert!(matches!(
            store.set_local_task_details(&child, &old, &details),
            Err(Error::StaleTask)
        ));
        let parent_old = store.task_details(&parent).unwrap();
        let mut cycle = parent_old.clone();
        cycle.parent_id = Some(child.clone());
        assert!(
            store
                .set_local_task_details(&parent, &parent_old, &cycle)
                .is_err()
        );
        assert_eq!(
            store.task_filter_counts(&list, false).unwrap(),
            counts(&[(TaskFilter::All, 2), (TaskFilter::Planned, 2)])
        );
    }
    let store = Store::open(&path).unwrap();
    let saved = store.task_details(&child).unwrap();
    assert_eq!(saved.start_date.as_deref(), Some("2026-12-25"));
    assert_eq!(saved.parent_id.as_deref(), Some(parent.as_str()));
    assert_eq!(saved.location, "Office");
    drop(store);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn unsent_remote_list_details_supersede_creation_and_track_completion() {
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
    let task = store.create_local_task(&list, "Task").unwrap();
    let old = store.task_details(&task).unwrap();
    let mut details = old.clone();
    details.start_date = Some("2026-12-25".into());
    details.status = "IN-PROCESS".into();
    details.percent = 40;
    store.set_local_task_details(&task, &old, &details).unwrap();
    let mutations = store.pending_mutations(&account).unwrap();
    assert_eq!(mutations.len(), 1);
    let payload = mutations[0].payload.as_deref().unwrap();
    assert!(payload.contains("2026-12-25") && payload.contains("IN-PROCESS"));
    store
        .set_unsent_creation_completion(&task, false, Some("20261225T120000Z"))
        .unwrap();
    let saved = store.task_details(&task).unwrap();
    assert_eq!(saved.status, "COMPLETED");
    assert_eq!(saved.percent, 100);
    let op = store.pending_mutations(&account).unwrap().remove(0);
    store
        .prepare_task_creation(
            &account,
            &op.id,
            "https://example.test/tasks/task.ics",
            b"test",
        )
        .unwrap();
}

#[test]
fn bulk_creation_rolls_back_invalid_titles_and_their_queue_entries() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store.create_list(&account, "Work").unwrap();
    let count = store.pending_count().unwrap();
    assert!(store.create_tasks(&list, &["First", " "]).is_err());
    assert_eq!(store.task_count(&list).unwrap(), 0);
    assert_eq!(store.pending_count().unwrap(), count);
    store.create_tasks(&list, &["First", "Second"]).unwrap();
    assert_eq!(store.task_count(&list).unwrap(), 2);
    assert_eq!(store.pending_count().unwrap(), count + 2);
}

#[test]
fn start_and_due_stay_ordered_and_status_matches_quick_filters() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store.create_list(&account, "Work").unwrap();
    let task = store.create_local_task(&list, "Prepare").unwrap();
    let initial = store.task_details(&task).unwrap();
    let mut next = initial.clone();
    next.start_date = Some("2029-03-10".into());
    store
        .set_local_task_details(&task, &initial, &next)
        .unwrap();
    assert_eq!(
        store.task_filter_counts(&list, false).unwrap(),
        counts(&[(TaskFilter::All, 1), (TaskFilter::Planned, 1)])
    );
    assert!(
        store
            .set_unsent_task_due_date(&task, None, Some("2029-03-09"))
            .is_err()
    );
    store
        .set_unsent_task_due_date(&task, None, Some("2029-03-12"))
        .unwrap();
    let mut changed = next.clone();
    changed.start_date = Some("2029-03-15".into());
    assert!(
        store
            .set_local_task_details(&task, &next, &changed)
            .is_err()
    );
    changed.start_date = next.start_date.clone();
    changed.status = "IN-PROCESS".into();
    changed.percent = 50;
    store
        .set_local_task_details(&task, &next, &changed)
        .unwrap();
    assert_eq!(
        store.task_filter_counts(&list, false).unwrap(),
        counts(&[(TaskFilter::All, 1), (TaskFilter::Doing, 1)])
    );
    let mut cancelled = changed.clone();
    cancelled.status = "CANCELLED".into();
    cancelled.percent = 0;
    store
        .set_local_task_details(&task, &changed, &cancelled)
        .unwrap();
    assert_eq!(
        store.task_filter_counts(&list, false).unwrap(),
        counts(&[(TaskFilter::All, 1), (TaskFilter::Cancelled, 1)])
    );
}
#[test]
fn custom_status_survives_reload_counts_and_removal() {
    use tasks_core::TaskFilter::*;
    let path = std::env::temp_dir().join(format!("workflow-{}.db", uuid::Uuid::new_v4()));
    let (list, task, custom);
    {
        let mut store = Store::open(&path).unwrap();
        let account = store
            .create_account("https://example.test/", "alice")
            .unwrap();
        list = store.create_list(&account, "Work").unwrap();
        task = store.create_task(&list, "Prepare").unwrap();
        store.save_status(None, "Waiting").unwrap();
        custom = store.status_definitions().unwrap().last().unwrap().filter;
        assert!(store.save_status(None, " waiting ").is_err());
        assert!(store.save_status(None, "ALL").is_err());
        let before = store.task_details(&task).unwrap();
        let pending = store.pending_count().unwrap();
        store.set_local_task_status(&task, &before, custom).unwrap();
        assert_eq!(store.pending_count().unwrap(), pending);
        assert_eq!(store.task_status(&task).unwrap(), custom);
        assert_eq!(
            store.task_filter_counts(&list, false).unwrap(),
            counts(&[(All, 1), (custom, 1)])
        );
        assert_eq!(
            store
                .filtered_tasks_page(&list, 30, 0, false, custom)
                .unwrap()[0]
                .workflow_status,
            custom
        );
        store.save_status(Some(custom), "Blocked").unwrap();
        store.move_status(custom, true).unwrap();
        assert_eq!(store.status_definitions().unwrap()[3].filter, custom);
        assert!(store.remove_status(Custom(1)).is_err());
        assert!(store.save_status(Some(Custom(3)), "Spoofed").is_err());
        assert!(store.save_status(Some(Planned), "Blocked").is_err());
        assert!(store.save_status(None, "  ").is_err());
        assert!(store.remove_status(Planned).is_err());
    }
    {
        let mut store = Store::open(&path).unwrap();
        assert_eq!(store.task_status(&task).unwrap(), custom);
        assert_eq!(store.status_definitions().unwrap()[3].name, "Blocked");
        store.remove_status(custom).unwrap();
        assert_eq!(store.task_status(&task).unwrap(), Planned);
        assert_eq!(
            store.task_filter_counts(&list, false).unwrap(),
            counts(&[(All, 1), (Planned, 1)])
        );
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn status_partitions_follow_completion_and_preserve_unrelated_edits() {
    use tasks_core::{StatusDefinition, TaskFilter::*};
    let mut store = Store::in_memory().unwrap();
    assert_eq!(
        store.status_definitions().unwrap(),
        StatusDefinition::defaults()
    );
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store.create_list(&account, "Tasks").unwrap();
    let id = store.create_local_task(&list, "One task").unwrap();
    store.save_status(None, "Review").unwrap();
    let custom = store.status_definitions().unwrap()[4].filter;
    for status in [Doing, Done, Cancelled, Planned, custom] {
        let before = store.task_details(&id).unwrap();
        store.set_local_task_status(&id, &before, status).unwrap();
        let counts_now = store.task_filter_counts(&list, false).unwrap();
        assert_eq!(counts_now, counts(&[(All, 1), (status, 1)]));
        assert_eq!(store.tasks(&list).unwrap()[0].workflow_status, status);
        assert_eq!(store.task_details(&id).unwrap().status, status.wire());
    }
    let before = store.task_details(&id).unwrap();
    let mut updated = before.clone();
    updated.location = "Office".into();
    store
        .set_local_task_details(&id, &before, &updated)
        .unwrap();
    assert_eq!(store.task_status(&id).unwrap(), custom);
    store.set_local_task_completion(&id, false, true).unwrap();
    store.set_local_task_completion(&id, true, false).unwrap();
    assert_eq!(store.task_status(&id).unwrap(), Planned);
}
