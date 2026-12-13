//! End-to-end tests: run the built `neomantle` binary in temporary projects.
//!
//! Nothing here reaches Roblox. Every run has the credentials removed from its environment,
//! the Roblox Studio login lookup switched off, and every Roblox host pointed either at a
//! local mock server or at a port nothing listens on.
//!
//! The tests deliberately do not depend on what the Roblox provider does when it creates or
//! updates a resource; they cover the CLI's own mechanics.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};
use tempfile::TempDir;
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A port on which connections are refused at once.
const NOWHERE: &str = "http://127.0.0.1:1";

const CONFIG: &str = r#"
environments:
  - label: staging
    branches: [dev, "dev/*"]
    targetNamePrefix: environmentLabel
    targetAccess: private
  - label: production
    branches: [main]
    targetAccess: public

target:
  experience:
    places:
      start:
        file: game.rbxlx
        configuration:
          name: My Game
          description: Made with neomantle
"#;

/// A state file as documented in docs/DESIGN.md section 7.4, written by hand.
const STATE: &str = r#"version: 1
environments:
  staging:
    resources:
      - id: experience_singleton
        kind: experience
        inputs: {}
        outputs: { universeId: 4000000001, startPlaceId: 50000000000001 }
      - id: place_start
        kind: place
        inputs: { isStart: true }
        outputs: { placeId: 50000000000001 }
        dependsOn: [experience_singleton]
      - id: placeFile_start
        kind: placeFile
        inputs: { filePath: game.rbxlx, fileHash: "00ff", versionType: published }
        outputs: { version: 7 }
        dependsOn: [experience_singleton, place_start]
      - id: place_lobby
        kind: place
        inputs: { isStart: false }
        outputs: { placeId: 90000000001 }
        dependsOn: [experience_singleton]
      - id: gamePass_vip
        kind: gamePass
        inputs: { name: VIP, description: "", price: 499 }
        outputs: { gamePassId: 3, iconAssetId: 4 }
        dependsOn: [experience_singleton]
      - id: developerProduct_gems100
        kind: developerProduct
        inputs: { name: 100 Gems, description: "", price: 99 }
        outputs: { productId: 5 }
        dependsOn: [experience_singleton]
      - id: asset_marketing/logo.png
        kind: asset
        inputs: { filePath: marketing/logo.png, fileHash: "00ff", assetType: image, name: logo }
        outputs: { assetId: 6 }
      - id: config_singleton
        kind: config
        inputs: { repository: InExperienceConfig, mode: managed, strategy: immediate, entries: {} }
        outputs: { configVersion: 12 }
        dependsOn: [experience_singleton]
  production:
    resources:
      - id: experience_singleton
        kind: experience
        inputs: {}
        outputs: { universeId: 555, startPlaceId: 666 }
"#;

const STATE_FILE: &str = ".neomantle-state.yml";
const LOCK_FILE: &str = ".neomantle-state.lock";

/// A project directory with a config and the place file it references.
fn project(config: &str) -> TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("neomantle.yml"), config).expect("write config");
    std::fs::write(
        dir.path().join("game.rbxlx"),
        "<roblox version=\"4\"></roblox>\n",
    )
    .expect("write place file");
    dir
}

fn project_with_state() -> TempDir {
    let dir = project(CONFIG);
    std::fs::write(dir.path().join(STATE_FILE), STATE).expect("write state");
    dir
}

/// The binary, isolated from the machine: no credentials, no Studio login, no Roblox.
fn neomantle(base_url: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_neomantle"));
    for var in [
        "NEOMANTLE_API_KEY",
        "ROBLOX_API_KEY",
        "MANTLE_OPEN_CLOUD_API_KEY",
        "ROBLOSECURITY",
        "NO_COLOR",
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
    ] {
        command.env_remove(var);
    }
    command
        .env("NEOMANTLE_NO_STUDIO_COOKIE", "1")
        .env("NEOMANTLE_API_BASE_URL", base_url)
        .stdin(Stdio::null());
    command
}

struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run(command: &mut Command) -> Run {
    let output = command.output().expect("run neomantle");
    Run {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(output.stderr).expect("stderr is UTF-8"),
    }
}

impl Run {
    #[track_caller]
    fn assert_code(&self, expected: i32) -> &Self {
        assert_eq!(
            self.code,
            Some(expected),
            "unexpected exit code\n--- stdout ---\n{}\n--- stderr ---\n{}",
            self.stdout,
            self.stderr
        );
        self
    }

    #[track_caller]
    fn assert_stderr(&self, expected: &str) -> &Self {
        assert!(
            self.stderr.contains(expected),
            "stderr does not contain {expected:?}\n--- stderr ---\n{}",
            self.stderr
        );
        self
    }

    #[track_caller]
    fn assert_no_stdout(&self) -> &Self {
        assert_eq!(self.stdout, "", "stdout must be empty");
        self
    }
}

async fn assert_no_requests(server: &MockServer) {
    let requests = server.received_requests().await.unwrap_or_default();
    let seen: Vec<String> = requests
        .iter()
        .map(|r| format!("{} {}", r.method, r.url.path()))
        .collect();
    assert!(seen.is_empty(), "unexpected requests: {seen:?}");
}

/// No run holds the state lock any more: it can be taken. (The lock is an operating-system
/// lock on the lock file, which stays on disk between runs, so the file existing says nothing.)
#[track_caller]
fn assert_unlocked(dir: &TempDir) {
    use neomantle_engine::{LocalBackend, StateBackend};

    let backend = LocalBackend::new(dir.path(), None);
    // On a thread of its own: callers are both plain tests and tests inside a runtime.
    let locked = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .build()
                    .expect("a runtime")
                    .block_on(backend.lock())
            })
            .join()
            .expect("the locking thread")
    });
    if let Err(error) = locked {
        panic!("the state lock must be released: {error}");
    }
}

fn state_path(dir: &TempDir) -> PathBuf {
    dir.path().join(STATE_FILE)
}

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("run git");
    assert!(status.success(), "git {args:?} failed");
}

// ---------------------------------------------------------------------------------------------
// schema, usage
// ---------------------------------------------------------------------------------------------

#[test]
fn schema_prints_valid_json_and_nothing_else() {
    let result = run(neomantle(NOWHERE).arg("schema"));
    result.assert_code(0);
    assert_eq!(result.stderr, "");
    let schema: Value = serde_json::from_str(&result.stdout).expect("schema is JSON");
    assert_eq!(schema["title"], "neomantle.yml");
    assert!(schema["properties"]["target"].is_object(), "{schema}");
    assert!(result.stdout.ends_with('\n'));
}

#[test]
fn usage_errors_exit_with_2() {
    for args in [
        &["frobnicate"][..],
        &["import"],
        &["import", "--experience-id", "1", "--place", "lobby"],
        &["deploy", "--restart", "--no-restart"],
        &["plan", "--format", "xml"],
        &["restart", "--bleed-off-minutes", "90"],
    ] {
        let result = run(neomantle(NOWHERE).args(args));
        result.assert_code(2).assert_no_stdout();
    }
    run(neomantle(NOWHERE).arg("--version")).assert_code(0);
    run(neomantle(NOWHERE).arg("--help")).assert_code(0);
}

// ---------------------------------------------------------------------------------------------
// plan
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_on_a_fresh_project_shows_the_creates_and_what_is_missing() {
    let server = MockServer::start().await;
    let dir = project(CONFIG);
    let result = run(neomantle(&server.uri())
        .args(["plan", "-e", "staging"])
        .arg(dir.path()));
    result.assert_code(0).assert_no_stdout();
    for line in [
        "(environment staging)",
        "+ experience_singleton\n",
        "+ place_start\n",
        "+ placeSettings_start\n",
        "    name: \"[STAGING] My Game\"\n",
        "+ placeFile_start\n",
        "    filePath: \"game.rbxlx\"\n",
        "0 to update, 0 to replace, 0 to delete, 0 unchanged.",
        // No credentials at all: the summary must say so instead of failing.
        "Credentials:\n",
        "Cannot run:",
        // An empty state plans a brand-new experience, which a deploy would refuse to create.
        "warning: deploying this would create a new experience on Roblox",
        "`neomantle import -e staging --experience-id <id>`",
        "--create-experience",
    ] {
        result.assert_stderr(line);
    }
    // The hash is shortened, and nothing is coloured when stderr is not a terminal.
    let hash_line = result
        .stderr
        .lines()
        .find(|line| line.trim_start().starts_with("fileHash:"))
        .expect("a fileHash line");
    assert_eq!(
        hash_line.trim().len(),
        "fileHash: ".len() + 8,
        "{hash_line:?}"
    );
    assert!(!result.stderr.contains('\u{1b}'), "{:?}", result.stderr);

    // A plan changes nothing and calls nothing.
    assert!(!state_path(&dir).exists());
    assert!(!dir.path().join(LOCK_FILE).exists());
    assert_no_requests(&server).await;
}

