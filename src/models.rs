use crate::registry::Registry;
use knot::db::graph::GraphDb;
use knot::db::vector::VectorDb;
use knot::pipeline::embed::Embedder;
use knot::pipeline::progress::ProgressTracker;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum AuthType {
    Ssh,
    Https,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum RepoStatus {
    Pending,
    Queued,
    #[serde(alias = "idle")]
    Indexed,
    Cloning,
    Pulling,
    Indexing,
    Error,
}

impl std::fmt::Display for RepoStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pending => write!(f, "pending"),
            Self::Queued => write!(f, "queued"),
            Self::Indexed => write!(f, "indexed"),
            Self::Cloning => write!(f, "cloning"),
            Self::Pulling => write!(f, "pulling"),
            Self::Indexing => write!(f, "indexing"),
            Self::Error => write!(f, "error"),
        }
    }
}

impl RepoStatus {
    /// A job is running for the repository (between its claim and its end).
    pub fn is_in_progress(&self) -> bool {
        matches!(self, Self::Cloning | Self::Pulling | Self::Indexing)
    }
}

/// The kind of job requested for a repository. Ordered so that `Clone`
/// supersedes `Pull` when several requests are coalesced into one job.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum JobKind {
    Pull,
    Clone,
}

impl JobKind {
    pub fn into_job(self, repo_id: String) -> IndexJob {
        match self {
            Self::Pull => IndexJob::Pull { repo_id },
            Self::Clone => IndexJob::Clone { repo_id },
        }
    }
}

/// A repository as persisted in the registry file. It carries the webhook
/// secret, so it is never returned by the API: see [`RepoView`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoEntry {
    pub id: String,
    pub url: String,
    pub auth_type: AuthType,
    pub local_path: String,
    #[serde(default = "default_branch")]
    pub branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webhook_secret: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_indexed: Option<String>,
    #[serde(default = "default_status")]
    pub status: RepoStatus,
    /// Error of the last failed job, cleared by the next successful one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// The job the repository was `Queued` for, until it is claimed (issue
    /// #82): the job itself is only in the memory of the node that queued it,
    /// and a `Clone` recovered as a `Pull` would keep the checkout the
    /// registration replaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queued_job: Option<JobKind>,
    /// A job requested while the repository was queued or a job was running.
    /// The worker runs it once, after the current job (several requests
    /// collapse into one, a `Clone` superseding a `Pull`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_job: Option<JobKind>,
    /// Set by a clean sync (issue #44): the next job rebuilds the index from
    /// every file of the existing checkout. Each clean sync bumps it, and only
    /// a job that succeeds clears it, and only the generation it claimed, so
    /// a clean sync requested meanwhile, or one whose job failed, runs again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clean_generation: Option<u64>,
    /// The knot version of the last job that rebuilt the index from scratch
    /// and succeeded (issue #51): a clean pass, or a fresh clone or local
    /// mirror whose wipe was confirmed. Cleared when such a rebuild starts,
    /// so a rebuild that fails leaves it unset; kept by incremental syncs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_full_rebuild_knot_version: Option<String>,
    /// The source the last successful job indexed (issue #57): the commit a
    /// git checkout was at, or a fingerprint of the files a local sync
    /// mirrored ([`crate::local_sync::source_fingerprint`]). Unset when
    /// unknown. The change check compares it with the source's current one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_revision: Option<String>,
    /// Whether the last registration only swapped a local working tree for
    /// its own `.git`, or back (issue #60): a `Clone` then keeps the index
    /// and its saved state, and indexes the new checkout incrementally.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_index: bool,
    /// Where the repository was last seen with vectors (issue #89). Unset
    /// when its last job left it none, or nobody has looked: the vector check
    /// then cannot tell vectors that are gone from those that never were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vectors_seen_in: Option<VectorLocation>,
}

/// A Qdrant collection, and the embedding model of the vectors in it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VectorLocation {
    pub collection: String,
    pub embed_model: String,
}

