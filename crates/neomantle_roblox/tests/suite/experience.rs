//! `experience`, `experienceActivation`, `experienceSettings`, `experienceLegacySettings`.

use neomantle_core::{kinds, AuthRequirement, DeleteOutcome, Provider, ProviderError};
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::*;

fn universe_path() -> String {
    format!("/apis/cloud/v2/universes/{UNIVERSE}")
}

fn public_universe_path() -> String {
    format!("/develop/v1/universes/{UNIVERSE}")
}

fn configuration_path(version: &str) -> String {
    format!("/develop/{version}/universes/{UNIVERSE}/configuration")
}

// ------------------------------------------------------------------------------- experience

#[tokio::test]
async fn experience_create_uses_the_cookie_and_returns_both_ids() {
    let h = Harness::new(Creds::Both).await;
    h.on_json(
        "POST",
        "/apis/universes/v1/universes/create",
        json!({ "universeId": UNIVERSE, "rootPlaceId": START_PLACE }),
    )
    .await;
    let spec = spec(kinds::EXPERIENCE, "singleton", json!({ "groupId": 5 }));

    let outputs = h
        .provider
        .create(&spec, &Default::default())
        .await
        .expect("create");

    assert_eq!(
        outputs,
        json!({ "universeId": UNIVERSE, "startPlaceId": START_PLACE })
    );
    assert_eq!(
        h.calls().await,
        vec!["POST /apis/universes/v1/universes/create"]
    );
    let request = h.request("POST", "/universes/create").await;
    assert!(with_cookie(&request));
    assert_eq!(query(&request, "groupId").as_deref(), Some("5"));
}

#[tokio::test]
async fn experience_create_for_a_personal_owner_sends_no_group() {
    let h = Harness::new(Creds::Cookie).await;
    h.on_json(
        "POST",
        "/apis/universes/v1/universes/create",
        json!({ "universeId": UNIVERSE, "rootPlaceId": START_PLACE }),
    )
    .await;
    let spec = spec(kinds::EXPERIENCE, "singleton", json!({}));
    h.provider
        .create(&spec, &Default::default())
        .await
        .expect("create");
    let request = h.request("POST", "/universes/create").await;
    assert_eq!(query(&request, "groupId"), None);
}

#[tokio::test]
async fn experience_create_without_a_cookie_explains_what_is_missing() {
    let h = Harness::new(Creds::Key).await;
    let spec = spec(kinds::EXPERIENCE, "singleton", json!({}));
    let message = missing_auth(h.provider.create(&spec, &Default::default()).await);
    assert!(message.contains("creating an experience"), "{message}");
    assert_asks_for_cookie(&message);
    assert!(h.calls().await.is_empty());
}

#[tokio::test]
async fn experience_update_calls_nothing() {
    let h = Harness::new(Creds::Both).await;
    let outputs = json!({ "universeId": UNIVERSE, "startPlaceId": START_PLACE });
    let prev = state(kinds::EXPERIENCE, "singleton", json!({}), outputs.clone());
    let spec = spec(kinds::EXPERIENCE, "singleton", json!({}));

    assert_eq!(
        h.provider
            .update(&spec, &prev, &Default::default())
            .await
            .expect("update"),
        outputs
    );
    assert!(h.calls().await.is_empty());
}

/// The experience as the state records it.
fn experience_state() -> neomantle_core::ResourceState {
    state(
        kinds::EXPERIENCE,
        "singleton",
        json!({}),
        json!({ "universeId": UNIVERSE, "startPlaceId": START_PLACE }),
    )
}

fn cookie_deactivate_path() -> String {
    format!("/develop/v1/universes/{UNIVERSE}/deactivate")
}

#[tokio::test]
async fn experience_delete_deactivates_the_experience() {
    // It has no dependencies: the universe id comes from its own outputs.
    let h = Harness::new(Creds::Key).await;
    h.on_json("POST", &activate_path("deactivate"), json!({}))
        .await;

    let outcome = h
        .provider
        .delete(&experience_state(), &Default::default())
        .await
        .expect("delete");

    assert_eq!(
        outcome,
        DeleteOutcome::Retired("deactivated; Roblox cannot delete experiences".to_owned())
    );
    assert_eq!(
        h.calls().await,
        vec![format!("POST {}", activate_path("deactivate"))]
    );
    assert!(with_api_key(&h.request("POST", "/deactivate").await));
}

#[tokio::test]
async fn experience_delete_deactivates_with_the_cookie_when_there_is_no_key() {
    let h = Harness::new(Creds::Cookie).await;
    h.on_json("POST", &cookie_deactivate_path(), json!({}))
        .await;

    let outcome = h
        .provider
        .delete(&experience_state(), &Default::default())
        .await
        .expect("delete");

    assert!(matches!(outcome, DeleteOutcome::Retired(_)), "{outcome:?}");
    assert!(with_cookie(
        &h.request("POST", &cookie_deactivate_path()).await
    ));
}

/// What a delete says when it could not deactivate the experience for lack of a credential.
fn assert_left_as_it_is(outcome: &DeleteOutcome) {
    let DeleteOutcome::Forgotten(reason) = outcome else {
        panic!("expected Forgotten, got {outcome:?}");
    };
    assert!(reason.contains("left as it is"), "{reason}");
    assert!(
        reason.contains("no available credential can deactivate"),
        "{reason}"
    );
    // It names what would have been able to.
    assert!(reason.contains("legacy-universe:manage"), "{reason}");
    assert!(reason.contains(".ROBLOSECURITY cookie"), "{reason}");
}

