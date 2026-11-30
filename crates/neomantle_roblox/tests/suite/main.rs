//! Tests of `RobloxProvider` against a `wiremock` server. Nothing here touches the real network
//! or the process environment: every Roblox host is the mock server, project files live in a
//! temp dir and the environment lookup is injected.

mod assets;
mod auth;
mod commerce;
mod configs;
mod experience;
mod media;
mod places;
mod secrets;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use neomantle_api::{ClientOptions, CookieSource, Credentials, Hosts, RobloxClient};
use neomantle_config::{sha256_hex, PaymentSource};
use neomantle_core::{
    kinds, resource_id, DependencyOutput, DependencyOutputs, ImportHints, ProviderError,
    ResourceSpec, ResourceState,
};
use neomantle_roblox::{ProviderOptions, RobloxProvider};
use serde_json::{json, Value};
use tempfile::TempDir;
use wiremock::matchers::{body_json, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

pub const KEY: &str = "test-api-key";
pub const COOKIE: &str = "test-cookie-value";
/// The experience every test works on.
pub const UNIVERSE: u64 = 111;
pub const START_PLACE: u64 = 222;
/// `authorizedUserId` of the test API key.
pub const KEY_USER: u64 = 123;

const INTROSPECT_PATH: &str = "/apis/api-keys/v1/introspect";

/// Which credentials the client has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Creds {
    None,
    Key,
    Cookie,
    Both,
}

impl Creds {
    pub fn credentials(self) -> Credentials {
        Credentials {
            api_key: matches!(self, Creds::Key | Creds::Both).then(|| KEY.to_owned()),
            cookie: if matches!(self, Creds::Cookie | Creds::Both) {
                CookieSource::Value(COOKIE.to_owned())
            } else {
                CookieSource::None
            },
        }
    }
}

/// A client whose every host is the mock server and whose delays are all zero.
pub fn client(server: &MockServer, creds: Creds) -> RobloxClient {
    RobloxClient::with_options(
        creds.credentials(),
        Hosts::all(&server.uri()),
        ClientOptions::without_delays(),
    )
    .expect("client")
}

/// One introspection scope entry without id restrictions.
pub fn scope(name: &str, operations: &[&str]) -> Value {
    json!({ "name": name, "operations": operations })
}

/// Mounts the introspection endpoint for [`KEY`] with the given scope entries.
pub async fn mount_key(server: &MockServer, scopes: Vec<Value>) {
    Mock::given(method("POST"))
        .and(path(INTROSPECT_PATH))
        .and(body_json(json!({ "apiKey": KEY })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "name": "Publish Key",
            "authorizedUserId": KEY_USER,
            "enabled": true,
            "expired": false,
            "scopes": scopes,
        })))
        .mount(server)
        .await;
}

/// Mounts introspection for a key that has every scope the provider uses, unrestricted.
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

/// A provider wired to a mock server and a temp project directory.
pub struct Harness {
    pub server: MockServer,
    pub dir: TempDir,
    pub provider: RobloxProvider,
}

impl Harness {
    /// Personal owner, purchases not allowed, empty environment. A key, when present, has
    /// every scope.
    pub async fn new(creds: Creds) -> Self {
        Self::with(creds, |_| {}).await
    }

    pub async fn with(creds: Creds, configure: impl FnOnce(&mut ProviderOptions)) -> Self {
        let server = MockServer::start().await;
        if matches!(creds, Creds::Key | Creds::Both) {
            mount_full_key(&server).await;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let mut options = ProviderOptions {
            project_dir: dir.path().to_path_buf(),
            owner_group_id: None,
            payment_source: PaymentSource::Personal,
            allow_purchases: false,
            env: Arc::new(|_| None),
        };
        configure(&mut options);
        let provider = RobloxProvider::new(client(&server, creds), options);
        Harness {
            server,
            dir,
            provider,
        }
    }

    /// Writes a project file and returns its hash, as the config crate computes it.
    pub fn file(&self, relative: &str, content: &[u8]) -> String {
        let full = self.dir.path().join(relative);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("create parent dirs");
        }
        std::fs::write(full, content).expect("write file");
        sha256_hex(content)
    }

