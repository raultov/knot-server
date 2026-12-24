//! Vectors gone from Qdrant (issue #89). A Qdrant that lost its data (its
//! volume recreated, an older snapshot restored) leaves every repository
//! `indexed` and semantic search with nothing to find. At startup and every
//! `KNOT_SERVER_POLL_INTERVAL_SECS`, each idle `indexed` repository is looked
//! up in the server's collection. One that had vectors there
//! (`RepoEntry::vectors_seen_in`) and has none now is synced, which indexes
//! every file again (knot#199): one repository at a time per node, and only
//! while the job queue keeps room for another request. The other repositories
//! without vectors are only logged.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use knot::db::vector::VectorSearchExt as _;

use crate::change_check::is_idle;
use crate::jobs::{JobOutcome, request_job};
use crate::models::{AppState, JobKind, RepoEntry, VectorLocation};
use crate::registry::VectorsSeen;
use crate::scheduler::Pacer;

/// How many repositories are looked up at once.
const PROBE_CONCURRENCY: usize = 4;

/// How long Qdrant has to answer for a repository.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// How often the next sync is tried while repositories wait for theirs.
const REPAIR_INTERVAL: Duration = Duration::from_secs(30);

/// The free slots of the job queue a sync requested here needs: its own, and
/// one it leaves to a manual sync or a webhook.
const REPAIR_SLOTS: usize = 2;

/// How many times, and how often, a job that indexed entities looks for their
/// vectors.
const SETTLE_TRIES: u32 = 20;
const SETTLE_PAUSE: Duration = Duration::from_millis(100);

/// What a look at a repository's vectors says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Finding {
    /// Qdrant did not answer.
    Unknown,
    /// The server's collection has vectors of it.
    Held,
    /// It had vectors there, and has none now: a sync brings them back.
    Lost,
    /// It has none there, but had some in another collection, or of another
    /// model: building it here is the operator's choice, or the age rule's.
    Elsewhere,
    /// It has none, and none are recorded: there may never have been any.
    Unrecorded,
}

/// `held`: whether the server's collection, `here`, has vectors of the
/// repository, `None` when unknown. `recorded`: where it was last seen with
/// some.
fn judge(held: Option<bool>, recorded: Option<&VectorLocation>, here: &VectorLocation) -> Finding {
    match (held, recorded) {
        (None, _) => Finding::Unknown,
        (Some(true), _) => Finding::Held,
        (Some(false), Some(location)) if location == here => Finding::Lost,
        (Some(false), Some(_)) => Finding::Elsewhere,
        (Some(false), None) => Finding::Unrecorded,
    }
}

pub async fn vector_check_loop(state: Arc<AppState>, interval_secs: u64) {
    let mut pacer = Pacer::new(Duration::from_secs(interval_secs));
    let mut check = VectorCheck::default();
    loop {
        let due = if check.lost.is_empty() {
            pacer.wait().await;
            true
        } else {
            tokio::time::timeout(REPAIR_INTERVAL, pacer.wait())
                .await
                .is_ok()
        };
        if due {
            check.run(&state).await;
            // A Qdrant slow to answer can make a pass outlast the interval:
            // the next one still waits a full interval.
            pacer.restart();
        }
        check.repair_next(&state).await;
    }
}

/// What the check keeps from one pass to the next.
#[derive(Default)]
struct VectorCheck {
    /// The finding last logged for each repository, so that it is logged once.
    logged: HashMap<String, Finding>,
    /// The repositories whose vectors are gone, as they were read then, until
    /// their sync is requested.
    lost: VecDeque<RepoEntry>,
    /// The repository this node last requested a sync of.
    repairing: Option<String>,
}