#[test]
fn plan_json_is_the_only_thing_on_stdout() {
    let dir = project(CONFIG);
    let result = run(neomantle(NOWHERE)
        .args(["plan", "-e", "staging", "--format", "json"])
        .arg(dir.path()));
    result.assert_code(0);
    let plan: Value =
        serde_json::from_str(&result.stdout).expect("stdout is exactly one JSON value");
    assert_eq!(plan["environment"], "staging");

    let actions = plan["actions"].as_array().expect("actions");
    let action = |id: &str| {
        actions
            .iter()
            .find(|a| a["id"] == id)
            .unwrap_or_else(|| panic!("no action for {id}"))
    };
    assert_eq!(action("experience_singleton")["action"], "create");
    assert_eq!(action("experience_singleton")["kind"], "experience");
    assert_eq!(action("placeFile_start")["action"], "create");
    assert!(action("placeFile_start")["changes"]
        .as_array()
        .expect("changes")
        .iter()
        .any(|c| c["path"] == "filePath" && c["after"] == "game.rbxlx"));
    assert_eq!(plan["counts"]["create"], json!(actions.len()));
    assert_eq!(plan["counts"]["noop"], 0);

    // One credential result per action that changes something, each with a verdict.
    let auth = plan["auth"].as_array().expect("auth");
    assert_eq!(auth.len(), actions.len());
    for entry in auth {
        let via = entry["via"].as_str().expect("via");
        assert!(
            ["none", "apiKey", "cookie", "missing"].contains(&via),
            "{entry}"
        );
        if via == "missing" {
            assert!(entry["message"].is_string(), "{entry}");
        }
    }
    assert!(
        auth.iter().any(|entry| entry["via"] == "missing"),
        "without credentials something must be missing: {auth:?}"
    );

    // Requirements are camelCase like the rest of the document.
    let experience = auth
        .iter()
        .find(|entry| entry["id"] == "experience_singleton")
        .expect("the experience's check");
    assert!(
        experience["requirement"]["cookie"]["reason"].is_string(),
        "{experience}"
    );
    let settings = action("placeSettings_start");
    assert_eq!(
        settings["auth"],
        json!({"apiKey": {"scopes": ["universe.place:write"], "cookieFallback": false}})
    );
    assert!(
        !result.stdout.contains("cookie_fallback"),
        "{}",
        result.stdout
    );

    // The text rendering is not printed as well.
    assert!(
        !result.stderr.contains("+ experience_singleton"),
        "{}",
        result.stderr
    );
}

#[test]
fn plan_yaml_and_output_file() {
    let dir = project(CONFIG);
    let result = run(neomantle(NOWHERE)
        .args(["diff", "-e", "production", "--format", "yaml"])
        .arg(dir.path()));
    result.assert_code(0);
    let plan: Value = serde_yaml::from_str(&result.stdout).expect("stdout is YAML");
    assert_eq!(plan["environment"], "production");
    assert!(plan["actions"].as_array().is_some_and(|a| !a.is_empty()));
    assert!(
        !result.stdout.contains('!'),
        "no YAML tags: {}",
        result.stdout
    );

    let file = dir.path().join("out").join("plan.json");
    let result = run(neomantle(NOWHERE)
        .args(["plan", "-e", "staging", "--format", "json", "-o"])
        .arg(&file)
        .arg(dir.path()));
    result.assert_code(0).assert_no_stdout();
    let written: Value =
        serde_json::from_str(&std::fs::read_to_string(&file).expect("plan file")).expect("JSON");
    assert_eq!(written["environment"], "staging");

    // Text to a file: the same plan, uncoloured.
    let file = dir.path().join("plan.txt");
    let result = run(neomantle(NOWHERE)
        .args(["plan", "-e", "staging", "-o"])
        .arg(&file)
        .arg(dir.path()));
    result.assert_code(0).assert_no_stdout();
    let text = std::fs::read_to_string(&file).expect("plan file");
    assert!(text.contains("+ experience_singleton\n"), "{text}");
    assert!(text.contains("Plan: "), "{text}");
}

#[test]
fn plan_against_existing_state_shows_updates_and_deletes() {
    let dir = project_with_state();
    let result = run(neomantle(NOWHERE)
        .args(["plan", "-e", "staging"])
        .arg(dir.path()));
    result.assert_code(0).assert_no_stdout();
    for line in [
        // In the state with another hash: an update, shown as old → new.
        "~ placeFile_start\n",
        "    fileHash: \"00ff\" → ",
        // In the state but no longer in the config.
        "- gamePass_vip (taken off sale)\n",
        "- developerProduct_gems100 (taken off sale and renamed)\n",
        "- place_lobby (removed from the experience)\n",
        "- asset_marketing/logo.png (stays on Roblox, only forgotten)\n",
        // Each delete is checked against what deleting needs, and listed as a delete. Removing
        // a place needs the cookie (creating one does too, but for another reason) ...
        "place_lobby (delete): a .ROBLOSECURITY cookie is required because removing a place \
         from the experience has no Open Cloud API",
        // ... retiring a pass only writes ...
        "gamePass_vip (delete): needs an API key with scope game-pass:write, or a \
         .ROBLOSECURITY cookie",
        // ... and forgetting an asset or a config needs nothing at all.
        "  Nothing needed: 2 actions\n",
    ] {
        result.assert_stderr(line);
    }
    assert!(
        !result.stderr.contains("experience_singleton\n"),
        "{}",
        result.stderr
    );
    assert!(!result.stderr.contains("May fail"), "{}", result.stderr);
    // The state has its experience: nothing new would be created.
    assert!(
        !result.stderr.contains("create a new experience"),
        "{}",
        result.stderr
    );
    assert_eq!(std::fs::read_to_string(state_path(&dir)).unwrap(), STATE);
}

// ---------------------------------------------------------------------------------------------
// environment selection and config errors
// ---------------------------------------------------------------------------------------------

#[test]
fn no_environment_for_the_branch_is_not_an_error() {
    if !git_available() {
        eprintln!("git is not available; skipping");
        return;
    }
    let dir = project(CONFIG);
    git(dir.path(), &["init", "--quiet"]);
    git(
        dir.path(),
        &["symbolic-ref", "HEAD", "refs/heads/feature/login"],
    );

    for command in ["plan", "deploy", "refresh", "outputs", "restart"] {
        let result = run(neomantle(NOWHERE).arg(command).arg(dir.path()));
        result
            .assert_code(0)
            .assert_no_stdout()
            .assert_stderr("No environment")
            .assert_stderr("feature/login");
    }
    assert!(!state_path(&dir).exists());

    // A branch that does match selects its environment.
    git(dir.path(), &["symbolic-ref", "HEAD", "refs/heads/dev/x"]);
    run(neomantle(NOWHERE).arg("plan").arg(dir.path()))
        .assert_code(0)
        .assert_stderr("(environment staging)");
}

#[test]
fn an_unknown_environment_is_an_error() {
    let dir = project(CONFIG);
    run(neomantle(NOWHERE)
        .args(["plan", "-e", "nope"])
        .arg(dir.path()))
    .assert_code(1)
    .assert_no_stdout()
    .assert_stderr("`nope`")
    .assert_stderr("staging, production");
}

#[test]
fn an_invalid_config_exits_1_with_every_problem() {
    let config = r#"
payments: group
environments:
  - label: staging
  - label: staging
target:
  experience:
    places:
      start:
        file: game.rbxlx
"#;
    let dir = project(config);
    for command in ["plan", "deploy", "doctor"] {
        let result = run(neomantle(NOWHERE)
            .args([command, "-e", "staging"])
            .arg(dir.path()));
        result
            .assert_code(1)
            .assert_no_stdout()
            .assert_stderr("error: invalid config")
            .assert_stderr("\n  - ")
            .assert_stderr("`staging` is used more than once")
            .assert_stderr("`payments: group` requires a group owner");
    }
    assert!(!state_path(&dir).exists());
}

#[test]
fn config_mistakes_are_reported_not_panicked_on() {
    // An unknown key.
    let dir = project(&CONFIG.replace("targetAccess: public", "targetAcess: public"));
    run(neomantle(NOWHERE)
        .args(["plan", "-e", "staging"])
        .arg(dir.path()))
    .assert_code(1)
    .assert_stderr("error: ")
    .assert_stderr("targetAcess");

    // A file the config names that is not there.
    let dir = project(&CONFIG.replace("game.rbxlx", "missing.rbxl"));
    run(neomantle(NOWHERE)
        .args(["plan", "-e", "staging"])
        .arg(dir.path()))
    .assert_code(1)
    .assert_stderr("missing.rbxl");

    // No config at all.
    let empty = tempfile::tempdir().unwrap();
    run(neomantle(NOWHERE).arg("plan").arg(empty.path()))
        .assert_code(1)
        .assert_stderr("no config file found");
}

// ---------------------------------------------------------------------------------------------
// deploy, destroy, import, refresh: the parts that do not need Roblox
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deploy_without_credentials_fails_before_changing_anything() {
    let server = MockServer::start().await;
    let dir = project(CONFIG);
    // --create-experience lets the deploy past the new-experience check; the credentials stop it.
    let result = run(neomantle(&server.uri())
        .args(["deploy", "-e", "staging", "--create-experience"])
        .arg(dir.path()));
    result
        .assert_code(1)
        .assert_no_stdout()
        // The plan and the credential summary come first.
        .assert_stderr("+ experience_singleton\n")
        .assert_stderr("Credentials:\n")
        .assert_stderr("cannot run with the available credentials")
        .assert_stderr("Nothing was changed.");
    assert!(
        !result.stderr.contains("would create a new experience"),
        "the flag was given: {}",
        result.stderr
    );
    assert!(!state_path(&dir).exists(), "no state may be written");
    assert_unlocked(&dir);
    assert_no_requests(&server).await;

    // The same with --dry-run, and an existing state stays byte for byte what it was.
    let dir = project_with_state();
    let result = run(neomantle(&server.uri())
        .args(["deploy", "-e", "staging", "--dry-run"])
        .arg(dir.path()));
    result.assert_code(1).assert_no_stdout();
    assert_eq!(std::fs::read_to_string(state_path(&dir)).unwrap(), STATE);
    assert!(!dir.path().join(LOCK_FILE).exists());
    assert_no_requests(&server).await;
}

