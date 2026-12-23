use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use fs2::FileExt;

pub struct FileLock {
    file: File,
}

impl FileLock {
    pub fn new(file: File) -> Self {
        Self { file }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.file);
    }
}

/// Workspace subdirectory holding the per-repository lock files.
///
/// It lives outside every repository directory on purpose: the worker wipes a
/// repository's local dir under the lock (fresh clone, failure cleanup), and a
/// lock file inside that dir would be unlinked while held. The holder keeps its
/// lock on the orphaned inode, but another node would then create a new file at
/// the same path and lock it too, so two nodes would index the same repository
/// concurrently. The dot prefix keeps it from colliding with a repository whose
/// generated id is `locks`.
pub const LOCKS_DIR: &str = ".locks";

/// `<workspace>/.locks/<repo_id>.lock`
pub fn repo_lock_path(workspace_dir: &Path, repo_id: &str) -> PathBuf {
    workspace_dir
        .join(LOCKS_DIR)
        .join(format!("{repo_id}.lock"))
}

pub fn acquire_file_lock(lock_path: &Path) -> anyhow::Result<FileLock> {
    if let Some(parent) = lock_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = File::create(lock_path)?;
    file.try_lock_exclusive()?;
    Ok(FileLock::new(file))
}

/// Longest pause between two attempts of [`acquire_file_lock_waiting`].
const WAIT_MAX_DELAY: Duration = Duration::from_millis(50);

/// [`acquire_file_lock`], waiting up to `timeout` while another process holds
/// the lock. For short critical sections every node of a cluster takes, such
/// as the registry's: failing at once turned a write by another node into an
/// error ("Resource temporarily unavailable"). Errors other than contention
/// are returned at once.
pub fn acquire_file_lock_waiting(lock_path: &Path, timeout: Duration) -> anyhow::Result<FileLock> {
    if let Some(parent) = lock_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = File::create(lock_path)?;
    let deadline = Instant::now() + timeout;
    let mut delay = Duration::from_millis(1);
    loop {
        match file.try_lock_exclusive() {
            Ok(()) => return Ok(FileLock::new(file)),
            Err(e) if !is_contended(&e) => return Err(e.into()),
            Err(_) => {
                let now = Instant::now();
                if now >= deadline {
                    anyhow::bail!(
                        "{} is still locked by another process after {timeout:?}",
                        lock_path.display()
                    );
                }
                std::thread::sleep(delay.min(deadline - now));
                delay = (delay * 2).min(WAIT_MAX_DELAY);
            }
        }
    }
}

/// Whether `e` is what a try-lock returns when another holder has the lock.
fn is_contended(e: &std::io::Error) -> bool {
    e.raw_os_error().is_some() && e.raw_os_error() == fs2::lock_contended_error().raw_os_error()
}

/// Attempts [`acquire_file_lock_with_retry`] makes before reporting contention.
const LOCK_ATTEMPTS: u32 = 5;
const LOCK_RETRY_DELAY: Duration = Duration::from_millis(20);

/// [`acquire_file_lock`] with a short retry. [`is_lock_held`] takes the lock
/// for a few microseconds to probe it, so a worker that tried exactly then
/// would otherwise mistake the probe for another node indexing the repository.
pub async fn acquire_file_lock_with_retry(lock_path: &Path) -> anyhow::Result<FileLock> {
    let mut attempt = 1;
    loop {
        match acquire_file_lock(lock_path) {
            Ok(lock) => return Ok(lock),
            Err(e) if attempt >= LOCK_ATTEMPTS => return Err(e),
            Err(_) => {
                attempt += 1;
                tokio::time::sleep(LOCK_RETRY_DELAY).await;
            }
        }
    }
}

/// Whether a live process (another node, or a worker of this one) holds the
/// lock right now. A missing lock file is never held. The probe takes the lock
/// without blocking and releases it at once; any probe error counts as held,
/// so callers err on the side of leaving the repository alone, and is logged:
/// nothing else tells such a lock from one a job holds.
pub fn is_lock_held(lock_path: &Path) -> bool {
    let probed = probe_lock(lock_path);
    let mut failing = FAILING_PROBES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match probed {
        Ok(held) => {
            failing.remove(lock_path);
            held
        }
        Err(e) => {
            if failing.insert(lock_path.to_path_buf()) {
                tracing::warn!(
                    "Cannot tell whether {} is locked, taking it as held: {e}",
                    lock_path.display()
                );
            }
            true
        }
    }
}

