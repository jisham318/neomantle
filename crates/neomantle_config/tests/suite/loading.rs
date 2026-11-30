//! Config file lookup and every validation rule.

use std::path::Path;

use neomantle_config::*;
use pretty_assertions::assert_eq;

use crate::{no_problems, TestProject, ENVIRONMENTS};

fn minimal() -> String {
    format!("{ENVIRONMENTS}target:\n  experience:\n    places:\n      start: {{}}\n")
}

fn dir_with(names: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for name in names {
        std::fs::write(dir.path().join(name), minimal()).unwrap();
    }
    dir
}

#[test]
fn lookup_order_in_a_directory() {
    let cases: [(&[&str], &str, bool); 4] = [
        (
            &[
                "neomantle.yml",
                "neomantle.yaml",
                "mantle.yml",
                "mantle.yaml",
            ],
            "neomantle.yml",
            false,
        ),
        (
            &["neomantle.yaml", "mantle.yml", "mantle.yaml"],
            "neomantle.yaml",
            false,
        ),
        (&["mantle.yml", "mantle.yaml"], "mantle.yml", true),
        (&["mantle.yaml"], "mantle.yaml", true),
    ];
    for (present, expected, compat_mode) in cases {
        let dir = dir_with(present);
        let location = locate_config(dir.path()).unwrap();
        assert_eq!(location.config_path, dir.path().join(expected));
        assert_eq!(location.project_dir, dir.path());
        assert_eq!(location.compat_mode, compat_mode, "for {expected}");

        let loaded = load_config(dir.path()).unwrap();
        assert_eq!(loaded.config_path, dir.path().join(expected));
        assert_eq!(loaded.compat_mode, compat_mode);
    }
}

#[test]
fn project_argument_may_be_a_file() {
    let dir = dir_with(&["neomantle.yml", "custom.yml", "mantle.yml"]);

    let custom = load_config(&dir.path().join("custom.yml")).unwrap();
    assert_eq!(custom.config_path, dir.path().join("custom.yml"));
    assert_eq!(custom.project_dir, dir.path());
    assert!(!custom.compat_mode);

    // A Mantle file is read in compatibility mode even when named explicitly.
    let mantle = load_config(&dir.path().join("mantle.yml")).unwrap();
    assert_eq!(mantle.config_path, dir.path().join("mantle.yml"));
    assert!(mantle.compat_mode);
}

#[test]
fn missing_project_and_missing_config_are_distinct_errors() {
    let dir = dir_with(&["other.yml"]);

    let error = load_config(dir.path()).unwrap_err();
    assert!(matches!(error, ConfigError::ConfigNotFound { .. }));
    let message = error.to_string();
    for name in CONFIG_FILE_NAMES {
        assert!(message.contains(name), "got: {message}");
    }

    let error = load_config(&dir.path().join("nope")).unwrap_err();
    assert!(matches!(error, ConfigError::ProjectNotFound(_)));
    assert!(error.to_string().contains("nope"));
}

#[test]
fn parse_errors_name_the_config_file() {
    let project = TestProject::new("environments: []\ntarget:\n  experience:\n    bogus: 1\n");
    let error = project.load().unwrap_err();
    let ConfigError::Parse { path, line, .. } = &error else {
        panic!("expected a parse error, got {error}");
    };
    assert_eq!(path, &project.path().join("neomantle.yml"));
    assert_eq!(*line, Some(4));
    let message = error.to_string();
    assert!(message.contains("neomantle.yml"), "got: {message}");
    assert!(message.contains("unknown field `bogus`"), "got: {message}");
    assert!(message.contains("line 4"), "got: {message}");
}

#[test]
fn environment_labels_must_be_unique() {
    let project = TestProject::new(
        "environments:\n  - label: dev\n  - label: prod\n  - label: dev\n  - label: dev\ntarget:\n  experience: {}\n",
    );
    let error = project.load().unwrap_err();
    assert_eq!(
        error.problems(),
        [ConfigProblem::DuplicateEnvironment {
            label: "dev".to_owned()
        }]
    );
    let message = error.to_string();
    assert!(message.contains("neomantle.yml"), "got: {message}");
    assert!(message.contains("`dev`"), "got: {message}");
}

