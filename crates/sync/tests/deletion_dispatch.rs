use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};
use tasks_core::{RemoteResource, Store};
use tasks_sync::SummaryOutcome;

fn run_case(mode: &'static str) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let base = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
    let changed = base.replace("SUMMARY:base", "SUMMARY:server");
    let mut store = Store::in_memory().unwrap();
    let account = store.create_account(&origin, "alice").unwrap();
    let collection = format!("{origin}/home/tasks/");
    let list = store
        .register_discovered_lists_with_delete(
            &account,
            &[(
                collection.as_str(),
                "Tasks",
                Some(true),
                Some(true),
                Some(true),
            )],
        )
        .unwrap()
        .remove(0);
    let item = RemoteResource {
        url: format!("{collection}a.ics"),
        etag: "\"base\"".into(),
        icalendar: base.as_bytes().to_vec(),
    };
    store
        .record_remote_inventory(&account, &list, std::slice::from_ref(&item))
        .unwrap();
    let operation =
        tasks_sync::queue_remote_deletion(&mut store, &account, &list, &item.url, &item.etag)
            .unwrap();
    let worker = thread::spawn(move || {
        let head = "<d:multistatus xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\" xmlns:a=\"http://apple.com/ns/ical/\">";
        let wrap = |href: &str, props: &str| {
            format!(
                "{head}<d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"
            )
        };
        let replies = [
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
                "<d:resourcetype><c:calendar/></d:resourcetype><d:displayname>Tasks</d:displayname><c:supported-calendar-component-set><c:comp name=\"VTODO\"/></c:supported-calendar-component-set><a:calendar-color>#fff</a:calendar-color><d:current-user-privilege-set><d:privilege><d:unbind/></d:privilege></d:current-user-privilege-set>",
            ),
        ];
        let count = if matches!(mode, "lost_then_missing" | "lost_then_unchanged") {
            6
        } else if matches!(mode, "conflict" | "missing") {
            4
        } else {
            5
        };
        for (index, reply) in replies
            .iter()
            .map(Some)
            .chain(std::iter::repeat(None))
            .take(count)
            .enumerate()
        {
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
            if let Some(body) = reply {
                write!(stream, "HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            } else if index == 3 {
                if mode == "missing" {
                    stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                } else {
                    let (etag, body) = if mode == "conflict" {
                        ("\"changed\"", changed.as_str())
                    } else {
                        ("\"base\"", base)
                    };
                    write!(stream, "HTTP/1.1 200 OK\r\nETag: {etag}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
                }
            } else if index == 5 {
                assert!(String::from_utf8_lossy(&request).starts_with("GET /home/tasks/a.ics"));
                if mode == "lost_then_missing" {
                    stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                } else {
                    write!(stream, "HTTP/1.1 200 OK\r\nETag: \"base\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", base.len(), base).unwrap();
                }
            } else {
                let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
                assert!(text.starts_with("delete /home/tasks/a.ics"));
                assert!(text.contains("if-match: \"base\""));
                if mode == "success" {
                    stream.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                }
            }
        }
    });
    let outcome = tasks_sync::sync_remote_deletion(
        &mut store,
        &account,
        &operation,
        true,
        "app-password".into(),
    )
    .unwrap();
    match mode {
        "success" => {
            assert_eq!(outcome, SummaryOutcome::Confirmed);
            assert_eq!(store.pending_count().unwrap(), 0);
            assert!(store.observed_remote_resources(&list).unwrap().is_empty());
            assert_eq!(store.remote_resource_versions(&list).unwrap().len(), 1);
        }
        "conflict" => {
            assert_eq!(outcome, SummaryOutcome::Conflict);
            assert_eq!(store.deletion_conflicts_for_list(&list).unwrap().len(), 1);
            assert_eq!(store.remote_deletion_drafts(&list).unwrap().len(), 1);
        }
        "missing" => {
            assert_eq!(outcome, SummaryOutcome::Missing);
            assert_eq!(
                store.remote_deletion_drafts(&list).unwrap()[0].state,
                "prepared"
            );
            store.cancel_remote_deletion(&account, &operation).unwrap();
        }
        "lost" | "lost_then_missing" | "lost_then_unchanged" => {
            assert_eq!(outcome, SummaryOutcome::NeedsVerification);
            assert_eq!(
                store.remote_deletion_drafts(&list).unwrap()[0].state,
                "unknown"
            );
            assert!(store.cancel_remote_deletion(&account, &operation).is_err());
            if mode == "lost_then_missing" {
                assert_eq!(
                    tasks_sync::sync_remote_deletion(
                        &mut store,
                        &account,
                        &operation,
                        true,
                        "app-password".into()
                    )
                    .unwrap(),
                    SummaryOutcome::Missing
                );
                let draft = store.remote_deletion_drafts(&list).unwrap().remove(0);
                assert_eq!(draft.state, "unknown");
                assert_eq!(draft.observation.unwrap().status, "missing");
                assert_eq!(store.pending_count().unwrap(), 1);
            } else if mode == "lost_then_unchanged" {
                assert_eq!(
                    tasks_sync::sync_remote_deletion(
                        &mut store,
                        &account,
                        &operation,
                        true,
                        "app-password".into()
                    )
                    .unwrap(),
                    SummaryOutcome::NeedsVerification
                );
                let draft = store.remote_deletion_drafts(&list).unwrap().remove(0);
                assert_eq!(draft.observation.unwrap().status, "unchanged");
                assert_eq!(store.pending_count().unwrap(), 1);
            }
        }
        _ => unreachable!(),
    }
    worker.join().unwrap();
}

#[test]
fn conditional_delete_acknowledges_success() {
    run_case("success");
}
#[test]
fn changed_server_task_becomes_conflict() {
    run_case("conflict");
}
#[test]
fn missing_server_task_is_not_assumed_deleted() {
    run_case("missing");
}
#[test]
fn lost_delete_response_is_not_retried() {
    run_case("lost");
}

#[test]
fn missing_readback_is_recorded_but_not_automatically_accepted() {
    run_case("lost_then_missing");
}

#[test]
fn unchanged_readback_is_recorded_without_blind_retry() {
    run_case("lost_then_unchanged");
}
