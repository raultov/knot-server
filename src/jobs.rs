//! Requesting indexing jobs without losing them. A request on a repository
//! that is queued or being indexed is recorded on the registry entry instead
//! of enqueuing a job the worker would drop as stale (issue #17).

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::mpsc;
use tokio::sync::mpsc::error::{SendError, TrySendError};

use crate::models::{AppState, IndexJob, JobKind, RepoStatus};
use crate::registry::JobRequest;

/// This node's job queue, from the side that fills it. The registry says that
/// a repository is `Queued`, not on which node, and a queue dies with its
/// node (issue #79): this one also knows which repositories have a job in it.
#[derive(Clone)]
pub struct JobSender {
    tx: mpsc::Sender<IndexJob>,
    /// The repositories with a job in the channel, or held back by a task
    /// that will send it. One with two jobs leaves the set with the first the
    /// worker receives: at worst a request then adds a third, and those left
    /// over do no harm ([`crate::registry::Registry::claim_job`]).
    waiting: Arc<Mutex<HashSet<String>>>,
}

impl JobSender {
    /// A queue of `capacity` jobs, and the end the worker reads.
    pub fn channel(capacity: usize) -> (Self, mpsc::Receiver<IndexJob>) {
        let (tx, rx) = mpsc::channel(capacity);
        let waiting = Arc::default();
        (Self { tx, waiting }, rx)
    }

    /// Queue `job`, unless the queue is full or the worker is gone.
    pub fn try_send(&self, job: IndexJob) -> Result<(), TrySendError<IndexJob>> {
        let repo_id = job.repo_id().to_string();
        // Locked across the send: the worker may receive the job at once, and
        // `received` must not run before the repository is in the set.
        let mut waiting = self.waiting();
        self.tx.try_send(job)?;
        waiting.insert(repo_id);
        Ok(())
    }

    /// Queue `job` once there is room for it.
    pub async fn send(&self, job: IndexJob) -> Result<(), SendError<IndexJob>> {
        self.hold(&job);
        self.tx.send(job).await
    }

    /// Count `job`, which the caller will send later, as already queued.
    pub fn hold(&self, job: &IndexJob) {
        self.waiting().insert(job.repo_id().to_string());
    }

    /// The worker has received a job of `repo_id`.
    pub fn received(&self, repo_id: &str) {
        self.waiting().remove(repo_id);
    }

    /// Whether a job of `repo_id` waits on this node.
    pub fn has_job_of(&self, repo_id: &str) -> bool {
        self.waiting().contains(repo_id)
    }

    /// How many more jobs fit in the queue.
    pub fn capacity(&self) -> usize {
        self.tx.capacity()
    }

    /// How many jobs fit in the queue when it is empty.
    pub fn max_capacity(&self) -> usize {
        self.tx.max_capacity()
    }

