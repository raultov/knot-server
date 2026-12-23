use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crate::locking::{is_lock_held, is_lock_stale, remove_stale_lock, repo_lock_path};
use crate::models::AppState;
use crate::models::{IndexJob, JobKind, RepoEntry, RepoStatus};

/// The longest a [`Pacer`] sleeps before it looks at the wall clock again,
/// and so the longest a pass can be late after the host resumes.
const MAX_NAP: Duration = Duration::from_secs(60);

/// Runs a loop every `period` of wall-clock time, the first pass at once.
/// `tokio::time::interval` counts on a clock that stops while the host is
/// suspended, so a daily pass on a laptop asleep most of the night ran days
/// late (issue #57).
pub(crate) struct Pacer {
    period: Duration,
    next: SystemTime,
}

impl Pacer {
    pub(crate) fn new(period: Duration) -> Self {
        Self {
            period,
            next: SystemTime::now(),
        }
    }

    /// Start the period again from now: the next pass is a period after it.
    pub(crate) fn restart(&mut self) {
        self.next = self.after(SystemTime::now());
    }

    /// Wait for the next pass.
    pub(crate) async fn wait(&mut self) {
        while let Some(nap) = self.nap(SystemTime::now()) {
            tokio::time::sleep(nap).await;
        }
    }

    /// `None` when a pass is due at `now`, the next one then being a period
    /// later; otherwise how long to sleep before looking again. A wall clock
    /// set back by more than a period delays the next pass by one period.
    fn nap(&mut self, now: SystemTime) -> Option<Duration> {
        match self.next.duration_since(now) {
            Ok(remaining) if !remaining.is_zero() => {
                if remaining > self.period {
                    self.next = self.after(now);
                }
                Some(remaining.min(self.period).min(MAX_NAP))
            }
            _ => {
                self.next = self.after(now);
                None
            }
        }
    }

    /// A period after `now`, or a year for a period too long to add.
    fn after(&self, now: SystemTime) -> SystemTime {
        now.checked_add(self.period)
            .or_else(|| now.checked_add(Duration::from_secs(365 * 86_400)))
            .unwrap_or(now + MAX_NAP)
    }
}

pub async fn scheduler_loop(
    state: Arc<AppState>,
    poll_interval_secs: u64,
    stale_lock_timeout_secs: u64,
    max_index_age_secs: u64,
) {
    // The first pass runs at startup: a server restarted more often than the
    // poll interval would otherwise never run one (issue #57).
    let mut pacer = Pacer::new(Duration::from_secs(poll_interval_secs));
    loop {
        pacer.wait().await;
        run_scheduler_iteration(
            &state,
            stale_lock_timeout_secs,
            max_index_age_secs,
            poll_interval_secs,
        );
    }
}

/// The job that resumes an interrupted repository: the `Clone` it was queued
/// for or that was requested since (issue #82), otherwise an incremental
/// `Pull` when a checkout exists, and a `Clone` when none does (the worker
/// wipes and starts from scratch). A local source's mirror has no `.git`: the
/// mirror itself is its checkout (issue #69).
pub(crate) fn recovery_job(repo: &RepoEntry) -> IndexJob {
    let repo_id = repo.id.clone();
    let requested = repo.queued_job.max(repo.pending_job);
    if requested != Some(JobKind::Clone) && has_checkout(repo) {
        IndexJob::Pull { repo_id }
    } else {
        IndexJob::Clone { repo_id }
    }
}

/// Whether `repo` has a checkout to resume from: a `.git`, or the mirror
/// directory of a local source.
pub(crate) fn has_checkout(repo: &RepoEntry) -> bool {
    let local = Path::new(&repo.local_path);
    local.join(".git").exists() || (crate::local_sync::is_local_path(&repo.url) && local.is_dir())
}

/// Periodically re-enqueue repositories left in an in-progress status by a
/// worker that died, independently of the (by default daily) scheduler poll.
pub async fn stuck_repo_loop(state: Arc<AppState>, check_interval_secs: u64) {
    let mut interval = tokio::time::interval(Duration::from_secs(check_interval_secs));
    interval.tick().await;
    let mut suspects = HashSet::new();
    loop {
        interval.tick().await;
        heal_stuck_repos(&state, &mut suspects);
    }
}

