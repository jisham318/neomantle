//! `experienceIcon` and `experienceThumbnails`.

use neomantle_core::{kinds, AuthRequirement, DeleteOutcome, Provider};
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::*;

const UPLOAD_PATH: &str = "/apis/assets/v1/assets";

fn start_place_asset_path() -> String {
    format!("/apis/assets/v1/assets/{START_PLACE}")
}

fn media_deps() -> neomantle_core::DependencyOutputs {
    deps_with_place("start", START_PLACE)
}

fn asset_scopes() -> AuthRequirement {
    AuthRequirement::ApiKey {
        scopes: vec!["asset:read".to_owned(), "asset:write".to_owned()],
        cookie_fallback: true,
    }
}

// --------------------------------------------------------------------------- experienceIcon

#[tokio::test]
async fn icon_is_uploaded_as_the_key_user_and_set_on_the_start_place() {
    let h = Harness::new(Creds::Key).await;
    let hash = h.file("marketing/icon.png", b"png bytes");
    h.on(
        "POST",
        UPLOAD_PATH,
        ok(json!({
            "path": "operations/op-1", "done": true,
            "response": { "path": "assets/555", "assetId": "555" }
        })),
    )
    .await;
    h.on("PATCH", &start_place_asset_path(), done_operation())
        .await;
    let spec = spec(
        kinds::EXPERIENCE_ICON,
        "singleton",
        json!({ "filePath": "marketing/icon.png", "fileHash": hash }),
    );

    let outputs = h
        .provider
        .create(&spec, &media_deps())
        .await
        .expect("create");

    assert_eq!(outputs, json!({ "assetId": 555 }));
    assert_eq!(
        h.calls().await,
        vec![
            format!("POST {UPLOAD_PATH}"),
            format!("PATCH {}", start_place_asset_path()),
        ]
    );
    let upload = h.request("POST", UPLOAD_PATH).await;
    assert!(with_api_key(&upload));
    let request = part_json(&upload, "request");
    assert_eq!(request["assetType"], json!("Image"));
    assert_eq!(request["displayName"], json!("icon"));
    assert_eq!(
        request["creationContext"],
        json!({
            "creator": { "userId": KEY_USER.to_string() },
            "expectedPrice": 0,
            "assetPrivacy": "OpenUse"
        })
    );
    assert!(body_text(&upload).contains("png bytes"));

    let set = h.request("PATCH", &start_place_asset_path()).await;
    assert!(with_api_key(&set));
    assert_eq!(query(&set, "updateMask").as_deref(), Some("icon"));
    assert_eq!(part_json(&set, "request")["icon"], json!("assets/555"));
    assert_eq!(h.provider.auth_requirement(&spec), asset_scopes());
}

#[tokio::test]
async fn icon_of_a_group_experience_is_uploaded_for_the_group() {
    let h = Harness::with(Creds::Key, |options| options.owner_group_id = Some(5)).await;
    let hash = h.file("icon.png", b"png");
    h.on("POST", UPLOAD_PATH, AssetUploads::starting_at(556))
        .await;
    h.on("PATCH", &start_place_asset_path(), done_operation())
        .await;
    let spec = spec(
        kinds::EXPERIENCE_ICON,
        "singleton",
        json!({ "filePath": "icon.png", "fileHash": hash }),
    );
    let prev = state(
        kinds::EXPERIENCE_ICON,
        "singleton",
        json!({ "filePath": "icon.png", "fileHash": "old" }),
        json!({ "assetId": 1 }),
    );

    let outputs = h
        .provider
        .update(&spec, &prev, &media_deps())
        .await
        .expect("update");

    assert_eq!(outputs, json!({ "assetId": 556 }));
    let upload = h.request("POST", UPLOAD_PATH).await;
    assert_eq!(
        part_json(&upload, "request")["creationContext"]["creator"],
        json!({ "groupId": "5" })
    );
}

