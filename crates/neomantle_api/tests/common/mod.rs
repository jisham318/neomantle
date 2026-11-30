//! Shared helpers for the wiremock-based tests. Nothing here touches the real network.
#![allow(dead_code)]

use std::sync::atomic::{AtomicUsize, Ordering};

use neomantle_api::{ClientOptions, CookieSource, Credentials, Hosts, RobloxClient};
use serde_json::{json, Value};
use wiremock::matchers::{body_json, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

pub const KEY: &str = "test-api-key";
pub const COOKIE: &str = "test-cookie-value";

/// Credentials with both an API key and a cookie.
pub fn both() -> Credentials {
    Credentials {
        api_key: Some(KEY.to_owned()),
        cookie: CookieSource::Value(COOKIE.to_owned()),
    }
}

/// Credentials with only an API key.
pub fn key_only() -> Credentials {
    Credentials::api_key(KEY)
}

/// Credentials with only a cookie.
pub fn cookie_only() -> Credentials {
    Credentials::cookie(COOKIE)
}

/// A client whose every host is the mock server and whose delays are all zero.
pub fn client(server: &MockServer, credentials: Credentials) -> RobloxClient {
    client_with(server, credentials, ClientOptions::without_delays())
}

pub fn client_with(
    server: &MockServer,
    credentials: Credentials,
    options: ClientOptions,
) -> RobloxClient {
    RobloxClient::with_options(credentials, Hosts::all(&server.uri()), options).expect("client")
}

/// One introspection scope entry without id restrictions.
pub fn scope(name: &str, operations: &[&str]) -> Value {
    json!({ "name": name, "operations": operations })
}

/// Mounts the introspection endpoint for [`KEY`] with the given scope entries.
pub async fn mount_key(server: &MockServer, scopes: Vec<Value>) {
    Mock::given(method("POST"))
        .and(path("/apis/api-keys/v1/introspect"))
        .and(body_json(json!({ "apiKey": KEY })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "name": "Publish Key",
            "authorizedUserId": 123,
            "enabled": true,
            "expired": false,
            "scopes": scopes,
        })))
        .mount(server)
        .await;
}

/// Mounts introspection for a key that has every scope this crate uses, unrestricted.
pub async fn mount_full_key(server: &MockServer) {
    mount_key(
        server,
        vec![
            scope("universe", &["read", "write"]),
            scope("universe.place", &["write"]),
            scope("universe-places", &["write"]),
            scope("legacy-universe", &["manage"]),
            scope("asset", &["read", "write"]),
            scope("asset-permissions", &["write"]),
            scope("game-pass", &["read", "write"]),
            scope("developer-product", &["read", "write"]),
            scope(
                "legacy-universe.badge",
                &["write", "manage-and-spend-robux"],
            ),
            scope("legacy-badge", &["manage"]),
            scope("universe.notification-string", &["read", "write"]),
            scope("universe.secret", &["read", "write"]),
        ],
    )
    .await;
}

/// Responds with each template in turn; the last one repeats.
pub struct Sequence {
    responses: Vec<ResponseTemplate>,
    next: AtomicUsize,
}

impl Sequence {
    pub fn new(responses: Vec<ResponseTemplate>) -> Self {
        assert!(!responses.is_empty());
        Sequence {
            responses,
            next: AtomicUsize::new(0),
        }
    }
}

impl Respond for Sequence {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        let index = self.next.fetch_add(1, Ordering::SeqCst);
        self.responses[index.min(self.responses.len() - 1)].clone()
    }
}

pub fn json_response(status: u16, body: Value) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(body)
}

/// Matcher: the request carries the API key and no cookie.
pub fn with_api_key(request: &Request) -> bool {
    request
        .headers
        .get("x-api-key")
        .is_some_and(|v| v.as_bytes() == KEY.as_bytes())
        && !request.headers.contains_key("cookie")
}

/// Matcher: the request carries the cookie (with the Studio user agent) and no API key.
pub fn with_cookie(request: &Request) -> bool {
    let expected = format!(".ROBLOSECURITY={COOKIE}");
    request
        .headers
        .get("cookie")
        .is_some_and(|v| v.as_bytes() == expected.as_bytes())
        && request
            .headers
            .get("user-agent")
            .is_some_and(|v| v.as_bytes() == b"Roblox/WinInet")
        && !request.headers.contains_key("x-api-key")
}

/// Matcher: the request carries no credentials at all.
pub fn without_credentials(request: &Request) -> bool {
    !request.headers.contains_key("x-api-key") && !request.headers.contains_key("cookie")
}

/// The requests the server received whose path ends with `suffix`.
pub async fn requests_to(server: &MockServer, suffix: &str) -> Vec<Request> {
    server
        .received_requests()
        .await
        .expect("request recording is enabled")
        .into_iter()
        .filter(|r| r.url.path().ends_with(suffix))
        .collect()
}

/// A request body as text (multipart bodies in these tests are ASCII apart from file bytes).
pub fn body_text(request: &Request) -> String {
    String::from_utf8_lossy(&request.body).into_owned()
}

/// Whether a multipart body has a part with this name.
pub fn has_part(request: &Request, name: &str) -> bool {
    body_text(request).contains(&format!("name=\"{name}\""))
}

/// The text value of a simple multipart text part.
pub fn part_value(request: &Request, name: &str) -> Option<String> {
    let body = body_text(request);
    let marker = format!("name=\"{name}\"");
    let start = body.find(&marker)?;
    let after_headers = start + body[start..].find("\r\n\r\n")? + 4;
    let end = after_headers + body[after_headers..].find("\r\n--")?;
    Some(body[after_headers..end].to_owned())
}

pub fn query(request: &Request, name: &str) -> Option<String> {
    request
        .url
        .query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
}
