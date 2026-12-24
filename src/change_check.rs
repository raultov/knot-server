//! Change-based scheduling (issue #57). Every
//! `KNOT_SERVER_CHANGE_CHECK_INTERVAL_SECS`, the source of each idle
//! `indexed` repository is compared with the one its last successful job
//! indexed (`RepoEntry::source_revision`), and a sync is enqueued only for the
//! repositories whose source changed: a git remote's tracked commit, read with
//! `git ls-remote`, or a fingerprint of a local source's mirrored files. A
//! source that cannot be read is left to the scheduler's age rule. The next
//! check starts an interval after the previous one ends.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;

use crate::jobs::{JobOutcome, request_job};
use crate::locking::{is_lock_held, repo_lock_path};
use crate::models::{AppState, JobKind, RepoEntry, RepoStatus};
use crate::scheduler::Pacer;

/// How many sources are read at once.
const CHECK_CONCURRENCY: usize = 4;

pub async fn change_check_loop(state: Arc<AppState>, interval_secs: u64) {
    let mut pacer = Pacer::new(Duration::from_secs(interval_secs));
    let mut unreadable = HashSet::new();
    loop {
        pacer.wait().await;
        run_change_check(&state, &mut unreadable).await;
        // Unreachable remotes can make a pass outlast the interval: the next
        // one still waits a full interval.
        pacer.restart();
    }
}

/// One pass. `unreadable` carries the repositories whose source could not be
/// read on the previous pass, so that a failure is logged when it starts and
/// when it ends, not on every pass. Returns the number of syncs enqueued.
#[tracing::instrument(
    name = "change_check",
    skip_all,
    fields(
        otel.kind = "internal",
        repos_checked = tracing::field::Empty,
        jobs_enqueued = tracing::field::Empty,
    )
)]
pub(crate) async fn run_change_check(
    state: &Arc<AppState>,
    unreadable: &mut HashSet<String>,
) -> u64 {
    let repos = {
        let mut registry = state.registry.lock().unwrap();
        registry.list().to_vec()
    };
    let workspace = Path::new(&state.workspace_dir);
    let idle: Vec<RepoEntry> = repos
        .into_iter()
        .filter(|r| is_idle(r, workspace))
        .collect();
    let checked = idle.len() as u64;
    unreadable.retain(|id| idle.iter().any(|repo| &repo.id == id));
    let revisions: Vec<(RepoEntry, anyhow::Result<String>)> = futures_util::stream::iter(idle)
        .map(read_revision)
        .buffer_unordered(CHECK_CONCURRENCY)
        .collect()
        .await;

    let mut enqueued = 0;
    for (repo, revision) in revisions {
        let current = match revision {
            Ok(current) => {
                if unreadable.remove(&repo.id) {
                    tracing::info!(
                        "Change check: the source of '{}' is readable again",
                        repo.id
                    );
                }
                current
            }
            Err(e) => {
                if unreadable.insert(repo.id.clone()) {
                    tracing::warn!(
                        "Change check: cannot read the source of '{}', left to the age rule: {e:#}",
                        repo.id
                    );
                }
                continue;
            }
        };
        if recorded_revision(&repo).await.as_deref() == Some(current.as_str())
            || !still_changed(state, &repo.id, &current, workspace)
        {
            continue;
        }
        tracing::info!(
            "Change check: the source of '{}' changed since its last sync, enqueuing Pull",
            repo.id
        );
        match request_job(state, &repo.id, JobKind::Pull) {
            JobOutcome::Enqueued => enqueued += 1,
            JobOutcome::QueueFull => tracing::warn!(
                "Change check: the job queue is full, '{}' is checked again on the next pass",
                repo.id
            ),
            _ => {}
        }
    }

    let span = tracing::Span::current();
    span.record("repos_checked", checked);
    span.record("jobs_enqueued", enqueued);
    enqueued
}

/// The revision `repo`'s last successful job indexed. A git repository whose
/// job ran on a version that did not record it, or whose entry an older node
/// rewrote, is at its checkout's commit: an `indexed` repository's index is
/// built from it. A local source has no such fallback.
async fn recorded_revision(repo: &RepoEntry) -> Option<String> {
    if repo.source_revision.is_some() || crate::local_sync::is_local_path(&repo.url) {
        return repo.source_revision.clone();
    }
    crate::git::checkout_revision(&repo.local_path).await.ok()
}

