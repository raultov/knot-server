use std::path::{Path, PathBuf};
use std::sync::Arc;

use knot::db::graph::{DeleteExt, GraphDb};
use knot::db::vector::{VectorDb, VectorDeleteExt};

use crate::models::AppState;

/// Delete all data for a repository from both Neo4j and Qdrant. Every step
/// runs, whatever the others do; returns whether all of them succeeded.
pub async fn delete_repo_from_databases(
    repo_id: &str,
    graph_db: &Arc<GraphDb>,
    vector_db: &Arc<VectorDb>,
) -> bool {
    let mut deleted = true;
    if let Err(e) = graph_db.delete_by_repo(repo_id).await {
        tracing::error!("Failed to delete Neo4j entities for '{}': {e}", repo_id);
        deleted = false;
    }
    if let Err(e) = graph_db.delete_repository(repo_id).await {
        tracing::error!(
            "Failed to delete Neo4j Repository node for '{}': {e}",
            repo_id
        );
        deleted = false;
    }
    if let Err(e) = vector_db.delete_by_repo(repo_id).await {
        tracing::error!("Failed to delete Qdrant vectors for '{}': {e}", repo_id);
        deleted = false;
    }
    deleted
}

/// Delete all data for a repository from both Neo4j and Qdrant, failing on
/// the first error: a clean pass must not index on top of data it could not
/// delete (issue #44).
pub async fn delete_repo_data(
    repo_id: &str,
    graph_db: &Arc<GraphDb>,
    vector_db: &Arc<VectorDb>,
) -> anyhow::Result<()> {
    graph_db.delete_by_repo(repo_id).await?;
    graph_db.delete_repository(repo_id).await?;
    vector_db.delete_by_repo(repo_id).await?;
    Ok(())
}

/// Which artifacts of a repository a cleanup pass should destroy.
///
/// Every field is independent so the different call-sites can express their
/// exact intent:
/// - the `Clone` job wipes `databases` + `local_dir` (keeps the progress
///   snapshot: the fresh run will overwrite it),
/// - the worker error-path wipes `progress` always and `databases`/`local_dir`
///   only for repos that never indexed successfully (see
///   [`crate::worker::should_wipe_on_failure`]),
/// - `delete_repo_handler` wipes everything.
#[derive(Debug, Clone, Copy)]
pub struct CleanupScope {
    pub databases: bool,
    pub local_dir: bool,
    pub progress: bool,
}

/// Best-effort removal of a repository's artifacts according to `scope`.
///
/// Every step is independent and non-fatal: a failure in one (e.g. a database
/// that is down) only logs and never prevents the others from running, so a
/// caller can rely on "as much as possible was cleaned". The database part is
/// self-healing on the next full index run (knot's pipeline `delete_by_repo`s
/// before re-ingesting), which is why best-effort is acceptable here.
///
/// The local directory is derived from `repo_id` via
/// [`crate::models::repo_local_path`] so it matches the path the worker and the
/// registry use. It is left alone when `repo_id` does not name a directory of
/// its own ([`crate::models::validate_repo_id`]), or when it holds the local
/// source the repository's `url` names ([`crate::models::check_source_outside`]).
/// The repository lock lives under `<workspace>/.locks/` (see
/// [`crate::locking::repo_lock_path`]), so removing the local directory while
/// the worker holds the lock never lets another node acquire it.
///
/// Returns whether the databases and the local directory, as far as `scope`
/// asks for them, are gone: a job only counts as a rebuild from scratch when
/// its wipe is (issue #51).
pub async fn cleanup_repo_artifacts(
    state: &Arc<AppState>,
    repo_id: &str,
    url: Option<&str>,
    scope: CleanupScope,
) -> bool {
    let mut wiped = true;
    if scope.databases {
        wiped &= delete_repo_from_databases(repo_id, &state.graph_db, &state.vector_db).await;
    }

    if scope.local_dir {
        wiped &= remove_local_dir(state, repo_id, url);
    }

    if scope.progress {
        crate::progress_store::remove_snapshot(&PathBuf::from(&state.workspace_dir), repo_id);
        if let Ok(mut trackers) = state.progress_trackers.lock() {
            trackers.remove(repo_id);
        }
    }
    wiped
}

