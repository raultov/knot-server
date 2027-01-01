//! Clean syncs of the repositories an older knot built, in one request (issue
//! #100). After an upgrade whose fixes only reach re-indexed files, each needs
//! one, a library before the repositories depending on it: rebuilt the other
//! way round, a consumer is linked to names its library is about to change.
//!
//! A run belongs to the node that accepted it. It lives in memory, holds a
//! lock of the workspace so that no other node starts one, and requests one
//! clean sync at a time.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use semver::Version;
use serde::Serialize;
use utoipa::ToSchema;

use crate::handlers::repo_graph::{ALL_DEPENDENCIES, depends_on_edges, repositories_with_node};
use crate::handlers::scope::registered_ids;
use crate::jobs::{JobOutcome, request_clean_sync, request_job};
use crate::locking::{FileLock, LOCKS_DIR, try_file_lock};
use crate::models::{AppState, JobKind, RepoEntry, RepoStatus};

/// The lock of a run, among those of the repositories, whose names all end in
/// `.lock`: no id gives this one.
const RUN_LOCK_FILE: &str = "sync-outdated";

/// How often a run looks at the repository it is waiting for.
const POLL_INTERVAL: Duration = Duration::from_secs(1);

/// The free slots of the job queue a clean sync requested here needs: its own,
/// and one it leaves to a manual sync or a webhook.
const RUN_SLOTS: usize = 2;

/// How many looks in a row a failed job may take to start the one requested
/// while it ran, whose clean pass is this run's: it cleans up in between.
const MAX_FAILED_LOOKS: u32 = 600;

/// How long Neo4j has to say which repositories depend on which.
const DEPENDENCIES_TIMEOUT: Duration = Duration::from_secs(10);

/// What became of a repository in a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum RebuildState {
    /// To be rebuilt, in the order of the list.
    Waiting,
    /// Its clean sync is requested, or waits for room in the job queue.
    Running,
    /// Rebuilt by this knot version.
    Done,
    Failed {
        reason: String,
    },
    Skipped {
        reason: String,
    },
    /// Not requested: it depends, directly or not, on `blocked_by`, which is
    /// still as the older knot built it.
    Blocked {
        blocked_by: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RebuildRepo {
    pub id: String,
    #[serde(flatten)]
    pub state: RebuildState,
    /// In a plan only.
    #[serde(flatten)]
    pub index: Option<LastIndex>,
}

/// What a plan tells of the last index of a repository, to choose the ones an
/// upgrade concerns (issue #104).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct LastIndex {
    /// How many files of each extension it holds, in lower case. Files
    /// without one are left out. `null` when unknown: the repository is not
    /// `indexed`, has a job queued or running, or its saved state cannot be
    /// read.
    #[schema(example = json!({"java": 120, "ts": 34}))]
    pub extensions: Option<BTreeMap<String, u64>>,
    /// As in `GET /api/repos`: the knot version that last rebuilt the index
    /// from scratch, `null` when unknown.
    pub last_full_rebuild_knot_version: Option<String>,
}

/// A repository rebuilt before one it depends on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FollowUp {
    pub consumer: String,
    pub library: String,
}

/// A run, or the plan of one (`dry_run`).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct RebuildRun {
    /// `null` for a plan.
    pub run_id: Option<String>,
    /// The knot version of this server, which the repositories are rebuilt to.
    pub knot_version: String,
    pub started_at: Option<String>,
    /// `null` while it goes on.
    pub finished_at: Option<String>,
    /// The repositories asked for, dependencies first.
    pub repositories: Vec<RebuildRepo>,
    /// The groups of repositories to rebuild that depend on each other. No
    /// order is right for them: one may need a second clean sync.
    pub cycles: Vec<Vec<String>>,
    /// The consumers this run rebuilt before a library, because the graph did
    /// not know of the dependency when it started. A consumer may miss calls
    /// into the library, until it has another clean sync. `null` in a plan,
    /// while the run goes on, and when Neo4j could not be read at its end.
    pub possible_follow_ups: Option<Vec<FollowUp>>,
    /// Why a run that has ended does not tell its `possible_follow_ups`.
    pub possible_follow_ups_error: Option<String>,
}

/// Why a run did not start.
#[derive(Debug, PartialEq, Eq)]
pub enum RunRefusal {
    /// Another run is active, or the job queue is too small for one.
    Conflict(String),
    Failed(String),
}

/// The last run this node accepted.
#[derive(Default)]
pub struct LastRun(Mutex<Option<RebuildRun>>);

impl LastRun {
    pub fn get(&self) -> Option<RebuildRun> {
        self.lock().clone()
    }

    fn lock(&self) -> MutexGuard<'_, Option<RebuildRun>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_state(&self, id: &str, state: RebuildState) {
        if let Some(run) = self.lock().as_mut()
            && let Some(repo) = run.repositories.iter_mut().find(|r| r.id == id)
        {
            repo.state = state;
        }
    }

    fn set_follow_ups(&self, found: Result<Vec<FollowUp>, String>) {
        if let Some(run) = self.lock().as_mut() {
            match found {
                Ok(pairs) => run.possible_follow_ups = Some(pairs),
                Err(reason) => run.possible_follow_ups_error = Some(reason),
            }
        }
    }
}

