//! Parsing of every key and enum form, and rejection of anything unknown.

use std::collections::BTreeMap;

use neomantle_config::*;
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::{parse, parse_experience, parse_ok, ENVIRONMENTS};

fn experience(body: &str) -> ExperienceTargetConfig {
    let config = parse_experience(body).unwrap_or_else(|error| panic!("should parse: {error}"));
    config.target.experience().clone()
}

fn configuration(body: &str) -> ExperienceConfigurationConfig {
    experience(&format!("    configuration:\n{body}"))
        .configuration
        .expect("configuration block")
}

fn parse_error(yaml: &str) -> String {
    match parse(yaml) {
        Err(error @ ConfigError::Parse { .. }) => error.to_string(),
        Err(other) => panic!("expected a parse error, got {other}"),
        Ok(_) => panic!("expected a parse error, but the config parsed"),
    }
}

#[test]
fn minimal_config_uses_top_level_defaults_and_leaves_everything_else_unset() {
    let config = parse_ok(&format!(
        "{ENVIRONMENTS}target:\n  experience:\n    places:\n      start: {{}}\n"
    ));
    assert_eq!(config.auth, AuthConfig::default());
    assert_eq!(config.owner, OwnerConfig::Personal);
    assert_eq!(config.payments, PaymentsConfig::Owner);
    assert_eq!(config.state, StateConfig::Local);

    let experience = config.target.experience();
    let mut places = BTreeMap::new();
    places.insert("start".to_owned(), PlaceTargetConfig::default());
    assert_eq!(
        *experience,
        ExperienceTargetConfig {
            places: Some(places),
            ..Default::default()
        }
    );
}

#[test]
fn unset_options_are_not_serialized() {
    // This is what keeps `targetOverrides` from resetting settings it does not mention.
    assert_eq!(
        serde_json::to_value(ExperienceTargetConfig::default()).unwrap(),
        json!({})
    );
    assert_eq!(
        serde_json::to_value(ExperienceConfigurationConfig::default()).unwrap(),
        json!({})
    );
    assert_eq!(
        serde_json::to_value(PlaceTargetConfig::default()).unwrap(),
        json!({})
    );
    assert_eq!(
        serde_json::to_value(PlaceConfigurationConfig::default()).unwrap(),
        json!({})
    );
}

#[test]
fn auth_block() {
    let config = parse_ok(&format!(
        "auth:\n  apiKeyEnv: PUBLISH_KEY\n  cookieEnv: MY_COOKIE\n{ENVIRONMENTS}target:\n  experience: {{}}\n"
    ));
    assert_eq!(
        config.auth,
        AuthConfig {
            api_key_env: Some("PUBLISH_KEY".to_owned()),
            cookie_env: Some("MY_COOKIE".to_owned()),
        }
    );
}

#[test]
fn owner_forms() {
    let owner = |text: &str| {
        parse_ok(&format!(
            "owner: {text}\n{ENVIRONMENTS}target:\n  experience: {{}}\n"
        ))
        .owner
    };
    assert_eq!(owner("personal"), OwnerConfig::Personal);
    assert_eq!(owner("{ group: 7000001 }"), OwnerConfig::Group(7000001));
    assert_eq!(owner("\n  group: 5"), OwnerConfig::Group(5));
    assert_eq!(OwnerConfig::Group(5).group_id(), Some(5));
    assert_eq!(OwnerConfig::Personal.group_id(), None);
}

#[test]
fn payments_forms() {
    let payments = |text: &str| {
        parse_ok(&format!(
            "payments: {text}\n{ENVIRONMENTS}target:\n  experience: {{}}\n"
        ))
        .payments
    };
    assert_eq!(payments("owner"), PaymentsConfig::Owner);
    assert_eq!(payments("personal"), PaymentsConfig::Personal);
    assert_eq!(payments("group"), PaymentsConfig::Group);
}

