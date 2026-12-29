//! Lifecycle tests: the built `neomantle` binary against a stateful fake Roblox.
//!
//! Every other test covers one crate against mocks of its neighbours. These run the whole chain
//! (config → desired graph → plan → apply → provider → HTTP → state file → next run) for the
//! operations that change things, and assert on what Roblox was asked to do: which requests, in
//! which order, with which credential, and what the experience and the state file look like
//! afterwards.
//!
//! Nothing reaches Roblox: every host is the fake of `fake_roblox`, the Studio login lookup is
//! switched off, and the credentials are test values the fake knows. Retry and polling delays
//! are switched off with `NEOMANTLE_TEST_NO_DELAYS`, which the binary honours only for a local
//! test server; the retries themselves still happen and are counted.

mod fake_roblox;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use fake_roblox::{Auth, FakeRoblox, Owner, Recorded, World, BADGE_PRICE};
use neomantle_config::sha256_hex;
use pretty_assertions::assert_eq;
use serde_json::{json, Value};
use tempfile::TempDir;

/// The variables the test configs name with `auth.apiKeyEnv` / `auth.cookieEnv`.
const KEY_VAR: &str = "LIFECYCLE_API_KEY";
const COOKIE_VAR: &str = "LIFECYCLE_COOKIE";
const SECRET_VAR: &str = "LIFECYCLE_MATCHMAKER_TOKEN";
// Obviously not real credentials.
const KEY: &str = "lifecycle-test-key";
const COOKIE: &str = "lifecycle-test-cookie";
const SECRET_VALUE: &str = "lifecycle-test-secret-value";

const STATE_FILE: &str = ".neomantle-state.yml";

/// Every scope docs/DESIGN.md section 4 names.
const ALL_SCOPES: &[&str] = &[
    "universe:read",
    "universe:write",
    "universe.place:read",
    "universe.place:write",
    "universe-places:write",
    "legacy-universe:manage",
    "asset:read",
    "asset:write",
    "game-pass:read",
    "game-pass:write",
    "developer-product:read",
    "developer-product:write",
    "legacy-universe.badge:manage-and-spend-robux",
    "legacy-universe.badge:write",
    "legacy-badge:manage",
    "universe.notification-string:read",
    "universe.notification-string:write",
    "universe.secret:read",
    "universe.secret:write",
];

fn scopes_without(left_out: &[&str]) -> Vec<&'static str> {
    ALL_SCOPES
        .iter()
        .copied()
        .filter(|scope| !left_out.contains(scope))
        .collect()
}

// ---------------------------------------------------------------------------------------------
// harness
// ---------------------------------------------------------------------------------------------

/// A project directory.
struct Project {
    dir: TempDir,
}

impl Project {
    fn new(config: &str) -> Self {
        let project = Project {
            dir: tempfile::tempdir().expect("temp dir"),
        };
        project.write("neomantle.yml", config);
        project
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Writes a file, creating its directories.
    fn write(&self, relative: &str, contents: impl AsRef<[u8]>) {
        let path = self.path().join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create directories");
        }
        std::fs::write(path, contents).expect("write a project file");
    }

    fn state_path(&self) -> PathBuf {
        self.path().join(STATE_FILE)
    }

    /// The state file's text, or `None` when there is none.
    fn state_text(&self) -> Option<String> {
        std::fs::read_to_string(self.state_path()).ok()
    }

    /// The state entries of an environment, by resource id.
    fn resources(&self, environment: &str) -> BTreeMap<String, Value> {
        let Some(text) = self.state_text() else {
            return BTreeMap::new();
        };
        let state: Value = serde_yaml::from_str(&text).expect("the state file is YAML");
        assert_eq!(state["version"], 1, "state version");
        state["environments"][environment]["resources"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|entry| {
                let id = entry["id"].as_str().expect("an id").to_owned();
                (id, entry)
            })
            .collect()
    }

    /// One state entry; panics when the state has none of that id.
    #[track_caller]
    fn resource(&self, environment: &str, id: &str) -> Value {
        let resources = self.resources(environment);
        resources.get(id).cloned().unwrap_or_else(|| {
            panic!(
                "the state has no {id}; it has {:?}",
                resources.keys().collect::<Vec<_>>()
            )
        })
    }
}

/// How the binary is run: against which fake, in which project, with which credentials.
struct Cli<'a> {
    fake: &'a FakeRoblox,
    project: &'a Project,
    environment: &'a str,
    key: bool,
    /// The variable the cookie is given in, when it is given.
    cookie_var: Option<&'a str>,
}

impl<'a> Cli<'a> {
    fn new(fake: &'a FakeRoblox, project: &'a Project, environment: &'a str) -> Self {
        Cli {
            fake,
            project,
            environment,
            key: true,
            cookie_var: None,
        }
    }

    /// Gives the run the cookie, in the variable the test configs name with `auth.cookieEnv`.
    fn with_cookie(self) -> Self {
        self.with_cookie_in(COOKIE_VAR)
    }

    fn with_cookie_in(mut self, var: &'a str) -> Self {
        self.cookie_var = Some(var);
        self
    }

    /// Runs `neomantle <args> -e <environment> <project>` and collects what the fake received
    /// meanwhile.
    #[track_caller]
    fn run(&self, args: &[&str]) -> Run {
        let mut command = Command::new(env!("CARGO_BIN_EXE_neomantle"));
        for var in [
            "NEOMANTLE_API_KEY",
            "ROBLOX_API_KEY",
            "MANTLE_OPEN_CLOUD_API_KEY",
            "ROBLOSECURITY",
            "NO_COLOR",
            KEY_VAR,
            COOKIE_VAR,
        ] {
            command.env_remove(var);
        }
        command
            // No Roblox Studio login of the machine the tests run on.
            .env("NEOMANTLE_NO_STUDIO_COOKIE", "1")
            .env("NEOMANTLE_API_BASE_URL", self.fake.uri())
            .env("NEOMANTLE_TEST_NO_DELAYS", "1")
            .env(SECRET_VAR, SECRET_VALUE)
            .stdin(Stdio::null());
        if self.key {
            command.env(KEY_VAR, KEY);
        }
        if let Some(var) = self.cookie_var {
            command.env(var, COOKIE);
        }
        command
            .args(args)
            .args(["-e", self.environment])
            .arg(self.project.path());

        let mark = self.fake.mark();
        let output = command.output().expect("run neomantle");
        let run = Run {
            code: output.status.code(),
            stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
            stderr: String::from_utf8(output.stderr).expect("stderr is UTF-8"),
            requests: self.fake.since(mark),
        };

        // True of every run, whatever it does:
        // the fake knew every endpoint that was called,
        let unrouted: Vec<String> = run
            .requests
            .iter()
            .filter(|request| request.unrouted)
            .map(Recorded::line)
            .collect();
        assert!(
            unrouted.is_empty(),
            "requests the fake has no route for: {unrouted:?}\n{}",
            run.describe()
        );
        // a credential that was not given was not sent,
        for request in &run.requests {
            let allowed = match request.auth {
                Auth::None => true,
                Auth::ApiKey => self.key,
                Auth::Cookie => self.cookie_var.is_some(),
            };
            assert!(allowed, "{} without that credential", request.line());
            // one credential per request, never the cookie along with the key,
            assert!(
                !request.both_credentials,
                "{} carries the API key and the cookie",
                request.line()
            );
            // cookie requests as the legacy APIs expect them (docs/DESIGN.md section 3.4),
            if request.auth == Auth::Cookie {
                assert_eq!(
                    request.user_agent.as_deref(),
                    Some("Roblox/WinInet"),
                    "{}",
                    request.line()
                );
            }
        }
        // and no secret is printed or stored (docs/DESIGN.md principle 7).
        for secret in [KEY, COOKIE, SECRET_VALUE] {
            assert!(!run.stdout.contains(secret), "stdout shows {secret}");
            assert!(!run.stderr.contains(secret), "stderr shows {secret}");
            if let Some(state) = self.project.state_text() {
                assert!(!state.contains(secret), "the state file holds {secret}");
            }
        }
        run
    }
}

/// One run of the binary.
struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    /// What the fake received during the run.
    requests: Vec<Recorded>,
}

impl Run {
    fn describe(&self) -> String {
        let requests: Vec<String> = self
            .requests
            .iter()
            .map(|request| format!("  {} -> {}", request.line(), request.status))
            .collect();
        format!(
            "--- stdout ---\n{}\n--- stderr ---\n{}\n--- requests ---\n{}",
            self.stdout,
            self.stderr,
            requests.join("\n")
        )
    }

    #[track_caller]
    fn assert_code(&self, expected: i32) -> &Self {
        assert!(
            self.code == Some(expected),
            "exit code {:?}, expected {expected}\n{}",
            self.code,
            self.describe()
        );
        self
    }

    #[track_caller]
    fn assert_stderr(&self, expected: &str) -> &Self {
        assert!(
            self.stderr.contains(expected),
            "stderr does not contain {expected:?}\n{}",
            self.describe()
        );
        self
    }

    #[track_caller]
    fn assert_not_in_stderr(&self, unexpected: &str) -> &Self {
        assert!(
            !self.stderr.contains(unexpected),
            "stderr contains {unexpected:?}\n{}",
            self.describe()
        );
        self
    }

    /// The requests that asked Roblox to change something, in the order they arrived.
    fn mutations(&self) -> Vec<&Recorded> {
        self.requests
            .iter()
            .filter(|request| request.is_mutation())
            .collect()
    }

    /// [`Run::mutations`] as `METHOD path [credential]` lines.
    fn mutation_lines(&self) -> Vec<String> {
        self.mutations().into_iter().map(Recorded::line).collect()
    }

    /// Nothing was asked to change, not even unsuccessfully.
    #[track_caller]
    fn assert_no_mutations(&self) -> &Self {
        let mutations = self.mutation_lines();
        assert!(
            mutations.is_empty(),
            "requests that change something: {mutations:#?}\n{}",
            self.describe()
        );
        self
    }

    /// Nothing was sent at all, apart from looking the key up.
    #[track_caller]
    fn assert_nothing_sent(&self) -> &Self {
        let sent: Vec<String> = self
            .requests
            .iter()
            .filter(|request| !request.is_introspection())
            .map(Recorded::line)
            .collect();
        assert!(sent.is_empty(), "requests: {sent:#?}\n{}", self.describe());
        self
    }

