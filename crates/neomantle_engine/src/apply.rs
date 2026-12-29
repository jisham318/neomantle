//! `apply` and `destroy`: carrying a plan out. See docs/DESIGN.md section 7.2.
//!
//! The rules that keep state safe:
//!
//! * a state entry is replaced only after the provider reported success, and removed only after
//!   its delete succeeded;
//! * the observer's `checkpoint` is called right after each of those, with the complete list;
//! * a failed or skipped resource keeps whatever entry it had;
//! * before each resource the observer is asked whether to stop; once it says so nothing further
//!   is started, and what was in flight has completed and been checkpointed.

use std::collections::{HashMap, HashSet};

use neomantle_core::{
    DeleteOutcome, DependencyOutput, DependencyOutputs, Provider, ResourceId, ResourceSpec,
    ResourceState,
};
use serde_json::Value;

use crate::dependencies;
use crate::diff::values_equal;
use crate::error::provider_error_text;
use crate::graph;
use crate::observer::{ApplyObserver, OperationEvent};
use crate::plan::{delete_order, plan_filtered, ActionKind};
use crate::report::{ApplyReport, Operation, ResourceReport, ResourceResult};

/// The observer and the report of one engine run.
pub(crate) struct Run<'a> {
    pub observer: &'a mut dyn ApplyObserver,
    pub report: ApplyReport,
    /// Why the observer asked the run to stop, once it did.
    stopped: Option<String>,
}

impl<'a> Run<'a> {
    pub fn new(observer: &'a mut dyn ApplyObserver) -> Self {
        Run {
            observer,
            report: ApplyReport::default(),
            stopped: None,
        }
    }

    pub fn started(&mut self, id: &str, kind: &str, operation: Operation) {
        self.observer.started(&OperationEvent {
            id,
            kind,
            operation,
        });
    }

    pub fn finished(&mut self, id: &str, kind: &str, operation: Operation, result: ResourceResult) {
        self.observer.finished(
            &OperationEvent {
                id,
                kind,
                operation,
            },
            &result,
        );
        self.report.results.push(ResourceReport {
            id: id.to_owned(),
            kind: kind.to_owned(),
            operation,
            result,
        });
    }

    /// Asks the observer whether the run has to stop. To be called before each resource. The
    /// first reason given is final: it becomes the report's error, and the observer is not
    /// asked again.
    pub fn stop_reason(&mut self) -> Option<String> {
        if self.stopped.is_none() {
            if let Some(reason) = self.observer.stop_requested() {
                self.report.error = Some(reason.clone());
                self.stopped = Some(reason);
            }
        }
        self.stopped.clone()
    }
}

/// First entry with this id. (A valid state has one per id; a hand-edited one might not.)
pub(crate) fn find<'s>(state: &'s [ResourceState], id: &str) -> Option<&'s ResourceState> {
    state.iter().find(|entry| entry.id == id)
}

/// Replaces the entry with the same id, or appends.
pub(crate) fn upsert(state: &mut Vec<ResourceState>, entry: ResourceState) {
    match state.iter_mut().find(|existing| existing.id == entry.id) {
        Some(existing) => *existing = entry,
        None => state.push(entry),
    }
}

fn remove(state: &mut Vec<ResourceState>, id: &str) {
    if let Some(position) = state.iter().position(|entry| entry.id == id) {
        state.remove(position);
    }
}

pub(crate) fn index_by_id(state: &[ResourceState]) -> HashMap<&str, &ResourceState> {
    let mut index = HashMap::with_capacity(state.len());
    for entry in state {
        index.entry(entry.id.as_str()).or_insert(entry);
    }
    index
}