/// A repository as returned by `GET /api/repos` and `GET /api/repos/{id}`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct RepoView {
    pub id: String,
    pub url: String,
    pub auth_type: AuthType,
    pub local_path: String,
    pub branch: String,
    /// Whether a webhook secret is configured. The secret itself is never
    /// returned.
    pub has_webhook_secret: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_indexed: Option<String>,
    pub status: RepoStatus,
    /// Why the last job failed, until a later job succeeds.
    pub last_error: Option<String>,
    /// A sync was requested while the repository was queued or a job was
    /// running; it runs once the current job ends.
    pub resync_pending: bool,
    /// A clean sync was requested and has not completed yet: the next job
    /// rebuilds the index from every file. It stays `true` after a failed
    /// clean pass, which the next job retries.
    pub clean_pending: bool,
    /// The knot version that last rebuilt the repository's index from
    /// scratch: a clean sync, or a clone after registration. `null` when
    /// unknown: no rebuild has completed since this field was introduced, or
    /// one has begun deleting the index and has not completed (it is running,
    /// failed or was interrupted). Provenance only: a later
    /// incremental sync, or a node running another version, may have
    /// indexed files since.
    #[schema(example = "1.24.2")]
    pub last_full_rebuild_knot_version: Option<String>,
}

impl RepoEntry {
    /// The webhook secret, unless there is none or it is blank, as an
    /// earlier version stored it (issue #38): anyone can sign with that.
    pub fn configured_webhook_secret(&self) -> Option<&str> {
        self.webhook_secret
            .as_deref()
            .filter(|secret| !is_blank_secret(secret))
    }

    /// Whether the repository is `indexed` with the same index as when
    /// `earlier` was read: no job has succeeded, and no registration has
    /// changed its URL, since.
    pub fn has_index_of(&self, earlier: &RepoEntry) -> bool {
        self.id == earlier.id
            && self.url == earlier.url
            && self.last_indexed == earlier.last_indexed
            && self.status == RepoStatus::Indexed
    }
}

/// Whether `secret` is empty or only whitespace, which no webhook secret
/// may be.
pub fn is_blank_secret(secret: &str) -> bool {
    secret.trim().is_empty()
}

impl From<&RepoEntry> for RepoView {
    fn from(entry: &RepoEntry) -> Self {
        Self {
            id: entry.id.clone(),
            url: entry.url.clone(),
            auth_type: entry.auth_type.clone(),
            local_path: entry.local_path.clone(),
            branch: entry.branch.clone(),
            has_webhook_secret: entry.configured_webhook_secret().is_some(),
            last_indexed: entry.last_indexed.clone(),
            status: entry.status.clone(),
            last_error: entry.last_error.clone(),
            resync_pending: entry.pending_job.is_some(),
            clean_pending: entry.clean_generation.is_some(),
            last_full_rebuild_knot_version: entry.last_full_rebuild_knot_version.clone(),
        }
    }
}

fn default_branch() -> String {
    "main".to_string()
}