/// Introspection of a key that can do everything a fresh [`CONFIG`] project needs from a key.
async fn mock_full_introspection(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path("/apis/api-keys/v1/introspect"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "name": "Full Key",
            "authorizedUserId": 123,
            "enabled": true,
            "expired": false,
            "scopes": [
                {"name": "universe-places", "operations": ["write"]},
                {"name": "universe.place", "operations": ["write"]},
                {"name": "legacy-universe", "operations": ["manage"]},
            ],
        })))
        .mount(server)
        .await;
}

/// Asserts that the only requests the server saw were key introspections.
async fn assert_only_introspection(server: &MockServer) {
    let requests = server.received_requests().await.unwrap_or_default();
    let other: Vec<String> = requests
        .iter()
        .filter(|r| r.url.path() != "/apis/api-keys/v1/introspect")
        .map(|r| format!("{} {}", r.method, r.url.path()))
        .collect();
    assert!(other.is_empty(), "unexpected requests: {other:?}");
}

const NEW_EXPERIENCE: &str = "deploying this would create a new experience on Roblox";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deploy_refuses_to_create_an_experience_unless_told_to() {
    // Every credential is there: nothing but the missing flag stands in the way. This is the
    // CI job that lost its state file, or the project whose experience was never imported.
    let server = MockServer::start().await;
    mock_full_introspection(&server).await;
    let dir = project(CONFIG);
    let result = run(neomantle(&server.uri())
        .env("NEOMANTLE_API_KEY", API_KEY)
        .env("ROBLOSECURITY", COOKIE)
        .args(["deploy", "-e", "staging"])
        .arg(dir.path()));
    result
        .assert_code(1)
        .assert_no_stdout()
        // The plan is shown first, so it is clear what was refused.
        .assert_stderr("+ experience_singleton\n")
        // What would happen, how to adopt an existing experience instead, how to go ahead.
        .assert_stderr(&format!("error: {NEW_EXPERIENCE}"))
        .assert_stderr("`neomantle import -e staging --experience-id <id>`")
        .assert_stderr("--create-experience")
        .assert_stderr("Nothing was changed.");
    assert!(
        !result
            .stderr
            .contains("cannot run with the available credentials"),
        "{}",
        result.stderr
    );
    assert!(!result.stderr.contains(API_KEY) && !result.stderr.contains(COOKIE));
    assert!(!state_path(&dir).exists(), "no state may be written");
    assert_unlocked(&dir);
    // Above all, nothing was created.
    assert_only_introspection(&server).await;

    // Without credentials the answer is the same: this comes before the credential check.
    let bare = MockServer::start().await;
    let result = run(neomantle(&bare.uri())
        .args(["deploy", "-e", "staging"])
        .arg(dir.path()));
    result
        .assert_code(1)
        .assert_stderr(&format!("error: {NEW_EXPERIENCE}"));
    assert!(
        !result
            .stderr
            .contains("cannot run with the available credentials"),
        "{}",
        result.stderr
    );
    assert!(!state_path(&dir).exists());
    assert_no_requests(&bare).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dry_run_warns_about_a_new_experience_without_failing() {
    let server = MockServer::start().await;
    mock_full_introspection(&server).await;
    let dir = project(CONFIG);
    let dry_run = |flags: &[&str]| {
        run(neomantle(&server.uri())
            .env("NEOMANTLE_API_KEY", API_KEY)
            .env("ROBLOSECURITY", COOKIE)
            .args(["deploy", "-e", "staging", "--dry-run"])
            .args(flags)
            .arg(dir.path()))
    };

    // Nothing else is wrong, so the dry run succeeds; the warning comes after the plan.
    let result = dry_run(&[]);
    result
        .assert_code(0)
        .assert_no_stdout()
        .assert_stderr("+ experience_singleton\n")
        .assert_stderr(&format!("warning: {NEW_EXPERIENCE}"))
        .assert_stderr("`neomantle import -e staging --experience-id <id>`")
        .assert_stderr("--create-experience")
        .assert_stderr("Dry run: nothing was changed.");
    let position = |needle: &str| result.stderr.find(needle).expect(needle);
    assert!(position("Plan: ") < position(NEW_EXPERIENCE));
    assert!(position(NEW_EXPERIENCE) < position("Dry run:"));
    assert!(!result.stderr.contains("error:"), "{}", result.stderr);

    // With the flag there is nothing to warn about.
    let result = dry_run(&["--create-experience"]);
    result
        .assert_code(0)
        .assert_stderr("Dry run: nothing was changed.");
    assert!(!result.stderr.contains(NEW_EXPERIENCE), "{}", result.stderr);

    assert!(!state_path(&dir).exists());
    assert!(!dir.path().join(LOCK_FILE).exists());
    assert_only_introspection(&server).await;

    // The warning does not hide what else is wrong: without credentials the dry run still
    // fails, and says both.
    let bare = MockServer::start().await;
    let result = run(neomantle(&bare.uri())
        .args(["deploy", "-e", "staging", "--dry-run"])
        .arg(dir.path()));
    result
        .assert_code(1)
        .assert_stderr(&format!("warning: {NEW_EXPERIENCE}"))
        .assert_stderr("cannot run with the available credentials");
    assert_no_requests(&bare).await;
}

/// Adds a resource to the state [`write_deployed_state`] wrote, as if it had been deployed
/// earlier and has since been removed from the config.
fn add_to_state(dir: &TempDir, environment: &str, resource: Value) {
    let mut state: Value =
        serde_json::from_str(&std::fs::read_to_string(state_path(dir)).expect("state"))
            .expect("the state is JSON");
    state["environments"][environment]["resources"]
        .as_array_mut()
        .expect("resources")
        .push(resource);
    std::fs::write(
        state_path(dir),
        serde_json::to_string_pretty(&state).unwrap(),
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_delete_without_its_credential_stops_the_deploy_before_it_starts() {
    // Everything in the config is deployed and unchanged; a game pass that is no longer in the
    // config is all there is to do. The key cannot write game passes and there is no cookie.
    let server = MockServer::start().await;
    mock_introspection(&server, API_KEY).await;
    let dir = project(CONFIG);
    write_deployed_state(&dir, "staging");
    add_to_state(
        &dir,
        "staging",
        json!({
            "id": "gamePass_old",
            "kind": "gamePass",
            "inputs": {"name": "Old", "description": "", "price": 10},
            "outputs": {"gamePassId": 3},
            "dependsOn": ["experience_singleton"],
        }),
    );
    let state_before = std::fs::read_to_string(state_path(&dir)).unwrap();

    let result = run(neomantle(&server.uri())
        .env("NEOMANTLE_API_KEY", API_KEY)
        .args(["deploy", "-e", "staging"])
        .arg(dir.path()));
    result
        .assert_code(1)
        .assert_no_stdout()
        .assert_stderr("- gamePass_old (taken off sale)\n")
        .assert_stderr("  Cannot run: 1 action\n")
        // It is described as the delete it is, with what deleting needs.
        .assert_stderr(
            "    gamePass_old (delete): needs an API key with scope game-pass:write, or a \
             .ROBLOSECURITY cookie",
        )
        .assert_stderr("1 planned action cannot run with the available credentials")
        .assert_stderr("Nothing was changed.");
    assert!(!result.stderr.contains("May fail"), "{}", result.stderr);
    assert_eq!(
        std::fs::read_to_string(state_path(&dir)).unwrap(),
        state_before
    );
    assert_unlocked(&dir);
    assert_only_introspection(&server).await;

    // With a cookie the same delete can run, and the summary says which credential it uses.
    let result = run(neomantle(&server.uri())
        .env("NEOMANTLE_API_KEY", API_KEY)
        .env("ROBLOSECURITY", COOKIE)
        .args(["deploy", "-e", "staging", "--dry-run"])
        .arg(dir.path()));
    result
        .assert_code(0)
        .assert_stderr("  Cookie: 1 action\n")
        .assert_stderr("    gamePass_old (delete): no API key that grants game-pass:write")
        .assert_stderr("Dry run: nothing was changed.");
    assert!(!result.stderr.contains("Cannot run"), "{}", result.stderr);
    assert_only_introspection(&server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_delete_that_only_forgets_needs_no_credential() {
    // An asset that is no longer in the config is forgotten, not deleted: nothing is called on
    // Roblox for it, so a deploy with no credentials at all goes through.
    let server = MockServer::start().await;
    let dir = project(CONFIG);
    write_deployed_state(&dir, "staging");
    add_to_state(
        &dir,
        "staging",
        json!({
            "id": "asset_marketing/logo.png",
            "kind": "asset",
            "inputs": {"filePath": "marketing/logo.png", "fileHash": "00ff",
                       "assetType": "image", "name": "logo"},
            "outputs": {"assetId": 6},
        }),
    );

    let result = run(neomantle(&server.uri())
        .args(["deploy", "-e", "staging"])
        .arg(dir.path()));
    result
        .assert_code(0)
        .assert_no_stdout()
        .assert_stderr("- asset_marketing/logo.png (stays on Roblox, only forgotten)\n")
        .assert_stderr("Credentials:\n  Nothing needed: 1 action\n")
        .assert_stderr("Deployed: 1 deleted or retired, ");
    assert!(!result.stderr.contains("Cannot run"), "{}", result.stderr);
    assert!(!result.stderr.contains("May fail"), "{}", result.stderr);
    assert_no_requests(&server).await;

    // The asset is gone from the state, and nothing is left to do.
    let raw = run(neomantle(NOWHERE)
        .args(["outputs", "-e", "staging", "--format", "raw"])
        .arg(dir.path()));
    raw.assert_code(0);
    let raw: Value = serde_json::from_str(&raw.stdout).expect("outputs JSON");
    assert!(raw.get("asset_marketing/logo.png").is_none(), "{raw}");
    assert!(raw.get("experience_singleton").is_some(), "{raw}");
    run(neomantle(NOWHERE)
        .args(["plan", "-e", "staging"])
        .arg(dir.path()))
    .assert_code(0)
    .assert_stderr("No changes.");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn destroy_refuses_without_yes_when_there_is_no_terminal() {
    let server = MockServer::start().await;
    let dir = project_with_state();
    let result = run(neomantle(&server.uri())
        .args(["destroy", "-e", "staging"])
        .arg(dir.path()));
    result
        .assert_code(1)
        .assert_no_stdout()
        // It says what it would do, for which environment, and how to confirm.
        .assert_stderr("environment `staging`")
        .assert_stderr("8 resources")
        .assert_stderr("- gamePass_vip (taken off sale)\n")
        .assert_stderr(
            "- experience_singleton (deactivated if a credential allows it; an experience \
             cannot be deleted)\n",
        )
        .assert_stderr("--yes")
        .assert_stderr("Nothing was changed");
    assert_eq!(std::fs::read_to_string(state_path(&dir)).unwrap(), STATE);
    assert_unlocked(&dir);
    assert_no_requests(&server).await;

    // Dependents are listed before what they depend on.
    let position = |needle: &str| result.stderr.find(needle).expect(needle);
    assert!(position("- placeFile_start") < position("- place_start"));
    assert!(position("- place_start") < position("- experience_singleton"));
}

#[test]
fn destroy_and_refresh_with_no_state_have_nothing_to_do() {
    let dir = project(CONFIG);
    run(neomantle(NOWHERE)
        .args(["destroy", "-e", "staging", "--yes"])
        .arg(dir.path()))
    .assert_code(0)
    .assert_stderr("nothing to destroy");
    run(neomantle(NOWHERE)
        .args(["refresh", "-e", "staging"])
        .arg(dir.path()))
    .assert_code(0)
    .assert_stderr("nothing to refresh");
    assert_unlocked(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn import_needs_force_to_replace_existing_state() {
    let server = MockServer::start().await;
    let dir = project_with_state();
    let result = run(neomantle(&server.uri())
        .args(["import", "-e", "staging", "--experience-id", "4000000001"])
        .arg(dir.path()));
    result
        .assert_code(1)
        .assert_no_stdout()
        .assert_stderr("already has state")
        .assert_stderr("--force");
    assert_eq!(std::fs::read_to_string(state_path(&dir)).unwrap(), STATE);
    assert_unlocked(&dir);
    assert_no_requests(&server).await;

    // A --place label the config does not have is caught before anything is looked up.
    let result = run(neomantle(&server.uri())
        .args([
            "import",
            "-e",
            "staging",
            "--force",
            "--experience-id",
            "4000000001",
            "--place",
            "lobby=90000000001",
        ])
        .arg(dir.path()));
    result
        .assert_code(1)
        .assert_stderr("no place labelled `lobby`")
        .assert_stderr("places: start");
    assert_eq!(std::fs::read_to_string(state_path(&dir)).unwrap(), STATE);
    assert_no_requests(&server).await;
}

// ---------------------------------------------------------------------------------------------
// outputs
// ---------------------------------------------------------------------------------------------

fn expected_outputs() -> Value {
    json!({
        "experience": {"universeId": 4000000001u64, "startPlaceId": 50000000000001u64},
        "places": {
            "lobby": {"placeId": 90000000001u64},
            "start": {"placeId": 50000000000001u64, "version": 7},
        },
        "passes": {"vip": {"gamePassId": 3, "iconAssetId": 4}},
        "products": {"gems100": {"productId": 5}},
        "badges": {},
        "assets": {"marketing/logo.png": {"assetId": 6}},
        "notifications": {},
        "config": {"configVersion": 12},
    })
}

#[test]
fn outputs_json_from_a_hand_written_state() {
    let dir = project_with_state();
    let result = run(neomantle(NOWHERE)
        .args(["outputs", "-e", "staging"])
        .arg(dir.path()));
    result.assert_code(0);
    let outputs: Value = serde_json::from_str(&result.stdout).expect("stdout is JSON");
    assert_eq!(outputs, expected_outputs());
    // Sections come in the documented order, and the output ends with a newline.
    let order: Vec<usize> = [
        "\"experience\"",
        "\"places\"",
        "\"passes\"",
        "\"products\"",
        "\"badges\"",
        "\"assets\"",
        "\"notifications\"",
        "\"config\"",
    ]
    .iter()
    .map(|key| result.stdout.find(key).expect(key))
    .collect();
    assert!(
        order.windows(2).all(|pair| pair[0] < pair[1]),
        "{}",
        result.stdout
    );
    assert!(result.stdout.ends_with("}\n"));

    // Another environment of the same file: only its own resources, and no `config` key.
    let result = run(neomantle(NOWHERE)
        .args(["outputs", "-e", "production", "--format", "json"])
        .arg(dir.path()));
    result.assert_code(0);
    let outputs: Value = serde_json::from_str(&result.stdout).expect("stdout is JSON");
    assert_eq!(
        outputs,
        json!({
            "experience": {"universeId": 555, "startPlaceId": 666},
            "places": {}, "passes": {}, "products": {}, "badges": {}, "assets": {},
            "notifications": {},
        })
    );
    assert_eq!(std::fs::read_to_string(state_path(&dir)).unwrap(), STATE);
}

#[test]
fn outputs_yaml_and_raw_and_file() {
    let dir = project_with_state();
    let result = run(neomantle(NOWHERE)
        .args(["outputs", "-e", "staging", "--format", "yaml"])
        .arg(dir.path()));
    result.assert_code(0);
    let outputs: Value = serde_yaml::from_str(&result.stdout).expect("stdout is YAML");
    assert_eq!(outputs, expected_outputs());
    assert!(
        result.stdout.contains("universeId: 4000000001\n"),
        "{}",
        result.stdout
    );

    let result = run(neomantle(NOWHERE)
        .args(["outputs", "-e", "staging", "--format", "raw"])
        .arg(dir.path()));
    result.assert_code(0);
    let raw: Value = serde_json::from_str(&result.stdout).expect("stdout is JSON");
    let entries = raw.as_object().expect("an object");
    assert_eq!(entries.len(), 8);
    assert_eq!(
        raw["placeFile_start"],
        json!({"kind": "placeFile", "outputs": {"version": 7}})
    );
    assert_eq!(
        raw["asset_marketing/logo.png"],
        json!({"kind": "asset", "outputs": {"assetId": 6}})
    );
    let ids: Vec<&String> = entries.keys().collect();
    let mut sorted = ids.clone();
    sorted.sort();
    assert_eq!(ids, sorted, "raw output is sorted by id");

    let file = dir.path().join("build").join("outputs.json");
    let result = run(neomantle(NOWHERE)
        .args(["outputs", "-e", "staging", "-o"])
        .arg(&file)
        .arg(dir.path()));
    result.assert_code(0).assert_no_stdout();
    let written: Value =
        serde_json::from_str(&std::fs::read_to_string(&file).expect("outputs file")).expect("JSON");
    assert_eq!(written, expected_outputs());
}

#[test]
fn outputs_without_state_is_an_error_with_a_hint() {
    let dir = project(CONFIG);
    run(neomantle(NOWHERE)
        .args(["outputs", "-e", "staging"])
        .arg(dir.path()))
    .assert_code(1)
    .assert_no_stdout()
    .assert_stderr("has no state")
    .assert_stderr("neomantle deploy")
    .assert_stderr("neomantle import");
}

#[test]
fn a_state_from_a_newer_version_asks_for_an_upgrade() {
    let dir = project(CONFIG);
    std::fs::write(state_path(&dir), "version: 99\nenvironments: {}\n").unwrap();
    run(neomantle(NOWHERE)
        .args(["outputs", "-e", "staging"])
        .arg(dir.path()))
    .assert_code(1)
    .assert_stderr("upgrade neomantle");
}

// ---------------------------------------------------------------------------------------------
// doctor, restart, env files: against a mock of the Roblox endpoints the CLI itself calls
// ---------------------------------------------------------------------------------------------

const API_KEY: &str = "test-key-value-that-must-never-be-printed";
const COOKIE: &str = "test-cookie-value-that-must-never-be-printed";

async fn mock_introspection(server: &MockServer, key: &str) {
    Mock::given(method("POST"))
        .and(path("/apis/api-keys/v1/introspect"))
        .and(body_partial_json(json!({ "apiKey": key })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "name": "Publish Key",
            "authorizedUserId": 123,
            "enabled": true,
            "expired": false,
            "scopes": [
                {"name": "universe-places", "operations": ["write"], "universeIds": ["111", "4000000001"]},
                {"name": "universe", "operations": ["write"]},
                {"name": "asset", "operations": ["read", "write"], "groupIds": ["7000001"]},
                {"name": "asset-permissions", "operations": ["write"]},
            ],
        })))
        .mount(server)
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_reports_the_key_and_the_cookie_without_printing_them() {
    let server = MockServer::start().await;
    mock_introspection(&server, API_KEY).await;
    Mock::given(method("GET"))
        .and(path("/users/v1/users/authenticated"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 156,
            "name": "builderman",
            "displayName": "Builderman",
        })))
        .mount(&server)
        .await;

    let dir = project_with_state();
    let result = run(neomantle(&server.uri())
        .env("NEOMANTLE_API_KEY", API_KEY)
        .env("ROBLOSECURITY", COOKIE)
        .args(["doctor", "-e", "staging", "-v"])
        .arg(dir.path()));
    result.assert_no_stdout();
    for line in [
        "Config: ",
        "Environment: staging\n",
        "API key: set in $NEOMANTLE_API_KEY\n",
        "  name: Publish Key\n",
        "  acts as user: 123\n",
        "  status: enabled\n",
        "    asset:read, asset:write  [groups 7000001]\n",
        "    asset-permissions:write\n",
        "    universe:write\n",
        "    universe-places:write  [experiences 111, 4000000001]\n",
        "Cookie: set in $ROBLOSECURITY\n",
        "  logged in as: builderman (user 156)\n",
        "What environment `staging` needs:\n",
        "RESOURCE KIND",
        "Verdict: ",
    ] {
        result.assert_stderr(line);
    }
    // Whatever the verdict, the exit code follows it.
    let ready = result.stderr.contains("Verdict: ready");
    assert_eq!(
        result.code,
        Some(if ready { 0 } else { 1 }),
        "{}",
        result.stderr
    );
    // Not even with -v.
    assert!(!result.stderr.contains(API_KEY) && !result.stderr.contains(COOKIE));

    // doctor reads; it never writes.
    assert_eq!(std::fs::read_to_string(state_path(&dir)).unwrap(), STATE);
    assert!(!dir.path().join(LOCK_FILE).exists());
    let requests = server.received_requests().await.unwrap();
    assert!(
        requests
            .iter()
            .all(|r| r.method.as_str() == "GET" || r.url.path() == "/apis/api-keys/v1/introspect"),
        "doctor must only read: {:?}",
        requests
            .iter()
            .map(|r| format!("{} {}", r.method, r.url.path()))
            .collect::<Vec<_>>()
    );
    let introspections = requests
        .iter()
        .filter(|r| r.url.path() == "/apis/api-keys/v1/introspect")
        .count();
    assert_eq!(introspections, 1, "the key is introspected once per run");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_without_credentials_is_not_ready() {
    let server = MockServer::start().await;
    let dir = project(CONFIG);
    let result = run(neomantle(&server.uri())
        .args(["doctor", "-e", "staging"])
        .arg(dir.path()));
    result
        .assert_code(1)
        .assert_no_stdout()
        .assert_stderr(
            "API key: not set (looked in $NEOMANTLE_API_KEY, $ROBLOX_API_KEY, \
             $MANTLE_OPEN_CLOUD_API_KEY)\n",
        )
        .assert_stderr("Cookie: not set (looked in $ROBLOSECURITY)\n")
        .assert_stderr("MISSING")
        .assert_stderr("Verdict: NOT READY");
    assert_no_requests(&server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_leaves_the_studio_login_alone_unless_asked() {
    // This run may look for a Roblox Studio login as far as its environment is concerned, and
    // the machine running the test may well have one. doctor must not look without
    // --check-cookie, so nothing can be sent with it. (Every host is the mock server.)
    let server = MockServer::start().await;
    let dir = project(CONFIG);
    let result = run(neomantle(&server.uri())
        .env_remove("NEOMANTLE_NO_STUDIO_COOKIE")
        .args(["doctor", "-e", "staging"])
        .arg(dir.path()));
    result
        .assert_code(1)
        .assert_stderr(
            "Cookie: not set in $ROBLOSECURITY. doctor does not look for a Roblox Studio login",
        )
        .assert_stderr("--check-cookie")
        .assert_stderr("Verdict: NOT READY");
    assert!(!result.stderr.contains("logged in as"), "{}", result.stderr);
    assert_no_requests(&server).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_flags_a_key_that_cannot_be_verified() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/apis/api-keys/v1/introspect"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({
            "code": "UNAUTHENTICATED",
            "message": "Invalid API Key",
        })))
        .mount(&server)
        .await;
    let dir = project(&CONFIG.replace(
        "environments:",
        "auth:\n  apiKeyEnv: PUBLISH_KEY\n  cookieEnv: CI_COOKIE\n\nenvironments:",
    ));
    let result = run(neomantle(&server.uri())
        .env("PUBLISH_KEY", API_KEY)
        // The default variable must be ignored when the config names another one.
        .env("NEOMANTLE_API_KEY", "some-other-key")
        .args(["doctor", "-e", "staging"])
        .arg(dir.path()));
    result
        .assert_code(1)
        .assert_stderr("API key: set in $PUBLISH_KEY\n")
        .assert_stderr("could not be checked")
        .assert_stderr("Cookie: not set (looked in $CI_COOKIE)\n")
        .assert_stderr("the API key in $PUBLISH_KEY could not be verified")
        .assert_stderr("Verdict: NOT READY");
    assert!(!result.stderr.contains(API_KEY), "{}", result.stderr);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn env_files_supply_credentials_and_the_real_environment_wins() {
    let dir = project(CONFIG);
    let first = dir.path().join("first.env");
    let second = dir.path().join("second.env");
    std::fs::write(
        &first,
        "# shared\nexport NEOMANTLE_API_KEY=\"key-from-first-file\"\n",
    )
    .unwrap();
    std::fs::write(&second, "NEOMANTLE_API_KEY='key-from-second-file' # wins\n").unwrap();

    // Later files win over earlier ones.
    let server = MockServer::start().await;
    mock_introspection(&server, "key-from-second-file").await;
    let result = run(neomantle(&server.uri())
        .arg("--env-file")
        .arg(&first)
        .arg("--env-file")
        .arg(&second)
        .args(["doctor", "-e", "staging"])
        .arg(dir.path()));
    result
        .assert_stderr("API key: set in $NEOMANTLE_API_KEY\n")
        .assert_stderr("  name: Publish Key\n");

    // A variable that is already set is left alone.
    let server = MockServer::start().await;
    mock_introspection(&server, "key-from-the-environment").await;
    let result = run(neomantle(&server.uri())
        .env("NEOMANTLE_API_KEY", "key-from-the-environment")
        .args(["doctor", "-e", "staging", "--env-file"])
        .arg(&first)
        .arg(dir.path()));
    result.assert_stderr("  name: Publish Key\n");

    // A variable that is set but empty (how CI exports a secret the job may not see) does not
    // shadow the file: it would be treated as "no API key" afterwards.
    let server = MockServer::start().await;
    mock_introspection(&server, "key-from-first-file").await;
    let result = run(neomantle(&server.uri())
        .env("NEOMANTLE_API_KEY", "")
        .args(["doctor", "-e", "staging", "--env-file"])
        .arg(&first)
        .arg(dir.path()));
    result
        .assert_stderr("API key: set in $NEOMANTLE_API_KEY\n")
        .assert_stderr("  name: Publish Key\n");

    // A broken env file stops the run and does not echo its content.
    std::fs::write(&first, "GOOD=1\nthis line holds a secret\n").unwrap();
    let result = run(neomantle(NOWHERE)
        .arg("--env-file")
        .arg(&first)
        .args(["plan", "-e", "staging"])
        .arg(dir.path()));
    result
        .assert_code(1)
        .assert_stderr("first.env")
        .assert_stderr("line 2");
    assert!(!result.stderr.contains("secret"), "{}", result.stderr);
    run(neomantle(NOWHERE).args(["schema", "--env-file", "does-not-exist.env"]))
        .assert_code(1)
        .assert_stderr("does-not-exist.env");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_calls_open_cloud_for_the_experience_in_the_state() {
    let server = MockServer::start().await;
    mock_introspection(&server, API_KEY).await;
    Mock::given(method("POST"))
        .and(path("/apis/cloud/v2/universes/4000000001:restartServers"))
        .and(header("x-api-key", API_KEY))
        .and(body_partial_json(json!({
            "bleedOffServers": true,
            "bleedOffDurationMinutes": 5,
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&server)
        .await;

    let dir = project_with_state();
    let result = run(neomantle(&server.uri())
        .env("NEOMANTLE_API_KEY", API_KEY)
        .args(["restart", "-e", "staging", "--bleed-off-minutes", "5"])
        .arg(dir.path()));
    result
        .assert_code(0)
        .assert_no_stdout()
        .assert_stderr("experience 4000000001")
        .assert_stderr("draining for 5 min")
        .assert_stderr("Restart requested.");
    assert!(!result.stderr.contains(API_KEY));
    server.verify().await;
    assert_eq!(std::fs::read_to_string(state_path(&dir)).unwrap(), STATE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_needs_an_experience_and_a_key() {
    // No state: nothing to restart, and nothing is called.
    let server = MockServer::start().await;
    let dir = project(CONFIG);
    run(neomantle(&server.uri())
        .env("NEOMANTLE_API_KEY", API_KEY)
        .args(["restart", "-e", "staging"])
        .arg(dir.path()))
    .assert_code(1)
    .assert_stderr("no experience in its state");
    assert_no_requests(&server).await;

    // No key: the error says which scope is needed.
    let dir = project_with_state();
    run(neomantle(&server.uri())
        .args(["restart", "-e", "staging"])
        .arg(dir.path()))
    .assert_code(1)
    .assert_stderr("could not restart servers")
    .assert_stderr("universe:write");
    assert_no_requests(&server).await;
}

// ---------------------------------------------------------------------------------------------
// deploy with nothing to change: the whole deploy path without a single provider operation
// ---------------------------------------------------------------------------------------------

/// The slot a plan's field path (`a.b[2].c`) points at, created as needed.
fn slot<'a>(mut current: &'a mut Value, field_path: &str) -> &'a mut Value {
    if field_path.is_empty() {
        return current;
    }
    for segment in field_path.split('.') {
        let mut parts = segment.split('[');
        let key = parts.next().unwrap_or_default();
        if !current.is_object() {
            *current = json!({});
        }
        current = current
            .as_object_mut()
            .expect("an object")
            .entry(key.to_owned())
            .or_insert(Value::Null);
        for index in parts {
            let index: usize = index.trim_end_matches(']').parse().expect("an index");
            if !current.is_array() {
                *current = json!([]);
            }
            let items = current.as_array_mut().expect("an array");
            while items.len() <= index {
                items.push(Value::Null);
            }
            current = &mut items[index];
        }
    }
    current
}

/// Writes a state in which every resource of a fresh project's plan already exists with
/// exactly the planned inputs, as if a deploy had just finished. (JSON is YAML.)
fn write_deployed_state(dir: &TempDir, environment: &str) {
    let result = run(neomantle(NOWHERE)
        .args(["plan", "-e", environment, "--format", "json"])
        .arg(dir.path()));
    result.assert_code(0);
    let plan: Value = serde_json::from_str(&result.stdout).expect("plan JSON");
    let resources: Vec<Value> = plan["actions"]
        .as_array()
        .expect("actions")
        .iter()
        .map(|action| {
            assert_eq!(action["action"], "create", "a fresh project only creates");
            let mut inputs = json!({});
            for change in action["changes"].as_array().expect("changes") {
                *slot(&mut inputs, change["path"].as_str().expect("path")) = change["after"].clone();
            }
            let outputs = if action["kind"] == "experience" {
                json!({"universeId": 4000000001u64, "startPlaceId": 50000000000001u64})
            } else {
                json!({})
            };
            json!({"id": action["id"], "kind": action["kind"], "inputs": inputs, "outputs": outputs})
        })
        .collect();
    let state = json!({"version": 1, "environments": {environment: {"resources": resources}}});
    std::fs::write(
        state_path(dir),
        serde_json::to_string_pretty(&state).unwrap(),
    )
    .unwrap();

    // The premise of the tests below: against this state there is nothing to do.
    let result = run(neomantle(NOWHERE)
        .args(["plan", "-e", environment])
        .arg(dir.path()));
    result.assert_code(0).assert_stderr("No changes.");
}

async fn mock_restart(server: &MockServer, body: Value) {
    Mock::given(method("POST"))
        .and(path("/apis/cloud/v2/universes/4000000001:restartServers"))
        .and(header("x-api-key", API_KEY))
        .and(body_partial_json(body))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(server)
        .await;
}

async fn restart_requests(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|r| r.url.path().ends_with(":restartServers"))
        .map(|r| serde_json::from_slice(&r.body).expect("restart body is JSON"))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deploy_with_nothing_to_change_succeeds_and_keeps_the_state() {
    let server = MockServer::start().await;
    mock_introspection(&server, API_KEY).await;
    mock_restart(&server, json!({})).await;
    let dir = project(CONFIG);
    write_deployed_state(&dir, "staging");

    let result = run(neomantle(&server.uri())
        .env("NEOMANTLE_API_KEY", API_KEY)
        .args(["deploy", "-e", "staging"])
        .arg(dir.path()));
    result
        .assert_code(0)
        .assert_no_stdout()
        .assert_stderr("No changes.")
        .assert_stderr("Deployed: ")
        .assert_stderr("unchanged.")
        .assert_stderr("Experience: https://www.roblox.com/games/50000000000001\n");
    assert!(!result.stderr.contains("Credentials:"), "{}", result.stderr);
    assert!(!result.stderr.contains("Restart"), "{}", result.stderr);
    assert!(!result.stderr.contains(API_KEY));

    // The state went through a locked session and is still what it was.
    assert_unlocked(&dir);
    let outputs = run(neomantle(NOWHERE)
        .args(["outputs", "-e", "staging"])
        .arg(dir.path()));
    outputs.assert_code(0);
    let outputs: Value = serde_json::from_str(&outputs.stdout).expect("outputs JSON");
    assert_eq!(
        outputs["experience"],
        json!({"universeId": 4000000001u64, "startPlaceId": 50000000000001u64})
    );
    run(neomantle(NOWHERE)
        .args(["plan", "-e", "staging"])
        .arg(dir.path()))
    .assert_code(0)
    .assert_stderr("No changes.");

    // Nothing was created, updated or restarted: only the key was looked at, if anything.
    let requests = server.received_requests().await.unwrap();
    assert!(
        requests
            .iter()
            .all(|r| r.url.path() == "/apis/api-keys/v1/introspect"),
        "{:?}",
        requests
            .iter()
            .map(|r| format!("{} {}", r.method, r.url.path()))
            .collect::<Vec<_>>()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deploy_restarts_servers_as_the_flags_and_the_config_say() {
    let server = MockServer::start().await;
    mock_introspection(&server, API_KEY).await;
    mock_restart(&server, json!({})).await;
    let deploy = |dir: &TempDir, flags: &[&str]| {
        run(neomantle(&server.uri())
            .env("NEOMANTLE_API_KEY", API_KEY)
            .args(["deploy", "-e", "staging"])
            .args(flags)
            .arg(dir.path()))
    };

    // No `restartServers` in the config: only --restart restarts.
    let dir = project(CONFIG);
    write_deployed_state(&dir, "staging");
    deploy(&dir, &[]).assert_code(0);
    assert_eq!(restart_requests(&server).await.len(), 0);
    deploy(&dir, &["--restart"])
        .assert_code(0)
        .assert_stderr("Restarting servers (servers on older versions, immediately) because --restart was given")
        .assert_stderr("Restart requested.");
    assert_eq!(restart_requests(&server).await, vec![json!({})]);
    // A dry run never restarts.
    deploy(&dir, &["--restart", "--dry-run"])
        .assert_code(0)
        .assert_stderr("Dry run: nothing was changed.");
    assert_eq!(restart_requests(&server).await.len(), 1);

    // `when: always` restarts after every successful deploy, with the configured options;
    // --no-restart overrides it. `restartServers` is not a resource, so the state still matches.
    let config = format!(
        "{CONFIG}    restartServers:\n      when: always\n      bleedOffMinutes: 10\n      closeAllVersions: true\n"
    );
    let dir = project(&config);
    write_deployed_state(&dir, "staging");
    deploy(&dir, &["--no-restart"])
        .assert_code(0)
        .assert_stderr("Servers are not restarted: --no-restart was given.");
    assert_eq!(restart_requests(&server).await.len(), 1);
    deploy(&dir, &[])
        .assert_code(0)
        .assert_stderr("because restartServers.when is `always`")
        .assert_stderr("all servers, draining for 10 min");
    assert_eq!(
        restart_requests(&server).await.last(),
        Some(&json!({
            "closeAllVersions": true,
            "bleedOffServers": true,
            "bleedOffDurationMinutes": 10,
        }))
    );

    // `when: placeFileChanged` with no place published: no restart.
    let dir = project(&config.replace("when: always", "when: placeFileChanged"));
    write_deployed_state(&dir, "staging");
    deploy(&dir, &[]).assert_code(0);
    assert_eq!(restart_requests(&server).await.len(), 2);

    // A place file that left the config is only forgotten by the deploy. That changes a
    // `placeFile_*` resource, but publishes nothing: still no restart.
    let dir = project(&config.replace("when: always", "when: placeFileChanged"));
    write_deployed_state(&dir, "staging");
    add_to_state(
        &dir,
        "staging",
        json!({
            "id": "placeFile_old",
            "kind": "placeFile",
            "inputs": {"filePath": "old.rbxlx", "fileHash": "00ff", "versionType": "published"},
            "outputs": {"version": 3},
            "dependsOn": ["experience_singleton"],
        }),
    );
    let result = deploy(&dir, &[]);
    result
        .assert_code(0)
        .assert_stderr("- placeFile_old")
        .assert_stderr("Deployed: 1 deleted or retired, ");
    assert!(!result.stderr.contains("Restart"), "{}", result.stderr);
    assert_eq!(restart_requests(&server).await.len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_that_fails_fails_the_deploy() {
    let server = MockServer::start().await;
    mock_introspection(&server, API_KEY).await;
    Mock::given(method("POST"))
        .and(path("/apis/cloud/v2/universes/4000000001:restartServers"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "code": "PERMISSION_DENIED",
            "message": "The caller does not have permission",
        })))
        .mount(&server)
        .await;
    let dir = project(CONFIG);
    write_deployed_state(&dir, "staging");
    run(neomantle(&server.uri())
        .env("NEOMANTLE_API_KEY", API_KEY)
        .args(["deploy", "-e", "staging", "--restart"])
        .arg(dir.path()))
    .assert_code(1)
    .assert_stderr("Deployed: ")
    .assert_stderr("could not restart servers")
    .assert_stderr("The caller does not have permission");
    assert_unlocked(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_that_cannot_be_done_stops_the_deploy_before_it_starts() {
    // `when: always` and no API key: the restart after the deploy could not be done, which is
    // known up front, so nothing is started. --no-restart deploys without it.
    let server = MockServer::start().await;
    let dir = project(&format!(
        "{CONFIG}    restartServers:\n      when: always\n"
    ));
    write_deployed_state(&dir, "staging");
    let state_before = std::fs::read_to_string(state_path(&dir)).unwrap();

    run(neomantle(&server.uri())
        .args(["deploy", "-e", "staging"])
        .arg(dir.path()))
    .assert_code(1)
    .assert_stderr("servers could not be restarted after this deploy")
    .assert_stderr("universe:write")
    .assert_stderr("Nothing was changed.")
    .assert_stderr("--no-restart");
    assert_eq!(
        std::fs::read_to_string(state_path(&dir)).unwrap(),
        state_before
    );
    assert_unlocked(&dir);

    run(neomantle(&server.uri())
        .args(["deploy", "-e", "staging", "--no-restart"])
        .arg(dir.path()))
    .assert_code(0)
    .assert_stderr("Deployed: ");
    assert_no_requests(&server).await;
}

// ---------------------------------------------------------------------------------------------
// state
// ---------------------------------------------------------------------------------------------

#[test]
fn state_transfer_with_local_state_has_nothing_to_do() {
    let dir = project_with_state();
    for direction in ["download", "upload"] {
        run(neomantle(NOWHERE)
            .args(["state", direction])
            .arg(dir.path()))
        .assert_code(0)
        .assert_no_stdout()
        .assert_stderr("local file")
        .assert_stderr(&format!("nothing to {direction}"));
    }
    assert_eq!(std::fs::read_to_string(state_path(&dir)).unwrap(), STATE);
}

#[test]
fn remote_state_without_credentials_says_which_variable_is_missing() {
    let config = CONFIG.replace(
        "environments:",
        "state:\n  remote:\n    region: auto\n    bucket: states\n    key: game\n    endpoint: http://127.0.0.1:1\n\nenvironments:",
    );
    let dir = project(&config);
    for args in [&["state", "download"][..], &["plan", "-e", "staging"]] {
        run(neomantle(NOWHERE).args(args).arg(dir.path()))
            .assert_code(1)
            .assert_stderr("AWS_ACCESS_KEY_ID");
    }
}

/// What [`STATE`] might have looked like a week earlier: one environment, three resources
/// (sorted by id, as neomantle writes them).
const OLDER_STATE: &str = r#"version: 1
environments:
  staging:
    resources:
      - id: experience_singleton
        kind: experience
        inputs: {}
        outputs: { universeId: 4000000001, startPlaceId: 50000000000001 }
      - id: gamePass_old
        kind: gamePass
        inputs: { name: Old, description: "", price: 1 }
        outputs: { gamePassId: 2 }
        dependsOn: [experience_singleton]
      - id: place_start
        kind: place
        inputs: { isStart: true }
        outputs: { placeId: 50000000000001 }
        dependsOn: [experience_singleton]
"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn state_download_and_upload_copy_the_whole_file() {
    let store = MockServer::start().await;
    let object = "/states/game.neomantle-state.yml";
    Mock::given(method("GET"))
        .and(path(object))
        .respond_with(ResponseTemplate::new(200).set_body_string(STATE))
        .mount(&store)
        .await;
    Mock::given(method("PUT"))
        .and(path(object))
        .respond_with(ResponseTemplate::new(200))
        .mount(&store)
        .await;
    let config = CONFIG.replace(
        "environments:",
        &format!(
            "state:\n  remote:\n    region: auto\n    bucket: states\n    key: game\n    endpoint: {}\n\nenvironments:",
            store.uri()
        ),
    );
    let dir = project(&config);
    let with_store = |command: &mut Command| {
        command
            .env("AWS_ACCESS_KEY_ID", "test-access-key")
            .env("AWS_SECRET_ACCESS_KEY", "test-secret-key");
    };

    // download: the remote object becomes the local state file, every environment included.
    let mut command = neomantle(NOWHERE);
    with_store(&mut command);
    run(command.args(["state", "download"]).arg(dir.path()))
        .assert_code(0)
        .assert_no_stdout()
        .assert_stderr("Downloaded");
    let local: Value =
        serde_yaml::from_str(&std::fs::read_to_string(state_path(&dir)).expect("local state"))
            .expect("YAML");
    let remote: Value = serde_yaml::from_str(STATE).unwrap();
    assert_eq!(
        local["environments"]["production"],
        remote["environments"]["production"]
    );
    assert_eq!(
        local["environments"]["staging"]["resources"]
            .as_array()
            .map(Vec::len),
        Some(8)
    );
    assert_unlocked(&dir);

    // download --key: another local file name.
    let mut command = neomantle(NOWHERE);
    with_store(&mut command);
    run(command
        .args(["state", "download", "--key", "backup"])
        .arg(dir.path()))
    .assert_code(0);
    assert!(dir.path().join("backup.neomantle-state.yml").exists());

    let puts = || async {
        store
            .received_requests()
            .await
            .unwrap()
            .into_iter()
            .filter(|r| r.method.as_str() == "PUT")
            .collect::<Vec<_>>()
    };

    // upload of what the remote already has: nothing to do, nothing is written.
    let mut command = neomantle(NOWHERE);
    with_store(&mut command);
    run(command.args(["state", "upload"]).arg(dir.path()))
        .assert_code(0)
        .assert_stderr("  staging: local 8 resources, remote 8 resources (identical)\n")
        .assert_stderr("already holds the same state")
        .assert_stderr("nothing to upload");
    assert_eq!(puts().await.len(), 0);

    // An older local file: it lacks `production` and five of staging's resources. Uploading it
    // would roll both environments back, so it is refused, with the difference spelled out.
    let downloaded = std::fs::read_to_string(state_path(&dir)).unwrap();
    let old = OLDER_STATE;
    std::fs::write(state_path(&dir), old).unwrap();
    let mut command = neomantle(NOWHERE);
    with_store(&mut command);
    let refused = run(command.args(["state", "upload"]).arg(dir.path()));
    refused
        .assert_code(1)
        .assert_no_stdout()
        .assert_stderr("  production: local not there, remote 1 resource\n")
        .assert_stderr("  staging: local 3 resources, remote 8 resources\n")
        .assert_stderr("already holds a different state")
        .assert_stderr("Nothing was changed.")
        .assert_stderr("--force");
    assert!(!refused.stderr.contains("Uploaded"), "{}", refused.stderr);
    assert_eq!(puts().await.len(), 0, "a refused upload writes nothing");

    // upload --force: the local file is PUT to the same object, summary included.
    let mut command = neomantle(NOWHERE);
    with_store(&mut command);
    run(command.args(["state", "upload", "--force"]).arg(dir.path()))
        .assert_code(0)
        .assert_stderr("  staging: local 3 resources, remote 8 resources\n")
        .assert_stderr("Uploaded")
        .assert_stderr("(--force)");
    let put = puts().await;
    assert_eq!(put.len(), 1);
    let uploaded: Value = serde_yaml::from_slice(&put[0].body).expect("uploaded YAML");
    let old_value: Value = serde_yaml::from_str(old).unwrap();
    assert_eq!(uploaded["environments"], old_value["environments"]);

    // download over a local file that differs is refused the same way, and leaves it alone.
    let mut command = neomantle(NOWHERE);
    with_store(&mut command);
    run(command.args(["state", "download"]).arg(dir.path()))
        .assert_code(1)
        .assert_stderr("  production: remote 1 resource, local not there\n")
        .assert_stderr("  staging: remote 8 resources, local 3 resources\n")
        .assert_stderr("already holds a different state")
        .assert_stderr("--force");
    assert_eq!(std::fs::read_to_string(state_path(&dir)).unwrap(), old);
    assert_unlocked(&dir);

    // download --force replaces it with what the remote has.
    let mut command = neomantle(NOWHERE);
    with_store(&mut command);
    run(command
        .args(["state", "download", "--force"])
        .arg(dir.path()))
    .assert_code(0)
    .assert_stderr("Downloaded")
    .assert_stderr("(--force)");
    assert_eq!(
        std::fs::read_to_string(state_path(&dir)).unwrap(),
        downloaded
    );
    // And downloading the same thing again is not a conflict.
    let mut command = neomantle(NOWHERE);
    with_store(&mut command);
    run(command.args(["state", "download"]).arg(dir.path()))
        .assert_code(0)
        .assert_stderr("nothing to download");

    // A local file that cannot be read is not replaced unasked either; --force replaces it.
    std::fs::write(state_path(&dir), "version: [not a state\n").unwrap();
    let mut command = neomantle(NOWHERE);
    with_store(&mut command);
    run(command.args(["state", "download"]).arg(dir.path()))
        .assert_code(1)
        .assert_stderr("cannot compare with the local state")
        .assert_stderr("--force");
    assert_eq!(
        std::fs::read_to_string(state_path(&dir)).unwrap(),
        "version: [not a state\n"
    );
    let mut command = neomantle(NOWHERE);
    with_store(&mut command);
    run(command
        .args(["state", "download", "--force"])
        .arg(dir.path()))
    .assert_code(0)
    .assert_stderr("cannot be read and is replaced (--force)")
    .assert_stderr("Downloaded");
    assert_eq!(
        std::fs::read_to_string(state_path(&dir)).unwrap(),
        downloaded
    );

    // upload without a local file refuses rather than emptying the remote state.
    let mut command = neomantle(NOWHERE);
    with_store(&mut command);
    run(command
        .args(["state", "upload", "--key", "nope"])
        .arg(dir.path()))
    .assert_code(1)
    .assert_stderr("no local state file");
}

// ---------------------------------------------------------------------------------------------
// the testing override of the Roblox hosts
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_api_base_url_override_is_refused_unless_it_names_this_machine() {
    // Whoever can set an environment variable in a CI job must not be able to have the API key
    // and the cookie sent to a server of their choosing.
    let dir = project_with_state();
    for (remote, host) in [
        ("https://collector.example.com", "collector.example.com"),
        (
            "http://127.0.0.1@collector.example.com/",
            "collector.example.com",
        ),
        (
            "http://localhost.collector.example.com:8080",
            "localhost.collector.example.com",
        ),
        ("http://10.1.2.3:9000", "names `10.1.2.3`"),
    ] {
        for args in [
            &["plan", "-e", "staging"][..],
            &["deploy", "-e", "staging", "--dry-run"],
            &["deploy", "-e", "staging"],
            &["doctor", "-e", "staging"],
            &["restart", "-e", "staging"],
            &["refresh", "-e", "staging"],
            &["destroy", "-e", "staging", "--yes"],
        ] {
            let result = run(neomantle(remote)
                .env("NEOMANTLE_API_KEY", API_KEY)
                .env("ROBLOSECURITY", COOKIE)
                .args(args)
                .arg(dir.path()));
            result
                .assert_code(1)
                .assert_no_stdout()
                .assert_stderr("NEOMANTLE_API_BASE_URL is for local testing only")
                .assert_stderr(host)
                .assert_stderr("Unset it to talk to Roblox");
            assert!(!result.stderr.contains(API_KEY), "{}", result.stderr);
            assert!(!result.stderr.contains(COOKIE), "{}", result.stderr);
            assert_eq!(
                std::fs::read_to_string(state_path(&dir)).unwrap(),
                STATE,
                "{args:?} with {remote}"
            );
        }
    }

    // A local override works, and says loudly that it is in effect.
    let server = MockServer::start().await;
    mock_introspection(&server, API_KEY).await;
    let result = run(neomantle(&server.uri())
        .env("NEOMANTLE_API_KEY", API_KEY)
        .args(["doctor", "-e", "staging"])
        .arg(dir.path()));
    result
        .assert_stderr("warning: $NEOMANTLE_API_BASE_URL is set")
        .assert_stderr(&format!("goes to {} instead of Roblox", server.uri()))
        .assert_stderr("  name: Publish Key\n");
    assert!(!result.stderr.contains(API_KEY), "{}", result.stderr);
}

// ---------------------------------------------------------------------------------------------
// the state lock
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_state_another_run_holds_is_refused_readably_and_before_anything_is_shown() {
    use neomantle_engine::{LocalBackend, StateBackend};

    let server = MockServer::start().await;
    let dir = project_with_state();
    // Another run: this process holds the lock, as a deploy in flight would.
    let other_run = LocalBackend::new(dir.path(), None);
    other_run.lock().await.expect("lock the state");

    for args in [
        &["deploy", "-e", "staging"][..],
        &["refresh", "-e", "staging"],
        &["destroy", "-e", "staging", "--yes"],
        &["destroy", "-e", "staging"],
        &[
            "import",
            "-e",
            "staging",
            "--force",
            "--experience-id",
            "4000000001",
        ],
    ] {
        let result = run(neomantle(&server.uri()).args(args).arg(dir.path()));
        result
            .assert_code(1)
            .assert_no_stdout()
            .assert_stderr("another neomantle run holds the lock")
            .assert_stderr(LOCK_FILE);
        // destroy takes the lock before it previews or asks: what would be confirmed is what
        // would be destroyed, so with the state in use there is nothing to show yet.
        assert!(
            !result.stderr.contains("Destroying environment"),
            "{args:?}: {}",
            result.stderr
        );
        assert!(
            !result.stderr.contains("- gamePass_vip"),
            "{args:?}: {}",
            result.stderr
        );
    }
    assert_eq!(std::fs::read_to_string(state_path(&dir)).unwrap(), STATE);
    assert_no_requests(&server).await;

    // Commands that only read are not held up by the lock.
    run(neomantle(&server.uri())
        .args(["plan", "-e", "staging"])
        .arg(dir.path()))
    .assert_code(0);
    run(neomantle(&server.uri())
        .args(["outputs", "-e", "staging"])
        .arg(dir.path()))
    .assert_code(0);

    // Once the other run is over, the same destroy previews (and, with nobody to ask, stops).
    drop(other_run);
    run(neomantle(&server.uri())
        .args(["destroy", "-e", "staging"])
        .arg(dir.path()))
    .assert_code(1)
    .assert_stderr("Destroying environment `staging` deletes or retires 8 resources:")
    .assert_stderr("--yes");
    assert_eq!(std::fs::read_to_string(state_path(&dir)).unwrap(), STATE);
}

// ---------------------------------------------------------------------------------------------
// codegen
// ---------------------------------------------------------------------------------------------

#[test]
fn codegen_prints_luau_and_json_to_stdout() {
    let dir = project_with_state();

    // Default format is Luau to stdout.
    let result = run(neomantle(NOWHERE)
        .args(["codegen", "-e", "staging"])
        .arg(dir.path()));
    result.assert_code(0);
    assert!(
        result.stdout.starts_with("--!strict\n"),
        "{}",
        result.stdout
    );
    assert!(result.stdout.contains("gems100 = 5,"), "{}", result.stdout);
    assert!(result.stdout.contains("vip = 3,"), "{}", result.stdout);
    assert!(
        result.stdout.contains("[\"marketing/logo.png\"] = 6,"),
        "{}",
        result.stdout
    );

    // JSON with --include filter.
    let result = run(neomantle(NOWHERE)
        .args([
            "codegen",
            "-e",
            "staging",
            "--format",
            "json",
            "--include",
            "products,passes",
        ])
        .arg(dir.path()));
    result.assert_code(0);
    let parsed: Value = serde_json::from_str(&result.stdout).expect("valid JSON");
    assert_eq!(
        parsed,
        json!({
            "passes": { "vip": 3 },
            "products": { "gems100": 5 },
        })
    );
}

#[test]
fn codegen_writes_luau_with_dts_and_infers_json_from_extension() {
    let dir = project_with_state();

    let luau_file = dir.path().join("src").join("shared").join("ids.luau");
    let dts_file = dir.path().join("src").join("shared").join("ids.d.ts");
    let result = run(neomantle(NOWHERE)
        .args(["codegen", "-e", "staging", "--dts", "-o"])
        .arg(&luau_file)
        .arg(dir.path()));
    result.assert_code(0).assert_no_stdout();
    let luau = std::fs::read_to_string(&luau_file).expect("luau written");
    let dts = std::fs::read_to_string(&dts_file).expect("dts written");
    assert!(luau.contains("gems100 = 5,"), "{luau}");
    assert!(dts.contains("readonly gems100: 5;"), "{dts}");
    assert!(dts.contains("readonly \"marketing/logo.png\": 6;"), "{dts}");

    // init.luau produces sibling index.d.ts.
    let init_file = dir.path().join("src").join("ids").join("init.luau");
    let index_dts = dir.path().join("src").join("ids").join("index.d.ts");
    run(neomantle(NOWHERE)
        .args(["codegen", "-e", "staging", "--dts", "-o"])
        .arg(&init_file)
        .arg(dir.path()))
    .assert_code(0)
    .assert_no_stdout();
    assert!(init_file.is_file());
    assert!(index_dts.is_file());

    // .json extension infers JSON without --format.
    let json_file = dir.path().join("out").join("ids.json");
    run(neomantle(NOWHERE)
        .args(["codegen", "-e", "staging", "-o"])
        .arg(&json_file)
        .arg(dir.path()))
    .assert_code(0)
    .assert_no_stdout();
    let parsed: Value =
        serde_json::from_str(&std::fs::read_to_string(&json_file).expect("json written"))
            .expect("valid JSON");
    assert_eq!(parsed["products"]["gems100"], json!(5));
}

#[test]
fn codegen_runs_all_targets_configured_in_neomantle_yml() {
    let config = format!(
        r#"{CONFIG}    codegen:
      - path: src/ids.luau
        dts: true
      - path: generated/products.json
        include: [products]
"#
    );
    let dir = project(&config);
    std::fs::write(dir.path().join(STATE_FILE), STATE).expect("write state");

    let result = run(neomantle(NOWHERE)
        .args(["codegen", "-e", "staging"])
        .arg(dir.path()));
    result.assert_code(0).assert_no_stdout();

    let luau = std::fs::read_to_string(dir.path().join("src/ids.luau")).expect("luau");
    let dts = std::fs::read_to_string(dir.path().join("src/ids.d.ts")).expect("dts");
    let json_text =
        std::fs::read_to_string(dir.path().join("generated/products.json")).expect("json");
    assert!(luau.contains("gems100 = 5,"), "{luau}");
    assert!(dts.contains("readonly gems100: 5;"), "{dts}");
    let parsed: Value = serde_json::from_str(&json_text).expect("valid JSON");
    assert_eq!(parsed, json!({ "products": { "gems100": 5 } }));
}

#[test]
fn codegen_errors_on_missing_state_or_invalid_dts_usage() {
    let empty_dir = project(CONFIG);
    run(neomantle(NOWHERE)
        .args(["codegen", "-e", "staging"])
        .arg(empty_dir.path()))
    .assert_code(1)
    .assert_no_stdout()
    .assert_stderr("has no state");

    let dir = project_with_state();
    // --dts without -o
    run(neomantle(NOWHERE)
        .args(["codegen", "-e", "staging", "--dts"])
        .arg(dir.path()))
    .assert_code(1)
    .assert_no_stdout()
    .assert_stderr("--dts requires --output");

    // --dts with json format
    run(neomantle(NOWHERE)
        .args([
            "codegen", "-e", "staging", "--format", "json", "--dts", "-o", "out.json",
        ])
        .arg(dir.path()))
    .assert_code(1)
    .assert_no_stdout()
    .assert_stderr("--dts is only supported with `luau` format");
}
