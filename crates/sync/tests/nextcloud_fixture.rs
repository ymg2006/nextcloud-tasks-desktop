//! Opt-in end-to-end synchronization test against a disposable local server.
use tasks_auth::ServerUrl;
use tasks_caldav::CalDav;
use tasks_core::Store;

#[test]
#[ignore = "requires an explicitly configured disposable Nextcloud fixture"]
fn synchronize_offline_list_creation_with_nextcloud() {
    assert_eq!(
        std::env::var("NEXTCLOUD_FIXTURE_DISPOSABLE").as_deref(),
        Ok("yes")
    );
    let url = std::env::var("NEXTCLOUD_FIXTURE_URL").unwrap();
    let parsed = url::Url::parse(&url).unwrap();
    assert_eq!(parsed.scheme(), "http");
    assert_eq!(parsed.host_str(), Some("127.0.0.1"));
    let username = std::env::var("NEXTCLOUD_FIXTURE_USERNAME").unwrap();
    let password = zeroize::Zeroizing::new(std::env::var("NEXTCLOUD_FIXTURE_PASSWORD").unwrap());
    let client = CalDav::new(
        &ServerUrl::parse(&url, true).unwrap(),
        &username,
        password.to_string(),
    )
    .unwrap();
    let mut store = Store::in_memory().unwrap();
    let account = store.create_account(&url, &username).unwrap();
    let list = store.create_list(&account, "Offline & Tasks").unwrap();
    let task = store.create_task(&list, "Offline task").unwrap();
    let child = store
        .create_local_subtask(&list, &task, "Offline subtask")
        .unwrap();
    store
        .set_unsent_task_description(&task, "", "یادداشت آفلاین\nsecond line")
        .unwrap();
    store
        .set_unsent_task_description(&child, "", "Child notes")
        .unwrap();
    let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
    assert_eq!(
        tasks_sync::sync_list_creation(
            &mut store,
            &account,
            &operation,
            true,
            password.to_string()
        )
        .unwrap(),
        tasks_sync::CreationOutcome::Confirmed
    );
    let collection = client
        .discover()
        .unwrap()
        .into_iter()
        .find(|item| item.display_name.as_deref() == Some("Offline & Tasks"))
        .unwrap();
    assert_eq!(
        store.remote_list_url(&account, &list).unwrap(),
        collection.url
    );
    store
        .register_discovered_lists_with_delete(
            &account,
            &[(
                collection.url.as_str(),
                "Offline & Tasks",
                collection.can_create,
                collection.writable,
                collection.can_delete,
            )],
        )
        .unwrap();
    let first =
        tasks_sync::sync_list_creations(&mut store, &account, &list, true, &password).unwrap();
    let second =
        tasks_sync::sync_list_creations(&mut store, &account, &list, true, &password).unwrap();
    assert_eq!(first.confirmed + second.confirmed, 2);
    assert_eq!(store.pending_count().unwrap(), 0);
    let remote = client.read_tasks(&collection.url).unwrap();
    let tasks: Vec<_> = remote
        .iter()
        .flat_map(|resource| tasks_ical::parse_resource(&resource.icalendar).unwrap())
        .collect();
    let parent = tasks
        .iter()
        .find(|task| task.summary.as_deref() == Some("Offline task"))
        .unwrap();
    let child = tasks
        .iter()
        .find(|task| task.summary.as_deref() == Some("Offline subtask"))
        .unwrap();
    assert_eq!(
        parent.description.as_deref(),
        Some("یادداشت آفلاین\nsecond line")
    );
    assert_eq!(child.description.as_deref(), Some("Child notes"));
    assert_eq!(child.parent_uids, vec![parent.uid.clone()]);
    store
        .create_recurring_task(&list, "Recurring fixture task", "2026-12-24", "WEEKLY", 5)
        .unwrap();
    assert_eq!(
        tasks_sync::sync_list_creations(&mut store, &account, &list, true, &password)
            .unwrap()
            .confirmed,
        1
    );
    let recurring = client
        .read_tasks(&collection.url)
        .unwrap()
        .into_iter()
        .flat_map(|resource| tasks_ical::parse_resource(&resource.icalendar).unwrap())
        .find(|todo| todo.summary.as_deref() == Some("Recurring fixture task"))
        .unwrap();
    assert_eq!(
        recurring.recurrence_rule.as_deref(),
        Some("FREQ=WEEKLY;COUNT=5")
    );
    assert_eq!(recurring.start.unwrap().value, "20261224");
    let parent_resource = remote
        .iter()
        .find(|resource| {
            tasks_ical::parse_resource(&resource.icalendar).unwrap()[0].uid == parent.uid
        })
        .unwrap();
    tasks_sync::queue_remote_subtask(
        &mut store,
        &account,
        &list,
        &parent_resource.url,
        &parent_resource.etag,
        &parent.uid,
        "Child of server parent",
    )
    .unwrap();
    assert_eq!(
        tasks_sync::sync_list_creations(&mut store, &account, &list, true, &password)
            .unwrap()
            .confirmed,
        1
    );
    let new_resources = client.read_tasks(&collection.url).unwrap();
    let child = new_resources
        .iter()
        .flat_map(|resource| tasks_ical::parse_resource(&resource.icalendar).unwrap())
        .find(|task| task.summary.as_deref() == Some("Child of server parent"))
        .unwrap();
    assert_eq!(child.parent_uids, vec![parent.uid.clone()]);
}