fn default_status() -> RepoStatus {
    RepoStatus::Indexed
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistryData {
    pub repositories: Vec<RepoEntry>,
}

#[derive(Debug, Clone)]
pub enum IndexJob {
    Clone { repo_id: String },
    Pull { repo_id: String },
}

impl IndexJob {
    pub fn repo_id(&self) -> &str {
        match self {
            Self::Clone { repo_id } | Self::Pull { repo_id } => repo_id,
        }
    }

    pub fn kind(&self) -> JobKind {
        match self {
            Self::Clone { .. } => JobKind::Clone,
            Self::Pull { .. } => JobKind::Pull,
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct RegisterRepoRequest {
    /// Git repository URL (HTTPS, SSH, or local absolute path)
    #[schema(example = "https://github.com/raultov/knot.git")]
    pub url: String,
    /// Authentication method. Inferred from the URL when omitted; must match
    /// the URL scheme when given (`ssh` for `git@host:path` / `ssh://`,
    /// `https` for `https://` / `http://`). Ignored for local paths.
    #[serde(default)]
    pub auth_type: Option<AuthType>,
    /// Branch to clone
    #[schema(example = "master")]
    #[serde(default = "default_branch")]
    pub branch: String,
    /// Shared secret for webhook signature validation (HMAC-SHA256), or the
    /// GitLab token. Omit it to register without webhooks: an empty or
    /// whitespace-only secret is rejected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub webhook_secret: Option<String>,
}

/// How git reaches a repository URL. git picks the transport (and so the
/// credentials it needs) from the URL, not from `auth_type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlTransport {
    /// `ssh://...` or scp-like `[user@]host:path`.
    Ssh,
    /// `https://...`.
    Https,
    /// `http://...`.
    Http,
    /// A local path or `file://` URL.
    Local,
    /// Any other scheme (e.g. `git://`).
    Other,
}

impl UrlTransport {
    pub fn of(url: &str) -> Self {
        if crate::local_sync::local_source_path(url).is_some() {
            return Self::Local;
        }
        let lower = url.to_ascii_lowercase();
        if lower.starts_with("https://") {
            Self::Https
        } else if lower.starts_with("http://") {
            Self::Http
        } else if lower.starts_with("ssh://")
            || lower.starts_with("git+ssh://")
            || lower.starts_with("ssh+git://")
            || !lower.contains("://")
        {
            Self::Ssh
        } else {
            Self::Other
        }
    }
}

impl RegisterRepoRequest {
    /// The `auth_type` to store: the explicit one when it matches the URL,
    /// otherwise the one the URL implies. Returns the 400 message for an
    /// explicit `auth_type` that contradicts the URL.
    pub fn resolve_auth_type(&self) -> Result<AuthType, String> {
        let transport = UrlTransport::of(&self.url);
        match (&self.auth_type, transport) {
            (Some(AuthType::Ssh), UrlTransport::Https | UrlTransport::Http) => Err(format!(
                "auth_type 'ssh' requires an SSH URL (git@host:owner/repo.git or ssh://...), \
                 got an {} URL; use auth_type 'https' or an SSH URL",
                if transport == UrlTransport::Https {
                    "https://"
                } else {
                    "http://"
                }
            )),
            (Some(AuthType::Https), UrlTransport::Ssh) => Err(
                "auth_type 'https' requires an https:// or http:// URL, got an SSH URL \
                 (git@host:path or ssh://...); use auth_type 'ssh' or an https:// URL"
                    .to_string(),
            ),
            (Some(auth), _) => Ok(auth.clone()),
            (None, UrlTransport::Https | UrlTransport::Http) => Ok(AuthType::Https),
            // SSH URLs, and the previous default for local paths and other
            // schemes, where `auth_type` plays no part.
            (None, _) => Ok(AuthType::Ssh),
        }
    }
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct RegisterRepoResponse {
    pub id: String,
    pub message: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct RepoListResponse {
    pub repositories: Vec<RepoView>,
}

impl RegisterRepoRequest {
    pub fn generate_id(&self) -> String {
        // A directory typed with shell completion ends in a separator (issue #31).
        let url = self.url.trim_end_matches(['/', '\\']);
        // A working tree's own repository (`/src/app/.git`) is named after the
        // working tree (issue #59).
        let url = url
            .strip_suffix(".git")
            .filter(|parent| parent.ends_with(['/', '\\']))
            .map_or(url, |parent| parent.trim_end_matches(['/', '\\']));
        let raw_name: &str = if crate::local_sync::local_source_path(url).is_some() {
            // Windows paths too (`C:\src\app`): their drive colon is not scp-like.
            url.rsplit(['/', '\\']).next().unwrap_or(url)
        } else if url.contains("://") {
            url.rsplit('/').next().unwrap_or(url)
        } else if let Some(pos) = url.find(':') {
            let after_colon = &url[pos + 1..];
            after_colon.rsplit('/').next().unwrap_or(after_colon)
        } else {
            url.rsplit('/').next().unwrap_or(url)
        };
        let name = raw_name.strip_suffix(".git").unwrap_or(raw_name);
        name.chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' {
                    c
                } else {
                    '-'
                }
            })
            .collect()
    }
}

pub fn repo_local_path(workspace_dir: &str, repo_id: &str) -> String {
    PathBuf::from(workspace_dir)
        .join(repo_id)
        .to_string_lossy()
        .into_owned()
}

/// What the server itself keeps in the workspace, next to the repositories.
const RESERVED_WORKSPACE_NAMES: [&str; 6] = [
    crate::locking::LOCKS_DIR,
    crate::progress_store::PROGRESS_DIR,
    crate::FASTEMBED_CACHE_DIR,
    crate::registry::REGISTRY_FILE,
    crate::registry::REGISTRY_LOCK_FILE,
    crate::registry::REGISTRY_TEMP_FILE,
];

/// Checks that `id` names a directory of its own directly under the workspace,
/// and says why not otherwise (issue #34). Jobs wipe that directory, so `.`
/// would wipe the workspace, with every other repository, and `..` its parent.
pub fn validate_repo_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("the repository ID is empty".into());
    }
    if !id
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(format!(
            "the repository ID '{id}' may only contain letters, digits, '-', '_' and '.'"
        ));
    }
    if id == "." || id == ".." {
        return Err(format!(
            "the repository ID '{id}' names the workspace itself or its parent"
        ));
    }
    // Windows drops trailing dots from a name: `app.` is `app`, `...` is `.`.
    if id.ends_with('.') {
        return Err(format!(
            "the repository ID '{id}' ends with '.', which Windows drops from directory names"
        ));
    }
    let folded = fold_to_ascii(id);
    if let Some(name) = RESERVED_WORKSPACE_NAMES
        .iter()
        .find(|name| **name == folded)
    {
        return Err(format!(
            "the repository ID '{id}' is reserved for the workspace's own '{name}'"
        ));
    }
    Ok(())
}

