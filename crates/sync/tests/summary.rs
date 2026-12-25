use tasks_core::{RemoteResource, Store};

#[test]
fn explicit_conflict_choices_preserve_history_and_requeue_local_title() {
    for keep_local in [true, false] {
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
        let original = RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"base\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&original))
            .unwrap();
        tasks_sync::queue_remote_summary(
            &mut store,
            &account,
            &list,
            &original.url,
            &original.etag,
            None,
            "local",
        )
        .unwrap();
        let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
        let local = tasks_ical::replace_master_summary(&original.icalendar, "local").unwrap();
        let remote = RemoteResource {
            etag: "\"remote\"".into(),
            icalendar: String::from_utf8(original.icalendar.clone())
                .unwrap()
                .replace("SUMMARY:base", "SUMMARY:server")
                .into_bytes(),
            ..original
        };
        store
            .record_summary_conflict(&account, &operation, 1, &local, &remote)
            .unwrap();
        let choice = if keep_local {
            tasks_core::SummaryResolution::KeepLocal
        } else {
            tasks_core::SummaryResolution::UseServer
        };
        assert!(
            tasks_sync::resolve_summary_conflict(
                &mut store,
                &account,
                &list,
                &operation,
                "\"stale\"",
                choice
            )
            .is_err()
        );
        tasks_sync::resolve_summary_conflict(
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
        if keep_local {
            let draft = store.remote_summary_drafts(&list).unwrap().remove(0);
            assert_ne!(draft.id, operation);
            assert_eq!(draft.base, remote);
            assert_eq!(draft.summary, "local");
            assert_eq!(store.pending_count().unwrap(), 1);
        } else {
            assert!(store.remote_summary_drafts(&list).unwrap().is_empty());
            assert_eq!(store.pending_count().unwrap(), 0);
        }
    }
}

#[test]
fn summary_queue_validates_lossless_base_before_saving() {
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
    let bad = RemoteResource {
        url: "https://example.test/tasks/bad.ics".into(),
        etag: "v1".into(),
        icalendar: b"not icalendar".to_vec(),
    };
    let good = RemoteResource { url: "https://example.test/tasks/good.ics".into(), etag: "v1".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Old\r\nX-KEEP:yes\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
    store
        .record_remote_inventory(&account, &list, &[bad.clone(), good.clone()])
        .unwrap();
    assert!(
        tasks_sync::queue_remote_summary(&mut store, &account, &list, &bad.url, "v1", None, "New")
            .is_err()
    );
    assert_eq!(store.pending_count().unwrap(), 0);
    assert_eq!(
        tasks_sync::queue_remote_summary(&mut store, &account, &list, &good.url, "v1", None, "New")
            .unwrap(),
        1
    );
    let draft = store.remote_summary_drafts(&list).unwrap().remove(0);
    assert_eq!(draft.base, good);
    assert_eq!(draft.summary, "New");
    assert_eq!(store.pending_count().unwrap(), 1);
}