/// Collects the outputs of `ids` through `lookup`. The second value lists the ids `lookup` did
/// not know.
pub(crate) fn dependency_outputs<'s>(
    ids: &[ResourceId],
    lookup: impl Fn(&str) -> Option<&'s ResourceState>,
) -> (DependencyOutputs, Vec<ResourceId>) {
    let mut outputs = DependencyOutputs::default();
    let mut missing = Vec::new();
    for id in ids {
        match lookup(id) {
            Some(entry) => {
                outputs.0.insert(
                    id.clone(),
                    DependencyOutput {
                        kind: entry.kind.clone(),
                        outputs: entry.outputs.clone(),
                    },
                );
            }
            None => {
                if !missing.contains(id) {
                    missing.push(id.clone());
                }
            }
        }
    }
    (outputs, missing)
}

/// The dependency outputs a delete is given: the ones the resource was last applied against.
/// That is what its record says, and for a dependency without a record what the state held when
/// the run started. (The two differ when an earlier run changed the dependency and was stopped,
/// or failed, before it got to this resource: the old resource still lives under the old
/// parent.)
fn dependencies_as_applied(
    entry: &ResourceState,
    before: &HashMap<&str, &ResourceState>,
) -> (DependencyOutputs, Vec<ResourceId>) {
    let (mut deps, missing) = dependency_outputs(&entry.depends_on, |dep| before.get(dep).copied());
    for (id, dep) in &mut deps.0 {
        if let Some(recorded) = dependencies::recorded(entry, id) {
            dep.outputs = recorded.clone();
        }
    }
    (deps, missing)
}

/// The entry a successful create or update leaves behind. `deps` are the dependency outputs the
/// provider was given, which is what the entry records as applied against.
fn entry_for(spec: &ResourceSpec, outputs: Value, deps: &DependencyOutputs) -> ResourceState {
    ResourceState {
        id: spec.id.clone(),
        kind: spec.kind.clone(),
        inputs: spec.inputs.clone(),
        outputs,
        depends_on: spec.depends_on.clone(),
        applied_dependencies: dependencies::record(deps),
    }
}

/// Makes "assume current" explicit for the entries of the desired resources: a hard dependency
/// that an entry has no record for is recorded with the outputs the state holds for it now, at
/// the start of the run. Nothing is saved here; the records go out with the next checkpoint.
///
/// This is what keeps a failure from hiding behind a missing record. If the dependency's outputs
/// change in this run and the resource then fails or is skipped, its entry is saved (with the
/// dependency's own checkpoint) holding the outputs it really was current against, and the next
/// run sees the difference.
///
/// Returns the ids of the resources whose entry was filled in.
fn record_assumed_dependencies<'d>(
    desired: &'d [ResourceSpec],
    state: &mut [ResourceState],
) -> HashSet<&'d str> {
    let mut filled: HashSet<&str> = HashSet::new();
    let mut additions: Vec<(usize, ResourceId, Value)> = Vec::new();
    for spec in desired {
        let Some(position) = state.iter().position(|entry| entry.id == spec.id) else {
            continue;
        };
        for dep in &spec.depends_on {
            if dependencies::recorded(&state[position], dep).is_some()
                || additions.iter().any(|(p, d, _)| *p == position && d == dep)
            {
                continue;
            }
            if let Some(dependency) = find(state, dep) {
                additions.push((position, dep.clone(), dependency.outputs.clone()));
                filled.insert(spec.id.as_str());
            }
        }
    }
    for (position, dep, outputs) in additions {
        state[position]
            .applied_dependencies
            .get_or_insert_with(Default::default)
            .insert(dep, outputs);
    }
    filled
}

