use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::locking::acquire_file_lock_waiting;
use crate::models::{JobKind, RegistryData, RepoEntry, RepoStatus, VectorLocation};

/// What a job request did to a repository (see [`Registry::request_job`]).
#[derive(Debug, Clone, PartialEq)]
pub enum JobRequest {
    /// The repository is now `Queued`: the caller must enqueue the job, and
    /// move it back to `previous` if it cannot.
    Enqueue { previous: RepoStatus },
    /// A queued job already covers the request.
    AlreadyQueued,
    /// Recorded as the pending job: it runs after the running job, or
    /// upgrades the queued one.
    Deferred { status: RepoStatus },
}

impl JobRequest {
    /// Whether the caller must enqueue a job for the request. `queued_here`:
    /// whether its node has a job of the repository in its queue. A repository
    /// queued on another node only gets a job here too: that node may be gone,
    /// its queue with it (issue #79). If it is not, one of the two jobs is
    /// left over, and does no harm ([`Registry::claim_job`]).
    pub fn needs_job(&self, queued_here: bool) -> bool {
        match self {
            Self::Enqueue { .. } => true,
            Self::AlreadyQueued
            | Self::Deferred {
                status: RepoStatus::Queued,
            } => !queued_here,
            Self::Deferred { .. } => false,
        }
    }
}

/// Result of [`Registry::register`].
#[derive(Debug, Clone, PartialEq)]
pub struct Registration {
    pub replaced: bool,
    pub request: JobRequest,
}

/// What a job that succeeded leaves on its repository
/// ([`Registry::complete_job`]).
#[derive(Debug, Default)]
pub struct CompletedJob<'a> {
    /// The clean generation the job claimed, if it rebuilt the index from
    /// scratch: it is cleared unless a clean sync requested meanwhile has
    /// bumped it.
    pub clean_generation: Option<u64>,
    /// The knot version, when the job rebuilt the index from scratch (issue
    /// #51); an incremental job passes `None` and keeps the one recorded.
    pub rebuilt_with: Option<&'a str>,
    /// The source the job indexed (issue #57), `None` when unknown.
    pub source_revision: Option<&'a str>,
    /// Where the repository's vectors are (issue #89).
    pub vectors: VectorsSeen,
}

/// What Qdrant answered about a repository's vectors.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum VectorsSeen {
    /// It did not answer: what is recorded stays.
    #[default]
    Unknown,
    Nowhere,
    In(VectorLocation),
}

fn request_on_entry(entry: &mut RepoEntry, kind: JobKind) -> JobRequest {
    if entry.status == RepoStatus::Queued && kind == JobKind::Pull {
        return JobRequest::AlreadyQueued;
    }
    if entry.status == RepoStatus::Queued || entry.status.is_in_progress() {
        entry.pending_job = Some(entry.pending_job.map_or(kind, |p| p.max(kind)));
        return JobRequest::Deferred {
            status: entry.status.clone(),
        };
    }
    entry.queued_job = entry.queued_job.max(Some(kind));
    let previous = std::mem::replace(&mut entry.status, RepoStatus::Queued);
    JobRequest::Enqueue { previous }
}

/// Whether re-registering `old` as `url` keeps its index (issue #60): `url`
/// swaps the local working tree `old` is registered as for that tree's
/// `.git`, or back, or repeats such a switch whose job has not succeeded yet,
/// as a retry after its failure does.
fn keeps_index(old: &RepoEntry, url: &str) -> bool {
    crate::local_sync::is_working_tree_switch(&old.url, url) || (old.keep_index && old.url == url)
}

/// How long a registry write waits for another node's. A write takes a few
/// milliseconds; this only runs out when a holder is stuck.
const LOCK_TIMEOUT: Duration = Duration::from_secs(10);

/// The registry's files in the workspace.
pub const REGISTRY_FILE: &str = "repos.json";
pub const REGISTRY_LOCK_FILE: &str = "repos.json.lock";
pub const REGISTRY_TEMP_FILE: &str = "repos.json.tmp";

pub struct Registry {
    data: RegistryData,
    json_path: PathBuf,
    lock_path: PathBuf,
    last_load: SystemTime,
}

impl Registry {
    pub fn load_or_create(workspace_dir: &Path) -> anyhow::Result<Self> {
        fs::create_dir_all(workspace_dir)?;

        let json_path = workspace_dir.join(REGISTRY_FILE);
        let lock_path = workspace_dir.join(REGISTRY_LOCK_FILE);

        let _lock = acquire_file_lock_waiting(&lock_path, LOCK_TIMEOUT)?;

        let data = if json_path.exists() {
            let content = fs::read_to_string(&json_path)?;
            if content.trim().is_empty() {
                RegistryData {
                    repositories: Vec::new(),
                }
            } else {
                serde_json::from_str(&content).unwrap_or(RegistryData {
                    repositories: Vec::new(),
                })
            }
        } else {
            RegistryData {
                repositories: Vec::new(),
            }
        };

        Ok(Self {
            data,
            json_path,
            lock_path,
            last_load: SystemTime::now(),
        })
    }

    fn mutate<F, R>(&mut self, f: F) -> anyhow::Result<R>
    where
        F: FnOnce(&mut RegistryData) -> anyhow::Result<R>,
    {
        // The in-memory Mutex<Registry> in AppState still serializes same-instance access;
        // the file lock serializes cross-instance access. This is required for a
        // multi-instance shared workspace to ensure NFS-safe atomic RMW. Another
        // node's write is waited for: failing at once dropped jobs.
        let _lock = acquire_file_lock_waiting(&self.lock_path, LOCK_TIMEOUT)?;

        // A file that reads empty or does not parse is refused, not read as
        // an empty registry: saving the mutation over it dropped every other
        // registration, and their running jobs then deleted their index as if
        // the repositories had been deleted (issue #67).
        if self.json_path.exists() {
            let content = fs::read_to_string(&self.json_path)?;
            anyhow::ensure!(
                !content.trim().is_empty(),
                "the registry {} is empty; refusing to write it until it is \
                 restored or deleted",
                self.json_path.display()
            );
            self.data = serde_json::from_str(&content).map_err(|e| {
                anyhow::anyhow!(
                    "the registry {} cannot be parsed ({e}); refusing to write it \
                     until it is restored or deleted",
                    self.json_path.display()
                )
            })?;
            self.last_load = SystemTime::now();
        }

        let res = f(&mut self.data)?;

        let json = serde_json::to_string_pretty(&self.data)?;
        let temp_path = self.json_path.with_file_name(REGISTRY_TEMP_FILE);
        crate::fs_utils::write_file_atomically_with_temp(&self.json_path, &temp_path, &json)?;
        Ok(res)
    }

    fn reload_if_stale(&mut self) -> anyhow::Result<()> {
        if !self.json_path.exists() {
            return Ok(());
        }
        let mtime = match fs::metadata(&self.json_path) {
            Ok(m) => m.modified().ok(),
            Err(_) => None,
        };
        let stale = match mtime {
            Some(t) => t > self.last_load,
            None => fs::metadata(&self.json_path).map(|m| m.len()).unwrap_or(0) != 0,
        };
        if stale
            && let Ok(content) = fs::read_to_string(&self.json_path)
            && let Ok(parsed) = serde_json::from_str::<RegistryData>(&content)
        {
            self.data = parsed;
            self.last_load = SystemTime::now();
        }
        Ok(())
    }

