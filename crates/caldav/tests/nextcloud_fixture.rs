//! Opt-in interoperability test for a disposable loopback-only Nextcloud instance.
use tasks_auth::ServerUrl;
use tasks_caldav::{CalDav, WriteError};

// Collection deletion is deliberately confined to the uniquely named fixture
// calendars created by this test, including when an assertion fails.
struct ScratchCalendars {
    client: reqwest::blocking::Client,
    username: String,
    password: String,
    urls: Vec<String>,
}

impl ScratchCalendars {
    fn cleanup(&mut self) {
        for url in self.urls.drain(..) {
            let result = self
                .client
                .delete(&url)
                .basic_auth(&self.username, Some(&self.password))
                .send();
            if !matches!(result, Ok(ref response) if response.status().is_success() || response.status() == reqwest::StatusCode::NOT_FOUND)
            {
                eprintln!("failed to remove fixture calendar: {url}");
            }
        }
    }
}

impl Drop for ScratchCalendars {
    fn drop(&mut self) {
        self.cleanup();
    }
}

#[test]
#[ignore = "requires an explicitly configured disposable Nextcloud fixture"]
fn move_task_between_scratch_calendars() {
    assert_eq!(
        std::env::var("NEXTCLOUD_FIXTURE_DISPOSABLE").as_deref(),
        Ok("yes")
    );
    let url = std::env::var("NEXTCLOUD_FIXTURE_URL").unwrap();
    let parsed = url::Url::parse(&url).unwrap();
    assert_eq!(parsed.scheme(), "http");
    assert_eq!(parsed.host_str(), Some("127.0.0.1"));
    let username = std::env::var("NEXTCLOUD_FIXTURE_USERNAME").unwrap();
    let password = std::env::var("NEXTCLOUD_FIXTURE_PASSWORD").unwrap();
    let client = CalDav::new(
        &ServerUrl::parse(&url, true).unwrap(),
        &username,
        password.clone(),
    )
    .unwrap();
    let mut scratch = ScratchCalendars {
        client: reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
        username,
        password,
        urls: Vec::new(),
    };
    let home = client.calendar_home().unwrap();
    for label in ["source", "destination"] {
        let id = format!("move-{label}-{}", uuid::Uuid::new_v4());
        let collection = client.create_task_list(&home, &id, label).unwrap();
        scratch.urls.push(collection);
    }
    let lists = client.discover().unwrap();
    let source = lists
        .iter()
        .find(|list| list.url == scratch.urls[0])
        .unwrap();
    let destination = lists
        .iter()
        .find(|list| list.url == scratch.urls[1])
        .unwrap();
    let uid = uuid::Uuid::new_v4().to_string();
    let resource = format!("{uid}.ics");
    let body = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Nextcloud Tasks fixture//EN\r\nBEGIN:VTODO\r\nUID:{uid}\r\nDTSTAMP:20261217T000000Z\r\nSUMMARY:Move fixture\r\nEND:VTODO\r\nEND:VCALENDAR\r\n"
    );
    client
        .create_resource(&source.url, &resource, body.as_bytes())
        .unwrap();
    let original = client
        .read_resource(&source.url, &resource)
        .unwrap()
        .unwrap();
    assert!(matches!(
        client.move_resource(source, &resource, destination, &resource, "\"stale\""),
        Err(WriteError::Conflict)
    ));
    let other_uid = uuid::Uuid::new_v4().to_string();
    // Keep trash entries distinct from the subsequent successful MOVE.
    let collision = format!("{other_uid}.ics");
    let other = body
        .replace(&uid, &other_uid)
        .replace("Move fixture", "Existing destination");
    client
        .create_resource(&destination.url, &collision, other.as_bytes())
        .unwrap();
    let existing = client
        .read_resource(&destination.url, &collision)
        .unwrap()
        .unwrap();
    assert!(matches!(
        client.move_resource(source, &resource, destination, &collision, &original.etag),
        Err(WriteError::Conflict)
    ));
    let still_existing = client
        .read_resource(&destination.url, &collision)
        .unwrap()
        .unwrap();
    assert_eq!(existing.icalendar, still_existing.icalendar);
    assert!(
        client
            .read_resource(&source.url, &resource)
            .unwrap()
            .is_some()
    );
    client
        .delete_resource(&destination.url, &collision, &still_existing.etag)
        .unwrap();
    client
        .move_resource(source, &resource, destination, &resource, &original.etag)
        .unwrap();
    assert!(
        client
            .read_resource(&source.url, &resource)
            .unwrap()
            .is_none()
    );
    let moved = client
        .read_resource(&destination.url, &resource)
        .unwrap()
        .unwrap();
    assert!(String::from_utf8_lossy(&moved.icalendar).contains("SUMMARY:Move fixture"));
    client
        .delete_resource(&destination.url, &resource, &moved.etag)
        .unwrap();
    scratch.cleanup();
}

