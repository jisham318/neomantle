//! `StateSession`: saving the state at every checkpoint of a run.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::{
    applied, applied_against, created, entry, recorded_against, sorted, spec, FakeProvider, Op,
    StopAfter,
};
use neomantle_core::ResourceState;
use neomantle_engine::{
    apply, destroy, LocalBackend, Operation, RecordingObserver, ResourceResult, StateBackend,
    StateError, StateFile, StateSession, RECOVERY_FILE_NAME,
};
use pretty_assertions::assert_eq;
use serde_json::json;

/// Keeps what was saved in memory and fails the saves it was told to fail. Clones share
/// everything, so a test can keep one and hand the other to the session (or to a second
/// session, which then stands for another run against the same state).
///
/// It implements only what a backend has to: reading and writing the whole file. Saving one
/// environment goes through the trait's default, which reads and then writes.
#[derive(Clone, Default)]
struct MemoryBackend {
    saved: Arc<Mutex<Vec<StateFile>>>,
    attempts: Arc<AtomicUsize>,
    /// 1-based numbers of the save attempts that fail.
    failing: Vec<usize>,
    /// Every save from this attempt on fails.
    failing_from: Option<usize>,
    locks: Arc<AtomicUsize>,
}

impl MemoryBackend {
    fn last_saved(&self) -> StateFile {
        self.saved.lock().unwrap().last().cloned().unwrap()
    }

