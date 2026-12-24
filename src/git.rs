use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::Context as _;

use crate::git_process;
use crate::models::RepoEntry;

/// How long the check before a fresh clone and the change check wait for
/// `git ls-remote` (issues #57, #73).
const LS_REMOTE_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a clone or a fetch may go without any progress (issue #73).
const TRANSFER_MAX_SILENCE: Duration = Duration::from_secs(600);

/// How long a pull leaves a `.git/index.lock` to the git that may still hold
/// it ([`remove_leftover_index_lock`]).
const INDEX_LOCK_GRACE: Duration = Duration::from_secs(10);

pub async fn run_git_clone(repo: &RepoEntry) -> anyhow::Result<()> {
    let local_path = Path::new(&repo.local_path);

    // git clone requires the destination to not exist or be empty. The worker
    // has wiped the directory (`decide_job_plan` → wipe_before); a checkout it
    // could not remove goes now or fails the job: indexed instead of a clone,
    // it could be another URL's (issue #80). The repository lock lives under
    // `<workspace>/.locks/`, outside this directory, so wiping it is safe.
    if local_path.exists() {
        fs::remove_dir_all(local_path)
            .with_context(|| format!("removing {} to clone into it", repo.local_path))?;
    }

    tracing::info!("Cloning {} to {}", repo.url, repo.local_path);

    let mut cmd = tokio::process::Command::new("git");
    // `origin` whatever `clone.defaultRemoteName` says: pulls and
    // `checkout_defect` read it by that name.
    cmd.args(["clone", "--progress", "--origin", "origin"])
        .arg("--branch")
        .arg(&repo.branch)
        .arg("--")
        .arg(&repo.url)
        .arg(local_path);

    // For HTTPS auth, we'd set GIT_ASKPASS or credential helper
    // This is done in a future phase (Phase 4/5 credential management)
    git_process::run(&mut cmd, "git clone", Some(TRANSFER_MAX_SILENCE)).await?;

    tracing::info!("Clone of {} completed", repo.id);
    Ok(())
}

/// Check that `repo.url` answers and carries `repo.branch` (as a branch or a
/// tag, like `git clone --branch`) without touching the local checkout. The
/// worker runs it before wiping a repository for a fresh clone.
pub async fn check_remote_reachable(repo: &RepoEntry) -> anyhow::Result<()> {
    remote_kind(repo).await.map(|_| ())
}

/// Whether `repo.branch` is a branch or a tag of `repo.url`: the branch when
/// the remote has both, as `git clone --branch` chooses. Fails when the remote
/// does not answer or has neither.
async fn remote_kind(repo: &RepoEntry) -> anyhow::Result<TrackedKind> {
    let branch = format!("refs/heads/{}", repo.branch);
    let tag = format!("refs/tags/{}", repo.branch);
    let output = ls_remote(repo, &[branch.clone(), tag.clone()]).await?;
    anyhow::ensure!(
        output.status.success(),
        "source {} is unreachable (git ls-remote exit code {:?}): {}",
        repo.url,
        output.status.code(),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    // git takes the names for patterns: `refs/heads/mai*` lists
    // `refs/heads/main`, which is not the branch asked for (issue #84).
    let listing = String::from_utf8_lossy(&output.stdout);
    if listed_commit(&listing, &branch).is_some() {
        Ok(TrackedKind::Branch)
    } else if listed_commit(&listing, &tag).is_some() {
        Ok(TrackedKind::Tag)
    } else {
        Err(branch_not_found(repo))
    }
}

fn branch_not_found(repo: &RepoEntry) -> anyhow::Error {
    anyhow::anyhow!("branch '{}' not found in {}", repo.branch, repo.url)
}

/// `git ls-remote` of `refs` in `repo.url`, which never prompts for
/// credentials and gives up after [`LS_REMOTE_TIMEOUT`], or on a transfer
/// slower than 1 KB/s for 20 s. Fails when the remote has none of `refs`; any
/// other failure of git is in the output's status.
async fn ls_remote(repo: &RepoEntry, refs: &[String]) -> anyhow::Result<std::process::Output> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args([
        "-c",
        "http.lowSpeedLimit=1000",
        "-c",
        "http.lowSpeedTime=20",
    ])
    .args(["ls-remote", "--exit-code", "--"])
    .arg(&repo.url)
    .args(refs);
    let output = git_process::output_within(&mut cmd, LS_REMOTE_TIMEOUT)
        .await?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "git ls-remote {} gave no answer within {}s",
                repo.url,
                LS_REMOTE_TIMEOUT.as_secs()
            )
        })?;
    // `--exit-code` exits with 2 when the remote answered but no ref matched.
    if output.status.code() == Some(2) {
        return Err(branch_not_found(repo));
    }
    Ok(output)
}