    /// Atomically add `entry` or replace an existing one with the same id.
    /// Returns `true` if an existing entry was replaced, `false` if the
    /// entry was newly added.
    ///
    /// The replacement happens before the save so the registry is never
    /// observable in a state with two entries sharing the same id, even on
    /// a crash between the two mutations. (The on-disk `repos.json` is only
    /// written once, atomically with respect to the lock.)
    #[cfg(test)]
    pub fn add_or_replace(&mut self, entry: RepoEntry) -> anyhow::Result<bool> {
        self.mutate(|data| {
            let replaced = data.repositories.iter().position(|r| r.id == entry.id);
            let was_replaced = replaced.is_some();
            if let Some(idx) = replaced {
                data.repositories.remove(idx);
            }
            data.repositories.push(entry);
            Ok(was_replaced)
        })
    }

    /// Remove the repository `id` and return its entry.
    pub fn remove(&mut self, id: &str) -> anyhow::Result<RepoEntry> {
        self.mutate(|data| {
            let index = data
                .repositories
                .iter()
                .position(|r| r.id == id)
                .ok_or_else(|| anyhow::anyhow!("Repository '{}' not found", id))?;
            Ok(data.repositories.remove(index))
        })
    }

    /// Whether `id` is registered, read from the registry file itself rather
    /// than from the cache, which an mtime may keep stale. Unlike the other
    /// readers, a missing, empty or unparseable file is an error, not an
    /// empty registry: a caller deciding to delete a repository's data must
    /// not do so on a doubt (issue #52).
    pub fn is_registered(&self, id: &str) -> anyhow::Result<bool> {
        let content = fs::read_to_string(&self.json_path)?;
        anyhow::ensure!(
            !content.trim().is_empty(),
            "{} is empty",
            self.json_path.display()
        );
        let data: RegistryData = serde_json::from_str(&content)?;
        Ok(data.repositories.iter().any(|r| r.id == id))
    }

    pub fn get(&mut self, id: &str) -> Option<&RepoEntry> {
        let _ = self.reload_if_stale();
        self.data.repositories.iter().find(|r| r.id == id)
    }

    pub fn list(&mut self) -> &[RepoEntry] {
        let _ = self.reload_if_stale();
        &self.data.repositories
    }

    /// Apply `f` to the entry with `id` as one atomic registry mutation.
    fn mutate_entry<F, R>(&mut self, id: &str, f: F) -> anyhow::Result<R>
    where
        F: FnOnce(&mut RepoEntry) -> R,
    {
        self.mutate(|data| {
            let entry = data
                .repositories
                .iter_mut()
                .find(|r| r.id == id)
                .ok_or_else(|| anyhow::anyhow!("Repository '{}' not found", id))?;
            Ok(f(entry))
        })
    }

    pub fn update_status(&mut self, id: &str, status: RepoStatus) -> anyhow::Result<()> {
        self.mutate_entry(id, |entry| entry.status = status)
    }

    pub fn transition_status(
        &mut self,
        id: &str,
        from: &[RepoStatus],
        to: RepoStatus,
    ) -> anyhow::Result<bool> {
        self.mutate_entry(id, |entry| {
            if !from.contains(&entry.status) {
                return false;
            }
            entry.status = to;
            true
        })
    }

    /// Queue `id`, whose job was lost or never enqueued, for a `kind` job, if
    /// its status is one of `from`. Returns whether it was.
    pub fn requeue(
        &mut self,
        id: &str,
        from: &[RepoStatus],
        kind: JobKind,
    ) -> anyhow::Result<bool> {
        self.mutate_entry(id, |entry| {
            let requeued = from.contains(&entry.status);
            if requeued {
                entry.status = RepoStatus::Queued;
                entry.queued_job = entry.queued_job.max(Some(kind));
            }
            requeued
        })
    }

    /// Record a request for a `kind` job on `id`, atomically. Returns `None`
    /// when the repository does not exist.
    ///
    /// - Idle (`pending`, `indexed`, `error`): the status becomes `Queued` and
    ///   the caller must enqueue the job ([`JobRequest::Enqueue`]).
    /// - `Queued` with a `Pull` requested: the queued job covers it.
    /// - `Queued` with a `Clone` requested, or a job running: the request is
    ///   kept in `pending_job` and the status is left alone. The worker
    ///   upgrades the queued job when it claims it, or runs the request after
    ///   the running job ([`Registry::complete_job`]).
    pub fn request_job(&mut self, id: &str, kind: JobKind) -> anyhow::Result<Option<JobRequest>> {
        self.mutate(|data| {
            let Some(entry) = data.repositories.iter_mut().find(|r| r.id == id) else {
                return Ok(None);
            };
            Ok(Some(request_on_entry(entry, kind)))
        })
    }

    /// Record a clean sync of `id` (issue #44): bump its clean generation and
    /// request a `Pull` as [`Registry::request_job`] does. Whichever job runs
    /// next rebuilds the index from every file. Returns the request and the
    /// new generation, or `None` when the repository does not exist.
    pub fn request_clean_sync(&mut self, id: &str) -> anyhow::Result<Option<(JobRequest, u64)>> {
        self.mutate(|data| {
            let Some(entry) = data.repositories.iter_mut().find(|r| r.id == id) else {
                return Ok(None);
            };
            let generation = entry.clean_generation.map_or(1, |g| g + 1);
            entry.clean_generation = Some(generation);
            Ok(Some((request_on_entry(entry, JobKind::Pull), generation)))
        })
    }

    /// Undo a request whose job could not be enqueued: the repository goes
    /// back from `Queued` to `previous`, and a clean sync's generation back to
    /// the one before it, unless another request has bumped it since. A
    /// generation counts up from 1, so the one before `g` is `g - 1`, or none
    /// for 1. A `Pending` repository still waits for its job.
    pub fn withdraw_request(
        &mut self,
        id: &str,
        previous: RepoStatus,
        clean_generation: Option<u64>,
    ) -> anyhow::Result<()> {
        self.mutate_entry(id, |entry| {
            if entry.status == RepoStatus::Queued {
                if !matches!(previous, RepoStatus::Queued | RepoStatus::Pending) {
                    entry.queued_job = None;
                }
                entry.status = previous;
            }
            if let Some(generation) = clean_generation
                && entry.clean_generation == Some(generation)
            {
                entry.clean_generation = Some(generation - 1).filter(|&g| g > 0);
            }
        })
    }

    /// Add `entry`, or replace the entry with the same id, as a request for a
    /// `Clone` job (see [`Registry::request_job`]). A replacement keeps
    /// `last_indexed`: the index survives until the worker wipes it, and a job
    /// that fails before the wipe must not treat the repository as never
    /// indexed. It keeps `last_full_rebuild_knot_version` and
    /// `vectors_seen_in` for the same reason.
    /// It also keeps the status of a queued or running job, which would
    /// otherwise drop the new `Clone` as stale. It decides `keep_index`
    /// ([`keeps_index`]); a new entry has no index to keep.
    pub fn register(&mut self, mut entry: RepoEntry) -> anyhow::Result<Registration> {
        self.mutate(|data| {
            let existing = data.repositories.iter().position(|r| r.id == entry.id);
            let request = match existing {
                Some(idx) => {
                    let old = data.repositories.remove(idx);
                    entry.keep_index = keeps_index(&old, &entry.url);
                    entry.last_indexed = old.last_indexed;
                    entry.status = old.status;
                    entry.pending_job = old.pending_job;
                    entry.clean_generation = old.clean_generation;
                    entry.last_full_rebuild_knot_version = old.last_full_rebuild_knot_version;
                    entry.vectors_seen_in = old.vectors_seen_in;
                    request_on_entry(&mut entry, JobKind::Clone)
                }
                None => {
                    entry.status = RepoStatus::Pending;
                    entry.pending_job = None;
                    entry.last_full_rebuild_knot_version = None;
                    entry.keep_index = false;
                    request_on_entry(&mut entry, JobKind::Clone)
                }
            };
            data.repositories.push(entry);
            Ok(Registration {
                replaced: existing.is_some(),
                request,
            })
        })
    }

