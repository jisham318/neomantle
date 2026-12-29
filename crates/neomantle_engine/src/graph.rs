//! Graph validation and ordering. Pure functions over indices; no provider, no I/O.

use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap, HashMap, HashSet};

use neomantle_core::{ResourceSpec, ResourceState};

use crate::error::{EngineError, MissingDependency};

/// Result of a topological sort that tolerates cycles.
pub(crate) struct Topo {
    /// Nodes in dependency order (dependencies first).
    pub order: Vec<usize>,
    /// Nodes that could not be ordered because they are in, or downstream of, a cycle.
    pub leftover: Vec<usize>,
}

/// Kahn's algorithm. `deps[i]` lists the nodes that must come before node `i`. Among the nodes
/// that are ready, the one with the lowest index goes first, so the result is the input order
/// with the smallest possible rearrangement.
pub(crate) fn toposort(deps: &[Vec<usize>]) -> Topo {
    let n = deps.len();
    let mut pending = vec![0usize; n];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (node, node_deps) in deps.iter().enumerate() {
        let unique: BTreeSet<usize> = node_deps.iter().copied().filter(|d| *d < n).collect();
        pending[node] = unique.len();
        for dep in unique {
            dependents[dep].push(node);
        }
    }

    let mut ready: BinaryHeap<Reverse<usize>> = (0..n)
        .filter(|node| pending[*node] == 0)
        .map(Reverse)
        .collect();
    let mut order = Vec::with_capacity(n);
    let mut done = vec![false; n];
    while let Some(Reverse(node)) = ready.pop() {
        order.push(node);
        done[node] = true;
        for &dependent in &dependents[node] {
            pending[dependent] -= 1;
            if pending[dependent] == 0 {
                ready.push(Reverse(dependent));
            }
        }
    }

    let leftover = (0..n).filter(|node| !done[*node]).collect();
    Topo { order, leftover }
}

/// Walks "depends on" edges inside the unordered remainder until a node repeats, and returns that
/// cycle with the first node repeated at the end.
fn find_cycle(deps: &[Vec<usize>], leftover: &[usize]) -> Vec<usize> {
    let in_leftover: BTreeSet<usize> = leftover.iter().copied().collect();
    let Some(&start) = leftover.first() else {
        return Vec::new();
    };
    let mut path = vec![start];
    let mut position: HashMap<usize, usize> = HashMap::from([(start, 0)]);
    let mut current = start;
    loop {
        // Every leftover node has at least one leftover dependency, otherwise Kahn's algorithm
        // would have emitted it. The fallback only guards against a broken invariant.
        let Some(&next) = deps[current].iter().find(|d| in_leftover.contains(d)) else {
            path.push(start);
            return path;
        };
        if let Some(&at) = position.get(&next) {
            let mut cycle = path[at..].to_vec();
            cycle.push(next);
            return cycle;
        }
        position.insert(next, path.len());
        path.push(next);
        current = next;
    }
}

/// Validates the desired graph (unique ids, every `dependsOn` / `orderAfter` target exists, no
/// cycles) and returns the indices of `desired` in execution order.
pub(crate) fn sort_desired(desired: &[ResourceSpec]) -> Result<Vec<usize>, EngineError> {
    sort_desired_inner(desired, None)
}

/// Like [`sort_desired`], for a filtered (`--only`) run: a `dependsOn` target may be satisfied by
/// an entry already present in `state`, and an `orderAfter` target outside `desired` is ignored.
pub(crate) fn sort_desired_with_state(
    desired: &[ResourceSpec],
    state: &[ResourceState],
) -> Result<Vec<usize>, EngineError> {
    let external: HashSet<&str> = state.iter().map(|entry| entry.id.as_str()).collect();
    sort_desired_inner(desired, Some(&external))
}