#[test]
fn environment_labels_must_not_be_empty() {
    let project = TestProject::new("environments:\n  - label: \"\"\ntarget:\n  experience: {}\n");
    assert_eq!(
        project.load().unwrap_err().problems(),
        [ConfigProblem::EmptyEnvironmentLabel]
    );
}

#[test]
fn branch_patterns_must_be_valid_globs() {
    let project = TestProject::new(
        "environments:\n  - label: dev\n    branches: [\"feature/[\"]\ntarget:\n  experience: {}\n",
    );
    let error = project.load().unwrap_err();
    assert!(matches!(
        error.problems(),
        [ConfigProblem::InvalidBranchPattern { environment, pattern, .. }]
            if environment == "dev" && pattern == "feature/["
    ));
}

#[test]
fn payments_group_requires_a_group_owner() {
    let personal = TestProject::new(&format!("payments: group\n{}", minimal()));
    assert_eq!(
        personal.load().unwrap_err().problems(),
        [ConfigProblem::PaymentsGroupRequiresGroupOwner]
    );
    let explicit = TestProject::new(&format!("owner: personal\npayments: group\n{}", minimal()));
    assert_eq!(
        explicit.load().unwrap_err().problems(),
        [ConfigProblem::PaymentsGroupRequiresGroupOwner]
    );

    let group = TestProject::new(&format!(
        "owner: {{ group: 7 }}\npayments: group\n{}",
        minimal()
    ));
    let project = group.resolve("dev");
    assert_eq!(project.payment_source(), PaymentSource::Group(7));
}

#[test]
fn all_load_time_problems_are_reported_together() {
    let project = TestProject::new(
        "payments: group\nenvironments:\n  - label: a\n  - label: a\ntarget:\n  experience: {}\n",
    );
    let error = project.load().unwrap_err();
    assert_eq!(error.problems().len(), 2);
    assert_eq!(error.to_string().lines().count(), 3);
}

#[test]
fn start_place_is_required() {
    for experience in [
        "    icon: icon.png\n",
        "    places: {}\n",
        "    places:\n      lobby: {}\n",
    ] {
        let project = TestProject::with_experience(experience).files(&["icon.png"]);
        assert_eq!(
            project.problems(),
            [ConfigProblem::MissingStartPlace],
            "for {experience}"
        );
    }
    let project = TestProject::with_experience("    places:\n      start: {}\n");
    assert_eq!(project.problems(), no_problems());
}

#[test]
fn start_place_may_come_from_overrides() {
    let project = TestProject::new(
        "environments:\n  - label: dev\n    targetOverrides:\n      places:\n        start: {}\ntarget:\n  experience: {}\n",
    );
    assert_eq!(project.problems(), no_problems());
}

#[test]
fn two_social_links_of_one_site_are_an_error() {
    let project = TestProject::with_experience(
        r#"    places: { start: {} }
    socialLinks:
      - { title: Main, url: "https://discord.gg/one" }
      - { title: Twitter, url: "https://twitter.com/me" }
      - { title: Other, url: "https://www.discord.com/invite/two" }
      - { title: X, url: "https://x.com/me" }
"#,
    );
    assert_eq!(
        project.problems(),
        [
            ConfigProblem::DuplicateSocialLink {
                site: "discord".to_owned(),
                first_url: "https://discord.gg/one".to_owned(),
                second_url: "https://www.discord.com/invite/two".to_owned(),
            },
            ConfigProblem::DuplicateSocialLink {
                site: "twitter".to_owned(),
                first_url: "https://twitter.com/me".to_owned(),
                second_url: "https://x.com/me".to_owned(),
            },
        ]
    );
}

#[test]
fn social_links_must_be_urls_of_known_sites() {
    let project = TestProject::with_experience(
        r#"    places: { start: {} }
    socialLinks:
      - { title: Site, url: "https://example.com/me" }
      - { title: Bare, url: "discord.gg/abc" }
"#,
    );
    let problems = project.problems();
    assert_eq!(problems.len(), 2);
    assert_eq!(
        problems[0],
        ConfigProblem::UnknownSocialLinkSite {
            title: "Site".to_owned(),
            url: "https://example.com/me".to_owned(),
        }
    );
    assert!(matches!(
        &problems[1],
        ConfigProblem::InvalidSocialLinkUrl { title, url, .. }
            if title == "Bare" && url == "discord.gg/abc"
    ));
}

