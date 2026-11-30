//! Route selection, cookie fallback, CSRF, retries, polling and error mapping — all against a
//! local wiremock server.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use neomantle_api::assets::{AssetType, CreateAssetRequest};
use neomantle_api::game_passes::GamePassWrite;
use neomantle_api::places::PlaceVersionType;
use neomantle_api::universes::UniverseUpdate;
use neomantle_api::{
    ops, ApiError, ApiKeyStatus, ClientOptions, CookieSource, Creator, Credentials, FileContent,
    Hosts, RobloxClient, Route, RouteDecision, ScopeTarget,
};
use serde_json::json;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const ACTIVATE_KEY_PATH: &str = "/apis/legacy-develop/v1/universes/123/activate";
const ACTIVATE_COOKIE_PATH: &str = "/develop/v1/universes/123/activate";

// ------------------------------------------------------------------ route selection

#[tokio::test]
async fn key_with_scope_uses_the_key_route_and_leaves_the_cookie_unresolved() {
    let server = MockServer::start().await;
    mount_key(&server, vec![scope("legacy-universe", &["manage"])]).await;
    Mock::given(method("POST"))
        .and(path(ACTIVATE_KEY_PATH))
        .and(with_api_key)
        .respond_with(json_response(200, json!({})))
        .expect(1)
        .mount(&server)
        .await;

    let resolved = Arc::new(AtomicUsize::new(0));
    let counter = resolved.clone();
    let credentials = Credentials::api_key(KEY).with_cookie(CookieSource::lazy(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        Some(COOKIE.to_owned())
    }));
    let client = client(&server, credentials);

    assert_eq!(
        client.route_for(&ops::set_universe_active(123)).await,
        RouteDecision::ApiKey { verified: true }
    );
    client
        .set_universe_active(123, true)
        .await
        .expect("activate");
    assert_eq!(
        resolved.load(Ordering::SeqCst),
        0,
        "the lazy cookie must not be resolved when the key can do the job"
    );
    // POST without a body still announces an empty body.
    let sent = requests_to(&server, "/activate").await;
    assert_eq!(
        sent[0].headers.get("content-length").map(|v| v.as_bytes()),
        Some(&b"0"[..])
    );
}

