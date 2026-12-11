//! The wire format of every resource kind's inputs and outputs.

use std::collections::BTreeMap;
use std::fmt::Debug;

use neomantle_config::types::*;
use neomantle_config::ConfigError;
use neomantle_core::kinds;
use pretty_assertions::assert_eq;
use serde_json::{json, Value};

/// Asserts the exact JSON form of a value and that the JSON parses back to the same value.
fn assert_wire<T: ResourceData + PartialEq + Debug>(value: T, expected: Value) {
    assert_eq!(value.to_value(), expected);
    assert_eq!(T::from_value(&expected).unwrap(), value);
}

/// Asserts that a value with every optional field unset serializes to exactly `expected`.
fn assert_empty_outputs<T: ResourceData + PartialEq + Debug + Default>() {
    assert_wire(T::default(), json!({}));
    // State written by hand or by an older version may have null or extra keys.
    assert_eq!(T::from_value(&Value::Null).unwrap(), T::default());
    assert_eq!(T::from_value(&json!({ "extra": 1 })).unwrap(), T::default());
}

#[test]
fn every_kind_has_inputs_and_outputs() {
    let pairs: [(&str, &str, &str, &str, &str); 18] = [
        (
            kinds::EXPERIENCE,
            ExperienceInputs::KIND,
            ExperienceInputs::ROLE,
            ExperienceOutputs::KIND,
            ExperienceOutputs::ROLE,
        ),
        (
            kinds::EXPERIENCE_ACTIVATION,
            ExperienceActivationInputs::KIND,
            ExperienceActivationInputs::ROLE,
            ExperienceActivationOutputs::KIND,
            ExperienceActivationOutputs::ROLE,
        ),
        (
            kinds::EXPERIENCE_SETTINGS,
            ExperienceSettingsInputs::KIND,
            ExperienceSettingsInputs::ROLE,
            ExperienceSettingsOutputs::KIND,
            ExperienceSettingsOutputs::ROLE,
        ),
        (
            kinds::EXPERIENCE_LEGACY_SETTINGS,
            ExperienceLegacySettingsInputs::KIND,
            ExperienceLegacySettingsInputs::ROLE,
            ExperienceLegacySettingsOutputs::KIND,
            ExperienceLegacySettingsOutputs::ROLE,
        ),
        (
            kinds::EXPERIENCE_ICON,
            ExperienceIconInputs::KIND,
            ExperienceIconInputs::ROLE,
            ExperienceIconOutputs::KIND,
            ExperienceIconOutputs::ROLE,
        ),
        (
            kinds::EXPERIENCE_THUMBNAILS,
            ExperienceThumbnailsInputs::KIND,
            ExperienceThumbnailsInputs::ROLE,
            ExperienceThumbnailsOutputs::KIND,
            ExperienceThumbnailsOutputs::ROLE,
        ),
        (
            kinds::PLACE,
            PlaceInputs::KIND,
            PlaceInputs::ROLE,
            PlaceOutputs::KIND,
            PlaceOutputs::ROLE,
        ),
        (
            kinds::PLACE_FILE,
            PlaceFileInputs::KIND,
            PlaceFileInputs::ROLE,
            PlaceFileOutputs::KIND,
            PlaceFileOutputs::ROLE,
        ),
        (
            kinds::PLACE_SETTINGS,
            PlaceSettingsInputs::KIND,
            PlaceSettingsInputs::ROLE,
            PlaceSettingsOutputs::KIND,
            PlaceSettingsOutputs::ROLE,
        ),
        (
            kinds::PLACE_LEGACY_SETTINGS,
            PlaceLegacySettingsInputs::KIND,
            PlaceLegacySettingsInputs::ROLE,
            PlaceLegacySettingsOutputs::KIND,
            PlaceLegacySettingsOutputs::ROLE,
        ),
        (
            kinds::GAME_PASS,
            GamePassInputs::KIND,
            GamePassInputs::ROLE,
            GamePassOutputs::KIND,
            GamePassOutputs::ROLE,
        ),
        (
            kinds::DEVELOPER_PRODUCT,
            DeveloperProductInputs::KIND,
            DeveloperProductInputs::ROLE,
            DeveloperProductOutputs::KIND,
            DeveloperProductOutputs::ROLE,
        ),
        (
            kinds::BADGE,
            BadgeInputs::KIND,
            BadgeInputs::ROLE,
            BadgeOutputs::KIND,
            BadgeOutputs::ROLE,
        ),
        (
            kinds::ASSET,
            AssetInputs::KIND,
            AssetInputs::ROLE,
            AssetOutputs::KIND,
            AssetOutputs::ROLE,
        ),
        (
            kinds::ASSET_ALIAS,
            AssetAliasInputs::KIND,
            AssetAliasInputs::ROLE,
            AssetAliasOutputs::KIND,
            AssetAliasOutputs::ROLE,
        ),
        (
            kinds::NOTIFICATION,
            NotificationInputs::KIND,
            NotificationInputs::ROLE,
            NotificationOutputs::KIND,
            NotificationOutputs::ROLE,
        ),
        (
            kinds::CONFIG,
            ConfigInputs::KIND,
            ConfigInputs::ROLE,
            ConfigOutputs::KIND,
            ConfigOutputs::ROLE,
        ),
        (
            kinds::SECRET,
            SecretInputs::KIND,
            SecretInputs::ROLE,
            SecretOutputs::KIND,
            SecretOutputs::ROLE,
        ),
    ];
    assert_eq!(pairs.len(), kinds::ALL.len());
    for ((kind, inputs_kind, inputs_role, outputs_kind, outputs_role), expected) in
        pairs.iter().zip(kinds::ALL)
    {
        assert_eq!(kind, expected);
        assert_eq!(inputs_kind, kind);
        assert_eq!(outputs_kind, kind);
        assert_eq!(*inputs_role, "inputs");
        assert_eq!(*outputs_role, "outputs");
    }
}

