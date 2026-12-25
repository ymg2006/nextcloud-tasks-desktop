use tasks_core::{RemoteResource, Store};

#[test]
fn direct_edit_and_move_refuse_task_with_pending_draft_before_network() {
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
    let item = RemoteResource { url: "https://example.test/tasks/a.ics".into(), etag: "\"base\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
    store
        .record_remote_inventory(&account, &list, std::slice::from_ref(&item))
        .unwrap();
    tasks_sync::queue_remote_summary(
        &mut store, &account, &list, &item.url, &item.etag, None, "draft",
    )
    .unwrap();
    assert!(matches!(
        tasks_sync::edit_remote_task(
            &mut store,
            tasks_sync::ObservedTask {
                account_id: &account,
                list_id: &list,
                resource_url: &item.url,
                expected_etag: &item.etag
            },
            &tasks_ical::TaskEdit::Location("here".into()),
            false,
            String::new()
        ),
        Err(tasks_sync::Error::ObservationChanged)
    ));
    assert!(matches!(
        tasks_sync::move_remote_task(
            &mut store,
            tasks_sync::ObservedTask {
                account_id: &account,
                list_id: &list,
                resource_url: &item.url,
                expected_etag: &item.etag
            },
            "other",
            false,
            String::new()
        ),
        Err(tasks_sync::Error::ObservationChanged)
    ));
}