#[tokio::test]
async fn experience_delete_without_a_credential_leaves_the_experience_as_it_is() {
    // No credential at all.
    let h = Harness::new(Creds::None).await;
    let outcome = h
        .provider
        .delete(&experience_state(), &Default::default())
        .await
        .expect("a delete that cannot deactivate is not a failure");
    assert_left_as_it_is(&outcome);
    assert!(h.calls().await.is_empty());

    // A key that is known not to have the scope, and no cookie to fall back on.
    let server = MockServer::start().await;
    mount_key(&server, vec![scope("universe", &["read", "write"])]).await;
    let dir = tempfile::tempdir().expect("temp dir");
    let provider = RobloxProvider::new(
        client(&server, Creds::Key),
        ProviderOptions {
            project_dir: dir.path().to_path_buf(),
            owner_group_id: None,
            payment_source: PaymentSource::Personal,
            allow_purchases: false,
            env: Arc::new(|_| None),
        },
    );
    let h = Harness {
        server,
        dir,
        provider,
    };
    let outcome = h
        .provider
        .delete(&experience_state(), &Default::default())
        .await
        .expect("a delete that cannot deactivate is not a failure");
    assert_left_as_it_is(&outcome);
    // Nothing was attempted on Roblox.
    assert!(h.calls().await.is_empty());
}

#[tokio::test]
async fn experience_delete_reports_a_deactivation_that_roblox_refuses() {
    let h = Harness::new(Creds::Key).await;
    h.on(
        "POST",
        &activate_path("deactivate"),
        ResponseTemplate::new(400).set_body_json(json!({
            "errors": [{ "code": 0, "message": "The universe cannot be deactivated" }]
        })),
    )
    .await;

    let error = h
        .provider
        .delete(&experience_state(), &Default::default())
        .await
        .expect_err("any error other than a missing credential fails the delete");

    match error {
        ProviderError::Other(error) => {
            let message = format!("{error:#}");
            assert!(
                message.contains("experience_singleton: deactivating the experience failed"),
                "{message}"
            );
            assert!(
                message.contains("The universe cannot be deactivated"),
                "{message}"
            );
        }
        other => panic!("expected a plain error, got {other:?}"),
    }
}

#[tokio::test]
async fn experience_delete_without_a_recorded_universe_has_nothing_to_deactivate() {
    let h = Harness::new(Creds::Both).await;
    for outputs in [json!({}), json!({ "universeId": 0, "startPlaceId": 0 })] {
        let prev = state(kinds::EXPERIENCE, "singleton", json!({}), outputs);
        let outcome = h
            .provider
            .delete(&prev, &Default::default())
            .await
            .expect("delete");
        assert!(
            matches!(outcome, DeleteOutcome::Forgotten(_)),
            "{outcome:?}"
        );
    }
    assert!(h.calls().await.is_empty());
}

#[tokio::test]
async fn deleting_an_experience_needs_no_credential_up_front() {
    // Best effort: a deploy or destroy must never be refused because of it.
    let h = Harness::new(Creds::None).await;
    assert_eq!(
        h.provider.delete_auth_requirement(&experience_state()),
        AuthRequirement::None
    );
}

#[tokio::test]
async fn experience_discover_reads_open_cloud_when_a_key_is_available() {
    let h = Harness::new(Creds::Key).await;
    h.on_json(
        "GET",
        &universe_path(),
        json!({
            "path": format!("universes/{UNIVERSE}"),
            "group": "groups/5",
            "rootPlace": format!("universes/{UNIVERSE}/places/{START_PLACE}"),
        }),
    )
    .await;
    let spec = spec(kinds::EXPERIENCE, "singleton", json!({ "groupId": 5 }));

    let found = h
        .provider
        .discover(&spec, &Default::default(), &hints(false))
        .await
        .expect("discover")
        .expect("found");

    assert_eq!(found.inputs, spec.inputs);
    assert_eq!(
        found.outputs,
        json!({ "universeId": UNIVERSE, "startPlaceId": START_PLACE })
    );
    assert_eq!(h.calls().await, vec![format!("GET {}", universe_path())]);
    assert!(with_api_key(&h.request("GET", &universe_path()).await));
}

#[tokio::test]
async fn experience_discover_falls_back_to_the_public_endpoint_without_a_key() {
    let h = Harness::new(Creds::None).await;
    h.on_json(
        "GET",
        &public_universe_path(),
        json!({
            "id": UNIVERSE, "rootPlaceId": START_PLACE, "isActive": true,
            "privacyType": "Public", "creatorType": "User", "creatorTargetId": 9,
        }),
    )
    .await;
    let spec = spec(kinds::EXPERIENCE, "singleton", json!({}));

    let found = h
        .provider
        .discover(&spec, &Default::default(), &hints(false))
        .await
        .expect("discover")
        .expect("found");

    assert_eq!(found.inputs, json!({}));
    assert_eq!(
        found.outputs,
        json!({ "universeId": UNIVERSE, "startPlaceId": START_PLACE })
    );
    let request = h.request("GET", &public_universe_path()).await;
    assert!(without_credentials(&request));
}

#[tokio::test]
async fn experience_discover_refuses_an_owner_mismatch() {
    let h = Harness::new(Creds::Key).await;
    h.on_json(
        "GET",
        &universe_path(),
        json!({
            "path": format!("universes/{UNIVERSE}"),
            "group": "groups/77",
            "rootPlace": format!("universes/{UNIVERSE}/places/{START_PLACE}"),
        }),
    )
    .await;
    // Adopting it as a personal experience would make the next deploy replace it.
    let personal = spec(kinds::EXPERIENCE, "singleton", json!({}));
    let message = invalid_inputs(
        h.provider
            .discover(&personal, &Default::default(), &hints(false))
            .await,
    );
    assert!(message.contains("group 77"), "{message}");
    assert!(message.contains("owner: { group: 77 }"), "{message}");

    let other_group = spec(kinds::EXPERIENCE, "singleton", json!({ "groupId": 5 }));
    let message = invalid_inputs(
        h.provider
            .discover(&other_group, &Default::default(), &hints(false))
            .await,
    );
    assert!(message.contains("group 77"), "{message}");
}

