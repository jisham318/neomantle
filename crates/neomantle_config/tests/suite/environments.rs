//! Environment selection and the merge of an environment into the target.

use std::cell::Cell;
use std::path::Path;
use std::process::Command;

use neomantle_config::*;
use pretty_assertions::assert_eq;

use crate::{no_git, TestProject};

const THREE_ENVIRONMENTS: &str = r#"
environments:
  - label: staging
    branches: [dev, "dev/*"]
    targetNamePrefix: environmentLabel
  - label: production
    branches: [main, "release/*"]
    tagCommit: true
    targetAccess: public
  - label: catch-dev
    branches: ["dev*"]
target:
  experience:
    places:
      start:
        configuration:
          name: Game
"#;

fn on_branch(branch: &'static str) -> impl Fn(&Path) -> Result<GitBranch, ConfigError> {
    move |_| Ok(GitBranch::Branch(branch.to_owned()))
}

fn resolve_on_branch(project: &TestProject, branch: &'static str) -> Resolution {
    resolve_project(&project.load().unwrap(), None, &on_branch(branch)).unwrap()
}

fn label_on_branch(project: &TestProject, branch: &'static str) -> Option<String> {
    resolve_on_branch(project, branch)
        .into_resolved()
        .map(|project| project.environment_label)
}

/// Resolves the single environment of a config written as environment settings + experience.
fn merged(environment: &str, experience: &str) -> ExperienceTargetConfig {
    TestProject::new(&format!(
        "environments:\n  - label: staging\n{environment}target:\n  experience:\n{experience}"
    ))
    .resolve("staging")
    .target
}

fn place_name(target: &ExperienceTargetConfig, label: &str) -> Option<String> {
    target.places.as_ref()?[label]
        .configuration
        .as_ref()?
        .name
        .clone()
}

#[test]
fn environment_by_label_does_not_consult_git() {
    let project = TestProject::new(THREE_ENVIRONMENTS);
    let loaded = project.load().unwrap();
    let resolved = resolve_project(&loaded, Some("production"), &no_git)
        .unwrap()
        .into_resolved()
        .expect("resolved");
    assert_eq!(resolved.environment_label, "production");
    assert!(resolved.tag_commit);
    assert_eq!(resolved.project_dir, project.path());
    assert_eq!(resolved.config_path, project.path().join("neomantle.yml"));
    assert!(!resolved.compat_mode);
}

#[test]
fn unknown_label_is_an_error_listing_the_labels() {
    let project = TestProject::new(THREE_ENVIRONMENTS);
    let error = resolve_project(&project.load().unwrap(), Some("prod"), &no_git).unwrap_err();
    let ConfigError::UnknownEnvironment {
        label, available, ..
    } = &error
    else {
        panic!("expected UnknownEnvironment, got {error}");
    };
    assert_eq!(label, "prod");
    assert_eq!(available, &["staging", "production", "catch-dev"]);
    let message = error.to_string();
    assert!(
        message.contains("staging, production, catch-dev"),
        "got: {message}"
    );
}

#[test]
fn environment_by_branch_glob_first_match_wins() {
    let project = TestProject::new(THREE_ENVIRONMENTS);
    assert_eq!(
        label_on_branch(&project, "main").as_deref(),
        Some("production")
    );
    assert_eq!(
        label_on_branch(&project, "release/1.2").as_deref(),
        Some("production")
    );
    // `dev` matches both `staging` and `catch-dev`; the first in config order wins.
    assert_eq!(label_on_branch(&project, "dev").as_deref(), Some("staging"));
    assert_eq!(
        label_on_branch(&project, "dev/feature").as_deref(),
        Some("staging")
    );
    // As in Mantle, `*` also matches `/`.
    assert_eq!(
        label_on_branch(&project, "dev/a/b").as_deref(),
        Some("staging")
    );
    assert_eq!(
        label_on_branch(&project, "development").as_deref(),
        Some("catch-dev")
    );
}