impl VectorCheck {
    /// One pass: look up every idle `indexed` repository.
    #[tracing::instrument(
        name = "vector_check",
        skip_all,
        fields(
            otel.kind = "internal",
            repos_checked = tracing::field::Empty,
            repos_lost = tracing::field::Empty,
        )
    )]
    async fn run(&mut self, state: &Arc<AppState>) {
        let repos = {
            let mut registry = state.registry.lock().unwrap();
            registry.list().to_vec()
        };
        self.logged
            .retain(|id, _| repos.iter().any(|repo| &repo.id == id));
        let workspace = Path::new(&state.workspace_dir);
        let looks: Vec<_> = repos
            .into_iter()
            .filter(|repo| is_idle(repo, workspace))
            .map(|repo| look_up(Arc::clone(state), repo))
            .collect();
        let checked = looks.len() as u64;
        let found: Vec<(RepoEntry, anyhow::Result<bool>)> = futures_util::stream::iter(looks)
            .buffered(PROBE_CONCURRENCY)
            .collect()
            .await;
        self.settle(state, found);

        let span = tracing::Span::current();
        span.record("repos_checked", checked);
        span.record("repos_lost", self.lost.len() as u64);
    }

    /// Record the vectors a pass has seen, log what is new, and keep the
    /// repositories to sync.
    fn settle(&mut self, state: &AppState, found: Vec<(RepoEntry, anyhow::Result<bool>)>) {
        let here = state.vector_location();
        let mut seen = Vec::new();
        let mut errors = Vec::new();
        let mut newly_lost = 0;
        self.lost.clear();
        for (repo, held) in found {
            let held = held.map_err(|e| errors.push(e)).ok();
            let recorded = repo.vectors_seen_in.as_ref();
            let finding = judge(held, recorded, &here);
            let is_new = self.log(&repo, finding, &here);
            match finding {
                Finding::Held if recorded != Some(&here) => seen.push(repo),
                Finding::Lost => {
                    newly_lost += usize::from(is_new);
                    self.lost.push_back(repo);
                }
                _ => {}
            }
        }
        if let Some(e) = errors.first() {
            tracing::warn!(
                "Vector check: Qdrant did not say whether it has the vectors of {} \
                 repository(ies), checked again on the next pass: {e:#}",
                errors.len()
            );
        }
        if !seen.is_empty() {
            record(state, &seen, &here);
        }
        if newly_lost > 0 {
            log_plan(state, newly_lost);
        }
    }

    /// Log `finding`, unless it was the last one logged for `repo`. Returns
    /// whether it was logged.
    fn log(&mut self, repo: &RepoEntry, finding: Finding, here: &VectorLocation) -> bool {
        match finding {
            Finding::Unknown => return false,
            Finding::Held => {
                self.logged.remove(&repo.id);
                return false;
            }
            Finding::Lost | Finding::Elsewhere | Finding::Unrecorded => {}
        }
        if self.logged.insert(repo.id.clone(), finding) == Some(finding) {
            return false;
        }
        tracing::warn!("Vector check: {}", describe(repo, here));
        true
    }

    /// Request the sync of the next repository waiting for it, if there is
    /// room for it. Qdrant is asked again first: with it down, each sync
    /// would fail and leave its repository in `error`.
    async fn repair_next(&mut self, state: &Arc<AppState>) {
        while self.has_room(state)
            && let Some(repo) = self.lost.front()
        {
            let held = holds_vectors(state, &repo.id).await.ok();
            if !self.admit(state, held) {
                break;
            }
        }
    }

    /// Request the sync of the first repository waiting, unless Qdrant has
    /// its vectors again (`held`) or it is no longer as it was read. Returns
    /// whether to go on with the next one.
    fn admit(&mut self, state: &AppState, held: Option<bool>) -> bool {
        // The queue may have filled while Qdrant answered.
        if held.is_none() || !self.has_room(state) {
            return false;
        }
        let Some(repo) = self.lost.pop_front() else {
            return false;
        };
        if held == Some(true) || !is_unchanged(state, &repo) {
            return true;
        }
        match request_job(state, &repo.id, JobKind::Pull) {
            JobOutcome::Enqueued => {
                tracing::info!(
                    "Vector check: enqueuing Pull for '{}' to index its vectors again, {} more \
                     repository(ies) waiting",
                    repo.id,
                    self.lost.len()
                );
                self.repairing = Some(repo.id);
                false
            }
            JobOutcome::QueueFull => {
                self.lost.push_front(repo);
                false
            }
            JobOutcome::Failed(e) => {
                tracing::warn!("Vector check: cannot sync '{}': {e}", repo.id);
                true
            }
            JobOutcome::AlreadyQueued | JobOutcome::Deferred { .. } | JobOutcome::NotFound => true,
        }
    }

    /// Whether the last sync requested here has ended and the job queue has
    /// room for one more, and for another request.
    fn has_room(&self, state: &AppState) -> bool {
        state.job_tx.capacity() >= REPAIR_SLOTS
            && !self
                .repairing
                .as_ref()
                .is_some_and(|repo_id| has_job(state, repo_id))
    }
}

