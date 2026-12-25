use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};
use tasks_core::{RemoteResource, Store};
use tasks_sync::SummaryOutcome;

fn run_case(mode: &'static str, completion: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let base = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:one\r\nSUMMARY:base\r\nX-SERVER:old\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";
    let remote = if mode == "conflict" && completion {
        base.replace(
            "SUMMARY:base",
            "SUMMARY:base\r\nSTATUS:IN-PROCESS\r\nPERCENT-COMPLETE:40",
        )
    } else if mode == "conflict" {
        base.replace("SUMMARY:base", "SUMMARY:server")
    } else {
        base.replace("X-SERVER:old", "X-SERVER:new")
    };
    let mut store = Store::in_memory().unwrap();
    let account = store.create_account(&origin, "alice").unwrap();
    let collection = format!("{origin}/home/tasks/");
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
        icalendar: base.as_bytes().to_vec(),
    };
    store
        .record_remote_inventory(&account, &list, std::slice::from_ref(&resource))
        .unwrap();
    if completion {
        use chrono::TimeZone;
        let time = chrono::Utc
            .with_ymd_and_hms(2026, 12, 16, 12, 0, 0)
            .unwrap();
        tasks_sync::queue_remote_completion(
            &mut store,
            &account,
            &list,
            &resource.url,
            &resource.etag,
            None,
            Some(time),
        )
        .unwrap();
    } else {
        tasks_sync::queue_remote_summary(
            &mut store,
            &account,
            &list,
            &resource.url,
            &resource.etag,
            None,
            "local",
        )
        .unwrap();
    }
    let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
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
                "<d:resourcetype><c:calendar/></d:resourcetype><d:displayname>Tasks</d:displayname><c:supported-calendar-component-set><c:comp name=\"VTODO\"/></c:supported-calendar-component-set><a:calendar-color>#ffffff</a:calendar-color><d:current-user-privilege-set><d:privilege><d:write-content/></d:privilege></d:current-user-privilege-set>",
            ),
        ];
        let count = if mode == "conflict" { 4 } else { 5 };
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
                write!(stream, "HTTP/1.1 200 OK\r\nETag: \"remote\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", remote.len(), remote).unwrap();
            } else {
                let text = String::from_utf8_lossy(&request);
                assert!(text.to_ascii_lowercase().contains("if-match: \"remote\""));
                if completion {
                    assert!(text.contains("SUMMARY:base"));
                    assert!(text.contains("STATUS:COMPLETED"));
                    assert!(text.contains("COMPLETED:20261216T120000Z"));
                } else {
                    assert!(text.contains("SUMMARY:local"));
                }
                assert!(text.contains("X-SERVER:new"));
                if mode == "success" {
                    stream.write_all(b"HTTP/1.1 204 No Content\r\nETag: \"written\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                }
            }
        }
    });
    let outcome = if completion {
        tasks_sync::sync_completion_update(
            &mut store,
            &account,
            &operation,
            true,
            "app-password".into(),
        )
    } else {
        tasks_sync::sync_summary_update(
            &mut store,
            &account,
            &operation,
            true,
            "app-password".into(),
        )
    }
    .unwrap();
    match mode {
        "success" => {
            assert_eq!(outcome, SummaryOutcome::Confirmed);
            assert_eq!(store.pending_count().unwrap(), 0);
            if completion {
                assert!(store.remote_completion_drafts(&list).unwrap().is_empty());
            } else {
                assert!(store.remote_summary_drafts(&list).unwrap().is_empty());
            }
        }
        "conflict" => {
            assert_eq!(outcome, SummaryOutcome::Conflict);
            assert_eq!(store.conflicts(&account).unwrap().len(), 1);
            if completion {
                assert_eq!(store.remote_completion_drafts(&list).unwrap().len(), 1);
            } else {
                assert_eq!(store.remote_summary_drafts(&list).unwrap().len(), 1);
            }
        }
        "lost" => {
            assert_eq!(outcome, SummaryOutcome::NeedsVerification);
            assert_eq!(
                store.upload_attempt(&account, &operation).unwrap().state,
                "unknown"
            );
            if completion {
                assert_eq!(store.remote_completion_drafts(&list).unwrap().len(), 1);
            } else {
                assert_eq!(store.remote_summary_drafts(&list).unwrap().len(), 1);
            }
        }
        _ => unreachable!(),
    }
    worker.join().unwrap();
}

#[test]
fn conditional_update_merges_remote_properties() {
    run_case("success", false);
}
#[test]
fn divergent_titles_are_recorded_as_conflicts() {
    run_case("conflict", false);
}
#[test]
fn lost_update_response_remains_unknown() {
    run_case("lost", false);
}

#[test]
fn completion_update_preserves_remote_title() {
    run_case("success", true);
}
#[test]
fn completion_progress_conflict_is_retained() {
    run_case("conflict", true);
}
#[test]
fn completion_lost_response_stays_unknown() {
    run_case("lost", true);
}
