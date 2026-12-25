//! Nextcloud Login Flow v2 and operating-system credential storage.
//! Perform network and keyring calls on a background thread.
use std::{
    io::Read,
    time::{Duration, Instant},
};

use reqwest::{StatusCode, blocking::Client, redirect::Policy};
use serde::Deserialize;
use thiserror::Error;
use url::Url;
use zeroize::Zeroizing;

const MAX_RESPONSE: u64 = 64 * 1024;
const SERVICE: &str = "org.nextcloud-tasks-desktop.account";

#[derive(Debug, Error)]
pub enum Error {
    #[error("invalid or unsafe server URL")]
    InvalidUrl,
    #[error("HTTP requires explicit user approval")]
    InsecureHttp,
    #[error("server returned a URL outside the configured origin")]
    UntrustedOrigin,
    #[error("login response does not match the configured server URL")]
    ServerMismatch,
    #[error("network request failed")]
    Network,
    #[error("unexpected server response (HTTP {0})")]
    Http(u16),
    #[error("invalid or oversized server response")]
    InvalidResponse,
    #[error("secure credential storage failed")]
    CredentialStore,
    #[error("login flow expired")]
    Expired,
    #[error("login flow already completed")]
    Completed,
    #[error("polling too frequently")]
    PollTooSoon,
}

#[derive(Clone)]
pub struct ServerUrl(Url);

impl ServerUrl {
    /// HTTP is allowed only after the caller has explicitly warned the user.
    pub fn parse(input: &str, allow_http: bool) -> Result<Self, Error> {
        let mut url = Url::parse(input.trim()).map_err(|_| Error::InvalidUrl)?;
        if !matches!(url.scheme(), "https" | "http")
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::InvalidUrl);
        }
        if url.scheme() == "http" && !allow_http {
            return Err(Error::InsecureHttp);
        }
        let path = format!("{}/", url.path().trim_end_matches('/'));
        url.set_path(&path);
        Ok(Self(url))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    fn trusted(&self, value: &str) -> Result<Url, Error> {
        let candidate = self.0.join(value).map_err(|_| Error::InvalidUrl)?;
        if candidate.origin() != self.0.origin()
            || !candidate.username().is_empty()
            || candidate.password().is_some()
            || candidate.fragment().is_some()
        {
            return Err(Error::UntrustedOrigin);
        }
        Ok(candidate)
    }
}

#[derive(Deserialize)]
struct StartResponse {
    login: String,
    poll: PollResponse,
}
#[derive(Deserialize)]
struct PollResponse {
    endpoint: String,
    token: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FinishedResponse {
    server: String,
    login_name: String,
    app_password: String,
}

/// A pending flow owns a secret poll token and must not be logged or persisted.
pub struct LoginFlow {
    client: Client,
    server: ServerUrl,
    login: Url,
    poll: Url,
    token: Zeroizing<String>,
    started: Instant,
    last_poll: Option<Instant>,
    completed: bool,
}

pub struct Account {
    pub server: ServerUrl,
    pub username: String,
}

/// A successful login response stays in zeroizing memory until its caller
/// validates the identity and explicitly writes the password to the OS vault.
pub struct Authorized {
    pub account: Account,
    pub password: Zeroizing<String>,
}
pub enum Poll {
    Pending,
    Authorized(Authorized),
}

impl LoginFlow {
    pub fn start(server: ServerUrl) -> Result<Self, Error> {
        let client = Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(30))
            .user_agent("NextcloudTasksDesktop/0.1")
            .build()
            .map_err(|_| Error::Network)?;
        let endpoint = server
            .0
            .join("index.php/login/v2")
            .map_err(|_| Error::InvalidUrl)?;
        let response = client.post(endpoint).send().map_err(|_| Error::Network)?;
        let data: StartResponse = decode(response)?;
        let token = Zeroizing::new(data.poll.token);
        let login = server.trusted(&data.login)?;
        let poll = server.trusted(&data.poll.endpoint)?;
        if token.is_empty() {
            return Err(Error::InvalidResponse);
        }
        Ok(Self {
            client,
            server,
            login,
            poll,
            token,
            started: Instant::now(),
            last_poll: None,
            completed: false,
        })
    }

