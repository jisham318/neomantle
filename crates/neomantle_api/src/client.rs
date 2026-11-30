//! `RobloxClient`: transport, route selection, CSRF handling, retries and operation polling.

use std::fmt;
use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use reqwest::header::{
    HeaderValue, CONTENT_LENGTH, CONTENT_TYPE, COOKIE, LOCATION, RETRY_AFTER, USER_AGENT,
};
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::auth::{decide_route, ApiKeyInfo, ApiKeyStatus, OperationAuth, Route, RouteDecision};
use crate::credentials::{CookieSource, Credentials};
use crate::error::{parse_error_body, ApiError, ApiResult};
use crate::hosts::Hosts;
use crate::ops;
use crate::serde_util;

const CSRF_HEADER: &str = "x-csrf-token";
const API_KEY_HEADER: &str = "x-api-key";
const COOKIE_USER_AGENT: &str = "Roblox/WinInet";
const DEFAULT_USER_AGENT: &str = concat!("neomantle/", env!("CARGO_PKG_VERSION"));

/// Timeouts, retry limits and backoff timing (DESIGN §3.5). Everything is injectable so tests
/// can run with zero delays; see [`ClientOptions::without_delays`].
#[derive(Debug, Clone, PartialEq)]
pub struct ClientOptions {
    /// TCP/TLS connect timeout. Default 30 s.
    pub connect_timeout: Duration,
    /// Per-request timeout. Default 120 s.
    pub request_timeout: Duration,
    /// Per-request timeout for place file uploads. Default 600 s.
    pub upload_timeout: Duration,
    /// Maximum attempts for a request that keeps answering 429. Default 6.
    pub rate_limit_attempts: u32,
    /// Maximum attempts for a request that keeps failing with 500/502/503/504 or a connection
    /// error. Default 4. Non-idempotent creates are never retried for these reasons once the
    /// request was sent.
    pub server_error_attempts: u32,
    /// First backoff delay; doubles on every retry. Default 1 s.
    pub backoff_base: Duration,
    /// Largest backoff delay. Default 16 s.
    pub backoff_max: Duration,
    /// Adds up to 25 % random jitter to backoff delays. Default true.
    pub jitter: bool,
    /// Upper bound applied to a `retry-after` header. Default 120 s.
    pub max_retry_after: Duration,
    /// First delay between long-running-operation polls; doubles each time. Default 0.5 s.
    pub poll_initial: Duration,
    /// Largest delay between polls. Default 8 s.
    pub poll_max: Duration,
    /// How long to wait for a long-running operation. Default 5 minutes.
    pub poll_timeout: Duration,
    /// Attempts for a place publish that keeps answering HTTP 400. Default 3.
    ///
    /// Roblox intermittently rejects valid place uploads with a bare 400 and accepts the very
    /// same bytes moments later, so a 400 from the Place Publishing API is retried (after
    /// `place_publish_backoff`, doubling: 5 s, 10 s) before it is reported. Set to 1 to
    /// disable.
    pub place_publish_attempts: u32,
    /// First delay between place publish attempts after a 400. Default 5 s.
    pub place_publish_backoff: Duration,
    /// Use the introspected scopes to pick routes before sending anything (DESIGN §3.3).
    /// Default true.
    ///
    /// When false the key is treated as having unknown scopes: API-key routes are always
    /// attempted and a 401/403 falls through to the cookie route. This is an escape hatch for
    /// the case where Roblox reports a scope under a name this crate does not expect, which
    /// would otherwise make a working key look insufficient.
    pub preflight_scopes: bool,
}

impl Default for ClientOptions {
    fn default() -> Self {
        ClientOptions {
            connect_timeout: Duration::from_secs(30),
            request_timeout: Duration::from_secs(120),
            upload_timeout: Duration::from_secs(600),
            rate_limit_attempts: 6,
            server_error_attempts: 4,
            backoff_base: Duration::from_secs(1),
            backoff_max: Duration::from_secs(16),
            jitter: true,
            max_retry_after: Duration::from_secs(120),
            poll_initial: Duration::from_millis(500),
            poll_max: Duration::from_secs(8),
            poll_timeout: Duration::from_secs(300),
            place_publish_attempts: 3,
            place_publish_backoff: Duration::from_secs(5),
            preflight_scopes: true,
        }
    }
}

impl ClientOptions {
    /// Production limits with every delay set to zero (and `retry-after` ignored). For tests.
    pub fn without_delays() -> Self {
        ClientOptions {
            backoff_base: Duration::ZERO,
            backoff_max: Duration::ZERO,
            jitter: false,
            max_retry_after: Duration::ZERO,
            poll_initial: Duration::ZERO,
            poll_max: Duration::ZERO,
            place_publish_backoff: Duration::ZERO,
            ..ClientOptions::default()
        }
    }

    /// Backoff before retry number `retry` (1-based): base × 2^(retry-1), capped, plus jitter.
    pub(crate) fn backoff(&self, retry: u32) -> Duration {
        let factor = 1u32
            .checked_shl(retry.saturating_sub(1))
            .unwrap_or(u32::MAX);
        let delay = self
            .backoff_base
            .checked_mul(factor)
            .unwrap_or(self.backoff_max)
            .min(self.backoff_max);
        if self.jitter && !delay.is_zero() {
            delay + delay.mul_f64(0.25 * random_unit())
        } else {
            delay
        }
    }
}

