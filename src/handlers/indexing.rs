use axum::Json;
use axum::extract::{Path, Query, State};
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
        SyncParams,
    ),
    responses(
        (status = 202, description = "Sync job enqueued, already queued, or deferred until the running job ends", body = serde_json::Value),
        (status = 403, description = "`clean=true` while the server does not allow clean syncs (`KNOT_SERVER_ALLOW_CLEAN_SYNC`)", body = ErrorResponse),
        (status = 404, description = "Repository not found", body = ErrorResponse),
        (status = 409, description = "`clean=true` for a repository without a checkout to rebuild the index from", body = ErrorResponse),
        (status = 429, description = "Indexing queue is full", body = ErrorResponse),
    ),
    description = "Manually trigger a sync (incremental pull + re-index) for a repository. If the local checkout is missing (e.g. the repo is in `error` with no directory), incomplete, or a clone of another URL than the registered one, the worker clones the repository again once it has checked that the source is reachable. A sync requested while a job is running is not lost: the status keeps showing the running job, `resync_pending` becomes `true`, and one extra sync runs when the job ends (several requests collapse into one).\n\nWith `clean=true` (allowed by `KNOT_SERVER_ALLOW_CLEAN_SYNC=true`), the job fetches the existing checkout, then deletes the repository's index and rebuilds it from every file: use it after a knot upgrade whose fixes only reach re-indexed files. It only clones again a checkout that a plain sync would, and the webhook secret and every other registration field stay. Search and callers return partial results for the repository until it completes. `clean_pending` stays `true` until a clean pass succeeds; a failed one is retried by the next job.",
)]
pub async fn sync_repo_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(params): Query<SyncParams>,
) -> Response {
    let message = if params.clean {
        clean_sync(&state, &id)
    } else {
        let outcome = crate::jobs::request_job(&state, &id, crate::models::JobKind::Pull);
        job_outcome_message(&outcome, &id, "Sync job")
    };
    let message = match message {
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

/// Request a clean sync of `id` (issue #44), once the server allows it and
/// the repository has a checkout to rebuild the index from. Returns the 202
/// message, or the error response to send instead.
fn clean_sync(state: &AppState, id: &str) -> Result<String, HandlerError> {
    if !state.allow_clean_sync {
        return Err(HandlerError::from(error_response(
            StatusCode::FORBIDDEN,
            "Clean syncs are not allowed on this server: start it with \
             KNOT_SERVER_ALLOW_CLEAN_SYNC=true to allow them",
        )));
    }
    let entry = state
        .registry
        .lock()
        .ok()
        .and_then(|mut registry| registry.get(id).cloned());
    let Some(entry) = entry else {
        return Err(HandlerError::from(error_response(
            StatusCode::NOT_FOUND,
            format!("Repository '{id}' not found"),
        )));
    };
    let checkout = std::path::Path::new(&entry.local_path).join(".git");
    crate::models::validate_repo_dir(&state.workspace_dir, &entry)
        .and_then(|()| crate::worker::clean_plan(&entry, checkout.exists()).map(|_| ()))
        .map_err(|reason| {
            HandlerError::from(error_response(
                StatusCode::CONFLICT,
                format!("Cannot rebuild the index of '{id}': {reason}"),
            ))
        })?;
    match crate::jobs::request_clean_sync(state, id) {
        crate::jobs::JobOutcome::AlreadyQueued => Ok(
            "Clean sync job not enqueued: the job already queued for this repository runs it"
                .to_string(),
        ),
        outcome => job_outcome_message(&outcome, id, "Clean sync job"),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::tests_common::{
        create_test_state_with_capacity, create_test_state_with_rx, make_test_repo,
    };
    use crate::models::{IndexJob, RepoEntry, RepoStatus, RepoView};
    use tempfile::TempDir;

    /// The status and message (or error) of a sync of `id`.
    async fn sync(state: &Arc<AppState>, id: &str, clean: bool) -> (StatusCode, String) {
        let response = sync_repo_handler(
            State(state.clone()),
            Path(id.to_string()),
            Query(SyncParams { clean }),
        )
        .await;
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let text = json["message"].as_str().or(json["error"].as_str());
        (status, text.unwrap_or_default().to_string())
    }

    /// An indexed repository `id` at `local`, with a checkout when `checkout`.
    fn add_repo(state: &Arc<AppState>, id: &str, local: &std::path::Path, checkout: bool) {
        std::fs::create_dir_all(local).unwrap();
        if checkout {
            std::fs::create_dir_all(local.join(".git")).unwrap();
        }
        let mut repo = make_test_repo(id, local, RepoStatus::Indexed);
        repo.last_indexed = Some("2026-12-01T00:00:00Z".into());
        state.registry.lock().unwrap().add_or_replace(repo).unwrap();
    }

    fn entry(state: &Arc<AppState>, id: &str) -> RepoEntry {
        state.registry.lock().unwrap().get(id).unwrap().clone()
    }

    /// Issue #44: a clean sync enqueues a Pull and leaves a clean pass
    /// pending; one requested while that job is queued is covered by it, and
    /// a plain sync leaves it pending.
    #[tokio::test]
    async fn test_clean_sync_enqueues_a_clean_pass() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        let (state, mut job_rx) = create_test_state_with_rx(&workspace).await;
        add_repo(&state, "app", &workspace.join("app"), true);

        assert_eq!(
            sync(&state, "app", true).await,
            (StatusCode::ACCEPTED, "Clean sync job enqueued".to_string())
        );
        assert!(matches!(job_rx.try_recv(), Ok(IndexJob::Pull { .. })));
        let (status, message) = sync(&state, "app", true).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert!(message.contains("already queued for this repository runs it"));
        let (status, _) = sync(&state, "app", false).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert!(job_rx.try_recv().is_err(), "the queued job covers both");
        assert!(RepoView::from(&entry(&state, "app")).clean_pending);
        assert_eq!(entry(&state, "app").clean_generation, Some(2));
    }

    /// Issue #44: a clean sync is refused while the server does not allow
    /// it, for an unknown repository, and for one without a checkout to
    /// rebuild from or outside the workspace. A plain sync is unaffected.
    #[tokio::test]
    async fn test_clean_sync_refusals_leave_nothing_pending() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        let (mut state, mut job_rx) = create_test_state_with_rx(&workspace).await;
        add_repo(&state, "app", &workspace.join("app"), true);
        add_repo(&state, "nockout", &workspace.join("nockout"), false);
        add_repo(&state, "away", &dir.path().join("away"), true);

        Arc::get_mut(&mut state).unwrap().allow_clean_sync = false;
        let (status, error) = sync(&state, "app", true).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(
            error.contains("KNOT_SERVER_ALLOW_CLEAN_SYNC=true"),
            "{error}"
        );
        assert_eq!(sync(&state, "app", false).await.0, StatusCode::ACCEPTED);
        assert!(matches!(job_rx.try_recv(), Ok(IndexJob::Pull { .. })));

        Arc::get_mut(&mut state).unwrap().allow_clean_sync = true;
        assert_eq!(sync(&state, "ghost", true).await.0, StatusCode::NOT_FOUND);
        let (status, error) = sync(&state, "nockout", true).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(error.contains("has none"), "{error}");
        let (status, error) = sync(&state, "away", true).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(error.contains("not"), "{error}");

        assert!(job_rx.try_recv().is_err());
        for id in ["app", "nockout", "away"] {
            assert_eq!(entry(&state, id).clean_generation, None, "{id}");
        }
    }

    /// Issue #44: a clean sync whose job cannot be enqueued leaves no clean
    /// pass pending for a later job.
    #[tokio::test]
    async fn test_clean_sync_with_a_full_queue_leaves_nothing_pending() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        let (state, _job_rx) = create_test_state_with_capacity(&workspace, 1).await;
        add_repo(&state, "app", &workspace.join("app"), true);
        state
            .job_tx
            .try_send(IndexJob::Pull {
                repo_id: "other".into(),
            })
            .unwrap();

        assert_eq!(
            sync(&state, "app", true).await.0,
            StatusCode::TOO_MANY_REQUESTS
        );
        let entry = entry(&state, "app");
        assert_eq!(entry.status, RepoStatus::Indexed);
        assert_eq!(entry.clean_generation, None);
    }
}
