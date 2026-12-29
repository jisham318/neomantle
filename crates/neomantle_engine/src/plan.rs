//! The offline plan: what a deploy would do, decided from the desired graph and the saved state
//! alone. See docs/DESIGN.md section 7.1.

use std::collections::{HashMap, HashSet};
use std::fmt;

use neomantle_core::{AuthRequirement, Provider, ResourceId, ResourceSpec, ResourceState};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dependencies;
use crate::diff::{diff_inputs, values_equal};
use crate::error::EngineError;
use crate::graph;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ActionKind {
    Create,
    Update,
    Replace,
    Delete,
    Noop,
}

impl fmt::Display for ActionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ActionKind::Create => "create",
            ActionKind::Update => "update",
            ActionKind::Replace => "replace",
            ActionKind::Delete => "delete",
            ActionKind::Noop => "noop",
        })
    }
}

/// One differing input field. `before` is `None` for a field that is being added, `after` is
/// `None` for one that is being removed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldChange {
    /// Dotted path into the inputs object; array elements as `[index]`
    /// (`thumbnails[1].altText`).
    pub path: String,
    /// Left out of the serialized form when `None`, so that "was not there" and "was `null`"
    /// stay distinguishable.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub before: Option<Value>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present"
    )]
    pub after: Option<Value>,
}

/// A key that is present holds a value, even when that value is `null`.
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedAction {
    pub id: ResourceId,
    pub kind: String,
    pub action: ActionKind,
    /// Input differences. For `Create` every input is listed as added, for `Delete` as removed.
    pub changes: Vec<FieldChange>,
    /// The hard dependencies whose change causes (or adds to) this action, and no others: the
    /// ones planned to be created or replaced, and the ones whose outputs in the state differ
    /// from the outputs this resource was last applied against.
    pub because_of: Vec<ResourceId>,
    /// Credential the action needs: what creating or updating the resource needs for `Create`,
    /// `Update` and `Replace` (the create half), what deleting it needs for `Delete`, and
    /// [`AuthRequirement::None`] for `Noop`.
    pub auth: AuthRequirement,
    /// `Replace` only: the credential that deleting the old resource needs, when it needs one.
    /// `None` for every other action, and for a `Replace` whose delete needs nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_auth: Option<AuthRequirement>,
}

/// Actions in execution order, `Noop`s included.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub actions: Vec<PlannedAction>,
}

/// Number of planned actions per [`ActionKind`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanCounts {
    pub create: usize,
    pub update: usize,
    pub replace: usize,
    pub delete: usize,
    pub noop: usize,
}

impl Plan {
    /// True when nothing would change (every action is `Noop`, or there are none).
    pub fn is_empty(&self) -> bool {
        self.actions.iter().all(|a| a.action == ActionKind::Noop)
    }

    pub fn count(&self, action: ActionKind) -> usize {
        self.actions.iter().filter(|a| a.action == action).count()
    }

    pub fn counts(&self) -> PlanCounts {
        PlanCounts {
            create: self.count(ActionKind::Create),
            update: self.count(ActionKind::Update),
            replace: self.count(ActionKind::Replace),
            delete: self.count(ActionKind::Delete),
            noop: self.count(ActionKind::Noop),
        }
    }

    /// The actions that change something (everything except `Noop`), in execution order.
    pub fn changes(&self) -> impl Iterator<Item = &PlannedAction> {
        self.actions.iter().filter(|a| a.action != ActionKind::Noop)
    }

    pub fn get(&self, id: &str) -> Option<&PlannedAction> {
        self.actions.iter().find(|a| a.id == id)
    }
}

/// State ids in the order they must be deleted: dependents before their dependencies, each id
/// once, restricted to `wanted`.
pub(crate) fn delete_order(
    state: &[ResourceState],
    wanted: impl Fn(&ResourceState) -> bool,
) -> Vec<usize> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut order: Vec<usize> = graph::sort_state(state)
        .into_iter()
        .filter(|i| seen.insert(state[*i].id.as_str()) && wanted(&state[*i]))
        .collect();
    order.reverse();
    order
}

/// Computes the plan without touching the network. Fails only when the desired graph itself is
/// invalid (duplicate ids, dangling `dependsOn` / `orderAfter`, cycles).
pub fn plan(
    desired: &[ResourceSpec],
    state: &[ResourceState],
    provider: &dyn Provider,
) -> Result<Plan, EngineError> {
    plan_filtered(desired, state, provider, None)
}

