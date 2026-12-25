//! CalDAV discovery, resource retrieval, and conditional write primitives. Run in a worker.
use std::collections::HashSet;
use std::{io::Read, time::Duration};

use reqwest::{Method, StatusCode, blocking::Client, redirect::Policy};
use roxmltree::{Document, Node, ParsingOptions};
use tasks_auth::ServerUrl;
use thiserror::Error;
use url::Url;
use zeroize::Zeroizing;

const DAV: &str = "DAV:";
const CAL: &str = "urn:ietf:params:xml:ns:caldav";
const APPLE: &str = "http://apple.com/ns/ical/";
const OC: &str = "http://owncloud.org/ns";
const LIMIT: u64 = 4 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum Error {
    #[error("invalid or cross-origin server resource URL")]
    UnsafeUrl,
    #[error("network request failed")]
    Network,
    #[error("server returned HTTP {0}")]
    Http(u16),
    #[error("invalid or incomplete WebDAV response")]
    InvalidResponse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskList {
    pub url: String,
    pub display_name: Option<String>,
    pub color: Option<String>,
    pub writable: Option<bool>,
    /// Binding a new resource requires DAV:bind or an aggregate granting it.
    pub can_create: Option<bool>,
    /// Removing a collection member requires DAV:unbind or an aggregate granting it.
    pub can_delete: Option<bool>,
}

/// Bytes are kept intact so unknown iCalendar properties are not discarded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarResource {
    pub url: String,
    pub etag: String,
    pub icalendar: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarShare {
    pub href: String,
    pub display_name: Option<String>,
    pub writable: bool,
}

#[derive(Debug, Error)]
pub enum WriteError {
    #[error("invalid or cross-origin server resource URL")]
    UnsafeUrl,
    #[error("a valid strong ETag is required")]
    InvalidEtag,
    #[error("invalid resource payload")]
    InvalidPayload,
    #[error("the server rejected a stale precondition")]
    Conflict,
    #[error("server returned HTTP {0}")]
    Http(u16),
    #[error("write outcome is unknown; inspect the server before retrying")]
    Indeterminate,
}

/// A successful PUT can omit an ETag; callers must fetch it before another write.
#[derive(Debug, PartialEq, Eq)]
pub struct PutReceipt {
    pub etag: Option<String>,
}

pub struct CalDav {
    base: Url,
    username: String,
    password: Zeroizing<String>,
    client: Client,
}

impl CalDav {
    pub fn new(server: &ServerUrl, username: &str, password: String) -> Result<Self, Error> {
        let client = Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(30))
            .user_agent("NextcloudTasksDesktop/0.1")
            .build()
            .map_err(|_| Error::Network)?;
        Ok(Self {
            base: Url::parse(server.as_str()).map_err(|_| Error::UnsafeUrl)?,
            username: username.to_owned(),
            password: Zeroizing::new(password),
            client,
        })
    }

    /// Discover VTODO collections without changing local or remote data.
    pub fn discover(&self) -> Result<Vec<TaskList>, Error> {
        let home = self.calendar_home()?;
        let home = self.checked(&self.base, &home)?;
        let lists_xml = self.propfind(&home, "1", r#"<d:resourcetype/><d:displayname/><c:supported-calendar-component-set/><a:calendar-color/><d:current-user-privilege-set/>"#)?;
        parse_lists(&lists_xml, &home, |base, href| self.checked(base, href))
    }

    /// Fetch the server's current sharing state. An unsupported property is an error,
    /// not an empty list: callers must not infer that the calendar is private.
    pub fn calendar_shares(&self, collection: &str) -> Result<Vec<CalendarShare>, Error> {
        let url = self.checked(&self.base, collection)?;
        let xml = self.propfind(
            &url,
            "0",
            r#"<oc:invite xmlns:oc="http://owncloud.org/ns"/>"#,
        )?;
        let doc = document(&xml)?;
        let items = responses(&doc)?;
        if items.len() != 1 {
            return Err(Error::InvalidResponse);
        }
        let href = children(items[0], DAV, "href")
            .next()
            .and_then(|n| n.text())
            .ok_or(Error::InvalidResponse)?;
        if self.checked(&url, href)? != url {
            return Err(Error::InvalidResponse);
        }
        let invite = property(items[0], OC, "invite")?.ok_or(Error::InvalidResponse)?;
        let mut shares = Vec::new();
        for user in children(invite, OC, "user") {
            if children(user, DAV, "href").count() != 1 || children(user, OC, "access").count() != 1
            {
                return Err(Error::InvalidResponse);
            }
            let href = children(user, DAV, "href")
                .next()
                .and_then(|n| n.text())
                .filter(|s| !s.is_empty())
                .ok_or(Error::InvalidResponse)?;
            let access = children(user, OC, "access")
                .next()
                .ok_or(Error::InvalidResponse)?;
            let read = children(access, OC, "read").count();
            let write = children(access, OC, "read-write").count();
            if read + write != 1 {
                return Err(Error::InvalidResponse);
            }
            shares.push(CalendarShare {
                href: href.to_string(),
                display_name: children(user, OC, "common-name")
                    .next()
                    .and_then(|n| n.text())
                    .map(str::to_string),
                writable: write == 1,
            });
        }
        Ok(shares)
    }

    /// Change one share. Network failures and unexpected successful responses are
    /// indeterminate; callers must reload shares before deciding whether to retry.
    pub fn update_calendar_share(
        &self,
        collection: &str,
        href: &str,
        writable: Option<bool>,
    ) -> Result<(), WriteError> {
        let url = self
            .checked(&self.base, collection)
            .map_err(|_| WriteError::UnsafeUrl)?;
        if href.is_empty() || href.len() > 4096 || href.chars().any(|c| c.is_control()) {
            return Err(WriteError::InvalidPayload);
        }
        let escaped = href
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;");
        let operation = match writable {
            Some(write) => format!(
                "<oc:set><d:href>{escaped}</d:href>{}</oc:set>",
                if write {
                    "<oc:read-write/>"
                } else {
                    "<oc:read/>"
                }
            ),
            None => format!("<oc:remove><d:href>{escaped}</d:href></oc:remove>"),
        };
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><oc:share xmlns:oc="http://owncloud.org/ns" xmlns:d="DAV:">{operation}</oc:share>"#
        );
        let response = self
            .client
            .post(url)
            .basic_auth(&self.username, Some(self.password.as_str()))
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(body)
            .send()
            .map_err(|_| WriteError::Indeterminate)?;
        match response.status() {
            StatusCode::OK | StatusCode::NO_CONTENT => Ok(()),
            status if status.is_success() || status.is_server_error() => {
                Err(WriteError::Indeterminate)
            }
            status => Err(WriteError::Http(status.as_u16())),
        }
    }

    /// Discover the authenticated principal's calendar home on the configured origin.
    pub fn calendar_home(&self) -> Result<String, Error> {
        let dav = self.checked(&self.base, "remote.php/dav/")?;
        let principal_xml = self.propfind(&dav, "0", r#"<d:current-user-principal/>"#)?;
        let principal = single_href(&principal_xml, DAV, "current-user-principal")?;
        let principal = self.checked(&dav, &principal)?;
        let home_xml = self.propfind(&principal, "0", r#"<c:calendar-home-set/>"#)?;
        let home = single_href(&home_xml, CAL, "calendar-home-set")?;
        let home = self.checked(&principal, &home)?;
        if !home.path().ends_with('/') {
            return Err(Error::UnsafeUrl);
        }
        Ok(home.to_string())
    }

    /// Create a VTODO collection at a stable caller-supplied single path segment.
    /// Callers must persist the request and reconcile indeterminate responses.
    pub fn create_task_list(
        &self,
        home: &str,
        id: &str,
        title: &str,
    ) -> Result<String, WriteError> {
        let home = self
            .checked(&self.base, home)
            .map_err(|_| WriteError::UnsafeUrl)?;
        if !home.path().ends_with('/')
            || id.is_empty()
            || id.len() > 128
            || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            return Err(WriteError::UnsafeUrl);
        }
        let body = task_list_body(title)?;
        let collection = home
            .join(&format!("{id}/"))
            .map_err(|_| WriteError::UnsafeUrl)?;
        let response = self
            .client
            .request(
                Method::from_bytes(b"MKCALENDAR").map_err(|_| WriteError::Indeterminate)?,
                collection.clone(),
            )
            .basic_auth(&self.username, Some(self.password.as_str()))
            .header("Content-Type", "application/xml; charset=utf-8")
            .header("If-None-Match", "*")
            .body(body)
            .send()
            .map_err(|_| WriteError::Indeterminate)?;
        match response.status() {
            StatusCode::CREATED => Ok(collection.to_string()),
            StatusCode::PRECONDITION_FAILED | StatusCode::METHOD_NOT_ALLOWED => {
                Err(WriteError::Conflict)
            }
            status if status.is_server_error() || status.is_success() => {
                Err(WriteError::Indeterminate)
            }
            status => Err(WriteError::Http(status.as_u16())),
        }
    }

    /// Fetch VTODO resources with an ETag check per resource. A failure returns
    /// no partial list; concurrent collection changes still require reconciliation.
    pub fn read_tasks(&self, collection_url: &str) -> Result<Vec<CalendarResource>, Error> {
        let collection = self.checked(&self.base, collection_url)?;
        if !collection.path().ends_with('/') {
            return Err(Error::UnsafeUrl);
        }
        let query = r#"<?xml version="1.0" encoding="utf-8"?><c:calendar-query xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:prop><d:getetag/></d:prop><c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VTODO"/></c:comp-filter></c:filter></c:calendar-query>"#;
        let response = self
            .client
            .request(
                Method::from_bytes(b"REPORT").map_err(|_| Error::Network)?,
                collection.clone(),
            )
            .basic_auth(&self.username, Some(self.password.as_str()))
            .header("Depth", "1")
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(query)
            .send()
            .map_err(|_| Error::Network)?;
        if response.status() != StatusCode::MULTI_STATUS {
            return Err(Error::Http(response.status().as_u16()));
        }
        let xml = String::from_utf8(bounded(response)?).map_err(|_| Error::InvalidResponse)?;
        let doc = document(&xml)?;
        if doc.root_element().children().any(|n| {
            n.is_element()
                && !n.has_tag_name((DAV, "response"))
                && !n.has_tag_name((DAV, "responsedescription"))
        }) {
            return Err(Error::InvalidResponse);
        }
        let mut inventory = Vec::new();
        let mut seen = HashSet::new();
        for item in children(doc.root_element(), DAV, "response") {
            if children(item, DAV, "href").count() != 1
                || (children(item, DAV, "status").next().is_some() && status(item)? != 200)
            {
                return Err(Error::InvalidResponse);
            }
            let href = children(item, DAV, "href")
                .next()
                .and_then(|n| n.text())
                .ok_or(Error::InvalidResponse)?;
            let url = self.checked(&collection, href)?;
            let relative = url
                .path()
                .strip_prefix(collection.path())
                .ok_or(Error::UnsafeUrl)?;
            if relative.is_empty() || relative.contains('/') || !seen.insert(url.to_string()) {
                return Err(Error::InvalidResponse);
            }
            let etag = property(item, DAV, "getetag")?
                .and_then(|n| n.text())
                .filter(|v| !v.is_empty())
                .ok_or(Error::InvalidResponse)?
                .to_owned();
            inventory.push((url, etag));
        }
        let mut result = Vec::with_capacity(inventory.len());
        for (url, etag) in inventory {
            let response = self
                .client
                .get(url.clone())
                .basic_auth(&self.username, Some(self.password.as_str()))
                .header("If-Match", &etag)
                .send()
                .map_err(|_| Error::Network)?;
            if response.status() != StatusCode::OK {
                return Err(Error::Http(response.status().as_u16()));
            }
            if response.headers().get("ETag").and_then(|h| h.to_str().ok()) != Some(etag.as_str()) {
                return Err(Error::InvalidResponse);
            }
            let bytes = bounded(response)?;
            result.push(CalendarResource {
                url: url.to_string(),
                etag,
                icalendar: bytes,
            });
        }
        Ok(result)
    }

    /// Read one resource for recovery. A 404 is not proof that a lost write was never applied.
    pub fn read_resource(
        &self,
        collection: &str,
        resource: &str,
    ) -> Result<Option<CalendarResource>, Error> {
        let url = self
            .write_url(collection, resource)
            .map_err(|_| Error::UnsafeUrl)?;
        let response = self
            .client
            .get(url.clone())
            .basic_auth(&self.username, Some(self.password.as_str()))
            .send()
            .map_err(|_| Error::Network)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if response.status() != StatusCode::OK {
            return Err(Error::Http(response.status().as_u16()));
        }
        let etag = response
            .headers()
            .get("ETag")
            .and_then(|v| v.to_str().ok())
            .filter(|v| strong_etag(v))
            .ok_or(Error::InvalidResponse)?
            .to_owned();
        let icalendar = bounded(response)?;
        Ok(Some(CalendarResource {
            url: url.to_string(),
            etag,
            icalendar,
        }))
    }

    /// Create at a stable caller-chosen URL. 412 indicates an existing resource.
    pub fn create_resource(
        &self,
        collection: &str,
        resource: &str,
        icalendar: &[u8],
    ) -> Result<PutReceipt, WriteError> {
        self.put_resource(collection, resource, None, icalendar)
    }

    /// Update only the exact strong ETag observed by the caller.
    pub fn update_resource(
        &self,
        collection: &str,
        resource: &str,
        base_etag: &str,
        icalendar: &[u8],
    ) -> Result<PutReceipt, WriteError> {
        self.put_resource(collection, resource, Some(base_etag), icalendar)
    }

    fn put_resource(
        &self,
        collection: &str,
        resource: &str,
        base_etag: Option<&str>,
        icalendar: &[u8],
    ) -> Result<PutReceipt, WriteError> {
        let url = self.write_url(collection, resource)?;
        if icalendar.is_empty() || icalendar.len() as u64 > LIMIT {
            return Err(WriteError::InvalidPayload);
        }
        let mut request = self
            .client
            .put(url)
            .basic_auth(&self.username, Some(self.password.as_str()))
            .header("Content-Type", "text/calendar; charset=utf-8")
            .body(icalendar.to_vec());
        request = if let Some(etag) = base_etag {
            if !strong_etag(etag) {
                return Err(WriteError::InvalidEtag);
            }
            request.header("If-Match", etag)
        } else {
            request.header("If-None-Match", "*")
        };
        let response = request.send().map_err(|_| WriteError::Indeterminate)?;
        match response.status() {
            StatusCode::PRECONDITION_FAILED => Err(WriteError::Conflict),
            StatusCode::OK | StatusCode::CREATED | StatusCode::NO_CONTENT => {
                let etag = response
                    .headers()
                    .get("ETag")
                    .and_then(|v| v.to_str().ok())
                    .filter(|v| strong_etag(v))
                    .map(str::to_owned);
                Ok(PutReceipt { etag })
            }
            status if status.is_server_error() || status == StatusCode::ACCEPTED => {
                Err(WriteError::Indeterminate)
            }
            status => Err(WriteError::Http(status.as_u16())),
        }
    }

    /// Move a resource without replacing an existing destination. Both collection
    /// privileges must have been positively established by discovery.
    pub fn move_resource(
        &self,
        source: &TaskList,
        resource: &str,
        destination: &TaskList,
        destination_resource: &str,
        base_etag: &str,
    ) -> Result<(), WriteError> {
        let from = self.write_url(&source.url, resource)?;
        let to = self.write_url(&destination.url, destination_resource)?;
        if from == to || source.url == destination.url {
            return Err(WriteError::UnsafeUrl);
        }
        if source.can_delete != Some(true) || destination.can_create != Some(true) {
            return Err(WriteError::Http(403));
        }
        if !strong_etag(base_etag) {
            return Err(WriteError::InvalidEtag);
        }
        let response = self
            .client
            .request(Method::from_bytes(b"MOVE").expect("valid method"), from)
            .basic_auth(&self.username, Some(self.password.as_str()))
            .header("Destination", to.as_str())
            .header("Overwrite", "F")
            .header("If-Match", base_etag)
            .send()
            .map_err(|_| WriteError::Indeterminate)?;
        match response.status() {
            StatusCode::PRECONDITION_FAILED => Err(WriteError::Conflict),
            StatusCode::CREATED | StatusCode::NO_CONTENT => Ok(()),
            status if status.is_server_error() || status.is_success() => {
                Err(WriteError::Indeterminate)
            }
            status => Err(WriteError::Http(status.as_u16())),
        }
    }

    /// Delete only if the remote version still matches the supplied strong ETag.
    pub fn delete_resource(
        &self,
        collection: &str,
        resource: &str,
        base_etag: &str,
    ) -> Result<(), WriteError> {
        let url = self.write_url(collection, resource)?;
        if !strong_etag(base_etag) {
            return Err(WriteError::InvalidEtag);
        }
        let response = self
            .client
            .delete(url)
            .basic_auth(&self.username, Some(self.password.as_str()))
            .header("If-Match", base_etag)
            .send()
            .map_err(|_| WriteError::Indeterminate)?;
        match response.status() {
            StatusCode::PRECONDITION_FAILED => Err(WriteError::Conflict),
            StatusCode::OK | StatusCode::NO_CONTENT => Ok(()),
            status if status.is_server_error() || status == StatusCode::ACCEPTED => {
                Err(WriteError::Indeterminate)
            }
            status => Err(WriteError::Http(status.as_u16())),
        }
    }

    fn write_url(&self, collection: &str, resource: &str) -> Result<Url, WriteError> {
        let collection = self
            .checked(&self.base, collection)
            .map_err(|_| WriteError::UnsafeUrl)?;
        if !collection.path().ends_with('/') {
            return Err(WriteError::UnsafeUrl);
        }
        let url = self
            .checked(&collection, resource)
            .map_err(|_| WriteError::UnsafeUrl)?;
        let relative = url
            .path()
            .strip_prefix(collection.path())
            .ok_or(WriteError::UnsafeUrl)?;
        if relative.is_empty() || relative.contains('/') {
            return Err(WriteError::UnsafeUrl);
        }
        Ok(url)
    }

    fn checked(&self, base: &Url, href: &str) -> Result<Url, Error> {
        let candidate = base.join(href).map_err(|_| Error::UnsafeUrl)?;
        if candidate.origin() != self.base.origin()
            || !candidate.username().is_empty()
            || candidate.password().is_some()
            || candidate.query().is_some()
            || candidate.fragment().is_some()
        {
            return Err(Error::UnsafeUrl);
        }
        Ok(candidate)
    }

    fn propfind(&self, url: &Url, depth: &str, properties: &str) -> Result<String, Error> {
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:a="http://apple.com/ns/ical/"><d:prop>{properties}</d:prop></d:propfind>"#
        );
        let response = self
            .client
            .request(
                Method::from_bytes(b"PROPFIND").map_err(|_| Error::Network)?,
                url.clone(),
            )
            .basic_auth(&self.username, Some(self.password.as_str()))
            .header("Depth", depth)
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(body)
            .send()
            .map_err(|_| Error::Network)?;
        if response.status() != StatusCode::MULTI_STATUS {
            return Err(Error::Http(response.status().as_u16()));
        }
        String::from_utf8(bounded(response)?).map_err(|_| Error::InvalidResponse)
    }
}