    fn attempts(&self) -> usize {
        self.attempts.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl StateBackend for MemoryBackend {
    async fn load(&self) -> Result<Option<StateFile>, StateError> {
        Ok(self.saved.lock().unwrap().last().cloned())
    }

    async fn save(&self, state: &StateFile) -> Result<(), StateError> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
        if self.failing.contains(&attempt) || self.failing_from.is_some_and(|from| attempt >= from)
        {
            return Err(StateError::Remote {
                location: "memory".to_owned(),
                message: format!("save {attempt} failed"),
            });
        }
        self.saved.lock().unwrap().push(state.clone());
        Ok(())
    }

    async fn lock(&self) -> Result<(), StateError> {
        self.locks.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn location(&self) -> String {
        "memory".to_owned()
    }
}

fn desired() -> Vec<neomantle_core::ResourceSpec> {
    vec![
        spec("experience_singleton", json!({"groupId": null}), &[]),
        spec(
            "place_start",
            json!({"isStart": true}),
            &["experience_singleton"],
        ),
        spec(
            "placeFile_start",
            json!({"fileHash": "h"}),
            &["place_start"],
        ),
        spec("badge_a", json!({"name": "A"}), &["experience_singleton"]),
    ]
}

fn on_disk(backend: &LocalBackend, environment: &str) -> Vec<ResourceState> {
    let text = std::fs::read_to_string(backend.path()).unwrap();
    StateFile::from_yaml(&text)
        .unwrap()
        .resources(environment)
        .to_vec()
}

fn file_names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_run_that_fails_midway_leaves_previous_state_plus_successes_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let specs = desired();

    // An earlier deploy of another environment, and of this one with an older badge.
    let old_badge = entry(
        "badge_a",
        json!({"name": "old"}),
        json!({"badgeId": 7}),
        &["experience_singleton"],
    );
    let experience = applied(&specs[0], json!({"universeId": 1}));
    let production = vec![entry(
        "experience_singleton",
        json!({}),
        json!({"universeId": 99}),
        &[],
    )];
    let mut file = StateFile::new();
    file.set_resources("staging", vec![old_badge.clone(), experience.clone()]);
    file.set_resources("production", production.clone());
    LocalBackend::new(dir.path(), None)
        .save(&file)
        .await
        .unwrap();

    let mut session = StateSession::open(Box::new(LocalBackend::new(dir.path(), None)), "staging")
        .await
        .unwrap();
    assert_eq!(session.environment(), "staging");
    let mut resources = session.resources();
    assert_eq!(resources, vec![old_badge.clone(), experience.clone()]);

    let provider = FakeProvider::new()
        .fail(Op::Create, "placeFile_start", "upload failed")
        .fail(Op::Update, "badge_a", "HTTP 500");
    let mut progress = RecordingObserver::new();
    let report = apply(
        &specs,
        &mut resources,
        &provider,
        &mut session.observe(&mut progress),
    )
    .await;

    // Resources failed, but nothing asked the run to stop.
    assert!(!report.succeeded());
    assert_eq!(report.error, None);
    // Nothing went wrong with saving, so finishing is clean ...
    assert_eq!(session.failed_saves(), 0);
    assert!(!session.has_unsaved_changes());
    assert_eq!(session.stop_reason(), None);
    session.finish().await.unwrap();
    drop(session);

    // ... and the file holds the previous state plus the one success, sorted by id.
    let reader = LocalBackend::new(dir.path(), None);
    let universe = [("experience_singleton", json!({"universeId": 1}))];
    let expected = vec![
        // The badge whose update failed: as it was, and now on record as current against
        // the experience outputs it was last known to be current against.
        recorded_against(old_badge, &universe),
        experience,
        // Saved with the experience outputs it was created under.
        applied_against(&specs[1], created("place_start", 1), &universe),
    ];
    assert!(expected[2].applied_dependencies.is_some());
    assert_eq!(on_disk(&reader, "staging"), expected);
    assert_eq!(sorted(resources), expected);
    // The other environment was carried along untouched.
    assert_eq!(on_disk(&reader, "production"), production);
    // The wrapped observer saw everything too.
    assert_eq!(progress.finished().len(), 4);
    assert_eq!(progress.checkpoints().len(), 1);
    // No temporary files and no recovery file. The lock file stays, and locks nobody out.
    assert_eq!(
        file_names(dir.path()),
        vec![".neomantle-state.lock", ".neomantle-state.yml"]
    );
    reader.lock().await.unwrap();
}

#[tokio::test]
async fn every_checkpoint_is_on_disk_before_the_next_operation_starts() {
    /// Reads the state file whenever a provider call starts.
    struct Peek<'a> {
        backend: &'a LocalBackend,
        seen: Vec<(String, Vec<String>)>,
    }
    #[async_trait]
    impl neomantle_engine::ApplyObserver for Peek<'_> {
        fn started(&mut self, event: &neomantle_engine::OperationEvent<'_>) {
            let ids = if self.backend.path().exists() {
                on_disk(self.backend, "dev")
                    .into_iter()
                    .map(|r| r.id)
                    .collect()
            } else {
                Vec::new()
            };
            self.seen.push((event.id.to_owned(), ids));
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let reader = LocalBackend::new(dir.path(), Some("game"));
    let mut session =
        StateSession::open(Box::new(LocalBackend::new(dir.path(), Some("game"))), "dev")
            .await
            .unwrap();
    let mut resources = session.resources();
    assert!(resources.is_empty());
    let mut peek = Peek {
        backend: &reader,
        seen: Vec::new(),
    };

    let provider = FakeProvider::new();
    let report = apply(
        &desired(),
        &mut resources,
        &provider,
        &mut session.observe(&mut peek),
    )
    .await;
    assert!(report.succeeded());

    let seen: Vec<(&str, Vec<&str>)> = peek
        .seen
        .iter()
        .map(|(id, ids)| (id.as_str(), ids.iter().map(String::as_str).collect()))
        .collect();
    assert_eq!(
        seen,
        vec![
            ("experience_singleton", vec![]),
            ("place_start", vec!["experience_singleton"]),
            (
                "placeFile_start",
                vec!["experience_singleton", "place_start"]
            ),
            (
                "badge_a",
                vec!["experience_singleton", "placeFile_start", "place_start"]
            ),
        ]
    );
    assert!(reader.path().ends_with("game.neomantle-state.yml"));
}

#[tokio::test]
async fn a_checkpoint_that_cannot_be_saved_stops_the_run() {
    // The save after the second create fails. (The later ones would work again.)
    let backend = MemoryBackend {
        failing: vec![2],
        ..MemoryBackend::default()
    };
    let mut session = StateSession::open(Box::new(backend.clone()), "dev")
        .await
        .unwrap();
    assert_eq!(backend.locks.load(Ordering::SeqCst), 1);
    let mut resources = session.resources();
    let provider = FakeProvider::new();
    let mut progress = RecordingObserver::new();

    let report = apply(
        &desired(),
        &mut resources,
        &provider,
        &mut session.observe(&mut progress),
    )
    .await;

    // Nothing further was changed remotely once the state could not be recorded.
    assert_eq!(
        provider.log(),
        vec!["create experience_singleton", "create place_start"]
    );
    let reason = "the state could not be saved: remote state memory: save 2 failed";
    assert!(!report.succeeded());
    assert_eq!(report.error.as_deref(), Some(reason));
    let stopped = ResourceResult::Skipped(reason.to_owned());
    assert_eq!(
        report
            .results
            .iter()
            .map(|r| (r.id.as_str(), r.operation, &r.result))
            .collect::<Vec<_>>(),
        vec![
            (
                "experience_singleton",
                Operation::Create,
                &ResourceResult::Created
            ),
            // The operation whose checkpoint failed did complete, and is reported so.
            ("place_start", Operation::Create, &ResourceResult::Created),
            ("placeFile_start", Operation::Create, &stopped),
            ("badge_a", Operation::Create, &stopped),
        ]
    );
    // The wrapped observer saw the skips and both checkpoints.
    assert_eq!(progress.finished().len(), 4);
    assert_eq!(progress.checkpoints().len(), 2);

    // The state in memory is the truth; the backend is one operation behind.
    assert_eq!(resources.len(), 2);
    assert_eq!(session.failed_saves(), 1);
    assert!(session.has_unsaved_changes());
    assert_eq!(session.stop_reason().as_deref(), Some(reason));
    assert_eq!(session.file().resources("dev"), &resources[..]);
    assert_eq!(backend.last_saved().resources("dev").len(), 1);

    // `finish` tries once more, and this time gets through.
    session.finish().await.unwrap();
    assert!(!session.has_unsaved_changes());
    assert_eq!(backend.attempts(), 3);
    assert_eq!(backend.last_saved().resources("dev"), &resources[..]);
    // Finishing again has nothing left to do.
    session.finish().await.unwrap();
    assert_eq!(backend.attempts(), 3);
}

#[tokio::test]
async fn state_that_cannot_be_saved_at_all_ends_up_in_a_recovery_file() {
    let recovery_dir = tempfile::tempdir().unwrap();
    // Another environment is in the state already; then the backend stops taking saves.
    let production = vec![entry("a_1", json!({}), json!({"p": 1}), &[])];
    let mut initial = StateFile::new();
    initial.set_resources("production", production.clone());
    let backend = MemoryBackend {
        saved: Arc::new(Mutex::new(vec![initial])),
        failing_from: Some(2),
        ..MemoryBackend::default()
    };
    let mut session = StateSession::open(Box::new(backend.clone()), "dev")
        .await
        .unwrap()
        .with_recovery_dir(recovery_dir.path());
    let recovery = recovery_dir.path().join(RECOVERY_FILE_NAME);
    assert_eq!(session.recovery_path(), recovery);
    assert_eq!(RECOVERY_FILE_NAME, ".neomantle-state.recovery.yml");
    let mut resources = session.resources();
    let provider = FakeProvider::new();

    let report = apply(&desired(), &mut resources, &provider, &mut session).await;

    assert_eq!(provider.calls().len(), 2);
    assert!(!report.succeeded());
    assert_eq!(report.counts().created, 2);
    assert_eq!(report.counts().skipped, 2);
    // Nothing is written to the recovery file as long as `finish` has not given up.
    assert!(!recovery.exists());

    let error = session.finish().await.unwrap_err();

    match &error {
        StateError::NotSaved {
            location,
            message,
            recovery: named,
        } => {
            assert_eq!(location, "memory");
            assert_eq!(message, "remote state memory: save 3 failed");
            assert_eq!(named, &recovery.display().to_string());
        }
        other => panic!("unexpected {other:?}"),
    }
    let text = error.to_string();
    assert!(text.contains(&recovery.display().to_string()), "{text}");
    assert!(text.contains("`neomantle state upload --force`"), "{text}");
    assert!(text.contains("copy it over the state file"), "{text}");
    assert!(session.has_unsaved_changes());

    // The recovery file is a complete state file: this run's two creations, and the other
    // environment as it was.
    let recovered = StateFile::from_yaml(&std::fs::read_to_string(&recovery).unwrap()).unwrap();
    assert_eq!(recovered.resources("dev"), &sorted(resources.clone())[..]);
    assert_eq!(recovered.resources("production"), &production[..]);
    assert_eq!(&recovered, session.file());
    // The backend still has what the last successful save left: one creation.
    assert_eq!(backend.last_saved().resources("dev").len(), 1);

    // Restoring it by hand is a plain upload of that file.
    let restored = MemoryBackend::default();
    restored.save(&recovered).await.unwrap();
    assert_eq!(restored.last_saved().resources("dev").len(), 2);
}

#[tokio::test]
async fn the_recovery_file_of_a_local_session_goes_next_to_the_state_file() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let session = StateSession::open(Box::new(LocalBackend::new(&project, Some("k"))), "dev")
        .await
        .unwrap();
    assert_eq!(session.recovery_path(), project.join(RECOVERY_FILE_NAME));