#[tokio::test]
async fn key_without_scope_uses_the_cookie_route() {
    let server = MockServer::start().await;
    mount_key(&server, vec![scope("universe", &["write"])]).await;
    Mock::given(method("POST"))
        .and(path(ACTIVATE_COOKIE_PATH))
        .and(with_cookie)
        .respond_with(json_response(200, json!({})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(ACTIVATE_KEY_PATH))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;

    let resolved = Arc::new(AtomicUsize::new(0));
    let counter = resolved.clone();
    let credentials = Credentials::api_key(KEY).with_cookie(CookieSource::lazy(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        Some(COOKIE.to_owned())
    }));
    let client = client(&server, credentials);

    assert_eq!(
        client.route_for(&ops::set_universe_active(123)).await,
        RouteDecision::Cookie {
            reason: "the current key \"Publish Key\" lacks legacy-universe:manage".to_owned()
        }
    );
    client
        .set_universe_active(123, true)
        .await
        .expect("activate");
    assert_eq!(resolved.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn neither_credential_reports_missing_auth_without_calling_the_endpoint() {
    let server = MockServer::start().await;
    mount_key(&server, vec![scope("universe", &["read"])]).await;
    Mock::given(method("PATCH"))
        .and(path("/apis/cloud/v2/universes/123"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;

    let client = client(&server, key_only());
    let update = UniverseUpdate {
        desktop_enabled: Some(true),
        ..UniverseUpdate::default()
    };
    let error = client
        .update_universe(123, &update)
        .await
        .expect_err("missing scope");
    match &error {
        ApiError::MissingAuth {
            operation,
            scopes,
            cookie_supported,
            message,
        } => {
            assert!(operation.starts_with("updating experience settings"));
            assert_eq!(scopes, &vec!["universe:write".to_owned()]);
            assert!(!cookie_supported);
            assert_eq!(
                message,
                "updating experience settings (devices, private servers, voice chat, social links) \
                 needs an API key with scope universe:write for experience 123 (the current key \
                 \"Publish Key\" lacks it); this operation has no cookie fallback"
            );
        }
        other => panic!("expected MissingAuth, got {other:?}"),
    }
    assert_eq!(
        error.to_string(),
        match &error {
            ApiError::MissingAuth { message, .. } => message.clone(),
            _ => unreachable!(),
        }
    );
    assert!(error.is_auth());

    // Same answer from route_for, with no extra introspection call.
    match client.route_for(&ops::update_universe(123)).await {
        RouteDecision::Unavailable { missing_scopes, .. } => {
            assert_eq!(missing_scopes, vec!["universe:write".to_owned()])
        }
        other => panic!("expected Unavailable, got {other:?}"),
    }
    assert_eq!(requests_to(&server, "/introspect").await.len(), 1);
}

#[tokio::test]
async fn no_credentials_at_all() {
    let server = MockServer::start().await;
    let client = client(&server, Credentials::default());

    let error = client
        .set_universe_active(123, false)
        .await
        .expect_err("no credentials");
    assert_eq!(
        error.to_string(),
        "activating or deactivating the experience needs an API key with scope \
         legacy-universe:manage for experience 123 (no API key is configured), or a .ROBLOSECURITY \
         cookie (none was found: set the ROBLOSECURITY environment variable or log in to Roblox Studio)"
    );
    assert!(matches!(
        &error,
        ApiError::MissingAuth { cookie_supported: true, scopes, .. } if scopes == &["legacy-universe:manage".to_owned()]
    ));

    let error = client.create_universe(None).await.expect_err("no cookie");
    assert_eq!(
        error.to_string(),
        "creating an experience needs a .ROBLOSECURITY cookie because Roblox has no API-key route \
         for this operation (none was found: set the ROBLOSECURITY environment variable or log in \
         to Roblox Studio)"
    );
    // Nothing was sent anywhere, not even an introspection call.
    assert!(server
        .received_requests()
        .await
        .expect("recording")
        .is_empty());
}

#[tokio::test]
async fn scope_restricted_to_another_experience_is_not_enough() {
    let server = MockServer::start().await;
    mount_key(
        &server,
        vec![json!({"name": "universe", "operations": ["write"], "universeIds": ["999"]})],
    )
    .await;
    let client = client(&server, key_only());
    assert!(matches!(
        client.route_for(&ops::restart_servers(123)).await,
        RouteDecision::Unavailable { .. }
    ));
    assert_eq!(
        client.route_for(&ops::restart_servers(999)).await,
        RouteDecision::ApiKey { verified: true }
    );
    assert_eq!(
        client.require_route(&ops::restart_servers(999)).await,
        Ok(Route::ApiKey)
    );
}

#[tokio::test]
async fn cookie_only_operations_skip_introspection_and_public_ones_send_no_credentials() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/badges/v1/badges/metadata"))
        .and(without_credentials)
        .respond_with(json_response(
            200,
            json!({"badgeCreationPrice": 100, "maxBadgeNameLength": 50,
                   "maxBadgeDescriptionLength": 1000, "defaultBadgeIconImageId": 5}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/apis/universes/v1/universes/create"))
        .and(with_cookie)
        .respond_with(json_response(
            200,
            json!({"universeId": 10, "rootPlaceId": 20}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, both());
    assert_eq!(
        client.route_for(&ops::READ_BADGES).await,
        RouteDecision::Public
    );
    assert_eq!(
        client
            .get_badge_metadata()
            .await
            .expect("metadata")
            .badge_creation_price,
        100
    );
    assert_eq!(
        client.route_for(&ops::CREATE_UNIVERSE).await,
        RouteDecision::Cookie {
            reason: "Roblox has no API-key route for this operation".to_owned()
        }
    );
    let created = client.create_universe(None).await.expect("create");
    assert_eq!((created.universe_id, created.root_place_id), (10, 20));
    assert!(requests_to(&server, "/introspect").await.is_empty());
}

// ------------------------------------------------------------------ introspection

#[tokio::test]
async fn introspection_is_fetched_once_and_exposes_identity() {
    let server = MockServer::start().await;
    mount_key(&server, vec![scope("universe", &["write"])]).await;
    let client = client(&server, key_only());
    let clone = client.clone();

    let info = client.api_key_info().await.expect("key info");
    assert_eq!(info.name, "Publish Key");
    assert!(info.grants("universe:write", ScopeTarget::Universe(1)));
    assert_eq!(clone.authorized_user_id().await, Some(123));
    let _ = clone.route_for(&ops::restart_servers(1)).await;
    let _ = client.api_key_status().await;

    let calls = requests_to(&server, "/api-keys/v1/introspect").await;
    assert_eq!(calls.len(), 1, "introspection must be cached per client");
    // The key travels in the body, not in a header.
    assert!(!calls[0].headers.contains_key("x-api-key"));
    assert!(!calls[0].headers.contains_key("cookie"));
}

#[tokio::test]
async fn failed_introspection_means_unknown_scopes_and_optimistic_key_routes() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/apis/api-keys/v1/introspect"))
        .respond_with(ResponseTemplate::new(404))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/apis/cloud/v2/universes/123:restartServers"))
        .and(with_api_key)
        .respond_with(json_response(200, json!({})))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, key_only());
    assert!(matches!(
        client.api_key_status().await,
        ApiKeyStatus::Unknown { .. }
    ));
    assert_eq!(client.api_key_info().await, None);
    assert_eq!(
        client.route_for(&ops::restart_servers(123)).await,
        RouteDecision::ApiKey { verified: false }
    );
    client
        .restart_servers(123, &Default::default())
        .await
        .expect("restart");
}

// ------------------------------------------------------------------ fallback on rejection

#[tokio::test]
async fn scope_not_authorized_falls_back_to_the_cookie_route() {
    let server = MockServer::start().await;
    // Introspection claims the scope, the endpoint disagrees.
    mount_key(&server, vec![scope("legacy-universe", &["manage"])]).await;
    Mock::given(method("POST"))
        .and(path("/apis/legacy-develop/v1/universes/123/deactivate"))
        .and(with_api_key)
        .respond_with(json_response(
            403,
            json!({"errors": [{"code": 0, "message": "Scope not authorized."}]}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/develop/v1/universes/123/deactivate"))
        .and(with_cookie)
        .respond_with(json_response(200, json!({})))
        .expect(1)
        .mount(&server)
        .await;

    client(&server, both())
        .set_universe_active(123, false)
        .await
        .expect("fallback succeeds");
}

#[tokio::test]
async fn unauthorized_key_falls_back_when_introspection_was_unknown() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/apis/api-keys/v1/introspect"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(
            "/apis/game-passes/v1/universes/1/game-passes/7/creator",
        ))
        .and(with_api_key)
        .respond_with(json_response(
            401,
            json!({"errors": [{"code": 0, "message": "Invalid API Key"}]}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(
            "/apis/game-passes/v1/universes/1/game-passes/7/creator",
        ))
        .and(with_cookie)
        .respond_with(json_response(200, json!({"gamePassId": 7, "name": "VIP"})))
        .expect(1)
        .mount(&server)
        .await;

    let pass = client(&server, both())
        .get_game_pass(1, 7)
        .await
        .expect("fallback succeeds");
    assert_eq!(pass.game_pass_id, 7);
}

#[tokio::test]
async fn rejection_without_a_fallback_names_the_scope() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("GET"))
        .and(path("/apis/assets/v1/assets/55"))
        .respond_with(json_response(
            403,
            json!({"code": "PERMISSION_DENIED", "message": "User not authenticated"}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let error = client(&server, both())
        .get_asset(55, &[], ScopeTarget::Group(9))
        .await
        .expect_err("no cookie route for assets");
    match &error {
        ApiError::Http {
            status,
            message,
            code,
            method,
            url,
        } => {
            assert_eq!(*status, 403);
            assert_eq!(code.as_deref(), Some("PERMISSION_DENIED"));
            assert_eq!(method, "GET");
            assert!(url.ends_with("/apis/assets/v1/assets/55"));
            assert_eq!(
                message,
                "User not authenticated (reading an asset needs an API key with scope asset:read \
                 for group 9; this operation has no cookie fallback)"
            );
        }
        other => panic!("expected Http, got {other:?}"),
    }
    assert!(error.is_forbidden());
}

#[tokio::test]
async fn non_credential_403_does_not_fall_back() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("PATCH"))
        .and(path("/apis/legacy-badges/v1/badges/4"))
        .respond_with(json_response(
            403,
            json!({"errors": [{"code": 6, "message": "Text moderated"}]}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/badges/v1/badges/4"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;

    let error = client(&server, both())
        .update_badge(1, 4, &Default::default())
        .await
        .expect_err("moderated");
    assert_eq!(error.status(), Some(403));
    assert_eq!(error.code(), Some("6"));
}

// ------------------------------------------------------------------ CSRF

#[tokio::test]
async fn csrf_token_is_fetched_retried_and_reused_with_the_multipart_body_intact() {
    let server = MockServer::start().await;
    // With the right token the upload succeeds.
    Mock::given(method("POST"))
        .and(path("/publish/v1/games/1/icon"))
        .and(header("x-csrf-token", "tok-1"))
        .and(with_cookie)
        .respond_with(json_response(200, json!({"targetId": 777})))
        .expect(2)
        .mount(&server)
        .await;
    // Without it Roblox answers 403 and hands out the token.
    Mock::given(method("POST"))
        .and(path("/publish/v1/games/1/icon"))
        .respond_with(
            ResponseTemplate::new(403)
                .insert_header("x-csrf-token", "tok-1")
                .set_body_json(
                    json!({"errors": [{"code": 0, "message": "Token Validation Failed"}]}),
                ),
        )
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, cookie_only());
    let file = FileContent::new("icon.png", b"PNG-BYTES-0123456789".to_vec());
    assert_eq!(
        client
            .upload_experience_icon_legacy(1, &file)
            .await
            .expect("upload after CSRF retry"),
        777
    );
    // The cached token makes the next call succeed first time.
    assert_eq!(
        client
            .upload_experience_icon_legacy(1, &file)
            .await
            .expect("second upload"),
        777
    );

    let sent = requests_to(&server, "/icon").await;
    assert_eq!(sent.len(), 3);
    assert!(!sent[0].headers.contains_key("x-csrf-token"));
    for request in &sent {
        // The multipart body was rebuilt in full for every attempt.
        let body = body_text(request);
        assert!(
            body.contains("name=\"request.files\"; filename=\"icon.png\""),
            "{body}"
        );
        assert!(body.contains("Content-Type: image/png"));
        assert!(body.contains("PNG-BYTES-0123456789"));
        assert!(request
            .headers
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("multipart/form-data; boundary=")));
    }
}

#[tokio::test]
async fn a_403_with_the_same_token_is_not_retried_forever() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/apis/universes/v1/user/universes/1/places"))
        .respond_with(
            ResponseTemplate::new(403)
                .insert_header("x-csrf-token", "tok")
                .set_body_json(
                    json!({"errors": [{"code": 2, "message": "You are not authorized"}]}),
                ),
        )
        .expect(2)
        .mount(&server)
        .await;

    let error = client(&server, cookie_only())
        .create_place(1)
        .await
        .expect_err("still forbidden");
    assert!(error.is_forbidden());
    assert_eq!(error.code(), Some("2"));
}

#[tokio::test]
async fn redirect_to_login_means_the_cookie_is_invalid() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/develop/v2/places/5"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", "https://www.roblox.com/NewLogin?returnUrl=%2F"),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/users/v1/users/authenticated"))
        .respond_with(json_response(
            401,
            json!({"errors": [{"code": 0, "message": "Authorization has been denied for this request."}]}),
        ))
        .mount(&server)
        .await;

    let client = client(&server, cookie_only());
    assert_eq!(
        client.get_place_legacy(5).await.expect_err("redirect"),
        ApiError::InvalidCookie
    );
    assert_eq!(
        client.authenticated_user().await.expect_err("401"),
        ApiError::InvalidCookie
    );
}

#[tokio::test]
async fn authenticated_user_reads_the_cookie_identity() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/users/v1/users/authenticated"))
        .and(with_cookie)
        .respond_with(json_response(
            200,
            json!({"id": 42, "name": "builder", "displayName": "Builder"}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let user = client(&server, cookie_only())
        .authenticated_user()
        .await
        .expect("user");
    assert_eq!(
        (user.id, user.name.as_str(), user.display_name.as_str()),
        (42, "builder", "Builder")
    );
}

#[tokio::test]
async fn lazy_cookie_is_resolved_at_most_once() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/develop/v2/places/5"))
        .and(with_cookie)
        .respond_with(json_response(200, json!({"id": 5, "name": "Lobby"})))
        .expect(3)
        .mount(&server)
        .await;

    let resolved = Arc::new(AtomicUsize::new(0));
    let counter = resolved.clone();
    let credentials = Credentials {
        api_key: None,
        cookie: CookieSource::lazy(move || {
            counter.fetch_add(1, Ordering::SeqCst);
            // Pasted with the cookie name and attributes: both are stripped.
            Some(format!(" .ROBLOSECURITY={COOKIE}; Domain=.roblox.com "))
        }),
    };
    let client = client(&server, credentials);
    let clone = client.clone();
    for c in [&client, &clone, &client] {
        assert_eq!(c.get_place_legacy(5).await.expect("place").name, "Lobby");
    }
    assert_eq!(resolved.load(Ordering::SeqCst), 1);
}

// ------------------------------------------------------------------ retries

#[tokio::test]
async fn rate_limit_honours_retry_after() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("GET"))
        .and(path("/apis/cloud/v2/universes/1"))
        .respond_with(Sequence::new(vec![
            ResponseTemplate::new(429).insert_header("retry-after", "0.3"),
            json_response(200, json!({"path": "universes/1"})),
        ]))
        .expect(2)
        .mount(&server)
        .await;

    // Backoff is zero, so any waiting comes from the retry-after header.
    let options = ClientOptions {
        max_retry_after: Duration::from_secs(5),
        ..ClientOptions::without_delays()
    };
    let client = client_with(&server, key_only(), options);
    let started = Instant::now();
    let universe = client.get_universe(1).await.expect("retried");
    assert_eq!(universe.id(), Some(1));
    assert!(
        started.elapsed() >= Duration::from_millis(280),
        "waited only {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn rate_limit_gives_up_after_six_attempts_even_for_creates() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("POST"))
        .and(path("/apis/game-passes/v1/universes/1/game-passes"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "30")
                .set_body_json(
                    json!({"code": "RESOURCE_EXHAUSTED", "message": "Too many requests"}),
                ),
        )
        .expect(6)
        .mount(&server)
        .await;

    let pass = GamePassWrite {
        name: Some("VIP".to_owned()),
        ..GamePassWrite::default()
    };
    // without_delays caps retry-after at zero, so this does not wait 30 s.
    let error = client(&server, key_only())
        .create_game_pass(1, &pass)
        .await
        .expect_err("still rate limited");
    assert!(error.is_rate_limited());
    assert_eq!(error.code(), Some("RESOURCE_EXHAUSTED"));
}

#[tokio::test]
async fn server_errors_are_retried_for_idempotent_requests() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("GET"))
        .and(path("/apis/cloud/v2/universes/1/places/2"))
        .respond_with(Sequence::new(vec![
            ResponseTemplate::new(503),
            ResponseTemplate::new(502),
            json_response(
                200,
                json!({"path": "universes/1/places/2", "serverSize": 16}),
            ),
        ]))
        .expect(3)
        .mount(&server)
        .await;
    let place = client(&server, key_only())
        .get_place(1, 2)
        .await
        .expect("retried");
    assert_eq!(place.server_size, Some(16));
}

#[tokio::test]
async fn server_errors_give_up_after_four_attempts() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("GET"))
        .and(path("/apis/cloud/v2/universes/1"))
        .respond_with(ResponseTemplate::new(500).set_body_string("upstream exploded"))
        .expect(4)
        .mount(&server)
        .await;
    let error = client(&server, key_only())
        .get_universe(1)
        .await
        .expect_err("gives up");
    assert_eq!(error.status(), Some(500));
    assert!(error.to_string().contains("upstream exploded"), "{error}");
}

#[tokio::test]
async fn non_idempotent_creates_are_not_retried_on_server_errors() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("POST"))
        .and(path("/apis/game-passes/v1/universes/1/game-passes"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/apis/universes/v1/universes/create"))
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, both());
    let pass = GamePassWrite {
        name: Some("VIP".to_owned()),
        ..GamePassWrite::default()
    };
    assert_eq!(
        client
            .create_game_pass(1, &pass)
            .await
            .expect_err("500")
            .status(),
        Some(500)
    );
    assert_eq!(
        client
            .create_universe(Some(5))
            .await
            .expect_err("503")
            .status(),
        Some(503)
    );
}

