//! `import` and `refresh`: building or correcting state from the remote side. See
//! docs/DESIGN.md section 7.3.

use neomantle_core::{ImportHints, Provider, ResourceSpec, ResourceState};

use crate::apply::{dependency_outputs, find, index_by_id, upsert, Run};
use crate::diff::values_equal;
use crate::error::{provider_error_text, EngineError};
use crate::graph;
use crate::observer::ApplyObserver;
use crate::report::{ApplyReport, Operation, ResourceResult};

/// Looks every desired resource up on the remote side, dependencies first, and returns a state
/// entry for each one found (with the inputs the remote side reports). Resources that are not
/// found are left out, and so is everything that depends on them: the next deploy creates those.
///
/// A lookup that fails aborts the import. Treating "could not look" as "not there" would make
/// the next deploy create a duplicate.
///
/// The observer gets `started` / `finished` for each resource, but no `checkpoint`: a partial
/// import must not be saved.
pub async fn import(
    desired: &[ResourceSpec],
    provider: &dyn Provider,
    hints: &ImportHints,
    observer: &mut dyn ApplyObserver,
) -> Result<Vec<ResourceState>, EngineError> {
    let order = graph::sort_desired(desired)?;
    let mut run = Run::new(observer);
    let mut found: Vec<ResourceState> = Vec::new();

    for index in order {
        let spec = &desired[index];
        let (id, kind) = (spec.id.as_str(), spec.kind.as_str());

        let (deps, missing) = dependency_outputs(&spec.depends_on, |dep| find(&found, dep));
        if !missing.is_empty() {
            let reason = format!("dependency not found: {}", missing.join(", "));
            run.finished(id, kind, Operation::Import, ResourceResult::Skipped(reason));
            continue;
        }

        run.started(id, kind, Operation::Import);
        match provider.discover(spec, &deps, hints).await {
            Ok(Some(remote)) => {
                found.push(ResourceState {
                    id: spec.id.clone(),
                    kind: spec.kind.clone(),
                    inputs: remote.inputs,
                    outputs: remote.outputs,
                    depends_on: spec.depends_on.clone(),
                    // Nothing was applied: the remote side is taken as it is, and assumed to
                    // be current against its dependencies.
                    applied_dependencies: None,
                });
                run.finished(id, kind, Operation::Import, ResourceResult::Imported);
            }
            Ok(None) => run.finished(id, kind, Operation::Import, ResourceResult::NotFound),
            Err(source) => {
                let message = provider_error_text(&source);
                run.finished(
                    id,
                    kind,
                    Operation::Import,
                    ResourceResult::Failed(message.clone()),
                );
                return Err(EngineError::Import {
                    id: spec.id.clone(),
                    message,
                    source,
                });
            }
        }
    }
    Ok(found)
}

/// Re-reads every state entry from the remote side, dependencies first. `Some` replaces the
/// entry's inputs and outputs (`Updated` when that changed anything); `None` means the kind
/// cannot be read back and the entry is kept; a failed read keeps the entry too.
///
/// An entry keeps its record of the dependency outputs it was applied against. When the outputs
/// read for a dependency differ from that record, the next plan shows the dependents as changed
/// because of it, and the provider decides from the two sets of outputs whether that is an
/// update or a replacement.
///
/// Stops between resources when the observer's
/// [`stop_requested`](ApplyObserver::stop_requested) says so.
pub async fn refresh(
    state: &mut Vec<ResourceState>,
    provider: &dyn Provider,
    observer: &mut dyn ApplyObserver,
) -> ApplyReport {
    let mut run = Run::new(observer);
    let snapshot: Vec<ResourceState> = state.clone();
    let first = index_by_id(&snapshot);

    for index in graph::sort_state(&snapshot) {
        let entry = &snapshot[index];
        let (id, kind) = (entry.id.as_str(), entry.kind.as_str());
        // A duplicated id (hand-edited state) is refreshed once, through its first entry.
        if !first.get(id).is_some_and(|f| std::ptr::eq(*f, entry)) {
            continue;
        }

        if let Some(reason) = run.stop_reason() {
            run.finished(
                id,
                kind,
                Operation::Refresh,
                ResourceResult::Skipped(reason),
            );
            continue;
        }

        // Dependencies were refreshed earlier in this loop, so their current outputs are used.
        let (deps, missing) = dependency_outputs(&entry.depends_on, |dep| find(state, dep));
        if !missing.is_empty() {
            log::warn!(
                "{id}: the state lists dependencies that are not in the state ({}); \
                 reading without their outputs",
                missing.join(", ")
            );
        }

        run.started(id, kind, Operation::Refresh);
        let result = match provider.read(entry, &deps).await {
            Ok(Some(remote)) => {
                if values_equal(&remote.inputs, &entry.inputs)
                    && values_equal(&remote.outputs, &entry.outputs)
                {
                    ResourceResult::Unchanged
                } else {
                    upsert(
                        state,
                        ResourceState {
                            inputs: remote.inputs,
                            outputs: remote.outputs,
                            // The record of the dependency outputs it was applied against
                            // stays: reading a resource back does not apply it to anything.
                            ..entry.clone()
                        },
                    );
                    run.observer.checkpoint(state).await;
                    ResourceResult::Updated
                }
            }
            Ok(None) => ResourceResult::Unchanged,
            Err(error) => ResourceResult::Failed(provider_error_text(&error)),
        };
        run.finished(id, kind, Operation::Refresh, result);
    }
    run.report
}
