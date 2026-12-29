//! `neomantle plan` (alias `diff`): what a deploy would change and which credentials it needs.
//! Changes nothing, neither on Roblox nor in the state.

use neomantle_config::TargetSection;
use neomantle_core::{kinds, Provider, ResourceState};
use neomantle_engine::{refresh, ActionKind, NoopObserver, Plan, PlanCounts};
use serde::Serialize;

use super::Outcome;
use crate::auth::{self, ActionAuth};
use crate::cli::{PlanArgs, PlanFormat};
use crate::context::{self, count};
use crate::render::{render_auth_summary, render_plan};
use crate::term::{self, Style};

/// The plan and the credential summary as one text.
pub fn plan_text(plan: &Plan, auth: &[ActionAuth], style: Style) -> String {
    let mut text = render_plan(plan, style);
    let summary = render_auth_summary(auth, style);
    if !summary.is_empty() {
        text.push('\n');
        text.push_str(&summary);
    }
    text
}

/// The warning for a plan that would create a brand-new experience on Roblox, which is a
/// planned `create` or `replace` of the `experience` resource; `None` for any other plan.
///
/// Creating an experience is right for a new project and exactly wrong when the experience
/// exists already and only the state is missing (never imported, or lost in CI), so `deploy`
/// refuses such a plan unless `--create-experience` is given. The text says what would happen,
/// how an existing experience is adopted instead, and how to go ahead.
pub fn new_experience_warning(plan: &Plan, environment: &str) -> Option<String> {
    let action = plan.changes().find(|action| {
        action.kind == kinds::EXPERIENCE
            && matches!(action.action, ActionKind::Create | ActionKind::Replace)
    })?;
    let import = format!("neomantle import -e {environment} --experience-id <id>");
    let what = if action.action == ActionKind::Replace {
        format!(
            "deploying this would create a new experience on Roblox in place of the one \
             environment `{environment}` manages, because the config and the state disagree \
             about its owner. If that is not intended, correct `owner` in the config, or adopt \
             the experience you mean with `{import} --force`."
        )
    } else {
        format!(
            "deploying this would create a new experience on Roblox, because environment \
             `{environment}` has none in its state. An experience that already exists is \
             adopted instead with `{import}`."
        )
    };
    Some(format!(
        "{what} To create a new experience, run `neomantle deploy` with --create-experience."
    ))
}

/// What `--format json|yaml` prints: the plan's `actions`, with the environment, the counts
/// and the credential check of every action that changes something.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PlanDocument<'a> {
    environment: &'a str,
    #[serde(flatten)]
    plan: &'a Plan,
    counts: PlanCounts,
    auth: &'a [ActionAuth],
}

fn document(
    environment: &str,
    plan: &Plan,
    auth: &[ActionAuth],
) -> anyhow::Result<serde_json::Value> {
    Ok(serde_json::to_value(PlanDocument {
        environment,
        plan,
        counts: plan.counts(),
        auth,
    })?)
}

/// `plan --refresh`: re-reads the state from Roblox into `resources` only. Entries that could
/// not be read keep what the state file says, with a warning.
async fn refresh_in_memory(resources: &mut Vec<ResourceState>, provider: &dyn Provider) {
    let report = refresh(resources, provider, &mut NoopObserver).await;
    let differing: Vec<&str> = report.changed().map(|r| r.id.as_str()).collect();
    term::note(&format!(
        "Re-read {} from Roblox; {} differ from the saved state{}",
        count(report.results.len(), "resource"),
        differing.len(),
        if differing.is_empty() {
            ".".to_owned()
        } else {
            format!(": {}. The state file is not changed.", differing.join(", "))
        }
    ));
    for (resource, error) in report.failures() {
        term::warn(&format!(
            "could not read {} from Roblox, planning with its saved state: {error}",
            resource.id
        ));
    }
}

pub async fn run(args: &PlanArgs) -> anyhow::Result<Outcome> {
    let sections: Vec<TargetSection> = args.only.iter().copied().map(Into::into).collect();
    let only = (!sections.is_empty()).then_some(sections.as_slice());
    let only_kinds = only.map(context::allowed_kinds);

    let Some(project) = context::load_filtered(&args.project, only)? else {
        return Ok(Outcome::Success);
    };
    let desired = context::desired_filtered(&project, only)?;
    let roblox = context::connect(&project, false)?;
    let (mut resources, _) = context::read_state(&project).await?;
    if args.refresh && !resources.is_empty() {
        refresh_in_memory(&mut resources, &roblox.provider).await;
    }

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

    match args.format {
        PlanFormat::Text => {
            match &args.output {
                Some(file) => {
                    term::write_output(&plan_text(&plan, &auth, Style::PLAIN), Some(file))?
                }
                None => {
                    term::blank();
                    term::eprint(&plan_text(&plan, &auth, Style::current()));
                }
            }
            if let Some(warning) = new_experience_warning(&plan, &project.environment_label) {
                term::blank();
                term::warn(&warning);
            }
        }
        PlanFormat::Json => {
            let mut text =
                serde_json::to_string_pretty(&document(&project.environment_label, &plan, &auth)?)?;
            text.push('\n');
            term::write_output(&text, args.output.as_deref())?;
        }
        PlanFormat::Yaml => {
            // Through JSON, so that enums come out as plain mappings rather than YAML tags.
            let text = serde_yaml::to_string(&document(&project.environment_label, &plan, &auth)?)?;
            term::write_output(&text, args.output.as_deref())?;
        }
    }
    Ok(Outcome::Success)
}

