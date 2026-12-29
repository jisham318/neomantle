//! `neomantle deploy`: plan, check credentials, apply, then the post-deploy actions.

use neomantle_api::RobloxClient;
use neomantle_config::{ResolvedProject, TargetSection};
use neomantle_core::{AuthRequirement, ResourceSpec, ResourceState};
use neomantle_engine::{apply_filtered, ApplyReport, Plan};
use neomantle_roblox::{check_auth, AuthCheck};

use super::plan::{new_experience_warning, plan_text};
use super::{engine_outcome, finish_session, Outcome};
use crate::auth;
use crate::cli::DeployArgs;
use crate::context::{self, count};
use crate::interrupt;
use crate::postdeploy::{
    decide_restart, describe_restart, missed_restart_hint, plan_publishes_place, published_place,
    restart_request, tag_commit, tags_to_create, RestartDecision, RestartOverride,
};
use crate::progress::Progress;
use crate::term::{self, Style};

/// The scope `POST /cloud/v2/universes/{u}:restartServers` needs (docs/DESIGN.md section 4).
pub const RESTART_SCOPE: &str = "universe:write";

/// What restarting servers needs, in the form `check_auth` takes.
pub fn restart_requirement() -> AuthRequirement {
    AuthRequirement::ApiKey {
        scopes: vec![RESTART_SCOPE.to_owned()],
        cookie_fallback: false,
    }
}

/// `Deployed: 2 created, 1 updated, 14 unchanged.` Counts that are zero are left out, except
/// that a run which changed nothing says so.
pub fn summary_line(verb: &str, report: &ApplyReport) -> String {
    let counts = report.counts();
    let parts: Vec<String> = [
        (counts.created, "created"),
        (counts.updated, "updated"),
        (counts.replaced, "replaced"),
        (counts.deleted, "deleted or retired"),
        (counts.unchanged, "unchanged"),
        (counts.failed, "failed"),
        (counts.skipped, "skipped"),
    ]
    .iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{n} {what}"))
    .collect();
    if parts.is_empty() {
        format!("{verb}: nothing to do.")
    } else {
        format!("{verb}: {}.", parts.join(", "))
    }
}

/// Prints the outcome of an engine run: the failures again (they may have scrolled away), then
/// the summary line. Returns whether the run succeeded. A run that did not succeed only because
/// Ctrl-C stopped it is summarised as `interrupted`, not as `failed`.
pub fn report_outcome(done: &str, failed: &str, interrupted: &str, report: &ApplyReport) -> bool {
    let style = Style::current();
    term::blank();
    // The engine records why it stopped as the run's error. An interrupt is not one to report
    // as such: it was announced when it arrived and is summarised below.
    if let Some(error) = report
        .error
        .as_deref()
        .filter(|_| !interrupt::stopped(report))
    {
        term::error(error);
    }
    for (resource, error) in report.failures() {
        term::eprint(&style.red(&format!("{} failed: {error}", resource.id)));
    }
    if report.succeeded() {
        term::eprint(&style.bold(&summary_line(done, report)));
        true
    } else {
        let verb = outcome_verb(failed, interrupted, report);
        term::eprint(&style.bold(&style.red(&summary_line(verb, report))));
        false
    }
}

/// The summary verb of a run that did not succeed.
fn outcome_verb<'a>(failed: &'a str, interrupted: &'a str, report: &ApplyReport) -> &'a str {
    if interrupt::stopped(report) && report.failures().next().is_none() {
        interrupted
    } else {
        failed
    }
}

/// Checks, before anything is changed, that the restart which would follow this deploy can be
/// done: the same rule as for planned actions. Returns the explanation when it cannot.
async fn preflight_restart(
    client: &RobloxClient,
    project: &ResolvedProject,
    flag: RestartOverride,
    resources: &[ResourceState],
    plan: &Plan,
    desired: &[ResourceSpec],
) -> Option<String> {
    let would = decide_restart(
        project.restart_servers.as_ref(),
        flag,
        true,
        plan_publishes_place(plan, desired),
    );
    if !matches!(would, RestartDecision::Restart(_)) {
        return None;
    }
    let check = check_auth(
        client,
        &restart_requirement(),
        context::universe_id(resources),
        project.owner.group_id(),
    )
    .await;
    match check {
        AuthCheck::Missing { message, .. } => Some(message),
        AuthCheck::Ok(_) => None,
    }
}

