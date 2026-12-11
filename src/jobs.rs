//! Requesting indexing jobs without losing them. A request on a repository
//! that is queued or being indexed is recorded on the registry entry instead
//! of enqueuing a job the worker would drop as stale (issue #17).

use tokio::sync::mpsc::error::TrySendError;

use crate::models::{AppState, JobKind, RepoStatus};
use crate::registry::JobRequest;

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
/// idle. The registry lock is held across the enqueue so the `Queued` status
/// and the job in the channel stay consistent.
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
    match requested {
        Ok(None) => JobOutcome::NotFound,
        Ok(Some((JobRequest::AlreadyQueued, _))) => JobOutcome::AlreadyQueued,
        Ok(Some((JobRequest::Deferred { status }, _))) => JobOutcome::Deferred { status },
        Ok(Some((JobRequest::Enqueue { previous }, generation))) => {
            match state.job_tx.try_send(kind.into_job(repo_id.to_string())) {
                Ok(()) => JobOutcome::Enqueued,
                Err(e) => {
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