    /// Answers `verb path` with `response`.
    pub async fn on(&self, verb: &str, at: &str, response: impl Respond + 'static) {
        Mock::given(method(verb))
            .and(path(at))
            .respond_with(response)
            .mount(&self.server)
            .await;
    }

    /// Answers `verb path` with a JSON body and status 200.
    pub async fn on_json(&self, verb: &str, at: &str, body: Value) {
        self.on(verb, at, ok(body)).await;
    }

    /// Every request the server received, in order, without key introspection.
    pub async fn requests(&self) -> Vec<Request> {
        self.server
            .received_requests()
            .await
            .expect("request recording is enabled")
            .into_iter()
            .filter(|request| request.url.path() != INTROSPECT_PATH)
            .collect()
    }

    /// `"METHOD /path"` of every request, in order, without key introspection.
    pub async fn calls(&self) -> Vec<String> {
        self.requests().await.iter().map(call).collect()
    }

    /// The only request to a path ending with `suffix` with the given method.
    pub async fn request(&self, verb: &str, suffix: &str) -> Request {
        let mut matching: Vec<Request> = self
            .requests()
            .await
            .into_iter()
            .filter(|request| {
                request.method.as_str() == verb && request.url.path().ends_with(suffix)
            })
            .collect();
        assert_eq!(
            matching.len(),
            1,
            "expected exactly one {verb} …{suffix}, got {}",
            matching.len()
        );
        matching.remove(0)
    }
}

pub fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

pub fn call(request: &Request) -> String {
    format!("{} {}", request.method, request.url.path())
}

/// Responds with asset ids `first`, `first + 1`, … to successive asset uploads, as finished
/// Assets API operations.
pub struct AssetUploads {
    next: AtomicU64,
}

impl AssetUploads {
    pub fn starting_at(first: u64) -> Self {
        AssetUploads {
            next: AtomicU64::new(first),
        }
    }
}

impl Respond for AssetUploads {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        ok(json!({
            "path": format!("operations/op-{id}"),
            "done": true,
            "response": { "path": format!("assets/{id}"), "assetId": id.to_string() }
        }))
    }
}

/// A finished Assets API operation with no interesting response.
pub fn done_operation() -> ResponseTemplate {
    ok(json!({ "path": "operations/op", "done": true, "response": {} }))
}

// ------------------------------------------------------------------------- request matchers

/// The request carries the API key and no cookie.
pub fn with_api_key(request: &Request) -> bool {
    request
        .headers
        .get("x-api-key")
        .is_some_and(|value| value.as_bytes() == KEY.as_bytes())
        && !request.headers.contains_key("cookie")
}

/// The request carries the cookie (with the Studio user agent) and no API key.
pub fn with_cookie(request: &Request) -> bool {
    let expected = format!(".ROBLOSECURITY={COOKIE}");
    request
        .headers
        .get("cookie")
        .is_some_and(|value| value.as_bytes() == expected.as_bytes())
        && request
            .headers
            .get("user-agent")
            .is_some_and(|value| value.as_bytes() == b"Roblox/WinInet")
        && !request.headers.contains_key("x-api-key")
}

/// The request carries no credentials at all.
pub fn without_credentials(request: &Request) -> bool {
    !request.headers.contains_key("x-api-key") && !request.headers.contains_key("cookie")
}

pub fn body_text(request: &Request) -> String {
    String::from_utf8_lossy(&request.body).into_owned()
}

pub fn body_value(request: &Request) -> Value {
    serde_json::from_slice(&request.body).expect("JSON request body")
}

/// Whether a multipart body has a part with this name.
pub fn has_part(request: &Request, name: &str) -> bool {
    body_text(request).contains(&format!("name=\"{name}\""))
}

/// The text value of a simple multipart part.
pub fn part_value(request: &Request, name: &str) -> Option<String> {
    let body = body_text(request);
    let marker = format!("name=\"{name}\"");
    let start = body.find(&marker)?;
    let after_headers = start + body[start..].find("\r\n\r\n")? + 4;
    let end = after_headers + body[after_headers..].find("\r\n--")?;
    Some(body[after_headers..end].to_owned())
}