    /// Claim a queued repository: `Queued` becomes `Cloning` or `Pulling`.
    /// Returns the job to run, or `None` when the repository is not `Queued`
    /// (the job is stale). The job to run is the one recorded, a `Clone`
    /// superseding a `Pull`, whatever the `kind` of the job received: that one
    /// may be left over from a request another node has served, and a `Clone`
    /// left over must not wipe the index for a sync. `kind` only counts for a
    /// repository queued by a version before 0.26.0, which records none.
    pub fn claim_job(&mut self, id: &str, kind: JobKind) -> anyhow::Result<Option<JobKind>> {
        self.mutate_entry(id, |entry| {
            if entry.status != RepoStatus::Queued {
                return None;
            }
            let requested = entry.queued_job.take().max(entry.pending_job.take());
            let effective = requested.unwrap_or(kind);
            entry.status = match effective {
                JobKind::Clone => RepoStatus::Cloning,
                JobKind::Pull => RepoStatus::Pulling,
            };
            Some(effective)
        })
    }

    /// Undo a claim whose job could not take the repository lock: back to
    /// `Queued`, keeping the claimed job as pending so it is not lost.
    pub fn revert_claim(&mut self, id: &str, kind: JobKind) -> anyhow::Result<bool> {
        self.mutate_entry(id, |entry| {
            if !matches!(entry.status, RepoStatus::Cloning | RepoStatus::Pulling) {
                return false;
            }
            entry.status = RepoStatus::Queued;
            entry.pending_job = Some(entry.pending_job.map_or(kind, |p| p.max(kind)));
            true
        })
    }

    /// Record a successful job. Returns the job requested while it ran, if
    /// any: the repository is then left `Queued` for it (the caller enqueues
    /// it), otherwise it becomes `Indexed`.
    pub fn complete_job(
        &mut self,
        id: &str,
        job: CompletedJob<'_>,
    ) -> anyhow::Result<Option<JobKind>> {
        self.mutate_entry(id, |entry| {
            entry.last_indexed = Some(crate::time_utils::chrono_now());
            entry.last_error = None;
            entry.source_revision = job.source_revision.map(str::to_string);
            if job.clean_generation.is_some() && entry.clean_generation == job.clean_generation {
                entry.clean_generation = None;
            }
            if let Some(version) = job.rebuilt_with {
                entry.last_full_rebuild_knot_version = Some(version.to_string());
            }
            match job.vectors {
                VectorsSeen::Unknown => {}
                VectorsSeen::Nowhere => entry.vectors_seen_in = None,
                VectorsSeen::In(location) => entry.vectors_seen_in = Some(location),
            }
            // The switch is done, unless a registration made while the job
            // ran awaits its own `Clone`.
            if entry.pending_job != Some(JobKind::Clone) {
                entry.keep_index = false;
            }
            match entry.pending_job {
                Some(kind) => {
                    entry.status = RepoStatus::Queued;
                    Some(kind)
                }
                None => {
                    entry.status = RepoStatus::Indexed;
                    None
                }
            }
        })
    }

    /// Record in one write that the repositories `seen` have vectors in
    /// `location` (issue #89), but for those whose index has changed since
    /// they were read: the job that changed it has recorded its own.
    pub fn record_vectors(
        &mut self,
        seen: &[RepoEntry],
        location: &VectorLocation,
    ) -> anyhow::Result<()> {
        self.mutate(|data| {
            for entry in &mut data.repositories {
                if seen.iter().any(|earlier| entry.has_index_of(earlier)) {
                    entry.vectors_seen_in = Some(location.clone());
                }
            }
            Ok(())
        })
    }

    /// Record a failed job: the repository becomes `Error` with `error` as
    /// its `last_error`.
    pub fn fail_job(&mut self, id: &str, error: String) -> anyhow::Result<()> {
        self.mutate_entry(id, |entry| {
            entry.status = RepoStatus::Error;
            entry.last_error = Some(error);
        })
    }

    /// After a failure has been cleaned up, queue the job requested while the
    /// failed one ran, if any. Returns it so the caller can enqueue it.
    pub fn requeue_pending(&mut self, id: &str) -> anyhow::Result<Option<JobKind>> {
        self.mutate_entry(id, |entry| {
            if entry.status != RepoStatus::Error {
                return None;
            }
            let kind = entry.pending_job?;
            entry.status = RepoStatus::Queued;
            Some(kind)
        })
    }

    #[cfg(test)]
    pub fn update_last_indexed(&mut self, id: &str) -> anyhow::Result<()> {
        self.mutate_entry(id, |entry| {
            entry.last_indexed = Some(crate::time_utils::chrono_now());
        })
    }

    /// Forget the last successful index, once the worker has wiped it.
    pub fn clear_last_indexed(&mut self, id: &str) -> anyhow::Result<()> {
        self.mutate_entry(id, |entry| entry.last_indexed = None)
    }

