//! `asset`, `assetAlias`, `notification`.

use neomantle_core::{kinds, AuthRequirement, DeleteOutcome, Provider, ProviderError};
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::*;

const UPLOAD_PATH: &str = "/apis/assets/v1/assets";

// ------------------------------------------------------------------------------------ asset

fn asset(path: &str, hash: &str, asset_type: &str, name: &str) -> neomantle_core::ResourceSpec {
    spec(
        kinds::ASSET,
        path,
        json!({ "filePath": path, "fileHash": hash, "assetType": asset_type, "name": name }),
    )
}

#[tokio::test]
async fn asset_create_uploads_with_the_mapped_type_name_and_creator() {
    let h = Harness::new(Creds::Key).await;
    let hash = h.file("marketing/logo.png", b"logo bytes");
    h.on("POST", UPLOAD_PATH, AssetUploads::starting_at(600))
        .await;
    let spec = asset("marketing/logo.png", &hash, "image", "logo");

    // An asset has no dependencies at all.
    let outputs = h
        .provider
        .create(&spec, &Default::default())
        .await
        .expect("create");

    assert_eq!(outputs, json!({ "assetId": 600 }));
    assert_eq!(h.calls().await, vec![format!("POST {UPLOAD_PATH}")]);
    let upload = h.request("POST", UPLOAD_PATH).await;
    assert!(with_api_key(&upload));
    assert_eq!(
        part_json(&upload, "request"),
        json!({
            "assetType": "Image",
            "displayName": "logo",
            "description": "",
            // Without --allow-purchases the upload is pinned to "free".
            "creationContext": {
                "creator": { "userId": KEY_USER.to_string() },
                "expectedPrice": 0,
            },
        })
    );
    assert_eq!(
        part_value(&upload, "fileContent").as_deref(),
        Some("logo bytes")
    );
    assert_eq!(
        h.provider.auth_requirement(&spec),
        AuthRequirement::ApiKey {
            scopes: vec!["asset:read".to_owned(), "asset:write".to_owned()],
            cookie_fallback: false,
        }
    );
}

/// Regression: uploads did not say what they may cost, so "no Robux without
/// --allow-purchases" rested on Roblox's default. The expected price is 0 unless purchases
/// are allowed.
#[tokio::test]
async fn asset_uploads_are_pinned_to_free_unless_purchases_are_allowed() {
    for (allow_purchases, expected_price) in [(false, Some(json!(0))), (true, None)] {
        let h = Harness::with(Creds::Key, |options| {
            options.allow_purchases = allow_purchases
        })
        .await;
        let hash = h.file("sounds/hit.ogg", b"sound");
        h.on("POST", UPLOAD_PATH, AssetUploads::starting_at(600))
            .await;
        h.provider
            .create(
                &asset("sounds/hit.ogg", &hash, "audio", "hit"),
                &Default::default(),
            )
            .await
            .expect("create");
        let context =
            part_json(&h.request("POST", UPLOAD_PATH).await, "request")["creationContext"].clone();
        assert_eq!(
            context.get("expectedPrice").cloned(),
            expected_price,
            "allow_purchases = {allow_purchases}"
        );
    }
}

#[tokio::test]
async fn asset_types_map_to_roblox_names_and_groups_own_group_uploads() {
    let h = Harness::with(Creds::Key, |options| options.owner_group_id = Some(5)).await;
    h.on("POST", UPLOAD_PATH, AssetUploads::starting_at(700))
        .await;
    for (path, asset_type, expected) in [
        ("sounds/hit.ogg", "audio", "Audio"),
        ("models/tree.fbx", "model", "Model"),
        ("clips/intro.mp4", "video", "Video"),
    ] {
        let hash = h.file(path, b"content");
        h.provider
            .create(
                &asset(path, &hash, asset_type, "thing"),
                &Default::default(),
            )
            .await
            .expect("create");
        let requests = h.requests().await;
        let request = part_json(requests.last().expect("an upload"), "request");
        assert_eq!(request["assetType"], json!(expected));
        assert_eq!(
            request["creationContext"]["creator"],
            json!({ "groupId": "5" })
        );
    }
}