#[tokio::test]
async fn experience_read_reports_the_owner_and_start_place() {
    let h = Harness::new(Creds::Key).await;
    h.on_json(
        "GET",
        &universe_path(),
        json!({
            "path": format!("universes/{UNIVERSE}"),
            "user": "users/9",
            "rootPlace": format!("universes/{UNIVERSE}/places/999"),
        }),
    )
    .await;
    let saved = state(
        kinds::EXPERIENCE,
        "singleton",
        json!({}),
        json!({ "universeId": UNIVERSE, "startPlaceId": START_PLACE }),
    );
    let read = h
        .provider
        .read(&saved, &Default::default())
        .await
        .expect("read")
        .expect("some");
    assert_eq!(read.inputs, json!({}));
    assert_eq!(
        read.outputs,
        json!({ "universeId": UNIVERSE, "startPlaceId": 999 })
    );

    // Regression: after `refresh` recorded a start place that was changed in Studio, every
    // pass, product, badge and place was planned as a replace (retired and created again).
    // The real start place is reported, and it is the same experience: nothing is replaced.
    for kind in kinds::ALL {
        assert!(
            !h.provider.replace_on_dependency_change(
                kind,
                kinds::EXPERIENCE,
                Some(&saved.outputs),
                Some(&read.outputs),
            ),
            "{kind}"
        );
    }
    // Another universe is another experience.
    assert!(h.provider.replace_on_dependency_change(
        kinds::GAME_PASS,
        kinds::EXPERIENCE,
        Some(&saved.outputs),
        Some(&json!({ "universeId": UNIVERSE + 1, "startPlaceId": 999 })),
    ));
}

// --------------------------------------------------------------------- experienceActivation

fn activation(inputs: Value) -> neomantle_core::ResourceSpec {
    spec(kinds::EXPERIENCE_ACTIVATION, "singleton", inputs)
}

fn activate_path(verb: &str) -> String {
    format!("/apis/legacy-develop/v1/universes/{UNIVERSE}/{verb}")
}

async fn mount_privacy(h: &Harness, is_active: bool, privacy: &str) {
    h.on_json(
        "GET",
        &public_universe_path(),
        json!({ "id": UNIVERSE, "isActive": is_active, "privacyType": privacy }),
    )
    .await;
}

#[tokio::test]
async fn activation_without_friends_only_only_activates() {
    let h = Harness::new(Creds::Key).await;
    h.on_json("POST", &activate_path("activate"), json!({}))
        .await;

    let outputs = h
        .provider
        .create(&activation(json!({ "isActive": true })), &deps())
        .await
        .expect("create");

    assert_eq!(outputs, json!({}));
    assert_eq!(
        h.calls().await,
        vec![format!("POST {}", activate_path("activate"))]
    );
    assert!(with_api_key(&h.request("POST", "/activate").await));
}

#[tokio::test]
async fn activation_falls_back_to_the_cookie_route() {
    let h = Harness::new(Creds::Cookie).await;
    let cookie_path = format!("/develop/v1/universes/{UNIVERSE}/activate");
    h.on_json("POST", &cookie_path, json!({})).await;
    h.provider
        .create(&activation(json!({ "isActive": true })), &deps())
        .await
        .expect("create");
    assert!(with_cookie(&h.request("POST", &cookie_path).await));
}

#[tokio::test]
async fn deactivation_ignores_friends_only() {
    let h = Harness::new(Creds::Key).await;
    h.on_json("POST", &activate_path("deactivate"), json!({}))
        .await;
    let prev = state(
        kinds::EXPERIENCE_ACTIVATION,
        "singleton",
        json!({ "isActive": true }),
        json!({}),
    );
    h.provider
        .update(&activation(json!({ "isActive": false })), &prev, &deps())
        .await
        .expect("update");
    assert_eq!(
        h.calls().await,
        vec![format!("POST {}", activate_path("deactivate"))]
    );
}

#[tokio::test]
async fn public_activation_that_already_matches_needs_no_cookie() {
    let h = Harness::new(Creds::Key).await;
    h.on_json("POST", &activate_path("activate"), json!({}))
        .await;
    mount_privacy(&h, true, "Public").await;

    h.provider
        .create(
            &activation(json!({ "isActive": true, "friendsOnly": false })),
            &deps(),
        )
        .await
        .expect("create");

    // Checked, activated, and nothing else: no legacy configuration call.
    assert_eq!(
        h.calls().await,
        vec![
            format!("GET {}", public_universe_path()),
            format!("POST {}", activate_path("activate")),
        ]
    );
    assert!(without_credentials(
        &h.request("GET", &public_universe_path()).await
    ));
}

/// Regression: friends-only -> public needs the cookie, which the plan cannot know to ask
/// for; it used to fail only after the experience had been activated. The privacy is read
/// first, and without a cookie nothing is changed.
#[tokio::test]
async fn opening_a_friends_only_experience_without_a_cookie_fails_before_changing_anything() {
    let h = Harness::new(Creds::Key).await;
    h.on_json("POST", &activate_path("activate"), json!({}))
        .await;
    mount_privacy(&h, true, "FriendsOnly").await;

    let message = missing_auth(
        h.provider
            .create(
                &activation(json!({ "isActive": true, "friendsOnly": false })),
                &deps(),
            )
            .await,
    );

    assert!(message.contains("public"), "{message}");
    assert!(message.contains("has no Open Cloud API"), "{message}");
    assert_asks_for_cookie(&message);
    // Only the public read: no activation, no configuration call.
    assert_eq!(
        h.calls().await,
        vec![format!("GET {}", public_universe_path())]
    );
}

/// Answers the first privacy read with `first` and every later one with `then`.
async fn mount_privacy_sequence(h: &Harness, first: (bool, &str), then: (bool, &str)) {
    let body = |(is_active, privacy): (bool, &str)| json!({ "id": UNIVERSE, "isActive": is_active, "privacyType": privacy });
    Mock::given(method("GET"))
        .and(path(public_universe_path()))
        .respond_with(ok(body(first)))
        .up_to_n_times(1)
        .mount(&h.server)
        .await;
    h.on_json("GET", &public_universe_path(), body(then)).await;
}