#[test]
fn secret_names_are_validated() {
    let long = "A".repeat(65);
    let project = TestProject::with_experience(&format!(
        r#"    places: {{ start: {{}} }}
    secrets:
      GOOD_NAME_1: {{}}
      _underscore: {{}}
      1STARTS_WITH_DIGIT: {{}}
      "has-dash": {{}}
      "has space": {{}}
      {long}: {{}}
"#
    ));
    let mut names: Vec<String> = project
        .problems()
        .into_iter()
        .map(|problem| match problem {
            ConfigProblem::InvalidSecretName { name } => name,
            other => panic!("unexpected problem: {other}"),
        })
        .collect();
    names.sort();
    let mut expected = vec![
        "1STARTS_WITH_DIGIT".to_owned(),
        "has-dash".to_owned(),
        "has space".to_owned(),
        long,
    ];
    expected.sort();
    assert_eq!(names, expected);
}

#[test]
fn secret_name_rule() {
    assert!(is_valid_secret_name("A"));
    assert!(is_valid_secret_name("_"));
    assert!(is_valid_secret_name("api_key_2"));
    assert!(is_valid_secret_name(&"a".repeat(64)));
    assert!(!is_valid_secret_name(&"a".repeat(65)));
    assert!(!is_valid_secret_name(""));
    assert!(!is_valid_secret_name("2fast"));
    assert!(!is_valid_secret_name("with.dot"));
    assert!(!is_valid_secret_name("über"));
}

#[test]
fn bleed_off_minutes_must_be_1_to_60() {
    let problems = |minutes: u32| {
        TestProject::with_experience(&format!(
            "    places: {{ start: {{}} }}\n    restartServers:\n      when: always\n      bleedOffMinutes: {minutes}\n"
        ))
        .problems()
    };
    assert_eq!(
        problems(0),
        [ConfigProblem::InvalidBleedOffMinutes { value: 0 }]
    );
    assert_eq!(
        problems(61),
        [ConfigProblem::InvalidBleedOffMinutes { value: 61 }]
    );
    assert_eq!(problems(1), no_problems());
    assert_eq!(problems(60), no_problems());
}

#[test]
fn all_missing_files_are_reported_at_once() {
    let project = TestProject::with_experience(
        r#"    places:
      start: { file: build/game.rbxl }
      lobby: { file: build/lobby.rbxl }
    icon: marketing/icon.png
    thumbnails:
      - marketing/thumb1.png
      - { file: marketing/thumb2.png }
    products:
      gems: { name: Gems, price: 5, icon: marketing/gems.png }
    passes:
      vip: { name: VIP, icon: marketing/vip.png }
    badges:
      welcome: { name: Welcome, icon: marketing/badge.png }
    assets:
      - sounds/hit.mp3
      - { file: marketing/logo.png, alias: true }
    configs:
      file: config/live.json
"#,
    )
    .files(&["build/lobby.rbxl", "marketing/thumb1.png"]);

    let error = project.try_resolve("dev").unwrap_err();
    let mut missing: Vec<(String, String)> = error
        .problems()
        .iter()
        .map(|problem| match problem {
            ConfigProblem::MissingFile { path, setting } => (setting.clone(), path.clone()),
            other => panic!("unexpected problem: {other}"),
        })
        .collect();
    missing.sort();
    let expected: Vec<(String, String)> = [
        ("assets", "marketing/logo.png"),
        ("assets", "sounds/hit.mp3"),
        ("badges.welcome.icon", "marketing/badge.png"),
        ("configs.file", "config/live.json"),
        ("icon", "marketing/icon.png"),
        ("passes.vip.icon", "marketing/vip.png"),
        ("places.start.file", "build/game.rbxl"),
        ("products.gems.icon", "marketing/gems.png"),
        ("thumbnails[1]", "marketing/thumb2.png"),
    ]
    .into_iter()
    .map(|(setting, path)| (setting.to_owned(), path.to_owned()))
    .collect();
    assert_eq!(missing, expected);

    let message = error.to_string();
    assert!(message.contains("build/game.rbxl"), "got: {message}");
    assert!(message.contains("marketing/vip.png"), "got: {message}");
}