#[test]
fn experience() {
    assert_wire(ExperienceInputs { group_id: None }, json!({}));
    assert_wire(
        ExperienceInputs {
            group_id: Some(7000001),
        },
        json!({ "groupId": 7000001 }),
    );
    // A null group id (as Mantle wrote it) reads as "no group".
    assert_eq!(
        ExperienceInputs::from_value(&json!({ "groupId": null })).unwrap(),
        ExperienceInputs { group_id: None }
    );
    assert_wire(
        ExperienceOutputs {
            universe_id: 4000000001,
            start_place_id: 50000000000001,
        },
        json!({ "universeId": 4000000001u64, "startPlaceId": 50000000000001u64 }),
    );
}

#[test]
fn experience_activation() {
    assert_wire(
        ExperienceActivationInputs {
            is_active: true,
            friends_only: Some(false),
        },
        json!({ "isActive": true, "friendsOnly": false }),
    );
    assert_wire(
        ExperienceActivationInputs {
            is_active: true,
            friends_only: Some(true),
        },
        json!({ "isActive": true, "friendsOnly": true }),
    );
    // Not managed: the key is left out, and a missing or `null` key reads back as `None`.
    let unmanaged = ExperienceActivationInputs {
        is_active: false,
        friends_only: None,
    };
    assert_wire(unmanaged.clone(), json!({ "isActive": false }));
    assert_eq!(
        ExperienceActivationInputs::from_value(&json!({ "isActive": false, "friendsOnly": null }))
            .unwrap(),
        unmanaged
    );
    assert!(ExperienceActivationInputs::from_value(&json!({ "friendsOnly": true })).is_err());
    assert_empty_outputs::<ExperienceActivationOutputs>();
}

