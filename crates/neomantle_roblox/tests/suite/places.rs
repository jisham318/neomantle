//! `place`, `placeFile`, `placeSettings`, `placeLegacySettings`.

use neomantle_core::{kinds, AuthRequirement, DeleteOutcome, Provider, ProviderError};
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::*;

const LOBBY: u64 = 333;

fn create_place_path() -> String {
    format!("/apis/universes/v1/user/universes/{UNIVERSE}/places")
}

fn list_places_path() -> String {
    format!("/develop/v1/universes/{UNIVERSE}/places")
}

fn place(label: &str) -> neomantle_core::ResourceSpec {
    spec(kinds::PLACE, label, json!({ "isStart": label == "start" }))
}

async fn mount_places(h: &Harness, places: Value) {
    h.on_json(
        "GET",
        &list_places_path(),
        json!({ "previousPageCursor": null, "nextPageCursor": null, "data": places }),
    )
    .await;
}

// ------------------------------------------------------------------------------------ place

#[tokio::test]
async fn the_start_place_comes_from_the_experience_without_any_call() {
    let h = Harness::new(Creds::None).await;
    let outputs = h
        .provider
        .create(&place("start"), &deps())
        .await
        .expect("create");
    assert_eq!(outputs, json!({ "placeId": START_PLACE }));

    let prev = state(
        kinds::PLACE,
        "start",
        json!({ "isStart": true }),
        json!({ "placeId": 1 }),
    );
    let updated = h
        .provider
        .update(&place("start"), &prev, &deps())
        .await
        .expect("update");
    assert_eq!(updated, json!({ "placeId": START_PLACE }));

    assert!(matches!(
        h.provider.delete(&prev, &deps()).await.expect("delete"),
        DeleteOutcome::Forgotten(_)
    ));
    let found = h
        .provider
        .discover(&place("start"), &deps(), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs, json!({ "isStart": true }));
    assert_eq!(found.outputs, json!({ "placeId": START_PLACE }));

    assert!(h.calls().await.is_empty());
    assert_eq!(
        h.provider.auth_requirement(&place("start")),
        AuthRequirement::None
    );
}

#[tokio::test]
async fn another_place_is_created_with_the_cookie() {
    let h = Harness::new(Creds::Both).await;
    h.on_json("POST", &create_place_path(), json!({ "placeId": LOBBY }))
        .await;

    let outputs = h
        .provider
        .create(&place("lobby"), &deps())
        .await
        .expect("create");

    assert_eq!(outputs, json!({ "placeId": LOBBY }));
    assert_eq!(
        h.calls().await,
        vec![format!("POST {}", create_place_path())]
    );
    assert!(with_cookie(&h.request("POST", "/places").await));
    assert!(matches!(
        h.provider.auth_requirement(&place("lobby")),
        AuthRequirement::Cookie { .. }
    ));
}

#[tokio::test]
async fn creating_a_place_without_a_cookie_fails_with_missing_auth() {
    let h = Harness::new(Creds::Key).await;
    let message = missing_auth(h.provider.create(&place("lobby"), &deps()).await);
    assert!(message.contains("creating a place"), "{message}");
    assert_asks_for_cookie(&message);
    assert!(h.calls().await.is_empty());
}

#[tokio::test]
async fn updating_another_place_keeps_its_id_and_calls_nothing() {
    let h = Harness::new(Creds::Both).await;
    let prev = state(
        kinds::PLACE,
        "lobby",
        json!({ "isStart": false }),
        json!({ "placeId": LOBBY }),
    );
    let outputs = h
        .provider
        .update(&place("lobby"), &prev, &deps())
        .await
        .expect("update");
    assert_eq!(outputs, json!({ "placeId": LOBBY }));
    assert!(h.calls().await.is_empty());
}

#[tokio::test]
async fn deleting_another_place_removes_it_from_the_experience() {
    let h = Harness::new(Creds::Cookie).await;
    let remove = format!("/apis/universes/v1/universes/{UNIVERSE}/places/{LOBBY}/remove-place");
    h.on_json("POST", &remove, json!({})).await;
    let prev = state(
        kinds::PLACE,
        "lobby",
        json!({ "isStart": false }),
        json!({ "placeId": LOBBY }),
    );

    let outcome = h.provider.delete(&prev, &deps()).await.expect("delete");

    assert_eq!(outcome, DeleteOutcome::Deleted);
    assert_eq!(h.calls().await, vec![format!("POST {remove}")]);
    assert!(with_cookie(&h.request("POST", "/remove-place").await));
}