#[test]
fn state_forms() {
    let state = |text: &str| {
        parse_ok(&format!(
            "state: {text}\n{ENVIRONMENTS}target:\n  experience: {{}}\n"
        ))
        .state
    };
    assert_eq!(state("local"), StateConfig::Local);
    assert_eq!(
        state("{ localKey: pirate-wars }"),
        StateConfig::LocalKey("pirate-wars".to_owned())
    );
    assert_eq!(
        state("{ remote: { region: us-west-2, bucket: states, key: project/dev } }"),
        StateConfig::Remote(RemoteStateConfig {
            region: "us-west-2".to_owned(),
            bucket: "states".to_owned(),
            key: "project/dev".to_owned(),
            endpoint: None,
        })
    );
    assert_eq!(
        state(
            "\n  remote:\n    region: auto\n    bucket: states\n    key: game\n    endpoint: https://example.r2.cloudflarestorage.com"
        ),
        StateConfig::Remote(RemoteStateConfig {
            region: "auto".to_owned(),
            bucket: "states".to_owned(),
            key: "game".to_owned(),
            endpoint: Some("https://example.r2.cloudflarestorage.com".to_owned()),
        })
    );
}

#[test]
fn environment_forms() {
    let config = parse_ok(
        r#"
environments:
  - label: staging
    branches: [dev, "dev/*"]
    tagCommit: true
    targetNamePrefix: environmentLabel
    targetAccess: friends
    targetOverrides:
      icon: staging-icon.png
      configuration:
        genre: naval
  - label: production
    targetNamePrefix: { custom: "PROD: " }
    targetAccess: public
  - label: preview
    targetAccess: private
target:
  experience: {}
"#,
    );
    let [staging, production, preview] = config.environments.as_slice() else {
        panic!("expected three environments");
    };

    assert_eq!(staging.label, "staging");
    assert_eq!(staging.branches, vec!["dev".to_owned(), "dev/*".to_owned()]);
    assert!(staging.tag_commit);
    assert_eq!(
        staging.target_name_prefix,
        Some(TargetNamePrefixConfig::EnvironmentLabel)
    );
    assert_eq!(staging.target_access, Some(PlayabilityConfig::Friends));
    let overrides = staging.target_overrides.as_ref().expect("overrides");
    assert_eq!(overrides.icon.as_deref(), Some("staging-icon.png"));
    assert_eq!(
        overrides.configuration.as_ref().and_then(|c| c.genre),
        Some(Genre::Naval)
    );

    assert!(production.branches.is_empty());
    assert!(!production.tag_commit);
    assert_eq!(
        production.target_name_prefix,
        Some(TargetNamePrefixConfig::Custom("PROD: ".to_owned()))
    );
    assert_eq!(production.target_access, Some(PlayabilityConfig::Public));

    assert_eq!(preview.target_name_prefix, None);
    assert_eq!(preview.target_access, Some(PlayabilityConfig::Private));
    assert_eq!(preview.target_overrides, None);
}

#[test]
fn every_genre() {
    let cases = [
        ("all", Genre::All),
        ("adventure", Genre::Adventure),
        ("building", Genre::Building),
        ("comedy", Genre::Comedy),
        ("fighting", Genre::Fighting),
        ("fps", Genre::Fps),
        ("horror", Genre::Horror),
        ("medieval", Genre::Medieval),
        ("military", Genre::Military),
        ("naval", Genre::Naval),
        ("rpg", Genre::Rpg),
        ("sciFi", Genre::SciFi),
        ("sports", Genre::Sports),
        ("townAndCity", Genre::TownAndCity),
        ("western", Genre::Western),
    ];
    assert_eq!(cases.len(), Genre::ALL.len());
    for (text, genre) in cases {
        assert_eq!(
            configuration(&format!("      genre: {text}\n")).genre,
            Some(genre)
        );
        assert_eq!(Genre::from_roblox_name(genre.roblox_name()), Some(genre));
    }
    assert_eq!(Genre::Naval.roblox_name(), "Pirate");
    assert_eq!(Genre::Western.roblox_name(), "WildWest");
}

#[test]
fn playable_devices_and_playability() {
    assert_eq!(
        configuration("      playableDevices: [computer, phone, tablet, console, vr]\n")
            .playable_devices,
        Some(vec![
            PlayableDevice::Computer,
            PlayableDevice::Phone,
            PlayableDevice::Tablet,
            PlayableDevice::Console,
            PlayableDevice::Vr,
        ])
    );
    assert_eq!(
        configuration("      playableDevices: []\n").playable_devices,
        Some(vec![])
    );
    for (text, playability) in [
        ("public", PlayabilityConfig::Public),
        ("private", PlayabilityConfig::Private),
        ("friends", PlayabilityConfig::Friends),
    ] {
        assert_eq!(
            configuration(&format!("      playability: {text}\n")).playability,
            Some(playability)
        );
    }
}