#[test]
fn experience_settings() {
    assert_wire(ExperienceSettingsInputs::default(), json!({}));

    let mut social_links = BTreeMap::new();
    social_links.insert(
        SocialLinkType::RobloxGroup,
        SocialLink {
            title: "Group".to_owned(),
            uri: "https://www.roblox.com/communities/1/x".to_owned(),
        },
    );
    social_links.insert(
        SocialLinkType::YouTube,
        SocialLink {
            title: "Videos".to_owned(),
            uri: "https://youtube.com/@x".to_owned(),
        },
    );
    assert_wire(
        ExperienceSettingsInputs {
            desktop_enabled: Some(true),
            mobile_enabled: Some(false),
            tablet_enabled: Some(true),
            console_enabled: Some(false),
            vr_enabled: Some(true),
            private_servers: Some(PriceSetting::Price(0)),
            voice_chat_enabled: Some(false),
            social_links: Some(social_links),
        },
        json!({
            "desktopEnabled": true,
            "mobileEnabled": false,
            "tabletEnabled": true,
            "consoleEnabled": false,
            "vrEnabled": true,
            "privateServers": { "price": 0 },
            "voiceChatEnabled": false,
            "socialLinks": {
                "robloxGroup": { "title": "Group", "uri": "https://www.roblox.com/communities/1/x" },
                "youtube": { "title": "Videos", "uri": "https://youtube.com/@x" },
            },
        }),
    );
    assert_wire(
        ExperienceSettingsInputs {
            private_servers: Some(PriceSetting::Disabled),
            social_links: Some(BTreeMap::new()),
            ..Default::default()
        },
        json!({ "privateServers": "disabled", "socialLinks": {} }),
    );
    assert_empty_outputs::<ExperienceSettingsOutputs>();
}

#[test]
fn price_setting_forms() {
    assert_eq!(
        serde_json::to_value(PriceSetting::Disabled).unwrap(),
        json!("disabled")
    );
    assert_eq!(
        serde_json::to_value(PriceSetting::Price(125)).unwrap(),
        json!({ "price": 125 })
    );
    assert_eq!(
        serde_json::from_value::<PriceSetting>(json!("disabled")).unwrap(),
        PriceSetting::Disabled
    );
    assert_eq!(
        serde_json::from_value::<PriceSetting>(json!({ "price": 0 })).unwrap(),
        PriceSetting::Price(0)
    );
    assert!(serde_json::from_value::<PriceSetting>(json!("free")).is_err());
    assert_eq!(PriceSetting::Price(5).price(), Some(5));
    assert_eq!(PriceSetting::Disabled.price(), None);
    assert!(PriceSetting::Price(0).is_enabled());
    assert!(!PriceSetting::Disabled.is_enabled());
}

#[test]
fn social_link_types() {
    let expected = [
        (SocialLinkType::Facebook, "facebook", "facebookSocialLink"),
        (SocialLinkType::Twitter, "twitter", "twitterSocialLink"),
        (SocialLinkType::YouTube, "youtube", "youtubeSocialLink"),
        (SocialLinkType::Twitch, "twitch", "twitchSocialLink"),
        (SocialLinkType::Discord, "discord", "discordSocialLink"),
        (
            SocialLinkType::RobloxGroup,
            "robloxGroup",
            "robloxGroupSocialLink",
        ),
        (SocialLinkType::Guilded, "guilded", "guildedSocialLink"),
    ];
    assert_eq!(expected.len(), SocialLinkType::ALL.len());
    for (link_type, name, field) in expected {
        assert_eq!(link_type.as_str(), name);
        assert_eq!(link_type.universe_field(), field);
        assert_eq!(serde_json::to_value(link_type).unwrap(), json!(name));
        assert_eq!(
            serde_json::from_value::<SocialLinkType>(json!(name)).unwrap(),
            link_type
        );
    }
}