/// One self-healing pass. A worker holds the repository lock for the whole
/// job, so a repo in `cloning` / `pulling` / `indexing` whose lock nobody
/// holds has no job behind it: its worker crashed, or it was claimed by a
/// second knot-server that exited before serving (issue #10). Such a repo is
/// only re-enqueued when two consecutive passes see it, which rules out the
/// instant between a worker's claim and its lock. `suspects` carries the repos
/// seen on the previous pass. Returns the number of repos re-enqueued.
pub(crate) fn heal_stuck_repos(state: &Arc<AppState>, suspects: &mut HashSet<String>) -> usize {
    let repos = {
        let mut registry = state.registry.lock().unwrap();
        registry.list().to_vec()
    };

    let mut seen_now = HashSet::new();
    let mut healed = 0;
    for repo in repos.iter().filter(|r| is_in_progress(&r.status)) {
        let lock_path = repo_lock_path(Path::new(&state.workspace_dir), &repo.id);
        if is_lock_held(&lock_path) {
            continue;
        }
        if !suspects.contains(&repo.id) {
            seen_now.insert(repo.id.clone());
            continue;
        }
        if requeue_stuck_repo(state, repo) {
            healed += 1;
        }
    }
    *suspects = seen_now;
    healed
}

fn is_in_progress(status: &RepoStatus) -> bool {
    matches!(
        status,
        RepoStatus::Cloning | RepoStatus::Pulling | RepoStatus::Indexing
    )
}

/// Move a stuck repo back to `Queued` and enqueue its recovery job. The
/// transition is a CAS, so a repo that moved on since the pass listed it is
/// left alone. Returns `true` when a job was enqueued.
fn requeue_stuck_repo(state: &Arc<AppState>, repo: &RepoEntry) -> bool {
    let job = recovery_job(repo);
    let mut registry = state.registry.lock().unwrap();
    let in_progress = [
        RepoStatus::Cloning,
        RepoStatus::Pulling,
        RepoStatus::Indexing,
    ];
    if !matches!(
        registry.requeue(&repo.id, &in_progress, job.kind()),
        Ok(true)
    ) {
        return false;
    }
    tracing::warn!(
        "Recovering stuck repo '{}' (was {}): no worker holds its lock, enqueuing {:?}",
        repo.id,
        repo.status,
        job
    );
    if state.job_tx.try_send(job).is_err() {
        let _ = registry.update_status(&repo.id, RepoStatus::Pending);
        return false;
    }
    true
}

/// Remove a stale lock, re-queue the repo, and enqueue its recovery job.
/// Returns `Some(enqueued)` when a stale lock was found (regardless of whether
/// the channel send succeeded), `None` when there is no orphaned lock.
///
/// Every job leaves its lock file behind, unlocked, so an old lock file only
/// means a crashed job when the repo is still in `cloning` / `pulling` /
/// `indexing`. On an idle repo it is the last job's file (issue #22).
fn recover_stale_lock(
    state: &Arc<AppState>,
    repo: &crate::models::RepoEntry,
    lock_path: &Path,
    threshold: Duration,
) -> Option<bool> {
    // An old lock file can still be held by a long job: removing it would let
    // another node lock a new file at the same path and index concurrently.
    if !is_in_progress(&repo.status)
        || !lock_path.exists()
        || !is_lock_stale(lock_path, threshold)
        || is_lock_held(lock_path)
    {
        return None;
    }
    tracing::warn!(
        "Stale lock detected for {} at {} (removing and re-enqueuing)",
        repo.id,
        lock_path.display()
    );
    remove_stale_lock(lock_path);
    Some(requeue_stuck_repo(state, repo))
}

/// Pick up a `Pending` repo whose lock nobody holds and enqueue it. The
/// `Pending → Queued` transition is a CAS so duplicate enqueues are
/// impossible. Returns `true` when a job was successfully enqueued.
///
/// The caller is responsible for verifying `status == Pending` and that the
/// lock is not held before calling this function.
fn pickup_pending_repo(state: &Arc<AppState>, repo: &RepoEntry) -> bool {
    let job = recovery_job(repo);
    let mut registry = state.registry.lock().unwrap();
    match registry.requeue(&repo.id, &[RepoStatus::Pending], job.kind()) {
        Ok(true) => {
            tracing::info!(
                "Picking up Pending repo '{}' (no lock), enqueuing {:?}",
                repo.id,
                job
            );
            if state.job_tx.try_send(job).is_err() {
                let _ = registry.update_status(&repo.id, RepoStatus::Pending);
                false
            } else {
                true
            }
        }
        Ok(false) => {
            tracing::debug!(
                "Repo '{}' no longer Pending, scheduler skipped enqueue",
                repo.id
            );
            false
        }
        Err(e) => {
            tracing::warn!(
                "Failed to claim Pending repo '{}' for enqueue: {e}",
                repo.id
            );
            false
        }
    }
}