/// The lock files whose last probe failed, so that a failure is logged when
/// it starts: a job waiting for a lock probes it every second.
static FAILING_PROBES: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// [`is_lock_held`], or why the lock could not be probed. The file is opened
/// for writing: NFSv4, and so EFS, refuses an exclusive lock on a read-only
/// descriptor (`EBADF`), and a free lock then read as held for ever (issue
/// #86). It is neither created nor truncated, which would refresh the
/// modification time [`is_lock_stale`] reads.
fn probe_lock(lock_path: &Path) -> std::io::Result<bool> {
    let file = match OpenOptions::new().write(true).open(lock_path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    match file.try_lock_exclusive() {
        Ok(()) => {
            let _ = FileExt::unlock(&file);
            Ok(false)
        }
        Err(e) if is_contended(&e) => Ok(true),
        Err(e) => Err(e),
    }
}

pub fn is_lock_stale(lock_path: &Path, threshold: Duration) -> bool {
    if let Ok(metadata) = fs::metadata(lock_path)
        && let Ok(modified) = metadata.modified()
        && let Ok(elapsed) = modified.elapsed()
    {
        return elapsed > threshold;
    }
    false
}

pub fn remove_stale_lock(lock_path: &Path) -> bool {
    if lock_path.exists() {
        if let Err(e) = fs::remove_file(lock_path) {
            tracing::warn!("Failed to remove stale lock {}: {e}", lock_path.display());
            return false;
        }
        tracing::warn!("Removed stale lock: {}", lock_path.display());
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tempfile::TempDir;

    #[test]
    fn test_acquire_lock_succeeds_on_first_attempt() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join(".knot.lock");
        let lock = acquire_file_lock(&lock_path);
        assert!(lock.is_ok());
    }

    #[test]
    fn test_acquire_lock_fails_when_already_held() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join(".knot.lock");
        let _lock1 = acquire_file_lock(&lock_path).unwrap();
        let lock2 = acquire_file_lock(&lock_path);
        assert!(lock2.is_err());
    }

    #[test]
    fn test_lock_released_on_drop() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join(".knot.lock");
        {
            let _lock = acquire_file_lock(&lock_path).unwrap();
        }
        let lock2 = acquire_file_lock(&lock_path);
        assert!(lock2.is_ok());
    }

    #[test]
    fn test_fresh_lock_not_stale() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join(".knot.lock");
        File::create(&lock_path).unwrap();
        assert!(!is_lock_stale(&lock_path, Duration::from_secs(3600)));
    }

    #[test]
    fn test_remove_stale_lock_removes_file() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join(".knot.lock");
        File::create(&lock_path).unwrap();
        assert!(lock_path.exists());
        assert!(remove_stale_lock(&lock_path));
        assert!(!lock_path.exists());
    }

    #[test]
    fn test_remove_stale_lock_nonexistent() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join("nonexistent.lock");
        assert!(!remove_stale_lock(&lock_path));
    }

    #[test]
    fn test_repo_lock_path_is_outside_repo_dir() {
        let workspace = Path::new("/ws");
        let lock_path = repo_lock_path(workspace, "alpha");
        assert_eq!(lock_path, workspace.join(".locks").join("alpha.lock"));
        let repo_dir = crate::models::repo_local_path("/ws", "alpha");
        assert!(!lock_path.starts_with(&repo_dir));
    }

    #[test]
    fn test_repo_lock_path_does_not_collide_with_repo_named_locks() {
        let workspace = Path::new("/ws");
        let repo_dir = crate::models::repo_local_path("/ws", "locks");
        assert!(!repo_lock_path(workspace, "alpha").starts_with(&repo_dir));
    }

    #[test]
    fn test_lock_survives_wipe_of_repo_dir() {
        let workspace = TempDir::new().unwrap();
        let ws = workspace.path().to_string_lossy().into_owned();
        let repo_dir = crate::models::repo_local_path(&ws, "alpha");
        fs::create_dir_all(&repo_dir).unwrap();
        let lock_path = repo_lock_path(workspace.path(), "alpha");
        let _held = acquire_file_lock(&lock_path).unwrap();

        // The worker wipes the repo dir under the lock before a fresh clone.
        fs::remove_dir_all(&repo_dir).unwrap();

        assert!(lock_path.exists());
        assert!(
            acquire_file_lock(&lock_path).is_err(),
            "a second node must not acquire the lock after the repo dir is wiped"
        );
    }

    #[test]
    fn test_is_lock_held_tracks_the_holder() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join("alpha.lock");
        assert!(!is_lock_held(&lock_path), "a missing file is never held");

        let held = acquire_file_lock(&lock_path).unwrap();
        assert!(is_lock_held(&lock_path));
        drop(held);
        assert!(!is_lock_held(&lock_path), "the file outlives the lock");
        assert!(
            acquire_file_lock(&lock_path).is_ok(),
            "the probe must release the lock it took"
        );
    }

    /// Issue #86: NFSv4 only gives an exclusive lock on a file opened for
    /// writing. Local disks do not mind, so the probe's open mode shows here
    /// through a file its owner may write and not read (root may do both).
    #[cfg(unix)]
    #[test]
    fn test_is_lock_held_opens_the_file_for_writing() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join("alpha.lock");
        let held = acquire_file_lock(&lock_path).unwrap();
        fs::set_permissions(&lock_path, fs::Permissions::from_mode(0o200)).unwrap();
        assert!(is_lock_held(&lock_path));
        drop(held);
        assert!(!is_lock_held(&lock_path));
    }

    /// Issue #86: a lock file that cannot be probed is held, on a doubt. Only
    /// a missing one is free without a probe.
    #[cfg(unix)]
    #[test]
    fn test_a_lock_that_cannot_be_probed_is_held() {
        let dir = TempDir::new().unwrap();
        let not_a_dir = dir.path().join("file");
        fs::write(&not_a_dir, "").unwrap();
        assert!(is_lock_held(&not_a_dir.join("alpha.lock")));
    }

    /// The probe leaves the lock file's age alone: `recover_stale_lock` tells
    /// a crashed job by it.
    #[test]
    fn test_is_lock_held_keeps_the_modification_time() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join("alpha.lock");
        let hour = Duration::from_secs(3600);
        let file = File::create(&lock_path).unwrap();
        file.set_modified(std::time::SystemTime::now() - 2 * hour)
            .unwrap();
        drop(file);
        assert!(!is_lock_held(&lock_path));
        assert!(is_lock_stale(&lock_path, hour));
    }

    #[tokio::test]
    async fn test_acquire_with_retry_waits_out_a_brief_holder() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join("alpha.lock");
        let held = acquire_file_lock(&lock_path).unwrap();
        let release = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            drop(held);
        });

        assert!(acquire_file_lock_with_retry(&lock_path).await.is_ok());
        release.await.unwrap();
    }

    #[tokio::test]
    async fn test_acquire_with_retry_reports_a_lasting_holder() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join("alpha.lock");
        let _held = acquire_file_lock(&lock_path).unwrap();
        assert!(acquire_file_lock_with_retry(&lock_path).await.is_err());
    }

    #[test]
    fn test_lock_creates_parent_directory() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join("subdir").join(".knot.lock");
        let lock = acquire_file_lock(&lock_path);
        assert!(lock.is_ok());
        assert!(lock_path.exists());
    }

    #[test]
    fn test_waiting_lock_is_taken_once_the_holder_releases_it() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join("shared.lock");
        let held = acquire_file_lock(&lock_path).unwrap();
        let holder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(held);
        });
        let started = Instant::now();
        let lock = acquire_file_lock_waiting(&lock_path, Duration::from_secs(5));
        assert!(lock.is_ok(), "{:?}", lock.err());
        assert!(started.elapsed() >= Duration::from_millis(80));
        holder.join().unwrap();
        assert!(
            acquire_file_lock(&lock_path).is_err(),
            "the waiter holds it now"
        );
    }

    #[test]
    fn test_waiting_lock_gives_up_after_the_timeout() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join("shared.lock");
        let _held = acquire_file_lock(&lock_path).unwrap();
        let started = Instant::now();
        let err = acquire_file_lock_waiting(&lock_path, Duration::from_millis(100))
            .err()
            .expect("the lock stays held");
        assert!(started.elapsed() >= Duration::from_millis(100));
        assert!(err.to_string().contains("still locked"), "{err}");
    }

    #[test]
    fn test_waiting_lock_returns_other_errors_at_once() {
        let dir = TempDir::new().unwrap();
        let not_a_dir = dir.path().join("file");
        std::fs::write(&not_a_dir, "").unwrap();
        let started = Instant::now();
        assert!(
            acquire_file_lock_waiting(&not_a_dir.join("x.lock"), Duration::from_secs(5)).is_err()
        );
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn test_contention_is_recognised() {
        assert!(is_contended(&fs2::lock_contended_error()));
        assert!(!is_contended(&std::io::Error::from(
            std::io::ErrorKind::NotFound
        )));
    }
}