/// Deterministically encode the request saved before MKCALENDAR is sent.
pub fn task_list_body(title: &str) -> Result<Vec<u8>, WriteError> {
    if title.trim().is_empty()
        || title.len() > 4096
        || title.chars().any(|c| {
            !(c == '\t'
                || c == '\n'
                || c == '\r'
                || ('\u{20}'..='\u{d7ff}').contains(&c)
                || ('\u{e000}'..='\u{fffd}').contains(&c)
                || ('\u{10000}'..='\u{10ffff}').contains(&c))
        })
    {
        return Err(WriteError::InvalidPayload);
    }
    let escaped = title
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;");
    Ok(format!(r#"<?xml version="1.0" encoding="utf-8"?><c:mkcalendar xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:set><d:prop><d:displayname>{escaped}</d:displayname><c:supported-calendar-component-set><c:comp name="VTODO"/></c:supported-calendar-component-set></d:prop></d:set></c:mkcalendar>"#).into_bytes())
}

fn strong_etag(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2
        && bytes[0] == b'"'
        && bytes[bytes.len() - 1] == b'"'
        && bytes[1..bytes.len() - 1]
            .iter()
            .all(|b| *b == 0x21 || (0x23..=0x7e).contains(b))
}

fn bounded(response: reqwest::blocking::Response) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    response
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Network)?;
    if bytes.len() as u64 > LIMIT {
        return Err(Error::InvalidResponse);
    }
    Ok(bytes)
}

