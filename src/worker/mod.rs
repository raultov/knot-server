mod plan;
mod state;

pub(crate) use plan::{GitAction, decide_job_plan, should_wipe_on_failure};
pub(crate) use state::{StateSource, load_index_state_with_recovery};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::Instrument;

use crate::cleanup::CleanupScope;
use crate::locking::{FileLock, acquire_file_lock_with_retry, repo_lock_path};
use crate::models::{IndexJob, RepoEntry};

/// Look up a repo entry from the registry, logging and returning `None` on any failure.
fn take_repo_entry(state: &Arc<crate::models::AppState>, repo_id: &str) -> Option<RepoEntry> {
    let mut registry = match state.registry.lock() {
        Ok(guard) => guard,
        Err(e) => {
            tracing::error!("Registry lock poisoned: {}", e);
            return None;
        }
    };
    match registry.get(repo_id) {
        Some(entry) => Some(entry.clone()),
        None => {
            tracing::error!(
                "Repository '{}' not found in registry, skipping job",
                repo_id
            );
            None
        }
    }
}

/// Transition the repo from `Queued` to its in-progress status. Returns the
/// job to run — `job`, or the `Clone` requested since it was queued — or
/// `None` when the job is stale and must be dropped.
fn claim_queued_job(
    state: &Arc<crate::models::AppState>,
    repo_id: &str,
    job: &IndexJob,
) -> Option<IndexJob> {
    let mut registry = match state.registry.lock() {
        Ok(guard) => guard,
        Err(e) => {
            tracing::error!("Registry lock poisoned during status claim: {}", e);
            return None;
        }
    };
    match registry.claim_job(repo_id, job.kind()) {
        Ok(Some(kind)) => {
            if kind != job.kind() {
                tracing::info!(
                    "Running {:?} job {:?} for '{}' instead: it was requested while queued",
                    kind,
                    job,
                    repo_id
                );
            }
            Some(kind.into_job(repo_id.to_string()))
        }
        Ok(None) => {
            let found = registry
                .get(repo_id)
                .map_or_else(|| "removed".to_string(), |e| e.status.to_string());
            tracing::info!(
                "Dropping stale job {:?} for '{}' — repo no longer Queued (found: {})",
                job,
                repo_id,
                found
            );
            None
        }
        Err(e) => {
            tracing::error!(
                "Failed to claim job for '{}': {e}. Enqueuing it again in {:?}",
                repo_id,
                CLAIM_RETRY_DELAY
            );
            requeue_later(state, job.clone(), CLAIM_RETRY_DELAY);
            None
        }
    }
}

/// Pause before a job whose claim failed is enqueued again.
const CLAIM_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

/// How often a job whose repository lock is held elsewhere checks whether it
/// has been released.
const LOCK_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);

/// Enqueue `job` once nobody holds `lock_path`. Its repository is `Queued`,
/// and a sync of a queued repository adds no job, so without it the
/// repository stayed queued until the server restarted (issue #43).
pub(crate) fn requeue_when_unlocked(
    job_tx: tokio::sync::mpsc::Sender<IndexJob>,
    job: IndexJob,
    lock_path: PathBuf,
) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(LOCK_POLL_INTERVAL).await;
            if !crate::locking::is_lock_held(&lock_path) {
                break;
            }
        }
        // Fails only once the worker is gone, at shutdown.
        let _ = job_tx.send(job).await;
    });
}

/// Enqueue `job` again after `delay`. A claim that fails leaves the repository
/// `Queued`, and a sync of a queued repository adds no job, so a dropped job
/// left it queued until the server restarted.
fn requeue_later(state: &Arc<crate::models::AppState>, job: IndexJob, delay: std::time::Duration) {
    let job_tx = state.job_tx.clone();
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        // Fails only once the worker is gone, at shutdown.
        let _ = job_tx.send(job).await;
    });
}

pub async fn worker_loop(
    mut rx: tokio::sync::mpsc::Receiver<IndexJob>,
    state: Arc<crate::models::AppState>,
) {
    while let Some(job) = rx.recv().await {
        let repo_id = job.repo_id().to_string();
        tracing::info!("Worker picked up job: {:?} for {}", job, repo_id);

        let Some(repo) = take_repo_entry(&state, &repo_id) else {
            continue;
        };

        let Some(job) = claim_queued_job(&state, &repo_id, &job) else {
            continue;
        };

        // Root span for the whole job. Jobs are consumed off a mpsc queue, so
        // this is a *separate trace* from the HTTP request that enqueued the
        // job (context propagation via IndexJob is future work).
        let kind_str = match &job {
            IndexJob::Clone { .. } => "clone",
            IndexJob::Pull { .. } => "pull",
        };
        let job_span = tracing::info_span!(
            "indexing_job",
            repo_id = %repo_id,
            kind = kind_str,
            otel.kind = "internal",
            result = tracing::field::Empty,
            otel.status_code = tracing::field::Empty,
        );

        let start = std::time::Instant::now();
        let result = process_repository(&repo, &state, &job)
            .instrument(job_span.clone())
            .await;
        let ok = result.is_ok();
        job_span.record("result", if ok { "ok" } else { "err" });
        if let Err(e) = &result {
            job_span.record("otel.status_code", "ERROR");
            tracing::error!("Indexing failed for {}: {e:#}", repo.id);
            handle_job_failure(&state, &repo, format!("{e:#}")).await;
        }
        let kind = match &job {
            IndexJob::Clone { .. } => crate::metrics::JobKind::Clone,
            IndexJob::Pull { .. } => crate::metrics::JobKind::Pull,
        };
        crate::metrics::record_indexing_job(&repo_id, kind, ok, start.elapsed());
    }
}

/// Handle a failed indexing job: always mark the repo `Error` with `error` as
/// its `last_error` and drop its progress snapshot + in-memory tracker;
/// additionally wipe databases and the local directory when the repo never
/// indexed successfully (see [`should_wipe_on_failure`]). A job requested
/// while the failed one ran is then enqueued. Called from [`worker_loop`]
/// after `process_repository` has returned (i.e. the file lock is already
/// released).
pub(crate) async fn handle_job_failure(
    state: &Arc<crate::models::AppState>,
    repo: &RepoEntry,
    error: String,
) {
    let current = {
        let mut registry = match state.registry.lock() {
            Ok(guard) => guard,
            Err(e) => {
                tracing::error!("Registry lock poisoned during error handling: {}", e);
                return;
            }
        };
        let _ = registry.fail_job(&repo.id, error);
        registry.get(&repo.id).cloned()
    };

    // Decide from the registry, not the job's snapshot: a re-registration
    // keeps `last_indexed` and the pre-action wipe clears it, so a job that
    // failed before the wipe keeps the index it did not touch.
    let wipe = should_wipe_on_failure(current.as_ref().unwrap_or(repo));
    if wipe {
        tracing::warn!(
            "Job for '{}' failed and it was never indexed: wiping databases + local dir",
            repo.id
        );
    } else {
        tracing::info!(
            "Job for '{}' failed but it was previously indexed: keeping index + local dir",
            repo.id
        );
    }
    crate::cleanup::cleanup_repo_artifacts(
        state,
        &repo.id,
        Some(&repo.url),
        CleanupScope {
            databases: wipe,
            local_dir: wipe,
            progress: true,
        },
    )
    .await;

    let pending = state
        .registry
        .lock()
        .ok()
        .and_then(|mut registry| registry.requeue_pending(&repo.id).ok().flatten());
    if let Some(kind) = pending {
        crate::jobs::enqueue_followup(state, &repo.id, kind);
    }
}

