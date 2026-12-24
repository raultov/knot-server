use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use std::sync::Arc;
use utoipa::ToSchema;

use crate::handlers::models::*;
use crate::models::{AppState, RepoStatus};

#[derive(Debug, Serialize, ToSchema)]
pub struct ProgressResponse {
    pub repo_id: String,
    pub status: RepoStatus,
    /// `idle`, `discovering`, `classifying`, `cleaning_stale_data`,
    /// `parsing`, `ingesting`, `resolving_references`, `completed` or `failed`.
    #[schema(example = "ingesting")]
    pub stage: String,
    pub total_files: u64,
    pub parsed_files: u64,
    /// The whole run, from 0 to 100, never decreasing: parsing fills
    /// 0–10%, ingestion 10–90%, relationship creation holds 95%.
    pub percent_complete: f32,
    /// The current stage, from 0 to 100: files parsed while `parsing`,
    /// entities written while `ingesting`, relationships created while
    /// `resolving_references`; 100 once `completed`; the stage it stopped in
    /// once `failed`; 0 before parsing. Null when the job runs on a node
    /// with knot-server 0.16.1 or earlier, which does not report it.
    #[schema(example = 97.6)]
    pub stage_percent: Option<f32>,
    /// Entities written to Neo4j and Qdrant.
    pub entities_ingested: u64,
    /// Entities to write, 0 until parsing ends.
    pub total_entities: u64,
    pub batches_ingested: u64,
    pub relationships_created: u64,
    /// Relationships to create, 0 until they are counted.
    pub total_relationships: u64,
    pub error: Option<String>,
}

impl ProgressResponse {
    /// No run: the `idle` stage with every counter at 0.
    fn idle(repo_id: &str, status: RepoStatus) -> Self {
        Self {
            repo_id: repo_id.to_string(),
            status,
            stage: "idle".to_string(),
            total_files: 0,
            parsed_files: 0,
            percent_complete: 0.0,
            stage_percent: Some(0.0),
            entities_ingested: 0,
            total_entities: 0,
            batches_ingested: 0,
            relationships_created: 0,
            total_relationships: 0,
            error: None,
        }
    }
}

impl From<crate::progress_store::PersistedProgress> for ProgressResponse {
    fn from(p: crate::progress_store::PersistedProgress) -> Self {
        Self {
            repo_id: p.repo_id,
            status: p.status,
            stage: p.stage,
            total_files: p.total_files,
            parsed_files: p.parsed_files,
            percent_complete: p.percent_complete,
            stage_percent: p.stage_percent,
            entities_ingested: p.entities_ingested,
            total_entities: p.total_entities,
            batches_ingested: p.batches_ingested,
            relationships_created: p.relationships_created,
            total_relationships: p.total_relationships,
            error: p.error,
        }
    }
}

pub fn build_progress_response(
    repo_id: &str,
    status: RepoStatus,
    snapshot: Option<knot::pipeline::progress::IndexingProgress>,
) -> ProgressResponse {
    match snapshot {
        Some(snap) => ProgressResponse {
            repo_id: repo_id.to_string(),
            status,
            stage: crate::progress_store::format_stage(snap.stage),
            total_files: snap.total_files,
            parsed_files: snap.parsed_files,
            percent_complete: snap.percent_complete,
            stage_percent: Some(snap.stage_percent),
            entities_ingested: snap.entities_ingested,
            total_entities: snap.total_entities,
            batches_ingested: snap.batches_ingested,
            relationships_created: snap.relationships_created,
            total_relationships: snap.total_relationships,
            error: snap.error,
        },
        None => ProgressResponse::idle(repo_id, status),
    }
}

#[utoipa::path(
    get,
    path = "/api/repos/{id}/progress",
    tag = "Indexing",
    params(
        ("id" = String, Path, description = "Repository ID"),
    ),
    responses(
        (status = 200, description = "Indexing progress for the repository", body = ProgressResponse),
        (status = 404, description = "Repository not found", body = ErrorResponse),
    ),
    description = "Get live indexing progress (stage, percent complete, counters) for a repository.",
)]
pub async fn progress_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let repo = {
        let mut registry = state.registry.lock().unwrap();
        registry.get(&id).cloned()
    };
    let Some(repo) = repo else {
        return error_response(
            StatusCode::NOT_FOUND,
            format!("Repository '{}' not found", id),
        );
    };
    let response = repo_progress(&state, &repo);
    (StatusCode::OK, Json(response)).into_response()
}