#[test]
#[ignore = "requires an explicitly configured disposable Nextcloud fixture"]
fn synchronize_task_lifecycle_with_nextcloud() {
    assert_eq!(
        std::env::var("NEXTCLOUD_FIXTURE_DISPOSABLE").as_deref(),
        Ok("yes")
    );
    let url = std::env::var("NEXTCLOUD_FIXTURE_URL").unwrap();
    let parsed = url::Url::parse(&url).unwrap();
    assert_eq!(parsed.scheme(), "http");
    assert_eq!(parsed.host_str(), Some("127.0.0.1"));
    let username = std::env::var("NEXTCLOUD_FIXTURE_USERNAME").unwrap();
    let password = zeroize::Zeroizing::new(std::env::var("NEXTCLOUD_FIXTURE_PASSWORD").unwrap());
    let client = CalDav::new(
        &ServerUrl::parse(&url, true).unwrap(),
        &username,
        password.to_string(),
    )
    .unwrap();
    let lists = client.discover().unwrap();
    let collection = lists
        .iter()
        .find(|list| {
            list.can_create == Some(true)
                && list.writable == Some(true)
                && list.can_delete == Some(true)
        })
        .expect("fixture has no writable VTODO collection");
    let mut store = Store::in_memory().unwrap();
    let account = store.create_account(&url, &username).unwrap();
    let list = store
        .register_discovered_lists_with_delete(
            &account,
            &[(
                collection.url.as_str(),
                "Fixture Tasks",
                collection.can_create,
                collection.writable,
                collection.can_delete,
            )],
        )
        .unwrap()
        .remove(0);
    let task = store.create_local_task(&list, "Fixture creation").unwrap();
    store
        .set_unsent_task_description(&task, "", "Initial\nیادداشت")
        .unwrap();
    assert_eq!(
        tasks_sync::sync_list_creations(&mut store, &account, &list, true, &password)
            .unwrap()
            .confirmed,
        1
    );
    let resource = store.observed_remote_resources(&list).unwrap().remove(0);
    assert_eq!(
        tasks_ical::parse_resource(&resource.icalendar).unwrap()[0]
            .description
            .as_deref(),
        Some("Initial\nیادداشت")
    );
    let uid = tasks_ical::parse_resource(&resource.icalendar).unwrap()[0]
        .uid
        .clone();
    let at = chrono::DateTime::parse_from_rfc3339("2027-01-01T12:00:00Z")
        .unwrap()
        .to_utc();
    let reminder_id = tasks_sync::queue_server_reminder(
        &mut store,
        tasks_sync::ServerReminderRequest {
            account_id: &account,
            list_id: &list,
            resource_url: &resource.url,
            expected_etag: &resource.etag,
            expected_uid: &uid,
            at: Some(at),
            allow_http: true,
        },
    )
    .unwrap();
    assert_eq!(
        tasks_sync::process_server_reminder(
            &mut store,
            &account,
            &list,
            &reminder_id,
            true,
            password.to_string()
        )
        .unwrap(),
        tasks_sync::CreationOutcome::Confirmed
    );
    let updated = client
        .read_resource(&collection.url, &resource.url)
        .unwrap()
        .unwrap();
    assert_eq!(
        tasks_ical::parse_resource(&updated.icalendar).unwrap()[0].alarms,
        1
    );
    assert!(String::from_utf8_lossy(&updated.icalendar).contains("20270101T120000Z"));
    tasks_sync::capture_remote_tasks(&mut store, &account, &list, true, password.to_string())
        .unwrap();
    let resource = store
        .observed_remote_resources(&list)
        .unwrap()
        .into_iter()
        .find(|r| r.url == resource.url)
        .unwrap();
    tasks_sync::queue_remote_summary(
        &mut store,
        &account,
        &list,
        &resource.url,
        &resource.etag,
        None,
        "Fixture updated",
    )
    .unwrap();
    assert_eq!(
        tasks_sync::sync_list_summaries(&mut store, &account, &list, true, &password)
            .unwrap()
            .confirmed,
        1
    );
    let resource = store.observed_remote_resources(&list).unwrap().remove(0);
    tasks_sync::queue_remote_priority(
        &mut store,
        &account,
        &list,
        &resource.url,
        &resource.etag,
        None,
        1,
    )
    .unwrap();
    assert_eq!(
        tasks_sync::sync_list_priorities(&mut store, &account, &list, true, &password)
            .unwrap()
            .confirmed,
        1
    );
    let resource = store.observed_remote_resources(&list).unwrap().remove(0);
    tasks_sync::queue_remote_due_date(
        &mut store,
        &account,
        &list,
        &resource.url,
        &resource.etag,
        None,
        Some("2028-02-29"),
    )
    .unwrap();
    let remote_title =
        tasks_ical::replace_master_summary(&resource.icalendar, "Fixture server edit").unwrap();
    client
        .update_resource(
            &collection.url,
            &resource.url,
            &resource.etag,
            &remote_title,
        )
        .unwrap();
    assert_eq!(
        tasks_sync::sync_list_due_dates(&mut store, &account, &list, true, &password)
            .unwrap()
            .confirmed,
        1
    );
    let observed = client
        .read_resource(&collection.url, &resource.url)
        .unwrap()
        .unwrap();
    let server_task = tasks_ical::parse_resource(&observed.icalendar)
        .unwrap()
        .remove(0);
    assert_eq!(server_task.due.unwrap().value, "20280229");
    assert_eq!(server_task.summary.as_deref(), Some("Fixture server edit"));
    let resource = store.observed_remote_resources(&list).unwrap().remove(0);
    tasks_sync::queue_remote_due_date(
        &mut store,
        &account,
        &list,
        &resource.url,
        &resource.etag,
        None,
        None,
    )
    .unwrap();
    assert_eq!(
        tasks_sync::sync_list_due_dates(&mut store, &account, &list, true, &password)
            .unwrap()
            .confirmed,
        1
    );
    let observed = client
        .read_resource(&collection.url, &resource.url)
        .unwrap()
        .unwrap();
    assert!(
        tasks_ical::parse_resource(&observed.icalendar).unwrap()[0]
            .due
            .is_none()
    );
    let resource = store.observed_remote_resources(&list).unwrap().remove(0);
    tasks_sync::queue_remote_description(
        &mut store,
        &account,
        &list,
        &resource.url,
        &resource.etag,
        None,
        "Edited\nشرح تازه",
    )
    .unwrap();
    let remote_title =
        tasks_ical::replace_master_summary(&resource.icalendar, "Description server edit").unwrap();
    client
        .update_resource(
            &collection.url,
            &resource.url,
            &resource.etag,
            &remote_title,
        )
        .unwrap();
    assert_eq!(
        tasks_sync::sync_list_descriptions(&mut store, &account, &list, true, &password)
            .unwrap()
            .confirmed,
        1
    );
    let observed = client
        .read_resource(&collection.url, &resource.url)
        .unwrap()
        .unwrap();
    let server_task = tasks_ical::parse_resource(&observed.icalendar)
        .unwrap()
        .remove(0);
    assert_eq!(server_task.description.as_deref(), Some("Edited\nشرح تازه"));
    assert_eq!(
        server_task.summary.as_deref(),
        Some("Description server edit")
    );
    let resource = store.observed_remote_resources(&list).unwrap().remove(0);
    tasks_sync::queue_remote_completion(
        &mut store,
        &account,
        &list,
        &resource.url,
        &resource.etag,
        None,
        Some(chrono::Utc::now()),
    )
    .unwrap();
    assert_eq!(
        tasks_sync::sync_list_completions(&mut store, &account, &list, true, &password)
            .unwrap()
            .confirmed,
        1
    );
    let resource = store.observed_remote_resources(&list).unwrap().remove(0);
    let task = tasks_ical::parse_resource(&resource.icalendar)
        .unwrap()
        .remove(0);
    assert_eq!(task.summary.as_deref(), Some("Description server edit"));
    assert_eq!(task.priority.unwrap().value, "1");
    assert_eq!(task.status.as_deref(), Some("COMPLETED"));
    tasks_sync::queue_remote_deletion(&mut store, &account, &list, &resource.url, &resource.etag)
        .unwrap();
    assert_eq!(
        tasks_sync::sync_list_deletions(&mut store, &account, &list, true, &password)
            .unwrap()
            .confirmed,
        1
    );
    assert!(
        client
            .read_resource(&collection.url, &resource.url)
            .unwrap()
            .is_none()
    );
    assert_eq!(store.pending_count().unwrap(), 0);
}