#[test]
fn files_of_other_environments_are_not_checked() {
    let project = TestProject::new(
        r#"
environments:
  - label: dev
  - label: prod
    targetOverrides:
      icon: prod-icon.png
target:
  experience:
    places: { start: {} }
"#,
    );
    assert!(project.try_resolve("dev").is_ok());
    let error = project.try_resolve("prod").unwrap_err();
    assert_eq!(
        error.problems(),
        [ConfigProblem::MissingFile {
            path: "prod-icon.png".to_owned(),
            setting: "icon".to_owned(),
        }]
    );
}

/// A file that is listed by name was meant to be an asset, so an unknown type is an error. A
/// glob also matches whatever else lies in the folder; those files are skipped (regression:
/// `assets/*` used to fail the whole config over a `Thumbs.db` or `.DS_Store`).
#[test]
fn unknown_asset_extension_is_an_error_for_a_listed_file_and_skipped_for_a_glob() {
    let project = TestProject::with_experience(
        "    places: { start: {} }\n    assets:\n      - assets/*\n      - notes.txt\n",
    )
    .files(&[
        "assets/a.png",
        "assets/readme.md",
        "assets/noext",
        "assets/Thumbs.db",
        "assets/.DS_Store",
        "notes.txt",
    ]);
    assert_eq!(
        project.problems(),
        [ConfigProblem::UnknownAssetType {
            file: "notes.txt".to_owned()
        }]
    );

    let project = TestProject::with_experience(
        "    places: { start: {} }\n    assets:\n      - assets/*\n      - { file: 'named/*', name: logo }\n",
    )
    .files(&[
        "assets/a.png",
        "assets/Thumbs.db",
        "assets/.DS_Store",
        "named/logo.png",
        "named/desktop.ini",
    ]);
    assert_eq!(project.problems(), no_problems());
    let specs = project.desired();
    let assets: Vec<&str> = specs
        .iter()
        .filter(|spec| spec.kind == "asset")
        .map(|spec| spec.id.as_str())
        .collect();
    // The skipped file does not count against "a name needs a single file" either.
    assert_eq!(assets, ["asset_assets/a.png", "asset_named/logo.png"]);
}

/// Regression: an asset glob that matched nothing was only a warning. When the build step did
/// not run (or the working directory is wrong) every asset silently left the desired graph and
/// the deploy deleted their aliases on Roblox.
#[test]
fn an_asset_glob_that_matches_nothing_is_an_error() {
    let project = TestProject::with_experience(
        "    places: { start: {} }\n    assets:\n      - build/*.png\n      - 'junk/*'\n      - assets/*\n",
    )
    .files(&["assets/a.png", "junk/Thumbs.db", "build/readme.txt"]);
    assert_eq!(
        project.problems(),
        [
            ConfigProblem::AssetPatternMatchesNothing {
                pattern: "build/*.png".to_owned()
            },
            // Matching only files that are not assets is matching nothing.
            ConfigProblem::AssetPatternMatchesNothing {
                pattern: "junk/*".to_owned()
            },
        ]
    );
    let message = project.try_resolve("dev").unwrap_err().to_string();
    assert!(
        message.contains("`build/*.png` does not match any asset file"),
        "{message}"
    );

    // The desired graph refuses to build too, rather than build without the assets.
    let project =
        TestProject::with_experience("    places: { start: {} }\n    assets:\n      - assets/*\n")
            .files(&["assets/a.png"]);
    let resolved = project.resolve("dev");
    std::fs::remove_file(project.path().join("assets/a.png")).unwrap();
    let error = build_desired(&resolved, &|_| None).unwrap_err();
    assert_eq!(
        error.problems(),
        [ConfigProblem::AssetPatternMatchesNothing {
            pattern: "assets/*".to_owned()
        }]
    );
}