#[test]
fn branch_lookup_receives_the_project_dir() {
    let project = TestProject::new(THREE_ENVIRONMENTS);
    let seen = Cell::new(false);
    let lookup = |dir: &Path| {
        assert_eq!(dir, project.path());
        seen.set(true);
        Ok(GitBranch::Branch("main".to_owned()))
    };
    resolve_project(&project.load().unwrap(), None, &lookup).unwrap();
    assert!(seen.get());
}

#[test]
fn no_matching_environment_is_a_distinct_outcome_not_an_error() {
    let project = TestProject::new(THREE_ENVIRONMENTS);
    let resolution = resolve_on_branch(&project, "feature/x");
    assert_eq!(
        resolution,
        Resolution::NoEnvironment {
            branch: "feature/x".to_owned()
        }
    );
    assert_eq!(resolution.into_resolved(), None);
}

#[test]
fn no_environment_is_reported_even_if_the_target_would_not_validate() {
    // Nothing is deployed on this branch, so a missing file must not fail the command.
    let project = TestProject::new(
        "environments:\n  - label: prod\n    branches: [main]\ntarget:\n  experience:\n    icon: missing.png\n",
    );
    assert!(matches!(
        resolve_on_branch(&project, "feature/x"),
        Resolution::NoEnvironment { .. }
    ));
}

#[test]
fn detached_head_without_a_label_is_a_clear_error() {
    let project = TestProject::new(THREE_ENVIRONMENTS);
    let loaded = project.load().unwrap();
    let error = resolve_project(&loaded, None, &|_| Ok(GitBranch::Detached)).unwrap_err();
    assert!(matches!(error, ConfigError::DetachedHead { .. }));
    let message = error.to_string();
    assert!(message.contains("detached"), "got: {message}");
    assert!(message.contains("--environment"), "got: {message}");

    // With a label, a detached HEAD does not matter.
    assert!(resolve_project(&loaded, Some("staging"), &|_| Ok(GitBranch::Detached)).is_ok());
}

#[test]
fn git_failures_are_propagated() {
    let project = TestProject::new(THREE_ENVIRONMENTS);
    let failing = |dir: &Path| {
        Err(ConfigError::Git {
            dir: dir.to_path_buf(),
            message: "fatal: not a git repository".to_owned(),
        })
    };
    let error = resolve_project(&project.load().unwrap(), None, &failing).unwrap_err();
    assert!(matches!(error, ConfigError::Git { .. }));
    let message = error.to_string();
    assert!(message.contains("not a git repository"), "got: {message}");
    assert!(message.contains("--environment"), "got: {message}");
}

#[test]
fn branch_matching_ignores_invalid_patterns() {
    let patterns = vec!["[".to_owned(), "main".to_owned()];
    assert!(branch_matches("main", &patterns));
    assert!(!branch_matches("dev", &patterns));
    assert!(!branch_matches("main", &[]));
}

#[test]
fn git_current_branch_reads_a_real_repository() {
    // Uses a throwaway repository in a temp dir, never the repository this crate lives in.
    let git = |dir: &Path, args: &[&str]| {
        Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    };
    let dir = tempfile::tempdir().unwrap();
    if !git(dir.path(), &["init", "-q"]) {
        eprintln!("git is not available; skipping");
        return;
    }
    assert!(git(
        dir.path(),
        &["checkout", "-q", "-b", "feature/branch-test"]
    ));
    assert_eq!(
        git_current_branch(dir.path()).unwrap(),
        GitBranch::Branch("feature/branch-test".to_owned())
    );

    assert!(git(
        dir.path(),
        &["commit", "-q", "--allow-empty", "-m", "initial"]
    ));
    assert!(git(dir.path(), &["checkout", "-q", "--detach"]));
    assert_eq!(git_current_branch(dir.path()).unwrap(), GitBranch::Detached);
}

#[test]
fn name_prefix_environment_label() {
    let target = merged(
        "    targetNamePrefix: environmentLabel\n",
        r#"    places:
      start:
        configuration: { name: Pirate Wars! }
      battle:
        configuration: { name: Battle, description: Fight }
"#,
    );
    assert_eq!(
        place_name(&target, "start").as_deref(),
        Some("[STAGING] Pirate Wars!")
    );
    assert_eq!(
        place_name(&target, "battle").as_deref(),
        Some("[STAGING] Battle")
    );
    // Only the name changes.
    assert_eq!(
        target.places.as_ref().unwrap()["battle"]
            .configuration
            .as_ref()
            .unwrap()
            .description
            .as_deref(),
        Some("Fight")
    );
}