    // Without a backend that knows better, or a directory given: the current directory.
    let session =
        StateSession::with_file(Box::new(MemoryBackend::default()), StateFile::new(), "x");
    assert_eq!(
        session.recovery_path(),
        std::env::current_dir().unwrap().join(RECOVERY_FILE_NAME)
    );
}

#[tokio::test]
async fn a_local_state_that_stops_taking_saves_stops_the_run_and_is_recovered() {
    let dir = tempfile::tempdir().unwrap();
    let recovery_dir = tempfile::tempdir().unwrap();
    let backend = LocalBackend::new(dir.path(), None);
    let state_path = backend.path().to_owned();
    let mut session = StateSession::open(Box::new(backend), "dev")
        .await
        .unwrap()
        .with_recovery_dir(recovery_dir.path());
    let mut resources = session.resources();

    /// Puts a directory where the state file goes once the first resource is done, so that
    /// every later save fails.
    struct Sabotage(std::path::PathBuf);
    #[async_trait]
    impl neomantle_engine::ApplyObserver for Sabotage {
        fn finished(&mut self, event: &neomantle_engine::OperationEvent<'_>, _: &ResourceResult) {
            if event.id == "experience_singleton" {
                std::fs::remove_file(&self.0).unwrap();
                std::fs::create_dir(&self.0).unwrap();
            }
        }
    }
    let mut sabotage = Sabotage(state_path.clone());
    let provider = FakeProvider::new();

    let report = apply(
        &desired(),
        &mut resources,
        &provider,
        &mut session.observe(&mut sabotage),
    )
    .await;

    assert_eq!(
        provider.log(),
        vec!["create experience_singleton", "create place_start"]
    );
    let reason = report.error.clone().unwrap();
    // (Whether it is the read or the write of the save that fails depends on the platform.)
    assert!(
        reason.starts_with("the state could not be saved: cannot "),
        "{reason}"
    );
    assert!(reason.contains(".neomantle-state.yml"), "{reason}");
    let error = session.finish().await.unwrap_err();
    assert!(matches!(error, StateError::NotSaved { .. }), "{error:?}");
    let recovery = recovery_dir.path().join(RECOVERY_FILE_NAME);
    let recovered = StateFile::from_yaml(&std::fs::read_to_string(&recovery).unwrap()).unwrap();
    assert_eq!(recovered.resources("dev"), &sorted(resources)[..]);

    // "Copying it over the state file" is all it takes to carry on.
    std::fs::remove_dir(&state_path).unwrap();
    std::fs::copy(&recovery, &state_path).unwrap();
    drop(session);
    let mut session = StateSession::open(Box::new(LocalBackend::new(dir.path(), None)), "dev")
        .await
        .unwrap();
    let mut resources = session.resources();
    let provider = FakeProvider::new();
    let report = apply(&desired(), &mut resources, &provider, &mut session).await;
    assert!(report.succeeded());
    assert_eq!(
        provider.log(),
        vec!["create placeFile_start", "create badge_a"]
    );
    session.finish().await.unwrap();
}