#[tokio::test]
async fn asset_upload_needs_an_api_key() {
    let h = Harness::new(Creds::Cookie).await;
    h.on_json("GET", "/users/v1/users/authenticated", json!({ "id": 9 }))
        .await;
    let hash = h.file("logo.png", b"logo");
    let message = missing_auth(
        h.provider
            .create(
                &asset("logo.png", &hash, "image", "logo"),
                &Default::default(),
            )
            .await,
    );
    assert!(message.contains("asset:write"), "{message}");
    assert!(message.contains("no cookie fallback"), "{message}");
}

#[tokio::test]
async fn model_content_is_updated_in_place() {
    let h = Harness::new(Creds::Key).await;
    let hash = h.file("models/tree.fbx", b"new tree");
    h.on("PATCH", "/apis/assets/v1/assets/600", done_operation())
        .await;
    let spec = asset("models/tree.fbx", &hash, "model", "tree");
    let prev = state(
        kinds::ASSET,
        "models/tree.fbx",
        json!({ "filePath": "models/tree.fbx", "fileHash": "old", "assetType": "model",
                "name": "tree" }),
        json!({ "assetId": 600 }),
    );

    assert!(!h
        .provider
        .requires_replace(kinds::ASSET, &prev.inputs, &spec.inputs));
    let outputs = h
        .provider
        .update(&spec, &prev, &Default::default())
        .await
        .expect("update");

    assert_eq!(outputs, json!({ "assetId": 600 }));
    assert_eq!(h.calls().await, vec!["PATCH /apis/assets/v1/assets/600"]);
    let request = h.request("PATCH", "/assets/600").await;
    assert!(with_api_key(&request));
    assert_eq!(query(&request, "updateMask"), None);
    assert_eq!(part_json(&request, "request"), json!({ "assetId": "600" }));
    assert_eq!(
        part_value(&request, "fileContent").as_deref(),
        Some("new tree")
    );
}

#[tokio::test]
async fn an_asset_rename_updates_only_the_display_name() {
    let h = Harness::new(Creds::Key).await;
    let hash = h.file("logo.png", b"logo");
    h.on("PATCH", "/apis/assets/v1/assets/600", done_operation())
        .await;
    let prev = state(
        kinds::ASSET,
        "logo.png",
        asset("logo.png", &hash, "image", "logo").inputs,
        json!({ "assetId": 600 }),
    );
    let renamed = asset("logo.png", &hash, "image", "brand");

    assert!(!h
        .provider
        .requires_replace(kinds::ASSET, &prev.inputs, &renamed.inputs));
    let outputs = h
        .provider
        .update(&renamed, &prev, &Default::default())
        .await
        .expect("update");

    assert_eq!(outputs, json!({ "assetId": 600 }));
    let request = h.request("PATCH", "/assets/600").await;
    assert_eq!(
        query(&request, "updateMask").as_deref(),
        Some("displayName")
    );
    assert_eq!(
        part_json(&request, "request"),
        json!({ "assetId": "600", "displayName": "brand" })
    );
    assert!(!has_part(&request, "fileContent"));
}

#[tokio::test]
async fn immutable_asset_content_is_a_replace_never_an_update() {
    let h = Harness::new(Creds::Key).await;
    let hash = h.file("logo.png", b"new logo");
    let prev = state(
        kinds::ASSET,
        "logo.png",
        asset("logo.png", "old", "image", "logo").inputs,
        json!({ "assetId": 600 }),
    );
    let next = asset("logo.png", &hash, "image", "logo");

    assert!(h
        .provider
        .requires_replace(kinds::ASSET, &prev.inputs, &next.inputs));
    // Should the engine ever ask anyway, nothing is uploaded over the old asset.
    assert!(matches!(
        h.provider.update(&next, &prev, &Default::default()).await,
        Err(ProviderError::Unsupported(_))
    ));
    assert!(h.calls().await.is_empty());
}

