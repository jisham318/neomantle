//! State in an S3-compatible object store (AWS S3, Cloudflare R2, MinIO, ...).
//!
//! Only GET and PUT of one object are needed, so requests are signed here (see `sigv4`) instead
//! of pulling in an SDK.
//!
//! The store has no lock that every S3-compatible implementation supports. Instead, a run's
//! writes are conditional: `If-Match: <etag of what was read>` (or `If-None-Match: *` when
//! there was no object), so a write that would overwrite somebody else's is refused with 412,
//! and is then redone on top of what is there now.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use neomantle_core::ResourceState;
use reqwest::{Method, StatusCode};
use url::Url;

use super::sigv4::{self, SigningKey, SigningRequest};
use super::{StateBackend, StateError, StateFile, STATE_FILE_SUFFIX};

const CONTENT_TYPE: &str = "application/yaml";
const ATTEMPTS: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_millis(500);
/// How often a read-merge-write is tried before giving up on an object that keeps changing.
const CONFLICT_ATTEMPTS: u32 = 5;

/// Where the state object lives. Mirrors `state: { remote: { region, bucket, key, endpoint? } }`
/// in the config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S3Config {
    /// Signing region (`us-east-1`, or whatever the store expects, e.g. `auto` for R2).
    pub region: String,
    pub bucket: String,
    /// The object is `<key>.neomantle-state.yml`. May contain `/`.
    pub key: String,
    /// Base URL of an S3-compatible store. When set, requests go to `<endpoint>/<bucket>/<object>`
    /// (path-style). When unset, AWS S3 in `region` is used.
    pub endpoint: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct S3Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
}