#[test]
fn experience_legacy_settings() {
    assert_wire(ExperienceLegacySettingsInputs::default(), json!({}));
    assert_wire(
        ExperienceLegacySettingsInputs {
            genre: Some(Genre::TownAndCity),
            paid_access: Some(PriceSetting::Price(25)),
            studio_access_to_apis_allowed: Some(true),
            allow_third_party_sales: Some(false),
            allow_third_party_teleports: Some(true),
            avatar_type: Some(AvatarType::PlayerChoice),
            avatar_animation_type: Some(AvatarAnimationType::Standard),
            avatar_collision_type: Some(AvatarCollisionType::OuterBox),
            avatar_scale_constraints: Some(AvatarScaleConstraints {
                height: Some(ScaleConstraint {
                    min: Some(0.9),
                    max: Some(1.05),
                }),
                proportions: Some(ScaleConstraint {
                    min: None,
                    max: Some(0.5),
                }),
                ..Default::default()
            }),
            avatar_asset_overrides: Some(AvatarAssetOverrides {
                left_arm: Some(11),
                t_shirt: Some(12),
                ..Default::default()
            }),
        },
        json!({
            "genre": "townAndCity",
            "paidAccess": { "price": 25 },
            "studioAccessToApisAllowed": true,
            "allowThirdPartySales": false,
            "allowThirdPartyTeleports": true,
            "avatarType": "playerChoice",
            "avatarAnimationType": "standard",
            "avatarCollisionType": "outerBox",
            "avatarScaleConstraints": {
                "height": { "min": 0.9, "max": 1.05 },
                "proportions": { "max": 0.5 },
            },
            "avatarAssetOverrides": { "leftArm": 11, "tshirt": 12 },
        }),
    );
    assert_wire(
        ExperienceLegacySettingsInputs {
            paid_access: Some(PriceSetting::Disabled),
            ..Default::default()
        },
        json!({ "paidAccess": "disabled" }),
    );
    assert_empty_outputs::<ExperienceLegacySettingsOutputs>();
}

#[test]
fn experience_icon_and_thumbnails() {
    assert_wire(
        ExperienceIconInputs {
            file_path: "marketing/icon.png".to_owned(),
            file_hash: Some("abc123".to_owned()),
        },
        json!({ "filePath": "marketing/icon.png", "fileHash": "abc123" }),
    );
    assert_wire(
        ExperienceIconOutputs { asset_id: 99 },
        json!({ "assetId": 99 }),
    );

    assert_wire(
        ExperienceThumbnailsInputs {
            thumbnails: vec![
                ThumbnailInput {
                    file_path: "a.png".to_owned(),
                    file_hash: Some("h1".to_owned()),
                    alt_text: None,
                },
                ThumbnailInput {
                    file_path: "b.png".to_owned(),
                    file_hash: Some("h2".to_owned()),
                    alt_text: Some("A castle".to_owned()),
                },
            ],
        },
        json!({
            "thumbnails": [
                { "filePath": "a.png", "fileHash": "h1" },
                { "filePath": "b.png", "fileHash": "h2", "altText": "A castle" },
            ],
        }),
    );
    assert_wire(
        ExperienceThumbnailsInputs::default(),
        json!({ "thumbnails": [] }),
    );

    let mut asset_ids = BTreeMap::new();
    asset_ids.insert("h1".to_owned(), 1001);
    asset_ids.insert("h2".to_owned(), 1002);
    assert_wire(
        ExperienceThumbnailsOutputs { asset_ids },
        json!({ "assetIds": { "h1": 1001, "h2": 1002 } }),
    );
    assert_eq!(
        ExperienceThumbnailsOutputs::from_value(&json!({})).unwrap(),
        ExperienceThumbnailsOutputs::default()
    );
}

#[test]
fn file_hash_is_null_when_unknown() {
    // Imported state: Roblox cannot report file hashes, so they are null (never equal to a real
    // hash, which makes the next deploy upload the file).
    let imported = json!({ "filePath": "game.rbxl", "fileHash": null, "versionType": "published" });
    let parsed = PlaceFileInputs::from_value(&imported).unwrap();
    assert_eq!(parsed.file_hash, None);
    assert_eq!(parsed.to_value(), imported);

    // A missing hash reads the same way.
    let parsed = ExperienceIconInputs::from_value(&json!({ "filePath": "icon.png" })).unwrap();
    assert_eq!(parsed.file_hash, None);
    assert_eq!(
        parsed.to_value(),
        json!({ "filePath": "icon.png", "fileHash": null })
    );

    let parsed = AssetInputs::from_value(
        &json!({ "filePath": "a.png", "fileHash": null, "assetType": "image", "name": "a" }),
    )
    .unwrap();
    assert_eq!(parsed.file_hash, None);
}