/// Remove the repository's directory in the workspace, unless it is not its
/// own (see [`cleanup_repo_artifacts`]). Returns whether it is gone.
fn remove_local_dir(state: &AppState, repo_id: &str, url: Option<&str>) -> bool {
    let repo_path = crate::models::repo_local_path(&state.workspace_dir, repo_id);
    let removable = crate::models::validate_repo_id(repo_id).and_then(|()| {
        url.map_or(Ok(()), |url| {
            crate::models::check_source_outside(url, Path::new(&repo_path))
        })
    });
    if let Err(reason) = removable {
        tracing::error!("Not removing {repo_path}: {reason}");
        return false;
    }
    if Path::new(&repo_path).exists()
        && let Err(e) = std::fs::remove_dir_all(&repo_path)
    {
        tracing::warn!("Failed to remove repo directory {}: {e}", repo_path);
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::RepoStatus;
    use knot::pipeline::progress::ProgressTracker;
    use tempfile::TempDir;

    async fn create_test_state(workspace: &Path) -> Arc<AppState> {
        crate::handlers::tests_common::create_test_state_with_rx(workspace)
            .await
            .0
    }

    #[tokio::test]
    async fn test_cleanup_artifacts_removes_local_dir_and_progress_snapshot() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;

        let repo_id = "gamma";

        // Populate repos/<id>/ with some content.
        let repo_path = crate::models::repo_local_path(&state.workspace_dir, repo_id);
        std::fs::create_dir_all(&repo_path).unwrap();
        std::fs::write(Path::new(&repo_path).join("file.txt"), b"data").unwrap();

        // Write a progress snapshot and register an in-memory tracker.
        let persisted = crate::progress_store::PersistedProgress {
            repo_id: repo_id.into(),
            status: RepoStatus::Indexing,
            stage: "parsing".into(),
            total_files: 1,
            parsed_files: 0,
            percent_complete: 0.0,
            stage_percent: Some(0.0),
            entities_ingested: 0,
            total_entities: 0,
            batches_ingested: 0,
            relationships_created: 0,
            total_relationships: 0,
            error: None,
            updated_at: crate::time_utils::chrono_now(),
        };
        crate::progress_store::write_snapshot(&workspace, &persisted).unwrap();
        state
            .progress_trackers
            .lock()
            .unwrap()
            .insert(repo_id.into(), Arc::new(ProgressTracker::new()));

        let snapshot = crate::progress_store::snapshot_path(&workspace, repo_id);
        assert!(Path::new(&repo_path).exists());
        assert!(snapshot.exists());

        cleanup_repo_artifacts(
            &state,
            repo_id,
            Some("git@github.com:org/gamma.git"),
            CleanupScope {
                databases: false,
                local_dir: true,
                progress: true,
            },
        )
        .await;

        assert!(!Path::new(&repo_path).exists(), "local dir must be removed");
        assert!(!snapshot.exists(), "progress snapshot must be removed");
        assert!(
            !state
                .progress_trackers
                .lock()
                .unwrap()
                .contains_key(repo_id),
            "in-memory tracker must be removed"
        );
    }

    #[tokio::test]
    async fn test_cleanup_artifacts_is_idempotent_when_nothing_exists() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;

        let scope = CleanupScope {
            databases: false,
            local_dir: true,
            progress: true,
        };

        // First call on a repo with no artifacts at all.
        cleanup_repo_artifacts(&state, "ghost", None, scope).await;
        // Second call must not panic either.
        cleanup_repo_artifacts(&state, "ghost", None, scope).await;
    }

    /// Issue #34: an id that is not a directory of its own leaves the
    /// workspace, its parent and the other repositories alone.
    #[tokio::test]
    async fn test_cleanup_artifacts_keeps_what_is_not_the_repositorys_own() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        let kept = [
            workspace.join("victim").join("a.py"),
            workspace.join(".locks").join("victim.lock"),
            dir.path().join("outside.txt"),
        ];
        for file in &kept {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, b"keep").unwrap();
        }
        let state = create_test_state(&workspace).await;

        let scope = CleanupScope {
            databases: false,
            local_dir: true,
            progress: true,
        };
        for id in [".", "..", ".locks"] {
            cleanup_repo_artifacts(&state, id, None, scope).await;
        }
        for file in &kept {
            assert!(file.exists(), "{} was removed", file.display());
        }
    }

    /// Issue #37: the directory of a repository whose local source is that
    /// directory, or lies inside it, is the user's source and stays.
    #[tokio::test]
    async fn test_cleanup_artifacts_keeps_a_local_source_in_the_repo_dir() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        let state = create_test_state(&workspace).await;
        let scope = CleanupScope {
            databases: false,
            local_dir: true,
            progress: true,
        };

        let source = workspace.join("insrc").join("a.py");
        let nested = workspace.join("outer").join("x").join("outer");
        for file in [&source, &nested.join("b.py")] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, b"keep").unwrap();
        }
        let insrc = workspace.join("insrc").to_string_lossy().into_owned();
        cleanup_repo_artifacts(&state, "insrc", Some(&insrc), scope).await;
        let file_url = format!("file://{}", nested.display());
        cleanup_repo_artifacts(&state, "outer", Some(&file_url), scope).await;

        assert!(source.exists());
        assert!(nested.join("b.py").exists());
    }
}