#[test]
fn paid_access_and_private_servers_forms() {
    assert_eq!(
        configuration("      paidAccess: disabled\n").paid_access,
        Some(PaidAccessConfig::Disabled)
    );
    assert_eq!(
        configuration("      paidAccess: { price: 25 }\n").paid_access,
        Some(PaidAccessConfig::Price(25))
    );
    assert_eq!(
        configuration("      paidAccess:\n        price: 100\n").paid_access,
        Some(PaidAccessConfig::Price(100))
    );
    assert_eq!(
        configuration("      privateServers: disabled\n").private_servers,
        Some(PrivateServersConfig::Disabled)
    );
    assert_eq!(
        configuration("      privateServers: free\n").private_servers,
        Some(PrivateServersConfig::Free)
    );
    assert_eq!(
        configuration("      privateServers: { price: 50 }\n").private_servers,
        Some(PrivateServersConfig::Price(50))
    );
}

#[test]
fn booleans_and_avatar_settings() {
    let parsed = configuration(
        r#"      enableStudioAccessToApis: true
      allowThirdPartySales: false
      allowThirdPartyTeleports: true
      avatarType: playerChoice
      avatarAnimationType: standard
      avatarCollisionType: innerBox
      avatarScaleConstraints:
        height: { min: 0.9, max: 1.05 }
        width: { max: 1 }
        head: { min: 0.95 }
        bodyType: {}
        proportions: { min: 0, max: 1 }
      avatarAssetOverrides:
        face: 1
        head: 2
        torso: 3
        leftArm: 4
        rightArm: 5
        leftLeg: 6
        rightLeg: 7
        tshirt: 8
        shirt: 9
        pants: 10
"#,
    );
    assert_eq!(parsed.enable_studio_access_to_apis, Some(true));
    assert_eq!(parsed.allow_third_party_sales, Some(false));
    assert_eq!(parsed.allow_third_party_teleports, Some(true));
    assert_eq!(parsed.avatar_type, Some(AvatarType::PlayerChoice));
    assert_eq!(
        parsed.avatar_animation_type,
        Some(AvatarAnimationType::Standard)
    );
    assert_eq!(
        parsed.avatar_collision_type,
        Some(AvatarCollisionType::InnerBox)
    );
    let range = |min, max| Some(ScaleConstraint { min, max });
    assert_eq!(
        parsed.avatar_scale_constraints,
        Some(AvatarScaleConstraints {
            height: range(Some(0.9), Some(1.05)),
            width: range(None, Some(1.0)),
            head: range(Some(0.95), None),
            body_type: range(None, None),
            proportions: range(Some(0.0), Some(1.0)),
        })
    );
    assert_eq!(
        parsed.avatar_asset_overrides,
        Some(AvatarAssetOverrides {
            face: Some(1),
            head: Some(2),
            torso: Some(3),
            left_arm: Some(4),
            right_arm: Some(5),
            left_leg: Some(6),
            right_leg: Some(7),
            t_shirt: Some(8),
            shirt: Some(9),
            pants: Some(10),
        })
    );

    for (text, avatar_type) in [("r6", AvatarType::R6), ("r15", AvatarType::R15)] {
        assert_eq!(
            configuration(&format!("      avatarType: {text}\n")).avatar_type,
            Some(avatar_type)
        );
    }
    assert_eq!(
        configuration("      avatarAnimationType: playerChoice\n").avatar_animation_type,
        Some(AvatarAnimationType::PlayerChoice)
    );
    assert_eq!(
        configuration("      avatarCollisionType: outerBox\n").avatar_collision_type,
        Some(AvatarCollisionType::OuterBox)
    );
    assert_eq!(AvatarType::R15.roblox_name(), "MorphToR15");
    assert_eq!(
        AvatarType::from_roblox_name("MorphToR6"),
        Some(AvatarType::R6)
    );
    assert_eq!(
        AvatarAnimationType::from_roblox_name("Standard"),
        Some(AvatarAnimationType::Standard)
    );
    assert_eq!(
        AvatarCollisionType::from_roblox_name("InnerBox"),
        Some(AvatarCollisionType::InnerBox)
    );
}