/// The JSON value of a multipart part (the Assets API `request` part).
pub fn part_json(request: &Request, name: &str) -> Value {
    let text = part_value(request, name).expect("multipart part");
    serde_json::from_str(&text).expect("JSON multipart part")
}

/// The names of the multipart parts, in order.
pub fn part_names(request: &Request) -> Vec<String> {
    let body = body_text(request);
    body.match_indices(" name=\"")
        .filter_map(|(index, marker)| {
            let rest = &body[index + marker.len()..];
            rest.find('"').map(|end| rest[..end].to_owned())
        })
        .collect()
}

pub fn query(request: &Request, name: &str) -> Option<String> {
    request
        .url
        .query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

// ------------------------------------------------------------------- specs, state and deps

pub fn spec(kind: &str, label: &str, inputs: Value) -> ResourceSpec {
    ResourceSpec {
        id: resource_id(kind, label),
        kind: kind.to_owned(),
        inputs,
        depends_on: Vec::new(),
        order_after: Vec::new(),
    }
}

pub fn state(kind: &str, label: &str, inputs: Value, outputs: Value) -> ResourceState {
    ResourceState {
        id: resource_id(kind, label),
        kind: kind.to_owned(),
        inputs,
        outputs,
        depends_on: Vec::new(),
        applied_dependencies: None,
    }
}

/// `state`, recording `deps` as the dependency outputs it was last applied against (what the
/// engine writes after every apply).
pub fn applied_against(mut state: ResourceState, deps: &DependencyOutputs) -> ResourceState {
    state.applied_dependencies = Some(
        deps.iter()
            .map(|(id, dependency)| (id.clone(), dependency.outputs.clone()))
            .collect(),
    );
    state
}

fn dependency(kind: &str, outputs: Value) -> DependencyOutput {
    DependencyOutput {
        kind: kind.to_owned(),
        outputs,
    }
}

/// Dependencies of a resource that only depends on the experience.
pub fn deps() -> DependencyOutputs {
    let mut map = BTreeMap::new();
    map.insert(
        "experience_singleton".to_owned(),
        dependency(
            kinds::EXPERIENCE,
            json!({ "universeId": UNIVERSE, "startPlaceId": START_PLACE }),
        ),
    );
    DependencyOutputs(map)
}

/// Dependencies of a resource that depends on the experience and on place `label`.
pub fn deps_with_place(label: &str, place_id: u64) -> DependencyOutputs {
    let mut all = deps();
    all.0.insert(
        resource_id(kinds::PLACE, label),
        dependency(kinds::PLACE, json!({ "placeId": place_id })),
    );
    all
}

/// Dependencies of an asset alias: the experience and the asset.
pub fn deps_with_asset(asset_id: u64) -> DependencyOutputs {
    let mut all = deps();
    all.0.insert(
        "asset_marketing/logo.png".to_owned(),
        dependency(kinds::ASSET, json!({ "assetId": asset_id })),
    );
    all
}

pub fn hints(assume_files_current: bool) -> ImportHints {
    ImportHints {
        experience_id: UNIVERSE,
        place_ids: BTreeMap::new(),
        assume_files_current,
    }
}

// ------------------------------------------------------------------------------ error helpers

pub fn missing_auth<T: std::fmt::Debug>(result: Result<T, ProviderError>) -> String {
    match result {
        Err(ProviderError::MissingAuth(message)) => message,
        other => panic!("expected MissingAuth, got {other:?}"),
    }
}

pub fn invalid_inputs<T: std::fmt::Debug>(result: Result<T, ProviderError>) -> String {
    match result {
        Err(ProviderError::InvalidInputs(message)) => message,
        other => panic!("expected InvalidInputs, got {other:?}"),
    }
}

/// A cookie-only operation attempted without a cookie must say that a cookie is needed and
/// how to provide one.
pub fn assert_asks_for_cookie(message: &str) {
    assert!(
        message.contains(".ROBLOSECURITY cookie"),
        "the message should ask for a cookie: {message}"
    );
    assert!(
        message.contains("ROBLOSECURITY environment variable") && message.contains("Studio"),
        "the message should say how to provide one: {message}"
    );
}
