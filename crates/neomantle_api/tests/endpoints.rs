//! Request shapes (method, path, auth headers, body / multipart parts) and pagination for every
//! endpoint module — all against a local wiremock server.

mod common;

use std::collections::BTreeMap;

use common::*;
use neomantle_api::assets::{
    AssetMetadataUpdate, AssetPreview, AssetPrivacy, AssetType, CreateAssetRequest,
};
use neomantle_api::badges::{CreateBadgeRequest, PaymentSource, UpdateBadgeRequest};
use neomantle_api::configs::{
    ConfigDraftUpdate, DeploymentStrategy, PublishConfigRequest, IN_EXPERIENCE_CONFIG,
};
use neomantle_api::developer_products::DeveloperProductWrite;
use neomantle_api::game_passes::GamePassWrite;
use neomantle_api::places::{LegacyPlaceUpdate, PlaceUpdate, SocialSlotType};
use neomantle_api::universes::{
    Genre, RestartServersRequest, SocialLink, SocialLinkType, UniverseConfiguration, UniverseUpdate,
};
use neomantle_api::{secrets, ApiError, Creator, FileContent, Patch, ScopeTarget};
use serde_json::{json, Value};
use wiremock::matchers::{body_json, header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn png(name: &str) -> FileContent {
    FileContent::new(name, b"\x89PNG-fake-image".to_vec())
}

fn json_part(request: &wiremock::Request, name: &str) -> Value {
    serde_json::from_str(&part_value(request, name).expect("part exists")).expect("part is JSON")
}

// ====================================================================== universes

#[tokio::test]
async fn universe_get_and_update_with_field_mask() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("GET"))
        .and(path("/apis/cloud/v2/universes/123"))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"path": "universes/123", "displayName": "Game", "user": "users/7",
                   "rootPlace": "universes/123/places/456", "desktopEnabled": true}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/apis/cloud/v2/universes/123"))
        .and(query_param(
            "updateMask",
            "desktopEnabled,vrEnabled,voiceChatEnabled,privateServerPriceRobux,twitterSocialLink,discordSocialLink",
        ))
        .and(body_json(json!({
            "desktopEnabled": true,
            "vrEnabled": false,
            "voiceChatEnabled": true,
            "privateServerPriceRobux": null,
            "discordSocialLink": {"title": "Discord", "uri": "https://discord.gg/x"}
        })))
        .and(header("content-type", "application/json"))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"path": "universes/123", "vrEnabled": false}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, key_only());
    let universe = client.get_universe(123).await.expect("get");
    assert_eq!(universe.root_place_id(), Some(456));
    assert_eq!(universe.owner(), Some(Creator::User(7)));

    let mut update = UniverseUpdate {
        desktop_enabled: Some(true),
        vr_enabled: Some(false),
        voice_chat_enabled: Some(true),
        // Disable private servers: named in the mask, null in the body.
        private_server_price_robux: Patch::Clear,
        ..UniverseUpdate::default()
    };
    update.social_links.insert(
        SocialLinkType::Discord,
        Some(SocialLink {
            title: "Discord".to_owned(),
            uri: "https://discord.gg/x".to_owned(),
        }),
    );
    // Remove the Twitter link: named in the mask, absent from the body.
    update.social_links.insert(SocialLinkType::Twitter, None);
    let updated = client.update_universe(123, &update).await.expect("update");
    assert_eq!(updated.vr_enabled, Some(false));
}

#[tokio::test]
async fn universe_replace_social_links_removes_the_rest() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("PATCH"))
        .and(path("/apis/cloud/v2/universes/1"))
        .and(query_param(
            "updateMask",
            "facebookSocialLink,twitterSocialLink,youtubeSocialLink,twitchSocialLink,discordSocialLink,robloxGroupSocialLink,guildedSocialLink",
        ))
        .and(body_json(json!({
            "youtubeSocialLink": {"title": "YT", "uri": "https://youtube.com/c"}
        })))
        .respond_with(json_response(200, json!({"path": "universes/1"})))
        .expect(1)
        .mount(&server)
        .await;

    let mut links = BTreeMap::new();
    links.insert(
        SocialLinkType::Youtube,
        SocialLink {
            title: "YT".to_owned(),
            uri: "https://youtube.com/c".to_owned(),
        },
    );
    let mut update = UniverseUpdate::default();
    update.replace_social_links(&links);
    client(&server, key_only())
        .update_universe(1, &update)
        .await
        .expect("update");
}