    /// The one mutation whose line ends with `suffix`.
    #[track_caller]
    fn mutation(&self, suffix: &str) -> &Recorded {
        let matching: Vec<&Recorded> = self
            .mutations()
            .into_iter()
            .filter(|request| request.line().ends_with(suffix))
            .collect();
        assert!(
            matching.len() == 1,
            "{} mutations end with {suffix:?}, expected one\n{}",
            matching.len(),
            self.describe()
        );
        matching[0]
    }

    /// The position of the mutation whose line ends with `suffix`, among the mutations.
    #[track_caller]
    fn position(&self, suffix: &str) -> usize {
        let lines = self.mutation_lines();
        let positions: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.ends_with(suffix))
            .map(|(index, _)| index)
            .collect();
        assert!(
            positions.len() == 1,
            "{} mutations end with {suffix:?}, expected one: {lines:#?}",
            positions.len()
        );
        positions[0]
    }

    /// The action lines of a printed plan: `+ id`, `~ id`, `- id (…)`, `-/+ id`.
    fn plan_actions(&self) -> Vec<&str> {
        self.stderr
            .lines()
            .filter(|line| {
                ["+ ", "~ ", "- ", "-/+ "]
                    .iter()
                    .any(|sign| line.starts_with(sign))
                    // Progress lines of an apply read `+ id: created`.
                    && !line.contains(": ")
            })
            .collect()
    }
}

fn sorted(mut lines: Vec<String>) -> Vec<String> {
    lines.sort();
    lines
}

// ---------------------------------------------------------------------------------------------
// 1. adopt an existing experience and deploy with an API key only
// ---------------------------------------------------------------------------------------------

const GROUP: u64 = 10_099_817;
const PLACE_V1: &[u8] = b"<roblox!\x89\xff\r\n\x1a\nexample-game build 1";
const PLACE_V2: &[u8] = b"<roblox!\x89\xff\r\n\x1a\nexample-game build 2";

/// Two places built from one file, settings that match what the experience already has.
fn adopted_config(match_max_players: u32) -> String {
    format!(
        r#"
auth:
  apiKeyEnv: {KEY_VAR}
owner: {{ group: {GROUP} }}

environments:
  - label: production
    targetAccess: private

target:
  experience:
    configuration:
      playableDevices: [computer, phone, tablet]
    spatialVoice: {{ enabled: false }}
    places:
      start:
        file: build/game.rbxl
        configuration:
          name: Example Game
          description: Smash every robot.
          maxPlayerCount: 12
      match:
        file: build/game.rbxl
        configuration:
          name: "Example Game: Match"
          description: Where matches are played.
          maxPlayerCount: {match_max_players}
"#
    )
}

/// An existing, private, group-owned experience with a start place and a second place, and a
/// key that can publish and edit places and nothing more. Roblox knows no cookie.
struct Adopted {
    fake: FakeRoblox,
    project: Project,
    universe: u64,
    start: u64,
    match_place: u64,
}

impl Adopted {
    async fn new() -> Self {
        let mut world = World::new().with_key(
            KEY,
            &[
                "universe:read",
                "universe:write",
                "universe.place:read",
                "universe.place:write",
                "universe-places:write",
            ],
        );
        let (universe, start) =
            world.add_universe(Owner::Group(GROUP), "Example Game", "Smash every robot.");
        let match_place =
            world.add_place(universe, "Example Game: Match", "Where matches are played.");
        for (place, server_size, version) in [(start, 12, 41), (match_place, 8, 17)] {
            let place = world.places.get_mut(&place).expect("the place");
            place.server_size = server_size;
            place.base_version = version;
        }
        let project = Project::new(&adopted_config(8));
        project.write("build/game.rbxl", PLACE_V1);
        Adopted {
            fake: FakeRoblox::start(world).await,
            project,
            universe,
            start,
            match_place,
        }
    }

