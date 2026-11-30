//! Ctrl-C handling.
//!
//! While the engine is changing Roblox (`deploy`, `destroy`, `refresh`), an interrupt must not
//! drop the provider call that is in flight: the call may already have created something on
//! Roblox, and dropping it also drops the checkpoint that would have recorded it, so the next
//! deploy would create it a second time. Those commands *arm* the [`StopSignal`] for the length
//! of the engine run. The first Ctrl-C then only asks the run to stop: the observer reports it
//! through `stop_requested`, the engine finishes the operation in flight, skips the rest, and the
//! command saves the state and exits with 130. A second Ctrl-C, or one that arrives while
//! nothing is armed, aborts at once.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use neomantle_engine::{ApplyReport, ResourceResult};
use tokio::sync::mpsc;

use crate::context::count;

/// Printed at the first Ctrl-C of an armed run.
pub const STOPPING_MESSAGE: &str = "Interrupt received: finishing the current operation and \
     saving state. Press Ctrl-C again to abort immediately (state may be lost).";

/// The reason the engine is given, and with which it reports the resources it did not attempt.
pub const STOP_REASON: &str = "interrupted";

#[derive(Debug, Default)]
struct Flags {
    armed: AtomicBool,
    requested: AtomicBool,
}

/// Shared between the Ctrl-C handler and the observer of an engine run.
#[derive(Debug, Clone, Default)]
pub struct StopSignal {
    flags: Arc<Flags>,
}

impl StopSignal {
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes the first interrupt cooperative until the returned guard is dropped. Hold the guard
    /// from just before the engine run until the state is saved.
    pub fn arm(&self) -> Armed {
        self.flags.armed.store(true, Ordering::SeqCst);
        Armed {
            signal: self.clone(),
        }
    }

    pub fn is_armed(&self) -> bool {
        self.flags.armed.load(Ordering::SeqCst)
    }

    /// Asks the run to stop after the operation in flight.
    pub fn request(&self) {
        self.flags.requested.store(true, Ordering::SeqCst);
    }

    pub fn requested(&self) -> bool {
        self.flags.requested.load(Ordering::SeqCst)
    }

    /// What an observer returns from `stop_requested`.
    pub fn stop_reason(&self) -> Option<String> {
        self.requested().then(|| STOP_REASON.to_owned())
    }
}

/// See [`StopSignal::arm`].
#[derive(Debug)]
pub struct Armed {
    signal: StopSignal,
}

impl Drop for Armed {
    fn drop(&mut self) {
        self.signal.flags.armed.store(false, Ordering::SeqCst);
    }
}

/// The signal of this process: the one `main` drives and the commands arm.
pub fn signal() -> StopSignal {
    static SIGNAL: OnceLock<StopSignal> = OnceLock::new();
    SIGNAL.get_or_init(StopSignal::new).clone()
}

/// Starts listening for Ctrl-C; every one arrives on the returned channel. Must be called
/// inside the runtime. The listener is registered before this returns, so no interrupt is lost
/// between two reads of the channel. When it cannot be registered the channel never yields.
pub fn listen() -> mpsc::UnboundedReceiver<()> {
    let (sender, receiver) = mpsc::unbounded_channel();

    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::interrupt()) {
            Ok(mut interrupts) => {
                tokio::spawn(async move {
                    while interrupts.recv().await.is_some() {
                        if sender.send(()).is_err() {
                            break;
                        }
                    }
                });
            }
            Err(error) => log::debug!("cannot listen for interrupts: {error}"),
        }
    }

    #[cfg(windows)]
    {
        match tokio::signal::windows::ctrl_c() {
            Ok(mut interrupts) => {
                tokio::spawn(async move {
                    while interrupts.recv().await.is_some() {
                        if sender.send(()).is_err() {
                            break;
                        }
                    }
                });
            }
            Err(error) => log::debug!("cannot listen for interrupts: {error}"),
        }
    }

    #[cfg(not(any(unix, windows)))]
    {
        tokio::spawn(async move {
            while tokio::signal::ctrl_c().await.is_ok() {
                if sender.send(()).is_err() {
                    break;
                }
            }
        });
    }

    receiver
}

