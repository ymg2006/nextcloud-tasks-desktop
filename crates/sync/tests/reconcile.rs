use chrono::{TimeZone, Utc};
use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};
use tasks_core::Store;
use tasks_sync::ReconciliationOutcome;

fn run_case(mode: &'static str) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mut store = Store::in_memory().unwrap();
    let account = store.create_account(&origin, "alice").unwrap();
    let list = store
        .register_remote_list(&account, &format!("{origin}/tasks/"), "Tasks")
        .unwrap();
    let task = store.create_task(&list, "Original").unwrap();
    let operation = store.pending_mutations(&account).unwrap()[0].id.clone();
    store.set_task(&task, "Later edit", true).unwrap();
    let stamp = Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap();
    let attempt =
        tasks_sync::prepare_local_creation(&mut store, &account, &operation, true, stamp).unwrap();
    store.begin_upload(&account, &operation).unwrap();
    store.mark_upload_unknown(&account, &operation).unwrap();
    let worker = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut bytes = [0; 4096];
        let n = stream.read(&mut bytes).unwrap();
        assert!(String::from_utf8_lossy(&bytes[..n]).starts_with("GET /tasks/"));
        if mode == "missing" {
            stream
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
        } else {
            let body = if mode == "matching" || mode == "batch_matching" {
                attempt.body
            } else {
                b"different remote body".to_vec()
            };
            write!(stream, "HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
            stream.write_all(&body).unwrap();
        }
    });
    let result = if mode == "batch_matching" {
        let report =
            tasks_sync::sync_list_creations(&mut store, &account, &list, true, "app-password")
                .unwrap();
        assert_eq!(report.confirmed, 1);
        ReconciliationOutcome::Confirmed
    } else {
        tasks_sync::reconcile_unknown_creation(
            &mut store,
            &account,
            &operation,
            true,
            "app-password".into(),
        )
        .unwrap()
    };
    match mode {
        "matching" | "batch_matching" => {
            assert_eq!(result, ReconciliationOutcome::Confirmed);
            assert_eq!(
                store.upload_attempt(&account, &operation).unwrap().state,
                "acknowledged"
            );
            assert_eq!(store.pending_count().unwrap(), 1);
        }
        "different" => {
            assert_eq!(result, ReconciliationOutcome::RemoteDiffers);
            assert_eq!(
                store.upload_attempt(&account, &operation).unwrap().state,
                "unknown"
            );
            assert_eq!(
                store.remote_resource_versions(&list).unwrap()[0].icalendar,
                b"different remote body"
            );
            assert_eq!(store.pending_count().unwrap(), 2);
            let conflicts = store.conflicts(&account).unwrap();
            assert_eq!(conflicts.len(), 1);
            assert_eq!(conflicts[0].operation_id, operation);
            assert!(String::from_utf8_lossy(&conflicts[0].local_body).contains("SUMMARY:Original"));
            assert_eq!(conflicts[0].remote_body, b"different remote body");
            assert!(
                store
                    .pending_mutations(&account)
                    .unwrap()
                    .iter()
                    .any(|m| m.id == operation && m.state == "conflict")
            );
        }
        "missing" => {
            assert_eq!(result, ReconciliationOutcome::Missing);
            assert_eq!(
                store.upload_attempt(&account, &operation).unwrap().state,
                "unknown"
            );
            assert!(store.begin_upload(&account, &operation).is_err());
        }
        _ => unreachable!(),
    }
    assert_eq!(store.tasks(&list).unwrap()[0].title, "Later edit");
    worker.join().unwrap();
}

#[test]
fn identical_readback_acknowledges_creation() {
    run_case("matching");
}
#[test]
fn divergent_readback_preserves_both_sides() {
    run_case("different");
}
#[test]
fn absent_readback_stays_unknown() {
    run_case("missing");
}

#[test]
fn batch_verifies_uncertain_creation_with_later_edit() {
    run_case("batch_matching");
}