/// Whether a job of `repo_id` waits on this node, or is running.
fn has_job(state: &AppState, repo_id: &str) -> bool {
    // Under the registry lock, which the worker holds while it moves a job
    // from the queue to its repository's status.
    let mut registry = state.registry.lock().unwrap();
    state.job_tx.has_job_of(repo_id)
        || registry
            .get(repo_id)
            .is_some_and(|entry| entry.status.is_in_progress())
}

/// Whether `repo`, read again, is still idle with the index it had.
fn is_unchanged(state: &AppState, repo: &RepoEntry) -> bool {
    let entry = state.registry.lock().unwrap().get(&repo.id).cloned();
    entry.is_some_and(|entry| {
        entry.has_index_of(repo) && is_idle(&entry, Path::new(&state.workspace_dir))
    })
}

fn record(state: &AppState, seen: &[RepoEntry], here: &VectorLocation) {
    let recorded = state.registry.lock().unwrap().record_vectors(seen, here);
    if let Err(e) = recorded {
        tracing::warn!(
            "Vector check: cannot record that {} repository(ies) have vectors: {e:#}",
            seen.len()
        );
    }
}

/// Say what happens to the `lost` repositories just logged.
fn log_plan(state: &AppState, lost: usize) {
    if state.job_tx.max_capacity() >= REPAIR_SLOTS {
        tracing::warn!(
            "Vector check: indexing {lost} repository(ies) again from every file, one at a time, \
             while the job queue has room to spare"
        );
    } else {
        tracing::warn!(
            "Vector check: {lost} repository(ies) to sync by hand: a job queue of one \
             (KNOT_SERVER_QUEUE_CAPACITY=1) leaves no room for automatic syncs"
        );
    }
}

/// Why semantic search finds nothing in `repo`, which has no vectors `here`.
fn describe(repo: &RepoEntry, here: &VectorLocation) -> String {
    let VectorLocation {
        collection,
        embed_model,
    } = here;
    let id = &repo.id;
    match &repo.vectors_seen_in {
        Some(location) if location == here => format!(
            "the vectors of '{id}' are gone from the Qdrant collection '{collection}' (emptied or \
             replaced?): semantic search finds nothing in it until a sync indexes it again"
        ),
        Some(location) if &location.embed_model == embed_model => format!(
            "'{id}' has no vectors in the Qdrant collection '{collection}', but had some in \
             '{}': semantic search finds nothing in it until its next sync \
             (POST /api/repos/{id}/sync)",
            location.collection
        ),
        Some(location) => format!(
            "'{id}' has no vectors of '{embed_model}' in the Qdrant collection '{collection}', but \
             had some of '{}' in '{}': semantic search finds nothing in it until a clean sync, or \
             until it is registered again",
            location.embed_model, location.collection
        ),
        None => format!(
            "'{id}' has no vectors in the Qdrant collection '{collection}', and none on record: \
             either it has nothing to index, or it lost them unseen and \
             POST /api/repos/{id}/sync brings them back"
        ),
    }
}

