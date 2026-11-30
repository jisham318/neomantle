//! `neomantle doctor`: which credentials there are, what they can do, and what the config needs
//! from them. Changes nothing, on Roblox or in the state.

use neomantle_api::{ApiKeyInfo, ApiKeyStatus, RobloxClient};
use neomantle_config::{
    git_current_branch, load_config, process_env, resolve_project, Resolution, ResolvedProject,
    RestartWhen,
};
use neomantle_core::{AuthRequirement, Provider, ResourceSpec};
use neomantle_engine::{ActionKind, Plan};
use neomantle_roblox::{AuthCheck, AuthVia, RobloxProvider};

use super::deploy::restart_requirement;
use super::Outcome;
use crate::auth::AuthChecker;
use crate::cli::DoctorArgs;
use crate::context::{self, count};
use crate::credentials::{self, CredentialSources};
use crate::term::{self, Style};

/// One line of the requirements table: the resources of a kind that need the same thing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    /// The resource kind (with labels when the kind has several lines), or a post-deploy
    /// action.
    pub what: String,
    pub requirement: AuthRequirement,
    pub check: AuthCheck,
    /// How many of the resources the next deploy would create, change or (for a delete line)
    /// delete.
    pub pending: usize,
}

impl Requirement {
    fn is_missing(&self) -> bool {
        matches!(self.check, AuthCheck::Missing { .. })
    }

    /// Missing and needed by the next deploy.
    pub fn blocks(&self) -> bool {
        self.is_missing() && self.pending > 0
    }

    /// Missing, but every resource it is for is deployed and unchanged: the next deploy does
    /// not need it. (The requirement is the one for creating or changing the resource; for
    /// example an experience needs a cookie to be created and nothing once it exists.)
    pub fn is_latent(&self) -> bool {
        self.is_missing() && self.pending == 0
    }
}

/// The desired resources of one kind that share a requirement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequirementGroup {
    pub kind: String,
    pub requirement: AuthRequirement,
    pub ids: Vec<String>,
    /// How many of `ids` the plan creates or changes.
    pub pending: usize,
}

/// How many resource labels a table line lists before `+N more`.
const MAX_LABELS: usize = 3;

impl RequirementGroup {
    /// The first column of the table. A kind that is on one line is just named (with a count);
    /// a kind split over several lines, because its resources need different things, lists
    /// which resources each line is about.
    pub fn label(&self, kind_is_split: bool) -> String {
        if !kind_is_split {
            return match self.ids.len() {
                0 | 1 => self.kind.clone(),
                n => format!("{} ({n})", self.kind),
            };
        }
        let prefix = format!("{}_", self.kind);
        let labels: Vec<&str> = self
            .ids
            .iter()
            .map(|id| id.strip_prefix(&prefix).unwrap_or(id))
            .collect();
        if labels.len() <= MAX_LABELS {
            format!("{}: {}", self.kind, labels.join(", "))
        } else {
            format!(
                "{}: {} +{} more",
                self.kind,
                labels[..MAX_LABELS].join(", "),
                labels.len() - MAX_LABELS
            )
        }
    }
}

/// Adds a resource to the group of its kind and requirement, opening the group if need be.
fn add_to_group(
    groups: &mut Vec<RequirementGroup>,
    kind: &str,
    requirement: &AuthRequirement,
    id: &str,
    pending: bool,
) {
    let index = match groups
        .iter()
        .position(|group| group.kind == kind && group.requirement == *requirement)
    {
        Some(index) => index,
        None => {
            groups.push(RequirementGroup {
                kind: kind.to_owned(),
                requirement: requirement.clone(),
                ids: Vec::new(),
                pending: 0,
            });
            groups.len() - 1
        }
    };
    groups[index].ids.push(id.to_owned());
    groups[index].pending += usize::from(pending);
}