/// Like [`plan`], but when `only_kinds` is `Some`, dependencies on unselected resources are
/// resolved from `state`, and only state entries whose `kind` is in `only_kinds` are considered
/// for deletion.
pub fn plan_filtered(
    desired: &[ResourceSpec],
    state: &[ResourceState],
    provider: &dyn Provider,
    only_kinds: Option<&HashSet<&str>>,
) -> Result<Plan, EngineError> {
    let order = if only_kinds.is_some() {
        graph::sort_desired_with_state(desired, state)?
    } else {
        graph::sort_desired(desired)?
    };

    let mut previous: HashMap<&str, &ResourceState> = HashMap::with_capacity(state.len());
    for entry in state {
        previous.entry(entry.id.as_str()).or_insert(entry);
    }
    let kinds: HashMap<&str, &str> = desired
        .iter()
        .map(|spec| (spec.id.as_str(), spec.kind.as_str()))
        .collect();

    let mut planned: HashMap<&str, ActionKind> = HashMap::with_capacity(desired.len());
    let mut actions = Vec::with_capacity(desired.len());

    for index in order {
        let spec = &desired[index];
        let (action, changes, because_of) = match previous.get(spec.id.as_str()) {
            None => (
                ActionKind::Create,
                diff_inputs(None, Some(&spec.inputs)),
                Vec::new(),
            ),
            Some(prev) => {
                // A hard dependency counts as changed when it is planned to be created or
                // replaced (its new outputs are not known yet), or when this entry records the
                // outputs it was last applied against and the state now holds other ones: an
                // earlier run, or a refresh, changed the dependency and this resource has not
                // been applied since. A dependency without a record is assumed to be current.
                let mut changing: Vec<&ResourceId> = Vec::new();
                let mut replace = false;
                for dep in &spec.depends_on {
                    if changing.contains(&dep) {
                        continue;
                    }
                    let recorded = dependencies::recorded(prev, dep);
                    let current = previous.get(dep.as_str()).map(|entry| &entry.outputs);
                    let recreated = matches!(
                        planned.get(dep.as_str()),
                        Some(ActionKind::Create | ActionKind::Replace)
                    );
                    let (before, next) = if recreated {
                        (recorded.or(current), None)
                    } else {
                        match (recorded, current) {
                            (Some(recorded), Some(current)) if !values_equal(recorded, current) => {
                                (Some(recorded), Some(current))
                            }
                            _ => continue,
                        }
                    };
                    changing.push(dep);
                    let dep_kind = kinds
                        .get(dep.as_str())
                        .copied()
                        .or_else(|| previous.get(dep.as_str()).map(|entry| entry.kind.as_str()));
                    replace |= dep_kind.is_some_and(|dep_kind| {
                        provider.replace_on_dependency_change(&spec.kind, dep_kind, before, next)
                    });
                }
                let changes = diff_inputs(Some(&prev.inputs), Some(&spec.inputs));
                let inputs_differ = !values_equal(&prev.inputs, &spec.inputs);
                let because_of: Vec<ResourceId> = changing.into_iter().cloned().collect();

                // A changed kind cannot happen with `<kind>_<label>` ids, but a hand-edited
                // state must not make one kind's provider update another kind's resource.
                let action = if prev.kind != spec.kind
                    || replace
                    || (inputs_differ
                        && provider.requires_replace(&spec.kind, &prev.inputs, &spec.inputs))
                {
                    ActionKind::Replace
                } else if inputs_differ || !because_of.is_empty() {
                    ActionKind::Update
                } else {
                    ActionKind::Noop
                };
                (action, changes, because_of)
            }
        };
        planned.insert(spec.id.as_str(), action);
        let auth = match action {
            ActionKind::Noop => AuthRequirement::None,
            _ => provider.auth_requirement(spec),
        };
        // A replace deletes what the state records before it creates what the config says.
        let delete_auth = match (action, previous.get(spec.id.as_str())) {
            (ActionKind::Replace, Some(prev)) => Some(provider.delete_auth_requirement(prev))
                .filter(|requirement| *requirement != AuthRequirement::None),
            _ => None,
        };
        actions.push(PlannedAction {
            id: spec.id.clone(),
            kind: spec.kind.clone(),
            action,
            changes,
            because_of,
            auth,
            delete_auth,
        });
    }

    for index in delete_order(state, |entry| {
        !kinds.contains_key(entry.id.as_str())
            && only_kinds.is_none_or(|allowed| allowed.contains(entry.kind.as_str()))
    }) {
        let entry = &state[index];
        actions.push(PlannedAction {
            id: entry.id.clone(),
            kind: entry.kind.clone(),
            action: ActionKind::Delete,
            changes: diff_inputs(Some(&entry.inputs), None),
            because_of: Vec::new(),
            auth: provider.delete_auth_requirement(entry),
            delete_auth: None,
        });
    }

    Ok(Plan { actions })
}