/// What the graph tells of the dependencies between the registered
/// repositories.
#[derive(Debug, Default)]
pub struct RepoDependencies {
    /// From a repository to one it depends on, if only in its tests, fixtures
    /// and examples: their calls into it are linked too.
    pub edges: Vec<(String, String)>,
    /// The repositories without a `:Repository` node, which holds the edges:
    /// never indexed, or wiped by a job that did not end. That they have no
    /// edge says nothing of what depends on them (issue #102).
    pub unknown: HashSet<String>,
}

/// The dependencies between the registered repositories, or why Neo4j does
/// not tell them.
pub async fn registered_dependencies(state: &AppState) -> Result<RepoDependencies, String> {
    let graph = neo4rs::Graph::new(&state.neo4j_uri, &state.neo4j_user, &state.neo4j_password)
        .map_err(|e| e.to_string())?;
    let ids = registered_ids(state);
    let read = async {
        let edges = depends_on_edges(&graph, ALL_DEPENDENCIES, ids.clone()).await?;
        let known = repositories_with_node(&graph, ids.clone()).await?;
        let unknown = ids.into_iter().filter(|id| !known.contains(id)).collect();
        Ok::<_, neo4rs::Error>(RepoDependencies { edges, unknown })
    };
    match tokio::time::timeout(DEPENDENCIES_TIMEOUT, read).await {
        Ok(dependencies) => dependencies.map_err(|e| e.to_string()),
        Err(_) => Err(format!(
            "no answer within {}s",
            DEPENDENCIES_TIMEOUT.as_secs()
        )),
    }
}

/// The consumers of `edges` to look at after a run that rebuilt `done`, in
/// this order: those rebuilt before a library they were not `known` to depend
/// on when it started, in the order they were rebuilt.
fn follow_ups(
    known: &HashSet<(String, String)>,
    edges: &[(String, String)],
    done: &[String],
) -> Vec<FollowUp> {
    let turn = |id: &String| done.iter().position(|other| other == id);
    let mut found: Vec<_> = edges
        .iter()
        .filter(|edge| !known.contains(edge))
        .filter_map(|(consumer, library)| {
            let turns = (turn(consumer)?, turn(library)?);
            (turns.0 < turns.1).then_some((turns, consumer, library))
        })
        .collect();
    found.sort();
    found
        .into_iter()
        .map(|(_, consumer, library)| FollowUp {
            consumer: consumer.clone(),
            library: library.clone(),
        })
        .collect()
}

/// Which repositories need which others, directly or not.
struct Dependencies {
    ids: Vec<String>,
    /// For each of `ids`, itself and all it needs.
    needs: Vec<BTreeSet<usize>>,
}

impl Dependencies {
    /// Those of `ids`, from `edges` of a repository to one it depends on.
    fn new(ids: Vec<String>, edges: &[(String, String)]) -> Self {
        let position = |id: &String| ids.iter().position(|other| other == id);
        let mut direct = vec![Vec::new(); ids.len()];
        for (consumer, library) in edges {
            if let (Some(consumer), Some(library)) = (position(consumer), position(library)) {
                direct[consumer].push(library);
            }
        }
        let needs = (0..ids.len())
            .map(|start| {
                let mut reached = BTreeSet::from([start]);
                let mut ahead = vec![start];
                while let Some(at) = ahead.pop() {
                    ahead.extend(direct[at].iter().filter(|&&next| reached.insert(next)));
                }
                reached
            })
            .collect();
        Self { ids, needs }
    }

    /// The first repository of the cycle `at` is in: itself outside of one.
    fn cycle_of(&self, at: usize) -> usize {
        self.needs[at]
            .iter()
            .copied()
            .find(|&other| self.needs[other].contains(&at))
            .unwrap_or(at)
    }

    /// Every repository after all it needs, but for the members of a cycle,
    /// which stay together. Those without an order keep the one of `ids`: a
    /// repository needs more others than any of those it needs.
    fn order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.ids.len()).collect();
        order.sort_by_key(|&at| (self.needs[at].len(), self.cycle_of(at), at));
        order
    }

    /// The first of `libraries` that `consumer` needs.
    fn first_needed<'a>(&self, consumer: &str, libraries: &'a [String]) -> Option<&'a String> {
        let at = self.ids.iter().position(|id| id == consumer)?;
        libraries.iter().find(|library| {
            self.needs[at]
                .iter()
                .any(|&needed| needed != at && &self.ids[needed] == *library)
        })
    }
}

/// Whether a run rebuilds a repository.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Outdated,
    /// It is not outdated, for this reason.
    Current(String),
    /// It is, but cannot be rebuilt.
    Refused(String),
}

fn judge(state: &AppState, repo: &RepoEntry, current: &Version) -> Verdict {
    if let Some(reason) = not_outdated(repo.last_full_rebuild_knot_version.as_deref(), current) {
        return Verdict::Current(reason);
    }
    match check_clean_sync(state, repo) {
        Ok(()) => Verdict::Outdated,
        Err(reason) => Verdict::Refused(reason),
    }
}

/// Why an index last rebuilt by knot `recorded` is not older than `current`,
/// or `None` when it is, or when nothing says that it is not.
fn not_outdated(recorded: Option<&str>, current: &Version) -> Option<String> {
    let recorded = Version::parse(recorded?).ok()?;
    if recorded < *current {
        None
    } else if recorded == *current {
        Some(format!("already rebuilt by knot {current}"))
    } else {
        Some(format!("rebuilt by knot {recorded}, newer than {current}"))
    }
}