/// `id` in lower case, as a case-insensitive file system (macOS, Windows)
/// may compare it with an ASCII name: the only other letters whose case
/// folding, upper case or canonical form is ASCII are folded too, so that
/// `.loc\u{212A}s` (Kelvin sign) cannot name `.locks`.
fn fold_to_ascii(id: &str) -> String {
    let mut folded = String::with_capacity(id.len());
    for c in id.chars() {
        match c {
            '\u{DF}' | '\u{1E9E}' => folded.push_str("ss"),
            '\u{131}' => folded.push('i'),
            '\u{17F}' => folded.push('s'),
            '\u{212A}' => folded.push('k'),
            '\u{FB00}' => folded.push_str("ff"),
            '\u{FB01}' => folded.push_str("fi"),
            '\u{FB02}' => folded.push_str("fl"),
            '\u{FB03}' => folded.push_str("ffi"),
            '\u{FB04}' => folded.push_str("ffl"),
            '\u{FB05}' | '\u{FB06}' => folded.push_str("st"),
            c => folded.push(c.to_ascii_lowercase()),
        }
    }
    folded
}

/// Checks that `entry` has a valid id ([`validate_repo_id`]) and that its
/// local path, which jobs wipe and rewrite, is that id's directory in
/// `workspace_dir`, however either path is spelled, and does not hold the
/// repository's local source ([`check_source_outside`]).
pub fn validate_repo_dir(workspace_dir: &str, entry: &RepoEntry) -> Result<(), String> {
    validate_repo_id(&entry.id)?;
    let local_path = Path::new(&entry.local_path);
    let in_workspace = local_path.file_name() == Some(OsStr::new(&entry.id))
        && local_path
            .parent()
            .is_some_and(|parent| same_dir(parent, Path::new(workspace_dir)));
    if !in_workspace {
        return Err(format!(
            "the local path {} is not {}, the repository's directory in the workspace",
            entry.local_path,
            repo_local_path(workspace_dir, &entry.id)
        ));
    }
    check_source_outside(&entry.url, local_path)
}

/// Checks that `dir`, a repository's directory in the workspace, does not
/// hold the local source `url` names, if it names one (issue #37).
pub fn check_source_outside(url: &str, dir: &Path) -> Result<(), String> {
    crate::local_sync::local_source_path(url).map_or(Ok(()), |source| {
        crate::local_sync::check_source_location(source, dir)
    })
}

/// Whether `a` and `b` name the same directory, also through a symlink or a
/// relative path.
fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

pub struct AppState {
    pub vector_db: Arc<VectorDb>,
    pub graph_db: Arc<GraphDb>,
    pub embedder: Option<Arc<Mutex<Embedder>>>,
    pub workspace_dir: String,
    pub registry: Arc<Mutex<Registry>>,
    pub job_tx: crate::jobs::JobSender,
    pub qdrant_url: String,
    pub qdrant_collection: String,
    pub neo4j_uri: String,
    pub neo4j_user: String,
    pub neo4j_password: String,
    pub embed_dim: u64,
    /// Resolved embedding model name (from `KNOT_EMBED_MODEL`, falling back to
    /// knot's default). Surfaced in the `/graph` footer alongside the server
    /// version so the running model is visible without reading startup logs.
    pub embed_model: String,
    pub rayon_threads: Option<usize>,
    pub batch_size: usize,
    pub ingest_concurrency: usize,
    /// Whether `POST /api/repos/{id}/sync?clean=true` is accepted
    /// (`KNOT_SERVER_ALLOW_CLEAN_SYNC`).
    pub allow_clean_sync: bool,
    /// Origins besides the loopback ones whose browser pages may call `/mcp`,
    /// normalised (`KNOT_SERVER_MCP_ALLOWED_ORIGINS`).
    pub mcp_allowed_origins: Vec<String>,
    pub start_time: std::time::Instant,
    pub progress_trackers: Arc<Mutex<HashMap<String, Arc<ProgressTracker>>>>,
}

