//! One module per subcommand.

use neomantle_engine::{ApplyReport, StateSession};

use crate::cli::{Cli, Command};
use crate::{interrupt, term};

mod codegen;
mod deploy;
mod destroy;
mod doctor;
mod import;
mod outputs;
mod plan;
mod refresh;
mod restart;
mod schema;
mod state;

/// How a command ended when it did not end with an error. A `Failure` has already been
/// reported; both it and an error exit with code 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Failure,
    /// Ctrl-C cut an engine run short: the operation in flight was finished, the rest skipped,
    /// and the state saved. Already reported; exits with code 130.
    Interrupted,
}

impl Outcome {
    pub fn from_success(success: bool) -> Self {
        if success {
            Outcome::Success
        } else {
            Outcome::Failure
        }
    }
}

/// Ends a session after an engine run: the last save attempt. Returns whether the backend holds
/// the final state.
///
/// A failure is reported here, as the engine words it: its error names the recovery file the
/// state was written to instead and says how to restore it. Nothing is added to that, least of
/// all the advice to rebuild the state with `import --force`, which forgets everything an
/// import cannot find on Roblox.
pub async fn finish_session(session: &mut StateSession) -> bool {
    match session.finish().await {
        Ok(()) => true,
        Err(error) => {
            term::error(&error.to_string());
            false
        }
    }
}

/// The outcome of a command built around one engine run. A state that was not saved is a
/// failure whatever else happened; a run that Ctrl-C cut short says what it left out (`again`
/// is the command that continues it) and ends as [`Outcome::Interrupted`].
pub fn engine_outcome(succeeded: bool, saved: bool, report: &ApplyReport, again: &str) -> Outcome {
    let interrupted = interrupt::interrupted_note(report, again);
    if let Some(note) = &interrupted {
        term::note(note);
    }
    if !saved {
        Outcome::Failure
    } else if interrupted.is_some() {
        Outcome::Interrupted
    } else {
        Outcome::from_success(succeeded)
    }
}

pub async fn run(cli: &Cli) -> anyhow::Result<Outcome> {
    match &cli.command {
        Command::Deploy(args) => deploy::run(args).await,
        Command::Plan(args) => plan::run(args).await,
        Command::Destroy(args) => destroy::run(args).await,
        Command::Import(args) => import::run(args).await,
        Command::Refresh(args) => refresh::run(args).await,
        Command::Outputs(args) => outputs::run(args).await,
        Command::Codegen(args) => codegen::run(args).await,
        Command::Doctor(args) => doctor::run(args).await,
        Command::Restart(args) => restart::run(args).await,
        Command::State(args) => state::run(args).await,
        Command::Schema => schema::run(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use neomantle_engine::{
        Operation, ResourceReport, ResourceResult, StateBackend, StateError, StateFile,
    };

    use super::*;

    /// `.neomantle-state.recovery.yml`: where the engine writes a state it could not save.
    const RECOVERY_FILE_NAME: &str = ".neomantle-state.recovery.yml";

    fn report(results: &[ResourceResult]) -> ApplyReport {
        ApplyReport {
            results: results
                .iter()
                .enumerate()
                .map(|(i, result)| ResourceReport {
                    id: format!("thing_{i}"),
                    kind: "thing".to_owned(),
                    operation: Operation::Create,
                    result: result.clone(),
                })
                .collect(),
            ..ApplyReport::default()
        }
    }

    #[test]
    fn an_unsaved_state_fails_and_an_interrupted_run_exits_as_interrupted() {
        let done = report(&[ResourceResult::Created]);
        let cut_short = report(&[
            ResourceResult::Created,
            ResourceResult::Skipped(interrupt::STOP_REASON.to_owned()),
        ]);
        assert_eq!(engine_outcome(true, true, &done, "x"), Outcome::Success);
        assert_eq!(engine_outcome(false, true, &done, "x"), Outcome::Failure);
        assert_eq!(engine_outcome(true, false, &done, "x"), Outcome::Failure);
        // The engine does not count a stopped run as succeeded; either way it is "interrupted".
        assert_eq!(
            engine_outcome(false, true, &cut_short, "x"),
            Outcome::Interrupted
        );
        // Not saved is worse than interrupted: exit 1, with the engine's recovery instructions.
        assert_eq!(
            engine_outcome(false, false, &cut_short, "x"),
            Outcome::Failure
        );
    }

    /// A store that can be read and never written.
    struct ReadOnlyBackend {
        recovery_dir: PathBuf,
    }

    #[async_trait::async_trait]
    impl StateBackend for ReadOnlyBackend {
        async fn load(&self) -> Result<Option<StateFile>, StateError> {
            Ok(None)
        }

        async fn save(&self, _: &StateFile) -> Result<(), StateError> {
            Err(StateError::Remote {
                location: self.location(),
                message: "HTTP 507 the disk is full".to_owned(),
            })
        }

        fn location(&self) -> String {
            "s3://states/game.neomantle-state.yml".to_owned()
        }

        fn recovery_dir(&self) -> Option<PathBuf> {
            Some(self.recovery_dir.clone())
        }
    }

    #[tokio::test]
    async fn a_failed_final_save_fails_the_command_and_leaves_a_recovery_file() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Box::new(ReadOnlyBackend {
            recovery_dir: dir.path().to_owned(),
        });
        let mut session = StateSession::with_file(backend, StateFile::new(), "staging");
        let created = crate::context::test_support::state(
            "badge_welcome",
            "badge",
            serde_json::json!({"name": "Welcome"}),
            serde_json::json!({"badgeId": 2124}),
        );
        // The badge exists on Roblox now; its checkpoint cannot be saved.
        session.checkpoint(std::slice::from_ref(&created)).await;

        // What the user is told is the engine's error: where the state went and how to restore
        // it. In particular not `import --force`, which would forget what it cannot find.
        let error = session.finish().await.unwrap_err().to_string();
        assert!(error.contains("the disk is full"), "{error}");
        assert!(error.contains(RECOVERY_FILE_NAME), "{error}");
        assert!(error.contains("Restore it"), "{error}");
        assert!(!error.contains("import"), "{error}");

        assert!(!finish_session(&mut session).await);
        // The recovery file it names is there and holds the badge.
        let recovery = std::fs::read_to_string(dir.path().join(RECOVERY_FILE_NAME)).unwrap();
        let recovered = StateFile::from_yaml(&recovery).unwrap();
        assert_eq!(recovered.resources("staging"), &[created]);

        // And the command fails, whatever the run itself reported.
        let done = report(&[ResourceResult::Created]);
        assert_eq!(
            engine_outcome(true, false, &done, "neomantle deploy"),
            Outcome::Failure
        );
    }
}