/// Groups the desired resources by kind and requirement, in config order.
pub fn group_requirements(
    desired: &[ResourceSpec],
    plan: &Plan,
    provider: &dyn Provider,
) -> Vec<RequirementGroup> {
    let mut groups: Vec<RequirementGroup> = Vec::new();
    for spec in desired {
        let requirement = provider.auth_requirement(spec);
        // A resource the plan does not know cannot be called unchanged.
        let pending = plan
            .get(&spec.id)
            .is_none_or(|action| action.action != ActionKind::Noop);
        add_to_group(&mut groups, &spec.kind, &requirement, &spec.id, pending);
    }
    groups
}

/// Groups what the next deploy deletes by kind and requirement, in plan order: the planned
/// deletes, and the old resources of planned replaces. A deploy is refused when one of these
/// lacks its credential, exactly as for a create. Deletes that need nothing (most kinds are
/// only forgotten) are left out; all of these are pending.
pub fn group_delete_requirements(plan: &Plan) -> Vec<RequirementGroup> {
    let mut groups: Vec<RequirementGroup> = Vec::new();
    for action in plan.changes() {
        let requirement = match action.action {
            ActionKind::Delete => Some(&action.auth),
            ActionKind::Replace => action.delete_auth.as_ref(),
            _ => None,
        };
        if let Some(requirement) = requirement.filter(|r| **r != AuthRequirement::None) {
            add_to_group(&mut groups, &action.kind, requirement, &action.id, true);
        }
    }
    groups
}

fn needs_text(requirement: &AuthRequirement) -> String {
    match requirement {
        AuthRequirement::None => "nothing".to_owned(),
        AuthRequirement::ApiKey {
            scopes,
            cookie_fallback,
        } => {
            let scopes = if scopes.is_empty() {
                "an API key".to_owned()
            } else {
                scopes.join(", ")
            };
            if *cookie_fallback {
                format!("{scopes} (or cookie)")
            } else {
                scopes
            }
        }
        AuthRequirement::Cookie { .. } => "cookie".to_owned(),
    }
}

fn status_text(row: &Requirement) -> &'static str {
    match &row.check {
        AuthCheck::Ok(AuthVia::None) => "OK",
        AuthCheck::Ok(AuthVia::ApiKey) => "OK via API key",
        AuthCheck::Ok(AuthVia::Cookie) => "OK via cookie",
        AuthCheck::Missing { .. } if row.pending > 0 => "MISSING",
        AuthCheck::Missing { .. } => "missing, not needed now",
    }
}

/// The requirements table. The column that can get long is last. Ends with a newline; empty
/// for no rows.
pub fn render_requirements(rows: &[Requirement], style: Style) -> String {
    if rows.is_empty() {
        return String::new();
    }
    const WHAT: &str = "RESOURCE KIND";
    const STATUS: &str = "STATUS";
    let what_width = rows
        .iter()
        .map(|row| row.what.chars().count())
        .chain([WHAT.len()])
        .max()
        .unwrap_or(0);
    let status_width = rows
        .iter()
        .map(|row| status_text(row).len())
        .chain([STATUS.len()])
        .max()
        .unwrap_or(0);

    let mut out = style.dim(&format!(
        "  {WHAT:what_width$}  {STATUS:status_width$}  NEEDS"
    ));
    out.push('\n');
    for row in rows {
        // Padded before it is painted: escape codes must not count towards the width.
        let status = format!("{:status_width$}", status_text(row));
        let status = match &row.check {
            AuthCheck::Ok(_) => style.green(&status),
            AuthCheck::Missing { .. } if row.pending > 0 => style.red(&status),
            AuthCheck::Missing { .. } => style.yellow(&status),
        };
        out.push_str(&format!(
            "  {:what_width$}  {status}  {}\n",
            row.what,
            needs_text(&row.requirement)
        ));
        match (&row.check, &row.requirement) {
            // The message of a missing credential says why and what to do about it.
            (AuthCheck::Missing { message, .. }, _) => {
                let lead = if row.pending > 0 {
                    "to fix"
                } else {
                    "needed when one of these is created or changed"
                };
                out.push_str(&format!("      {lead}: {message}\n"));
            }
            (AuthCheck::Ok(_), AuthRequirement::Cookie { reason }) if !reason.is_empty() => {
                out.push_str(&style.dim(&format!("      cookie only: {reason}")));
                out.push('\n');
            }
            _ => {}
        }
    }
    out
}