/// An inactive experience does not say whether it is friends-only, so that case can only be
/// settled after activating.
#[tokio::test]
async fn an_inactive_experience_is_activated_and_then_checked() {
    // It turns out to be public: no cookie needed.
    let h = Harness::new(Creds::Key).await;
    h.on_json("POST", &activate_path("activate"), json!({}))
        .await;
    mount_privacy_sequence(&h, (false, "Private"), (true, "Public")).await;
    h.provider
        .create(
            &activation(json!({ "isActive": true, "friendsOnly": false })),
            &deps(),
        )
        .await
        .expect("create");
    assert_eq!(
        h.calls().await,
        vec![
            format!("GET {}", public_universe_path()),
            format!("POST {}", activate_path("activate")),
            format!("GET {}", public_universe_path()),
        ]
    );

    // It turns out to be friends-only and there is no cookie: the error says where that
    // leaves the experience.
    let h = Harness::new(Creds::Key).await;
    h.on_json("POST", &activate_path("activate"), json!({}))
        .await;
    mount_privacy_sequence(&h, (false, "Private"), (true, "FriendsOnly")).await;
    let message = missing_auth(
        h.provider
            .create(
                &activation(json!({ "isActive": true, "friendsOnly": false })),
                &deps(),
            )
            .await,
    );
    assert_asks_for_cookie(&message);
    assert!(
        message.contains("active now and playable by friends only"),
        "{message}"
    );

    // With a cookie it is opened up.
    let h = Harness::new(Creds::Both).await;
    h.on_json("POST", &activate_path("activate"), json!({}))
        .await;
    h.on_json("PATCH", &configuration_path("v2"), json!({}))
        .await;
    mount_privacy_sequence(&h, (false, "Private"), (true, "FriendsOnly")).await;
    h.provider
        .create(
            &activation(json!({ "isActive": true, "friendsOnly": false })),
            &deps(),
        )
        .await
        .expect("create");
    assert_eq!(
        body_value(&h.request("PATCH", "/configuration").await),
        json!({ "isFriendsOnly": false })
    );
}

#[tokio::test]
async fn an_unreadable_privacy_is_tolerated_without_a_cookie_and_settled_with_one() {
    // Roblox answers with a privacy value this version does not know.
    let key_only = Harness::new(Creds::Key).await;
    key_only
        .on_json("POST", &activate_path("activate"), json!({}))
        .await;
    mount_privacy(&key_only, true, "SomethingNew").await;
    key_only
        .provider
        .create(
            &activation(json!({ "isActive": true, "friendsOnly": false })),
            &deps(),
        )
        .await
        .expect("an unknown privacy value must not fail a cookie-free deploy");
    assert_eq!(
        key_only.calls().await,
        vec![
            format!("GET {}", public_universe_path()),
            format!("POST {}", activate_path("activate")),
            format!("GET {}", public_universe_path()),
        ]
    );

    // With a cookie at hand the setting is simply written.
    let both = Harness::new(Creds::Both).await;
    both.on_json("POST", &activate_path("activate"), json!({}))
        .await;
    mount_privacy(&both, true, "SomethingNew").await;
    both.on_json("PATCH", &configuration_path("v2"), json!({}))
        .await;
    both.provider
        .create(
            &activation(json!({ "isActive": true, "friendsOnly": false })),
            &deps(),
        )
        .await
        .expect("create");
    assert_eq!(
        body_value(&both.request("PATCH", "/configuration").await),
        json!({ "isFriendsOnly": false })
    );
}

#[tokio::test]
async fn opening_a_friends_only_experience_patches_the_legacy_configuration() {
    let h = Harness::new(Creds::Both).await;
    h.on_json("POST", &activate_path("activate"), json!({}))
        .await;
    mount_privacy(&h, true, "FriendsOnly").await;
    h.on_json("PATCH", &configuration_path("v2"), json!({}))
        .await;

    h.provider
        .create(
            &activation(json!({ "isActive": true, "friendsOnly": false })),
            &deps(),
        )
        .await
        .expect("create");

    let patch = h.request("PATCH", "/configuration").await;
    assert!(with_cookie(&patch));
    assert_eq!(body_value(&patch), json!({ "isFriendsOnly": false }));
    // The cookie-only step comes first: if it fails, nothing was changed.
    assert_eq!(
        h.calls().await,
        vec![
            format!("GET {}", public_universe_path()),
            format!("PATCH {}", configuration_path("v2")),
            format!("POST {}", activate_path("activate")),
        ]
    );
}

#[tokio::test]
async fn friends_only_is_set_before_the_experience_goes_live() {
    let h = Harness::new(Creds::Both).await;
    h.on_json("POST", &activate_path("activate"), json!({}))
        .await;
    mount_privacy(&h, false, "Private").await;
    h.on_json("PATCH", &configuration_path("v2"), json!({}))
        .await;

    h.provider
        .create(
            &activation(json!({ "isActive": true, "friendsOnly": true })),
            &deps(),
        )
        .await
        .expect("create");

    assert_eq!(
        h.calls().await,
        vec![
            format!("GET {}", public_universe_path()),
            format!("PATCH {}", configuration_path("v2")),
            format!("POST {}", activate_path("activate")),
        ]
    );
    let patch = h.request("PATCH", "/configuration").await;
    assert!(with_cookie(&patch));
    assert_eq!(body_value(&patch), json!({ "isFriendsOnly": true }));
    assert!(with_api_key(&h.request("POST", "/activate").await));
}

#[tokio::test]
async fn friends_only_that_already_matches_needs_no_cookie() {
    let h = Harness::new(Creds::Key).await;
    h.on_json("POST", &activate_path("activate"), json!({}))
        .await;
    mount_privacy(&h, true, "FriendsOnly").await;

    h.provider
        .create(
            &activation(json!({ "isActive": true, "friendsOnly": true })),
            &deps(),
        )
        .await
        .expect("create");

    assert_eq!(
        h.calls().await,
        vec![
            format!("GET {}", public_universe_path()),
            format!("POST {}", activate_path("activate")),
        ]
    );
}

#[tokio::test]
async fn making_an_experience_friends_only_without_a_cookie_fails_before_activating() {
    let h = Harness::new(Creds::Key).await;
    mount_privacy(&h, true, "Public").await;

    let message = missing_auth(
        h.provider
            .create(
                &activation(json!({ "isActive": true, "friendsOnly": true })),
                &deps(),
            )
            .await,
    );

    assert!(message.contains("friends-only"), "{message}");
    assert!(message.contains("has no Open Cloud API"), "{message}");
    assert_asks_for_cookie(&message);
    assert_eq!(
        h.calls().await,
        vec![format!("GET {}", public_universe_path())]
    );
}