/// Why a pull cannot use the checkout of `repo`, a remote repository, or
/// `None` when it can. A clone killed before it ended leaves a `.git` with no
/// commit checked out (issue #81), and a registration whose clone failed or
/// was interrupted leaves the checkout of the URL registered before it, which
/// a pull would go on fetching from (issues #80, #82). Fails when the checkout
/// cannot be read for any other reason, which is no proof that there is
/// nothing to keep in it.
pub async fn checkout_defect(repo: &RepoEntry) -> anyhow::Result<Option<&'static str>> {
    let git_dir = Path::new(&repo.local_path).join(".git");
    git_dir_defect(&git_dir, &repo.url).await.with_context(|| {
        format!(
            "cannot read the checkout {} (if this lasts, register the repository again to \
             clone it)",
            repo.local_path
        )
    })
}

async fn git_dir_defect(git_dir: &Path, url: &str) -> anyhow::Result<Option<&'static str>> {
    if !git_dir.try_exists()? {
        return Ok(Some("there is none"));
    }
    if !git_dir.join("HEAD").try_exists()? {
        return Ok(Some("it has no HEAD"));
    }
    // Not `HEAD^{commit}`: a fetch can bring back objects a checkout has lost,
    // and where it does not, it or the reset fails with nothing wiped.
    let head = ["rev-parse", "--verify", "--quiet", "HEAD"];
    if read_git_dir(git_dir, &head).await?.is_none() {
        anyhow::ensure!(is_head_unborn(git_dir).await?, "git cannot read its branch");
        return Ok(Some("its HEAD names no commit"));
    }
    let origin = ["config", "--local", "--null", "--get", "remote.origin.url"];
    Ok(match read_git_dir(git_dir, &origin).await? {
        None => Some("it has no origin"),
        Some(origin) => {
            let origin = origin.trim_end_matches('\0');
            let same = crate::local_sync::is_same_source(origin, url);
            (!same).then_some("it is a clone of another URL")
        }
    })
}

/// Whether `HEAD`, which git resolves to nothing, names a branch that is not
/// there, as in a clone cut short. git says no more of a ref file that it
/// cannot read, so the file must be missing too. It does fail when it cannot
/// read `packed-refs`, or the tables of the reftable format, where
/// `refs/heads` is a file.
async fn is_head_unborn(git_dir: &Path) -> anyhow::Result<bool> {
    if git_dir.join("refs").join("heads").is_file() {
        read_git_dir(git_dir, &["symbolic-ref", "--quiet", "HEAD"]).await?;
        return Ok(true);
    }
    let head = fs::read_to_string(git_dir.join("HEAD"))?;
    match head.trim_end().strip_prefix("ref: ") {
        Some(branch) => Ok(!git_dir.join(branch).try_exists()?),
        None => Ok(false),
    }
}

