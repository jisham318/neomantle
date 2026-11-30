//! What a state entry remembers about its hard dependencies: the outputs of each one that the
//! resource was last applied against (`ResourceState::applied_dependencies`).
//!
//! Without the record, this sequence never converges: a dependency succeeds with changed outputs,
//! its dependent then fails (or is skipped), and on the next run the dependency is unchanged and
//! the dependent's inputs are equal, so nothing would notice that the dependent never saw the new
//! outputs. The record stored with the dependent still holds the old outputs, and that mismatch
//! is what makes the next run retry it.
//!
//! The record is kept per dependency, with the outputs themselves, so that a mismatch names the
//! dependency that changed and the provider can look at what changed before it answers whether
//! the dependent has to be replaced.
//!
//! A dependency without a record is assumed to be current: missing information never causes a
//! change. Only hard dependencies (`dependsOn`, never `orderAfter`) are recorded, and a resource
//! without hard dependencies has no record at all.

use std::collections::BTreeMap;

use neomantle_core::{DependencyOutputs, ResourceId, ResourceState};
use serde_json::Value;

/// The record a successful create, update or replace leaves behind: the outputs of every
/// dependency exactly as the provider was given them. `None` when there are no dependencies.
pub(crate) fn record(deps: &DependencyOutputs) -> Option<BTreeMap<ResourceId, Value>> {
    if deps.0.is_empty() {
        return None;
    }
    Some(
        deps.iter()
            .map(|(id, dep)| (id.clone(), dep.outputs.clone()))
            .collect(),
    )
}

/// The outputs of `dependency` that `entry` was last applied against, when that is recorded.
pub(crate) fn recorded<'e>(entry: &'e ResourceState, dependency: &str) -> Option<&'e Value> {
    entry.applied_dependencies.as_ref()?.get(dependency)
}

/// The record of an entry that is current: what it already records for the dependencies in
/// `deps` is kept, every dependency it has no record for is taken to be current and recorded
/// with the outputs in `deps`, and records of anything that is not a dependency any more are
/// dropped.
pub(crate) fn completed(
    entry: &ResourceState,
    deps: &DependencyOutputs,
) -> Option<BTreeMap<ResourceId, Value>> {
    if deps.0.is_empty() {
        return None;
    }
    Some(
        deps.iter()
            .map(|(id, dep)| {
                let outputs = recorded(entry, id).unwrap_or(&dep.outputs);
                (id.clone(), outputs.clone())
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use neomantle_core::DependencyOutput;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    fn deps(list: &[(&str, Value)]) -> DependencyOutputs {
        let mut deps = DependencyOutputs::default();
        for (id, outputs) in list {
            deps.0.insert(
                (*id).to_owned(),
                DependencyOutput {
                    kind: "a".to_owned(),
                    outputs: outputs.clone(),
                },
            );
        }
        deps
    }

    fn entry(applied: Option<&[(&str, Value)]>) -> ResourceState {
        ResourceState {
            id: "b_1".to_owned(),
            kind: "b".to_owned(),
            inputs: json!({}),
            outputs: json!({}),
            depends_on: Vec::new(),
            applied_dependencies: applied.map(|list| {
                list.iter()
                    .map(|(id, outputs)| ((*id).to_owned(), outputs.clone()))
                    .collect()
            }),
        }
    }

    #[test]
    fn no_dependencies_means_no_record() {
        assert_eq!(record(&DependencyOutputs::default()), None);
        let stale = [("a_1", json!({"v": 1}))];
        assert_eq!(
            completed(&entry(Some(&stale)), &DependencyOutputs::default()),
            None
        );
    }

    #[test]
    fn the_record_holds_the_outputs_as_given() {
        let given = deps(&[("a_2", json!({"v": 2.0})), ("a_1", json!({"v": [1, null]}))]);
        let record = record(&given).unwrap();
        assert_eq!(
            record.into_iter().collect::<Vec<_>>(),
            vec![
                ("a_1".to_owned(), json!({"v": [1, null]})),
                ("a_2".to_owned(), json!({"v": 2.0})),
            ]
        );
    }

    #[test]
    fn completing_keeps_what_is_recorded_and_fills_in_the_rest() {
        let now = deps(&[("a_1", json!({"v": 1.0})), ("a_2", json!({"v": 2}))]);
        let recorded_for = [("a_1", json!({"v": 1})), ("gone_1", json!({"v": 9}))];
        let complete = completed(&entry(Some(&recorded_for)), &now).unwrap();
        assert_eq!(
            complete.into_iter().collect::<Vec<_>>(),
            vec![
                // Kept as recorded, spelling included.
                ("a_1".to_owned(), json!({"v": 1})),
                ("a_2".to_owned(), json!({"v": 2})),
            ]
        );
        assert_eq!(completed(&entry(None), &now), record(&now));
    }
}
