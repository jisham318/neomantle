//! Errors of the engine itself (as opposed to per-resource failures, which are reported in the
//! [`ApplyReport`](crate::ApplyReport)).

use std::fmt;

use neomantle_core::{ProviderError, ResourceId};

/// A `dependsOn` / `orderAfter` entry that names a resource which is not in the desired graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingDependency {
    /// The resource that carries the reference.
    pub id: ResourceId,
    /// The id it refers to, which does not exist.
    pub missing: ResourceId,
    /// `"dependsOn"` or `"orderAfter"`.
    pub relation: &'static str,
}

impl fmt::Display for MissingDependency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({} {})", self.id, self.relation, self.missing)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// Two or more desired resources share an id.
    #[error("duplicate resource id(s) in the desired graph: {}", .ids.join(", "))]
    DuplicateIds { ids: Vec<ResourceId> },

    /// A desired resource refers to a dependency that is not in the desired graph.
    #[error("resource(s) refer to a dependency that does not exist: {}", join(.missing))]
    MissingDependencies { missing: Vec<MissingDependency> },

    /// The desired graph has a cycle. `ids` is the cycle in "depends on" direction, with the
    /// first id repeated at the end (`a -> b -> a`).
    #[error("dependency cycle between resources: {}", .ids.join(" -> "))]
    Cycle { ids: Vec<ResourceId> },

    /// `import`: looking a resource up failed (as opposed to "it does not exist"). The import is
    /// abandoned, because carrying on would make the next deploy create a duplicate.
    #[error("could not look up {id}: {message}")]
    Import {
        id: ResourceId,
        message: String,
        #[source]
        source: ProviderError,
    },
}

fn join(items: &[MissingDependency]) -> String {
    items
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Formats a provider error with its whole cause chain on one line.
pub(crate) fn provider_error_text(error: &ProviderError) -> String {
    format!("{error:#}")
}