    /// Open this URL using the system browser; browser redirects may lead to the server's OIDC provider.
    pub fn browser_url(&self) -> &str {
        self.login.as_str()
    }

    /// Poll at most once per second for up to 20 minutes. A successful response
    /// returns credentials only once; callers must store them promptly.
    pub fn poll(&mut self) -> Result<Poll, Error> {
        if self.completed {
            return Err(Error::Completed);
        }
        let now = Instant::now();
        if now.duration_since(self.started) >= Duration::from_secs(20 * 60) {
            return Err(Error::Expired);
        }
        if self
            .last_poll
            .is_some_and(|last| now.duration_since(last) < Duration::from_secs(1))
        {
            return Err(Error::PollTooSoon);
        }
        self.last_poll = Some(now);
        let response = self
            .client
            .post(self.poll.clone())
            .form(&[("token", self.token.as_str())])
            .send()
            .map_err(|_| Error::Network)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(Poll::Pending);
        }
        if response.status().is_success() {
            self.completed = true;
        }
        let data: FinishedResponse = decode(response)?;
        let password = Zeroizing::new(data.app_password);
        let returned = ServerUrl::parse(&data.server, self.server.0.scheme() == "http")?;
        self.server.trusted(returned.as_str())?;
        if returned.as_str() != self.server.as_str() {
            return Err(Error::ServerMismatch);
        }
        if data.login_name.is_empty() || password.is_empty() {
            return Err(Error::InvalidResponse);
        }
        Ok(Poll::Authorized(Authorized {
            account: Account {
                server: returned,
                username: data.login_name,
            },
            password,
        }))
    }
}

fn decode<T: serde::de::DeserializeOwned>(
    response: reqwest::blocking::Response,
) -> Result<T, Error> {
    if !response.status().is_success() {
        return Err(Error::Http(response.status().as_u16()));
    }
    let mut body = Zeroizing::new(Vec::new());
    response
        .take(MAX_RESPONSE + 1)
        .read_to_end(&mut body)
        .map_err(|_| Error::Network)?;
    if body.len() as u64 > MAX_RESPONSE {
        return Err(Error::InvalidResponse);
    }
    serde_json::from_slice(&body).map_err(|_| Error::InvalidResponse)
}

pub fn store_password(account_id: &str, password: &str) -> Result<(), Error> {
    if account_id.is_empty() || password.is_empty() {
        return Err(Error::InvalidResponse);
    }
    keyring::v1::Entry::new(SERVICE, account_id)
        .and_then(|e| e.set_password(password))
        .map_err(|_| Error::CredentialStore)
}

pub fn read_password(account_id: &str) -> Result<String, Error> {
    keyring::v1::Entry::new(SERVICE, account_id)
        .and_then(|e| e.get_password())
        .map_err(|_| Error::CredentialStore)
}