#[test]
fn place_forms() {
    let parsed = experience(
        r#"    places:
      start:
        file: build/game.rbxl
        versionType: saved
        configuration:
          name: My Game
          description: Fun
          maxPlayerCount: 20
          allowCopying: false
          serverFill: { reservedSlots: 3 }
      lobby:
        versionType: published
        configuration:
          serverFill: robloxOptimized
      arena:
        configuration:
          serverFill: maximum
"#,
    );
    let places = parsed.places.expect("places");
    let start = &places["start"];
    assert_eq!(start.file.as_deref(), Some("build/game.rbxl"));
    assert_eq!(start.version_type, Some(VersionType::Saved));
    assert_eq!(
        start.configuration,
        Some(PlaceConfigurationConfig {
            name: Some("My Game".to_owned()),
            description: Some("Fun".to_owned()),
            max_player_count: Some(20),
            allow_copying: Some(false),
            server_fill: Some(ServerFillConfig::ReservedSlots(3)),
        })
    );
    assert_eq!(places["lobby"].version_type, Some(VersionType::Published));
    assert_eq!(places["lobby"].file, None);
    assert_eq!(
        places["lobby"].configuration.as_ref().unwrap().server_fill,
        Some(ServerFillConfig::RobloxOptimized)
    );
    assert_eq!(
        places["arena"].configuration.as_ref().unwrap().server_fill,
        Some(ServerFillConfig::Maximum)
    );
    assert_eq!(places["arena"].version_type, None);
}

#[test]
fn thumbnail_forms() {
    let parsed = experience(
        r#"    icon: marketing/icon.png
    thumbnails:
      - marketing/thumb1.png
      - { file: marketing/thumb2.png, altText: "A castle" }
      - file: marketing/thumb3.png
"#,
    );
    assert_eq!(parsed.icon.as_deref(), Some("marketing/icon.png"));
    let thumbnails = parsed.thumbnails.expect("thumbnails");
    assert_eq!(
        thumbnails,
        vec![
            ThumbnailConfig::File("marketing/thumb1.png".to_owned()),
            ThumbnailConfig::Detailed(ThumbnailDetailsConfig {
                file: "marketing/thumb2.png".to_owned(),
                alt_text: Some("A castle".to_owned()),
            }),
            ThumbnailConfig::Detailed(ThumbnailDetailsConfig {
                file: "marketing/thumb3.png".to_owned(),
                alt_text: None,
            }),
        ]
    );
    assert_eq!(thumbnails[0].file(), "marketing/thumb1.png");
    assert_eq!(thumbnails[0].alt_text(), None);
    assert_eq!(thumbnails[1].file(), "marketing/thumb2.png");
    assert_eq!(thumbnails[1].alt_text(), Some("A castle"));

    // Both forms serialize back to what was written (needed for the override merge).
    assert_eq!(
        serde_json::to_value(&thumbnails).unwrap(),
        json!([
            "marketing/thumb1.png",
            { "file": "marketing/thumb2.png", "altText": "A castle" },
            { "file": "marketing/thumb3.png" },
        ])
    );
}

