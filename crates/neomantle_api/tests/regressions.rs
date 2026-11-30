//! Regression tests for review findings: requests that must not be repeated, the scope of the
//! cookie fallback, introspection, CSRF under concurrency, Assets API answers, error shapes and
//! the legacy thumbnail id space. Everything runs against wiremock.

mod common;

use std::time::Duration;

use common::*;
use neomantle_api::assets::AssetPreview;
use neomantle_api::badges::{CreateBadgeRequest, PaymentSource};
use neomantle_api::developer_products::DeveloperProductWrite;
use neomantle_api::game_passes::GamePassWrite;
use neomantle_api::places::{LegacyPlaceUpdate, PlaceVersionType};
use neomantle_api::universes::UniverseUpdate;
use neomantle_api::{
    ops, ApiError, ApiKeyStatus, Creator, FileContent, RouteDecision, ScopeTarget,
};
use serde_json::{json, Value};
use wiremock::matchers::{body_json, method, path, path_regex};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

fn png(name: &str) -> FileContent {
    FileContent::new(name, b"\x89PNG-fake-image".to_vec())
}

fn place_file() -> FileContent {
    FileContent::new("game.rbxl", vec![1u8; 32])
}

async fn sent(server: &MockServer, suffix: &str) -> usize {
    requests_to(server, suffix).await.len()
}

/// A finished upload operation for image asset `id`.
fn uploaded(id: u64) -> Value {
    json!({
        "path": "operations/op1",
        "operationId": "op1",
        "done": true,
        "response": {"path": format!("assets/{id}"), "assetId": id.to_string()}
    })
}

fn scope_not_authorized() -> ResponseTemplate {
    json_response(
        403,
        json!({"errors": [{"code": 0, "message": "Scope not authorized."}]}),
    )
}

fn badge_request() -> CreateBadgeRequest {
    CreateBadgeRequest {
        name: "Welcome".to_owned(),
        description: "Joined".to_owned(),
        payment_source: PaymentSource::Group,
        expected_cost: 100,
        enabled: None,
        icon: None,
    }
}

/// Answers `verb path_value` with a gateway timeout first and with `success` from then on. A
/// request that must not be repeated only ever sees the timeout.
async fn mount_timeout_then(server: &MockServer, verb: &str, path_value: &str, success: Value) {
    Mock::given(method(verb))
        .and(path(path_value))
        .respond_with(Sequence::new(vec![
            ResponseTemplate::new(504),
            json_response(200, success),
        ]))
        .mount(server)
        .await;
}

// ====================================================================== 1. no blind re-sends