/// The decision ladder, taken at execution time with the real outputs of this run. A hard
/// dependency counts as changed when
///
/// * its outputs now differ from what the state held when the run started, or it did not exist
///   then (it changed in this run, whatever the plan expected), or
/// * its outputs differ from the ones this resource records as last applied against (it changed
///   in an earlier run, or was refreshed, and this resource has not been applied since).
///
/// For each changed dependency the provider is asked whether that needs a replacement, and is
/// given the outputs the resource was applied against (the record, or without one what the state
/// held when the run started) and the current ones.
fn decide(
    spec: &ResourceSpec,
    prev: Option<&ResourceState>,
    before: &HashMap<&str, &ResourceState>,
    state: &[ResourceState],
    provider: &dyn Provider,
) -> ActionKind {
    let Some(prev) = prev else {
        return ActionKind::Create;
    };
    if prev.kind != spec.kind {
        return ActionKind::Replace;
    }

    let mut changed = false;
    let mut replace = false;
    for dep in &spec.depends_on {
        let Some(now) = find(state, dep) else {
            continue;
        };
        let at_start = before.get(dep.as_str()).map(|old| &old.outputs);
        let recorded = dependencies::recorded(prev, dep);
        let changed_in_this_run = !at_start.is_some_and(|old| values_equal(old, &now.outputs));
        let stale = recorded.is_some_and(|applied| !values_equal(applied, &now.outputs));
        if !(changed_in_this_run || stale) {
            continue;
        }
        changed = true;
        replace |= provider.replace_on_dependency_change(
            &spec.kind,
            &now.kind,
            recorded.or(at_start),
            Some(&now.outputs),
        );
    }

    if replace {
        return ActionKind::Replace;
    }
    let inputs_differ = !values_equal(&prev.inputs, &spec.inputs);
    if inputs_differ && provider.requires_replace(&spec.kind, &prev.inputs, &spec.inputs) {
        ActionKind::Replace
    } else if inputs_differ || changed {
        ActionKind::Update
    } else {
        ActionKind::Noop
    }
}

/// Makes the remote side match `desired`, updating `state` as it goes.
///
/// Never returns early on a resource failure: the failed resource keeps its previous state
/// entry, everything that depends on it is skipped, and unrelated resources carry on. Only an
/// invalid desired graph stops the run before it starts, and only the observer's
/// [`stop_requested`](ApplyObserver::stop_requested) stops it once it runs; both are reported in
/// [`ApplyReport::error`].
pub async fn apply(
    desired: &[ResourceSpec],
    state: &mut Vec<ResourceState>,
    provider: &dyn Provider,
    observer: &mut dyn ApplyObserver,
) -> ApplyReport {
    apply_filtered(desired, state, provider, observer, None).await
}

