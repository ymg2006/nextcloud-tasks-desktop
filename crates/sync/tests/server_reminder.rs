use chrono::TimeZone;
use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};
use tasks_core::{RemoteResource, Store};

fn run(mode: &str) {
    let stale = mode == "stale";
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let collection = format!("{origin}/home/tasks/");
    let body = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Task\r\nX-KEEP:yes\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
    let mut store = Store::in_memory().unwrap();
    let account = store.create_account(&origin, "alice").unwrap();
    let list = store
        .register_discovered_lists(
            &account,
            &[(collection.as_str(), "Tasks", Some(true), Some(true))],
        )
        .unwrap()
        .remove(0);
    let resource = RemoteResource {
        url: format!("{collection}a.ics"),
        etag: "\"base\"".into(),
        icalendar: body.as_bytes().to_vec(),
    };
    store
        .record_remote_inventory(&account, &list, std::slice::from_ref(&resource))
        .unwrap();
    let id = tasks_sync::queue_server_reminder(
        &mut store,
        tasks_sync::ServerReminderRequest {
            account_id: &account,
            list_id: &list,
            resource_url: &resource.url,
            expected_etag: &resource.etag,
            expected_uid: "one",
            at: Some(
                chrono::Utc
                    .with_ymd_and_hms(2026, 12, 31, 12, 0, 0)
                    .unwrap(),
            ),
            allow_http: true,
        },
    )
    .unwrap();
    let response_mode = mode.to_owned();
    let worker = thread::spawn(move || {
        let head = "<d:multistatus xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\" xmlns:a=\"http://apple.com/ns/ical/\">";
        let wrap = |href: &str, props: &str| {
            format!(
                "{head}<d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"
            )
        };
        let mut replies = [
            wrap(
                "/remote.php/dav/",
                "<d:current-user-principal><d:href>/principal/</d:href></d:current-user-principal>",
            ),
            wrap(
                "/principal/",
                "<c:calendar-home-set><d:href>/home/</d:href></c:calendar-home-set>",
            ),
            wrap(
                "/home/tasks/",
                "<d:resourcetype><c:calendar/></d:resourcetype><d:displayname>Tasks</d:displayname><c:supported-calendar-component-set><c:comp name=\"VTODO\"/></c:supported-calendar-component-set><a:calendar-color>#ffffff</a:calendar-color><d:current-user-privilege-set><d:privilege><d:write-content/></d:privilege></d:current-user-privilege-set>",
            ),
        ];
        if response_mode == "permission" {
            replies[2] = replies[2].replace("<d:write-content/>", "<d:read/>");
        }
        for index in 0..if response_mode == "permission" {
            3
        } else if stale {
            4
        } else {
            5
        } {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut buf = [0; 4096];
            loop {
                let n = stream.read(&mut buf).unwrap();
                assert!(n > 0);
                request.extend_from_slice(&buf[..n]);
                if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    let header = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                    let len = header
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if request.len() >= end + 4 + len {
                        break;
                    }
                }
            }
            if let Some(reply) = replies.get(index) {
                write!(stream, "HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", reply.len(), reply).unwrap();
            } else if index == 3 {
                let etag = if stale { "\"changed\"" } else { "\"base\"" };
                write!(stream, "HTTP/1.1 200 OK\r\nETag: {etag}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            } else {
                let text = String::from_utf8_lossy(&request);
                assert!(text.to_ascii_lowercase().contains("if-match: \"base\""));
                assert!(text.contains("TRIGGER;VALUE=DATE-TIME:20261231T120000Z"));
                assert!(text.contains("X-KEEP:yes"));
                let reply: &[u8] = match response_mode.as_str() { "rejected" => b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", "uncertain" => b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", "disconnect" => b"", _ => b"HTTP/1.1 204 No Content\r\nETag: \"written\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n" };
                stream.write_all(reply).unwrap();
            }
        }
    });
    let result = tasks_sync::process_server_reminder(
        &mut store,
        &account,
        &list,
        &id,
        true,
        "password".into(),
    );
    if mode == "permission" {
        assert!(matches!(result, Err(tasks_sync::Error::NoWritePermission)));
        assert_eq!(
            store.server_reminder_drafts(&list).unwrap()[0].state,
            "pending"
        );
    } else {
        let expected = match mode {
            "stale" => tasks_sync::CreationOutcome::Conflict,
            "rejected" => tasks_sync::CreationOutcome::Rejected(403),
            "uncertain" | "disconnect" => tasks_sync::CreationOutcome::NeedsReconciliation,
            _ => tasks_sync::CreationOutcome::Confirmed,
        };
        assert_eq!(result.unwrap(), expected);
    }
    if matches!(mode, "rejected" | "uncertain" | "disconnect") {
        assert_eq!(
            store.server_reminder_drafts(&list).unwrap()[0].state,
            "unknown"
        );
    }
    worker.join().unwrap();
}