#[test]
fn name_prefix_custom_is_used_verbatim() {
    let target = merged(
        "    targetNamePrefix: { custom: \"DEV-\" }\n",
        "    places:\n      start:\n        configuration: { name: Game }\n",
    );
    assert_eq!(place_name(&target, "start").as_deref(), Some("DEV-Game"));
}

#[test]
fn name_prefix_leaves_places_without_a_name_unmanaged() {
    let target = merged(
        "    targetNamePrefix: environmentLabel\n",
        r#"    places:
      start: {}
      lobby:
        versionType: saved
      arena:
        configuration: { maxPlayerCount: 10 }
      named:
        configuration: { name: Named }
"#,
    );
    let places = target.places.as_ref().unwrap();
    // Mantle invented "[STAGING] Untitled Game" here.
    assert_eq!(places["start"], PlaceTargetConfig::default());
    assert_eq!(places["lobby"].configuration, None);
    assert_eq!(
        places["arena"].configuration,
        Some(PlaceConfigurationConfig {
            max_player_count: Some(10),
            ..Default::default()
        })
    );
    assert_eq!(
        place_name(&target, "named").as_deref(),
        Some("[STAGING] Named")
    );
}

#[test]
fn target_access_sets_playability() {
    // Creates the configuration block when there is none, without inventing other settings.
    let target = merged("    targetAccess: friends\n", "    places: { start: {} }\n");
    assert_eq!(
        target.configuration,
        Some(ExperienceConfigurationConfig {
            playability: Some(PlayabilityConfig::Friends),
            ..Default::default()
        })
    );

    // Replaces the target's own playability and keeps the other settings.
    let target = merged(
        "    targetAccess: public\n",
        "    places: { start: {} }\n    configuration:\n      playability: private\n      genre: rpg\n",
    );
    let configuration = target.configuration.unwrap();
    assert_eq!(configuration.playability, Some(PlayabilityConfig::Public));
    assert_eq!(configuration.genre, Some(Genre::Rpg));

    // Without targetAccess nothing is touched.
    let target = merged("", "    places: { start: {} }\n");
    assert_eq!(target.configuration, None);
}

#[test]
fn overrides_merge_mappings_per_key() {
    let target = merged(
        r#"    targetOverrides:
      configuration:
        genre: horror
      places:
        start:
          configuration:
            maxPlayerCount: 5
        extra:
          configuration: { name: Extra }
      products:
        gems: { name: Test Gems, price: 1 }
      passes:
        tester: { name: Tester }
"#,
        r#"    configuration:
      genre: naval
      avatarType: r15
    places:
      start:
        versionType: saved
        configuration:
          name: Game
          maxPlayerCount: 50
      battle:
        configuration: { name: Battle }
    products:
      gems: { name: Gems, description: Shiny, price: 99 }
    passes:
      vip: { name: VIP, price: 10 }
"#,
    );

    let configuration = target.configuration.as_ref().unwrap();
    assert_eq!(configuration.genre, Some(Genre::Horror));
    assert_eq!(configuration.avatar_type, Some(AvatarType::R15));

    let places = target.places.as_ref().unwrap();
    assert_eq!(
        places.keys().collect::<Vec<_>>(),
        ["battle", "extra", "start"]
    );
    let start = &places["start"];
    assert_eq!(start.version_type, Some(VersionType::Saved));
    assert_eq!(
        start.configuration,
        Some(PlaceConfigurationConfig {
            name: Some("Game".to_owned()),
            max_player_count: Some(5),
            ..Default::default()
        })
    );
    assert_eq!(place_name(&target, "battle").as_deref(), Some("Battle"));
    assert_eq!(place_name(&target, "extra").as_deref(), Some("Extra"));

    // A product is a mapping too: the override changes two keys and keeps the description.
    assert_eq!(
        target.products.as_ref().unwrap()["gems"],
        ProductConfig {
            name: "Test Gems".to_owned(),
            description: Some("Shiny".to_owned()),
            price: Some(1),
            managed_pricing: None,
            icon: None,
        }
    );
    let passes = target.passes.as_ref().unwrap();
    assert_eq!(passes.keys().collect::<Vec<_>>(), ["tester", "vip"]);
}