#[tokio::test]
async fn the_start_place_is_never_removed_even_under_another_label() {
    let h = Harness::new(Creds::Cookie).await;
    let prev = state(
        kinds::PLACE,
        "lobby",
        json!({ "isStart": false }),
        json!({ "placeId": START_PLACE }),
    );
    assert!(matches!(
        h.provider.delete(&prev, &deps()).await.expect("delete"),
        DeleteOutcome::Forgotten(_)
    ));
    assert!(h.calls().await.is_empty());
}

#[tokio::test]
async fn place_discover_with_a_hint_checks_the_place_belongs_to_the_experience() {
    let h = Harness::new(Creds::None).await;
    mount_places(
        &h,
        json!([
            { "id": START_PLACE, "universeId": UNIVERSE, "name": "Game" },
            { "id": LOBBY, "universeId": UNIVERSE, "name": "Lobby" },
        ]),
    )
    .await;
    let mut with_hint = hints(false);
    with_hint.place_ids.insert("lobby".to_owned(), LOBBY);

    let found = h
        .provider
        .discover(&place("lobby"), &deps(), &with_hint)
        .await
        .expect("discover")
        .expect("found");

    assert_eq!(found.inputs, json!({ "isStart": false }));
    assert_eq!(found.outputs, json!({ "placeId": LOBBY }));
    let request = h.request("GET", &list_places_path()).await;
    assert!(without_credentials(&request));

    // A place of some other experience is refused.
    let mut wrong = hints(false);
    wrong.place_ids.insert("lobby".to_owned(), 987);
    let message = invalid_inputs(h.provider.discover(&place("lobby"), &deps(), &wrong).await);
    assert!(message.contains("987"), "{message}");
    assert!(message.contains("does not belong"), "{message}");

    // So is the start place under a second label.
    let mut start = hints(false);
    start.place_ids.insert("lobby".to_owned(), START_PLACE);
    let message = invalid_inputs(h.provider.discover(&place("lobby"), &deps(), &start).await);
    assert!(message.contains("start place"), "{message}");
}

#[tokio::test]
async fn place_discover_without_a_hint_lists_unclaimed_places() {
    let h = Harness::new(Creds::None).await;
    mount_places(
        &h,
        json!([
            { "id": START_PLACE, "universeId": UNIVERSE, "name": "Game" },
            { "id": LOBBY, "universeId": UNIVERSE, "name": "Lobby" },
            { "id": 444, "universeId": UNIVERSE, "name": "Arena" },
        ]),
    )
    .await;

    let message = invalid_inputs(
        h.provider
            .discover(&place("lobby"), &deps(), &hints(false))
            .await,
    );
    assert!(message.contains("333 (\"Lobby\")"), "{message}");
    assert!(message.contains("444 (\"Arena\")"), "{message}");
    assert!(!message.contains(&START_PLACE.to_string()), "{message}");
    assert!(message.contains("--place lobby=<id>"), "{message}");

    // A place another label claims is not "unclaimed".
    let mut others = hints(false);
    others.place_ids.insert("arena".to_owned(), 444);
    let message = invalid_inputs(h.provider.discover(&place("lobby"), &deps(), &others).await);
    assert!(message.contains("333"), "{message}");
    assert!(!message.contains("444"), "{message}");

    // When every other place is claimed, this label simply does not exist yet.
    others.place_ids.insert("hub".to_owned(), LOBBY);
    assert_eq!(
        h.provider
            .discover(&place("lobby"), &deps(), &others)
            .await
            .expect("discover"),
        None
    );
}

#[tokio::test]
async fn place_discover_without_a_hint_and_without_other_places_finds_nothing() {
    let h = Harness::new(Creds::None).await;
    mount_places(
        &h,
        json!([{ "id": START_PLACE, "universeId": UNIVERSE, "name": "Game" }]),
    )
    .await;
    assert_eq!(
        h.provider
            .discover(&place("lobby"), &deps(), &hints(false))
            .await
            .expect("discover"),
        None
    );
}