#[tokio::test]
async fn state_changing_requests_are_not_resent_after_a_gateway_timeout() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    let publish = "/apis/universes/v1/1/places/2/versions";
    let restart = "/apis/cloud/v2/universes/1:restartServers";
    let content = "/apis/assets/v1/assets/22";
    let icon = "/publish/v1/games/1/icon";
    let thumbnail = "/publish/v1/games/1/thumbnail/image";
    let badge_icon = "/apis/legacy-publish/v1/badges/4/icon";
    let pass = "/apis/game-passes/v1/universes/1/game-passes/7";
    let product = "/apis/developer-products/v2/universes/1/developer-products/8";
    mount_timeout_then(&server, "POST", publish, json!({"versionNumber": 8})).await;
    mount_timeout_then(&server, "POST", restart, json!({})).await;
    mount_timeout_then(&server, "PATCH", content, uploaded(22)).await;
    mount_timeout_then(&server, "POST", icon, json!({"targetId": 31})).await;
    mount_timeout_then(&server, "POST", thumbnail, json!({"targetId": 41})).await;
    mount_timeout_then(&server, "POST", badge_icon, json!({"targetId": 51})).await;
    mount_timeout_then(&server, "PATCH", pass, json!({})).await;
    mount_timeout_then(&server, "PATCH", product, json!({})).await;

    let client = client(&server, both());
    let image = png("icon.png");

    let error = client
        .publish_place(1, 2, &place_file(), PlaceVersionType::Published)
        .await
        .expect_err("a 504 may hide a published version");
    assert_eq!(error.status(), Some(504));
    assert_eq!(sent(&server, "/versions").await, 1);

    let error = client
        .restart_servers(1, &Default::default())
        .await
        .expect_err("a 504 may hide a restart");
    assert_eq!(error.status(), Some(504));
    assert_eq!(sent(&server, ":restartServers").await, 1);

    let model = FileContent::new("model.rbxm", vec![2u8; 8]);
    let error = client
        .update_asset_content(22, &model, ScopeTarget::Any)
        .await
        .expect_err("a 504 may hide a new asset version");
    assert_eq!(error.status(), Some(504));
    assert_eq!(sent(&server, "/assets/22").await, 1);

    let error = client
        .upload_experience_icon_legacy(1, &image)
        .await
        .expect_err("a 504 may hide an uploaded icon");
    assert_eq!(error.status(), Some(504));
    assert_eq!(sent(&server, "/games/1/icon").await, 1);

    let error = client
        .upload_experience_thumbnail_legacy(1, &image)
        .await
        .expect_err("a 504 may hide an attached thumbnail");
    assert_eq!(error.status(), Some(504));
    assert_eq!(sent(&server, "/thumbnail/image").await, 1);

    // Found by the audit: every accepted icon upload creates an image asset.
    let error = client
        .update_badge_icon(1, 4, &image)
        .await
        .expect_err("a 504 may hide an uploaded badge icon");
    assert_eq!(error.status(), Some(504));
    assert_eq!(sent(&server, "/badges/4/icon").await, 1);

    let with_icon = GamePassWrite {
        icon: Some(image.clone()),
        ..GamePassWrite::default()
    };
    let error = client
        .update_game_pass(1, 7, &with_icon)
        .await
        .expect_err("a 504 may hide an uploaded pass icon");
    assert_eq!(error.status(), Some(504));
    assert_eq!(sent(&server, "/game-passes/7").await, 1);

    let with_icon = DeveloperProductWrite {
        icon: Some(image),
        ..DeveloperProductWrite::default()
    };
    let error = client
        .update_developer_product(1, 8, &with_icon)
        .await
        .expect_err("a 504 may hide an uploaded product icon");
    assert_eq!(error.status(), Some(504));
    assert_eq!(sent(&server, "/developer-products/8").await, 1);
}

#[tokio::test]
async fn idempotent_updates_and_rate_limits_are_still_retried() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    // A field-only pass update sets the same values again: safe to repeat.
    mount_timeout_then(
        &server,
        "PATCH",
        "/apis/game-passes/v1/universes/1/game-passes/7",
        json!({}),
    )
    .await;
    // 429 means "not processed", so even a publish and a restart are sent again.
    Mock::given(method("POST"))
        .and(path("/apis/universes/v1/1/places/2/versions"))
        .respond_with(Sequence::new(vec![
            ResponseTemplate::new(429),
            json_response(200, json!({"versionNumber": 9})),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/apis/cloud/v2/universes/1:restartServers"))
        .respond_with(Sequence::new(vec![
            ResponseTemplate::new(429),
            json_response(200, json!({})),
        ]))
        .expect(2)
        .mount(&server)
        .await;

    let client = client(&server, key_only());
    let rename = GamePassWrite {
        name: Some("VIP".to_owned()),
        ..GamePassWrite::default()
    };
    client
        .update_game_pass(1, 7, &rename)
        .await
        .expect("retried after the 504");
    assert_eq!(sent(&server, "/game-passes/7").await, 2);
    assert_eq!(
        client
            .publish_place(1, 2, &place_file(), PlaceVersionType::Published)
            .await
            .expect("retried after the 429"),
        9
    );
    client
        .restart_servers(1, &Default::default())
        .await
        .expect("retried after the 429");
}

/// Answers five 429s, then a 400, and so on.
struct RateLimitedThenBadRequest(std::sync::atomic::AtomicUsize);

impl Respond for RateLimitedThenBadRequest {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        let n = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if n % 6 == 5 {
            ResponseTemplate::new(400).set_body_string("Invalid request")
        } else {
            ResponseTemplate::new(429)
        }
    }
}

#[tokio::test]
async fn the_place_publish_400_retry_does_not_multiply_with_other_retries() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    // 3 publish attempts x 6 rate-limit attempts would be 18 requests. The budgets add up
    // instead: five 429s, one 400, and the sixth 429 ends it.
    Mock::given(method("POST"))
        .and(path("/apis/universes/v1/1/places/2/versions"))
        .respond_with(RateLimitedThenBadRequest(Default::default()))
        .mount(&server)
        .await;
    // A 400 is retried, but the 504 that follows is not: 2 requests, not 3 x 4.
    Mock::given(method("POST"))
        .and(path("/apis/universes/v1/1/places/3/versions"))
        .respond_with(Sequence::new(vec![
            ResponseTemplate::new(400),
            ResponseTemplate::new(504),
            json_response(200, json!({"versionNumber": 1})),
        ]))
        .mount(&server)
        .await;

    let client = client(&server, key_only());
    let error = client
        .publish_place(1, 2, &place_file(), PlaceVersionType::Published)
        .await
        .expect_err("rate limited");
    assert!(error.is_rate_limited(), "{error}");
    assert_eq!(sent(&server, "/places/2/versions").await, 7);

    let error = client
        .publish_place(1, 3, &place_file(), PlaceVersionType::Published)
        .await
        .expect_err("gateway timeout");
    assert_eq!(error.status(), Some(504));
    assert_eq!(sent(&server, "/places/3/versions").await, 2);
}