async fn look_up(state: Arc<AppState>, repo: RepoEntry) -> (RepoEntry, anyhow::Result<bool>) {
    let held = holds_vectors(&state, &repo.id).await;
    (repo, held)
}

/// Whether the server's collection has vectors of `repo_id`. A missing
/// collection is an error, as is a Qdrant that does not answer: neither says
/// that the vectors are gone.
async fn holds_vectors(state: &AppState, repo_id: &str) -> anyhow::Result<bool> {
    tokio::time::timeout(PROBE_TIMEOUT, state.vector_db.holds_repo(repo_id))
        .await
        .map_err(|_| anyhow::anyhow!("no answer within {}s", PROBE_TIMEOUT.as_secs()))?
}

/// Where the vectors of `repo_id` are after a job that indexed `entities` and
/// left `files` in its index.
pub(crate) async fn vectors_after_job(
    state: &AppState,
    repo_id: &str,
    files: usize,
    entities: u64,
) -> VectorsSeen {
    // The vectors of the last files, deleted just now, may still show.
    if files == 0 {
        return VectorsSeen::Nowhere;
    }
    let tries = if entities > 0 { SETTLE_TRIES } else { 1 };
    match look_until_seen(tries, || holds_vectors(state, repo_id)).await {
        Ok(true) => VectorsSeen::In(state.vector_location()),
        Ok(false) => VectorsSeen::Nowhere,
        Err(e) => {
            tracing::warn!("Vector check: cannot tell whether '{repo_id}' has vectors: {e:#}");
            VectorsSeen::Unknown
        }
    }
}