    fn cli(&self) -> Cli<'_> {
        Cli::new(&self.fake, &self.project, "production")
    }

    fn import_args(&self) -> Vec<String> {
        vec![
            "import".to_owned(),
            "--experience-id".to_owned(),
            self.universe.to_string(),
            "--place".to_owned(),
            format!("match={}", self.match_place),
        ]
    }

    /// Imports the experience and deploys once: where the other scenarios start.
    fn adopt_and_deploy(&self) {
        let args = self.import_args();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.cli().run(&args).assert_code(0);
        self.cli().run(&["deploy"]).assert_code(0);
    }

    fn publish(&self, place: u64) -> String {
        format!(
            "POST /apis/universes/v1/{}/places/{place}/versions [key]",
            self.universe
        )
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn adopt_and_deploy_with_an_api_key_only() {
    let adopted = Adopted::new().await;
    let (fake, project) = (&adopted.fake, &adopted.project);
    let cli = adopted.cli();
    let file_hash = sha256_hex(PLACE_V1);

    // ---- doctor, before anything is known about the experience: an empty state means a new
    // experience, which this key cannot create, and doctor says so.
    let doctor = cli.run(&["doctor"]);
    doctor
        .assert_code(1)
        .assert_stderr(&format!("API key: set in ${KEY_VAR}"))
        .assert_stderr("name: Lifecycle Key")
        .assert_stderr("acts as user: 4021337")
        .assert_stderr("universe-places:write")
        .assert_stderr("universe.place:read, universe.place:write")
        .assert_stderr("Cookie: not set")
        .assert_stderr("creating an experience has no Open Cloud API")
        .assert_stderr("Verdict: NOT READY")
        .assert_nothing_sent();
    // The key is looked up as documented: in the body, without a credential header.
    assert_eq!(doctor.requests.len(), 1, "{}", doctor.describe());
    assert_eq!(doctor.requests[0].auth, Auth::None);
    assert_eq!(doctor.requests[0].json(), json!({ "apiKey": KEY }));

    // ---- import: reads only, and finds everything but the place files.
    let args = adopted.import_args();
    let import = cli.run(&args.iter().map(String::as_str).collect::<Vec<_>>());
    import
        .assert_code(0)
        .assert_stderr("Imported 7 of 9 resources into environment `production`")
        .assert_stderr("2 resources were not found on Roblox; the next deploy creates them.")
        .assert_no_mutations();
    assert!(
        import
            .requests
            .iter()
            .all(|request| request.is_introspection() || request.method == "GET"),
        "{}",
        import.describe()
    );
    let state = project.resources("production");
    assert_eq!(
        state.keys().map(String::as_str).collect::<Vec<_>>(),
        vec![
            "experienceActivation_singleton",
            "experienceSettings_singleton",
            "experience_singleton",
            "placeSettings_match",
            "placeSettings_start",
            "place_match",
            "place_start",
        ]
    );
    assert_eq!(
        state["experience_singleton"]["inputs"],
        json!({ "groupId": GROUP })
    );
    assert_eq!(
        state["experience_singleton"]["outputs"],
        json!({ "universeId": adopted.universe, "startPlaceId": adopted.start })
    );
    assert_eq!(
        state["place_match"]["outputs"],
        json!({ "placeId": adopted.match_place })
    );
    assert_eq!(
        state["experienceActivation_singleton"]["inputs"],
        json!({ "isActive": false })
    );

    // ---- doctor again: the deploy that is due needs nothing this key lacks.
    cli.run(&["doctor"])
        .assert_code(0)
        .assert_stderr("Verdict: ready.")
        .assert_nothing_sent();

    // ---- plan: exactly the two place files, and nothing is touched.
    let before = project.state_text();
    let plan = cli.run(&["plan"]);
    plan.assert_code(0)
        .assert_stderr("Plan: 2 to create, 0 to update, 0 to replace, 0 to delete, 7 unchanged.")
        .assert_stderr("  API key: 2 actions\n")
        .assert_not_in_stderr("Cookie:")
        .assert_not_in_stderr("Cannot run")
        .assert_nothing_sent();
    assert_eq!(
        plan.plan_actions(),
        vec!["+ placeFile_match", "+ placeFile_start"]
    );
    assert_eq!(
        project.state_text(),
        before,
        "plan must not write the state"
    );

    // ---- deploy: the other place first, then the start place, each once, with the key.
    let deploy = cli.run(&["deploy"]);
    deploy
        .assert_code(0)
        .assert_stderr("Deployed: 2 created, 7 unchanged.");
    assert_eq!(
        deploy.mutation_lines(),
        vec![
            adopted.publish(adopted.match_place),
            adopted.publish(adopted.start)
        ]
    );
    for publish in deploy.mutations() {
        assert_eq!(publish.query("versionType"), Some("Published"));
        assert_eq!(
            publish.content_type.as_deref(),
            Some("application/octet-stream")
        );
        assert_eq!(publish.body, PLACE_V1);
        assert_eq!(publish.status, 200);
    }
    {
        let world = fake.world();
        for (place, version) in [(adopted.match_place, 18), (adopted.start, 42)] {
            let versions = &world.place(place).versions;
            assert_eq!(versions.len(), 1, "place {place} is published once");
            assert_eq!(versions[0].number, version);
            assert_eq!(versions[0].version_type, "Published");
            assert_eq!(versions[0].sha256, file_hash);
        }
        // `targetAccess: private` on an experience that is private: left alone.
        let universe = world.universe(adopted.universe);
        assert!(!universe.active);
        assert_eq!((universe.activations, universe.deactivations), (0, 0));
        assert!(universe.restarts.is_empty());
    }
    for (id, version) in [("placeFile_match", 18), ("placeFile_start", 42)] {
        let entry = project.resource("production", id);
        assert_eq!(entry["outputs"], json!({ "version": version }));
        assert_eq!(
            entry["inputs"],
            json!({
                "filePath": "build/game.rbxl",
                "fileHash": file_hash,
                "versionType": "published",
            })
        );
    }

    // ---- deploy again: nothing to do, nothing sent, the state stays byte for byte.
    let before = project.state_text();
    cli.run(&["deploy"])
        .assert_code(0)
        .assert_stderr("No changes. 9 resources are up to date.")
        .assert_no_mutations();
    assert_eq!(project.state_text(), before);

    // ---- one setting and the file change: one PATCH of that one field, both places again.
    project.write("neomantle.yml", adopted_config(16));
    project.write("build/game.rbxl", PLACE_V2);
    let plan = cli.run(&["plan"]);
    plan.assert_code(0)
        .assert_stderr("    maxPlayerCount: 8 → 16\n");
    assert_eq!(
        plan.plan_actions(),
        vec![
            "~ placeSettings_match",
            "~ placeFile_match",
            "~ placeFile_start"
        ]
    );
    let deploy = cli.run(&["deploy"]);
    deploy
        .assert_code(0)
        .assert_stderr("Deployed: 3 updated, 6 unchanged.");
    let patch = format!(
        "PATCH /apis/cloud/v2/universes/{}/places/{} [key]",
        adopted.universe, adopted.match_place
    );
    assert_eq!(
        sorted(deploy.mutation_lines()),
        sorted(vec![
            patch.clone(),
            adopted.publish(adopted.match_place),
            adopted.publish(adopted.start),
        ])
    );
    let settings = deploy.mutation(&patch);
    assert_eq!(settings.query("updateMask"), Some("serverSize"));
    assert_eq!(settings.json(), json!({ "serverSize": 16 }));
    assert!(
        deploy.position(&adopted.publish(adopted.match_place))
            < deploy.position(&adopted.publish(adopted.start)),
        "the start place is published last"
    );
    {
        let world = fake.world();
        let place = world.place(adopted.match_place);
        assert_eq!(place.server_size, 16);
        assert_eq!(place.name, "Example Game: Match");
        assert_eq!(place.description, "Where matches are played.");
        assert_eq!(place.current_version(), 19);
        assert_eq!(place.versions[1].sha256, sha256_hex(PLACE_V2));
        assert_eq!(world.place(adopted.start).current_version(), 43);
        assert_eq!(world.place(adopted.start).server_size, 12);
    }

    // ---- outputs: the ids and the versions, as JSON on stdout.
    let outputs = cli.run(&["outputs"]);
    outputs.assert_code(0).assert_nothing_sent();
    let printed: Value = serde_json::from_str(&outputs.stdout).expect("outputs are JSON");
    assert_eq!(
        printed,
        json!({
            "experience": { "universeId": adopted.universe, "startPlaceId": adopted.start },
            "places": {
                "match": { "placeId": adopted.match_place, "version": 19 },
                "start": { "placeId": adopted.start, "version": 43 },
            },
            "passes": {}, "products": {}, "badges": {}, "assets": {}, "notifications": {},
        })
    );

    // ---- from the first command to the last, no request carried a cookie.
    let world = fake.world();
    assert!(world
        .requests
        .iter()
        .all(|request| request.auth != Auth::Cookie));
    assert_eq!(world.universes.len(), 1, "no experience was created");
}

// ---------------------------------------------------------------------------------------------
// 2. create an experience from scratch, with an API key and a cookie
// ---------------------------------------------------------------------------------------------

/// What the full config looks like at a point of the scenario.
struct FullConfig {
    product_price: u32,
    pass_name: &'static str,
    thumbnails: [&'static str; 2],
    badge: bool,
    motd: bool,
}

impl FullConfig {
    fn initial() -> Self {
        FullConfig {
            product_price: 99,
            pass_name: "VIP",
            thumbnails: ["thumb1", "thumb2"],
            badge: true,
            motd: true,
        }
    }

    /// Every resource kind of docs/DESIGN.md section 6.
    fn yaml(&self) -> String {
        let thumbnail = |name: &str| {
            format!("      - {{ file: marketing/{name}.png, altText: Screenshot {name} }}")
        };
        let badge = if self.badge {
            "    badges:\n      welcome:\n        name: Welcome\n        description: Joined \
             for the first time\n        icon: marketing/badge.png\n"
        } else {
            ""
        };
        let motd = if self.motd {
            "        motd: Welcome to season 3\n"
        } else {
            ""
        };
        format!(
            r#"
auth:
  apiKeyEnv: {KEY_VAR}
  cookieEnv: {COOKIE_VAR}

environments:
  - label: live
    targetAccess: public

target:
  experience:
    configuration:
      genre: fighting
      playableDevices: [computer, phone, console]
      privateServers: {{ price: 100 }}
      enableStudioAccessToApis: true
      avatarType: r15
    places:
      start:
        file: build/start.rbxl
        configuration:
          name: Sky Arena
          description: Fight for the floating islands!
          maxPlayerCount: 24
          allowCopying: false
          serverFill: robloxOptimized
      lobby:
        file: build/lobby.rbxlx
        configuration:
          name: Sky Arena Lobby
          maxPlayerCount: 10
          serverFill: {{ reservedSlots: 2 }}
    icon: marketing/icon.png
    thumbnails:
{thumbnail_1}
{thumbnail_2}
    socialLinks:
      - {{ title: Join our Discord, url: "https://discord.gg/example" }}
    products:
      gems100: {{ name: 100 Gems, description: A handful of gems, price: {price} }}
      gems500: {{ name: 500 Gems, price: 399 }}
    passes:
      vip: {{ name: {pass_name}, description: Double gems, price: 499, icon: marketing/vip.png }}
{badge}    assets:
      - {{ file: marketing/logo.png, name: logo, alias: true }}
    spatialVoice: {{ enabled: true }}
    notifications:
      invite: {{ name: Invite, content: "{{displayName}} invited you to play" }}
    configs:
      mode: managed
      entries:
        matchLength: 240
{motd}    secrets:
      MATCHMAKER_TOKEN: {{ env: {SECRET_VAR}, domain: "*.example.com" }}
    restartServers:
      when: placeFileChanged
"#,
            thumbnail_1 = thumbnail(self.thumbnails[0]),
            thumbnail_2 = thumbnail(self.thumbnails[1]),
            price = self.product_price,
            pass_name = self.pass_name,
        )
    }
}

fn full_project() -> Project {
    let project = Project::new(&FullConfig::initial().yaml());
    project.write("build/start.rbxl", b"sky-arena start build 1");
    project.write(
        "build/lobby.rbxlx",
        "<roblox>sky-arena lobby build 1</roblox>",
    );
    for image in ["icon", "thumb1", "thumb2", "vip", "badge", "logo"] {
        project.write(
            &format!("marketing/{image}.png"),
            format!("\u{89}PNG placeholder for {image}"),
        );
    }
    project
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_everything_from_scratch_then_change_and_destroy() {
    let mut world = World::new().with_key(KEY, ALL_SCOPES).with_cookie(COOKIE);
    // No free badge is left today: creating one costs Robux.
    world.free_badge_quota = 0;
    // Roblox hands out a new CSRF token every few requests, also in the middle of a deploy.
    world.csrf_token_uses = Some(2);
    let user = world.user_id;
    let fake = FakeRoblox::start(world).await;
    let project = full_project();
    let cli = Cli::new(&fake, &project, "live").with_cookie();

    // ---- a deploy that would create an experience has to be told to.
    cli.run(&["deploy"])
        .assert_code(1)
        .assert_stderr("Plan: 23 to create, 0 to update, 0 to replace, 0 to delete, 0 unchanged.")
        .assert_stderr("deploying this would create a new experience on Roblox")
        .assert_stderr("`neomantle import -e live --experience-id <id>`")
        .assert_stderr("--create-experience")
        .assert_stderr("Nothing was changed.")
        .assert_nothing_sent();
    assert!(fake.world().universes.is_empty());
    assert!(project.resources("live").is_empty());

    // ---- told to, and allowed to pay for the badge: everything is created.
    let deploy = cli.run(&["deploy", "--create-experience", "--allow-purchases"]);
    deploy
        .assert_code(0)
        // The credentials summary names what goes through the cookie, and why.
        .assert_stderr("  API key: 16 actions\n")
        .assert_stderr("  Cookie: 6 actions\n")
        .assert_stderr("    experience_singleton: creating an experience has no Open Cloud API\n")
        .assert_stderr("    place_lobby: creating a place has no Open Cloud API\n")
        .assert_stderr(
            "    assetAlias_marketing/logo.png: managing asset aliases has no Open Cloud API\n",
        )
        .assert_stderr("Restarting servers")
        .assert_stderr("Deployed: 23 created.");

    let (universe, start, lobby) = {
        let world = fake.world();
        assert_eq!(world.universes.len(), 1);
        let universe = world.universes.values().next().expect("the experience");
        let places = world.places_of(universe.id);
        assert_eq!(places.len(), 2);
        let lobby = places
            .iter()
            .find(|place| place.id != universe.root_place_id)
            .expect("the lobby");
        (universe.id, universe.root_place_id, lobby.id)
    };
    let apis = |path: &str| format!("/apis/{path}");
    let cloud_universe = format!("/apis/cloud/v2/universes/{universe}");
    let passes = apis(&format!("game-passes/v1/universes/{universe}/game-passes"));
    let products = apis(&format!(
        "developer-products/v2/universes/{universe}/developer-products"
    ));
    let config_repository = apis(&format!(
        "creator-configs-public-api/v1/configs/universes/{universe}/repositories/InExperienceConfig"
    ));
    let publish =
        |place: u64| format!("POST /apis/universes/v1/{universe}/places/{place}/versions [key]");
    let activate = format!("POST /apis/legacy-develop/v1/universes/{universe}/activate [key]");
    let restart = format!("POST {cloud_universe}:restartServers [key]");
    let place_asset = format!("PATCH /apis/assets/v1/assets/{start} [key]");

    // Every mutation, each on the route docs/DESIGN.md section 4 gives it: the API key wherever
    // the key has the scope, the cookie (with the CSRF token) where Roblox has no key route.
    assert_eq!(
        sorted(deploy.mutation_lines()),
        sorted(vec![
            "POST /apis/universes/v1/universes/create [cookie+csrf]".to_owned(),
            format!("PATCH {cloud_universe} [key]"),
            format!("PATCH /develop/v2/universes/{universe}/configuration [cookie+csrf]"),
            format!("PATCH {cloud_universe}/places/{start} [key]"),
            format!("PATCH /develop/v2/places/{start} [cookie+csrf]"),
            format!("POST /apis/universes/v1/user/universes/{universe}/places [cookie+csrf]"),
            format!("PATCH {cloud_universe}/places/{lobby} [key]"),
            format!("PATCH /develop/v2/places/{lobby} [cookie+csrf]"),
            publish(lobby),
            publish(start),
            // The icon, two thumbnails and the logo asset.
            "POST /apis/assets/v1/assets [key]".to_owned(),
            "POST /apis/assets/v1/assets [key]".to_owned(),
            "POST /apis/assets/v1/assets [key]".to_owned(),
            "POST /apis/assets/v1/assets [key]".to_owned(),
            // Setting the icon, and setting the thumbnails.
            place_asset.clone(),
            place_asset.clone(),
            format!("POST {passes} [key]"),
            format!("POST {products} [key]"),
            format!("POST {products} [key]"),
            format!("POST /apis/legacy-badges/v1/universes/{universe}/badges [key]"),
            "POST /apis/content-aliases-api/v1/universes/create-alias [cookie+csrf]".to_owned(),
            "POST /apis/notifications/v1/developer-configuration/create-notification [key]"
                .to_owned(),
            format!("PATCH {config_repository}/draft [key]"),
            format!("POST {config_repository}/publish [key]"),
            format!("POST {cloud_universe}/secrets [key]"),
            activate.clone(),
            restart.clone(),
        ])
    );
    assert!(
        deploy
            .mutations()
            .iter()
            .all(|request| request.status < 300),
        "{}",
        deploy.describe()
    );

    // Order, where it matters.
    let lines = deploy.mutation_lines();
    assert_eq!(
        lines[0],
        "POST /apis/universes/v1/universes/create [cookie+csrf]"
    );
    assert!(
        deploy.position(&publish(lobby)) < deploy.position(&publish(start)),
        "the start place is published last"
    );
    assert!(
        deploy.position(&publish(start)) < deploy.position(&activate),
        "the experience goes live after its place files"
    );
    assert_eq!(
        lines.last(),
        Some(&restart),
        "servers are restarted once, after everything else"
    );

    // What the requests said.
    let created = deploy.mutation("universes/create [cookie+csrf]");
    assert_eq!(created.query("groupId"), None, "owner: personal");
    assert_eq!(created.json(), json!({ "templatePlaceId": 95206881 }));

    let settings = deploy.mutation(&format!("PATCH {cloud_universe} [key]"));
    assert_eq!(
        settings.json(),
        json!({
            "desktopEnabled": true, "mobileEnabled": true, "tabletEnabled": false,
            "consoleEnabled": true, "vrEnabled": false, "voiceChatEnabled": true,
            "privateServerPriceRobux": 100,
            "discordSocialLink": { "title": "Join our Discord", "uri": "https://discord.gg/example" },
        })
    );
    assert_eq!(
        deploy.mutation("configuration [cookie+csrf]").json(),
        json!({
            // Roblox's name for the genre the config (like Mantle's) calls `fighting`.
            "genre": "Ninja",
            "studioAccessToApisAllowed": true,
            "universeAvatarType": "MorphToR15",
        })
    );
    let start_settings = deploy.mutation(&format!("PATCH {cloud_universe}/places/{start} [key]"));
    assert_eq!(
        start_settings.query("updateMask"),
        Some("displayName,description,serverSize")
    );
    assert_eq!(
        start_settings.json(),
        json!({
            "displayName": "Sky Arena",
            "description": "Fight for the floating islands!",
            "serverSize": 24,
        })
    );
    let lobby_settings = deploy.mutation(&format!("PATCH {cloud_universe}/places/{lobby} [key]"));
    assert_eq!(
        lobby_settings.query("updateMask"),
        Some("displayName,serverSize")
    );
    assert_eq!(
        deploy
            .mutation(&format!("PATCH /develop/v2/places/{start} [cookie+csrf]"))
            .json(),
        json!({ "allowCopying": false, "socialSlotType": "Automatic" })
    );
    assert_eq!(
        deploy
            .mutation(&format!("PATCH /develop/v2/places/{lobby} [cookie+csrf]"))
            .json(),
        json!({ "socialSlotType": "Custom", "customSocialSlotsCount": 2 })
    );
    // A binary place file and an XML one, each with its own content type.
    let lobby_publish = deploy.mutation(&publish(lobby));
    assert_eq!(
        lobby_publish.content_type.as_deref(),
        Some("application/xml")
    );
    assert_eq!(lobby_publish.query("versionType"), Some("Published"));
    let start_publish = deploy.mutation(&publish(start));
    assert_eq!(
        start_publish.content_type.as_deref(),
        Some("application/octet-stream")
    );
    assert_eq!(start_publish.body, b"sky-arena start build 1");

    let pass = deploy.mutation(&format!("POST {passes} [key]"));
    assert_eq!(
        pass.part_names(),
        vec!["name", "description", "isForSale", "price", "imageFile"]
    );
    assert_eq!(pass.text("name").as_deref(), Some("VIP"));
    assert_eq!(pass.text("isForSale").as_deref(), Some("true"));
    assert_eq!(pass.text("price").as_deref(), Some("499"));
    assert_eq!(
        pass.part("imageFile")
            .and_then(|part| part.content_type.as_deref()),
        Some("image/png")
    );

    let badge = deploy.mutation("/badges [key]");
    assert_eq!(badge.text("name").as_deref(), Some("Welcome"));
    assert_eq!(
        badge.text("description").as_deref(),
        Some("Joined for the first time")
    );
    // Paid for knowingly: the price Roblox asks, from the user's own funds.
    assert_eq!(badge.text("expectedCost"), Some(BADGE_PRICE.to_string()));
    assert_eq!(badge.text("paymentSourceType").as_deref(), Some("1"));
    assert_eq!(badge.text("isActive").as_deref(), Some("true"));
    assert!(badge.part("files").is_some(), "the badge icon is uploaded");

    let alias = deploy.mutation("create-alias [cookie+csrf]");
    assert_eq!(alias.query("name"), Some("Images/logo"));
    assert_eq!(
        alias.query("universeId"),
        Some(universe.to_string().as_str())
    );

    assert_eq!(
        deploy.mutation("create-notification [key]").json(),
        json!({
            "universeId": universe,
            "name": "Invite",
            "content": "{displayName} invited you to play",
        })
    );
    assert_eq!(
        deploy
            .mutation(&format!("PATCH {config_repository}/draft [key]"))
            .json(),
        json!({ "entries": { "matchLength": 240, "motd": "Welcome to season 3" } })
    );
    let config_publish = deploy
        .mutation(&format!("POST {config_repository}/publish [key]"))
        .json();
    assert_eq!(config_publish["deploymentStrategy"], "Immediate");
    assert_eq!(config_publish["draftHash"], "draft-1");
    // Servers on older versions, at once: the default request.
    assert_eq!(deploy.mutation(&restart).json(), json!({}));

    // What Roblox looks like now.
    let (pass_id, product_100, product_500, badge_id, logo_id, thumbnails, icon) = {
        let world = fake.world();
        let experience = world.universe(universe);
        assert_eq!(experience.owner, Owner::User(user));
        assert!(experience.active, "targetAccess: public");
        assert!(!experience.friends_only);
        assert_eq!((experience.activations, experience.deactivations), (1, 0));
        assert_eq!(
            (
                experience.desktop,
                experience.mobile,
                experience.tablet,
                experience.console,
                experience.vr
            ),
            (true, true, false, true, false)
        );
        assert!(experience.voice_chat);
        assert_eq!(experience.private_server_price, Some(100));
        assert_eq!(
            experience.social_links.keys().collect::<Vec<_>>(),
            vec!["discordSocialLink"]
        );
        assert_eq!(experience.restarts.len(), 1);

        let start_place = world.place(start);
        assert_eq!(start_place.name, "Sky Arena");
        assert_eq!(start_place.server_size, 24);
        assert_eq!(start_place.versions.len(), 1);
        assert_eq!(start_place.versions[0].version_type, "Published");
        let lobby_place = world.place(lobby);
        assert_eq!(lobby_place.name, "Sky Arena Lobby");
        assert_eq!(lobby_place.server_size, 10);
        assert_eq!(lobby_place.social_slot_type, "Custom");
        assert_eq!(lobby_place.custom_social_slots_count, Some(2));
        assert_eq!(lobby_place.versions.len(), 1);

        // The icon and the thumbnails are Open Use images owned by the user, uploaded for free.
        let icon = start_place.icon.clone().expect("an icon");
        let thumbnails: Vec<String> = start_place
            .previews
            .iter()
            .map(|preview| preview["asset"].as_str().expect("an asset").to_owned())
            .collect();
        assert_eq!(
            start_place.previews,
            vec![
                json!({ "asset": thumbnails[0], "altText": "Screenshot thumb1" }),
                json!({ "asset": thumbnails[1], "altText": "Screenshot thumb2" }),
            ]
        );
        for reference in thumbnails.iter().chain([&icon]) {
            let id: u64 = reference["assets/".len()..].parse().expect("an asset id");
            let asset = &world.assets[&id];
            assert_eq!(asset.asset_type, "Image");
            assert_eq!(asset.owner, Owner::User(user));
            assert_eq!(asset.privacy.as_deref(), Some("OpenUse"));
            assert_eq!(asset.expected_price, Some(0));
            assert_eq!(asset.content_type, "image/png");
        }

        let pass = world.pass_named("VIP").expect("the pass");
        assert!(pass.for_sale);
        assert_eq!(pass.price, Some(499));
        assert_eq!(pass.description, "Double gems");
        assert_eq!(
            pass.icon_sha256,
            Some(sha256_hex("\u{89}PNG placeholder for vip".as_bytes()))
        );
        let product_100 = world.product_named("100 Gems").expect("a product");
        assert_eq!((product_100.for_sale, product_100.price), (true, Some(99)));
        let product_500 = world.product_named("500 Gems").expect("a product");
        assert_eq!((product_500.for_sale, product_500.price), (true, Some(399)));
        assert_eq!(world.products.len(), 2);

        let badge = world.badge_named("Welcome").expect("the badge");
        assert!(badge.enabled);
        assert_eq!(badge.paid, BADGE_PRICE);
        assert_eq!(world.robux_spent, BADGE_PRICE);

        let logo = world
            .assets
            .values()
            .find(|asset| asset.display_name == "logo")
            .expect("the logo asset");
        assert_eq!(logo.asset_type, "Image");
        assert_eq!(
            logo.sha256,
            sha256_hex("\u{89}PNG placeholder for logo".as_bytes())
        );
        // An asset of the project keeps the default privacy, and with --allow-purchases no
        // price is pinned for it (without the flag the upload insists on a price of 0).
        assert_eq!(logo.privacy, None);
        assert_eq!(logo.expected_price, None);
        assert_eq!(world.aliases.len(), 1);
        assert_eq!(world.aliases[0].name, "Images/logo");
        assert_eq!(world.aliases[0].target_id, logo.id);

        assert_eq!(world.notifications.len(), 1);
        assert!(!world.notifications[0].archived);
        let config = world.config(universe).expect("the config");
        assert_eq!(config.version, 1);
        assert_eq!(
            Value::Object(config.entries.clone()),
            json!({ "matchLength": 240, "motd": "Welcome to season 3" })
        );
        assert_eq!(config.publishes, vec!["Immediate"]);
        // The value Roblox decrypts is the one in the environment variable.
        assert_eq!(world.secrets.len(), 1);
        assert_eq!(world.secrets[0].name, "MATCHMAKER_TOKEN");
        assert_eq!(world.secrets[0].plaintext, SECRET_VALUE);
        assert_eq!(world.secrets[0].domain.as_deref(), Some("*.example.com"));
        (
            pass.id,
            product_100.id,
            product_500.id,
            badge.id,
            logo.id,
            thumbnails,
            icon,
        )
    };

    // What the state records.
    let state = project.resources("live");
    assert_eq!(state.len(), 23);
    assert_eq!(
        state["experience_singleton"]["outputs"],
        json!({ "universeId": universe, "startPlaceId": start })
    );
    assert_eq!(state["place_lobby"]["outputs"], json!({ "placeId": lobby }));
    assert_eq!(state["placeFile_lobby"]["outputs"], json!({ "version": 2 }));
    assert_eq!(state["placeFile_start"]["outputs"], json!({ "version": 2 }));
    assert_eq!(state["gamePass_vip"]["outputs"]["gamePassId"], pass_id);
    assert!(state["gamePass_vip"]["outputs"]["iconAssetId"].is_u64());
    assert_eq!(
        state["developerProduct_gems100"]["outputs"]["productId"],
        product_100
    );
    assert_eq!(
        state["developerProduct_gems500"]["outputs"]["productId"],
        product_500
    );
    assert_eq!(state["badge_welcome"]["outputs"]["badgeId"], badge_id);
    assert_eq!(
        state["asset_marketing/logo.png"]["outputs"],
        json!({ "assetId": logo_id })
    );
    assert_eq!(
        state["assetAlias_marketing/logo.png"]["outputs"],
        json!({ "name": "Images/logo" })
    );
    assert_eq!(
        format!(
            "assets/{}",
            state["experienceIcon_singleton"]["outputs"]["assetId"]
        ),
        icon
    );
    let thumbnail_ids = &state["experienceThumbnails_singleton"]["outputs"]["assetIds"];
    for (name, reference) in ["thumb1", "thumb2"].iter().zip(&thumbnails) {
        let hash = sha256_hex(format!("\u{89}PNG placeholder for {name}").as_bytes());
        assert_eq!(format!("assets/{}", thumbnail_ids[&hash]), *reference);
    }
    assert_eq!(
        state["config_singleton"]["outputs"],
        json!({ "configVersion": 1 })
    );
    // Only the hash of the secret's value.
    assert_eq!(
        state["secret_MATCHMAKER_TOKEN"]["inputs"]["valueHash"],
        sha256_hex(SECRET_VALUE.as_bytes())
    );

    // ---- deploy again: nothing changes, so nothing is sent and nothing restarts.
    let before = project.state_text();
    cli.run(&["deploy"])
        .assert_code(0)
        .assert_stderr("No changes. 23 resources are up to date.")
        .assert_not_in_stderr("Restarting servers")
        .assert_no_mutations();
    assert_eq!(project.state_text(), before);

    // ---- a price, a name, the thumbnail order, a removed badge and a removed config key.
    project.write(
        "neomantle.yml",
        FullConfig {
            product_price: 149,
            pass_name: "VIP Pass",
            thumbnails: ["thumb2", "thumb1"],
            badge: false,
            motd: false,
        }
        .yaml(),
    );
    let plan = cli.run(&["plan"]);
    plan.assert_code(0)
        .assert_stderr("    name: \"VIP\" → \"VIP Pass\"\n")
        .assert_stderr("    price: 99 → 149\n")
        .assert_stderr("    entries.motd: \"Welcome to season 3\" → (unset)\n")
        .assert_stderr("Plan: 0 to create, 4 to update, 0 to replace, 1 to delete, 18 unchanged.")
        .assert_nothing_sent();
    assert_eq!(
        plan.plan_actions(),
        vec![
            "~ experienceThumbnails_singleton",
            "~ gamePass_vip",
            "~ developerProduct_gems100",
            "~ config_singleton",
            "- badge_welcome (disabled)",
        ]
    );

    let deploy = cli.run(&["deploy"]);
    deploy
        .assert_code(0)
        .assert_stderr("Deployed: 4 updated, 1 deleted or retired, 18 unchanged.")
        .assert_not_in_stderr("Restarting servers");
    let badge_patch = format!("PATCH /apis/legacy-badges/v1/badges/{badge_id} [key]");
    // The least that does it: no image is uploaded again, the badge is not deleted.
    assert_eq!(
        sorted(deploy.mutation_lines()),
        sorted(vec![
            place_asset.clone(),
            format!("PATCH {passes}/{pass_id} [key]"),
            format!("PATCH {products}/{product_100} [key]"),
            format!("PATCH {config_repository}/draft [key]"),
            format!("POST {config_repository}/publish [key]"),
            badge_patch.clone(),
        ])
    );
    let previews = deploy.mutation(&place_asset);
    assert_eq!(previews.query("updateMask"), Some("previews"));
    assert_eq!(
        previews.part_json("request")["previews"],
        json!([
            { "asset": thumbnails[1], "altText": "Screenshot thumb2" },
            { "asset": thumbnails[0], "altText": "Screenshot thumb1" },
        ])
    );
    let pass = deploy.mutation(&format!("PATCH {passes}/{pass_id} [key]"));
    assert_eq!(pass.part_names(), vec!["name"]);
    assert_eq!(pass.text("name").as_deref(), Some("VIP Pass"));
    let product = deploy.mutation(&format!("PATCH {products}/{product_100} [key]"));
    assert_eq!(product.part_names(), vec!["isForSale", "price"]);
    assert_eq!(product.text("price").as_deref(), Some("149"));
    assert_eq!(
        deploy
            .mutation(&format!("PATCH {config_repository}/draft [key]"))
            .json(),
        json!({ "entries": { "matchLength": 240, "motd": null } })
    );
    // Disabled with its name and description as they are.
    assert_eq!(
        deploy.mutation(&badge_patch).json(),
        json!({
            "name": "Welcome",
            "description": "Joined for the first time",
            "enabled": false,
        })
    );
    {
        let world = fake.world();
        assert_eq!(
            world
                .place(start)
                .previews
                .iter()
                .map(|preview| preview["asset"].as_str().unwrap_or_default())
                .collect::<Vec<_>>(),
            vec![thumbnails[1].as_str(), thumbnails[0].as_str()]
        );
        assert_eq!(world.passes[&pass_id].name, "VIP Pass");
        assert_eq!(world.passes[&pass_id].price, Some(499));
        assert_eq!(world.products[&product_100].price, Some(149));
        assert!(world.products[&product_100].for_sale);
        let badge = &world.badges[&badge_id];
        assert!(!badge.enabled);
        assert_eq!(badge.name, "Welcome");
        let config = world.config(universe).expect("the config");
        assert_eq!(
            Value::Object(config.entries.clone()),
            json!({ "matchLength": 240 })
        );
        assert_eq!(config.version, 2);
        assert_eq!(world.universe(universe).restarts.len(), 1);
    }
    let state = project.resources("live");
    assert_eq!(state.len(), 22);
    assert!(!state.contains_key("badge_welcome"));
    assert_eq!(state["gamePass_vip"]["inputs"]["name"], "VIP Pass");
    assert_eq!(state["developerProduct_gems100"]["inputs"]["price"], 149);
    assert_eq!(
        state["config_singleton"]["outputs"],
        json!({ "configVersion": 2 })
    );
    cli.run(&["deploy"])
        .assert_code(0)
        .assert_stderr("No changes.")
        .assert_no_mutations();

    // ---- destroy: what can be deleted is, the rest is retired, the state ends up empty.
    let destroy = cli.run(&["destroy", "--yes"]);
    destroy
        .assert_code(0)
        .assert_stderr("Destroyed: 22 deleted or retired.")
        // The preview says what the destroy then does.
        .assert_stderr("- experienceThumbnails_singleton (thumbnails stay as they are)\n")
        .assert_stderr("- experienceActivation_singleton (stays active or inactive as it is)\n")
        .assert_stderr("- experience_singleton (deactivated if a credential allows it;");
    assert_eq!(
        sorted(destroy.mutation_lines()),
        sorted(vec![
            format!("DELETE {cloud_universe}/secrets/MATCHMAKER_TOKEN [key]"),
            format!(
                "POST /apis/universes/v1/universes/{universe}/places/{lobby}/remove-place [cookie+csrf]"
            ),
            "POST /apis/notifications/v1/developer-configuration/archive-notification [key]".to_owned(),
            format!("PATCH {passes}/{pass_id} [key]"),
            format!("PATCH {products}/{product_100} [key]"),
            format!("PATCH {products}/{product_500} [key]"),
            "POST /apis/content-aliases-api/v1/universes/delete-alias [cookie+csrf]".to_owned(),
            format!("POST /apis/legacy-develop/v1/universes/{universe}/deactivate [key]"),
        ])
    );
    let off_sale = destroy.mutation(&format!("PATCH {passes}/{pass_id} [key]"));
    assert_eq!(off_sale.part_names(), vec!["isForSale"]);
    assert_eq!(off_sale.text("isForSale").as_deref(), Some("false"));
    {
        let world = fake.world();
        let experience = world.universe(universe);
        assert!(!experience.active, "the experience is deactivated");
        assert_eq!((experience.activations, experience.deactivations), (1, 1));
        // Retired products give their name up.
        for (id, name) in [(product_100, "100 Gems"), (product_500, "500 Gems")] {
            let product = &world.products[&id];
            assert!(!product.for_sale);
            assert!(
                product.name.starts_with("zzz_DEPRECATED(")
                    && product.name.ends_with(&format!(")_{name}")),
                "{}",
                product.name
            );
        }
        assert!(!world.passes[&pass_id].for_sale);
        assert_eq!(world.passes[&pass_id].name, "VIP Pass");
        assert!(world.aliases.is_empty(), "the alias is deleted");
        assert!(world.secrets.is_empty(), "the secret is deleted");
        assert!(world.notifications[0].archived);
        assert_eq!(world.place(lobby).universe_id, None, "the lobby is removed");
        assert_eq!(world.place(start).universe_id, Some(universe));
        // Left as they are: the uploaded asset, the published config.
        assert!(world.assets.contains_key(&logo_id));
        assert_eq!(world.config(universe).map(|config| config.version), Some(2));
    }
    assert!(project.resources("live").is_empty(), "the state is emptied");
    cli.run(&["destroy", "--yes"])
        .assert_code(0)
        .assert_stderr("nothing to destroy")
        .assert_nothing_sent();
}

/// A badge that costs Robux is not bought without `--allow-purchases`; a free one needs no flag.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_badge_is_only_paid_for_when_purchases_are_allowed() {
    let mut world = World::new().with_key(KEY, ALL_SCOPES).with_cookie(COOKIE);
    world.free_badge_quota = 0;
    let fake = FakeRoblox::start(world).await;
    let project = Project::new(&format!(
        r#"
auth:
  apiKeyEnv: {KEY_VAR}
  cookieEnv: {COOKIE_VAR}
owner: {{ group: {GROUP} }}
environments:
  - label: live
target:
  experience:
    places:
      start:
        configuration:
          name: Badge Hall
    badges:
      welcome:
        name: Welcome
        icon: marketing/badge.png
"#
    ));
    project.write("marketing/badge.png", "\u{89}PNG badge");
    let cli = Cli::new(&fake, &project, "live").with_cookie();

    // No free badge left and no permission to pay: the badge fails, nothing is spent, and the
    // rest of the deploy is applied and recorded.
    let deploy = cli.run(&["deploy", "--create-experience"]);
    deploy
        .assert_code(1)
        .assert_stderr("badge_welcome failed:")
        .assert_stderr("--allow-purchases")
        .assert_stderr(&format!("{BADGE_PRICE} Robux"))
        .assert_stderr("Deploy failed: 3 created, 1 failed.");
    assert!(
        !deploy
            .mutation_lines()
            .iter()
            .any(|line| line.contains("/badges")),
        "{}",
        deploy.describe()
    );
    // The experience is the group's.
    assert_eq!(
        deploy
            .mutation("universes/create [cookie+csrf]")
            .query("groupId"),
        Some(GROUP.to_string().as_str())
    );
    {
        let world = fake.world();
        assert!(world.badges.is_empty());
        assert_eq!(world.robux_spent, 0);
        let experience = world.universes.values().next().expect("the experience");
        assert_eq!(experience.owner, Owner::Group(GROUP));
    }
    let state = project.resources("live");
    assert_eq!(
        state.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["experience_singleton", "placeSettings_start", "place_start"]
    );

    // The next day a free badge is available: no flag needed, and the cost agreed to is zero.
    fake.world().free_badge_quota = 2;
    let deploy = cli.run(&["deploy"]);
    deploy
        .assert_code(0)
        .assert_stderr("Deployed: 1 created, 3 unchanged.");
    let universe = project.resource("live", "experience_singleton")["outputs"]["universeId"]
        .as_u64()
        .expect("a universe id");
    assert_eq!(
        deploy.mutation_lines(),
        vec![format!(
            "POST /apis/legacy-badges/v1/universes/{universe}/badges [key]"
        )]
    );
    let badge = deploy.mutations()[0];
    assert_eq!(badge.text("expectedCost").as_deref(), Some("0"));
    // `payments: owner` of a group-owned experience: the group would pay.
    assert_eq!(badge.text("paymentSourceType").as_deref(), Some("2"));
    // An unmanaged description starts out empty, an unmanaged badge enabled.
    assert_eq!(badge.text("description").as_deref(), Some(""));
    assert_eq!(badge.text("isActive").as_deref(), Some("true"));
    let world = fake.world();
    assert_eq!(world.badges.len(), 1);
    assert_eq!(world.robux_spent, 0);
    assert_eq!(world.free_badge_quota, 1);
    assert_eq!(
        project.resource("live", "badge_welcome")["outputs"]["badgeId"],
        world.badge_named("Welcome").expect("the badge").id
    );
}

// ---------------------------------------------------------------------------------------------
// 3. scopes decide the route
// ---------------------------------------------------------------------------------------------

fn commerce_config(product_price: u32) -> String {
    format!(
        r#"
auth:
  apiKeyEnv: {KEY_VAR}
  cookieEnv: {COOKIE_VAR}
environments:
  - label: live
    targetAccess: private
target:
  experience:
    places:
      start:
        file: build/start.rbxl
        versionType: saved
    passes:
      vip: {{ name: VIP, description: Double gems, price: 499, icon: marketing/vip.png }}
    products:
      gems100: {{ name: 100 Gems, price: {product_price} }}
"#
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_scope_routes_through_the_cookie_or_stops_the_deploy() {
    // The key can do everything except write game passes. Roblox knows the cookie; whether the
    // deploy has it differs per run.
    let mut world = World::new()
        .with_key(KEY, &scopes_without(&["game-pass:write"]))
        .with_cookie(COOKIE);
    let owner = Owner::User(world.user_id);
    let (universe, start) = world.add_universe(owner, "Sky Arena", "");
    let fake = FakeRoblox::start(world).await;
    let project = Project::new(&commerce_config(99));
    project.write("build/start.rbxl", b"sky-arena start build 1");
    project.write("marketing/vip.png", "\u{89}PNG vip");
    let key_only = Cli::new(&fake, &project, "live");
    let with_cookie = Cli::new(&fake, &project, "live").with_cookie();

    key_only
        .run(&["import", "--experience-id", &universe.to_string()])
        .assert_code(0)
        .assert_no_mutations();

    // ---- without the cookie nothing can create the pass: the deploy stops before it starts,
    // and says which scope is missing.
    let refused = key_only.run(&["deploy"]);
    refused
        .assert_code(1)
        .assert_stderr("  Cannot run: 1 action\n")
        .assert_stderr("gamePass_vip: needs an API key with scopes game-pass:write and game-pass:read, or a .ROBLOSECURITY cookie")
        .assert_stderr(&format!(
            "the API key \"Lifecycle Key\" lacks game-pass:write for experience {universe}"
        ))
        .assert_stderr("add scope game-pass:write to the API key")
        .assert_stderr("1 planned action cannot run with the available credentials (see above). Nothing was changed.")
        .assert_nothing_sent();
    {
        let world = fake.world();
        assert!(world.passes.is_empty() && world.products.is_empty());
        assert!(world.place(start).versions.is_empty());
    }
    assert!(!project.resources("live").contains_key("gamePass_vip"));

    // ---- with the cookie the plan says beforehand that the pass goes through it, and why.
    let plan = with_cookie.run(&["plan"]);
    plan.assert_code(0)
        .assert_stderr("  API key: 2 actions\n")
        .assert_stderr("  Cookie: 1 action\n")
        .assert_stderr("    gamePass_vip: no API key that grants game-pass:write")
        .assert_not_in_stderr("Cannot run")
        .assert_nothing_sent();

    let deploy = with_cookie.run(&["deploy"]);
    deploy.assert_code(0).assert_stderr("Deployed: 3 created");
    let passes = format!("/apis/game-passes/v1/universes/{universe}/game-passes");
    let products = format!("/apis/developer-products/v2/universes/{universe}/developer-products");
    assert_eq!(
        sorted(deploy.mutation_lines()),
        sorted(vec![
            format!("POST /apis/universes/v1/{universe}/places/{start}/versions [key]"),
            // The one thing the key cannot do, and only that, goes through the cookie.
            format!("POST {passes} [cookie+csrf]"),
            format!("POST {products} [key]"),
        ])
    );
    // `versionType: saved` uploads a version without publishing it.
    let saved = deploy.mutation("/versions [key]");
    assert_eq!(saved.query("versionType"), Some("Saved"));
    assert_eq!(fake.world().place(start).versions[0].version_type, "Saved");
    // The key was never tried for it: the route was chosen from the key's scopes.
    assert!(
        !deploy
            .requests
            .iter()
            .any(|request| request.path == passes && request.auth == Auth::ApiKey),
        "{}",
        deploy.describe()
    );
    let (pass_id, product_id) = {
        let world = fake.world();
        let pass = world.pass_named("VIP").expect("the pass");
        assert_eq!(pass.price, Some(499));
        assert!(pass.icon_asset_id.is_some());
        (
            pass.id,
            world.product_named("100 Gems").expect("the product").id,
        )
    };
    assert_eq!(
        project.resource("live", "gamePass_vip")["outputs"]["gamePassId"],
        pass_id
    );

    // ---- a scope the key lists but Roblox refuses: the request is repeated with the cookie,
    // with a warning that names the scope (docs/DESIGN.md section 3.3).
    fake.world()
        .api_key
        .as_mut()
        .expect("the key")
        .refused_scopes
        .insert("developer-product:write".to_owned());
    project.write("neomantle.yml", commerce_config(149));
    let deploy = with_cookie.run(&["deploy"]);
    deploy
        .assert_code(0)
        .assert_stderr("the API key was refused (HTTP 403: Scope not authorized.)")
        .assert_stderr("developer-product:write")
        .assert_stderr("Retrying with the .ROBLOSECURITY cookie.")
        .assert_stderr("Deployed: 1 updated");
    let product = format!("PATCH {products}/{product_id}");
    assert_eq!(
        deploy
            .mutations()
            .iter()
            .map(|request| format!("{} -> {}", request.line(), request.status))
            .collect::<Vec<_>>(),
        vec![
            format!("{product} [key] -> 403"),
            format!("{product} [cookie+csrf] -> 204"),
        ]
    );
    assert_eq!(fake.world().products[&product_id].price, Some(149));
    assert_eq!(
        project.resource("live", "developerProduct_gems100")["inputs"]["price"],
        149
    );

    // ---- the same refusal with no cookie to fall back on: the product fails, the error says
    // which scope the operation needs, and the state keeps the price that is really there.
    project.write("neomantle.yml", commerce_config(199));
    let failed = key_only.run(&["deploy"]);
    failed
        .assert_code(1)
        .assert_stderr("developerProduct_gems100 failed:")
        .assert_stderr("Scope not authorized.")
        .assert_stderr(&format!(
            "needs an API key with scope developer-product:write for experience {universe}"
        ))
        .assert_stderr("a .ROBLOSECURITY cookie would also work but none was found")
        .assert_stderr("Deploy failed: 5 unchanged, 1 failed.");
    assert_eq!(
        failed
            .mutations()
            .iter()
            .map(|request| format!("{} -> {}", request.line(), request.status))
            .collect::<Vec<_>>(),
        vec![format!("{product} [key] -> 403")]
    );
    assert_eq!(fake.world().products[&product_id].price, Some(149));
    assert_eq!(
        project.resource("live", "developerProduct_gems100")["inputs"]["price"],
        149
    );
}

// ---------------------------------------------------------------------------------------------
// 4. failures stay where they happen, and the next run finishes the job
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_deploy_keeps_what_worked_and_the_rerun_does_the_rest() {
    const START_FILE: &[u8] = b"sky-arena start build 1";
    let mut world = World::new().with_key(KEY, ALL_SCOPES).with_cookie(COOKIE);
    // One product's create answers 500 for as long as it is asked, and the start place's
    // publish is rejected with 400 for as long as it is asked.
    let product_fault = world.fail(500, u32::MAX, |request| {
        request.method == "POST"
            && request.path.ends_with("/developer-products")
            && request.text("name").as_deref() == Some("500 Gems")
    });
    let publish_fault = world.fail(400, u32::MAX, |request| {
        request.method == "POST"
            && request.path.ends_with("/versions")
            && request.body == START_FILE
    });
    let fake = FakeRoblox::start(world).await;
    let project = Project::new(&format!(
        r#"
auth:
  apiKeyEnv: {KEY_VAR}
  cookieEnv: {COOKIE_VAR}
environments:
  - label: live
    targetAccess: public
target:
  experience:
    places:
      start:
        file: build/start.rbxl
        configuration:
          name: Sky Arena
      lobby:
        file: build/lobby.rbxl
        configuration:
          name: Sky Arena Lobby
    products:
      gems100: {{ name: 100 Gems, price: 99 }}
      gems500: {{ name: 500 Gems, price: 399 }}
    passes:
      vip: {{ name: VIP, price: 499 }}
    restartServers:
      when: placeFileChanged
"#
    ));
    project.write("build/start.rbxl", START_FILE);
    project.write("build/lobby.rbxl", b"sky-arena lobby build 1");
    let cli = Cli::new(&fake, &project, "live").with_cookie();

    let failed = cli.run(&["deploy", "--create-experience"]);
    failed
        .assert_code(1)
        .assert_stderr("developerProduct_gems500 failed:")
        .assert_stderr("placeFile_start failed:")
        .assert_stderr("HTTP 500")
        .assert_stderr("HTTP 400")
        // Going live waits for the place files, so it did not happen.
        .assert_stderr("experienceActivation_singleton: skipped")
        .assert_stderr("Servers are not restarted: the deploy did not fully succeed.")
        // The lobby was published, and a rerun that publishes nothing would not restart for it.
        .assert_stderr("once the deploy succeeds, run `neomantle restart`")
        .assert_stderr("Deploy failed: 8 created, 2 failed, 1 skipped.");

    let (universe, start, lobby) = {
        let world = fake.world();
        let universe = world.universes.values().next().expect("the experience");
        let lobby = world
            .places_of(universe.id)
            .into_iter()
            .find(|place| place.id != universe.root_place_id)
            .expect("the lobby")
            .id;
        (universe.id, universe.root_place_id, lobby)
    };
    let publish =
        |place: u64| format!("POST /apis/universes/v1/{universe}/places/{place}/versions [key]");
    let products =
        format!("POST /apis/developer-products/v2/universes/{universe}/developer-products [key]");
    let statuses = |run: &Run, line: &str| -> Vec<u16> {
        run.requests
            .iter()
            .filter(|request| request.line() == line)
            .map(|request| request.status)
            .collect()
    };
    // A create is not repeated after a 500 (it may have gone through); a rejected publish is
    // tried three times.
    assert_eq!(statuses(&failed, &products), vec![200, 500]);
    assert_eq!(statuses(&failed, &publish(start)), vec![400, 400, 400]);
    assert_eq!(statuses(&failed, &publish(lobby)), vec![200]);
    {
        let world = fake.world();
        assert_eq!(world.faults[product_fault].hits, 1);
        assert_eq!(world.faults[publish_fault].hits, 3);
        // Everything unrelated is there,
        assert!(world.product_named("100 Gems").is_some());
        assert!(world.pass_named("VIP").is_some());
        assert_eq!(world.place(lobby).versions.len(), 1);
        assert_eq!(world.place(lobby).name, "Sky Arena Lobby");
        // what failed is not,
        assert!(world.product_named("500 Gems").is_none());
        assert!(world.place(start).versions.is_empty());
        // and the experience did not go live with nothing published to its start place.
        let experience = world.universe(universe);
        assert!(!experience.active);
        assert_eq!(experience.activations, 0);
        assert!(experience.restarts.is_empty());
    }
    // The state says exactly that.
    let state = project.resources("live");
    assert_eq!(
        state.keys().map(String::as_str).collect::<Vec<_>>(),
        vec![
            "developerProduct_gems100",
            "experience_singleton",
            "gamePass_vip",
            "placeFile_lobby",
            "placeSettings_lobby",
            "placeSettings_start",
            "place_lobby",
            "place_start",
        ]
    );

    // ---- Roblox is healthy again: the rerun does what is missing, and only that.
    fake.world().faults.clear();
    let rerun = cli.run(&["deploy"]);
    rerun
        .assert_code(0)
        .assert_stderr("Plan: 3 to create, 0 to update, 0 to replace, 0 to delete, 8 unchanged.")
        .assert_stderr("Deployed: 3 created, 8 unchanged.");
    assert_eq!(
        rerun.plan_actions(),
        vec![
            "+ placeFile_start",
            "+ developerProduct_gems500",
            "+ experienceActivation_singleton",
        ]
    );
    let activate = format!("POST /apis/legacy-develop/v1/universes/{universe}/activate [key]");
    let restart = format!("POST /apis/cloud/v2/universes/{universe}:restartServers [key]");
    assert_eq!(
        sorted(rerun.mutation_lines()),
        sorted(vec![
            publish(start),
            products.clone(),
            activate.clone(),
            restart.clone(),
        ])
    );
    assert!(rerun.position(&publish(start)) < rerun.position(&activate));
    assert_eq!(rerun.mutation_lines().last(), Some(&restart));
    {
        let world = fake.world();
        assert_eq!(world.products.len(), 2);
        assert_eq!(world.passes.len(), 1);
        assert_eq!(world.place(start).versions.len(), 1);
        assert_eq!(world.place(lobby).versions.len(), 1, "not published again");
        let experience = world.universe(universe);
        assert!(experience.active);
        assert_eq!(experience.activations, 1);
        assert_eq!(experience.restarts.len(), 1);
        assert_eq!(world.universes.len(), 1);
    }
    assert_eq!(project.resources("live").len(), 11);
    cli.run(&["deploy"])
        .assert_code(0)
        .assert_stderr("No changes.")
        .assert_no_mutations();
}

// ---------------------------------------------------------------------------------------------
// 5. a lost or unreadable state never turns into a second experience
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_damaged_or_newer_state_stops_the_deploy_before_anything_is_sent() {
    let adopted = Adopted::new().await;
    adopted.adopt_and_deploy();
    let (fake, project) = (&adopted.fake, &adopted.project);
    // The worst case for this guard: a cookie is at hand, so nothing else would stop it.
    fake.world().cookie = Some(COOKIE.to_owned());
    // (This config names no cookie variable, so the default one is read.)
    let cli = adopted.cli().with_cookie_in("ROBLOSECURITY");
    let world_before = {
        let world = fake.world();
        (
            world.universes.len(),
            world.places.len(),
            world.place(adopted.start).versions.len(),
        )
    };
    let unchanged = || {
        let world = fake.world();
        assert_eq!(
            (
                world.universes.len(),
                world.places.len(),
                world.place(adopted.start).versions.len(),
            ),
            world_before
        );
    };
    let state = project.state_text().expect("a state file");

    // ---- the state file is gone (a CI job that lost it): the plan is "create everything".
    std::fs::remove_file(project.state_path()).expect("remove the state");
    cli.run(&["deploy"])
        .assert_code(1)
        .assert_stderr("+ experience_singleton\n")
        .assert_stderr("error: deploying this would create a new experience on Roblox, because environment `production` has none in its state.")
        .assert_stderr("`neomantle import -e production --experience-id <id>`")
        .assert_stderr("Nothing was changed.")
        .assert_nothing_sent();
    unchanged();
    assert_eq!(project.state_text(), None, "no state is invented");
    // A plan and a dry run warn about the same thing without failing.
    cli.run(&["plan"])
        .assert_code(0)
        .assert_stderr("warning: deploying this would create a new experience on Roblox")
        .assert_nothing_sent();
    cli.run(&["deploy", "--dry-run"])
        .assert_code(0)
        .assert_stderr("warning: deploying this would create a new experience on Roblox")
        .assert_stderr("Dry run: nothing was changed.")
        .assert_nothing_sent();

    // ---- the state file was cut short or emptied (a write that was interrupted, a bad merge):
    // it is not read as "no state", which would plan a new experience.
    for damaged in [&state[..state.len() / 2], ""] {
        project.write(STATE_FILE, damaged);
        for command in [
            &["deploy"][..],
            &["deploy", "--create-experience"],
            &["plan"],
        ] {
            let run = cli.run(command);
            run.assert_code(1)
                .assert_stderr("is not a valid neomantle state file");
            assert!(run.requests.is_empty(), "{}", run.describe());
            assert_eq!(project.state_text().as_deref(), Some(damaged));
        }
    }
    unchanged();

    // ---- the state is from a newer neomantle: nothing in it is trusted, nothing is sent.
    let newer = state.replacen("version: 1", "version: 99", 1);
    assert_ne!(newer, state);
    project.write(STATE_FILE, &newer);
    for command in [
        &["deploy"][..],
        &["deploy", "--create-experience"],
        &["plan"],
        &["refresh"],
        &["destroy", "--yes"],
        &["outputs"],
    ] {
        let run = cli.run(command);
        run.assert_code(1)
            .assert_stderr("was written by a newer neomantle (state version 99")
            .assert_stderr("upgrade neomantle");
        assert!(run.requests.is_empty(), "{}", run.describe());
        assert_eq!(project.state_text().as_deref(), Some(newer.as_str()));
    }
    unchanged();

    // ---- with the state back, there is nothing to do.
    project.write(STATE_FILE, &state);
    cli.run(&["deploy"])
        .assert_code(0)
        .assert_stderr("No changes.")
        .assert_no_mutations();
}

// ---------------------------------------------------------------------------------------------
// 6. changes made outside neomantle are seen and undone
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drift_is_shown_by_plan_refresh_recorded_by_refresh_and_undone_by_deploy() {
    let adopted = Adopted::new().await;
    adopted.adopt_and_deploy();
    let (fake, project) = (&adopted.fake, &adopted.project);
    let cli = adopted.cli();

    // Someone changes the match place in Studio.
    {
        let mut world = fake.world();
        let place = world
            .places
            .get_mut(&adopted.match_place)
            .expect("the place");
        place.server_size = 30;
        place.name = "Renamed in Studio".to_owned();
    }
    let drifted = [
        "    maxPlayerCount: 30 → 8\n",
        "    name: \"Renamed in Studio\" → \"Example Game: Match\"\n",
    ];

    // ---- the state does not know, so a plain plan sees nothing.
    cli.run(&["plan"])
        .assert_code(0)
        .assert_stderr("No changes. 9 resources are up to date.")
        .assert_nothing_sent();

    // ---- plan --refresh reads Roblox, shows the two fields, and leaves the state file alone.
    let before = project.state_text();
    let plan = cli.run(&["plan", "--refresh"]);
    plan.assert_code(0)
        .assert_stderr("Re-read 9 resources from Roblox; 1 differ from the saved state: placeSettings_match. The state file is not changed.")
        .assert_stderr(drifted[0])
        .assert_stderr(drifted[1])
        .assert_not_in_stderr("description:")
        .assert_stderr("Plan: 0 to create, 1 to update, 0 to replace, 0 to delete, 8 unchanged.")
        .assert_no_mutations();
    assert_eq!(plan.plan_actions(), vec!["~ placeSettings_match"]);
    assert_eq!(
        project.state_text(),
        before,
        "plan --refresh must not write the state"
    );

    // ---- refresh writes what Roblox has.
    let refresh = cli.run(&["refresh"]);
    refresh
        .assert_code(0)
        .assert_stderr("Refreshed 9 resources: 1 updated in the state, 8 unchanged.")
        .assert_no_mutations();
    assert_eq!(
        project.resource("production", "placeSettings_match")["inputs"],
        json!({
            "name": "Renamed in Studio",
            "description": "Where matches are played.",
            "maxPlayerCount": 30,
        })
    );
    // Nothing else moved, and what cannot be read back is kept.
    assert_eq!(
        project.resource("production", "placeFile_match")["outputs"],
        json!({ "version": 18 })
    );
    let plan = cli.run(&["plan"]);
    plan.assert_code(0)
        .assert_stderr(drifted[0])
        .assert_stderr(drifted[1])
        .assert_nothing_sent();
    assert_eq!(plan.plan_actions(), vec!["~ placeSettings_match"]);

    // ---- deploy puts the two fields back, and only those.
    let deploy = cli.run(&["deploy"]);
    deploy
        .assert_code(0)
        .assert_stderr("Deployed: 1 updated, 8 unchanged.");
    assert_eq!(
        deploy.mutation_lines(),
        vec![format!(
            "PATCH /apis/cloud/v2/universes/{}/places/{} [key]",
            adopted.universe, adopted.match_place
        )]
    );
    let patch = deploy.mutations()[0];
    assert_eq!(patch.query("updateMask"), Some("displayName,serverSize"));
    assert_eq!(
        patch.json(),
        json!({ "displayName": "Example Game: Match", "serverSize": 8 })
    );
    {
        let world = fake.world();
        let place = world.place(adopted.match_place);
        assert_eq!(place.name, "Example Game: Match");
        assert_eq!(place.server_size, 8);
        assert_eq!(place.description, "Where matches are played.");
        assert_eq!(place.versions.len(), 1, "nothing was published again");
    }
    cli.run(&["plan", "--refresh"])
        .assert_code(0)
        .assert_stderr("0 differ from the saved state.")
        .assert_stderr("No changes. 9 resources are up to date.")
        .assert_no_mutations();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deploy_and_import_automatically_run_configured_codegen() {
    let fake = FakeRoblox::start(World::new().with_key(KEY, ALL_SCOPES).with_cookie(COOKIE)).await;
    let project = Project::new(
        r#"
auth:
  apiKeyEnv: LIFECYCLE_API_KEY
  cookieEnv: LIFECYCLE_COOKIE

environments:
  - label: staging

target:
  experience:
    places:
      start: {}
    products:
      gems100:
        name: 100 Gems
        price: 99
    passes:
      vip:
        name: VIP
        price: 499
    codegen:
      - path: src/ids.luau
        dts: true
      - path: generated/ids.json
"#,
    );
    let cli = Cli::new(&fake, &project, "staging").with_cookie();

    cli.run(&["deploy", "--create-experience"]).assert_code(0);

    let universe_id = project.resource("staging", "experience_singleton")["outputs"]["universeId"]
        .as_u64()
        .expect("universeId");
    let product_id = project.resource("staging", "developerProduct_gems100")["outputs"]
        ["productId"]
        .as_u64()
        .expect("productId");
    let pass_id = project.resource("staging", "gamePass_vip")["outputs"]["gamePassId"]
        .as_u64()
        .expect("gamePassId");

    let luau_path = project.path().join("src/ids.luau");
    let dts_path = project.path().join("src/ids.d.ts");
    let json_path = project.path().join("generated/ids.json");

    let luau = std::fs::read_to_string(&luau_path).expect("luau generated on deploy");
    let dts = std::fs::read_to_string(&dts_path).expect("dts generated on deploy");
    let json_val: Value =
        serde_json::from_str(&std::fs::read_to_string(&json_path).expect("json generated"))
            .expect("valid json");

    assert!(luau.contains(&format!("gems100 = {product_id},")), "{luau}");
    assert!(luau.contains(&format!("vip = {pass_id},")), "{luau}");
    assert!(
        dts.contains(&format!("readonly gems100: {product_id};")),
        "{dts}"
    );
    assert!(dts.contains(&format!("readonly vip: {pass_id};")), "{dts}");
    assert_eq!(json_val["products"]["gems100"], json!(product_id));
    assert_eq!(json_val["passes"]["vip"], json!(pass_id));

    // Clear state + generated files, then verify `import` regenerates them automatically.
    std::fs::remove_file(project.state_path()).unwrap();
    std::fs::remove_file(&luau_path).unwrap();
    std::fs::remove_file(&dts_path).unwrap();
    std::fs::remove_file(&json_path).unwrap();

    cli.run(&["import", "--experience-id", &universe_id.to_string()])
        .assert_code(0);

    let imported_luau = std::fs::read_to_string(&luau_path).expect("luau generated on import");
    let imported_dts = std::fs::read_to_string(&dts_path).expect("dts generated on import");
    let imported_json: Value =
        serde_json::from_str(&std::fs::read_to_string(&json_path).expect("json generated"))
            .expect("valid json");

    assert_eq!(imported_luau, luau);
    assert_eq!(imported_dts, dts);
    assert_eq!(imported_json, json_val);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deploy_only_products_and_passes_skips_missing_place_and_config_files() {
    let fake = FakeRoblox::start(World::new().with_key(KEY, ALL_SCOPES).with_cookie(COOKIE)).await;
    let initial_config = r#"
auth:
  apiKeyEnv: LIFECYCLE_API_KEY
  cookieEnv: LIFECYCLE_COOKIE

environments:
  - label: production

target:
  experience:
    places:
      start:
        file: build/game.rbxl
    configs:
      mode: seed
      file: build/live-config.json
    products:
      gems100:
        name: 100 Gems
        price: 99
    passes:
      vip:
        name: VIP
        price: 499
    codegen:
      - path: src/ids.luau
        dts: true
"#;
    let project = Project::new(initial_config);
    project.write("build/game.rbxl", b"place-v1");
    project.write("build/live-config.json", r#"{"flag": true}"#);
    let cli = Cli::new(&fake, &project, "production").with_cookie();

    cli.run(&["deploy", "--create-experience"]).assert_code(0);
    let start_place_file_before = project.resource("production", "placeFile_start");
    let config_before = project.resource("production", "config_singleton");
    let vip_before = project.resource("production", "gamePass_vip");

    // Simulate a clean checkout where build outputs haven't been generated yet.
    std::fs::remove_file(project.path().join("build/game.rbxl")).unwrap();
    std::fs::remove_file(project.path().join("build/live-config.json")).unwrap();

    // Add a new product and pass, update vip price, and remove gems100.
    project.write(
        "neomantle.yml",
        r#"
auth:
  apiKeyEnv: LIFECYCLE_API_KEY
  cookieEnv: LIFECYCLE_COOKIE

environments:
  - label: production

target:
  experience:
    places:
      start:
        file: build/game.rbxl
    configs:
      mode: seed
      file: build/live-config.json
    products:
      gems500:
        name: 500 Gems
        price: 399
    passes:
      vip:
        name: VIP
        price: 599
      pro:
        name: Pro Pass
        price: 249
    codegen:
      - path: src/ids.luau
        dts: true
"#,
    );

    // Plan with --only products,passes works without build/game.rbxl or build/live-config.json.
    cli.run(&["plan", "--only", "products,passes"])
        .assert_code(0)
        .assert_stderr("+ developerProduct_gems500")
        .assert_stderr("+ gamePass_pro")
        .assert_stderr("~ gamePass_vip")
        .assert_stderr("- developerProduct_gems100")
        .assert_no_mutations();

    // Deploy with --only products,passes applies only monetization changes, leaves places/configs
    // untouched in state, and regenerates codegen files with the new IDs.
    cli.run(&["deploy", "--only", "products,passes"])
        .assert_code(0);

    let resources = project.resources("production");
    assert_eq!(resources["placeFile_start"], start_place_file_before);
    assert_eq!(resources["config_singleton"], config_before);
    assert!(resources.contains_key("experience_singleton"));
    assert!(resources.contains_key("place_start"));
    assert!(!resources.contains_key("developerProduct_gems100"));
    assert!(resources.contains_key("developerProduct_gems500"));
    assert!(resources.contains_key("gamePass_pro"));
    assert_eq!(
        resources["gamePass_vip"]["outputs"]["gamePassId"],
        vip_before["outputs"]["gamePassId"]
    );
    assert_eq!(resources["gamePass_vip"]["inputs"]["price"], json!(599));

    let gems500_id = resources["developerProduct_gems500"]["outputs"]["productId"]
        .as_u64()
        .expect("gems500 productId");
    let pro_id = resources["gamePass_pro"]["outputs"]["gamePassId"]
        .as_u64()
        .expect("pro gamePassId");
    let luau = std::fs::read_to_string(project.path().join("src/ids.luau")).unwrap();
    assert!(luau.contains(&format!("gems500 = {gems500_id},")), "{luau}");
    assert!(luau.contains(&format!("pro = {pro_id},")), "{luau}");
    assert!(!luau.contains("gems100 ="), "{luau}");

    // Standalone `neomantle codegen` also works without build/game.rbxl or build/live-config.json.
    cli.run(&["codegen"]).assert_code(0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deploy_only_products_requires_existing_experience_in_state() {
    let fake = FakeRoblox::start(World::new().with_key(KEY, ALL_SCOPES)).await;
    let project = Project::new(
        r#"
auth:
  apiKeyEnv: LIFECYCLE_API_KEY

environments:
  - label: production

target:
  experience:
    places:
      start:
        file: build/missing.rbxl
    products:
      gems100:
        name: 100 Gems
        price: 99
"#,
    );
    let cli = Cli::new(&fake, &project, "production");

    // No state exists yet, so experience_singleton is missing.
    cli.run(&["deploy", "--only", "products"])
        .assert_code(1)
        .assert_stderr("experience_singleton")
        .assert_no_mutations();
}