/// Like [`apply`], but scoped to `only_kinds` when `Some`: dependencies on unselected resources
/// are resolved from `state`, and state entries whose `kind` is not in `only_kinds` are left
/// untouched.
pub async fn apply_filtered(
    desired: &[ResourceSpec],
    state: &mut Vec<ResourceState>,
    provider: &dyn Provider,
    observer: &mut dyn ApplyObserver,
    only_kinds: Option<&HashSet<&str>>,
) -> ApplyReport {
    let mut run = Run::new(observer);
    let (planned, order) = match plan_filtered(desired, state, provider, only_kinds).and_then(|p| {
        let order = if only_kinds.is_some() {
            graph::sort_desired_with_state(desired, state)?
        } else {
            graph::sort_desired(desired)?
        };
        Ok((p, order))
    }) {
        Ok(planned) => planned,
        Err(error) => {
            run.report.error = Some(error.to_string());
            return run.report;
        }
    };
    let intended: HashMap<&str, ActionKind> = planned
        .actions
        .iter()
        .map(|a| (a.id.as_str(), a.action))
        .collect();

    // What the state looked like before this run: the reference for "did a dependency's outputs
    // really change", and the dependency outputs that deletes are given.
    let snapshot: Vec<ResourceState> = state.clone();
    let before = index_by_id(&snapshot);

    // The resources whose entry had records filled in that no checkpoint has carried to the
    // observer yet. Every checkpoint hands out the complete list, so any of them clears this.
    let mut unsaved_records = record_assumed_dependencies(desired, state);

    // Desired resources that failed or were skipped.
    let mut failed: HashSet<&str> = HashSet::new();

    for index in order {
        let spec = &desired[index];
        let (id, kind) = (spec.id.as_str(), spec.kind.as_str());

        if let Some(reason) = run.stop_reason() {
            let operation = intended
                .get(id)
                .map_or(Operation::Noop, |a| Operation::from(*a));
            failed.insert(id);
            run.finished(id, kind, operation, ResourceResult::Skipped(reason));
            continue;
        }

        let mut blocked_by: Vec<&str> = Vec::new();
        for dep in spec.depends_on.iter().chain(&spec.order_after) {
            if failed.contains(dep.as_str()) && !blocked_by.contains(&dep.as_str()) {
                blocked_by.push(dep.as_str());
            }
        }
        let (deps, missing) = dependency_outputs(&spec.depends_on, |dep| find(state, dep));
        let skip_reason = if !blocked_by.is_empty() {
            Some(format!("dependency failed: {}", blocked_by.join(", ")))
        } else if !missing.is_empty() {
            // Unreachable for a validated graph (a dependency that succeeded has a state entry),
            // but a missing dependency must never turn into a guess.
            Some(format!("dependency has no state: {}", missing.join(", ")))
        } else {
            None
        };
        if let Some(reason) = skip_reason {
            let operation = intended
                .get(id)
                .map_or(Operation::Noop, |a| Operation::from(*a));
            failed.insert(id);
            run.finished(id, kind, operation, ResourceResult::Skipped(reason));
            continue;
        }

        let prev = find(state, id).cloned();
        let action = decide(spec, prev.as_ref(), &before, state, provider);
        let operation = Operation::from(action);

        let result = match (action, prev) {
            (ActionKind::Noop, Some(prev)) => {
                // The resource is current, and these are the outputs it is current against.
                // Keep the bookkeeping complete: the dependency list (so a later delete of a
                // former dependency is ordered, and allowed, correctly) and a record for every
                // dependency, so that a later failure cannot hide behind a missing one.
                let current = ResourceState {
                    depends_on: spec.depends_on.clone(),
                    applied_dependencies: dependencies::completed(&prev, &deps),
                    ..prev.clone()
                };
                let bookkeeping_changed = current != prev;
                if bookkeeping_changed {
                    upsert(state, current);
                }
                if bookkeeping_changed || unsaved_records.contains(id) {
                    run.observer.checkpoint(state).await;
                    unsaved_records.clear();
                }
                ResourceResult::Unchanged
            }
            (ActionKind::Update, Some(prev)) => {
                run.started(id, kind, operation);
                match provider.update(spec, &prev, &deps).await {
                    Ok(outputs) => {
                        upsert(state, entry_for(spec, outputs, &deps));
                        run.observer.checkpoint(state).await;
                        unsaved_records.clear();
                        ResourceResult::Updated
                    }
                    Err(error) => ResourceResult::Failed(provider_error_text(&error)),
                }
            }
            (ActionKind::Replace, Some(prev)) => {
                run.started(id, kind, operation);
                let (old_deps, _) = dependencies_as_applied(&prev, &before);
                let deleted = match provider.delete(&prev, &old_deps).await {
                    // Nothing happened remotely, so the entry still describes a live resource:
                    // it stays until the replacement exists and takes its place.
                    Ok(DeleteOutcome::Forgotten(why)) => {
                        log::info!("{id}: old resource left as it is before replacement: {why}");
                        false
                    }
                    Ok(outcome) => {
                        log::info!("{id}: old resource removed before replacement ({outcome:?})");
                        remove(state, id);
                        run.observer.checkpoint(state).await;
                        unsaved_records.clear();
                        true
                    }
                    Err(error) => {
                        log::warn!(
                            "{id}: could not delete the old resource before replacing it, \
                             creating the new one anyway: {}",
                            provider_error_text(&error)
                        );
                        false
                    }
                };
                match provider.create(spec, &deps).await {
                    Ok(outputs) => {
                        upsert(state, entry_for(spec, outputs, &deps));
                        run.observer.checkpoint(state).await;
                        unsaved_records.clear();
                        ResourceResult::Replaced
                    }
                    Err(error) if deleted => ResourceResult::Failed(format!(
                        "the old resource was deleted, but creating its replacement failed: {}",
                        provider_error_text(&error)
                    )),
                    Err(error) => ResourceResult::Failed(provider_error_text(&error)),
                }
            }
            _ => {
                run.started(id, kind, operation);
                match provider.create(spec, &deps).await {
                    Ok(outputs) => {
                        upsert(state, entry_for(spec, outputs, &deps));
                        run.observer.checkpoint(state).await;
                        unsaved_records.clear();
                        ResourceResult::Created
                    }
                    Err(error) => ResourceResult::Failed(provider_error_text(&error)),
                }
            }
        };

        if result.is_failure() {
            failed.insert(id);
        }
        run.finished(id, kind, operation, result);
    }

    let keep: HashSet<&str> = desired.iter().map(|spec| spec.id.as_str()).collect();
    let blocked: HashSet<String> = failed.iter().map(|id| (*id).to_owned()).collect();
    run_deletes(
        &snapshot, state, &keep, blocked, only_kinds, provider, &mut run,
    )
    .await;
    run.report
}