/// How a command ended under [`drive`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended<T> {
    /// The command ran to its end (possibly cut short cooperatively; it knows and says so).
    Finished(T),
    /// The command was abandoned where it stood. `in_flight` is true when that happened during
    /// an armed engine run, so an operation may have been cut off.
    Aborted { in_flight: bool },
}

/// Runs `command` to its end, unless an interrupt aborts it.
///
/// The first interrupt that arrives while `signal` is armed only sets the stop request and calls
/// `announce`; the command keeps running and is expected to wind down by itself. Any other
/// interrupt returns [`Ended::Aborted`] without polling the command again; the caller drops it.
pub async fn drive<T>(
    command: impl Future<Output = T>,
    signal: &StopSignal,
    interrupts: &mut mpsc::UnboundedReceiver<()>,
    mut announce: impl FnMut(),
) -> Ended<T> {
    tokio::pin!(command);
    let mut listening = true;
    loop {
        tokio::select! {
            // An interrupt that is already there wins over a command that is also ready only
            // by a hair; either order is correct, a fixed one is testable.
            biased;
            interrupt = interrupts.recv(), if listening => match interrupt {
                None => listening = false,
                Some(()) if signal.is_armed() && !signal.requested() => {
                    signal.request();
                    announce();
                }
                Some(()) => return Ended::Aborted { in_flight: signal.is_armed() },
            },
            result = &mut command => return Ended::Finished(result),
        }
    }
}

/// The resources an engine run did not attempt because it was asked to stop.
pub fn skipped_by_stop(report: &ApplyReport) -> Vec<&str> {
    report
        .results
        .iter()
        .filter(|r| matches!(&r.result, ResourceResult::Skipped(reason) if reason == STOP_REASON))
        .map(|r| r.id.as_str())
        .collect()
}

/// Whether the engine stopped this run because of the interrupt. (It records the reason it was
/// given as the report's error and as the skip reason of everything it did not reach.)
pub fn stopped(report: &ApplyReport) -> bool {
    report.error.as_deref() == Some(STOP_REASON) || !skipped_by_stop(report).is_empty()
}

