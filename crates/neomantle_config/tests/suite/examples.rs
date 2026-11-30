//! The example projects in `examples/` load, resolve and build for every environment.

use std::path::{Path, PathBuf};

use neomantle_config::{
    build_desired, load_config, resolve_project, sha256_hex, OwnerConfig, PlayabilityConfig,
    ResolvedProject, RestartWhen, StateConfig, VersionType,
};
use neomantle_core::ResourceSpec;
use pretty_assertions::assert_eq;
use serde_json::json;

use crate::{ids, no_env, no_git, spec};

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name)
}

fn resolve(name: &str, environment: &str) -> ResolvedProject {
    let loaded = load_config(&example(name))
        .unwrap_or_else(|error| panic!("example `{name}` should load: {error}"));
    assert!(!loaded.compat_mode);
    resolve_project(&loaded, Some(environment), &no_git)
        .unwrap_or_else(|error| panic!("example `{name}` should resolve: {error}"))
        .into_resolved()
        .expect("resolved")
}

fn desired(name: &str, environment: &str) -> Vec<ResourceSpec> {
    build_desired(&resolve(name, environment), &no_env)
        .unwrap_or_else(|error| panic!("example `{name}` should build: {error}"))
}

#[test]
fn getting_started_example() {
    let staging = desired("getting-started", "staging");
    assert_eq!(
        ids(&staging),
        [
            "experience_singleton",
            "place_start",
            "placeSettings_start",
            "placeFile_start",
            "experienceActivation_singleton",
        ]
    );
    assert_eq!(
        spec(&staging, "placeSettings_start").inputs,
        json!({ "name": "[STAGING] My Game", "description": "Made with neomantle" })
    );
    assert_eq!(
        spec(&staging, "experienceActivation_singleton").inputs,
        json!({ "isActive": false })
    );

    let production = desired("getting-started", "production");
    assert_eq!(
        spec(&production, "placeSettings_start").inputs["name"],
        "My Game"
    );
    assert_eq!(
        spec(&production, "experienceActivation_singleton").inputs,
        json!({ "isActive": true, "friendsOnly": false })
    );
    // `targetAccess: public` rides on the activation resource, so going public adds no
    // cookie-only resource: production has exactly the resources staging has.
    assert_eq!(ids(&production), ids(&staging));
}

#[test]
fn full_example_resolves_for_every_environment() {
    let loaded = load_config(&example("full")).unwrap();
    let labels: Vec<&str> = loaded
        .config
        .environments
        .iter()
        .map(|environment| environment.label.as_str())
        .collect();
    assert_eq!(labels, ["staging", "production", "preview"]);
    for label in labels {
        let project = resolve("full", label);
        assert_eq!(project.environment_label, label);
        assert_eq!(project.owner, OwnerConfig::Group(1234567));
        assert_eq!(
            project.state,
            StateConfig::LocalKey("full-example".to_owned())
        );
        assert_eq!(project.auth.api_key_env.as_deref(), Some("PUBLISH_KEY"));
        let specs = build_desired(&project, &no_env).unwrap();
        assert!(specs.len() > 25, "{label}: {} resources", specs.len());
    }
}