#[tokio::test]
async fn universe_public_read_activation_and_restart() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("GET"))
        .and(path("/develop/v1/universes/1"))
        .and(without_credentials)
        .respond_with(json_response(
            200,
            json!({"id": 1, "name": "Game", "description": null, "isArchived": false,
                   "rootPlaceId": 2, "isActive": true, "privacyType": "Private",
                   "creatorType": "Group", "creatorTargetId": 7000001, "creatorName": "Studio",
                   "created": "t", "updated": "t", "audiences": [1, 2]}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/apis/legacy-develop/v1/universes/1/deactivate"))
        .and(with_api_key)
        .respond_with(json_response(200, json!({})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/apis/cloud/v2/universes/1:restartServers"))
        .and(body_json(json!({
            "placeIds": [2, 3], "closeAllVersions": false,
            "bleedOffServers": true, "bleedOffDurationMinutes": 5
        })))
        .and(with_api_key)
        .respond_with(json_response(200, json!({})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/apis/cloud/v2/universes/9:restartServers"))
        .and(body_json(json!({})))
        .respond_with(json_response(200, json!({})))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, key_only());
    let public = client.get_universe_public(1).await.expect("public");
    assert!(public.is_active);
    assert_eq!(public.root_place_id, Some(2));
    assert_eq!(public.owner(), Some(Creator::Group(7000001)));

    client
        .set_universe_active(1, false)
        .await
        .expect("deactivate");
    client
        .restart_servers(
            1,
            &RestartServersRequest {
                place_ids: Some(vec![2, 3]),
                close_all_versions: Some(false),
                bleed_off_servers: Some(true),
                bleed_off_duration_minutes: Some(5),
            },
        )
        .await
        .expect("restart");
    client
        .restart_servers(9, &RestartServersRequest::default())
        .await
        .expect("restart with defaults");
}

#[tokio::test]
async fn universe_legacy_configuration_and_creation_use_the_cookie() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/develop/v1/universes/1/configuration"))
        .and(with_cookie)
        .respond_with(json_response(
            200,
            json!({"id": 1, "genre": "All", "isFriendsOnly": false, "isForSale": false,
                   "universeAvatarType": "MorphToR15", "studioAccessToApisAllowed": true}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/develop/v2/universes/1/configuration"))
        .and(body_json(json!({
            "genre": "Adventure", "isFriendsOnly": true, "studioAccessToApisAllowed": false
        })))
        .and(with_cookie)
        .respond_with(json_response(200, json!({"id": 1, "genre": "Adventure"})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/develop/v1/universes/1/configuration/vip-servers"))
        .and(with_cookie)
        .respond_with(json_response(
            200,
            json!({"isEnabled": true, "price": 100, "activeServersCount": 3,
                   "activeSubscriptionsCount": 2}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/apis/universes/v1/universes/create"))
        .and(query_param("groupId", "7000001"))
        .and(body_json(json!({"templatePlaceId": 95206881})))
        .and(with_cookie)
        .respond_with(json_response(
            200,
            json!({"universeId": 500, "rootPlaceId": 600}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/apis/universes/v1/universes/create"))
        .and(query_param_is_missing("groupId"))
        .respond_with(json_response(
            200,
            json!({"universeId": 501, "rootPlaceId": 601}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, cookie_only());
    let current = client.get_universe_configuration(1).await.expect("get");
    assert_eq!(current.genre, Some(Genre::All));
    assert_eq!(current.studio_access_to_apis_allowed, Some(true));

    let patch = UniverseConfiguration {
        genre: Some(Genre::Adventure),
        is_friends_only: Some(true),
        studio_access_to_apis_allowed: Some(false),
        ..UniverseConfiguration::default()
    };
    let patched = client
        .update_universe_configuration(1, &patch)
        .await
        .expect("patch");
    assert_eq!(patched.genre, Some(Genre::Adventure));

    let vip = client.get_vip_servers_configuration(1).await.expect("vip");
    assert!(vip.is_enabled);
    assert_eq!(vip.price, Some(100));

    let created = client.create_universe(Some(7000001)).await.expect("group");
    assert_eq!((created.universe_id, created.root_place_id), (500, 600));
    assert_eq!(
        client
            .create_universe(None)
            .await
            .expect("user")
            .universe_id,
        501
    );
}

// ====================================================================== places

#[tokio::test]
async fn place_get_update_and_legacy_settings() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("PATCH"))
        .and(path("/apis/cloud/v2/universes/1/places/2"))
        .and(query_param(
            "updateMask",
            "displayName,description,serverSize",
        ))
        .and(body_json(json!({
            "displayName": "Lobby", "description": "Welcome", "serverSize": 20
        })))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"path": "universes/1/places/2", "displayName": "Lobby", "serverSize": 20}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/develop/v2/places/2"))
        .and(with_cookie)
        .respond_with(json_response(
            200,
            json!({"id": 2, "universeId": 1, "name": "Lobby", "description": "",
                   "maxPlayerCount": 20, "socialSlotType": "Automatic",
                   "customSocialSlotsCount": null, "allowCopying": false,
                   "currentSavedVersion": 14, "isRootPlace": true}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/develop/v2/places/2"))
        .and(body_json(json!({
            "socialSlotType": "Custom", "customSocialSlotsCount": 4, "allowCopying": true
        })))
        .and(with_cookie)
        .respond_with(json_response(
            200,
            json!({"id": 2, "socialSlotType": "Custom", "customSocialSlotsCount": 4,
                   "allowCopying": true}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/apis/universes/v1/user/universes/1/places"))
        .and(body_json(json!({"templatePlaceId": 95206881})))
        .and(with_cookie)
        .respond_with(json_response(200, json!({"placeId": 77})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(
            "/apis/universes/v1/universes/1/places/77/remove-place",
        ))
        .and(with_cookie)
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, both());
    let place = client
        .update_place(
            1,
            2,
            &PlaceUpdate {
                display_name: Some("Lobby".to_owned()),
                description: Some("Welcome".to_owned()),
                server_size: Some(20),
            },
        )
        .await
        .expect("update");
    assert_eq!(place.id(), Some(2));

    let legacy = client.get_place_legacy(2).await.expect("legacy get");
    assert_eq!(legacy.social_slot_type, Some(SocialSlotType::Automatic));
    assert_eq!(legacy.current_saved_version, Some(14));

    let patched = client
        .update_place_legacy(
            2,
            &LegacyPlaceUpdate {
                social_slot_type: Some(SocialSlotType::Custom),
                custom_social_slots_count: Some(4),
                allow_copying: Some(true),
                ..LegacyPlaceUpdate::default()
            },
        )
        .await
        .expect("legacy patch");
    assert_eq!(patched.allow_copying, Some(true));

    assert_eq!(client.create_place(1).await.expect("create"), 77);
    client.remove_place(1, 77).await.expect("remove");
}

#[tokio::test]
async fn places_are_listed_to_the_last_page() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/develop/v1/universes/1/places"))
        .and(query_param("limit", "100"))
        .and(query_param_is_missing("cursor"))
        .and(without_credentials)
        .respond_with(json_response(
            200,
            json!({"previousPageCursor": null, "nextPageCursor": "page-2",
                   "data": [{"id": 2, "universeId": 1, "name": "Start", "description": ""}]}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/develop/v1/universes/1/places"))
        .and(query_param("cursor", "page-2"))
        .respond_with(json_response(
            200,
            json!({"previousPageCursor": "page-1", "nextPageCursor": "page-3",
                   "data": [{"id": 3, "universeId": 1, "name": "Arena", "description": null}]}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/develop/v1/universes/1/places"))
        .and(query_param("cursor", "page-3"))
        .respond_with(json_response(
            200,
            json!({"previousPageCursor": "page-2", "nextPageCursor": null,
                   "data": [{"id": 4, "universeId": 1, "name": "Shop"}]}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    // No credentials needed at all.
    let places = client(&server, Default::default())
        .list_places(1)
        .await
        .expect("list");
    assert_eq!(
        places.iter().map(|p| p.id).collect::<Vec<_>>(),
        vec![2, 3, 4]
    );
    assert_eq!(places[1].name, "Arena");
}

// ====================================================================== assets

#[tokio::test]
async fn asset_upload_request_shape() {
    let server = MockServer::start().await;
    mount_key(
        &server,
        vec![json!({"name": "asset", "operations": ["read", "write"], "groupIds": ["7000001"]})],
    )
    .await;
    Mock::given(method("POST"))
        .and(path("/apis/assets/v1/assets"))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"path": "operations/op", "done": true,
                   "response": {"path": "assets/900", "assetId": "900", "assetType": "Image"}}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let mut request = CreateAssetRequest::new(
        AssetType::Image,
        "logo",
        "The logo",
        Creator::Group(7000001),
    );
    request.asset_privacy = Some(AssetPrivacy::OpenUse);
    let client = client(&server, key_only());
    let asset = client
        .create_asset(&request, &png("logo.png"))
        .await
        .expect("upload");
    assert_eq!(asset.id(), Some(900));

    let sent = requests_to(&server, "/assets/v1/assets").await;
    assert_eq!(sent.len(), 1);
    let body = body_text(&sent[0]);
    assert!(
        body.contains("name=\"request\"\r\nContent-Type: application/json"),
        "{body}"
    );
    assert_eq!(
        json_part(&sent[0], "request"),
        json!({
            "assetType": "Image",
            "displayName": "logo",
            "description": "The logo",
            "creationContext": {"creator": {"groupId": "7000001"}, "assetPrivacy": "OpenUse"}
        })
    );
    assert!(body.contains("name=\"fileContent\"; filename=\"logo.png\"\r\nContent-Type: image/png"));
    assert!(body.contains("PNG-fake-image"));

    // The key is restricted to the group, so a user-owned upload is refused up front.
    let user_upload = CreateAssetRequest::new(AssetType::Image, "x", "", Creator::User(5));
    let error = client
        .create_asset(&user_upload, &png("x.png"))
        .await
        .expect_err("user target not covered");
    assert!(
        error.to_string().contains(
            "uploading an asset needs an API key with scopes asset:read and asset:write for user 5"
        ),
        "{error}"
    );
    // Unsupported file types never reach Roblox.
    let error = client
        .create_asset(&request, &FileContent::new("notes.txt", vec![0u8]))
        .await
        .expect_err("unsupported type");
    assert!(matches!(error, ApiError::InvalidInput(_)));
}

#[tokio::test]
async fn asset_get_update_archive_restore() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("GET"))
        .and(path("/apis/assets/v1/assets/2"))
        .and(query_param("readMask", "icon,previews"))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"path": "assets/2", "assetId": "2", "icon": "assets/10",
                   "previews": [{"asset": "assets/11", "altText": "one"}, {"asset": "assets/12"}]}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/apis/assets/v1/assets/2"))
        .and(query_param("updateMask", "icon"))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"path": "operations/a", "done": true,
                   "response": {"path": "assets/2", "icon": "assets/55"}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/apis/assets/v1/assets/2"))
        .and(query_param("updateMask", "previews"))
        .respond_with(json_response(200, json!({"path": "operations/b"})))
        .expect(1)
        .mount(&server)
        .await;
    // The metadata update above was not done yet: it is polled like an upload.
    Mock::given(method("GET"))
        .and(path("/apis/assets/v1/operations/b"))
        .respond_with(json_response(
            200,
            json!({"done": true, "response": {"path": "assets/2",
                   "previews": [{"asset": "assets/12"}, {"asset": "assets/11", "altText": "one"}]}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/apis/assets/v1/assets/2"))
        .and(query_param("updateMask", "displayName,description"))
        .respond_with(json_response(200, json!({"done": true})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/apis/assets/v1/assets/30"))
        .and(query_param_is_missing("updateMask"))
        .respond_with(json_response(
            200,
            json!({"done": true, "response": {"path": "assets/30", "revisionId": "4"}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/apis/assets/v1/assets/30:archive"))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"path": "assets/30", "state": "Archived"}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/apis/assets/v1/assets/30:restore"))
        .respond_with(json_response(
            200,
            json!({"path": "assets/30", "state": "Active"}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, key_only());
    let owner = ScopeTarget::Group(1);

    let place_asset = client
        .get_asset(2, &["icon", "previews"], owner)
        .await
        .expect("get");
    assert_eq!(place_asset.icon_asset_id(), Some(10));
    assert_eq!(place_asset.previews.len(), 2);

    let with_icon = client
        .set_place_icon(2, Some(55), owner)
        .await
        .expect("icon");
    assert_eq!(with_icon.icon_asset_id(), Some(55));

    let previews = [
        AssetPreview::new(12, None),
        AssetPreview::new(11, Some("one".to_owned())),
    ];
    let with_previews = client
        .set_place_previews(2, &previews, owner)
        .await
        .expect("previews");
    assert_eq!(with_previews.previews[0].asset_id(), Some(12));

    client
        .update_asset_metadata(
            2,
            &AssetMetadataUpdate {
                display_name: Some("Name".to_owned()),
                description: Some("Desc".to_owned()),
                ..AssetMetadataUpdate::default()
            },
            owner,
        )
        .await
        .expect("metadata");

    let updated = client
        .update_asset_content(30, &FileContent::new("tree.fbx", b"FBX".to_vec()), owner)
        .await
        .expect("content");
    assert_eq!(updated.revision(), Some(4));

    assert_eq!(
        client
            .archive_asset(30, owner)
            .await
            .expect("archive")
            .state,
        Some("Archived".to_owned())
    );
    assert_eq!(
        client
            .restore_asset(30, owner)
            .await
            .expect("restore")
            .state,
        Some("Active".to_owned())
    );

    let patches: Vec<_> = requests_to(&server, "/assets/v1/assets/2").await;
    let icon_patch = patches
        .iter()
        .find(|r| query(r, "updateMask").as_deref() == Some("icon"))
        .expect("icon patch");
    assert_eq!(
        json_part(icon_patch, "request"),
        json!({"assetId": "2", "icon": "assets/55"})
    );
    assert!(!has_part(icon_patch, "fileContent"));
    let previews_patch = patches
        .iter()
        .find(|r| query(r, "updateMask").as_deref() == Some("previews"))
        .expect("previews patch");
    assert_eq!(
        json_part(previews_patch, "request"),
        json!({"assetId": "2", "previews": [
            {"asset": "assets/12"}, {"asset": "assets/11", "altText": "one"}]})
    );
    let content_patch = &requests_to(&server, "/assets/v1/assets/30").await[0];
    assert_eq!(
        json_part(content_patch, "request"),
        json!({"assetId": "30"})
    );
    assert!(body_text(content_patch)
        .contains("name=\"fileContent\"; filename=\"tree.fbx\"\r\nContent-Type: model/fbx"));
}

#[tokio::test]
async fn asset_permissions_grant_shape_errors_and_cookie_route() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    let grant_body = |ids: &[u64]| {
        json!({
            "subjectType": "Universe", "subjectId": "123", "action": "Use",
            "requests": ids.iter().map(|id| json!({"assetId": id, "grantToDependencies": false})).collect::<Vec<_>>()
        })
    };
    Mock::given(method("PATCH"))
        .and(path("/apis/asset-permissions-api/v1/assets/permissions"))
        .and(body_json(grant_body(&[5, 6])))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"successAssetIds": [5, 6], "errors": null}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/apis/asset-permissions-api/v1/assets/permissions"))
        .and(body_json(grant_body(&[7])))
        .respond_with(json_response(
            200,
            json!({"successAssetIds": [], "errors": [{"assetId": 7, "code": "AssetNotFound"}]}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, key_only());
    client
        .grant_asset_permissions(123, &[5, 6])
        .await
        .expect("grant");
    client
        .grant_asset_permissions(123, &[])
        .await
        .expect("nothing to do");
    let error = client
        .grant_asset_permissions(123, &[7])
        .await
        .expect_err("per-asset error");
    assert_eq!(
        error.to_string(),
        "granting experience 123 permission to use assets failed: asset 7: AssetNotFound"
    );

    // Without the scope the same URL is used with the cookie.
    let cookie_server = MockServer::start().await;
    Mock::given(method("PATCH"))
        .and(path("/apis/asset-permissions-api/v1/assets/permissions"))
        .and(with_cookie)
        .respond_with(json_response(200, json!({"successAssetIds": [5]})))
        .expect(1)
        .mount(&cookie_server)
        .await;
    common::client(&cookie_server, cookie_only())
        .grant_asset_permissions(123, &[5])
        .await
        .expect("grant with cookie");
}

#[tokio::test]
async fn experience_icon_via_api_key_uploads_then_patches_the_start_place() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("POST"))
        .and(path("/apis/assets/v1/assets"))
        .respond_with(json_response(
            200,
            json!({"done": true, "response": {"assetId": "4242"}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/apis/assets/v1/assets/2"))
        .and(query_param("updateMask", "icon"))
        .respond_with(json_response(200, json!({"done": true})))
        .expect(1)
        .mount(&server)
        .await;

    // A cookie is present but must not be used: the key has the scopes.
    let icon_id = client(&server, both())
        .set_experience_icon(1, 2, Creator::Group(9), "Game icon", &png("icon.png"))
        .await
        .expect("icon");
    assert_eq!(icon_id, 4242);

    let upload = &requests_to(&server, "/assets/v1/assets").await[0];
    let request = json_part(upload, "request");
    assert_eq!(request["assetType"], "Image");
    assert_eq!(request["displayName"], "Game icon");
    assert_eq!(request["creationContext"]["assetPrivacy"], "OpenUse");
    let patch = &requests_to(&server, "/assets/v1/assets/2").await[0];
    assert_eq!(
        json_part(patch, "request"),
        json!({"assetId": "2", "icon": "assets/4242"})
    );
}

#[tokio::test]
async fn experience_icon_and_thumbnails_via_cookie() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/publish/v1/games/1/icon"))
        .and(with_cookie)
        .respond_with(json_response(200, json!({"targetId": 31})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/publish/v1/games/1/thumbnail/image"))
        .and(with_cookie)
        .respond_with(json_response(200, json!({"targetId": 41})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/games/v1/games/1/media"))
        .and(without_credentials)
        // The order / delete endpoints take the media `id`, not the `imageId`.
        .respond_with(json_response(
            200,
            json!({"data": [
                {"id": 40, "assetTypeId": 1, "assetType": "Image", "imageId": 9040, "approved": true, "altText": null},
                {"id": 41, "assetTypeId": 1, "assetType": "Image", "imageId": 9041, "approved": false},
                {"id": 39, "assetTypeId": 1, "assetType": "Image", "imageId": 9039, "approved": true}
            ]}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/develop/v1/universes/1/thumbnails/39"))
        .and(with_cookie)
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/develop/v1/universes/1/thumbnails/order"))
        .and(body_json(json!({"thumbnailIds": [41, 40]})))
        .and(with_cookie)
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/www/places/icons/remove-icon"))
        .and(header("content-type", "application/x-www-form-urlencoded"))
        .and(with_cookie)
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, cookie_only());
    let owner = Creator::User(7);
    assert_eq!(
        client
            .set_experience_icon(1, 2, owner, "icon", &png("icon.png"))
            .await
            .expect("icon"),
        31
    );
    assert_eq!(
        client
            .upload_experience_thumbnail(1, owner, "thumb", &png("t.jpg"))
            .await
            .expect("thumbnail"),
        41
    );
    client
        .set_experience_thumbnails(
            1,
            2,
            owner,
            &[AssetPreview::new(41, None), AssetPreview::new(40, None)],
        )
        .await
        .expect("thumbnails");
    client
        .remove_experience_icon_legacy(2, 31)
        .await
        .expect("remove icon");

    let upload = &requests_to(&server, "/thumbnail/image").await[0];
    assert!(body_text(upload)
        .contains("name=\"request.files\"; filename=\"t.jpg\"\r\nContent-Type: image/jpeg"));
    let remove = &requests_to(&server, "/remove-icon").await[0];
    assert_eq!(body_text(remove), "placeId=2&placeIconId=31");
}

// ====================================================================== game passes

#[tokio::test]
async fn game_pass_create_update_get() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("POST"))
        .and(path("/apis/game-passes/v1/universes/1/game-passes"))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"gamePassId": 3, "name": "VIP", "description": "Perks", "isForSale": true,
                   "iconAssetId": 4, "priceInformation": {"defaultPriceInRobux": 499, "enabledFeatures": []}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/apis/game-passes/v1/universes/1/game-passes/3"))
        .and(with_api_key)
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(
            "/apis/game-passes/v1/universes/1/game-passes/3/creator",
        ))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"gamePassId": 3, "name": "VIP", "isForSale": false}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, key_only());
    let created = client
        .create_game_pass(
            1,
            &GamePassWrite {
                name: Some("VIP".to_owned()),
                description: Some("Perks".to_owned()),
                is_for_sale: Some(true),
                price: Some(499),
                icon: Some(png("vip.png")),
                ..GamePassWrite::default()
            },
        )
        .await
        .expect("create");
    assert_eq!(created.game_pass_id, 3);
    assert_eq!(created.icon_asset_id, Some(4));
    assert_eq!(created.price(), Some(499));

    client
        .update_game_pass(
            1,
            3,
            &GamePassWrite {
                is_for_sale: Some(false),
                ..GamePassWrite::default()
            },
        )
        .await
        .expect("update answers 204");
    // An update with nothing to change sends nothing.
    client
        .update_game_pass(1, 3, &GamePassWrite::default())
        .await
        .expect("no-op");
    assert!(!client.get_game_pass(1, 3).await.expect("get").is_for_sale);

    let create = &requests_to(&server, "/game-passes").await[0];
    assert_eq!(part_value(create, "name").as_deref(), Some("VIP"));
    assert_eq!(part_value(create, "description").as_deref(), Some("Perks"));
    assert_eq!(part_value(create, "isForSale").as_deref(), Some("true"));
    assert_eq!(part_value(create, "price").as_deref(), Some("499"));
    assert!(body_text(create)
        .contains("name=\"imageFile\"; filename=\"vip.png\"\r\nContent-Type: image/png"));
    let update = &requests_to(&server, "/game-passes/3").await[0];
    assert_eq!(part_value(update, "isForSale").as_deref(), Some("false"));
    assert!(!has_part(update, "name") && !has_part(update, "imageFile"));

    let error = client
        .create_game_pass(1, &GamePassWrite::default())
        .await
        .expect_err("name required");
    assert!(matches!(error, ApiError::InvalidInput(_)));
}

#[tokio::test]
async fn game_passes_are_listed_to_the_last_page_with_the_cookie() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/apis/game-passes/v1/universes/1/game-passes/creator"))
        .and(query_param("pageSize", "50"))
        .and(query_param_is_missing("pageToken"))
        .and(with_cookie)
        .respond_with(json_response(
            200,
            json!({"gamePasses": [{"gamePassId": 1, "name": "A"}, {"gamePassId": 2, "name": "B"}],
                   "nextPageToken": "t2"}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/apis/game-passes/v1/universes/1/game-passes/creator"))
        .and(query_param("pageToken", "t2"))
        .and(with_cookie)
        .respond_with(json_response(
            200,
            json!({"gamePasses": [{"gamePassId": 3, "name": "C"}], "nextPageToken": null}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let passes = client(&server, cookie_only())
        .list_game_passes(1)
        .await
        .expect("list");
    assert_eq!(
        passes.iter().map(|p| p.game_pass_id).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
}

// ====================================================================== developer products

#[tokio::test]
async fn developer_product_create_update_get_list() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    let base = "/apis/developer-products/v2/universes/1/developer-products";
    Mock::given(method("POST"))
        .and(path(base))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"productId": 5, "name": "100 Gems", "description": "Shiny", "universeId": 1,
                   "isForSale": true, "iconImageAssetId": 6,
                   "priceInformation": {"defaultPriceInRobux": 99}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path(format!("{base}/5")))
        .and(with_api_key)
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/5/creator")))
        .respond_with(json_response(
            200,
            json!({"productId": 5, "name": "100 Gems"}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/creator")))
        .and(query_param_is_missing("pageToken"))
        .respond_with(json_response(
            200,
            json!({"developerProducts": [{"productId": 5, "name": "100 Gems"}], "nextPageToken": "next"}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/creator")))
        .and(query_param("pageToken", "next"))
        .respond_with(json_response(
            200,
            json!({"developerProducts": [{"productId": 8, "name": "500 Gems"}], "nextPageToken": ""}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, key_only());
    let created = client
        .create_developer_product(
            1,
            &DeveloperProductWrite {
                name: Some("100 Gems".to_owned()),
                description: Some("Shiny".to_owned()),
                is_for_sale: Some(true),
                price: Some(99),
                icon: Some(png("gems.png")),
                ..DeveloperProductWrite::default()
            },
        )
        .await
        .expect("create");
    assert_eq!(created.product_id, 5);
    assert_eq!(created.icon_image_asset_id, Some(6));
    assert_eq!(created.price(), Some(99));

    client
        .update_developer_product(
            1,
            5,
            &DeveloperProductWrite {
                name: Some("zzz_DEPRECATED_100 Gems".to_owned()),
                is_for_sale: Some(false),
                ..DeveloperProductWrite::default()
            },
        )
        .await
        .expect("update answers 204");
    assert_eq!(
        client.get_developer_product(1, 5).await.expect("get").name,
        "100 Gems"
    );
    let all = client.list_developer_products(1).await.expect("list");
    assert_eq!(
        all.iter().map(|p| p.product_id).collect::<Vec<_>>(),
        vec![5, 8]
    );

    let posts = requests_to(&server, "/developer-products").await;
    assert_eq!(part_value(&posts[0], "name").as_deref(), Some("100 Gems"));
    assert_eq!(part_value(&posts[0], "price").as_deref(), Some("99"));
    assert_eq!(part_value(&posts[0], "isForSale").as_deref(), Some("true"));
    assert!(has_part(&posts[0], "imageFile"));
    let update = &requests_to(&server, "/developer-products/5").await[0];
    assert_eq!(
        part_value(update, "name").as_deref(),
        Some("zzz_DEPRECATED_100 Gems")
    );
    assert_eq!(part_value(update, "isForSale").as_deref(), Some("false"));
    assert!(!has_part(update, "price"));
}

// ====================================================================== badges

#[tokio::test]
async fn badge_public_reads_and_pagination() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/badges/v1/universes/1/free-badges-quota"))
        .and(without_credentials)
        .respond_with(ResponseTemplate::new(200).set_body_string("5"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/badges/v1/badges/9"))
        .and(without_credentials)
        .respond_with(json_response(
            200,
            json!({"id": 9, "name": "Welcome", "description": "Hi", "enabled": true,
                   "iconImageId": 77, "awardingUniverse": {"id": 1, "name": "Game", "rootPlaceId": 2}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/badges/v1/universes/1/badges"))
        .and(query_param("limit", "100"))
        .and(query_param("sortOrder", "Asc"))
        .and(query_param_is_missing("cursor"))
        .respond_with(json_response(
            200,
            json!({"previousPageCursor": null, "nextPageCursor": "b2",
                   "data": [{"id": 9, "name": "Welcome", "enabled": true}]}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/badges/v1/universes/1/badges"))
        .and(query_param("cursor", "b2"))
        .respond_with(json_response(
            200,
            json!({"previousPageCursor": "b1", "nextPageCursor": null,
                   "data": [{"id": 10, "name": "Winner", "enabled": false}]}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    // Credentials are configured but must not be sent to public endpoints.
    let client = client(&server, both());
    assert_eq!(client.get_free_badge_quota(1).await.expect("quota"), 5);
    let badge = client.get_badge(9).await.expect("get");
    assert_eq!((badge.id, badge.icon_image_id), (9, Some(77)));
    let all = client.list_badges(1).await.expect("list");
    assert_eq!(all.iter().map(|b| b.id).collect::<Vec<_>>(), vec![9, 10]);
    assert!(!all[1].enabled);
    assert!(requests_to(&server, "/introspect").await.is_empty());
}

fn badge_request() -> CreateBadgeRequest {
    CreateBadgeRequest {
        name: "Welcome".to_owned(),
        description: "Joined the game".to_owned(),
        payment_source: PaymentSource::Group,
        expected_cost: 0,
        enabled: Some(true),
        icon: Some(png("badge.png")),
    }
}

#[tokio::test]
async fn badge_writes_via_api_key_use_the_legacy_proxies() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    Mock::given(method("POST"))
        .and(path("/apis/legacy-badges/v1/universes/1/badges"))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"id": 9, "name": "Welcome", "description": "Joined the game", "enabled": true,
                   "iconImageId": 77}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/apis/legacy-badges/v1/badges/9"))
        .and(body_json(json!({"name": "Welcome!", "enabled": false})))
        .and(with_api_key)
        .respond_with(json_response(200, json!({})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/apis/legacy-publish/v1/badges/9/icon"))
        .and(with_api_key)
        .respond_with(json_response(200, json!({"targetId": 78})))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, both());
    let badge = client
        .create_badge(1, &badge_request())
        .await
        .expect("create");
    assert_eq!((badge.id, badge.icon_image_id), (9, Some(77)));
    client
        .update_badge(
            1,
            9,
            &UpdateBadgeRequest {
                name: Some("Welcome!".to_owned()),
                description: None,
                enabled: Some(false),
            },
        )
        .await
        .expect("update");
    assert_eq!(
        client
            .update_badge_icon(1, 9, &png("new.png"))
            .await
            .expect("icon"),
        78
    );

    // Un-prefixed part names and an integer payment source, as the spec documents.
    let create = &requests_to(&server, "/universes/1/badges").await[0];
    assert_eq!(part_value(create, "name").as_deref(), Some("Welcome"));
    assert_eq!(
        part_value(create, "description").as_deref(),
        Some("Joined the game")
    );
    assert_eq!(
        part_value(create, "paymentSourceType").as_deref(),
        Some("2")
    );
    assert_eq!(part_value(create, "expectedCost").as_deref(), Some("0"));
    assert_eq!(part_value(create, "isActive").as_deref(), Some("true"));
    assert!(body_text(create).contains("name=\"files\"; filename=\"badge.png\""));
    assert!(!has_part(create, "request.name"));
    let icon = &requests_to(&server, "/badges/9/icon").await[0];
    assert!(body_text(icon).contains("name=\"Files\"; filename=\"new.png\""));
}

#[tokio::test]
async fn badge_writes_via_cookie_use_the_legacy_hosts() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/badges/v1/universes/1/badges"))
        .and(with_cookie)
        .respond_with(json_response(200, json!({"id": 9, "name": "Welcome"})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path("/badges/v1/badges/9"))
        .and(body_json(json!({"description": "New text"})))
        .and(with_cookie)
        .respond_with(json_response(200, json!({})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/publish/v1/badges/9/icon"))
        .and(with_cookie)
        .respond_with(json_response(200, json!({"targetId": 79})))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, cookie_only());
    let mut request = badge_request();
    request.payment_source = PaymentSource::User;
    request.expected_cost = 100;
    assert_eq!(
        client.create_badge(1, &request).await.expect("create").id,
        9
    );
    client
        .update_badge(
            1,
            9,
            &UpdateBadgeRequest {
                description: Some("New text".to_owned()),
                ..UpdateBadgeRequest::default()
            },
        )
        .await
        .expect("update");
    assert_eq!(
        client
            .update_badge_icon(1, 9, &png("new.png"))
            .await
            .expect("icon"),
        79
    );

    // `request.`-prefixed part names and a named payment source, as Mantle sends.
    let create = &requests_to(&server, "/universes/1/badges").await[0];
    assert_eq!(
        part_value(create, "request.name").as_deref(),
        Some("Welcome")
    );
    assert_eq!(
        part_value(create, "request.paymentSourceType").as_deref(),
        Some("User")
    );
    assert_eq!(
        part_value(create, "request.expectedCost").as_deref(),
        Some("100")
    );
    assert!(body_text(create).contains("name=\"request.files\"; filename=\"badge.png\""));
    let icon = &requests_to(&server, "/badges/9/icon").await[0];
    assert!(body_text(icon).contains("name=\"request.files\"; filename=\"new.png\""));
}

// ====================================================================== notifications

#[tokio::test]
async fn notification_strings_crud_and_pagination() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    let base = "/apis/notifications/v1/developer-configuration";
    Mock::given(method("POST"))
        .and(path(format!("{base}/create-notification")))
        .and(body_json(json!({
            "universeId": 1, "name": "Invite", "content": "{displayName} invited you"
        })))
        .and(with_api_key)
        .respond_with(json_response(200, json!({"id": "abc-123"})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/update-notification")))
        .and(body_json(json!({"id": "abc-123", "content": "new text"})))
        .and(with_api_key)
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/archive-notification")))
        .and(body_json(json!({"id": "abc-123"})))
        .and(with_api_key)
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/experience-notification")))
        .and(query_param("Id", "abc-123"))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"id": "abc-123", "name": "Invite", "content": "new text"}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/experience-notifications-list")))
        .and(query_param("UniverseId", "1"))
        .and(query_param("Count", "100"))
        .and(query_param_is_missing("Cursor"))
        .respond_with(json_response(
            200,
            json!({"notificationStringConfigs": [{"id": "a", "name": "A", "content": "x"}],
                   "previousPageCursor": null, "nextPageCursor": "n2"}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    // The last page ends with an empty-string cursor, which Roblox really sends.
    Mock::given(method("GET"))
        .and(path(format!("{base}/experience-notifications-list")))
        .and(query_param("Cursor", "n2"))
        .respond_with(json_response(
            200,
            json!({"notificationStringConfigs": [{"id": "b", "name": "B", "content": "y"}],
                   "previousPageCursor": "n1", "nextPageCursor": ""}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, key_only());
    let id = client
        .create_notification(1, "Invite", "{displayName} invited you")
        .await
        .expect("create");
    assert_eq!(id, "abc-123");
    client
        .update_notification(1, &id, None, Some("new text"))
        .await
        .expect("update");
    assert_eq!(
        client.get_notification(1, &id).await.expect("get").content,
        "new text"
    );
    client.archive_notification(1, &id).await.expect("archive");
    let all = client.list_notifications(1).await.expect("list");
    assert_eq!(
        all.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
        vec!["a", "b"]
    );
}

// ====================================================================== asset aliases

#[tokio::test]
async fn asset_aliases_use_query_parameters_and_the_cookie() {
    let server = MockServer::start().await;
    let base = "/apis/content-aliases-api/v1/universes";
    Mock::given(method("POST"))
        .and(path(format!("{base}/create-alias")))
        .and(query_param("universeId", "1"))
        .and(query_param("name", "Images/logo"))
        .and(query_param("type", "1"))
        .and(query_param("targetId", "900"))
        .and(header("content-length", "0"))
        .and(with_cookie)
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/update-alias")))
        .and(query_param("universeId", "1"))
        .and(query_param("oldName", "Images/logo"))
        .and(query_param("name", "Images/brand"))
        .and(query_param("type", "1"))
        .and(query_param("targetId", "901"))
        .and(with_cookie)
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/delete-alias")))
        .and(query_param("universeId", "1"))
        .and(query_param("name", "Images/brand"))
        .and(with_cookie)
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/get-aliases")))
        .and(query_param("universeId", "1"))
        .and(query_param("page", "1"))
        .and(with_cookie)
        .respond_with(json_response(
            200,
            json!({"Aliases": [{"Name": "Images/a", "TargetId": 1, "Asset": {"TypeId": 1}}],
                   "FinalPage": false}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/get-aliases")))
        .and(query_param("page", "2"))
        .respond_with(json_response(
            200,
            json!({"Aliases": [{"Name": "Images/b", "TargetId": 2}], "FinalPage": true}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    // An API key is configured too; it is irrelevant for this cookie-only API.
    let client = client(&server, both());
    client
        .create_asset_alias(1, 900, "Images/logo")
        .await
        .expect("create");
    client
        .update_asset_alias(1, 901, "Images/logo", "Images/brand")
        .await
        .expect("update");
    client
        .delete_asset_alias(1, "Images/brand")
        .await
        .expect("delete");
    let aliases = client.list_asset_aliases(1).await.expect("list");
    assert_eq!(
        aliases
            .iter()
            .map(|a| (a.name.as_str(), a.target_id))
            .collect::<Vec<_>>(),
        vec![("Images/a", Some(1)), ("Images/b", Some(2))]
    );
    assert!(requests_to(&server, "/introspect").await.is_empty());
}

// ====================================================================== creator configs

#[tokio::test]
async fn creator_configs_draft_and_publish_flow() {
    let server = MockServer::start().await;
    mount_full_key(&server).await;
    let base =
        "/apis/creator-configs-public-api/v1/configs/universes/1/repositories/InExperienceConfig";
    Mock::given(method("GET"))
        .and(path(base))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"metadata": {"configVersion": 3}, "entries": {"economy": {"rate": 1}, "motd": "hi"}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{base}/draft")))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"draftHash": "h0", "entries": {"motd": {"value": "hello", "description": "greeting"}}}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path(format!("{base}/draft")))
        .and(body_json(
            json!({"draftHash": "h0", "entries": {"motd": "hey", "old": null}}),
        ))
        .and(with_api_key)
        .respond_with(json_response(200, json!({"draftHash": "h1"})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path(format!("{base}/draft:overwrite")))
        .and(body_json(
            json!({"draftHash": "h1", "entries": {"economy": {"rate": 2}}}),
        ))
        .and(with_api_key)
        .respond_with(json_response(200, json!({"draftHash": "h2"})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("{base}/draft")))
        .and(body_json(json!({"draftHash": "h2"})))
        .and(with_api_key)
        .respond_with(json_response(200, json!({"draftHash": "h3"})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{base}/publish")))
        .and(body_json(json!({
            "draftHash": "h3", "message": "neomantle deploy", "deploymentStrategy": "Immediate"
        })))
        .and(with_api_key)
        .respond_with(json_response(200, json!({"configVersion": 4})))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, key_only());
    let repo = IN_EXPERIENCE_CONFIG;
    let published = client.get_config(1, repo).await.expect("get");
    assert_eq!(published.metadata.config_version, Some(3));
    assert_eq!(published.entries["economy"], json!({"rate": 1}));

    let draft = client.get_config_draft(1, repo).await.expect("draft");
    assert_eq!(draft.draft_hash.as_deref(), Some("h0"));
    assert_eq!(draft.entry("motd").map(|e| e.value), Some(json!("hello")));

    let mut entries = serde_json::Map::new();
    entries.insert("motd".to_owned(), json!("hey"));
    entries.insert("old".to_owned(), Value::Null);
    let hash = client
        .patch_config_draft(
            1,
            repo,
            &ConfigDraftUpdate {
                draft_hash: draft.draft_hash.clone(),
                entries: Some(entries),
                conditional_rules: None,
            },
        )
        .await
        .expect("patch");
    assert_eq!(hash.as_deref(), Some("h1"));

    let mut entries = serde_json::Map::new();
    entries.insert("economy".to_owned(), json!({"rate": 2}));
    let hash = client
        .overwrite_config_draft(
            1,
            repo,
            &ConfigDraftUpdate {
                draft_hash: hash,
                entries: Some(entries),
                conditional_rules: None,
            },
        )
        .await
        .expect("overwrite");
    assert_eq!(hash.as_deref(), Some("h2"));

    let hash = client
        .reset_config_draft(1, repo, hash.as_deref())
        .await
        .expect("reset");
    assert_eq!(hash.as_deref(), Some("h3"));

    let version = client
        .publish_config(
            1,
            repo,
            &PublishConfigRequest {
                draft_hash: hash,
                message: Some("neomantle deploy".to_owned()),
                deployment_strategy: DeploymentStrategy::Immediate,
            },
        )
        .await
        .expect("publish");
    assert_eq!(version, Some(4));
}

// ====================================================================== secrets

#[tokio::test]
async fn secrets_crud_and_pagination() {
    use base64::Engine;
    let engine = base64::engine::general_purpose::STANDARD;
    let secret_key = crypto_box::SecretKey::generate(&mut crypto_box::aead::OsRng);
    let public_b64 = engine.encode(secret_key.public_key().as_bytes());

    let server = MockServer::start().await;
    mount_full_key(&server).await;
    let base = "/apis/cloud/v2/universes/1/secrets";
    Mock::given(method("GET"))
        .and(path(format!("{base}/public-key")))
        .and(with_api_key)
        .respond_with(json_response(
            200,
            json!({"secret": public_b64, "key_id": "key-7"}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(base))
        .and(with_api_key)
        .respond_with(json_response(
            201,
            json!({"id": "MATCHMAKER_TOKEN", "key_id": "key-7", "domain": "*.example.com",
                   "create_time": "t", "update_time": "t"}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path(format!("{base}/MATCHMAKER_TOKEN")))
        .and(with_api_key)
        .respond_with(json_response(200, json!({})))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path(format!("{base}/MATCHMAKER_TOKEN")))
        .and(with_api_key)
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(base))
        .and(query_param("limit", "500"))
        .and(query_param_is_missing("cursor"))
        .respond_with(json_response(
            200,
            json!({"secrets": [{"id": "A", "key_id": "key-7", "domain": "*"}],
                   "nextPageCursor": "s2", "previousPageCursor": null}),
        ))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(base))
        .and(query_param("cursor", "s2"))
        .respond_with(json_response(
            200,
            json!({"secrets": [{"id": "B", "key_id": "key-7", "domain": null}],
                   "nextPageCursor": null, "previousPageCursor": "s1"}),
        ))
        .expect(1)
        .mount(&server)
        .await;

    let client = client(&server, key_only());
    let key = client.get_secrets_public_key(1).await.expect("public key");
    assert_eq!(key.key_id, "key-7");

    let sealed = secrets::seal(&key.public_key, b"hunter2").expect("seal");
    let created = client
        .create_secret(
            1,
            "MATCHMAKER_TOKEN",
            &sealed,
            &key.key_id,
            Some("*.example.com"),
        )
        .await
        .expect("create answers 201");
    assert_eq!(created.id, "MATCHMAKER_TOKEN");
    assert_eq!(created.domain.as_deref(), Some("*.example.com"));

    let resealed = secrets::seal(&key.public_key, b"hunter3").expect("seal");
    let updated = client
        .update_secret(1, "MATCHMAKER_TOKEN", &resealed, &key.key_id, None)
        .await
        .expect("update");
    assert_eq!(updated.id, "MATCHMAKER_TOKEN");

    let all = client.list_secrets(1).await.expect("list");
    assert_eq!(
        all.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        vec!["A", "B"]
    );
    client
        .delete_secret(1, "MATCHMAKER_TOKEN")
        .await
        .expect("delete");

    // What went over the wire is ciphertext the universe's private key can open.
    let post = requests_to(&server, "/secrets").await;
    let body: Value = serde_json::from_slice(&post[0].body).expect("create body");
    assert_eq!(body["id"], "MATCHMAKER_TOKEN");
    assert_eq!(body["key_id"], "key-7");
    assert_eq!(body["domain"], "*.example.com");
    let ciphertext = engine
        .decode(body["secret"].as_str().expect("secret is a string"))
        .expect("base64");
    assert_eq!(secret_key.unseal(&ciphertext).expect("unseal"), b"hunter2");
    assert!(!body_text(&post[0]).contains("hunter2"));

    let patch = &requests_to(&server, "/secrets/MATCHMAKER_TOKEN").await[0];
    let body: Value = serde_json::from_slice(&patch.body).expect("update body");
    assert!(body.get("id").is_none() && body.get("domain").is_none());
    assert_eq!(body["key_id"], "key-7");
}