/// Why `repo` cannot have a clean sync, if it cannot: it has no checkout to
/// rebuild its index from (issue #44), or not one of this workspace.
pub(crate) fn check_clean_sync(state: &AppState, repo: &RepoEntry) -> Result<(), String> {
    let checkout = Path::new(&repo.local_path).join(".git");
    crate::models::validate_repo_dir(&state.workspace_dir, repo)?;
    crate::worker::clean_plan(repo, checkout.exists()).map(drop)
}

/// The knot version of this build, which the outdated ones are compared with.
fn current_version() -> Result<Version, RunRefusal> {
    crate::worker::known_knot_version()
        .and_then(|version| Version::parse(version).ok())
        .ok_or_else(|| RunRefusal::Failed("The knot version of this server is unknown".to_string()))
}

/// What a run of `selected` would do now, given what the graph tells of the
/// registered repositories.
fn plan(
    state: &AppState,
    selected: &[String],
    known: &RepoDependencies,
) -> Result<RebuildRun, RunRefusal> {
    let current = current_version()?;
    let mut repos = state.registry.list();
    // First, as the libraries they may be: a consumer rebuilt before its
    // library can lose its calls into it, and nothing shows it afterwards.
    repos.sort_by_key(|repo| !known.unknown.contains(&repo.id));
    let ids = repos.iter().map(|r| r.id.clone()).collect();
    let dependencies = Dependencies::new(ids, &known.edges);
    Ok(plan_of(state, &repos, selected, &dependencies, &current))
}

/// The plan of a run of `selected`, with the last index of each repository.
pub async fn describe_plan(
    state: &Arc<AppState>,
    selected: &[String],
    known: &RepoDependencies,
) -> Result<RebuildRun, RunRefusal> {
    let mut planned = plan(state, selected, known)?;
    let state = Arc::clone(state);
    // A file to read for each repository, possibly on NFS.
    let described = tokio::task::spawn_blocking(move || {
        let repos = state.registry.list();
        for planned in &mut planned.repositories {
            let repo = repos.iter().find(|repo| repo.id == planned.id);
            planned.index = repo.map(|repo| last_index(&state, repo));
        }
        planned
    });
    described
        .await
        .map_err(|e| RunRefusal::Failed(format!("Cannot describe the plan: {e}")))
}

fn last_index(state: &AppState, repo: &RepoEntry) -> LastIndex {
    let workspace = Path::new(&state.workspace_dir);
    // A job may be writing the state of a repository that is not idle.
    let readable = crate::change_check::is_idle(repo, workspace)
        && crate::models::validate_repo_dir(&state.workspace_dir, repo).is_ok();
    LastIndex {
        extensions: readable
            .then(|| crate::worker::indexed_extensions(&repo.local_path))
            .flatten(),
        last_full_rebuild_knot_version: repo.last_full_rebuild_knot_version.clone(),
    }
}

fn plan_of(
    state: &AppState,
    repos: &[RepoEntry],
    selected: &[String],
    dependencies: &Dependencies,
    current: &Version,
) -> RebuildRun {
    let mut repositories = Vec::new();
    let mut left_outdated = Vec::new();
    let mut cycles: Vec<(usize, Vec<String>)> = Vec::new();
    // The whole graph is sorted, then filtered: two repositories may only
    // depend on each other through one that was not asked for.
    for at in dependencies.order() {
        let id = &repos[at].id;
        if !selected.contains(id) {
            continue;
        }
        let state = match judge(state, &repos[at], current) {
            Verdict::Current(reason) => RebuildState::Skipped { reason },
            Verdict::Refused(reason) => {
                left_outdated.push(id.clone());
                RebuildState::Skipped { reason }
            }
            Verdict::Outdated => match dependencies.first_needed(id, &left_outdated) {
                Some(library) => RebuildState::Blocked {
                    blocked_by: library.clone(),
                },
                None => RebuildState::Waiting,
            },
        };
        if state == RebuildState::Waiting {
            let cycle = dependencies.cycle_of(at);
            match cycles.last_mut().filter(|(last, _)| *last == cycle) {
                Some((_, members)) => members.push(id.clone()),
                None => cycles.push((cycle, vec![id.clone()])),
            }
        }
        repositories.push(RebuildRepo {
            id: id.clone(),
            state,
            index: None,
        });
    }
    RebuildRun {
        run_id: None,
        knot_version: current.to_string(),
        started_at: None,
        finished_at: None,
        repositories,
        cycles: cycles
            .into_iter()
            .map(|(_, members)| members)
            .filter(|members| members.len() > 1)
            .collect(),
        possible_follow_ups: None,
        possible_follow_ups_error: None,
    }
}