#[tokio::test]
async fn icon_falls_back_to_the_legacy_upload_with_only_a_cookie() {
    let h = Harness::new(Creds::Cookie).await;
    let hash = h.file("icon.png", b"png");
    // The cookie's user is the creator when there is neither a group nor an API key.
    h.on_json(
        "GET",
        "/users/v1/users/authenticated",
        json!({ "id": 9, "name": "dev" }),
    )
    .await;
    let legacy_path = format!("/publish/v1/games/{UNIVERSE}/icon");
    h.on_json("POST", &legacy_path, json!({ "targetId": 777 }))
        .await;
    let spec = spec(
        kinds::EXPERIENCE_ICON,
        "singleton",
        json!({ "filePath": "icon.png", "fileHash": hash }),
    );

    let outputs = h
        .provider
        .create(&spec, &media_deps())
        .await
        .expect("create");

    assert_eq!(outputs, json!({ "assetId": 777 }));
    let upload = h.request("POST", &legacy_path).await;
    assert!(with_cookie(&upload));
    assert!(has_part(&upload, "request.files"));
}

#[tokio::test]
async fn icon_is_not_discovered_and_delete_is_forgotten() {
    let h = Harness::new(Creds::Key).await;
    let spec = spec(
        kinds::EXPERIENCE_ICON,
        "singleton",
        json!({ "filePath": "icon.png", "fileHash": "x" }),
    );
    assert_eq!(
        h.provider
            .discover(&spec, &media_deps(), &hints(true))
            .await
            .expect("discover"),
        None
    );
    let prev = state(
        kinds::EXPERIENCE_ICON,
        "singleton",
        spec.inputs.clone(),
        json!({ "assetId": 555 }),
    );
    assert!(matches!(
        h.provider
            .delete(&prev, &media_deps())
            .await
            .expect("delete"),
        DeleteOutcome::Forgotten(_)
    ));
    assert!(h.calls().await.is_empty());
}

// --------------------------------------------------------------------- experienceThumbnails

fn thumbnails(list: Value) -> neomantle_core::ResourceSpec {
    spec(
        kinds::EXPERIENCE_THUMBNAILS,
        "singleton",
        json!({ "thumbnails": list }),
    )
}

#[tokio::test]
async fn thumbnails_are_uploaded_and_set_in_order_with_alt_texts() {
    let h = Harness::new(Creds::Key).await;
    let first = h.file("marketing/one.png", b"one");
    let second = h.file("marketing/two.png", b"two");
    h.on("POST", UPLOAD_PATH, AssetUploads::starting_at(1001))
        .await;
    h.on("PATCH", &start_place_asset_path(), done_operation())
        .await;
    let spec = thumbnails(json!([
        { "filePath": "marketing/one.png", "fileHash": first },
        { "filePath": "marketing/two.png", "fileHash": second, "altText": "The arena" },
    ]));

    let outputs = h
        .provider
        .create(&spec, &media_deps())
        .await
        .expect("create");

    assert_eq!(
        outputs,
        json!({ "assetIds": { (first.as_str()): 1001, (second.as_str()): 1002 } })
    );
    assert_eq!(
        h.calls().await,
        vec![
            format!("POST {UPLOAD_PATH}"),
            format!("POST {UPLOAD_PATH}"),
            format!("PATCH {}", start_place_asset_path()),
        ]
    );
    let set = h.request("PATCH", &start_place_asset_path()).await;
    assert!(with_api_key(&set));
    assert_eq!(query(&set, "updateMask").as_deref(), Some("previews"));
    assert_eq!(
        part_json(&set, "request")["previews"],
        json!([
            { "asset": "assets/1001" },
            { "asset": "assets/1002", "altText": "The arena" },
        ])
    );
    assert_eq!(h.provider.auth_requirement(&spec), asset_scopes());
}