#[test]
fn asset_paths_must_stay_inside_the_project() {
    // root/project is the project; root/shared and root/out.png lie outside it.
    let root = tempfile::tempdir().unwrap();
    let write = |relative: &str, content: &str| {
        let full = root.path().join(relative);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    };
    let absolute = root.path().join("out.png");
    let absolute = absolute.to_string_lossy().replace('\\', "/");
    write("shared/a.png", "png");
    write("out.png", "png");
    write("project/assets/ok.png", "png");
    write(
        "project/neomantle.yml",
        &format!(
            r#"{ENVIRONMENTS}target:
  experience:
    places: {{ start: {{}} }}
    assets:
      - ../shared/a.png
      - 'assets/../../shared/*'
      - '{absolute}'
      - ../project/assets/ok.png
      - assets/ok.png
"#
        ),
    );

    let loaded = load_config(&root.path().join("project")).unwrap();
    let error = resolve_project(&loaded, Some("dev"), &crate::no_git).unwrap_err();
    assert_eq!(
        error.problems(),
        [
            ConfigProblem::AssetOutsideProject {
                path: "../shared/a.png".to_owned()
            },
            ConfigProblem::AssetOutsideProject {
                path: "assets/../../shared/*".to_owned()
            },
            ConfigProblem::AssetOutsideProject { path: absolute },
            // Leaving the project and coming back is not resolved by looking at the disk.
            ConfigProblem::AssetOutsideProject {
                path: "../project/assets/ok.png".to_owned()
            },
        ]
    );
    assert!(error
        .to_string()
        .contains("`../shared/a.png` points outside the project directory"));
}

#[test]
fn alias_is_only_for_image_and_audio_assets() {
    let project = TestProject::with_experience(
        r#"    places: { start: {} }
    assets:
      - { file: a/logo.png, alias: true }
      - { file: a/song.ogg, alias: true }
      - { file: a/tree.fbx, alias: true }
      - { file: a/intro.mp4, alias: true }
      - { file: a/crate.rbxm, alias: false }
"#,
    )
    .files(&[
        "a/logo.png",
        "a/song.ogg",
        "a/tree.fbx",
        "a/intro.mp4",
        "a/crate.rbxm",
    ]);
    assert_eq!(
        project.problems(),
        [
            ConfigProblem::AliasNotSupported {
                file: "a/tree.fbx".to_owned(),
                asset_type: "model".to_owned(),
            },
            ConfigProblem::AliasNotSupported {
                file: "a/intro.mp4".to_owned(),
                asset_type: "video".to_owned(),
            },
        ]
    );
}

#[test]
fn an_asset_name_needs_a_single_file() {
    let project = TestProject::with_experience(
        "    places: { start: {} }\n    assets:\n      - { file: \"a/*.png\", name: logo }\n",
    )
    .files(&["a/one.png", "a/two.png"]);
    assert_eq!(
        project.problems(),
        [ConfigProblem::AssetNameMatchesSeveralFiles {
            pattern: "a/*.png".to_owned(),
            name: "logo".to_owned(),
            count: 2,
        }]
    );
}

#[test]
fn two_assets_cannot_share_an_alias() {
    let project = TestProject::with_experience(
        r#"    places: { start: {} }
    assets:
      - { file: a/logo.png, alias: true }
      - { file: b/logo.png, alias: true }
      - { file: b/logo.mp3, alias: true }
"#,
    )
    .files(&["a/logo.png", "b/logo.png", "b/logo.mp3"]);
    assert_eq!(
        project.problems(),
        [ConfigProblem::DuplicateAssetAlias {
            alias: "Images/logo".to_owned(),
            first_file: "a/logo.png".to_owned(),
            second_file: "b/logo.png".to_owned(),
        }]
    );
}

#[test]
fn invalid_asset_glob_is_an_error() {
    let project =
        TestProject::with_experience("    places: { start: {} }\n    assets:\n      - \"a/***\"\n");
    assert!(matches!(
        project.problems().as_slice(),
        [ConfigProblem::InvalidAssetPattern { pattern, .. }] if pattern == "a/***"
    ));
}

#[test]
fn validate_target_can_be_called_directly() {
    let project = TestProject::with_experience("    icon: icon.png\n");
    let loaded = project.load().unwrap();
    let problems = validate_target(loaded.config.target.experience(), Path::new(project.path()));
    assert_eq!(
        problems,
        [
            ConfigProblem::MissingStartPlace,
            ConfigProblem::MissingFile {
                path: "icon.png".to_owned(),
                setting: "icon".to_owned(),
            },
        ]
    );
    assert_eq!(validate_config(&loaded.config), no_problems());
}