/// What to print after a run that was cut short; `None` when the interrupt (if any) came too
/// late to stop anything. `again` is the command that continues, e.g. `neomantle deploy`.
pub fn interrupted_note(report: &ApplyReport, again: &str) -> Option<String> {
    if !stopped(report) {
        return None;
    }
    let skipped = skipped_by_stop(report);
    if skipped.is_empty() {
        return Some(format!(
            "Interrupted. Everything that had finished is recorded in the state; run `{again}` \
             again to continue."
        ));
    }
    Some(format!(
        "Interrupted: {} not attempted ({}). Everything that had finished is recorded in the \
         state; run `{again}` again to continue.",
        if skipped.len() == 1 {
            "1 resource was".to_owned()
        } else {
            format!("{} were", count(skipped.len(), "resource"))
        },
        skipped.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use neomantle_core::{
        AuthRequirement, DeleteOutcome, DependencyOutputs, ImportHints, Provider, ProviderResult,
        RemoteResource, ResourceSpec, ResourceState,
    };
    use neomantle_engine::{
        apply, destroy, refresh, LocalBackend, Operation, ResourceReport, StateFile, StateSession,
    };
    use serde_json::{json, Value};
    use tokio::sync::oneshot;

    use super::*;
    use crate::commands::{engine_outcome, Outcome};
    use crate::progress::Progress;

    /// Stands in for an engine run: one operation in flight until `release` fires, then it
    /// checks the stop request the way the engine does before the next operation.
    async fn run_like_the_engine(signal: StopSignal, release: oneshot::Receiver<()>) -> String {
        let _armed = signal.arm();
        release.await.expect("released");
        // The checkpoint of the operation that was in flight happens here.
        match signal.stop_reason() {
            Some(reason) => format!("first operation saved, rest skipped ({reason})"),
            None => "everything done".to_owned(),
        }
    }

    #[tokio::test]
    async fn the_first_interrupt_of_an_armed_run_lets_the_operation_finish() {
        let signal = StopSignal::new();
        let (interrupt, mut interrupts) = mpsc::unbounded_channel();
        let (release, released) = oneshot::channel();
        let announced = AtomicUsize::new(0);

        let command = run_like_the_engine(signal.clone(), released);
        let driver = drive(command, &signal, &mut interrupts, || {
            announced.fetch_add(1, Ordering::SeqCst);
        });
        tokio::pin!(driver);

        // Nothing has happened yet: the command is in flight.
        assert!(futures_poll_once(driver.as_mut()).await.is_none());
        assert!(signal.is_armed());
        assert!(!signal.requested());

        // Ctrl-C: the command is not dropped, only asked to stop.
        interrupt.send(()).unwrap();
        assert!(futures_poll_once(driver.as_mut()).await.is_none());
        assert!(signal.requested());
        assert_eq!(announced.load(Ordering::SeqCst), 1);

        // The operation in flight completes and the command ends by itself.
        release.send(()).unwrap();
        assert_eq!(
            driver.await,
            Ended::Finished("first operation saved, rest skipped (interrupted)".to_owned())
        );
        assert!(!signal.is_armed(), "the guard disarms when the run is over");
    }

    #[tokio::test]
    async fn a_second_interrupt_aborts() {
        let signal = StopSignal::new();
        let (interrupt, mut interrupts) = mpsc::unbounded_channel();
        let (_release, released) = oneshot::channel::<()>();
        let announced = AtomicUsize::new(0);
        interrupt.send(()).unwrap();
        interrupt.send(()).unwrap();

        let command = async {
            let _armed = signal.arm();
            released.await.ok();
        };
        // Arm before the interrupts are read, as a command deep in its engine run would be.
        let armed = signal.arm();
        let ended = drive(command, &signal, &mut interrupts, || {
            announced.fetch_add(1, Ordering::SeqCst);
        })
        .await;
        assert_eq!(ended, Ended::Aborted { in_flight: true });
        assert_eq!(announced.load(Ordering::SeqCst), 1);
        drop(armed);
    }

    #[tokio::test]
    async fn an_interrupt_outside_an_engine_run_aborts_at_once() {
        let signal = StopSignal::new();
        let (interrupt, mut interrupts) = mpsc::unbounded_channel();
        interrupt.send(()).unwrap();
        let ended = drive(
            std::future::pending::<()>(),
            &signal,
            &mut interrupts,
            || panic!("nothing to announce"),
        )
        .await;
        assert_eq!(ended, Ended::Aborted { in_flight: false });
        assert!(!signal.requested());
    }

    #[tokio::test]
    async fn without_interrupts_the_command_just_runs() {
        let signal = StopSignal::new();
        // A listener that could not be installed: the channel is closed from the start.
        let (interrupt, mut interrupts) = mpsc::unbounded_channel();
        drop(interrupt);
        let ended = drive(
            async {
                tokio::task::yield_now().await;
                7
            },
            &signal,
            &mut interrupts,
            || panic!("nothing to announce"),
        )
        .await;
        assert_eq!(ended, Ended::Finished(7));
    }

    /// Polls a future once without waiting for it.
    async fn futures_poll_once<F: Future + Unpin>(mut future: F) -> Option<F::Output> {
        tokio::select! {
            biased;
            output = &mut future => Some(output),
            () = std::future::ready(()) => None,
        }
    }

    fn report(results: &[(&str, ResourceResult)]) -> ApplyReport {
        ApplyReport {
            results: results
                .iter()
                .map(|(id, result)| ResourceReport {
                    id: (*id).to_owned(),
                    kind: "thing".to_owned(),
                    operation: Operation::Create,
                    result: result.clone(),
                })
                .collect(),
            ..ApplyReport::default()
        }
    }

    #[test]
    fn the_note_lists_what_the_stop_skipped_and_nothing_else() {
        let skipped = || ResourceResult::Skipped(STOP_REASON.to_owned());
        let cut_short = report(&[
            ("badge_a", ResourceResult::Created),
            ("badge_b", skipped()),
            (
                "badge_c",
                ResourceResult::Skipped("dependency failed".to_owned()),
            ),
            ("badge_d", skipped()),
        ]);
        assert_eq!(skipped_by_stop(&cut_short), vec!["badge_b", "badge_d"]);
        assert_eq!(
            interrupted_note(&cut_short, "neomantle deploy").as_deref(),
            Some(
                "Interrupted: 2 resources were not attempted (badge_b, badge_d). Everything that \
                 had finished is recorded in the state; run `neomantle deploy` again to continue."
            )
        );
        let one = report(&[("badge_b", skipped())]);
        assert!(interrupted_note(&one, "neomantle destroy")
            .unwrap()
            .starts_with("Interrupted: 1 resource was not attempted (badge_b)."));

        // The interrupt came during the last operation: nothing was cut short.
        let complete = report(&[("badge_a", ResourceResult::Created)]);
        assert_eq!(interrupted_note(&complete, "neomantle deploy"), None);
        assert!(!stopped(&complete));
    }

    /// Creates, updates and deletes anything. The `interrupt_during`-th operation "receives
    /// Ctrl-C" while it is in flight.
    struct FakeProvider {
        stop: StopSignal,
        interrupt_during: usize,
        operations: AtomicUsize,
    }

    impl FakeProvider {
        fn new(stop: &StopSignal, interrupt_during: usize) -> Self {
            FakeProvider {
                stop: stop.clone(),
                interrupt_during,
                operations: AtomicUsize::new(0),
            }
        }

        fn operation(&self) {
            if self.operations.fetch_add(1, Ordering::SeqCst) + 1 == self.interrupt_during {
                self.stop.request();
            }
        }
    }

    #[async_trait::async_trait]
    impl Provider for FakeProvider {
        fn requires_replace(&self, _: &str, _: &Value, _: &Value) -> bool {
            false
        }

        fn replace_on_dependency_change(
            &self,
            _: &str,
            _: &str,
            _: Option<&Value>,
            _: Option<&Value>,
        ) -> bool {
            false
        }

        fn auth_requirement(&self, _: &ResourceSpec) -> AuthRequirement {
            AuthRequirement::None
        }

        fn delete_auth_requirement(&self, _: &ResourceState) -> AuthRequirement {
            AuthRequirement::None
        }

        async fn create(
            &self,
            spec: &ResourceSpec,
            _: &DependencyOutputs,
        ) -> ProviderResult<Value> {
            self.operation();
            Ok(json!({ "remoteId": format!("new-{}", spec.id) }))
        }

        async fn update(
            &self,
            _: &ResourceSpec,
            prev: &ResourceState,
            _: &DependencyOutputs,
        ) -> ProviderResult<Value> {
            self.operation();
            Ok(prev.outputs.clone())
        }

        async fn delete(
            &self,
            _: &ResourceState,
            _: &DependencyOutputs,
        ) -> ProviderResult<DeleteOutcome> {
            self.operation();
            Ok(DeleteOutcome::Deleted)
        }

        async fn discover(
            &self,
            _: &ResourceSpec,
            _: &DependencyOutputs,
            _: &ImportHints,
        ) -> ProviderResult<Option<RemoteResource>> {
            Ok(None)
        }

        async fn read(
            &self,
            state: &ResourceState,
            _: &DependencyOutputs,
        ) -> ProviderResult<Option<RemoteResource>> {
            self.operation();
            Ok(Some(RemoteResource {
                inputs: state.inputs.clone(),
                outputs: state.outputs.clone(),
            }))
        }
    }

    fn badge(label: &str) -> ResourceSpec {
        serde_json::from_value(json!({
            "id": format!("badge_{label}"),
            "kind": "badge",
            "inputs": {"name": label},
        }))
        .unwrap()
    }

    fn saved_ids(dir: &std::path::Path) -> Vec<String> {
        let text = std::fs::read_to_string(dir.join(".neomantle-state.yml")).expect("a state file");
        let file = StateFile::from_yaml(&text).expect("a valid state file");
        let mut ids: Vec<String> = file
            .resources("staging")
            .iter()
            .map(|r| r.id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// The whole path of an interrupted `deploy`, with the real engine and a real state file:
    /// the badge whose creation was in flight when Ctrl-C arrived is in the saved state (so the
    /// next deploy does not create, and pay for, a second one), nothing after it was started,
    /// and the command ends as interrupted.
    #[tokio::test]
    async fn an_interrupted_apply_records_the_operation_in_flight_and_skips_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let desired = vec![badge("a"), badge("b"), badge("c")];
        let stop = StopSignal::new();
        let provider = FakeProvider::new(&stop, 2);

        let backend = Box::new(LocalBackend::new(dir.path(), None));
        let mut session = StateSession::open(backend, "staging").await.unwrap();
        let mut resources = session.resources();
        let mut progress = Progress::with_stop(stop.clone());
        let armed = stop.arm();
        let report = apply(
            &desired,
            &mut resources,
            &provider,
            &mut session.observe(&mut progress),
        )
        .await;
        session.finish().await.unwrap();
        drop(armed);

        assert_eq!(
            report.get("badge_a").unwrap().result,
            ResourceResult::Created
        );
        assert_eq!(
            report.get("badge_b").unwrap().result,
            ResourceResult::Created
        );
        assert_eq!(
            report.get("badge_c").unwrap().result,
            ResourceResult::Skipped(STOP_REASON.to_owned())
        );
        assert_eq!(provider.operations.load(Ordering::SeqCst), 2);
        assert_eq!(saved_ids(dir.path()), vec!["badge_a", "badge_b"]);

        assert!(!report.succeeded());
        assert!(stopped(&report));
        assert_eq!(skipped_by_stop(&report), vec!["badge_c"]);
        assert_eq!(
            engine_outcome(report.succeeded(), true, &report, "neomantle deploy"),
            Outcome::Interrupted
        );

        // Running it again finishes the job without touching what exists.
        drop(session);
        let stop = StopSignal::new();
        let provider = FakeProvider::new(&stop, usize::MAX);
        let backend = Box::new(LocalBackend::new(dir.path(), None));
        let mut session = StateSession::open(backend, "staging").await.unwrap();
        let mut resources = session.resources();
        let mut progress = Progress::with_stop(stop);
        let report = apply(
            &desired,
            &mut resources,
            &provider,
            &mut session.observe(&mut progress),
        )
        .await;
        session.finish().await.unwrap();
        assert!(report.succeeded());
        assert!(!stopped(&report));
        assert_eq!(provider.operations.load(Ordering::SeqCst), 1);
        assert_eq!(saved_ids(dir.path()), vec!["badge_a", "badge_b", "badge_c"]);
    }

    #[tokio::test]
    async fn destroy_and_refresh_stop_the_same_way() {
        let dir = tempfile::tempdir().unwrap();
        let desired = vec![badge("a"), badge("b"), badge("c")];
        let never = StopSignal::new();
        let backend = Box::new(LocalBackend::new(dir.path(), None));
        let mut session = StateSession::open(backend, "staging").await.unwrap();
        let mut resources = session.resources();
        let report = apply(
            &desired,
            &mut resources,
            &FakeProvider::new(&never, usize::MAX),
            &mut session.observe(&mut Progress::with_stop(never.clone())),
        )
        .await;
        assert!(report.succeeded());

        // refresh: the read in flight completes, the other two are not started.
        let stop = StopSignal::new();
        let provider = FakeProvider::new(&stop, 1);
        let report = refresh(
            &mut resources,
            &provider,
            &mut session.observe(&mut Progress::with_stop(stop.clone())),
        )
        .await;
        assert_eq!(provider.operations.load(Ordering::SeqCst), 1);
        assert_eq!(skipped_by_stop(&report).len(), 2);
        assert!(stopped(&report));
        assert_eq!(resources.len(), 3, "a stopped refresh forgets nothing");

        // destroy: one delete happens and is saved, two entries stay for the next run.
        let stop = StopSignal::new();
        let provider = FakeProvider::new(&stop, 1);
        let report = destroy(
            &mut resources,
            &provider,
            &mut session.observe(&mut Progress::with_stop(stop.clone())),
        )
        .await;
        session.finish().await.unwrap();
        assert_eq!(provider.operations.load(Ordering::SeqCst), 1);
        assert_eq!(skipped_by_stop(&report).len(), 2);
        assert_eq!(resources.len(), 2);
        assert_eq!(saved_ids(dir.path()).len(), 2);
        assert_eq!(
            engine_outcome(report.succeeded(), true, &report, "neomantle destroy"),
            Outcome::Interrupted
        );
    }
}