#[test]
fn writes_only_against_observed_version() {
    run("success");
}
#[test]
fn changed_server_version_is_not_written() {
    run("stale");
}
#[test]
fn rejected_write_is_reported() {
    run("rejected");
}
#[test]
fn missing_receipt_etag_requires_inspection() {
    run("uncertain");
}
#[test]
fn disconnected_write_requires_inspection() {
    run("disconnect");
}
#[test]
fn revoked_permission_retains_pending_request() {
    run("permission");
}

fn review_unknown(mode: &str) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let collection = format!("{origin}/home/tasks/");
    let mut store = Store::in_memory().unwrap();
    let account = store.create_account(&origin, "alice").unwrap();
    let list = store
        .register_discovered_lists(
            &account,
            &[(collection.as_str(), "Tasks", Some(true), Some(true))],
        )
        .unwrap()
        .remove(0);
    let resource = RemoteResource { url: format!("{collection}a.ics"), etag: "\"base\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:Task\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
    store
        .record_remote_inventory(&account, &list, std::slice::from_ref(&resource))
        .unwrap();
    let request = tasks_sync::ServerReminderRequest {
        account_id: &account,
        list_id: &list,
        resource_url: &resource.url,
        expected_etag: &resource.etag,
        expected_uid: "one",
        at: None,
        allow_http: true,
    };
    let id = tasks_sync::queue_server_reminder(&mut store, request).unwrap();
    store
        .prepare_server_reminder(&account, &id, b"sent bytes")
        .unwrap();
    store.begin_upload(&account, &id).unwrap();
    store.mark_upload_unknown(&account, &id).unwrap();
    let mode_owned = mode.to_owned();
    let worker = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0; 4096];
        let n = stream.read(&mut buffer).unwrap();
        assert!(String::from_utf8_lossy(&buffer[..n]).starts_with("GET "));
        let body = if mode_owned == "different" {
            "different bytes"
        } else {
            "sent bytes"
        };
        let etag = if mode_owned == "weak" {
            "W/\"v2\""
        } else {
            "\"v2\""
        };
        write!(stream, "HTTP/1.1 200 OK\r\nETag: {etag}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    });
    let result = tasks_sync::process_server_reminder(
        &mut store,
        &account,
        &list,
        &id,
        true,
        "password".into(),
    );
    match mode {
        "same" => {
            assert_eq!(result.unwrap(), tasks_sync::CreationOutcome::Confirmed);
            assert!(store.server_reminder_drafts(&list).unwrap().is_empty());
        }
        "different" => {
            assert_eq!(result.unwrap(), tasks_sync::CreationOutcome::Conflict);
            assert_eq!(
                store.server_reminder_drafts(&list).unwrap()[0].state,
                "conflict"
            );
        }
        _ => {
            assert!(result.is_err());
            assert_eq!(
                store.server_reminder_drafts(&list).unwrap()[0].state,
                "unknown"
            );
        }
    }
    worker.join().unwrap();
}

#[test]
fn unknown_exact_readback_is_confirmed_without_put() {
    review_unknown("same");
}
#[test]
fn unknown_different_readback_is_retained_for_review() {
    review_unknown("different");
}
#[test]
fn unknown_weak_etag_cannot_confirm() {
    review_unknown("weak");
}
