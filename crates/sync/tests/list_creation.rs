use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
};
use tasks_core::Store;
use tasks_sync::CreationOutcome;

#[test]
fn lost_list_creation_response_is_not_sent_twice() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let worker = thread::spawn(move || {
        let replies = [
            "<d:current-user-principal><d:href>/principal/</d:href></d:current-user-principal>",
            "<c:calendar-home-set><d:href>/home/</d:href></c:calendar-home-set>",
        ];
        for reply in replies {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 8192];
            assert!(stream.read(&mut request).unwrap() > 0);
            let body = format!(
                "<d:multistatus xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\"><d:response><d:href>/</d:href><d:propstat><d:prop>{reply}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"
            );
            write!(
                stream,
                "HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        }
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 8192];
        assert!(stream.read(&mut request).unwrap() > 0);
        // Drop the connection after receiving the write; its outcome is unknown.
    });
    let mut store = Store::in_memory().unwrap();
    let account = store.create_account(&origin, "alice").unwrap();
    let list = store.create_list(&account, "Offline").unwrap();
    store.create_task(&list, "Local task").unwrap();
    let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
    assert_eq!(
        tasks_sync::sync_list_creation(&mut store, &account, &operation, true, "fixture".into())
            .unwrap(),
        CreationOutcome::NeedsReconciliation
    );
    worker.join().unwrap();
    assert_eq!(
        store.upload_attempt(&account, &operation).unwrap().state,
        "unknown"
    );
    assert_eq!(
        tasks_sync::sync_list_creation(&mut store, &account, &operation, true, "fixture".into())
            .unwrap(),
        CreationOutcome::NeedsReconciliation
    );
    assert_eq!(store.tasks(&list).unwrap()[0].title, "Local task");
}

#[test]
fn unknown_collection_requires_fresh_matching_observation_and_user_confirmation() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mut store = Store::in_memory().unwrap();
    let account = store.create_account(&origin, "alice").unwrap();
    let list = store.create_list(&account, "Offline").unwrap();
    store.create_task(&list, "Local task").unwrap();
    let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
    let path = format!("/home/{list}/");
    let url = format!("{origin}{path}");
    store
        .prepare_list_creation(&account, &operation, &url, b"request")
        .unwrap();
    store.begin_upload(&account, &operation).unwrap();
    store.mark_upload_unknown(&account, &operation).unwrap();
    let worker = thread::spawn(move || {
        for round in 0..3 {
            for step in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 8192];
                let n = stream.read(&mut request).unwrap();
                assert!(String::from_utf8_lossy(&request[..n]).starts_with("PROPFIND "));
                let (href, props) = match step {
                    0 => ("/remote.php/dav/".to_owned(), "<d:current-user-principal><d:href>/principal/</d:href></d:current-user-principal>".to_owned()),
                    1 => ("/principal/".to_owned(), "<c:calendar-home-set><d:href>/home/</d:href></c:calendar-home-set>".to_owned()),
                    _ => (path.clone(), format!("<d:resourcetype><c:calendar/></d:resourcetype><d:displayname>{}</d:displayname><c:supported-calendar-component-set><c:comp name=\"VTODO\"/></c:supported-calendar-component-set><a:calendar-color>#ffffff</a:calendar-color><d:current-user-privilege-set><d:privilege><d:bind/></d:privilege></d:current-user-privilege-set>", if round == 1 { "Changed" } else { "Observed" })),
                };
                let body = format!(
                    "<d:multistatus xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\" xmlns:a=\"http://apple.com/ns/ical/\"><d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"
                );
                write!(stream, "HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            }
        }
    });
    let observed = tasks_sync::inspect_unknown_list_creation(
        &store,
        &account,
        &operation,
        true,
        "fixture".into(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(observed.display_name.as_deref(), Some("Observed"));
    assert!(matches!(
        tasks_sync::confirm_unknown_list_creation(
            &mut store,
            &account,
            &operation,
            true,
            "fixture".into(),
            &observed
        ),
        Err(tasks_sync::Error::ObservationChanged)
    ));
    assert!(store.lists(&account).unwrap()[0].local_only);
    tasks_sync::confirm_unknown_list_creation(
        &mut store,
        &account,
        &operation,
        true,
        "fixture".into(),
        &observed,
    )
    .unwrap();
    assert!(!store.lists(&account).unwrap()[0].local_only);
    assert_eq!(store.tasks(&list).unwrap()[0].title, "Local task");
    worker.join().unwrap();
}

#[test]
fn missing_list_retry_rechecks_before_queuing_and_preserves_attempt() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mut store = Store::in_memory().unwrap();
    let account = store.create_account(&origin, "alice").unwrap();
    let list = store.create_list(&account, "Offline").unwrap();
    let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
    let path = format!("/home/{list}/");
    store
        .prepare_list_creation(&account, &operation, &format!("{origin}{path}"), b"request")
        .unwrap();
    store.begin_upload(&account, &operation).unwrap();
    store.mark_upload_unknown(&account, &operation).unwrap();
    let worker = thread::spawn(move || {
        for round in 0..3 {
            for step in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 8192];
                let n = stream.read(&mut request).unwrap();
                assert!(String::from_utf8_lossy(&request[..n]).starts_with("PROPFIND "));
                let (href, props) = match step {
                    0 => ("/remote.php/dav/".to_owned(), "<d:current-user-principal><d:href>/principal/</d:href></d:current-user-principal>".to_owned()),
                    1 => ("/principal/".to_owned(), "<c:calendar-home-set><d:href>/home/</d:href></c:calendar-home-set>".to_owned()),
                    _ if round == 1 => (path.clone(), "<d:resourcetype><c:calendar/></d:resourcetype><d:displayname>Appeared</d:displayname><c:supported-calendar-component-set><c:comp name=\"VTODO\"/></c:supported-calendar-component-set><a:calendar-color>#ffffff</a:calendar-color><d:current-user-privilege-set><d:privilege><d:bind/></d:privilege></d:current-user-privilege-set>".to_owned()),
                    _ => ("/home/".to_owned(), "<d:resourcetype><d:collection/></d:resourcetype>".to_owned()),
                };
                let body = format!(
                    "<d:multistatus xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\" xmlns:a=\"http://apple.com/ns/ical/\"><d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"
                );
                write!(stream, "HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            }
        }
    });
    assert!(
        tasks_sync::inspect_unknown_list_creation(
            &store,
            &account,
            &operation,
            true,
            "fixture".into()
        )
        .unwrap()
        .is_none()
    );
    assert!(matches!(
        tasks_sync::retry_missing_list_creation(
            &mut store,
            &account,
            &operation,
            true,
            "fixture".into()
        ),
        Err(tasks_sync::Error::ObservationChanged)
    ));
    assert_eq!(
        store.upload_attempt(&account, &operation).unwrap().state,
        "unknown"
    );
    let new_id = tasks_sync::retry_missing_list_creation(
        &mut store,
        &account,
        &operation,
        true,
        "fixture".into(),
    )
    .unwrap();
    assert_ne!(new_id, operation);
    assert_eq!(
        store.upload_attempt(&account, &operation).unwrap().state,
        "unknown"
    );
    assert_eq!(store.pending_mutations(&account).unwrap()[0].id, new_id);
    worker.join().unwrap();
}