/// Deletes everything in state, dependents before their dependencies. Stops between deletes when
/// the observer's [`stop_requested`](ApplyObserver::stop_requested) says so.
pub async fn destroy(
    state: &mut Vec<ResourceState>,
    provider: &dyn Provider,
    observer: &mut dyn ApplyObserver,
) -> ApplyReport {
    let mut run = Run::new(observer);
    let snapshot: Vec<ResourceState> = state.clone();
    run_deletes(
        &snapshot,
        state,
        &HashSet::new(),
        HashSet::new(),
        None,
        provider,
        &mut run,
    )
    .await;
    run.report
}

/// Deletes the state entries whose id is not in `keep`, dependents first. `blocked` holds the
/// resources that failed earlier in the run; nothing a blocked resource still depends on is
/// deleted, and a delete that fails or is skipped blocks its own dependencies in turn.
async fn run_deletes(
    snapshot: &[ResourceState],
    state: &mut Vec<ResourceState>,
    keep: &HashSet<&str>,
    mut blocked: HashSet<String>,
    only_kinds: Option<&HashSet<&str>>,
    provider: &dyn Provider,
    run: &mut Run<'_>,
) {
    let before = index_by_id(snapshot);
    for index in delete_order(snapshot, |entry| {
        !keep.contains(entry.id.as_str())
            && only_kinds.is_none_or(|allowed| allowed.contains(entry.kind.as_str()))
    }) {
        let Some(current) = find(state, &snapshot[index].id).cloned() else {
            continue;
        };
        let (id, kind) = (current.id.as_str(), current.kind.as_str());

        if let Some(reason) = run.stop_reason() {
            run.finished(id, kind, Operation::Delete, ResourceResult::Skipped(reason));
            continue;
        }

        let blockers: Vec<&str> = state
            .iter()
            .filter(|entry| {
                entry.id != current.id
                    && entry.depends_on.contains(&current.id)
                    && blocked.contains(&entry.id)
            })
            .map(|entry| entry.id.as_str())
            .collect();
        if !blockers.is_empty() {
            let reason = format!(
                "a resource that depends on it failed: {}",
                blockers.join(", ")
            );
            blocked.insert(current.id.clone());
            run.finished(id, kind, Operation::Delete, ResourceResult::Skipped(reason));
            continue;
        }

        // Deletes see their dependencies as they were when the resource was last applied.
        let (deps, missing) = dependencies_as_applied(&current, &before);
        if !missing.is_empty() {
            log::warn!(
                "{id}: the state lists dependencies that are not in the state ({}); \
                 deleting without their outputs",
                missing.join(", ")
            );
        }

        run.started(id, kind, Operation::Delete);
        let result = match provider.delete(&current, &deps).await {
            Ok(outcome) => {
                remove(state, id);
                run.observer.checkpoint(state).await;
                ResourceResult::Deleted(outcome)
            }
            Err(error) => {
                blocked.insert(current.id.clone());
                ResourceResult::Failed(provider_error_text(&error))
            }
        };
        run.finished(id, kind, Operation::Delete, result);
    }
}