    /// Forget which knot version last rebuilt the index (issue #51), as a
    /// job starts deleting it: until that job completes, the index is no
    /// longer the one that version built.
    pub fn forget_full_rebuild(&mut self, id: &str) -> anyhow::Result<()> {
        self.mutate_entry(id, |entry| entry.last_full_rebuild_knot_version = None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locking::acquire_file_lock;
    use crate::models::{AuthType, JobKind, RepoEntry, RepoStatus};
    use tempfile::TempDir;

    fn make_entry(id: &str, url: &str, local_path: &str) -> RepoEntry {
        RepoEntry {
            id: id.to_string(),
            url: url.to_string(),
            auth_type: AuthType::Ssh,
            local_path: local_path.to_string(),
            branch: "main".to_string(),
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
        }
    }

    fn registry_with(status: RepoStatus) -> (TempDir, Registry) {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        let mut repo = make_entry("r1", "git@github.com:org/r1.git", "/tmp/r1");
        repo.status = status;
        registry.add_or_replace(repo).unwrap();
        (dir, registry)
    }

    #[test]
    fn test_request_job_on_idle_repo_queues_it() {
        for status in [RepoStatus::Indexed, RepoStatus::Error, RepoStatus::Pending] {
            let (_dir, mut registry) = registry_with(status.clone());
            let req = registry.request_job("r1", JobKind::Pull).unwrap();
            assert_eq!(req, Some(JobRequest::Enqueue { previous: status }));
            let entry = registry.get("r1").unwrap();
            assert_eq!(entry.status, RepoStatus::Queued);
            assert_eq!(entry.pending_job, None);
        }
    }

    /// Issue #52: a delete another registry instance wrote is seen at once,
    /// and a missing, empty or unparseable file is an error, never "not
    /// registered".
    #[test]
    fn test_is_registered_reads_the_file_and_fails_on_a_doubt() {
        let (dir, registry) = registry_with(RepoStatus::Indexing);
        assert!(registry.is_registered("r1").unwrap());
        assert!(!registry.is_registered("ghost").unwrap());
        Registry::load_or_create(dir.path())
            .unwrap()
            .remove("r1")
            .unwrap();
        assert!(!registry.is_registered("r1").unwrap(), "the other's delete");

        let path = dir.path().join(REGISTRY_FILE);
        for content in ["", "  \n", "{ truncated"] {
            fs::write(&path, content).unwrap();
            assert!(registry.is_registered("r1").is_err(), "{content:?}");
        }
        fs::remove_file(&path).unwrap();
        assert!(registry.is_registered("r1").is_err(), "missing file");
    }

    /// Issue #82: the kind of the queued job is recorded until the claim,
    /// which runs it whatever job another node, or a restart, claims with. A
    /// request withdrawn takes it back, unless the repository still waits.
    #[test]
    fn test_queued_job_is_kept_until_the_claim() {
        let (_dir, mut registry) = registry_with(RepoStatus::Indexed);
        let queued = |registry: &mut Registry| registry.get("r1").unwrap().queued_job;
        let entry = make_entry("r1", "git@github.com:org/new.git", "/tmp/r1");
        registry.register(entry.clone()).unwrap();
        assert_eq!(queued(&mut registry), Some(JobKind::Clone));
        registry.request_job("r1", JobKind::Pull).unwrap();
        assert_eq!(queued(&mut registry), Some(JobKind::Clone));
        let claimed = registry.claim_job("r1", JobKind::Pull).unwrap();
        assert_eq!(claimed, Some(JobKind::Clone));
        assert_eq!(queued(&mut registry), None);

        // A registration whose job did not fit in the queue: a sync that does
        // not fit either leaves it waiting.
        registry.fail_job("r1", "failed".into()).unwrap();
        registry.register(entry).unwrap();
        registry.update_status("r1", RepoStatus::Pending).unwrap();
        registry.request_job("r1", JobKind::Pull).unwrap();
        registry
            .withdraw_request("r1", RepoStatus::Pending, None)
            .unwrap();
        assert_eq!(queued(&mut registry), Some(JobKind::Clone));

        registry.update_status("r1", RepoStatus::Queued).unwrap();
        registry
            .withdraw_request("r1", RepoStatus::Error, None)
            .unwrap();
        assert_eq!(queued(&mut registry), None);
    }

    /// Issue #79: a `Clone` left over in the queue of a node, another one
    /// having served that registration, does not wipe the index for a sync
    /// requested since, nor for one that is recovered: the claim runs the job
    /// recorded. Earlier versions recorded none.
    #[test]
    fn test_a_clone_left_over_runs_the_job_recorded() {
        let (_dir, mut registry) = registry_with(RepoStatus::Indexed);
        registry.request_job("r1", JobKind::Pull).unwrap();
        let claim = |registry: &mut Registry| registry.claim_job("r1", JobKind::Clone).unwrap();
        assert_eq!(claim(&mut registry), Some(JobKind::Pull));

        let running = [RepoStatus::Pulling];
        assert!(registry.requeue("r1", &running, JobKind::Pull).unwrap());
        assert!(!registry.requeue("r1", &running, JobKind::Clone).unwrap());
        assert_eq!(claim(&mut registry), Some(JobKind::Pull));

        registry.update_status("r1", RepoStatus::Queued).unwrap();
        assert_eq!(claim(&mut registry), Some(JobKind::Clone));
    }

    #[test]
    fn test_request_job_on_missing_repo_returns_none() {
        let (_dir, mut registry) = registry_with(RepoStatus::Indexed);
        assert_eq!(registry.request_job("ghost", JobKind::Pull).unwrap(), None);
    }

    /// Issue #17: a request during a running job keeps the in-progress status
    /// and is recorded as pending instead of being reported as `queued`.
    #[test]
    fn test_request_job_during_running_job_is_deferred() {
        for status in [
            RepoStatus::Cloning,
            RepoStatus::Pulling,
            RepoStatus::Indexing,
        ] {
            let (_dir, mut registry) = registry_with(status.clone());
            let req = registry.request_job("r1", JobKind::Pull).unwrap();
            assert_eq!(
                req,
                Some(JobRequest::Deferred {
                    status: status.clone()
                })
            );
            let entry = registry.get("r1").unwrap();
            assert_eq!(entry.status, status);
            assert_eq!(entry.pending_job, Some(JobKind::Pull));
        }
    }

    #[test]
    fn test_request_pull_on_queued_repo_is_already_queued() {
        let (_dir, mut registry) = registry_with(RepoStatus::Queued);
        let req = registry.request_job("r1", JobKind::Pull).unwrap();
        assert_eq!(req, Some(JobRequest::AlreadyQueued));
        assert_eq!(registry.get("r1").unwrap().pending_job, None);
    }

    #[test]
    fn test_several_requests_collapse_into_one_pending_job() {
        let (_dir, mut registry) = registry_with(RepoStatus::Indexing);
        for _ in 0..3 {
            registry.request_job("r1", JobKind::Pull).unwrap();
        }
        assert_eq!(registry.get("r1").unwrap().pending_job, Some(JobKind::Pull));
        registry.request_job("r1", JobKind::Clone).unwrap();
        registry.request_job("r1", JobKind::Pull).unwrap();
        assert_eq!(
            registry.get("r1").unwrap().pending_job,
            Some(JobKind::Clone),
            "a Clone supersedes a Pull and is not downgraded"
        );
    }

    #[test]
    fn test_complete_job_without_pending_marks_indexed() {
        let (_dir, mut registry) = registry_with(RepoStatus::Indexing);
        registry.fail_job("r1", "old".into()).unwrap();
        registry.update_status("r1", RepoStatus::Indexing).unwrap();
        assert_eq!(
            registry
                .complete_job("r1", CompletedJob::default())
                .unwrap(),
            None
        );
        let entry = registry.get("r1").unwrap();
        assert_eq!(entry.status, RepoStatus::Indexed);
        assert!(entry.last_indexed.is_some());
        assert_eq!(entry.last_error, None, "a success clears last_error");
    }

    #[test]
    fn test_complete_job_with_pending_queues_it_until_claimed() {
        let (_dir, mut registry) = registry_with(RepoStatus::Indexing);
        registry.request_job("r1", JobKind::Pull).unwrap();
        assert_eq!(
            registry
                .complete_job("r1", CompletedJob::default())
                .unwrap(),
            Some(JobKind::Pull)
        );
        assert_eq!(registry.get("r1").unwrap().status, RepoStatus::Queued);

        assert_eq!(
            registry.claim_job("r1", JobKind::Pull).unwrap(),
            Some(JobKind::Pull)
        );
        let entry = registry.get("r1").unwrap();
        assert_eq!(entry.status, RepoStatus::Pulling);
        assert_eq!(entry.pending_job, None);
    }

    #[test]
    fn test_claim_upgrades_a_queued_pull_to_a_pending_clone() {
        let (_dir, mut registry) = registry_with(RepoStatus::Queued);
        registry.request_job("r1", JobKind::Clone).unwrap();
        assert_eq!(
            registry.claim_job("r1", JobKind::Pull).unwrap(),
            Some(JobKind::Clone)
        );
        assert_eq!(registry.get("r1").unwrap().status, RepoStatus::Cloning);
        // The Clone job queued alongside is now stale.
        assert_eq!(registry.claim_job("r1", JobKind::Clone).unwrap(), None);
    }

    #[test]
    fn test_fail_job_records_error_and_requeue_pending() {
        let (_dir, mut registry) = registry_with(RepoStatus::Pulling);
        registry.request_job("r1", JobKind::Pull).unwrap();
        registry.fail_job("r1", "git fetch failed".into()).unwrap();
        let entry = registry.get("r1").unwrap();
        assert_eq!(entry.status, RepoStatus::Error);
        assert_eq!(entry.last_error.as_deref(), Some("git fetch failed"));

        assert_eq!(registry.requeue_pending("r1").unwrap(), Some(JobKind::Pull));
        let entry = registry.get("r1").unwrap();
        assert_eq!(entry.status, RepoStatus::Queued);
        assert_eq!(
            entry.last_error.as_deref(),
            Some("git fetch failed"),
            "the reason stays visible until a job succeeds"
        );
    }

    #[test]
    fn test_requeue_pending_without_pending_keeps_error() {
        let (_dir, mut registry) = registry_with(RepoStatus::Pulling);
        registry.fail_job("r1", "boom".into()).unwrap();
        assert_eq!(registry.requeue_pending("r1").unwrap(), None);
        assert_eq!(registry.get("r1").unwrap().status, RepoStatus::Error);
    }

    #[test]
    fn test_revert_claim_keeps_the_claimed_job_pending() {
        let (_dir, mut registry) = registry_with(RepoStatus::Cloning);
        assert!(registry.revert_claim("r1", JobKind::Clone).unwrap());
        let entry = registry.get("r1").unwrap();
        assert_eq!(entry.status, RepoStatus::Queued);
        assert_eq!(entry.pending_job, Some(JobKind::Clone));

        let (_dir, mut registry) = registry_with(RepoStatus::Indexing);
        assert!(!registry.revert_claim("r1", JobKind::Pull).unwrap());
        assert_eq!(registry.get("r1").unwrap().status, RepoStatus::Indexing);
    }

    /// Issue #44: a clean sync bumps the generation and requests a Pull,
    /// whatever the repository is doing.
    #[test]
    fn test_request_clean_sync_bumps_the_generation() {
        let (_dir, mut registry) = registry_with(RepoStatus::Indexed);
        assert_eq!(
            registry.request_clean_sync("r1").unwrap(),
            Some((
                JobRequest::Enqueue {
                    previous: RepoStatus::Indexed
                },
                1
            ))
        );
        assert_eq!(
            registry.request_clean_sync("r1").unwrap(),
            Some((JobRequest::AlreadyQueued, 2)),
            "the queued job runs the clean pass"
        );
        registry.update_status("r1", RepoStatus::Indexing).unwrap();
        assert_eq!(
            registry.request_clean_sync("r1").unwrap(),
            Some((
                JobRequest::Deferred {
                    status: RepoStatus::Indexing
                },
                3
            ))
        );
        let entry = registry.get("r1").unwrap();
        assert_eq!(entry.clean_generation, Some(3));
        assert_eq!(entry.pending_job, Some(JobKind::Pull));
        assert_eq!(registry.request_clean_sync("ghost").unwrap(), None);
    }

    /// Issue #44: a job clears only the generation it claimed, so a clean
    /// sync requested while it ran runs again.
    #[test]
    fn test_complete_job_clears_only_the_claimed_generation() {
        let (_dir, mut registry) = registry_with(RepoStatus::Indexed);
        registry.request_clean_sync("r1").unwrap();
        registry.claim_job("r1", JobKind::Pull).unwrap();
        registry.request_clean_sync("r1").unwrap();
        assert_eq!(
            registry
                .complete_job(
                    "r1",
                    CompletedJob {
                        clean_generation: Some(1),
                        ..Default::default()
                    }
                )
                .unwrap(),
            Some(JobKind::Pull)
        );
        assert_eq!(registry.get("r1").unwrap().clean_generation, Some(2));

        registry.claim_job("r1", JobKind::Pull).unwrap();
        assert_eq!(
            registry
                .complete_job("r1", CompletedJob::default())
                .unwrap(),
            None
        );
        assert_eq!(
            registry.get("r1").unwrap().clean_generation,
            Some(2),
            "a job that did not claim it leaves it"
        );
        registry.update_status("r1", RepoStatus::Indexing).unwrap();
        registry
            .complete_job(
                "r1",
                CompletedJob {
                    clean_generation: Some(2),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(registry.get("r1").unwrap().clean_generation, None);
    }

    /// Issue #51: only a job that rebuilt the index records its knot version;
    /// an incremental job, a failure before the wipe and a re-registration
    /// keep the one recorded; a rebuild that starts and fails leaves none.
    #[test]
    fn test_last_full_rebuild_knot_version_lifecycle() {
        let (_dir, mut registry) = registry_with(RepoStatus::Indexed);
        let version = |registry: &mut Registry| {
            registry
                .get("r1")
                .unwrap()
                .last_full_rebuild_knot_version
                .clone()
        };
        assert_eq!(version(&mut registry), None);

        registry.request_clean_sync("r1").unwrap();
        registry.claim_job("r1", JobKind::Pull).unwrap();
        registry
            .complete_job(
                "r1",
                CompletedJob {
                    clean_generation: Some(1),
                    rebuilt_with: Some("1.24.2"),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(version(&mut registry).as_deref(), Some("1.24.2"));

        registry.request_job("r1", JobKind::Pull).unwrap();
        registry.claim_job("r1", JobKind::Pull).unwrap();
        registry
            .complete_job("r1", CompletedJob::default())
            .unwrap();
        assert_eq!(
            version(&mut registry).as_deref(),
            Some("1.24.2"),
            "an incremental sync keeps it"
        );

        registry
            .register(make_entry("r1", "git@github.com:org/r1.git", "/tmp/r1"))
            .unwrap();
        registry.claim_job("r1", JobKind::Clone).unwrap();
        registry.fail_job("r1", "ls-remote failed".into()).unwrap();
        assert_eq!(
            version(&mut registry).as_deref(),
            Some("1.24.2"),
            "a re-registration whose fetch fails before the wipe keeps it"
        );

        registry.request_job("r1", JobKind::Clone).unwrap();
        registry.claim_job("r1", JobKind::Clone).unwrap();
        registry.forget_full_rebuild("r1").unwrap();
        registry.fail_job("r1", "clone failed".into()).unwrap();
        assert_eq!(version(&mut registry), None, "a failed rebuild leaves none");

        registry.request_job("r1", JobKind::Clone).unwrap();
        registry.claim_job("r1", JobKind::Clone).unwrap();
        registry.forget_full_rebuild("r1").unwrap();
        registry
            .complete_job(
                "r1",
                CompletedJob {
                    rebuilt_with: Some("1.25.0"),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(version(&mut registry).as_deref(), Some("1.25.0"));
    }

    /// Issue #51: an entry written by an older version has no rebuild
    /// version, and one without a rebuild version is written without it.
    #[test]
    fn test_last_full_rebuild_knot_version_of_a_legacy_entry() {
        let legacy = r#"{"id":"r1","url":"git@github.com:org/r1.git","auth_type":"ssh",
            "local_path":"/tmp/r1","branch":"main","status":"indexed"}"#;
        let entry: RepoEntry = serde_json::from_str(legacy).unwrap();
        assert_eq!(entry.last_full_rebuild_knot_version, None);
        let json = serde_json::to_value(&entry).unwrap();
        assert!(json.get("last_full_rebuild_knot_version").is_none());
        assert!(!entry.keep_index, "issue #60");
        assert!(json.get("keep_index").is_none(), "issue #60");
        assert_eq!(entry.queued_job, None, "issue #82");
        assert!(json.get("queued_job").is_none(), "issue #82");
    }

    /// Issue #60: a new entry never keeps an index; a replacement keeps it
    /// for a switch between a working tree and its `.git`, and for the same
    /// URL again until a job succeeds, unless a registration made meanwhile
    /// awaits its own `Clone`.
    #[test]
    fn test_keep_index_lasts_until_a_job_succeeds() {
        let (dir, mut registry) = registry_with(RepoStatus::Indexed);
        let tree = dir.path().join("app");
        fs::create_dir_all(tree.join(".git")).unwrap();
        let tree_url = tree.to_string_lossy().into_owned();
        let git_url = tree.join(".git").to_string_lossy().into_owned();
        let keeps = |registry: &mut Registry| registry.get("app").unwrap().keep_index;
        let register = |registry: &mut Registry, url: &str, keep_index: bool| {
            let mut entry = make_entry("app", url, "/tmp/app");
            entry.keep_index = keep_index;
            registry.register(entry).unwrap();
        };

        register(&mut registry, &tree_url, true);
        assert!(!keeps(&mut registry), "a new entry has no index to keep");
        registry
            .complete_job("app", CompletedJob::default())
            .unwrap();
        register(&mut registry, &git_url, false);
        assert!(keeps(&mut registry), "the switch to the .git");
        registry.fail_job("app", "failed".into()).unwrap();
        register(&mut registry, &git_url, false);
        assert!(keeps(&mut registry), "a retry of the failed switch");
        registry.claim_job("app", JobKind::Clone).unwrap();
        register(&mut registry, &tree_url, false);
        registry
            .complete_job("app", CompletedJob::default())
            .unwrap();
        assert!(keeps(&mut registry), "the switch back awaits its Clone");
        registry.claim_job("app", JobKind::Clone).unwrap();
        registry.request_job("app", JobKind::Pull).unwrap();
        registry
            .complete_job("app", CompletedJob::default())
            .unwrap();
        assert!(
            !keeps(&mut registry),
            "the switch back succeeded, a sync pending after it"
        );
        register(&mut registry, &tree_url, true);
        assert!(!keeps(&mut registry), "the same URL again rebuilds");
    }

    /// Issue #57: each successful job records the source it indexed, an
    /// unknown one included, so that a stale revision never vouches for it;
    /// a failed job and a legacy entry have none.
    #[test]
    fn test_source_revision_is_the_last_successful_jobs() {
        let (_dir, mut registry) = registry_with(RepoStatus::Indexed);
        let revision =
            |registry: &mut Registry| registry.get("r1").unwrap().source_revision.clone();
        assert_eq!(revision(&mut registry), None);

        registry.request_job("r1", JobKind::Pull).unwrap();
        registry.claim_job("r1", JobKind::Pull).unwrap();
        registry
            .complete_job(
                "r1",
                CompletedJob {
                    source_revision: Some("abc"),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(revision(&mut registry).as_deref(), Some("abc"));

        registry.request_job("r1", JobKind::Pull).unwrap();
        registry.claim_job("r1", JobKind::Pull).unwrap();
        registry.fail_job("r1", "pull failed".into()).unwrap();
        assert_eq!(revision(&mut registry).as_deref(), Some("abc"));

        registry.request_job("r1", JobKind::Pull).unwrap();
        registry.claim_job("r1", JobKind::Pull).unwrap();
        registry
            .complete_job("r1", CompletedJob::default())
            .unwrap();
        assert_eq!(revision(&mut registry), None);

        let legacy = r#"{"id":"r1","url":"u","auth_type":"ssh","local_path":"/tmp/r1"}"#;
        let entry: RepoEntry = serde_json::from_str(legacy).unwrap();
        assert_eq!(entry.source_revision, None);
        assert!(
            serde_json::to_value(&entry)
                .unwrap()
                .get("source_revision")
                .is_none()
        );
    }

    /// Issue #89: a successful job records where its vectors are, or that
    /// there are none, unless Qdrant did not answer. A failed job, a
    /// re-registration and an entry written by an older version leave the
    /// record as it is.
    #[test]
    fn test_vectors_seen_in_is_what_the_last_job_saw() {
        let (_dir, mut registry) = registry_with(RepoStatus::Indexed);
        let here = VectorLocation {
            collection: "c".into(),
            embed_model: "m".into(),
        };
        let recorded =
            |registry: &mut Registry| registry.get("r1").unwrap().vectors_seen_in.clone();
        let complete = |registry: &mut Registry, vectors: VectorsSeen| {
            let job = CompletedJob {
                vectors,
                ..Default::default()
            };
            registry.complete_job("r1", job).unwrap();
        };
        complete(&mut registry, VectorsSeen::In(here.clone()));
        assert_eq!(recorded(&mut registry).as_ref(), Some(&here));
        complete(&mut registry, VectorsSeen::Unknown);
        registry.fail_job("r1", "pull failed".into()).unwrap();
        registry
            .register(make_entry("r1", "git@github.com:org/new.git", "/tmp/r1"))
            .unwrap();
        assert_eq!(recorded(&mut registry).as_ref(), Some(&here), "kept");
        complete(&mut registry, VectorsSeen::Nowhere);
        assert_eq!(recorded(&mut registry), None);

        let legacy = r#"{"id":"r1","url":"u","auth_type":"ssh","local_path":"/tmp/r1"}"#;
        let entry: RepoEntry = serde_json::from_str(legacy).unwrap();
        assert_eq!(entry.vectors_seen_in, None);
        let json = serde_json::to_value(&entry).unwrap();
        assert!(json.get("vectors_seen_in").is_none());
    }

    /// Issue #89: the vector check records what it saw only where the index
    /// is still the one it looked up.
    #[test]
    fn test_record_vectors_skips_an_index_that_changed() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        let ids = ["same", "synced", "moved", "running", "unseen"];
        for id in ids {
            registry.add_or_replace(make_entry(id, id, id)).unwrap();
        }
        let seen: Vec<RepoEntry> = registry.list()[..4].to_vec();
        registry.update_last_indexed("synced").unwrap();
        registry
            .add_or_replace(make_entry("moved", "another", "moved"))
            .unwrap();
        registry
            .update_status("running", RepoStatus::Pulling)
            .unwrap();
        let here = VectorLocation {
            collection: "c".into(),
            embed_model: "m".into(),
        };
        registry.record_vectors(&seen, &here).unwrap();

        let mut reloaded = Registry::load_or_create(dir.path()).unwrap();
        for id in ids {
            let recorded = reloaded.get(id).unwrap().vectors_seen_in.is_some();
            assert_eq!(recorded, id == "same", "{id}");
        }
    }

    /// Issue #44: a clean pass that fails keeps its generation for the next
    /// job, and a re-registration keeps it too.
    #[test]
    fn test_failed_clean_pass_and_registration_keep_the_generation() {
        let (_dir, mut registry) = registry_with(RepoStatus::Indexed);
        registry.request_clean_sync("r1").unwrap();
        registry.claim_job("r1", JobKind::Pull).unwrap();
        registry.fail_job("r1", "fetch failed".into()).unwrap();
        assert_eq!(registry.get("r1").unwrap().clean_generation, Some(1));
        registry
            .register(make_entry("r1", "git@github.com:org/r1.git", "/tmp/r1"))
            .unwrap();
        assert_eq!(registry.get("r1").unwrap().clean_generation, Some(1));
    }

    /// Issue #44: a request whose job could not be enqueued is withdrawn,
    /// its clean generation with it, but not a generation bumped since.
    #[test]
    fn test_withdraw_request_restores_status_and_generation() {
        let (_dir, mut registry) = registry_with(RepoStatus::Error);
        registry.request_clean_sync("r1").unwrap();
        registry.update_status("r1", RepoStatus::Error).unwrap();
        let (_, generation) = registry.request_clean_sync("r1").unwrap().unwrap();
        assert_eq!(generation, 2);
        registry
            .withdraw_request("r1", RepoStatus::Error, Some(2))
            .unwrap();
        let entry = registry.get("r1").unwrap();
        assert_eq!(entry.status, RepoStatus::Error);
        assert_eq!(entry.clean_generation, Some(1), "the failed pass's stays");

        registry
            .withdraw_request("r1", RepoStatus::Error, Some(1))
            .unwrap();
        assert_eq!(registry.get("r1").unwrap().clean_generation, None);

        registry.request_clean_sync("r1").unwrap();
        registry.request_clean_sync("r1").unwrap();
        registry
            .withdraw_request("r1", RepoStatus::Error, Some(1))
            .unwrap();
        assert_eq!(
            registry.get("r1").unwrap().clean_generation,
            Some(2),
            "a generation bumped since is left"
        );
    }

    #[test]
    fn test_register_new_entry_requests_enqueue() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        let reg = registry
            .register(make_entry("r1", "git@github.com:org/r1.git", "/tmp/r1"))
            .unwrap();
        assert!(!reg.replaced);
        assert_eq!(
            reg.request,
            JobRequest::Enqueue {
                previous: RepoStatus::Pending
            }
        );
        assert_eq!(registry.get("r1").unwrap().status, RepoStatus::Queued);
    }

    #[test]
    fn test_register_over_idle_entry_keeps_last_indexed() {
        let (_dir, mut registry) = registry_with(RepoStatus::Error);
        registry.update_last_indexed("r1").unwrap();
        let before = registry.get("r1").unwrap().last_indexed.clone();
        let mut entry = make_entry("r1", "git@github.com:org/new.git", "/tmp/r1");
        entry.last_error = None;
        let reg = registry.register(entry).unwrap();
        assert!(reg.replaced);
        assert_eq!(
            reg.request,
            JobRequest::Enqueue {
                previous: RepoStatus::Error
            }
        );
        let stored = registry.get("r1").unwrap();
        assert_eq!(stored.url, "git@github.com:org/new.git");
        assert_eq!(stored.status, RepoStatus::Queued);
        assert_eq!(stored.last_indexed, before);
    }

    /// Issue #17: a re-registration during a running job keeps the running
    /// status and leaves a pending Clone, instead of a Clone job the worker
    /// would drop as stale.
    #[test]
    fn test_register_during_running_job_defers_clone() {
        let (_dir, mut registry) = registry_with(RepoStatus::Indexing);
        let reg = registry
            .register(make_entry("r1", "git@github.com:org/new.git", "/tmp/r1"))
            .unwrap();
        assert!(reg.replaced);
        assert_eq!(
            reg.request,
            JobRequest::Deferred {
                status: RepoStatus::Indexing
            }
        );
        let stored = registry.get("r1").unwrap();
        assert_eq!(stored.url, "git@github.com:org/new.git");
        assert_eq!(stored.status, RepoStatus::Indexing);
        assert_eq!(stored.pending_job, Some(JobKind::Clone));

        assert_eq!(
            registry
                .complete_job("r1", CompletedJob::default())
                .unwrap(),
            Some(JobKind::Clone)
        );
        assert_eq!(
            registry.claim_job("r1", JobKind::Clone).unwrap(),
            Some(JobKind::Clone)
        );
    }

    #[test]
    fn test_create_empty_registry() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        assert!(registry.list().is_empty());
    }

    #[test]
    fn test_add_repository() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        let repo = make_entry("test-repo", "git@github.com:org/test.git", "/tmp/test-repo");
        registry.add_or_replace(repo.clone()).unwrap();

        let mut reloaded = Registry::load_or_create(dir.path()).unwrap();
        assert_eq!(reloaded.list().len(), 1);
        assert_eq!(reloaded.list()[0].id, "test-repo");
    }

    #[test]
    fn test_add_or_replace_inserts_new_entry() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        let repo = make_entry("new-repo", "git@github.com:org/new.git", "/tmp/new");
        let replaced = registry.add_or_replace(repo).unwrap();
        assert!(!replaced);
        assert_eq!(registry.list().len(), 1);
        assert_eq!(registry.list()[0].url, "git@github.com:org/new.git");
    }

    #[test]
    fn test_add_or_replace_overwrites_existing_entry() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        let old = make_entry("dup", "git@github.com:org/old.git", "/tmp/dup");
        registry.add_or_replace(old).unwrap();

        let updated = make_entry("dup", "git@github.com:org/new.git", "/tmp/dup");
        let replaced = registry.add_or_replace(updated).unwrap();
        assert!(replaced);
        assert_eq!(registry.list().len(), 1);
        assert_eq!(registry.list()[0].url, "git@github.com:org/new.git");

        // Reload to confirm the replacement was persisted.
        let mut reloaded = Registry::load_or_create(dir.path()).unwrap();
        assert_eq!(reloaded.list().len(), 1);
        assert_eq!(reloaded.list()[0].url, "git@github.com:org/new.git");
    }

    #[test]
    fn test_remove_repository() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        let repo = make_entry("to-remove", "git@github.com:org/remove.git", "/tmp/remove");
        registry.add_or_replace(repo).unwrap();
        registry.remove("to-remove").unwrap();
        assert!(registry.list().is_empty());
    }

    #[test]
    fn test_remove_nonexistent_returns_error() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        let result = registry.remove("ghost");
        assert!(result.is_err());
    }

    /// Issue #67: a registration over a registry file that reads empty or
    /// does not parse is refused, and leaves the file as it found it,
    /// rather than saving a registry holding only the new repository.
    #[test]
    fn test_mutation_over_an_unreadable_registry_is_refused() {
        for content in ["", "  \n", "{\"repositories\": [", "not json"] {
            let dir = TempDir::new().unwrap();
            let mut registry = Registry::load_or_create(dir.path()).unwrap();
            registry
                .add_or_replace(make_entry("keep", "/src/keep", "/tmp/keep"))
                .unwrap();
            registry
                .add_or_replace(make_entry("big", "/src/big", "/tmp/big"))
                .unwrap();
            let path = dir.path().join(REGISTRY_FILE);
            fs::write(&path, content).unwrap();

            let new = make_entry("new", "/src/new", "/tmp/new");
            assert!(registry.register(new).is_err(), "{content:?}");
            assert!(
                registry.update_status("big", RepoStatus::Indexed).is_err(),
                "{content:?}"
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), content);
            assert!(registry.is_registered("big").is_err(), "{content:?}");
            // The last good registry is still served to readers.
            let ids: Vec<_> = registry.list().iter().map(|r| r.id.clone()).collect();
            assert_eq!(ids, ["keep", "big"], "{content:?}");
        }
    }

