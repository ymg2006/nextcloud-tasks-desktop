use tasks_core::{RemoteResource, Store};

#[test]
fn deletion_conflict_requires_same_identity_for_retried_delete() {
    for different_uid in [false, true] {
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
        let item = RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"v1\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&item))
            .unwrap();
        let operation =
            tasks_sync::queue_remote_deletion(&mut store, &account, &list, &item.url, &item.etag)
                .unwrap();
        store.prepare_remote_deletion(&account, &operation).unwrap();
        let updated = String::from_utf8(item.icalendar.clone())
            .unwrap()
            .replace("SUMMARY:base", "SUMMARY:server");
        let updated = if different_uid {
            updated.replace("UID:one", "UID:other")
        } else {
            updated
        };
        let remote = RemoteResource {
            etag: "\"v2\"".into(),
            icalendar: updated.into_bytes(),
            ..item
        };
        store
            .record_deletion_conflict(&account, &operation, &remote)
            .unwrap();
        let result = tasks_sync::resolve_deletion_conflict(
            &mut store,
            &account,
            &list,
            &operation,
            &remote.etag,
            tasks_core::SummaryResolution::KeepLocal,
        );
        if different_uid {
            assert!(result.is_err());
            assert_eq!(store.deletion_conflicts_for_list(&list).unwrap().len(), 1);
            tasks_sync::resolve_deletion_conflict(
                &mut store,
                &account,
                &list,
                &operation,
                &remote.etag,
                tasks_core::SummaryResolution::UseServer,
            )
            .unwrap();
            assert_eq!(store.pending_count().unwrap(), 0);
        } else {
            result.unwrap();
            let draft = store.remote_deletion_drafts(&list).unwrap().remove(0);
            assert_ne!(draft.id, operation);
            assert_eq!(draft.base, remote);
            assert_eq!(draft.state, "pending");
            assert_eq!(store.pending_count().unwrap(), 1);
        }
        assert_eq!(store.remote_resource_versions(&list).unwrap().len(), 2);
    }
}

#[test]
fn deletion_queue_rejects_recurrence_and_retains_original_resource() {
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
    let recurring = RemoteResource { url: "https://example.test/tasks/repeat.ics".into(), etag: "\"r\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:repeat\r\nRDATE:20261216T120000Z\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
    let simple = RemoteResource { url: "https://example.test/tasks/simple.ics".into(), etag: "\"s\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:simple\r\nSUMMARY:Hello\r\nX-KEEP:yes\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
    store
        .record_remote_inventory(&account, &list, &[recurring.clone(), simple.clone()])
        .unwrap();
    assert!(
        tasks_sync::queue_remote_deletion(
            &mut store,
            &account,
            &list,
            &recurring.url,
            &recurring.etag
        )
        .is_err()
    );
    assert_eq!(store.pending_count().unwrap(), 0);
    tasks_sync::queue_remote_deletion(&mut store, &account, &list, &simple.url, &simple.etag)
        .unwrap();
    assert_eq!(store.remote_deletion_drafts(&list).unwrap()[0].base, simple);
    assert_eq!(store.pending_count().unwrap(), 1);
}