#[test]
fn overrides_replace_sequences_and_scalars() {
    let project = TestProject::new(
        r#"
environments:
  - label: staging
    targetOverrides:
      icon: staging/icon.png
      thumbnails: [staging/only.png]
      assets: []
      socialLinks:
        - { title: Staging Discord, url: "https://discord.gg/staging" }
      configuration:
        playableDevices: [computer]
        enableStudioAccessToApis: true
target:
  experience:
    places: { start: {} }
    icon: icon.png
    thumbnails: [one.png, two.png, { file: three.png, altText: Three }]
    assets: [one.png, two.png]
    socialLinks:
      - { title: Discord, url: "https://discord.gg/main" }
      - { title: Twitter, url: "https://twitter.com/main" }
    configuration:
      playableDevices: [computer, phone, tablet]
      enableStudioAccessToApis: false
"#,
    )
    .files(&[
        "icon.png",
        "one.png",
        "two.png",
        "three.png",
        "staging/icon.png",
        "staging/only.png",
    ]);
    let target = project.resolve("staging").target;

    assert_eq!(target.icon.as_deref(), Some("staging/icon.png"));
    assert_eq!(
        target.thumbnails,
        Some(vec![ThumbnailConfig::File("staging/only.png".to_owned())])
    );
    assert_eq!(target.assets, Some(vec![]));
    assert_eq!(
        target.social_links,
        Some(vec![SocialLinkConfig {
            title: "Staging Discord".to_owned(),
            url: "https://discord.gg/staging".to_owned(),
        }])
    );
    let configuration = target.configuration.unwrap();
    assert_eq!(
        configuration.playable_devices,
        Some(vec![PlayableDevice::Computer])
    );
    assert_eq!(configuration.enable_studio_access_to_apis, Some(true));
}

#[test]
fn null_in_overrides_is_ignored() {
    let project = TestProject::new(
        r#"
environments:
  - label: staging
    targetOverrides:
      icon: null
      thumbnails: ~
      configuration:
        genre: null
        paidAccess:
      places:
        start:
          file: null
          configuration:
            name: ~
target:
  experience:
    icon: icon.png
    thumbnails: [thumb.png]
    configuration:
      genre: naval
      paidAccess: { price: 25 }
    places:
      start:
        file: game.rbxl
        configuration:
          name: Game
"#,
    )
    .files(&["icon.png", "thumb.png", "game.rbxl"]);
    let target = project.resolve("staging").target;

    assert_eq!(target.icon.as_deref(), Some("icon.png"));
    assert_eq!(
        target.thumbnails,
        Some(vec![ThumbnailConfig::File("thumb.png".to_owned())])
    );
    let configuration = target.configuration.as_ref().unwrap();
    assert_eq!(configuration.genre, Some(Genre::Naval));
    assert_eq!(configuration.paid_access, Some(PaidAccessConfig::Price(25)));
    let start = &target.places.as_ref().unwrap()["start"];
    assert_eq!(start.file.as_deref(), Some("game.rbxl"));
    assert_eq!(place_name(&target, "start").as_deref(), Some("Game"));
}

