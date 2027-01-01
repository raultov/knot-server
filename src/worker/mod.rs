mod plan;
mod state;

pub(crate) use plan::{GitAction, decide_job_plan, should_wipe_on_failure};
pub(crate) use state::{StateSource, indexed_extensions, load_index_state_with_recovery};

use anyhow::Context as _;
use futures_util::FutureExt as _;
use knot::pipeline::progress::ProgressTracker;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing::Instrument;

use crate::cleanup::CleanupScope;
use crate::jobs::JobSender;
use crate::locking::{FileLock, repo_lock_path, try_file_lock_with_retry};
use crate::models::{IndexJob, RepoEntry, TrackedRun};
use crate::registry::{CompletedJob, VectorsSeen};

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
/// job to run, the one the registry recorded rather than `job`
/// ([`crate::registry::Registry::claim_job`]), or `None` when the job is
/// stale and must be dropped.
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
    // Under the registry lock, which a request holds too: it finds the job
    // still waiting here, or the repository claimed.
    state.job_tx.received(repo_id);
    match registry.claim_job(repo_id, job.kind()) {
        Ok(Some(kind)) => {
            if kind != job.kind() {
                tracing::info!(
                    "Running a {:?} job for '{}' in the place of {:?}: it is the one requested",
                    kind,
                    repo_id,
                    job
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
pub(crate) fn requeue_when_unlocked(job_tx: JobSender, job: IndexJob, lock_path: PathBuf) {
    job_tx.hold(&job);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(LOCK_POLL_INTERVAL).await;
            if !crate::locking::is_lock_contended(&lock_path) {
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
    job_tx.hold(&job);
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

        if take_repo_entry(&state, &repo_id).is_none() {
            state.job_tx.received(&repo_id);
            continue;
        }

        let Some(job) = claim_queued_job(&state, &repo_id, &job) else {
            continue;
        };
        // The entry as claimed: a clean sync requested since the job was
        // enqueued must reach it (issue #44).
        let Some(repo) = take_repo_entry(&state, &repo_id) else {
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
        if matches!(result, Ok(JobOutcome::Deferred)) {
            job_span.record("result", "deferred");
            continue;
        }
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
        let recorded = registry.fail_job(&repo.id, error);
        if let Err(e) = &recorded {
            tracing::warn!("Cannot record the failure of '{}': {e:#}", repo.id);
        }
        recorded.ok().and_then(|()| registry.get(&repo.id).cloned())
    };

    let wipe = wipe_after_failure(&repo.id, current.as_ref());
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

/// Whether the failed job of `repo_id` wipes its databases and local
/// directory, decided from its registry entry as `current`, the failure
/// recorded. Decided from the registry, not the job's snapshot: a
/// re-registration keeps `last_indexed` and the pre-action wipe clears it, so
/// a job that failed before the wipe keeps the index it did not touch. A
/// registry that could not record the failure (`None`) is no proof that the
/// repository was never indexed: nothing is wiped then (issue #67).
fn wipe_after_failure(repo_id: &str, current: Option<&RepoEntry>) -> bool {
    let Some(current) = current else {
        tracing::warn!(
            "Job for '{repo_id}' failed and the registry cannot record it: keeping index + local dir"
        );
        return false;
    };
    let wipe = should_wipe_on_failure(current);
    if wipe {
        tracing::warn!(
            "Job for '{repo_id}' failed and it was never indexed: wiping databases + local dir"
        );
    } else {
        tracing::info!(
            "Job for '{repo_id}' failed but it was previously indexed: keeping index + local dir"
        );
    }
    wipe
}

/// Attempt to acquire the file lock for a repository. If another job or a
/// DELETE holds it, reverts the registry status to `Queued`, enqueues the job
/// again once the lock is released, and returns `None` so the caller can exit
/// gracefully without failing the job. A claim that cannot be reverted is left
/// to the stuck-repository check. Any other error fails the job: nothing says
/// that waiting would mend it (issue #127).
async fn acquire_lock_or_requeue(
    state: &Arc<crate::models::AppState>,
    repo: &RepoEntry,
    job: &IndexJob,
    lock_path: &Path,
) -> anyhow::Result<Option<FileLock>> {
    let lock = try_file_lock_with_retry(lock_path)
        .await
        .with_context(|| format!("cannot lock {}", lock_path.display()))?;
    if lock.is_some() {
        tracing::info!("Worker: acquired file lock for '{}'", repo.id);
        return Ok(lock);
    }
    let reverted = state
        .registry
        .lock()
        .is_ok_and(|mut registry| matches!(registry.revert_claim(&repo.id, job.kind()), Ok(true)));
    if reverted {
        requeue_when_unlocked(state.job_tx.clone(), job.clone(), lock_path.to_path_buf());
    }
    tracing::warn!(
        "Lock for repo '{}' is held by another job or a DELETE, on this node or another: {}",
        repo.id,
        if reverted {
            "status claim reverted to Queued, the job runs once the lock is released"
        } else {
            "the status claim could not be reverted"
        }
    );
    Ok(None)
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
/// Returns whether it wiped both, so that the job rebuilds the index from
/// scratch (issue #51); `false` when the plan keeps them or a step failed.
/// Fails, before deleting anything, when the registry cannot forget the
/// version of the last rebuild.
async fn wipe_before_action(
    state: &Arc<crate::models::AppState>,
    repo: &RepoEntry,
    job_plan: &plan::JobPlan,
    job: &IndexJob,
) -> anyhow::Result<bool> {
    if !job_plan.wipe_before {
        return Ok(false);
    }
    tracing::info!(
        "Worker: wiping databases + local dir for '{}' before {:?} (job {:?})",
        repo.id,
        job_plan.action,
        job
    );
    forget_full_rebuild(state, repo)?;
    let wiped = crate::cleanup::cleanup_repo_artifacts(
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
    if !wiped {
        tracing::warn!(
            "Worker: the wipe of '{}' was incomplete; its next index is not recorded as a rebuild",
            repo.id
        );
    }
    Ok(wiped)
}

/// The saved index state a job of `repo` keeps, with the index, when its
/// plan wipes them before a fresh clone or mirror and the last registration
/// only swapped a local working tree for its own `.git`, or back (issue
/// #60): the switch's `Clone`, or the sync retrying it once it has failed.
/// knot re-indexes the files whose content differs from that state,
/// whichever checkout they come from, so the new checkout is indexed
/// incrementally. `None`, and the index is rebuilt from scratch, when there
/// is none to keep: the repository was never indexed, a clean sync is
/// pending, or its saved state is missing or cannot be loaded for
/// `embed_model`.
fn kept_index_state(
    repo: &RepoEntry,
    job_plan: &plan::JobPlan,
    embed_model: &str,
) -> Option<knot::pipeline::state::IndexState> {
    if !repo.keep_index || !job_plan.wipe_before {
        return None;
    }
    let reason: std::borrow::Cow<str> = if repo.last_indexed.is_none() {
        "it has no index".into()
    } else if repo.clean_generation.is_some() {
        "a clean sync is pending".into()
    } else {
        match knot::pipeline::state::IndexState::load_for_indexer(
            &repo.local_path,
            embed_model,
            false,
        ) {
            Ok(kept) if !kept.file_hashes.is_empty() => {
                tracing::info!(
                    "Worker: '{}' was re-registered as its working tree or that tree's .git: \
                     replacing the checkout, keeping the index and the saved state of {} file(s)",
                    repo.id,
                    kept.file_hashes.len()
                );
                return Some(kept);
            }
            Ok(_) => "it has no saved index state".into(),
            Err(e) => format!("its saved index state cannot be used: {e:#}").into(),
        }
    };
    tracing::info!(
        "Worker: '{}' was re-registered as its working tree or that tree's .git, \
         but its index is rebuilt from scratch: {reason}",
        repo.id
    );
    None
}

/// Remove `repo`'s checkout, keeping its index, for a job that keeps it
/// (issue #60): the clone or mirror starts from an empty directory, as after
/// a wipe.
async fn remove_checkout(
    state: &Arc<crate::models::AppState>,
    repo: &RepoEntry,
) -> anyhow::Result<()> {
    let removed = crate::cleanup::cleanup_repo_artifacts(
        state,
        &repo.id,
        Some(&repo.url),
        CleanupScope {
            databases: false,
            local_dir: true,
            progress: false,
        },
    )
    .await;
    anyhow::ensure!(
        removed,
        "could not remove the checkout {} to replace it",
        repo.local_path
    );
    Ok(())
}

/// Put the state a job keeps back into `repo`'s directory once a step
/// replacing the checkout has failed, so that the job retrying it resumes
/// the index (issue #60). Best effort: without it, that job rebuilds it.
fn put_back_kept_state(repo: &RepoEntry, kept: &knot::pipeline::state::IndexState) {
    if let Err(e) = kept.save(&repo.local_path) {
        tracing::warn!(
            "Worker: could not put the saved index state of '{}' back: {e:#}; \
             its next job rebuilds the index",
            repo.id
        );
    }
}

/// Forget which knot version last rebuilt `repo`'s index, as a job starts
/// deleting it (issue #51). A job that cannot must not delete the index:
/// the version would outlive it if the job then failed.
fn forget_full_rebuild(
    state: &Arc<crate::models::AppState>,
    repo: &RepoEntry,
) -> anyhow::Result<()> {
    state
        .registry
        .lock()
        .map_err(|e| anyhow::anyhow!("Registry lock poisoned: {e}"))?
        .forget_full_rebuild(&repo.id)
        .context("clearing last_full_rebuild_knot_version before deleting the index")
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
/// branch is taken. Returns the source revision the job indexes (issue #57),
/// `None` when it cannot be read: a local source's fingerprint, taken before
/// mirroring so that an edit made meanwhile shows as a change, or the commit
/// the checkout is at.
async fn run_git_phase(repo: &RepoEntry, action: &GitAction) -> anyhow::Result<Option<String>> {
    tracing::info!(
        "Worker: starting {} for '{}' from {}",
        action_label(action),
        repo.id,
        crate::redact::redact_urls(&repo.url)
    );
    match action {
        GitAction::LocalSync => {
            let src = crate::local_sync::mirror_source(&repo.url);
            let dst = repo.local_path.clone();
            let fingerprint = tokio::task::spawn_blocking(move || {
                let fingerprint = crate::local_sync::source_fingerprint(&src, &dst);
                crate::local_sync::sync_local_working_tree(&src, &dst).map(|()| fingerprint)
            })
            .instrument(tracing::info_span!("git_sync"))
            .await??;
            log_git_phase_complete(repo, action);
            return Ok(revision_or_log(repo, fingerprint));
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
    log_git_phase_complete(repo, action);
    let commit = crate::git::checkout_revision(&repo.local_path).await;
    Ok(revision_or_log(repo, commit))
}

fn log_git_phase_complete(repo: &RepoEntry, action: &GitAction) {
    tracing::info!(
        "Worker: {} complete for '{}'",
        action_label(action),
        repo.id
    );
}

/// The source revision, or `None` after logging why it is unknown: the next
/// change check then syncs the repository again.
fn revision_or_log(repo: &RepoEntry, revision: anyhow::Result<String>) -> Option<String> {
    revision
        .inspect_err(|e| {
            tracing::warn!(
                "Worker: the source revision of '{}' is unknown: {e:#}",
                repo.id
            );
        })
        .ok()
}

/// Record that the indexing run of `repo` starts, in the registry for every
/// node and among this node's own (issue #113), and return its tracker.
fn mark_indexing(
    state: &Arc<crate::models::AppState>,
    repo: &RepoEntry,
) -> anyhow::Result<Arc<ProgressTracker>> {
    let run = TrackedRun::start();
    let tracker = Arc::clone(&run.tracker);
    let claimed = state
        .registry
        .lock()
        .map_err(|e| anyhow::anyhow!("Registry lock poisoned: {}", e))?
        .start_run(&repo.id, run.id)?;
    if !claimed {
        tracing::warn!(
            "Worker: '{}' left its claimed status before indexing started; indexing anyway",
            repo.id
        );
    }
    state
        .progress_trackers
        .lock()
        .map_err(|e| anyhow::anyhow!("Progress tracker lock poisoned: {}", e))?
        .insert(repo.id.clone(), run);
    tracing::info!("Worker: status=indexing for '{}'", repo.id);
    Ok(tracker)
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

/// Run the indexing pipeline with progress tracking ([`with_progress`]).
/// Returns how many entities it indexed.
async fn run_pipeline_with_progress(
    state: &Arc<crate::models::AppState>,
    repo: &RepoEntry,
    tracker: Arc<ProgressTracker>,
    knot_cfg: &knot::config::Config,
    index_state: &mut knot::pipeline::state::IndexState,
) -> anyhow::Result<u64> {
    tracing::info!("Worker: starting indexing pipeline for '{}'", repo.id);
    let pipeline = knot::pipeline::runner::run_indexing_pipeline_with_progress(
        knot_cfg,
        &state.vector_db,
        &state.graph_db,
        index_state,
        Arc::clone(&tracker),
    )
    .instrument(tracing::info_span!("index_pipeline"));
    let metrics = with_progress(state, repo, tracker, pipeline).await?;
    tracing::info!("Worker: indexing pipeline complete for '{}'", repo.id);
    Ok(metrics
        .entities_indexed
        .load(std::sync::atomic::Ordering::Relaxed))
}

/// Run `pipeline`, persisting what `tracker` tells meanwhile, and clean up the
/// progress snapshot once it completes (regardless of outcome). A panic in it
/// is its error: one that got out of here ended the worker, and the jobs of
/// every other repository waited for a restart of the server.
async fn with_progress<T>(
    state: &Arc<crate::models::AppState>,
    repo: &RepoEntry,
    tracker: Arc<ProgressTracker>,
    pipeline: impl Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let persister = spawn_progress_persister(state, repo.clone(), tracker, cancel.clone());

    // Nothing reads the index state that a panic leaves half updated: the job
    // ends here, as with any other error.
    let result = std::panic::AssertUnwindSafe(pipeline)
        .catch_unwind()
        .await
        .unwrap_or_else(|panic| Err(panic_error(&*panic)));

    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    if let Some(handle) = persister {
        handle.await.ok();
    }

    crate::progress_store::remove_snapshot(&PathBuf::from(&state.workspace_dir), &repo.id);
    result
}

/// The error of a job in which knot panicked. Rust has written the place to
/// the standard error.
fn panic_error(panic: &(dyn std::any::Any + Send)) -> anyhow::Error {
    let message = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("no message");
    anyhow::anyhow!("knot panicked: {message} (a bug in knot; the server's stderr tells where)")
}

/// This build's knot version, unless `build.rs` could not read it and
/// recorded `unknown`, which is no version to record.
pub(crate) fn known_knot_version() -> Option<&'static str> {
    Some(env!("KNOT_VERSION")).filter(|version| *version != "unknown")
}

/// Record the successful job, and enqueue the job requested while it ran.
/// `rebuilt` says whether it rebuilt the index from scratch, which records
/// this build's knot version (issue #51). `source_revision` is the source it
/// indexed (issue #57), and `vectors` where its vectors are (issue #89).
fn mark_indexed(
    state: &Arc<crate::models::AppState>,
    repo: &RepoEntry,
    rebuilt: bool,
    source_revision: Option<&str>,
    vectors: VectorsSeen,
) -> anyhow::Result<()> {
    let job = CompletedJob {
        clean_generation: repo.clean_generation,
        rebuilt_with: rebuilt.then(known_knot_version).flatten(),
        source_revision,
        vectors,
    };
    let pending = state
        .registry
        .lock()
        .map_err(|e| anyhow::anyhow!("Registry lock poisoned: {}", e))?
        .complete_job(&repo.id, job)?;
    crate::metrics::set_last_success(repo);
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

/// Whether `job` can pull the checkout of `repo`
/// ([`crate::git::checkout_defect`]). A `Clone` replaces it, whatever it is,
/// and a local source is mirrored again.
async fn has_checkout_to_pull(repo: &RepoEntry, job: &IndexJob) -> anyhow::Result<bool> {
    if matches!(job, IndexJob::Clone { .. }) || crate::local_sync::is_local_path(&repo.url) {
        return Ok(false);
    }
    let defect = crate::git::checkout_defect(repo).await?;
    if let Some(defect) = defect {
        tracing::warn!(
            "Worker: the checkout of '{}' cannot be pulled, {defect}: cloning it again",
            repo.id
        );
    }
    Ok(defect.is_none())
}

/// The plan of `job` when it rebuilds the index from scratch on the existing
/// checkout (issue #44): a `Pull` of a repository with a clean sync pending
/// and a checkout to rebuild from. Without a checkout the `Pull` falls back to
/// a fresh clone, as a sync's does, which rebuilds from scratch anyway; so
/// does a `Clone`. Refusing it would fail every later sync until the
/// repository is registered again.
fn clean_pass_plan(repo: &RepoEntry, job: &IndexJob, has_checkout: bool) -> Option<plan::JobPlan> {
    if repo.clean_generation.is_none() || !matches!(job, IndexJob::Pull { .. }) {
        return None;
    }
    clean_plan(repo, has_checkout).ok()
}

/// The plan of a clean pass of `repo` (issue #44), or why it cannot run.
pub(crate) fn clean_plan(repo: &RepoEntry, has_checkout: bool) -> Result<plan::JobPlan, String> {
    let is_local = crate::local_sync::is_local_path(&repo.url);
    plan::decide_clean_plan(has_checkout, is_local).ok_or_else(|| {
        format!(
            "a clean sync rebuilds the index on the existing checkout, and {} has none; \
             register the repository again to clone it",
            repo.local_path
        )
    })
}

/// Start a clean pass (issue #44), once the fetch has succeeded: delete the
/// repository's saved state, and index every file from an empty one, whatever
/// fails next. The checkout and `last_indexed` stay, so a job failing from
/// here on leaves the repository in `error` with its checkout, and its clean
/// sync pending for the next job. The knot version of the last rebuild is
/// forgotten first (issue #51).
///
/// The entities and points are left to knot's clean run (`clean = true`),
/// which keeps the edges other repositories hold into them through its wipe
/// (knot 1.25.0, #54), and fails before ingesting anything when that wipe
/// fails, as this pass must (#44). So are the `:Repository` node and its
/// `DEPENDS_ON` edges, which that run brings up to date: until then, and when
/// the pass is cut short, they tell which repositories to rebuild after this
/// one (issue #102).
fn start_clean_pass(
    state: &Arc<crate::models::AppState>,
    repo: &RepoEntry,
) -> anyhow::Result<knot::pipeline::state::IndexState> {
    forget_full_rebuild(state, repo)?;
    knot::pipeline::state::IndexState::discard(&repo.local_path)?;
    tracing::info!(
        "Worker: clean pass for '{}': saved state deleted, rebuilding the index from every file",
        repo.id
    );
    Ok(knot::pipeline::state::IndexState::default())
}

/// The error of a job that refuses to touch `repo`'s directory.
fn refusal(repo: &RepoEntry, reason: &str) -> anyhow::Error {
    anyhow::anyhow!("refusing to process '{}': {reason}", repo.id)
}

/// Whether `repo_id` is no longer registered: it was deleted while its job
/// ran. A registry that cannot be read counts as still holding it, so that
/// nothing is removed on a doubt.
fn deleted_meanwhile(state: &Arc<crate::models::AppState>, repo_id: &str) -> bool {
    let registered = state
        .registry
        .lock()
        .map_err(|e| anyhow::anyhow!("Registry lock poisoned: {e}"))
        .and_then(|registry| registry.is_registered(repo_id));
    match registered {
        Ok(registered) => !registered,
        Err(e) => {
            tracing::warn!("Worker: cannot tell whether '{repo_id}' is still registered: {e:#}");
            false
        }
    }
}

/// Remove what the job of a repository deleted while it ran has written
/// (issue #52). The DELETE cleaned up while the job was still writing, and
/// left the lock file to the job; both go now, under the lock, the lock file
/// last. `job_error` is how the job ended, if it failed.
async fn remove_deleted_repository(
    state: &Arc<crate::models::AppState>,
    repo: &RepoEntry,
    lock_path: &Path,
    job_error: Option<anyhow::Error>,
) {
    if let Some(e) = job_error {
        tracing::info!(
            "Worker: the job of '{}', deleted since, ended with: {e:#}",
            repo.id
        );
    }
    let mut removed = crate::cleanup::cleanup_repo_artifacts(
        state,
        &repo.id,
        Some(&repo.url),
        CleanupScope {
            databases: true,
            local_dir: true,
            progress: true,
        },
    )
    .await;
    if let Err(e) = std::fs::remove_file(lock_path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("Failed to remove lock file {}: {e}", lock_path.display());
        removed = false;
    }
    if removed {
        tracing::info!(
            "Worker: '{}' was deleted while its job ran: removed what it wrote",
            repo.id
        );
    } else {
        tracing::warn!(
            "Worker: '{}' was deleted while its job ran: part of what it wrote could not be removed",
            repo.id
        );
    }
}

#[derive(Debug)]
enum JobOutcome {
    Completed,
    /// The repository lock was busy. The job hasn't run yet.
    Deferred,
}

async fn process_repository(
    repo: &RepoEntry,
    state: &Arc<crate::models::AppState>,
    job: &IndexJob,
) -> anyhow::Result<JobOutcome> {
    // 0. Every step below may wipe the local directory (issues #34, #37).
    crate::models::validate_repo_dir(&state.workspace_dir, repo)
        .map_err(|reason| refusal(repo, &reason))?;

    // 1. Acquire exclusive file lock
    let lock_path = repo_lock_path(Path::new(&state.workspace_dir), &repo.id);
    let Some(_lock) = acquire_lock_or_requeue(state, repo, job, &lock_path).await? else {
        return Ok(JobOutcome::Deferred);
    };
    // A repository deleted before the lock was taken is not fetched at all.
    let result = if deleted_meanwhile(state, &repo.id) {
        Ok(())
    } else {
        run_locked_job(repo, state, job).await
    };
    // A repository deleted meanwhile is removed whatever the job's outcome:
    // its pipeline kept writing after the DELETE cleaned up (issue #52).
    if deleted_meanwhile(state, &repo.id) {
        remove_deleted_repository(state, repo, &lock_path, result.err()).await;
        return Ok(JobOutcome::Completed);
    }
    result.map(|()| JobOutcome::Completed)
}

/// The steps of a job that run under the repository lock.
async fn run_locked_job(
    repo: &RepoEntry,
    state: &Arc<crate::models::AppState>,
    job: &IndexJob,
) -> anyhow::Result<()> {
    // Again under the lock, which may have taken a while: the source may
    // have been moved into the repository's directory meanwhile (issue #37).
    crate::models::check_source_outside(&repo.url, Path::new(&repo.local_path))
        .map_err(|reason| refusal(repo, &reason))?;
    // Before the saved state is read or written (issue #105).
    crate::state_dir::remove_links(Path::new(&repo.local_path))?;

    // 2. Decide plan, check the source is reachable, and wipe artifacts if
    //    needed (under the lock, so no race with re-registration)
    //    A clean pass keeps the checkout and wipes only after its fetch.
    let is_local = crate::local_sync::is_local_path(&repo.url);
    let has_checkout = has_checkout_to_pull(repo, job).await?;
    let clean_pass = clean_pass_plan(repo, job, has_checkout);
    let clean = clean_pass.is_some();
    let job_plan = clean_pass.unwrap_or_else(|| decide_job_plan(job, has_checkout, is_local));
    tracing::info!(
        "Worker: job plan for '{}': {:?}, clean pass: {clean}",
        repo.id,
        job_plan
    );
    verify_source_before_wipe(repo, &job_plan).await?;
    let kept = kept_index_state(repo, &job_plan, &state.embed_model);
    let wiped = match &kept {
        Some(kept) => {
            if let Err(e) = remove_checkout(state, repo).await {
                put_back_kept_state(repo, kept);
                return Err(e);
            }
            false
        }
        None => wipe_before_action(state, repo, &job_plan, job).await?,
    };

    // 3. Execute the git phase (status was set to Cloning/Pulling by worker_loop)
    let source_revision = run_git_phase(repo, &job_plan.action).await;
    // Into the new checkout before indexing, so that a job failing from here
    // on leaves the next one an incremental run, as a failed sync does.
    if let Some(kept) = &kept {
        match &source_revision {
            Ok(_) => kept.save(&repo.local_path)?,
            Err(_) => put_back_kept_state(repo, kept),
        }
    }
    let source_revision = source_revision?;

    // 4. Mark Indexing
    let tracker = mark_indexing(state, repo)?;

    // 5. Build config and load IndexState
    let mut knot_cfg = build_knot_config(repo, state);
    knot_cfg.clean = clean;
    let mut index_state = if clean {
        start_clean_pass(state, repo)?
    } else {
        // Without a clean pass, a repository whose on-disk state was written
        // by another embedding model fails the job with an actionable error
        // instead of silently mixing vectors. For local repos the
        // LoadErrorFallback branch deletes the stale state so the next run
        // re-indexes fully — the correct recovery for a model switch.
        let loaded = load_index_state_with_recovery(
            &repo.local_path,
            is_local,
            &knot_cfg.embed_model,
            false,
        )?;
        log_state_source(&loaded.source, &repo.id);
        loaded.state
    };

    // 6. Run the indexing pipeline, and see whether it left vectors
    let entities =
        run_pipeline_with_progress(state, repo, tracker, &knot_cfg, &mut index_state).await?;
    let files = index_state.file_hashes.len();
    let vectors = crate::vector_check::vectors_after_job(state, &repo.id, files, entities).await;

    // 7. Mark Indexed. A clean pass deletes the index or fails the job, and a
    //    confirmed wipe leaves no index or saved state behind: either way the
    //    pipeline rebuilt the index from every file.
    let rebuilt = clean || wiped;
    mark_indexed(state, repo, rebuilt, source_revision.as_deref(), vectors)?;
    tracing::info!("Worker: job completed for '{}'", repo.id);
    Ok(())
}

fn spawn_progress_persister(
    state: &Arc<crate::models::AppState>,
    repo: RepoEntry,
    tracker: Arc<ProgressTracker>,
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
            crate::repo_gauges::global().set_progress(&repo, &stage, &snap);
            let signature = format!(
                "{:?}|{:.3}|{}|{}|{}|{}|{}|{}|{}",
                snap.stage,
                snap.percent_complete,
                snap.parsed_files,
                snap.total_files,
                snap.entities_ingested,
                snap.total_entities,
                snap.batches_ingested,
                snap.relationships_created,
                snap.total_relationships
            );
            if last_signature.as_deref() != Some(signature.as_str()) {
                let persisted = crate::progress_store::PersistedProgress::from_tracker(
                    &repo.id,
                    crate::models::RepoStatus::Indexing,
                    &snap,
                );
                if let Err(e) = crate::progress_store::write_snapshot(&workspace, &persisted) {
                    tracing::warn!(
                        "Worker: failed to persist progress snapshot for {}: {e:#}",
                        repo.id
                    );
                } else {
                    last_signature = Some(signature);
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        // The gauges keep the run's last state, which a run shorter than one
        // tick would otherwise never show.
        let snap = tracker.snapshot();
        let stage = crate::progress_store::format_stage(snap.stage);
        crate::repo_gauges::global().set_progress(&repo, &stage, &snap);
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

    /// A job whose repository is no longer registered (deleted since the
    /// worker took it, issue #52) fails before cloning anything, and leaves
    /// nothing of the repository behind.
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
        register_then_delete(&state, &repo);

        let result = process_repository(
            &repo,
            &state,
            &IndexJob::Clone {
                repo_id: "nonexistent".into(),
            },
        )
        .await;
        assert!(result.is_ok(), "{result:?}");
        assert!(!workspace.join("nonexistent").exists());
        assert!(!repo_lock_path(&workspace, "nonexistent").exists());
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
        state.job_tx.hold(&job);
        let claimed = claim_queued_job(&state, "repo-a", &job);
        assert!(matches!(claimed, Some(IndexJob::Pull { .. })));
        assert!(!state.job_tx.has_job_of("repo-a"), "issue #79");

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

    /// Issue #79: the job of a repository deleted since is no longer in this
    /// node's queue once the worker has dropped it, so it does not cover a
    /// request for the same id, registered again on another node.
    #[tokio::test]
    async fn test_worker_loop_takes_a_deleted_repos_job_out_of_the_queue() {
        let dir = TempDir::new().unwrap();
        let (state, rx) = create_test_state_with_rx(&dir.path().join("workspace")).await;
        state.job_tx.try_send(pull("unregistered")).unwrap();
        assert!(state.job_tx.has_job_of("unregistered"));
        let worker = tokio::spawn(worker_loop(rx, state.clone()));
        let taken = async {
            while state.job_tx.has_job_of("unregistered") {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), taken)
            .await
            .expect("the worker takes the job");
        worker.abort();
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
        assert!(state.job_tx.has_job_of("repo-r"), "it still covers a sync");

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
            queued_job: None,
            pending_job: None,
            clean_generation: None,
            last_full_rebuild_knot_version: None,
            source_revision: None,
            keep_index: false,
            vectors_seen_in: None,
            registration: None,
            last_run: None,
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
        let run = map
            .get("test-repo")
            .expect("tracker was not added to state.progress_trackers");
        let last_run = state.registry.get("test-repo").unwrap().last_run;
        assert_eq!(last_run, Some(run.id), "every node knows of it (#113)");
    }

    #[tokio::test]
    async fn test_spawn_progress_persister_writes_and_exits() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;

        let repo = make_test_repo(
            "progress-repo",
            &workspace.join("progress-repo"),
            RepoStatus::Indexing,
        );
        let tracker = Arc::new(ProgressTracker::new());
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let handle =
            spawn_progress_persister(&state, repo, tracker.clone(), cancel.clone()).unwrap();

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
            queued_job: None,
            pending_job: None,
            clean_generation: None,
            last_full_rebuild_knot_version: None,
            source_revision: None,
            keep_index: false,
            vectors_seen_in: None,
            registration: None,
            last_run: None,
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
            queued_job: None,
            pending_job: None,
            clean_generation: None,
            last_full_rebuild_knot_version: None,
            source_revision: None,
            keep_index: false,
            vectors_seen_in: None,
            registration: None,
            last_run: None,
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

    /// Neither the registration of a URL with credentials nor its job writes
    /// them to the log, which `/api/logs` serves.
    #[tokio::test]
    async fn test_url_credentials_are_not_logged() {
        use crate::handlers::extract::JsonBody;
        use crate::log_buffer::{LogCaptureLayer, LogStore};
        use tracing_subscriber::layer::SubscriberExt as _;

        let store = Arc::new(LogStore::new(100));
        let subscriber =
            tracing_subscriber::registry().with(LogCaptureLayer::new(Arc::clone(&store)));
        let _guard = tracing::subscriber::set_default(subscriber);
        let dir = TempDir::new().unwrap();
        let state = create_test_state(dir.path()).await;
        // Nothing listens on port 1.
        let body = crate::models::RegisterRepoRequest {
            url: "http://someone:FAKE@127.0.0.1:1/app.git".into(),
            auth_type: None,
            branch: "main".into(),
            webhook_secret: None,
        };
        crate::handlers::register_repo_handler(axum::extract::State(state.clone()), JsonBody(body))
            .await;
        let repo = state.registry.lock().unwrap().get("app").unwrap().clone();
        assert!(repo.url.contains("FAKE"), "git needs them");
        let failed = run_git_phase(&repo, &GitAction::FreshClone).await;
        assert!(failed.is_err());

        let lines = store.snapshot(None, None);
        for begins in ["Registered repository", "Worker: starting", "Cloning"] {
            let line = lines.iter().find(|line| line.message.starts_with(begins));
            let message = &line.expect(begins).message;
            assert!(
                message.contains("http://***@127.0.0.1:1/app.git"),
                "{message}"
            );
        }
        assert!(lines.iter().all(|line| !line.message.contains("FAKE")));
    }

    /// Issue #67: a job that fails while the registry file is empty cannot
    /// read whether its repository was ever indexed, so it wipes nothing,
    /// even for a repository that never was.
    #[tokio::test]
    async fn test_failure_over_an_unreadable_registry_keeps_the_dir() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;
        let local =
            Path::new(&crate::models::repo_local_path(&state.workspace_dir, "big")).to_path_buf();
        let repo = make_test_repo("big", &local, RepoStatus::Indexing);
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(local.join("partial"), b"x").unwrap();
        std::fs::write(workspace.join(crate::registry::REGISTRY_FILE), "").unwrap();

        handle_job_failure(&state, &repo, "test failure".into()).await;

        assert!(local.join("partial").exists(), "the local dir must be kept");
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
            queued_job: None,
            pending_job: None,
            clean_generation: None,
            last_full_rebuild_knot_version: None,
            source_revision: None,
            keep_index: false,
            vectors_seen_in: None,
            registration: None,
            last_run: None,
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
            .insert("gamma".into(), TrackedRun::start());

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
        use crate::handlers::extract::JsonBody;
        use crate::models::RegisterRepoRequest;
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
            JsonBody(mk_req(broken_url)),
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
            JsonBody(mk_req(&bare_url)),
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
            queued_job: None,
            pending_job: None,
            clean_generation: None,
            last_full_rebuild_knot_version: None,
            source_revision: None,
            keep_index: false,
            vectors_seen_in: None,
            registration: None,
            last_run: None,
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
        use crate::handlers::extract::JsonBody;
        use crate::models::RegisterRepoRequest;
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
            JsonBody(RegisterRepoRequest {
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

        let revision = run_git_phase(&repo, &GitAction::LocalSync).await.unwrap();

        assert!(mirror.join("a.py").is_file());
        // Issue #57: the job indexes the source the change check reads.
        assert_eq!(
            revision.unwrap(),
            crate::local_sync::source_fingerprint(
                &src.to_string_lossy(),
                &mirror.to_string_lossy()
            )
            .unwrap()
        );
    }

    /// Issue #57: a clone or a pull indexes the commit the remote's branch is
    /// at, as `git ls-remote` reads it.
    #[tokio::test]
    async fn test_git_phase_returns_the_remote_commit_it_checked_out() {
        let dir = TempDir::new().unwrap();
        let bare = create_bare_repo(dir.path());
        let mut repo = make_test_repo("rev", &dir.path().join("rev"), RepoStatus::Cloning);
        repo.url = bare;

        let cloned = run_git_phase(&repo, &GitAction::FreshClone).await.unwrap();
        assert_eq!(
            cloned,
            Some(crate::git::remote_revision(&repo).await.unwrap())
        );

        let seed = dir.path().join("seed");
        std::fs::write(seed.join("b.py"), "x = 1\n").unwrap();
        commit_and_push(&seed);
        let pulled = run_git_phase(&repo, &GitAction::Pull).await.unwrap();
        assert_ne!(pulled, cloned);
        assert_eq!(
            pulled,
            Some(crate::git::remote_revision(&repo).await.unwrap())
        );
    }

    /// Issue #52: the job of a repository deleted while it ran removes what
    /// it wrote, the local dir and the lock file the DELETE left included,
    /// even for a repository indexed before.
    #[tokio::test]
    async fn test_job_of_a_repository_deleted_meanwhile_removes_what_it_wrote() {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("worktree");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.py"), "def f():\n    return 1\n").unwrap();
        let workspace = dir.path().join("workspace");
        let state = create_test_state(&workspace).await;
        let local = PathBuf::from(crate::models::repo_local_path(&state.workspace_dir, "gone"));
        // Taken by the worker while registered, deleted since, with what
        // the job wrote in its local dir.
        let mut repo = make_test_repo("gone", &local, RepoStatus::Pulling);
        repo.url = src.to_string_lossy().into_owned();
        repo.last_indexed = Some("2026-12-01T00:00:00Z".into());
        register_then_delete(&state, &repo);
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(local.join("a.py"), "written by the job").unwrap();
        let lock_path = repo_lock_path(Path::new(&state.workspace_dir), "gone");

        let result = process_repository(&repo, &state, &pull("gone")).await;

        assert!(result.is_ok(), "{result:?}");
        assert!(!local.exists(), "the local dir the job wrote is removed");
        assert!(!lock_path.exists(), "the lock file is removed");
        assert!(src.join("a.py").exists(), "the source is left alone");
    }

    /// Issue #52: a registry that cannot be read is no proof of a delete,
    /// so the job removes nothing.
    #[tokio::test]
    async fn test_job_with_an_unreadable_registry_removes_nothing() {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("worktree");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.py"), "def f():\n    return 1\n").unwrap();
        let workspace = dir.path().join("workspace");
        let state = create_test_state(&workspace).await;
        let local = PathBuf::from(crate::models::repo_local_path(&state.workspace_dir, "kept"));
        let mut repo = make_test_repo("kept", &local, RepoStatus::Pulling);
        repo.url = src.to_string_lossy().into_owned();
        repo.last_indexed = Some("2026-12-01T00:00:00Z".into());
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();
        std::fs::write(
            workspace.join(crate::registry::REGISTRY_FILE),
            "{ truncated",
        )
        .unwrap();

        let result = process_repository(&repo, &state, &pull("kept")).await;

        assert!(result.is_err(), "the job cannot record its result");
        assert!(local.join("a.py").exists(), "the local dir is kept");
    }

    /// Register `repo`, then remove it as a DELETE does.
    fn register_then_delete(state: &Arc<crate::models::AppState>, repo: &RepoEntry) {
        let mut registry = state.registry.lock().unwrap();
        registry.add_or_replace(repo.clone()).unwrap();
        registry.remove(&repo.id).unwrap();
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

    async fn post_sync(state: &Arc<crate::models::AppState>, id: &str, clean: bool) {
        use crate::handlers::extract::{Path as UrlPath, Query};
        use axum::extract::State;
        let resp = crate::handlers::sync_repo_handler(
            State(state.clone()),
            UrlPath(id.to_string()),
            Query(crate::handlers::models::SyncParams { clean }),
        )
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

        post_sync(&state, "busy", false).await;
        post_sync(&state, "busy", false).await;
        assert!(job_rx.try_recv().is_err(), "nothing enqueued while running");
        let entry = registry_entry(&state, "busy");
        assert_eq!(entry.status, RepoStatus::Indexing);
        assert_eq!(entry.pending_job, Some(crate::models::JobKind::Pull));

        mark_indexed(&state, &repo, false, None, VectorsSeen::Unknown).unwrap();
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
        use crate::handlers::extract::JsonBody;
        use crate::models::RegisterRepoRequest;
        use axum::extract::State;

        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut job_rx) = create_test_state_with_rx(&workspace).await;
        let repo = seed_running_repo(&state, "moved");

        let resp = crate::handlers::repo::register_repo_handler(
            State(state.clone()),
            JsonBody(RegisterRepoRequest {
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

        mark_indexed(&state, &repo, false, None, VectorsSeen::Unknown).unwrap();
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

        post_sync(&state, "flaky", false).await;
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

    /// A panic of knot on the source of a repository ended the worker. It is
    /// the error of the job, whose progress is cleaned up as after any other.
    #[tokio::test]
    async fn test_a_panic_of_the_pipeline_is_the_error_of_its_job() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let state = create_test_state(&workspace).await;
        let repo = make_test_repo("alpha", &workspace.join("alpha"), RepoStatus::Indexing);
        let snapshot = crate::progress_store::snapshot_path(&workspace, "alpha");

        // Rust hands over a message with values in it as another type.
        for (message, panics) in [
            ("no such entity", (|| panic!("no such entity")) as fn()),
            ("no entity 7", || {
                panic!("no entity {}", std::hint::black_box(7))
            }),
        ] {
            let tracker = Arc::new(ProgressTracker::new());
            let pipeline = async {
                while !snapshot.exists() {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                panics();
                Ok(())
            };
            let result = with_progress(&state, &repo, Arc::clone(&tracker), pipeline).await;

            let error = result.unwrap_err().to_string();
            let expected = format!("knot panicked: {message} (");
            assert!(error.starts_with(&expected), "{error}");
            assert!(!snapshot.exists(), "its progress is over");
            assert_eq!(Arc::strong_count(&tracker), 1, "nothing persists it");
        }
    }

    /// Issue #134: lock contention puts the job back in the queue. Neither
    /// its count nor its duration belongs to an indexing attempt yet.
    #[tokio::test(start_paused = true)]
    async fn test_worker_does_not_count_a_deferred_job() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;
        let repo = make_test_repo("alpha", &workspace.join("alpha"), RepoStatus::Queued);
        state.registry.lock().unwrap().add_or_replace(repo).unwrap();
        let _held = acquire_file_lock(&repo_lock_path(&workspace, "alpha")).unwrap();
        state.job_tx.try_send(pull("alpha")).unwrap();
        rx.close(); // Drain just this attempt.

        let recorder = metrics_util::debugging::DebuggingRecorder::new();
        let _guard = metrics::set_default_local_recorder(&recorder);
        worker_loop(rx, state.clone()).await;

        assert_eq!(registry_entry(&state, "alpha").status, RepoStatus::Queued);
        let metrics = recorder.snapshotter().snapshot().into_hashmap();
        for key in metrics.keys() {
            assert!(
                !matches!(
                    key.key().name(),
                    "knot_indexing_jobs_total" | "knot_indexing_duration_seconds"
                ),
                "recorded {key:?} before the job ran"
            );
        }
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
        assert!(state.job_tx.has_job_of("alpha"), "it still covers a sync");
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

    /// Issue #127: a lock that cannot be taken, and is not held, fails the job
    /// with the reason. A job that waited for it meanwhile runs, and so fails.
    #[tokio::test(start_paused = true)]
    async fn test_a_lock_that_cannot_be_taken_fails_the_job() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        let (state, mut job_rx) = create_test_state_with_rx(&workspace).await;
        let repo = make_test_repo("alpha", &workspace.join("alpha"), RepoStatus::Cloning);
        let added = state.registry.lock().unwrap().add_or_replace(repo.clone());
        added.unwrap();
        let lock_path = repo_lock_path(&workspace, "alpha");
        std::fs::create_dir_all(&lock_path).unwrap();

        let error = process_repository(&repo, &state, &clone_job("alpha"))
            .await
            .unwrap_err();
        handle_job_failure(&state, &repo, format!("{error:#}")).await;

        let failed = registry_entry(&state, "alpha");
        assert_eq!(failed.status, RepoStatus::Error);
        let reason = failed.last_error.unwrap();
        assert!(reason.starts_with("cannot lock "), "{reason}");
        assert!(job_rx.try_recv().is_err(), "nothing to wait for");

        requeue_when_unlocked(state.job_tx.clone(), clone_job("alpha"), lock_path);
        let job = tokio::time::timeout(std::time::Duration::from_secs(5), job_rx.recv()).await;
        assert!(matches!(job, Ok(Some(IndexJob::Clone { .. }))));
    }

    /// A checkout of `bare_url` at `<workspace>/<id>`, indexed before, with a
    /// saved index state and a clean sync pending, its job claimed. Returns
    /// the entry and a marker inside its `.git`.
    fn seed_clean_pending(
        state: &Arc<crate::models::AppState>,
        id: &str,
        bare_url: &str,
    ) -> (RepoEntry, PathBuf) {
        let local = PathBuf::from(crate::models::repo_local_path(&state.workspace_dir, id));
        let clone = std::process::Command::new("git")
            .args(["clone", "-q", "-b", "main", bare_url])
            .arg(&local)
            .status()
            .unwrap();
        assert!(clone.success());
        let mut saved = knot::pipeline::state::IndexState::default();
        saved.file_hashes.insert("README.md".into(), "h1".into());
        saved.save(&local.to_string_lossy()).unwrap();
        let marker = local.join(".git").join("KEEP");
        std::fs::write(&marker, b"x").unwrap();
        let mut repo = make_test_repo(id, &local, RepoStatus::Pulling);
        repo.url = bare_url.into();
        repo.last_indexed = Some("2026-12-01T00:00:00Z".into());
        repo.clean_generation = Some(1);
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();
        (repo, marker)
    }

    fn pull(id: &str) -> IndexJob {
        IndexJob::Pull { repo_id: id.into() }
    }

    /// Commit every change of the working tree `seed` and push it to main.
    fn commit_and_push(seed: &Path) {
        for args in [
            &["add", "-A"][..],
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-qm",
                "c",
            ],
            &["push", "-q", "origin", "main"],
        ] {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(seed)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        }
    }

    /// Issue #44: a clean pass fetches the existing checkout, and only then
    /// deletes the saved state and the index. A delete that fails (no
    /// databases here) fails knot's run before it parses a file, which keeps
    /// the checkout and the pending clean sync, and records no rebuild (#51).
    #[tokio::test]
    async fn test_clean_pass_fetches_then_starts_from_no_state() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_bare_repo(dir.path());
        let workspace = dir.path().join("workspace");
        let state = create_test_state(&workspace).await;
        let (mut repo, marker) = seed_clean_pending(&state, "cleanok", &bare_url);
        repo.last_full_rebuild_knot_version = Some("0.0.0-seeded".into());
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();
        let seed = dir.path().join("seed");
        std::fs::write(seed.join("new.py"), "def fetched():\n    return 1\n").unwrap();
        commit_and_push(&seed);
        let local = Path::new(&repo.local_path);

        let error = process_repository(&repo, &state, &pull("cleanok"))
            .await
            .expect_err("a failed delete fails the job");
        let progress = state.progress_trackers.lock().unwrap()["cleanok"]
            .tracker
            .snapshot();
        assert_eq!(progress.total_files, 0, "nothing was to be parsed yet");
        assert!(local.join("new.py").exists(), "the checkout was fetched");
        assert!(
            !local.join(".knot").join("index_state.json").exists(),
            "the saved state was deleted after the fetch"
        );
        assert!(marker.exists(), "the checkout was not cloned again");

        handle_job_failure(&state, &repo, format!("{error:#}")).await;
        let entry = registry_entry(&state, "cleanok");
        assert_eq!(entry.status, RepoStatus::Error);
        assert_eq!(entry.clean_generation, Some(1), "the next job retries it");
        assert!(entry.last_indexed.is_some());
        assert_eq!(
            entry.last_full_rebuild_knot_version, None,
            "the pass forgot the last rebuild and recorded none"
        );
        assert!(marker.exists(), "the failure keeps the checkout");
    }

    /// Issue #44: a clean pass whose fetch fails, as for a deleted branch,
    /// deletes nothing, and its failure is a failed pull's.
    #[tokio::test]
    async fn test_clean_pass_whose_fetch_fails_deletes_nothing() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_bare_repo(dir.path());
        let workspace = dir.path().join("workspace");
        let state = create_test_state(&workspace).await;
        let (mut repo, marker) = seed_clean_pending(&state, "cleanfail", &bare_url);
        repo.branch = "deleted".into();
        let local = Path::new(&repo.local_path);

        let error = process_repository(&repo, &state, &pull("cleanfail"))
            .await
            .unwrap_err();
        assert!(local.join(".knot").join("index_state.json").exists());
        handle_job_failure(&state, &repo, format!("{error:#}")).await;

        let entry = registry_entry(&state, "cleanfail");
        assert_eq!(entry.status, RepoStatus::Error);
        assert_eq!(entry.clean_generation, Some(1));
        assert!(entry.last_indexed.is_some());
        assert!(marker.exists() && local.join("README.md").exists());
    }

    /// Issue #80: a sync after a re-registration to another URL failed reads
    /// that URL. While it does not answer, the job fails and the checkout and
    /// the index of the old one stay; once it does, it is cloned.
    #[tokio::test]
    async fn test_pull_of_another_urls_checkout_clones_the_registered_url() {
        let dir = TempDir::new().unwrap();
        let old_url = create_bare_repo(dir.path());
        let workspace = dir.path().join("workspace");
        let state = create_test_state(&workspace).await;
        let (mut repo, marker) = seed_clean_pending(&state, "moved", &old_url);
        repo.clean_generation = None;
        repo.url = "https://invalid.example/moved.git".into();
        let register = |repo: &RepoEntry| {
            let mut registry = state.registry.lock().unwrap();
            registry.add_or_replace(repo.clone()).unwrap();
        };
        register(&repo);
        let error = process_repository(&repo, &state, &pull("moved"))
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("unreachable"), "{error:#}");
        assert!(marker.exists());
        assert!(registry_entry(&state, "moved").last_indexed.is_some());

        let new_source = dir.path().join("new");
        std::fs::create_dir_all(&new_source).unwrap();
        repo.url = create_bare_repo(&new_source);
        register(&repo);
        // The test state has no databases, so the job fails after the clone.
        let _ = process_repository(&repo, &state, &pull("moved")).await;
        assert!(!marker.exists(), "the old checkout is replaced");
        assert_eq!(
            crate::git::checkout_defect(&repo).await.unwrap(),
            None,
            "by a clone of the registered URL"
        );
    }

    /// Issue #44: a pending clean sync of a remote repository whose checkout
    /// is gone does not fail every later job: the `Pull` falls back to a fresh
    /// clone, as a sync's does.
    #[tokio::test]
    async fn test_pending_clean_sync_without_a_checkout_clones_as_a_sync_does() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_bare_repo(dir.path());
        let workspace = dir.path().join("workspace");
        let state = create_test_state(&workspace).await;
        let local = PathBuf::from(crate::models::repo_local_path(
            &state.workspace_dir,
            "nockout",
        ));
        std::fs::create_dir_all(&local).unwrap();
        std::fs::write(local.join("KEEP.txt"), b"x").unwrap();
        let mut repo = make_test_repo("nockout", &local, RepoStatus::Pulling);
        repo.url = bare_url;
        repo.last_indexed = Some("2026-12-01T00:00:00Z".into());
        repo.clean_generation = Some(1);
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        assert!(clean_pass_plan(&repo, &pull("nockout"), false).is_none());
        let result = process_repository(&repo, &state, &pull("nockout")).await;
        if let Err(error) = &result {
            assert!(!format!("{error:#}").contains("has none"), "{error:#}");
        }
        assert!(
            local.join("README.md").exists(),
            "the repository was cloned"
        );
        assert!(!local.join("KEEP.txt").exists(), "the clone started afresh");
    }

    /// Issue #44: the job that resumes an interrupted job runs a pending clean
    /// pass again, rather than an incremental pull; a `Clone` is no clean
    /// pass, since it rebuilds from a new checkout anyway.
    #[test]
    fn test_recovery_job_resumes_a_pending_clean_pass() {
        let dir = TempDir::new().unwrap();
        let local = dir.path().join("resumed");
        std::fs::create_dir_all(local.join(".git")).unwrap();
        let mut repo = make_test_repo("resumed", &local, RepoStatus::Indexing);
        repo.clean_generation = Some(3);
        let job = crate::scheduler::recovery_job(&repo);
        assert!(matches!(job, IndexJob::Pull { .. }));
        assert!(clean_pass_plan(&repo, &job, true).is_some());
        let clone = IndexJob::Clone {
            repo_id: "resumed".into(),
        };
        assert!(clean_pass_plan(&repo, &clone, true).is_none());
        repo.clean_generation = None;
        assert!(clean_pass_plan(&repo, &job, true).is_none());
    }

    /// Issue #69: an interrupted job of a local source resumes as a `Pull`
    /// (a sync without wipe) when its mirror exists, although the mirror has
    /// no `.git`; without a mirror it starts from scratch.
    #[test]
    fn test_recovery_job_resumes_a_local_mirror_without_wipe() {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        let mirror = dir.path().join("ws").join("lib");
        let mut repo = make_test_repo("lib", &mirror, RepoStatus::Queued);
        repo.url = src.to_string_lossy().into_owned();

        let job = crate::scheduler::recovery_job(&repo);
        assert!(matches!(job, IndexJob::Clone { .. }), "{job:?}");

        std::fs::create_dir_all(&mirror).unwrap();
        let job = crate::scheduler::recovery_job(&repo);
        assert!(matches!(job, IndexJob::Pull { .. }), "{job:?}");
        assert_eq!(
            decide_job_plan(&job, false, true),
            plan::JobPlan {
                wipe_before: false,
                action: GitAction::LocalSync
            }
        );

        // A remote repository's directory without `.git` is no checkout.
        repo.url = "https://invalid.example/lib.git".into();
        let job = crate::scheduler::recovery_job(&repo);
        assert!(matches!(job, IndexJob::Clone { .. }), "{job:?}");
    }

    /// Issue #44: a successful job clears the clean sync it claimed; one
    /// requested while it ran stays, and runs as a clean pass after it.
    #[tokio::test]
    async fn test_clean_sync_during_a_clean_pass_runs_again_after_it() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        let (state, mut job_rx) = create_test_state_with_rx(&workspace).await;
        let mut repo = seed_running_repo(&state, "again");
        std::fs::create_dir_all(Path::new(&repo.local_path).join(".git")).unwrap();
        repo.clean_generation = Some(1);
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();

        post_sync(&state, "again", true).await;
        mark_indexed(&state, &repo, true, None, VectorsSeen::Unknown).unwrap();
        let job = job_rx.try_recv().expect("the clean pass after the job");
        assert_eq!(registry_entry(&state, "again").clean_generation, Some(2));

        assert!(claim_queued_job(&state, "again", &job).is_some());
        let claimed = registry_entry(&state, "again");
        assert!(clean_pass_plan(&claimed, &job, true).is_some());
        mark_indexed(&state, &claimed, true, None, VectorsSeen::Unknown).unwrap();
        let entry = registry_entry(&state, "again");
        assert_eq!(entry.clean_generation, None);
        assert_eq!(entry.status, RepoStatus::Indexed);
        assert_eq!(
            entry.last_full_rebuild_knot_version.as_deref(),
            Some(env!("KNOT_VERSION"))
        );
    }

    /// Issue #51: a wipe that starts forgets the version of the last
    /// rebuild, whether it completes or not; a plan that keeps the index
    /// leaves it alone.
    #[tokio::test]
    async fn test_wipe_before_action_forgets_the_last_rebuild() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        let state = create_test_state(&workspace).await;
        let mut repo = make_test_repo("rebuilt", &workspace.join("rebuilt"), RepoStatus::Cloning);
        repo.last_full_rebuild_knot_version = Some("1.0.0".into());
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();
        let job = IndexJob::Pull {
            repo_id: "rebuilt".into(),
        };

        let keep = decide_job_plan(&job, true, false);
        assert!(
            !wipe_before_action(&state, &repo, &keep, &job)
                .await
                .unwrap()
        );
        assert_eq!(
            registry_entry(&state, "rebuilt")
                .last_full_rebuild_knot_version
                .as_deref(),
            Some("1.0.0"),
            "an incremental pull keeps it"
        );

        // The test state's databases are unreachable, so the wipe is
        // incomplete: the job must not count as a rebuild.
        let wipe = decide_job_plan(&job, false, false);
        assert!(
            !wipe_before_action(&state, &repo, &wipe, &job)
                .await
                .unwrap()
        );
        assert_eq!(
            registry_entry(&state, "rebuilt").last_full_rebuild_knot_version,
            None
        );
    }

    /// Issue #51: a job whose registry cannot forget the last rebuild fails
    /// before it deletes anything.
    #[tokio::test]
    async fn test_wipe_before_action_deletes_nothing_when_it_cannot_forget() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        let state = create_test_state(&workspace).await;
        // Not in the registry, so the registry write fails.
        let repo = make_test_repo("unknown", &workspace.join("unknown"), RepoStatus::Cloning);
        std::fs::create_dir_all(workspace.join("unknown")).unwrap();
        let job = IndexJob::Clone {
            repo_id: "unknown".into(),
        };
        let wipe = decide_job_plan(&job, true, false);

        assert!(
            wipe_before_action(&state, &repo, &wipe, &job)
                .await
                .is_err()
        );
        assert!(workspace.join("unknown").exists(), "nothing was deleted");
    }

    /// Issue #51: a local directory that is not the repository's own is not
    /// removed, so the wipe is not confirmed.
    #[tokio::test]
    async fn test_cleanup_reports_a_local_dir_it_keeps() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("workspace");
        let state = create_test_state(&workspace).await;
        let only_dir = CleanupScope {
            databases: false,
            local_dir: true,
            progress: false,
        };
        std::fs::create_dir_all(workspace.join("mine")).unwrap();
        assert!(crate::cleanup::cleanup_repo_artifacts(&state, "mine", None, only_dir).await);
        assert!(!workspace.join("mine").exists());
        assert!(
            crate::cleanup::cleanup_repo_artifacts(&state, "absent", None, only_dir).await,
            "nothing to remove is removed"
        );
        assert!(!crate::cleanup::cleanup_repo_artifacts(&state, "..", None, only_dir).await);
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

    /// Issue #60: a repository indexed from `seed`, the working tree
    /// `create_bare_repo` makes on `main`, whose checkout `local` holds
    /// `files` and the saved state of a run cut short, re-registered as `url`
    /// and ready for its `Clone`.
    fn seed_switch(
        state: &Arc<crate::models::AppState>,
        url: &Path,
        files: &[&str],
    ) -> (RepoEntry, PathBuf) {
        let local = PathBuf::from(crate::models::repo_local_path(&state.workspace_dir, "seed"));
        std::fs::create_dir_all(&local).unwrap();
        for file in files {
            std::fs::write(local.join(file), b"old").unwrap();
        }
        let mut saved = knot::pipeline::state::IndexState {
            embed_model: Some(state.embed_model.clone()),
            unfinished_run: true,
            ..Default::default()
        };
        saved.file_hashes.insert("README.md".into(), "h1".into());
        saved.save(&local.to_string_lossy()).unwrap();
        let mut repo = make_test_repo("seed", &local, RepoStatus::Cloning);
        repo.url = url.to_string_lossy().into_owned();
        repo.keep_index = true;
        repo.last_indexed = Some("2026-12-01T00:00:00Z".into());
        repo.last_full_rebuild_knot_version = Some("0.0.0-seeded".into());
        state
            .registry
            .lock()
            .unwrap()
            .add_or_replace(repo.clone())
            .unwrap();
        (repo, local)
    }

    fn clone_job(id: &str) -> IndexJob {
        IndexJob::Clone { repo_id: id.into() }
    }

    /// The tracked files of the saved state in `local`, which must still say
    /// that the run before was cut short: the next one binds the references
    /// that run left behind (knot 1.33.1, issue #85).
    fn saved_files(local: &Path) -> Vec<String> {
        let saved =
            knot::pipeline::state::IndexState::load_for_indexer(&local.to_string_lossy(), "", true)
                .unwrap();
        assert!(saved.unfinished_run);
        saved.file_hashes.into_keys().collect()
    }

    /// Issue #60: re-registered as its working tree's `.git`, a mirrored
    /// repository is cloned afresh but keeps its index and saved state, so
    /// that the clone is indexed incrementally.
    #[tokio::test]
    async fn test_clone_of_a_working_tree_switched_to_its_git_keeps_the_index() {
        let dir = TempDir::new().unwrap();
        create_bare_repo(dir.path());
        let seed = dir.path().join("seed");
        std::fs::write(seed.join("wip.py"), "def wip():\n    return 1\n").unwrap();
        let state = create_test_state(&dir.path().join("workspace")).await;
        let (repo, local) = seed_switch(&state, &seed.join(".git"), &["README.md", "wip.py"]);

        let _ = process_repository(&repo, &state, &clone_job("seed")).await;

        assert!(local.join(".git").exists(), "the .git was cloned");
        assert!(local.join("README.md").exists());
        assert!(
            !local.join("wip.py").exists(),
            "the clone holds the commit, not the mirrored edits"
        );
        assert_eq!(
            saved_files(&local),
            ["README.md"],
            "the saved state is kept"
        );
        let entry = registry_entry(&state, "seed");
        assert!(entry.last_indexed.is_some(), "the index was not wiped");
        assert_eq!(
            entry.last_full_rebuild_knot_version.as_deref(),
            Some("0.0.0-seeded"),
            "the last rebuild is not forgotten"
        );
    }

    /// Issue #60: the switch back, from the `.git` to its working tree,
    /// mirrors the tree afresh and keeps the index too.
    #[tokio::test]
    async fn test_clone_of_a_git_dir_switched_to_its_working_tree_keeps_the_index() {
        let dir = TempDir::new().unwrap();
        create_bare_repo(dir.path());
        let seed = dir.path().join("seed");
        std::fs::write(seed.join("wip.py"), "def wip():\n    return 1\n").unwrap();
        let state = create_test_state(&dir.path().join("workspace")).await;
        let (repo, local) = seed_switch(&state, &seed, &["README.md", "STALE.txt"]);
        std::fs::create_dir_all(local.join(".git")).unwrap();

        let _ = process_repository(&repo, &state, &clone_job("seed")).await;

        assert!(!local.join(".git").exists(), "the clone's .git is gone");
        assert!(
            local.join("wip.py").exists(),
            "the working tree is mirrored"
        );
        assert!(!local.join("STALE.txt").exists());
        assert_eq!(
            saved_files(&local),
            ["README.md"],
            "the saved state is kept"
        );
        assert!(registry_entry(&state, "seed").last_indexed.is_some());
    }

    /// Issue #60: without a saved state to keep, the `Clone` of a switch
    /// rebuilds the index from scratch, as any other `Clone` does.
    #[tokio::test]
    async fn test_clone_of_a_switch_without_a_saved_state_rebuilds() {
        let dir = TempDir::new().unwrap();
        create_bare_repo(dir.path());
        let state = create_test_state(&dir.path().join("workspace")).await;
        let (repo, local) = seed_switch(&state, &dir.path().join("seed/.git"), &["README.md"]);
        knot::pipeline::state::IndexState::discard(&local.to_string_lossy()).unwrap();

        let _ = process_repository(&repo, &state, &clone_job("seed")).await;

        assert!(local.join(".git").exists());
        let entry = registry_entry(&state, "seed");
        assert_eq!(entry.last_indexed, None, "the index was wiped");
        assert_eq!(entry.last_full_rebuild_knot_version, None);
    }

    /// Issue #105: the link to another repository's state that an earlier
    /// version left in a checkout is not followed: the job of a switch finds
    /// no state to keep.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_job_does_not_follow_a_link_to_a_saved_state() {
        let dir = TempDir::new().unwrap();
        create_bare_repo(dir.path());
        let state = create_test_state(&dir.path().join("workspace")).await;
        let (repo, local) = seed_switch(&state, &dir.path().join("seed/.git"), &["README.md"]);
        let other = dir.path().join("workspace").join("other-state");
        std::fs::rename(local.join(".knot"), &other).unwrap();
        std::os::unix::fs::symlink(&other, local.join(".knot")).unwrap();
        let saved = std::fs::read(other.join("index_state.json")).unwrap();

        let _ = process_repository(&repo, &state, &clone_job("seed")).await;

        assert_eq!(registry_entry(&state, "seed").last_indexed, None);
        assert!(local.join(".git").exists());
        assert_eq!(
            std::fs::read(other.join("index_state.json")).unwrap(),
            saved
        );
    }

    /// Issue #60: only a plan that wipes the index before a fresh clone or
    /// mirror keeps it, after a switch, and only an index it can resume from.
    #[tokio::test]
    async fn test_kept_index_state_needs_an_index_to_resume() {
        let dir = TempDir::new().unwrap();
        let state = create_test_state(&dir.path().join("workspace")).await;
        let (repo, _) = seed_switch(&state, &dir.path().join("seed/.git"), &[]);
        let model = state.embed_model.as_str();
        let clone = decide_job_plan(&clone_job("seed"), true, false);
        let sync_cloning = decide_job_plan(&pull("seed"), false, false);
        let sync = decide_job_plan(&pull("seed"), true, false);
        assert!(kept_index_state(&repo, &clone, model).is_some());
        assert!(kept_index_state(&repo, &sync_cloning, model).is_some());
        assert!(kept_index_state(&repo, &sync, model).is_none());
        let mut not_switched = repo.clone();
        not_switched.keep_index = false;
        let mut never_indexed = repo.clone();
        never_indexed.last_indexed = None;
        let mut clean_pending = repo.clone();
        clean_pending.clean_generation = Some(1);
        for variant in [not_switched, never_indexed, clean_pending] {
            assert!(kept_index_state(&variant, &clone, model).is_none());
        }
        assert!(
            kept_index_state(&repo, &clone, "AnotherModel").is_none(),
            "a state saved for another model is not resumed"
        );
    }

    /// Issue #60: when the mirror of a switch fails, the kept state goes back
    /// into the directory, so that the sync retrying it resumes the index.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_switch_whose_mirror_fails_keeps_the_saved_state() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        create_bare_repo(dir.path());
        let seed = dir.path().join("seed");
        let state = create_test_state(&dir.path().join("workspace")).await;
        let (repo, local) = seed_switch(&state, &seed, &["README.md"]);
        std::fs::set_permissions(&seed, std::fs::Permissions::from_mode(0o000)).unwrap();
        let readable = std::fs::read_dir(&seed).is_ok();

        let result = process_repository(&repo, &state, &clone_job("seed")).await;
        std::fs::set_permissions(&seed, std::fs::Permissions::from_mode(0o755)).unwrap();
        if readable {
            eprintln!("skipped: run as root, nothing is unreadable");
            return;
        }

        let error = result.unwrap_err();
        assert!(
            format!("{error:#}").contains("Cannot read source directory"),
            "{error:#}"
        );
        assert_eq!(
            saved_files(&local),
            ["README.md"],
            "the saved state is back"
        );
        assert!(registry_entry(&state, "seed").last_indexed.is_some());
    }

    /// Issue #60: after a switch to a `.git` whose clone failed, the sync
    /// that clones it keeps the index, as the switch's `Clone` would have.
    #[tokio::test]
    async fn test_sync_retrying_a_failed_switch_keeps_the_index() {
        let dir = TempDir::new().unwrap();
        create_bare_repo(dir.path());
        let state = create_test_state(&dir.path().join("workspace")).await;
        let (repo, local) = seed_switch(&state, &dir.path().join("seed/.git"), &[]);

        let _ = process_repository(&repo, &state, &pull("seed")).await;

        assert!(local.join(".git").exists(), "the sync cloned the .git");
        assert_eq!(
            saved_files(&local),
            ["README.md"],
            "the saved state is kept"
        );
        let entry = registry_entry(&state, "seed");
        assert!(entry.last_indexed.is_some(), "the index was not wiped");
        assert_eq!(
            entry.last_full_rebuild_knot_version.as_deref(),
            Some("0.0.0-seeded")
        );
    }
}