#[cfg(test)]
mod tests {
    use neomantle_core::AuthRequirement;
    use neomantle_engine::{ActionKind, FieldChange, PlannedAction};
    use neomantle_roblox::AuthCheck;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    fn plan() -> Plan {
        Plan {
            actions: vec![
                PlannedAction {
                    id: "experience_singleton".to_owned(),
                    kind: "experience".to_owned(),
                    action: ActionKind::Noop,
                    changes: vec![],
                    because_of: vec![],
                    auth: AuthRequirement::None,
                    delete_auth: None,
                },
                PlannedAction {
                    id: "gamePass_vip".to_owned(),
                    kind: "gamePass".to_owned(),
                    action: ActionKind::Create,
                    changes: vec![FieldChange {
                        path: "price".to_owned(),
                        before: None,
                        after: Some(json!(499)),
                    }],
                    because_of: vec![],
                    auth: AuthRequirement::Cookie {
                        reason: "test".to_owned(),
                    },
                    delete_auth: None,
                },
            ],
        }
    }

    fn auth(plan: &Plan) -> Vec<ActionAuth> {
        let action = &plan.actions[1];
        vec![ActionAuth::new(
            &action.id,
            &action.kind,
            action.action,
            &action.auth,
            &AuthCheck::Missing {
                missing_scopes: vec![],
                message: "set ROBLOSECURITY".to_owned(),
            },
        )]
    }

    #[test]
    fn document_has_the_plan_actions_at_the_top_level() {
        let plan = plan();
        let auth = auth(&plan);
        let value = document("staging", &plan, &auth).unwrap();
        assert_eq!(value["environment"], "staging");
        assert_eq!(
            value["actions"],
            serde_json::to_value(&plan).unwrap()["actions"]
        );
        assert_eq!(
            value["counts"],
            json!({"create": 1, "update": 0, "replace": 0, "delete": 0, "noop": 1})
        );
        assert_eq!(value["auth"][0]["id"], "gamePass_vip");
        assert_eq!(value["auth"][0]["via"], "missing");
        assert_eq!(value["auth"][0]["message"], "set ROBLOSECURITY");
        // YAML must not need tags to be read back.
        let yaml = serde_yaml::to_string(&value).unwrap();
        assert!(!yaml.contains('!'), "{yaml}");
        let reread: serde_json::Value = serde_yaml::from_str(&yaml).unwrap();
        assert_eq!(reread, value);
    }

    fn experience_plan(action: ActionKind) -> Plan {
        let mut plan = plan();
        plan.actions[0].action = action;
        plan
    }

    #[test]
    fn a_plan_that_creates_an_experience_is_warned_about() {
        let warning = new_experience_warning(&experience_plan(ActionKind::Create), "staging")
            .expect("a warning");
        for part in [
            "would create a new experience on Roblox",
            "`neomantle import -e staging --experience-id <id>`",
            "--create-experience",
        ] {
            assert!(warning.contains(part), "{part:?} is missing: {warning}");
        }

        // Replacing the experience creates a new one just the same.
        let warning = new_experience_warning(&experience_plan(ActionKind::Replace), "prod")
            .expect("a warning");
        for part in [
            "would create a new experience on Roblox",
            "`neomantle import -e prod --experience-id <id> --force`",
            "--create-experience",
        ] {
            assert!(warning.contains(part), "{part:?} is missing: {warning}");
        }
    }

    #[test]
    fn a_plan_that_keeps_its_experience_is_not_warned_about() {
        for action in [ActionKind::Noop, ActionKind::Update, ActionKind::Delete] {
            assert_eq!(
                new_experience_warning(&experience_plan(action), "staging"),
                None,
                "{action}"
            );
        }
        // Creating something else is not creating an experience.
        assert_eq!(new_experience_warning(&plan(), "staging"), None);
        assert_eq!(
            new_experience_warning(&Plan { actions: vec![] }, "staging"),
            None
        );
    }

    #[test]
    fn text_is_the_plan_followed_by_the_credentials() {
        let plan = plan();
        let text = plan_text(&plan, &auth(&plan), Style::PLAIN);
        assert_eq!(
            text,
            "+ gamePass_vip\n    price: 499\n\n\
             Plan: 1 to create, 0 to update, 0 to replace, 0 to delete, 1 unchanged.\n\n\
             Credentials:\n  Cannot run: 1 action\n    gamePass_vip: set ROBLOSECURITY\n"
        );
        let empty = Plan { actions: vec![] };
        assert_eq!(plan_text(&empty, &[], Style::PLAIN), "No changes.\n");
    }
}