/// What the repository `git_dir` answers to the git command `args`, or `None`
/// when it has no such value (exit code 1). Naming it keeps git from reading,
/// in the place of a `.git` that is no repository, one that holds the
/// workspace, and from refusing one another user owns, which is up to the
/// fetch to report.
async fn read_git_dir(git_dir: &Path, args: &[&str]) -> anyhow::Result<Option<String>> {
    let output = tokio::process::Command::new("git")
        .arg("--git-dir")
        .arg(git_dir)
        .args(args)
        .output()
        .await?;
    match output.status.code() {
        Some(0) => Ok(Some(String::from_utf8_lossy(&output.stdout).into_owned())),
        Some(1) => Ok(None),
        code => anyhow::bail!(
            "git {} exit code {code:?}: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    }
}

pub async fn run_git_pull(repo: &RepoEntry) -> anyhow::Result<()> {
    let local_path = Path::new(&repo.local_path);

    if !local_path.join(".git").exists() {
        anyhow::bail!(
            "Repository {} does not exist at {}, cannot pull",
            repo.id,
            repo.local_path
        );
    }

    tracing::info!("Pulling {} at {}", repo.id, repo.local_path);

    // Neither in the checkout: a registration changed the branch and its
    // clone failed. The remote tells what the new one is.
    let kind = match tracked_kind_of(repo).await {
        Some(kind) => kind,
        None => remote_kind(repo).await?,
    };
    let tracked = TrackedRef::of(kind, &repo.branch);

    let mut fetch = tokio::process::Command::new("git");
    fetch
        .args(["fetch", "--progress", "origin", &tracked.refspec])
        .current_dir(local_path);
    git_process::run(&mut fetch, "git fetch", Some(TRANSFER_MAX_SILENCE)).await?;

    remove_leftover_index_lock(local_path).await?;
    // Silent however long it takes, so its silence says nothing.
    let mut reset = tokio::process::Command::new("git");
    reset
        .args(["reset", "--hard", &tracked.local_ref])
        .current_dir(local_path);
    git_process::run(&mut reset, "git reset", None).await?;

    tracing::info!("Pull of {} completed", repo.id);
    Ok(())
}

/// Remove the `.git/index.lock` of a git killed while it wrote the checkout,
/// with which every later `git reset` fails (issue #83). The job holds the
/// repository's lock, so only the git of an interrupted job can still be at
/// work here, when its server was killed and it was not: it is given
/// [`INDEX_LOCK_GRACE`] to end, and takes its lock with it.
async fn remove_leftover_index_lock(clone: &Path) -> anyhow::Result<()> {
    let lock = clone.join(".git").join("index.lock");
    let deadline = tokio::time::Instant::now() + INDEX_LOCK_GRACE;
    while lock.exists() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    match fs::remove_file(&lock) {
        Ok(()) => tracing::warn!("Removed {}, left by an interrupted job", lock.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("removing {}", lock.display())),
    }
    Ok(())
}

/// The commit the checkout at `local_path` is at.
pub async fn checkout_revision(local_path: &str) -> anyhow::Result<String> {
    let output = tokio::process::Command::new("git")
        .args(["rev-parse", "--verify", "HEAD^{commit}"])
        .current_dir(local_path)
        .output()
        .await?;
    anyhow::ensure!(
        output.status.success(),
        "git rev-parse HEAD failed in {local_path}: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// The commit `repo.branch` names in `repo.url` now, as a pull would check
/// it out: the ref the checkout tracks ([`TrackedRef`]), or without a
/// checkout the branch when the remote has one, otherwise the tag, peeled to
/// its commit. Asks the remote ([`ls_remote`]) without touching the checkout.
pub async fn remote_revision(repo: &RepoEntry) -> anyhow::Result<String> {
    let branch = format!("refs/heads/{}", repo.branch);
    let tag = format!("refs/tags/{}", repo.branch);
    // The peeled line of an annotated tag is only listed when asked for.
    let peeled = format!("{tag}^{{}}");
    let tracks_tag = tracked_kind_of(repo).await == Some(TrackedKind::Tag);
    let output = ls_remote(repo, &[branch.clone(), tag.clone(), peeled]).await?;
    anyhow::ensure!(
        output.status.success(),
        "git ls-remote {} failed (exit code {:?}): {}",
        repo.url,
        output.status.code(),
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let listing = String::from_utf8_lossy(&output.stdout);
    tracked_commit(&listing, &branch, &tag, tracks_tag)
        .map(str::to_string)
        .ok_or_else(|| branch_not_found(repo))
}

/// What a `git ls-remote` listing says the ref `name` is at, if it lists it.
fn listed_commit<'a>(listing: &'a str, name: &str) -> Option<&'a str> {
    listing.lines().find_map(|line| {
        let (sha, reference) = line.split_once('\t')?;
        (reference == name).then_some(sha)
    })
}

/// The commit of `branch` in a `git ls-remote` listing, otherwise that of
/// `tag`, peeled (`<tag>^{}`) when it is an annotated tag; the tag first when
/// the checkout `tracks_tag`.
fn tracked_commit<'a>(
    listing: &'a str,
    branch: &str,
    tag: &str,
    tracks_tag: bool,
) -> Option<&'a str> {
    let of_tag =
        || listed_commit(listing, &format!("{tag}^{{}}")).or_else(|| listed_commit(listing, tag));
    if tracks_tag {
        of_tag().or_else(|| listed_commit(listing, branch))
    } else {
        listed_commit(listing, branch).or_else(of_tag)
    }
}

/// Whether a clone tracks a branch or a tag of its remote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackedKind {
    Branch,
    Tag,
}