#[test]
fn override_configuration_block_does_not_reset_paid_access_or_private_servers() {
    // Regression test for a Mantle bug: `paidAccess` and `privateServers` were non-optional
    // fields with defaults, so ANY `configuration` block in `targetOverrides` serialized them as
    // `disabled` and silently reset the base target's values.
    let target = merged(
        "    targetOverrides:\n      configuration:\n        genre: horror\n",
        r#"    places: { start: {} }
    configuration:
      genre: naval
      paidAccess: { price: 25 }
      privateServers: free
      playability: friends
      avatarType: r6
"#,
    );
    assert_eq!(
        target.configuration,
        Some(ExperienceConfigurationConfig {
            genre: Some(Genre::Horror),
            paid_access: Some(PaidAccessConfig::Price(25)),
            private_servers: Some(PrivateServersConfig::Free),
            playability: Some(PlayabilityConfig::Friends),
            avatar_type: Some(AvatarType::R6),
            ..Default::default()
        })
    );

    // And an override that does not mention them does not introduce them either.
    let target = merged(
        "    targetOverrides:\n      configuration:\n        genre: horror\n",
        "    places: { start: {} }\n",
    );
    assert_eq!(
        target.configuration,
        Some(ExperienceConfigurationConfig {
            genre: Some(Genre::Horror),
            ..Default::default()
        })
    );
}

#[test]
fn overrides_can_switch_between_enum_forms() {
    let target = merged(
        r#"    targetOverrides:
      configuration:
        paidAccess: disabled
        privateServers: { price: 10 }
      places:
        start:
          configuration:
            serverFill: maximum
        battle:
          configuration:
            serverFill: { reservedSlots: 2 }
"#,
        r#"    configuration:
      paidAccess: { price: 25 }
      privateServers: free
    places:
      start:
        configuration:
          serverFill: { reservedSlots: 5 }
      battle:
        configuration:
          serverFill: robloxOptimized
"#,
    );
    let configuration = target.configuration.as_ref().unwrap();
    assert_eq!(configuration.paid_access, Some(PaidAccessConfig::Disabled));
    assert_eq!(
        configuration.private_servers,
        Some(PrivateServersConfig::Price(10))
    );
    let fill = |label: &str| {
        target.places.as_ref().unwrap()[label]
            .configuration
            .as_ref()
            .unwrap()
            .server_fill
    };
    assert_eq!(fill("start"), Some(ServerFillConfig::Maximum));
    assert_eq!(fill("battle"), Some(ServerFillConfig::ReservedSlots(2)));
}

#[test]
fn merge_order_is_prefix_then_access_then_overrides() {
    let target = merged(
        r#"    targetNamePrefix: environmentLabel
    targetAccess: private
    targetOverrides:
      configuration:
        playability: friends
      places:
        start:
          configuration:
            name: Override Name
"#,
        r#"    configuration:
      playability: public
    places:
      start:
        configuration: { name: Game }
      battle:
        configuration: { name: Battle }
"#,
    );
    // Overrides are applied last, so they win over both the prefix and the access.
    assert_eq!(
        place_name(&target, "start").as_deref(),
        Some("Override Name")
    );
    assert_eq!(
        place_name(&target, "battle").as_deref(),
        Some("[STAGING] Battle")
    );
    assert_eq!(
        target.configuration.unwrap().playability,
        Some(PlayabilityConfig::Friends)
    );
}

#[test]
fn overrides_merge_config_entries_and_secrets() {
    let target = merged(
        r#"    targetOverrides:
      configs:
        strategy: gradualRollout
        entries:
          economy: { rate: 2 }
          debug: true
      secrets:
        TOKEN: { env: STAGING_TOKEN }
      restartServers:
        when: never
"#,
        r#"    places: { start: {} }
    configs:
      mode: exclusive
      entries:
        economy: { rate: 1, cap: 100 }
        motd: hi
    secrets:
      TOKEN: { env: TOKEN, domain: api.example.com }
    restartServers:
      when: always
      bleedOffMinutes: 10
"#,
    );
    let configs = target.configs.as_ref().unwrap();
    assert_eq!(configs.mode, Some(ConfigMode::Exclusive));
    assert_eq!(configs.strategy, Some(ConfigStrategy::GradualRollout));
    let entries = configs.entries.as_ref().unwrap();
    assert_eq!(
        entries["economy"],
        serde_json::json!({ "rate": 2, "cap": 100 })
    );
    assert_eq!(entries["motd"], serde_json::json!("hi"));
    assert_eq!(entries["debug"], serde_json::json!(true));

    assert_eq!(
        target.secrets.as_ref().unwrap()["TOKEN"],
        SecretConfig {
            env: Some("STAGING_TOKEN".to_owned()),
            domain: Some("api.example.com".to_owned()),
        }
    );
    assert_eq!(
        target.restart_servers,
        Some(RestartServersConfig {
            when: Some(RestartWhen::Never),
            bleed_off_minutes: Some(10),
            close_all_versions: None,
        })
    );
}

