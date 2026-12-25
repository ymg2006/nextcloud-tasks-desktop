use tasks_core::{RemoteResource, Store};

#[test]
fn description_conflict_choices_keep_both_versions_and_requeue_only_when_requested() {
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
        let base = RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"base\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nDESCRIPTION:base\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
        store
            .record_remote_inventory(&account, &list, std::slice::from_ref(&base))
            .unwrap();
        tasks_sync::queue_remote_description(
            &mut store, &account, &list, &base.url, &base.etag, None, "local",
        )
        .unwrap();
        let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
        let local = tasks_ical::replace_master_description(&base.icalendar, "local").unwrap();
        let remote = RemoteResource {
            etag: "\"server\"".into(),
            icalendar: String::from_utf8(base.icalendar.clone())
                .unwrap()
                .replace("DESCRIPTION:base", "DESCRIPTION:server")
                .into_bytes(),
            ..base
        };
        store
            .record_description_conflict(&account, &operation, 1, &local, &remote)
            .unwrap();
        let choice = if keep {
            tasks_core::SummaryResolution::KeepLocal
        } else {
            tasks_core::SummaryResolution::UseServer
        };
        assert!(
            tasks_sync::resolve_description_conflict(
                &mut store,
                &account,
                &list,
                &operation,
                "\"stale\"",
                choice
            )
            .is_err()
        );
        tasks_sync::resolve_description_conflict(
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
            let draft = store.remote_description_drafts(&list).unwrap().remove(0);
            assert_ne!(draft.id, operation);
            assert_eq!(draft.description, "local");
            assert_eq!(draft.base, remote);
            assert_eq!(store.pending_count().unwrap(), 1);
        } else {
            assert!(store.remote_description_drafts(&list).unwrap().is_empty());
            assert_eq!(store.pending_count().unwrap(), 0);
        }
    }
}
