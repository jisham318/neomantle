//! State in a file next to the config, with atomic writes and an operating-system lock.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use neomantle_core::ResourceState;

use super::{StateBackend, StateError, StateFile, STATE_FILE_SUFFIX};

const LOCK_FILE_SUFFIX: &str = ".neomantle-state.lock";

/// Renaming over a file that a virus scanner or editor has open fails transiently on Windows.
const RENAME_ATTEMPTS: u32 = 6;
const RENAME_RETRY_DELAY: Duration = Duration::from_millis(40);

/// How long a busy lock has to stay busy before it is reported as held by another run.
///
/// On Unix a child process started by any thread (`git`, for one) holds a copy of every open
/// file, the lock file included, from `fork` until its `exec`. A lock this process released in
/// that instant still looks taken for a moment. A real second run holds the lock far longer than
/// this, so it is still refused practically at once. Windows handles are not inherited that way.
const LOCK_BUSY_GRACE: Duration = Duration::from_millis(if cfg!(unix) { 250 } else { 0 });
const LOCK_BUSY_RETRY_DELAY: Duration = Duration::from_millis(10);

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Unique within and across processes, without needing a random number generator.
fn unique_suffix() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{}-{nanos:x}-{count}", std::process::id())
}

fn io_error(action: &'static str, path: &Path, source: io::Error) -> StateError {
    StateError::Io {
        action,
        location: path.display().to_string(),
        source,
    }
}

/// Opens (creating it if need be) the lock file and takes an exclusive advisory lock on it,
/// without waiting. The lock belongs to the returned handle: it is released when the handle is
/// closed, and the operating system closes it when the process ends, however it ends. That is
/// why there is no such thing as a stale lock, and why the file's mere existence means nothing.
fn acquire_lock(path: &Path) -> Result<File, StateError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| io_error("cannot open the state lock", path, e))?;
    let deadline = Instant::now() + LOCK_BUSY_GRACE;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(LOCK_BUSY_RETRY_DELAY);
            }
            Err(TryLockError::WouldBlock) => {
                return Err(StateError::Locked {
                    path: path.display().to_string(),
                })
            }
            Err(TryLockError::Error(error)) => {
                return Err(io_error("cannot lock the state lock", path, error))
            }
        }
    }
}

/// `.neomantle-state.yml` (or `<key>.neomantle-state.yml`) in the project directory.
///
/// Saving writes a temporary file in the same directory and renames it over the state file, so a
/// crash leaves either the old state or the new one, never half of each.
///
/// The first `lock()`, `open_for_writing()`, `save()` or `save_environment()` takes an exclusive
/// operating-system lock on `.neomantle-state.lock` (or `<key>.neomantle-state.lock`) and holds
/// it until the backend is dropped or [`unlock`](Self::unlock) is called. While it is held, any
/// other backend for the same file, in this process or another, gets [`StateError::Locked`] at
/// once; nobody can take the lock over. The lock file is left on disk between runs. Loading
/// alone does not lock.
#[derive(Debug)]
pub struct LocalBackend {
    dir: PathBuf,
    path: PathBuf,
    lock_path: PathBuf,
    /// The open, locked lock file while this backend holds the lock.
    lock: Mutex<Option<File>>,
}

impl LocalBackend {
    /// `key` is the `localKey` of the config; `None` for plain `state: local`.
    pub fn new(project_dir: impl AsRef<Path>, key: Option<&str>) -> Self {
        let dir = project_dir.as_ref();
        let key = key.unwrap_or("");
        LocalBackend {
            dir: dir.to_owned(),
            path: dir.join(format!("{key}{STATE_FILE_SUFFIX}")),
            lock_path: dir.join(format!("{key}{LOCK_FILE_SUFFIX}")),
            lock: Mutex::new(None),
        }
    }

    /// The state file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The lock file. It exists once any run has locked the state, whether or not one is
    /// running now.
    pub fn lock_path(&self) -> &Path {
        &self.lock_path
    }

    /// True while this backend holds the lock.
    pub fn is_locked(&self) -> bool {
        self.guard().is_some()
    }