#[test]
#[ignore = "requires an explicitly configured disposable Nextcloud fixture with a second user"]
fn calendar_sharing_round_trip() {
    assert_eq!(
        std::env::var("NEXTCLOUD_FIXTURE_DISPOSABLE").as_deref(),
        Ok("yes")
    );
    let url = std::env::var("NEXTCLOUD_FIXTURE_URL").unwrap();
    let parsed = url::Url::parse(&url).unwrap();
    assert_eq!(parsed.scheme(), "http");
    assert_eq!(parsed.host_str(), Some("127.0.0.1"));
    let username = std::env::var("NEXTCLOUD_FIXTURE_USERNAME").unwrap();
    let password = std::env::var("NEXTCLOUD_FIXTURE_PASSWORD").unwrap();
    let sharee = std::env::var("NEXTCLOUD_FIXTURE_SHAREE").unwrap();
    let client = CalDav::new(&ServerUrl::parse(&url, true).unwrap(), &username, password).unwrap();
    let home = client.calendar_home().unwrap();
    let collection = client
        .create_task_list(
            &home,
            &format!("sharing-{}", uuid::Uuid::new_v4()),
            "Sharing fixture",
        )
        .unwrap();
    let mut principals = vec![format!("principal:principals/users/{sharee}")];
    if let Ok(group) = std::env::var("NEXTCLOUD_FIXTURE_GROUP") {
        principals.push(format!("principal:principals/groups/{group}"));
    }
    for principal in principals {
        assert!(client.calendar_shares(&collection).unwrap().is_empty());
        client
            .update_calendar_share(&collection, &principal, Some(false))
            .unwrap();
        let shares = client.calendar_shares(&collection).unwrap();
        let share = shares
            .iter()
            .find(|s| s.href == principal)
            .expect("new share");
        assert!(!share.writable);
        client
            .update_calendar_share(&collection, &principal, Some(true))
            .unwrap();
        assert!(
            client
                .calendar_shares(&collection)
                .unwrap()
                .iter()
                .any(|s| s.href == principal && s.writable)
        );
        client
            .update_calendar_share(&collection, &principal, None)
            .unwrap();
        assert!(client.calendar_shares(&collection).unwrap().is_empty());
    }
}

#[test]
#[ignore = "requires an explicitly configured disposable Nextcloud fixture"]
fn discover_and_conditionally_modify_a_disposable_task() {
    assert_eq!(
        std::env::var("NEXTCLOUD_FIXTURE_DISPOSABLE").as_deref(),
        Ok("yes")
    );
    let url = std::env::var("NEXTCLOUD_FIXTURE_URL").unwrap();
    let parsed = url::Url::parse(&url).unwrap();
    assert_eq!(parsed.scheme(), "http");
    assert_eq!(parsed.host_str(), Some("127.0.0.1"));
    let mut login = tasks_auth::LoginFlow::start(ServerUrl::parse(&url, true).unwrap()).unwrap();
    assert!(login.browser_url().starts_with(&url));
    assert!(matches!(login.poll(), Ok(tasks_auth::Poll::Pending)));
    let username = std::env::var("NEXTCLOUD_FIXTURE_USERNAME").unwrap();
    let password = std::env::var("NEXTCLOUD_FIXTURE_PASSWORD").unwrap();
    let client = CalDav::new(&ServerUrl::parse(&url, true).unwrap(), &username, password).unwrap();
    let home = client.calendar_home().unwrap();
    let id = format!("fixture-{}", uuid::Uuid::new_v4());
    let collection = client
        .create_task_list(&home, &id, "Fixture & Tasks")
        .unwrap();
    let lists = client.discover().unwrap();
    let list = lists
        .iter()
        .find(|list| {
            list.url == collection
                && list.display_name.as_deref() == Some("Fixture & Tasks")
                && list.can_create == Some(true)
                && list.writable == Some(true)
                && list.can_delete == Some(true)
        })
        .expect("fixture has no writable VTODO collection");
    let uid = uuid::Uuid::new_v4().to_string();
    let resource = format!("{}{}.ics", list.url, uid);
    let body = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Nextcloud Tasks fixture//EN\r\nBEGIN:VTODO\r\nUID:{uid}\r\nDTSTAMP:20261217T000000Z\r\nSUMMARY:Fixture task\r\nEND:VTODO\r\nEND:VCALENDAR\r\n"
    );
    client
        .create_resource(&list.url, &resource, body.as_bytes())
        .unwrap();
    let created = client.read_resource(&list.url, &resource).unwrap().unwrap();
    assert!(matches!(
        client.create_resource(&list.url, &resource, body.as_bytes()),
        Err(WriteError::Conflict)
    ));
    let updated = body.replace("SUMMARY:Fixture task", "SUMMARY:Fixture updated");
    client
        .update_resource(&list.url, &resource, &created.etag, updated.as_bytes())
        .unwrap();
    let observed = client.read_resource(&list.url, &resource).unwrap().unwrap();
    assert!(String::from_utf8_lossy(&observed.icalendar).contains("SUMMARY:Fixture updated"));
    assert!(matches!(
        client.update_resource(&list.url, &resource, &created.etag, body.as_bytes()),
        Err(WriteError::Conflict)
    ));
    client
        .delete_resource(&list.url, &resource, &observed.etag)
        .unwrap();
    assert!(
        client
            .read_resource(&list.url, &resource)
            .unwrap()
            .is_none()
    );
}