#[test]
fn environments_do_not_affect_each_other() {
    let project = TestProject::new(
        r#"
environments:
  - label: staging
    targetNamePrefix: environmentLabel
    targetAccess: private
    targetOverrides:
      configuration: { genre: horror }
  - label: production
    targetAccess: public
target:
  experience:
    configuration: { genre: naval }
    places:
      start:
        configuration: { name: Game }
"#,
    );
    let production = project.resolve("production").target;
    assert_eq!(place_name(&production, "start").as_deref(), Some("Game"));
    let configuration = production.configuration.unwrap();
    assert_eq!(configuration.genre, Some(Genre::Naval));
    assert_eq!(configuration.playability, Some(PlayabilityConfig::Public));
}

#[test]
fn resolved_project_carries_the_top_level_settings() {
    let project = TestProject::new(
        r#"
auth: { apiKeyEnv: PUBLISH_KEY }
owner: { group: 42 }
payments: personal
state: { localKey: game }
environments:
  - label: staging
    tagCommit: true
    targetOverrides:
      restartServers: { bleedOffMinutes: 3 }
  - label: production
target:
  experience:
    places: { start: {} }
    restartServers: { when: placeFileChanged }
"#,
    );
    let staging = project.resolve("staging");
    assert_eq!(staging.environment_label, "staging");
    assert_eq!(staging.auth.api_key_env.as_deref(), Some("PUBLISH_KEY"));
    assert_eq!(staging.auth.cookie_env, None);
    assert_eq!(staging.owner, OwnerConfig::Group(42));
    assert_eq!(staging.payments, PaymentsConfig::Personal);
    assert_eq!(staging.payment_source(), PaymentSource::Personal);
    assert_eq!(staging.state, StateConfig::LocalKey("game".to_owned()));
    assert!(staging.tag_commit);
    assert_eq!(
        staging.restart_servers,
        Some(RestartServersConfig {
            when: Some(RestartWhen::PlaceFileChanged),
            bleed_off_minutes: Some(3),
            close_all_versions: None,
        })
    );
    assert_eq!(staging.restart_servers, staging.target.restart_servers);

    let production = project.resolve("production");
    assert!(!production.tag_commit);
    assert_eq!(
        production
            .restart_servers
            .map(|restart| restart.effective_when()),
        Some(RestartWhen::PlaceFileChanged)
    );
}

#[test]
fn payment_source_follows_owner_and_payments() {
    let source = |header: &str| {
        TestProject::new(&format!(
            "{header}environments:\n  - label: dev\ntarget:\n  experience:\n    places: {{ start: {{}} }}\n"
        ))
        .resolve("dev")
        .payment_source()
    };
    assert_eq!(source(""), PaymentSource::Personal);
    assert_eq!(source("payments: personal\n"), PaymentSource::Personal);
    assert_eq!(source("owner: { group: 9 }\n"), PaymentSource::Group(9));
    assert_eq!(
        source("owner: { group: 9 }\npayments: owner\n"),
        PaymentSource::Group(9)
    );
    assert_eq!(
        source("owner: { group: 9 }\npayments: group\n"),
        PaymentSource::Group(9)
    );
    assert_eq!(
        source("owner: { group: 9 }\npayments: personal\n"),
        PaymentSource::Personal
    );
}

#[test]
fn merge_environment_can_be_called_directly() {
    let project = TestProject::new(THREE_ENVIRONMENTS);
    let loaded = project.load().unwrap();
    let staging = &loaded.config.environments[0];
    let target = merge_environment(staging, loaded.config.target.experience()).unwrap();
    assert_eq!(
        place_name(&target, "start").as_deref(),
        Some("[STAGING] Game")
    );
    // The config itself is not modified.
    assert_eq!(
        place_name(loaded.config.target.experience(), "start").as_deref(),
        Some("Game")
    );
}
