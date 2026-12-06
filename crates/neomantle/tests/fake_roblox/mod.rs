//! A small stateful stand-in for Roblox, for the lifecycle tests.
//!
//! One `wiremock` server answers for every Roblox host (each under its path prefix, as
//! `neomantle_api::Hosts::all` lays them out). Every request is answered from a [`World`] behind
//! a mutex and recorded with the credential it carried, so a test can assert on what was sent,
//! in which order and with which credential, and on what Roblox would look like afterwards.
//!
//! The fake checks credentials the way Roblox does: an API key must be the world's key and hold
//! the scope of the operation (403 `Scope not authorized.` otherwise), a cookie must be the
//! world's cookie and a mutation with it needs the CSRF token (403 with a fresh
//! `x-csrf-token` otherwise), and an endpoint that only knows one credential rejects the other.
//! Response shapes follow the API reference the client was written against.
//!
//! It is deliberately not a complete Roblox: anything the tests do not exercise answers 404 and
//! is recorded as unrouted, which the tests treat as a failure.

mod routes;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::{json, Map, Value};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// A fixed timestamp for every `createTime` / `updated` field.
pub const TIME: &str = "2026-01-02T03:04:05Z";
/// What a badge costs once the free quota of the day is used up.
pub const BADGE_PRICE: u64 = 100;
/// The id of the key the fake seals secrets for.
pub const SECRETS_KEY_ID: &str = "fake-key-1";
const INTROSPECT_PATH: &str = "/apis/api-keys/v1/introspect";

/// Which credential a request carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Auth {
    None,
    ApiKey,
    Cookie,
}

/// One part of a multipart body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub name: String,
    pub file_name: Option<String>,
    pub content_type: Option<String>,
    pub bytes: Vec<u8>,
}

impl Part {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }
}

/// A request the fake received, and how it answered.
#[derive(Debug, Clone)]
pub struct Recorded {
    pub method: String,
    /// The whole path, host prefix included: `/apis/cloud/v2/universes/1`.
    pub path: String,
    pub query: Vec<(String, String)>,
    pub auth: Auth,
    /// The credential's value (the key or the cookie), to compare with the world's.
    credential: Option<String>,
    /// The `x-csrf-token` header, when one was sent.
    pub csrf: Option<String>,
    /// The request carried an API key and a cookie at once.
    pub both_credentials: bool,
    pub user_agent: Option<String>,
    pub content_type: Option<String>,
    pub content_length: Option<String>,
    pub body: Vec<u8>,
    /// The parts of a multipart body.
    pub parts: Vec<Part>,
    pub status: u16,
    /// The 403 that hands out the CSRF token: the client repeats the request with it.
    pub csrf_challenge: bool,
    /// No route of the fake matched.
    pub unrouted: bool,
}

impl Recorded {
    /// `POST /apis/universes/v1/1/places/2/versions [key]`.
    pub fn line(&self) -> String {
        format!(
            "{} {} [{}]",
            self.method,
            self.path,
            match self.auth {
                Auth::None => "none",
                Auth::ApiKey => "key",
                // A cookie mutation always carries the token; a cookie read need not.
                Auth::Cookie if self.csrf.is_some() => "cookie+csrf",
                Auth::Cookie => "cookie",
            }
        )
    }

    /// True for a request that asks Roblox to change something. Key introspection is a `POST`
    /// that changes nothing, and the CSRF challenge is the first half of one request.
    pub fn is_mutation(&self) -> bool {
        self.method != "GET" && self.path != INTROSPECT_PATH && !self.csrf_challenge
    }

    pub fn is_introspection(&self) -> bool {
        self.path == INTROSPECT_PATH
    }

    pub fn query(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    /// The body as JSON (`null` when it is not JSON).
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    pub fn part(&self, name: &str) -> Option<&Part> {
        self.parts.iter().find(|part| part.name == name)
    }

    /// The value of a multipart text part.
    pub fn text(&self, name: &str) -> Option<String> {
        self.part(name).map(Part::text)
    }

    /// The names of the multipart parts, in order.
    pub fn part_names(&self) -> Vec<&str> {
        self.parts.iter().map(|part| part.name.as_str()).collect()
    }

    /// The JSON of a multipart part (`request` of the Assets API).
    pub fn part_json(&self, name: &str) -> Value {
        self.part(name)
            .and_then(|part| serde_json::from_slice(&part.bytes).ok())
            .unwrap_or(Value::Null)
    }

    fn segments(&self) -> Vec<&str> {
        self.path.split('/').filter(|s| !s.is_empty()).collect()
    }
}

/// Who owns an experience or an asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    User(u64),
    Group(u64),
}