#[test]
fn place_kinds() {
    assert_wire(PlaceInputs { is_start: true }, json!({ "isStart": true }));
    assert_wire(
        PlaceOutputs {
            place_id: 50000000000001,
        },
        json!({ "placeId": 50000000000001u64 }),
    );

    assert_wire(
        PlaceFileInputs {
            file_path: "build/game.rbxl".to_owned(),
            file_hash: Some("abc".to_owned()),
            version_type: VersionType::Saved,
        },
        json!({ "filePath": "build/game.rbxl", "fileHash": "abc", "versionType": "saved" }),
    );
    assert_wire(PlaceFileOutputs { version: 7 }, json!({ "version": 7 }));

    assert_wire(PlaceSettingsInputs::default(), json!({}));
    assert_wire(
        PlaceSettingsInputs {
            name: Some("Game".to_owned()),
            description: Some("Fun".to_owned()),
            max_player_count: Some(20),
        },
        json!({ "name": "Game", "description": "Fun", "maxPlayerCount": 20 }),
    );
    assert_empty_outputs::<PlaceSettingsOutputs>();

    assert_wire(PlaceLegacySettingsInputs::default(), json!({}));
    assert_wire(
        PlaceLegacySettingsInputs {
            allow_copying: Some(false),
            social_slot_type: Some(SocialSlotType::Custom),
            custom_social_slots_count: Some(3),
        },
        json!({ "allowCopying": false, "socialSlotType": "Custom", "customSocialSlotsCount": 3 }),
    );
    for (slot_type, name) in [
        (SocialSlotType::Automatic, "Automatic"),
        (SocialSlotType::Empty, "Empty"),
        (SocialSlotType::Custom, "Custom"),
    ] {
        assert_eq!(serde_json::to_value(slot_type).unwrap(), json!(name));
    }
    assert_empty_outputs::<PlaceLegacySettingsOutputs>();
}

#[test]
fn game_pass_product_badge() {
    assert_wire(
        GamePassInputs {
            name: "VIP".to_owned(),
            description: Some("Very important".to_owned()),
            price: Some(499),
            managed_pricing: Some(true),
            icon_file_path: Some("vip.png".to_owned()),
            icon_file_hash: Some("h".to_owned()),
        },
        json!({
            "name": "VIP",
            "description": "Very important",
            "price": 499,
            "managedPricing": true,
            "iconFilePath": "vip.png",
            "iconFileHash": "h",
        }),
    );
    // Off sale is an explicit null price; no icon means no icon keys; a description that is
    // not managed is left out (it is not written as "").
    assert_wire(
        GamePassInputs {
            name: "VIP".to_owned(),
            description: None,
            price: None,
            managed_pricing: None,
            icon_file_path: None,
            icon_file_hash: None,
        },
        json!({ "name": "VIP", "price": null }),
    );
    // A managed empty description is not the same as an unmanaged one.
    assert_wire(
        GamePassInputs {
            name: "VIP".to_owned(),
            description: Some(String::new()),
            price: None,
            managed_pricing: None,
            icon_file_path: None,
            icon_file_hash: None,
        },
        json!({ "name": "VIP", "description": "", "price": null }),
    );
    assert_eq!(
        GamePassInputs::from_value(&json!({ "name": "VIP", "description": "" }))
            .unwrap()
            .price,
        None
    );
    assert_wire(
        GamePassOutputs {
            game_pass_id: 3,
            icon_asset_id: Some(4),
        },
        json!({ "gamePassId": 3, "iconAssetId": 4 }),
    );
    assert_wire(
        GamePassOutputs {
            game_pass_id: 3,
            icon_asset_id: None,
        },
        json!({ "gamePassId": 3 }),
    );

    assert_wire(
        DeveloperProductInputs {
            name: "100 Gems".to_owned(),
            description: Some("Shiny".to_owned()),
            price: Some(99),
            managed_pricing: Some(true),
            icon_file_path: None,
            icon_file_hash: None,
        },
        json!({ "name": "100 Gems", "description": "Shiny", "price": 99, "managedPricing": true }),
    );
    assert_wire(
        DeveloperProductInputs {
            name: "100 Gems".to_owned(),
            description: None,
            price: None,
            managed_pricing: None,
            icon_file_path: None,
            icon_file_hash: None,
        },
        json!({ "name": "100 Gems", "price": null }),
    );
    assert_wire(
        DeveloperProductOutputs {
            product_id: 5,
            icon_asset_id: Some(6),
        },
        json!({ "productId": 5, "iconAssetId": 6 }),
    );

    assert_wire(
        BadgeInputs {
            name: "Welcome".to_owned(),
            description: Some("Hi".to_owned()),
            enabled: Some(true),
            icon_file_path: Some("badge.png".to_owned()),
            icon_file_hash: Some("h".to_owned()),
        },
        json!({
            "name": "Welcome",
            "description": "Hi",
            "enabled": true,
            "iconFilePath": "badge.png",
            "iconFileHash": "h",
        }),
    );
    // Imported badge: the icon file is unknown.
    assert_eq!(
        BadgeInputs::from_value(
            &json!({ "name": "Welcome", "description": "Hi", "enabled": false, "iconFileHash": null })
        )
        .unwrap(),
        BadgeInputs {
            name: "Welcome".to_owned(),
            description: Some("Hi".to_owned()),
            enabled: Some(false),
            icon_file_path: None,
            icon_file_hash: None,
        }
    );
    // Neither description nor enabled managed: neither key is written.
    assert_wire(
        BadgeInputs {
            name: "Welcome".to_owned(),
            description: None,
            enabled: None,
            icon_file_path: None,
            icon_file_hash: None,
        },
        json!({ "name": "Welcome" }),
    );
    assert_wire(
        BadgeOutputs {
            badge_id: 8,
            icon_asset_id: None,
        },
        json!({ "badgeId": 8 }),
    );
}

