use tasks_core::{RemoteResource, Store};

#[test]
fn priority_conflict_choices_keep_both_versions_and_requeue_only_when_requested() {
    for keep in [false, true] {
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
        let base = RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"base\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nPRIORITY:4\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&base))
            .unwrap();
        tasks_sync::queue_remote_priority(
            &mut store, &account, &list, &base.url, &base.etag, None, 1,
        )
        .unwrap();
        let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
        let local = tasks_ical::replace_master_priority(&base.icalendar, 1).unwrap();
        let remote = RemoteResource {
            etag: "\"server\"".into(),
            icalendar: String::from_utf8(base.icalendar.clone())
                .unwrap()
                .replace("PRIORITY:4", "PRIORITY:7")
                .into_bytes(),
            ..base
        };
        store
            .record_priority_conflict(&account, &operation, 1, &local, &remote)
            .unwrap();
        let choice = if keep {
            tasks_core::SummaryResolution::KeepLocal
        } else {
            tasks_core::SummaryResolution::UseServer
        };
        assert!(
            tasks_sync::resolve_priority_conflict(
                &mut store,
                &account,
                &list,
                &operation,
                "\"stale\"",
                choice
            )
            .is_err()
        );
        tasks_sync::resolve_priority_conflict(
            &mut store,
            &account,
            &list,
            &operation,
            &remote.etag,
            choice,
        )
        .unwrap();
        assert!(store.conflicts(&account).unwrap().is_empty());
        assert_eq!(store.remote_resource_versions(&list).unwrap().len(), 2);
        if keep {
            let draft = store.remote_priority_drafts(&list).unwrap().remove(0);
            assert_ne!(draft.id, operation);
            assert_eq!(draft.priority, 1);
            assert_eq!(draft.base, remote);
            assert_eq!(store.pending_count().unwrap(), 1);
        } else {
            assert!(store.remote_priority_drafts(&list).unwrap().is_empty());
            assert_eq!(store.pending_count().unwrap(), 0);
        }
    }
}

#[test]
fn priority_attempt_is_durable_and_only_exact_readback_acknowledges() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, list, operation, body);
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
        let original = RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"base\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nPRIORITY:4\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&original))
            .unwrap();
        tasks_sync::queue_remote_priority(
            &mut store,
            &account,
            &list,
            &original.url,
            &original.etag,
            None,
            1,
        )
        .unwrap();
        operation = store.pending_mutations(&account).unwrap()[0].id.clone();
        body = tasks_ical::replace_master_priority(&original.icalendar, 1).unwrap();
        store
            .prepare_priority_update(&account, &operation, 1, &original.etag, &body)
            .unwrap();
        store.begin_upload(&account, &operation).unwrap();
        store.mark_upload_unknown(&account, &operation).unwrap();
    }
    {
        let mut store = Store::open(&path).unwrap();
        assert!(
            store
                .acknowledge_priority_update(&account, &operation, "\"new\"", Some(b"different"))
                .is_err()
        );
        assert_eq!(store.remote_priority_drafts(&list).unwrap().len(), 1);
        store
            .acknowledge_priority_update(&account, &operation, "\"new\"", Some(&body))
            .unwrap();
        assert!(store.remote_priority_drafts(&list).unwrap().is_empty());
        assert_eq!(store.pending_count().unwrap(), 0);
        assert_eq!(
            store.observed_remote_resources(&list).unwrap()[0].icalendar,
            body
        );
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn priority_draft_survives_restart_and_rejects_stale_or_invalid_changes() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, list, original);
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
        original = RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"base\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nPRIORITY:4\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&original))
            .unwrap();
        assert!(
            tasks_sync::queue_remote_priority(
                &mut store,
                &account,
                &list,
                &original.url,
                &original.etag,
                None,
                10
            )
            .is_err()
        );
        assert_eq!(
            tasks_sync::queue_remote_priority(
                &mut store,
                &account,
                &list,
                &original.url,
                &original.etag,
                None,
                1
            )
            .unwrap(),
            1
        );
        assert!(
            tasks_sync::queue_remote_priority(
                &mut store,
                &account,
                &list,
                &original.url,
                &original.etag,
                None,
                2
            )
            .is_err()
        );
        assert_eq!(
            tasks_sync::queue_remote_priority(
                &mut store,
                &account,
                &list,
                &original.url,
                &original.etag,
                Some(1),
                2
            )
            .unwrap(),
            2
        );
        assert!(store.check_account_removal(&account).is_err());
        assert_eq!(store.pending_count().unwrap(), 1);
    }
    {
        let store = Store::open(&path).unwrap();
        let draft = store.remote_priority_drafts(&list).unwrap().remove(0);
        assert_eq!(draft.priority, 2);
        assert_eq!(draft.revision, 2);
        assert_eq!(draft.base, original);
        assert_eq!(
            store.pending_mutations(&account).unwrap()[0].kind,
            "update_remote_priority"
        );
    }
    std::fs::remove_file(path).unwrap();
}