// ====================================================================== 2. one route per operation

#[tokio::test]
async fn icon_rejected_after_the_upload_is_an_error_not_a_second_upload() {
    let server = MockServer::start().await;
    mount_key(&server, vec![scope("asset", &["read", "write"])]).await;
    Mock::given(method("POST"))
        .and(path("/apis/assets/v1/assets"))
        .and(with_api_key)
        .respond_with(json_response(200, uploaded(900)))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/apis/assets/v1/assets/22"))
        .respond_with(json_response(
            403,
            json!({"code": "PERMISSION_DENIED", "message": "User not authenticated"}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/publish/v1/games/1/icon"))
        .respond_with(json_response(200, json!({"targetId": 901})))
        .expect(0)
        .mount(&server)
        .await;

    let error = client(&server, both())
        .set_experience_icon(1, 22, Creator::User(123), "icon", &png("icon.png"))
        .await
        .expect_err("the PATCH was refused");
    assert_eq!(error.status(), Some(403));
    assert!(
        error.to_string().contains("/apis/assets/v1/assets/22"),
        "{error}"
    );
}

#[tokio::test]
async fn thumbnails_rejected_after_the_patch_never_reach_the_cookie_route() {
    let server = MockServer::start().await;
    mount_key(&server, vec![scope("asset", &["read", "write"])]).await;
    // The PATCH (first request) is accepted; polling the operation is refused.
    Mock::given(method("PATCH"))
        .and(path("/apis/assets/v1/assets/22"))
        .respond_with(json_response(
            200,
            json!({"path": "operations/op7", "done": false}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/apis/assets/v1/operations/op7"))
        .respond_with(scope_not_authorized())
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/games/v1/games/1/media"))
        .respond_with(json_response(200, json!({"data": [{"id": 500}]})))
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path_regex("^/develop/v1/universes/1/thumbnails/"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;

    let error = client(&server, both())
        .set_experience_thumbnails(1, 22, Creator::User(123), &[AssetPreview::new(900, None)])
        .await
        .expect_err("polling was refused");
    assert_eq!(error.status(), Some(403));
    for request in server.received_requests().await.expect("recorded") {
        assert!(
            !request.headers.contains_key("cookie"),
            "{} was sent with the cookie",
            request.url
        );
    }
}

#[tokio::test]
async fn icon_refused_on_the_first_request_falls_back_before_anything_changed() {
    let server = MockServer::start().await;
    mount_key(&server, vec![scope("asset", &["read", "write"])]).await;
    Mock::given(method("POST"))
        .and(path("/apis/assets/v1/assets"))
        .and(with_api_key)
        .respond_with(scope_not_authorized())
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/publish/v1/games/1/icon"))
        .and(with_cookie)
        .respond_with(json_response(200, json!({"targetId": 901})))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, both());
    let id = client
        .set_experience_icon(1, 22, Creator::User(123), "icon", &png("icon.png"))
        .await
        .expect("cookie route");
    assert_eq!(id, 901);
    assert_eq!(sent(&server, "/assets/22").await, 0);
}

// ====================================================================== 3. what counts as a credential rejection

#[tokio::test]
async fn a_badge_refused_for_group_funds_is_not_created_with_the_cookie() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("POST"))
        .and(path("/apis/legacy-badges/v1/universes/1/badges"))
        .and(with_api_key)
        .respond_with(json_response(
            403,
            json!({"errors": [{"code": 28, "message": "You do not have permission to spend this group's funds."}]}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/badges/v1/universes/1/badges"))
        .respond_with(json_response(200, json!({"id": 9, "name": "Welcome"})))
        .expect(0)
        .mount(&server)
        .await;

    let error = client(&server, both())
        .create_badge(1, &badge_request())
        .await
        .expect_err("refused");
    assert_eq!(error.status(), Some(403));
    assert_eq!(error.code(), Some("28"));
    match error {
        // Not a scope problem, so no scope advice is attached.
        ApiError::Http { message, .. } => assert_eq!(
            message,
            "You do not have permission to spend this group's funds."
        ),
        other => panic!("expected Http, got {other:?}"),
    }
}

#[tokio::test]
async fn badge_creation_never_falls_back_once_sent_but_selects_the_cookie_up_front() {
    // Sent with the key and refused, even for a scope reason: reported, not repeated.
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("POST"))
        .and(path("/apis/legacy-badges/v1/universes/1/badges"))
        .respond_with(scope_not_authorized())
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/badges/v1/universes/1/badges"))
        .respond_with(json_response(200, json!({"id": 9, "name": "Welcome"})))
        .expect(0)
        .mount(&server)
        .await;
    let error = client(&server, both())
        .create_badge(1, &badge_request())
        .await
        .expect_err("refused");
    assert_eq!(error.status(), Some(403));
    let text = error.to_string();
    assert!(
        text.contains("legacy-universe.badge:manage-and-spend-robux")
            && text.contains("not retried with the .ROBLOSECURITY cookie"),
        "{text}"
    );

    // A key that is known to lack the scope never sends: the cookie is the route from the start.
    let server = MockServer::start().await;
    mount_key(&server, vec![scope("universe", &["write"])]).await;
    Mock::given(method("POST"))
        .and(path("/apis/legacy-badges/v1/universes/1/badges"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/badges/v1/universes/1/badges"))
        .and(with_cookie)
        .respond_with(json_response(200, json!({"id": 9, "name": "Welcome"})))
        .expect(1)
        .mount(&server)
        .await;
    let badge = client(&server, both())
        .create_badge(1, &badge_request())
        .await
        .expect("cookie route");
    assert_eq!(badge.id, 9);
}

/// `deactivate` on both routes: the key route answers `refusal`, the cookie route succeeds.
async fn mount_deactivate(server: &MockServer, refusal: Value, cookie_calls: u64) {
    Mock::given(method("POST"))
        .and(path("/apis/legacy-develop/v1/universes/123/deactivate"))
        .and(with_api_key)
        .respond_with(json_response(403, refusal))
        .expect(1)
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/develop/v1/universes/123/deactivate"))
        .and(with_cookie)
        .respond_with(json_response(200, json!({})))
        .expect(cookie_calls)
        .mount(server)
        .await;
}

#[tokio::test]
async fn resource_permission_403s_fall_back_only_while_the_scopes_are_unknown() {
    let refusals = [
        json!({"errors": [{"code": 2, "message": "You are not authorized to configure this universe."}]}),
        json!({"code": "PERMISSION_DENIED", "message": "The caller does not have permission"}),
    ];
    for refusal in refusals {
        // Verified scopes: the key is fine, the resource says no. The cookie is not tried.
        let server = MockServer::start().await;
        mount_key(&server, vec![scope("legacy-universe", &["manage"])]).await;
        mount_deactivate(&server, refusal.clone(), 0).await;
        let client_verified = client(&server, both());
        assert_eq!(
            client_verified
                .route_for(&ops::set_universe_active(123))
                .await,
            RouteDecision::ApiKey { verified: true }
        );
        let error = client_verified
            .set_universe_active(123, false)
            .await
            .expect_err("refused");
        assert_eq!(error.status(), Some(403));
        assert!(!error.to_string().contains("needs an API key"), "{error}");

        // Unknown scopes (introspection failed): the broader match still applies.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/apis/api-keys/v1/introspect"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        mount_deactivate(&server, refusal, 1).await;
        client(&server, both())
            .set_universe_active(123, false)
            .await
            .expect("fallback while the scopes are unknown");
    }
}

// ====================================================================== 4. introspection shape

#[tokio::test]
async fn an_unexpected_introspection_body_means_unknown_scopes_not_no_scopes() {
    for body in [
        json!({"message": "introspection moved"}),
        json!({"name": "Publish Key", "scopes": null}),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/apis/api-keys/v1/introspect"))
            .respond_with(json_response(200, body))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path("/apis/cloud/v2/universes/1"))
            .and(with_api_key)
            .respond_with(json_response(200, json!({"path": "universes/1"})))
            .expect(1)
            .mount(&server)
            .await;

        let client = client(&server, key_only());
        match client.api_key_status().await {
            ApiKeyStatus::Unknown { reason } => {
                assert!(reason.contains("no scopes array"), "{reason}");
                assert!(!reason.contains(KEY), "{reason}");
            }
            other => panic!("expected Unknown, got {other:?}"),
        }
        assert_eq!(
            client.route_for(&ops::update_universe(1)).await,
            RouteDecision::ApiKey { verified: false }
        );
        let update = UniverseUpdate {
            desktop_enabled: Some(true),
            ..UniverseUpdate::default()
        };
        client
            .update_universe(1, &update)
            .await
            .expect("the key route is attempted");
    }
}

// ====================================================================== 5. CSRF under concurrency

/// 403 + token (after a delay, so that concurrent requests are all in flight before the first
/// answer arrives) unless the request carries the token.
struct NeedsToken;

impl Respond for NeedsToken {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let has_token = request
            .headers
            .get("x-csrf-token")
            .is_some_and(|v| v.as_bytes() == b"TOKEN");
        if has_token {
            json_response(200, json!({"id": 5, "name": "n"}))
        } else {
            ResponseTemplate::new(403)
                .insert_header("x-csrf-token", "TOKEN")
                .set_body_json(
                    json!({"errors": [{"code": 0, "message": "Token Validation Failed"}]}),
                )
                .set_delay(Duration::from_millis(250))
        }
    }
}

#[tokio::test]
async fn concurrent_cookie_requests_each_retry_with_the_csrf_token() {
    let server = MockServer::start().await;
    Mock::given(method("PATCH"))
        .and(path_regex("^/develop/v2/places/"))
        .respond_with(NeedsToken)
        .mount(&server)
        .await;

    let client = client(&server, cookie_only());
    let update = LegacyPlaceUpdate {
        allow_copying: Some(false),
        ..LegacyPlaceUpdate::default()
    };
    let (a, b, c) = tokio::join!(
        client.update_place_legacy(1, &update),
        client.update_place_legacy(2, &update),
        client.update_place_legacy(3, &update),
    );
    a.expect("first request");
    b.expect("second request: the token was already cached by the first");
    c.expect("third request");
    for place in ["/places/1", "/places/2", "/places/3"] {
        // Each request was refused once and retried exactly once.
        assert_eq!(sent(&server, place).await, 2, "{place}");
    }
}

// ====================================================================== 6. PATCH answering with the asset

#[tokio::test]
async fn a_patch_that_answers_with_the_asset_is_not_polled_as_an_operation() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("PATCH"))
        .and(path("/apis/assets/v1/assets/22"))
        .respond_with(json_response(
            200,
            json!({"path": "assets/22", "assetId": "22", "icon": "assets/5"}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    // No `path` at all, but clearly an asset.
    Mock::given(method("PATCH"))
        .and(path("/apis/assets/v1/assets/23"))
        .respond_with(json_response(
            200,
            json!({"assetId": "23", "previews": [{"asset": "assets/6"}]}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path_regex("^/apis/assets/v1/operations/"))
        .respond_with(json_response(
            404,
            json!({"code": "NOT_FOUND", "message": "no such operation"}),
        ))
        .expect(0)
        .mount(&server)
        .await;

    let client = client(&server, key_only());
    let asset = client
        .set_place_icon(22, Some(5), ScopeTarget::Any)
        .await
        .expect("the answer is the updated asset");
    assert_eq!(asset.id(), Some(22));
    assert_eq!(asset.icon_asset_id(), Some(5));

    let asset = client
        .set_place_previews(23, &[AssetPreview::new(6, None)], ScopeTarget::Any)
        .await
        .expect("the answer is the updated asset");
    assert_eq!(asset.id(), Some(23));
    assert_eq!(asset.previews[0].asset_id(), Some(6));
}

// ====================================================================== 7. nested error shape

#[tokio::test]
async fn nested_error_objects_yield_their_message_and_code() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("PATCH"))
        .and(path("/apis/asset-permissions-api/v1/assets/permissions"))
        .and(with_api_key)
        .respond_with(json_response(
            403,
            json!({"error": {"code": "CannotManageAsset", "message": "The requester cannot manage the asset."}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    // Not a scope problem, so the verified key does not fall back to the cookie.
    Mock::given(method("PATCH"))
        .and(path("/apis/asset-permissions-api/v1/assets/permissions"))
        .and(with_cookie)
        .respond_with(json_response(200, json!({})))
        .expect(0)
        .mount(&server)
        .await;

    let error = client(&server, both())
        .grant_asset_permissions(1, &[5])
        .await
        .expect_err("refused");
    assert_eq!(error.code(), Some("CannotManageAsset"));
    match error {
        ApiError::Http {
            status, message, ..
        } => {
            assert_eq!(status, 403);
            assert_eq!(message, "The requester cannot manage the asset.");
        }
        other => panic!("expected Http, got {other:?}"),
    }
}

// ====================================================================== 8. legacy thumbnail ids

async fn mount_media(server: &MockServer, data: Value) {
    Mock::given(method("GET"))
        .and(path("/games/v1/games/1/media"))
        .respond_with(json_response(200, json!({ "data": data })))
        .expect(1)
        .mount(server)
        .await;
}

async fn mount_thumbnail_writes(server: &MockServer) {
    Mock::given(method("DELETE"))
        .and(path_regex("^/develop/v1/universes/1/thumbnails/"))
        .and(with_cookie)
        .respond_with(ResponseTemplate::new(200))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/develop/v1/universes/1/thumbnails/order"))
        .and(with_cookie)
        .respond_with(ResponseTemplate::new(200))
        .mount(server)
        .await;
}

async fn thumbnail_deletes(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .expect("recorded")
        .into_iter()
        .filter(|r| r.method.as_str() == "DELETE")
        .map(|r| r.url.path().to_owned())
        .collect()
}

#[tokio::test]
async fn cookie_thumbnail_sync_compares_media_ids_not_image_ids() {
    let server = MockServer::start().await;
    // The image ids are a permutation of the media ids: comparing the wrong field would keep
    // 39 and delete 41.
    mount_media(
        &server,
        json!([
            {"id": 40, "assetType": "Image", "imageId": 41, "approved": true},
            {"id": 41, "assetType": "Image", "imageId": 39, "approved": true},
            {"id": 39, "assetType": "Image", "imageId": 40, "approved": true}
        ]),
    )
    .await;
    mount_thumbnail_writes(&server).await;

    let client = client(&server, cookie_only());
    let media = client.list_experience_media(1).await.expect("media");
    assert_eq!(
        media.iter().map(|m| m.thumbnail_id()).collect::<Vec<_>>(),
        vec![Some(40), Some(41), Some(39)]
    );
    server.reset().await;

    mount_media(
        &server,
        json!([
            {"id": 40, "assetType": "Image", "imageId": 41, "approved": true},
            {"id": 41, "assetType": "Image", "imageId": 39, "approved": true},
            {"id": 39, "assetType": "Image", "imageId": 40, "approved": true}
        ]),
    )
    .await;
    mount_thumbnail_writes(&server).await;
    client
        .set_experience_thumbnails(
            1,
            2,
            Creator::User(7),
            &[AssetPreview::new(41, None), AssetPreview::new(40, None)],
        )
        .await
        .expect("thumbnails");
    assert_eq!(
        thumbnail_deletes(&server).await,
        vec!["/develop/v1/universes/1/thumbnails/39".to_owned()]
    );
    let order = requests_to(&server, "/thumbnails/order").await;
    assert_eq!(order.len(), 1);
    assert_eq!(
        serde_json::from_slice::<Value>(&order[0].body).expect("json"),
        json!({"thumbnailIds": [41, 40]})
    );
}

#[tokio::test]
async fn cookie_thumbnail_sync_refuses_to_delete_when_no_wanted_id_is_listed() {
    let server = MockServer::start().await;
    mount_media(
        &server,
        json!([
            {"id": 500, "assetType": "Image", "imageId": 900},
            {"id": 501, "assetType": "Image", "imageId": 901}
        ]),
    )
    .await;
    mount_thumbnail_writes(&server).await;

    let error = client(&server, cookie_only())
        .set_experience_thumbnails(
            1,
            2,
            Creator::User(7),
            // Image asset ids (as an API-key upload returns them), not legacy thumbnail ids.
            &[AssetPreview::new(900, None), AssetPreview::new(901, None)],
        )
        .await
        .expect_err("id mismatch");
    match &error {
        ApiError::OperationFailed { message, .. } => {
            assert!(message.contains("900, 901"), "{message}");
            assert!(message.contains("500, 501"), "{message}");
            assert!(message.contains("nothing was deleted"), "{message}");
        }
        other => panic!("expected OperationFailed, got {other:?}"),
    }
    assert!(thumbnail_deletes(&server).await.is_empty());
    assert_eq!(sent(&server, "/thumbnails/order").await, 0);
}

#[tokio::test]
async fn key_refused_on_the_thumbnail_patch_falls_back_without_deleting_foreign_ids() {
    let server = MockServer::start().await;
    mount_key(&server, vec![scope("asset", &["read", "write"])]).await;
    // The first request is refused for a credential reason, so the cookie route may run...
    Mock::given(method("PATCH"))
        .and(path("/apis/assets/v1/assets/22"))
        .and(with_api_key)
        .respond_with(scope_not_authorized())
        .expect(1)
        .mount(&server)
        .await;
    // ...but the ids were uploaded with the key, so it must not "clean up" what is there.
    mount_media(
        &server,
        json!([{"id": 500, "imageId": 7500}, {"id": 501, "imageId": 7501}]),
    )
    .await;
    mount_thumbnail_writes(&server).await;

    let error = client(&server, both())
        .set_experience_thumbnails(1, 22, Creator::User(123), &[AssetPreview::new(900, None)])
        .await
        .expect_err("id mismatch");
    assert!(matches!(error, ApiError::OperationFailed { .. }), "{error}");
    assert!(thumbnail_deletes(&server).await.is_empty());
}

#[tokio::test]
async fn cookie_thumbnail_sync_with_an_empty_list_still_removes_everything() {
    let server = MockServer::start().await;
    mount_media(&server, json!([{"id": 500}, {"id": 501}])).await;
    Mock::given(method("DELETE"))
        .and(path_regex("^/develop/v1/universes/1/thumbnails/50[01]$"))
        .and(with_cookie)
        .respond_with(ResponseTemplate::new(200))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/develop/v1/universes/1/thumbnails/order"))
        .and(body_json(json!({"thumbnailIds": []})))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;

    client(&server, cookie_only())
        .set_experience_thumbnails(1, 2, Creator::User(7), &[])
        .await
        .expect("explicit removal of every thumbnail");
}
