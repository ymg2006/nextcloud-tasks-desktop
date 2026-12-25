//! Opt-in browser authorization against a disposable loopback Nextcloud.
use std::{process::Command, time::Duration};
use tasks_auth::{LoginFlow, Poll, ServerUrl};
use zeroize::Zeroizing;

#[test]
#[ignore = "requires a disposable Nextcloud fixture, a browser and playwright-core"]
fn browser_login_flow_returns_a_working_app_password() {
    assert_eq!(
        std::env::var("NEXTCLOUD_FIXTURE_DISPOSABLE").as_deref(),
        Ok("yes")
    );
    let url = std::env::var("NEXTCLOUD_FIXTURE_URL").unwrap();
    let parsed = url::Url::parse(&url).unwrap();
    assert_eq!(parsed.scheme(), "http");
    assert_eq!(parsed.host_str(), Some("127.0.0.1"));
    let username = std::env::var("NEXTCLOUD_FIXTURE_USERNAME").unwrap();
    let login_password = Zeroizing::new(std::env::var("NEXTCLOUD_FIXTURE_LOGIN_PASSWORD").unwrap());
    let mut flow = LoginFlow::start(ServerUrl::parse(&url, true).unwrap()).unwrap();
    let browser = Command::new("node")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixture_browser.cjs"
        ))
        .env("NEXTCLOUD_FIXTURE_LOGIN_URL", flow.browser_url())
        .status()
        .unwrap();
    assert!(browser.success());
    let mut result = None;
    for _ in 0..10 {
        match flow.poll().unwrap() {
            Poll::Authorized(value) => {
                result = Some(value);
                break;
            }
            Poll::Pending => std::thread::sleep(Duration::from_millis(1100)),
        }
    }
    let authorized = result.expect("browser authorization did not complete");
    assert_eq!(authorized.account.username, username);
    assert_eq!(
        authorized.account.server.as_str(),
        ServerUrl::parse(&url, true).unwrap().as_str()
    );
    assert_ne!(authorized.password.as_str(), login_password.as_str());
    let endpoint = parsed.join("ocs/v2.php/cloud/user").unwrap();
    let response = reqwest::blocking::Client::new()
        .get(endpoint)
        .basic_auth(&username, Some(authorized.password.as_str()))
        .header("OCS-APIRequest", "true")
        .send()
        .unwrap();
    assert!(response.status().is_success());
}