/// Restarts servers when the config and the flags ask for it. Returns false when a restart
/// was due and failed.
async fn restart_after(
    client: &RobloxClient,
    project: &ResolvedProject,
    flag: RestartOverride,
    report: &ApplyReport,
    desired: &[ResourceSpec],
    resources: &[ResourceState],
) -> bool {
    let place_published = published_place(report, desired);
    let decision = decide_restart(
        project.restart_servers.as_ref(),
        flag,
        report.succeeded(),
        place_published,
    );
    let why = match decision {
        RestartDecision::Restart(why) => why,
        RestartDecision::Skip(Some(why)) => {
            term::note(&format!("Servers are not restarted: {why}."));
            // The rerun will not make up for it by itself: say so now.
            if let Some(hint) = missed_restart_hint(
                project.restart_servers.as_ref(),
                flag,
                report.succeeded(),
                place_published,
            ) {
                term::note(hint);
            }
            return true;
        }
        RestartDecision::Skip(None) => return true,
    };
    let Some(universe_id) = context::universe_id(resources) else {
        term::error("cannot restart servers: the state has no experience id");
        return false;
    };
    let request = restart_request(project.restart_servers.as_ref(), None);
    term::note(&format!(
        "Restarting servers ({}) because {why}...",
        describe_restart(&request)
    ));
    match client.restart_servers(universe_id, &request).await {
        Ok(()) => {
            term::note("Restart requested.");
            true
        }
        Err(error) => {
            term::error(&format!("could not restart servers: {error}"));
            false
        }
    }
}

pub async fn run(args: &DeployArgs) -> anyhow::Result<Outcome> {
    let sections: Vec<TargetSection> = args.only.iter().copied().map(Into::into).collect();
    let only = (!sections.is_empty()).then_some(sections.as_slice());
    let only_kinds = only.map(context::allowed_kinds);

    let Some(project) = context::load_filtered(&args.project, only)? else {
        return Ok(Outcome::Success);
    };
    let desired = context::desired_filtered(&project, only)?;
    let roblox = context::connect(&project, args.allow_purchases)?;
    let restart_flag = RestartOverride::from_flags(args.restart, args.no_restart);

    // A dry run changes nothing, so it neither locks the state nor needs to.
    let mut session = if args.dry_run {
        None
    } else {
        Some(context::open_session(&project).await?)
    };
    let mut resources = match &session {
        Some(session) => session.resources(),
        None => context::read_state(&project).await?.0,
    };

    let plan = neomantle_engine::plan_filtered(
        &desired,
        &resources,
        &roblox.provider,
        only_kinds.as_ref(),
    )?;
    let auth = auth::check_plan(
        &roblox.client,
        &plan,
        context::universe_id(&resources),
        project.owner.group_id(),
    )
    .await;
    term::blank();
    term::eprint(&plan_text(&plan, &auth, Style::current()));

    // Never create an experience by accident: an empty state plans a brand-new one, which is
    // wrong when the experience exists and was not imported, or when the state was lost.
    if !args.create_experience {
        if let Some(warning) = new_experience_warning(&plan, &project.environment_label) {
            term::blank();
            if args.dry_run {
                term::warn(&warning);
            } else {
                term::error(&format!("{warning} Nothing was changed."));
                return Ok(Outcome::Failure);
            }
        }
    }

    let restart_blocked = preflight_restart(
        &roblox.client,
        &project,
        restart_flag,
        &resources,
        &plan,
        &desired,
    )
    .await;

    let blocked = auth.iter().filter(|a| a.is_missing()).count();
    if blocked > 0 {
        term::blank();
        term::error(&format!(
            "{} cannot run with the available credentials (see above). Nothing was changed.{}",
            count(blocked, "planned action"),
            if roblox.sources.api_key.is_none() {
                format!(
                    " No API key was found in {}.",
                    roblox.sources.api_key_vars_text()
                )
            } else {
                String::new()
            }
        ));
        term::note("Run `neomantle doctor` for the full list of what this config needs.");
        return Ok(Outcome::Failure);
    }
    if let Some(message) = restart_blocked {
        term::blank();
        term::error(&format!(
            "servers could not be restarted after this deploy: {message}. Nothing was changed. \
             Pass --no-restart to deploy without restarting."
        ));
        return Ok(Outcome::Failure);
    }
    let Some(session) = session.as_mut() else {
        term::blank();
        term::note("Dry run: nothing was changed.");
        return Ok(Outcome::Success);
    };

    if !plan.is_empty() || term::verbose() {
        term::blank();
    }
    let before = resources.clone();
    let mut progress = Progress::new();
    // From here until the state is saved, Ctrl-C lets the operation in flight finish and be
    // recorded instead of dropping it (see `crate::interrupt`).
    let armed = interrupt::signal().arm();
    let report = apply_filtered(
        &desired,
        &mut resources,
        &roblox.provider,
        &mut session.observe(&mut progress),
        only_kinds.as_ref(),
    )
    .await;
    let saved = finish_session(session).await;
    drop(armed);

    let restarted = restart_after(
        &roblox.client,
        &project,
        restart_flag,
        &report,
        &desired,
        &resources,
    )
    .await;
    // A place that was published is published, whatever else happened: tag it.
    if project.tag_commit {
        let tags = tags_to_create(&before, &resources);
        if !tags.is_empty() {
            tag_commit(&project.project_dir, &tags);
        }
    }
    let codegen_ok = if !project.codegen.is_empty() && !resources.is_empty() {
        match crate::codegen::run_configured(&project, &resources) {
            Ok(_) => true,
            Err(error) => {
                term::error(&format!("codegen failed: {error}"));
                false
            }
        }
    } else {
        true
    };
    if let Some(place_id) = context::start_place_id(&resources) {
        term::note(&format!(
            "Experience: https://www.roblox.com/games/{place_id}"
        ));
    }

    let succeeded = report_outcome("Deployed", "Deploy failed", "Deploy interrupted", &report);
    if succeeded && !restarted {
        term::error("the deploy succeeded, but servers were not restarted (see above)");
    }
    if succeeded && !codegen_ok {
        term::error("the deploy succeeded, but codegen failed (see above)");
    }
    if succeeded && !saved {
        term::error("the deploy succeeded, but the state was not saved (see above)");
    }
    Ok(engine_outcome(
        succeeded && restarted && codegen_ok,
        saved,
        &report,
        "neomantle deploy",
    ))
}