// -------------------------------------------------------------------------------- placeFile

fn versions_path(place_id: u64) -> String {
    format!("/apis/universes/v1/{UNIVERSE}/places/{place_id}/versions")
}

#[tokio::test]
async fn place_file_is_published_with_the_api_key() {
    let h = Harness::new(Creds::Key).await;
    let hash = h.file("build/game.rbxl", b"binary place file");
    h.on_json(
        "POST",
        &versions_path(START_PLACE),
        json!({ "versionNumber": 7 }),
    )
    .await;
    let spec = spec(
        kinds::PLACE_FILE,
        "start",
        json!({ "filePath": "build/game.rbxl", "fileHash": hash, "versionType": "published" }),
    );

    let outputs = h
        .provider
        .create(&spec, &deps_with_place("start", START_PLACE))
        .await
        .expect("create");

    assert_eq!(outputs, json!({ "version": 7 }));
    assert_eq!(
        h.calls().await,
        vec![format!("POST {}", versions_path(START_PLACE))]
    );
    let request = h.request("POST", "/versions").await;
    assert!(with_api_key(&request));
    assert_eq!(query(&request, "versionType").as_deref(), Some("Published"));
    assert_eq!(request.body, b"binary place file");
    assert_eq!(
        request
            .headers
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/octet-stream")
    );
    assert_eq!(
        h.provider.auth_requirement(&spec),
        AuthRequirement::ApiKey {
            scopes: vec!["universe-places:write".to_owned()],
            cookie_fallback: false,
        }
    );
}

#[tokio::test]
async fn place_file_update_can_save_without_publishing() {
    let h = Harness::new(Creds::Key).await;
    let hash = h.file("lobby.rbxlx", b"<roblox/>");
    h.on_json(
        "POST",
        &versions_path(LOBBY),
        json!({ "versionNumber": 12 }),
    )
    .await;
    let spec = spec(
        kinds::PLACE_FILE,
        "lobby",
        json!({ "filePath": "lobby.rbxlx", "fileHash": hash, "versionType": "saved" }),
    );
    let prev = state(
        kinds::PLACE_FILE,
        "lobby",
        json!({ "filePath": "lobby.rbxlx", "fileHash": "old", "versionType": "saved" }),
        json!({ "version": 11 }),
    );

    let outputs = h
        .provider
        .update(&spec, &prev, &deps_with_place("lobby", LOBBY))
        .await
        .expect("update");

    assert_eq!(outputs, json!({ "version": 12 }));
    let request = h.request("POST", "/versions").await;
    assert_eq!(query(&request, "versionType").as_deref(), Some("Saved"));
    assert_eq!(
        request
            .headers
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/xml")
    );
}

#[tokio::test]
async fn place_file_errors_name_the_resource() {
    let h = Harness::new(Creds::Key).await;
    let spec = spec(
        kinds::PLACE_FILE,
        "start",
        json!({ "filePath": "missing.rbxl", "fileHash": "x", "versionType": "published" }),
    );
    let place_deps = deps_with_place("start", START_PLACE);

    // A file that is not there.
    match h.provider.create(&spec, &place_deps).await {
        Err(ProviderError::Other(error)) => {
            let text = error.to_string();
            assert!(text.contains("placeFile_start"), "{text}");
            assert!(text.contains("missing.rbxl"), "{text}");
        }
        other => panic!("expected an error, got {other:?}"),
    }

    // A place dependency that is not there.
    let message = invalid_inputs(h.provider.create(&spec, &deps()).await);
    assert!(message.contains("placeFile_start"), "{message}");

    // A Roblox error.
    h.file("missing.rbxl", b"now it exists");
    h.on(
        "POST",
        &versions_path(START_PLACE),
        ResponseTemplate::new(409).set_body_json(json!({ "message": "Place is open" })),
    )
    .await;
    match h.provider.create(&spec, &place_deps).await {
        Err(ProviderError::Other(error)) => {
            let text = error.to_string();
            assert!(text.contains("placeFile_start"), "{text}");
            assert!(text.contains("publishing the place file"), "{text}");
            assert!(text.contains("Place is open"), "{text}");
        }
        other => panic!("expected an error, got {other:?}"),
    }
}