fn document(xml: &str) -> Result<Document<'_>, Error> {
    let options = ParsingOptions {
        nodes_limit: 100_000,
        ..Default::default()
    };
    let doc = Document::parse_with_options(xml, options).map_err(|_| Error::InvalidResponse)?;
    if !doc.root_element().has_tag_name((DAV, "multistatus")) {
        return Err(Error::InvalidResponse);
    }
    Ok(doc)
}

fn children<'a, 'input>(
    node: Node<'a, 'input>,
    ns: &'static str,
    name: &'static str,
) -> impl Iterator<Item = Node<'a, 'input>> {
    node.children().filter(move |n| n.has_tag_name((ns, name)))
}

fn status(node: Node<'_, '_>) -> Result<u16, Error> {
    let text = children(node, DAV, "status")
        .next()
        .and_then(|n| n.text())
        .ok_or(Error::InvalidResponse)?;
    let mut parts = text.split_whitespace();
    if !parts.next().is_some_and(|s| s.starts_with("HTTP/")) {
        return Err(Error::InvalidResponse);
    }
    parts
        .next()
        .and_then(|s| s.parse().ok())
        .filter(|n: &u16| (100..600).contains(n))
        .ok_or(Error::InvalidResponse)
}

fn property<'a, 'input>(
    response: Node<'a, 'input>,
    ns: &'static str,
    name: &'static str,
) -> Result<Option<Node<'a, 'input>>, Error> {
    let mut found = None;
    for propstat in children(response, DAV, "propstat") {
        let code = status(propstat)?;
        let prop = children(propstat, DAV, "prop")
            .next()
            .ok_or(Error::InvalidResponse)?;
        for value in children(prop, ns, name) {
            if found.is_some() {
                return Err(Error::InvalidResponse);
            }
            if code == 200 {
                found = Some(Some(value));
            } else if code == 404 {
                found = Some(None);
            } else {
                return Err(Error::InvalidResponse);
            }
        }
    }
    found.ok_or(Error::InvalidResponse)
}