#[test]
fn asset_and_alias() {
    assert_wire(
        AssetInputs {
            file_path: "marketing/logo.png".to_owned(),
            file_hash: Some("h".to_owned()),
            asset_type: AssetType::Image,
            name: "logo".to_owned(),
        },
        json!({
            "filePath": "marketing/logo.png",
            "fileHash": "h",
            "assetType": "image",
            "name": "logo",
        }),
    );
    assert_wire(AssetOutputs { asset_id: 6 }, json!({ "assetId": 6 }));
    assert_wire(
        AssetAliasInputs {
            name: "Images/logo".to_owned(),
        },
        json!({ "name": "Images/logo" }),
    );
    assert_wire(
        AssetAliasOutputs {
            name: "Images/logo".to_owned(),
        },
        json!({ "name": "Images/logo" }),
    );
}

#[test]
fn asset_types() {
    let extensions = [
        (
            AssetType::Image,
            "image",
            vec!["bmp", "gif", "jpeg", "jpg", "png", "tga"],
        ),
        (AssetType::Audio, "audio", vec!["mp3", "ogg", "wav", "flac"]),
        (
            AssetType::Model,
            "model",
            vec!["fbx", "gltf", "glb", "rbxm", "rbxmx"],
        ),
        (AssetType::Video, "video", vec!["mp4", "mov"]),
    ];
    for (asset_type, name, extensions) in extensions {
        assert_eq!(asset_type.as_str(), name);
        assert_eq!(serde_json::to_value(asset_type).unwrap(), json!(name));
        for extension in extensions {
            assert_eq!(AssetType::from_extension(extension), Some(asset_type));
            assert_eq!(
                AssetType::from_extension(&extension.to_uppercase()),
                Some(asset_type)
            );
        }
    }
    for extension in ["txt", "rbxl", "rbxlx", "", "pngx", "lua"] {
        assert_eq!(AssetType::from_extension(extension), None, "{extension}");
    }
    assert_eq!(AssetType::Image.alias_folder(), Some("Images"));
    assert_eq!(AssetType::Audio.alias_folder(), Some("Audio"));
    assert_eq!(AssetType::Model.alias_folder(), None);
    assert_eq!(AssetType::Video.alias_folder(), None);
}

