//! The desired resource graph: which resources are emitted, their ids, dependencies and inputs.

use neomantle_config::types::*;
use neomantle_config::{build_desired, sha256_hex, ConfigError, ConfigProblem};
use neomantle_core::{kinds, ResourceSpec};
use pretty_assertions::assert_eq;
use serde_json::{json, Value};

use crate::{ids, no_env, spec, TestProject};

/// Builds the graph for an experience body and returns the inputs of one resource.
fn inputs_of(project: &TestProject, id: &str) -> Value {
    spec(&project.desired(), id).inputs.clone()
}

fn has(specs: &[ResourceSpec], id: &str) -> bool {
    specs.iter().any(|spec| spec.id == id)
}

/// A project with only a start place and the given `configuration` body (six-space indent).
fn with_configuration(body: &str) -> TestProject {
    TestProject::with_experience(&format!(
        "    places: {{ start: {{}} }}\n    configuration:\n{body}"
    ))
}

#[test]
fn unset_means_unmanaged() {
    let project =
        TestProject::with_experience("    places:\n      start:\n        file: game.rbxl\n")
            .file("game.rbxl", b"place bytes");
    let specs = project.desired();

    assert_eq!(
        specs,
        vec![
            ResourceSpec {
                id: "experience_singleton".to_owned(),
                kind: "experience".to_owned(),
                inputs: json!({}),
                depends_on: vec![],
                order_after: vec![],
            },
            ResourceSpec {
                id: "place_start".to_owned(),
                kind: "place".to_owned(),
                inputs: json!({ "isStart": true }),
                depends_on: vec!["experience_singleton".to_owned()],
                order_after: vec![],
            },
            ResourceSpec {
                id: "placeFile_start".to_owned(),
                kind: "placeFile".to_owned(),
                inputs: json!({
                    "filePath": "game.rbxl",
                    "fileHash": sha256_hex(b"place bytes"),
                    "versionType": "published",
                }),
                depends_on: vec!["experience_singleton".to_owned(), "place_start".to_owned()],
                order_after: vec![],
            },
        ]
    );
}

#[test]
fn empty_blocks_emit_nothing() {
    let project = TestProject::with_experience(
        r#"    places:
      start:
        configuration: {}
    configuration:
      avatarScaleConstraints: {}
      avatarAssetOverrides: {}
"#,
    );
    assert_eq!(
        ids(&project.desired()),
        ["experience_singleton", "place_start"]
    );
}

const REPRESENTATIVE: &str = r#"
owner: { group: 7000001 }
environments:
  - label: dev
    targetNamePrefix: environmentLabel
