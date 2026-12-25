use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};
use tasks_core::{RemoteResource, Store};

#[test]
fn downloads_and_persists_raw_resource_without_touching_local_queue() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let worker = thread::spawn(move || {
        let report = "<d:multistatus xmlns:d=\"DAV:\"><d:response><d:href>/tasks/a.ics</d:href><d:propstat><d:prop><d:getetag>&quot;v1&quot;</d:getetag></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>";
        let ical = "BEGIN:VCALENDAR\r\nX-EXAMPLE:value\r\nEND:VCALENDAR\r\n";
        for index in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = [0; 8192];
            assert!(stream.read(&mut request).unwrap() > 0);
            let (status, etag, body) = if index == 0 {
                ("207 Multi-Status", "", report)
            } else {
                ("200 OK", "ETag: \"v1\"\r\n", ical)
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\n{etag}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let mut store = Store::in_memory().unwrap();
    let account = store.create_account(&origin, "alice").unwrap();
    let list = store
        .register_remote_list(&account, &format!("{origin}/tasks/"), "Tasks")
        .unwrap();
    store.create_task(&list, "Local").unwrap();
    assert_eq!(
        tasks_sync::capture_remote_tasks(&mut store, &account, &list, true, "app-password".into())
            .unwrap(),
        1
    );
    assert_eq!(
        store.remote_resource_versions(&list).unwrap()[0].icalendar,
        b"BEGIN:VCALENDAR\r\nX-EXAMPLE:value\r\nEND:VCALENDAR\r\n"
    );
    assert_eq!(store.tasks(&list).unwrap()[0].title, "Local");
    assert_eq!(store.pending_count().unwrap(), 1);
    worker.join().unwrap();
}

#[test]
fn projects_captured_tasks_without_discarding_invalid_resources() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store
        .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
        .unwrap();
    let valid = RemoteResource { url:"https://example.test/tasks/a.ics".into(), etag:"v1".into(), icalendar:b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Hello\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
    let invalid = RemoteResource {
        url: "https://example.test/tasks/b.ics".into(),
        etag: "v1".into(),
        icalendar: b"bad".to_vec(),
    };
    store
        .record_remote_resources(&account, &list, &[valid, invalid.clone()])
        .unwrap();
    let views = tasks_sync::captured_tasks(&store, &list).unwrap();
    assert_eq!(views.len(), 2);
    assert_eq!(
        views[0].tasks.as_ref().unwrap()[0].summary.as_deref(),
        Some("Hello")
    );
    assert!(views[1].tasks.is_err());
    assert_eq!(store.current_remote_resources(&list).unwrap()[1], invalid);
}