/// Attempt to acquire the file lock for a repository. If the lock is held by
/// another process, reverts the registry status to `Queued`, enqueues the job
/// again once the lock is released, and returns `None` so the caller can exit
/// gracefully without failing the job. A claim that cannot be reverted is left
/// to the stuck-repository check.
async fn acquire_lock_or_requeue(
    state: &Arc<crate::models::AppState>,
    repo: &RepoEntry,
    job: &IndexJob,
    lock_path: &Path,
) -> Option<FileLock> {
    match acquire_file_lock_with_retry(lock_path).await {
        Ok(lock) => {
            tracing::info!("Worker: acquired file lock for '{}'", repo.id);
            Some(lock)
        }
        Err(_) => {
            let reverted = state.registry.lock().is_ok_and(|mut registry| {
                matches!(registry.revert_claim(&repo.id, job.kind()), Ok(true))
            });
            if reverted {
                requeue_when_unlocked(state.job_tx.clone(), job.clone(), lock_path.to_path_buf());
            }
            tracing::warn!(
                "Lock for repo '{}' is held by another node or process: {}",
                repo.id,
                if reverted {
                    "status claim reverted to Queued, the job runs once the lock is released"
                } else {
                    "the status claim could not be reverted"
                }
            );
            None
        }
    }
}

/// Refuse to wipe a repository whose source cannot be fetched: the job fails
/// before the existing index and local directory are deleted. Only runs when
/// the plan wipes, so incremental pulls keep their single network round trip.
async fn verify_source_before_wipe(
    repo: &RepoEntry,
    job_plan: &plan::JobPlan,
) -> anyhow::Result<()> {
    if !job_plan.wipe_before {
        return Ok(());
    }
    if let Some(path) = crate::local_sync::local_source_path(&repo.url)
        && !path.exists()
    {
        anyhow::bail!("local source path {} does not exist", path.display());
    }
    if job_plan.action == GitAction::FreshClone {
        crate::git::check_remote_reachable(repo)
            .instrument(tracing::info_span!("git_ls_remote"))
            .await?;
    }
    Ok(())
}

/// Wipe databases and local directory before the git action when the plan
/// requires it. Runs under the file lock so no re-registration race can occur.
async fn wipe_before_action(
    state: &Arc<crate::models::AppState>,
    repo: &RepoEntry,
    job_plan: &plan::JobPlan,
    job: &IndexJob,
) {
    if job_plan.wipe_before {
        tracing::info!(
            "Worker: wiping databases + local dir for '{}' before {:?} (job {:?})",
            repo.id,
            job_plan.action,
            job
        );
        crate::cleanup::cleanup_repo_artifacts(
            state,
            &repo.id,
            Some(&repo.url),
            CleanupScope {
                databases: true,
                local_dir: true,
                progress: false,
            },
        )
        .await;
        if let Ok(mut registry) = state.registry.lock()
            && let Err(e) = registry.clear_last_indexed(&repo.id)
        {
            tracing::warn!("Failed to clear last_indexed for '{}': {e}", repo.id);
        }
    }
}

fn action_label(action: &GitAction) -> &'static str {
    match action {
        GitAction::LocalSync => "local sync",
        GitAction::Pull => "pull",
        GitAction::FreshClone => "clone",
    }
}

/// Execute the git-level operation (clone / pull / local-sync) for the plan
/// action, emitting a single "starting" and "complete" log regardless of which
/// branch is taken.
async fn run_git_phase(repo: &RepoEntry, action: &GitAction) -> anyhow::Result<()> {
    tracing::info!(
        "Worker: starting {} for '{}' from {}",
        action_label(action),
        repo.id,
        repo.url
    );
    match action {
        GitAction::LocalSync => {
            // A `file://` URL names the same working tree as its plain path.
            let src = crate::local_sync::local_source_path(&repo.url).map_or_else(
                || repo.url.clone(),
                |path| path.to_string_lossy().into_owned(),
            );
            let dst = repo.local_path.clone();
            tokio::task::spawn_blocking(move || {
                crate::local_sync::sync_local_working_tree(&src, &dst)
            })
            .instrument(tracing::info_span!("git_sync"))
            .await??;
        }
        GitAction::Pull => {
            crate::git::run_git_pull(repo)
                .instrument(tracing::info_span!("git_pull"))
                .await?;
        }
        GitAction::FreshClone => {
            crate::git::run_git_clone(repo)
                .instrument(tracing::info_span!("git_clone"))
                .await?;
        }
    }
    tracing::info!(
        "Worker: {} complete for '{}'",
        action_label(action),
        repo.id
    );
    Ok(())
}

fn mark_indexing(state: &Arc<crate::models::AppState>, repo: &RepoEntry) -> anyhow::Result<()> {
    let mut registry = state
        .registry
        .lock()
        .map_err(|e| anyhow::anyhow!("Registry lock poisoned: {}", e))?;
    let claimed = [
        crate::models::RepoStatus::Cloning,
        crate::models::RepoStatus::Pulling,
    ];
    if !registry.transition_status(&repo.id, &claimed, crate::models::RepoStatus::Indexing)? {
        tracing::warn!(
            "Worker: '{}' left {:?} before indexing started; indexing anyway",
            repo.id,
            claimed
        );
    }
    tracing::info!("Worker: status=indexing for '{}'", repo.id);
    Ok(())
}

fn build_knot_config(
    repo: &RepoEntry,
    state: &Arc<crate::models::AppState>,
) -> knot::config::Config {
    knot::config::Config {
        repo_path: knot_repo_path(&repo.local_path),
        repo_name: repo.id.clone(),
        qdrant_url: state.qdrant_url.clone(),
        qdrant_collection: state.qdrant_collection.clone(),
        neo4j_uri: state.neo4j_uri.clone(),
        neo4j_user: state.neo4j_user.clone(),
        neo4j_password: state.neo4j_password.clone(),
        custom_queries_path: None,
        embed_dim: state.embed_dim,
        // The model the startup guard validated, not a fresh environment read
        // that could drift from it.
        embed_model: state.embed_model.clone(),
        batch_size: state.batch_size,
        clean: false,
        dependency_repos: Vec::new(),
        watch: false,
        dry_run: false,
        custom_ca_certs: None,
        output_format: knot::config::OutputFormat::Markdown,
        ingest_concurrency: state.ingest_concurrency,
        rayon_threads: state.rayon_threads,
        include_config_files: false,
        embedder_reset_interval: 0,
    }
}