impl AppState {
    /// Where this server writes vectors and searches them.
    pub fn vector_location(&self) -> VectorLocation {
        VectorLocation {
            collection: self.qdrant_collection.clone(),
            embed_model: self.embed_model.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_repo_id_generation_github_ssh() {
        let req = RegisterRepoRequest {
            url: "git@github.com:company/backend.git".into(),
            auth_type: Some(AuthType::Ssh),
            branch: "main".into(),
            webhook_secret: None,
        };
        assert_eq!(req.generate_id(), "backend");
    }

    #[test]
    fn test_repo_id_generation_https() {
        let req = RegisterRepoRequest {
            url: "https://github.com/company/my-service.git".into(),
            auth_type: Some(AuthType::Https),
            branch: "main".into(),
            webhook_secret: None,
        };
        assert_eq!(req.generate_id(), "my-service");
    }

    #[test]
    fn test_repo_id_generation_no_git_suffix() {
        let req = RegisterRepoRequest {
            url: "git@github.com:org/library".into(),
            auth_type: Some(AuthType::Ssh),
            branch: "main".into(),
            webhook_secret: None,
        };
        assert_eq!(req.generate_id(), "library");
    }

    fn generated_id(url: &str) -> String {
        RegisterRepoRequest {
            url: url.into(),
            auth_type: None,
            branch: "main".into(),
            webhook_secret: None,
        }
        .generate_id()
    }

    #[test]
    fn test_repo_id_generation_ignores_trailing_slashes() {
        for url in [
            "/tmp/work/qa-trr-wt/",
            "/tmp/work/qa-trr-wt//",
            "file:///tmp/work/qa-trr-wt/",
            "https://github.com/org/qa-trr-wt/",
            "https://github.com/org/qa-trr-wt.git/",
            "git@github.com:org/qa-trr-wt/",
        ] {
            assert_eq!(generated_id(url), "qa-trr-wt", "{url}");
        }
        assert_eq!(generated_id("/"), "", "a bare root still has no id");
    }

    /// Issue #59: a working tree's own repository is named after the working
    /// tree; a repository merely ending in `.git` keeps its own name.
    #[test]
    fn test_repo_id_generation_of_a_working_trees_git_dir() {
        for url in [
            "/home/dev/monorepo/.git",
            "/home/dev/monorepo/.git/",
            "file:///home/dev/monorepo/.git",
            r"C:\src\monorepo\.git",
            "ssh://host/srv/monorepo/.git",
        ] {
            assert_eq!(generated_id(url), "monorepo", "{url}");
        }
        assert_eq!(generated_id("/srv/monorepo.git"), "monorepo");
        assert_eq!(generated_id("/srv/x.git/.git"), "x");
        assert_eq!(generated_id("/.git"), "", "a root's .git still has no id");
    }

    #[test]
    fn test_repo_id_generation_windows_paths() {
        for url in [
            r"C:\src\my-app",
            r"C:\src\my-app\",
            "C:/src/my-app",
            "C:/src/my-app/",
            "file:///C:/src/my-app/",
        ] {
            assert_eq!(generated_id(url), "my-app", "{url}");
        }
        assert_eq!(
            generated_id("host:org/my-app"),
            "my-app",
            "scp-like URLs are unchanged"
        );
    }

    #[test]
    fn test_repo_local_path() {
        let path = repo_local_path("/var/lib/knot/repos", "my-repo");
        assert_eq!(path, "/var/lib/knot/repos/my-repo");
    }

    #[test]
    fn test_validate_repo_id_accepts_directories_of_their_own() {
        for id in [
            "my-repo",
            "knot_server",
            "app.v2",
            ".github",
            "..hidden",
            "ñandú",
            "straße",
            "locks",
            "progress-ui",
        ] {
            assert_eq!(validate_repo_id(id), Ok(()), "{id}");
        }
    }

    #[test]
    fn test_validate_repo_id_rejects_ids_without_a_directory_of_their_own() {
        for id in [
            "",
            ".",
            "..",
            "...",
            "app.",
            "a/b",
            r"a\b",
            "a b",
            ".locks",
            ".LOCKS",
            "progress",
            "Progress",
            "fastembed_cache",
            "repos.json",
            "repos.json.lock",
            "repos.json.tmp",
            // Folded to the reserved names by case-insensitive file systems.
            ".loc\u{212A}s",
            "progre\u{17F}s",
            "fa\u{FB06}embed_cache",
        ] {
            assert!(validate_repo_id(id).is_err(), "{id:?}");
        }
    }

    /// Issue #34: URLs whose last part is `.` or `..`.
    #[test]
    fn test_dot_urls_generate_rejected_ids() {
        for (url, id) in [
            ("/src/app/.", "."),
            ("file:///src/app/sub/..", ".."),
            ("http://host/x/..", ".."),
        ] {
            assert_eq!(generated_id(url), id, "{url}");
            let reason = validate_repo_id(id).unwrap_err();
            assert!(reason.contains("names the workspace itself"), "{reason}");
        }
    }

    #[test]
    fn test_validate_repo_dir_requires_the_ids_own_directory() {
        let entry = |id: &str, local_path: &str| RepoEntry {
            id: id.into(),
            url: "u".into(),
            auth_type: AuthType::Ssh,
            local_path: local_path.into(),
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
        assert_eq!(validate_repo_dir("/ws", &entry("app", "/ws/app")), Ok(()));
        assert_eq!(validate_repo_dir("/ws/", &entry("app", "/ws/app")), Ok(()));
        for (id, local_path) in [
            ("app", "/old/app"),
            ("app", "/ws"),
            ("app", "/ws/other"),
            (".", "/ws/."),
            ("..", "/ws/.."),
        ] {
            assert!(
                validate_repo_dir("/ws", &entry(id, local_path)).is_err(),
                "{id} at {local_path}"
            );
        }

        // Another spelling of the workspace is the same directory.
        let dir = tempfile::TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(dir.path().join("other")).unwrap();
        let ws = workspace.to_string_lossy();
        let respelled = dir.path().join("other").join("..").join("ws").join("app");
        assert_eq!(
            validate_repo_dir(&ws, &entry("app", &respelled.to_string_lossy())),
            Ok(())
        );
        let elsewhere = dir.path().join("other").join("app");
        assert!(validate_repo_dir(&ws, &entry("app", &elsewhere.to_string_lossy())).is_err());
    }

    #[test]
    fn test_repo_status_display() {
        assert_eq!(RepoStatus::Pending.to_string(), "pending");
        assert_eq!(RepoStatus::Queued.to_string(), "queued");
        assert_eq!(RepoStatus::Indexed.to_string(), "indexed");
        assert_eq!(RepoStatus::Cloning.to_string(), "cloning");
        assert_eq!(RepoStatus::Pulling.to_string(), "pulling");
        assert_eq!(RepoStatus::Indexing.to_string(), "indexing");
        assert_eq!(RepoStatus::Error.to_string(), "error");
    }

    #[test]
    fn test_repo_status_deserialization_alias() {
        let json = r#"{"status": "idle"}"#;
        #[derive(Deserialize)]
        struct Wrapper {
            status: RepoStatus,
        }
        let parsed: Wrapper = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.status, RepoStatus::Indexed);
    }

    #[test]
    fn test_index_job_repo_id() {
        let job = IndexJob::Clone {
            repo_id: "test".into(),
        };
        assert_eq!(job.repo_id(), "test");

        let job = IndexJob::Pull {
            repo_id: "test2".into(),
        };
        assert_eq!(job.repo_id(), "test2");
    }

    #[test]
    fn test_register_repo_defaults() {
        let req: RegisterRepoRequest =
            serde_json::from_str(r#"{"url": "git@github.com:org/repo.git"}"#).unwrap();
        assert_eq!(req.auth_type, None);
        assert_eq!(req.branch, "main");
        assert_eq!(req.webhook_secret, None);
    }

    fn resolve(url: &str, auth_type: Option<AuthType>) -> Result<AuthType, String> {
        RegisterRepoRequest {
            url: url.into(),
            auth_type,
            branch: "main".into(),
            webhook_secret: None,
        }
        .resolve_auth_type()
    }

    #[test]
    fn test_url_transport_classification() {
        assert_eq!(
            UrlTransport::of("https://github.com/o/r.git"),
            UrlTransport::Https
        );
        assert_eq!(UrlTransport::of("HTTP://host/o/r.git"), UrlTransport::Http);
        assert_eq!(
            UrlTransport::of("git@github.com:o/r.git"),
            UrlTransport::Ssh
        );
        assert_eq!(
            UrlTransport::of("ssh://git@host:22/o/r.git"),
            UrlTransport::Ssh
        );
        assert_eq!(UrlTransport::of("/srv/repos/r"), UrlTransport::Local);
        assert_eq!(UrlTransport::of("file:///srv/repos/r"), UrlTransport::Local);
        assert_eq!(UrlTransport::of("C:\\repos\\r"), UrlTransport::Local);
        assert_eq!(UrlTransport::of("git://host/o/r.git"), UrlTransport::Other);
    }

    /// Issue #14: each URL form × each `auth_type` × omitted.
    #[test]
    fn test_resolve_auth_type_matrix() {
        use AuthType::{Https, Ssh};
        let ok = |url: &str, given: Option<AuthType>, want: AuthType| {
            assert_eq!(
                resolve(url, given.clone()),
                Ok(want),
                "{url} with {given:?}"
            );
        };
        let rejected = |url: &str, given: AuthType| {
            assert!(
                resolve(url, Some(given.clone())).is_err(),
                "{url} with {given:?}"
            );
        };

        let https = "https://github.com/o/r.git";
        ok(https, None, Https);
        ok(https, Some(Https), Https);
        rejected(https, Ssh);

        let http = "http://git.internal/o/r.git";
        ok(http, None, Https);
        ok(http, Some(Https), Https);
        rejected(http, Ssh);

        for ssh in ["git@github.com:o/r.git", "ssh://git@github.com/o/r.git"] {
            ok(ssh, None, Ssh);
            ok(ssh, Some(Ssh), Ssh);
            rejected(ssh, Https);
        }

        for local in ["/srv/repos/r", "file:///srv/repos/r"] {
            ok(local, None, Ssh);
            ok(local, Some(Ssh), Ssh);
            ok(local, Some(Https), Https);
        }
    }

    #[test]
    fn test_resolve_auth_type_messages_name_the_mismatch() {
        let err = resolve("https://github.com/o/r.git", Some(AuthType::Ssh)).unwrap_err();
        assert!(err.starts_with(
            "auth_type 'ssh' requires an SSH URL (git@host:owner/repo.git or ssh://...), got an https:// URL"
        ), "{err}");
        let err = resolve("git@github.com:o/r.git", Some(AuthType::Https)).unwrap_err();
        assert!(err.contains("got an SSH URL"), "{err}");
    }

    #[test]
    fn test_repo_view_hides_webhook_secret() {
        let entry = RepoEntry {
            id: "r".into(),
            url: "git@github.com:o/r.git".into(),
            auth_type: AuthType::Ssh,
            local_path: "/tmp/r".into(),
            branch: "main".into(),
            webhook_secret: Some("s3cret".into()),
            last_indexed: None,
            status: RepoStatus::Error,
            last_error: Some("boom".into()),
            queued_job: None,
            pending_job: Some(JobKind::Pull),
            clean_generation: None,
            last_full_rebuild_knot_version: None,
            source_revision: None,
            keep_index: false,
            vectors_seen_in: None,
        };
        let json = serde_json::to_value(RepoView::from(&entry)).unwrap();
        assert!(json.get("webhook_secret").is_none());
        assert!(!json.to_string().contains("s3cret"));
        assert_eq!(json["has_webhook_secret"], true);
        assert_eq!(json["last_error"], "boom");
        assert_eq!(json["resync_pending"], true);
    }

    #[test]
    fn test_registry_entry_still_persists_webhook_secret() {
        let json = r#"{"id":"r","url":"u","auth_type":"ssh","local_path":"/tmp/r","webhook_secret":"s3cret"}"#;
        let entry: RepoEntry = serde_json::from_str(json).unwrap();
        assert_eq!(entry.webhook_secret.as_deref(), Some("s3cret"));
        assert_eq!(entry.last_error, None);
        assert_eq!(entry.pending_job, None);
        let back = serde_json::to_string(&entry).unwrap();
        assert!(
            back.contains("s3cret"),
            "the registry file must keep the secret"
        );
    }

    #[test]
    fn test_job_kind_clone_supersedes_pull() {
        assert_eq!(JobKind::Pull.max(JobKind::Clone), JobKind::Clone);
        assert_eq!(
            IndexJob::Pull {
                repo_id: "r".into()
            }
            .kind(),
            JobKind::Pull
        );
    }
}