/// A cheap pseudo-random number in `[0, 1)`; only used to spread retries.
fn random_unit() -> f64 {
    static STATE: AtomicU64 = AtomicU64::new(0);
    let mut x = STATE.load(Ordering::Relaxed);
    if x == 0 {
        x = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15)
            | 1;
    }
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    STATE.store(x, Ordering::Relaxed);
    (x >> 11) as f64 / (1u64 << 53) as f64
}

/// A file to upload: a name (used for the multipart `filename` and to pick the media type from
/// the extension) and its bytes. Cloning is cheap.
#[derive(Clone, PartialEq, Eq)]
pub struct FileContent {
    /// File name including the extension.
    pub file_name: String,
    /// File contents.
    pub bytes: Bytes,
}

impl FileContent {
    /// Wraps bytes already in memory.
    pub fn new(file_name: impl Into<String>, bytes: impl Into<Bytes>) -> Self {
        FileContent {
            file_name: file_name.into(),
            bytes: bytes.into(),
        }
    }

    /// Reads a file from disk.
    pub async fn read(path: impl AsRef<Path>) -> ApiResult<Self> {
        let path = path.as_ref();
        let file_error = |message: String| ApiError::File {
            path: path.display().to_string(),
            message,
        };
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| file_error("the path has no valid file name".to_owned()))?
            .to_owned();
        let bytes = tokio::fs::read(path)
            .await
            .map_err(|e| file_error(e.to_string()))?;
        Ok(FileContent {
            file_name,
            bytes: Bytes::from(bytes),
        })
    }

    /// Lower-cased extension without the dot (`"png"`), if any.
    pub fn extension(&self) -> Option<String> {
        Path::new(&self.file_name)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
    }
}

impl fmt::Debug for FileContent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileContent")
            .field("file_name", &self.file_name)
            .field("len", &self.bytes.len())
            .finish()
    }
}

/// One part of a multipart body. Parts are plain data so the body can be rebuilt for a retry.
///
/// Deliberately not `Debug` (like [`Body`], [`RequestSpec`] and [`ApiResponse`]): request and
/// response bodies must never end up in a log, and some carry credentials (the introspection
/// body holds the API key).
#[derive(Clone)]
pub(crate) enum Part {
    Text {
        name: String,
        value: String,
    },
    Json {
        name: String,
        value: Value,
    },
    File {
        name: String,
        file_name: String,
        content_type: String,
        bytes: Bytes,
    },
}

impl Part {
    pub fn text(name: impl Into<String>, value: impl Into<String>) -> Self {
        Part::Text {
            name: name.into(),
            value: value.into(),
        }
    }

    pub fn json(name: impl Into<String>, value: Value) -> Self {
        Part::Json {
            name: name.into(),
            value,
        }
    }

    pub fn file(name: impl Into<String>, file: &FileContent, content_type: &str) -> Self {
        Part::File {
            name: name.into(),
            file_name: file.file_name.clone(),
            content_type: content_type.to_owned(),
            bytes: file.bytes.clone(),
        }
    }
}

#[derive(Clone)]
pub(crate) enum Body {
    /// No body at all (GET, DELETE).
    None,
    /// An explicit empty body, so `Content-Length: 0` is sent.
    Empty,
    Json(Value),
    Form(Vec<(String, String)>),
    Raw {
        content_type: String,
        bytes: Bytes,
    },
    Multipart(Vec<Part>),
}

/// A request described as data, so it can be rebuilt for CSRF and backoff retries.
#[derive(Clone)]
pub(crate) struct RequestSpec {
    pub method: Method,
    pub url: String,
    pub query: Vec<(String, String)>,
    pub body: Body,
    pub timeout: Option<Duration>,
    /// False for requests that must not be repeated once they may have reached Roblox
    /// (creates, uploads, publishes, restarts): no retry on 5xx / connection errors once sent.
    pub retry_server_errors: bool,
    /// Retry an HTTP 400 answer: total attempts and the first delay (doubling). Only place
    /// publishing sets this; it shares the one retry loop in [`RobloxClient::send`], so it
    /// adds to the 429 budget instead of multiplying with it.
    pub bad_request_retry: Option<(u32, Duration)>,
}

impl RequestSpec {
    pub fn new(method: Method, url: impl Into<String>) -> Self {
        RequestSpec {
            method,
            url: url.into(),
            query: Vec::new(),
            body: Body::None,
            timeout: None,
            retry_server_errors: true,
            bad_request_retry: None,
        }
    }

    pub fn get(url: impl Into<String>) -> Self {
        Self::new(Method::GET, url)
    }

    /// A POST with an explicit empty body; chain `.json(..)` etc. to replace it.
    pub fn post(url: impl Into<String>) -> Self {
        let mut spec = Self::new(Method::POST, url);
        spec.body = Body::Empty;
        spec
    }

    pub fn patch(url: impl Into<String>) -> Self {
        Self::new(Method::PATCH, url)
    }

    pub fn put(url: impl Into<String>) -> Self {
        Self::new(Method::PUT, url)
    }

    pub fn delete(url: impl Into<String>) -> Self {
        Self::new(Method::DELETE, url)
    }

    pub fn query(mut self, name: &str, value: impl ToString) -> Self {
        self.query.push((name.to_owned(), value.to_string()));
        self
    }