#[tokio::test]
async fn thumbnails_already_uploaded_are_reused_on_update() {
    let h = Harness::new(Creds::Key).await;
    let kept = h.file("one.png", b"one");
    let added = h.file("three.png", b"three");
    h.on("POST", UPLOAD_PATH, AssetUploads::starting_at(2001))
        .await;
    h.on("PATCH", &start_place_asset_path(), done_operation())
        .await;
    let prev = state(
        kinds::EXPERIENCE_THUMBNAILS,
        "singleton",
        json!({ "thumbnails": [
            { "filePath": "one.png", "fileHash": kept },
            { "filePath": "two.png", "fileHash": "removed-hash" },
        ]}),
        json!({ "assetIds": { (kept.as_str()): 1001, "removed-hash": 1002 } }),
    );
    // A new image first, the old one second, the other old one gone.
    let spec = thumbnails(json!([
        { "filePath": "three.png", "fileHash": added },
        { "filePath": "one.png", "fileHash": kept, "altText": "Still here" },
    ]));

    let outputs = h
        .provider
        .update(&spec, &prev, &media_deps())
        .await
        .expect("update");

    // One upload only: the image that was not uploaded before.
    let uploads: Vec<_> = h
        .requests()
        .await
        .into_iter()
        .filter(|request| request.method.as_str() == "POST")
        .collect();
    assert_eq!(uploads.len(), 1);
    assert!(body_text(&uploads[0]).contains("three"));
    let set = h.request("PATCH", &start_place_asset_path()).await;
    assert_eq!(
        part_json(&set, "request")["previews"],
        json!([
            { "asset": "assets/2001" },
            { "asset": "assets/1001", "altText": "Still here" },
        ])
    );
    // Outputs hold exactly the hashes of the new list.
    assert_eq!(
        outputs,
        json!({ "assetIds": { (added.as_str()): 2001, (kept.as_str()): 1001 } })
    );
}

#[tokio::test]
async fn the_same_image_twice_is_uploaded_once() {
    let h = Harness::new(Creds::Key).await;
    let hash = h.file("one.png", b"one");
    h.on("POST", UPLOAD_PATH, AssetUploads::starting_at(3001))
        .await;
    h.on("PATCH", &start_place_asset_path(), done_operation())
        .await;
    let spec = thumbnails(json!([
        { "filePath": "one.png", "fileHash": hash },
        { "filePath": "one.png", "fileHash": hash },
    ]));
    let outputs = h
        .provider
        .create(&spec, &media_deps())
        .await
        .expect("create");
    assert_eq!(outputs, json!({ "assetIds": { (hash.as_str()): 3001 } }));
    assert_eq!(
        h.calls().await,
        vec![
            format!("POST {UPLOAD_PATH}"),
            format!("PATCH {}", start_place_asset_path()),
        ]
    );
}

/// Regression: removing `thumbnails` from the config used to empty the thumbnail list on
/// Roblox. A dropped key is no longer managed; it is not reset.
#[tokio::test]
async fn thumbnails_delete_leaves_the_thumbnails_alone() {
    let h = Harness::new(Creds::Both).await;
    let prev = state(
        kinds::EXPERIENCE_THUMBNAILS,
        "singleton",
        json!({ "thumbnails": [{ "filePath": "one.png", "fileHash": "aa" }] }),
        json!({ "assetIds": { "aa": 1001 } }),
    );

    let outcome = h
        .provider
        .delete(&prev, &media_deps())
        .await
        .expect("delete");

    assert!(
        matches!(outcome, DeleteOutcome::Forgotten(_)),
        "{outcome:?}"
    );
    assert!(h.calls().await.is_empty());
    assert_eq!(
        h.provider.delete_auth_requirement(&prev),
        AuthRequirement::None
    );
}

#[tokio::test]
async fn thumbnails_are_not_discovered() {
    let h = Harness::new(Creds::Key).await;
    let spec = thumbnails(json!([{ "filePath": "one.png", "fileHash": "aa" }]));
    assert_eq!(
        h.provider
            .discover(&spec, &media_deps(), &hints(true))
            .await
            .expect("discover"),
        None
    );
    assert!(h.calls().await.is_empty());
}