    /// Releases the lock before the backend is dropped. Does nothing when it is not held.
    pub fn unlock(&self) {
        if let Some(file) = self.guard().take() {
            // Closing the handle releases the lock as well; this only makes it explicit.
            if let Err(error) = file.unlock() {
                log::debug!(
                    "could not unlock {} (closing it instead): {error}",
                    self.lock_path.display()
                );
            }
        }
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, Option<File>> {
        // The guarded value is a plain Option; a panic elsewhere cannot leave it half-updated.
        self.lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Takes the lock if this backend does not hold it yet.
    fn ensure_locked(&self) -> Result<(), StateError> {
        let mut guard = self.guard();
        if guard.is_none() {
            fs::create_dir_all(&self.dir)
                .map_err(|e| io_error("cannot create the directory", &self.dir, e))?;
            *guard = Some(acquire_lock(&self.lock_path)?);
        }
        Ok(())
    }

    fn temp_path(&self) -> PathBuf {
        let name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| STATE_FILE_SUFFIX.to_owned());
        self.path
            .with_file_name(format!("{name}.{}.tmp", unique_suffix()))
    }

    /// Proves that a save would get through: a file can be created in the directory, and the
    /// state file, if there is one, can be replaced.
    fn check_writable(&self) -> Result<(), StateError> {
        let probe = self.temp_path();
        let written = write_new_file(&probe, b"");
        let _ = fs::remove_file(&probe);
        written.map_err(|e| io_error("cannot write to the state directory", &self.dir, e))?;

        match fs::metadata(&self.path) {
            Ok(metadata) if metadata.is_dir() => Err(io_error(
                "cannot replace the state file",
                &self.path,
                io::Error::other("it is a directory"),
            )),
            // A read-only file can be renamed over on Unix, but not on Windows.
            Ok(metadata) if cfg!(windows) && metadata.permissions().readonly() => Err(io_error(
                "cannot replace the state file",
                &self.path,
                io::Error::new(io::ErrorKind::PermissionDenied, "it is read-only"),
            )),
            _ => Ok(()),
        }
    }

    fn read(&self) -> Result<Option<StateFile>, StateError> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error("cannot read the state file", &self.path, error)),
        };
        StateFile::from_yaml(&text)
            .map(Some)
            .map_err(|e| e.at(&self.path.display().to_string()))
    }

    /// Writes the file. The caller holds the lock.
    async fn write(&self, state: &StateFile) -> Result<(), StateError> {
        let yaml = state.to_yaml()?;
        let temp = self.temp_path();
        if let Err(error) = write_new_file(&temp, yaml.as_bytes()) {
            let _ = fs::remove_file(&temp);
            return Err(io_error("cannot write the state file", &temp, error));
        }

        let mut attempt = 1;
        loop {
            match fs::rename(&temp, &self.path) {
                Ok(()) => {
                    sync_directory(&self.path);
                    return Ok(());
                }
                Err(error)
                    if attempt < RENAME_ATTEMPTS
                        && error.kind() == io::ErrorKind::PermissionDenied =>
                {
                    log::debug!(
                        "replacing {} failed (attempt {attempt}): {error}",
                        self.path.display()
                    );
                    attempt += 1;
                    tokio::time::sleep(RENAME_RETRY_DELAY * attempt).await;
                }
                Err(error) => {
                    let _ = fs::remove_file(&temp);
                    return Err(io_error("cannot replace the state file", &self.path, error));
                }
            }
        }
    }
}

fn write_new_file(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut file: File = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(content)?;
    // The rename must not become durable before the bytes are.
    file.sync_all()
}

/// Makes the rename itself durable. Best effort: the state file is already complete and in
/// place, and not every platform can sync a directory.
fn sync_directory(file: &Path) {
    #[cfg(unix)]
    if let Some(dir) = file.parent() {
        if let Err(error) = File::open(dir).and_then(|dir| dir.sync_all()) {
            log::debug!("could not sync the directory {}: {error}", dir.display());
        }
    }
    #[cfg(not(unix))]
    let _ = file;
}

#[async_trait]
impl StateBackend for LocalBackend {
    async fn load(&self) -> Result<Option<StateFile>, StateError> {
        self.read()
    }

    async fn save(&self, state: &StateFile) -> Result<(), StateError> {
        self.ensure_locked()?;
        self.write(state).await
    }

    async fn lock(&self) -> Result<(), StateError> {
        self.ensure_locked()
    }

    fn location(&self) -> String {
        self.path.display().to_string()
    }

    /// Takes the lock, checks that the directory can be written to and the state file replaced,
    /// and loads. On an error the lock is released again.
    async fn open_for_writing(&self) -> Result<StateFile, StateError> {
        self.ensure_locked()?;
        let opened = self
            .check_writable()
            .and_then(|()| self.read())
            .map(Option::unwrap_or_default);
        if opened.is_err() {
            self.unlock();
        }
        opened
    }