target:
  experience:
    configuration:
      genre: naval
      playableDevices: [computer, phone]
      playability: friends
      privateServers: free
      paidAccess: disabled
    places:
      start:
        file: build/game.rbxl
        configuration:
          name: Pirate Wars
          maxPlayerCount: 20
          serverFill: maximum
      battle:
        file: build/battle.rbxl
        configuration:
          name: Battle
      arena:
        file: build/arena.rbxl
        configuration:
          allowCopying: false
      lobby: {}
    icon: marketing/icon.png
    thumbnails:
      - marketing/thumb1.png
      - { file: marketing/thumb2.png, altText: Ships }
    socialLinks:
      - { title: Discord, url: "https://discord.gg/pirates" }
    products:
      gems100: { name: 100 Gems, price: 99, icon: marketing/gems.png }
    passes:
      vip: { name: VIP, price: 499 }
    badges:
      welcome: { name: Welcome, icon: marketing/badge.png }
    assets:
      - assets/*
      - { file: marketing/logo.png, name: logo, alias: true }
    spatialVoice: { enabled: true }
    notifications:
      invite: { content: "{displayName} invited you to {experienceName}" }
    configs:
      entries: { motd: hello }
    secrets:
      MATCHMAKER_TOKEN: { domain: "*.example.com" }
"#;

fn representative() -> TestProject {
    TestProject::new(REPRESENTATIVE).files(&[
        "build/game.rbxl",
        "build/battle.rbxl",
        "build/arena.rbxl",
        "marketing/icon.png",
        "marketing/thumb1.png",
        "marketing/thumb2.png",
        "marketing/gems.png",
        "marketing/badge.png",
        "marketing/logo.png",
        "assets/boom.ogg",
        "assets/flag.png",
    ])
}

#[test]
fn golden_graph_ids_and_dependencies() {
    let specs = representative().desired();
    let graph: Vec<(&str, &str, Vec<&str>, Vec<&str>)> = specs
        .iter()
        .map(|spec| {
            (
                spec.id.as_str(),
                spec.kind.as_str(),
                spec.depends_on.iter().map(String::as_str).collect(),
                spec.order_after.iter().map(String::as_str).collect(),
            )
        })
        .collect();

    let e = "experience_singleton";
    let expected: Vec<(&str, &str, Vec<&str>, Vec<&str>)> = vec![
        (e, "experience", vec![], vec![]),
        (
            "experienceSettings_singleton",
            "experienceSettings",
            vec![e],
            vec![],
        ),
        (
            "experienceLegacySettings_singleton",
            "experienceLegacySettings",
            vec![e],
            vec![],
        ),
        ("place_start", "place", vec![e], vec![]),
        (
            "placeSettings_start",
            "placeSettings",
            vec![e, "place_start"],
            vec![],
        ),
        (
            "placeLegacySettings_start",
            "placeLegacySettings",
            vec![e, "place_start"],
            vec![],
        ),
        ("place_arena", "place", vec![e], vec![]),
        (
            "placeLegacySettings_arena",
            "placeLegacySettings",
            vec![e, "place_arena"],
            vec![],
        ),
        ("place_battle", "place", vec![e], vec![]),
        (
            "placeSettings_battle",
            "placeSettings",
            vec![e, "place_battle"],
            vec![],
        ),
        ("place_lobby", "place", vec![e], vec![]),
        (
            "placeFile_arena",
            "placeFile",
            vec![e, "place_arena"],
            vec![],
        ),
        (
            "placeFile_battle",
            "placeFile",
            vec![e, "place_battle"],
            vec![],
        ),
        (
            "placeFile_start",
            "placeFile",
            vec![e, "place_start"],
            vec!["placeFile_arena", "placeFile_battle"],
        ),
        (
            "experienceIcon_singleton",
            "experienceIcon",
            vec![e, "place_start"],
            vec![],
        ),
        (
            "experienceThumbnails_singleton",
            "experienceThumbnails",
            vec![e, "place_start"],
            vec![],
        ),
        ("gamePass_vip", "gamePass", vec![e], vec![]),
        (
            "developerProduct_gems100",
            "developerProduct",
            vec![e],
            vec![],
        ),
        ("badge_welcome", "badge", vec![e], vec![]),
        ("asset_assets/boom.ogg", "asset", vec![], vec![]),
        ("asset_assets/flag.png", "asset", vec![], vec![]),
        ("asset_marketing/logo.png", "asset", vec![], vec![]),
        (
            "assetAlias_marketing/logo.png",
            "assetAlias",
            vec![e, "asset_marketing/logo.png"],
            vec![],
        ),
        ("notification_invite", "notification", vec![e], vec![]),
        ("config_singleton", "config", vec![e], vec![]),
        ("secret_MATCHMAKER_TOKEN", "secret", vec![e], vec![]),
        // Going live (playability: friends) waits for every place file.
        (
            "experienceActivation_singleton",
            "experienceActivation",
            vec![e],
            vec!["placeFile_arena", "placeFile_battle", "placeFile_start"],
        ),
    ];
    assert_eq!(graph, expected);
}

#[test]
fn graph_is_deterministic_and_already_in_dependency_order() {
    let project = representative();
    let specs = project.desired();
    assert_eq!(specs, project.desired());

    let mut seen: Vec<&str> = Vec::new();
    for spec in &specs {
        for dependency in spec.depends_on.iter().chain(&spec.order_after) {
            assert!(
                seen.contains(&dependency.as_str()),
                "`{}` comes before its dependency `{dependency}`",
                spec.id
            );
        }
        assert!(
            !seen.contains(&spec.id.as_str()),
            "duplicate id {}",
            spec.id
        );
        seen.push(&spec.id);
    }
    assert_eq!(specs[0].id, "experience_singleton");
}

#[test]
fn every_kind_is_known_and_its_inputs_parse_back_into_the_typed_struct() {
    let specs = representative().desired();
    for spec in &specs {
        assert!(kinds::ALL.contains(&spec.kind.as_str()), "{}", spec.kind);
        assert!(
            spec.inputs.is_object(),
            "{} inputs must be an object",
            spec.id
        );
        let round_trip = match spec.kind.as_str() {
            kinds::EXPERIENCE => ExperienceInputs::from_value(&spec.inputs).map(|v| v.to_value()),
            kinds::EXPERIENCE_ACTIVATION => {
                ExperienceActivationInputs::from_value(&spec.inputs).map(|v| v.to_value())
            }
            kinds::EXPERIENCE_SETTINGS => {
                ExperienceSettingsInputs::from_value(&spec.inputs).map(|v| v.to_value())
            }
            kinds::EXPERIENCE_LEGACY_SETTINGS => {
                ExperienceLegacySettingsInputs::from_value(&spec.inputs).map(|v| v.to_value())
            }
            kinds::EXPERIENCE_ICON => {
                ExperienceIconInputs::from_value(&spec.inputs).map(|v| v.to_value())
            }
            kinds::EXPERIENCE_THUMBNAILS => {
                ExperienceThumbnailsInputs::from_value(&spec.inputs).map(|v| v.to_value())
            }
            kinds::PLACE => PlaceInputs::from_value(&spec.inputs).map(|v| v.to_value()),
            kinds::PLACE_FILE => PlaceFileInputs::from_value(&spec.inputs).map(|v| v.to_value()),
            kinds::PLACE_SETTINGS => {
                PlaceSettingsInputs::from_value(&spec.inputs).map(|v| v.to_value())
            }
            kinds::PLACE_LEGACY_SETTINGS => {
                PlaceLegacySettingsInputs::from_value(&spec.inputs).map(|v| v.to_value())
            }
            kinds::GAME_PASS => GamePassInputs::from_value(&spec.inputs).map(|v| v.to_value()),
            kinds::DEVELOPER_PRODUCT => {
                DeveloperProductInputs::from_value(&spec.inputs).map(|v| v.to_value())
            }
            kinds::BADGE => BadgeInputs::from_value(&spec.inputs).map(|v| v.to_value()),
            kinds::ASSET => AssetInputs::from_value(&spec.inputs).map(|v| v.to_value()),
            kinds::ASSET_ALIAS => AssetAliasInputs::from_value(&spec.inputs).map(|v| v.to_value()),
            kinds::NOTIFICATION => {
                NotificationInputs::from_value(&spec.inputs).map(|v| v.to_value())
            }
            kinds::CONFIG => ConfigInputs::from_value(&spec.inputs).map(|v| v.to_value()),
            kinds::SECRET => SecretInputs::from_value(&spec.inputs).map(|v| v.to_value()),
            other => panic!("unexpected kind {other}"),
        };
        assert_eq!(round_trip.unwrap(), spec.inputs, "for {}", spec.id);
    }
    // The representative project exercises every kind there is.
    for kind in kinds::ALL {
        assert!(specs.iter().any(|spec| spec.kind == *kind), "no {kind}");
    }
}

#[test]
fn representative_inputs() {
    let project = representative();
    let specs = project.desired();
    let hash = |path: &str| sha256_hex(path.as_bytes());
    let inputs = |id: &str| spec(&specs, id).inputs.clone();

    assert_eq!(
        inputs("experience_singleton"),
        json!({ "groupId": 7000001 })
    );
    assert_eq!(
        inputs("experienceSettings_singleton"),
        json!({
            "desktopEnabled": true,
            "mobileEnabled": true,
            "tabletEnabled": false,
            "consoleEnabled": false,
            "vrEnabled": false,
            "privateServers": { "price": 0 },
            "voiceChatEnabled": true,
            "socialLinks": {
                "discord": { "title": "Discord", "uri": "https://discord.gg/pirates" },
            },
        })
    );
    assert_eq!(
        inputs("experienceLegacySettings_singleton"),
        json!({ "genre": "naval", "paidAccess": "disabled" })
    );
    assert_eq!(
        inputs("experienceActivation_singleton"),
        json!({ "isActive": true, "friendsOnly": true })
    );

    assert_eq!(inputs("place_start"), json!({ "isStart": true }));
    assert_eq!(inputs("place_battle"), json!({ "isStart": false }));
    assert_eq!(
        inputs("placeSettings_start"),
        json!({ "name": "[DEV] Pirate Wars", "maxPlayerCount": 20 })
    );
    assert_eq!(
        inputs("placeLegacySettings_start"),
        json!({ "socialSlotType": "Empty" })
    );
    assert_eq!(
        inputs("placeSettings_battle"),
        json!({ "name": "[DEV] Battle" })
    );
    assert_eq!(
        inputs("placeLegacySettings_arena"),
        json!({ "allowCopying": false })
    );
    assert_eq!(
        inputs("placeFile_battle"),
        json!({
            "filePath": "build/battle.rbxl",
            "fileHash": hash("build/battle.rbxl"),
            "versionType": "published",
        })
    );

    assert_eq!(
        inputs("experienceIcon_singleton"),
        json!({ "filePath": "marketing/icon.png", "fileHash": hash("marketing/icon.png") })
    );
    assert_eq!(
        inputs("experienceThumbnails_singleton"),
        json!({
            "thumbnails": [
                { "filePath": "marketing/thumb1.png", "fileHash": hash("marketing/thumb1.png") },
                {
                    "filePath": "marketing/thumb2.png",
                    "fileHash": hash("marketing/thumb2.png"),
                    "altText": "Ships",
                },
            ],
        })
    );

    // Descriptions and the badge's `enabled` are left out of the config, so they are left out
    // of the inputs: not managed, never sent on an update.
    assert_eq!(
        inputs("gamePass_vip"),
        json!({ "name": "VIP", "price": 499 })
    );
    assert_eq!(
        inputs("developerProduct_gems100"),
        json!({
            "name": "100 Gems",
            "price": 99,
            "iconFilePath": "marketing/gems.png",
            "iconFileHash": hash("marketing/gems.png"),
        })
    );
    assert_eq!(
        inputs("badge_welcome"),
        json!({
            "name": "Welcome",
            "iconFilePath": "marketing/badge.png",
            "iconFileHash": hash("marketing/badge.png"),
        })
    );

    assert_eq!(
        inputs("asset_assets/boom.ogg"),
        json!({
            "filePath": "assets/boom.ogg",
            "fileHash": hash("assets/boom.ogg"),
            "assetType": "audio",
            "name": "boom",
        })
    );
    assert_eq!(
        inputs("asset_marketing/logo.png"),
        json!({
            "filePath": "marketing/logo.png",
            "fileHash": hash("marketing/logo.png"),
            "assetType": "image",
            "name": "logo",
        })
    );
    assert_eq!(
        inputs("assetAlias_marketing/logo.png"),
        json!({ "name": "Images/logo" })
    );

    assert_eq!(
        inputs("notification_invite"),
        json!({ "name": "invite", "content": "{displayName} invited you to {experienceName}" })
    );
    assert_eq!(
        inputs("config_singleton"),
        json!({
            "repository": "InExperienceConfig",
            "mode": "managed",
            "strategy": "immediate",
            "entries": { "motd": "hello" },
        })
    );
    assert_eq!(
        inputs("secret_MATCHMAKER_TOKEN"),
        json!({
            "name": "MATCHMAKER_TOKEN",
            "env": "MATCHMAKER_TOKEN",
            "valueHash": null,
            "domain": "*.example.com",
        })
    );
}

#[test]
fn file_hash_is_lowercase_hex_sha256_of_the_bytes() {
    // SHA-256("abc") from FIPS 180-2.
    let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert_eq!(sha256_hex(b"abc"), abc);

    let project = TestProject::with_experience(
        "    places:\n      start:\n        file: game.rbxl\n      other:\n        file: game.rbxl\n    icon: big.png\n",
    )
    .file("game.rbxl", b"abc")
    .file("big.png", &[7u8; 200_000]);
    assert_eq!(
        neomantle_config::file_hash(&project.path().join("game.rbxl")).unwrap(),
        abc
    );
    let specs = project.desired();
    assert_eq!(
        spec(&specs, "placeFile_start").inputs["fileHash"],
        json!(abc)
    );
    // The same file used by two places gives the same hash.
    assert_eq!(
        spec(&specs, "placeFile_other").inputs["fileHash"],
        json!(abc)
    );
    // Files larger than the read buffer are hashed completely.
    assert_eq!(
        spec(&specs, "experienceIcon_singleton").inputs["fileHash"],
        json!(sha256_hex(&[7u8; 200_000]))
    );
}

#[test]
fn playability_drives_activation_and_friends_only() {
    let cases = [
        ("public", json!({ "isActive": true, "friendsOnly": false })),
        ("friends", json!({ "isActive": true, "friendsOnly": true })),
        // `private` deactivates and leaves friends-only unmanaged.
        ("private", json!({ "isActive": false })),
    ];
    for (playability, activation) in cases {
        let specs = with_configuration(&format!("      playability: {playability}\n")).desired();
        assert_eq!(
            spec(&specs, "experienceActivation_singleton").inputs,
            activation,
            "for {playability}"
        );
        // Playability alone never needs the cookie-only settings resource.
        assert!(
            !has(&specs, "experienceLegacySettings_singleton"),
            "for {playability}"
        );
        assert!(!has(&specs, "experienceSettings_singleton"));
    }

    // Absent playability: no activation resource, and nothing about friends-only anywhere.
    let specs = with_configuration("      genre: all\n").desired();
    assert!(!has(&specs, "experienceActivation_singleton"));
    assert_eq!(
        spec(&specs, "experienceLegacySettings_singleton").inputs,
        json!({ "genre": "all" })
    );
}

#[test]
fn public_playability_alone_emits_no_legacy_settings() {
    let specs = with_configuration("      playability: public\n").desired();
    assert!(!has(&specs, "experienceLegacySettings_singleton"));
    assert!(specs
        .iter()
        .all(|spec| spec.kind != neomantle_core::kinds::EXPERIENCE_LEGACY_SETTINGS));
    assert_eq!(
        spec(&specs, "experienceActivation_singleton").inputs,
        json!({ "isActive": true, "friendsOnly": false })
    );

    // Next to a real cookie-only setting, friends-only still stays on the activation resource.
    let specs = with_configuration("      playability: friends\n      genre: all\n").desired();
    assert_eq!(
        spec(&specs, "experienceLegacySettings_singleton").inputs,
        json!({ "genre": "all" })
    );
    assert_eq!(
        spec(&specs, "experienceActivation_singleton").inputs,
        json!({ "isActive": true, "friendsOnly": true })
    );
}

#[test]
fn target_access_drives_activation_too() {
    let project = |access: &str| {
        TestProject::new(&format!(
            "environments:\n  - label: dev\n    targetAccess: {access}\ntarget:\n  experience:\n    places: {{ start: {{}} }}\n    configuration: {{ playability: private }}\n",
        ))
    };
    let specs = project("public").desired();
    assert_eq!(
        spec(&specs, "experienceActivation_singleton").inputs,
        json!({ "isActive": true, "friendsOnly": false })
    );
    assert!(!has(&specs, "experienceLegacySettings_singleton"));

    let specs = project("friends").desired();
    assert_eq!(
        spec(&specs, "experienceActivation_singleton").inputs,
        json!({ "isActive": true, "friendsOnly": true })
    );
    assert!(!has(&specs, "experienceLegacySettings_singleton"));
}

#[test]
fn playable_devices_become_five_booleans() {
    let devices = |list: &str| {
        inputs_of(
            &with_configuration(&format!("      playableDevices: {list}\n")),
            "experienceSettings_singleton",
        )
    };
    assert_eq!(
        devices("[computer]"),
        json!({
            "desktopEnabled": true,
            "mobileEnabled": false,
            "tabletEnabled": false,
            "consoleEnabled": false,
            "vrEnabled": false,
        })
    );
    assert_eq!(
        devices("[vr, console, tablet, phone]"),
        json!({
            "desktopEnabled": false,
            "mobileEnabled": true,
            "tabletEnabled": true,
            "consoleEnabled": true,
            "vrEnabled": true,
        })
    );
    assert_eq!(
        devices("[]"),
        json!({
            "desktopEnabled": false,
            "mobileEnabled": false,
            "tabletEnabled": false,
            "consoleEnabled": false,
            "vrEnabled": false,
        })
    );
    // Not listed at all: the device settings are not managed.
    let specs = with_configuration("      privateServers: disabled\n").desired();
    assert_eq!(
        spec(&specs, "experienceSettings_singleton").inputs,
        json!({ "privateServers": "disabled" })
    );
}

#[test]
fn private_servers_and_paid_access_mapping() {
    let settings = |value: &str| {
        inputs_of(
            &with_configuration(&format!("      privateServers: {value}\n")),
            "experienceSettings_singleton",
        )
    };
    assert_eq!(
        settings("disabled"),
        json!({ "privateServers": "disabled" })
    );
    assert_eq!(
        settings("free"),
        json!({ "privateServers": { "price": 0 } })
    );
    assert_eq!(
        settings("{ price: 250 }"),
        json!({ "privateServers": { "price": 250 } })
    );

    let legacy = |value: &str| {
        inputs_of(
            &with_configuration(&format!("      paidAccess: {value}\n")),
            "experienceLegacySettings_singleton",
        )
    };
    assert_eq!(legacy("disabled"), json!({ "paidAccess": "disabled" }));
    assert_eq!(
        legacy("{ price: 25 }"),
        json!({ "paidAccess": { "price": 25 } })
    );
}

#[test]
fn spatial_voice_becomes_voice_chat_enabled() {
    for enabled in [true, false] {
        let project = TestProject::with_experience(&format!(
            "    places: {{ start: {{}} }}\n    spatialVoice: {{ enabled: {enabled} }}\n"
        ));
        let specs = project.desired();
        assert_eq!(
            spec(&specs, "experienceSettings_singleton").inputs,
            json!({ "voiceChatEnabled": enabled })
        );
        assert_eq!(
            spec(&specs, "experienceSettings_singleton").depends_on,
            ["experience_singleton"]
        );
    }
}

#[test]
fn legacy_settings_mapping() {
    let project = with_configuration(
        r#"      genre: sciFi
      enableStudioAccessToApis: true
      allowThirdPartySales: false
      allowThirdPartyTeleports: true
      avatarType: r15
      avatarAnimationType: standard
      avatarCollisionType: innerBox
      avatarScaleConstraints:
        height: { min: 0.9, max: 1.05 }
        bodyType: { max: 0.5 }
      avatarAssetOverrides:
        face: 123
        tshirt: 456
"#,
    );
    let specs = project.desired();
    assert_eq!(
        spec(&specs, "experienceLegacySettings_singleton").inputs,
        json!({
            "genre": "sciFi",
            "studioAccessToApisAllowed": true,
            "allowThirdPartySales": false,
            "allowThirdPartyTeleports": true,
            "avatarType": "r15",
            "avatarAnimationType": "standard",
            "avatarCollisionType": "innerBox",
            "avatarScaleConstraints": {
                "height": { "min": 0.9, "max": 1.05 },
                "bodyType": { "max": 0.5 },
            },
            "avatarAssetOverrides": { "face": 123, "tshirt": 456 },
        })
    );
    // None of these are Open Cloud settings.
    assert!(!has(&specs, "experienceSettings_singleton"));
    assert!(!has(&specs, "experienceActivation_singleton"));
}

#[test]
fn social_link_type_is_inferred_from_the_host() {
    let cases = [
        ("https://facebook.com/me", SocialLinkType::Facebook),
        ("https://www.facebook.com/me", SocialLinkType::Facebook),
        ("https://twitter.com/me", SocialLinkType::Twitter),
        ("https://x.com/me", SocialLinkType::Twitter),
        ("https://www.x.com/me", SocialLinkType::Twitter),
        ("https://youtube.com/@me", SocialLinkType::YouTube),
        ("https://www.youtube.com/@me", SocialLinkType::YouTube),
        ("https://twitch.tv/me", SocialLinkType::Twitch),
        ("https://www.twitch.tv/me", SocialLinkType::Twitch),
        ("https://discord.gg/abc", SocialLinkType::Discord),
        ("https://discord.com/invite/abc", SocialLinkType::Discord),
        ("https://roblox.com/groups/1/x", SocialLinkType::RobloxGroup),
        (
            "https://www.roblox.com/communities/1/x",
            SocialLinkType::RobloxGroup,
        ),
        ("https://guilded.gg/me", SocialLinkType::Guilded),
        ("https://WWW.GUILDED.GG/me", SocialLinkType::Guilded),
    ];
    for (url, expected) in cases {
        assert_eq!(
            neomantle_config::social_link_type(url),
            Some(expected),
            "{url}"
        );
    }
    for url in [
        "https://example.com",
        "https://notdiscord.gg/x",
        "https://discord.gg.evil.com/x",
        "not a url",
        "discord.gg/abc",
    ] {
        assert_eq!(neomantle_config::social_link_type(url), None, "{url}");
    }
}

#[test]
fn social_links_are_a_complete_map_by_site() {
    let project = TestProject::with_experience(
        r#"    places: { start: {} }
    socialLinks:
      - { title: Watch, url: "https://www.youtube.com/@game" }
      - { title: Chat, url: "https://discord.com/invite/abc" }
      - { title: Follow, url: "https://x.com/game" }
      - { title: Group, url: "https://www.roblox.com/communities/5/game" }
      - { title: Stream, url: "https://twitch.tv/game" }
      - { title: Like, url: "https://facebook.com/game" }
      - { title: Guild, url: "https://guilded.gg/game" }
"#,
    );
    assert_eq!(
        inputs_of(&project, "experienceSettings_singleton"),
        json!({
            "socialLinks": {
                "facebook": { "title": "Like", "uri": "https://facebook.com/game" },
                "twitter": { "title": "Follow", "uri": "https://x.com/game" },
                "youtube": { "title": "Watch", "uri": "https://www.youtube.com/@game" },
                "twitch": { "title": "Stream", "uri": "https://twitch.tv/game" },
                "discord": { "title": "Chat", "uri": "https://discord.com/invite/abc" },
                "robloxGroup": { "title": "Group", "uri": "https://www.roblox.com/communities/5/game" },
                "guilded": { "title": "Guild", "uri": "https://guilded.gg/game" },
            },
        })
    );

    // An empty list is still "the complete set": every link is to be removed.
    let project = TestProject::with_experience("    places: { start: {} }\n    socialLinks: []\n");
    assert_eq!(
        inputs_of(&project, "experienceSettings_singleton"),
        json!({ "socialLinks": {} })
    );
}

#[test]
fn place_settings_and_server_fill_mapping() {
    let place = |configuration: &str| {
        TestProject::with_experience(&format!(
            "    places:\n      start:\n        configuration:\n{configuration}"
        ))
        .desired()
    };

    let specs = place("          serverFill: robloxOptimized\n");
    assert_eq!(
        spec(&specs, "placeLegacySettings_start").inputs,
        json!({ "socialSlotType": "Automatic" })
    );
    assert!(!has(&specs, "placeSettings_start"));

    let specs = place("          serverFill: maximum\n");
    assert_eq!(
        spec(&specs, "placeLegacySettings_start").inputs,
        json!({ "socialSlotType": "Empty" })
    );

    let specs = place("          serverFill: { reservedSlots: 4 }\n          allowCopying: true\n");
    assert_eq!(
        spec(&specs, "placeLegacySettings_start").inputs,
        json!({ "allowCopying": true, "socialSlotType": "Custom", "customSocialSlotsCount": 4 })
    );

    let specs =
        place("          name: Game\n          description: \"\"\n          maxPlayerCount: 8\n");
    assert_eq!(
        spec(&specs, "placeSettings_start").inputs,
        json!({ "name": "Game", "description": "", "maxPlayerCount": 8 })
    );
    assert!(!has(&specs, "placeLegacySettings_start"));
    assert_eq!(
        spec(&specs, "placeSettings_start").depends_on,
        ["experience_singleton", "place_start"]
    );
}

#[test]
fn version_type_defaults_to_published() {
    let project = TestProject::with_experience(
        r#"    places:
      start: { file: a.rbxl }
      saved: { file: a.rbxl, versionType: saved }
      published: { file: a.rbxl, versionType: published }
"#,
    )
    .files(&["a.rbxl"]);
    let specs = project.desired();
    assert_eq!(
        spec(&specs, "placeFile_start").inputs["versionType"],
        "published"
    );
    assert_eq!(
        spec(&specs, "placeFile_saved").inputs["versionType"],
        "saved"
    );
    assert_eq!(
        spec(&specs, "placeFile_published").inputs["versionType"],
        "published"
    );
}

#[test]
fn start_place_file_is_ordered_after_every_other_place_file() {
    let project = TestProject::with_experience(
        r#"    places:
      zeta: { file: a.rbxl }
      start: { file: a.rbxl }
      alpha: { file: a.rbxl }
      nofile: {}
"#,
    )
    .files(&["a.rbxl"]);
    let specs = project.desired();
    let start = spec(&specs, "placeFile_start");
    assert_eq!(start.order_after, ["placeFile_alpha", "placeFile_zeta"]);
    assert_eq!(start.depends_on, ["experience_singleton", "place_start"]);
    for other in ["placeFile_alpha", "placeFile_zeta"] {
        assert!(spec(&specs, other).order_after.is_empty());
    }
    assert!(!has(&specs, "placeFile_nofile"));

    // Without a start place file, nothing is ordered.
    let project = TestProject::with_experience(
        "    places:\n      start: {}\n      other: { file: a.rbxl }\n",
    )
    .files(&["a.rbxl"]);
    assert!(project
        .desired()
        .iter()
        .all(|spec| spec.order_after.is_empty()));
}

/// Regression: going private -> public together with a new build must not open the experience
/// when the upload fails. The engine skips a resource whose `orderAfter` target failed, so the
/// activation that makes the experience playable is ordered after every place file.
#[test]
fn an_activation_that_goes_live_is_ordered_after_every_place_file() {
    let project = |playability: &str| {
        TestProject::with_experience(&format!(
            r#"    configuration:
      playability: {playability}
    places:
      zeta: {{ file: a.rbxl }}
      start: {{ file: a.rbxl }}
      alpha: {{ file: a.rbxl }}
      nofile: {{}}
"#
        ))
        .files(&["a.rbxl"])
    };
    for playability in ["public", "friends"] {
        let specs = project(playability).desired();
        let activation = spec(&specs, "experienceActivation_singleton");
        assert_eq!(
            activation.order_after,
            ["placeFile_alpha", "placeFile_zeta", "placeFile_start"],
            "for {playability}"
        );
        // Ordering only: a new build is not a reason to activate again.
        assert_eq!(activation.depends_on, ["experience_singleton"]);
        // Every target exists and comes earlier in the list.
        let position = |id: &str| specs.iter().position(|spec| spec.id == id).unwrap();
        for target in &activation.order_after {
            assert!(position(target) < position(&activation.id));
        }
    }

    // Taking an experience offline does not wait for a publish (and is not skipped with one).
    let specs = project("private").desired();
    assert!(spec(&specs, "experienceActivation_singleton")
        .order_after
        .is_empty());

    // No place files, nothing to wait for.
    let specs = with_configuration("      playability: public\n").desired();
    assert!(spec(&specs, "experienceActivation_singleton")
        .order_after
        .is_empty());
}

#[test]
fn thumbnails_keep_config_order_and_an_empty_list_is_managed() {
    let project = TestProject::with_experience(
        "    places: { start: {} }\n    thumbnails: [z.png, a.png, { file: m.png, altText: Middle }]\n",
    )
    .files(&["z.png", "a.png", "m.png"]);
    let thumbnails = inputs_of(&project, "experienceThumbnails_singleton");
    let paths: Vec<&str> = thumbnails["thumbnails"]
        .as_array()
        .unwrap()
        .iter()
        .map(|thumbnail| thumbnail["filePath"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["z.png", "a.png", "m.png"]);
    assert_eq!(thumbnails["thumbnails"][2]["altText"], "Middle");
    assert!(thumbnails["thumbnails"][0].get("altText").is_none());

    // `thumbnails: []` means "no thumbnails", which is different from not managing them.
    let project = TestProject::with_experience("    places: { start: {} }\n    thumbnails: []\n");
    assert_eq!(
        inputs_of(&project, "experienceThumbnails_singleton"),
        json!({ "thumbnails": [] })
    );
    let project = TestProject::with_experience("    places: { start: {} }\n");
    assert!(!has(&project.desired(), "experienceThumbnails_singleton"));
}

#[test]
fn passes_products_and_badges_mapping() {
    let project = TestProject::with_experience(
        r#"    places: { start: {} }
    passes:
      offsale: { name: Off Sale }
      full: { name: Full, description: Everything, price: 100, icon: pass.png }
    products:
      plain: { name: Plain, price: 5 }
    badges:
      disabled: { name: Disabled, description: Hidden, icon: badge.png, enabled: false }
"#,
    )
    .files(&["pass.png", "badge.png"]);
    let specs = project.desired();

    // An off-sale pass has an explicit null price (no price means off sale, not unmanaged).
    // Its description is not in the config, so it is not in the inputs either.
    assert_eq!(
        spec(&specs, "gamePass_offsale").inputs,
        json!({ "name": "Off Sale", "price": null })
    );
    assert_eq!(
        spec(&specs, "gamePass_full").inputs,
        json!({
            "name": "Full",
            "description": "Everything",
            "price": 100,
            "iconFilePath": "pass.png",
            "iconFileHash": sha256_hex(b"pass.png"),
        })
    );
    assert_eq!(
        spec(&specs, "developerProduct_plain").inputs,
        json!({ "name": "Plain", "price": 5 })
    );
    assert_eq!(
        spec(&specs, "badge_disabled").inputs,
        json!({
            "name": "Disabled",
            "description": "Hidden",
            "enabled": false,
            "iconFilePath": "badge.png",
            "iconFileHash": sha256_hex(b"badge.png"),
        })
    );
}

/// Regression: an omitted `description` used to become `""` and an omitted badge `enabled`
/// `true`, so the first deploy after importing an experience blanked every description and
/// re-enabled disabled badges. Unset means unmanaged: absent in the config, absent in the inputs.
#[test]
fn omitted_description_and_enabled_are_not_inputs() {
    let project = TestProject::with_experience(
        r#"    places: { start: {} }
    passes:
      bare: { name: Bare, price: 10 }
      empty: { name: Empty, price: 10, description: "" }
    products:
      bare: { name: Bare, price: 5 }
    badges:
      bare: { name: Bare, icon: badge.png }
      on: { name: On, icon: badge.png, enabled: true }
"#,
    )
    .files(&["badge.png"]);
    let specs = project.desired();
    assert_eq!(
        spec(&specs, "gamePass_bare").inputs,
        json!({ "name": "Bare", "price": 10 })
    );
    assert_eq!(
        spec(&specs, "developerProduct_bare").inputs,
        json!({ "name": "Bare", "price": 5 })
    );
    assert_eq!(
        spec(&specs, "badge_bare").inputs,
        json!({
            "name": "Bare",
            "iconFilePath": "badge.png",
            "iconFileHash": sha256_hex(b"badge.png"),
        })
    );
    // What the config does say is managed, an empty description and `enabled: true` included.
    assert_eq!(
        spec(&specs, "gamePass_empty").inputs,
        json!({ "name": "Empty", "description": "", "price": 10 })
    );
    assert_eq!(spec(&specs, "badge_on").inputs["enabled"], json!(true));
    assert!(spec(&specs, "badge_on").inputs.get("description").is_none());

    // The typed form agrees.
    let bare = BadgeInputs::from_value(&spec(&specs, "badge_bare").inputs).unwrap();
    assert_eq!((bare.description, bare.enabled), (None, None));
}

#[test]
fn notification_name_defaults_to_the_label() {
    let project = TestProject::with_experience(
        r#"    places: { start: {} }
    notifications:
      invite: { content: "Join {experienceName}" }
      named: { name: Custom Name, content: "Play {experienceName}" }
"#,
    );
    let specs = project.desired();
    assert_eq!(
        spec(&specs, "notification_invite").inputs,
        json!({ "name": "invite", "content": "Join {experienceName}" })
    );
    assert_eq!(
        spec(&specs, "notification_named").inputs["name"],
        "Custom Name"
    );
}

#[test]
fn asset_globs_expand_sorted_deduplicated_and_typed_by_extension() {
    let project = TestProject::with_experience(
        r#"    places: { start: {} }
    assets:
      - assets/*
      - "assets/**/*.png"
      - assets/sub/deep.PNG
      - "./assets/a.png"
      - models/tree.fbx