/// The repository path to give knot: canonicalised, as knot's own CLI does.
/// knot strips its canonical form from the paths its walk yields, so a
/// relative or symlinked spelling left file paths stored with the workspace
/// in front, and lookups by repo-relative path found nothing (issue #42).
fn knot_repo_path(local_path: &str) -> String {
    std::fs::canonicalize(local_path).map_or_else(
        |_| local_path.to_owned(),
        |path| path.to_string_lossy().into_owned(),
    )
}

/// Log the outcome of loading the `IndexState`, preserving the original
/// severity (info for normal cases, warn for recovery paths).
fn log_state_source(source: &StateSource, repo_id: &str) {
    match source {
        StateSource::LoadedOk { entries, bytes } => {
            tracing::info!(
                "IndexState loaded for '{}' ({} entries, {} bytes on disk)",
                repo_id,
                entries,
                bytes
            );
        }
        StateSource::Missing => {
            tracing::info!(
                "IndexState file absent for '{}' — full indexing will run",
                repo_id
            );
        }
        StateSource::LegacyCleared => {
            tracing::warn!(
                "Removed stale .knot/index_state.json for local repo '{}' \
                 (older knot format); the next pipeline run will do a clean re-index",
                repo_id
            );
        }
        StateSource::LoadErrorFallback { error } => {
            tracing::warn!(
                "IndexState::load failed for local repo '{}': {}; \
                 removed the file and forcing full re-index",
                repo_id,
                error
            );
        }
    }
}

/// Run the indexing pipeline with progress tracking and clean up the progress
/// snapshot once the pipeline completes (regardless of outcome).
async fn run_pipeline_with_progress(
    state: &Arc<crate::models::AppState>,
    repo: &RepoEntry,
    knot_cfg: &knot::config::Config,
    index_state: &mut knot::pipeline::state::IndexState,
) -> anyhow::Result<()> {
    let tracker = {
        let mut map = state
            .progress_trackers
            .lock()
            .map_err(|e| anyhow::anyhow!("Progress tracker lock poisoned: {}", e))?;
        Arc::clone(map.entry(repo.id.clone()).or_default())
    };

    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let persister =
        spawn_progress_persister(state, repo.id.clone(), Arc::clone(&tracker), cancel.clone());

    tracing::info!("Worker: starting indexing pipeline for '{}'", repo.id);
    let pipeline_result = knot::pipeline::runner::run_indexing_pipeline_with_progress(
        knot_cfg,
        &state.vector_db,
        &state.graph_db,
        index_state,
        tracker,
    )
    .instrument(tracing::info_span!("index_pipeline"))
    .await;

    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    if let Some(handle) = persister {
        handle.await.ok();
    }

    crate::progress_store::remove_snapshot(&PathBuf::from(&state.workspace_dir), &repo.id);
    pipeline_result?;
    tracing::info!("Worker: indexing pipeline complete for '{}'", repo.id);
    Ok(())
}

/// Record the successful job, and enqueue the job requested while it ran.
fn mark_indexed(state: &Arc<crate::models::AppState>, repo: &RepoEntry) -> anyhow::Result<()> {
    let pending = state
        .registry
        .lock()
        .map_err(|e| anyhow::anyhow!("Registry lock poisoned: {}", e))?
        .complete_job(&repo.id)?;
    crate::metrics::set_last_success(&repo.id);
    match pending {
        Some(kind) => {
            tracing::info!(
                "Worker: indexed '{}'; a {:?} was requested meanwhile, status=queued",
                repo.id,
                kind
            );
            crate::jobs::enqueue_followup(state, &repo.id, kind);
        }
        None => tracing::info!("Worker: status=indexed for '{}'", repo.id),
    }
    Ok(())
}

/// The error of a job that refuses to touch `repo`'s directory.
fn refusal(repo: &RepoEntry, reason: &str) -> anyhow::Error {
    anyhow::anyhow!("refusing to process '{}': {reason}", repo.id)
}

async fn process_repository(
    repo: &RepoEntry,
    state: &Arc<crate::models::AppState>,
    job: &IndexJob,
) -> anyhow::Result<()> {
    // 0. Every step below may wipe the local directory (issues #34, #37).
    crate::models::validate_repo_dir(&state.workspace_dir, repo)
        .map_err(|reason| refusal(repo, &reason))?;

    // 1. Acquire exclusive file lock
    let lock_path = repo_lock_path(Path::new(&state.workspace_dir), &repo.id);
    let Some(_lock) = acquire_lock_or_requeue(state, repo, job, &lock_path).await else {
        return Ok(());
    };
    // Again under the lock, which may have taken a while: the source may
    // have been moved into the repository's directory meanwhile (issue #37).
    crate::models::check_source_outside(&repo.url, Path::new(&repo.local_path))
        .map_err(|reason| refusal(repo, &reason))?;

    // 2. Decide plan, check the source is reachable, and wipe artifacts if
    //    needed (under the lock, so no race with re-registration)
    let is_local = crate::local_sync::is_local_path(&repo.url);
    let exists = Path::new(&repo.local_path).join(".git").exists();
    let job_plan = decide_job_plan(job, exists, is_local);
    tracing::info!("Worker: job plan for '{}': {:?}", repo.id, job_plan);
    verify_source_before_wipe(repo, &job_plan).await?;
    wipe_before_action(state, repo, &job_plan, job).await;

    // 3. Execute the git phase (status was set to Cloning/Pulling by worker_loop)
    run_git_phase(repo, &job_plan.action).await?;

    // 4. Mark Indexing
    mark_indexing(state, repo)?;

    // 5. Build config and load IndexState
    let knot_cfg = build_knot_config(repo, state);
    // `clean = false`: a repository whose on-disk state was written by another
    // embedding model fails the job with an actionable error instead of
    // silently mixing vectors (a "force clean re-index" job kind would thread
    // `clean = true` through here). For local repos the LoadErrorFallback
    // branch deletes the stale state so the next run re-indexes fully — the
    // correct recovery for a model switch on a local repo.
    let mut loaded = load_index_state_with_recovery(
        &repo.local_path,
        is_local,
        &knot_cfg.embed_model,
        knot_cfg.clean,
    )?;
    log_state_source(&loaded.source, &repo.id);

    // 6. Run the indexing pipeline
    run_pipeline_with_progress(state, repo, &knot_cfg, &mut loaded.state).await?;

    // 7. Mark Indexed
    mark_indexed(state, repo)?;
    tracing::info!("Worker: job completed for '{}'", repo.id);
    Ok(())
}