/// `experiences 1, 2`, `all experiences`, `groups 5`; empty when the entry is unrestricted.
fn restriction_text(scope: &neomantle_api::ApiKeyScope) -> String {
    let part = |ids: &Option<Vec<String>>, noun: &str| {
        ids.as_ref().map(|ids| {
            if ids.iter().any(|id| id.trim() == "*") {
                format!("all {noun}s")
            } else if ids.is_empty() {
                format!("no {noun}s")
            } else {
                format!("{noun}s {}", ids.join(", "))
            }
        })
    };
    [
        part(&scope.universe_ids, "experience"),
        part(&scope.group_ids, "group"),
        part(&scope.user_ids, "user"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("; ")
}

/// The introspected key: name, user, status, and its scopes grouped by scope name with the
/// ids each is restricted to. Ends with a newline.
pub fn render_key_info(info: &ApiKeyInfo, style: Style) -> String {
    let mut out = format!("  name: {}\n", info.name);
    match info.authorized_user_id {
        Some(id) => out.push_str(&format!("  acts as user: {id}\n")),
        None => out.push_str("  acts as user: unknown\n"),
    }
    let status = match (info.enabled, info.expired) {
        (true, false) => style.green("enabled"),
        (false, false) => style.red("DISABLED"),
        (true, true) => style.red("EXPIRED"),
        (false, true) => style.red("DISABLED and EXPIRED"),
    };
    out.push_str(&format!("  status: {status}\n"));

    // One line per (scope name, restriction), operations merged, sorted by scope name.
    let mut lines: Vec<(String, String, Vec<String>)> = Vec::new();
    for scope in &info.scopes {
        let restriction = restriction_text(scope);
        let index = match lines
            .iter()
            .position(|(name, known, _)| *name == scope.name && *known == restriction)
        {
            Some(index) => index,
            None => {
                lines.push((scope.name.clone(), restriction, Vec::new()));
                lines.len() - 1
            }
        };
        for operation in &scope.operations {
            if !lines[index].2.contains(operation) {
                lines[index].2.push(operation.clone());
            }
        }
    }
    lines.sort_by(|a, b| a.0.cmp(&b.0));
    if lines.is_empty() {
        out.push_str("  scopes: none\n");
        return out;
    }
    out.push_str("  scopes:\n");
    for (name, restriction, operations) in &lines {
        let scopes: Vec<String> = operations.iter().map(|op| format!("{name}:{op}")).collect();
        out.push_str(&format!("    {}", scopes.join(", ")));
        if !restriction.is_empty() {
            out.push_str(&style.dim(&format!("  [{restriction}]")));
        }
        out.push('\n');
    }
    out
}

/// Prints the API key section. Returns the problems found.
async fn report_api_key(client: &RobloxClient, sources: &CredentialSources) -> Vec<String> {
    let style = Style::current();
    let Some(found) = &sources.api_key else {
        term::note(&format!(
            "API key: not set (looked in {})",
            sources.api_key_vars_text()
        ));
        return Vec::new();
    };
    term::note(&format!("API key: set in ${}", found.var));
    match client.api_key_status().await {
        ApiKeyStatus::Known(info) => {
            term::eprint(&render_key_info(&info, style));
            if info.is_usable() {
                Vec::new()
            } else {
                vec![format!(
                    "the API key in ${} is disabled or expired",
                    found.var
                )]
            }
        }
        ApiKeyStatus::Unknown { reason } => {
            term::eprint(&style.red(&format!("  could not be checked: {reason}")));
            vec![format!(
                "the API key in ${} could not be verified",
                found.var
            )]
        }
        // Cannot happen when a key was found; nothing more to say if it does.
        ApiKeyStatus::NotConfigured => Vec::new(),
    }
}

/// Prints the cookie section. Returns the problems found.
///
/// `studio_skipped` is true when no cookie is set and the Roblox Studio login was left alone
/// because `--check-cookie` was not given; the client then has no cookie at all.
async fn report_cookie(
    client: &RobloxClient,
    sources: &CredentialSources,
    studio_skipped: bool,
) -> Vec<String> {
    let style = Style::current();
    let origin = match &sources.cookie {
        Some(found) => {
            term::note(&format!("Cookie: set in ${}", found.var));
            format!("the cookie in ${}", found.var)
        }
        None if studio_skipped => {
            term::note(&format!(
                "Cookie: not set in ${}. doctor does not look for a Roblox Studio login unless \
                 --check-cookie is given (a deploy looks for one when an operation needs a \
                 cookie).",
                sources.cookie_var
            ));
            return Vec::new();
        }
        None if !sources.studio_lookup => {
            term::note(&format!(
                "Cookie: not set (looked in ${})",
                sources.cookie_var
            ));
            return Vec::new();
        }
        None => {
            // Resolves the lazy source: this is the Studio lookup.
            if !client.has_cookie() {
                term::note(&format!(
                    "Cookie: not set in ${}, and no Roblox Studio login was found",
                    sources.cookie_var
                ));
                return Vec::new();
            }
            term::note(&format!(
                "Cookie: not set in ${}; using the Roblox Studio login",
                sources.cookie_var
            ));
            "the Roblox Studio login".to_owned()
        }
    };
    match client.authenticated_user().await {
        Ok(user) => {
            term::note(&format!("  logged in as: {} (user {})", user.name, user.id));
            Vec::new()
        }
        Err(error) => {
            term::eprint(&style.red(&format!("  could not log in: {error}")));
            vec![format!("{origin} does not work")]
        }
    }
}

/// Builds and checks the requirement rows of an environment. Returns the rows and the
/// problems found on the way (an unreadable state).
async fn requirements(
    project: &ResolvedProject,
    client: &RobloxClient,
    provider: &RobloxProvider,
) -> anyhow::Result<(Vec<Requirement>, Vec<String>)> {
    let mut problems = Vec::new();
    let desired = context::desired(project)?;
    let resources = match context::read_state(project).await {
        Ok((resources, location)) => {
            term::note(&format!(
                "State: {location} ({} for this environment)",
                count(resources.len(), "resource")
            ));
            resources
        }
        Err(error) => {
            term::eprint(&Style::current().red(&format!("State: cannot be read: {error:#}")));
            problems.push("the state cannot be read".to_owned());
            Vec::new()
        }
    };
    let plan = neomantle_engine::plan(&desired, &resources, provider)?;
    let universe_id = context::universe_id(&resources);
    let owner_group_id = project.owner.group_id();

    let mut checker = AuthChecker::new();
    let mut rows = Vec::new();
    let groups = group_requirements(&desired, &plan, provider);
    for group in &groups {
        let check = checker
            .check(client, &group.requirement, universe_id, owner_group_id)
            .await;
        let kind_is_split = groups.iter().filter(|g| g.kind == group.kind).count() > 1;
        rows.push(Requirement {
            what: group.label(kind_is_split),
            requirement: group.requirement.clone(),
            check,
            pending: group.pending,
        });
    }
    for group in group_delete_requirements(&plan) {
        let check = checker
            .check(client, &group.requirement, universe_id, owner_group_id)
            .await;
        rows.push(Requirement {
            // Always by name: these are particular resources, not what a kind needs.
            what: format!("{} (delete)", group.label(true)),
            requirement: group.requirement,
            check,
            pending: group.pending,
        });
    }
    let restarts = project
        .restart_servers
        .is_some_and(|config| config.effective_when() != RestartWhen::Never);
    if restarts {
        let requirement = restart_requirement();
        let check = checker
            .check(client, &requirement, universe_id, owner_group_id)
            .await;
        rows.push(Requirement {
            what: "restartServers (after a deploy)".to_owned(),
            requirement,
            check,
            pending: 1,
        });
    }
    Ok((rows, problems))
}

pub async fn run(args: &DoctorArgs) -> anyhow::Result<Outcome> {
    let style = Style::current();
    let loaded = load_config(&args.project.project)?;
    term::note(&format!(
        "Config: {}{}",
        loaded.config_path.display(),
        if loaded.compat_mode {
            " (a Mantle config, read in compatibility mode)"
        } else {
            ""
        }
    ));
    let resolution = resolve_project(
        &loaded,
        args.project.environment.as_deref(),
        &git_current_branch,
    )?;
    let project = match resolution {
        Resolution::Resolved(project) => {
            term::note(&format!("Environment: {}", project.environment_label));
            Some(*project)
        }
        Resolution::NoEnvironment { branch } => {
            term::note(&format!(
                "Environment: none matches the current git branch `{branch}`; pass --environment \
                 <label> to check what an environment needs"
            ));
            None
        }
    };

    let mut sources = credentials::select(&loaded.config.auth, &process_env);
    // doctor leaves the Roblox Studio login alone unless asked: without --check-cookie its
    // client has the cookie from the environment or none, and never looks any further.
    let studio_skipped = sources.cookie.is_none() && sources.studio_lookup && !args.check_cookie;
    if studio_skipped {
        sources.studio_lookup = false;
    }
    let client = sources.client()?;
    term::blank();
    let mut problems = report_api_key(&client, &sources).await;
    problems.extend(report_cookie(&client, &sources, studio_skipped).await);

    let mut latent = 0;
    if let Some(project) = &project {
        // The same client as above, so the key is introspected once.
        let provider =
            RobloxProvider::new(client.clone(), context::provider_options(project, false));
        term::blank();
        let (rows, state_problems) = requirements(project, &client, &provider).await?;
        problems.extend(state_problems);
        term::blank();
        term::eprint(&style.bold(&format!(
            "What environment `{}` needs:",
            project.environment_label
        )));
        term::eprint(&render_requirements(&rows, style));
        let blocked: Vec<&str> = rows
            .iter()
            .filter(|row| row.blocks())
            .map(|row| row.what.as_str())
            .collect();
        if !blocked.is_empty() {
            problems.push(format!("no usable credential for: {}", blocked.join("; ")));
        }
        latent = rows.iter().filter(|row| row.is_latent()).count();
    }

    term::blank();
    if problems.is_empty() {
        let scope = match &project {
            Some(project) => format!(
                "the next deploy of environment `{}` has every credential it needs",
                project.environment_label
            ),
            None => "the credentials that are set work; no environment was checked".to_owned(),
        };
        term::eprint(&style.bold(&style.green(&format!("Verdict: ready. {scope}."))));
        if latent > 0 {
            term::note(&format!(
                "{} of resources that are deployed and unchanged {} not met (see above). That \
                 matters only when one of them changes.",
                count(latent, "requirement"),
                if latent == 1 { "is" } else { "are" }
            ));
        }
        Ok(Outcome::Success)
    } else {
        term::eprint(&style.bold(&style.red(&format!(
            "Verdict: NOT READY. {}:",
            count(problems.len(), "problem")
        ))));
        for problem in &problems {
            term::note(&format!("  - {problem}"));
        }
        if studio_skipped {
            term::note(
                "No cookie is set and a Roblox Studio login was not looked for. If you deploy \
                 from a machine that is logged in to Studio, check again with --check-cookie.",
            );
        }
        Ok(Outcome::Failure)
    }
}

#[cfg(test)]
mod tests {
    use neomantle_api::ApiKeyScope;
    use pretty_assertions::assert_eq;

    use super::*;

    fn scope(name: &str, operations: &[&str]) -> ApiKeyScope {
        ApiKeyScope {
            name: name.to_owned(),
            operations: operations.iter().map(|o| (*o).to_owned()).collect(),
            ..ApiKeyScope::default()
        }
    }

    fn strings(items: &[&str]) -> Option<Vec<String>> {
        Some(items.iter().map(|i| (*i).to_owned()).collect())
    }

    #[test]
    fn key_info_groups_scopes_and_shows_restrictions() {
        let info = ApiKeyInfo {
            name: "Publish Key".to_owned(),
            authorized_user_id: Some(123),
            enabled: true,
            expired: false,
            scopes: vec![
                ApiKeyScope {
                    universe_ids: strings(&["111", "222"]),
                    ..scope("universe-places", &["write"])
                },
                ApiKeyScope {
                    group_ids: strings(&["7000001"]),
                    ..scope("asset", &["read"])
                },
                scope("asset-permissions", &["write"]),
                ApiKeyScope {
                    group_ids: strings(&["7000001"]),
                    ..scope("asset", &["write", "read"])
                },
                ApiKeyScope {
                    universe_ids: strings(&["*"]),
                    ..scope("universe", &["write"])
                },
                ApiKeyScope {
                    user_ids: strings(&["5"]),
                    ..scope("asset", &["read"])
                },
            ],
        };
        let expected = "  name: Publish Key
  acts as user: 123
  status: enabled
  scopes:
    asset:read, asset:write  [groups 7000001]
    asset:read  [users 5]
    asset-permissions:write
    universe:write  [all experiences]
    universe-places:write  [experiences 111, 222]
";
        assert_eq!(render_key_info(&info, Style::PLAIN), expected);
    }

    #[test]
    fn key_info_flags_unusable_keys() {
        let mut info = ApiKeyInfo {
            name: "Old".to_owned(),
            expired: true,
            ..ApiKeyInfo::default()
        };
        let text = render_key_info(&info, Style::PLAIN);
        assert!(text.contains("status: EXPIRED\n"), "{text}");
        assert!(text.contains("acts as user: unknown\n"), "{text}");
        assert!(text.contains("scopes: none\n"), "{text}");
        info.enabled = false;
        assert!(render_key_info(&info, Style::PLAIN).contains("DISABLED and EXPIRED"));
    }

    fn row(
        what: &str,
        requirement: AuthRequirement,
        check: AuthCheck,
        pending: usize,
    ) -> Requirement {
        Requirement {
            what: what.to_owned(),
            requirement,
            check,
            pending,
        }
    }

    fn key(scopes: &[&str], cookie_fallback: bool) -> AuthRequirement {
        AuthRequirement::ApiKey {
            scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
            cookie_fallback,
        }
    }

    fn missing(message: &str) -> AuthCheck {
        AuthCheck::Missing {
            missing_scopes: Vec::new(),
            message: message.to_owned(),
        }
    }

    #[test]
    fn requirements_table() {
        let rows = vec![
            row(
                "experience",
                AuthRequirement::Cookie {
                    reason: "creating an experience has no Open Cloud API".to_owned(),
                },
                missing("set ROBLOSECURITY"),
                0,
            ),
            row(
                "placeFile (2)",
                key(&["universe-places:write"], false),
                AuthCheck::Ok(AuthVia::ApiKey),
                1,
            ),
            row(
                "gamePass: vip",
                key(&["game-pass:read", "game-pass:write"], true),
                AuthCheck::Ok(AuthVia::Cookie),
                1,
            ),
            row(
                "badge (3)",
                key(&["legacy-universe.badge:write"], true),
                missing("add legacy-universe.badge:write to the API key, or set ROBLOSECURITY"),
                2,
            ),
            row(
                "place: start",
                AuthRequirement::None,
                AuthCheck::Ok(AuthVia::None),
                0,
            ),
            row(
                "place: arena",
                AuthRequirement::Cookie {
                    reason: "creating a place has no Open Cloud API".to_owned(),
                },
                AuthCheck::Ok(AuthVia::Cookie),
                1,
            ),
        ];
        let expected = [
            "  RESOURCE KIND  STATUS                   NEEDS",
            "  experience     missing, not needed now  cookie",
            "      needed when one of these is created or changed: set ROBLOSECURITY",
            "  placeFile (2)  OK via API key           universe-places:write",
            "  gamePass: vip  OK via cookie            game-pass:read, game-pass:write (or cookie)",
            "  badge (3)      MISSING                  legacy-universe.badge:write (or cookie)",
            "      to fix: add legacy-universe.badge:write to the API key, or set ROBLOSECURITY",
            "  place: start   OK                       nothing",
            "  place: arena   OK via cookie            cookie",
            "      cookie only: creating a place has no Open Cloud API",
            "",
        ]
        .join("\n");
        assert_eq!(render_requirements(&rows, Style::PLAIN), expected);
        assert_eq!(render_requirements(&[], Style::PLAIN), "");

        assert!(!rows[0].blocks() && rows[0].is_latent());
        assert!(rows[3].blocks() && !rows[3].is_latent());
        assert!(!rows[1].blocks() && !rows[1].is_latent());

        // Colour must not disturb the alignment: the status is padded before it is painted.
        let coloured = render_requirements(&rows, Style { color: true });
        let padded = format!(
            "\u{1b}[32m{:23}\u{1b}[0m  universe-places:write",
            "OK via API key"
        );
        assert!(coloured.contains(&padded), "{coloured:?}");
    }

    #[test]
    fn planned_deletes_that_need_a_credential_get_their_own_groups() {
        use neomantle_engine::PlannedAction;

        let cookie = AuthRequirement::Cookie {
            reason: "removing a place from the experience has no Open Cloud API".to_owned(),
        };
        let pass_write = key(&["game-pass:write"], true);
        let action = |id: &str,
                      kind: &str,
                      action: ActionKind,
                      auth: &AuthRequirement,
                      delete_auth: Option<&AuthRequirement>| PlannedAction {
            id: id.to_owned(),
            kind: kind.to_owned(),
            action,
            changes: vec![],
            because_of: vec![],
            auth: auth.clone(),
            delete_auth: delete_auth.cloned(),
        };
        let plan = Plan {
            actions: vec![
                // Creates, updates and unchanged resources delete nothing.
                action(
                    "gamePass_new",
                    "gamePass",
                    ActionKind::Create,
                    &pass_write,
                    None,
                ),
                action(
                    "gamePass_kept",
                    "gamePass",
                    ActionKind::Noop,
                    &AuthRequirement::None,
                    None,
                ),
                // The old resource of a replace is deleted.
                action(
                    "gamePass_vip",
                    "gamePass",
                    ActionKind::Replace,
                    &pass_write,
                    Some(&pass_write),
                ),
                action(
                    "asset_logo.png",
                    "asset",
                    ActionKind::Replace,
                    &pass_write,
                    None,
                ),
                action("place_a", "place", ActionKind::Delete, &cookie, None),
                action("place_b", "place", ActionKind::Delete, &cookie, None),
                action(
                    "gamePass_old",
                    "gamePass",
                    ActionKind::Delete,
                    &pass_write,
                    None,
                ),
                // Forgotten on delete: nothing is needed, so there is nothing to show.
                action(
                    "placeFile_a",
                    "placeFile",
                    ActionKind::Delete,
                    &AuthRequirement::None,
                    None,
                ),
            ],
        };
        let groups = group_delete_requirements(&plan);
        assert_eq!(
            groups,
            vec![
                RequirementGroup {
                    kind: "gamePass".to_owned(),
                    requirement: pass_write,
                    ids: vec!["gamePass_vip".to_owned(), "gamePass_old".to_owned()],
                    pending: 2,
                },
                RequirementGroup {
                    kind: "place".to_owned(),
                    requirement: cookie,
                    ids: vec!["place_a".to_owned(), "place_b".to_owned()],
                    pending: 2,
                },
            ]
        );
        assert_eq!(groups[0].label(true), "gamePass: vip, old");
        assert_eq!(group_delete_requirements(&Plan { actions: vec![] }), vec![]);
    }

    #[test]
    fn a_kind_split_over_several_lines_names_its_resources() {
        let group = |ids: &[&str]| RequirementGroup {
            kind: "place".to_owned(),
            requirement: AuthRequirement::None,
            ids: ids.iter().map(|id| (*id).to_owned()).collect(),
            pending: 0,
        };
        assert_eq!(group(&["place_start"]).label(false), "place");
        assert_eq!(group(&["place_a", "place_b"]).label(false), "place (2)");
        assert_eq!(group(&["place_start"]).label(true), "place: start");
        assert_eq!(group(&["place_a", "place_b"]).label(true), "place: a, b");
        assert_eq!(
            group(&["place_a", "place_b", "place_c", "place_d", "place_e"]).label(true),
            "place: a, b, c +2 more"
        );
    }
}