#[tokio::test]
async fn assets_are_not_discovered_and_delete_is_forgotten() {
    let h = Harness::new(Creds::Key).await;
    let spec = asset("logo.png", "aa", "image", "logo");
    assert_eq!(
        h.provider
            .discover(&spec, &Default::default(), &hints(true))
            .await
            .expect("discover"),
        None
    );
    let prev = state(
        kinds::ASSET,
        "logo.png",
        spec.inputs.clone(),
        json!({ "assetId": 600 }),
    );
    assert!(matches!(
        h.provider
            .delete(&prev, &Default::default())
            .await
            .expect("delete"),
        DeleteOutcome::Forgotten(_)
    ));
    assert!(h.calls().await.is_empty());
}

// ------------------------------------------------------------------------------- assetAlias

fn alias_path(action: &str) -> String {
    format!("/apis/content-aliases-api/v1/universes/{action}")
}

fn alias(name: &str) -> neomantle_core::ResourceSpec {
    spec(
        kinds::ASSET_ALIAS,
        "marketing/logo.png",
        json!({ "name": name }),
    )
}

/// Answers the alias listing with the given `(name, target asset id)` pairs.
async fn mount_aliases(h: &Harness, aliases: &[(&str, u64)]) {
    let aliases: Vec<Value> = aliases
        .iter()
        .map(|(name, target)| json!({ "Name": name, "TargetId": target }))
        .collect();
    h.on_json(
        "GET",
        &alias_path("get-aliases"),
        json!({ "Aliases": aliases, "FinalPage": true }),
    )
    .await;
}

fn alias_state() -> neomantle_core::ResourceState {
    state(
        kinds::ASSET_ALIAS,
        "marketing/logo.png",
        json!({ "name": "Images/logo" }),
        json!({ "name": "Images/logo" }),
    )
}

#[tokio::test]
async fn alias_create_update_and_delete_use_the_cookie() {
    let h = Harness::new(Creds::Both).await;
    for action in ["create-alias", "update-alias", "delete-alias"] {
        h.on_json("POST", &alias_path(action), json!({})).await;
    }
    // What the experience has before each step is listed first; here: only the alias this
    // resource makes, pointing at the asset it was made for.
    mount_aliases(&h, &[("Images/other", 1)]).await;

    // Create.
    let outputs = h
        .provider
        .create(&alias("Images/logo"), &deps_with_asset(600))
        .await
        .expect("create");
    assert_eq!(outputs, json!({ "name": "Images/logo" }));
    let request = h.request("POST", "/create-alias").await;
    assert!(with_cookie(&request));
    assert_eq!(query(&request, "universeId").as_deref(), Some("111"));
    assert_eq!(query(&request, "name").as_deref(), Some("Images/logo"));
    assert_eq!(query(&request, "type").as_deref(), Some("1"));
    assert_eq!(query(&request, "targetId").as_deref(), Some("600"));
    assert!(with_cookie(&h.request("GET", "/get-aliases").await));

    // Update: renamed, and the asset was replaced by a new upload.
    let prev = alias_state();
    let outputs = h
        .provider
        .update(&alias("Images/brand"), &prev, &deps_with_asset(601))
        .await
        .expect("update");
    assert_eq!(outputs, json!({ "name": "Images/brand" }));
    let request = h.request("POST", "/update-alias").await;
    assert!(with_cookie(&request));
    assert_eq!(query(&request, "oldName").as_deref(), Some("Images/logo"));
    assert_eq!(query(&request, "name").as_deref(), Some("Images/brand"));
    assert_eq!(query(&request, "targetId").as_deref(), Some("601"));

    assert_eq!(
        h.calls().await,
        vec![
            format!("GET {}", alias_path("get-aliases")),
            format!("POST {}", alias_path("create-alias")),
            format!("POST {}", alias_path("update-alias")),
        ]
    );
}

