//! `check_auth`, `auth_requirement`, `delete_auth_requirement`, `requires_replace`,
//! `replace_on_dependency_change`.

use neomantle_core::{kinds, AuthRequirement, DeleteOutcome, Provider, ProviderError};
use neomantle_roblox::{check_auth, AuthCheck, AuthVia};
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::MockServer;

use crate::*;

fn api_key_requirement(scopes: &[&str], cookie_fallback: bool) -> AuthRequirement {
    AuthRequirement::ApiKey {
        scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
        cookie_fallback,
    }
}

fn missing(check: AuthCheck) -> (Vec<String>, String) {
    match check {
        AuthCheck::Missing {
            missing_scopes,
            message,
        } => (missing_scopes, message),
        other => panic!("expected Missing, got {other:?}"),
    }
}

// ------------------------------------------------------------------------------- check_auth

#[tokio::test]
async fn no_requirement_needs_nothing() {
    let server = MockServer::start().await;
    let client = client(&server, Creds::None);
    assert_eq!(
        check_auth(&client, &AuthRequirement::None, None, None).await,
        AuthCheck::Ok(AuthVia::None)
    );
    assert!(server
        .received_requests()
        .await
        .unwrap_or_default()
        .is_empty());
}

#[tokio::test]
async fn a_key_with_every_scope_for_the_experience_is_enough() {
    let server = MockServer::start().await;
    mount_key(
        &server,
        vec![json!({ "name": "universe", "operations": ["read", "write"],
                     "universeIds": ["111"] })],
    )
    .await;
    // The cookie is there too, but the key is preferred.
    let client = client(&server, Creds::Both);
    let requirement = api_key_requirement(&["universe:read", "universe:write"], false);

    assert_eq!(
        check_auth(&client, &requirement, Some(UNIVERSE), None).await,
        AuthCheck::Ok(AuthVia::ApiKey)
    );
    // Unknown experience (nothing in state yet): any entry granting the scope will do.
    assert_eq!(
        check_auth(&client, &requirement, None, None).await,
        AuthCheck::Ok(AuthVia::ApiKey)
    );
}

#[tokio::test]
async fn a_key_restricted_to_another_experience_is_missing_the_scope() {
    let server = MockServer::start().await;
    mount_key(
        &server,
        vec![
            json!({ "name": "universe", "operations": ["read"] }),
            json!({ "name": "universe", "operations": ["write"], "universeIds": ["999"] }),
        ],
    )
    .await;
    let client = client(&server, Creds::Key);
    let requirement = api_key_requirement(&["universe:read", "universe:write"], false);

    let (scopes, message) = missing(check_auth(&client, &requirement, Some(UNIVERSE), None).await);

    assert_eq!(scopes, vec!["universe:write".to_owned()]);
    assert!(
        message.contains("\"Publish Key\" lacks universe:write"),
        "{message}"
    );
    assert!(message.contains("experience 111"), "{message}");
    assert!(
        message.contains("add scope universe:write to the API key"),
        "{message}"
    );
}

#[tokio::test]
async fn asset_scopes_are_checked_against_the_owner() {
    let server = MockServer::start().await;
    mount_key(
        &server,
        vec![
            // Assets of group 5 only; the universe list must not matter for asset scopes.
            json!({ "name": "asset", "operations": ["read", "write"], "groupIds": ["5"] }),
        ],
    )
    .await;
    let client = client(&server, Creds::Key);
    let requirement = api_key_requirement(&["asset:read", "asset:write"], false);

    assert_eq!(
        check_auth(&client, &requirement, Some(UNIVERSE), Some(5)).await,
        AuthCheck::Ok(AuthVia::ApiKey)
    );
    // Another group.
    let (scopes, message) =
        missing(check_auth(&client, &requirement, Some(UNIVERSE), Some(6)).await);
    assert_eq!(
        scopes,
        vec!["asset:read".to_owned(), "asset:write".to_owned()]
    );
    assert!(message.contains("group 6"), "{message}");
    // A personal owner: the user the key acts as.
    let (_, message) = missing(check_auth(&client, &requirement, Some(UNIVERSE), None).await);
    assert!(message.contains(&format!("user {KEY_USER}")), "{message}");
}