fn spawn_progress_persister(
    state: &Arc<crate::models::AppState>,
    repo_id: String,
    tracker: Arc<knot::pipeline::progress::ProgressTracker>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
) -> Option<tokio::task::JoinHandle<()>> {
    use std::sync::atomic::Ordering;
    use std::time::Duration;
    let workspace = PathBuf::from(&state.workspace_dir);
    Some(tokio::spawn(async move {
        let mut last_signature: Option<String> = None;
        while !cancel.load(Ordering::Relaxed) {
            let snap = tracker.snapshot();
            let stage = crate::progress_store::format_stage(snap.stage);
            crate::metrics::set_indexing_progress(&repo_id, &stage, &snap);
            let signature = format!(
                "{:?}|{:.3}|{}|{}|{}|{}",
                snap.stage,
                snap.percent_complete,
                snap.parsed_files,
                snap.total_files,
                snap.entities_ingested,
                snap.batches_ingested
            );
            if last_signature.as_deref() != Some(signature.as_str()) {
                let persisted = crate::progress_store::PersistedProgress::from_tracker(
                    &repo_id,
                    crate::models::RepoStatus::Indexing,
                    &snap,
                );
                if let Err(e) = crate::progress_store::write_snapshot(&workspace, &persisted) {
                    tracing::warn!(
                        "Worker: failed to persist progress snapshot for {}: {e:#}",
                        repo_id
                    );
                } else {
                    last_signature = Some(signature);
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::tests_common::make_test_repo;
    use crate::locking::acquire_file_lock;
    use crate::models::{AuthType, RepoStatus};
    use std::sync::Mutex;
    use tempfile::TempDir;

    async fn create_test_state(workspace: &Path) -> Arc<crate::models::AppState> {
        create_test_state_with_rx(workspace).await.0
    }

    async fn create_test_state_with_rx(
        workspace: &Path,
    ) -> (
        Arc<crate::models::AppState>,
        tokio::sync::mpsc::Receiver<IndexJob>,
    ) {
        crate::handlers::tests_common::create_test_state_with_rx(workspace).await
    }

    /// M1 regression: the per-repo `knot::config::Config` must carry the model
    /// the startup guard validated (`AppState::embed_model`), not a fresh
    /// `KNOT_EMBED_MODEL` read that could drift from it.
    #[tokio::test]
    async fn test_build_knot_config_uses_state_embed_model() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();

        let mut state = create_test_state(&workspace).await;
        // The pre-fix code read the model from the environment, so the
        // distinctive value must differ from whatever it would resolve to,
        // otherwise this test could pass against the bug.
        let env_model = crate::config::resolved_embed_model();
        let distinctive = if env_model == "BGEBaseENV15" {
            "AllMiniLML6V2"
        } else {
            "BGEBaseENV15"
        };
        Arc::get_mut(&mut state)
            .expect("the test state is uniquely owned")
            .embed_model = distinctive.to_string();

        let repo = make_test_repo("probe", &workspace.join("probe"), RepoStatus::Indexed);
        let knot_cfg = build_knot_config(&repo, &state);

        assert_eq!(knot_cfg.embed_model, distinctive);
        assert_ne!(knot_cfg.embed_model, env_model);
        assert_eq!(knot_cfg.embed_dim, state.embed_dim);
        assert_eq!(knot_cfg.qdrant_collection, state.qdrant_collection);
    }

    /// Issue #42: knot gets the canonical repository path, whatever spelling
    /// the registry holds, and the stored one when there is no directory yet.
    #[tokio::test]
    async fn test_build_knot_config_gives_knot_the_canonical_repo_path() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(workspace.join("probe")).unwrap();
        let state = create_test_state(&workspace).await;
        let canonical = std::fs::canonicalize(workspace.join("probe")).unwrap();

        let mut spellings = vec![workspace.join("..").join("workspace").join("probe")];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&workspace, dir.path().join("link")).unwrap();
            spellings.push(dir.path().join("link").join("probe"));
        }
        for spelling in spellings {
            let repo = make_test_repo("probe", &spelling, RepoStatus::Indexed);
            let knot_cfg = build_knot_config(&repo, &state);
            assert_eq!(Path::new(&knot_cfg.repo_path), canonical, "{spelling:?}");
        }

        let missing = workspace.join("missing");
        let repo = make_test_repo("missing", &missing, RepoStatus::Indexed);
        assert_eq!(
            build_knot_config(&repo, &state).repo_path,
            missing.to_string_lossy()
        );
    }

    #[tokio::test]
    async fn test_job_queue_processes_sequentially() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<IndexJob>(16);
        let order = Arc::new(Mutex::new(Vec::new()));

        let order_clone = order.clone();
        let handle = tokio::spawn(async move {
            while let Some(job) = rx.recv().await {
                order_clone.lock().unwrap().push(job.repo_id().to_string());
            }
        });

        tx.send(IndexJob::Pull {
            repo_id: "a".into(),
        })
        .await
        .unwrap();
        tx.send(IndexJob::Pull {
            repo_id: "b".into(),
        })
        .await
        .unwrap();
        tx.send(IndexJob::Pull {
            repo_id: "c".into(),
        })
        .await
        .unwrap();
        drop(tx);

        handle.await.unwrap();
        let processed = order.lock().unwrap();
        assert_eq!(*processed, vec!["a", "b", "c"]);
    }

    #[tokio::test]
    async fn test_job_queue_skips_locked_repos() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join(".knot.lock");

        // Acquire a lock first
        let _held_lock = acquire_file_lock(&lock_path).unwrap();

        // Try to acquire again — should fail gracefully
        let result = acquire_file_lock(&lock_path);
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_process_repository_nonexistent_skips() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();

        let state = create_test_state(&workspace).await;

        let repo = make_test_repo(
            "nonexistent",
            &workspace.join("nonexistent"),
            RepoStatus::Indexed,
        );

        let result = process_repository(
            &repo,
            &state,
            &IndexJob::Clone {
                repo_id: "nonexistent".into(),
            },
        )
        .await;
        assert!(result.is_err());
    }

    /// Issue #34: an entry whose local path is not its own directory in the
    /// workspace fails before anything is wiped or synced into it.
    #[tokio::test]
    async fn test_process_repository_refuses_a_directory_not_its_own() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        let source = dir.path().join("src").join("app");
        let kept = [
            workspace.join("victim").join("a.py"),
            dir.path().join("outside").join("app").join("a.py"),
        ];
        for file in kept.iter().chain([&source.join("a.py")]) {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, b"keep").unwrap();
        }
        std::fs::create_dir_all(source.join(".git")).unwrap();
        let state = create_test_state(&workspace).await;

        for (id, local_path) in [
            (".", workspace.join(".")),
            ("app", dir.path().join("outside").join("app")),
        ] {
            let mut repo = make_test_repo(id, &local_path, RepoStatus::Cloning);
            repo.url = source.to_string_lossy().into_owned();
            let job = IndexJob::Clone { repo_id: id.into() };
            let error = process_repository(&repo, &state, &job).await.unwrap_err();
            assert!(
                error.to_string().contains("refusing to process"),
                "{error:#}"
            );
        }
        for file in &kept {
            assert!(file.exists(), "{} was removed", file.display());
        }
    }

    /// Issue #37: a never-indexed repository whose local source is its own
    /// directory in the workspace (a working tree or a bare repository), or
    /// lies inside it, fails without the job or its failure handling
    /// deleting the source.
    #[tokio::test]
    async fn test_job_keeps_a_local_source_in_the_repo_dir() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        let state = create_test_state(&workspace).await;
        let tree = workspace.join("insrc");
        std::fs::create_dir_all(tree.join(".git")).unwrap();
        let bare = workspace.join("bare");
        let init = std::process::Command::new("git")
            .args(["init", "-q", "--bare"])
            .arg(&bare)
            .status()
            .unwrap();
        assert!(init.success());
        let nested = workspace.join("outer").join("x").join("outer");
        std::fs::create_dir_all(nested.join(".git")).unwrap();
        let sources = [
            ("insrc", tree.to_string_lossy().into_owned(), tree.clone()),
            ("bare", format!("file://{}", bare.display()), bare.clone()),
            (
                "outer",
                nested.to_string_lossy().into_owned(),
                nested.clone(),
            ),
        ];
        for (_, _, source) in &sources {
            std::fs::write(source.join("keep.txt"), b"keep").unwrap();
        }

        for (id, url, _) in &sources {
            let local_path = workspace.join(id);
            let mut repo = make_test_repo(id, &local_path, RepoStatus::Cloning);
            repo.url = url.clone();
            state
                .registry
                .lock()
                .unwrap()
                .add_or_replace(repo.clone())
                .unwrap();
            let job = IndexJob::Clone {
                repo_id: (*id).into(),
            };
            let error = process_repository(&repo, &state, &job).await.unwrap_err();
            assert!(error.to_string().contains("the local source"), "{error:#}");
            handle_job_failure(&state, &repo, format!("{error:#}")).await;
        }
        for (_, _, source) in &sources {
            assert!(
                source.join("keep.txt").exists(),
                "{} was removed",
                source.display()
            );
        }
    }

    /// Issue #37: a bare repository moved into the repository's directory
    /// while the job waits for the lock is refused once the job holds it.
    /// The clone would delete it: unlike a copy, it checks nothing itself.
    #[tokio::test(start_paused = true)]
    async fn test_job_rechecks_the_source_under_the_lock() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        let state = create_test_state(&workspace).await;
        let fixture = dir.path().join("fixture");
        std::fs::create_dir_all(&fixture).unwrap();
        let prepared = PathBuf::from(create_bare_repo(&fixture));
        let source = workspace.join("moved");
        let mut repo = make_test_repo("moved", &source, RepoStatus::Cloning);
        repo.url = format!("file://{}", source.display());
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        let held = acquire_file_lock(&repo_lock_path(&workspace, "moved")).unwrap();
        let job = tokio::spawn({
            let state = state.clone();
            async move {
                let job = IndexJob::Clone {
                    repo_id: "moved".into(),
                };
                process_repository(&repo, &state, &job).await
            }
        });
        // The job has passed its first check and waits for the lock.
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        std::fs::rename(&prepared, &source).unwrap();
        drop(held);

        let error = job.await.unwrap().unwrap_err();
        assert!(error.to_string().contains("the local source"), "{error:#}");
        assert!(source.join("HEAD").exists());
    }

    #[tokio::test]
    async fn test_take_repo_entry_returns_entry_when_present() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;

        let repo = make_test_repo("my-repo", &workspace.join("my-repo"), RepoStatus::Queued);
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        let result = take_repo_entry(&state, "my-repo");
        assert!(result.is_some());
        assert_eq!(result.unwrap().id, "my-repo");
    }

    #[tokio::test]
    async fn test_take_repo_entry_returns_none_when_absent() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;

        let result = take_repo_entry(&state, "does-not-exist");
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn test_claim_queued_job_succeeds_from_queued() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;

        let repo = make_test_repo("repo-a", &workspace.join("repo-a"), RepoStatus::Queued);
        state.registry.lock().unwrap().add_or_replace(repo).unwrap();

        let job = IndexJob::Pull {
            repo_id: "repo-a".into(),
        };
        let claimed = claim_queued_job(&state, "repo-a", &job);
        assert!(matches!(claimed, Some(IndexJob::Pull { .. })));

        let status = state
            .registry
            .lock()
            .unwrap()
            .get("repo-a")
            .unwrap()
            .status
            .clone();
        assert_eq!(status, RepoStatus::Pulling);
    }

    /// A claim that fails leaves the repository `Queued`, and a sync of a
    /// queued repository adds no job: dropping the job left it queued until a
    /// restart. It is enqueued again instead.
    #[tokio::test]
    async fn test_failed_claim_requeues_the_job() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;
        let repo = make_test_repo("repo-r", &workspace.join("repo-r"), RepoStatus::Queued);
        state.registry.lock().unwrap().add_or_replace(repo).unwrap();

        // An unreadable registry file makes every registry write fail.
        let registry_file = workspace.join("repos.json");
        let saved = std::fs::read(&registry_file).unwrap();
        std::fs::remove_file(&registry_file).unwrap();
        std::fs::create_dir(&registry_file).unwrap();

        let job = IndexJob::Pull {
            repo_id: "repo-r".into(),
        };
        assert!(claim_queued_job(&state, "repo-r", &job).is_none());

        std::fs::remove_dir(&registry_file).unwrap();
        std::fs::write(&registry_file, saved).unwrap();
        let requeued = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
            .await
            .expect("the job is enqueued again")
            .unwrap();
        assert!(matches!(requeued, IndexJob::Pull { ref repo_id } if repo_id == "repo-r"));
        let claimed = claim_queued_job(&state, "repo-r", &requeued);
        assert!(matches!(claimed, Some(IndexJob::Pull { .. })));
    }

    #[tokio::test]
    async fn test_claim_queued_job_fails_from_non_queued() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;

        let repo = make_test_repo("repo-b", &workspace.join("repo-b"), RepoStatus::Indexed);
        state.registry.lock().unwrap().add_or_replace(repo).unwrap();

        let job = IndexJob::Pull {
            repo_id: "repo-b".into(),
        };
        let claimed = claim_queued_job(&state, "repo-b", &job);
        assert!(claimed.is_none());

        let status = state
            .registry
            .lock()
            .unwrap()
            .get("repo-b")
            .unwrap()
            .status
            .clone();
        // Status must remain unchanged
        assert_eq!(status, RepoStatus::Indexed);
    }

    #[tokio::test]
    async fn test_process_repository_adds_tracker_to_state() {
        let dir = TempDir::new().unwrap();

        let src_dir = dir.path().join("src-repo");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(src_dir.join(".git")).unwrap();
        std::fs::create_dir_all(src_dir.join(".knot")).unwrap();
        let raw = r#"{"version":4,"file_hashes":{"a.rs":"h1"}}"#;
        std::fs::write(src_dir.join(".knot").join("index_state.json"), raw).unwrap();

        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();

        let state = create_test_state(&workspace).await;

        let repo = RepoEntry {
            id: "test-repo".into(),
            url: src_dir.to_string_lossy().into(),
            local_path: workspace.join("test-repo").to_string_lossy().into(),
            auth_type: AuthType::Ssh,
            branch: "main".into(),
            webhook_secret: None,
            last_indexed: None,
            status: RepoStatus::Indexed,
            last_error: None,
            pending_job: None,
        };

        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        let _ = process_repository(
            &repo,
            &state,
            &IndexJob::Pull {
                repo_id: "test-repo".into(),
            },
        )
        .await;

        let map = state.progress_trackers.lock().unwrap();
        assert!(
            map.contains_key("test-repo"),
            "tracker was not added to state.progress_trackers"
        );
    }

    #[tokio::test]
    async fn test_spawn_progress_persister_writes_and_exits() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;

        let repo_id = "progress-repo".to_string();
        let tracker = Arc::new(knot::pipeline::progress::ProgressTracker::new());
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let handle =
            spawn_progress_persister(&state, repo_id.clone(), tracker.clone(), cancel.clone())
                .unwrap();

        tokio::time::sleep(std::time::Duration::from_millis(150)).await;

        let progress_file = workspace.join("progress").join("progress-repo.json");
        assert!(
            progress_file.exists(),
            "Snapshot file should have been written"
        );

        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        handle.await.unwrap();
    }

    // ---- Worker integration (TempDir + local bare repo) ----

    fn create_bare_repo(dir: &Path) -> String {
        use std::process::Command as Cmd;
        let bare = dir.join("bare.git");
        Cmd::new("git")
            .args(["init", "--bare", "-b", "main"])
            .arg(&bare)
            .output()
            .unwrap();

        let seed = dir.join("seed");
        Cmd::new("git")
            .args(["clone"])
            .arg(&bare)
            .arg(&seed)
            .output()
            .unwrap();
        Cmd::new("git")
            .args(["checkout", "-b", "main"])
            .current_dir(&seed)
            .output()
            .unwrap();
        std::fs::write(seed.join("README.md"), "# seed\n").unwrap();
        Cmd::new("git")
            .args(["add", "."])
            .current_dir(&seed)
            .output()
            .unwrap();
        Cmd::new("git")
            .args([
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-m",
                "init",
            ])
            .current_dir(&seed)
            .output()
            .unwrap();
        Cmd::new("git")
            .args(["push", "origin", "main"])
            .current_dir(&seed)
            .output()
            .unwrap();
        bare.to_string_lossy().into_owned()
    }

    #[tokio::test]
    async fn test_process_clone_job_wipes_existing_local_dir_before_git_action() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_bare_repo(dir.path());
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;

        let local_path = workspace.join("clone-wipe");
        std::fs::create_dir_all(local_path.join(".git")).unwrap();
        std::fs::write(local_path.join("STALE.txt"), b"stale").unwrap();

        let repo = RepoEntry {
            id: "clone-wipe".into(),
            url: bare_url,
            local_path: local_path.to_string_lossy().into(),
            auth_type: AuthType::Ssh,
            branch: "main".into(),
            webhook_secret: None,
            last_indexed: None,
            status: RepoStatus::Indexed,
            last_error: None,
            pending_job: None,
        };
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        let _ = process_repository(
            &repo,
            &state,
            &IndexJob::Clone {
                repo_id: "clone-wipe".into(),
            },
        )
        .await;

        assert!(
            !local_path.join("STALE.txt").exists(),
            "STALE marker must be wiped and not restored by the fresh clone"
        );
        assert!(
            local_path.join("README.md").exists(),
            "fresh clone must have repopulated the working tree from origin"
        );
    }

    #[tokio::test]
    async fn test_process_pull_job_with_missing_dir_does_fresh_clone_instead_of_failing() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_bare_repo(dir.path());
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;

        let local_path = workspace.join("pull-fallback");
        assert!(!local_path.exists());

        let repo = RepoEntry {
            id: "pull-fallback".into(),
            url: bare_url,
            local_path: local_path.to_string_lossy().into(),
            auth_type: AuthType::Ssh,
            branch: "main".into(),
            webhook_secret: None,
            last_indexed: None,
            status: RepoStatus::Error,
            last_error: None,
            pending_job: None,
        };
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        let result = process_repository(
            &repo,
            &state,
            &IndexJob::Pull {
                repo_id: "pull-fallback".into(),
            },
        )
        .await;

        if let Err(e) = &result {
            let msg = format!("{e:#}");
            assert!(
                !msg.contains("cannot pull"),
                "Pull on a missing dir must fall back to fresh-clone, got: {msg}"
            );
        }
        assert!(
            local_path.join(".git").exists(),
            "fallback fresh-clone must have created the local repo"
        );
    }

    #[tokio::test]
    async fn test_worker_failure_on_never_indexed_repo_cleans_dir_and_snapshot_but_keeps_entry() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;

        let repo = RepoEntry {
            id: "gamma".into(),
            url: "https://invalid.example/x.git".into(),
            local_path: crate::models::repo_local_path(&state.workspace_dir, "gamma"),
            auth_type: AuthType::Ssh,
            branch: "main".into(),
            webhook_secret: None,
            last_indexed: None,
            status: RepoStatus::Indexing,
            last_error: None,
            pending_job: None,
        };
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        std::fs::create_dir_all(&repo.local_path).unwrap();
        std::fs::write(Path::new(&repo.local_path).join("partial"), b"x").unwrap();
        let persisted = crate::progress_store::PersistedProgress {
            repo_id: "gamma".into(),
            status: RepoStatus::Indexing,
            stage: "parsing".into(),
            total_files: 0,
            parsed_files: 0,
            percent_complete: 0.0,
            entities_ingested: 0,
            batches_ingested: 0,
            error: None,
            updated_at: crate::time_utils::chrono_now(),
        };
        crate::progress_store::write_snapshot(&workspace, &persisted).unwrap();
        state.progress_trackers.lock().unwrap().insert(
            "gamma".into(),
            Arc::new(knot::pipeline::progress::ProgressTracker::new()),
        );

        handle_job_failure(&state, &repo, "test failure".into()).await;

        {
            let mut registry = state.registry.lock().unwrap();
            let entry = registry
                .get("gamma")
                .expect("entry must remain in registry");
            assert_eq!(entry.status, RepoStatus::Error);
        }
        assert!(
            !Path::new(&repo.local_path).exists(),
            "local dir must be removed for a never-indexed failure"
        );
        assert!(
            !crate::progress_store::snapshot_path(&workspace, "gamma").exists(),
            "progress snapshot must be removed"
        );
        assert!(
            !state
                .progress_trackers
                .lock()
                .unwrap()
                .contains_key("gamma"),
            "in-memory tracker must be removed"
        );
    }

    #[tokio::test]
    async fn test_failed_registration_can_be_recovered_by_reregistering() {
        use crate::models::RegisterRepoRequest;
        use axum::Json;
        use axum::extract::State;
        use axum::http::StatusCode;

        let dir = TempDir::new().unwrap();
        let bare_url = create_bare_repo(dir.path());
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut job_rx) = create_test_state_with_rx(&workspace).await;

        let broken_url = "https://invalid.example/bare.git";
        let mk_req = |url: &str| RegisterRepoRequest {
            url: url.into(),
            auth_type: None,
            branch: "main".into(),
            webhook_secret: None,
        };
        let id = mk_req(broken_url).generate_id();
        assert_eq!(id, "bare");
        assert_eq!(mk_req(&bare_url).generate_id(), id, "URLs must share an id");

        let resp = crate::handlers::repo::register_repo_handler(
            State(state.clone()),
            Json(mk_req(broken_url)),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::ACCEPTED);
        let job = job_rx.recv().await.expect("Clone job enqueued");

        let repo = state.registry.lock().unwrap().get(&id).unwrap().clone();
        let res = process_repository(&repo, &state, &job).await;
        assert!(res.is_err(), "clone of a broken URL must fail");
        handle_job_failure(&state, &repo, "test failure".into()).await;

        assert_eq!(
            state.registry.lock().unwrap().get(&id).unwrap().status,
            RepoStatus::Error
        );
        assert!(
            !Path::new(&repo.local_path).exists(),
            "never-indexed failure must leave no local dir"
        );

        let resp2 = crate::handlers::repo::register_repo_handler(
            State(state.clone()),
            Json(mk_req(&bare_url)),
        )
        .await;
        assert_eq!(resp2.status(), StatusCode::ACCEPTED);
        let job2 = job_rx.recv().await.expect("second Clone job enqueued");
        assert!(matches!(job2, IndexJob::Clone { .. }));

        let repo2 = state.registry.lock().unwrap().get(&id).unwrap().clone();
        let res2 = process_repository(&repo2, &state, &job2).await;
        if let Err(e) = &res2 {
            let msg = format!("{e:#}");
            assert!(
                !msg.contains("git clone failed") && !msg.contains("cannot pull"),
                "recovery must get past the git phase, got: {msg}"
            );
        }
        assert!(
            Path::new(&repo2.local_path).join(".git").exists(),
            "recovered repo must be cloned on disk"
        );
    }

    #[tokio::test]
    async fn test_worker_failure_on_previously_indexed_repo_keeps_dir() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;

        let repo = RepoEntry {
            id: "delta".into(),
            url: "https://invalid.example/x.git".into(),
            local_path: crate::models::repo_local_path(&state.workspace_dir, "delta"),
            auth_type: AuthType::Ssh,
            branch: "main".into(),
            webhook_secret: None,
            last_indexed: Some("2026-07-06T00:00:00Z".into()),
            status: RepoStatus::Indexing,
            last_error: None,
            pending_job: None,
        };
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        std::fs::create_dir_all(&repo.local_path).unwrap();
        std::fs::write(Path::new(&repo.local_path).join("keep"), b"x").unwrap();

        handle_job_failure(&state, &repo, "test failure".into()).await;

        {
            let mut registry = state.registry.lock().unwrap();
            let entry = registry
                .get("delta")
                .expect("entry must remain in registry");
            assert_eq!(entry.status, RepoStatus::Error);
        }
        assert!(
            Path::new(&repo.local_path).exists(),
            "a previously-indexed repo must keep its local dir on failure"
        );
    }

    /// A previously indexed repo with a planted checkout, registered under
    /// `url`. Returns the entry and its `KEEP.txt` marker.
    fn seed_indexed_repo(
        state: &Arc<crate::models::AppState>,
        id: &str,
        url: &str,
    ) -> (RepoEntry, PathBuf) {
        let local_path = crate::models::repo_local_path(&state.workspace_dir, id);
        std::fs::create_dir_all(Path::new(&local_path).join(".git")).unwrap();
        let marker = Path::new(&local_path).join("KEEP.txt");
        std::fs::write(&marker, b"x").unwrap();
        let mut repo = make_test_repo(id, Path::new(&local_path), RepoStatus::Indexed);
        repo.url = url.into();
        repo.last_indexed = Some("2026-07-06T00:00:00Z".into());
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();
        (repo, marker)
    }

    fn registry_entry(state: &Arc<crate::models::AppState>, id: &str) -> RepoEntry {
        state.registry.lock().unwrap().get(id).unwrap().clone()
    }

    /// Issue #11: re-registering an indexed repo whose source is unreachable
    /// fails the job before the wipe, and the failure keeps the index.
    #[tokio::test]
    async fn test_reregister_with_unreachable_remote_keeps_index_and_dir() {
        use crate::models::RegisterRepoRequest;
        use axum::Json;
        use axum::extract::State;
        use axum::http::StatusCode;

        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut job_rx) = create_test_state_with_rx(&workspace).await;

        let url = "https://invalid.example/keep.git";
        let (_, marker) = seed_indexed_repo(&state, "keep", url);

        let resp = crate::handlers::repo::register_repo_handler(
            State(state.clone()),
            Json(RegisterRepoRequest {
                url: url.into(),
                auth_type: Some(AuthType::Https),
                branch: "main".into(),
                webhook_secret: None,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::ACCEPTED);
        let job = job_rx.recv().await.expect("Clone job enqueued");

        let repo = registry_entry(&state, "keep");
        let err = process_repository(&repo, &state, &job).await.unwrap_err();
        assert!(format!("{err:#}").contains("unreachable"), "{err:#}");
        handle_job_failure(&state, &repo, "test failure".into()).await;

        let entry = registry_entry(&state, "keep");
        assert_eq!(entry.status, RepoStatus::Error);
        assert!(entry.last_indexed.is_some(), "last_indexed must survive");
        assert!(marker.exists(), "the local checkout must not be wiped");
    }

    /// Issue #11: a local source deleted after registration is reported as
    /// such (not as a failed clone) and the existing index is kept.
    #[tokio::test]
    async fn test_clone_job_with_deleted_local_source_keeps_index_and_dir() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;

        let missing = dir.path().join("deleted").join("gone");
        let (repo, marker) = seed_indexed_repo(&state, "gone", &missing.to_string_lossy());

        let job = IndexJob::Clone {
            repo_id: "gone".into(),
        };
        let err = process_repository(&repo, &state, &job).await.unwrap_err();
        assert!(format!("{err:#}").contains("does not exist"), "{err:#}");
        handle_job_failure(&state, &repo, "test failure".into()).await;

        assert!(registry_entry(&state, "gone").last_indexed.is_some());
        assert!(marker.exists(), "the local checkout must not be wiped");
    }

    /// Issue #24: a working tree registered by `file://` URL is mirrored like
    /// the same directory registered by its plain path.
    #[tokio::test]
    async fn test_local_sync_of_file_url_mirrors_the_working_tree() {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("worktree");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.py"), "def f():\n    return 1\n").unwrap();
        let mirror = dir.path().join("mirror");
        let mut repo = make_test_repo("worktree", &mirror, RepoStatus::Cloning);
        repo.url = format!("file://{}", src.display());
        assert!(crate::local_sync::is_local_path(&repo.url));

        run_git_phase(&repo, &GitAction::LocalSync).await.unwrap();

        assert!(mirror.join("a.py").is_file());
    }

    /// Once the pre-clone wipe has run the old index is gone, so a later
    /// failure cleans up the partial clone as for a never-indexed repo.
    #[tokio::test]
    async fn test_wipe_before_clone_clears_last_indexed() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_bare_repo(dir.path());
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;

        let (repo, marker) = seed_indexed_repo(&state, "rewiped", &bare_url);

        let job = IndexJob::Clone {
            repo_id: "rewiped".into(),
        };
        let result = process_repository(&repo, &state, &job).await;
        assert!(
            !marker.exists(),
            "the reachable source must be wiped and re-cloned"
        );
        assert_ne!(
            registry_entry(&state, "rewiped").last_indexed.as_deref(),
            Some("2026-07-06T00:00:00Z"),
            "the wiped index must not keep its old timestamp"
        );

        if result.is_err() {
            handle_job_failure(&state, &repo, "test failure".into()).await;
            assert!(
                !Path::new(&repo.local_path).exists(),
                "a failure after the wipe must remove the partial clone"
            );
        }
    }

    fn seed_running_repo(state: &Arc<crate::models::AppState>, id: &str) -> RepoEntry {
        let repo = make_test_repo(
            id,
            Path::new(&crate::models::repo_local_path(&state.workspace_dir, id)),
            RepoStatus::Indexing,
        );
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();
        repo
    }

    async fn post_sync(state: &Arc<crate::models::AppState>, id: &str) {
        use axum::extract::{Path as AxumPath, State};
        let resp =
            crate::handlers::sync_repo_handler(State(state.clone()), AxumPath(id.to_string()))
                .await;
        assert_eq!(resp.status(), axum::http::StatusCode::ACCEPTED);
    }

    /// Issue #17: syncs requested during a running job keep the in-progress
    /// status and collapse into exactly one extra Pull once the job ends.
    #[tokio::test]
    async fn test_syncs_during_running_job_run_once_after_it() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut job_rx) = create_test_state_with_rx(&workspace).await;
        let repo = seed_running_repo(&state, "busy");

        post_sync(&state, "busy").await;
        post_sync(&state, "busy").await;
        assert!(job_rx.try_recv().is_err(), "nothing enqueued while running");
        let entry = registry_entry(&state, "busy");
        assert_eq!(entry.status, RepoStatus::Indexing);
        assert_eq!(entry.pending_job, Some(crate::models::JobKind::Pull));

        mark_indexed(&state, &repo).unwrap();
        let job = job_rx.try_recv().expect("one Pull after the job");
        assert!(matches!(job, IndexJob::Pull { .. }));
        assert!(job_rx.try_recv().is_err(), "exactly one extra job");
        assert_eq!(registry_entry(&state, "busy").status, RepoStatus::Queued);

        let claimed = claim_queued_job(&state, "busy", &job);
        assert!(matches!(claimed, Some(IndexJob::Pull { .. })));
        let entry = registry_entry(&state, "busy");
        assert_eq!(entry.status, RepoStatus::Pulling);
        assert_eq!(entry.pending_job, None);
    }

    /// Issue #17: a re-registration during a running job ends with the new
    /// Clone executed rather than dropped as stale.
    #[tokio::test]
    async fn test_reregister_during_running_job_runs_clone_after_it() {
        use crate::models::RegisterRepoRequest;
        use axum::Json;
        use axum::extract::State;

        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut job_rx) = create_test_state_with_rx(&workspace).await;
        let repo = seed_running_repo(&state, "moved");

        let resp = crate::handlers::repo::register_repo_handler(
            State(state.clone()),
            Json(RegisterRepoRequest {
                url: "https://invalid.example/new/moved.git".into(),
                auth_type: None,
                branch: "main".into(),
                webhook_secret: None,
            }),
        )
        .await;
        assert_eq!(resp.status(), axum::http::StatusCode::ACCEPTED);
        assert!(job_rx.try_recv().is_err(), "nothing enqueued while running");
        let entry = registry_entry(&state, "moved");
        assert_eq!(entry.status, RepoStatus::Indexing);
        assert_eq!(entry.url, "https://invalid.example/new/moved.git");

        mark_indexed(&state, &repo).unwrap();
        let job = job_rx.try_recv().expect("the Clone after the job");
        assert!(matches!(job, IndexJob::Clone { .. }));
        assert!(matches!(
            claim_queued_job(&state, "moved", &job),
            Some(IndexJob::Clone { .. })
        ));
    }

    /// A sync requested during a job that then fails still runs, and the
    /// failure reason is kept on the repository.
    #[tokio::test]
    async fn test_sync_during_failing_job_runs_after_it() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut job_rx) = create_test_state_with_rx(&workspace).await;
        let mut repo = seed_running_repo(&state, "flaky");
        repo.last_indexed = Some("2026-07-06T00:00:00Z".into());
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        post_sync(&state, "flaky").await;
        handle_job_failure(&state, &repo, "git fetch failed".into()).await;

        assert!(matches!(job_rx.try_recv(), Ok(IndexJob::Pull { .. })));
        let entry = registry_entry(&state, "flaky");
        assert_eq!(entry.status, RepoStatus::Queued);
        assert_eq!(entry.last_error.as_deref(), Some("git fetch failed"));
    }

    #[tokio::test]
    async fn test_job_failure_records_last_error() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut job_rx) = create_test_state_with_rx(&workspace).await;
        let repo = seed_running_repo(&state, "broken");

        handle_job_failure(&state, &repo, "source unreachable".into()).await;

        assert!(job_rx.try_recv().is_err());
        let entry = registry_entry(&state, "broken");
        assert_eq!(entry.status, RepoStatus::Error);
        assert_eq!(entry.last_error.as_deref(), Some("source unreachable"));
    }

    /// Issue #43: a job whose repository lock another process holds goes
    /// back to `Queued`, and is enqueued again once the lock is released.
    #[tokio::test(start_paused = true)]
    async fn test_lock_contention_reverts_claimed_status() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut job_rx) = create_test_state_with_rx(&workspace).await;

        let local_path = workspace.join("alpha");
        std::fs::create_dir_all(&local_path).unwrap();

        let repo = make_test_repo("alpha", &local_path, RepoStatus::Pulling);
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        let lock_path = repo_lock_path(&workspace, "alpha");
        let holder = acquire_file_lock(&lock_path).unwrap();

        let result = process_repository(
            &repo,
            &state,
            &IndexJob::Pull {
                repo_id: "alpha".into(),
            },
        )
        .await;
        assert!(result.is_ok());

        let updated = registry_entry(&state, "alpha");
        assert_eq!(updated.status, RepoStatus::Queued);
        assert_eq!(updated.pending_job, Some(crate::models::JobKind::Pull));
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        assert!(job_rx.try_recv().is_err(), "nothing while the lock is held");

        drop(holder);
        let job = tokio::time::timeout(std::time::Duration::from_secs(5), job_rx.recv())
            .await
            .expect("the job is enqueued once the lock is released")
            .unwrap();
        assert!(matches!(
            claim_queued_job(&state, "alpha", &job),
            Some(IndexJob::Pull { .. })
        ));
        assert_eq!(registry_entry(&state, "alpha").pending_job, None);
    }

    #[tokio::test]
    async fn test_lock_contention_preserves_holder_status() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;

        let local_path = workspace.join("alpha");
        std::fs::create_dir_all(&local_path).unwrap();

        let repo = make_test_repo("alpha", &local_path, RepoStatus::Indexing);
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        let lock_path = repo_lock_path(&workspace, "alpha");
        let _holder = acquire_file_lock(&lock_path).unwrap();

        let result = process_repository(
            &repo,
            &state,
            &IndexJob::Pull {
                repo_id: "alpha".into(),
            },
        )
        .await;
        assert!(result.is_ok());

        let mut registry = state.registry.lock().unwrap();
        let updated = registry.get("alpha").unwrap();
        assert_eq!(updated.status, RepoStatus::Indexing);
    }
}