#[test]
fn full_example_uses_every_resource_kind() {
    let specs = desired("full", "production");
    for kind in neomantle_core::kinds::ALL {
        assert!(
            specs.iter().any(|spec| spec.kind == *kind),
            "the full example should have a `{kind}` resource"
        );
    }
    assert_eq!(
        ids(&specs),
        [
            "experience_singleton",
            "experienceSettings_singleton",
            "experienceLegacySettings_singleton",
            "place_start",
            "placeSettings_start",
            "placeLegacySettings_start",
            "place_arena",
            "placeSettings_arena",
            "placeLegacySettings_arena",
            "placeFile_arena",
            "placeFile_start",
            "experienceIcon_singleton",
            "experienceThumbnails_singleton",
            "gamePass_founder",
            "gamePass_vip",
            "developerProduct_gems100",
            "badge_welcome",
            "asset_assets/crate.rbxmx",
            "asset_assets/explosion.png",
            "asset_assets/music.wav",
            "asset_marketing/logo.png",
            "assetAlias_marketing/logo.png",
            "notification_invite",
            "config_singleton",
            "secret_ANALYTICS_KEY",
            "secret_MATCHMAKER_TOKEN",
            "experienceActivation_singleton",
        ]
    );

    assert_eq!(
        spec(&specs, "experience_singleton").inputs,
        json!({ "groupId": 1234567 })
    );
    assert_eq!(
        spec(&specs, "experienceSettings_singleton").inputs["socialLinks"],
        json!({
            "discord": { "title": "Join our Discord", "uri": "https://discord.gg/example" },
            "twitter": { "title": "Follow us", "uri": "https://x.com/example" },
            "robloxGroup": {
                "title": "Our group",
                "uri": "https://www.roblox.com/communities/1234567/example",
            },
        })
    );
    assert_eq!(
        spec(&specs, "asset_assets/crate.rbxmx").inputs["assetType"],
        "model"
    );
    assert_eq!(
        spec(&specs, "asset_assets/music.wav").inputs["assetType"],
        "audio"
    );
    // The inline `matchLength` wins over config/live.json; the rest of the file is kept.
    assert_eq!(
        spec(&specs, "config_singleton").inputs["entries"],
        json!({
            "economy": { "startingGems": 50, "dailyReward": 10 },
            "featureFlags": { "newLobby": false },
            "matchLength": 240,
            "motd": "Welcome to season 3",
        })
    );
    assert_eq!(
        spec(&specs, "gamePass_founder").inputs,
        json!({ "name": "Founder", "price": null })
    );
    assert_eq!(
        spec(&specs, "placeFile_start").order_after,
        ["placeFile_arena"]
    );
}

#[test]
fn full_example_environments_differ_as_configured() {
    let staging = resolve("full", "staging");
    let production = resolve("full", "production");
    let preview = resolve("full", "preview");

    let playability = |project: &ResolvedProject| {
        project
            .target
            .configuration
            .as_ref()
            .and_then(|configuration| configuration.playability)
    };
    assert_eq!(playability(&staging), Some(PlayabilityConfig::Private));
    assert_eq!(playability(&production), Some(PlayabilityConfig::Public));
    assert_eq!(playability(&preview), Some(PlayabilityConfig::Friends));

    assert!(!staging.tag_commit);
    assert!(production.tag_commit);

    let restart = |project: &ResolvedProject| project.restart_servers.expect("restartServers");
    assert_eq!(restart(&staging).effective_when(), RestartWhen::Never);
    assert_eq!(restart(&staging).bleed_off_minutes, Some(5));
    assert_eq!(
        restart(&production).effective_when(),
        RestartWhen::PlaceFileChanged
    );

    let start =
        |project: &ResolvedProject| project.target.places.as_ref().unwrap()["start"].clone();
    assert_eq!(start(&staging).version_type, Some(VersionType::Saved));
    assert_eq!(
        start(&production).version_type,
        Some(VersionType::Published)
    );
    let name = |project: &ResolvedProject| start(project).configuration.unwrap().name.unwrap();
    assert_eq!(name(&staging), "[STAGING] Sky Arena");
    assert_eq!(name(&production), "Sky Arena");
    assert_eq!(name(&preview), "[PREVIEW] Sky Arena");

    // Staging reads the matchmaker token from its own variable and keeps the domain.
    let env = |name: &str| (name == "STAGING_MATCHMAKER_TOKEN").then(|| "staging-token".to_owned());
    let specs = build_desired(&staging, &env).unwrap();
    assert_eq!(
        spec(&specs, "secret_MATCHMAKER_TOKEN").inputs,
        json!({
            "name": "MATCHMAKER_TOKEN",
            "env": "STAGING_MATCHMAKER_TOKEN",
            "valueHash": sha256_hex(b"staging-token"),
            "domain": "*.example.com",
        })
    );
    assert_eq!(
        spec(&specs, "placeFile_start").inputs["versionType"],
        "saved"
    );
    assert_eq!(
        spec(&specs, "experienceActivation_singleton").inputs,
        json!({ "isActive": false })
    );
    let activation = |project: &ResolvedProject| {
        let specs = build_desired(project, &no_env).unwrap();
        spec(&specs, "experienceActivation_singleton")
            .inputs
            .clone()
    };
    assert_eq!(
        activation(&production),
        json!({ "isActive": true, "friendsOnly": false })
    );
    assert_eq!(
        activation(&preview),
        json!({ "isActive": true, "friendsOnly": true })
    );
}