#[tokio::test]
async fn the_session_observer_passes_on_a_stop_requested_by_the_wrapped_observer() {
    let backend = MemoryBackend::default();
    let mut session = StateSession::open(Box::new(backend.clone()), "dev")
        .await
        .unwrap();
    let mut resources = session.resources();
    let provider = FakeProvider::new();
    // What the CLI does on the first Ctrl-C.
    let mut interrupt = StopAfter::finished(1);

    let report = apply(
        &desired(),
        &mut resources,
        &provider,
        &mut session.observe(&mut interrupt),
    )
    .await;

    assert_eq!(provider.log(), vec!["create experience_singleton"]);
    assert_eq!(report.error.as_deref(), Some("interrupted"));
    assert_eq!(report.counts().skipped, 3);
    // The state is saved and complete up to the stop.
    assert_eq!(session.stop_reason(), None);
    session.finish().await.unwrap();
    assert_eq!(backend.last_saved().resources("dev"), &resources[..]);
    assert_eq!(resources.len(), 1);
}

#[tokio::test]
async fn an_explicit_save_reports_its_error_and_can_be_retried_by_finish() {
    let backend = MemoryBackend {
        failing: vec![1],
        ..MemoryBackend::default()
    };
    let mut session = StateSession::with_file(Box::new(backend.clone()), StateFile::new(), "dev");
    // `with_file` does not lock.
    assert_eq!(backend.locks.load(Ordering::SeqCst), 0);
    let imported = vec![entry("a_1", json!({}), json!({}), &[])];

    assert!(session.save(&imported).await.is_err());
    assert!(session.has_unsaved_changes());
    // The caller has the error; it is not a reason for an engine run to stop.
    assert_eq!(session.stop_reason(), None);
    session.finish().await.unwrap();
    assert_eq!(backend.last_saved().resources("dev"), &imported[..]);
}