    pub fn query_opt(self, name: &str, value: Option<impl ToString>) -> Self {
        match value {
            Some(v) => self.query(name, v),
            None => self,
        }
    }

    pub fn json(mut self, value: Value) -> Self {
        self.body = Body::Json(value);
        self
    }

    pub fn form(mut self, fields: Vec<(String, String)>) -> Self {
        self.body = Body::Form(fields);
        self
    }

    pub fn raw(mut self, content_type: &str, bytes: Bytes) -> Self {
        self.body = Body::Raw {
            content_type: content_type.to_owned(),
            bytes,
        };
        self
    }

    pub fn multipart(mut self, parts: Vec<Part>) -> Self {
        self.body = Body::Multipart(parts);
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Marks a request that must not be repeated after it may have reached Roblox: a create,
    /// an upload, a publish, a restart. A 5xx answer or a transport error after the request
    /// was sent is reported instead of retried; 429 and a failed connect are still retried.
    pub fn non_idempotent(mut self) -> Self {
        self.retry_server_errors = false;
        self
    }

    /// Retries an HTTP 400 answer up to `attempts` times in total, waiting `backoff` and then
    /// twice as long each time (a 400 is a refusal, so repeating it cannot duplicate anything).
    pub fn retry_bad_request(mut self, attempts: u32, backoff: Duration) -> Self {
        self.bad_request_retry = Some((attempts, backoff));
        self
    }
}

/// Serializes a request model to JSON, reporting failure as `InvalidInput`.
pub(crate) fn to_json<T: Serialize>(value: &T) -> ApiResult<Value> {
    serde_json::to_value(value)
        .map_err(|e| ApiError::InvalidInput(format!("could not serialize the request: {e}")))
}

/// A successful (2xx) response.
#[derive(Clone)]
pub(crate) struct ApiResponse {
    pub method: String,
    pub url: String,
    pub body: Bytes,
}

impl ApiResponse {
    pub(crate) fn decode_error(&self, message: String) -> ApiError {
        ApiError::Decode {
            method: self.method.clone(),
            url: self.url.clone(),
            message,
        }
    }

    /// Decodes the JSON body.
    pub fn json<T: DeserializeOwned>(&self) -> ApiResult<T> {
        serde_json::from_slice(&self.body).map_err(|e| self.decode_error(e.to_string()))
    }

    /// Decodes the JSON body, treating an empty body as `T::default()`.
    pub fn json_or_default<T: DeserializeOwned + Default>(&self) -> ApiResult<T> {
        if self.body.iter().all(|b| b.is_ascii_whitespace()) {
            Ok(T::default())
        } else {
            self.json()
        }
    }
}

/// The user a cookie is logged in as (`GET users.roblox.com/v1/users/authenticated`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AuthenticatedUser {
    /// User id.
    #[serde(deserialize_with = "serde_util::u64_or_zero")]
    pub id: u64,
    /// Username.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub name: String,
    /// Display name.
    #[serde(deserialize_with = "serde_util::null_as_default")]
    pub display_name: String,
}

/// A route selected for one logical operation.
#[derive(Clone, Copy)]
struct ChosenRoute {
    route: Route,
    /// True when introspection verified that the key holds the operation's scopes.
    verified: bool,
}

/// Whether a refused API-key request may be repeated on the cookie route.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CookieFallback {
    /// Yes, when the refusal is about the credential (DESIGN §3.3).
    OnCredentialRejection,
    /// Never once the request was sent: the operation can spend Robux.
    Never,
}

/// How a multi-step operation started; see [`RobloxClient::begin`].
pub(crate) enum Begun {
    /// The first request succeeded on the API-key route; finish the operation with the key.
    ApiKey(ApiResponse),
    /// Nothing has been changed; run the whole operation on the cookie route.
    Cookie,
}

struct Inner {
    http: reqwest::Client,
    hosts: Hosts,
    options: ClientOptions,
    api_key: Option<String>,
    cookie_source: CookieSource,
    cookie: OnceLock<Option<String>>,
    key_status: tokio::sync::OnceCell<ApiKeyStatus>,
    csrf: Mutex<Option<String>>,
}

/// The Roblox API client. Cheap to clone; clones share credentials, the introspection cache
/// and the CSRF token.
#[derive(Clone)]
pub struct RobloxClient {
    inner: Arc<Inner>,
}

impl fmt::Debug for RobloxClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RobloxClient")
            .field("hosts", &self.inner.hosts)
            .field(
                "api_key",
                &self.inner.api_key.as_ref().map(|_| "<redacted>"),
            )
            .field("cookie", &self.inner.cookie_source)
            .finish_non_exhaustive()
    }
}

impl RobloxClient {
    /// Creates a client with production timeouts and retry limits.
    pub fn new(credentials: Credentials, hosts: Hosts) -> ApiResult<Self> {
        Self::with_options(credentials, hosts, ClientOptions::default())
    }