#[tokio::test]
async fn connection_errors_are_reported_as_transport_errors() {
    // Nothing listens on this port.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);

    let options = ClientOptions {
        server_error_attempts: 2,
        ..ClientOptions::without_delays()
    };
    let client = RobloxClient::with_options(
        Credentials::default(),
        Hosts::all(&format!("http://127.0.0.1:{port}")),
        options,
    )
    .expect("client");
    let error = client.get_badge(1).await.expect_err("nothing listening");
    match error {
        ApiError::Transport { method, url, .. } => {
            assert_eq!(method, "GET");
            assert!(url.ends_with("/badges/v1/badges/1"));
        }
        other => panic!("expected Transport, got {other:?}"),
    }
}

// ------------------------------------------------------------------ long-running operations

fn upload_request() -> CreateAssetRequest {
    CreateAssetRequest::new(AssetType::Image, "logo", "A logo", Creator::Group(9))
}

#[tokio::test]
async fn asset_upload_polls_the_operation_to_success() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("POST"))
        .and(path("/apis/assets/v1/assets"))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"path": "operations/op-1", "operationId": "op-1", "done": false}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/apis/assets/v1/operations/op-1"))
        .and(with_api_key)
        .respond_with(Sequence::new(vec![
            json_response(200, json!({"path": "operations/op-1", "done": false})),
            json_response(200, json!({"path": "operations/op-1"})),
            json_response(
                200,
                json!({"path": "operations/op-1", "done": true, "response": {
                    "path": "assets/2205400862", "revisionId": "1", "assetId": "2205400862",
                    "displayName": "logo", "assetType": "Image",
                    "moderationResult": {"moderationState": "Reviewing"}
                }}),
            ),
        ]))
        .expect(3)
        .mount(&server)
        .await;

    let asset = client(&server, key_only())
        .create_asset(
            &upload_request(),
            &FileContent::new("logo.png", vec![1u8, 2, 3]),
        )
        .await
        .expect("upload");
    assert_eq!(asset.id(), Some(2205400862));
    assert_eq!(asset.revision(), Some(1));
    assert_eq!(
        asset.moderation_result.and_then(|m| m.moderation_state),
        Some("Reviewing".to_owned())
    );
}