fn one(id: &str, version: u64) -> Vec<ResourceState> {
    vec![entry(id, json!({}), json!({"version": version}), &[])]
}

#[tokio::test]
async fn two_runs_for_different_environments_keep_each_other_s_saves() {
    // One state, two runs that both opened it before either saved: CI deploying staging and
    // production at the same time.
    let backend = MemoryBackend::default();
    let mut initial = StateFile::new();
    initial.set_resources("staging", one("s_1", 0));
    initial.set_resources("production", one("p_1", 0));
    backend.save(&initial).await.unwrap();

    let mut staging = StateSession::open(Box::new(backend.clone()), "staging")
        .await
        .unwrap();
    let mut production = StateSession::open(Box::new(backend.clone()), "production")
        .await
        .unwrap();

    staging.checkpoint(&one("s_1", 1)).await;
    production.checkpoint(&one("p_1", 1)).await;
    // Each save started from what the backend held at that moment, not from what the session
    // loaded when it was opened.
    assert_eq!(
        backend.last_saved().resources("staging"),
        &one("s_1", 1)[..]
    );
    assert_eq!(
        backend.last_saved().resources("production"),
        &one("p_1", 1)[..]
    );

    staging.checkpoint(&one("s_1", 2)).await;
    production.checkpoint(&one("p_1", 2)).await;
    staging.checkpoint(&one("s_1", 3)).await;
    staging.finish().await.unwrap();
    production.finish().await.unwrap();

    let mut expected = StateFile::new();
    expected.set_resources("staging", one("s_1", 3));
    expected.set_resources("production", one("p_1", 2));
    assert_eq!(backend.last_saved(), expected);
    // A session sees the other environment as of its own last save.
    assert_eq!(staging.file(), &expected);
    assert_eq!(staging.failed_saves() + production.failed_saves(), 0);

    // An environment that is destroyed disappears alone.
    production.checkpoint(&[]).await;
    assert_eq!(
        backend.last_saved().environments.keys().collect::<Vec<_>>(),
        vec!["staging"]
    );
}

#[tokio::test]
async fn a_local_session_holding_an_old_copy_does_not_erase_what_another_run_saved() {
    let dir = tempfile::tempdir().unwrap();
    let mut initial = StateFile::new();
    initial.set_resources("staging", one("s_1", 0));
    initial.set_resources("production", one("p_1", 0));
    let setup = LocalBackend::new(dir.path(), None);
    setup.save(&initial).await.unwrap();
    drop(setup);
    let on_disk = || {
        let text = std::fs::read_to_string(dir.path().join(".neomantle-state.yml")).unwrap();
        StateFile::from_yaml(&text).unwrap()
    };

    // The staging run read the file (reading does not lock) and has not saved yet.
    let staging_backend = LocalBackend::new(dir.path(), None);
    let loaded = staging_backend.load().await.unwrap().unwrap();
    let mut staging = StateSession::with_file(Box::new(staging_backend), loaded, "staging");

    // Meanwhile a whole production run takes place.
    let mut production =
        StateSession::open(Box::new(LocalBackend::new(dir.path(), None)), "production")
            .await
            .unwrap();
    production.checkpoint(&one("p_1", 1)).await;
    production.checkpoint(&one("p_1", 2)).await;
    production.finish().await.unwrap();
    drop(production);

    // The staging run's saves leave production as that run saved it ...
    staging.checkpoint(&one("s_1", 1)).await;
    let mut expected = StateFile::new();
    expected.set_resources("staging", one("s_1", 1));
    expected.set_resources("production", one("p_1", 2));
    assert_eq!(on_disk(), expected);
    assert_eq!(staging.file(), &expected);

    // ... and while it holds the lock, nobody else gets to write at all.
    let late =
        StateSession::open(Box::new(LocalBackend::new(dir.path(), None)), "production").await;
    assert!(matches!(late, Err(StateError::Locked { .. })));
    staging.checkpoint(&one("s_1", 2)).await;
    staging.finish().await.unwrap();
    assert_eq!(staging.failed_saves(), 0);
    drop(staging);

    // The other way round: a production session with a copy from before all of that.
    let mut production = StateSession::with_file(
        Box::new(LocalBackend::new(dir.path(), None)),
        initial,
        "production",
    );
    production.checkpoint(&one("p_1", 3)).await;
    production.finish().await.unwrap();
    let mut expected = StateFile::new();
    expected.set_resources("staging", one("s_1", 2));
    expected.set_resources("production", one("p_1", 3));
    assert_eq!(on_disk(), expected);
}

