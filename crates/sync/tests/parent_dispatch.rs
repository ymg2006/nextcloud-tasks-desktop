use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};
use tasks_core::{RemoteResource, Store};

fn run_case(mode: &'static str) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let collection = format!("{origin}/home/tasks/");
    let parent = RemoteResource { url: format!("{collection}parent.ics"), etag: "\"old\"".into(), icalendar: b"BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:parent@example.test\r\nSUMMARY:Parent\r\nEND:VTODO\r\nEND:VCALENDAR\r\n".to_vec() };
    let mut store = Store::in_memory().unwrap();
    let account = store.create_account(&origin, "alice").unwrap();
    let list = store
        .register_discovered_lists(
            &account,
            &[(collection.as_str(), "Tasks", Some(true), Some(true))],
        )
        .unwrap()
        .remove(0);
    store
        .record_remote_inventory(&account, &list, std::slice::from_ref(&parent))
        .unwrap();
    let child = tasks_sync::queue_remote_subtask(
        &mut store,
        &account,
        &list,
        &parent.url,
        &parent.etag,
        "parent@example.test",
        "Child",
    )
    .unwrap();
    let op = store
        .pending_mutations(&account)
        .unwrap()
        .into_iter()
        .find(|q| q.entity_id == child)
        .unwrap()
        .id;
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
                "<d:resourcetype><c:calendar/></d:resourcetype><d:displayname>Tasks</d:displayname><c:supported-calendar-component-set><c:comp name=\"VTODO\"/></c:supported-calendar-component-set><a:calendar-color>#ffffff</a:calendar-color><d:current-user-privilege-set><d:privilege><d:bind/></d:privilege></d:current-user-privilege-set>",
            ),
        ];
        let count = if mode == "success" { 5 } else { 4 };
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
            let text = String::from_utf8_lossy(&request);
            if let Some(body) = reply {
                assert!(text.starts_with("PROPFIND "));
                write!(stream, "HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            } else if index == 3 {
                assert!(text.starts_with("GET /home/tasks/parent.ics "));
                if mode == "missing" {
                    stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                } else {
                    let uid = if mode == "changed" {
                        "different@example.test"
                    } else {
                        "parent@example.test"
                    };
                    let body = format!(
                        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VTODO\r\nUID:{uid}\r\nSUMMARY:Parent\r\nEND:VTODO\r\nEND:VCALENDAR\r\n"
                    );
                    write!(stream, "HTTP/1.1 200 OK\r\nETag: \"fresh\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
                }
            } else {
                assert!(text.starts_with("PUT /home/tasks/"));
                assert!(text.contains("RELATED-TO;RELTYPE=PARENT:parent@example.test"));
                stream.write_all(b"HTTP/1.1 201 Created\r\nETag: \"created\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            }
        }
    });
    let batch =
        tasks_sync::sync_list_creations(&mut store, &account, &list, true, "fixture").unwrap();
    if mode == "success" {
        assert_eq!(batch.confirmed, 1);
        assert_eq!(store.pending_count().unwrap(), 0);
    } else {
        assert_eq!(batch.unresolved, 1);
        assert_eq!(
            store.upload_attempt(&account, &op).unwrap().state,
            "prepared"
        );
        assert_eq!(store.pending_count().unwrap(), 1);
    }
    worker.join().unwrap();
}

#[test]
fn missing_parent_never_sends_child() {
    run_case("missing");
}
#[test]
fn replaced_parent_never_sends_child() {
    run_case("changed");
}
#[test]
fn matching_live_parent_allows_conditional_child_create() {
    run_case("success");
}