#[test]
#[ignore = "requires an explicitly configured disposable Nextcloud fixture"]
fn direct_edits_and_move_with_nextcloud() {
    assert_eq!(
        std::env::var("NEXTCLOUD_FIXTURE_DISPOSABLE").as_deref(),
        Ok("yes")
    );
    let url = std::env::var("NEXTCLOUD_FIXTURE_URL").unwrap();
    let parsed = url::Url::parse(&url).unwrap();
    assert_eq!(parsed.scheme(), "http");
    assert_eq!(parsed.host_str(), Some("127.0.0.1"));
    let username = std::env::var("NEXTCLOUD_FIXTURE_USERNAME").unwrap();
    let password = zeroize::Zeroizing::new(std::env::var("NEXTCLOUD_FIXTURE_PASSWORD").unwrap());
    let client = CalDav::new(
        &ServerUrl::parse(&url, true).unwrap(),
        &username,
        password.to_string(),
    )
    .unwrap();
    let mut store = Store::in_memory().unwrap();
    let account = store.create_account(&url, &username).unwrap();
    let source_name = format!("Direct source {}", uuid::Uuid::new_v4());
    let destination_name = format!("Direct destination {}", uuid::Uuid::new_v4());
    let source = store.create_list(&account, &source_name).unwrap();
    let destination = store.create_list(&account, &destination_name).unwrap();
    for _ in 0..2 {
        let pending = store.pending_mutations(&account).unwrap();
        let operation = pending
            .iter()
            .find(|p| p.kind == "create_list")
            .expect("list creation pending");
        assert_eq!(
            tasks_sync::sync_list_creation(
                &mut store,
                &account,
                &operation.id,
                true,
                password.to_string()
            )
            .unwrap(),
            tasks_sync::CreationOutcome::Confirmed
        );
    }
    let discovered = client.discover().unwrap();
    for (id, name) in [(&source, &source_name), (&destination, &destination_name)] {
        let url = store.remote_list_url(&account, id).unwrap();
        let collection = discovered.iter().find(|v| v.url == url).unwrap();
        store
            .register_discovered_lists_with_delete(
                &account,
                &[(
                    collection.url.as_str(),
                    name.as_str(),
                    collection.can_create,
                    collection.writable,
                    collection.can_delete,
                )],
            )
            .unwrap();
    }
    store
        .create_local_task(&source, "Direct edit task")
        .unwrap();
    store
        .create_local_task(&source, "Direct parent task")
        .unwrap();
    assert_eq!(
        tasks_sync::sync_list_creations(&mut store, &account, &source, true, &password)
            .unwrap()
            .confirmed,
        2
    );
    tasks_sync::capture_remote_tasks(&mut store, &account, &source, true, password.to_string())
        .unwrap();
    let resources = store.observed_remote_resources(&source).unwrap();
    let find = |name: &str| {
        resources
            .iter()
            .find(|r| {
                tasks_ical::parse_resource(&r.icalendar).unwrap()[0]
                    .summary
                    .as_deref()
                    == Some(name)
            })
            .unwrap()
    };
    let task_url = find("Direct edit task").url.clone();
    let parent_uid = tasks_ical::parse_resource(&find("Direct parent task").icalendar).unwrap()[0]
        .uid
        .clone();
    let edits = [
        tasks_ical::TaskEdit::Start(Some("2028-02-29".into())),
        tasks_ical::TaskEdit::Status("IN-PROCESS".into()),
        tasks_ical::TaskEdit::Percent(35),
        tasks_ical::TaskEdit::Location("Office".into()),
        tasks_ical::TaskEdit::Categories(vec!["Alpha".into(), "Beta".into()]),
        tasks_ical::TaskEdit::Url("https://example.test/task".into()),
        tasks_ical::TaskEdit::Class("PRIVATE".into()),
        tasks_ical::TaskEdit::Parent(Some(parent_uid.clone())),
    ];
    // Multiple offline edits use one conditional write, then the server returns the saved values.
    for edit in [
        tasks_ical::TaskEdit::Status("IN-PROCESS".into()),
        tasks_ical::TaskEdit::Location("Offline".into()),
    ] {
        tasks_sync::queue_property(
            &mut store,
            tasks_sync::ObservedTask {
                account_id: &account,
                list_id: &source,
                resource_url: &task_url,
                expected_etag: &find("Direct edit task").etag,
            },
            tasks_sync::PropertyChange::Edit(edit),
        )
        .unwrap();
    }
    let alarm = chrono::DateTime::from_timestamp(1_900_000_000, 0).unwrap();
    let base = find("Direct edit task");
    tasks_sync::queue_property(
        &mut store,
        tasks_sync::ObservedTask {
            account_id: &account,
            list_id: &source,
            resource_url: &task_url,
            expected_etag: &base.etag,
        },
        tasks_sync::PropertyChange::Reminder {
            uid: tasks_ical::parse_resource(&base.icalendar).unwrap()[0]
                .uid
                .clone(),
            at: Some(alarm),
        },
    )
    .unwrap();
    tasks_sync::queue_remote_description(
        &mut store,
        &account,
        &source,
        &task_url,
        &base.etag,
        None,
        "Mixed offline edit",
    )
    .unwrap();
    assert_eq!(store.property_drafts(&source).unwrap().len(), 1);
    let result =
        tasks_sync::sync_list_properties(&mut store, &account, &source, true, &password).unwrap();
    assert_eq!(result.confirmed, 1);
    assert!(store.property_drafts(&source).unwrap().is_empty());
    assert_eq!(
        tasks_sync::sync_list_descriptions(&mut store, &account, &source, true, &password)
            .unwrap()
            .confirmed,
        1
    );
    let saved = client
        .read_resource(
            &store.remote_list_url(&account, &source).unwrap(),
            &task_url,
        )
        .unwrap()
        .unwrap();
    let todo = tasks_ical::parse_resource(&saved.icalendar)
        .unwrap()
        .remove(0);
    assert_eq!(todo.status.as_deref(), Some("IN-PROCESS"));
    assert_eq!(todo.location.as_deref(), Some("Offline"));
    assert_eq!(todo.description.as_deref(), Some("Mixed offline edit"));
    assert_eq!(
        tasks_ical::server_reminder(&saved.icalendar).unwrap(),
        Some(alarm)
    );
    for edit in &edits {
        let resource = store
            .observed_remote_resources(&source)
            .unwrap()
            .into_iter()
            .find(|r| r.url == task_url)
            .unwrap();
        assert_eq!(
            tasks_sync::edit_remote_task(
                &mut store,
                tasks_sync::ObservedTask {
                    account_id: &account,
                    list_id: &source,
                    resource_url: &task_url,
                    expected_etag: &resource.etag
                },
                edit,
                true,
                password.to_string()
            )
            .unwrap(),
            tasks_sync::CreationOutcome::Confirmed,
            "edit: {edit:?}"
        );
    }
    let resource = store
        .observed_remote_resources(&source)
        .unwrap()
        .into_iter()
        .find(|r| r.url == task_url)
        .unwrap();
    let task = tasks_ical::parse_resource(&resource.icalendar)
        .unwrap()
        .remove(0);
    assert_eq!(task.start.unwrap().value, "20280229");
    assert_eq!(task.status.as_deref(), Some("IN-PROCESS"));
    assert_eq!(task.percent_complete.unwrap().value, "35");
    assert_eq!(task.location.as_deref(), Some("Office"));
    assert_eq!(task.categories, vec!["Alpha", "Beta"]);
    assert_eq!(task.url.unwrap().value, "https://example.test/task");
    assert_eq!(task.parent_uids, vec![parent_uid]);
    assert!(String::from_utf8_lossy(&resource.icalendar).contains("CLASS:PRIVATE"));
    assert_eq!(
        tasks_sync::edit_remote_task(
            &mut store,
            tasks_sync::ObservedTask {
                account_id: &account,
                list_id: &source,
                resource_url: &task_url,
                expected_etag: &resource.etag
            },
            &tasks_ical::TaskEdit::Parent(None),
            true,
            password.to_string()
        )
        .unwrap(),
        tasks_sync::CreationOutcome::Confirmed
    );
    let resource = store
        .observed_remote_resources(&source)
        .unwrap()
        .into_iter()
        .find(|r| r.url == task_url)
        .unwrap();
    assert!(
        tasks_ical::parse_resource(&resource.icalendar).unwrap()[0]
            .parent_uids
            .is_empty()
    );
    assert_eq!(
        tasks_sync::move_remote_task(
            &mut store,
            tasks_sync::ObservedTask {
                account_id: &account,
                list_id: &source,
                resource_url: &task_url,
                expected_etag: &resource.etag
            },
            &destination,
            true,
            password.to_string()
        )
        .unwrap(),
        tasks_sync::CreationOutcome::Confirmed
    );
    assert!(
        !store
            .observed_remote_resources(&source)
            .unwrap()
            .iter()
            .any(|r| r.url == task_url)
    );
    assert!(
        store
            .observed_remote_resources(&destination)
            .unwrap()
            .iter()
            .any(|r| tasks_ical::parse_resource(&r.icalendar).unwrap()[0]
                .summary
                .as_deref()
                == Some("Direct edit task"))
    );
    let moved = store
        .observed_remote_resources(&destination)
        .unwrap()
        .into_iter()
        .find(|r| {
            tasks_ical::parse_resource(&r.icalendar).unwrap()[0]
                .summary
                .as_deref()
                == Some("Direct edit task")
        })
        .unwrap();
    tasks_sync::queue_property(
        &mut store,
        tasks_sync::ObservedTask {
            account_id: &account,
            list_id: &destination,
            resource_url: &moved.url,
            expected_etag: &moved.etag,
        },
        tasks_sync::PropertyChange::Move(source.clone()),
    )
    .unwrap();
    let result =
        tasks_sync::sync_list_properties(&mut store, &account, &destination, true, &password)
            .unwrap();
    assert_eq!(result.confirmed, 1);
    assert!(store.property_drafts(&destination).unwrap().is_empty());
    let latest = store
        .observed_remote_resources(&source)
        .unwrap()
        .into_iter()
        .find(|r| {
            tasks_ical::parse_resource(&r.icalendar).unwrap()[0]
                .summary
                .as_deref()
                == Some("Direct edit task")
        })
        .unwrap();
    tasks_sync::queue_property(
        &mut store,
        tasks_sync::ObservedTask {
            account_id: &account,
            list_id: &source,
            resource_url: &latest.url,
            expected_etag: &latest.etag,
        },
        tasks_sync::PropertyChange::Edit(tasks_ical::TaskEdit::Location("Local".into())),
    )
    .unwrap();
    let changed = tasks_ical::edit_task(
        &latest.icalendar,
        &tasks_ical::TaskEdit::Location("Elsewhere".into()),
    )
    .unwrap();
    let collection = store.remote_list_url(&account, &source).unwrap();
    client
        .update_resource(&collection, &latest.url, &latest.etag, &changed)
        .unwrap();
    assert_eq!(
        tasks_sync::sync_list_properties(&mut store, &account, &source, true, &password)
            .unwrap()
            .unresolved,
        1
    );
    assert!(store.property_drafts(&source).unwrap()[0].blocked);
    assert_eq!(
        client
            .read_resource(&collection, &latest.url)
            .unwrap()
            .unwrap()
            .icalendar,
        changed
    );
}