/// Enqueue a Pull job when the repo is due: its index reaches the maximum
/// age within half a poll interval, so that it is synced at the pass nearest
/// that age. `last_indexed` is stamped when a job ends, so with a poll
/// interval equal to the maximum age, a strict comparison skipped every
/// other pass and synced at twice the interval (issue #57). A queued
/// repository is left to its job, on whichever node: every node runs this
/// pass, and would fill its queue with the jobs of the others. Returns `true`
/// when a job was successfully enqueued.
fn enqueue_if_overdue(
    state: &Arc<AppState>,
    repo: &crate::models::RepoEntry,
    max_index_age_secs: u64,
    poll_interval_secs: u64,
) -> bool {
    if repo.status == RepoStatus::Queued {
        return false;
    }
    let Some(ref last_indexed_str) = repo.last_indexed else {
        return false;
    };
    let Ok(elapsed) = crate::time_utils::elapsed_since_iso8601(last_indexed_str) else {
        return false;
    };
    if !is_due(elapsed, max_index_age_secs, poll_interval_secs) {
        return false;
    }
    tracing::info!(
        "Repository {} last indexed {} ago (threshold: {}s), enqueuing Pull job",
        repo.id,
        elapsed.as_secs(),
        max_index_age_secs
    );
    // Through the registry: a Pull enqueued without moving the repo to
    // `Queued` would be dropped as stale by the worker's claim.
    match crate::jobs::request_job(state, &repo.id, JobKind::Pull) {
        crate::jobs::JobOutcome::Enqueued => true,
        crate::jobs::JobOutcome::QueueFull => {
            tracing::warn!(
                "Repository {} is due, but the job queue is full: it is retried on the next pass",
                repo.id
            );
            false
        }
        _ => false,
    }
}

/// Whether an index `elapsed` old reaches `max_index_age_secs` within half
/// of `poll_interval_secs`.
fn is_due(elapsed: Duration, max_index_age_secs: u64, poll_interval_secs: u64) -> bool {
    elapsed + Duration::from_secs(poll_interval_secs) / 2 > Duration::from_secs(max_index_age_secs)
}

