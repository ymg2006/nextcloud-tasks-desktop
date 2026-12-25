use chrono::{TimeZone, Utc};
use tasks_core::{RemoteResource, Store};

#[test]
fn completion_conflict_choices_preserve_history_and_other_drafts() {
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
        let original = RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"v1\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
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
            "title draft",
        )
        .unwrap();
        let time = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        tasks_sync::queue_remote_completion(
            &mut store,
            &account,
            &list,
            &original.url,
            &original.etag,
            None,
            Some(time),
        )
        .unwrap();
        let draft = store.remote_completion_drafts(&list).unwrap().remove(0);
        let local = tasks_ical::replace_master_completion(&original.icalendar, Some(time)).unwrap();
        let remote = RemoteResource {
            etag: "\"v2\"".into(),
            icalendar: String::from_utf8(original.icalendar.clone())
                .unwrap()
                .replace(
                    "SUMMARY:base",
                    "SUMMARY:base\r\nSTATUS:IN-PROCESS\r\nPERCENT-COMPLETE:40",
                )
                .into_bytes(),
            ..original
        };
        store
            .record_completion_conflict(&account, &draft.id, 1, &local, &remote)
            .unwrap();
        let choice = if keep_local {
            tasks_core::SummaryResolution::KeepLocal
        } else {
            tasks_core::SummaryResolution::UseServer
        };
        assert!(
            tasks_sync::resolve_completion_conflict(
                &mut store,
                &account,
                &list,
                &draft.id,
                "\"stale\"",
                choice
            )
            .is_err()
        );
        tasks_sync::resolve_completion_conflict(
            &mut store,
            &account,
            &list,
            &draft.id,
            &remote.etag,
            choice,
        )
        .unwrap();
        assert!(
            store
                .completion_conflicts_for_list(&list)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store.remote_summary_drafts(&list).unwrap()[0].summary,
            "title draft"
        );
        if keep_local {
            let next = store.remote_completion_drafts(&list).unwrap().remove(0);
            assert_ne!(next.id, draft.id);
            assert_eq!(next.base, remote);
            assert_eq!(next.completed_at, draft.completed_at);
            assert_eq!(store.pending_count().unwrap(), 2);
        } else {
            assert!(store.remote_completion_drafts(&list).unwrap().is_empty());
            assert_eq!(store.pending_count().unwrap(), 1);
        }
    }
}

#[test]
fn completion_and_title_drafts_remain_independent_and_durable() {
    let path = std::env::temp_dir().join(format!("tasks-{}.db", uuid::Uuid::new_v4()));
    let (account, list);
    let item = RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"v1\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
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
            .record_remote_inventory(&account, &list, std::slice::from_ref(&item))
            .unwrap();
        tasks_sync::queue_remote_summary(
            &mut store, &account, &list, &item.url, &item.etag, None, "edited",
        )
        .unwrap();
        let when = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
        assert_eq!(
            tasks_sync::queue_remote_completion(
                &mut store,
                &account,
                &list,
                &item.url,
                &item.etag,
                None,
                Some(when)
            )
            .unwrap(),
            1
        );
        assert!(
            tasks_sync::queue_remote_completion(
                &mut store, &account, &list, &item.url, &item.etag, None, None
            )
            .is_err()
        );
        assert_eq!(
            tasks_sync::queue_remote_completion(
                &mut store,
                &account,
                &list,
                &item.url,
                &item.etag,
                Some(1),
                None
            )
            .unwrap(),
            2
        );
        assert_eq!(store.pending_count().unwrap(), 2);
    }
    {
        let store = Store::open(&path).unwrap();
        let completion = store.remote_completion_drafts(&list).unwrap().remove(0);
        assert_eq!(completion.base, item);
        assert_eq!(completion.completed_at, None);
        assert_eq!(completion.revision, 2);
        assert_eq!(
            store.remote_summary_drafts(&list).unwrap()[0].summary,
            "edited"
        );
        assert_eq!(store.pending_mutations(&account).unwrap().len(), 2);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn recurring_completion_is_rejected_without_creating_a_queue_entry() {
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
    let item = RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"v1\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nRRULE:FREQ=DAILY\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
    store
        .record_remote_inventory(&account, &list, std::slice::from_ref(&item))
        .unwrap();
    assert!(
        tasks_sync::queue_remote_completion(
            &mut store,
            &account,
            &list,
            &item.url,
            &item.etag,
            None,
            Some(Utc::now())
        )
        .is_err()
    );
    assert_eq!(store.pending_count().unwrap(), 0);
}
