use chrono::{TimeZone, Utc};
use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};
use tasks_core::Store;
use tasks_sync::CreationOutcome;

fn run_case(mode: &'static str) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let worker = thread::spawn(move || {
        let head = "<d:multistatus xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\" xmlns:a=\"http://apple.com/ns/ical/\">";
        let wrap = |href: &str, props: &str| {
            format!(
                "{head}<d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"
            )
        };
        let privileges = if mode == "denied" {
            "<d:read/>"
        } else {
            "<d:bind/>"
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
                &format!(
                    "<d:resourcetype><c:calendar/></d:resourcetype><d:displayname>Tasks</d:displayname><c:supported-calendar-component-set><c:comp name=\"VTODO\"/></c:supported-calendar-component-set><a:calendar-color>#ffffff</a:calendar-color><d:current-user-privilege-set><d:privilege>{privileges}</d:privilege></d:current-user-privilege-set>"
                ),
            ),
        ];
        let count = if mode == "denied" { 3 } else { 4 };
        for reply in replies
            .iter()
            .map(Some)
            .chain(std::iter::once(None))
            .take(count)
        {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 4096];
            loop {
                let n = stream.read(&mut buffer).unwrap();
                assert!(n > 0);
                request.extend_from_slice(&buffer[..n]);
                if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                    let len = head
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length:")
                                .and_then(|s| s.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if request.len() >= end + 4 + len {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
            if let Some(body) = reply {
                assert!(text.starts_with("propfind "));
                write!(stream, "HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            } else {
                assert!(text.starts_with("put /home/tasks/"));
                assert!(text.contains("if-none-match: *"));
                assert!(text.contains(if mode == "offline" {
                    "summary:changed"
                } else {
                    "summary:original"
                }));
                if mode == "offline" {
                    assert!(text.contains("status:completed"));
                    assert!(text.contains("priority:3"));
                    assert!(text.contains("due;value=date:20261231"));
                    assert!(text.contains("description:offline\\nnotes"));
                }
                match mode {
                    "success" | "batch" | "offline" => stream.write_all(b"HTTP/1.1 201 Created\r\nETag: \"v1\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap(),
                    "conflict" => stream.write_all(b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap(),
                    "lost" => {},
                    _ => unreachable!(),
                }
            }
        }
    });
    let mut store = Store::in_memory().unwrap();
    let account = store.create_account(&origin, "alice").unwrap();
    let list = if mode == "offline" {
        store.create_list(&account, "Tasks").unwrap()
    } else {
        store
            .register_remote_list(&account, &format!("{origin}/home/tasks/"), "Tasks")
            .unwrap()
    };
    let task = store.create_task(&list, "Original").unwrap();
    if mode == "offline" {
        store
            .set_local_task_title(&task, "Original", "Changed")
            .unwrap();
        store.set_local_task_completion(&task, false, true).unwrap();
        store.set_local_task_priority(&task, 0, 3).unwrap();
        store
            .set_unsent_task_due_date(&task, None, Some("2026-12-31"))
            .unwrap();
        store
            .set_unsent_task_description(&task, "", "offline\nnotes")
            .unwrap();
        let list_op = store
            .pending_mutations(&account)
            .unwrap()
            .into_iter()
            .find(|q| q.kind == "create_list")
            .unwrap()
            .id;
        store
            .prepare_list_creation(
                &account,
                &list_op,
                &format!("{origin}/home/tasks/"),
                b"request",
            )
            .unwrap();
        store.begin_upload(&account, &list_op).unwrap();
        store.acknowledge_list_creation(&account, &list_op).unwrap();
    }
    let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
    if mode != "batch" && mode != "offline" {
        store.set_task(&task, "Later edit", true).unwrap();
    }
    store.record_remote_inventory(&account, &list, &[]).unwrap();
    let stamp = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
    let result = if mode == "batch" || mode == "offline" {
        let report =
            tasks_sync::sync_list_creations(&mut store, &account, &list, true, "app-password")
                .unwrap();
        assert_eq!(report.confirmed, 1);
        assert_eq!(report.unresolved, 0);
        Ok(CreationOutcome::Confirmed)
    } else {
        tasks_sync::dispatch_local_creation(
            &mut store,
            &account,
            &operation,
            true,
            "app-password".into(),
            stamp,
        )
    };
    match mode {
        "success" | "batch" | "offline" => {
            assert_eq!(result.unwrap(), CreationOutcome::Confirmed);
            if mode != "offline" {
                assert_eq!(
                    store.upload_attempt(&account, &operation).unwrap().state,
                    "acknowledged"
                );
            }
            assert_eq!(
                store.pending_count().unwrap(),
                if mode == "batch" || mode == "offline" {
                    0
                } else {
                    1
                }
            );
            assert_eq!(store.remote_resource_versions(&list).unwrap().len(), 1);
            assert_eq!(store.observed_remote_resources(&list).unwrap().len(), 1);
        }
        "denied" => {
            assert!(matches!(result, Err(tasks_sync::Error::NoCreatePermission)));
            assert_eq!(
                store.upload_attempt(&account, &operation).unwrap().state,
                "prepared"
            );
        }
        "conflict" | "lost" => {
            assert_eq!(
                result.unwrap(),
                if mode == "conflict" {
                    CreationOutcome::Conflict
                } else {
                    CreationOutcome::NeedsReconciliation
                }
            );
            assert_eq!(
                store.upload_attempt(&account, &operation).unwrap().state,
                "unknown"
            );
            assert_eq!(store.pending_count().unwrap(), 2);
            assert!(store.begin_upload(&account, &operation).is_err());
        }
        _ => unreachable!(),
    }
    assert_eq!(
        store.tasks(&list).unwrap()[0].title,
        if mode == "offline" {
            "Changed"
        } else if mode == "batch" {
            "Original"
        } else {
            "Later edit"
        }
    );
    worker.join().unwrap();
}

#[test]
fn confirmed_create_preserves_later_edits() {
    run_case("success");
}
#[test]
fn permission_is_checked_before_upload() {
    run_case("denied");
}
#[test]
fn conflict_is_not_retried() {
    run_case("conflict");
}
#[test]
fn lost_response_is_not_retried() {
    run_case("lost");
}

#[test]
fn batch_uploads_and_exposes_confirmed_creation() {
    run_case("batch");
}

#[test]
fn offline_list_edits_are_uploaded_with_the_first_task_creation() {
    run_case("offline");
}

#[test]
fn batch_does_not_send_creation_with_later_edit_or_delete() {
    let mut store = Store::in_memory().unwrap();
    let account = store
        .create_account("https://example.test/", "alice")
        .unwrap();
    let list = store
        .register_remote_list(&account, "https://example.test/tasks/", "Tasks")
        .unwrap();
    let task = store.create_task(&list, "Original").unwrap();
    store.set_task(&task, "Later", false).unwrap();
    let batch =
        tasks_sync::sync_list_creations(&mut store, &account, &list, false, "unused").unwrap();
    assert_eq!(batch.skipped, 1);
    assert_eq!(store.pending_count().unwrap(), 2);
}