"#,
    )
    .files(&[
        "assets/z.bmp",
        "assets/a.png",
        "assets/b.GIF",
        "assets/c.jpeg",
        "assets/d.jpg",
        "assets/e.tga",
        "assets/f.mp3",
        "assets/g.ogg",
        "assets/h.wav",
        "assets/i.flac",
        "assets/j.gltf",
        "assets/k.glb",
        "assets/l.rbxm",
        "assets/m.rbxmx",
        "assets/n.mp4",
        "assets/o.MOV",
        "assets/sub/deep.PNG",
        "assets/sub/nested/deeper.png",
        "models/tree.fbx",
        "unlisted/skip.png",
    ]);
    let specs = project.desired();
    let assets: Vec<(&str, &str, &str)> = specs
        .iter()
        .filter(|spec| spec.kind == "asset")
        .map(|spec| {
            (
                spec.id.as_str(),
                spec.inputs["assetType"].as_str().unwrap(),
                spec.inputs["name"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        assets,
        [
            ("asset_assets/a.png", "image", "a"),
            ("asset_assets/b.GIF", "image", "b"),
            ("asset_assets/c.jpeg", "image", "c"),
            ("asset_assets/d.jpg", "image", "d"),
            ("asset_assets/e.tga", "image", "e"),
            ("asset_assets/f.mp3", "audio", "f"),
            ("asset_assets/g.ogg", "audio", "g"),
            ("asset_assets/h.wav", "audio", "h"),
            ("asset_assets/i.flac", "audio", "i"),
            ("asset_assets/j.gltf", "model", "j"),
            ("asset_assets/k.glb", "model", "k"),
            ("asset_assets/l.rbxm", "model", "l"),
            ("asset_assets/m.rbxmx", "model", "m"),
            ("asset_assets/n.mp4", "video", "n"),
            ("asset_assets/o.MOV", "video", "o"),
            ("asset_assets/sub/deep.PNG", "image", "deep"),
            ("asset_assets/sub/nested/deeper.png", "image", "deeper"),
            ("asset_assets/z.bmp", "image", "z"),
            ("asset_models/tree.fbx", "model", "tree"),
        ]
    );

    for spec in specs.iter().filter(|spec| spec.kind == "asset") {
        // Paths are relative to the project with forward slashes, and assets depend on nothing.
        let path = spec.inputs["filePath"].as_str().unwrap();
        assert_eq!(spec.id, format!("asset_{path}"));
        assert!(!path.contains('\\') && !path.starts_with('/') && !path.starts_with("./"));
        assert!(spec.depends_on.is_empty() && spec.order_after.is_empty());
        assert_eq!(spec.inputs["fileHash"], json!(sha256_hex(path.as_bytes())));
    }
    // No alias unless asked for.
    assert!(!specs.iter().any(|spec| spec.kind == "assetAlias"));
}

#[test]
fn asset_object_form_sets_name_and_alias() {
    let project = TestProject::with_experience(
        r#"    places: { start: {} }
    assets:
      - { file: marketing/logo.png, name: game-logo, alias: true }
      - "sounds/*"
      - { file: sounds/theme.mp3, alias: true }
      - { file: sounds/quiet.ogg, name: silence }
      - { file: "ui/*.png", alias: true }
      - { file: models/tree.fbx, alias: false }
"#,
    )
    .files(&[
        "marketing/logo.png",
        "sounds/theme.mp3",
        "sounds/quiet.ogg",
        "sounds/hit.wav",
        "ui/button.png",
        "ui/frame.png",
        "models/tree.fbx",
    ]);
    let specs = project.desired();

    assert_eq!(
        spec(&specs, "asset_marketing/logo.png").inputs["name"],
        "game-logo"
    );
    let alias = spec(&specs, "assetAlias_marketing/logo.png");
    assert_eq!(alias.inputs, json!({ "name": "Images/game-logo" }));
    assert_eq!(
        alias.depends_on,
        ["experience_singleton", "asset_marketing/logo.png"]
    );

    // The object form wins over the glob that also matches the file, whatever the order.
    assert_eq!(
        spec(&specs, "asset_sounds/theme.mp3").inputs["name"],
        "theme"
    );
    assert_eq!(
        spec(&specs, "assetAlias_sounds/theme.mp3").inputs,
        json!({ "name": "Audio/theme" })
    );
    assert_eq!(
        spec(&specs, "asset_sounds/quiet.ogg").inputs["name"],
        "silence"
    );
    assert!(!has(&specs, "assetAlias_sounds/quiet.ogg"));
    assert!(!has(&specs, "assetAlias_sounds/hit.wav"));

    // A glob in the object form aliases every match.
    assert_eq!(
        spec(&specs, "assetAlias_ui/button.png").inputs,
        json!({ "name": "Images/button" })
    );
    assert_eq!(
        spec(&specs, "assetAlias_ui/frame.png").inputs,
        json!({ "name": "Images/frame" })
    );
    assert!(!has(&specs, "assetAlias_models/tree.fbx"));

    let alias_count = specs
        .iter()
        .filter(|spec| spec.kind == "assetAlias")
        .count();
    assert_eq!(alias_count, 4);
    let asset_count = specs.iter().filter(|spec| spec.kind == "asset").count();
    assert_eq!(asset_count, 7);
}

#[test]
fn object_form_wins_even_when_the_glob_comes_later() {
    let project = TestProject::with_experience(
        r#"    places: { start: {} }
    assets:
      - { file: a/logo.png, name: custom, alias: true }
      - "a/*"
"#,
    )
    .files(&["a/logo.png", "a/other.png"]);
    let specs = project.desired();
    assert_eq!(spec(&specs, "asset_a/logo.png").inputs["name"], "custom");
    assert!(has(&specs, "assetAlias_a/logo.png"));
    assert_eq!(spec(&specs, "asset_a/other.png").inputs["name"], "other");
}

#[test]
fn configs_merge_the_file_under_inline_entries() {
    let experience = |file: &str| {
        format!(
            r#"    places: {{ start: {{}} }}
    configs:
      mode: seed
      strategy: gradualRollout
      file: {file}
      entries:
        matchLength: 240
        motd: Welcome
        economy: {{ inline: true }}
"#
        )
    };
    let expected = json!({
        "repository": "InExperienceConfig",
        "mode": "seed",
        "strategy": "gradualRollout",
        "entries": {
            // Inline entries win, key by key (values are not deep-merged).
            "economy": { "inline": true },
            "featureFlags": { "newLobby": false, "list": [1, "two", null] },
            "matchLength": 240,
            "motd": "Welcome",
            "onlyInFile": 1.5,
        },
    });

    let json_project = TestProject::with_experience(&experience("config/live.json")).file(
        "config/live.json",
        br#"{
  "economy": { "startingGems": 50 },
  "matchLength": 300,
  "featureFlags": { "newLobby": false, "list": [1, "two", null] },
  "onlyInFile": 1.5
}"#,
    );
    assert_eq!(inputs_of(&json_project, "config_singleton"), expected);

    let yaml_project = TestProject::with_experience(&experience("config/live.yml")).file(
        "config/live.yml",
        b"economy:\n  startingGems: 50\nmatchLength: 300\nfeatureFlags:\n  newLobby: false\n  list: [1, two, null]\nonlyInFile: 1.5\n",
    );
    assert_eq!(inputs_of(&yaml_project, "config_singleton"), expected);
}

#[test]
fn configs_defaults_and_file_only() {
    let project = TestProject::with_experience(
        "    places: { start: {} }\n    configs:\n      file: live.json\n",
    )
    .file("live.json", br#"{"a": 1}"#);
    assert_eq!(
        inputs_of(&project, "config_singleton"),
        json!({
            "repository": "InExperienceConfig",
            "mode": "managed",
            "strategy": "immediate",
            "entries": { "a": 1 },
        })
    );

    // A configs block with nothing in it still manages the repository (with no entries).
    let project = TestProject::with_experience("    places: { start: {} }\n    configs: {}\n");
    assert_eq!(
        inputs_of(&project, "config_singleton")["entries"],
        json!({})
    );
    let project = TestProject::with_experience("    places: { start: {} }\n");
    assert!(!has(&project.desired(), "config_singleton"));
}

#[test]
fn configs_file_must_hold_an_object() {
    for (name, content) in [
        ("list.json", "[1, 2, 3]"),
        ("broken.json", "{ not json"),
        ("list.yml", "- a\n- b\n"),
        ("empty.yml", ""),
        ("broken.yml", "a: [unclosed\n"),
    ] {
        let project = TestProject::with_experience(&format!(
            "    places: {{ start: {{}} }}\n    configs:\n      file: {name}\n"
        ))
        .file(name, content.as_bytes());
        let error = build_desired(&project.resolve("dev"), &no_env).unwrap_err();
        assert!(
            matches!(&error, ConfigError::ConfigsFile { path, .. } if path.ends_with(name)),
            "for {name}: {error}"
        );
        assert!(error.to_string().contains(name));
    }
}

#[test]
fn secrets_are_hashed_and_the_value_never_enters_the_graph() {
    const TOKEN: &str = "s3cr3t-matchmaker-token-value";
    const OTHER: &str = "another-very-secret-value";
    let project = TestProject::with_experience(
        r#"    places: { start: {} }
    secrets:
      MATCHMAKER_TOKEN: { env: TOKEN_VAR, domain: "*.example.com" }
      SAME_NAME: {}
      UNSET: { env: NOT_SET }
      EMPTY: { env: EMPTY_VAR }
"#,
    );
    let env = |name: &str| match name {
        "TOKEN_VAR" => Some(TOKEN.to_owned()),
        "SAME_NAME" => Some(OTHER.to_owned()),
        "EMPTY_VAR" => Some(String::new()),
        _ => None,
    };
    let specs = project.desired_with_env(&env);

    assert_eq!(
        spec(&specs, "secret_MATCHMAKER_TOKEN").inputs,
        json!({
            "name": "MATCHMAKER_TOKEN",
            "env": "TOKEN_VAR",
            "valueHash": sha256_hex(TOKEN.as_bytes()),
            "domain": "*.example.com",
        })
    );
    // `env` defaults to the secret's name.
    assert_eq!(
        spec(&specs, "secret_SAME_NAME").inputs,
        json!({
            "name": "SAME_NAME",
            "env": "SAME_NAME",
            "valueHash": sha256_hex(OTHER.as_bytes()),
        })
    );
    // Unset (or empty) variable: the hash is null, not missing and not the hash of "".
    for (id, env_name) in [("secret_UNSET", "NOT_SET"), ("secret_EMPTY", "EMPTY_VAR")] {
        let inputs = &spec(&specs, id).inputs;
        assert_eq!(inputs["env"], env_name);
        assert!(inputs.as_object().unwrap().contains_key("valueHash"));
        assert_eq!(inputs["valueHash"], Value::Null);
    }
    assert_eq!(
        spec(&specs, "secret_MATCHMAKER_TOKEN").depends_on,
        ["experience_singleton"]
    );

    // Neither the JSON nor the debug form of the graph contains a secret value.
    let json = serde_json::to_string(&specs).unwrap();
    let debug = format!("{specs:?}");
    for value in [TOKEN, OTHER] {
        assert!(!json.contains(value));
        assert!(!debug.contains(value));
    }
    let hash = sha256_hex(TOKEN.as_bytes());
    assert_eq!(hash.len(), 64);
    assert!(hash
        .chars()
        .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)));

    // Changing the value changes the hash (and so the plan).
    let rotated =
        project.desired_with_env(&|name: &str| (name == "TOKEN_VAR").then(|| "rotated".to_owned()));
    assert_ne!(
        spec(&rotated, "secret_MATCHMAKER_TOKEN").inputs["valueHash"],
        spec(&specs, "secret_MATCHMAKER_TOKEN").inputs["valueHash"]
    );
}

