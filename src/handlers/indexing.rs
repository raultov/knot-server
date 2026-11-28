use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use std::sync::Arc;

use crate::handlers::models::*;
use crate::models::AppState;

#[utoipa::path(
    post,
    path = "/api/repos/{id}/sync",
    tag = "Indexing",
    params(
        ("id" = String, Path, description = "Repository ID"),
    ),
    responses(
        (status = 202, description = "Sync job enqueued, already queued, or deferred until the running job ends", body = serde_json::Value),
        (status = 404, description = "Repository not found", body = ErrorResponse),
        (status = 429, description = "Indexing queue is full", body = ErrorResponse),
    ),
    description = "Manually trigger a sync (incremental pull + re-index) for a repository. If the local checkout is missing (e.g. the repo is in `error` with no directory), the worker automatically falls back to a fresh clone instead of failing. A sync requested while a job is running is not lost: the status keeps showing the running job, `resync_pending` becomes `true`, and one extra sync runs when the job ends (several requests collapse into one).",
)]
pub async fn sync_repo_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let outcome = crate::jobs::request_job(&state, &id, crate::models::JobKind::Pull);
    let message = match job_outcome_message(&outcome, &id, "Sync job") {
        Ok(message) => message,
        Err(e) => return e.into_response(),
    };
    tracing::info!("Sync requested for '{}': {}", id, message);
    (
        StatusCode::ACCEPTED,
        Json(serde_json::json!({
            "message": message,
            "repo_id": id
        })),
    )
        .into_response()
}

/// The 202 message for a job request (`what` names the job, e.g. "Sync
/// job"), or the error response to send instead.
pub(crate) fn job_outcome_message(
    outcome: &crate::jobs::JobOutcome,
    repo_id: &str,
    what: &str,
) -> Result<String, HandlerError> {
    use crate::jobs::JobOutcome;
    match outcome {
        JobOutcome::Enqueued => Ok(format!("{what} enqueued")),
        JobOutcome::AlreadyQueued => Ok(format!(
            "{what} not enqueued: a job is already queued for this repository"
        )),
        JobOutcome::Deferred { status } => Ok(format!(
            "{what} deferred: the repository is {status}; it will run once the current job ends"
        )),
        JobOutcome::NotFound => Err(HandlerError::from(error_response(
            StatusCode::NOT_FOUND,
            format!("Repository '{repo_id}' not found"),
        ))),
        JobOutcome::QueueFull => Err(HandlerError::from(error_response(
            StatusCode::TOO_MANY_REQUESTS,
            "Server is at maximum capacity: indexing queue is full",
        ))),
        JobOutcome::Failed(e) => {
            tracing::error!("Failed to enqueue {what} for '{repo_id}': {e}");
            Err(HandlerError::from(error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to enqueue {}", what.to_lowercase()),
            )))
        }
    }
}