/// Start a run of `selected` and return it as planned. Refused while another
/// one is active, on this node or another.
pub fn start(
    state: &Arc<AppState>,
    selected: &[String],
    known: &RepoDependencies,
) -> Result<RebuildRun, RunRefusal> {
    if state.job_tx.max_capacity() < RUN_SLOTS {
        return Err(RunRefusal::Conflict(
            "A job queue of one (KNOT_SERVER_QUEUE_CAPACITY=1) leaves no room for other \
             requests during a run: raise it, or clean-sync the repositories one by one"
                .to_string(),
        ));
    }
    let version = current_version()?;
    // Held until the run is recorded: on NFS, the lock file below does not
    // tell two requests to one node apart.
    let mut last = state.last_rebuild_run.lock();
    if last.as_ref().is_some_and(|run| run.finished_at.is_none()) {
        return Err(RunRefusal::Conflict(
            "A run is active on this node: GET /api/sync/outdated shows it".to_string(),
        ));
    }
    let lock_path = Path::new(&state.workspace_dir)
        .join(LOCKS_DIR)
        .join(RUN_LOCK_FILE);
    let lock = try_file_lock(&lock_path)
        .map_err(|e| RunRefusal::Failed(format!("Cannot lock {}: {e}", lock_path.display())))?
        .ok_or_else(|| {
            RunRefusal::Conflict("A run is active on another node of the cluster".to_string())
        })?;

    let mut planned = plan(state, selected, known)?;
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    planned.run_id = Some(format!("{:x}", started.as_nanos()));
    planned.started_at = Some(crate::time_utils::chrono_now());
    *last = Some(planned.clone());
    drop(last);

    let ids = state.registry.list().into_iter().map(|r| r.id).collect();
    let run = ActiveRun {
        state: Arc::clone(state),
        dependencies: Dependencies::new(ids, &known.edges),
        known_edges: known.edges.iter().cloned().collect(),
        version,
        _lock: lock,
    };
    let order: Vec<String> = planned
        .repositories
        .iter()
        .filter(|repo| repo.state == RebuildState::Waiting)
        .map(|repo| repo.id.clone())
        .collect();
    tracing::info!(
        "Clean syncs of outdated repositories: {} to rebuild with knot {}, in this order: {}",
        order.len(),
        run.version,
        order.join(", ")
    );
    tokio::spawn(run.drive(order));
    Ok(planned)
}

/// How a repository's turn ended. `left_outdated`: its index is still an older
/// knot's, so those of its consumers must wait for it.
struct Outcome {
    state: RebuildState,
    left_outdated: bool,
}

impl Outcome {
    fn failed(reason: String) -> Self {
        Self {
            state: RebuildState::Failed { reason },
            left_outdated: true,
        }
    }

    fn skipped(reason: String, left_outdated: bool) -> Self {
        Self {
            state: RebuildState::Skipped { reason },
            left_outdated,
        }
    }

    /// A repository nobody can call into any more holds up no consumer.
    fn deleted() -> Self {
        Self::skipped("deleted since the run started".to_string(), false)
    }
}

struct ActiveRun {
    state: Arc<AppState>,
    dependencies: Dependencies,
    /// Those between the repositories when the run started, which gave it its
    /// order.
    known_edges: HashSet<(String, String)>,
    version: Version,
    /// Keeps the other nodes from starting a run.
    _lock: FileLock,
}

/// However the task ends, a panic included, the run is over.
impl Drop for ActiveRun {
    fn drop(&mut self) {
        if let Some(run) = self.state.last_rebuild_run.lock().as_mut() {
            run.finished_at = Some(crate::time_utils::chrono_now());
        }
    }
}

impl ActiveRun {
    async fn drive(self, order: Vec<String>) {
        let runs = &self.state.last_rebuild_run;
        let mut left_outdated = Vec::new();
        let mut done = Vec::new();
        for id in order {
            if let Some(library) = self.dependencies.first_needed(&id, &left_outdated) {
                tracing::warn!(
                    "Not rebuilding '{id}': it depends on '{library}', which is still outdated"
                );
                let blocked_by = library.clone();
                runs.set_state(&id, RebuildState::Blocked { blocked_by });
                continue;
            }
            runs.set_state(&id, RebuildState::Running);
            let outcome = self.rebuild(&id).await;
            self.log(&id, &outcome.state);
            if outcome.left_outdated {
                left_outdated.push(id.clone());
            }
            if outcome.state == RebuildState::Done {
                done.push(id.clone());
            }
            runs.set_state(&id, outcome.state);
        }
        runs.set_follow_ups(self.find_follow_ups(&done).await);
        tracing::info!("Clean syncs of outdated repositories: the run has ended");
    }

    /// The [`follow_ups`] of the run, which rebuilt `done` in this order, or
    /// why Neo4j does not tell them (issue #121).
    async fn find_follow_ups(&self, done: &[String]) -> Result<Vec<FollowUp>, String> {
        if done.len() < 2 {
            return Ok(Vec::new());
        }
        let now = registered_dependencies(&self.state).await.map_err(|e| {
            let reason = format!("Neo4j does not say which repositories depend on which: {e}");
            tracing::warn!("Consumers rebuilt before their library cannot be told: {reason}");
            reason
        })?;
        let found = follow_ups(&self.known_edges, &now.edges, done);
        for FollowUp { consumer, library } in &found {
            tracing::warn!(
                "'{consumer}' was rebuilt before '{library}', which it was not known to depend \
                 on: it may miss calls into it until it has another clean sync"
            );
        }
        Ok(found)
    }

    fn log(&self, id: &str, state: &RebuildState) {
        match state {
            RebuildState::Failed { reason } => {
                tracing::warn!("The clean sync of '{id}' failed: {reason}");
            }
            RebuildState::Skipped { reason } => tracing::info!("Not rebuilding '{id}': {reason}"),
            _ => tracing::info!("'{id}' is rebuilt with knot {}", self.version),
        }
    }