/// Regression: removing `playability` / `targetAccess` from the config used to deactivate
/// the experience. A dropped key is no longer managed; it is not reset. (Destroying an
/// environment still deactivates: see `experience_delete_deactivates_the_experience`.)
#[tokio::test]
async fn activation_delete_leaves_the_experience_as_it_is() {
    let h = Harness::new(Creds::Both).await;
    h.on_json("POST", &activate_path("deactivate"), json!({}))
        .await;
    for inputs in [
        json!({ "isActive": true, "friendsOnly": false }),
        json!({ "isActive": true, "friendsOnly": true }),
        json!({ "isActive": false }),
    ] {
        let prev = state(kinds::EXPERIENCE_ACTIVATION, "singleton", inputs, json!({}));
        let outcome = h.provider.delete(&prev, &deps()).await.expect("delete");
        assert!(
            matches!(outcome, DeleteOutcome::Forgotten(_)),
            "{outcome:?}"
        );
        assert_eq!(
            h.provider.delete_auth_requirement(&prev),
            AuthRequirement::None
        );
    }
    assert!(h.calls().await.is_empty());
}

#[tokio::test]
async fn activation_discover_and_read_project_onto_declared_keys() {
    let h = Harness::new(Creds::None).await;
    mount_privacy(&h, true, "Public").await;

    // Declared with friendsOnly: reported with it, equal to the config.
    let declared = activation(json!({ "isActive": true, "friendsOnly": false }));
    let found = h
        .provider
        .discover(&declared, &deps(), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs, declared.inputs);
    assert_eq!(found.outputs, json!({}));

    // Declared without it: privacy is not reported.
    let plain = activation(json!({ "isActive": true }));
    let found = h
        .provider
        .discover(&plain, &deps(), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs, json!({ "isActive": true }));

    // Refresh uses the keys of the saved inputs.
    let saved = state(
        kinds::EXPERIENCE_ACTIVATION,
        "singleton",
        json!({ "isActive": false, "friendsOnly": true }),
        json!({}),
    );
    let read = h
        .provider
        .read(&saved, &deps())
        .await
        .expect("read")
        .expect("some");
    assert_eq!(
        read.inputs,
        json!({ "isActive": true, "friendsOnly": false })
    );
}

