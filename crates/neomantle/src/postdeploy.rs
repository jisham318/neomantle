//! What happens after a deploy: restarting servers and tagging the commit.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};

use neomantle_api::universes::RestartServersRequest;
use neomantle_config::{RestartServersConfig, RestartWhen, VersionType};
use neomantle_core::{kinds, ResourceSpec, ResourceState};
use neomantle_engine::{ActionKind, ApplyReport, Plan, ResourceResult};
use serde_json::Value;

use crate::term;

/// `--restart` / `--no-restart`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartOverride {
    /// Neither flag: `restartServers.when` decides.
    FromConfig,
    /// `--restart`.
    Always,
    /// `--no-restart`.
    Never,
}

impl RestartOverride {
    pub fn from_flags(restart: bool, no_restart: bool) -> Self {
        match (restart, no_restart) {
            (_, true) => RestartOverride::Never,
            (true, false) => RestartOverride::Always,
            (false, false) => RestartOverride::FromConfig,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartDecision {
    /// Restart; the text says why.
    Restart(&'static str),
    /// Do not restart. The text, when there is one, says why a restart that would otherwise
    /// have happened is not happening.
    Skip(Option<&'static str>),
}

/// True for a `placeFile` whose inputs publish: `versionType: saved` uploads a version that no
/// server will run until someone publishes it, so there is nothing to restart into.
fn publishes(kind: &str, inputs: &Value) -> bool {
    kind == kinds::PLACE_FILE
        && inputs
            .get("versionType")
            .and_then(|value| serde_json::from_value::<VersionType>(value.clone()).ok())
            == Some(VersionType::Published)
}

fn inputs_of<'a>(desired: &'a [ResourceSpec], id: &str) -> Option<&'a Value> {
    desired
        .iter()
        .find(|spec| spec.id == id)
        .map(|spec| &spec.inputs)
}

/// Whether the plan uploads a place file as published: a `placeFile` that is created, updated
/// or replaced. A place file that is only forgotten (removed from the config) publishes nothing.
pub fn plan_publishes_place(plan: &Plan, desired: &[ResourceSpec]) -> bool {
    plan.actions.iter().any(|action| {
        matches!(
            action.action,
            ActionKind::Create | ActionKind::Update | ActionKind::Replace
        ) && inputs_of(desired, &action.id).is_some_and(|inputs| publishes(&action.kind, inputs))
    })
}

/// Whether the run really uploaded a place file as published; the same rule as
/// [`plan_publishes_place`], on what happened instead of what was planned.
pub fn published_place(report: &ApplyReport, desired: &[ResourceSpec]) -> bool {
    report.results.iter().any(|resource| {
        matches!(
            resource.result,
            ResourceResult::Created | ResourceResult::Updated | ResourceResult::Replaced
        ) && inputs_of(desired, &resource.id)
            .is_some_and(|inputs| publishes(&resource.kind, inputs))
    })
}

/// Decides whether to restart servers after a deploy.
///
/// `place_published` says whether the apply uploaded a place file as published (see
/// [`published_place`]). A deploy that did not fully succeed never restarts: servers would come
/// back up on a half-applied change.
pub fn decide_restart(
    config: Option<&RestartServersConfig>,
    flag: RestartOverride,
    succeeded: bool,
    place_published: bool,
) -> RestartDecision {
    let when = config.map_or(RestartWhen::Never, RestartServersConfig::effective_when);
    let from_config = match when {
        RestartWhen::Never => None,
        RestartWhen::Always => Some("restartServers.when is `always`"),
        RestartWhen::PlaceFileChanged => place_published.then_some("a place file was published"),
    };
    let wanted = match flag {
        RestartOverride::Never => {
            return RestartDecision::Skip(from_config.map(|_| "--no-restart was given"))
        }
        RestartOverride::Always => Some("--restart was given"),
        RestartOverride::FromConfig => from_config,
    };
    match wanted {
        None => RestartDecision::Skip(None),
        Some(_) if !succeeded => RestartDecision::Skip(Some("the deploy did not fully succeed")),
        Some(why) => RestartDecision::Restart(why),
    }
}

/// What to add when a failed deploy skips the restart it owed for a place file it published.
///
/// With `restartServers.when: placeFileChanged` the restart depends on what a run publishes.
/// The run that published failed elsewhere, so it does not restart; the rerun that fixes the
/// rest publishes nothing, so it does not restart either, and servers would stay on the old
/// version without anyone being told. `None` whenever the next deploy restarts on its own
/// (`when: always`) or the restart was asked for on the command line.
pub fn missed_restart_hint(
    config: Option<&RestartServersConfig>,
    flag: RestartOverride,
    succeeded: bool,
    place_published: bool,
) -> Option<&'static str> {
    let when = config.map_or(RestartWhen::Never, RestartServersConfig::effective_when);
    (flag == RestartOverride::FromConfig
        && when == RestartWhen::PlaceFileChanged
        && place_published
        && !succeeded)
        .then_some(
            "A place file was published, and a later deploy that publishes none does not \
             restart servers for it: once the deploy succeeds, run `neomantle restart` (or \
             deploy with --restart).",
        )
}

/// The restart request for the config's `restartServers` block. `bleed_off_minutes` (from the
/// command line) wins over the config's `bleedOffMinutes`.
pub fn restart_request(
    config: Option<&RestartServersConfig>,
    bleed_off_minutes: Option<u32>,
) -> RestartServersRequest {
    let bleed_off = bleed_off_minutes.or(config.and_then(|c| c.bleed_off_minutes));
    RestartServersRequest {
        close_all_versions: config.and_then(|c| c.close_all_versions),
        bleed_off_servers: bleed_off.map(|_| true),
        bleed_off_duration_minutes: bleed_off,
        ..RestartServersRequest::default()
    }
}

/// One line describing a restart request.
pub fn describe_restart(request: &RestartServersRequest) -> String {
    let which = if request.close_all_versions == Some(true) {
        "all servers"
    } else {
        "servers on older versions"
    };
    match request.bleed_off_duration_minutes {
        Some(minutes) => format!("{which}, draining for {minutes} min"),
        None => format!("{which}, immediately"),
    }
}

/// Place label -> published version, from the `placeFile_<label>` entries.
pub fn place_file_versions(resources: &[ResourceState]) -> BTreeMap<String, u64> {
    resources
        .iter()
        .filter(|resource| resource.kind == kinds::PLACE_FILE)
        .filter_map(|resource| {
            let label = resource
                .id
                .strip_prefix(kinds::PLACE_FILE)?
                .strip_prefix('_')?;
            let version = resource.outputs.get("version")?.as_u64()?;
            Some((label.to_owned(), version))
        })
        .collect()
}

/// `<label>-v<version>`, e.g. `start-v23`. Characters git does not allow in a tag name (and
/// path separators) become `-`; a label that would start the name with `-` or `.` is prefixed.
pub fn tag_name(label: &str, version: u64) -> String {
    let mut clean: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    while clean.contains("..") {
        clean = clean.replace("..", ".");
    }
    if clean.is_empty() || clean.starts_with(['-', '.']) {
        clean.insert_str(0, "place");
    }
    format!("{clean}-v{version}")
}

/// The tags for the places whose published version changed between two states, by label.
pub fn tags_to_create(before: &[ResourceState], after: &[ResourceState]) -> Vec<String> {
    let before = place_file_versions(before);
    place_file_versions(after)
        .into_iter()
        .filter(|(label, version)| before.get(label) != Some(version))
        .map(|(label, version)| tag_name(&label, version))
        .collect()
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        // A push that needs credentials must fail, not wait for someone to type them.
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|error| format!("could not run git ({error})"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(if stderr.is_empty() {
            format!("git exited with {}", output.status)
        } else {
            stderr
        })
    }
}

/// The remote to push tags to: the current branch's upstream remote, else `origin`, else the
/// only remote there is.
pub fn choose_remote(remotes: &[String], upstream: Option<&str>) -> Option<String> {
    if let Some(upstream) = upstream.filter(|u| remotes.iter().any(|r| r == u)) {
        return Some(upstream.to_owned());
    }
    if remotes.iter().any(|r| r == "origin") {
        return Some("origin".to_owned());
    }
    match remotes {
        [only] => Some(only.clone()),
        _ => None,
    }
}

fn push_remote(dir: &Path) -> Option<String> {
    let remotes: Vec<String> = git(dir, &["remote"])
        .ok()?
        .lines()
        .map(|line| line.trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect();
    let upstream = git(dir, &["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .and_then(|branch| {
            git(
                dir,
                &["config", "--get", &format!("branch.{branch}.remote")],
            )
            .ok()
        });
    choose_remote(&remotes, upstream.as_deref())
}

/// Tags the checked-out commit with each name and pushes the tags that were created. Nothing
/// here fails the deploy: git problems are reported as warnings. Returns the tags created.
pub fn tag_commit(project_dir: &Path, tags: &[String]) -> Vec<String> {
    let mut created = Vec::new();
    for tag in tags {
        match git(project_dir, &["tag", "--", tag]) {
            Ok(_) => {
                term::note(&format!("Tagged the commit {tag}"));
                created.push(tag.clone());
            }
            Err(error) => term::warn(&format!("could not create the git tag {tag}: {error}")),
        }
    }
    if created.is_empty() {
        return created;
    }
    let Some(remote) = push_remote(project_dir) else {
        term::warn("the new git tags were not pushed: could not tell which remote to push to");
        return created;
    };
    let refs: Vec<String> = created
        .iter()
        .map(|tag| format!("refs/tags/{tag}"))
        .collect();
    let mut args = vec!["push", remote.as_str()];
    args.extend(refs.iter().map(String::as_str));
    match git(project_dir, &args) {
        Ok(_) => term::note(&format!(
            "Pushed {} to {remote}",
            crate::context::count(created.len(), "tag")
        )),
        Err(error) => term::warn(&format!(
            "could not push the new git tags to {remote}: {error}"
        )),
    }
    created
}

#[cfg(test)]
mod tests {
    use neomantle_core::{AuthRequirement, DeleteOutcome};
    use neomantle_engine::{Operation, PlannedAction, ResourceReport};
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;
    use crate::context::test_support::state;

    fn config(
        when: Option<RestartWhen>,
        bleed_off_minutes: Option<u32>,
        close_all_versions: Option<bool>,
    ) -> RestartServersConfig {
        RestartServersConfig {
            when,
            bleed_off_minutes,
            close_all_versions,
        }
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn restart_follows_the_config() {
        use RestartDecision::*;
        use RestartOverride::FromConfig;

        // Not configured, or `never` (also the default of a block without `when`).
        assert_eq!(decide_restart(None, FromConfig, true, true), Skip(None));
        let never = config(Some(RestartWhen::Never), None, None);
        assert_eq!(
            decide_restart(Some(&never), FromConfig, true, true),
            Skip(None)
        );
        let unset = config(None, Some(5), None);
        assert_eq!(
            decide_restart(Some(&unset), FromConfig, true, true),
            Skip(None)
        );

        let always = config(Some(RestartWhen::Always), None, None);
        assert_eq!(
            decide_restart(Some(&always), FromConfig, true, false),
            Restart("restartServers.when is `always`")
        );

        let changed = config(Some(RestartWhen::PlaceFileChanged), None, None);
        assert_eq!(
            decide_restart(Some(&changed), FromConfig, true, true),
            Restart("a place file was published")
        );
        assert_eq!(
            decide_restart(Some(&changed), FromConfig, true, false),
            Skip(None)
        );
    }

    fn spec(id: &str, kind: &str, inputs: Value) -> ResourceSpec {
        serde_json::from_value(json!({"id": id, "kind": kind, "inputs": inputs})).unwrap()
    }

    fn place_file_spec(label: &str, version_type: &str) -> ResourceSpec {
        spec(
            &format!("placeFile_{label}"),
            "placeFile",
            json!({"filePath": "game.rbxl", "fileHash": "00ff", "versionType": version_type}),
        )
    }

    fn report(results: &[(&ResourceSpec, Operation, ResourceResult)]) -> ApplyReport {
        ApplyReport {
            results: results
                .iter()
                .map(|(spec, operation, result)| ResourceReport {
                    id: spec.id.clone(),
                    kind: spec.kind.clone(),
                    operation: *operation,
                    result: result.clone(),
                })
                .collect(),
            ..ApplyReport::default()
        }
    }

    #[test]
    fn only_a_place_file_uploaded_as_published_counts_as_published() {
        let start = place_file_spec("start", "published");
        let lobby = place_file_spec("lobby", "saved");
        let pass = spec("gamePass_vip", "gamePass", json!({"name": "VIP"}));
        // Not a place file, whatever its id and inputs look like.
        let lookalike = spec(
            "placeFile_ish",
            "placeSettings",
            json!({"versionType": "published"}),
        );
        let desired = vec![
            start.clone(),
            lobby.clone(),
            pass.clone(),
            lookalike.clone(),
        ];

        for result in [
            ResourceResult::Created,
            ResourceResult::Updated,
            ResourceResult::Replaced,
        ] {
            let run = report(&[(&start, Operation::Update, result.clone())]);
            assert!(published_place(&run, &desired), "{result:?}");
            // The same upload with `versionType: saved` goes live nowhere.
            let run = report(&[(&lobby, Operation::Update, result.clone())]);
            assert!(!published_place(&run, &desired), "saved, {result:?}");
        }

        // A place file that is in the run but was not uploaded.
        for result in [
            ResourceResult::Unchanged,
            ResourceResult::Failed("HTTP 500".to_owned()),
            ResourceResult::Skipped("dependency failed".to_owned()),
        ] {
            let run = report(&[(&start, Operation::Update, result.clone())]);
            assert!(!published_place(&run, &desired), "{result:?}");
        }

        // A place file removed from the config is only forgotten: nothing was published. Its
        // id is not in the desired graph any more.
        let removed = place_file_spec("arena", "published");
        let forgotten = ResourceResult::Deleted(DeleteOutcome::Forgotten(
            "a place version cannot be deleted".to_owned(),
        ));
        let run = report(&[
            (&removed, Operation::Delete, forgotten),
            (&pass, Operation::Update, ResourceResult::Updated),
            (&lookalike, Operation::Update, ResourceResult::Updated),
            (&start, Operation::Noop, ResourceResult::Unchanged),
        ]);
        assert!(!published_place(&run, &desired));
        assert!(!published_place(&report(&[]), &desired));
    }

    #[test]
    fn the_plan_is_judged_by_the_same_rule() {
        let start = place_file_spec("start", "published");
        let lobby = place_file_spec("lobby", "saved");
        let desired = vec![start, lobby];
        let action = |id: &str, action: ActionKind| PlannedAction {
            id: id.to_owned(),
            kind: "placeFile".to_owned(),
            action,
            changes: Vec::new(),
            because_of: Vec::new(),
            auth: AuthRequirement::None,
            delete_auth: None,
        };
        let plan = |actions: Vec<PlannedAction>| Plan { actions };

        for change in [ActionKind::Create, ActionKind::Update, ActionKind::Replace] {
            assert!(
                plan_publishes_place(&plan(vec![action("placeFile_start", change)]), &desired),
                "{change:?}"
            );
            assert!(
                !plan_publishes_place(&plan(vec![action("placeFile_lobby", change)]), &desired),
                "saved, {change:?}"
            );
        }
        assert!(!plan_publishes_place(
            &plan(vec![
                action("placeFile_start", ActionKind::Noop),
                // No longer in the config: forgotten.
                action("placeFile_arena", ActionKind::Delete),
            ]),
            &desired
        ));
    }

    #[test]
    fn a_failed_deploy_never_restarts() {
        use RestartDecision::Skip;
        let why = Some("the deploy did not fully succeed");
        let always = config(Some(RestartWhen::Always), None, None);
        let changed = config(Some(RestartWhen::PlaceFileChanged), None, None);
        assert_eq!(
            decide_restart(Some(&always), RestartOverride::FromConfig, false, true),
            Skip(why)
        );
        assert_eq!(
            decide_restart(Some(&changed), RestartOverride::FromConfig, false, true),
            Skip(why)
        );
        assert_eq!(
            decide_restart(None, RestartOverride::Always, false, false),
            Skip(why)
        );
        // Nothing would have restarted anyway: nothing to explain.
        assert_eq!(
            decide_restart(Some(&changed), RestartOverride::FromConfig, false, false),
            Skip(None)
        );
    }

    #[test]
    fn a_failed_deploy_that_published_says_the_restart_is_still_owed() {
        use RestartOverride::*;
        let always = config(Some(RestartWhen::Always), None, None);
        let changed = config(Some(RestartWhen::PlaceFileChanged), None, None);
        let hint = missed_restart_hint(Some(&changed), FromConfig, false, true).expect("a hint");
        assert!(hint.contains("neomantle restart"), "{hint}");
        assert!(hint.contains("--restart"), "{hint}");
        // Nothing was published, or the deploy succeeded (and restarted): nothing is owed.
        assert_eq!(
            missed_restart_hint(Some(&changed), FromConfig, false, false),
            None
        );
        assert_eq!(
            missed_restart_hint(Some(&changed), FromConfig, true, true),
            None
        );
        // `always` restarts on the next successful deploy whatever it publishes.
        assert_eq!(
            missed_restart_hint(Some(&always), FromConfig, false, true),
            None
        );
        // The flags are the user's own decision, made again on the next run.
        assert_eq!(
            missed_restart_hint(Some(&changed), Always, false, true),
            None
        );
        assert_eq!(
            missed_restart_hint(Some(&changed), Never, false, true),
            None
        );
        assert_eq!(missed_restart_hint(None, FromConfig, false, true), None);
    }

    #[test]
    fn flags_override_the_config() {
        use RestartDecision::*;
        let always = config(Some(RestartWhen::Always), None, None);
        let never = config(Some(RestartWhen::Never), None, None);
        assert_eq!(
            decide_restart(Some(&never), RestartOverride::Always, true, false),
            Restart("--restart was given")
        );
        assert_eq!(
            decide_restart(None, RestartOverride::Always, true, false),
            Restart("--restart was given")
        );
        assert_eq!(
            decide_restart(Some(&always), RestartOverride::Never, true, false),
            Skip(Some("--no-restart was given"))
        );
        assert_eq!(
            decide_restart(Some(&never), RestartOverride::Never, true, false),
            Skip(None)
        );
        assert_eq!(
            RestartOverride::from_flags(false, false),
            RestartOverride::FromConfig
        );
        assert_eq!(
            RestartOverride::from_flags(true, false),
            RestartOverride::Always
        );
        assert_eq!(
            RestartOverride::from_flags(false, true),
            RestartOverride::Never
        );
    }

    #[test]
    fn restart_request_maps_the_config_fields() {
        assert_eq!(
            restart_request(None, None),
            RestartServersRequest::default()
        );
        assert_eq!(
            serde_json::to_value(restart_request(None, None)).unwrap(),
            json!({})
        );

        let soft = config(Some(RestartWhen::Always), Some(5), Some(false));
        assert_eq!(
            serde_json::to_value(restart_request(Some(&soft), None)).unwrap(),
            json!({
                "closeAllVersions": false,
                "bleedOffServers": true,
                "bleedOffDurationMinutes": 5,
            })
        );
        // The command line wins over the config.
        assert_eq!(
            restart_request(Some(&soft), Some(30)).bleed_off_duration_minutes,
            Some(30)
        );

        let hard = config(None, None, Some(true));
        let request = restart_request(Some(&hard), None);
        assert_eq!(request.close_all_versions, Some(true));
        assert_eq!(request.bleed_off_servers, None);
        assert_eq!(describe_restart(&request), "all servers, immediately");
        assert_eq!(
            describe_restart(&restart_request(Some(&soft), None)),
            "servers on older versions, draining for 5 min"
        );
    }

    #[test]
    fn tag_names() {
        assert_eq!(tag_name("start", 23), "start-v23");
        assert_eq!(tag_name("lobby_2", 1), "lobby_2-v1");
        assert_eq!(tag_name("my place", 4), "my-place-v4");
        assert_eq!(tag_name("a/b:c~d^e?f*g[h\\i", 2), "a-b-c-d-e-f-g-h-i-v2");
        assert_eq!(tag_name("-rf", 1), "place-rf-v1");
        assert_eq!(tag_name(".hidden", 1), "place.hidden-v1");
        assert_eq!(tag_name("a..b", 1), "a.b-v1");
        assert_eq!(tag_name("", 9), "place-v9");
        assert_eq!(tag_name("世界", 9), "place---v9");
    }

    fn place_file(label: &str, version: serde_json::Value) -> ResourceState {
        state(
            &format!("placeFile_{label}"),
            "placeFile",
            json!({}),
            json!({ "version": version }),
        )
    }

    #[test]
    fn only_places_whose_version_changed_are_tagged() {
        let before = vec![
            place_file("start", json!(6)),
            place_file("lobby", json!(3)),
            state("place_start", "place", json!({}), json!({"placeId": 1})),
        ];
        let after = vec![
            place_file("start", json!(7)),
            place_file("lobby", json!(3)),
            place_file("arena", json!(1)),
            // No usable version: nothing to name a tag after.
            place_file("broken", json!("seven")),
            state(
                "place_start",
                "place",
                json!({}),
                json!({"placeId": 1, "version": 99}),
            ),
            state("placeFileish_x", "other", json!({}), json!({"version": 5})),
        ];
        assert_eq!(
            tags_to_create(&before, &after),
            vec!["arena-v1", "start-v7"]
        );
        assert_eq!(tags_to_create(&after, &after), Vec::<String>::new());
        assert_eq!(tags_to_create(&[], &before), vec!["lobby-v3", "start-v6"]);
    }

    #[test]
    fn remote_choice() {
        let remotes = |names: &[&str]| ids(names);
        assert_eq!(
            choose_remote(&remotes(&["origin", "fork"]), Some("fork")),
            Some("fork".to_owned())
        );
        assert_eq!(
            choose_remote(&remotes(&["origin", "fork"]), Some("gone")),
            Some("origin".to_owned())
        );
        assert_eq!(
            choose_remote(&remotes(&["origin", "fork"]), None),
            Some("origin".to_owned())
        );
        assert_eq!(
            choose_remote(&remotes(&["upstream"]), None),
            Some("upstream".to_owned())
        );
        assert_eq!(choose_remote(&remotes(&["a", "b"]), None), None);
        assert_eq!(choose_remote(&[], Some("origin")), None);
    }

    /// Runs real git in temporary repositories. Skipped when git is not installed.
    #[test]
    fn tags_are_created_and_only_new_ones_pushed() {
        if git(Path::new("."), &["--version"]).is_err() {
            eprintln!("git is not available; skipping");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let remote = dir.path().join("remote.git");
        let work = dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let run = |dir: &Path, args: &[&str]| git(dir, args).unwrap();
        run(dir.path(), &["init", "--quiet", "--bare", "remote.git"]);
        run(&work, &["init", "--quiet"]);
        run(
            &work,
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                "initial",
            ],
        );
        run(
            &work,
            &["remote", "add", "origin", &remote.to_string_lossy()],
        );
        // An older tag that exists locally but was never pushed must stay local.
        run(&work, &["tag", "unrelated-local-tag"]);
        run(&work, &["tag", "start-v1"]);

        let created = tag_commit(
            &work,
            &[
                "start-v1".to_owned(),
                "start-v2".to_owned(),
                "lobby-v5".to_owned(),
            ],
        );
        assert_eq!(created, vec!["start-v2", "lobby-v5"]);

        let mut pushed: Vec<String> = run(&remote, &["tag", "--list"])
            .lines()
            .map(str::to_owned)
            .collect();
        pushed.sort();
        assert_eq!(pushed, vec!["lobby-v5", "start-v2"]);
    }
}