    #[test]
    fn test_update_status() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        let repo = make_entry("r1", "git@github.com:org/r1.git", "/tmp/r1");
        registry.add_or_replace(repo).unwrap();
        registry.update_status("r1", RepoStatus::Indexing).unwrap();
        assert_eq!(registry.get("r1").unwrap().status, RepoStatus::Indexing);
    }

    #[test]
    fn test_update_last_indexed() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        let repo = make_entry("r1", "git@github.com:org/r1.git", "/tmp/r1");
        registry.add_or_replace(repo).unwrap();
        assert!(registry.get("r1").unwrap().last_indexed.is_none());
        registry.update_last_indexed("r1").unwrap();
        assert!(registry.get("r1").unwrap().last_indexed.is_some());
    }

    #[test]
    fn test_clear_last_indexed() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        let repo = make_entry("r1", "git@github.com:org/r1.git", "/tmp/r1");
        registry.add_or_replace(repo).unwrap();
        registry.update_last_indexed("r1").unwrap();
        registry.clear_last_indexed("r1").unwrap();
        assert!(registry.get("r1").unwrap().last_indexed.is_none());
        assert!(registry.clear_last_indexed("missing").is_err());
    }

    #[test]
    fn test_list_repositories() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        registry
            .add_or_replace(make_entry("a", "git@github.com:org/a.git", "/tmp/a"))
            .unwrap();
        registry
            .add_or_replace(make_entry("b", "git@github.com:org/b.git", "/tmp/b"))
            .unwrap();
        assert_eq!(registry.list().len(), 2);
    }

    #[test]
    fn test_get_repository() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        let repo = make_entry("target", "git@github.com:org/target.git", "/tmp/target");
        registry.add_or_replace(repo).unwrap();
        let found = registry.get("target").unwrap();
        assert_eq!(found.id, "target");
        assert!(registry.get("nonexistent").is_none());
    }

    #[test]
    fn test_transition_status_valid() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        let repo = make_entry("r1", "git@github.com:org/r1.git", "/tmp/r1");
        registry.add_or_replace(repo).unwrap();

        let ok = registry
            .transition_status(
                "r1",
                &[RepoStatus::Pending, RepoStatus::Indexed],
                RepoStatus::Cloning,
            )
            .unwrap();
        assert!(ok);
        assert_eq!(registry.get("r1").unwrap().status, RepoStatus::Cloning);
    }

    #[test]
    fn test_transition_status_rejected_when_current_not_in_from() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        let repo = make_entry("r1", "git@github.com:org/r1.git", "/tmp/r1");
        registry.add_or_replace(repo).unwrap();

        let ok = registry
            .transition_status(
                "r1",
                &[RepoStatus::Queued, RepoStatus::Cloning],
                RepoStatus::Indexing,
            )
            .unwrap();
        assert!(
            !ok,
            "transition should be rejected for Indexed -> Indexing via Queued/Cloning"
        );
        assert_eq!(registry.get("r1").unwrap().status, RepoStatus::Indexed);
    }

    #[test]
    fn test_transition_status_multiple_from_states() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        let repo = make_entry("r1", "git@github.com:org/r1.git", "/tmp/r1");
        registry.add_or_replace(repo).unwrap();

        let ok = registry
            .transition_status(
                "r1",
                &[RepoStatus::Indexed, RepoStatus::Pending, RepoStatus::Error],
                RepoStatus::Queued,
            )
            .unwrap();
        assert!(ok);
        assert_eq!(registry.get("r1").unwrap().status, RepoStatus::Queued);
    }

    #[test]
    fn test_transition_status_nonexistent_repo() {
        let dir = TempDir::new().unwrap();
        let mut registry = Registry::load_or_create(dir.path()).unwrap();
        let result =
            registry.transition_status("ghost", &[RepoStatus::Pending], RepoStatus::Queued);
        assert!(result.is_err());
    }

    #[test]
    fn test_stale_instance_sees_fresh_entry_on_mutation() {
        let dir = TempDir::new().unwrap();
        let mut r1 = Registry::load_or_create(dir.path()).unwrap();
        let mut r2 = Registry::load_or_create(dir.path()).unwrap();

        let repo = make_entry("alpha", "git@github.com:org/alpha.git", "/tmp/alpha");
        r1.add_or_replace(repo).unwrap();

        r2.update_status("alpha", RepoStatus::Queued).unwrap();

        let mut reloaded = Registry::load_or_create(dir.path()).unwrap();
        assert_eq!(reloaded.get("alpha").unwrap().status, RepoStatus::Queued);
    }

    #[test]
    fn test_stale_instance_does_not_clobber_holder_status() {
        let dir = TempDir::new().unwrap();
        let mut r1 = Registry::load_or_create(dir.path()).unwrap();

        let repo = make_entry("alpha", "git@github.com:org/alpha.git", "/tmp/alpha");
        r1.add_or_replace(repo).unwrap();
        r1.update_status("alpha", RepoStatus::Queued).unwrap();

        let mut r2 = Registry::load_or_create(dir.path()).unwrap();

        r1.transition_status("alpha", &[RepoStatus::Queued], RepoStatus::Indexing)
            .unwrap();

        let ok = r2
            .transition_status("alpha", &[RepoStatus::Queued], RepoStatus::Pulling)
            .unwrap();
        assert!(!ok);

        let mut reloaded = Registry::load_or_create(dir.path()).unwrap();
        assert_eq!(reloaded.get("alpha").unwrap().status, RepoStatus::Indexing);
    }

    #[test]
    fn test_mutation_preserves_last_indexed_from_other_instance() {
        let dir = TempDir::new().unwrap();
        let mut r1 = Registry::load_or_create(dir.path()).unwrap();
        let repo = make_entry("alpha", "git@github.com:org/alpha.git", "/tmp/alpha");
        r1.add_or_replace(repo).unwrap();

        let mut r2 = Registry::load_or_create(dir.path()).unwrap();

        r1.update_last_indexed("alpha").unwrap();

        r2.update_status("alpha", RepoStatus::Queued).unwrap();

        let mut reloaded = Registry::load_or_create(dir.path()).unwrap();
        assert_eq!(reloaded.get("alpha").unwrap().status, RepoStatus::Queued);
        assert!(reloaded.get("alpha").unwrap().last_indexed.is_some());
    }

    /// Two nodes writing the registry at once: the second waited for nothing
    /// and failed with "Resource temporarily unavailable (os error 11)", which
    /// dropped the job it was claiming.
    #[test]
    fn test_mutation_waits_while_another_node_holds_the_registry_lock() {
        let (dir, mut registry) = registry_with(RepoStatus::Queued);
        let held = acquire_file_lock(&dir.path().join("repos.json.lock")).unwrap();
        let other_node = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(held);
        });

        let started = std::time::Instant::now();
        let claimed = registry
            .claim_job("r1", JobKind::Pull)
            .expect("the claim waits for the other node's write");
        assert_eq!(claimed, Some(JobKind::Pull));
        assert!(started.elapsed() >= std::time::Duration::from_millis(150));
        other_node.join().unwrap();

        let mut reloaded = Registry::load_or_create(dir.path()).unwrap();
        assert_eq!(reloaded.get("r1").unwrap().status, RepoStatus::Pulling);
    }
}