#[tokio::test]
async fn place_file_is_not_discovered_and_delete_is_forgotten() {
    let h = Harness::new(Creds::Key).await;
    let spec = spec(
        kinds::PLACE_FILE,
        "start",
        json!({ "filePath": "game.rbxl", "fileHash": "x", "versionType": "published" }),
    );
    let place_deps = deps_with_place("start", START_PLACE);
    assert_eq!(
        h.provider
            .discover(&spec, &place_deps, &hints(true))
            .await
            .expect("discover"),
        None
    );
    let prev = state(
        kinds::PLACE_FILE,
        "start",
        spec.inputs.clone(),
        json!({ "version": 7 }),
    );
    assert!(matches!(
        h.provider.delete(&prev, &place_deps).await.expect("delete"),
        DeleteOutcome::Forgotten(_)
    ));
    assert_eq!(
        h.provider.read(&prev, &place_deps).await.expect("read"),
        None
    );
    assert!(h.calls().await.is_empty());
}

// ---------------------------------------------------------------------------- placeSettings

fn place_path(place_id: u64) -> String {
    format!("/apis/cloud/v2/universes/{UNIVERSE}/places/{place_id}")
}

#[tokio::test]
async fn place_settings_patch_exactly_the_declared_fields() {
    let h = Harness::new(Creds::Key).await;
    h.on_json("PATCH", &place_path(START_PLACE), json!({}))
        .await;
    let spec = spec(
        kinds::PLACE_SETTINGS,
        "start",
        json!({ "name": "My Game", "maxPlayerCount": 20 }),
    );

    let outputs = h
        .provider
        .create(&spec, &deps_with_place("start", START_PLACE))
        .await
        .expect("create");

    assert_eq!(outputs, json!({}));
    assert_eq!(
        h.calls().await,
        vec![format!("PATCH {}", place_path(START_PLACE))]
    );
    let request = h.request("PATCH", &place_path(START_PLACE)).await;
    assert!(with_api_key(&request));
    assert_eq!(
        query(&request, "updateMask").as_deref(),
        Some("displayName,serverSize")
    );
    assert_eq!(
        body_value(&request),
        json!({ "displayName": "My Game", "serverSize": 20 })
    );
    assert_eq!(
        h.provider.auth_requirement(&spec),
        AuthRequirement::ApiKey {
            scopes: vec!["universe.place:write".to_owned()],
            cookie_fallback: false,
        }
    );
}

#[tokio::test]
async fn place_settings_update_sends_the_new_declared_fields_only() {
    let h = Harness::new(Creds::Key).await;
    h.on_json("PATCH", &place_path(LOBBY), json!({})).await;
    let prev = state(
        kinds::PLACE_SETTINGS,
        "lobby",
        json!({ "name": "Lobby", "maxPlayerCount": 20 }),
        json!({}),
    );
    let spec = spec(
        kinds::PLACE_SETTINGS,
        "lobby",
        json!({ "description": "Meet here" }),
    );
    h.provider
        .update(&spec, &prev, &deps_with_place("lobby", LOBBY))
        .await
        .expect("update");
    let request = h.request("PATCH", &place_path(LOBBY)).await;
    assert_eq!(
        query(&request, "updateMask").as_deref(),
        Some("description")
    );
    assert_eq!(body_value(&request), json!({ "description": "Meet here" }));
}

/// Regression: an update used to send every declared field again.
#[tokio::test]
async fn place_settings_update_sends_only_what_changed() {
    let h = Harness::new(Creds::Key).await;
    h.on_json("PATCH", &place_path(LOBBY), json!({})).await;
    let deps = deps_with_place("lobby", LOBBY);
    let before = json!({ "name": "Lobby", "description": "Meet here", "maxPlayerCount": 20 });
    let prev = applied_against(
        state(kinds::PLACE_SETTINGS, "lobby", before.clone(), json!({})),
        &deps,
    );

    // Nothing differs (the update was caused by something else): no call at all.
    let same = spec(kinds::PLACE_SETTINGS, "lobby", before.clone());
    h.provider
        .update(&same, &prev, &deps)
        .await
        .expect("update");
    assert!(h.calls().await.is_empty());

    let mut after = before;
    after["maxPlayerCount"] = json!(30);
    h.provider
        .update(&spec(kinds::PLACE_SETTINGS, "lobby", after), &prev, &deps)
        .await
        .expect("update");
    let request = h.request("PATCH", &place_path(LOBBY)).await;
    assert_eq!(query(&request, "updateMask").as_deref(), Some("serverSize"));
    assert_eq!(body_value(&request), json!({ "serverSize": 30 }));
}