/// What the clone at `clone` tracks: `git clone --branch <name>` checks out
/// the branch `<name>` when the remote has one, otherwise the tag `<name>`.
/// A branch clone has the remote-tracking ref `origin/<name>`; a tag clone
/// has only the tag. `None` without a checkout (a local source's mirror, or a
/// clone not made yet or being wiped), or when it has neither ref.
pub fn tracked_kind(clone: &Path, name: &str) -> Option<TrackedKind> {
    // Without its own `.git`, git would read a repository holding `clone`.
    if !clone.join(".git").exists() {
        return None;
    }
    if has_ref(clone, &format!("refs/remotes/origin/{name}")) {
        return Some(TrackedKind::Branch);
    }
    if has_ref(clone, &format!("refs/tags/{name}")) {
        return Some(TrackedKind::Tag);
    }
    tracing::debug!(
        "the checkout {} has neither origin/{name} nor the tag {name}",
        clone.display()
    );
    None
}

/// [`tracked_kind`] of `repo`'s checkout, off the async runtime.
pub async fn tracked_kind_of(repo: &RepoEntry) -> Option<TrackedKind> {
    let clone = std::path::PathBuf::from(&repo.local_path);
    let name = repo.branch.clone();
    tokio::task::spawn_blocking(move || tracked_kind(&clone, &name))
        .await
        .ok()
        .flatten()
}

/// The remote ref a clone tracks, and the local ref a pull resets it to.
struct TrackedRef {
    refspec: String,
    local_ref: String,
}

impl TrackedRef {
    /// Those of the branch or the tag `<name>`. Fetching a tag creates no
    /// remote-tracking ref, so a tag is fetched onto itself, forced in case it
    /// was moved (issue #25).
    fn of(kind: TrackedKind, name: &str) -> Self {
        match kind {
            TrackedKind::Tag => {
                let tag = format!("refs/tags/{name}");
                Self {
                    refspec: format!("+{tag}:{tag}"),
                    local_ref: tag,
                }
            }
            TrackedKind::Branch => {
                let remote_branch = format!("refs/remotes/origin/{name}");
                Self {
                    refspec: format!("+refs/heads/{name}:{remote_branch}"),
                    local_ref: remote_branch,
                }
            }
        }
    }
}