    /// Reads, merges and writes under the lock, which no other run can hold at the same time.
    async fn save_environment(
        &self,
        environment: &str,
        resources: &[ResourceState],
    ) -> Result<StateFile, StateError> {
        self.ensure_locked()?;
        let mut file = self.read()?.unwrap_or_default();
        file.set_resources(environment, resources.to_vec());
        self.write(&file).await?;
        Ok(file)
    }

    fn recovery_dir(&self) -> Option<PathBuf> {
        Some(self.dir.clone())
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    fn resource(label: &str) -> ResourceState {
        ResourceState {
            id: format!("place_{label}"),
            kind: "place".to_owned(),
            inputs: json!({"isStart": true}),
            outputs: json!({"placeId": 42}),
            depends_on: vec!["experience_singleton".to_owned()],
            applied_dependencies: None,
        }
    }

    fn sample(label: &str) -> StateFile {
        let mut file = StateFile::new();
        file.set_resources("dev", vec![resource(label)]);
        file
    }

    fn file_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn assert_locked(result: Result<(), StateError>, lock_path: &Path) {
        match result {
            Err(error @ StateError::Locked { .. }) => {
                let text = error.to_string();
                assert!(
                    text.contains("another neomantle run holds the lock"),
                    "{text}"
                );
                assert!(text.contains(&lock_path.display().to_string()), "{text}");
            }
            other => panic!("expected Locked, got {other:?}"),
        }
    }

    #[test]
    fn paths_follow_the_key() {
        let plain = LocalBackend::new("project", None);
        assert_eq!(plain.path(), Path::new("project/.neomantle-state.yml"));
        assert_eq!(
            plain.lock_path(),
            Path::new("project/.neomantle-state.lock")
        );
        assert_eq!(plain.recovery_dir(), Some(PathBuf::from("project")));
        let keyed = LocalBackend::new("project", Some("shared"));
        assert_eq!(
            keyed.path(),
            Path::new("project/shared.neomantle-state.yml")
        );
        assert_eq!(
            keyed.lock_path(),
            Path::new("project/shared.neomantle-state.lock")
        );
    }

    #[tokio::test]
    async fn missing_file_is_no_state() {
        let dir = tempfile::tempdir().unwrap();
        let backend = LocalBackend::new(dir.path(), None);
        assert_eq!(backend.load().await.unwrap(), None);
        // Loading neither locks nor creates anything.
        assert!(!backend.is_locked());
        assert!(file_names(dir.path()).is_empty());
    }

    #[tokio::test]
    async fn save_then_load_round_trips_and_leaves_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let backend = LocalBackend::new(dir.path(), None);
        backend.save(&sample("a")).await.unwrap();
        backend.save(&sample("b")).await.unwrap();
        backend.save(&sample("c")).await.unwrap();
        assert_eq!(backend.load().await.unwrap(), Some(sample("c")));
        assert!(backend.is_locked());
        // The lock file stays behind; it means nothing without a process that holds the lock.
        drop(backend);
        assert_eq!(
            file_names(dir.path()),
            vec![".neomantle-state.lock", ".neomantle-state.yml"]
        );
        LocalBackend::new(dir.path(), None).lock().await.unwrap();
    }

    #[tokio::test]
    async fn a_failed_save_keeps_the_previous_file_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let backend = LocalBackend::new(dir.path(), None);
        backend.save(&sample("a")).await.unwrap();
        // A directory where the state file should be makes the rename fail.
        fs::remove_file(backend.path()).unwrap();
        fs::create_dir(backend.path()).unwrap();
        fs::write(backend.path().join("keep"), "x").unwrap();