impl fmt::Debug for S3Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3Credentials")
            .field("access_key_id", &self.access_key_id)
            .field("secret_access_key", &"<redacted>")
            .field(
                "session_token",
                &self.session_token.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

impl S3Credentials {
    /// Reads `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and, if set, `AWS_SESSION_TOKEN`.
    ///
    /// Surrounding whitespace is removed from each value (a secret pasted into a CI variable
    /// often ends in a newline, which would only show up as `SignatureDoesNotMatch`), and a
    /// value that is empty after that counts as not set.
    pub fn from_env() -> Result<Self, StateError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Like [`from_env`](Self::from_env) with the environment supplied by the caller.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, StateError> {
        let get = |name: &'static str| {
            lookup(name)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let required = |name: &'static str| get(name).ok_or(StateError::MissingCredentials(name));
        Ok(S3Credentials {
            access_key_id: required("AWS_ACCESS_KEY_ID")?,
            secret_access_key: required("AWS_SECRET_ACCESS_KEY")?,
            session_token: get("AWS_SESSION_TOKEN"),
        })
    }
}

/// The state file as one object in a bucket.
///
/// There is no lock. [`open_for_writing`](StateBackend::open_for_writing) and
/// [`save_environment`](StateBackend::save_environment) write conditionally on what they read
/// and redo their work when the object changed in between, so concurrent runs for different
/// environments both keep their results. [`save`](StateBackend::save) replaces the object
/// whatever it holds.
#[derive(Debug)]
pub struct S3Backend {
    config: S3Config,
    credentials: S3Credentials,
    client: reqwest::Client,
    url: Url,
    /// The `Host` header value the HTTP client will send, which is part of the signature.
    host: String,
    canonical_uri: String,
    retry_delay: Duration,
    /// Set once the store answered a conditional write with "not implemented".
    unconditional: AtomicBool,
}

/// The state object as the store returned it.
struct Fetched {
    body: String,
    /// The `ETag` header, exactly as sent. A store that sends none, or only a weak one (which
    /// `If-Match` never matches), gets unconditional writes.
    etag: Option<String>,
}

/// What a write requires of the object it replaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Precondition<'a> {
    /// Nothing: replace whatever is there.
    None,
    /// The object is still the version with this `ETag`.
    Unchanged(&'a str),
    /// There is still no object.
    Absent,
}

impl<'a> Precondition<'a> {
    /// What to require after having read `fetched`.
    fn after(fetched: Option<&'a Fetched>) -> Self {
        match fetched {
            None => Precondition::Absent,
            Some(Fetched {
                etag: Some(etag), ..
            }) => Precondition::Unchanged(etag),
            Some(Fetched { etag: None, .. }) => Precondition::None,
        }
    }

    fn header(self) -> Option<(&'static str, &'a str)> {
        match self {
            Precondition::None => None,
            Precondition::Unchanged(etag) => Some(("if-match", etag)),
            Precondition::Absent => Some(("if-none-match", "*")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Written {
    Yes,
    /// The precondition did not hold: somebody else wrote in between.
    Conflict,
}

fn invalid(message: impl Into<String>) -> StateError {
    StateError::InvalidConfig(message.into())
}

/// Text between `<tag>` and `</tag>`, enough for S3's flat error documents.
fn xml_field<'a>(body: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let start = body.find(&open)? + open.len();
    let end = body[start..].find(&format!("</{tag}>"))? + start;
    Some(body[start..end].trim())
}

fn describe_failure(status: StatusCode, body: &str) -> String {
    match (xml_field(body, "Code"), xml_field(body, "Message")) {
        (Some(code), Some(message)) => format!("HTTP {status}: {code}: {message}"),
        (Some(code), None) => format!("HTTP {status}: {code}"),
        _ => {
            let snippet: String = body.trim().chars().take(200).collect();
            if snippet.is_empty() {
                format!("HTTP {status}")
            } else {
                format!("HTTP {status}: {snippet}")
            }
        }
    }
}

impl S3Backend {
    /// Uses the credentials in the environment (see [`S3Credentials::from_env`]).
    pub fn new(config: S3Config) -> Result<Self, StateError> {
        Self::with_credentials(config, S3Credentials::from_env()?)
    }

    pub fn with_credentials(
        config: S3Config,
        credentials: S3Credentials,
    ) -> Result<Self, StateError> {
        let key = config.key.trim_start_matches('/');
        if config.region.trim().is_empty() {
            return Err(invalid("`region` is empty"));
        }
        if config.bucket.trim().is_empty() || config.bucket.contains('/') {
            return Err(invalid(format!(
                "`bucket` is not a bucket name: {:?}",
                config.bucket
            )));
        }
        if key.is_empty() {
            return Err(invalid("`key` is empty"));
        }
        if key
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
        {
            return Err(invalid(format!(
                "`key` must not contain empty, `.` or `..` path segments: {:?}",
                config.key
            )));
        }
        let object = sigv4::uri_encode_path(&format!("{key}{STATE_FILE_SUFFIX}"));
        let bucket = sigv4::uri_encode_path(&config.bucket);

        let text = match &config.endpoint {
            Some(endpoint) => {
                format!(
                    "{}/{bucket}/{object}",
                    endpoint.trim().trim_end_matches('/')
                )
            }
            // Virtual-hosted style, except for bucket names the wildcard certificate of
            // `*.s3.<region>.amazonaws.com` cannot cover.
            None if config.bucket.contains('.') => format!(
                "https://s3.{}.amazonaws.com/{bucket}/{object}",
                config.region
            ),
            None => format!(
                "https://{bucket}.s3.{}.amazonaws.com/{object}",
                config.region
            ),
        };
        let url =
            Url::parse(&text).map_err(|e| invalid(format!("cannot build the URL {text}: {e}")))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(invalid(format!(
                "`endpoint` must be an http(s) URL, got {}",
                url.scheme()
            )));
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(invalid("`endpoint` must not have a query or fragment"));
        }
        let host = match (url.host_str(), url.port()) {
            (Some(host), Some(port)) => format!("{host}:{port}"),
            (Some(host), None) => host.to_owned(),
            (None, _) => return Err(invalid(format!("`endpoint` has no host: {text}"))),
        };
        // The path is signed as written here and sent as the URL parser kept it; they have to
        // be the same string.
        let canonical_uri = url.path().to_owned();
        if !text.ends_with(&canonical_uri) {
            return Err(invalid(format!(
                "the object path of {text} is not in canonical form"
            )));
        }

        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|e| invalid(format!("cannot set up the HTTP client: {e}")))?;

        Ok(S3Backend {
            config,
            credentials,
            client,
            url,
            host,
            canonical_uri,
            retry_delay: RETRY_DELAY,
            unconditional: AtomicBool::new(false),
        })
    }

    /// Changes the pause before the first retry of a failed request (it doubles each time).
    pub fn with_retry_delay(mut self, delay: Duration) -> Self {
        self.retry_delay = delay;
        self
    }

    /// The URL of the state object.
    pub fn url(&self) -> &Url {
        &self.url
    }

    fn remote_error(&self, message: impl Into<String>) -> StateError {
        StateError::Remote {
            location: self.location(),
            message: message.into(),
        }
    }

    async fn send_once(
        &self,
        method: &Method,
        body: Option<&[u8]>,
        precondition: Precondition<'_>,
    ) -> Result<reqwest::Response, reqwest::Error> {
        let amz_date = chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let payload_hash = sigv4::sha256_hex(body.unwrap_or_default());

        // Every header that is sent is signed, the precondition included: a proxy that dropped
        // it would otherwise turn a conditional write into an unconditional one unnoticed.
        let mut headers: Vec<(&str, &str)> = vec![
            ("host", &self.host),
            ("x-amz-content-sha256", &payload_hash),
            ("x-amz-date", &amz_date),
        ];
        if body.is_some() {
            headers.push(("content-type", CONTENT_TYPE));
        }
        if let Some(token) = &self.credentials.session_token {
            headers.push(("x-amz-security-token", token));
        }
        if let Some(header) = precondition.header() {
            headers.push(header);
        }
        let signed = sigv4::sign(
            &SigningRequest {
                method: method.as_str(),
                canonical_uri: &self.canonical_uri,
                canonical_query: "",
                headers: &headers,
                payload_hash: &payload_hash,
            },
            &SigningKey {
                access_key_id: &self.credentials.access_key_id,
                secret_access_key: &self.credentials.secret_access_key,
                region: &self.config.region,
                service: "s3",
                amz_date: &amz_date,
            },
        );

        let mut request = self.client.request(method.clone(), self.url.clone());
        for (name, value) in &headers {
            // The client derives `Host` from the URL.
            if *name != "host" {
                request = request.header(*name, *value);
            }
        }
        request = request.header("authorization", signed.authorization);
        if let Some(body) = body {
            request = request.body(body.to_vec());
        }
        request.send().await
    }

    /// Sends the request, retrying connection errors, 429 and 5xx (except 501, which no retry
    /// changes). A GET is idempotent, and so is a PUT of the same body under the same
    /// precondition.
    async fn send(
        &self,
        method: Method,
        body: Option<&[u8]>,
        precondition: Precondition<'_>,
    ) -> Result<reqwest::Response, StateError> {
        let mut attempt = 1;
        loop {
            let outcome = self.send_once(&method, body, precondition).await;
            let retryable = match &outcome {
                Ok(response) => {
                    let status = response.status();
                    (status.is_server_error() && status != StatusCode::NOT_IMPLEMENTED)
                        || status == StatusCode::TOO_MANY_REQUESTS
                }
                Err(_) => true,
            };
            if !retryable || attempt >= ATTEMPTS {
                // `without_url` keeps the message free of anything but the failure itself.
                return outcome.map_err(|e| self.remote_error(e.without_url().to_string()));
            }
            log::debug!(
                "{method} {} failed (attempt {attempt} of {ATTEMPTS}), retrying",
                self.location()
            );
            tokio::time::sleep(self.retry_delay * 2u32.pow(attempt - 1)).await;
            attempt += 1;
        }
    }

    /// Reads the object. `Ok(None)` only when the store says, in so many words, that the bucket
    /// exists and the key does not. Any other 404 (a missing bucket, a web page from a wrong
    /// endpoint, an empty answer from something that is not an object store) is an error:
    /// taking it for "no state yet" would make the next deploy create everything again.
    async fn fetch(&self) -> Result<Option<Fetched>, StateError> {
        let response = self.send(Method::GET, None, Precondition::None).await?;
        let status = response.status();
        let etag = response
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|value| value.to_str().ok())
            .filter(|etag| !etag.starts_with("W/"))
            .map(str::to_owned);
        let body = response
            .text()
            .await
            .map_err(|e| self.remote_error(format!("cannot read the response: {e}")))?;

        if status == StatusCode::NOT_FOUND && xml_field(&body, "Code") == Some("NoSuchKey") {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(self.remote_error(describe_failure(status, &body)));
        }
        Ok(Some(Fetched { body, etag }))
    }

    fn parse(&self, fetched: &Fetched) -> Result<StateFile, StateError> {
        StateFile::from_yaml(&fetched.body).map_err(|e| e.at(&self.location()))
    }

    /// Writes the object, if `precondition` holds.
    async fn put(
        &self,
        body: &[u8],
        precondition: Precondition<'_>,
    ) -> Result<Written, StateError> {
        let precondition = if self.unconditional.load(Ordering::Relaxed) {
            Precondition::None
        } else {
            precondition
        };
        let response = self.send(Method::PUT, Some(body), precondition).await?;
        let status = response.status();
        if status.is_success() {
            return Ok(Written::Yes);
        }
        let conditional = precondition != Precondition::None;
        // 412: the precondition failed. 409: the store saw a competing write to the same key
        // while it evaluated the precondition, and asks for the request to be made again.
        if conditional
            && matches!(
                status,
                StatusCode::PRECONDITION_FAILED | StatusCode::CONFLICT
            )
        {
            return Ok(Written::Conflict);
        }
        let text = response.text().await.unwrap_or_default();
        if conditional
            && (status == StatusCode::NOT_IMPLEMENTED
                || xml_field(&text, "Code") == Some("NotImplemented"))
        {
            // Better to write the way every earlier version did than not to be able to save
            // at all.
            log::warn!(
                "{} does not support conditional writes; saving without protection against \
                 another neomantle run that writes to the same state at the same time",
                self.location()
            );
            self.unconditional.store(true, Ordering::Relaxed);
            return Box::pin(self.put(body, Precondition::None)).await;
        }
        Err(self.remote_error(describe_failure(status, &text)))
    }

    fn contended(&self) -> StateError {
        self.remote_error(format!(
            "the state object changed during each of {CONFLICT_ATTEMPTS} attempts to write it; \
             another neomantle run keeps writing to it"
        ))
    }
}

#[async_trait]
impl StateBackend for S3Backend {
    async fn load(&self) -> Result<Option<StateFile>, StateError> {
        match self.fetch().await? {
            Some(fetched) => self.parse(&fetched).map(Some),
            None => Ok(None),
        }
    }

    async fn save(&self, state: &StateFile) -> Result<(), StateError> {
        let yaml = state.to_yaml()?;
        self.put(yaml.as_bytes(), Precondition::None).await?;
        Ok(())
    }

    fn location(&self) -> String {
        let object = format!(
            "s3://{}/{}{STATE_FILE_SUFFIX}",
            self.config.bucket,
            self.config.key.trim_start_matches('/')
        );
        match &self.config.endpoint {
            Some(_) => format!("{object} (at {})", self.host),
            None => format!("{object} ({})", self.config.region),
        }
    }

    /// Loads the state and proves that the credentials can write it, by writing: the object is
    /// put back byte for byte as it was read (on condition that it has not changed since), or,
    /// when there is none yet, an empty state is created (on condition that there still is
    /// none). A key that may only be read, a wrong bucket or a wrong endpoint fail here.
    async fn open_for_writing(&self) -> Result<StateFile, StateError> {
        for _ in 0..CONFLICT_ATTEMPTS {
            let fetched = self.fetch().await?;
            let (state, body) = match &fetched {
                // Parsed first: an object that is not a state file is not written back.
                Some(fetched) => (self.parse(fetched)?, fetched.body.clone()),
                None => (StateFile::new(), StateFile::new().to_yaml()?),
            };
            let precondition = Precondition::after(fetched.as_ref());
            if self.put(body.as_bytes(), precondition).await? == Written::Yes {
                return Ok(state);
            }
            log::debug!(
                "{} changed while it was being opened, reading it again",
                self.location()
            );
        }
        Err(self.contended())
    }

    /// Reads the object, replaces this environment in it and writes it back on condition that
    /// the object is still the one that was read. When it is not (HTTP 412), another run saved
    /// in between: the object is read again and the environment merged into that, up to
    /// five times.
    async fn save_environment(
        &self,
        environment: &str,
        resources: &[ResourceState],
    ) -> Result<StateFile, StateError> {
        for _ in 0..CONFLICT_ATTEMPTS {
            let fetched = self.fetch().await?;
            let mut state = match &fetched {
                Some(fetched) => self.parse(fetched)?,
                None => StateFile::new(),
            };
            state.set_resources(environment, resources.to_vec());
            let yaml = state.to_yaml()?;
            let precondition = Precondition::after(fetched.as_ref());
            if self.put(yaml.as_bytes(), precondition).await? == Written::Yes {
                return Ok(state);
            }
            log::debug!(
                "{} was changed by another run while `{environment}` was being saved, merging \
                 again",
                self.location()
            );
        }
        Err(self.contended())
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;
    use wiremock::matchers::{header as sent, header_exists, method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    use super::*;
    use crate::state::StateSession;

    const OBJECT_PATH: &str = "/my-bucket/games/my%20game.neomantle-state.yml";

    fn credentials(token: Option<&str>) -> S3Credentials {
        S3Credentials {
            access_key_id: "AKIDEXAMPLE".to_owned(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".to_owned(),
            session_token: token.map(str::to_owned),
        }
    }

    fn config(endpoint: Option<&str>) -> S3Config {
        S3Config {
            region: "eu-west-1".to_owned(),
            bucket: "my-bucket".to_owned(),
            key: "games/my game".to_owned(),
            endpoint: endpoint.map(str::to_owned),
        }
    }

    fn backend(server: &MockServer, token: Option<&str>) -> S3Backend {
        S3Backend::with_credentials(config(Some(&server.uri())), credentials(token))
            .unwrap()
            .with_retry_delay(Duration::from_millis(1))
    }

    fn sample() -> StateFile {
        let mut file = StateFile::new();
        file.set_resources(
            "prod",
            vec![ResourceState {
                id: "experience_singleton".to_owned(),
                kind: "experience".to_owned(),
                inputs: json!({"groupId": null}),
                outputs: json!({"universeId": 1, "startPlaceId": 2}),
                depends_on: vec![],
                applied_dependencies: None,
            }],
        );
        file
    }

    fn header<'a>(request: &'a Request, name: &str) -> &'a str {
        request
            .headers
            .get(name)
            .unwrap_or_else(|| panic!("no {name} header"))
            .to_str()
            .unwrap()
    }

    /// Recomputes the signature from what actually arrived, the way the server would.
    fn assert_correctly_signed(request: &Request, signed_headers: &[&str]) {
        let authorization = header(request, "authorization");
        let amz_date = header(request, "x-amz-date");
        let payload_hash = header(request, "x-amz-content-sha256");
        assert_eq!(payload_hash, sigv4::sha256_hex(&request.body));
        assert_ne!(payload_hash, "UNSIGNED-PAYLOAD");

        let headers: Vec<(&str, &str)> = signed_headers
            .iter()
            .map(|name| (*name, header(request, name)))
            .collect();
        let expected = sigv4::sign(
            &SigningRequest {
                method: request.method.as_str(),
                canonical_uri: request.url.path(),
                canonical_query: "",
                headers: &headers,
                payload_hash,
            },
            &SigningKey {
                access_key_id: "AKIDEXAMPLE",
                secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
                region: "eu-west-1",
                service: "s3",
                amz_date,
            },
        );
        assert_eq!(authorization, expected.authorization);
        assert!(
            authorization.contains(&format!("SignedHeaders={},", signed_headers.join(";"))),
            "{authorization}"
        );
        assert!(
            authorization.starts_with(&format!(
                "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/{}/eu-west-1/s3/aws4_request, ",
                &amz_date[..8]
            )),
            "{authorization}"
        );
    }

    #[tokio::test]
    async fn put_sends_the_state_signed_with_its_payload_hash() {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .and(path(OBJECT_PATH))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        backend(&server, None).save(&sample()).await.unwrap();

        let requests = server.received_requests().await.unwrap();
        let request = &requests[0];
        assert_eq!(
            StateFile::from_yaml(std::str::from_utf8(&request.body).unwrap()).unwrap(),
            sample()
        );
        assert_eq!(header(request, "content-type"), "application/yaml");
        assert!(request.headers.get("x-amz-security-token").is_none());
        assert_correctly_signed(
            request,
            &["content-type", "host", "x-amz-content-sha256", "x-amz-date"],
        );
    }

    #[tokio::test]
    async fn get_returns_the_state_and_signs_the_session_token() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(OBJECT_PATH))
            .respond_with(ResponseTemplate::new(200).set_body_string(sample().to_yaml().unwrap()))
            .expect(1)
            .mount(&server)
            .await;

        let loaded = backend(&server, Some("session-token"))
            .load()
            .await
            .unwrap();
        assert_eq!(loaded, Some(sample()));

        let requests = server.received_requests().await.unwrap();
        let request = &requests[0];
        assert!(request.body.is_empty());
        assert_eq!(header(request, "x-amz-security-token"), "session-token");
        assert_correctly_signed(
            request,
            &[
                "host",
                "x-amz-content-sha256",
                "x-amz-date",
                "x-amz-security-token",
            ],
        );
    }

    #[tokio::test]
    async fn a_missing_object_is_no_state() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(OBJECT_PATH))
            .respond_with(ResponseTemplate::new(404).set_body_string(
                "<?xml version=\"1.0\"?><Error><Code>NoSuchKey</Code>\
                 <Message>The specified key does not exist.</Message></Error>",
            ))
            .mount(&server)
            .await;
        assert_eq!(backend(&server, None).load().await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_404_that_does_not_say_no_such_key_is_an_error() {
        // An empty answer, a web page from a wrong endpoint, an error document without a code,
        // and a code that is not about the key.
        let bodies = [
            "",
            "<html><head><title>404 Not Found</title></head><body>nginx</body></html>",
            "<Error><Message>Not found</Message></Error>",
            "<Error><Code>NoSuchBucket</Code></Error>",
            "<Error><Code>NoSuchKeyAtAll</Code></Error>",
        ];
        for body in bodies {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(404).set_body_string(body))
                .mount(&server)
                .await;
            let backend = backend(&server, None);
            let error = backend.load().await.unwrap_err();
            assert!(matches!(error, StateError::Remote { .. }), "{body:?}");
            assert!(error.to_string().contains("HTTP 404"), "{error}");
            // Opening for a run fails the same way, and writes nothing.
            assert!(backend.open_for_writing().await.is_err(), "{body:?}");
            let requests = server.received_requests().await.unwrap();
            assert!(requests.iter().all(|r| r.method.as_str() == "GET"));
        }
    }

    #[tokio::test]
    async fn a_missing_bucket_is_an_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404).set_body_string(
                "<Error><Code>NoSuchBucket</Code>\
                 <Message>The specified bucket does not exist</Message></Error>",
            ))
            .mount(&server)
            .await;
        let error = backend(&server, None).load().await.unwrap_err();
        assert!(matches!(error, StateError::Remote { .. }), "{error:?}");
        let text = error.to_string();
        assert!(text.contains("NoSuchBucket"), "{text}");
        assert!(
            text.contains("s3://my-bucket/games/my game.neomantle-state.yml"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn access_denied_is_reported_with_the_store_s_message_and_not_retried() {
        let server = MockServer::start().await;
        let denied = "<Error><Code>AccessDenied</Code><Message>Access Denied</Message></Error>";
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(403).set_body_string(denied))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(403).set_body_string(denied))
            .expect(1)
            .mount(&server)
            .await;

        let backend = backend(&server, None);
        let error = backend.load().await.unwrap_err();
        assert!(
            error.to_string().contains("AccessDenied: Access Denied"),
            "{error}"
        );
        let error = backend.save(&sample()).await.unwrap_err();
        assert!(
            error.to_string().contains("AccessDenied: Access Denied"),
            "{error}"
        );
        // Nothing secret leaks into the message.
        assert!(!error.to_string().contains("wJalrXUtnFEMI"), "{error}");
    }

    #[tokio::test]
    async fn server_errors_are_retried() {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(2)
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        backend(&server, None).save(&sample()).await.unwrap();
    }

    #[tokio::test]
    async fn persistent_server_errors_give_up() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .expect(3)
            .mount(&server)
            .await;
        let error = backend(&server, None).load().await.unwrap_err();
        assert!(error.to_string().contains("HTTP 500"), "{error}");
        assert!(error.to_string().contains("boom"), "{error}");
    }

    #[tokio::test]
    async fn an_unreachable_store_is_an_error() {
        // A port nothing listens on.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let backend = S3Backend::with_credentials(config(Some(&endpoint)), credentials(None))
            .unwrap()
            .with_retry_delay(Duration::from_millis(1));
        let error = backend.load().await.unwrap_err();
        assert!(matches!(error, StateError::Remote { .. }), "{error:?}");
    }

    #[tokio::test]
    async fn a_corrupt_or_newer_object_is_an_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string("version: 7\n"))
            .mount(&server)
            .await;
        let error = backend(&server, None).load().await.unwrap_err();
        assert!(
            matches!(error, StateError::NewerVersion { found: 7, .. }),
            "{error:?}"
        );
        assert!(error.to_string().contains("s3://my-bucket/"), "{error}");
    }

    #[test]
    fn urls_follow_the_addressing_rules() {
        let aws = S3Backend::with_credentials(config(None), credentials(None)).unwrap();
        assert_eq!(
            aws.url().as_str(),
            "https://my-bucket.s3.eu-west-1.amazonaws.com/games/my%20game.neomantle-state.yml"
        );
        assert_eq!(aws.host, "my-bucket.s3.eu-west-1.amazonaws.com");
        assert_eq!(aws.canonical_uri, "/games/my%20game.neomantle-state.yml");
        assert_eq!(
            aws.location(),
            "s3://my-bucket/games/my game.neomantle-state.yml (eu-west-1)"
        );

        let dotted = S3Backend::with_credentials(
            S3Config {
                bucket: "my.bucket".to_owned(),
                ..config(None)
            },
            credentials(None),
        )
        .unwrap();
        assert_eq!(
            dotted.url().as_str(),
            "https://s3.eu-west-1.amazonaws.com/my.bucket/games/my%20game.neomantle-state.yml"
        );

        let custom = S3Backend::with_credentials(
            config(Some("https://account.r2.cloudflarestorage.com/")),
            credentials(None),
        )
        .unwrap();
        assert_eq!(
            custom.url().as_str(),
            "https://account.r2.cloudflarestorage.com/my-bucket/games/my%20game.neomantle-state.yml"
        );
        assert_eq!(custom.host, "account.r2.cloudflarestorage.com");

        let with_port = S3Backend::with_credentials(
            config(Some("http://localhost:9000/base")),
            credentials(None),
        )
        .unwrap();
        assert_eq!(with_port.host, "localhost:9000");
        assert_eq!(
            with_port.canonical_uri,
            "/base/my-bucket/games/my%20game.neomantle-state.yml"
        );
    }

    #[test]
    fn bad_configuration_is_rejected_up_front() {
        let bad = [
            S3Config {
                region: " ".to_owned(),
                ..config(None)
            },
            S3Config {
                bucket: String::new(),
                ..config(None)
            },
            S3Config {
                bucket: "a/b".to_owned(),
                ..config(None)
            },
            S3Config {
                key: "/".to_owned(),
                ..config(None)
            },
            S3Config {
                key: "a/../b".to_owned(),
                ..config(None)
            },
            S3Config {
                key: "a//b".to_owned(),
                ..config(None)
            },
            config(Some("not a url")),
            config(Some("ftp://example.com")),
            config(Some("https://example.com/?x=1")),
        ];
        for config in bad {
            let result = S3Backend::with_credentials(config.clone(), credentials(None));
            assert!(
                matches!(result, Err(StateError::InvalidConfig(_))),
                "{config:?} was accepted"
            );
        }
    }

    #[test]
    fn credentials_come_from_the_three_aws_variables() {
        let full = S3Credentials::from_lookup(|name| match name {
            "AWS_ACCESS_KEY_ID" => Some("id".to_owned()),
            "AWS_SECRET_ACCESS_KEY" => Some("secret".to_owned()),
            "AWS_SESSION_TOKEN" => Some("token".to_owned()),
            _ => None,
        })
        .unwrap();
        assert_eq!(full.access_key_id, "id");
        assert_eq!(full.secret_access_key, "secret");
        assert_eq!(full.session_token.as_deref(), Some("token"));

        let no_token = S3Credentials::from_lookup(|name| match name {
            "AWS_ACCESS_KEY_ID" => Some("id".to_owned()),
            "AWS_SECRET_ACCESS_KEY" => Some("secret".to_owned()),
            "AWS_SESSION_TOKEN" => Some(String::new()),
            _ => None,
        })
        .unwrap();
        assert_eq!(no_token.session_token, None);

        // As a CI secret store hands them out: with a newline at the end, or blank.
        let padded = S3Credentials::from_lookup(|name| match name {
            "AWS_ACCESS_KEY_ID" => Some(" id\n".to_owned()),
            "AWS_SECRET_ACCESS_KEY" => Some("sec/ret+\r\n".to_owned()),
            "AWS_SESSION_TOKEN" => Some(" \n".to_owned()),
            _ => None,
        })
        .unwrap();
        assert_eq!(padded.access_key_id, "id");
        assert_eq!(padded.secret_access_key, "sec/ret+");
        assert_eq!(padded.session_token, None);
        let blank = S3Credentials::from_lookup(|name| match name {
            "AWS_ACCESS_KEY_ID" => Some("id".to_owned()),
            "AWS_SECRET_ACCESS_KEY" => Some("\n".to_owned()),
            _ => None,
        });
        assert!(matches!(
            blank,
            Err(StateError::MissingCredentials("AWS_SECRET_ACCESS_KEY"))
        ));

        let missing = S3Credentials::from_lookup(|name| match name {
            "AWS_ACCESS_KEY_ID" => Some("id".to_owned()),
            _ => None,
        });
        assert!(matches!(
            missing,
            Err(StateError::MissingCredentials("AWS_SECRET_ACCESS_KEY"))
        ));
        let missing = S3Credentials::from_lookup(|_| None);
        assert!(matches!(
            missing,
            Err(StateError::MissingCredentials("AWS_ACCESS_KEY_ID"))
        ));
    }

    #[test]
    fn debug_output_hides_the_secrets() {
        let text = format!("{:?}", credentials(Some("session-token")));
        assert!(text.contains("AKIDEXAMPLE"), "{text}");
        assert!(!text.contains("wJalrXUtnFEMI"), "{text}");
        assert!(!text.contains("session-token"), "{text}");
    }

    const NO_SUCH_KEY: &str = "<?xml version=\"1.0\"?><Error><Code>NoSuchKey</Code>\
                               <Message>The specified key does not exist.</Message></Error>";
    const PRECONDITION_FAILED: &str = "<Error><Code>PreconditionFailed</Code>\
        <Message>At least one of the pre-conditions you specified did not hold</Message></Error>";

    fn resource(id: &str, version: u64) -> ResourceState {
        ResourceState {
            id: id.to_owned(),
            kind: "experience".to_owned(),
            inputs: json!({}),
            outputs: json!({"version": version}),
            depends_on: vec![],
            applied_dependencies: None,
        }
    }

    /// A file with these `(environment, version)` pairs.
    fn environments(list: &[(&str, u64)]) -> StateFile {
        let mut file = StateFile::new();
        for (environment, version) in list {
            file.set_resources(
                environment,
                vec![resource("experience_singleton", *version)],
            );
        }
        file
    }

    fn object(file: &StateFile, etag: &str) -> ResponseTemplate {
        ResponseTemplate::new(200)
            .insert_header("etag", etag)
            .set_body_string(file.to_yaml().unwrap())
    }

    fn puts(requests: &[Request]) -> Vec<&Request> {
        requests
            .iter()
            .filter(|r| r.method.as_str() == "PUT")
            .collect()
    }

    fn body_of(request: &Request) -> StateFile {
        StateFile::from_yaml(std::str::from_utf8(&request.body).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn opening_writes_back_exactly_what_was_read_on_condition_that_it_is_unchanged() {
        let server = MockServer::start().await;
        // Not the way this build would serialize it: comments, key order, flow style.
        let stored = "# kept by hand\nenvironments:\n  prod:\n    resources:\n      \
                      - {outputs: {universeId: 1}, inputs: {}, kind: experience, id: experience_singleton}\n\
                      version: 1\n";
        Mock::given(method("GET"))
            .and(path(OBJECT_PATH))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("etag", "\"abc123\"")
                    .set_body_string(stored),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path(OBJECT_PATH))
            .and(sent("if-match", "\"abc123\""))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        let opened = backend(&server, None).open_for_writing().await.unwrap();

        assert_eq!(opened.resources("prod").len(), 1);
        let requests = server.received_requests().await.unwrap();
        let put = puts(&requests)[0];
        assert_eq!(std::str::from_utf8(&put.body).unwrap(), stored);
        assert!(put.headers.get("if-none-match").is_none());
        // The precondition is part of what is signed.
        assert_correctly_signed(
            put,
            &[
                "content-type",
                "host",
                "if-match",
                "x-amz-content-sha256",
                "x-amz-date",
            ],
        );
    }

    #[tokio::test]
    async fn opening_without_an_object_creates_an_empty_state_if_there_is_still_none() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404).set_body_string(NO_SUCH_KEY))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(sent("if-none-match", "*"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        let opened = backend(&server, Some("session-token"))
            .open_for_writing()
            .await
            .unwrap();

        assert_eq!(opened, StateFile::new());
        let requests = server.received_requests().await.unwrap();
        let put = puts(&requests)[0];
        assert_eq!(body_of(put), StateFile::new());
        assert!(put.headers.get("if-match").is_none());
        assert_correctly_signed(
            put,
            &[
                "content-type",
                "host",
                "if-none-match",
                "x-amz-content-sha256",
                "x-amz-date",
                "x-amz-security-token",
            ],
        );
    }

    #[tokio::test]
    async fn a_session_cannot_be_opened_with_credentials_that_can_only_read() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(object(&environments(&[("prod", 1)]), "\"e1\""))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(403).set_body_string(
                "<Error><Code>AccessDenied</Code><Message>Access Denied</Message></Error>",
            ))
            .expect(1)
            .mount(&server)
            .await;

        let result = StateSession::open(Box::new(backend(&server, None)), "prod").await;

        let error = result
            .err()
            .expect("a read-only state was opened for a run");
        assert!(
            error.to_string().contains("AccessDenied: Access Denied"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn an_object_that_is_not_a_state_file_is_not_written_back() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("etag", "\"e1\"")
                    .set_body_string("version: 7\n"),
            )
            .mount(&server)
            .await;
        let error = backend(&server, None).open_for_writing().await.unwrap_err();
        assert!(
            matches!(error, StateError::NewerVersion { .. }),
            "{error:?}"
        );
        assert!(puts(&server.received_requests().await.unwrap()).is_empty());
    }

    #[tokio::test]
    async fn saving_an_environment_merges_into_what_the_store_holds_now() {
        let server = MockServer::start().await;
        // Another run saved production (version 2) since this run opened the state.
        Mock::given(method("GET"))
            .respond_with(object(
                &environments(&[("production", 2), ("staging", 1)]),
                "\"e7\"",
            ))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(sent("if-match", "\"e7\""))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        let written = backend(&server, None)
            .save_environment("staging", &[resource("experience_singleton", 5)])
            .await
            .unwrap();

        let expected = environments(&[("production", 2), ("staging", 5)]);
        assert_eq!(written, expected);
        let requests = server.received_requests().await.unwrap();
        assert_eq!(body_of(puts(&requests)[0]), expected);
    }

    #[tokio::test]
    async fn the_first_save_of_a_new_state_must_not_overwrite_one_that_appeared() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404).set_body_string(NO_SUCH_KEY))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        // Created by another run in between.
        Mock::given(method("GET"))
            .respond_with(object(&environments(&[("production", 1)]), "\"e1\""))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(sent("if-none-match", "*"))
            .respond_with(ResponseTemplate::new(412).set_body_string(PRECONDITION_FAILED))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(sent("if-match", "\"e1\""))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        let written = backend(&server, None)
            .save_environment("staging", &[resource("experience_singleton", 1)])
            .await
            .unwrap();

        assert_eq!(written, environments(&[("production", 1), ("staging", 1)]));
    }

    #[tokio::test]
    async fn a_refused_conditional_write_is_redone_on_top_of_the_newer_object() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(object(
                &environments(&[("production", 1), ("staging", 1)]),
                "\"e1\"",
            ))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        // Between the read and the write, the production run saved.
        Mock::given(method("GET"))
            .respond_with(object(
                &environments(&[("production", 2), ("staging", 1)]),
                "\"e2\"",
            ))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(sent("if-match", "\"e1\""))
            .respond_with(ResponseTemplate::new(412).set_body_string(PRECONDITION_FAILED))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(sent("if-match", "\"e2\""))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        let written = backend(&server, None)
            .save_environment("staging", &[resource("experience_singleton", 9)])
            .await
            .unwrap();

        // Both runs' results are in what was finally written.
        let expected = environments(&[("production", 2), ("staging", 9)]);
        assert_eq!(written, expected);
        let requests = server.received_requests().await.unwrap();
        let methods: Vec<&str> = requests.iter().map(|r| r.method.as_str()).collect();
        assert_eq!(methods, vec!["GET", "PUT", "GET", "PUT"]);
        let puts = puts(&requests);
        // The refused write would have erased production's result.
        assert_eq!(
            body_of(puts[0]),
            environments(&[("production", 1), ("staging", 9)])
        );
        assert_eq!(body_of(puts[1]), expected);
    }

    #[tokio::test]
    async fn a_write_that_keeps_being_refused_gives_up_after_five_attempts() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(object(&environments(&[("production", 1)]), "\"e1\""))
            .expect(5)
            .mount(&server)
            .await;
        // 409 is how S3 reports a conditional write that raced with another one.
        Mock::given(method("PUT"))
            .and(header_exists("if-match"))
            .respond_with(
                ResponseTemplate::new(409)
                    .set_body_string("<Error><Code>ConditionalRequestConflict</Code></Error>"),
            )
            .expect(5)
            .mount(&server)
            .await;

        let error = backend(&server, None)
            .save_environment("staging", &[resource("experience_singleton", 1)])
            .await
            .unwrap_err();

        assert!(matches!(error, StateError::Remote { .. }), "{error:?}");
        assert!(
            error.to_string().contains("another neomantle run"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_store_without_conditional_writes_is_written_to_unconditionally() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(object(&environments(&[("production", 1)]), "\"e1\""))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(header_exists("if-match"))
            .respond_with(ResponseTemplate::new(501).set_body_string(
                "<Error><Code>NotImplemented</Code>\
                 <Message>A header you provided implies functionality that is not implemented\
                 </Message></Error>",
            ))
            // Asked once, and not retried like other 5xx answers.
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(200))
            .expect(2)
            .mount(&server)
            .await;

        let backend = backend(&server, None);
        backend
            .save_environment("staging", &[resource("experience_singleton", 1)])
            .await
            .unwrap();
        // Still merged, and from now on without the header.
        let written = backend
            .save_environment("staging", &[resource("experience_singleton", 2)])
            .await
            .unwrap();
        assert_eq!(written, environments(&[("production", 1), ("staging", 2)]));
        let requests = server.received_requests().await.unwrap();
        let conditional: Vec<bool> = puts(&requests)
            .iter()
            .map(|r| r.headers.get("if-match").is_some())
            .collect();
        assert_eq!(conditional, vec![true, false, false]);
    }

    #[tokio::test]
    async fn a_store_that_sends_no_etag_is_merged_into_without_a_precondition() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(environments(&[("production", 1)]).to_yaml().unwrap()),
            )
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        backend(&server, None)
            .save_environment("staging", &[resource("experience_singleton", 1)])
            .await
            .unwrap();

        let requests = server.received_requests().await.unwrap();
        let put = puts(&requests)[0];
        assert!(put.headers.get("if-match").is_none());
        assert!(put.headers.get("if-none-match").is_none());
        assert_eq!(
            body_of(put),
            environments(&[("production", 1), ("staging", 1)])
        );
    }

    #[tokio::test]
    async fn a_plain_save_replaces_the_object_without_reading_it() {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        backend(&server, None).save(&sample()).await.unwrap();

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].headers.get("if-match").is_none());
        assert!(requests[0].headers.get("if-none-match").is_none());
    }
}