#[test]
fn notification_config_secret() {
    assert_wire(
        NotificationInputs {
            name: "Invite".to_owned(),
            content: "{displayName} invited you".to_owned(),
        },
        json!({ "name": "Invite", "content": "{displayName} invited you" }),
    );
    assert_wire(
        NotificationOutputs {
            id: "0b8d1b1c-0000-4000-8000-000000000000".to_owned(),
        },
        json!({ "id": "0b8d1b1c-0000-4000-8000-000000000000" }),
    );

    let mut entries = BTreeMap::new();
    entries.insert(
        "economy".to_owned(),
        json!({ "rate": 1.5, "tiers": [1, 2] }),
    );
    entries.insert("motd".to_owned(), json!("hello"));
    entries.insert("nothing".to_owned(), Value::Null);
    assert_wire(
        ConfigInputs {
            repository: CONFIG_REPOSITORY.to_owned(),
            mode: ConfigMode::Exclusive,
            strategy: ConfigStrategy::GradualRollout,
            entries,
        },
        json!({
            "repository": "InExperienceConfig",
            "mode": "exclusive",
            "strategy": "gradualRollout",
            "entries": {
                "economy": { "rate": 1.5, "tiers": [1, 2] },
                "motd": "hello",
                "nothing": null,
            },
        }),
    );
    assert_wire(
        ConfigOutputs { config_version: 12 },
        json!({ "configVersion": 12 }),
    );
    assert_eq!(
        ConfigStrategy::GradualRollout.roblox_name(),
        "GradualRollout"
    );
    assert_eq!(VersionType::Saved.roblox_name(), "Saved");

    assert_wire(
        SecretInputs {
            name: "TOKEN".to_owned(),
            env: "TOKEN_VAR".to_owned(),
            value_hash: Some("h".to_owned()),
            domain: Some("*.example.com".to_owned()),
        },
        json!({ "name": "TOKEN", "env": "TOKEN_VAR", "valueHash": "h", "domain": "*.example.com" }),
    );
    // The hash is null (and present) while the environment variable is unset.
    assert_wire(
        SecretInputs {
            name: "TOKEN".to_owned(),
            env: "TOKEN".to_owned(),
            value_hash: None,
            domain: None,
        },
        json!({ "name": "TOKEN", "env": "TOKEN", "valueHash": null }),
    );
    assert_empty_outputs::<SecretOutputs>();
}

#[test]
fn invalid_data_is_an_error_naming_the_kind() {
    let error = PlaceOutputs::from_value(&json!({ "placeId": "not a number" })).unwrap_err();
    let ConfigError::ResourceData { kind, role, .. } = &error else {
        panic!("expected ResourceData, got {error}");
    };
    assert_eq!(*kind, "place");
    assert_eq!(*role, "outputs");
    let message = error.to_string();
    assert!(message.contains("outputs"), "got: {message}");
    assert!(message.contains("`place`"), "got: {message}");

    let error = ExperienceOutputs::from_value(&json!({ "universeId": 1 })).unwrap_err();
    assert!(error.to_string().contains("startPlaceId"), "got: {error}");

    let error = AssetInputs::from_value(&Value::Null).unwrap_err();
    assert!(error.to_string().contains("inputs"), "got: {error}");
    assert!(GamePassInputs::from_value(&json!([1, 2])).is_err());
}

#[test]
fn unknown_keys_are_ignored_when_reading() {
    assert_eq!(
        PlaceInputs::from_value(&json!({ "isStart": false, "futureField": [1, 2, 3] })).unwrap(),
        PlaceInputs { is_start: false }
    );
    assert_eq!(
        ExperienceSettingsInputs::from_value(&json!({ "voiceChatEnabled": true, "new": {} }))
            .unwrap(),
        ExperienceSettingsInputs {
            voice_chat_enabled: Some(true),
            ..Default::default()
        }
    );
}