#[cfg(test)]
mod tests {
    use neomantle_core::DeleteOutcome;
    use neomantle_engine::{Operation, ResourceReport, ResourceResult};

    use super::*;

    fn report(results: Vec<ResourceResult>) -> ApplyReport {
        ApplyReport {
            results: results
                .into_iter()
                .enumerate()
                .map(|(i, result)| ResourceReport {
                    id: format!("thing_{i}"),
                    kind: "thing".to_owned(),
                    operation: Operation::Create,
                    result,
                })
                .collect(),
            ..ApplyReport::default()
        }
    }

    #[test]
    fn summary_lists_only_what_happened() {
        assert_eq!(
            summary_line("Deployed", &report(vec![])),
            "Deployed: nothing to do."
        );
        assert_eq!(
            summary_line(
                "Deployed",
                &report(vec![
                    ResourceResult::Created,
                    ResourceResult::Created,
                    ResourceResult::Updated,
                    ResourceResult::Unchanged,
                ])
            ),
            "Deployed: 2 created, 1 updated, 1 unchanged."
        );
        assert_eq!(
            summary_line(
                "Deploy failed",
                &report(vec![
                    ResourceResult::Replaced,
                    ResourceResult::Deleted(DeleteOutcome::Retired("off sale".to_owned())),
                    ResourceResult::Failed("boom".to_owned()),
                    ResourceResult::Skipped("dependency failed".to_owned()),
                    ResourceResult::Skipped("dependency failed".to_owned()),
                ])
            ),
            "Deploy failed: 1 replaced, 1 deleted or retired, 1 failed, 2 skipped."
        );
    }

    #[test]
    fn a_run_that_only_ctrl_c_stopped_is_interrupted_not_failed() {
        let stopped = || ResourceResult::Skipped(interrupt::STOP_REASON.to_owned());
        let verb = |results| outcome_verb("Deploy failed", "Deploy interrupted", &report(results));
        assert_eq!(
            verb(vec![ResourceResult::Created, stopped(), stopped()]),
            "Deploy interrupted"
        );
        // A real failure stays a failure, interrupted or not.
        assert_eq!(
            verb(vec![ResourceResult::Failed("boom".to_owned()), stopped()]),
            "Deploy failed"
        );
        // Skipped for another reason (the engine stopped after a failed save, say).
        assert_eq!(
            verb(vec![ResourceResult::Skipped("state not saved".to_owned())]),
            "Deploy failed"
        );
        assert_eq!(
            summary_line(
                "Deploy interrupted",
                &report(vec![ResourceResult::Created, stopped(), stopped()])
            ),
            "Deploy interrupted: 1 created, 2 skipped."
        );
    }
}