#[tokio::test]
async fn destroying_everything_removes_the_environment_from_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut file = StateFile::new();
    file.set_resources(
        "staging",
        vec![
            entry(
                "experience_singleton",
                json!({}),
                json!({"universeId": 1}),
                &[],
            ),
            entry(
                "place_start",
                json!({}),
                json!({"placeId": 2}),
                &["experience_singleton"],
            ),
        ],
    );
    file.set_resources("production", vec![entry("a_1", json!({}), json!({}), &[])]);
    LocalBackend::new(dir.path(), None)
        .save(&file)
        .await
        .unwrap();

    let mut session = StateSession::open(Box::new(LocalBackend::new(dir.path(), None)), "staging")
        .await
        .unwrap();
    let mut resources = session.resources();
    let provider = FakeProvider::new();
    let report = destroy(&mut resources, &provider, &mut session).await;
    assert!(report.succeeded());
    session.finish().await.unwrap();
    drop(session);

    let saved = LocalBackend::new(dir.path(), None)
        .load()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        saved.environments.keys().collect::<Vec<_>>(),
        vec!["production"]
    );
}

#[tokio::test]
async fn an_open_session_holds_the_lock_until_it_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let first = StateSession::open(Box::new(LocalBackend::new(dir.path(), None)), "dev")
        .await
        .unwrap();
    assert_eq!(
        first.backend().location(),
        LocalBackend::new(dir.path(), None).location()
    );

    let second = StateSession::open(Box::new(LocalBackend::new(dir.path(), None)), "dev").await;
    match second {
        Err(error @ StateError::Locked { .. }) => {
            let text = error.to_string();
            assert!(
                text.contains("another neomantle run holds the lock"),
                "{text}"
            );
            assert!(text.contains(".neomantle-state.lock"), "{text}");
        }
        Err(other) => panic!("unexpected {other:?}"),
        Ok(_) => panic!("a second session got in"),
    }

    drop(first);
    StateSession::open(Box::new(LocalBackend::new(dir.path(), None)), "dev")
        .await
        .unwrap();
}

#[tokio::test]
async fn opening_refuses_state_from_a_newer_version_and_releases_the_lock() {
    let dir = tempfile::tempdir().unwrap();
    let backend = LocalBackend::new(dir.path(), None);
    std::fs::write(backend.path(), "version: 2\nenvironments: {}\n").unwrap();

    let result = StateSession::open(Box::new(backend), "dev").await;

    match result {
        Err(error @ StateError::NewerVersion { .. }) => {
            assert!(error.to_string().contains("upgrade neomantle"), "{error}");
        }
        Err(other) => panic!("unexpected {other:?}"),
        Ok(_) => panic!("a newer state file was accepted"),
    }
    // The lock is free again (the lock file itself may stay).
    LocalBackend::new(dir.path(), None).lock().await.unwrap();
    // The file was not touched.
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".neomantle-state.yml")).unwrap(),
        "version: 2\nenvironments: {}\n"
    );
}

#[tokio::test]
async fn opening_fails_before_the_run_when_the_local_state_cannot_be_written() {
    let dir = tempfile::tempdir().unwrap();
    // Something that cannot be replaced by a state file sits where it goes.
    std::fs::create_dir(dir.path().join(".neomantle-state.yml")).unwrap();

    let result = StateSession::open(Box::new(LocalBackend::new(dir.path(), None)), "dev").await;

    // The command has an error in hand before it has called any provider.
    let error = result.err().expect("unwritable state was opened for a run");
    assert!(matches!(error, StateError::Io { .. }), "{error:?}");
    assert!(
        error.to_string().contains("cannot replace the state file"),
        "{error}"
    );
}