fn has_ref(clone: &Path, full_ref: &str) -> bool {
    Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", full_ref])
        .current_dir(clone)
        .output()
        .is_ok_and(|output| output.status.success())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::AuthType;
    use std::process::Command as StdCommand;
    use tempfile::TempDir;

    fn create_test_bare_repo(dir: &Path) -> String {
        let bare_path = dir.join("test-bare.git");
        let bare_str = bare_path.to_string_lossy().to_string();

        StdCommand::new("git")
            .args(["init", "--bare"])
            .arg(&bare_path)
            .output()
            .unwrap();

        let clone_path = dir.join("tmp-clone");
        StdCommand::new("git")
            .args(["clone"])
            .arg(&bare_path)
            .arg(&clone_path)
            .output()
            .unwrap();

        StdCommand::new("git")
            .args(["checkout", "-b", "main"])
            .current_dir(&clone_path)
            .output()
            .unwrap();

        fs::write(clone_path.join("README.md"), "# Test Repo\n").unwrap();
        StdCommand::new("git")
            .args(["add", "."])
            .current_dir(&clone_path)
            .output()
            .unwrap();
        StdCommand::new("git")
            .args([
                "-c",
                "user.email=test@example.com",
                "-c",
                "user.name=test",
                "commit",
                "-m",
                "initial commit",
            ])
            .current_dir(&clone_path)
            .output()
            .unwrap();
        StdCommand::new("git")
            .args(["push", "origin", "main"])
            .current_dir(&clone_path)
            .output()
            .unwrap();

        bare_str
    }

    fn create_test_repo_entry(id: &str, url: String, local_path: &Path) -> RepoEntry {
        RepoEntry {
            id: id.into(),
            url,
            local_path: local_path.to_string_lossy().into(),
            auth_type: AuthType::Ssh,
            branch: "main".into(),
            webhook_secret: None,
            last_indexed: None,
            status: crate::models::RepoStatus::Indexed,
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

    #[tokio::test]
    async fn test_git_clone_local_repo() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_test_bare_repo(dir.path());
        let clone_dest = dir.path().join("cloned");

        let repo = create_test_repo_entry("test-repo", bare_url, &clone_dest);

        run_git_clone(&repo).await.unwrap();
        assert!(clone_dest.join(".git").exists());
        assert!(clone_dest.join("README.md").exists());
    }

    #[tokio::test]
    async fn test_git_pull_fetches_changes() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_test_bare_repo(dir.path());
        let clone_dest = dir.path().join("cloned");

        let repo = create_test_repo_entry("test-repo", bare_url.clone(), &clone_dest);

        run_git_clone(&repo).await.unwrap();

        StdCommand::new("git")
            .args(["branch", "-m", "master", "main"])
            .current_dir(&clone_dest)
            .output()
            .unwrap();

        fs::write(clone_dest.join("new_file.txt"), "new content").unwrap();
        StdCommand::new("git")
            .args(["add", "."])
            .current_dir(&clone_dest)
            .output()
            .unwrap();
        StdCommand::new("git")
            .args([
                "-c",
                "user.email=test@example.com",
                "-c",
                "user.name=test",
                "commit",
                "-m",
                "add file",
            ])
            .current_dir(&clone_dest)
            .output()
            .unwrap();
        StdCommand::new("git")
            .args(["push", "origin", "main"])
            .current_dir(&clone_dest)
            .output()
            .unwrap();

        run_git_pull(&repo).await.unwrap();
        assert!(clone_dest.join("new_file.txt").exists());
    }

    fn git(cwd: &Path, args: &[&str]) {
        let output = StdCommand::new("git")
            .args(["-c", "user.email=test@example.com", "-c", "user.name=test"])
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Issue #25: a clone of a tag pulls without error, and follows the tag
    /// when it is moved, to an annotated tag here.
    #[tokio::test]
    async fn test_git_pull_follows_a_tracked_tag() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_test_bare_repo(dir.path());
        let work = dir.path().join("tmp-clone");
        git(&work, &["tag", "v1"]);
        git(&work, &["push", "origin", "v1"]);
        let clone_dest = dir.path().join("cloned");
        let mut repo = create_test_repo_entry("tagged", bare_url, &clone_dest);
        repo.branch = "v1".into();
        run_git_clone(&repo).await.unwrap();

        run_git_pull(&repo).await.unwrap();

        fs::write(work.join("moved.txt"), "after the tag moved").unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-m", "move the tag"]);
        git(&work, &["tag", "-f", "-a", "v1", "-m", "v1 moved"]);
        git(&work, &["push", "-f", "origin", "v1"]);

        run_git_pull(&repo).await.unwrap();
        assert!(clone_dest.join("moved.txt").exists());
        // Issue #57: the remote's annotated tag reads as the commit the
        // checkout is at, not as the tag object, even once a branch of the
        // same name appears.
        assert_eq!(
            remote_revision(&repo).await.unwrap(),
            checkout_revision(&repo.local_path).await.unwrap()
        );
        git(&work, &["push", "origin", "HEAD~1:refs/heads/v1"]);
        run_git_pull(&repo).await.unwrap();
        assert_eq!(
            remote_revision(&repo).await.unwrap(),
            checkout_revision(&repo.local_path).await.unwrap()
        );
    }

    /// Issue #58: a branch clone tracks the branch, even once a same-named
    /// tag appears, and a tag clone the tag. A directory with no checkout of
    /// its own tracks nothing, even inside another repository.
    #[tokio::test]
    async fn test_tracked_kind_reads_what_the_clone_checked_out() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_test_bare_repo(dir.path());
        let work = dir.path().join("tmp-clone");
        git(&work, &["tag", "v1"]);
        git(&work, &["push", "origin", "v1"]);
        let branch_clone = dir.path().join("on-main");
        let mut repo = create_test_repo_entry("on-main", bare_url.clone(), &branch_clone);
        run_git_clone(&repo).await.unwrap();
        let tag_clone = dir.path().join("on-v1");
        let mut tagged = create_test_repo_entry("on-v1", bare_url, &tag_clone);
        tagged.branch = "v1".into();
        run_git_clone(&tagged).await.unwrap();
        git(&work, &["tag", "main"]);
        git(&work, &["push", "origin", "refs/tags/main"]);
        run_git_pull(&repo).await.unwrap();

        assert_eq!(tracked_kind_of(&repo).await, Some(TrackedKind::Branch));
        assert_eq!(tracked_kind_of(&tagged).await, Some(TrackedKind::Tag));
        let no_checkout = work.join("mirror");
        fs::create_dir_all(&no_checkout).unwrap();
        repo.local_path = no_checkout.to_string_lossy().into_owned();
        assert_eq!(tracked_kind_of(&repo).await, None);
        repo.branch = "gone".into();
        repo.local_path = branch_clone.to_string_lossy().into_owned();
        assert_eq!(tracked_kind_of(&repo).await, None, "neither ref");
        repo.local_path = dir.path().join("missing").to_string_lossy().into_owned();
        assert_eq!(tracked_kind_of(&repo).await, None);
    }

    /// Issue #57: the branch wins over a same-named tag, as with
    /// `git clone --branch`, unless the checkout tracks the tag (a branch
    /// created after a tag clone); an annotated tag is read peeled.
    #[test]
    fn test_tracked_commit_reads_the_ref_a_pull_checks_out() {
        let (branch, tag) = ("refs/heads/v1", "refs/tags/v1");
        let annotated = "aaa\trefs/tags/v1\nccc\trefs/tags/v1^{}\n";
        assert_eq!(tracked_commit(annotated, branch, tag, false), Some("ccc"));
        let lightweight = "aaa\trefs/tags/v1\n";
        assert_eq!(tracked_commit(lightweight, branch, tag, false), Some("aaa"));
        let both = "aaa\trefs/tags/v1\nbbb\trefs/heads/v1\nccc\trefs/tags/v1^{}\n";
        assert_eq!(tracked_commit(both, branch, tag, false), Some("bbb"));
        assert_eq!(tracked_commit(both, branch, tag, true), Some("ccc"));
        let branch_only = "bbb\trefs/heads/v1\n";
        assert_eq!(tracked_commit(branch_only, branch, tag, true), Some("bbb"));
        let other = "ddd\trefs/heads/v10\n";
        assert_eq!(tracked_commit(other, branch, tag, false), None);
    }

    /// A URL that reads as an option is a repository name to git, never an
    /// option that runs a command.
    #[tokio::test]
    async fn test_a_url_is_never_read_as_an_option() {
        let dir = TempDir::new().unwrap();
        // `touch` creates `pwned:x` and the paths git appends.
        let marker = dir.path().join("pwned");
        let url = format!("--upload-pack=touch {}:x", marker.display());
        let repo = create_test_repo_entry("r", url, &dir.path().join("r"));
        assert!(check_remote_reachable(&repo).await.is_err());
        assert!(remote_revision(&repo).await.is_err());
        assert!(run_git_clone(&repo).await.is_err());
        let ran = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("pwned"));
        assert!(!ran, "git ran the URL as a command");
    }

    #[tokio::test]
    async fn test_remote_revision_reports_a_missing_branch_or_source() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_test_bare_repo(dir.path());
        let mut repo = create_test_repo_entry("r", bare_url, &dir.path().join("r"));
        repo.branch = "nope".into();
        let err = remote_revision(&repo).await.unwrap_err().to_string();
        assert!(err.contains("not found"), "{err}");
        repo.url = dir.path().join("missing").to_string_lossy().into_owned();
        let err = remote_revision(&repo).await.unwrap_err().to_string();
        assert!(err.contains("git ls-remote"), "{err}");
    }

    /// Issue #76: a remote asking for credentials fails the check at once,
    /// with git's reason.
    #[tokio::test]
    async fn test_a_remote_asking_for_credentials_is_an_error() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/private.git", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let _ = socket.read(&mut [0u8; 4096]).await;
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\n\
                          Content-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
            }
        });
        let dir = TempDir::new().unwrap();
        let repo = create_test_repo_entry("private", url, &dir.path().join("private"));
        let err = check_remote_reachable(&repo).await.unwrap_err();
        assert!(err.to_string().contains("unreachable"), "{err:#}");
    }

    #[tokio::test]
    async fn test_git_pull_nonexistent_repo_returns_error() {
        let dir = TempDir::new().unwrap();
        let repo = create_test_repo_entry(
            "ghost",
            "git@github.com:org/ghost.git".into(),
            &dir.path().join("ghost"),
        );
        let result = run_git_pull(&repo).await;
        assert!(result.is_err());
    }

    /// Issue #80: a clone never leaves the checkout it finds in place, which
    /// may be another URL's.
    #[tokio::test]
    async fn test_git_clone_replaces_an_existing_checkout() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_test_bare_repo(dir.path());
        let clone_dest = dir.path().join("cloned");
        let mut repo = create_test_repo_entry("test-repo", bare_url, &clone_dest);
        run_git_clone(&repo).await.unwrap();
        run_git_clone(&repo).await.unwrap();

        let work = dir.path().join("tmp-clone");
        let other = dir.path().join("other.git");
        git(&work, &["checkout", "-q", "--orphan", "other"]);
        fs::write(work.join("other.txt"), "other").unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-q", "-m", "other"]);
        git(&work, &["init", "-q", "--bare", &other.to_string_lossy()]);
        git(
            &work,
            &["push", "-q", &other.to_string_lossy(), "other:main"],
        );
        repo.url = other.to_string_lossy().into_owned();
        run_git_clone(&repo).await.unwrap();
        assert!(clone_dest.join("other.txt").exists());
        assert_eq!(checkout_defect(&repo).await.unwrap(), None);
    }

    /// Issues #80, #81, #82: a pull uses a complete clone of the registered
    /// URL, however its path is spelled, and nothing else.
    #[tokio::test]
    async fn test_checkout_defect_tells_what_a_pull_cannot_use() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_test_bare_repo(dir.path());
        let clone = dir.path().join("cloned");
        let head = clone.join(".git").join("HEAD");
        let mut repo = create_test_repo_entry("r", bare_url.clone(), &clone);
        assert_eq!(checkout_defect(&repo).await.unwrap(), Some("there is none"));

        run_git_clone(&repo).await.unwrap();
        for (url, defect) in [
            (format!("file://{bare_url}"), None),
            (
                format!("{bare_url}/other"),
                Some("it is a clone of another URL"),
            ),
            (bare_url, None),
        ] {
            repo.url = url;
            assert_eq!(checkout_defect(&repo).await.unwrap(), defect);
        }

        // What a killed clone leaves: git names the branch last.
        fs::write(&head, "ref: refs/heads/.invalid\n").unwrap();
        let defect = checkout_defect(&repo).await.unwrap();
        assert_eq!(defect, Some("its HEAD names no commit"));
        fs::remove_file(&head).unwrap();
        let defect = checkout_defect(&repo).await.unwrap();
        assert_eq!(defect, Some("it has no HEAD"));
    }

    /// Issue #81, in the reftable format, which git uses where it is
    /// configured to: a clone without a ref was cut short, and tables that
    /// cannot be read prove nothing.
    #[tokio::test]
    async fn test_checkout_defect_reads_a_reftable_checkout() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_test_bare_repo(dir.path());
        let clone = dir.path().join("cloned");
        let cloned = StdCommand::new("git")
            .args(["clone", "--ref-format=reftable", "--branch", "main"])
            .arg(&bare_url)
            .arg(&clone)
            .output()
            .unwrap();
        if !cloned.status.success() {
            return; // git before 2.45 does not know the format.
        }
        let repo = create_test_repo_entry("r", bare_url, &clone);
        assert_eq!(checkout_defect(&repo).await.unwrap(), None);

        let tables = clone.join(".git").join("reftable");
        for table in fs::read_dir(&tables).unwrap() {
            let table = table.unwrap().path();
            if table.extension().is_some_and(|e| e == "ref") {
                fs::remove_file(table).unwrap();
            }
        }
        checkout_defect(&repo)
            .await
            .expect_err("tables are missing");
        fs::remove_file(tables.join("tables.list")).unwrap();
        let defect = checkout_defect(&repo).await.unwrap();
        assert_eq!(defect, Some("its HEAD names no commit"));
    }

    /// A checkout that cannot be read is no proof that there is nothing to
    /// keep in it: it fails the job, and nothing is wiped. Nor is a repository
    /// that holds the workspace read in its place. One that has lost all its
    /// objects can be pulled: the fetch brings them back.
    #[tokio::test]
    async fn test_a_damaged_checkout_is_not_cloned_again() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_test_bare_repo(dir.path());
        let outer = dir.path();
        git(outer, &["init", "-q", "-b", "main"]);
        git(outer, &["commit", "-q", "--allow-empty", "-m", "outer"]);
        git(outer, &["remote", "add", "origin", &bare_url]);
        let clone = dir.path().join("cloned");
        let repo = create_test_repo_entry("r", bare_url, &clone);
        run_git_clone(&repo).await.unwrap();

        let git_dir = clone.join(".git");
        fs::remove_dir_all(git_dir.join("objects")).unwrap();
        fs::create_dir(git_dir.join("objects")).unwrap();
        fs::remove_file(clone.join("README.md")).unwrap();
        assert_eq!(checkout_defect(&repo).await.unwrap(), None);
        run_git_pull(&repo).await.unwrap();
        assert!(clone.join("README.md").exists());

        for emptied in ["refs/heads/main", "HEAD"] {
            fs::write(git_dir.join(emptied), "").unwrap();
            let err = checkout_defect(&repo).await.expect_err(emptied);
            let message = err.to_string();
            assert!(message.contains("cannot read the checkout"), "{err:#}");
        }
    }

    /// Issue #83: the `index.lock` of a killed git is removed, once a git
    /// that is still at work has had the time to end.
    #[tokio::test(start_paused = true)]
    async fn test_a_leftover_index_lock_is_removed() {
        let dir = TempDir::new().unwrap();
        fs::create_dir_all(dir.path().join(".git")).unwrap();
        let lock = dir.path().join(".git").join("index.lock");
        let waited = async || {
            let started = tokio::time::Instant::now();
            remove_leftover_index_lock(dir.path()).await.unwrap();
            started.elapsed()
        };
        assert!(waited().await.is_zero(), "no lock, no wait");

        fs::write(&lock, "").unwrap();
        assert!(waited().await >= INDEX_LOCK_GRACE);
        assert!(!lock.exists());

        fs::write(&lock, "").unwrap();
        let holder = tokio::spawn(async move {
            tokio::time::sleep(INDEX_LOCK_GRACE / 2).await;
            fs::remove_file(&lock).unwrap();
        });
        assert!(waited().await < INDEX_LOCK_GRACE);
        holder.await.unwrap();
    }

    /// A pull of a checkout that has neither the branch nor the tag asked
    /// for, after a registration that changed it and whose clone failed,
    /// fetches whichever the remote has.
    #[tokio::test]
    async fn test_git_pull_fetches_a_tag_or_a_branch_newer_than_the_clone() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_test_bare_repo(dir.path());
        let mut repo = create_test_repo_entry("r", bare_url, &dir.path().join("cloned"));
        run_git_clone(&repo).await.unwrap();
        let work = dir.path().join("tmp-clone");
        for (name, refspec) in [("v2", "HEAD:refs/tags/v2"), ("dev", "HEAD:refs/heads/dev")] {
            git(&work, &["commit", "-q", "--allow-empty", "-m", name]);
            git(&work, &["push", "-q", "origin", refspec]);
            repo.branch = name.into();
            run_git_pull(&repo).await.unwrap();
            assert_eq!(
                checkout_revision(&repo.local_path).await.unwrap(),
                remote_revision(&repo).await.unwrap(),
                "{name}"
            );
        }
    }

    /// Issue #84: a branch that only matches as a pattern does not exist, for
    /// the check before a wipe as for a pull.
    #[tokio::test]
    async fn test_a_branch_is_never_matched_as_a_pattern() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_test_bare_repo(dir.path());
        let nested = "HEAD:refs/heads/x/refs/heads/topic";
        git(&dir.path().join("tmp-clone"), &["push", "origin", nested]);
        let mut repo = create_test_repo_entry("r", bare_url, &dir.path().join("cloned"));
        run_git_clone(&repo).await.unwrap();
        for branch in ["mai*", "m?in", "[m]ain", "topic"] {
            repo.branch = branch.into();
            let checked = check_remote_reachable(&repo).await;
            for result in [checked, run_git_pull(&repo).await] {
                let err = result.expect_err(branch).to_string();
                let expected = format!("branch '{branch}' not found");
                assert!(err.contains(&expected), "{err}");
            }
        }
    }

    #[tokio::test]
    async fn test_check_remote_reachable_accepts_existing_branch() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_test_bare_repo(dir.path());
        let repo = create_test_repo_entry("test-repo", bare_url, &dir.path().join("cloned"));

        check_remote_reachable(&repo).await.unwrap();
        assert!(
            !dir.path().join("cloned").exists(),
            "the check must not create the local checkout"
        );
    }

    #[tokio::test]
    async fn test_check_remote_reachable_reports_missing_branch() {
        let dir = TempDir::new().unwrap();
        let bare_url = create_test_bare_repo(dir.path());
        let mut repo = create_test_repo_entry("test-repo", bare_url, &dir.path().join("cloned"));
        repo.branch = "no-such-branch".into();

        let err = check_remote_reachable(&repo).await.unwrap_err();
        assert!(
            err.to_string()
                .contains("branch 'no-such-branch' not found"),
            "{err:#}"
        );
    }

    #[tokio::test]
    async fn test_check_remote_reachable_reports_missing_source() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("gone.git").to_string_lossy().into_owned();
        let repo = create_test_repo_entry("gone", missing, &dir.path().join("cloned"));

        let err = check_remote_reachable(&repo).await.unwrap_err();
        assert!(err.to_string().contains("unreachable"), "{err:#}");
    }
}