/// The start place of an experience can change; its settings then belong on the new place, in
/// full, although the inputs did not change.
#[tokio::test]
async fn place_settings_are_written_in_full_to_a_place_that_was_swapped() {
    const NEW_START: u64 = 999;
    let h = Harness::new(Creds::Both).await;
    h.on_json("PATCH", &place_path(NEW_START), json!({})).await;
    h.on_json("PATCH", &legacy_place_path(NEW_START), json!({}))
        .await;
    let old = deps_with_place("start", START_PLACE);
    let new = deps_with_place("start", NEW_START);

    let inputs = json!({ "name": "My Game", "maxPlayerCount": 20 });
    let prev = applied_against(
        state(kinds::PLACE_SETTINGS, "start", inputs.clone(), json!({})),
        &old,
    );
    h.provider
        .update(&spec(kinds::PLACE_SETTINGS, "start", inputs), &prev, &new)
        .await
        .expect("update");
    assert_eq!(
        body_value(&h.request("PATCH", &place_path(NEW_START)).await),
        json!({ "displayName": "My Game", "serverSize": 20 })
    );

    let inputs = json!({ "allowCopying": false, "socialSlotType": "Automatic" });
    let prev = applied_against(
        state(
            kinds::PLACE_LEGACY_SETTINGS,
            "start",
            inputs.clone(),
            json!({}),
        ),
        &old,
    );
    h.provider
        .update(
            &spec(kinds::PLACE_LEGACY_SETTINGS, "start", inputs),
            &prev,
            &new,
        )
        .await
        .expect("update");
    assert_eq!(
        body_value(&h.request("PATCH", &legacy_place_path(NEW_START)).await),
        json!({ "allowCopying": false, "socialSlotType": "Automatic" })
    );
}

#[tokio::test]
async fn place_settings_discover_and_read_are_projected() {
    let h = Harness::new(Creds::Key).await;
    h.on_json(
        "GET",
        &place_path(START_PLACE),
        json!({
            "path": format!("universes/{UNIVERSE}/places/{START_PLACE}"),
            "displayName": "My Game", "description": "Fun", "serverSize": 20, "root": true,
        }),
    )
    .await;
    let place_deps = deps_with_place("start", START_PLACE);
    let declared = spec(
        kinds::PLACE_SETTINGS,
        "start",
        json!({ "name": "My Game", "maxPlayerCount": 20 }),
    );

    let found = h
        .provider
        .discover(&declared, &place_deps, &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs, declared.inputs);
    assert!(with_api_key(&h.requests().await[0]));

    let saved = state(
        kinds::PLACE_SETTINGS,
        "start",
        json!({ "description": "Old" }),
        json!({}),
    );
    let read = h
        .provider
        .read(&saved, &place_deps)
        .await
        .expect("read")
        .expect("some");
    assert_eq!(read.inputs, json!({ "description": "Fun" }));
}

// ---------------------------------------------------------------------- placeLegacySettings

fn legacy_place_path(place_id: u64) -> String {
    format!("/develop/v2/places/{place_id}")
}