#[tokio::test]
async fn activation_of_an_inactive_experience_reports_no_privacy() {
    let h = Harness::new(Creds::None).await;
    mount_privacy(&h, false, "Private").await;
    let declared = activation(json!({ "isActive": true, "friendsOnly": false }));
    let found = h
        .provider
        .discover(&declared, &deps(), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    // An inactive experience does not tell; the difference makes the next deploy apply it.
    assert_eq!(found.inputs, json!({ "isActive": false }));
}

#[tokio::test]
async fn activation_auth_requirement_depends_on_friends_only() {
    let h = Harness::new(Creds::None).await;
    let key_or_cookie = AuthRequirement::ApiKey {
        scopes: vec!["legacy-universe:manage".to_owned()],
        cookie_fallback: true,
    };
    for inputs in [
        json!({ "isActive": true }),
        json!({ "isActive": false }),
        json!({ "isActive": true, "friendsOnly": false }),
    ] {
        assert_eq!(
            h.provider.auth_requirement(&activation(inputs)),
            key_or_cookie
        );
    }
    match h.provider.auth_requirement(&activation(
        json!({ "isActive": true, "friendsOnly": true }),
    )) {
        AuthRequirement::Cookie { reason } => {
            assert!(reason.contains("friends-only"), "{reason}");
            assert!(reason.contains("no Open Cloud API"), "{reason}");
        }
        other => panic!("expected a cookie requirement, got {other:?}"),
    }
}

#[tokio::test]
async fn a_missing_experience_dependency_is_invalid_inputs() {
    let h = Harness::new(Creds::Key).await;
    let message = invalid_inputs(
        h.provider
            .create(
                &activation(json!({ "isActive": true })),
                &Default::default(),
            )
            .await,
    );
    assert!(
        message.contains("experienceActivation_singleton"),
        "{message}"
    );

    // A dependency whose outputs are damaged is reported the same way, not with a panic.
    let mut damaged = deps();
    if let Some(experience) = damaged.0.get_mut("experience_singleton") {
        experience.outputs = json!({ "universeId": "not a number" });
    }
    invalid_inputs(
        h.provider
            .create(&activation(json!({ "isActive": true })), &damaged)
            .await,
    );
    assert!(h.calls().await.is_empty());
}

// ----------------------------------------------------------------------- experienceSettings

fn settings(inputs: Value) -> neomantle_core::ResourceSpec {
    spec(kinds::EXPERIENCE_SETTINGS, "singleton", inputs)
}

#[tokio::test]
async fn settings_create_sends_one_patch_with_exactly_the_declared_fields() {
    let h = Harness::new(Creds::Key).await;
    h.on_json("PATCH", &universe_path(), json!({})).await;
    let spec = settings(json!({
        "desktopEnabled": true,
        "consoleEnabled": false,
        "privateServers": "disabled",
        "voiceChatEnabled": true,
        "socialLinks": { "discord": { "title": "Discord", "uri": "https://discord.gg/x" } },
    }));

    let outputs = h.provider.create(&spec, &deps()).await.expect("create");

    assert_eq!(outputs, json!({}));
    assert_eq!(h.calls().await, vec![format!("PATCH {}", universe_path())]);
    let request = h.request("PATCH", &universe_path()).await;
    assert!(with_api_key(&request));
    // Social links are a complete set: every type is in the mask, so the others are removed.
    assert_eq!(
        query(&request, "updateMask").as_deref(),
        Some(
            "desktopEnabled,consoleEnabled,voiceChatEnabled,privateServerPriceRobux,\
             facebookSocialLink,twitterSocialLink,youtubeSocialLink,twitchSocialLink,\
             discordSocialLink,robloxGroupSocialLink,guildedSocialLink"
        )
    );
    assert_eq!(
        body_value(&request),
        json!({
            "desktopEnabled": true,
            "consoleEnabled": false,
            "voiceChatEnabled": true,
            "privateServerPriceRobux": null,
            "discordSocialLink": { "title": "Discord", "uri": "https://discord.gg/x" },
        })
    );
}

#[tokio::test]
async fn settings_update_does_not_touch_fields_that_are_no_longer_declared() {
    let h = Harness::new(Creds::Key).await;
    h.on_json("PATCH", &universe_path(), json!({})).await;
    let prev = state(
        kinds::EXPERIENCE_SETTINGS,
        "singleton",
        json!({ "desktopEnabled": true, "voiceChatEnabled": true, "vrEnabled": true }),
        json!({}),
    );
    let spec = settings(json!({ "vrEnabled": false, "privateServers": { "price": 10 } }));

    h.provider
        .update(&spec, &prev, &deps())
        .await
        .expect("update");

    let request = h.request("PATCH", &universe_path()).await;
    assert_eq!(
        query(&request, "updateMask").as_deref(),
        Some("vrEnabled,privateServerPriceRobux")
    );
    assert_eq!(
        body_value(&request),
        json!({ "vrEnabled": false, "privateServerPriceRobux": 10 })
    );
}

/// Regression: editing one social link used to send `privateServerPriceRobux` again, and
/// Roblox documents that writing the price cancels private-server subscriptions. An update
/// sends what changed and nothing else.
#[tokio::test]
async fn settings_update_sends_only_what_changed() {
    let h = Harness::new(Creds::Key).await;
    h.on_json("PATCH", &universe_path(), json!({})).await;
    let before = json!({
        "desktopEnabled": true,
        "voiceChatEnabled": false,
        "privateServers": { "price": 100 },
        "socialLinks": { "discord": { "title": "Discord", "uri": "https://discord.gg/old" } },
    });
    let prev = applied_against(
        state(
            kinds::EXPERIENCE_SETTINGS,
            "singleton",
            before.clone(),
            json!({}),
        ),
        &deps(),
    );

    // Nothing differs (the update was caused by something else): no call at all.
    h.provider
        .update(&settings(before.clone()), &prev, &deps())
        .await
        .expect("update");
    assert!(h.calls().await.is_empty());

    // One social link is edited: the complete link set goes out, and only that.
    let mut links = before.clone();
    links["socialLinks"]["discord"]["uri"] = json!("https://discord.gg/new");
    h.provider
        .update(&settings(links), &prev, &deps())
        .await
        .expect("update");
    // Voice chat is switched on and a device is newly declared: just those two.
    let mut voice = before;
    voice["voiceChatEnabled"] = json!(true);
    voice["vrEnabled"] = json!(false);
    h.provider
        .update(&settings(voice), &prev, &deps())
        .await
        .expect("update");

    let requests = h.requests().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(
        query(&requests[0], "updateMask").as_deref(),
        Some(
            "facebookSocialLink,twitterSocialLink,youtubeSocialLink,twitchSocialLink,\
             discordSocialLink,robloxGroupSocialLink,guildedSocialLink"
        )
    );
    assert_eq!(
        body_value(&requests[0]),
        json!({ "discordSocialLink": { "title": "Discord", "uri": "https://discord.gg/new" } })
    );
    assert_eq!(
        query(&requests[1], "updateMask").as_deref(),
        Some("vrEnabled,voiceChatEnabled")
    );
    assert_eq!(
        body_value(&requests[1]),
        json!({ "vrEnabled": false, "voiceChatEnabled": true })
    );
}

/// A start place changed in Studio reaches the settings as a changed dependency. It is the
/// same experience, so that alone sends nothing.
#[tokio::test]
async fn settings_are_not_sent_again_when_only_the_start_place_changed() {
    let h = Harness::new(Creds::Both).await;
    let settings_inputs = json!({ "privateServers": { "price": 100 } });
    let legacy_inputs = json!({ "avatarType": "r15", "genre": "naval" });
    let mut moved = deps();
    if let Some(experience) = moved.0.get_mut("experience_singleton") {
        experience.outputs = json!({ "universeId": UNIVERSE, "startPlaceId": 999 });
    }

    let prev = applied_against(
        state(
            kinds::EXPERIENCE_SETTINGS,
            "singleton",
            settings_inputs.clone(),
            json!({}),
        ),
        &deps(),
    );
    h.provider
        .update(&settings(settings_inputs), &prev, &moved)
        .await
        .expect("update");
    let prev = applied_against(
        state(
            kinds::EXPERIENCE_LEGACY_SETTINGS,
            "singleton",
            legacy_inputs.clone(),
            json!({}),
        ),
        &deps(),
    );
    h.provider
        .update(&legacy(legacy_inputs), &prev, &moved)
        .await
        .expect("update");

    assert!(h.calls().await.is_empty());
}

#[tokio::test]
async fn settings_need_an_api_key() {
    let h = Harness::new(Creds::Cookie).await;
    let message = missing_auth(
        h.provider
            .create(&settings(json!({ "desktopEnabled": true })), &deps())
            .await,
    );
    assert!(message.contains("universe:write"), "{message}");
    assert_eq!(
        h.provider
            .auth_requirement(&settings(json!({ "desktopEnabled": true }))),
        AuthRequirement::ApiKey {
            scopes: vec!["universe:write".to_owned()],
            cookie_fallback: false,
        }
    );
}

#[tokio::test]
async fn settings_discover_reports_only_declared_keys() {
    let h = Harness::new(Creds::Key).await;
    h.on_json(
        "GET",
        &universe_path(),
        json!({
            "path": format!("universes/{UNIVERSE}"),
            "desktopEnabled": true, "mobileEnabled": true, "tabletEnabled": true,
            "consoleEnabled": true, "voiceChatEnabled": true,
            "privateServerPriceRobux": 0,
            "discordSocialLink": { "title": "Discord", "uri": "https://discord.gg/x" },
            "twitterSocialLink": { "title": "X", "uri": "https://x.com/y" },
        }),
    )
    .await;

    // Matches Roblox: adopted with inputs equal to the config. `vrEnabled` is left out of the
    // response by Open Cloud because it is false.
    let matching = settings(json!({
        "desktopEnabled": true,
        "vrEnabled": false,
        "privateServers": { "price": 0 },
    }));
    let found = h
        .provider
        .discover(&matching, &deps(), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs, matching.inputs);

    // Social links are the complete remote set, so an extra remote link shows as a difference.
    let links = settings(json!({
        "socialLinks": { "discord": { "title": "Discord", "uri": "https://discord.gg/x" } },
    }));
    let found = h
        .provider
        .discover(&links, &deps(), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(
        found.inputs,
        json!({ "socialLinks": {
            "twitter": { "title": "X", "uri": "https://x.com/y" },
            "discord": { "title": "Discord", "uri": "https://discord.gg/x" },
        }})
    );

    // Private servers that are switched off read back as "disabled".
    let saved = state(
        kinds::EXPERIENCE_SETTINGS,
        "singleton",
        json!({ "privateServers": "disabled", "mobileEnabled": false }),
        json!({}),
    );
    let read = h
        .provider
        .read(&saved, &deps())
        .await
        .expect("read")
        .expect("some");
    assert_eq!(
        read.inputs,
        json!({ "privateServers": { "price": 0 }, "mobileEnabled": true })
    );
}

#[tokio::test]
async fn settings_delete_is_forgotten() {
    let h = Harness::new(Creds::Key).await;
    for kind in [
        kinds::EXPERIENCE_SETTINGS,
        kinds::EXPERIENCE_LEGACY_SETTINGS,
        kinds::PLACE_SETTINGS,
        kinds::PLACE_LEGACY_SETTINGS,
    ] {
        let prev = state(kind, "singleton", json!({}), json!({}));
        assert!(matches!(
            h.provider.delete(&prev, &deps()).await.expect("delete"),
            DeleteOutcome::Forgotten(_)
        ));
    }
    assert!(h.calls().await.is_empty());
}

// ----------------------------------------------------------------- experienceLegacySettings

fn legacy(inputs: Value) -> neomantle_core::ResourceSpec {
    spec(kinds::EXPERIENCE_LEGACY_SETTINGS, "singleton", inputs)
}

#[tokio::test]
async fn legacy_settings_send_only_declared_fields_with_roblox_names() {
    let h = Harness::new(Creds::Both).await;
    h.on_json("PATCH", &configuration_path("v2"), json!({}))
        .await;
    let spec = legacy(json!({
        "genre": "naval",
        "paidAccess": { "price": 25 },
        "studioAccessToApisAllowed": true,
        "allowThirdPartySales": true,
        "avatarType": "r15",
        "avatarAnimationType": "playerChoice",
        "avatarCollisionType": "innerBox",
    }));

    let outputs = h.provider.create(&spec, &deps()).await.expect("create");

    assert_eq!(outputs, json!({}));
    // No read is needed when no scales or overrides are declared.
    assert_eq!(
        h.calls().await,
        vec![format!("PATCH {}", configuration_path("v2"))]
    );
    let request = h.request("PATCH", "/configuration").await;
    assert!(with_cookie(&request));
    assert_eq!(
        body_value(&request),
        json!({
            "genre": "Pirate",
            "isForSale": true,
            "price": 25,
            "studioAccessToApisAllowed": true,
            "permissions": { "IsThirdPartyPurchaseAllowed": true },
            "universeAvatarType": "MorphToR15",
            "universeAnimationType": "PlayerChoice",
            "universeCollisionType": "InnerBox",
        })
    );
}

#[tokio::test]
async fn legacy_settings_update_sends_the_new_declared_fields_only() {
    let h = Harness::new(Creds::Cookie).await;
    h.on_json("PATCH", &configuration_path("v2"), json!({}))
        .await;
    let prev = state(
        kinds::EXPERIENCE_LEGACY_SETTINGS,
        "singleton",
        json!({ "genre": "naval", "paidAccess": { "price": 25 } }),
        json!({}),
    );
    // `genre` is no longer declared: it is not reset, just not sent.
    let spec = legacy(json!({ "paidAccess": "disabled", "allowThirdPartyTeleports": false }));
    h.provider
        .update(&spec, &prev, &deps())
        .await
        .expect("update");
    assert_eq!(
        body_value(&h.request("PATCH", "/configuration").await),
        json!({
            "isForSale": false,
            "permissions": { "IsThirdPartyTeleportAllowed": false },
        })
    );
}

/// Regression: editing the genre used to send the avatar type again, which can shut servers
/// down. An update sends what changed and nothing else.
#[tokio::test]
async fn legacy_settings_update_sends_only_what_changed() {
    let h = Harness::new(Creds::Cookie).await;
    h.on_json("PATCH", &configuration_path("v2"), json!({}))
        .await;
    let before = json!({
        "genre": "naval",
        "avatarType": "r15",
        "paidAccess": { "price": 25 },
        "allowThirdPartySales": true,
        "allowThirdPartyTeleports": false,
        "avatarScaleConstraints": { "height": { "min": 0.9 } },
    });
    let prev = state(
        kinds::EXPERIENCE_LEGACY_SETTINGS,
        "singleton",
        before.clone(),
        json!({}),
    );

    // Nothing differs: no call, not even the read that scales would need.
    h.provider
        .update(&legacy(before.clone()), &prev, &deps())
        .await
        .expect("update");
    assert!(h.calls().await.is_empty());

    // Only the genre.
    let mut genre = before.clone();
    genre["genre"] = json!("all");
    h.provider
        .update(&legacy(genre), &prev, &deps())
        .await
        .expect("update");
    // Only one of the two permissions, and the paid access price.
    let mut sales = before;
    sales["allowThirdPartySales"] = json!(false);
    sales["paidAccess"] = json!({ "price": 30 });
    h.provider
        .update(&legacy(sales), &prev, &deps())
        .await
        .expect("update");

    let requests = h.requests().await;
    assert_eq!(
        requests.iter().map(call).collect::<Vec<_>>(),
        vec![format!("PATCH {}", configuration_path("v2")); 2]
    );
    assert_eq!(body_value(&requests[0]), json!({ "genre": "All" }));
    assert_eq!(
        body_value(&requests[1]),
        json!({
            "isForSale": true,
            "price": 30,
            "permissions": { "IsThirdPartyPurchaseAllowed": false },
        })
    );
}

#[tokio::test]
async fn legacy_avatar_scales_and_overrides_keep_undeclared_members() {
    let h = Harness::new(Creds::Cookie).await;
    h.on_json(
        "GET",
        &configuration_path("v1"),
        json!({
            "id": UNIVERSE,
            "universeAvatarMinScales": { "height": "0.9", "width": "0.7", "head": "0.95",
                                         "bodyType": "0", "proportion": "0" },
            "universeAvatarMaxScales": { "height": "1.05", "width": "1", "head": "1",
                                         "bodyType": "1", "proportion": "1" },
            "universeAvatarAssetOverrides": [
                { "assetTypeID": 11, "isPlayerChoice": false, "assetID": 700 },
                { "assetTypeID": 18, "isPlayerChoice": true },
            ],
        }),
    )
    .await;
    h.on_json("PATCH", &configuration_path("v2"), json!({}))
        .await;
    let spec = legacy(json!({
        "avatarScaleConstraints": { "height": { "min": 0.95 }, "proportions": { "min": 0.5 } },
        "avatarAssetOverrides": { "face": 500 },
    }));

    h.provider.create(&spec, &deps()).await.expect("create");

    assert_eq!(
        h.calls().await,
        vec![
            format!("GET {}", configuration_path("v1")),
            format!("PATCH {}", configuration_path("v2")),
        ]
    );
    let body = body_value(&h.request("PATCH", "/configuration").await);
    // Only minimums are declared: the maximums are not sent at all.
    assert_eq!(
        body["universeAvatarMinScales"],
        json!({ "height": "0.95", "width": "0.7", "head": "0.95",
                "proportion": "0.5", "bodyType": "0" })
    );
    assert_eq!(body.get("universeAvatarMaxScales"), None);
    let overrides = body["universeAvatarAssetOverrides"]
        .as_array()
        .expect("override list");
    assert_eq!(overrides.len(), 10);
    assert!(overrides.contains(&json!(
        { "assetTypeID": 18, "isPlayerChoice": false, "assetID": 500 }
    )));
    // The shirt override that was already there is kept.
    assert!(overrides.contains(&json!(
        { "assetTypeID": 11, "isPlayerChoice": false, "assetID": 700 }
    )));
    assert!(overrides.contains(&json!({ "assetTypeID": 12, "isPlayerChoice": true })));
}

#[tokio::test]
async fn legacy_settings_without_a_cookie_fail_with_missing_auth() {
    let h = Harness::new(Creds::Key).await;
    let spec = legacy(json!({ "genre": "all" }));
    let message = missing_auth(h.provider.create(&spec, &deps()).await);
    assert_asks_for_cookie(&message);
    assert!(h.calls().await.is_empty());
    assert!(matches!(
        h.provider.auth_requirement(&spec),
        AuthRequirement::Cookie { .. }
    ));
}

#[tokio::test]
async fn legacy_settings_discover_projects_deeply() {
    let h = Harness::new(Creds::Cookie).await;
    h.on_json(
        "GET",
        &configuration_path("v1"),
        json!({
            "id": UNIVERSE,
            "genre": "Pirate",
            "isForSale": false,
            "studioAccessToApisAllowed": true,
            "permissions": { "IsThirdPartyPurchaseAllowed": true,
                             "IsThirdPartyTeleportAllowed": false },
            "universeAvatarType": "MorphToR15",
            "universeAnimationType": "PlayerChoice",
            "universeCollisionType": "OuterBox",
            "universeAvatarMinScales": { "height": "0.9", "width": "0.7" },
            "universeAvatarMaxScales": { "height": "1.05", "width": "1" },
            "universeAvatarAssetOverrides": [
                { "assetTypeID": 18, "isPlayerChoice": false, "assetID": 500 },
                { "assetTypeID": 11, "isPlayerChoice": false, "assetID": 700 },
            ],
        }),
    )
    .await;
    let declared = legacy(json!({
        "genre": "naval",
        "paidAccess": "disabled",
        "allowThirdPartySales": true,
        "avatarType": "r15",
        "avatarScaleConstraints": { "height": { "min": 0.9 } },
        "avatarAssetOverrides": { "face": 500 },
    }));

    let found = h
        .provider
        .discover(&declared, &deps(), &hints(false))
        .await
        .expect("discover")
        .expect("found");

    // Roblox matches, so the adopted inputs equal the config: no undeclared setting, scale
    // bound or override slot leaks in.
    assert_eq!(found.inputs, declared.inputs);
    assert!(with_cookie(&h.request("GET", "/configuration").await));

    // Differences in declared keys are reported.
    let saved = state(
        kinds::EXPERIENCE_LEGACY_SETTINGS,
        "singleton",
        json!({ "genre": "all", "paidAccess": { "price": 25 }, "avatarCollisionType": "innerBox" }),
        json!({}),
    );
    let read = h
        .provider
        .read(&saved, &deps())
        .await
        .expect("read")
        .expect("some");
    assert_eq!(
        read.inputs,
        json!({ "genre": "naval", "paidAccess": "disabled", "avatarCollisionType": "outerBox" })
    );
}

#[tokio::test]
async fn legacy_settings_discover_without_a_cookie_finds_nothing() {
    let h = Harness::new(Creds::Key).await;
    let declared = legacy(json!({ "genre": "naval" }));
    let found = h
        .provider
        .discover(&declared, &deps(), &hints(false))
        .await
        .expect("discover must not fail the import");
    assert_eq!(found, None);
    assert!(h.calls().await.is_empty());
}

#[tokio::test]
async fn unknown_kinds_are_unsupported() {
    let h = Harness::new(Creds::Both).await;
    let unknown = spec("hologram", "singleton", json!({}));
    assert!(matches!(
        h.provider.create(&unknown, &deps()).await,
        Err(ProviderError::Unsupported(_))
    ));
    let prev = state("hologram", "singleton", json!({}), json!({}));
    assert!(matches!(
        h.provider.update(&unknown, &prev, &deps()).await,
        Err(ProviderError::Unsupported(_))
    ));
    assert!(matches!(
        h.provider.delete(&prev, &deps()).await,
        Err(ProviderError::Unsupported(_))
    ));
    assert!(matches!(
        h.provider.discover(&unknown, &deps(), &hints(false)).await,
        Err(ProviderError::Unsupported(_))
    ));
    assert_eq!(h.provider.auth_requirement(&unknown), AuthRequirement::None);
}