#[test]
fn owner_decides_the_group_id() {
    let personal = TestProject::with_experience("    places: { start: {} }\n");
    assert_eq!(inputs_of(&personal, "experience_singleton"), json!({}));

    let group = TestProject::new(
        "owner: { group: 77 }\nenvironments:\n  - label: dev\ntarget:\n  experience:\n    places: { start: {} }\n",
    );
    assert_eq!(
        inputs_of(&group, "experience_singleton"),
        json!({ "groupId": 77 })
    );
}

#[test]
fn config_paths_are_normalized_in_inputs() {
    let project = TestProject::with_experience(
        "    places:\n      start:\n        file: ./build/../build/game.rbxl\n    icon: ./icon.png\n",
    )
    .files(&["build/game.rbxl", "icon.png"]);
    let specs = project.desired();
    assert_eq!(
        spec(&specs, "placeFile_start").inputs["filePath"],
        "build/game.rbxl"
    );
    assert_eq!(
        spec(&specs, "experienceIcon_singleton").inputs["filePath"],
        "icon.png"
    );
}

/// The ids of the `asset` resources, in order.
fn asset_ids(specs: &[ResourceSpec]) -> Vec<&str> {
    specs
        .iter()
        .filter(|spec| spec.kind == "asset")
        .map(|spec| spec.id.as_str())
        .collect()
}