/// `look`, up to `tries` times, until it sees vectors: knot does not wait for
/// Qdrant to apply its writes, so those of a job that has just ended may take
/// a moment to show.
async fn look_until_seen<F, L>(tries: u32, look: F) -> anyhow::Result<bool>
where
    F: Fn() -> L,
    L: Future<Output = anyhow::Result<bool>>,
{
    for _ in 1..tries {
        if look().await? {
            return Ok(true);
        }
        tokio::time::sleep(SETTLE_PAUSE).await;
    }
    look().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::tests_common::{create_test_state_with_capacity, make_test_repo};
    use crate::models::{IndexJob, RepoStatus};
    use crate::registry::CompletedJob;
    use std::cell::Cell;
    use tempfile::TempDir;
    use tokio::sync::mpsc::Receiver;

    type Queue = Receiver<IndexJob>;

    fn location(collection: &str, embed_model: &str) -> VectorLocation {
        VectorLocation {
            collection: collection.into(),
            embed_model: embed_model.into(),
        }
    }

    async fn state_with(dir: &TempDir, queue_capacity: usize) -> (Arc<AppState>, Queue) {
        create_test_state_with_capacity(dir.path(), queue_capacity).await
    }

    /// Register an `indexed` repository last seen with vectors in `recorded`.
    fn add(state: &AppState, id: &str, recorded: Option<VectorLocation>) -> RepoEntry {
        let local_path = Path::new(&state.workspace_dir).join(id);
        let mut repo = make_test_repo(id, &local_path, RepoStatus::Indexed);
        repo.last_indexed = Some("2026-12-01T00:00:00Z".into());
        repo.vectors_seen_in = recorded;
        replace(state, &repo);
        repo
    }

    fn replace(state: &AppState, repo: &RepoEntry) {
        let mut registry = state.registry.lock().unwrap();
        registry.add_or_replace(repo.clone()).unwrap();
    }

    fn entry(state: &AppState, id: &str) -> RepoEntry {
        state.registry.lock().unwrap().get(id).unwrap().clone()
    }

    /// A check with the vectors of `ids` found gone.
    fn check_with_lost(state: &AppState, ids: &[&str]) -> VectorCheck {
        let found = ids
            .iter()
            .map(|id| (add(state, id, Some(state.vector_location())), Ok(false)))
            .collect();
        let mut check = VectorCheck::default();
        check.settle(state, found);
        assert_eq!(lost_ids(&check), ids);
        check
    }

    fn lost_ids(check: &VectorCheck) -> Vec<&str> {
        check.lost.iter().map(|repo| repo.id.as_str()).collect()
    }

    fn next_pull(rx: &mut Queue) -> Option<String> {
        match rx.try_recv() {
            Ok(IndexJob::Pull { repo_id }) => Some(repo_id),
            Ok(other) => panic!("expected a Pull, got {other:?}"),
            Err(_) => None,
        }
    }

    #[test]
    fn test_only_a_recorded_loss_is_a_loss() {
        let here = location("c", "m");
        for (held, recorded, expected) in [
            (Some(true), Some(&here), Finding::Held),
            (Some(true), Some(&location("other", "m")), Finding::Held),
            (Some(true), None, Finding::Held),
            (Some(false), Some(&here), Finding::Lost),
            (
                Some(false),
                Some(&location("other", "m")),
                Finding::Elsewhere,
            ),
            (
                Some(false),
                Some(&location("c", "other")),
                Finding::Elsewhere,
            ),
            (Some(false), None, Finding::Unrecorded),
            (None, Some(&here), Finding::Unknown),
            (None, None, Finding::Unknown),
        ] {
            assert_eq!(
                judge(held, recorded, &here),
                expected,
                "{held:?}, {recorded:?}"
            );
        }
    }

    /// A pass records the vectors it sees, unless the repository has changed
    /// since it was read, and only keeps the lost ones for a sync.
    #[tokio::test]
    async fn test_a_pass_records_what_it_sees_and_keeps_what_is_lost() {
        let dir = TempDir::new().unwrap();
        let (state, mut rx) = state_with(&dir, 16).await;
        let here = state.vector_location();
        let other = location("other", &here.embed_model);
        let silent = || Err(anyhow::anyhow!("no answer"));
        let found = vec![
            (add(&state, "legacy", None), Ok(true)),
            (add(&state, "back", Some(other.clone())), Ok(true)),
            (add(&state, "reindexed", None), Ok(true)),
            (add(&state, "lost", Some(here.clone())), Ok(false)),
            (add(&state, "elsewhere", Some(other.clone())), Ok(false)),
            (add(&state, "empty", None), Ok(false)),
            (add(&state, "silent", Some(here.clone())), silent()),
        ];
        let mut reindexed = entry(&state, "reindexed");
        reindexed.last_indexed = Some("2026-12-02T00:00:00Z".into());
        replace(&state, &reindexed);

        let mut check = VectorCheck::default();
        check.settle(&state, found);

        assert_eq!(lost_ids(&check), ["lost"]);
        for (id, recorded) in [
            ("legacy", Some(&here)),
            ("back", Some(&here)),
            ("reindexed", None),
            ("lost", Some(&here)),
            ("elsewhere", Some(&other)),
            ("empty", None),
            ("silent", Some(&here)),
        ] {
            assert_eq!(entry(&state, id).vectors_seen_in.as_ref(), recorded, "{id}");
        }
        assert_eq!(next_pull(&mut rx), None, "a pass alone enqueues nothing");
    }

    /// Nothing listens where the test state looks for Qdrant: that is no
    /// proof that the vectors are gone.
    #[tokio::test]
    async fn test_an_unreachable_qdrant_changes_nothing() {
        let dir = TempDir::new().unwrap();
        let (state, mut rx) = state_with(&dir, 16).await;
        let here = Some(state.vector_location());
        add(&state, "recorded", here.clone());
        add(&state, "legacy", None);
        let mut check = VectorCheck::default();
        check.run(&state).await;
        assert!(check.lost.is_empty() && check.logged.is_empty());
        assert_eq!(entry(&state, "recorded").vectors_seen_in, here);
        assert_eq!(entry(&state, "legacy").vectors_seen_in, None);

        // Nor does it sync what a pass has found lost: the sync would fail.
        let mut check = check_with_lost(&state, &["lost"]);
        check.repair_next(&state).await;
        assert_eq!(lost_ids(&check), ["lost"]);
        assert_eq!(next_pull(&mut rx), None);
        let after_job = vectors_after_job(&state, "lost", 1, 1).await;
        assert_eq!(after_job, VectorsSeen::Unknown);
    }

    #[tokio::test]
    async fn test_a_finding_is_logged_once() {
        let dir = TempDir::new().unwrap();
        let (state, _rx) = state_with(&dir, 16).await;
        let here = state.vector_location();
        let repo = add(&state, "r", Some(here.clone()));
        let mut check = VectorCheck::default();
        for (finding, logged) in [
            (Finding::Lost, true),
            (Finding::Lost, false),
            (Finding::Unknown, false),
            (Finding::Lost, false),
            (Finding::Unrecorded, true),
            (Finding::Held, false),
            (Finding::Unrecorded, true),
        ] {
            assert_eq!(check.log(&repo, finding, &here), logged, "{finding:?}");
        }
    }

    /// The warning names the collection, and what brings the vectors back.
    #[test]
    fn test_describe_says_where_the_vectors_were() {
        let here = location("here", "m");
        let mut repo = make_test_repo("r", Path::new("/ws/r"), RepoStatus::Indexed);
        for (recorded, expected) in [
            (Some(location("here", "m")), vec!["gone", "'here'"]),
            (
                Some(location("old", "m")),
                vec!["'here'", "'old'", "/r/sync"],
            ),
            (
                Some(location("old", "n")),
                vec!["'old'", "'n'", "clean sync"],
            ),
            (None, vec!["'here'", "none on record", "/r/sync"]),
        ] {
            repo.vectors_seen_in = recorded;
            let text = describe(&repo, &here);
            for part in expected {
                assert!(text.contains(part), "{part} in: {text}");
            }
        }
    }

    /// The next repository waits until the job of the last one has ended.
    #[tokio::test]
    async fn test_one_sync_at_a_time() {
        let dir = TempDir::new().unwrap();
        let (state, mut rx) = state_with(&dir, 16).await;
        let mut check = check_with_lost(&state, &["one", "two"]);
        assert!(!check.admit(&state, Some(false)));
        assert_eq!(entry(&state, "one").status, RepoStatus::Queued);
        assert!(!check.admit(&state, Some(false)), "'one' is queued");
        assert_eq!(next_pull(&mut rx).as_deref(), Some("one"));

        state.job_tx.received("one");
        let claimed = state
            .registry
            .lock()
            .unwrap()
            .claim_job("one", JobKind::Pull)
            .unwrap();
        assert_eq!(claimed, Some(JobKind::Pull));
        assert!(!check.admit(&state, Some(false)), "'one' is running");
        assert_eq!(lost_ids(&check), ["two"]);
        assert_eq!(next_pull(&mut rx), None);

        state
            .registry
            .lock()
            .unwrap()
            .complete_job("one", CompletedJob::default())
            .unwrap();
        assert!(!check.admit(&state, Some(false)));
        assert_eq!(next_pull(&mut rx).as_deref(), Some("two"));
        assert!(check.lost.is_empty());
    }

    /// A sync requested here leaves a slot to a manual sync or a webhook, so
    /// a queue of one never gets any.
    #[tokio::test]
    async fn test_a_slot_of_the_queue_is_left_free() {
        let dir = TempDir::new().unwrap();
        let (state, mut rx) = state_with(&dir, 2).await;
        let mut check = check_with_lost(&state, &["lost"]);
        add(&state, "manual", None);
        assert_eq!(
            request_job(&state, "manual", JobKind::Pull),
            JobOutcome::Enqueued
        );
        assert!(!check.admit(&state, Some(false)), "one slot is left");
        assert_eq!(lost_ids(&check), ["lost"]);
        assert_eq!(next_pull(&mut rx).as_deref(), Some("manual"));
        check.admit(&state, Some(false));
        assert_eq!(next_pull(&mut rx).as_deref(), Some("lost"));

        let dir = TempDir::new().unwrap();
        let (state, mut rx) = state_with(&dir, 1).await;
        let mut check = check_with_lost(&state, &["lost"]);
        assert!(!check.admit(&state, Some(false)));
        assert_eq!(next_pull(&mut rx), None);
    }

    /// A repository indexed, registered, queued, locked or deleted since the
    /// pass, by this node or another, is left alone, as is one whose vectors
    /// are back; without an answer from Qdrant it waits.
    #[tokio::test]
    async fn test_a_repository_that_changed_is_not_synced() {
        let dir = TempDir::new().unwrap();
        let (state, mut rx) = state_with(&dir, 16).await;
        let changes: [fn(&mut RepoEntry); 5] = [
            |repo| repo.last_indexed = Some("2026-12-02T00:00:00Z".into()),
            |repo| repo.url = "https://invalid.example/moved.git".into(),
            |repo| repo.status = RepoStatus::Queued,
            |repo| repo.status = RepoStatus::Error,
            |repo| repo.pending_job = Some(JobKind::Pull),
        ];
        for (n, change) in changes.into_iter().enumerate() {
            let mut check = check_with_lost(&state, &["r"]);
            let mut repo = entry(&state, "r");
            change(&mut repo);
            replace(&state, &repo);
            assert!(check.admit(&state, Some(false)), "change {n}");
            assert!(check.lost.is_empty(), "change {n}");
        }
        let mut check = check_with_lost(&state, &["r"]);
        let lock_path = crate::locking::repo_lock_path(dir.path(), "r");
        let held = crate::locking::acquire_file_lock(&lock_path).unwrap();
        assert!(check.admit(&state, Some(false)), "locked");
        drop(held);

        let mut check = check_with_lost(&state, &["r"]);
        state.registry.lock().unwrap().remove("r").unwrap();
        assert!(check.admit(&state, Some(false)), "deleted");

        let mut check = check_with_lost(&state, &["r"]);
        assert!(!check.admit(&state, None), "no answer");
        assert_eq!(lost_ids(&check), ["r"]);
        assert!(check.admit(&state, Some(true)), "the vectors are back");
        assert!(check.lost.is_empty());
        assert_eq!(next_pull(&mut rx), None);
    }

    /// Vectors just written may take a moment to show; an error ends the wait.
    #[tokio::test(start_paused = true)]
    async fn test_a_job_waits_for_the_vectors_it_wrote() {
        let looks = Cell::new(0);
        let seen_at = |n: u32| {
            looks.set(0);
            let looks = &looks;
            move || {
                looks.set(looks.get() + 1);
                std::future::ready(Ok(looks.get() == n))
            }
        };
        assert!(look_until_seen(5, seen_at(3)).await.unwrap());
        assert_eq!(looks.get(), 3);
        assert!(look_until_seen(5, seen_at(5)).await.unwrap());
        assert!(!look_until_seen(5, seen_at(6)).await.unwrap());
        assert_eq!(looks.get(), 5);
        assert!(!look_until_seen(1, seen_at(2)).await.unwrap());
        assert_eq!(looks.get(), 1);

        let failing = || std::future::ready(Err(anyhow::anyhow!("no answer")));
        assert!(look_until_seen(5, failing).await.is_err());
    }

    /// A job that leaves no file in the index does not ask Qdrant, which may
    /// still show the vectors of the last files it deleted.
    #[tokio::test]
    async fn test_a_repository_without_files_has_no_vectors() {
        let dir = TempDir::new().unwrap();
        let (state, _rx) = state_with(&dir, 16).await;
        let after_job = vectors_after_job(&state, "r", 0, 0).await;
        assert_eq!(after_job, VectorsSeen::Nowhere);
    }
}
