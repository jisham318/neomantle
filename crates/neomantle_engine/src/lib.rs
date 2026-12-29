//! Plan/apply engine and state storage. See docs/DESIGN.md section 7.
//!
//! The engine is generic over [`neomantle_core::Provider`] and knows nothing about what the
//! resources are: `inputs` and `outputs` are opaque JSON that it only compares and passes on.
//!
//! * [`plan`] decides offline what a deploy would do.
//! * [`apply`], [`destroy`], [`import`] and [`refresh`] do the work, reporting through an
//!   [`ApplyObserver`] and (except `import`) returning an [`ApplyReport`].
//! * [`state`] holds the state file format, the local and S3 backends, and [`StateSession`],
//!   which saves the state at every checkpoint of a run.

mod apply;
mod dependencies;
mod diff;
mod error;
mod graph;
mod observer;
mod plan;
mod report;
pub mod state;
mod sync;

pub use apply::{apply, apply_filtered, destroy};
pub use error::{EngineError, MissingDependency};
pub use observer::{ApplyObserver, NoopObserver, OperationEvent, RecordedEvent, RecordingObserver};
pub use plan::{plan, plan_filtered, ActionKind, FieldChange, Plan, PlanCounts, PlannedAction};
pub use report::{ApplyReport, Operation, ReportCounts, ResourceReport, ResourceResult};
pub use state::{
    EnvironmentState, LocalBackend, S3Backend, S3Config, S3Credentials, SessionObserver,
    StateBackend, StateError, StateFile, StateSession, RECOVERY_FILE_NAME, STATE_VERSION,
};
pub use sync::{import, refresh};