    /// Creates a client with explicit [`ClientOptions`].
    pub fn with_options(
        credentials: Credentials,
        hosts: Hosts,
        options: ClientOptions,
    ) -> ApiResult<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(options.connect_timeout)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(DEFAULT_USER_AGENT)
            .build()
            .map_err(|e| ApiError::Transport {
                method: "INIT".to_owned(),
                url: String::new(),
                message: format!("could not create the HTTP client: {}", describe(&e)),
            })?;
        let api_key = credentials
            .api_key
            .map(|k| k.trim().to_owned())
            .filter(|k| !k.is_empty());
        Ok(RobloxClient {
            inner: Arc::new(Inner {
                http,
                hosts: hosts.normalized(),
                options,
                api_key,
                cookie_source: credentials.cookie,
                cookie: OnceLock::new(),
                key_status: tokio::sync::OnceCell::new(),
                csrf: Mutex::new(None),
            }),
        })
    }

    /// The base URLs in use.
    pub fn hosts(&self) -> &Hosts {
        &self.inner.hosts
    }

    /// The options in use.
    pub fn options(&self) -> &ClientOptions {
        &self.inner.options
    }

    /// Whether an API key was configured.
    pub fn has_api_key(&self) -> bool {
        self.inner.api_key.is_some()
    }

    /// Whether a cookie can be resolved. **Resolves a lazy cookie source** (at most once per
    /// client), so only call this when a cookie is really needed; [`RobloxClient::route_for`]
    /// does that for you.
    pub fn has_cookie(&self) -> bool {
        self.cookie().is_some()
    }

    fn cookie(&self) -> Option<&str> {
        self.inner
            .cookie
            .get_or_init(|| {
                let value = self.inner.cookie_source.resolve();
                log::debug!(
                    "resolved the .ROBLOSECURITY cookie source: {}",
                    if value.is_some() { "found" } else { "none" }
                );
                value
            })
            .as_deref()
    }

    // ---------------------------------------------------------------- introspection

    /// Introspects the API key (`POST {apis}/api-keys/v1/introspect`, key in the body, no auth
    /// header, no scope needed). Fetched once per client and cached, including failures.
    pub async fn api_key_status(&self) -> ApiKeyStatus {
        self.inner
            .key_status
            .get_or_init(|| self.introspect())
            .await
            .clone()
    }

    /// The introspected key, or `None` when no key is configured or introspection failed.
    pub async fn api_key_info(&self) -> Option<Arc<ApiKeyInfo>> {
        match self.api_key_status().await {
            ApiKeyStatus::Known(info) => Some(info),
            _ => None,
        }
    }

    /// The user the API key acts as (`authorizedUserId` from introspection).
    pub async fn authorized_user_id(&self) -> Option<u64> {
        self.api_key_info().await.and_then(|i| i.authorized_user_id)
    }

    async fn introspect(&self) -> ApiKeyStatus {
        let Some(key) = self.inner.api_key.as_deref() else {
            return ApiKeyStatus::NotConfigured;
        };
        let spec = RequestSpec::post(format!("{}/api-keys/v1/introspect", self.inner.hosts.apis))
            .json(serde_json::json!({ "apiKey": key }));
        // A 200 whose body is not the documented shape says nothing about the key's scopes:
        // reading it as "a key with no scopes" would rule out every API-key route (DESIGN §3.2).
        let result = match self.send(Route::Public, &spec).await {
            Ok(response) => ApiKeyInfo::from_introspection(&response.body)
                .map_err(|message| response.decode_error(message).to_string()),
            Err(e) => Err(e.to_string()),
        };
        match result {
            Ok(info) => {
                log::debug!(
                    "API key \"{}\" introspected: {} scope entries",
                    info.name,
                    info.scopes.len()
                );
                ApiKeyStatus::Known(Arc::new(info))
            }
            Err(e) => {
                // Belt and braces: the key is only ever sent in the body, but make sure an
                // error text that echoes it can never reach the log.
                let reason = e.replace(key, "<redacted>");
                log::warn!(
                    "could not introspect the API key ({reason}); its scopes are unknown, so \
                     API-key routes will be attempted"
                );
                ApiKeyStatus::Unknown { reason }
            }
        }
    }

    /// The user the cookie is logged in as.
    ///
    /// `GET {users}/v1/users/authenticated` — cookie only.
    pub async fn authenticated_user(&self) -> ApiResult<AuthenticatedUser> {
        let url = format!("{}/v1/users/authenticated", self.inner.hosts.users);
        let result = self
            .execute(&ops::AUTHENTICATED_USER, |_| RequestSpec::get(url.clone()))
            .await;
        match result {
            Ok(response) => response.json(),
            Err(e) if e.is_unauthorized() => Err(ApiError::InvalidCookie),
            Err(e) => Err(e),
        }
    }

    // ---------------------------------------------------------------- route selection

    /// Which route `op` would take with this client's credentials, and why not the other.
    ///
    /// Makes no network call beyond the (cached) key introspection. A lazy cookie source is
    /// only resolved when the API key cannot do the operation and a cookie route exists.
    pub async fn route_for(&self, op: &OperationAuth) -> RouteDecision {
        if op.is_public() {
            return RouteDecision::Public;
        }
        let key = if !op.api_key_route {
            // The key is irrelevant; do not spend an introspection call on it.
            ApiKeyStatus::NotConfigured
        } else if !self.inner.options.preflight_scopes && self.has_api_key() {
            ApiKeyStatus::Unknown {
                reason: "scope preflight is disabled".to_owned(),
            }
        } else {
            self.api_key_status().await
        };
        decide_route(op, &key, || self.has_cookie())
    }

    /// The route to use for `op`, or `ApiError::MissingAuth` explaining what to add.
    pub async fn require_route(&self, op: &OperationAuth) -> ApiResult<Route> {
        Ok(self.choose_route(op).await?.route)
    }

    /// Selects the route for `op`, remembering whether introspection verified that the key
    /// holds the operation's scopes. Called once per logical operation.
    async fn choose_route(&self, op: &OperationAuth) -> ApiResult<ChosenRoute> {
        match self.route_for(op).await {
            RouteDecision::Public => Ok(ChosenRoute {
                route: Route::Public,
                verified: false,
            }),
            RouteDecision::ApiKey { verified } => Ok(ChosenRoute {
                route: Route::ApiKey,
                verified,
            }),
            RouteDecision::Cookie { reason } => {
                if op.api_key_route {
                    log::debug!("{}: using the cookie route ({reason})", op.name);
                }
                Ok(ChosenRoute {
                    route: Route::Cookie,
                    verified: false,
                })
            }
            RouteDecision::Unavailable {
                reason,
                missing_scopes,
            } => Err(ApiError::MissingAuth {
                operation: op.name.to_owned(),
                scopes: missing_scopes,
                cookie_supported: op.cookie_route,
                message: reason,
            }),
        }
    }

    /// Decides what happens after the API-key route refused the **first** request of an
    /// operation, i.e. while nothing has been changed yet. `Ok(())` means the operation may
    /// run on the cookie route instead (a warning was logged); `Err` is the error to report.
    ///
    /// When introspection verified the key's scopes, only an answer that says the *key* is the
    /// problem counts ([`ApiError::is_scope_rejection`]): a 403 about the resource ("you do
    /// not have permission to spend this group's funds") would be just as true for the cookie
    /// user, or worse, succeed with somebody else's identity and money. When the scopes are
    /// unknown the broader [`ApiError::is_credential_rejection`] applies (DESIGN §3.2, §3.3).
    fn after_key_refusal(
        &self,
        op: &OperationAuth,
        chosen: ChosenRoute,
        fallback: CookieFallback,
        err: ApiError,
    ) -> ApiResult<()> {
        let credential_problem = if chosen.verified {
            err.is_scope_rejection()
        } else {
            err.is_credential_rejection()
        };
        if !credential_problem {
            return Err(err);
        }
        if !op.cookie_route {
            return Err(annotate_rejection(
                err,
                op,
                "; this operation has no cookie fallback",
            ));
        }
        if fallback == CookieFallback::Never {
            return Err(annotate_rejection(
                err,
                op,
                "; it was not retried with the .ROBLOSECURITY cookie because it can spend Robux",
            ));
        }
        if !self.has_cookie() {
            return Err(annotate_rejection(
                err,
                op,
                "; a .ROBLOSECURITY cookie would also work but none was found",
            ));
        }
        log::warn!(
            "{}: the API key was refused ({}); it is probably missing {}{}. Retrying with the \
             .ROBLOSECURITY cookie.",
            op.name,
            short_http(&err),
            scope_words(op.scopes),
            op.target.describe(),
        );
        Ok(())
    }

    /// Sends one request on the selected route. If the API-key route refuses it for a
    /// credential reason (see [`Self::after_key_refusal`]) and a cookie route exists and a
    /// cookie is available, sends it once more on the cookie route (DESIGN §3.3).
    /// `build` is called once per route and must describe the request for that route.
    pub(crate) async fn execute<F>(&self, op: &OperationAuth, build: F) -> ApiResult<ApiResponse>
    where
        F: Fn(Route) -> RequestSpec,
    {
        self.execute_with(op, CookieFallback::OnCredentialRejection, build)
            .await
    }

    /// Like [`Self::execute`], but once the request was sent on the API-key route it is never
    /// repeated on the cookie route. For operations that can spend Robux: the cookie may
    /// belong to somebody else than the key's owner, with other funds.
    pub(crate) async fn execute_without_fallback<F>(
        &self,
        op: &OperationAuth,
        build: F,
    ) -> ApiResult<ApiResponse>
    where
        F: Fn(Route) -> RequestSpec,
    {
        self.execute_with(op, CookieFallback::Never, build).await
    }

    async fn execute_with<F>(
        &self,
        op: &OperationAuth,
        fallback: CookieFallback,
        build: F,
    ) -> ApiResult<ApiResponse>
    where
        F: Fn(Route) -> RequestSpec,
    {
        let chosen = self.choose_route(op).await?;
        match self.send(chosen.route, &build(chosen.route)).await {
            Err(err) if chosen.route == Route::ApiKey => {
                self.after_key_refusal(op, chosen, fallback, err)?;
                self.send(Route::Cookie, &build(Route::Cookie)).await
            }
            other => other,
        }
    }

    /// Starts an operation that takes several requests and differs between the routes (the
    /// experience icon and thumbnails). The route is chosen here, once, for the whole
    /// operation:
    ///
    /// * API-key route: `first` describes the operation's first request, which is sent.
    ///   [`Begun::ApiKey`] carries its response and the caller finishes the operation with the
    ///   key; whatever goes wrong from then on is an error, never a reason to start over with
    ///   the cookie, because the first request already changed something.
    /// * Cookie route — chosen up front, or because the key was refused for a credential
    ///   reason on that first request, before anything was changed: [`Begun::Cookie`], and the
    ///   caller runs the whole operation with the cookie.
    pub(crate) async fn begin<F>(&self, op: &OperationAuth, first: F) -> ApiResult<Begun>
    where
        F: FnOnce() -> ApiResult<RequestSpec>,
    {
        let chosen = self.choose_route(op).await?;
        if chosen.route == Route::Cookie {
            return Ok(Begun::Cookie);
        }
        match self.send(chosen.route, &first()?).await {
            Ok(response) => Ok(Begun::ApiKey(response)),
            Err(err) if chosen.route == Route::ApiKey => {
                self.after_key_refusal(op, chosen, CookieFallback::OnCredentialRejection, err)?;
                Ok(Begun::Cookie)
            }
            Err(err) => Err(err),
        }
    }

    // ---------------------------------------------------------------- transport

    fn store_csrf(&self, token: &str) {
        let mut cached = self
            .inner
            .csrf
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if cached.as_deref() != Some(token) {
            *cached = Some(token.to_owned());
        }
    }

    fn cached_csrf(&self) -> Option<String> {
        self.inner
            .csrf
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// `csrf` is the token to send on the cookie route (ignored on the others).
    fn build_request(
        &self,
        route: Route,
        spec: &RequestSpec,
        url: &url::Url,
        csrf: Option<&str>,
    ) -> ApiResult<reqwest::RequestBuilder> {
        let mut req = self
            .inner
            .http
            .request(spec.method.clone(), url.clone())
            .timeout(spec.timeout.unwrap_or(self.inner.options.request_timeout));

        match route {
            Route::Public => {}
            Route::ApiKey => {
                let key =
                    self.inner.api_key.as_deref().ok_or_else(|| {
                        ApiError::InvalidInput("no API key is configured".to_owned())
                    })?;
                let mut value = HeaderValue::from_str(key).map_err(|_| {
                    ApiError::InvalidInput(
                        "the API key contains characters that cannot be sent in an HTTP header"
                            .to_owned(),
                    )
                })?;
                value.set_sensitive(true);
                req = req.header(API_KEY_HEADER, value);
            }
            Route::Cookie => {
                let cookie = self.cookie().ok_or_else(|| {
                    ApiError::InvalidInput("no .ROBLOSECURITY cookie is available".to_owned())
                })?;
                let mut value = HeaderValue::from_str(&format!(".ROBLOSECURITY={cookie}"))
                    .map_err(|_| ApiError::InvalidCookie)?;
                value.set_sensitive(true);
                req = req
                    .header(COOKIE, value)
                    .header(USER_AGENT, COOKIE_USER_AGENT);
                if let Some(token) = csrf {
                    if let Ok(mut token) = HeaderValue::from_str(token) {
                        token.set_sensitive(true);
                        req = req.header(CSRF_HEADER, token);
                    }
                }
            }
        }

        req = match &spec.body {
            Body::None => req,
            // hyper omits Content-Length for an empty body; Roblox's legacy endpoints (and the
            // gateway's "requests with a body" rule) want an explicit zero.
            Body::Empty => req.header(CONTENT_LENGTH, "0"),
            Body::Json(value) => req.json(value),
            Body::Form(fields) => req.form(fields),
            Body::Raw {
                content_type,
                bytes,
            } => req
                .header(CONTENT_TYPE, content_type.as_str())
                .body(bytes.clone()),
            Body::Multipart(parts) => req.multipart(build_form(parts)?),
        };
        Ok(req)
    }

    /// Sends `spec` on `route`, handling CSRF, 429 and 5xx retries (DESIGN §3.4, §3.5).
    pub(crate) async fn send(&self, route: Route, spec: &RequestSpec) -> ApiResult<ApiResponse> {
        let options = &self.inner.options;
        let method = spec.method.as_str().to_owned();
        let url = if spec.query.is_empty() {
            url::Url::parse(&spec.url)
        } else {
            url::Url::parse_with_params(&spec.url, &spec.query)
        }
        .map_err(|e| ApiError::InvalidInput(format!("invalid URL {}: {e}", spec.url)))?;
        let url_text = url.to_string();
        let timeout = spec.timeout.unwrap_or(options.request_timeout);

        // One loop and one set of counters for every kind of retry, so the budgets add up
        // instead of multiplying.
        let mut rate_limited = 0u32;
        let mut failures = 0u32;
        let mut bad_requests = 0u32;
        let mut csrf_retried = false;

        loop {
            // The token this attempt sends. Whether a 403 brought a *new* token is judged
            // against it, not against the shared cache: a concurrent request may have cached
            // the very same token a moment ago, and this request still has to be repeated.
            let sent_csrf = if route == Route::Cookie {
                self.cached_csrf()
            } else {
                None
            };
            let request = self.build_request(route, spec, &url, sent_csrf.as_deref())?;

            // Send and read the whole body; both can fail at the transport level.
            let outcome = async {
                let response = request.send().await?;
                let status = response.status().as_u16();
                let header = |name: &str| {
                    response
                        .headers()
                        .get(name)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned)
                };
                let csrf = header(CSRF_HEADER);
                let retry_after = header(RETRY_AFTER.as_str());
                let location = header(LOCATION.as_str());
                let body = response.bytes().await?;
                Ok::<_, reqwest::Error>((status, csrf, retry_after, location, body))
            }
            .await;

            let (status, csrf, retry_after, location, body) = match outcome {
                Ok(parts) => parts,
                Err(e) => {
                    log::debug!("{method} {url_text} -> transport error [{route}]");
                    // A failed connect never reached Roblox, so it is always safe to repeat.
                    // Anything else may have been processed: repeat only idempotent requests.
                    let retryable = e.is_connect() || (spec.retry_server_errors && !e.is_timeout());
                    failures += 1;
                    if retryable && failures < options.server_error_attempts {
                        tokio::time::sleep(options.backoff(failures)).await;
                        continue;
                    }
                    if e.is_timeout() {
                        return Err(ApiError::Timeout {
                            what: format!("{method} {url_text}"),
                            seconds: timeout.as_secs(),
                        });
                    }
                    return Err(ApiError::Transport {
                        method,
                        url: url_text,
                        message: describe(&e),
                    });
                }
            };

            log::debug!("{method} {url_text} -> {status} [{route}]");

            if route == Route::Cookie {
                if let Some(token) = csrf.as_deref() {
                    self.store_csrf(token);
                    let is_new = sent_csrf.as_deref() != Some(token);
                    if status == 403 && is_new && !csrf_retried {
                        csrf_retried = true;
                        log::debug!("{method} {url_text}: retrying with a fresh CSRF token");
                        continue;
                    }
                }
            }

            if (200..300).contains(&status) {
                return Ok(ApiResponse {
                    method,
                    url: url_text,
                    body,
                });
            }

            if (300..400).contains(&status) {
                let target = location.unwrap_or_default();
                if route == Route::Cookie && is_login_redirect(&target) {
                    return Err(ApiError::InvalidCookie);
                }
                return Err(ApiError::Http {
                    status,
                    method,
                    url: url_text,
                    message: format!("unexpected redirect to {target}"),
                    code: None,
                });
            }

            if status == 429 {
                rate_limited += 1;
                if rate_limited < options.rate_limit_attempts {
                    let delay = match parse_retry_after(retry_after.as_deref()) {
                        Some(requested) => requested.min(options.max_retry_after),
                        None => options.backoff(rate_limited),
                    };
                    log::debug!(
                        "{method} {url_text}: rate limited, waiting {} ms",
                        delay.as_millis()
                    );
                    tokio::time::sleep(delay).await;
                    continue;
                }
            } else if matches!(status, 500 | 502 | 503 | 504) && spec.retry_server_errors {
                failures += 1;
                if failures < options.server_error_attempts {
                    tokio::time::sleep(options.backoff(failures)).await;
                    continue;
                }
            } else if let (400, Some((attempts, backoff))) = (status, spec.bad_request_retry) {
                bad_requests += 1;
                if bad_requests < attempts {
                    let factor = 1u32.checked_shl(bad_requests - 1).unwrap_or(u32::MAX);
                    let delay = backoff.saturating_mul(factor);
                    log::warn!(
                        "{method} {url_text} was rejected with HTTP 400 (attempt {bad_requests} \
                         of {attempts}); Roblox does this intermittently, retrying in {} s",
                        delay.as_secs()
                    );
                    tokio::time::sleep(delay).await;
                    continue;
                }
            }

            let parsed = parse_error_body(status, &body);
            return Err(ApiError::Http {
                status,
                method,
                url: url_text,
                message: parsed.message,
                code: parsed.code,
            });
        }
    }

    /// Polls a long-running operation: `check` returns `Ok(Some(value))` once it is done.
    /// Waits 0.5, 1, 2, 4, 8, 8, … s between checks for up to five minutes (DESIGN §3.5).
    pub(crate) async fn poll<T, F, Fut>(&self, what: &str, check: F) -> ApiResult<T>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = ApiResult<Option<T>>>,
    {
        let options = &self.inner.options;
        let started = Instant::now();
        let mut delay = options.poll_initial;
        loop {
            if started.elapsed() + delay > options.poll_timeout {
                return Err(ApiError::Timeout {
                    what: format!("waiting for {what}"),
                    seconds: options.poll_timeout.as_secs(),
                });
            }
            tokio::time::sleep(delay).await;
            if let Some(value) = check().await? {
                return Ok(value);
            }
            delay = delay.saturating_mul(2).min(options.poll_max);
        }
    }
}