/// The progress of `repo`: the live tracker, else the persisted snapshot,
/// else idle. A repository in `error` reports its `last_error` when the
/// progress itself carries no error (the failed job's snapshot is removed).
fn repo_progress(state: &AppState, repo: &crate::models::RepoEntry) -> ProgressResponse {
    let mut response = raw_repo_progress(state, repo);
    if response.error.is_none() && repo.status == RepoStatus::Error {
        response.error = repo.last_error.clone();
    }
    response
}

fn raw_repo_progress(state: &AppState, repo: &crate::models::RepoEntry) -> ProgressResponse {
    let id = repo.id.clone();
    let status = repo.status.clone();

    let snapshot = {
        let map = state.progress_trackers.lock().unwrap();
        map.get(&id).map(|tracker| tracker.snapshot())
    };

    if snapshot.is_some() {
        return build_progress_response(&id, status, snapshot);
    }

    if let Some(persisted) =
        crate::progress_store::read_snapshot(&std::path::PathBuf::from(&state.workspace_dir), &id)
    {
        return ProgressResponse {
            repo_id: id,
            ..persisted.into()
        };
    }

    build_progress_response(&id, status, None)
}

#[utoipa::path(
    get,
    path = "/api/progress",
    tag = "Indexing",
    responses(
        (status = 200, description = "Indexing progress for all repositories"),
    ),
    description = "Get live indexing progress for all registered repositories.",
)]
pub async fn batch_progress_handler(State(state): State<Arc<AppState>>) -> Response {
    let repos: Vec<crate::models::RepoEntry> = {
        let mut registry = state.registry.lock().unwrap();
        registry.list().to_vec()
    };

    let results: Vec<ProgressResponse> = repos
        .iter()
        .map(|repo| repo_progress(&state, repo))
        .collect();

    #[derive(Serialize)]
    struct BatchProgressResponse {
        repos: Vec<ProgressResponse>,
    }

    (
        StatusCode::OK,
        Json(BatchProgressResponse { repos: results }),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::AuthType;
    use knot::pipeline::progress::{IndexingProgress, IndexingStage};

    #[test]
    fn test_build_progress_response_none_snapshot_returns_idle() {
        let resp = build_progress_response("my-repo", RepoStatus::Indexed, None);

        assert_eq!(resp.repo_id, "my-repo");
        assert_eq!(resp.status, RepoStatus::Indexed);
        assert_eq!(resp.stage, "idle");
        assert_eq!(resp.total_files, 0);
        assert_eq!(resp.parsed_files, 0);
        assert_eq!(resp.percent_complete, 0.0);
        assert_eq!(resp.entities_ingested, 0);
        assert_eq!(resp.batches_ingested, 0);
        assert_eq!(resp.stage_percent, Some(0.0));
        assert_eq!(resp.total_entities, 0);
        assert_eq!(resp.relationships_created, 0);
        assert_eq!(resp.total_relationships, 0);
        assert_eq!(resp.error, None);
    }

    /// Issue #45: the stage's own percentage and the relationship counters
    /// reach the response.
    #[test]
    fn test_build_progress_response_relationships_stage() {
        let snap = IndexingProgress {
            repo_name: "my-repo".into(),
            stage: IndexingStage::ResolvingReferences,
            total_files: 168,
            parsed_files: 168,
            percent_complete: 95.0,
            stage_percent: 68.1,
            total_entities: 1573,
            entities_ingested: 1573,
            batches_ingested: 25,
            relationships_created: 1540,
            total_relationships: 2261,
            error: None,
        };

        let resp = build_progress_response("my-repo", RepoStatus::Indexing, Some(snap));

        assert_eq!(resp.stage, "resolving_references");
        assert_eq!(resp.percent_complete, 95.0);
        assert_eq!(resp.stage_percent, Some(68.1));
        assert_eq!(resp.total_entities, 1573);
        assert_eq!(resp.relationships_created, 1540);
        assert_eq!(resp.total_relationships, 2261);
    }

    #[test]
    fn test_build_progress_response_parsing_stage() {
        let snap = IndexingProgress {
            repo_name: "my-repo".into(),
            stage: IndexingStage::Parsing,
            total_files: 120,
            parsed_files: 55,
            percent_complete: 45.8,
            total_entities: 1000,
            entities_ingested: 900,
            batches_ingested: 14,
            error: None,
            ..Default::default()
        };

        let resp = build_progress_response("my-repo", RepoStatus::Indexing, Some(snap));

        assert_eq!(resp.repo_id, "my-repo");
        assert_eq!(resp.status, RepoStatus::Indexing);
        assert_eq!(resp.stage, "parsing");
        assert_eq!(resp.total_files, 120);
        assert_eq!(resp.parsed_files, 55);
        assert!((resp.percent_complete - 45.8).abs() < 0.1);
        assert_eq!(resp.entities_ingested, 900);
        assert_eq!(resp.batches_ingested, 14);
        assert_eq!(resp.error, None);
    }

    #[test]
    fn test_build_progress_response_completed_stage() {
        let snap = IndexingProgress {
            repo_name: "my-repo".into(),
            stage: IndexingStage::Completed,
            total_files: 120,
            parsed_files: 120,
            percent_complete: 100.0,
            total_entities: 5000,
            entities_ingested: 5000,
            batches_ingested: 50,
            error: None,
            ..Default::default()
        };

        let resp = build_progress_response("my-repo", RepoStatus::Indexed, Some(snap));

        assert_eq!(resp.stage, "completed");
        assert_eq!(resp.percent_complete, 100.0);
        assert_eq!(resp.error, None);
    }

    #[test]
    fn test_build_progress_response_failed_stage_with_error() {
        let snap = IndexingProgress {
            repo_name: "my-repo".into(),
            stage: IndexingStage::Failed,
            total_files: 100,
            parsed_files: 42,
            percent_complete: 42.0,
            total_entities: 500,
            entities_ingested: 300,
            batches_ingested: 10,
            error: Some("connection refused".into()),
            ..Default::default()
        };

        let resp = build_progress_response("my-repo", RepoStatus::Error, Some(snap));

        assert_eq!(resp.stage, "failed");
        assert_eq!(resp.error, Some("connection refused".into()));
    }

    mod handler_tests {
        use super::*;
        use axum::Router;
        use axum::body::Body;
        use axum::http::Request;
        use axum::http::StatusCode;
        use axum::routing::get;
        use std::sync::Arc;
        use tempfile::TempDir;
        use tower::ServiceExt;

        fn build_progress_test_app(state: Arc<AppState>) -> Router {
            Router::new()
                .route("/api/repos/{id}/progress", get(progress_handler))
                .with_state(state)
        }

        async fn create_progress_test_state(temp_dir: &TempDir) -> Arc<AppState> {
            crate::handlers::tests_common::create_test_state_with_rx(temp_dir.path())
                .await
                .0
        }

        #[tokio::test]
        async fn test_progress_nonexistent_repo_returns_404() {
            let dir = TempDir::new().unwrap();
            let state = create_progress_test_state(&dir).await;
            let app = build_progress_test_app(state);

            let response = app
                .oneshot(
                    Request::get("/api/repos/nonexistent/progress")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }

        #[tokio::test]
        async fn test_progress_idle_for_registered_unindexed_repo() {
            let dir = TempDir::new().unwrap();
            let state = create_progress_test_state(&dir).await;

            let entry = crate::models::RepoEntry {
                id: "test-repo".into(),
                url: "git@github.com:org/test-repo.git".into(),
                local_path: "/tmp/test-repo".into(),
                auth_type: AuthType::Ssh,
                branch: "main".into(),
                webhook_secret: None,
                last_indexed: None,
                status: RepoStatus::Indexed,
                last_error: None,
                queued_job: None,
                pending_job: None,
                clean_generation: None,
                last_full_rebuild_knot_version: None,
                source_revision: None,
                keep_index: false,
                vectors_seen_in: None,
            };
            state
                .registry
                .lock()
                .unwrap()
                .add_or_replace(entry)
                .unwrap();

            let app = build_progress_test_app(state);

            let response = app
                .oneshot(
                    Request::get("/api/repos/test-repo/progress")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::OK);

            let body_bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap();
            let json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();

            assert_eq!(json["repo_id"], "test-repo");
            assert_eq!(json["stage"], "idle");
            assert_eq!(json["percent_complete"], 0.0);
            assert_eq!(json["stage_percent"], 0.0);
            assert_eq!(json["total_files"], 0);
            assert_eq!(json["parsed_files"], 0);
            assert_eq!(json["error"], serde_json::Value::Null);
        }

        /// Issue #45: a job running on another node reports its stage
        /// percentage and relationship counters through its snapshot.
        #[tokio::test]
        async fn test_progress_of_a_peer_reports_the_stage_counters() {
            let dir = TempDir::new().unwrap();
            let state = create_progress_test_state(&dir).await;
            state
                .registry
                .lock()
                .unwrap()
                .add_or_replace(crate::handlers::tests_common::make_test_repo(
                    "peer-repo",
                    &dir.path().join("peer-repo"),
                    RepoStatus::Indexing,
                ))
                .unwrap();
            let snapshot = crate::progress_store::PersistedProgress {
                repo_id: "peer-repo".into(),
                status: RepoStatus::Indexing,
                stage: "resolving_references".into(),
                total_files: 168,
                parsed_files: 168,
                percent_complete: 95.0,
                stage_percent: Some(50.0),
                entities_ingested: 1573,
                total_entities: 1573,
                batches_ingested: 25,
                relationships_created: 1000,
                total_relationships: 2000,
                error: None,
                updated_at: crate::time_utils::chrono_now(),
            };
            crate::progress_store::write_snapshot(dir.path(), &snapshot).unwrap();

            let response = build_progress_test_app(state)
                .oneshot(
                    Request::get("/api/repos/peer-repo/progress")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let body_bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap();
            let json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();

            assert_eq!(json["stage"], "resolving_references");
            assert_eq!(json["stage_percent"], 50.0);
            assert_eq!(json["total_entities"], 1573);
            assert_eq!(json["relationships_created"], 1000);
            assert_eq!(json["total_relationships"], 2000);
        }

        /// Issue #45: a job running on a node with 0.16.1 or earlier reports
        /// no stage percentage, so clients fall back to `percent_complete`
        /// rather than read a false 0%.
        #[tokio::test]
        async fn test_progress_of_an_older_peer_has_no_stage_percent() {
            let dir = TempDir::new().unwrap();
            let state = create_progress_test_state(&dir).await;
            state
                .registry
                .lock()
                .unwrap()
                .add_or_replace(crate::handlers::tests_common::make_test_repo(
                    "old-peer",
                    &dir.path().join("old-peer"),
                    RepoStatus::Indexing,
                ))
                .unwrap();
            let legacy = serde_json::json!({
                "repo_id": "old-peer",
                "status": "indexing",
                "stage": "ingesting",
                "total_files": 10,
                "parsed_files": 10,
                "percent_complete": 50.0,
                "entities_ingested": 40,
                "batches_ingested": 1,
                "error": null,
                "updated_at": crate::time_utils::chrono_now(),
            });
            let path = crate::progress_store::snapshot_path(dir.path(), "old-peer");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, legacy.to_string()).unwrap();

            let response = build_progress_test_app(state)
                .oneshot(
                    Request::get("/api/repos/old-peer/progress")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let body_bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap();
            let json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();

            assert_eq!(json["percent_complete"], 50.0);
            assert_eq!(json.get("stage_percent"), Some(&serde_json::Value::Null));
            assert_eq!(json["entities_ingested"], 40);
            assert_eq!(json["total_entities"], 0);
        }
    }
}
