//! Ties a backend, the loaded state file and one environment together for the length of a
//! command, and saves at every engine checkpoint.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use neomantle_core::ResourceState;

use super::{StateBackend, StateError, StateFile};
use crate::observer::{ApplyObserver, OperationEvent};
use crate::report::ResourceResult;

/// The file a session writes the state to when the backend cannot be saved to any more.
pub const RECOVERY_FILE_NAME: &str = ".neomantle-state.recovery.yml";

/// The state of one environment, open for a mutating command.
///
/// ```no_run
/// # use neomantle_core::{Provider, ResourceSpec};
/// # use neomantle_engine::{apply, LocalBackend, NoopObserver, StateError, StateSession};
/// # async fn deploy(desired: &[ResourceSpec], provider: &dyn Provider) -> Result<(), StateError> {
/// let backend = Box::new(LocalBackend::new("path/to/project", None));
/// let mut session = StateSession::open(backend, "staging").await?;
/// let mut resources = session.resources();
/// let mut progress = NoopObserver; // whatever prints progress
/// let report = apply(
///     desired,
///     &mut resources,
///     provider,
///     &mut session.observe(&mut progress),
/// )
/// .await;
/// session.finish().await?; // surfaces a save that could not be completed
/// # let _ = report;
/// # Ok(())
/// # }
/// ```
///
/// Every save reads the state again and replaces only this session's environment in it
/// ([`StateBackend::save_environment`]), so runs for other environments that share the file
/// keep what they saved in the meantime.
///
/// A checkpoint whose save fails stops the run: from then on the session's
/// [`stop_requested`](ApplyObserver::stop_requested) gives the reason, so the engine starts
/// nothing further that it could not record. The state in memory stays the truth.
/// [`finish`](Self::finish) tries once more to save it, and if that fails too writes it to a
/// recovery file and says where.
pub struct StateSession {
    backend: Box<dyn StateBackend>,
    file: StateFile,
    environment: String,
    /// True while the backend does not hold the latest state (the most recent save failed).
    unsaved: bool,
    failed_saves: usize,
    /// The error of the first checkpoint that could not be saved.
    save_failure: Option<String>,
    recovery_dir: Option<PathBuf>,
}

impl StateSession {
    /// Locks the backend, loads the state (a backend with no state yet gives an empty one) and
    /// makes sure, before returning, that the state can be written: see
    /// [`StateBackend::open_for_writing`]. A backend that cannot be written to fails here,
    /// before the command has changed anything.
    pub async fn open(
        backend: Box<dyn StateBackend>,
        environment: impl Into<String>,
    ) -> Result<Self, StateError> {
        let file = backend.open_for_writing().await?;
        Ok(Self::with_file(backend, file, environment))
    }

    /// Wraps a state file that was loaded (or built) elsewhere. Does not lock, and does not
    /// check that the backend can be written to.
    pub fn with_file(
        backend: Box<dyn StateBackend>,
        file: StateFile,
        environment: impl Into<String>,
    ) -> Self {
        StateSession {
            backend,
            file,
            environment: environment.into(),
            unsaved: false,
            failed_saves: 0,
            save_failure: None,
            recovery_dir: None,
        }
    }