/// The API key Roblox knows.
#[derive(Debug, Clone)]
pub struct ApiKey {
    pub value: String,
    pub name: String,
    /// Scopes as `name:operation`.
    pub scopes: BTreeSet<String>,
    /// Scopes introspection still lists but the gateway refuses (for example a scope that was
    /// restricted to other experiences after the key was looked at).
    pub refused_scopes: BTreeSet<String>,
}

#[derive(Debug, Clone)]
pub struct Universe {
    pub id: u64,
    pub owner: Owner,
    pub root_place_id: u64,
    pub active: bool,
    pub friends_only: bool,
    pub desktop: bool,
    pub mobile: bool,
    pub tablet: bool,
    pub console: bool,
    pub vr: bool,
    pub voice_chat: bool,
    pub private_server_price: Option<i64>,
    /// `discordSocialLink` → `{title, uri}`.
    pub social_links: BTreeMap<String, Value>,
    /// The legacy configuration (genre, avatar settings, …) as the cookie API holds it.
    pub legacy: Map<String, Value>,
    /// Bodies of the `:restartServers` calls.
    pub restarts: Vec<Value>,
    /// How many times the experience was activated / deactivated.
    pub activations: u32,
    pub deactivations: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceVersion {
    pub number: u64,
    /// `Saved` or `Published`.
    pub version_type: String,
    pub content_type: String,
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub struct Place {
    pub id: u64,
    /// `None` once the place was removed from its experience.
    pub universe_id: Option<u64>,
    pub name: String,
    pub description: String,
    pub server_size: u32,
    /// The version number before anything was published through the fake.
    pub base_version: u64,
    pub versions: Vec<PlaceVersion>,
    pub allow_copying: bool,
    pub social_slot_type: String,
    pub custom_social_slots_count: Option<u32>,
    /// `assets/{id}` of the icon.
    pub icon: Option<String>,
    /// `[{asset, altText?}]`.
    pub previews: Vec<Value>,
}

impl Place {
    pub fn current_version(&self) -> u64 {
        self.versions
            .last()
            .map_or(self.base_version, |version| version.number)
    }
}

#[derive(Debug, Clone)]
pub struct Sellable {
    pub id: u64,
    pub universe_id: u64,
    pub name: String,
    pub description: String,
    pub for_sale: bool,
    pub price: Option<u64>,
    pub managed_pricing: bool,
    pub icon_asset_id: Option<u64>,
    /// SHA-256 of the icon that was uploaded last.
    pub icon_sha256: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Badge {
    pub id: u64,
    pub universe_id: u64,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub icon_image_id: u64,
    /// What the creation cost.
    pub paid: u64,
}

#[derive(Debug, Clone)]
pub struct Notification {
    pub id: String,
    pub universe_id: u64,
    pub name: String,
    pub content: String,
    pub archived: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ConfigRepository {
    pub version: u64,
    pub entries: Map<String, Value>,
    /// Staged changes: key → value, `null` for a staged deletion.
    pub draft: Map<String, Value>,
    pub draft_revision: u64,
    /// `deploymentStrategy` of every publish.
    pub publishes: Vec<String>,
}

impl ConfigRepository {
    fn draft_hash(&self) -> String {
        format!("draft-{}", self.draft_revision)
    }
}

#[derive(Debug, Clone)]
pub struct Secret {
    pub universe_id: u64,
    pub name: String,
    pub domain: Option<String>,
    /// The value, as the fake decrypted it with the universe's key.
    pub plaintext: String,
}

#[derive(Debug, Clone)]
pub struct Asset {
    pub id: u64,
    pub asset_type: String,
    pub display_name: String,
    pub owner: Owner,
    /// `creationContext.assetPrivacy`, when the upload set one.
    pub privacy: Option<String>,
    pub expected_price: Option<u64>,
    pub content_type: String,
    pub sha256: String,
}

#[derive(Debug, Clone)]
pub struct Alias {
    pub universe_id: u64,
    pub name: String,
    pub target_id: u64,
}

/// A failure to inject: the next `times` requests that `matches` accepts are answered with
/// `status` instead of by the endpoint (after the credential check, like a failing backend).
pub struct Fault {
    pub matches: Box<dyn Fn(&Recorded) -> bool + Send>,
    pub status: u16,
    pub body: Value,
    pub times: u32,
    /// How many requests it has answered.
    pub hits: u32,
}

/// Everything the fake Roblox knows.
pub struct World {
    /// The user both credentials act as.
    pub user_id: u64,
    pub user_name: String,
    pub api_key: Option<ApiKey>,
    /// The `.ROBLOSECURITY` value Roblox accepts.
    pub cookie: Option<String>,
    pub csrf_token: String,
    /// How many cookie mutations a CSRF token is good for before Roblox wants a new one;
    /// `None` keeps one token for the whole run.
    pub csrf_token_uses: Option<u32>,
    csrf_uses_left: u32,
    csrf_tokens_issued: u32,
    pub universes: BTreeMap<u64, Universe>,
    pub places: BTreeMap<u64, Place>,
    pub passes: BTreeMap<u64, Sellable>,
    pub products: BTreeMap<u64, Sellable>,
    pub badges: BTreeMap<u64, Badge>,
    pub notifications: Vec<Notification>,
    /// (universe id, repository) → config.
    pub configs: BTreeMap<(u64, String), ConfigRepository>,
    pub secrets: Vec<Secret>,
    pub assets: BTreeMap<u64, Asset>,
    /// Asset upload operations: id → how many more polls find it unfinished, and the finished
    /// operation's `response`.
    pub operations: BTreeMap<String, (u32, Value)>,
    pub aliases: Vec<Alias>,
    /// Free badges left today, for every experience.
    pub free_badge_quota: u64,
    /// Robux spent on badges.
    pub robux_spent: u64,
    pub faults: Vec<Fault>,
    pub requests: Vec<Recorded>,
    next_id: u64,
}

impl World {
    /// An empty Roblox with one user and no credentials.
    pub fn new() -> Self {
        World {
            user_id: 4_021_337,
            user_name: "builder".to_owned(),
            api_key: None,
            cookie: None,
            csrf_token: "csrf-token-1".to_owned(),
            csrf_token_uses: None,
            csrf_uses_left: 0,
            csrf_tokens_issued: 1,
            universes: BTreeMap::new(),
            places: BTreeMap::new(),
            passes: BTreeMap::new(),
            products: BTreeMap::new(),
            badges: BTreeMap::new(),
            notifications: Vec::new(),
            configs: BTreeMap::new(),
            secrets: Vec::new(),
            assets: BTreeMap::new(),
            operations: BTreeMap::new(),
            aliases: Vec::new(),
            free_badge_quota: 5,
            robux_spent: 0,
            faults: Vec::new(),
            requests: Vec::new(),
            // Larger than 2^32, like the ids Roblox hands out today.
            next_id: 7_100_000_000,
        }
    }

    /// Gives the world an API key with these scopes (`name:operation`).
    pub fn with_key(mut self, value: &str, scopes: &[&str]) -> Self {
        self.api_key = Some(ApiKey {
            value: value.to_owned(),
            name: "Lifecycle Key".to_owned(),
            scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
            refused_scopes: BTreeSet::new(),
        });
        self
    }

    /// Makes Roblox accept this `.ROBLOSECURITY` value.
    pub fn with_cookie(mut self, value: &str) -> Self {
        self.cookie = Some(value.to_owned());
        self
    }

    pub fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Adds an experience with its start place, private, with Roblox's defaults.
    pub fn add_universe(&mut self, owner: Owner, name: &str, description: &str) -> (u64, u64) {
        let universe_id = self.next_id();
        let place_id = self.next_id();
        self.universes.insert(
            universe_id,
            Universe {
                id: universe_id,
                owner,
                root_place_id: place_id,
                active: false,
                friends_only: false,
                desktop: true,
                mobile: true,
                tablet: true,
                console: false,
                vr: false,
                voice_chat: false,
                private_server_price: None,
                social_links: BTreeMap::new(),
                legacy: Map::new(),
                restarts: Vec::new(),
                activations: 0,
                deactivations: 0,
            },
        );
        self.insert_place(place_id, universe_id, name, description);
        (universe_id, place_id)
    }

    /// Adds another place to an experience.
    pub fn add_place(&mut self, universe_id: u64, name: &str, description: &str) -> u64 {
        let place_id = self.next_id();
        self.insert_place(place_id, universe_id, name, description);
        place_id
    }

    fn insert_place(&mut self, place_id: u64, universe_id: u64, name: &str, description: &str) {
        self.places.insert(
            place_id,
            Place {
                id: place_id,
                universe_id: Some(universe_id),
                name: name.to_owned(),
                description: description.to_owned(),
                server_size: 50,
                base_version: 1,
                versions: Vec::new(),
                allow_copying: false,
                social_slot_type: "Automatic".to_owned(),
                custom_social_slots_count: None,
                icon: None,
                previews: Vec::new(),
            },
        );
    }

    /// Answers the next `times` requests that `matches` accepts with `status`. Returns the
    /// fault's index in [`World::faults`], to read its `hits` afterwards.
    pub fn fail(
        &mut self,
        status: u16,
        times: u32,
        matches: impl Fn(&Recorded) -> bool + Send + 'static,
    ) -> usize {
        self.faults.push(Fault {
            matches: Box::new(matches),
            status,
            body: json!({"errors": [{"code": 0, "message": "InternalServerError"}]}),
            times,
            hits: 0,
        });
        self.faults.len() - 1
    }

    pub fn universe(&self, id: u64) -> &Universe {
        self.universes.get(&id).expect("the universe exists")
    }

    pub fn place(&self, id: u64) -> &Place {
        self.places.get(&id).expect("the place exists")
    }

    /// The places that belong to an experience, in id order.
    pub fn places_of(&self, universe_id: u64) -> Vec<&Place> {
        self.places
            .values()
            .filter(|place| place.universe_id == Some(universe_id))
            .collect()
    }

    pub fn pass_named(&self, name: &str) -> Option<&Sellable> {
        self.passes.values().find(|pass| pass.name == name)
    }

    pub fn product_named(&self, name: &str) -> Option<&Sellable> {
        self.products.values().find(|product| product.name == name)
    }

    pub fn badge_named(&self, name: &str) -> Option<&Badge> {
        self.badges.values().find(|badge| badge.name == name)
    }

    pub fn config(&self, universe_id: u64) -> Option<&ConfigRepository> {
        self.configs
            .get(&(universe_id, "InExperienceConfig".to_owned()))
    }
}

/// The running fake: the mock server and the world it answers from.
pub struct FakeRoblox {
    pub server: MockServer,
    world: Arc<Mutex<World>>,
}

struct Responder {
    world: Arc<Mutex<World>>,
}

impl FakeRoblox {
    pub async fn start(world: World) -> Self {
        let world = Arc::new(Mutex::new(world));
        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(Responder {
                world: Arc::clone(&world),
            })
            .mount(&server)
            .await;
        FakeRoblox { server, world }
    }

    pub fn uri(&self) -> String {
        self.server.uri()
    }

    /// The world, to look at or to change between runs.
    pub fn world(&self) -> MutexGuard<'_, World> {
        self.world
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A position in the request log; see [`FakeRoblox::since`].
    pub fn mark(&self) -> usize {
        self.world().requests.len()
    }

    /// The requests received since `mark`.
    pub fn since(&self, mark: usize) -> Vec<Recorded> {
        self.world().requests[mark..].to_vec()
    }
}

/// An answer of the fake.
pub(crate) struct Reply {
    status: u16,
    body: Option<Value>,
    csrf: Option<String>,
    unrouted: bool,
}

impl Reply {
    pub(crate) fn ok(body: Value) -> Reply {
        Reply::with(200, body)
    }

    pub(crate) fn with(status: u16, body: Value) -> Reply {
        Reply {
            status,
            body: Some(body),
            csrf: None,
            unrouted: false,
        }
    }

    /// A body-less answer (204, or a legacy endpoint that answers 200 with nothing).
    pub(crate) fn empty(status: u16) -> Reply {
        Reply {
            status,
            body: None,
            csrf: None,
            unrouted: false,
        }
    }

    /// The error envelope of the gateway and the legacy APIs.
    pub(crate) fn errors(status: u16, code: i64, message: &str) -> Reply {
        Reply::with(
            status,
            json!({"errors": [{"code": code, "message": message}]}),
        )
    }

    /// The error shape of Open Cloud v2.
    pub(crate) fn cloud(status: u16, code: &str, message: &str) -> Reply {
        Reply::with(status, json!({"code": code, "message": message}))
    }

    pub(crate) fn not_routed(request: &Recorded) -> Reply {
        Reply {
            unrouted: true,
            ..Reply::errors(
                404,
                0,
                &format!(
                    "the fake Roblox has no route for {} {}",
                    request.method, request.path
                ),
            )
        }
    }
}

/// Which credential an endpoint accepts.
pub(crate) enum Access<'a> {
    /// No credential at all.
    Public,
    /// The API key, holding every one of these scopes.
    Key(&'a [&'a str]),
    /// The cookie (with the CSRF token for a mutation).
    Cookie,
    /// Either.
    KeyOrCookie(&'a [&'a str]),
}

impl World {
    /// Checks the request's credential against what the endpoint accepts, then lets an injected
    /// fault answer instead of the endpoint.
    pub(crate) fn admit(&mut self, request: &Recorded, access: Access<'_>) -> Result<(), Reply> {
        let (scopes, key_route, cookie_route): (&[&str], bool, bool) = match access {
            Access::Public => (&[], false, false),
            Access::Key(scopes) => (scopes, true, false),
            Access::Cookie => (&[], false, true),
            Access::KeyOrCookie(scopes) => (scopes, true, true),
        };
        let public = !key_route && !cookie_route;
        match request.auth {
            _ if public => {}
            Auth::ApiKey if key_route => {
                let key = self
                    .api_key
                    .as_ref()
                    .filter(|key| Some(&key.value) == request.credential.as_ref())
                    .ok_or_else(|| Reply::errors(401, 0, "Invalid API Key"))?;
                if scopes.iter().any(|scope| {
                    !key.scopes.contains(*scope) || key.refused_scopes.contains(*scope)
                }) {
                    return Err(Reply::errors(403, 0, "Scope not authorized."));
                }
            }
            Auth::Cookie if cookie_route => {
                if self.cookie.is_none() || self.cookie != request.credential {
                    return Err(Reply::errors(
                        401,
                        0,
                        "Authorization has been denied for this request.",
                    ));
                }
                if request.method != "GET" {
                    // A token that has done its number of mutations is replaced.
                    if let Some(uses) = self.csrf_token_uses {
                        if self.csrf_uses_left == 0 {
                            self.csrf_tokens_issued += 1;
                            self.csrf_token = format!("csrf-token-{}", self.csrf_tokens_issued);
                            self.csrf_uses_left = uses;
                        }
                    }
                    if request.csrf.as_ref() != Some(&self.csrf_token) {
                        return Err(Reply {
                            csrf: Some(self.csrf_token.clone()),
                            ..Reply::errors(403, 0, "Token Validation Failed")
                        });
                    }
                    self.csrf_uses_left = self.csrf_uses_left.saturating_sub(1);
                }
            }
            // No credential, or one this endpoint does not know.
            _ => {
                return Err(Reply::errors(
                    401,
                    0,
                    "Authorization has been denied for this request.",
                ))
            }
        }

        for fault in &mut self.faults {
            if fault.hits < fault.times && (fault.matches)(request) {
                fault.hits += 1;
                return Err(Reply::with(fault.status, fault.body.clone()));
            }
        }
        Ok(())
    }
}

fn header(request: &Request, name: &str) -> Option<String> {
    request
        .headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

/// Splits a `multipart/form-data` body into its parts.
fn parse_multipart(content_type: &str, body: &[u8]) -> Vec<Part> {
    let Some(boundary) = content_type
        .split(';')
        .filter_map(|piece| piece.trim().strip_prefix("boundary="))
        .map(|boundary| boundary.trim_matches('"').to_owned())
        .next()
    else {
        return Vec::new();
    };
    let delimiter = format!("--{boundary}").into_bytes();
    let find = |haystack: &[u8], needle: &[u8], from: usize| {
        haystack[from..]
            .windows(needle.len())
            .position(|window| window == needle)
            .map(|position| position + from)
    };

    let mut parts = Vec::new();
    let mut cursor = match find(body, &delimiter, 0) {
        Some(start) => start + delimiter.len(),
        None => return parts,
    };
    while let Some(next) = find(body, &delimiter, cursor) {
        // Between two delimiters: CRLF, headers, CRLF CRLF, content, CRLF.
        let section = &body[cursor..next];
        let section = section.strip_prefix(b"\r\n").unwrap_or(section);
        let section = section.strip_suffix(b"\r\n").unwrap_or(section);
        if let Some(split) = find(section, b"\r\n\r\n", 0) {
            let head = String::from_utf8_lossy(&section[..split]).into_owned();
            let mut part = Part {
                name: String::new(),
                file_name: None,
                content_type: None,
                bytes: section[split + 4..].to_vec(),
            };
            for line in head.split("\r\n") {
                let Some((name, value)) = line.split_once(':') else {
                    continue;
                };
                if name.eq_ignore_ascii_case("content-type") {
                    part.content_type = Some(value.trim().to_owned());
                } else if name.eq_ignore_ascii_case("content-disposition") {
                    for attribute in value.split(';').map(str::trim) {
                        if let Some(value) = attribute.strip_prefix("name=") {
                            part.name = value.trim_matches('"').to_owned();
                        } else if let Some(value) = attribute.strip_prefix("filename=") {
                            part.file_name = Some(value.trim_matches('"').to_owned());
                        }
                    }
                }
            }
            parts.push(part);
        }
        cursor = next + delimiter.len();
        if body[cursor..].starts_with(b"--") {
            break;
        }
    }
    parts
}

fn record(request: &Request) -> Recorded {
    let api_key = header(request, "x-api-key");
    // `.ROBLOSECURITY=<value>`, possibly among other cookies.
    let cookie = header(request, "cookie").and_then(|cookies| {
        cookies
            .split(';')
            .filter_map(|cookie| cookie.trim().strip_prefix(".ROBLOSECURITY="))
            .map(str::to_owned)
            .next()
    });
    let content_type = header(request, "content-type");
    let parts = match &content_type {
        Some(content_type) if content_type.starts_with("multipart/form-data") => {
            parse_multipart(content_type, &request.body)
        }
        _ => Vec::new(),
    };
    let both_credentials = api_key.is_some() && cookie.is_some();
    let (auth, credential) = match (api_key, cookie) {
        (Some(key), _) => (Auth::ApiKey, Some(key)),
        (None, Some(cookie)) => (Auth::Cookie, Some(cookie)),
        (None, None) => (Auth::None, None),
    };
    Recorded {
        method: request.method.as_str().to_owned(),
        path: request.url.path().to_owned(),
        query: request
            .url
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect(),
        auth,
        credential,
        csrf: header(request, "x-csrf-token"),
        both_credentials,
        user_agent: header(request, "user-agent"),
        content_length: header(request, "content-length"),
        content_type,
        body: request.body.clone(),
        parts,
        status: 0,
        csrf_challenge: false,
        unrouted: false,
    }
}

impl Respond for Responder {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let mut recorded = record(request);
        let mut world = self
            .world
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let reply = match routes::route(&mut world, &recorded) {
            Ok(reply) | Err(reply) => reply,
        };
        recorded.status = reply.status;
        recorded.csrf_challenge = reply.csrf.is_some();
        recorded.unrouted = reply.unrouted;
        world.requests.push(recorded);

        let mut response = ResponseTemplate::new(reply.status);
        if let Some(token) = reply.csrf {
            response = response.insert_header("x-csrf-token", token.as_str());
        }
        match reply.body {
            Some(body) => response.set_body_json(body),
            None => response,
        }
    }
}