#[tokio::test]
async fn legacy_place_settings_send_only_declared_fields_with_the_cookie() {
    let h = Harness::new(Creds::Both).await;
    h.on_json("PATCH", &legacy_place_path(LOBBY), json!({}))
        .await;
    let spec = spec(
        kinds::PLACE_LEGACY_SETTINGS,
        "lobby",
        json!({ "socialSlotType": "Custom", "customSocialSlotsCount": 3 }),
    );

    let outputs = h
        .provider
        .create(&spec, &deps_with_place("lobby", LOBBY))
        .await
        .expect("create");

    assert_eq!(outputs, json!({}));
    assert_eq!(
        h.calls().await,
        vec![format!("PATCH {}", legacy_place_path(LOBBY))]
    );
    let request = h.request("PATCH", &legacy_place_path(LOBBY)).await;
    assert!(with_cookie(&request));
    assert_eq!(
        body_value(&request),
        json!({ "socialSlotType": "Custom", "customSocialSlotsCount": 3 })
    );

    // Update: only what the new inputs declare.
    let prev = state(
        kinds::PLACE_LEGACY_SETTINGS,
        "lobby",
        spec.inputs.clone(),
        json!({}),
    );
    let next = crate::spec(
        kinds::PLACE_LEGACY_SETTINGS,
        "lobby",
        json!({ "allowCopying": false }),
    );
    h.provider
        .update(&next, &prev, &deps_with_place("lobby", LOBBY))
        .await
        .expect("update");
    let requests = h.requests().await;
    assert_eq!(body_value(&requests[1]), json!({ "allowCopying": false }));
}

/// Regression: an update used to send every declared field again.
#[tokio::test]
async fn legacy_place_settings_update_sends_only_what_changed() {
    let h = Harness::new(Creds::Cookie).await;
    h.on_json("PATCH", &legacy_place_path(LOBBY), json!({}))
        .await;
    let deps = deps_with_place("lobby", LOBBY);
    let before = json!({
        "allowCopying": false, "socialSlotType": "Custom", "customSocialSlotsCount": 3,
    });
    let prev = state(
        kinds::PLACE_LEGACY_SETTINGS,
        "lobby",
        before.clone(),
        json!({}),
    );
    let update = |inputs: Value| {
        let spec = spec(kinds::PLACE_LEGACY_SETTINGS, "lobby", inputs);
        let (provider, prev, deps) = (&h.provider, &prev, &deps);
        async move { provider.update(&spec, prev, deps).await.expect("update") }
    };

    // Nothing differs: no call.
    update(before.clone()).await;
    assert!(h.calls().await.is_empty());

    // Only `allowCopying` differs: the server fill is not sent again.
    let mut copying = before.clone();
    copying["allowCopying"] = json!(true);
    update(copying).await;
    // The slot count differs: it goes out together with its type, which Roblox reads it with.
    let mut slots = before;
    slots["customSocialSlotsCount"] = json!(5);
    update(slots).await;

    let requests = h.requests().await;
    assert_eq!(requests.len(), 2);
    assert_eq!(body_value(&requests[0]), json!({ "allowCopying": true }));
    assert_eq!(
        body_value(&requests[1]),
        json!({ "socialSlotType": "Custom", "customSocialSlotsCount": 5 })
    );
}

#[tokio::test]
async fn legacy_place_settings_without_a_cookie() {
    let h = Harness::new(Creds::Key).await;
    let spec = spec(
        kinds::PLACE_LEGACY_SETTINGS,
        "lobby",
        json!({ "allowCopying": true }),
    );
    let place_deps = deps_with_place("lobby", LOBBY);

    let message = missing_auth(h.provider.create(&spec, &place_deps).await);
    assert_asks_for_cookie(&message);
    assert!(matches!(
        h.provider.auth_requirement(&spec),
        AuthRequirement::Cookie { .. }
    ));

    // Import goes on without them.
    assert_eq!(
        h.provider
            .discover(&spec, &place_deps, &hints(false))
            .await
            .expect("discover"),
        None
    );
    assert!(h.calls().await.is_empty());
}

#[tokio::test]
async fn legacy_place_settings_discover_is_projected() {
    let h = Harness::new(Creds::Cookie).await;
    h.on_json(
        "GET",
        &legacy_place_path(LOBBY),
        json!({
            "id": LOBBY, "universeId": UNIVERSE, "name": "Lobby", "maxPlayerCount": 20,
            "socialSlotType": "Automatic", "customSocialSlotsCount": 15, "allowCopying": false,
        }),
    )
    .await;
    let declared = spec(
        kinds::PLACE_LEGACY_SETTINGS,
        "lobby",
        json!({ "allowCopying": false, "socialSlotType": "Automatic" }),
    );
    let found = h
        .provider
        .discover(&declared, &deps_with_place("lobby", LOBBY), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs, declared.inputs);
    assert!(with_cookie(
        &h.request("GET", &legacy_place_path(LOBBY)).await
    ));
}