fn build_form(parts: &[Part]) -> ApiResult<reqwest::multipart::Form> {
    use reqwest::multipart::{Form, Part as ReqPart};
    let bad_type = |content_type: &str| {
        ApiError::InvalidInput(format!("invalid multipart content type {content_type}"))
    };
    let mut form = Form::new();
    for part in parts {
        form = match part {
            Part::Text { name, value } => form.text(name.clone(), value.clone()),
            Part::Json { name, value } => form.part(
                name.clone(),
                ReqPart::text(value.to_string())
                    .mime_str("application/json")
                    .map_err(|_| bad_type("application/json"))?,
            ),
            Part::File {
                name,
                file_name,
                content_type,
                bytes,
            } => form.part(
                name.clone(),
                ReqPart::stream_with_length(reqwest::Body::from(bytes.clone()), bytes.len() as u64)
                    .file_name(file_name.clone())
                    .mime_str(content_type)
                    .map_err(|_| bad_type(content_type))?,
            ),
        };
    }
    Ok(form)
}

/// `retry-after` in seconds (the only form Roblox sends); fractional values are accepted.
fn parse_retry_after(value: Option<&str>) -> Option<Duration> {
    let seconds: f64 = value?.trim().parse().ok()?;
    (seconds.is_finite() && seconds >= 0.0).then(|| Duration::from_secs_f64(seconds.min(86_400.0)))
}