fn responses<'a, 'input>(doc: &'a Document<'input>) -> Result<Vec<Node<'a, 'input>>, Error> {
    let items: Vec<_> = children(doc.root_element(), DAV, "response").collect();
    if items.is_empty() {
        return Err(Error::InvalidResponse);
    }
    for item in &items {
        if children(*item, DAV, "status").next().is_some() && status(*item)? != 200 {
            return Err(Error::InvalidResponse);
        }
        if children(*item, DAV, "href").count() != 1 {
            return Err(Error::InvalidResponse);
        }
    }
    Ok(items)
}

fn single_href(xml: &str, ns: &'static str, name: &'static str) -> Result<String, Error> {
    let doc = document(xml)?;
    let items = responses(&doc)?;
    if items.len() != 1 {
        return Err(Error::InvalidResponse);
    }
    let prop = property(items[0], ns, name)?.ok_or(Error::InvalidResponse)?;
    let hrefs: Vec<_> = children(prop, DAV, "href").collect();
    if hrefs.len() != 1 {
        return Err(Error::InvalidResponse);
    }
    hrefs[0]
        .text()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or(Error::InvalidResponse)
}

fn parse_lists<F>(xml: &str, home: &Url, check: F) -> Result<Vec<TaskList>, Error>
where
    F: Fn(&Url, &str) -> Result<Url, Error>,
{
    let doc = document(xml)?;
    let mut result = Vec::new();
    for response in responses(&doc)? {
        let href = children(response, DAV, "href")
            .next()
            .and_then(|n| n.text())
            .ok_or(Error::InvalidResponse)?;
        let url = check(home, href)?;
        let resource = property(response, DAV, "resourcetype")?.ok_or(Error::InvalidResponse)?;
        if children(resource, CAL, "calendar").next().is_none() {
            continue;
        }
        let components = property(response, CAL, "supported-calendar-component-set")?;
        if let Some(components) = components
            && !children(components, CAL, "comp").any(|n| {
                n.attribute("name")
                    .is_some_and(|v| v.eq_ignore_ascii_case("VTODO"))
            })
        {
            continue;
        }
        let name = property(response, DAV, "displayname")?
            .and_then(|n| n.text())
            .map(str::to_owned);
        let color = property(response, APPLE, "calendar-color")?
            .and_then(|n| n.text())
            .map(str::to_owned);
        let privileges = property(response, DAV, "current-user-privilege-set")?;
        let writable = privileges.map(|n| {
            n.descendants().any(|d| {
                d.has_tag_name((DAV, "write"))
                    || d.has_tag_name((DAV, "write-content"))
                    || d.has_tag_name((DAV, "all"))
            })
        });
        let can_create = privileges.map(|n| {
            n.descendants().any(|d| {
                d.has_tag_name((DAV, "bind"))
                    || d.has_tag_name((DAV, "write"))
                    || d.has_tag_name((DAV, "all"))
            })
        });
        let can_delete = privileges.map(|n| {
            n.descendants().any(|d| {
                d.has_tag_name((DAV, "unbind"))
                    || d.has_tag_name((DAV, "write"))
                    || d.has_tag_name((DAV, "all"))
            })
        });
        result.push(TaskList {
            url: url.to_string(),
            display_name: name,
            color,
            writable,
            can_create,
            can_delete,
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };

    const HEAD: &str = r#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:a="http://apple.com/ns/ical/">"#;
    const TAIL: &str = "</d:multistatus>";

    #[test]
    fn sharing_reads_access_and_encodes_changes() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            for index in 0..4 {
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
                        let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                        let length = headers
                            .lines()
                            .find_map(|line| {
                                line.strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                let request = String::from_utf8(request).unwrap();
                let body = if index == 0 {
                    assert!(request.contains("<oc:invite"));
                    format!(
                        "{HEAD}{}{TAIL}",
                        response(
                            "/list/",
                            r#"<oc:invite xmlns:oc="http://owncloud.org/ns"><oc:user><d:href>principal:principals/users/bob</d:href><oc:common-name>Bob</oc:common-name><oc:access><oc:read-write/></oc:access></oc:user></oc:invite>"#
                        )
                    )
                } else {
                    assert!(request.starts_with("POST /list/ "));
                    assert!(request.contains("bob&amp;alice"));
                    if index == 1 {
                        assert!(request.contains("<oc:read/>"));
                    } else if index == 2 {
                        assert!(request.contains("<oc:read-write/>"));
                    } else {
                        assert!(request.contains("<oc:remove>"));
                    }
                    String::new()
                };
                let code = if index == 0 {
                    "207 Multi-Status"
                } else {
                    "200 OK"
                };
                write!(
                    stream,
                    "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let server = ServerUrl::parse(&format!("{origin}/"), true).unwrap();
        let client = CalDav::new(&server, "alice", "test".into()).unwrap();
        let list = format!("{origin}/list/");
        assert_eq!(
            client.calendar_shares(&list).unwrap(),
            vec![CalendarShare {
                href: "principal:principals/users/bob".into(),
                display_name: Some("Bob".into()),
                writable: true
            }]
        );
        client
            .update_calendar_share(&list, "principal:principals/users/bob&alice", Some(false))
            .unwrap();
        client
            .update_calendar_share(&list, "principal:principals/users/bob&alice", Some(true))
            .unwrap();
        client
            .update_calendar_share(&list, "principal:principals/users/bob&alice", None)
            .unwrap();
        assert!(matches!(
            client.update_calendar_share("https://evil.test/list/", "bob", None),
            Err(WriteError::UnsafeUrl)
        ));
        worker.join().unwrap();
    }

    fn response(href: &str, properties: &str) -> String {
        format!(
            "<d:response><d:href>{href}</d:href><d:propstat><d:prop>{properties}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
        )
    }

    fn collection(href: &str, component: &str) -> String {
        response(
            href,
            &format!(
                r#"<d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>کارها</d:displayname><c:supported-calendar-component-set><c:comp name="{component}"/></c:supported-calendar-component-set><a:calendar-color>#abcd12</a:calendar-color><d:current-user-privilege-set><d:privilege><d:write-content/></d:privilege></d:current-user-privilege-set>"#
            ),
        )
    }

    #[test]
    fn creates_vtodo_collection_with_escaped_title_and_safe_path() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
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
                    let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                    let length = headers
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap();
                    if request.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            let request = String::from_utf8(request).unwrap();
            assert!(request.starts_with("MKCALENDAR /cloud/home/task-123/ "));
            assert!(request.to_ascii_lowercase().contains("if-none-match: *"));
            assert!(request.contains("<d:displayname>Tasks &amp; &lt;work&gt;</d:displayname>"));
            assert!(request.contains("name=\"VTODO\""));
            stream
                .write_all(
                    b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
        });
        let server = ServerUrl::parse(&format!("{origin}/cloud/"), true).unwrap();
        let client = CalDav::new(&server, "alice", "fixture".into()).unwrap();
        let home = format!("{origin}/cloud/home/");
        assert!(matches!(
            client.create_task_list(&home, "../escape", "Tasks"),
            Err(WriteError::UnsafeUrl)
        ));
        assert!(matches!(
            client.create_task_list("http://example.test/home/", "safe", "Tasks"),
            Err(WriteError::UnsafeUrl)
        ));
        assert!(matches!(
            client.create_task_list(&home, "safe", "bad\0name"),
            Err(WriteError::InvalidPayload)
        ));
        assert_eq!(
            client
                .create_task_list(&home, "task-123", "Tasks & <work>")
                .unwrap(),
            format!("{home}task-123/")
        );
        worker.join().unwrap();
    }

    #[test]
    fn discovers_custom_path_and_filters_calendar_components() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            let replies = [
                format!(
                    "{HEAD}{}{TAIL}",
                    response(
                        "/cloud/remote.php/dav/",
                        "<d:current-user-principal><d:href>/cloud/principals/alice/</d:href></d:current-user-principal>"
                    )
                ),
                format!(
                    "{HEAD}{}{TAIL}",
                    response(
                        "/cloud/principals/alice/",
                        "<c:calendar-home-set><d:href>/cloud/calendars/alice/</d:href></c:calendar-home-set>"
                    )
                ),
                format!(
                    "{HEAD}{}{}{TAIL}",
                    collection("/cloud/calendars/alice/tasks/", "VTODO"),
                    collection("/cloud/calendars/alice/events/", "VEVENT")
                ),
            ];
            let paths = [
                "/cloud/remote.php/dav/",
                "/cloud/principals/alice/",
                "/cloud/calendars/alice/",
            ];
            for (index, body) in replies.iter().enumerate() {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut bytes = [0; 8192];
                let size = stream.read(&mut bytes).unwrap();
                let request = String::from_utf8_lossy(&bytes[..size]);
                assert!(request.starts_with(&format!("PROPFIND {} ", paths[index])));
                write!(stream, "HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            }
        });
        let server = ServerUrl::parse(&format!("{origin}/cloud"), true).unwrap();
        let client = CalDav::new(&server, "alice", "test-password".to_owned()).unwrap();
        let lists = client.discover().unwrap();
        assert_eq!(lists.len(), 1);
        assert_eq!(lists[0].display_name.as_deref(), Some("کارها"));
        assert_eq!(lists[0].writable, Some(true));
        assert_eq!(lists[0].can_delete, Some(false));
        assert_eq!(
            lists[0].url,
            format!("{origin}/cloud/calendars/alice/tasks/")
        );
        worker.join().unwrap();
    }

    #[test]
    fn deletion_permission_requires_unbind_or_an_aggregate() {
        let server = ServerUrl::parse("https://example.test/", false).unwrap();
        let client = CalDav::new(&server, "alice", "x".to_owned()).unwrap();
        let home = Url::parse("https://example.test/calendars/").unwrap();
        for (privilege, expected) in [
            ("read", false),
            ("bind", false),
            ("write-content", false),
            ("unbind", true),
            ("write", true),
            ("all", true),
        ] {
            let xml = format!(
                "{HEAD}{}{TAIL}",
                collection("/calendars/tasks/", "VTODO").replace("write-content", privilege)
            );
            let lists = parse_lists(&xml, &home, |base, href| client.checked(base, href)).unwrap();
            assert_eq!(lists[0].can_delete, Some(expected), "{privilege}");
        }
    }

    #[test]
    fn rejects_incomplete_malformed_and_cross_origin_results() {
        let server = ServerUrl::parse("https://example.test/cloud/", false).unwrap();
        let client = CalDav::new(&server, "alice", "x".to_owned()).unwrap();
        let home = Url::parse("https://example.test/calendars/").unwrap();
        let check = |base: &Url, href: &str| client.checked(base, href);
        let foreign = format!(
            "{HEAD}{}{TAIL}",
            collection("https://evil.test/list/", "VTODO")
        );
        assert!(matches!(
            parse_lists(&foreign, &home, check),
            Err(Error::UnsafeUrl)
        ));
        let incomplete = format!(
            "{HEAD}{}{TAIL}",
            response("/list/", "<d:resourcetype><c:calendar/></d:resourcetype>")
        );
        assert!(matches!(
            parse_lists(&incomplete, &home, check),
            Err(Error::InvalidResponse)
        ));
        assert!(document("<!DOCTYPE x [<!ENTITY x SYSTEM 'file:///secret'>]><x>&x;</x>").is_err());
        assert!(single_href("<broken>", DAV, "current-user-principal").is_err());
    }

    #[test]
    fn reads_raw_resources_with_etag_preconditions() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            let replies = [
                format!(
                    "{HEAD}{}{TAIL}",
                    response("/tasks/one.ics", "<d:getetag>&quot;v1&quot;</d:getetag>")
                ),
                "BEGIN:VCALENDAR\r\nX-UNKNOWN:kept\r\nEND:VCALENDAR\r\n".to_owned(),
            ];
            for (index, body) in replies.iter().enumerate() {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut bytes = [0; 8192];
                let size = stream.read(&mut bytes).unwrap();
                let request = String::from_utf8_lossy(&bytes[..size]).to_ascii_lowercase();
                if index == 0 {
                    assert!(request.starts_with("report /tasks/ "));
                } else {
                    assert!(request.starts_with("get /tasks/one.ics "));
                    assert!(request.contains("if-match: \"v1\""));
                }
                let (code, extra) = if index == 0 {
                    ("207 Multi-Status", "")
                } else {
                    ("200 OK", "ETag: \"v1\"\r\n")
                };
                write!(
                    stream,
                    "HTTP/1.1 {code}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
        });
        let server = ServerUrl::parse(&origin, true).unwrap();
        let client = CalDav::new(&server, "alice", "x".to_owned()).unwrap();
        let resources = client.read_tasks(&format!("{origin}/tasks/")).unwrap();
        assert_eq!(resources.len(), 1);
        assert_eq!(resources[0].etag, "\"v1\"");
        assert_eq!(
            resources[0].icalendar,
            b"BEGIN:VCALENDAR\r\nX-UNKNOWN:kept\r\nEND:VCALENDAR\r\n"
        );
        worker.join().unwrap();
    }

    #[test]
    fn changed_resource_fails_instead_of_returning_partial_data() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            let body = format!(
                "{HEAD}{}{TAIL}",
                response("/tasks/one.ics", "<d:getetag>&quot;v1&quot;</d:getetag>")
            );
            for index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut bytes = [0; 8192];
                assert!(stream.read(&mut bytes).unwrap() > 0);
                if index == 0 {
                    write!(stream, "HTTP/1.1 207 Multi-Status\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
                } else {
                    stream.write_all(b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                }
            }
        });
        let server = ServerUrl::parse(&origin, true).unwrap();
        let client = CalDav::new(&server, "alice", "x".to_owned()).unwrap();
        assert!(matches!(
            client.read_tasks(&format!("{origin}/tasks/")),
            Err(Error::Http(412))
        ));
        worker.join().unwrap();
    }

    #[test]
    fn conditional_writes_send_preconditions_and_report_conflicts() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            let replies = [
                "HTTP/1.1 201 Created\r\nETag: \"new\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                "HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n",
            ];
            for (index, reply) in replies.iter().enumerate() {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut bytes = [0; 8192];
                let size = stream.read(&mut bytes).unwrap();
                let request = String::from_utf8_lossy(&bytes[..size]).to_ascii_lowercase();
                if index == 0 {
                    assert!(request.starts_with("put /tasks/a.ics "));
                    assert!(request.contains("if-none-match: *"));
                }
                if index == 1 {
                    assert!(request.starts_with("put /tasks/a.ics "));
                    assert!(request.contains("if-match: \"old\""));
                }
                if index == 2 {
                    assert!(request.starts_with("delete /tasks/a.ics "));
                    assert!(request.contains("if-match: \"old\""));
                }
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });
        let server = ServerUrl::parse(&origin, true).unwrap();
        let client = CalDav::new(&server, "alice", "x".to_owned()).unwrap();
        let list = format!("{origin}/tasks/");
        let receipt = client.create_resource(&list, "a.ics", b"calendar").unwrap();
        assert_eq!(receipt.etag.as_deref(), Some("\"new\""));
        assert!(matches!(
            client.update_resource(&list, "a.ics", "\"old\"", b"new"),
            Err(WriteError::Conflict)
        ));
        client.delete_resource(&list, "a.ics", "\"old\"").unwrap();
        assert!(matches!(
            client.update_resource(&list, "a.ics", "W/\"weak\"", b"x"),
            Err(WriteError::InvalidEtag)
        ));
        assert!(matches!(
            client.delete_resource(&list, "https://evil.test/a.ics", "\"old\""),
            Err(WriteError::UnsafeUrl)
        ));
        worker.join().unwrap();
    }

    #[test]
    fn move_is_conditional_and_rejects_unsafe_requests() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let expected = origin.clone();
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut bytes = [0; 8192];
            let size = stream.read(&mut bytes).unwrap();
            let request = String::from_utf8_lossy(&bytes[..size]).to_ascii_lowercase();
            assert!(request.starts_with("move /source/a%20b.ics "));
            assert!(request.contains(&format!("destination: {expected}/dest/a%20b.ics")));
            assert!(request.contains("overwrite: f"));
            assert!(request.contains("if-match: \"v1\""));
            stream.write_all(b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let server = ServerUrl::parse(&origin, true).unwrap();
        let client = CalDav::new(&server, "alice", "x".into()).unwrap();
        let source = TaskList {
            url: format!("{origin}/source/"),
            display_name: None,
            color: None,
            writable: Some(true),
            can_create: Some(true),
            can_delete: Some(true),
        };
        let mut dest = TaskList {
            url: format!("{origin}/dest/"),
            ..source.clone()
        };
        assert!(matches!(
            client.move_resource(&source, "a%20b.ics", &dest, "a%20b.ics", "W/\"v1\""),
            Err(WriteError::InvalidEtag)
        ));
        dest.can_create = None;
        assert!(matches!(
            client.move_resource(&source, "a.ics", &dest, "a.ics", "\"v1\""),
            Err(WriteError::Http(403))
        ));
        dest.can_create = Some(true);
        assert!(matches!(
            client.move_resource(&source, "https://evil.test/a", &dest, "a", "\"v1\""),
            Err(WriteError::UnsafeUrl)
        ));
        assert!(matches!(
            client.move_resource(&source, "a%20b.ics", &dest, "a%20b.ics", "\"v1\""),
            Err(WriteError::Conflict)
        ));
        worker.join().unwrap();
    }

    #[test]
    fn lost_write_response_is_indeterminate() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 8192];
            assert!(stream.read(&mut request).unwrap() > 0);
            // Simulate a connection lost after the server received the request.
        });
        let server = ServerUrl::parse(&origin, true).unwrap();
        let client = CalDav::new(&server, "alice", "x".into()).unwrap();
        assert!(matches!(
            client.create_resource(&format!("{origin}/tasks/"), "a.ics", b"data"),
            Err(WriteError::Indeterminate)
        ));
        worker.join().unwrap();
    }
}