#[tokio::test]
async fn asset_scopes_for_the_key_user() {
    let server = MockServer::start().await;
    mount_key(
        &server,
        vec![json!({ "name": "asset", "operations": ["read", "write"],
                     "userIds": [KEY_USER.to_string()] })],
    )
    .await;
    let client = client(&server, Creds::Key);
    let requirement = api_key_requirement(&["asset:read", "asset:write"], true);
    assert_eq!(
        check_auth(&client, &requirement, None, None).await,
        AuthCheck::Ok(AuthVia::ApiKey)
    );
}

#[tokio::test]
async fn unknown_scopes_count_as_usable() {
    // Introspection fails (the mock server answers 404), so the scopes are unknown and the
    // key is attempted.
    let server = MockServer::start().await;
    let client = client(&server, Creds::Key);
    let requirement = api_key_requirement(&["universe:write"], false);
    assert_eq!(
        check_auth(&client, &requirement, Some(UNIVERSE), None).await,
        AuthCheck::Ok(AuthVia::ApiKey)
    );
}

#[tokio::test]
async fn the_cookie_stands_in_when_the_requirement_allows_it() {
    let server = MockServer::start().await;
    mount_key(&server, vec![scope("universe", &["read"])]).await;
    let requirement = api_key_requirement(&["legacy-universe:manage"], true);

    // Key without the scope, cookie present.
    assert_eq!(
        check_auth(
            &client(&server, Creds::Both),
            &requirement,
            Some(UNIVERSE),
            None
        )
        .await,
        AuthCheck::Ok(AuthVia::Cookie)
    );
    // No key at all, cookie present.
    assert_eq!(
        check_auth(
            &client(&server, Creds::Cookie),
            &requirement,
            Some(UNIVERSE),
            None
        )
        .await,
        AuthCheck::Ok(AuthVia::Cookie)
    );
    // Key without the scope, no cookie.
    let (scopes, message) = missing(
        check_auth(
            &client(&server, Creds::Key),
            &requirement,
            Some(UNIVERSE),
            None,
        )
        .await,
    );
    assert_eq!(scopes, vec!["legacy-universe:manage".to_owned()]);
    assert!(message.contains("legacy-universe:manage"), "{message}");
    assert!(message.contains(".ROBLOSECURITY cookie"), "{message}");
    assert!(
        message.contains("ROBLOSECURITY environment variable"),
        "{message}"
    );
}

#[tokio::test]
async fn a_cookie_does_not_help_without_a_cookie_route() {
    let server = MockServer::start().await;
    let requirement = api_key_requirement(&["universe-places:write"], false);
    let (scopes, message) = missing(
        check_auth(
            &client(&server, Creds::Cookie),
            &requirement,
            Some(UNIVERSE),
            None,
        )
        .await,
    );
    assert_eq!(scopes, vec!["universe-places:write".to_owned()]);
    assert!(message.contains("no API key is configured"), "{message}");
    assert!(message.contains("a cookie cannot be used"), "{message}");
}

#[tokio::test]
async fn no_credentials_at_all() {
    let server = MockServer::start().await;
    let requirement = api_key_requirement(&["game-pass:write", "game-pass:read"], true);
    let (scopes, message) =
        missing(check_auth(&client(&server, Creds::None), &requirement, None, None).await);
    assert_eq!(
        scopes,
        vec!["game-pass:write".to_owned(), "game-pass:read".to_owned()]
    );
    assert!(
        message.contains("scopes game-pass:write and game-pass:read"),
        "{message}"
    );
    assert!(message.contains("no API key is configured"), "{message}");
}