fn is_login_redirect(location: &str) -> bool {
    let l = location.to_ascii_lowercase();
    l.contains("/newlogin") || l.contains("/login")
}

/// A reqwest error with its causes, without the URL (the caller reports it separately).
fn describe(error: &reqwest::Error) -> String {
    let mut text = error.to_string();
    if let Some(url) = error.url() {
        text = text.replace(&format!(" for url ({url})"), "");
    }
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}

fn scope_words(scopes: &[&str]) -> String {
    match scopes {
        [] => "the required permission".to_owned(),
        [one] => format!("scope {one}"),
        many => format!("scopes {}", many.join(", ")),
    }
}

fn short_http(err: &ApiError) -> String {
    match err {
        ApiError::Http {
            status, message, ..
        } => format!("HTTP {status}: {message}"),
        other => other.to_string(),
    }
}

/// Adds the scope requirement to a credential rejection that could not be worked around, so
/// "Scope not authorized." becomes actionable. `fallback` says why the cookie did not help.
fn annotate_rejection(err: ApiError, op: &OperationAuth, fallback: &str) -> ApiError {
    match err {
        ApiError::Http {
            status,
            method,
            url,
            message,
            code,
        } if !message.contains(" needs a") => {
            let needs = if op.scopes.is_empty() {
                "a valid API key whose owner can manage the resource".to_owned()
            } else {
                format!(
                    "an API key with {}{}",
                    scope_words(op.scopes),
                    op.target.describe()
                )
            };
            ApiError::Http {
                status,
                method,
                url,
                message: format!("{message} ({} needs {needs}{fallback})", op.name),
                code,
            }
        }
        other => other,
    }
}