#[test]
fn asset_forms() {
    let parsed = experience(
        r#"    assets:
      - assets/*
      - { file: marketing/logo.png, name: logo, alias: true }
      - file: sounds/hit.mp3
"#,
    );
    let assets = parsed.assets.expect("assets");
    assert_eq!(
        assets,
        vec![
            AssetConfig::Pattern("assets/*".to_owned()),
            AssetConfig::Detailed(AssetDetailsConfig {
                file: "marketing/logo.png".to_owned(),
                name: Some("logo".to_owned()),
                alias: Some(true),
            }),
            AssetConfig::Detailed(AssetDetailsConfig {
                file: "sounds/hit.mp3".to_owned(),
                name: None,
                alias: None,
            }),
        ]
    );
    assert_eq!(assets[0].file(), "assets/*");
    assert_eq!(assets[1].file(), "marketing/logo.png");
    assert_eq!(
        serde_json::to_value(&assets).unwrap(),
        json!([
            "assets/*",
            { "file": "marketing/logo.png", "name": "logo", "alias": true },
            { "file": "sounds/hit.mp3" },
        ])
    );
}

#[test]
fn social_links_products_passes_badges_voice_notifications() {
    let parsed = experience(
        r#"    socialLinks:
      - { title: Discord, url: "https://discord.gg/abc" }
    products:
      gems100: { name: 100 Gems, description: Shiny, price: 99, icon: marketing/gems.png }
      gems10: { name: 10 Gems, price: 9 }
    passes:
      vip: { name: VIP, description: Very important, price: 499, icon: marketing/vip.png }
      founder: { name: Founder }
    badges:
      welcome: { name: Welcome, description: Hi, icon: marketing/badge.png, enabled: false }
      winner: { name: Winner, icon: marketing/winner.png }
    spatialVoice: { enabled: true }
    notifications:
      invite: { name: Invite, content: "{displayName} invited you to {experienceName}" }
      update: { content: "{experienceName} was updated" }
"#,
    );
    assert_eq!(
        parsed.social_links,
        Some(vec![SocialLinkConfig {
            title: "Discord".to_owned(),
            url: "https://discord.gg/abc".to_owned(),
        }])
    );

    let products = parsed.products.expect("products");
    assert_eq!(
        products["gems100"],
        ProductConfig {
            name: "100 Gems".to_owned(),
            description: Some("Shiny".to_owned()),
            price: Some(99),
            managed_pricing: None,
            icon: Some("marketing/gems.png".to_owned()),
        }
    );
    assert_eq!(products["gems10"].description, None);
    assert_eq!(products["gems10"].icon, None);

    let passes = parsed.passes.expect("passes");
    assert_eq!(
        passes["vip"],
        PassConfig {
            name: "VIP".to_owned(),
            description: Some("Very important".to_owned()),
            price: Some(499),
            managed_pricing: None,
            icon: Some("marketing/vip.png".to_owned()),
        }
    );
    // A pass needs neither a price nor an icon (Mantle required the icon).
    assert_eq!(
        passes["founder"],
        PassConfig {
            name: "Founder".to_owned(),
            description: None,
            price: None,
            managed_pricing: None,
            icon: None,
        }
    );

    let badges = parsed.badges.expect("badges");
    assert_eq!(
        badges["welcome"],
        BadgeConfig {
            name: "Welcome".to_owned(),
            description: Some("Hi".to_owned()),
            icon: "marketing/badge.png".to_owned(),
            enabled: Some(false),
        }
    );
    assert_eq!(badges["winner"].enabled, None);

    assert_eq!(
        parsed.spatial_voice,
        Some(SpatialVoiceConfig { enabled: true })
    );

    let notifications = parsed.notifications.expect("notifications");
    assert_eq!(notifications["invite"].name.as_deref(), Some("Invite"));
    assert_eq!(notifications["update"].name, None);
    assert_eq!(
        notifications["update"].content,
        "{experienceName} was updated"
    );
}

#[test]
fn configs_secrets_and_restart_servers() {
    let parsed = experience(
        r#"    configs:
      mode: exclusive
      strategy: gradualRollout
      file: config/live.json
      entries:
        economy: { startingGems: 50, rates: [1, 2.5] }
        motd: hello
        enabled: true
        nothing: null
    secrets:
      MATCHMAKER_TOKEN: { env: TOKEN_VAR, domain: "*.example.com" }
      PLAIN: {}
    restartServers:
      when: placeFileChanged
      bleedOffMinutes: 5
      closeAllVersions: true
"#,
    );
    let configs = parsed.configs.expect("configs");
    assert_eq!(configs.mode, Some(ConfigMode::Exclusive));
    assert_eq!(configs.strategy, Some(ConfigStrategy::GradualRollout));
    assert_eq!(configs.file.as_deref(), Some("config/live.json"));
    let entries = configs.entries.expect("entries");
    assert_eq!(
        entries["economy"],
        json!({ "startingGems": 50, "rates": [1, 2.5] })
    );
    assert_eq!(entries["motd"], json!("hello"));
    assert_eq!(entries["enabled"], json!(true));
    assert_eq!(entries["nothing"], json!(null));

    let secrets = parsed.secrets.expect("secrets");
    assert_eq!(
        secrets["MATCHMAKER_TOKEN"],
        SecretConfig {
            env: Some("TOKEN_VAR".to_owned()),
            domain: Some("*.example.com".to_owned()),
        }
    );
    assert_eq!(secrets["PLAIN"], SecretConfig::default());

    assert_eq!(
        parsed.restart_servers,
        Some(RestartServersConfig {
            when: Some(RestartWhen::PlaceFileChanged),
            bleed_off_minutes: Some(5),
            close_all_versions: Some(true),
        })
    );

    for (text, mode) in [
        ("managed", ConfigMode::Managed),
        ("exclusive", ConfigMode::Exclusive),
        ("seed", ConfigMode::Seed),
    ] {
        let parsed = experience(&format!("    configs:\n      mode: {text}\n"));
        assert_eq!(parsed.configs.unwrap().mode, Some(mode));
    }
    for (text, strategy) in [
        ("immediate", ConfigStrategy::Immediate),
        ("gradualRollout", ConfigStrategy::GradualRollout),
    ] {
        let parsed = experience(&format!("    configs:\n      strategy: {text}\n"));
        assert_eq!(parsed.configs.unwrap().strategy, Some(strategy));
    }
    for (text, when) in [
        ("never", RestartWhen::Never),
        ("placeFileChanged", RestartWhen::PlaceFileChanged),
        ("always", RestartWhen::Always),
    ] {
        let parsed = experience(&format!("    restartServers:\n      when: {text}\n"));
        let restart = parsed.restart_servers.unwrap();
        assert_eq!(restart.when, Some(when));
        assert_eq!(restart.effective_when(), when);
    }
    // `when` defaults to never; the other settings stay unset.
    let restart = experience("    restartServers: {}\n")
        .restart_servers
        .unwrap();
    assert_eq!(restart, RestartServersConfig::default());
    assert_eq!(restart.effective_when(), RestartWhen::Never);
}

#[test]
fn unknown_keys_are_rejected_at_every_level() {
    let cases: Vec<(String, &str)> = vec![
        (
            format!("{ENVIRONMENTS}target:\n  experience: {{}}\nstae: local\n"),
            "stae",
        ),
        (
            format!("auth:\n  apiKey: X\n{ENVIRONMENTS}target:\n  experience: {{}}\n"),
            "apiKey",
        ),
        (
            "environments:\n  - label: dev\n    branch: [dev]\ntarget:\n  experience: {}\n"
                .to_owned(),
            "branch",
        ),
        (
            "environments:\n  - label: dev\n    targetOverrides:\n      icons: a.png\ntarget:\n  experience: {}\n"
                .to_owned(),
            "icons",
        ),
        (
            format!(
                "state:\n  remote: {{ region: a, bucket: b, key: c, endpont: d }}\n{ENVIRONMENTS}target:\n  experience: {{}}\n"
            ),
            "endpont",
        ),
        (
            format!("{ENVIRONMENTS}target:\n  experience:\n    thumbnail: [a.png]\n"),
            "thumbnail",
        ),
        (
            format!(
                "{ENVIRONMENTS}target:\n  experience:\n    configuration:\n      privateServerPrice: 5\n"
            ),
            "privateServerPrice",
        ),
        (
            format!(
                "{ENVIRONMENTS}target:\n  experience:\n    configuration:\n      avatarScaleConstraints:\n        depth: {{ min: 1 }}\n"
            ),
            "depth",
        ),
        (
            format!(
                "{ENVIRONMENTS}target:\n  experience:\n    configuration:\n      avatarAssetOverrides:\n        hat: 5\n"
            ),
            "hat",
        ),
        (
            format!(
                "{ENVIRONMENTS}target:\n  experience:\n    places:\n      start:\n        fil: a.rbxl\n"
            ),
            "fil",
        ),
        (
            format!(
                "{ENVIRONMENTS}target:\n  experience:\n    places:\n      start:\n        configuration:\n          maxPlayers: 5\n"
            ),
            "maxPlayers",
        ),
        (
            format!(
                "{ENVIRONMENTS}target:\n  experience:\n    thumbnails:\n      - {{ file: a.png, alt: text }}\n"
            ),
            "alt",
        ),
        (
            format!(
                "{ENVIRONMENTS}target:\n  experience:\n    assets:\n      - {{ file: a.png, aliased: true }}\n"
            ),
            "aliased",
        ),
        (
            format!(
                "{ENVIRONMENTS}target:\n  experience:\n    socialLinks:\n      - {{ title: a, url: b, kind: c }}\n"
            ),
            "kind",
        ),
        (
            format!(
                "{ENVIRONMENTS}target:\n  experience:\n    products:\n      a: {{ name: a, price: 1, cost: 2 }}\n"
            ),
            "cost",
        ),
        (
            format!(
                "{ENVIRONMENTS}target:\n  experience:\n    passes:\n      a: {{ name: a, cost: 2 }}\n"
            ),
            "cost",
        ),
        (
            format!(
                "{ENVIRONMENTS}target:\n  experience:\n    badges:\n      a: {{ name: a, icon: a.png, rarity: 2 }}\n"
            ),
            "rarity",
        ),
        (
            format!("{ENVIRONMENTS}target:\n  experience:\n    spatialVoice: {{ enabled: true, range: 5 }}\n"),
            "range",
        ),
        (
            format!(
                "{ENVIRONMENTS}target:\n  experience:\n    notifications:\n      a: {{ content: x, title: y }}\n"
            ),
            "title",
        ),
        (
            format!("{ENVIRONMENTS}target:\n  experience:\n    configs: {{ repository: x }}\n"),
            "repository",
        ),
        (
            format!(
                "{ENVIRONMENTS}target:\n  experience:\n    secrets:\n      A: {{ value: hunter2 }}\n"
            ),
            "value",
        ),
        (
            format!("{ENVIRONMENTS}target:\n  experience:\n    restartServers: {{ delay: 5 }}\n"),
            "delay",
        ),
    ];
    for (yaml, key) in cases {
        let message = parse_error(&yaml);
        assert!(
            message.contains(&format!("unknown field `{key}`")),
            "error for `{key}` should name the unknown key, got: {message}"
        );
    }
}

#[test]
fn unknown_enum_values_are_rejected() {
    let cases = [
        ("owner: team\n", "team"),
        ("payments: robux\n", "robux"),
        ("state: cloud\n", "cloud"),
    ];
    for (line, value) in cases {
        let message = parse_error(&format!(
            "{line}{ENVIRONMENTS}target:\n  experience: {{}}\n"
        ));
        assert!(
            message.contains(&format!("unknown variant `{value}`")),
            "got: {message}"
        );
    }

    let experience_cases = [
        ("    configuration:\n      genre: puzzle\n", "puzzle"),
        (
            "    configuration:\n      playableDevices: [watch]\n",
            "watch",
        ),
        (
            "    configuration:\n      playability: everyone\n",
            "everyone",
        ),
        ("    configuration:\n      paidAccess: free\n", "free"),
        (
            "    configuration:\n      privateServers: { cost: 5 }\n",
            "cost",
        ),
        ("    configuration:\n      avatarType: r30\n", "r30"),
        (
            "    places:\n      start:\n        versionType: draft\n",
            "draft",
        ),
        (
            "    places:\n      start:\n        configuration:\n          serverFill: half\n",
            "half",
        ),
        ("    configs:\n      mode: replace\n", "replace"),
        ("    configs:\n      strategy: slow\n", "slow"),
        ("    restartServers:\n      when: sometimes\n", "sometimes"),
    ];
    for (body, value) in experience_cases {
        match parse_experience(body) {
            Err(error @ ConfigError::Parse { .. }) => {
                let message = error.to_string();
                assert!(
                    message.contains(&format!("unknown variant `{value}`")),
                    "got: {message}"
                );
            }
            other => panic!("expected a parse error for `{value}`, got {other:?}"),
        }
    }
}

#[test]
fn parse_errors_carry_the_file_path_and_location() {
    let yaml = "environments:\n  - label: dev\ntarget:\n  experience:\n    configuration:\n      genre: puzzle\n";
    let error =
        neomantle_config::parse_config(yaml, std::path::Path::new("some/dir/neomantle.yml"))
            .expect_err("should not parse");
    let ConfigError::Parse {
        path, line, column, ..
    } = &error
    else {
        panic!("expected a parse error, got {error}");
    };
    assert_eq!(path, std::path::Path::new("some/dir/neomantle.yml"));
    assert_eq!(*line, Some(6));
    assert!(column.is_some());

    let message = error.to_string();
    assert!(message.contains("neomantle.yml"), "got: {message}");
    assert!(message.contains("line 6"), "got: {message}");
    assert!(
        message.contains("target.experience.configuration.genre"),
        "the key path should be in the message, got: {message}"
    );
}

#[test]
fn wrong_types_and_missing_required_keys_are_errors() {
    assert!(parse_error("target:\n  experience: {}\n").contains("missing field `environments`"));
    assert!(parse_error(ENVIRONMENTS).contains("missing field `target`"));
    assert!(
        parse_error("environments:\n  - branches: [a]\ntarget:\n  experience: {}\n")
            .contains("missing field `label`")
    );
    assert!(parse_error("").contains("missing field"));
    assert!(parse_error(": : :\n  - [").contains("neomantle.yml"));

    for body in [
        "    thumbnails: [5]\n",
        "    assets: [true]\n",
        "    thumbnails:\n      - { altText: no file }\n",
        "    products:\n      a: { price: 10 }\n",
        "    badges:\n      a: { name: a }\n",
        "    notifications:\n      a: { name: a }\n",
        "    spatialVoice: {}\n",
        "    places:\n      start:\n        configuration:\n          maxPlayerCount: many\n",
        "    configuration:\n      paidAccess: { price: -5 }\n",
    ] {
        assert!(
            matches!(parse_experience(body), Err(ConfigError::Parse { .. })),
            "should be rejected: {body}"
        );
    }
}

#[test]
fn byte_order_mark_is_tolerated() {
    let config = parse_ok(&format!(
        "\u{feff}{ENVIRONMENTS}target:\n  experience: {{}}\n"
    ));
    assert_eq!(config.environments[0].label, "dev");
}

#[test]
fn mantle_example_config_parses() {
    // examples/projects/pirate-wars/mantle.yml from the Mantle repository.
    let config = parse_ok(
        r#"
environments:
  - label: dev
    targetNamePrefix: environmentLabel
  - label: prod
    targetAccess: public

target:
  experience:
    icon: marketing/game-icon.png
    thumbnails:
      - marketing/game-thumbnail-default.png
      - marketing/game-thumbnail-fall-update.png
    configuration:
      genre: naval
      playableDevices: [computer]
      privateServers:
        price: 50
      enableStudioAccessToApis: true
    places:
      start:
        file: lobby.rbxlx
        configuration:
          name: Pirate Wars!
          description: |-
            Duke it out on the high seas in your pirate ship!

            Fall update: new cannons, new ship types!
          maxPlayerCount: 100
      battle:
        file: battle.rbxlx
        configuration:
          name: Pirate Wars! (Battle)
          description: The place you get teleported to when you join a battle
"#,
    );
    let configuration = config.target.experience().configuration.clone().unwrap();
    assert_eq!(configuration.genre, Some(Genre::Naval));
    assert_eq!(
        configuration.private_servers,
        Some(PrivateServersConfig::Price(50))
    );
    // Settings Mantle would have defaulted stay unset.
    assert_eq!(configuration.paid_access, None);
    assert_eq!(configuration.playability, None);
    assert_eq!(configuration.avatar_type, None);
}

#[test]
fn codegen_entries_parse_and_validate() {
    let dir = tempfile::tempdir().unwrap();
    let config = parse_ok(&format!(
        r#"{ENVIRONMENTS}target:
  experience:
    places:
      start: {{}}
    codegen:
      - path: src/shared/ids.luau
        dts: true
      - path: generated/products.json
        include: [products, passes]
      - path: generated/custom
        format: luau
"#
    ));
    let target = config.target.experience();
    let codegen = target.codegen.as_ref().unwrap();
    assert_eq!(codegen.len(), 3);
    assert_eq!(codegen[0].effective_format(), Some(CodegenFormat::Luau));
    assert!(codegen[0].effective_dts());
    assert_eq!(codegen[1].effective_format(), Some(CodegenFormat::Json));
    assert!(!codegen[1].effective_dts());
    assert_eq!(
        codegen[1].include.as_deref(),
        Some(&[CodegenSection::Products, CodegenSection::Passes][..])
    );
    assert_eq!(codegen[2].effective_format(), Some(CodegenFormat::Luau));
    assert!(validate_target(target, dir.path()).is_empty());

    // Invalid codegen entries are reported as problems.
    let bad = parse_ok(&format!(
        r#"{ENVIRONMENTS}target:
  experience:
    places:
      start: {{}}
    codegen:
      - path: "  "
      - path: ids.txt
      - path: ids.json
        dts: true
      - path: ids.luau
        include: []
"#
    ));
    let problems = validate_target(bad.target.experience(), dir.path());
    assert_eq!(
        problems,
        vec![
            ConfigProblem::EmptyCodegenPath,
            ConfigProblem::UnknownCodegenFormat {
                path: "ids.txt".to_owned(),
            },
            ConfigProblem::CodegenDtsRequiresLuau {
                path: "ids.json".to_owned(),
            },
            ConfigProblem::EmptyCodegenInclude {
                path: "ids.luau".to_owned(),
            },
        ]
    );
}