#[tokio::test]
async fn asset_upload_that_is_done_immediately_needs_no_polling() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("POST"))
        .and(path("/apis/assets/v1/assets"))
        .respond_with(json_response(
            200,
            json!({"path": "operations/op-2", "done": true, "response": {"assetId": "88"}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    let asset = client(&server, key_only())
        .create_asset(&upload_request(), &FileContent::new("a.mp3", vec![0u8]))
        .await
        .expect("upload");
    assert_eq!(asset.id(), Some(88));
    assert!(requests_to(&server, "/operations/op-2").await.is_empty());
}

#[tokio::test]
async fn asset_upload_operation_error_is_reported() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("POST"))
        .and(path("/apis/assets/v1/assets"))
        .respond_with(json_response(200, json!({"path": "operations/op-3"})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/apis/assets/v1/operations/op-3"))
        .respond_with(json_response(
            200,
            json!({"path": "operations/op-3", "done": true,
                   "error": {"code": "INVALID_ARGUMENT", "message": "Image is too large.", "details": []}}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let error = client(&server, key_only())
        .create_asset(&upload_request(), &FileContent::new("big.png", vec![0u8]))
        .await
        .expect_err("operation failed");
    assert_eq!(
        error,
        ApiError::OperationFailed {
            operation: "the upload of big.png".to_owned(),
            message: "Image is too large.".to_owned(),
            code: Some("INVALID_ARGUMENT".to_owned()),
        }
    );
    assert_eq!(
        error.to_string(),
        "the upload of big.png failed: Image is too large."
    );
}

#[tokio::test]
async fn polling_times_out() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("POST"))
        .and(path("/apis/assets/v1/assets"))
        .respond_with(json_response(200, json!({"operationId": "slow"})))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/apis/assets/v1/operations/slow"))
        .respond_with(json_response(200, json!({"done": false})))
        .mount(&server)
        .await;

    let options = ClientOptions {
        poll_initial: Duration::from_millis(10),
        poll_max: Duration::from_millis(20),
        poll_timeout: Duration::from_millis(120),
        ..ClientOptions::without_delays()
    };
    let error = client_with(&server, key_only(), options)
        .create_asset(&upload_request(), &FileContent::new("a.png", vec![0u8]))
        .await
        .expect_err("never finishes");
    assert!(
        matches!(&error, ApiError::Timeout { what, .. } if what == "waiting for the upload of a.png"),
        "{error:?}"
    );
    let polls = requests_to(&server, "/operations/slow").await.len();
    assert!(polls >= 2, "expected several polls, got {polls}");
}

// ------------------------------------------------------------------ error mapping

#[tokio::test]
async fn error_bodies_are_mapped_for_each_documented_shape() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    let cases = [
        (
            "/apis/cloud/v2/universes/1",
            404,
            json!({"code": "NOT_FOUND", "message": "Universe not found", "details": []}),
            "Universe not found",
            Some("NOT_FOUND"),
        ),
        (
            "/apis/cloud/v2/universes/2",
            400,
            json!({"errors": {"universeId": ["The value 'x' is not valid."]}, "title": "One or more validation errors occurred.", "status": 400}),
            "universeId: The value 'x' is not valid.",
            None,
        ),
        (
            "/apis/cloud/v2/universes/3",
            400,
            json!({"error": "INVALID_ARGUMENT", "message": "Bad cursor", "errorDetails": []}),
            "Bad cursor",
            Some("INVALID_ARGUMENT"),
        ),
        (
            "/apis/cloud/v2/universes/4",
            409,
            json!({"errorCode": "DuplicateProductName", "errorMessage": "Name already used", "field": "name"}),
            "Name already used (field: name)",
            Some("DuplicateProductName"),
        ),
        (
            "/apis/cloud/v2/universes/5",
            400,
            json!({"type": "about:blank", "title": "Bad Request", "status": 400, "detail": "Nope"}),
            "Bad Request: Nope",
            None,
        ),
        (
            "/apis/cloud/v2/universes/6",
            400,
            json!({"errors": [{"code": 1, "message": "The universe does not exist."}]}),
            "The universe does not exist.",
            Some("1"),
        ),
    ];
    for (route, status, body, _, _) in &cases {
        Mock::given(method("GET"))
            .and(path(*route))
            .respond_with(json_response(*status, body.clone()))
            .mount(&server)
            .await;
    }
    let client = client(&server, key_only());
    for (index, (_, status, _, message, code)) in cases.iter().enumerate() {
        let error = client
            .get_universe(index as u64 + 1)
            .await
            .expect_err("error status");
        match &error {
            ApiError::Http {
                status: s,
                message: m,
                code: c,
                ..
            } => {
                assert_eq!(s, status);
                assert_eq!(m, message);
                assert_eq!(c.as_deref(), *code);
            }
            other => panic!("expected Http, got {other:?}"),
        }
    }
    assert!(client
        .get_universe(1)
        .await
        .expect_err("404")
        .is_not_found());
    assert!(client.get_universe(4).await.expect_err("409").is_conflict());
}

#[tokio::test]
async fn undecodable_success_bodies_are_decode_errors() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("GET"))
        .and(path("/apis/cloud/v2/universes/1"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>maintenance</html>"))
        .mount(&server)
        .await;
    let error = client(&server, key_only())
        .get_universe(1)
        .await
        .expect_err("not json");
    assert!(matches!(error, ApiError::Decode { .. }), "{error:?}");
}

// ------------------------------------------------------------------ place publishing

#[tokio::test]
async fn place_publish_sends_the_right_content_type_per_extension() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("POST"))
        .and(path("/apis/universes/v1/1/places/2/versions"))
        .and(query_param("versionType", "Published"))
        .and(header("content-type", "application/octet-stream"))
        .and(with_api_key)
        .respond_with(json_response(200, json!({"versionNumber": 7})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/apis/universes/v1/1/places/3/versions"))
        .and(query_param("versionType", "Saved"))
        .and(header("content-type", "application/xml"))
        .respond_with(json_response(200, json!({"versionNumber": 8})))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, key_only());
    let binary = FileContent::new("game.rbxl", b"<roblox!binary".to_vec());
    assert_eq!(
        client
            .publish_place(1, 2, &binary, PlaceVersionType::Published)
            .await
            .expect("publish"),
        7
    );
    let xml = FileContent::new("lobby.RBXLX", b"<roblox></roblox>".to_vec());
    assert_eq!(
        client
            .publish_place(1, 3, &xml, PlaceVersionType::Saved)
            .await
            .expect("save"),
        8
    );
    // The body is the raw file.
    let sent = requests_to(&server, "/places/2/versions").await;
    assert_eq!(sent[0].body, b"<roblox!binary");

    let error = client
        .publish_place(
            1,
            2,
            &FileContent::new("model.rbxm", vec![0u8]),
            PlaceVersionType::Saved,
        )
        .await
        .expect_err("not a place file");
    assert!(matches!(error, ApiError::InvalidInput(_)));
}

#[tokio::test]
async fn place_publish_retries_intermittent_400s() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("POST"))
        .and(path("/apis/universes/v1/1/places/2/versions"))
        .respond_with(Sequence::new(vec![
            ResponseTemplate::new(400).set_body_string("Invalid request"),
            ResponseTemplate::new(400),
            json_response(200, json!({"versionNumber": 12})),
        ]))
        .expect(3)
        .mount(&server)
        .await;
    let version = client(&server, key_only())
        .publish_place(
            1,
            2,
            &FileContent::new("game.rbxl", vec![1u8; 64]),
            PlaceVersionType::Published,
        )
        .await
        .expect("third attempt succeeds");
    assert_eq!(version, 12);
    // Every attempt carried the complete file.
    for request in requests_to(&server, "/versions").await {
        assert_eq!(request.body.len(), 64);
    }
}