#[tokio::test]
async fn a_disabled_key_grants_nothing() {
    let server = MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/apis/api-keys/v1/introspect"))
        .respond_with(ok(json!({
            "name": "Old Key", "enabled": false, "expired": false,
            "scopes": [{ "name": "universe", "operations": ["write"] }],
        })))
        .mount(&server)
        .await;
    let requirement = api_key_requirement(&["universe:write"], false);
    let (scopes, message) = missing(
        check_auth(
            &client(&server, Creds::Key),
            &requirement,
            Some(UNIVERSE),
            None,
        )
        .await,
    );
    assert_eq!(scopes, vec!["universe:write".to_owned()]);
    assert!(message.contains("\"Old Key\" is disabled"), "{message}");
}

#[tokio::test]
async fn cookie_requirements() {
    let server = MockServer::start().await;
    let requirement = AuthRequirement::Cookie {
        reason: "creating a place has no Open Cloud API".to_owned(),
    };

    assert_eq!(
        check_auth(
            &client(&server, Creds::Cookie),
            &requirement,
            Some(UNIVERSE),
            None
        )
        .await,
        AuthCheck::Ok(AuthVia::Cookie)
    );
    // An API key, however capable, cannot satisfy it.
    mount_full_key(&server).await;
    let (scopes, message) = missing(
        check_auth(
            &client(&server, Creds::Key),
            &requirement,
            Some(UNIVERSE),
            None,
        )
        .await,
    );
    assert!(scopes.is_empty());
    assert!(
        message.contains("creating a place has no Open Cloud API"),
        "{message}"
    );
    assert!(message.contains(".ROBLOSECURITY cookie"), "{message}");
    assert!(message.contains("log in to Roblox Studio"), "{message}");
}

// ------------------------------------------------------------------------- auth_requirement

#[tokio::test]
async fn auth_requirements_follow_the_coverage_map_without_touching_the_network() {
    let h = Harness::new(Creds::Both).await;
    let requirement =
        |kind: &str, inputs: Value| h.provider.auth_requirement(&spec(kind, "x", inputs));
    let key_only = |scopes: &[&str]| api_key_requirement(scopes, false);
    let key_or_cookie = |scopes: &[&str]| api_key_requirement(scopes, true);

    // Cookie only.
    for (kind, inputs) in [
        (kinds::EXPERIENCE, json!({})),
        (kinds::EXPERIENCE_LEGACY_SETTINGS, json!({ "genre": "all" })),
        (kinds::PLACE, json!({ "isStart": false })),
        (
            kinds::PLACE_LEGACY_SETTINGS,
            json!({ "allowCopying": true }),
        ),
        (kinds::ASSET_ALIAS, json!({ "name": "Images/logo" })),
    ] {
        match requirement(kind, inputs) {
            AuthRequirement::Cookie { reason } => {
                assert!(reason.contains("no Open Cloud API"), "{kind}: {reason}");
            }
            other => panic!("{kind}: expected a cookie requirement, got {other:?}"),
        }
    }

    // API key only.
    assert_eq!(
        requirement(kinds::EXPERIENCE_SETTINGS, json!({})),
        key_only(&["universe:write"])
    );
    assert_eq!(
        requirement(kinds::PLACE_FILE, json!({})),
        key_only(&["universe-places:write"])
    );
    assert_eq!(
        requirement(kinds::PLACE_SETTINGS, json!({})),
        key_only(&["universe.place:write"])
    );
    assert_eq!(
        requirement(kinds::ASSET, json!({})),
        key_only(&["asset:read", "asset:write"])
    );
    assert_eq!(
        requirement(kinds::CONFIG, json!({})),
        key_only(&["universe:read", "universe:write"])
    );
    assert_eq!(
        requirement(kinds::SECRET, json!({})),
        key_only(&["universe.secret:read", "universe.secret:write"])
    );

    // API key, or the cookie.
    assert_eq!(
        requirement(kinds::EXPERIENCE_ACTIVATION, json!({ "isActive": true })),
        key_or_cookie(&["legacy-universe:manage"])
    );
    for kind in [kinds::EXPERIENCE_ICON, kinds::EXPERIENCE_THUMBNAILS] {
        assert_eq!(
            requirement(kind, json!({})),
            key_or_cookie(&["asset:read", "asset:write"])
        );
    }
    assert_eq!(
        requirement(
            kinds::DEVELOPER_PRODUCT,
            json!({ "name": "n", "description": "", "price": 1,
                    "iconFilePath": "i.png", "iconFileHash": "aa" })
        ),
        key_or_cookie(&["developer-product:write", "developer-product:read"])
    );
    assert_eq!(
        requirement(
            kinds::BADGE,
            json!({ "name": "n", "description": "", "enabled": true })
        ),
        key_or_cookie(&[
            "legacy-universe.badge:manage-and-spend-robux",
            "legacy-universe.badge:write"
        ])
    );
    assert_eq!(
        requirement(kinds::NOTIFICATION, json!({ "name": "n", "content": "c" })),
        key_or_cookie(&["universe.notification-string:write"])
    );

    // The start place needs nothing.
    assert_eq!(
        requirement(kinds::PLACE, json!({ "isStart": true })),
        AuthRequirement::None
    );

    // Not even key introspection was called.
    assert!(h
        .server
        .received_requests()
        .await
        .unwrap_or_default()
        .is_empty());
}