/// A single scheduler poll: scan every repo for stale locks, pick up stuck
/// `Pending` repos, and enqueue overdue re-indexing. Extracted into its own
/// function so the whole iteration is one `scheduler_poll` span; the body is
/// fully synchronous (no `.await`), so the span guard is held safely.
#[tracing::instrument(
    name = "scheduler_poll",
    skip_all,
    fields(
        otel.kind = "internal",
        repos_checked = tracing::field::Empty,
        jobs_enqueued = tracing::field::Empty,
        stale_locks_recovered = tracing::field::Empty,
    )
)]
fn run_scheduler_iteration(
    state: &Arc<AppState>,
    stale_lock_timeout_secs: u64,
    max_index_age_secs: u64,
    poll_interval_secs: u64,
) {
    tracing::info!("Scheduler: checking repositories for stale locks and overdue indexing");

    let repos = {
        let mut registry = state.registry.lock().unwrap();
        registry.list().to_vec()
    };

    let mut jobs_enqueued: u64 = 0;
    let mut stale_locks_recovered: u64 = 0;

    for repo in &repos {
        let lock_path = repo_lock_path(Path::new(&state.workspace_dir), &repo.id);
        let threshold = Duration::from_secs(stale_lock_timeout_secs);

        if let Some(enqueued) = recover_stale_lock(state, repo, &lock_path, threshold) {
            stale_locks_recovered += 1;
            if enqueued {
                jobs_enqueued += 1;
            }
            continue;
        }

        // The lock file outlives every job, so only a live holder matters
        // (issue #21).
        if repo.status == RepoStatus::Pending && !is_lock_held(&lock_path) {
            if pickup_pending_repo(state, repo) {
                jobs_enqueued += 1;
            }
            continue;
        }

        if enqueue_if_overdue(state, repo, max_index_age_secs, poll_interval_secs) {
            jobs_enqueued += 1;
        }
    }

    let span = tracing::Span::current();
    span.record("repos_checked", repos.len() as u64);
    span.record("jobs_enqueued", jobs_enqueued);
    span.record("stale_locks_recovered", stale_locks_recovered);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::tests_common::{create_test_state_with_rx, make_test_repo as make_repo};
    use std::time::Duration;
    use tempfile::TempDir;

    #[tokio::test]
    async fn test_enqueue_if_overdue_no_last_indexed() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, _rx) = create_test_state_with_rx(&workspace).await;

        let repo = make_repo("r1", &workspace.join("r1"), RepoStatus::Indexed);
        // no last_indexed → must return false
        assert!(!enqueue_if_overdue(&state, &repo, 3600, 60));
    }

    #[tokio::test]
    async fn test_enqueue_if_overdue_recent_timestamp_returns_false() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, _rx) = create_test_state_with_rx(&workspace).await;

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let mut repo = make_repo("r2", &workspace.join("r2"), RepoStatus::Indexed);
        repo.last_indexed = Some(crate::time_utils::format_iso8601(now - 60));

        assert!(!enqueue_if_overdue(&state, &repo, 3600, 60));
    }

    #[tokio::test]
    async fn test_enqueue_if_overdue_old_timestamp_returns_true() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;

        let mut repo = make_repo("r3", &workspace.join("r3"), RepoStatus::Indexed);
        repo.last_indexed = Some("2020-01-01T00:00:00Z".into());
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        assert!(enqueue_if_overdue(&state, &repo, 3600, 60));
        assert!(rx.try_recv().is_ok(), "expected a job in the channel");
        // Queued, so the worker claims the job instead of dropping it as stale.
        let status = state
            .registry
            .lock()
            .unwrap()
            .get("r3")
            .unwrap()
            .status
            .clone();
        assert_eq!(status, RepoStatus::Queued);
    }

    #[tokio::test]
    async fn test_enqueue_if_overdue_defers_while_a_job_runs() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;

        let mut repo = make_repo("r5", &workspace.join("r5"), RepoStatus::Indexing);
        repo.last_indexed = Some("2020-01-01T00:00:00Z".into());
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        assert!(!enqueue_if_overdue(&state, &repo, 3600, 60));
        assert!(rx.try_recv().is_err(), "no job while one is running");
        let entry = state.registry.lock().unwrap().get("r5").unwrap().clone();
        assert_eq!(entry.status, RepoStatus::Indexing);
        assert_eq!(entry.pending_job, Some(JobKind::Pull));
    }

    /// Issue #79: every node runs this pass, so a repository another node
    /// has queued is left to it. Only a request takes it over.
    #[tokio::test]
    async fn test_enqueue_if_overdue_leaves_a_queued_repo_to_its_job() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;
        let mut repo = make_repo("r6", &workspace.join("r6"), RepoStatus::Queued);
        repo.last_indexed = Some("2020-01-01T00:00:00Z".into());
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        assert!(!enqueue_if_overdue(&state, &repo, 3600, 60));
        assert!(rx.try_recv().is_err());
    }

    /// Issue #82: a repository queued, or waiting, for a `Clone` is recovered
    /// with one although the checkout it replaces is still there.
    #[test]
    fn test_recovery_job_runs_the_clone_it_was_queued_for() {
        let dir = TempDir::new().unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        let mut repo = make_repo("r7", dir.path(), RepoStatus::Queued);
        let (pull, clone) = (Some(JobKind::Pull), Some(JobKind::Clone));
        for (queued, pending, expected) in [
            (None, None, JobKind::Pull),
            (pull, None, JobKind::Pull),
            (clone, None, JobKind::Clone),
            (clone, pull, JobKind::Clone),
            (pull, clone, JobKind::Clone),
        ] {
            (repo.queued_job, repo.pending_job) = (queued, pending);
            let job = recovery_job(&repo).kind();
            assert_eq!(job, expected, "{queued:?}, {pending:?}");
        }
    }

    #[tokio::test]
    async fn test_pickup_pending_repo_enqueues_and_transitions() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;

        let repo = make_repo("r4", &workspace.join("r4"), RepoStatus::Pending);
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        let enqueued = pickup_pending_repo(&state, &repo);
        assert!(enqueued);
        assert!(rx.try_recv().is_ok(), "expected a job in the channel");

        let entry = state.registry.lock().unwrap().get("r4").unwrap().clone();
        assert_eq!(entry.status, RepoStatus::Queued);
        assert_eq!(entry.queued_job, Some(JobKind::Clone), "for the claim");
    }

    #[tokio::test]
    async fn test_pickup_pending_repo_noop_when_already_claimed() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;

        // Register as Indexed (not Pending) — CAS must fail → no enqueue
        let repo = make_repo("r5", &workspace.join("r5"), RepoStatus::Indexed);
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        let enqueued = pickup_pending_repo(&state, &repo);
        assert!(!enqueued);
        assert!(rx.try_recv().is_err(), "expected no job in the channel");
    }

    fn add_repo(state: &Arc<AppState>, workspace: &Path, id: &str, status: RepoStatus) {
        let repo = make_repo(id, &workspace.join(id), status);
        state.registry.lock().unwrap().add_or_replace(repo).unwrap();
    }

    fn status_of(state: &Arc<AppState>, id: &str) -> RepoStatus {
        state
            .registry
            .lock()
            .unwrap()
            .get(id)
            .unwrap()
            .status
            .clone()
    }

    /// Issue #10: a repo left in `cloning` with no worker holding its lock is
    /// re-enqueued, but only on the second consecutive sighting.
    #[tokio::test]
    async fn test_heal_stuck_repos_requeues_on_second_sighting() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;
        add_repo(&state, &workspace, "stuck", RepoStatus::Cloning);
        add_repo(&state, &workspace, "done", RepoStatus::Indexed);

        let mut suspects = HashSet::new();
        assert_eq!(heal_stuck_repos(&state, &mut suspects), 0);
        assert_eq!(status_of(&state, "stuck"), RepoStatus::Cloning);
        assert!(
            rx.try_recv().is_err(),
            "the first sighting must not enqueue"
        );

        assert_eq!(heal_stuck_repos(&state, &mut suspects), 1);
        let stuck = state.registry.lock().unwrap().get("stuck").cloned();
        let stuck = stuck.unwrap();
        assert_eq!(stuck.status, RepoStatus::Queued);
        assert_eq!(stuck.queued_job, Some(JobKind::Clone), "for the claim");
        match rx.try_recv() {
            Ok(IndexJob::Clone { repo_id }) => assert_eq!(repo_id, "stuck"),
            other => panic!("expected a Clone job for 'stuck', got {other:?}"),
        }
        assert!(rx.try_recv().is_err(), "only the stuck repo is re-enqueued");
        assert_eq!(status_of(&state, "done"), RepoStatus::Indexed);
    }

    #[tokio::test]
    async fn test_heal_stuck_repos_leaves_a_locked_repo_alone() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;
        add_repo(&state, &workspace, "busy", RepoStatus::Indexing);
        let _held = crate::locking::acquire_file_lock(&repo_lock_path(&workspace, "busy")).unwrap();

        let mut suspects = HashSet::new();
        for _ in 0..3 {
            assert_eq!(heal_stuck_repos(&state, &mut suspects), 0);
        }
        assert_eq!(status_of(&state, "busy"), RepoStatus::Indexing);
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn test_heal_stuck_repos_forgets_a_repo_that_moved_on() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;
        add_repo(&state, &workspace, "claimed", RepoStatus::Cloning);

        let mut suspects = HashSet::new();
        heal_stuck_repos(&state, &mut suspects);
        // The worker finished in between: the next passes start from scratch.
        state
            .registry
            .lock()
            .unwrap()
            .update_status("claimed", RepoStatus::Indexed)
            .unwrap();
        assert_eq!(heal_stuck_repos(&state, &mut suspects), 0);
        assert!(suspects.is_empty());

        state
            .registry
            .lock()
            .unwrap()
            .update_status("claimed", RepoStatus::Pulling)
            .unwrap();
        assert_eq!(
            heal_stuck_repos(&state, &mut suspects),
            0,
            "a new in-progress status needs two sightings again"
        );
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn test_recover_stale_lock_never_removes_a_held_lock() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;
        add_repo(&state, &workspace, "long", RepoStatus::Indexing);
        let lock_path = repo_lock_path(&workspace, "long");
        let held = crate::locking::acquire_file_lock(&lock_path).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(7200);
        std::fs::File::options()
            .write(true)
            .open(&lock_path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let repo = state.registry.lock().unwrap().get("long").unwrap().clone();

        let threshold = Duration::from_secs(3600);
        assert_eq!(
            recover_stale_lock(&state, &repo, &lock_path, threshold),
            None
        );
        assert!(lock_path.exists(), "a held lock file must stay");
        assert!(rx.try_recv().is_err());

        drop(held);
        assert_eq!(
            recover_stale_lock(&state, &repo, &lock_path, threshold),
            Some(true),
            "an old lock nobody holds is still recovered"
        );
        assert_eq!(status_of(&state, "long"), RepoStatus::Queued);
        assert!(rx.try_recv().is_ok(), "the recovery job is enqueued");
    }

    /// The lock file a finished job leaves behind, unlocked, `age` old.
    fn leave_old_lock(workspace: &Path, id: &str, age: Duration) -> std::path::PathBuf {
        let lock_path = repo_lock_path(workspace, id);
        drop(crate::locking::acquire_file_lock(&lock_path).unwrap());
        std::fs::File::options()
            .write(true)
            .open(&lock_path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - age)
            .unwrap();
        lock_path
    }

    /// Issue #22: an idle repo's old lock file is not an orphaned job.
    #[tokio::test]
    async fn test_recover_stale_lock_leaves_an_idle_repo_alone() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;
        let lock_path = leave_old_lock(&workspace, "idle", Duration::from_secs(7200));
        let threshold = Duration::from_secs(3600);

        for status in [RepoStatus::Indexed, RepoStatus::Error, RepoStatus::Queued] {
            add_repo(&state, &workspace, "idle", status.clone());
            let repo = state.registry.lock().unwrap().get("idle").unwrap().clone();
            assert_eq!(
                recover_stale_lock(&state, &repo, &lock_path, threshold),
                None,
                "a {status} repo has no orphaned lock"
            );
            assert_eq!(status_of(&state, "idle"), status);
        }
        assert!(lock_path.exists());
        assert!(rx.try_recv().is_err());
    }

    /// Issue #22: a whole scheduler pass does not re-index an idle repo
    /// before its max age because of the lock file its last job left.
    #[tokio::test]
    async fn test_scheduler_iteration_ignores_an_idle_repos_old_lock_file() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;
        let mut repo = make_repo("idle", &workspace.join("idle"), RepoStatus::Indexed);
        repo.last_indexed = Some(crate::time_utils::chrono_now());
        state.registry.lock().unwrap().add_or_replace(repo).unwrap();
        leave_old_lock(&workspace, "idle", Duration::from_secs(10));

        for _ in 0..3 {
            run_scheduler_iteration(&state, 3, 86_400, 60);
        }
        assert_eq!(status_of(&state, "idle"), RepoStatus::Indexed);
        assert!(rx.try_recv().is_err(), "an idle repo is not re-indexed");
    }

    /// Issue #21: a repo left `Pending` by a full queue is picked up although
    /// the lock file of the job that just ended is still on disk.
    #[tokio::test]
    async fn test_scheduler_iteration_picks_up_a_pending_repo_with_a_lock_file() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;
        add_repo(&state, &workspace, "pend", RepoStatus::Pending);
        leave_old_lock(&workspace, "pend", Duration::ZERO);

        run_scheduler_iteration(&state, 3600, 86_400, 60);
        assert_eq!(status_of(&state, "pend"), RepoStatus::Queued);
        match rx.try_recv() {
            Ok(IndexJob::Clone { repo_id }) => assert_eq!(repo_id, "pend"),
            other => panic!("expected a Clone job for 'pend', got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_scheduler_iteration_leaves_a_pending_repo_with_a_held_lock() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;
        add_repo(&state, &workspace, "pend", RepoStatus::Pending);
        let _held = crate::locking::acquire_file_lock(&repo_lock_path(&workspace, "pend")).unwrap();

        run_scheduler_iteration(&state, 3600, 86_400, 60);
        assert_eq!(status_of(&state, "pend"), RepoStatus::Pending);
        assert!(rx.try_recv().is_err());
    }

    /// Issue #57: the first pass is due at once; the next one a period of
    /// wall-clock time later, however long the sleeps in between lasted.
    #[test]
    fn test_pacer_follows_the_wall_clock() {
        let period = Duration::from_secs(600);
        let mut pacer = Pacer::new(period);
        let start = pacer.next;
        assert_eq!(pacer.nap(start), None, "the first pass runs at startup");
        assert_eq!(pacer.nap(start), Some(MAX_NAP), "naps are capped");
        assert_eq!(
            pacer.nap(start + Duration::from_secs(590)),
            Some(Duration::from_secs(10))
        );
        // A host suspended for hours: the pass is due as soon as it wakes.
        let resumed = start + Duration::from_secs(5 * 3600);
        assert_eq!(pacer.nap(resumed), None);
        assert_eq!(pacer.next, resumed + period);
        // A pass that outlasts the period: the next one is a period after it.
        let before = SystemTime::now();
        pacer.restart();
        assert!(pacer.next >= before + period);
    }

    #[test]
    fn test_pacer_takes_any_period() {
        let mut pacer = Pacer::new(Duration::from_secs(u64::MAX));
        assert_eq!(pacer.nap(pacer.next), None);
        assert!(pacer.nap(SystemTime::now()).is_some());
        assert!(is_due(Duration::from_secs(1), 1, u64::MAX));
    }

    #[test]
    fn test_pacer_survives_a_clock_set_back() {
        let period = Duration::from_secs(600);
        let mut pacer = Pacer::new(period);
        let start = pacer.next;
        assert_eq!(pacer.nap(start), None);
        let set_back = start - Duration::from_secs(86_400);
        assert_eq!(pacer.nap(set_back), Some(MAX_NAP));
        assert_eq!(pacer.next, set_back + period, "one period, not a day");
    }

    /// Issue #57: with a poll interval equal to the maximum age, a repository
    /// synced on one pass is due on the next one, not every other pass; one
    /// synced half a poll or more before its age is due waits a pass.
    #[test]
    fn test_is_due_at_the_pass_nearest_the_maximum_age() {
        let age = |secs| Duration::from_secs(secs);
        // Synced on the last pass: its job ended a few seconds after it.
        assert!(is_due(age(600 - 5), 600, 600));
        assert!(!is_due(age(200), 600, 600));
        assert!(is_due(age(301), 600, 600));
        // A daily age polled hourly: due within half an hour of the age.
        assert!(!is_due(age(23 * 3600), 86_400, 3600));
        assert!(is_due(age(23 * 3600 + 1801), 86_400, 3600));
        assert!(!is_due(age(60), 3600, 60));
    }

    #[test]
    fn test_elapsed_since_iso8601() {
        let ts = "2020-01-01T00:00:00Z";
        let elapsed = crate::time_utils::elapsed_since_iso8601(ts);
        assert!(elapsed.is_ok());
        let secs = elapsed.unwrap().as_secs();
        // Should be several years (from 2020 to now)
        assert!(secs > 100_000_000, "Expected >100M seconds, got {secs}");
    }

    #[test]
    fn test_elapsed_recent_timestamp() {
        // A timestamp just 60 seconds ago
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let recent = now - 60;

        // Build ISO 8601 from recent
        let ts = crate::time_utils::format_iso8601(recent);

        let elapsed = crate::time_utils::elapsed_since_iso8601(&ts).unwrap();
        assert!(
            elapsed.as_secs() <= 120,
            "Expected <=120s, got {}",
            elapsed.as_secs()
        );
    }

    #[test]
    fn test_elapsed_invalid_format() {
        assert!(crate::time_utils::elapsed_since_iso8601("not-a-timestamp").is_err());
        assert!(crate::time_utils::elapsed_since_iso8601("").is_err());
    }

    #[test]
    fn test_stale_lock_cleanup_integration() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join(".knot.lock");
        std::fs::File::create(&lock_path).unwrap();

        // Lock is fresh
        assert!(!is_lock_stale(&lock_path, Duration::from_secs(3600)));

        // Remove it cleanly
        assert!(remove_stale_lock(&lock_path));
        assert!(!lock_path.exists());
    }
}