#[tokio::test]
async fn alias_delete_removes_an_alias_that_still_points_at_its_asset() {
    let h = Harness::new(Creds::Cookie).await;
    h.on_json("POST", &alias_path("delete-alias"), json!({}))
        .await;
    mount_aliases(&h, &[("Images/other", 1), ("Images/logo", 600)]).await;

    let outcome = h
        .provider
        .delete(&alias_state(), &deps_with_asset(600))
        .await
        .expect("delete");

    assert_eq!(outcome, DeleteOutcome::Deleted);
    let request = h.request("POST", "/delete-alias").await;
    assert!(with_cookie(&request));
    assert_eq!(query(&request, "universeId").as_deref(), Some("111"));
    assert_eq!(query(&request, "name").as_deref(), Some("Images/logo"));
    assert_eq!(
        h.calls().await,
        vec![
            format!("GET {}", alias_path("get-aliases")),
            format!("POST {}", alias_path("delete-alias")),
        ]
    );
}

/// Regression: aliases are deleted by name. When a file is swapped (`logo.png` becomes
/// `logo.jpg`, same alias name) the new entry's create runs before the old entry's delete,
/// which then removed the alias the new entry had just claimed.
#[tokio::test]
async fn alias_delete_leaves_an_alias_that_now_belongs_to_another_asset() {
    let h = Harness::new(Creds::Cookie).await;
    h.on_json("POST", &alias_path("delete-alias"), json!({}))
        .await;
    // The name now points at asset 777 (the new file); this entry made it for asset 600.
    mount_aliases(&h, &[("Images/logo", 777)]).await;

    let outcome = h
        .provider
        .delete(&alias_state(), &deps_with_asset(600))
        .await
        .expect("delete");

    match outcome {
        DeleteOutcome::Forgotten(reason) => {
            assert!(reason.contains("no longer points at asset 600"), "{reason}")
        }
        other => panic!("expected Forgotten, got {other:?}"),
    }
    assert_eq!(
        h.calls().await,
        vec![format!("GET {}", alias_path("get-aliases"))]
    );
}

#[tokio::test]
async fn alias_delete_forgets_what_it_cannot_identify() {
    // Already gone.
    let h = Harness::new(Creds::Cookie).await;
    mount_aliases(&h, &[("Images/other", 600)]).await;
    let outcome = h
        .provider
        .delete(&alias_state(), &deps_with_asset(600))
        .await
        .expect("delete");
    assert!(
        matches!(&outcome, DeleteOutcome::Forgotten(reason) if reason.contains("no longer exists")),
        "{outcome:?}"
    );

    // The state does not say which asset the alias was made for: nothing is even listed.
    let h = Harness::new(Creds::Cookie).await;
    let mut unreadable = deps_with_asset(600);
    if let Some(asset) = unreadable.0.get_mut("asset_marketing/logo.png") {
        asset.outputs = json!({});
    }
    for deps in [deps(), unreadable] {
        let outcome = h
            .provider
            .delete(&alias_state(), &deps)
            .await
            .expect("delete");
        assert!(
            matches!(outcome, DeleteOutcome::Forgotten(_)),
            "{outcome:?}"
        );
    }
    assert!(h.calls().await.is_empty());
}

/// Regression: `import` never adopts an alias (its asset cannot be discovered), so the first
/// deploy creates it. An alias of that name that already exists is taken over, not doubled.
#[tokio::test]
async fn alias_create_takes_over_an_alias_of_the_same_name() {
    let h = Harness::new(Creds::Cookie).await;
    for action in ["create-alias", "update-alias"] {
        h.on_json("POST", &alias_path(action), json!({})).await;
    }
    mount_aliases(&h, &[("Images/other", 1), ("Images/logo", 555)]).await;

    let outputs = h
        .provider
        .create(&alias("Images/logo"), &deps_with_asset(600))
        .await
        .expect("create");

    assert_eq!(outputs, json!({ "name": "Images/logo" }));
    assert_eq!(
        h.calls().await,
        vec![
            format!("GET {}", alias_path("get-aliases")),
            format!("POST {}", alias_path("update-alias")),
        ]
    );
    let request = h.request("POST", "/update-alias").await;
    assert_eq!(query(&request, "oldName").as_deref(), Some("Images/logo"));
    assert_eq!(query(&request, "name").as_deref(), Some("Images/logo"));
    assert_eq!(query(&request, "targetId").as_deref(), Some("600"));
}