// ------------------------------------------------------------------ delete_auth_requirement

#[tokio::test]
async fn delete_requirements_say_what_each_delete_really_needs() {
    // No credential at all: every delete below is attempted for real, and none can reach Roblox.
    let h = Harness::new(Creds::None).await;
    let key_only = |scopes: &[&str]| api_key_requirement(scopes, false);
    let key_or_cookie = |scopes: &[&str]| api_key_requirement(scopes, true);
    let cookie = |operation: &str| AuthRequirement::Cookie {
        reason: format!("{operation} has no Open Cloud API"),
    };
    let nothing = AuthRequirement::None;
    let experience = json!({ "universeId": UNIVERSE, "startPlaceId": START_PLACE });

    // (kind, label, inputs, outputs, what deleting it needs)
    let cases = vec![
        // Best effort: deactivated when possible, never required.
        (
            kinds::EXPERIENCE,
            "singleton",
            json!({}),
            experience,
            nothing.clone(),
        ),
        // Dropping `playability` from the config stops managing it; nothing is deactivated.
        (
            kinds::EXPERIENCE_ACTIVATION,
            "singleton",
            json!({ "isActive": true }),
            json!({}),
            nothing.clone(),
        ),
        (
            kinds::EXPERIENCE_ACTIVATION,
            "friends",
            json!({ "isActive": true, "friendsOnly": true }),
            json!({}),
            nothing.clone(),
        ),
        (
            kinds::EXPERIENCE_SETTINGS,
            "singleton",
            json!({ "desktopEnabled": true }),
            json!({}),
            nothing.clone(),
        ),
        // Cookie-only to change, nothing to forget.
        (
            kinds::EXPERIENCE_LEGACY_SETTINGS,
            "singleton",
            json!({ "genre": "all" }),
            json!({}),
            nothing.clone(),
        ),
        (
            kinds::EXPERIENCE_ICON,
            "singleton",
            json!({ "filePath": "icon.png", "fileHash": "aa" }),
            json!({ "assetId": 5 }),
            nothing.clone(),
        ),
        (
            kinds::EXPERIENCE_THUMBNAILS,
            "singleton",
            json!({ "thumbnails": [] }),
            json!({ "assetIds": {} }),
            // Dropping `thumbnails` from the config leaves the thumbnails where they are.
            nothing.clone(),
        ),
        (
            kinds::PLACE,
            "start",
            json!({ "isStart": true }),
            json!({ "placeId": START_PLACE }),
            nothing.clone(),
        ),
        (
            kinds::PLACE,
            "lobby",
            json!({ "isStart": false }),
            json!({ "placeId": 333 }),
            cookie("removing a place from the experience"),
        ),
        (
            kinds::PLACE_FILE,
            "start",
            json!({ "filePath": "game.rbxl", "fileHash": "aa", "versionType": "published" }),
            json!({ "version": 7 }),
            nothing.clone(),
        ),
        (
            kinds::PLACE_SETTINGS,
            "start",
            json!({ "name": "My Game" }),
            json!({}),
            nothing.clone(),
        ),
        (
            kinds::PLACE_LEGACY_SETTINGS,
            "start",
            json!({ "allowCopying": false }),
            json!({}),
            nothing.clone(),
        ),
        // Retiring writes; unlike an update with an icon, it reads nothing back.
        (
            kinds::GAME_PASS,
            "vip",
            json!({ "name": "VIP", "description": "", "price": 499,
                    "iconFilePath": "vip.png", "iconFileHash": "aa" }),
            json!({ "gamePassId": 3, "iconAssetId": 4 }),
            key_or_cookie(&["game-pass:write"]),
        ),
        (
            kinds::DEVELOPER_PRODUCT,
            "gems",
            json!({ "name": "Gems", "description": "", "price": 99,
                    "iconFilePath": "gems.png", "iconFileHash": "aa" }),
            json!({ "productId": 5, "iconAssetId": 6 }),
            key_or_cookie(&["developer-product:write"]),
        ),
        // Disabling a badge is an update: it does not need the scope that spends Robux.
        (
            kinds::BADGE,
            "welcome",
            json!({ "name": "Welcome", "description": "", "enabled": true }),
            json!({ "badgeId": 7 }),
            key_or_cookie(&["legacy-universe.badge:write"]),
        ),
        (
            kinds::ASSET,
            "marketing/logo.png",
            json!({ "filePath": "marketing/logo.png", "fileHash": "aa",
                    "assetType": "image", "name": "logo" }),
            json!({ "assetId": 8 }),
            nothing.clone(),
        ),
        (
            kinds::ASSET_ALIAS,
            "marketing/logo.png",
            json!({ "name": "Images/logo" }),
            json!({ "name": "Images/logo" }),
            cookie("managing asset aliases"),
        ),
        (
            kinds::NOTIFICATION,
            "invite",
            json!({ "name": "Invite", "content": "hi" }),
            json!({ "id": "5ce5b0c8-0000-4000-8000-000000000001" }),
            key_or_cookie(&["universe.notification-string:write"]),
        ),
        (
            kinds::CONFIG,
            "singleton",
            json!({ "repository": "InExperienceConfig", "mode": "managed",
                    "strategy": "immediate", "entries": {} }),
            json!({ "configVersion": 12 }),
            nothing.clone(),
        ),
        // Deleting a secret writes; creating one also reads.
        (
            kinds::SECRET,
            "TOKEN",
            json!({ "name": "TOKEN", "env": "TOKEN", "valueHash": null }),
            json!({}),
            key_only(&["universe.secret:write"]),
        ),
    ];

    // Every kind is covered.
    for kind in kinds::ALL {
        assert!(
            cases.iter().any(|(covered, ..)| covered == kind),
            "no delete case for {kind}"
        );
    }

    for (kind, label, inputs, outputs, expected) in cases {
        let prev = state(kind, label, inputs, outputs);
        let requirement = h.provider.delete_auth_requirement(&prev);
        assert_eq!(requirement, expected, "{}", prev.id);

        // The requirement is what the delete does: with no credential, a delete that needs
        // nothing only forgets, and one that needs something fails for lack of it.
        let outcome = h.provider.delete(&prev, &deps_with_asset(8)).await;
        match (&requirement, &outcome) {
            (AuthRequirement::None, Ok(DeleteOutcome::Forgotten(_))) => {}
            (AuthRequirement::None, other) => {
                panic!("{}: needs nothing, yet the delete gave {other:?}", prev.id)
            }
            (_, Err(ProviderError::MissingAuth(_))) => {}
            (_, other) => panic!(
                "{}: needs {requirement:?}, yet without credentials the delete gave {other:?}",
                prev.id
            ),
        }
    }

    // Neither the requirements nor the deletes reached the network, key introspection included.
    assert!(h
        .server
        .received_requests()
        .await
        .unwrap_or_default()
        .is_empty());
}