fn sort_desired_inner(
    desired: &[ResourceSpec],
    external_state: Option<&HashSet<&str>>,
) -> Result<Vec<usize>, EngineError> {
    let mut index: HashMap<&str, usize> = HashMap::with_capacity(desired.len());
    let mut duplicates: Vec<String> = Vec::new();
    for (i, spec) in desired.iter().enumerate() {
        if index.insert(spec.id.as_str(), i).is_some() && !duplicates.contains(&spec.id) {
            duplicates.push(spec.id.clone());
        }
    }
    if !duplicates.is_empty() {
        return Err(EngineError::DuplicateIds { ids: duplicates });
    }

    let mut missing: Vec<MissingDependency> = Vec::new();
    let mut deps: Vec<Vec<usize>> = Vec::with_capacity(desired.len());
    for spec in desired {
        let mut node_deps = Vec::new();
        for target in &spec.depends_on {
            match index.get(target.as_str()) {
                Some(&i) => node_deps.push(i),
                None if external_state.is_some_and(|ext| ext.contains(target.as_str())) => {}
                None => missing.push(MissingDependency {
                    id: spec.id.clone(),
                    missing: target.clone(),
                    relation: "dependsOn",
                }),
            }
        }
        for target in &spec.order_after {
            match index.get(target.as_str()) {
                Some(&i) => node_deps.push(i),
                None if external_state.is_some() => {}
                None => missing.push(MissingDependency {
                    id: spec.id.clone(),
                    missing: target.clone(),
                    relation: "orderAfter",
                }),
            }
        }
        deps.push(node_deps);
    }
    if !missing.is_empty() {
        return Err(EngineError::MissingDependencies { missing });
    }

    let topo = toposort(&deps);
    if !topo.leftover.is_empty() {
        let ids = find_cycle(&deps, &topo.leftover)
            .into_iter()
            .map(|i| desired[i].id.clone())
            .collect();
        return Err(EngineError::Cycle { ids });
    }
    Ok(topo.order)
}

/// Orders state entries dependencies-first. State comes from a file, so this never fails:
/// references to entries that are not there are ignored, duplicate ids resolve to the first
/// occurrence, and entries caught in a cycle are appended in their original order.
pub(crate) fn sort_state(state: &[ResourceState]) -> Vec<usize> {
    let mut index: HashMap<&str, usize> = HashMap::with_capacity(state.len());
    for (i, entry) in state.iter().enumerate() {
        index.entry(entry.id.as_str()).or_insert(i);
    }
    let deps: Vec<Vec<usize>> = state
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            entry
                .depends_on
                .iter()
                .filter_map(|d| index.get(d.as_str()).copied())
                .filter(|d| *d != i)
                .collect()
        })
        .collect();

    let mut topo = toposort(&deps);
    if !topo.leftover.is_empty() {
        let ids: Vec<&str> = topo
            .leftover
            .iter()
            .map(|i| state[*i].id.as_str())
            .collect();
        log::warn!(
            "the state has a dependency cycle between {}; their order is not guaranteed",
            ids.join(", ")
        );
        topo.order.append(&mut topo.leftover);
    }
    topo.order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toposort_prefers_input_order() {
        // 0 depends on 2; 1 and 3 are free.
        let topo = toposort(&[vec![2], vec![], vec![], vec![]]);
        assert_eq!(topo.order, vec![1, 2, 0, 3]);
        assert!(topo.leftover.is_empty());
    }

    #[test]
    fn toposort_reports_cycle_members_and_what_hangs_off_them() {
        let deps = vec![vec![1], vec![0], vec![1], vec![]];
        let topo = toposort(&deps);
        assert_eq!(topo.order, vec![3]);
        assert_eq!(topo.leftover, vec![0, 1, 2]);
        assert_eq!(find_cycle(&deps, &topo.leftover), vec![0, 1, 0]);
    }

    #[test]
    fn find_cycle_skips_the_tail_leading_into_the_cycle() {
        // 0 depends on 1, 1 on 2, 2 on 1: the cycle is 1 <-> 2, 0 only hangs off it.
        let deps = vec![vec![1], vec![2], vec![1]];
        let topo = toposort(&deps);
        assert_eq!(find_cycle(&deps, &topo.leftover), vec![1, 2, 1]);
    }
}