/// Regression: `assets/a.png`, `assets/../assets/a.png` and (on Windows) `Assets/A.PNG` used to
/// become separate resources for one file.
#[test]
fn one_asset_file_is_one_resource_however_its_path_is_spelled() {
    let project = TestProject::with_experience(
        r#"    places: { start: {} }
    assets:
      - assets/*
      - assets/../assets/a.png
      - ./assets/./a.png
      - "assets/sub/../*.png"
      - { file: other/../assets/b.png, alias: true }
"#,
    )
    .files(&[
        "assets/a.png",
        "assets/b.png",
        "assets/sub/keep.txt",
        "other/keep.txt",
    ]);
    let specs = project.desired();
    assert_eq!(
        asset_ids(&specs),
        ["asset_assets/a.png", "asset_assets/b.png"]
    );
    for id in asset_ids(&specs) {
        let path = spec(&specs, id).inputs["filePath"].as_str().unwrap();
        assert_eq!(id, format!("asset_{path}"));
        assert!(!path.contains(".."), "{path}");
    }
    // The object form still wins, under the normalized id.
    assert_eq!(
        spec(&specs, "assetAlias_assets/b.png").inputs,
        json!({ "name": "Images/b" })
    );
}

/// On Windows the file system ignores case, so two spellings of one path are one file; the
/// first spelling in the config stays the id. Elsewhere they are different files.
#[test]
fn asset_identity_ignores_case_only_on_windows() {
    let project = TestProject::with_experience(
        r#"    places: { start: {} }
    assets:
      - assets/*
      - { file: Assets/A.PNG, name: shout }
"#,
    )
    .files(&["assets/a.png"]);
    if cfg!(windows) {
        let specs = project.desired();
        assert_eq!(asset_ids(&specs), ["asset_assets/a.png"]);
        assert_eq!(spec(&specs, "asset_assets/a.png").inputs["name"], "shout");

        // A backslash is a separator there too.
        let project = TestProject::with_experience(
            "    places: { start: {} }\n    assets:\n      - 'assets\\a.png'\n      - assets/a.png\n",
        )
        .files(&["assets/a.png"]);
        assert_eq!(asset_ids(&project.desired()), ["asset_assets/a.png"]);
    } else if project.path().join("Assets/A.PNG").is_file() {
        // A case-insensitive file system that is not Windows (macOS): two spellings stay two
        // ids, as they would be two files on a case-sensitive one.
        assert_eq!(
            asset_ids(&project.desired()),
            ["asset_Assets/A.PNG", "asset_assets/a.png"]
        );
    } else {
        assert_eq!(
            project.problems(),
            [ConfigProblem::MissingFile {
                path: "Assets/A.PNG".to_owned(),
                setting: "assets".to_owned(),
            }]
        );
    }
}

#[test]
fn build_desired_validates_a_hand_built_project() {
    let project = TestProject::with_experience(
        "    places:\n      start:\n        file: game.rbxl\n    icon: icon.png\n",
    )
    .files(&["game.rbxl", "icon.png"]);
    let mut resolved = project.resolve("dev");

    // A file that disappears between resolving and building is reported, not panicked on.
    std::fs::remove_file(project.path().join("icon.png")).unwrap();
    let error = build_desired(&resolved, &no_env).unwrap_err();
    assert_eq!(
        error.problems(),
        [ConfigProblem::MissingFile {
            path: "icon.png".to_owned(),
            setting: "icon".to_owned(),
        }]
    );

    resolved.target.icon = None;
    resolved.target.places = None;
    let error = build_desired(&resolved, &no_env).unwrap_err();
    assert_eq!(error.problems(), [ConfigProblem::MissingStartPlace]);
}
