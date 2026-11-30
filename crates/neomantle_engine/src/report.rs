//! What an engine run did, resource by resource.

use std::fmt;

use neomantle_core::{DeleteOutcome, ResourceId};

use crate::plan::ActionKind;

/// What the engine is doing to (or asking the provider about) one resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Operation {
    Create,
    Update,
    Replace,
    Delete,
    /// Nothing to do (`apply` only).
    Noop,
    /// `import`: looking the resource up on the remote side.
    Import,
    /// `refresh`: re-reading a resource that is in state.
    Refresh,
}

impl Operation {
    /// The plan action this operation corresponds to; `None` for `Import` and `Refresh`.
    pub fn action(self) -> Option<ActionKind> {
        match self {
            Operation::Create => Some(ActionKind::Create),
            Operation::Update => Some(ActionKind::Update),
            Operation::Replace => Some(ActionKind::Replace),
            Operation::Delete => Some(ActionKind::Delete),
            Operation::Noop => Some(ActionKind::Noop),
            Operation::Import | Operation::Refresh => None,
        }
    }
}

impl From<ActionKind> for Operation {
    fn from(action: ActionKind) -> Self {
        match action {
            ActionKind::Create => Operation::Create,
            ActionKind::Update => Operation::Update,
            ActionKind::Replace => Operation::Replace,
            ActionKind::Delete => Operation::Delete,
            ActionKind::Noop => Operation::Noop,
        }
    }
}

impl fmt::Display for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Operation::Create => "create",
            Operation::Update => "update",
            Operation::Replace => "replace",
            Operation::Delete => "delete",
            Operation::Noop => "noop",
            Operation::Import => "import",
            Operation::Refresh => "refresh",
        })
    }
}

/// Final outcome for one resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceResult {
    Created,
    /// Updated in place (`apply`), or the saved inputs/outputs were replaced by what the remote
    /// side reports (`refresh`).
    Updated,
    /// The old resource was deleted (or the delete failed and was logged) and a new one created.
    Replaced,
    /// Removed from state; the outcome says what happened on the remote side.
    Deleted(DeleteOutcome),
    Unchanged,
    /// `import`: found on the remote side and turned into a state entry.
    Imported,
    /// `import`: not there; the next deploy creates it.
    NotFound,
    /// The provider call failed. The previous state entry, if any, was kept.
    Failed(String),
    /// Not attempted; the string says why. The previous state entry, if any, was kept.
    Skipped(String),
}

impl ResourceResult {
    /// True when the remote side or the state entry was changed.
    pub fn is_change(&self) -> bool {
        matches!(
            self,
            ResourceResult::Created
                | ResourceResult::Updated
                | ResourceResult::Replaced
                | ResourceResult::Deleted(_)
                | ResourceResult::Imported
        )
    }

    pub fn is_failure(&self) -> bool {
        matches!(self, ResourceResult::Failed(_))
    }
}

impl fmt::Display for ResourceResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ResourceResult::Created => f.write_str("created"),
            ResourceResult::Updated => f.write_str("updated"),
            ResourceResult::Replaced => f.write_str("replaced"),
            ResourceResult::Deleted(DeleteOutcome::Deleted) => f.write_str("deleted"),
            ResourceResult::Deleted(DeleteOutcome::Retired(what)) => write!(f, "retired: {what}"),
            ResourceResult::Deleted(DeleteOutcome::Forgotten(why)) => {
                write!(f, "forgotten: {why}")
            }
            ResourceResult::Unchanged => f.write_str("unchanged"),
            ResourceResult::Imported => f.write_str("imported"),
            ResourceResult::NotFound => f.write_str("not found"),
            ResourceResult::Failed(error) => write!(f, "failed: {error}"),
            ResourceResult::Skipped(reason) => write!(f, "skipped: {reason}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceReport {
    pub id: ResourceId,
    pub kind: String,
    /// What was attempted. For a skipped resource: what the offline plan intended.
    pub operation: Operation,
    pub result: ResourceResult,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReportCounts {
    pub created: usize,
    pub updated: usize,
    pub replaced: usize,
    pub deleted: usize,
    pub unchanged: usize,
    pub failed: usize,
    pub skipped: usize,
}

/// Result of `apply`, `destroy` or `refresh`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyReport {
    /// One entry per resource, in execution order.
    pub results: Vec<ResourceReport>,
    /// Set when the run could not start at all (the desired graph is invalid; nothing was
    /// changed in that case), or when the observer asked it to stop
    /// ([`ApplyObserver::stop_requested`](crate::ApplyObserver::stop_requested)): then this is
    /// the reason, and every resource that was not reached is `Skipped` with the same reason.
    pub error: Option<String>,
}

impl ApplyReport {
    /// True when the run started, was not stopped, and no resource failed.
    pub fn succeeded(&self) -> bool {
        self.error.is_none() && !self.results.iter().any(|r| r.result.is_failure())
    }

    pub fn counts(&self) -> ReportCounts {
        let mut counts = ReportCounts::default();
        for report in &self.results {
            match report.result {
                ResourceResult::Created | ResourceResult::Imported => counts.created += 1,
                ResourceResult::Updated => counts.updated += 1,
                ResourceResult::Replaced => counts.replaced += 1,
                ResourceResult::Deleted(_) => counts.deleted += 1,
                ResourceResult::Unchanged | ResourceResult::NotFound => counts.unchanged += 1,
                ResourceResult::Failed(_) => counts.failed += 1,
                ResourceResult::Skipped(_) => counts.skipped += 1,
            }
        }
        counts
    }

    pub fn get(&self, id: &str) -> Option<&ResourceReport> {
        self.results.iter().find(|r| r.id == id)
    }

    /// The resources that were actually created, updated, replaced or deleted.
    pub fn changed(&self) -> impl Iterator<Item = &ResourceReport> {
        self.results.iter().filter(|r| r.result.is_change())
    }

    /// Ids of the resources that were actually created, updated, replaced or deleted, in
    /// execution order.
    pub fn changed_ids(&self) -> Vec<ResourceId> {
        self.changed().map(|r| r.id.clone()).collect()
    }

    /// True when a resource of this kind was actually created, updated, replaced or deleted.
    pub fn changed_kind(&self, kind: &str) -> bool {
        self.changed().any(|r| r.kind == kind)
    }

    /// The failed resources with their error text.
    pub fn failures(&self) -> impl Iterator<Item = (&ResourceReport, &str)> {
        self.results.iter().filter_map(|r| match &r.result {
            ResourceResult::Failed(error) => Some((r, error.as_str())),
            _ => None,
        })
    }
}