        let error = backend.save(&sample("b")).await.unwrap_err();
        assert!(matches!(error, StateError::Io { .. }), "{error:?}");
        assert_eq!(
            file_names(dir.path()),
            vec![".neomantle-state.lock", ".neomantle-state.yml"]
        );
        assert!(backend.path().join("keep").exists());
    }

    #[tokio::test]
    async fn a_corrupt_file_is_an_error_that_names_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let backend = LocalBackend::new(dir.path(), Some("k"));
        fs::write(backend.path(), "version: 99\n").unwrap();
        let error = backend.load().await.unwrap_err();
        assert!(matches!(error, StateError::NewerVersion { .. }));
        assert!(
            error.to_string().contains("k.neomantle-state.yml"),
            "{error}"
        );

        fs::write(backend.path(), "{{{{ not yaml").unwrap();
        let error = backend.load().await.unwrap_err();
        assert!(matches!(error, StateError::Invalid { .. }));
        assert!(
            error.to_string().contains("k.neomantle-state.yml"),
            "{error}"
        );
    }

    /// Two backends in one process stand in for two processes: the lock belongs to the file
    /// handle, not to the process, on Windows as on Unix.
    #[tokio::test]
    async fn a_second_run_cannot_take_a_held_lock() {
        let dir = tempfile::tempdir().unwrap();
        let first = LocalBackend::new(dir.path(), None);
        let second = LocalBackend::new(dir.path(), None);
        first.lock().await.unwrap();
        // Locking again is a no-op for the holder.
        first.lock().await.unwrap();

        assert_locked(second.lock().await, first.lock_path());
        // Everything that writes needs the lock, and must not have written anything.
        assert_locked(second.save(&sample("b")).await, first.lock_path());
        assert_locked(
            second
                .save_environment("dev", &[resource("b")])
                .await
                .map(|_| ()),
            first.lock_path(),
        );
        assert_locked(
            second.open_for_writing().await.map(|_| ()),
            first.lock_path(),
        );
        assert_eq!(file_names(dir.path()), vec![".neomantle-state.lock"]);
        // Reading is still allowed.
        assert_eq!(second.load().await.unwrap(), None);

        // Giving up does not disturb the holder.
        drop(second);
        assert_locked(
            LocalBackend::new(dir.path(), None).lock().await,
            first.lock_path(),
        );

        // The lock is free as soon as the holder is gone.
        drop(first);
        let third = LocalBackend::new(dir.path(), None);
        third.lock().await.unwrap();
        let fourth = LocalBackend::new(dir.path(), None);
        assert_locked(fourth.lock().await, third.lock_path());
        third.unlock();
        assert!(!third.is_locked());
        fourth.lock().await.unwrap();
    }

    #[tokio::test]
    async fn locks_of_different_keys_are_independent() {
        let dir = tempfile::tempdir().unwrap();
        let a = LocalBackend::new(dir.path(), Some("a"));
        let b = LocalBackend::new(dir.path(), Some("b"));
        a.lock().await.unwrap();
        b.lock().await.unwrap();
    }

    #[tokio::test]
    async fn a_lock_file_left_on_disk_locks_nobody_out() {
        let dir = tempfile::tempdir().unwrap();
        let backend = LocalBackend::new(dir.path(), None);
        // What a run from before the operating-system lock left behind when it was killed.
        fs::write(backend.lock_path(), "pid: 1\ntoken: dead-run\n").unwrap();
        backend.lock().await.unwrap();
        backend.save(&sample("a")).await.unwrap();
        assert_eq!(backend.load().await.unwrap(), Some(sample("a")));
    }

    /// The reviewer's first finding: a run that sat idle for a long time (a Roblox outage) used
    /// to lose its lock to a newcomer and then went on saving over the newcomer's file.
    #[tokio::test]
    async fn a_lock_is_never_taken_over_however_long_it_is_held_without_a_save() {
        let dir = tempfile::tempdir().unwrap();
        let slow = LocalBackend::new(dir.path(), None);
        slow.lock().await.unwrap();
        // Make the lock file look ancient. (Not every platform lets a second handle touch a
        // locked file; the point stands either way.)
        let old = SystemTime::now() - Duration::from_secs(24 * 60 * 60);
        let _ = OpenOptions::new()
            .write(true)
            .open(slow.lock_path())
            .and_then(|file| file.set_modified(old));

        let newcomer = LocalBackend::new(dir.path(), None);
        assert_locked(newcomer.lock().await, slow.lock_path());
        assert_locked(newcomer.save(&sample("newcomer")).await, slow.lock_path());

        // The holder is still the only writer.
        slow.save(&sample("slow")).await.unwrap();
        assert_eq!(newcomer.load().await.unwrap(), Some(sample("slow")));
    }

    /// The reviewer's second finding: several runs starting at the same moment over a lock file
    /// that is already there. Exactly one of them may get the lock, every time.
    #[test]
    fn runs_racing_for_the_lock_have_exactly_one_winner() {
        const RUNS: usize = 8;
        for round in 0..150 {
            let dir = tempfile::tempdir().unwrap();
            if round % 2 == 0 {
                fs::write(dir.path().join(".neomantle-state.lock"), "pid: 1\n").unwrap();
            }
            let start = std::sync::Arc::new(std::sync::Barrier::new(RUNS));
            let done = std::sync::Arc::new(std::sync::Barrier::new(RUNS));
            let handles: Vec<_> = (0..RUNS)
                .map(|_| {
                    let path = dir.path().to_owned();
                    let (start, done) = (start.clone(), done.clone());
                    std::thread::spawn(move || {
                        let backend = LocalBackend::new(&path, None);
                        start.wait();
                        let won = backend.ensure_locked().is_ok();
                        // Everybody keeps what they got until everybody has tried.
                        done.wait();
                        won
                    })
                })
                .collect();
            let winners = handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .filter(|won| *won)
                .count();
            assert_eq!(winners, 1, "round {round}");
        }
    }

    #[tokio::test]
    async fn opening_for_writing_locks_checks_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("not").join("there").join("yet");
        let backend = LocalBackend::new(&project, None);

        // No state yet: an empty one, the directory is created, and nothing but the lock file
        // is left in it.
        assert_eq!(backend.open_for_writing().await.unwrap(), StateFile::new());
        assert!(backend.is_locked());
        assert_eq!(file_names(&project), vec![".neomantle-state.lock"]);

        backend.save(&sample("a")).await.unwrap();
        let text = fs::read_to_string(backend.path()).unwrap();
        backend.unlock();
        assert_eq!(backend.open_for_writing().await.unwrap(), sample("a"));
        // The state file itself is not rewritten by opening.
        assert_eq!(fs::read_to_string(backend.path()).unwrap(), text);
    }

    #[tokio::test]
    async fn opening_for_writing_fails_when_the_state_file_cannot_be_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let backend = LocalBackend::new(dir.path(), None);
        // Something that is not a file sits where the state file goes.
        fs::create_dir(backend.path()).unwrap();

        let error = backend.open_for_writing().await.unwrap_err();
        assert!(matches!(error, StateError::Io { .. }), "{error:?}");
        assert!(
            error.to_string().contains("cannot replace the state file"),
            "{error}"
        );
        // The lock is not kept by a backend that could not open.
        assert!(!backend.is_locked());
        LocalBackend::new(dir.path(), None).lock().await.unwrap();
    }

    #[tokio::test]
    async fn opening_for_writing_agrees_with_saving_about_a_read_only_state_file() {
        let dir = tempfile::tempdir().unwrap();
        let backend = LocalBackend::new(dir.path(), None);
        backend.save(&sample("a")).await.unwrap();
        backend.unlock();
        let mut permissions = fs::metadata(backend.path()).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(backend.path(), permissions.clone()).unwrap();

        // What opening promises is that a save would get through, so compare it with one.
        let opened = backend.open_for_writing().await.map(|_| ());
        let saved = backend.save(&sample("b")).await;
        assert_eq!(opened.is_ok(), saved.is_ok(), "{opened:?} vs {saved:?}");
        if cfg!(windows) {
            let error = opened.unwrap_err();
            assert!(error.to_string().contains("read-only"), "{error}");
        }

        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(backend.path(), permissions).unwrap();
    }

    #[tokio::test]
    async fn saving_an_environment_leaves_the_others_as_they_are_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let writer = LocalBackend::new(dir.path(), None);
        let mut file = StateFile::new();
        file.set_resources("staging", vec![resource("s1")]);
        file.set_resources("production", vec![resource("p1")]);
        writer.save(&file).await.unwrap();
        writer.unlock();

        // Somebody else rewrites production after this backend last looked.
        let backend = LocalBackend::new(dir.path(), None);
        assert_eq!(backend.load().await.unwrap(), Some(file.clone()));
        file.set_resources("production", vec![resource("p2")]);
        writer.save(&file).await.unwrap();
        writer.unlock();

        let written = backend
            .save_environment("staging", &[resource("s2")])
            .await
            .unwrap();
        let mut expected = StateFile::new();
        expected.set_resources("staging", vec![resource("s2")]);
        expected.set_resources("production", vec![resource("p2")]);
        assert_eq!(written, expected);
        assert_eq!(backend.load().await.unwrap(), Some(expected));

        // No resources: the environment goes, the other one stays.
        let written = backend.save_environment("staging", &[]).await.unwrap();
        assert_eq!(
            written.environments.keys().collect::<Vec<_>>(),
            vec!["production"]
        );
    }
}