/// Shape shared by the legacy cursor-paginated lists (`develop`, `badges`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", bound(deserialize = "T: DeserializeOwned"))]
pub(crate) struct CursorPage<T> {
    #[serde(default)]
    pub next_page_cursor: Option<String>,
    #[serde(default = "Vec::new", deserialize_with = "serde_util::null_as_default")]
    pub data: Vec<T>,
}

/// Guard against a server that keeps returning the same cursor.
pub(crate) const MAX_PAGES: usize = 10_000;

/// Normalises "no more pages": `null`, absent and `""` all mean the end.
pub(crate) fn next_token(token: Option<String>) -> Option<String> {
    token.filter(|t| !t.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_and_caps() {
        let o = ClientOptions {
            jitter: false,
            ..ClientOptions::default()
        };
        let secs: Vec<u64> = (1..=7).map(|n| o.backoff(n).as_secs()).collect();
        assert_eq!(secs, vec![1, 2, 4, 8, 16, 16, 16]);
        assert_eq!(o.backoff(200), Duration::from_secs(16));
    }

    #[test]
    fn jitter_adds_at_most_a_quarter() {
        let o = ClientOptions::default();
        for _ in 0..200 {
            let d = o.backoff(2);
            assert!(d >= Duration::from_secs(2) && d <= Duration::from_millis(2500));
        }
        assert_eq!(ClientOptions::without_delays().backoff(3), Duration::ZERO);
    }

    #[test]
    fn retry_after_parsing() {
        assert_eq!(parse_retry_after(Some("3")), Some(Duration::from_secs(3)));
        assert_eq!(
            parse_retry_after(Some(" 0.5 ")),
            Some(Duration::from_millis(500))
        );
        assert_eq!(parse_retry_after(Some("soon")), None);
        assert_eq!(parse_retry_after(Some("-1")), None);
        assert_eq!(parse_retry_after(None), None);
    }

    #[test]
    fn login_redirects() {
        assert!(is_login_redirect(
            "https://www.roblox.com/NewLogin?returnUrl=x"
        ));
        assert!(is_login_redirect("/login"));
        assert!(!is_login_redirect("https://www.roblox.com/games/1"));
    }

    #[test]
    fn debug_hides_credentials() {
        let client = RobloxClient::new(
            Credentials {
                api_key: Some("SECRET-KEY".to_owned()),
                cookie: CookieSource::Value("SECRET-COOKIE".to_owned()),
            },
            Hosts::default(),
        )
        .expect("client");
        let text = format!("{client:?}");
        assert!(!text.contains("SECRET"), "{text}");
    }

    #[test]
    fn file_content_extension_and_debug() {
        let f = FileContent::new("Icon.PNG", vec![1u8, 2, 3]);
        assert_eq!(f.extension().as_deref(), Some("png"));
        assert_eq!(
            format!("{f:?}"),
            "FileContent { file_name: \"Icon.PNG\", len: 3 }"
        );
        assert_eq!(FileContent::new("noext", Bytes::new()).extension(), None);
    }

    #[test]
    fn tokens_end_on_empty() {
        assert_eq!(next_token(None), None);
        assert_eq!(next_token(Some(String::new())), None);
        assert_eq!(next_token(Some("abc".to_owned())), Some("abc".to_owned()));
    }
}