#[tokio::test]
async fn place_publish_400_retry_count_is_configurable() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("POST"))
        .and(path("/apis/universes/v1/1/places/2/versions"))
        .respond_with(ResponseTemplate::new(400).set_body_string("Invalid request"))
        .expect(3)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/apis/universes/v1/1/places/9/versions"))
        .respond_with(ResponseTemplate::new(400))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/apis/universes/v1/1/places/4/versions"))
        .respond_with(json_response(
            409,
            json!({"message": "Place not part of the universe"}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let file = FileContent::new("game.rbxl", vec![1u8]);
    let default_client = client(&server, key_only());
    let error = default_client
        .publish_place(1, 2, &file, PlaceVersionType::Published)
        .await
        .expect_err("400 three times");
    assert!(error.is_bad_request());
    assert!(error.to_string().contains("Invalid request"));
    // Other statuses are not part of the 400 workaround.
    assert!(default_client
        .publish_place(1, 4, &file, PlaceVersionType::Published)
        .await
        .expect_err("409")
        .is_conflict());

    let single = client_with(
        &server,
        key_only(),
        ClientOptions {
            place_publish_attempts: 1,
            ..ClientOptions::without_delays()
        },
    );
    assert!(single
        .publish_place(1, 9, &file, PlaceVersionType::Published)
        .await
        .expect_err("400 once")
        .is_bad_request());
}

// ------------------------------------------------------------------ thread safety

fn assert_send_sync<T: Send + Sync>() {}
fn assert_send<T: Send>(_future: &T) {}

/// The provider layer calls the client from `async_trait` methods and spawned tasks, so the
/// client must be shareable and every endpoint future must be `Send`.
#[test]
fn client_is_shareable_and_futures_are_send() {
    assert_send_sync::<RobloxClient>();
    assert_send_sync::<Credentials>();
    assert_send_sync::<ApiError>();

    let client = RobloxClient::new(Credentials::default(), Hosts::default()).expect("client");
    let file = FileContent::new("a.png", vec![0u8]);
    let request = upload_request();
    let update = UniverseUpdate::default();
    let pass = GamePassWrite::default();
    assert_send(&client.get_universe(1));
    assert_send(&client.update_universe(1, &update));
    assert_send(&client.set_universe_active(1, true));
    assert_send(&client.list_places(1));
    assert_send(&client.publish_place(1, 2, &file, PlaceVersionType::Saved));
    assert_send(&client.create_asset(&request, &file));
    assert_send(&client.set_experience_icon(1, 2, Creator::User(1), "icon", &file));
    assert_send(&client.set_experience_thumbnails(1, 2, Creator::User(1), &[]));
    assert_send(&client.create_game_pass(1, &pass));
    assert_send(&client.list_badges(1));
    assert_send(&client.list_secrets(1));
    assert_send(&client.route_for(&ops::get_universe(1)));
    assert_send(&client.authenticated_user());
}

#[tokio::test]
async fn scope_preflight_can_be_disabled() {
    let server = MockServer::start().await;
    // Introspection would say the key has no scopes at all...
    mount_key(&server, vec![]).await;
    Mock::given(method("POST"))
        .and(path("/apis/cloud/v2/universes/123:restartServers"))
        .and(with_api_key)
        .respond_with(json_response(200, json!({})))
        .expect(1)
        .mount(&server)
        .await;

    let options = ClientOptions {
        preflight_scopes: false,
        ..ClientOptions::without_delays()
    };
    let client = client_with(&server, key_only(), options);
    // ...but with the preflight off the key route is attempted anyway, without introspecting.
    assert_eq!(
        client.route_for(&ops::restart_servers(123)).await,
        RouteDecision::ApiKey { verified: false }
    );
    client
        .restart_servers(123, &Default::default())
        .await
        .expect("restart");
    assert!(requests_to(&server, "/introspect").await.is_empty());
    // Identity still works on demand.
    assert_eq!(client.authorized_user_id().await, Some(123));
}