/// Whether `id` is still idle and not yet at `current`, read again from the
/// registry: a job may have ended, or started, while the sources were read.
fn still_changed(state: &AppState, id: &str, current: &str, workspace: &Path) -> bool {
    let entry = state.registry.lock().unwrap().get(id).cloned();
    entry.is_some_and(|entry| {
        entry.source_revision.as_deref() != Some(current) && is_idle(&entry, workspace)
    })
}

/// Whether `repo` is indexed with nothing queued, pending or running: a
/// repository with a job ahead gets its source's changes from that job.
pub(crate) fn is_idle(repo: &RepoEntry, workspace: &Path) -> bool {
    repo.status == RepoStatus::Indexed
        && repo.pending_job.is_none()
        && repo.clean_generation.is_none()
        && !is_lock_held(&repo_lock_path(workspace, &repo.id))
}

async fn read_revision(repo: RepoEntry) -> (RepoEntry, anyhow::Result<String>) {
    let revision = current_revision(&repo).await;
    (repo, revision)
}

/// The revision a job would index now: the fingerprint of a local source, or
/// the commit the remote's tracked branch or tag is at.
async fn current_revision(repo: &RepoEntry) -> anyhow::Result<String> {
    if crate::local_sync::is_local_path(&repo.url) {
        let src = crate::local_sync::mirror_source(&repo.url);
        let dst = repo.local_path.clone();
        tokio::task::spawn_blocking(move || crate::local_sync::source_fingerprint(&src, &dst))
            .await?
    } else {
        crate::git::remote_revision(repo).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::tests_common::{
        create_test_state_with_capacity, create_test_state_with_rx, make_test_repo,
    };
    use crate::models::IndexJob;
    use std::process::Command;
    use tempfile::TempDir;

    fn git(cwd: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap()
            .status;
        assert!(status.success(), "git {args:?}");
    }

    fn add(state: &Arc<AppState>, repo: RepoEntry) {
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

    /// An `indexed` repository mirroring the local source `<dir>/<id>-src`,
    /// recorded at the source's current fingerprint.
    fn local_repo(dir: &Path, workspace: &Path, id: &str) -> RepoEntry {
        let src = dir.join(format!("{id}-src"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.py"), "x = 1\n").unwrap();
        let mut repo = make_test_repo(id, &workspace.join(id), RepoStatus::Indexed);
        repo.url = src.to_string_lossy().into_owned();
        repo.source_revision =
            Some(crate::local_sync::source_fingerprint(&repo.url, &repo.local_path).unwrap());
        repo
    }

    /// Issue #57: an unchanged source enqueues nothing, an edited one a Pull,
    /// and a repository whose revision is unknown is synced to learn it.
    #[tokio::test]
    async fn test_only_a_changed_local_source_is_synced() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;
        let same = local_repo(dir.path(), &workspace, "same");
        let edited = local_repo(dir.path(), &workspace, "edited");
        let mut unknown = local_repo(dir.path(), &workspace, "unknown");
        unknown.source_revision = None;
        std::fs::write(Path::new(&edited.url).join("a.py"), "x = 22\n").unwrap();
        for repo in [same, edited, unknown] {
            add(&state, repo);
        }

        let mut unreadable = HashSet::new();
        assert_eq!(run_change_check(&state, &mut unreadable).await, 2);
        let mut synced = Vec::new();
        while let Ok(job) = rx.try_recv() {
            match job {
                IndexJob::Pull { repo_id } => synced.push(repo_id),
                other => panic!("expected a Pull, got {other:?}"),
            }
        }
        synced.sort();
        assert_eq!(synced, ["edited", "unknown"]);
        assert_eq!(status_of(&state, "edited"), RepoStatus::Queued);
        assert_eq!(status_of(&state, "same"), RepoStatus::Indexed);
    }

    /// A repository with a job queued, pending or running is not checked:
    /// that job picks the change up.
    #[tokio::test]
    async fn test_a_busy_repository_is_not_checked() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;
        let mut running = local_repo(dir.path(), &workspace, "running");
        running.status = RepoStatus::Indexing;
        let mut pending = local_repo(dir.path(), &workspace, "pending");
        pending.pending_job = Some(JobKind::Pull);
        let mut clean = local_repo(dir.path(), &workspace, "clean");
        clean.clean_generation = Some(1);
        let locked = local_repo(dir.path(), &workspace, "locked");
        let _held =
            crate::locking::acquire_file_lock(&repo_lock_path(&workspace, "locked")).unwrap();
        let mut failed = local_repo(dir.path(), &workspace, "failed");
        failed.status = RepoStatus::Error;
        for repo in [running, pending, clean, locked, failed] {
            std::fs::write(Path::new(&repo.url).join("b.py"), "").unwrap();
            add(&state, repo);
        }

        assert_eq!(run_change_check(&state, &mut HashSet::new()).await, 0);
        assert!(rx.try_recv().is_err());
    }

    /// A git source is synced when its branch moves; one that cannot be read
    /// is left alone, and remembered so that its failure is logged once.
    #[tokio::test]
    async fn test_git_source_is_synced_when_its_branch_moves() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;
        let seed = dir.path().join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        git(&seed, &["init", "-q", "-b", "main"]);
        std::fs::write(seed.join("a.py"), "x = 1\n").unwrap();
        git(&seed, &["add", "-A"]);
        git(&seed, &["commit", "-qm", "c1"]);
        let bare = dir.path().join("remote.git");
        git(dir.path(), &["clone", "-q", "--bare", "seed", "remote.git"]);
        let mut repo = make_test_repo("remote", &workspace.join("remote"), RepoStatus::Indexed);
        repo.url = bare.to_string_lossy().into_owned();
        repo.source_revision = Some(crate::git::remote_revision(&repo).await.unwrap());
        add(&state, repo.clone());
        let mut gone = make_test_repo("gone", &workspace.join("gone"), RepoStatus::Indexed);
        gone.url = dir
            .path()
            .join("missing.git")
            .to_string_lossy()
            .into_owned();
        add(&state, gone);

        let mut unreadable = HashSet::new();
        assert_eq!(run_change_check(&state, &mut unreadable).await, 0);
        assert!(rx.try_recv().is_err());
        assert_eq!(unreadable, HashSet::from(["gone".to_string()]));
        assert_eq!(status_of(&state, "gone"), RepoStatus::Indexed);

        std::fs::write(seed.join("b.py"), "").unwrap();
        git(&seed, &["add", "-A"]);
        git(&seed, &["commit", "-qm", "c2"]);
        git(&seed, &["push", "-q", &repo.url, "main"]);
        assert_eq!(run_change_check(&state, &mut unreadable).await, 1);
        assert!(matches!(rx.try_recv(), Ok(IndexJob::Pull { repo_id }) if repo_id == "remote"));
    }

    /// A git repository whose revision is unknown (indexed by 0.18.0, or its
    /// entry rewritten by an older node) is at its checkout's commit: only a
    /// move of the remote's branch syncs it.
    #[tokio::test]
    async fn test_git_source_without_a_recorded_revision_uses_its_checkout() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_rx(&workspace).await;
        let seed = dir.path().join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        git(&seed, &["init", "-q", "-b", "main"]);
        std::fs::write(seed.join("a.py"), "x = 1\n").unwrap();
        git(&seed, &["add", "-A"]);
        git(&seed, &["commit", "-qm", "c1"]);
        git(dir.path(), &["clone", "-q", "--bare", "seed", "remote.git"]);
        let mut repo = make_test_repo("legacy", &workspace.join("legacy"), RepoStatus::Indexed);
        repo.url = dir.path().join("remote.git").to_string_lossy().into_owned();
        crate::git::run_git_clone(&repo).await.unwrap();
        add(&state, repo.clone());

        assert_eq!(run_change_check(&state, &mut HashSet::new()).await, 0);
        assert!(rx.try_recv().is_err());

        std::fs::write(seed.join("b.py"), "").unwrap();
        git(&seed, &["add", "-A"]);
        git(&seed, &["commit", "-qm", "c2"]);
        git(&seed, &["push", "-q", &repo.url, "main"]);
        assert_eq!(run_change_check(&state, &mut HashSet::new()).await, 1);
        assert!(rx.try_recv().is_ok());
    }

    /// A full queue leaves the repository `indexed`, so that the next pass
    /// sees the change again.
    #[tokio::test]
    async fn test_a_full_queue_leaves_the_change_for_the_next_pass() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let (state, mut rx) = create_test_state_with_capacity(&workspace, 1).await;
        for id in ["one", "two"] {
            let mut repo = local_repo(dir.path(), &workspace, id);
            repo.source_revision = None;
            add(&state, repo);
        }

        assert_eq!(run_change_check(&state, &mut HashSet::new()).await, 1);
        let statuses = [status_of(&state, "one"), status_of(&state, "two")];
        assert!(statuses.contains(&RepoStatus::Queued), "{statuses:?}");
        assert!(statuses.contains(&RepoStatus::Indexed), "{statuses:?}");
        rx.try_recv().unwrap();
        assert_eq!(run_change_check(&state, &mut HashSet::new()).await, 1);
    }
}