    fn waiting(&self) -> MutexGuard<'_, HashSet<String>> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What happened to a job request.
#[derive(Debug, PartialEq)]
pub enum JobOutcome {
    /// A job was enqueued.
    Enqueued,
    /// A job already queued for the repository covers the request.
    AlreadyQueued,
    /// A job is running (or queued, for a `Clone` request): the request runs
    /// once it ends. `status` is the repository's current status.
    Deferred {
        status: RepoStatus,
    },
    NotFound,
    /// The job channel is full: the repository was left as it was.
    QueueFull,
    /// The registry or the job channel failed.
    Failed(String),
}

/// Request a `kind` job on `repo_id` and enqueue it when the repository is
/// idle, or queued on another node only ([`JobRequest::needs_job`]). The
/// registry lock is held across the enqueue so the `Queued` status and the job
/// in the channel stay consistent.
pub fn request_job(state: &AppState, repo_id: &str, kind: JobKind) -> JobOutcome {
    request(state, repo_id, kind, false)
}

/// Request a clean sync of `repo_id` (issue #44): a `Pull` whose job, or the
/// job already queued or running, rebuilds the index from every file. A
/// request that cannot be enqueued leaves no clean sync pending.
pub fn request_clean_sync(state: &AppState, repo_id: &str) -> JobOutcome {
    request(state, repo_id, JobKind::Pull, true)
}

fn request(state: &AppState, repo_id: &str, kind: JobKind, clean: bool) -> JobOutcome {
    let mut registry = match state.registry.lock() {
        Ok(guard) => guard,
        Err(e) => return JobOutcome::Failed(format!("registry lock poisoned: {e}")),
    };
    let requested = if clean {
        registry
            .request_clean_sync(repo_id)
            .map(|r| r.map(|(request, generation)| (request, Some(generation))))
    } else {
        registry
            .request_job(repo_id, kind)
            .map(|r| r.map(|request| (request, None)))
    };
    let queued_here = state.job_tx.has_job_of(repo_id);
    match requested {
        Ok(None) => JobOutcome::NotFound,
        Ok(Some((request, generation))) if request.needs_job(queued_here) => {
            match state.job_tx.try_send(kind.into_job(repo_id.to_string())) {
                Ok(()) => JobOutcome::Enqueued,
                Err(e) => {
                    let previous = match request {
                        JobRequest::Enqueue { previous } => previous,
                        _ => RepoStatus::Queued,
                    };
                    let _ = registry.withdraw_request(repo_id, previous, generation);
                    match e {
                        TrySendError::Full(_) => JobOutcome::QueueFull,
                        TrySendError::Closed(_) => {
                            JobOutcome::Failed("the job channel is closed".to_string())
                        }
                    }
                }
            }
        }
        Ok(Some((JobRequest::Deferred { status }, _))) => JobOutcome::Deferred { status },
        Ok(Some(_)) => JobOutcome::AlreadyQueued,
        Err(e) => JobOutcome::Failed(e.to_string()),
    }
}

/// Enqueue the job a repository was left `Queued` for by
/// [`crate::registry::Registry::complete_job`] or
/// [`crate::registry::Registry::requeue_pending`]. When the channel is full
/// the repository becomes `Pending` with its pending job kept, so the
/// scheduler picks it up later and the claim still runs that job.
pub fn enqueue_followup(state: &AppState, repo_id: &str, kind: JobKind) {
    if state
        .job_tx
        .try_send(kind.into_job(repo_id.to_string()))
        .is_ok()
    {
        tracing::info!("Enqueued the {kind:?} job requested for '{repo_id}' during the last job");
        return;
    }
    tracing::warn!(
        "Could not enqueue the pending {kind:?} job for '{repo_id}', leaving it Pending"
    );
    if let Ok(mut registry) = state.registry.lock() {
        let _ = registry.transition_status(repo_id, &[RepoStatus::Queued], RepoStatus::Pending);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::tests_common::{create_test_state_with_capacity, make_test_repo};
    use tempfile::TempDir;

    fn add_repo(state: &AppState, id: &str, status: RepoStatus) {
        let local_path = std::path::Path::new(&state.workspace_dir).join(id);
        let repo = make_test_repo(id, &local_path, status);
        state.registry.lock().unwrap().add_or_replace(repo).unwrap();
    }

    /// Issue #79: a repository that is `Queued`, but not on this node, gets a
    /// job here when it is asked for. That job covers the next requests until
    /// the worker receives it.
    #[tokio::test]
    async fn test_a_repository_queued_elsewhere_gets_a_job_here() {
        let dir = TempDir::new().unwrap();
        let (state, mut rx) = create_test_state_with_capacity(dir.path(), 16).await;
        add_repo(&state, "r", RepoStatus::Queued);
        let sync = || request_job(&state, "r", JobKind::Pull);

        assert_eq!(sync(), JobOutcome::Enqueued);
        assert_eq!(sync(), JobOutcome::AlreadyQueued);
        assert_eq!(request_clean_sync(&state, "r"), JobOutcome::AlreadyQueued);
        assert!(matches!(rx.try_recv(), Ok(IndexJob::Pull { .. })));
        assert!(rx.try_recv().is_err(), "one job covers the three");

        // The worker takes it, but another node has claimed the repository,
        // queued it again and gone.
        state.job_tx.received("r");
        assert_eq!(sync(), JobOutcome::Enqueued);
    }

    /// Issue #79: a node without room in its queue refuses the request, and
    /// leaves the repository to the node that may still have it queued.
    #[tokio::test]
    async fn test_a_full_queue_refuses_a_repository_queued_elsewhere() {
        let dir = TempDir::new().unwrap();
        let (state, _rx) = create_test_state_with_capacity(dir.path(), 1).await;
        add_repo(&state, "first", RepoStatus::Indexed);
        add_repo(&state, "elsewhere", RepoStatus::Queued);
        assert_eq!(
            request_job(&state, "first", JobKind::Pull),
            JobOutcome::Enqueued
        );
        for outcome in [
            request_job(&state, "elsewhere", JobKind::Pull),
            request_clean_sync(&state, "elsewhere"),
        ] {
            assert_eq!(outcome, JobOutcome::QueueFull);
        }
        let mut registry = state.registry.lock().unwrap();
        let entry = registry.get("elsewhere").unwrap();
        assert_eq!(entry.status, RepoStatus::Queued);
        assert_eq!(entry.clean_generation, None);
        drop(registry);
        assert!(!state.job_tx.has_job_of("elsewhere"));
    }

    /// A job a task holds back counts as queued until the worker receives it.
    #[tokio::test]
    async fn test_a_job_held_back_is_already_queued() {
        let dir = TempDir::new().unwrap();
        let (state, mut rx) = create_test_state_with_capacity(dir.path(), 16).await;
        add_repo(&state, "r", RepoStatus::Queued);
        let job = JobKind::Clone.into_job("r".to_string());
        state.job_tx.hold(&job);
        assert_eq!(
            request_job(&state, "r", JobKind::Pull),
            JobOutcome::AlreadyQueued
        );
        state.job_tx.send(job).await.unwrap();
        assert!(matches!(rx.recv().await, Some(IndexJob::Clone { .. })));
        assert!(state.job_tx.has_job_of("r"));
        state.job_tx.received("r");
        assert!(!state.job_tx.has_job_of("r"));
    }
}