    /// Request the clean sync of `id` once the job queue has room for it, and
    /// wait until it has ended.
    async fn rebuild(&self, id: &str) -> Outcome {
        loop {
            // Again, as long as it waits: another request may have rebuilt
            // it, or its checkout be gone.
            let Some(repo) = self.state.registry.get(id) else {
                return Outcome::deleted();
            };
            match judge(&self.state, &repo, &self.version) {
                Verdict::Outdated => {}
                Verdict::Current(reason) => return Outcome::skipped(reason, false),
                Verdict::Refused(reason) => return Outcome::skipped(reason, true),
            }
            if self.state.job_tx.capacity() >= RUN_SLOTS {
                match request_clean_sync(&self.state, id) {
                    JobOutcome::Enqueued
                    | JobOutcome::AlreadyQueued
                    | JobOutcome::Deferred { .. } => return self.wait_for(id).await,
                    JobOutcome::NotFound => return Outcome::deleted(),
                    JobOutcome::Failed(e) => return Outcome::failed(e),
                    JobOutcome::QueueFull => {}
                }
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    /// Wait until the clean sync requested for `id` has ended, whichever node
    /// runs it.
    async fn wait_for(&self, id: &str) -> Outcome {
        let mut failed_looks = 0;
        loop {
            tokio::time::sleep(POLL_INTERVAL).await;
            let Some(repo) = self.state.registry.get(id) else {
                return Outcome::deleted();
            };
            if let Some(outcome) = ended(&repo, &self.version) {
                return outcome;
            }
            match repo.status {
                RepoStatus::Error if failed_looks >= MAX_FAILED_LOOKS => {
                    return Outcome::failed(last_error(&repo));
                }
                RepoStatus::Error => failed_looks += 1,
                // A job that found the queue full once the one before it had
                // ended: the scheduler would take it up on its next pass, a
                // day later by default.
                RepoStatus::Pending => {
                    request_job(&self.state, id, JobKind::Pull);
                }
                _ => failed_looks = 0,
            }
        }
    }
}

/// How the clean sync requested for `repo` ended, `None` while it has not. A
/// job that has ended is not enough: it may have failed, or have run on a node
/// of another version.
fn ended(repo: &RepoEntry, current: &Version) -> Option<Outcome> {
    let recorded = repo.last_full_rebuild_knot_version.as_deref();
    if repo.clean_generation.is_none() && recorded == Some(current.to_string().as_str()) {
        return Some(Outcome {
            state: RebuildState::Done,
            left_outdated: false,
        });
    }
    match repo.status {
        // With a job requested while the failed one ran, that one is next,
        // and runs the clean pass.
        RepoStatus::Error if repo.pending_job.is_none() => Some(Outcome::failed(last_error(repo))),
        RepoStatus::Indexed if repo.clean_generation.is_none() => {
            Some(Outcome::failed(match recorded {
                Some(other) => format!("rebuilt by a node with knot {other}, not {current}"),
                None => "indexed without the rebuild being recorded: a node of an older version \
                         ran the job, or the old index could not be deleted"
                    .to_string(),
            }))
        }
        _ => None,
    }
}

fn last_error(repo: &RepoEntry) -> String {
    repo.last_error
        .clone()
        .unwrap_or_else(|| "its job failed".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handlers::tests_common::{create_test_state_with_capacity, make_test_repo};
    use crate::models::IndexJob;
    use crate::registry::CompletedJob;
    use tempfile::TempDir;
    use tokio::sync::mpsc::Receiver;

    const OLD: Option<&str> = Some("1.0.0");

    fn edges(pairs: &[(&str, &str)]) -> RepoDependencies {
        let edges = pairs
            .iter()
            .map(|(consumer, library)| (consumer.to_string(), library.to_string()))
            .collect();
        RepoDependencies {
            edges,
            ..Default::default()
        }
    }

    fn names(ids: &str) -> Vec<String> {
        ids.split_whitespace().map(str::to_string).collect()
    }

    /// `ids` in the order they are rebuilt.
    fn ordered(ids: &str, pairs: &[(&str, &str)]) -> String {
        let dependencies = Dependencies::new(names(ids), &edges(pairs).edges);
        let order = dependencies.order().into_iter();
        let ids: Vec<&str> = order.map(|at| dependencies.ids[at].as_str()).collect();
        ids.join(" ")
    }

    #[test]
    fn test_a_library_comes_before_its_consumers() {
        let chain = [("app", "mid"), ("mid", "lib")];
        assert_eq!(ordered("app mid lib", &chain), "lib mid app");
        assert_eq!(ordered("app x mid lib y", &chain), "x lib y mid app");
        let diamond = [("app", "a"), ("app", "b"), ("a", "lib"), ("b", "lib")];
        assert_eq!(ordered("app b a lib", &diamond), "lib b a app");
        assert_eq!(ordered("b a", &[]), "b a", "the registry's order");
        assert_eq!(ordered("a", &[("a", "a"), ("a", "gone")]), "a");
    }

    /// The members of a cycle keep its place: after what it needs, before what
    /// needs it.
    #[test]
    fn test_a_cycle_stays_between_its_libraries_and_its_consumers() {
        let pairs = [("app", "x"), ("x", "y"), ("y", "x"), ("y", "lib")];
        assert_eq!(ordered("app y x lib", &pairs), "lib y x app");
        let two = [("a", "b"), ("b", "a"), ("c", "d"), ("d", "c")];
        assert_eq!(ordered("a c b d", &two), "a b c d", "not interleaved");
    }

    /// `consumer>library` of each follow-up of a run that rebuilt `done`, with
    /// the edges `before` it and `after` it.
    fn followed_up(before: &[(&str, &str)], after: &[(&str, &str)], done: &str) -> String {
        let known = edges(before).edges.into_iter().collect();
        let found = follow_ups(&known, &edges(after).edges, &names(done));
        let pairs = found
            .iter()
            .map(|f| format!("{}>{}", f.consumer, f.library));
        pairs.collect::<Vec<_>>().join(" ")
    }

    /// Issue #121: only a pair that first appeared during the run, which took
    /// it in the wrong order, is one to look at.
    #[test]
    fn test_follow_ups_are_the_new_pairs_rebuilt_consumer_first() {
        let new = [("app", "lib")];
        assert_eq!(followed_up(&[], &new, "app lib"), "app>lib");
        assert_eq!(followed_up(&[], &new, "lib app"), "", "in the right order");
        assert_eq!(followed_up(&new, &new, "app lib"), "", "known at the start");
        assert_eq!(followed_up(&new, &[], "app lib"), "", "gone since");
        // The other one is not in the run, failed or was skipped.
        assert_eq!(followed_up(&[], &new, "app other"), "");
        assert_eq!(followed_up(&[], &new, "other lib"), "");
        let both_ways = [("lib", "app"), ("app", "lib")];
        assert_eq!(followed_up(&[], &both_ways, "app lib"), "app>lib");
        assert_eq!(followed_up(&new, &both_ways, "lib app"), "lib>app");
        let several = [("b", "c"), ("a", "c"), ("d", "a"), ("a", "b")];
        assert_eq!(followed_up(&[], &several, "a b c d"), "a>b a>c b>c");
    }

    #[test]
    fn test_versions_are_compared_by_number() {
        let current = Version::new(1, 36, 0);
        for outdated in [None, Some("1.9.0"), Some("1.35.10"), Some("garbage")] {
            assert_eq!(not_outdated(outdated, &current), None, "{outdated:?}");
        }
        for (kept, why) in [("1.36.0", "already"), ("1.100.0", "newer than 1.36.0")] {
            let reason = not_outdated(Some(kept), &current).unwrap();
            assert!(reason.contains(why), "{reason}");
        }
    }

    /// An indexed repository last rebuilt by `version`, with a checkout.
    fn add(state: &AppState, id: &str, version: Option<&str>) {
        let local = Path::new(&state.workspace_dir).join(id);
        std::fs::create_dir_all(local.join(".git")).unwrap();
        let mut repo = make_test_repo(id, &local, RepoStatus::Indexed);
        repo.last_full_rebuild_knot_version = version.map(str::to_string);
        state.registry.lock().unwrap().add_or_replace(repo).unwrap();
    }

    async fn state_with(dir: &TempDir, ids: &str) -> (Arc<AppState>, Receiver<IndexJob>) {
        let (state, jobs) = create_test_state_with_capacity(dir.path(), 4).await;
        for id in ids.split_whitespace() {
            add(&state, id, OLD);
        }
        (state, jobs)
    }

    /// `id:state` of each repository of a run.
    fn states(run: &RebuildRun) -> String {
        let states = run.repositories.iter().map(|repo| {
            let state = match &repo.state {
                RebuildState::Waiting => "waiting".to_string(),
                RebuildState::Running => "running".to_string(),
                RebuildState::Done => "done".to_string(),
                RebuildState::Failed { .. } => "failed".to_string(),
                RebuildState::Skipped { .. } => "skipped".to_string(),
                RebuildState::Blocked { blocked_by } => format!("blocked by {blocked_by}"),
            };
            format!("{}:{state}", repo.id)
        });
        states.collect::<Vec<_>>().join(", ")
    }

    /// A plan leaves out what is not outdated, keeps the order through a
    /// repository not asked for, blocks the consumers of one that cannot be
    /// rebuilt, and requests nothing.
    #[tokio::test]
    async fn test_a_plan_says_what_a_run_would_do() {
        let dir = TempDir::new().unwrap();
        let (state, mut jobs) = state_with(&dir, "app mid lib shop bare x y").await;
        let current = current_version().unwrap().to_string();
        add(&state, "same", Some(&current));
        add(&state, "newer", Some("999.0.0"));
        std::fs::remove_dir(dir.path().join("bare").join(".git")).unwrap();
        let edges = edges(&[
            ("app", "mid"),
            ("mid", "lib"),
            ("shop", "bare"),
            ("shop", "same"),
            ("x", "y"),
            ("y", "x"),
        ]);
        let run = plan(&state, &names("app lib shop bare x y same newer"), &edges).unwrap();
        assert_eq!(
            states(&run),
            "lib:waiting, bare:skipped, same:skipped, newer:skipped, x:waiting, y:waiting, \
             app:waiting, shop:blocked by bare"
        );
        assert_eq!(run.cycles, [["x", "y"]]);
        assert_eq!((run.run_id, run.knot_version), (None, current));
        assert!(jobs.try_recv().is_err());
        assert!(state.last_rebuild_run.get().is_none());
    }

    /// Issue #102: a repository the graph has no node of may be the library
    /// of any other, so it goes before them, whatever the registry's order.
    #[tokio::test]
    async fn test_a_repository_the_graph_does_not_know_goes_first() {
        let dir = TempDir::new().unwrap();
        let (state, _jobs) = state_with(&dir, "app shop base lib").await;
        let mut known = edges(&[("shop", "base")]);
        let ordered = |known: &RepoDependencies| {
            let run = plan(&state, &names("app shop base lib"), known).unwrap();
            let ids: Vec<String> = run.repositories.into_iter().map(|repo| repo.id).collect();
            ids.join(" ")
        };
        assert_eq!(ordered(&known), "app base lib shop");
        known.unknown.insert("lib".to_string());
        assert_eq!(ordered(&known), "lib app base shop");
    }

    /// Issue #104: a plan tells what the last index of each repository holds,
    /// and `null` where nothing does. The answers about a run do not.
    #[tokio::test]
    async fn test_a_plan_tells_the_extensions_of_each_repository() {
        let dir = TempDir::new().unwrap();
        let (state, _jobs) = state_with(&dir, "web busy corrupt bare").await;
        let mut saved = knot::pipeline::state::IndexState::default();
        saved.file_hashes.insert("src/a.ts".into(), "h".into());
        for id in ["web", "busy"] {
            saved.save(&dir.path().join(id).to_string_lossy()).unwrap();
        }
        let corrupt = dir.path().join("corrupt").join(".knot");
        std::fs::create_dir(&corrupt).unwrap();
        std::fs::write(corrupt.join("index_state.json"), "{").unwrap();
        state
            .registry
            .lock()
            .unwrap()
            .request_job("busy", JobKind::Pull)
            .unwrap();

        let selected = names("web busy corrupt bare");
        let known = RepoDependencies::default();
        let run = describe_plan(&state, &selected, &known).await.unwrap();
        let answer = serde_json::to_value(&run.repositories).unwrap();
        let of = |id: &str, extensions: serde_json::Value| {
            serde_json::json!({
                "id": id, "state": "waiting", "extensions": extensions,
                "last_full_rebuild_knot_version": "1.0.0",
            })
        };
        let unknown = serde_json::Value::Null;
        assert_eq!(
            answer,
            serde_json::json!([
                of("web", serde_json::json!({"ts": 1})),
                of("busy", unknown.clone()),
                of("corrupt", unknown.clone()),
                of("bare", unknown),
            ])
        );

        let started = start(&state, &names("web"), &known).unwrap();
        assert_eq!(
            serde_json::to_value(&started.repositories).unwrap(),
            serde_json::json!([{"id": "web", "state": "waiting"}])
        );
    }

    /// Run the next job as the worker would. `succeed`: whether it does.
    async fn run_job(state: &AppState, jobs: &mut Receiver<IndexJob>, succeed: bool) -> String {
        let job = jobs.recv().await.unwrap();
        let id = job.repo_id().to_string();
        state.job_tx.received(&id);
        let version = current_version().unwrap().to_string();
        let mut registry = state.registry.lock().unwrap();
        registry.claim_job(&id, job.kind()).unwrap();
        if succeed {
            let clean_generation = registry.get(&id).unwrap().clean_generation;
            let done = CompletedJob {
                clean_generation,
                rebuilt_with: clean_generation.and(Some(version.as_str())),
                ..Default::default()
            };
            registry.complete_job(&id, done).unwrap();
        } else {
            registry.fail_job(&id, "no such branch".into()).unwrap();
        }
        id
    }

    async fn finished(state: &AppState) -> RebuildRun {
        loop {
            if let Some(run) = state.last_rebuild_run.get()
                && run.finished_at.is_some()
            {
                return run;
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    /// One repository at a time, each library before its consumers. Those of
    /// a library that failed are not requested; the others are.
    #[tokio::test(start_paused = true)]
    async fn test_a_run_blocks_the_consumers_of_a_failed_library_only() {
        let dir = TempDir::new().unwrap();
        let (state, mut jobs) = state_with(&dir, "app mid lib shop base").await;
        let edges = edges(&[("app", "mid"), ("mid", "lib"), ("shop", "base")]);
        // `mid` is not asked for: `app` depends on `lib` through it.
        let run = start(&state, &names("app lib shop base"), &edges).unwrap();
        assert!(run.run_id.is_some());

        assert_eq!(run_job(&state, &mut jobs, false).await, "lib");
        assert_eq!(run_job(&state, &mut jobs, true).await, "base");
        assert_eq!(run_job(&state, &mut jobs, true).await, "shop");
        let run = finished(&state).await;
        assert_eq!(
            states(&run),
            "lib:failed, base:done, shop:done, app:blocked by lib"
        );
        let lib = serde_json::to_value(&run.repositories[0]).unwrap();
        assert_eq!(
            lib,
            serde_json::json!({"id": "lib", "state": "failed", "reason": "no such branch"})
        );
        assert!(jobs.try_recv().is_err());

        // Asked for again, only what is left to do is.
        let again = start(&state, &names("app lib shop base"), &edges).unwrap();
        assert_eq!(
            states(&again),
            "lib:waiting, base:skipped, shop:skipped, app:waiting"
        );
    }

    /// Issue #121: a run whose last check Neo4j does not answer ends all the
    /// same, and says so rather than that there is nothing to look at.
    #[tokio::test(start_paused = true)]
    async fn test_a_run_says_when_its_follow_ups_are_unknown() {
        let dir = TempDir::new().unwrap();
        let (state, mut jobs) = state_with(&dir, "app lib").await;
        let told = |run: &RebuildRun| {
            (
                run.possible_follow_ups.clone(),
                run.possible_follow_ups_error.is_some(),
            )
        };
        let planned = plan(&state, &names("app lib"), &edges(&[])).unwrap();
        assert_eq!(told(&planned), (None, false));
        start(&state, &names("app lib"), &edges(&[])).unwrap();
        assert_eq!(run_job(&state, &mut jobs, true).await, "app");
        assert_eq!(told(&state.last_rebuild_run.get().unwrap()), (None, false));
        assert_eq!(run_job(&state, &mut jobs, true).await, "lib");
        let run = finished(&state).await;
        assert_eq!(states(&run), "app:done, lib:done");
        assert_eq!(told(&run), (None, true));

        // With one rebuilt there is no pair to look for.
        add(&state, "app", OLD);
        start(&state, &names("app lib"), &edges(&[])).unwrap();
        assert_eq!(run_job(&state, &mut jobs, true).await, "app");
        assert_eq!(told(&finished(&state).await), (Some(Vec::new()), false));
    }

    /// A run leaves a slot of the queue free, and waits for one.
    #[tokio::test(start_paused = true)]
    async fn test_a_run_waits_for_room_in_the_queue() {
        let dir = TempDir::new().unwrap();
        let (state, mut jobs) = state_with(&dir, "app").await;
        let other = |id: &str| JobKind::Pull.into_job(id.to_string());
        for id in ["a", "b", "c"] {
            state.job_tx.try_send(other(id)).unwrap();
        }
        start(&state, &names("app"), &edges(&[])).unwrap();
        tokio::time::sleep(POLL_INTERVAL * 5).await;
        assert_eq!(state.job_tx.capacity(), 1, "nothing requested");
        assert_eq!(
            states(&state.last_rebuild_run.get().unwrap()),
            "app:running"
        );

        assert_eq!(jobs.recv().await.unwrap().repo_id(), "a");
        tokio::time::sleep(POLL_INTERVAL * 5).await;
        assert_eq!(jobs.recv().await.unwrap().repo_id(), "b");
        assert_eq!(jobs.recv().await.unwrap().repo_id(), "c");
        assert_eq!(run_job(&state, &mut jobs, true).await, "app");
        assert_eq!(states(&finished(&state).await), "app:done");
    }

    /// One deleted while it waits is skipped, and holds up nobody.
    #[tokio::test(start_paused = true)]
    async fn test_a_repository_deleted_meanwhile_is_skipped() {
        let dir = TempDir::new().unwrap();
        let (state, mut jobs) = state_with(&dir, "lib app").await;
        start(&state, &names("app lib"), &edges(&[("app", "lib")])).unwrap();
        assert_eq!(jobs.recv().await.unwrap().repo_id(), "lib");
        state.registry.lock().unwrap().remove("lib").unwrap();
        assert_eq!(run_job(&state, &mut jobs, true).await, "app");
        assert_eq!(states(&finished(&state).await), "lib:skipped, app:done");
    }

    /// Only one run at a time, on this node or another, and none on a queue
    /// without a slot to spare.
    #[tokio::test]
    async fn test_a_second_run_is_refused() {
        let dir = TempDir::new().unwrap();
        let (state, _jobs) = state_with(&dir, "app").await;
        let refused = |state: &Arc<AppState>| match start(state, &names("app"), &edges(&[])) {
            Err(RunRefusal::Conflict(reason)) => reason,
            other => panic!("{other:?}"),
        };
        start(&state, &names("app"), &edges(&[])).unwrap();
        assert!(refused(&state).contains("on this node"));
        let (peer, _peer_jobs) = create_test_state_with_capacity(dir.path(), 4).await;
        assert!(refused(&peer).contains("another node"));

        let (small, _small_jobs) = create_test_state_with_capacity(dir.path(), 1).await;
        assert!(refused(&small).contains("KNOT_SERVER_QUEUE_CAPACITY=1"));
    }

    /// A job that ended is no rebuild by itself: a node of another version
    /// may have run it.
    #[test]
    fn test_only_a_rebuild_by_this_version_is_done() {
        let current = Version::new(1, 36, 0);
        let mut repo = make_test_repo("r", Path::new("/r"), RepoStatus::Queued);
        let state = |repo: &RepoEntry| ended(repo, &current).map(|outcome| outcome.state);
        repo.clean_generation = Some(1);
        assert_eq!(state(&repo), None);
        repo.status = RepoStatus::Error;
        repo.pending_job = Some(JobKind::Pull);
        assert_eq!(state(&repo), None, "the job requested meanwhile runs next");
        repo.pending_job = None;
        assert!(matches!(state(&repo), Some(RebuildState::Failed { .. })));

        repo.clean_generation = None;
        repo.status = RepoStatus::Indexed;
        for other in [None, Some("1.35.1".to_string())] {
            repo.last_full_rebuild_knot_version = other;
            assert!(matches!(state(&repo), Some(RebuildState::Failed { .. })));
        }
        // A sync requested during the rebuild follows it.
        repo.last_full_rebuild_knot_version = Some("1.36.0".into());
        repo.status = RepoStatus::Queued;
        assert_eq!(state(&repo), Some(RebuildState::Done));
    }
}