    /// Sets the directory the recovery file goes to (normally the project directory). Without
    /// this it is the backend's [`recovery_dir`](StateBackend::recovery_dir), which the local
    /// backend sets to the directory of the state file, and failing that the current directory.
    pub fn with_recovery_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.recovery_dir = Some(dir.into());
        self
    }

    pub fn environment(&self) -> &str {
        &self.environment
    }

    /// The whole file, including the other environments as they were when this session last
    /// read them (when it was opened, or at its last successful save).
    pub fn file(&self) -> &StateFile {
        &self.file
    }

    pub fn backend(&self) -> &dyn StateBackend {
        self.backend.as_ref()
    }

    /// A copy of this environment's resources, to hand to the engine.
    pub fn resources(&self) -> Vec<ResourceState> {
        self.file.resources(&self.environment).to_vec()
    }

    /// Records `resources` as this environment's state and saves. Saves are strictly one after
    /// another. A failure never propagates into the operation that was just completed; it is
    /// logged, kept for [`finish`](Self::finish), and from then on reported by
    /// [`stop_reason`](Self::stop_reason) so that the run stops.
    pub async fn checkpoint(&mut self, resources: &[ResourceState]) {
        if let Err(error) = self.save(resources).await {
            log::error!(
                "could not save the state to {}: {error}",
                self.backend.location()
            );
            self.failed_saves += 1;
            self.save_failure.get_or_insert_with(|| error.to_string());
        }
    }

    /// Like [`checkpoint`](Self::checkpoint), but returns the error instead of turning it into
    /// a reason to stop. For commands that save once, such as `import`.
    pub async fn save(&mut self, resources: &[ResourceState]) -> Result<(), StateError> {
        self.file
            .set_resources(&self.environment, resources.to_vec());
        self.write().await
    }

    /// Saves this environment as the in-memory file has it, and takes over what the backend
    /// then holds for the other environments.
    async fn write(&mut self) -> Result<(), StateError> {
        self.unsaved = true;
        let written = self
            .backend
            .save_environment(&self.environment, self.file.resources(&self.environment))
            .await?;
        self.file = written;
        self.unsaved = false;
        Ok(())
    }

    /// True while the latest state has not reached the backend.
    pub fn has_unsaved_changes(&self) -> bool {
        self.unsaved
    }

    /// How many checkpoint saves failed so far, including ones a later save made up for.
    pub fn failed_saves(&self) -> usize {
        self.failed_saves
    }

    /// `Some` once a checkpoint could not be saved: the reason for which the run has to stop.
    /// This is what the session answers as an [`ApplyObserver`].
    pub fn stop_reason(&self) -> Option<String> {
        self.save_failure
            .as_ref()
            .map(|error| format!("the state could not be saved: {error}"))
    }

    /// Where the recovery file goes if it is needed.
    pub fn recovery_path(&self) -> PathBuf {
        self.recovery_dir
            .clone()
            .or_else(|| self.backend.recovery_dir())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."))
            .join(RECOVERY_FILE_NAME)
    }

    /// Call when the run is over. `Ok` means the backend holds the final state.
    ///
    /// If the latest state is not saved, the save is tried once more. If that fails too, the
    /// complete state as this session has it in memory is written to the recovery file
    /// (`.neomantle-state.recovery.yml`, see [`recovery_path`](Self::recovery_path); if that
    /// cannot be written, a file in the system's temporary directory) and the error
    /// ([`StateError::NotSaved`]) names the file and says how to restore it. Calling `finish`
    /// again tries the save again.
    pub async fn finish(&mut self) -> Result<(), StateError> {
        if !self.unsaved {
            return Ok(());
        }
        let Err(error) = self.write().await else {
            return Ok(());
        };
        let location = self.backend.location();
        let message = error.to_string();
        let recovery = self.recovery_path();
        let recovery_error = match write_recovery(&recovery, &self.file) {
            Ok(()) => {
                return Err(StateError::NotSaved {
                    location,
                    message,
                    recovery: recovery.display().to_string(),
                })
            }
            Err(recovery_error) => recovery_error,
        };
        // The directory that could not take the state file may not take this one either.
        let fallback = std::env::temp_dir().join(format!(
            "neomantle-state.recovery.{}.yml",
            std::process::id()
        ));
        match write_recovery(&fallback, &self.file) {
            Ok(()) => Err(StateError::NotSaved {
                location,
                message,
                recovery: fallback.display().to_string(),
            }),
            Err(_) => Err(StateError::NotSavedAnywhere {
                location,
                message,
                recovery: recovery.display().to_string(),
                recovery_error,
            }),
        }
    }

    /// An observer that forwards progress events to `inner` and saves at every checkpoint
    /// (`inner` sees the checkpoint too, after the save). It asks the run to stop when a save
    /// failed, and otherwise when `inner` does.
    pub fn observe<'a>(&'a mut self, inner: &'a mut dyn ApplyObserver) -> SessionObserver<'a> {
        SessionObserver {
            session: self,
            inner,
        }
    }
}

fn write_recovery(path: &Path, file: &StateFile) -> Result<(), String> {
    let yaml = file.to_yaml().map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    std::fs::write(path, yaml).map_err(|e| e.to_string())
}

/// Saves at every checkpoint, and asks the run to stop once a save has failed. Use this when no
/// progress reporting is needed; otherwise see [`StateSession::observe`].
#[async_trait]
impl ApplyObserver for StateSession {
    async fn checkpoint(&mut self, resources: &[ResourceState]) {
        StateSession::checkpoint(self, resources).await;
    }

    fn stop_requested(&mut self) -> Option<String> {
        self.stop_reason()
    }
}

/// See [`StateSession::observe`].
pub struct SessionObserver<'a> {
    session: &'a mut StateSession,
    inner: &'a mut dyn ApplyObserver,
}

#[async_trait]
impl ApplyObserver for SessionObserver<'_> {
    fn started(&mut self, event: &OperationEvent<'_>) {
        self.inner.started(event);
    }

    fn finished(&mut self, event: &OperationEvent<'_>, result: &ResourceResult) {
        self.inner.finished(event, result);
    }

    async fn checkpoint(&mut self, resources: &[ResourceState]) {
        self.session.checkpoint(resources).await;
        self.inner.checkpoint(resources).await;
    }

    fn stop_requested(&mut self) -> Option<String> {
        self.session
            .stop_reason()
            .or_else(|| self.inner.stop_requested())
    }
}
