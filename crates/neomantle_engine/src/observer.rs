//! Progress and checkpoint callbacks for engine runs.

use async_trait::async_trait;
use neomantle_core::{ResourceId, ResourceState};

use crate::report::{Operation, ResourceResult};

/// The resource an event is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OperationEvent<'a> {
    pub id: &'a str,
    pub kind: &'a str,
    pub operation: Operation,
}

/// Receives progress from `apply`, `destroy`, `import` and `refresh`, and can ask `apply`,
/// `destroy` and `refresh` to stop.
///
/// Every method has an empty default, so an implementation overrides only what it needs.
#[async_trait]
pub trait ApplyObserver: Send {
    /// A provider call for this resource is about to start. Not called for resources that turn
    /// out unchanged or are skipped.
    fn started(&mut self, event: &OperationEvent<'_>) {
        let _ = event;
    }

    /// The resource is done. Called exactly once per resource, including unchanged and skipped
    /// ones; `result` carries the delete outcome or the error text.
    fn finished(&mut self, event: &OperationEvent<'_>, result: &ResourceResult) {
        let _ = (event, result);
    }

    /// The state changed: `resources` is the complete, current list for the environment. Called
    /// after every successful create, update, delete and refresh, so that saving it here means a
    /// crash never loses a completed operation. Not called by `import`, whose result is only
    /// meaningful as a whole.
    async fn checkpoint(&mut self, resources: &[ResourceState]) {
        let _ = resources;
    }

    /// Asked by `apply`, `destroy` and `refresh` before they start on each resource (each delete
    /// included). `Some(reason)` stops the run cleanly: nothing further is started, every
    /// remaining resource is reported as `Skipped(reason)`, and the report's `error` is the
    /// reason. The operation that was in flight, and its checkpoint, have completed by then.
    ///
    /// This is how a first Ctrl-C becomes a clean stop, and how a run stops making remote
    /// changes once the state can no longer be saved. Once a reason was returned the method is
    /// not asked again in that run.
    fn stop_requested(&mut self) -> Option<String> {
        None
    }
}

/// Ignores everything.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopObserver;

#[async_trait]
impl ApplyObserver for NoopObserver {}

#[derive(Debug, Clone, PartialEq)]
pub enum RecordedEvent {
    Started {
        id: ResourceId,
        kind: String,
        operation: Operation,
    },
    Finished {
        id: ResourceId,
        kind: String,
        operation: Operation,
        result: ResourceResult,
    },
    Checkpoint(Vec<ResourceState>),
}

/// Keeps every event in memory, for tests.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecordingObserver {
    pub events: Vec<RecordedEvent>,
}

impl RecordingObserver {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every checkpointed state, oldest first.
    pub fn checkpoints(&self) -> Vec<&[ResourceState]> {
        self.events
            .iter()
            .filter_map(|event| match event {
                RecordedEvent::Checkpoint(resources) => Some(resources.as_slice()),
                _ => None,
            })
            .collect()
    }

    /// The most recently checkpointed state.
    pub fn last_checkpoint(&self) -> Option<&[ResourceState]> {
        self.checkpoints().last().copied()
    }

    /// `(id, operation)` of every `started` event, in order.
    pub fn started(&self) -> Vec<(&str, Operation)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                RecordedEvent::Started { id, operation, .. } => Some((id.as_str(), *operation)),
                _ => None,
            })
            .collect()
    }

    /// `(id, result)` of every `finished` event, in order.
    pub fn finished(&self) -> Vec<(&str, &ResourceResult)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                RecordedEvent::Finished { id, result, .. } => Some((id.as_str(), result)),
                _ => None,
            })
            .collect()
    }
}

#[async_trait]
impl ApplyObserver for RecordingObserver {
    fn started(&mut self, event: &OperationEvent<'_>) {
        self.events.push(RecordedEvent::Started {
            id: event.id.to_owned(),
            kind: event.kind.to_owned(),
            operation: event.operation,
        });
    }

    fn finished(&mut self, event: &OperationEvent<'_>, result: &ResourceResult) {
        self.events.push(RecordedEvent::Finished {
            id: event.id.to_owned(),
            kind: event.kind.to_owned(),
            operation: event.operation,
            result: result.clone(),
        });
    }

    async fn checkpoint(&mut self, resources: &[ResourceState]) {
        self.events
            .push(RecordedEvent::Checkpoint(resources.to_vec()));
    }
}