#[tokio::test]
async fn alias_create_leaves_an_alias_that_already_points_at_the_asset() {
    let h = Harness::new(Creds::Cookie).await;
    mount_aliases(&h, &[("Images/logo", 600)]).await;

    let outputs = h
        .provider
        .create(&alias("Images/logo"), &deps_with_asset(600))
        .await
        .expect("create");

    assert_eq!(outputs, json!({ "name": "Images/logo" }));
    assert_eq!(
        h.calls().await,
        vec![format!("GET {}", alias_path("get-aliases"))]
    );
}

#[tokio::test]
async fn alias_without_a_cookie() {
    let h = Harness::new(Creds::Key).await;
    let spec = alias("Images/logo");
    let message = missing_auth(h.provider.create(&spec, &deps_with_asset(600)).await);
    assert!(message.contains("asset aliases"), "{message}");
    assert_asks_for_cookie(&message);
    assert!(matches!(
        h.provider.auth_requirement(&spec),
        AuthRequirement::Cookie { .. }
    ));
    // Import goes on without it.
    assert_eq!(
        h.provider
            .discover(&spec, &deps_with_asset(600), &hints(false))
            .await
            .expect("discover"),
        None
    );
    assert!(h.calls().await.is_empty());
}

#[tokio::test]
async fn alias_needs_its_asset() {
    let h = Harness::new(Creds::Both).await;
    let message = invalid_inputs(h.provider.create(&alias("Images/logo"), &deps()).await);
    assert!(message.contains("asset"), "{message}");
    assert!(h.calls().await.is_empty());
}

#[tokio::test]
async fn alias_discover_matches_by_name() {
    let h = Harness::new(Creds::Cookie).await;
    h.on_json(
        "GET",
        &alias_path("get-aliases"),
        json!({ "Aliases": [
            { "Name": "Images/other", "TargetId": 1 },
            { "Name": "Images/logo", "TargetId": 600 },
        ], "FinalPage": true }),
    )
    .await;

    let found = h
        .provider
        .discover(&alias("Images/logo"), &deps_with_asset(600), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs, json!({ "name": "Images/logo" }));
    assert_eq!(found.outputs, json!({ "name": "Images/logo" }));
    let request = h.request("GET", "/get-aliases").await;
    assert!(with_cookie(&request));
    assert_eq!(query(&request, "universeId").as_deref(), Some("111"));

    assert_eq!(
        h.provider
            .discover(&alias("Images/none"), &deps_with_asset(600), &hints(false))
            .await
            .expect("discover"),
        None
    );
}

// ----------------------------------------------------------------------------- notification

fn notification_path(action: &str) -> String {
    format!("/apis/notifications/v1/developer-configuration/{action}")
}

fn notification(name: &str, content: &str) -> neomantle_core::ResourceSpec {
    spec(
        kinds::NOTIFICATION,
        "invite",
        json!({ "name": name, "content": content }),
    )
}