#[tokio::test]
async fn deleting_an_unknown_kind_needs_nothing_and_a_broken_place_counts_as_removable() {
    let h = Harness::new(Creds::None).await;
    let unknown = state("hologram", "x", json!({}), json!({}));
    assert_eq!(
        h.provider.delete_auth_requirement(&unknown),
        AuthRequirement::None
    );
    // Inputs that do not say whether this is the start place: assume the delete removes it.
    let place = state(kinds::PLACE, "odd", json!({}), json!({ "placeId": 333 }));
    assert!(matches!(
        h.provider.delete_auth_requirement(&place),
        AuthRequirement::Cookie { .. }
    ));
}

// ---------------------------------------------------------------------------- replace rules

#[tokio::test]
async fn replace_rules() {
    let h = Harness::new(Creds::None).await;
    let provider = &h.provider;

    // A different owner is a different experience.
    assert!(provider.requires_replace(kinds::EXPERIENCE, &json!({}), &json!({ "groupId": 5 })));
    assert!(provider.requires_replace(
        kinds::EXPERIENCE,
        &json!({ "groupId": 5 }),
        &json!({ "groupId": 6 })
    ));
    assert!(!provider.requires_replace(
        kinds::EXPERIENCE,
        &json!({ "groupId": 5 }),
        &json!({ "groupId": 5 })
    ));

    // Asset content is immutable except for models (more cases in the asset tests).
    let asset = |asset_type: &str, hash: &str| json!({ "filePath": "a", "fileHash": hash, "assetType": asset_type, "name": "a" });
    assert!(provider.requires_replace(kinds::ASSET, &asset("audio", "1"), &asset("audio", "2")));
    assert!(!provider.requires_replace(kinds::ASSET, &asset("model", "1"), &asset("model", "2")));
    assert!(provider.requires_replace(kinds::ASSET, &asset("model", "1"), &asset("video", "1")));

    // Everything else updates in place, whatever changed.
    for kind in kinds::ALL {
        if *kind == kinds::EXPERIENCE || *kind == kinds::ASSET {
            continue;
        }
        assert!(
            !provider.requires_replace(kind, &json!({ "name": "a" }), &json!({ "name": "b" })),
            "{kind}"
        );
    }

    // Only a different universe replaces what is inside an experience.
    let universe = |universe_id: u64, start_place_id: u64| json!({ "universeId": universe_id, "startPlaceId": start_place_id });
    for kind in kinds::ALL {
        let replace = |dependency_kind: &str, prev: Option<&Value>, next: Option<&Value>| {
            provider.replace_on_dependency_change(kind, dependency_kind, prev, next)
        };
        // A different universe id: replace.
        assert!(
            replace(
                kinds::EXPERIENCE,
                Some(&universe(1, 10)),
                Some(&universe(2, 10))
            ),
            "{kind}"
        );
        // The experience is about to be created or replaced: replace.
        assert!(
            replace(kinds::EXPERIENCE, Some(&universe(1, 10)), None),
            "{kind}"
        );
        // Same universe, another start place (changed in Studio, seen by `refresh`): no replace.
        assert!(
            !replace(
                kinds::EXPERIENCE,
                Some(&universe(1, 10)),
                Some(&universe(1, 11))
            ),
            "{kind}"
        );
        // Nothing recorded about what the resource was applied against: no replace.
        assert!(
            !replace(kinds::EXPERIENCE, None, Some(&universe(2, 10))),
            "{kind}"
        );
        assert!(!replace(kinds::EXPERIENCE, None, None), "{kind}");
        // Outputs that carry no readable universe id are not evidence of a new experience.
        assert!(
            !replace(kinds::EXPERIENCE, Some(&json!({})), Some(&universe(2, 10))),
            "{kind}"
        );
        // Any other dependency is followed by an in-place update, whatever changed.
        for dependency_kind in [kinds::PLACE, kinds::ASSET] {
            assert!(
                !replace(
                    dependency_kind,
                    Some(&json!({ "placeId": 1, "assetId": 1, "universeId": 1 })),
                    Some(&json!({ "placeId": 2, "assetId": 2, "universeId": 2 }))
                ),
                "{kind}"
            );
            assert!(
                !replace(dependency_kind, Some(&json!({ "placeId": 1 })), None),
                "{kind}"
            );
        }
    }
}