pub fn delete_password(account_id: &str) -> Result<(), Error> {
    match keyring::v1::Entry::new(SERVICE, account_id).and_then(|e| e.delete_credential()) {
        Ok(()) | Err(keyring::v1::Error::NoEntry) => Ok(()),
        Err(_) => Err(Error::CredentialStore),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn login_flow_posts_to_custom_path_and_polls() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let endpoint_origin = origin.clone();
        let server = thread::spawn(move || {
            for attempt in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut bytes = [0; 4096];
                let size = stream.read(&mut bytes).unwrap();
                let request = String::from_utf8_lossy(&bytes[..size]);
                if attempt == 0 {
                    assert!(request.starts_with("POST /cloud/index.php/login/v2 "));
                    let body = format!(
                        r#"{{"login":"{endpoint_origin}/cloud/login","poll":{{"endpoint":"{endpoint_origin}/cloud/poll","token":"secret"}}}}"#
                    );
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .unwrap();
                } else {
                    assert!(request.starts_with("POST /cloud/poll "));
                    stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                }
            }
        });
        let mut flow =
            LoginFlow::start(ServerUrl::parse(&format!("{origin}/cloud"), true).unwrap()).unwrap();
        assert_eq!(flow.browser_url(), format!("{origin}/cloud/login"));
        assert!(matches!(flow.poll(), Ok(Poll::Pending)));
        assert!(matches!(flow.poll(), Err(Error::PollTooSoon)));
        server.join().unwrap();
    }

    #[test]
    fn authorized_response_returns_candidate_without_writing_a_vault() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server_origin = origin.clone();
        let worker = thread::spawn(move || {
            for attempt in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut bytes = [0; 4096];
                assert!(stream.read(&mut bytes).unwrap() > 0);
                let body = if attempt == 0 {
                    format!(
                        r#"{{"login":"{server_origin}/cloud/login","poll":{{"endpoint":"{server_origin}/cloud/poll","token":"poll-secret"}}}}"#
                    )
                } else {
                    format!(
                        r#"{{"server":"{server_origin}/cloud","loginName":"alice","appPassword":"app-secret"}}"#
                    )
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
        });
        let mut flow =
            LoginFlow::start(ServerUrl::parse(&format!("{origin}/cloud"), true).unwrap()).unwrap();
        let Poll::Authorized(candidate) = flow.poll().unwrap() else {
            panic!("expected authorization")
        };
        assert_eq!(
            candidate.account.server.as_str(),
            format!("{origin}/cloud/")
        );
        assert_eq!(candidate.account.username, "alice");
        assert_eq!(candidate.password.as_str(), "app-secret");
        assert!(matches!(flow.poll(), Err(Error::Completed)));
        worker.join().unwrap();
    }

    #[test]
    fn login_rejects_a_different_path_on_the_same_origin() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server_origin = origin.clone();
        let worker = thread::spawn(move || {
            for attempt in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut bytes = [0; 4096];
                assert!(stream.read(&mut bytes).unwrap() > 0);
                let body = if attempt == 0 {
                    format!(
                        r#"{{"login":"{server_origin}/cloud/login","poll":{{"endpoint":"{server_origin}/cloud/poll","token":"poll-secret"}}}}"#
                    )
                } else {
                    format!(
                        r#"{{"server":"{server_origin}/other","loginName":"alice","appPassword":"app-secret"}}"#
                    )
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
        });
        let mut flow =
            LoginFlow::start(ServerUrl::parse(&format!("{origin}/cloud"), true).unwrap()).unwrap();
        assert!(matches!(flow.poll(), Err(Error::ServerMismatch)));
        assert!(matches!(flow.poll(), Err(Error::Completed)));
        worker.join().unwrap();
    }
    #[test]
    fn custom_paths_and_origin_validation() {
        let server = ServerUrl::parse("https://example.test/cloud", false).unwrap();
        assert_eq!(server.as_str(), "https://example.test/cloud/");
        assert_eq!(
            server.0.join("index.php/login/v2").unwrap().as_str(),
            "https://example.test/cloud/index.php/login/v2"
        );
        assert!(server.trusted("https://evil.test/poll").is_err());
        assert!(server.trusted("https://example.test:444/poll").is_err());
        assert!(server.trusted("https://example.test/poll").is_ok());
    }
    #[test]
    fn rejects_dangerous_urls_and_requires_http_consent() {
        for value in [
            "https://user:pass@example.test",
            "file:///tmp/x",
            "https://example.test/?token=secret",
            "https://example.test/#x",
        ] {
            assert!(ServerUrl::parse(value, false).is_err());
        }
        assert!(matches!(
            ServerUrl::parse("http://localhost", false),
            Err(Error::InsecureHttp)
        ));
        assert!(ServerUrl::parse("http://localhost", true).is_ok());
    }
}