#[tokio::test]
async fn notification_create_update_and_archive() {
    let h = Harness::new(Creds::Key).await;
    h.on_json(
        "POST",
        &notification_path("create-notification"),
        json!({ "id": "abc-123" }),
    )
    .await;
    h.on_json("POST", &notification_path("update-notification"), json!({}))
        .await;
    h.on_json(
        "POST",
        &notification_path("archive-notification"),
        json!({}),
    )
    .await;
    let spec = notification("Invite", "{displayName} invited you");

    // Create.
    let outputs = h.provider.create(&spec, &deps()).await.expect("create");
    assert_eq!(outputs, json!({ "id": "abc-123" }));
    let request = h.request("POST", "/create-notification").await;
    assert!(with_api_key(&request));
    assert_eq!(
        body_value(&request),
        json!({ "universeId": UNIVERSE, "name": "Invite", "content": "{displayName} invited you" })
    );
    assert_eq!(
        h.provider.auth_requirement(&spec),
        AuthRequirement::ApiKey {
            scopes: vec!["universe.notification-string:write".to_owned()],
            cookie_fallback: true,
        }
    );

    // Update: only the content changed, so only the content is sent.
    let prev = state(
        kinds::NOTIFICATION,
        "invite",
        spec.inputs.clone(),
        json!({ "id": "abc-123" }),
    );
    let outputs = h
        .provider
        .update(&notification("Invite", "Come play"), &prev, &deps())
        .await
        .expect("update");
    assert_eq!(outputs, json!({ "id": "abc-123" }));
    let request = h.request("POST", "/update-notification").await;
    assert!(with_api_key(&request));
    assert_eq!(
        body_value(&request),
        json!({ "id": "abc-123", "content": "Come play" })
    );

    // Delete archives.
    let outcome = h.provider.delete(&prev, &deps()).await.expect("delete");
    assert!(matches!(outcome, DeleteOutcome::Retired(_)), "{outcome:?}");
    let request = h.request("POST", "/archive-notification").await;
    assert_eq!(body_value(&request), json!({ "id": "abc-123" }));

    assert_eq!(
        h.calls().await,
        vec![
            format!("POST {}", notification_path("create-notification")),
            format!("POST {}", notification_path("update-notification")),
            format!("POST {}", notification_path("archive-notification")),
        ]
    );
}

#[tokio::test]
async fn notification_discover_and_read() {
    let h = Harness::new(Creds::Cookie).await;
    h.on_json(
        "GET",
        &notification_path("experience-notifications-list"),
        json!({ "notificationStringConfigs": [
            { "id": "abc-123", "name": "Invite", "content": "Come play" },
            { "id": "t-1", "name": "Twin", "content": "a" },
            { "id": "t-2", "name": "Twin", "content": "b" },
        ]}),
    )
    .await;
    h.on_json(
        "GET",
        &notification_path("experience-notification"),
        json!({ "id": "abc-123", "name": "Invite", "content": "Changed on the site" }),
    )
    .await;
    let declared = notification("Invite", "Come play");

    let found = h
        .provider
        .discover(&declared, &deps(), &hints(false))
        .await
        .expect("discover")
        .expect("found");
    assert_eq!(found.inputs, declared.inputs);
    assert_eq!(found.outputs, json!({ "id": "abc-123" }));
    let request = h.request("GET", "/experience-notifications-list").await;
    // No key: the same URL with the cookie.
    assert!(with_cookie(&request));
    assert_eq!(query(&request, "UniverseId").as_deref(), Some("111"));

    let message = invalid_inputs(
        h.provider
            .discover(&notification("Twin", "a"), &deps(), &hints(false))
            .await,
    );
    assert!(message.contains("t-1, t-2"), "{message}");

    assert_eq!(
        h.provider
            .discover(&notification("Nope", ""), &deps(), &hints(false))
            .await
            .expect("discover"),
        None
    );

    let saved = state(
        kinds::NOTIFICATION,
        "invite",
        declared.inputs.clone(),
        json!({ "id": "abc-123" }),
    );
    let read = h
        .provider
        .read(&saved, &deps())
        .await
        .expect("read")
        .expect("some");
    assert_eq!(
        read.inputs,
        json!({ "name": "Invite", "content": "Changed on the site" })
    );
    assert_eq!(read.outputs, json!({ "id": "abc-123" }));
    let request = h.request("GET", "/experience-notification").await;
    assert_eq!(query(&request, "Id").as_deref(), Some("abc-123"));
}
