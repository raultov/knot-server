use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context as _;
use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use same_file::Handle;

/// Names of directories that are never copied from `src` to `dst` during a
/// local sync. These are universally generated build/IDE/dependency outputs
/// that carry no source code and can be enormous (e.g. Rust `target/` is
/// routinely 10s of GB; `node_modules/` routinely 1+ GB). The indexer never
/// needs them, and mirroring them would make every sync slow and balloon
/// the workspace.
///
/// Matched on the directory's **base name**, not its full path, so a `target/`
/// anywhere in the tree is skipped.
const SKIP_DIRS: &[&str] = &[
    "target",        // Rust, Scala
    "node_modules",  // JS / TS
    ".gradle",       // Gradle
    "build",         // Maven, Gradle, Ant
    "dist",          // JS bundles, SBT
    "out",           // IntelliJ, various
    ".next",         // Next.js
    ".nuxt",         // Nuxt
    ".svelte-kit",   // SvelteKit
    ".cache",        // misc
    "__pycache__",   // Python
    ".pytest_cache", // pytest
    ".mypy_cache",   // mypy
    ".ruff_cache",   // ruff
    ".tox",          // tox
    ".idea",         // JetBrains IDE
    ".vscode",       // VS Code workspace settings
];

fn should_skip_dir(name: &str) -> bool {
    SKIP_DIRS.contains(&name)
}

/// The `.gitignore` files that apply in a directory of the source: those of
/// the directories from the source root down to it, each matched relative to
/// its own directory, as git reads them. A pattern with a slash in a nested
/// `.gitignore` (`/generated/`, `config/local.py`) is anchored to that file's
/// directory, not to the source root (issue #65).
#[derive(Clone, Default)]
struct Ignores {
    /// One matcher per `.gitignore`, the source root's first.
    layers: Vec<Arc<Gitignore>>,
}

impl Ignores {
    /// The `.gitignore` of the source root `root`.
    fn root(root: &Path) -> Self {
        Self::default().child(root)
    }

    /// These, plus the `.gitignore` of `dir`, a directory they apply in.
    fn child(&self, dir: &Path) -> Self {
        let mut layers = self.layers.clone();
        let path = dir.join(".gitignore");
        if path.is_file() {
            let mut builder = GitignoreBuilder::new(dir);
            let _ = builder.add(&path);
            if let Ok(gitignore) = builder.build()
                && !gitignore.is_empty()
            {
                layers.push(Arc::new(gitignore));
            }
        }
        Self { layers }
    }

    /// Whether `path` is ignored: the nearest `.gitignore` with a pattern
    /// matching it decides. The directories it is in are not matched: nothing
    /// in an ignored one is looked at, and a pattern that un-ignores one says
    /// nothing of its files (issue #131).
    fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        for gitignore in self.layers.iter().rev() {
            let Ok(relative) = path.strip_prefix(gitignore.path()) else {
                continue;
            };
            match gitignore.matched(relative, is_dir) {
                Match::None => continue,
                matched => return matched.is_ignore(),
            }
        }
        false
    }
}

/// The filesystem path a repository URL names when it is a local source (a
/// `file://` URL or a plain path), or `None` for a remote URL (`scheme://…`
/// or scp-like `[user@]host:path`). Whether the path exists is not checked,
/// so a local source that has been deleted is still recognized as local.
/// Only a `file://` URL has percent escapes: git, which clones a bare
/// repository by its URL, decodes them too (issue #129).
///
/// The CodeQL model in `.github/codeql/extensions` names this function and
/// [`mirror_source`]: renaming either brings code scanning alerts back.
pub fn local_source_path(url: &str) -> Option<PathBuf> {
    if let Some(path) = url.strip_prefix("file://") {
        return Some(percent_decode(path).into());
    }
    if url.contains("://") || is_scp_like(url) {
        return None;
    }
    Some(url.into())
}

/// `text` with its percent escapes decoded as git does: `%00`, and a `%`
/// without two hexadecimal digits after it, stay as they are.
fn percent_decode(text: &str) -> String {
    let mut decoded = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        let mut byte = [0];
        let is_escape = *first == b'%'
            && tail
                .get(..2)
                .is_some_and(|digits| hex::decode_to_slice(digits, &mut byte).is_ok())
            && byte != [0];
        if is_escape {
            decoded.push(byte[0]);
            rest = &tail[2..];
        } else {
            decoded.push(*first);
            rest = tail;
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Git's rule for the scp-like syntax: a colon before the first slash,
/// except for a Windows drive letter (`C:\repo`, `C:/repo`).
fn is_scp_like(url: &str) -> bool {
    let Some(colon) = url.find(':') else {
        return false;
    };
    if url.find(['/', '\\']).is_some_and(|slash| slash < colon) {
        return false;
    }
    let bytes = url.as_bytes();
    let drive_letter = colon == 1
        && bytes[0].is_ascii_alphabetic()
        && bytes.get(2).is_none_or(|c| *c == b'/' || *c == b'\\');
    !drive_letter
}

/// The directory a local sync of `url` mirrors: a `file://` URL names the
/// same working tree as its plain path.
pub fn mirror_source(url: &str) -> String {
    local_source_path(url).map_or_else(
        || url.to_string(),
        |path| path.to_string_lossy().into_owned(),
    )
}

pub fn is_local_path(url: &str) -> bool {
    let Some(p) = local_source_path(url) else {
        return false;
    };
    if !p.is_dir() {
        return false;
    }
    // A bare git repository is not a working tree — it has no source files
    // to index (only the git object/refs database). Treating it as a local
    // working tree would mirror the git metadata into the destination and
    // leave the indexer with 0 source files. Bare repos must be cloned
    // like any other remote.
    if is_bare_git_repo(&p) {
        return false;
    }
    true
}

fn is_bare_git_repo(p: &Path) -> bool {
    p.join("HEAD").is_file()
        && p.join("config").is_file()
        && p.join("objects").is_dir()
        && p.join("refs").is_dir()
}

/// Whether the URLs `old` and `new` name the same local repository, one as
/// its working tree and the other as that tree's `.git` (issue #60).
pub fn is_working_tree_switch(old: &str, new: &str) -> bool {
    let (Some(old), Some(new)) = (local_source_path(old), local_source_path(new)) else {
        return false;
    };
    is_own_git_dir(&old, &new) || is_own_git_dir(&new, &old)
}

/// Whether the URLs `a` and `b` name the same source: the same URL, or the
/// same existing local path, however each spells it (`git clone` records an
/// absolute path for a relative one).
pub fn is_same_source(a: &str, b: &str) -> bool {
    a == b
        || local_source_path(a)
            .zip(local_source_path(b))
            .is_some_and(|(a, b)| fs::canonicalize(a).is_ok_and(|a| is_same_dir(&a, &b)))
}

/// Whether `git` is the `.git` of the working tree `tree`.
fn is_own_git_dir(tree: &Path, git: &Path) -> bool {
    git.file_name() == Some(".git".as_ref())
        && tree.is_dir()
        && !is_bare_git_repo(tree)
        && fs::canonicalize(tree).is_ok_and(|tree| {
            git.parent()
                .is_some_and(|parent| is_same_dir(&tree, parent))
        })
}

/// Checks that the local source `src` lies outside `dst`, the repository's
/// directory in the workspace, and says why not otherwise. Jobs wipe `dst`
/// and rewrite it, so a source that is `dst` or lies inside it would be
/// deleted (issue #37); the workspace itself (`dst`'s parent) is no source
/// either. A source that does not exist passes: reading it reports that.
pub fn check_source_location(src: &Path, dst: &Path) -> Result<(), String> {
    let Ok(source) = fs::canonicalize(src) else {
        return Ok(());
    };
    if is_within(&source, dst) {
        return Err(format!(
            "the local source {} is or lies inside {}, the repository's directory \
             in the workspace, which the server wipes and rewrites; move the source \
             out of the workspace",
            src.display(),
            dst.display()
        ));
    }
    if dst
        .parent()
        .is_some_and(|workspace| is_same_dir(&source, workspace))
    {
        return Err(format!(
            "the local source {} is the workspace itself",
            src.display()
        ));
    }
    Ok(())
}

/// Whether the canonical path `path` is the directory `dir` or lies inside it.
/// Compared both by spelling and by identity ([`is_handle_of`]): identity sees
/// through spellings that canonicalisation may leave apart, and spelling
/// still works for a directory that cannot be opened.
fn is_within(path: &Path, dir: &Path) -> bool {
    fs::canonicalize(dir).is_ok_and(|canonical| path.starts_with(canonical))
        || Handle::from_path(dir).is_ok_and(|dir| {
            path.ancestors()
                .any(|ancestor| is_handle_of(ancestor, &dir))
        })
}

/// Whether the canonical path `path` is the directory `dir`, compared as in
/// [`is_within`].
fn is_same_dir(path: &Path, dir: &Path) -> bool {
    fs::canonicalize(dir).is_ok_and(|canonical| canonical == path)
        || Handle::from_path(dir).is_ok_and(|dir| is_handle_of(path, &dir))
}

/// Whether `path` names the directory `handle` was opened on. Directories are
/// compared by identity (device and inode, or volume and file index), not by
/// spelling, so neither a letter case that a case-insensitive file system
/// ignores nor a bind mount hides that two paths are the same directory.
fn is_handle_of(path: &Path, handle: &Handle) -> bool {
    Handle::from_path(path).is_ok_and(|other| other == *handle)
}

pub fn sync_local_working_tree(src: &str, dst: &str) -> anyhow::Result<()> {
    let src_path = PathBuf::from(src);
    let dst_path = PathBuf::from(dst);

    if !src_path.is_dir() {
        anyhow::bail!("Source path is not a directory: {}", src);
    }

    // The job checks this before wiping `dst`; checked again here because
    // copying a directory onto itself empties every file, and pruning a
    // directory that holds the source deletes it.
    check_source_location(&src_path, &dst_path).map_err(anyhow::Error::msg)?;
    let tree = SourceTree {
        root: &src_path,
        workspace: workspace_within(&src_path, &dst_path),
    };
    if tree.workspace.is_some() {
        tracing::info!(
            "the local source {} holds the workspace {}: it is not mirrored",
            src,
            dst_path.parent().unwrap_or(&dst_path).display()
        );
    }

    // Fail fast on a truly unreadable repo root. Subtrees that become
    // unreadable during recursion are handled inside `copy_tree` (best-effort, with a warning) so
    // a single locked subdirectory does not
    // abort the whole sync.
    fs::read_dir(&src_path).map_err(|e| {
        anyhow::Error::new(e).context(format!("Cannot read source directory: {}", src))
    })?;

    fs::create_dir_all(&dst_path)?;
    let ignores = Ignores::root(&src_path);
    copy_tree(&src_path, &dst_path, &tree, &ignores)?;
    prune_tree(&src_path, &dst_path, &tree, &ignores)?;
    set_apart(&dst_path)
}

/// Keep the indexer from taking the mirror `dst` for a part of a repository
/// that holds the workspace, and leaving out what the `.gitignore` files of
/// that one ignore (issue #128): an empty `.git` makes the mirror a work tree
/// of its own, as a clone is. It is no repository for git, and the prune of
/// each sync removes it.
///
/// Without a repository above, the indexer reads no ignore file from outside
/// the mirror, which then needs none.
fn set_apart(dst: &Path) -> anyhow::Result<()> {
    let mirror = fs::canonicalize(dst)?;
    let is_repository = |dir: &Path| dir.join(".git").exists() || dir.join(".jj").exists();
    if mirror.ancestors().skip(1).any(is_repository) {
        let marker = mirror.join(".git");
        fs::create_dir_all(&marker).with_context(|| format!("creating {}", marker.display()))?;
    }
    Ok(())
}

/// The source tree a local sync mirrors.
struct SourceTree<'a> {
    root: &'a Path,
    /// The workspace, when the source holds it: it holds the mirror itself,
    /// the registry and the other repositories, so mirroring it would copy
    /// the mirror into itself until the path got too long (issue #39).
    workspace: Option<Handle>,
}

impl SourceTree<'_> {
    /// Whether the directory `src_child` is the workspace.
    fn is_workspace(&self, src_child: &Path) -> bool {
        self.workspace
            .as_ref()
            .is_some_and(|workspace| is_handle_of(src_child, workspace))
    }
}

/// The workspace (`dst`'s parent), when it lies inside `src`.
fn workspace_within(src: &Path, dst: &Path) -> Option<Handle> {
    let workspace_dir = fs::canonicalize(dst.parent()?).ok()?;
    let source = Handle::from_path(src).ok()?;
    workspace_dir
        .ancestors()
        .skip(1)
        .any(|ancestor| is_handle_of(ancestor, &source))
        .then(|| Handle::from_path(&workspace_dir).ok())
        .flatten()
}

/// Attempt to read a directory, handling the permission-denied case gracefully.
/// Returns `Ok(Some(ReadDir))` when readable, `Ok(None)` when the directory is
/// not accessible (logged as a warning), or `Err` for any other I/O failure.
fn read_dir_or_skip(src: &Path) -> anyhow::Result<Option<fs::ReadDir>> {
    match fs::read_dir(src) {
        Ok(it) => Ok(Some(it)),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            tracing::warn!(
                "skipping unreadable directory during local sync: {} ({e})",
                src.display()
            );
            Ok(None)
        }
        Err(e) => Err(anyhow::Error::new(e).context(format!("read_dir {}", src.display()))),
    }
}

/// Parse a directory entry from the iterator and resolve its file type.
/// Returns `None` (after logging) when either step fails.
fn classify_entry(
    result: io::Result<fs::DirEntry>,
    src: &Path,
) -> Option<(fs::DirEntry, fs::FileType)> {
    let entry = match result {
        Ok(e) => e,
        Err(e) => {
            tracing::warn!("skipping unreadable entry under {}: {e}", src.display());
            return None;
        }
    };
    let file_type = match entry.file_type() {
        Ok(t) => t,
        Err(e) => {
            tracing::warn!(
                "skipping entry with unknown file type under {}: {e}",
                src.display()
            );
            return None;
        }
    };
    Some((entry, file_type))
}

/// Return `true` when `src_child` should be skipped: the workspace,
/// gitignore-matched paths or symlinks (which are never followed to avoid
/// out-of-tree traversal).
fn should_skip_entry(
    src_child: &Path,
    file_type: &fs::FileType,
    tree: &SourceTree,
    ignores: &Ignores,
) -> bool {
    if file_type.is_dir() && tree.is_workspace(src_child) {
        return true;
    }
    if ignores.is_ignored(src_child, file_type.is_dir()) {
        tracing::debug!(
            "skipping gitignored entry during local sync: {}",
            src_child
                .strip_prefix(tree.root)
                .unwrap_or(src_child)
                .to_string_lossy()
        );
        return true;
    }
    // Symlinks are not followed: the target might be outside the source tree,
    // a broken link, or on a different filesystem.
    if file_type.is_symlink() {
        tracing::debug!(
            "skipping symlink during local sync: {}",
            src_child.display()
        );
        return true;
    }
    false
}

/// Mirror a source directory into `dst_child`. Probes the source before
/// creating the destination so no empty directory is left behind on EACCES.
fn sync_dir_child(src_child: &Path, dst_child: &Path, tree: &SourceTree, ignores: &Ignores) {
    // `{e}` already carries the errno, so a single message covers both
    // PermissionDenied and other errors without redundancy.
    if let Err(e) = fs::read_dir(src_child) {
        tracing::warn!(
            "skipping directory: cannot read {}: {e}",
            src_child.display()
        );
        return;
    }
    clear_other_type(dst_child, true);
    if let Err(e) = fs::create_dir_all(dst_child) {
        tracing::warn!(
            "skipping directory: cannot create mirror {}: {e}",
            dst_child.display()
        );
        return;
    }
    if let Err(e) = make_writable(dst_child) {
        tracing::warn!(
            "skipping subtree: cannot make mirror writable {}: {e}",
            dst_child.display()
        );
        return;
    }
    if let Err(e) = copy_tree(src_child, dst_child, tree, &ignores.child(src_child)) {
        tracing::warn!("error syncing subtree {}: {e:#}", src_child.display());
    }
}

/// Remove the mirror entry `dst_child` when it is not of the type the source
/// now has there: a directory where a file is mirrored, or the reverse
/// (issue #66). Otherwise the copy failed on it, and the mirror kept the old
/// entry.
fn clear_other_type(dst_child: &Path, is_dir: bool) {
    let Ok(metadata) = fs::symlink_metadata(dst_child) else {
        return;
    };
    if metadata.is_dir() == is_dir {
        return;
    }
    if let Err(e) = remove_entry(dst_child, &metadata.file_type()) {
        tracing::warn!(
            "cannot remove mirror {}, whose type changed in the source: {e}",
            dst_child.display()
        );
    }
}

/// Remove the mirror entry `path`, a directory or not as `file_type` says.
fn remove_entry(path: &Path, file_type: &fs::FileType) -> io::Result<()> {
    if file_type.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// Copy a single file from `src_child` to `dst_child`, overwriting an existing
/// destination after stripping the read-only bit.
fn copy_file_child(src_child: &Path, dst_child: &Path) {
    if let Some(parent) = dst_child.parent() {
        let _ = fs::create_dir_all(parent);
    }
    clear_other_type(dst_child, false);
    if dst_child.exists() {
        if let Err(e) = make_writable(dst_child) {
            tracing::warn!("cannot make mirror writable {}: {e}", dst_child.display());
        }
        let _ = fs::remove_file(dst_child);
    }
    if let Err(e) = fs::copy(src_child, dst_child) {
        // EACCES on the source file is the common case — same policy: skip
        // and continue so the rest of the repo still indexes.
        tracing::warn!(
            "skipping file: cannot copy {} -> {}: {e}",
            src_child.display(),
            dst_child.display()
        );
    }
}

fn copy_tree(src: &Path, dst: &Path, tree: &SourceTree, ignores: &Ignores) -> anyhow::Result<()> {
    let Some(entries) = read_dir_or_skip(src)? else {
        return Ok(());
    };

    for result in entries {
        let Some((entry, file_type)) = classify_entry(result, src) else {
            continue;
        };
        let src_child = entry.path();
        let dst_child = dst.join(entry.file_name());
        match mirrored_as(&src_child, &file_type, tree, ignores) {
            Some(Mirrored::Dir) => sync_dir_child(&src_child, &dst_child, tree, ignores),
            Some(Mirrored::File) => copy_file_child(&src_child, &dst_child),
            None => {}
        }
    }
    Ok(())
}

/// How a local sync mirrors an entry of the source tree.
enum Mirrored {
    Dir,
    File,
}

/// How the source entry `src_child`, of type `file_type` (not followed
/// through a symlink), is mirrored, or `None` when it is not: the `.git` and
/// `.knot` entries, generated directories ([`SKIP_DIRS`]), the workspace,
/// gitignored paths, symlinks and special files. The copy, the prune and
/// [`source_fingerprint`] all select entries through it.
fn mirrored_as(
    src_child: &Path,
    file_type: &fs::FileType,
    tree: &SourceTree,
    ignores: &Ignores,
) -> Option<Mirrored> {
    let name_str = src_child.file_name()?.to_string_lossy();
    if name_str == ".git" || name_str == ".knot" || name_str == ".knot.lock" {
        return None;
    }
    if file_type.is_dir() && should_skip_dir(&name_str) {
        return None;
    }
    if should_skip_entry(src_child, file_type, tree, ignores) {
        return None;
    }
    if file_type.is_dir() {
        Some(Mirrored::Dir)
    } else if file_type.is_file() {
        Some(Mirrored::File)
    } else {
        // FIFOs, sockets, device nodes, etc. — not meaningful to copy.
        tracing::debug!(
            "skipping non-regular file during local sync: {}",
            src_child.display()
        );
        None
    }
}

/// A fingerprint of the files a local sync of `src` into `dst` mirrors: a
/// SHA-256 of their paths, sizes and modification times, so that an edit, a
/// new file, a deleted one or a branch switch changes it (issue #57). Only
/// metadata is read. A directory or file that cannot be read is left out, as
/// the mirror leaves it out.
pub fn source_fingerprint(src: &str, dst: &str) -> anyhow::Result<String> {
    use sha2::{Digest, Sha256};

    let src_path = PathBuf::from(src);
    let dst_path = PathBuf::from(dst);
    if !src_path.is_dir() {
        anyhow::bail!("Source path is not a directory: {}", src);
    }
    let tree = SourceTree {
        root: &src_path,
        workspace: workspace_within(&src_path, &dst_path),
    };
    let mut files = Vec::new();
    collect_mirrored_files(&src_path, &tree, &Ignores::root(&src_path), &mut files);
    files.sort_unstable();
    let mut hasher = Sha256::new();
    for (path, len, modified) in &files {
        hasher.update(path.as_bytes());
        hasher.update([0]);
        hasher.update(len.to_le_bytes());
        hasher.update(modified.to_le_bytes());
    }
    Ok(hex::encode(hasher.finalize()))
}

/// The files under `dir` a local sync mirrors, as their path relative to
/// the source root, size and modification time (nanoseconds since the Unix
/// epoch, 0 when unknown).
fn collect_mirrored_files(
    dir: &Path,
    tree: &SourceTree,
    ignores: &Ignores,
    files: &mut Vec<(String, u64, i128)>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        match mirrored_as(&path, &file_type, tree, ignores) {
            Some(Mirrored::Dir) => {
                collect_mirrored_files(&path, tree, &ignores.child(&path), files);
            }
            Some(Mirrored::File) => {
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                let modified = metadata.modified().ok().map_or(0, |time| {
                    match time.duration_since(std::time::UNIX_EPOCH) {
                        Ok(after) => after.as_nanos() as i128,
                        Err(before) => -(before.duration().as_nanos() as i128),
                    }
                });
                let relative = path.strip_prefix(tree.root).unwrap_or(&path);
                files.push((
                    relative.to_string_lossy().into_owned(),
                    metadata.len(),
                    modified,
                ));
            }
            None => {}
        }
    }
}

/// Strip the read-only bit from an existing path so a subsequent
/// `fs::copy` or recursive write can succeed.
///
/// `std::fs::copy` preserves the source file's permission bits when
/// creating the destination, so a source file with mode `0o444` produces
/// a mirror with mode `0o444`. On the next sync, opening that mirror
/// for writing (`O_WRONLY | O_TRUNC`) returns `EACCES (os error 13)`.
/// The same trap applies to directories with mode `0o555`: a subsequent
/// `fs::copy` of any child into the mirror fails because the parent
/// directory denies writes.
///
/// A no-op if the path does not exist, has no read-only bit to clear,
/// or cannot be stated. Errors from `set_permissions` propagate so the
/// caller learns about truly unrecoverable permission problems.
fn make_writable(path: &Path) -> anyhow::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let metadata = fs::metadata(path)?;
    let mut perms = metadata.permissions();
    if perms.readonly() {
        ensure_writable(&mut perms);
        fs::set_permissions(path, perms)?;
    }
    Ok(())
}

/// Restore the owner-write bit so a read-only path can be written to.
///
/// On Unix, `set_readonly(false)` is implemented as "clear the read-only
/// bit in the mode", which can leave the file world-writable depending on
/// the umask and prior state. Setting the owner-write bit explicitly
/// matches what `fs::create_dir_all` and `fs::copy` produce for freshly
/// created paths, so we are not granting any privilege the caller did
/// not already have.
#[cfg(unix)]
fn ensure_writable(perms: &mut fs::Permissions) {
    use std::os::unix::fs::PermissionsExt;
    perms.set_mode(perms.mode() | 0o200);
}

#[cfg(not(unix))]
fn ensure_writable(perms: &mut fs::Permissions) {
    perms.set_readonly(false);
}

/// Remove from the mirror `dst` of the source directory `src` every entry
/// the copy would not write there: one whose source is gone, is no longer
/// mirrored (ignored, skipped, a symlink, a special file) or changed type
/// (issue #66). The indexer's state, `.knot/` and `.knot.lock` at the mirror
/// root, is kept; any other name is pruned like the rest (issue #64).
fn prune_tree(src: &Path, dst: &Path, tree: &SourceTree, ignores: &Ignores) -> anyhow::Result<()> {
    if !dst.is_dir() {
        return Ok(());
    }
    let at_root = src == tree.root;

    for entry in fs::read_dir(dst)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name();
        if at_root && (name == ".knot" || name == ".knot.lock") {
            continue;
        }

        let dst_child = entry.path();
        let src_child = src.join(&name);
        let mirrored = fs::symlink_metadata(&src_child)
            .ok()
            .and_then(|source| mirrored_as(&src_child, &source.file_type(), tree, ignores));
        match mirrored {
            Some(Mirrored::Dir) if file_type.is_dir() => {
                prune_tree(&src_child, &dst_child, tree, &ignores.child(&src_child))?;
            }
            Some(Mirrored::File) if file_type.is_file() => {}
            _ => remove_entry(&dst_child, &file_type)?,
        }
    }
    Ok(())
}

/// Inspects `.knot/index_state.json` in `repo_path` and removes it if it was
/// written by an older `knot` version (no top-level `version` field).
///
/// Returns `true` if a stale state file was found and deleted, `false` otherwise.
///
/// This guards the local-path sync against a one-time transition when the
/// `knot` library bumps its on-disk state version. Without this, the first
/// sync after the transition would fail at `IndexState::load_for_indexer`
/// (from `knot::pipeline::state`) with a "Detected index_state v0; the minimum
/// compatible version is ..." error, because local_sync preserves `.knot/`
/// (it is the indexer's incremental state, not part of the source tree). The
/// function is a no-op when:
///   - the file does not exist (fresh mirror, no migration needed)
///   - the file has a `version` field (current format, loadable)
///   - the file is corrupt or unreadable (we do not destroy unknown content)
pub fn clear_stale_index_state(repo_path: &str) -> bool {
    let state_path = Path::new(repo_path).join(".knot").join("index_state.json");
    if !state_path.exists() {
        return false;
    }
    let Ok(content) = fs::read_to_string(&state_path) else {
        return false;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&content) else {
        return false;
    };
    let Some(obj) = value.as_object() else {
        return false;
    };
    let is_stale = !obj.contains_key("version");
    if is_stale {
        let _ = fs::remove_file(&state_path);
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_is_local_path_absolute() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().to_string_lossy().to_string();
        assert!(is_local_path(&path));
    }

    #[test]
    fn test_is_local_path_bare_git_repo() {
        // A bare repo at dir/HEAD + dir/config + dir/objects + dir/refs
        // must NOT be treated as a local working tree, because it has no
        // source files to index — only the git object database.
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(dir.path().join("config"), "[core]\n\tbare = true\n").unwrap();
        fs::create_dir(dir.path().join("objects")).unwrap();
        fs::create_dir(dir.path().join("refs")).unwrap();

        let path = dir.path().to_string_lossy().to_string();
        assert!(
            !is_local_path(&path),
            "bare git repo must be cloned, not synced as a local working tree"
        );
    }

    /// Issue #80: two spellings of a local path are one source, as are a
    /// `file://` URL and its path; two remote URLs only when they are equal.
    #[test]
    fn test_is_same_source_compares_paths_by_what_they_name() {
        let dir = TempDir::new().unwrap();
        let repo = dir.path().join("x.git");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(dir.path().join("y.git")).unwrap();
        let url = |path: &Path| path.to_string_lossy().into_owned();
        let same = |other: &str| is_same_source(&url(&repo), other);
        assert!(same(&url(&repo)));
        assert!(same(&format!("file://{}", repo.display())));
        assert!(same(&format!("file://{}/%78.git", dir.path().display())));
        assert!(same(&url(&dir.path().join("y.git/../x.git"))));
        assert!(!same(&url(&dir.path().join("y.git"))));
        assert!(!same("https://host/x.git"));
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(dir.path(), &link).unwrap();
            assert!(same(&url(&link.join("x.git"))));
        }

        fs::remove_dir(&repo).unwrap();
        assert!(same(&url(&repo)), "a source that is gone is still itself");
        assert!(is_same_source("https://host/x", "https://host/x"));
        assert!(!is_same_source("https://host/x", "https://host/x.git"));
        assert!(!is_same_source("git@host:x.git", "ssh://git@host/x.git"));
    }

    /// Issue #60: a working tree and its own `.git`, a directory or a linked
    /// worktree's file, in either order and however spelt, are the same
    /// local repository; a homonym elsewhere, the same URL twice or a remote
    /// URL is not.
    #[test]
    fn test_is_working_tree_switch() {
        let dir = TempDir::new().unwrap();
        let tree = dir.path().join("app");
        fs::create_dir_all(tree.join(".git")).unwrap();
        let linked = dir.path().join("linked");
        fs::create_dir_all(&linked).unwrap();
        fs::write(linked.join(".git"), "gitdir: /elsewhere\n").unwrap();
        let homonym = dir.path().join("other").join("app");
        fs::create_dir_all(homonym.join(".git")).unwrap();
        let s = |p: &Path| p.to_string_lossy().into_owned();
        let tree_url = s(&tree);
        let git_url = s(&tree.join(".git"));

        for (old, new) in [
            (tree_url.clone(), git_url.clone()),
            (git_url.clone(), tree_url.clone()),
            (format!("file://{tree_url}"), format!("{git_url}/")),
            (format!("{tree_url}/"), format!("file://{git_url}")),
            (s(&linked), s(&linked.join(".git"))),
        ] {
            assert!(is_working_tree_switch(&old, &new), "{old} -> {new}");
        }
        for (old, new) in [
            (tree_url.clone(), tree_url.clone()),
            (git_url.clone(), git_url.clone()),
            (tree_url.clone(), s(&homonym.join(".git"))),
            (s(&homonym), git_url.clone()),
            (tree_url.clone(), "git@github.com:org/app.git".to_string()),
            (
                "https://github.com/org/app.git".to_string(),
                git_url.clone(),
            ),
        ] {
            assert!(!is_working_tree_switch(&old, &new), "{old} -> {new}");
        }
    }

    #[test]
    fn test_is_local_path_working_tree_with_dot_git() {
        // A regular working tree has a .git/ directory containing the git
        // metadata, not HEAD/config/objects/refs at its root. This must
        // still be detected as a local working tree.
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();

        let path = dir.path().to_string_lossy().to_string();
        assert!(is_local_path(&path));
    }

    #[test]
    fn test_is_local_path_partial_bare_structure() {
        // A directory that has only some of the bare-repo markers (e.g.
        // a project named "config" with an "objects" subdir) must still
        // be treated as a regular local working tree, because the test
        // for bare-ness is the conjunction of all four markers.
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("HEAD"), "x").unwrap();
        fs::create_dir(dir.path().join("objects")).unwrap();

        let path = dir.path().to_string_lossy().to_string();
        assert!(is_local_path(&path));
    }

    #[test]
    fn test_is_local_path_remote_ssh() {
        assert!(!is_local_path("git@github.com:org/repo.git"));
    }

    #[test]
    fn test_is_local_path_remote_https() {
        assert!(!is_local_path("https://github.com/org/repo.git"));
    }

    #[test]
    fn test_is_local_path_nonexistent() {
        assert!(!is_local_path("/nonexistent/path/xyz"));
    }

    #[test]
    fn test_local_source_path_recognizes_paths_without_checking_existence() {
        for (url, path) in [
            ("/nonexistent/path/xyz", "/nonexistent/path/xyz"),
            ("file:///srv/repos/app.git", "/srv/repos/app.git"),
            ("file:///srv/my%20app/%C3%B1.git", "/srv/my app/ñ.git"),
            ("file:///srv/100%25", "/srv/100%"),
            ("file:///srv/a%2520b", "/srv/a%20b"),
            ("file:///srv/%zz%2%00%", "/srv/%zz%2%00%"),
            ("/srv/my%20app", "/srv/my%20app"),
            ("./relative/repo", "./relative/repo"),
            ("repo", "repo"),
            ("C:\\repos\\app", "C:\\repos\\app"),
            ("C:/repos/app", "C:/repos/app"),
            ("/srv/a:b/repo", "/srv/a:b/repo"),
        ] {
            assert_eq!(local_source_path(url), Some(path.into()), "{url}");
        }
    }

    #[test]
    fn test_local_source_path_rejects_remote_urls() {
        for url in [
            "https://github.com/org/repo.git",
            "http://host/repo.git",
            "ssh://git@host/repo.git",
            "git://host/repo.git",
            "git@github.com:org/repo.git",
            "deploy@build-host:repos/app.git",
            "host:repo.git",
        ] {
            assert_eq!(local_source_path(url), None, "{url}");
        }
    }

    #[test]
    fn test_sync_copies_new_file() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let dst_path = dst.path().to_string_lossy().to_string();

        sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

        fs::write(src.path().join("new.java"), "class New {}").unwrap();
        sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

        assert!(dst.path().join("new.java").exists());
    }

    #[test]
    fn test_sync_same_src_and_dst_fails_loudly() {
        // When src and dst resolve to the same canonical path, an
        // unguarded `fs::copy` would truncate every file to zero bytes.
        // The sync must detect this and bail out before doing damage.
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("important.java"), "class Important {}").unwrap();

        let path = dir.path().to_string_lossy().to_string();
        let result = sync_local_working_tree(&path, &path);
        assert!(result.is_err(), "expected same-path sync to fail loudly");
        let msg = result.unwrap_err().to_string();
        assert!(
            msg.contains("is or lies inside"),
            "error message should explain the cause, got: {msg}"
        );

        // The original file must still have its full content.
        assert_eq!(
            fs::read_to_string(dir.path().join("important.java")).unwrap(),
            "class Important {}"
        );
    }

    /// Issue #37: a source the job's wipe would delete is refused, however
    /// it is spelled; a source elsewhere, or missing, is not.
    #[test]
    fn test_check_source_location_refuses_a_source_the_wipe_would_delete() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        let dst = workspace.join("app");
        fs::create_dir_all(dst.join("sub").join("app")).unwrap();
        fs::create_dir_all(dir.path().join("src").join("app")).unwrap();
        let spelled = workspace.join("..").join("ws").join("app");

        for (src, refused) in [
            (dst.clone(), "is or lies inside"),
            (spelled.clone(), "is or lies inside"),
            (dst.join("sub").join("app"), "is or lies inside"),
            (workspace.clone(), "is the workspace itself"),
        ] {
            let err = check_source_location(&src, &dst).unwrap_err();
            assert!(err.contains(refused), "{}: {err}", src.display());
        }
        assert!(check_source_location(&dst, &spelled).is_err());

        for src in [
            dir.path().join("src").join("app"),
            dir.path().join("missing").join("app"),
            dir.path().to_path_buf(),
        ] {
            assert_eq!(
                check_source_location(&src, &dst),
                Ok(()),
                "{}",
                src.display()
            );
        }
        let not_yet_cloned = workspace.join("other");
        assert_eq!(
            check_source_location(&dir.path().join("src").join("app"), &not_yet_cloned),
            Ok(())
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_check_source_location_sees_through_a_symlinked_workspace() {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().join("ws");
        fs::create_dir_all(workspace.join("app")).unwrap();
        std::os::unix::fs::symlink(&workspace, dir.path().join("link")).unwrap();

        let src = dir.path().join("link").join("app");
        assert!(check_source_location(&src, &workspace.join("app")).is_err());
        assert!(check_source_location(&workspace.join("app"), &src).is_err());
    }

    #[test]
    fn test_sync_refuses_a_source_inside_the_destination() {
        let dir = TempDir::new().unwrap();
        let dst = dir.path().join("ws").join("app");
        let src = dst.join("nested").join("app");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.py"), "def f(): pass\n").unwrap();
        fs::write(dst.join("keep.txt"), "keep").unwrap();

        let err = sync_local_working_tree(src.to_str().unwrap(), dst.to_str().unwrap())
            .unwrap_err()
            .to_string();
        assert!(err.contains("is or lies inside"), "{err}");
        assert!(src.join("a.py").exists());
        assert!(dst.join("keep.txt").exists());
    }

    /// Issue #39: a source that holds the workspace is mirrored without it,
    /// so the mirror holds one copy of the source and none of the registry,
    /// the locks or the other repositories; a copy left by an earlier
    /// version is pruned.
    #[test]
    fn test_sync_skips_the_workspace_inside_the_source() {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("src");
        for workspace in [src.join("ws"), src.join("deep").join("ws")] {
            let dst = workspace.join("app");
            for file in [
                src.join("a.py"),
                workspace.join("repos.json"),
                workspace.join(".locks").join("app.lock"),
                workspace.join("other").join("b.py"),
            ] {
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(&file, "x").unwrap();
            }
            let stale = dst.join(workspace.strip_prefix(&src).unwrap());
            fs::create_dir_all(stale.join("app")).unwrap();
            fs::write(stale.join("repos.json"), "x").unwrap();

            for _ in 0..2 {
                sync_local_working_tree(src.to_str().unwrap(), dst.to_str().unwrap()).unwrap();
                assert!(dst.join("a.py").exists());
                assert!(!stale.exists(), "{} was mirrored", stale.display());
            }
            let mirrored: Vec<_> = ignore::WalkBuilder::new(&dst)
                .standard_filters(false)
                .build()
                .filter_map(Result::ok)
                .filter(|e| e.file_name() == "a.py" || e.file_name() == "repos.json")
                .map(|e| e.into_path())
                .collect();
            assert_eq!(mirrored, vec![dst.join("a.py")], "{}", workspace.display());
            fs::remove_dir_all(&src).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_sync_skips_the_workspace_of_a_source_reached_through_a_symlink() {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("src");
        let dst = src.join("ws").join("app");
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("a.py"), "x").unwrap();
        fs::write(src.join("ws").join("repos.json"), "x").unwrap();
        std::os::unix::fs::symlink(&src, dir.path().join("link")).unwrap();

        let link = dir.path().join("link");
        sync_local_working_tree(link.to_str().unwrap(), dst.to_str().unwrap()).unwrap();
        assert!(dst.join("a.py").exists());
        assert!(!dst.join("ws").exists());
    }

    #[test]
    fn test_sync_overwrites_modified_file() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let dst_path = dst.path().to_string_lossy().to_string();

        fs::write(src.path().join("a.java"), "class A {}").unwrap();
        sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

        fs::write(src.path().join("a.java"), "class A { void newMethod() {} }").unwrap();
        sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

        let content = fs::read_to_string(dst.path().join("a.java")).unwrap();
        assert!(content.contains("newMethod"));
    }

    #[test]
    fn test_sync_deletes_removed_file() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let dst_path = dst.path().to_string_lossy().to_string();

        fs::write(src.path().join("keep.java"), "class Keep {}").unwrap();
        fs::write(src.path().join("remove.java"), "class Remove {}").unwrap();
        sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

        assert!(dst.path().join("remove.java").exists());

        fs::remove_file(src.path().join("remove.java")).unwrap();
        sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

        assert!(dst.path().join("keep.java").exists());
        assert!(!dst.path().join("remove.java").exists());
    }

    #[test]
    fn test_sync_skips_git_dir() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let dst_path = dst.path().to_string_lossy().to_string();

        fs::create_dir_all(src.path().join(".git")).unwrap();
        fs::write(src.path().join(".git").join("config"), "[core]").unwrap();
        fs::write(src.path().join("file.java"), "class F {}").unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

        assert!(dst.path().join("file.java").exists());
        assert!(!dst.path().join(".git").exists());
    }

    #[test]
    fn test_sync_preserves_knot_artifacts() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let dst_path = dst.path().to_string_lossy().to_string();

        fs::write(src.path().join("file.java"), "class F {}").unwrap();
        sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

        fs::write(dst.path().join(".knot.lock"), "lock-content").unwrap();
        fs::create_dir_all(dst.path().join(".knot")).unwrap();
        fs::write(dst.path().join(".knot/index_state.json"), "{}").unwrap();

        fs::remove_file(src.path().join("file.java")).unwrap();
        sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

        assert!(dst.path().join(".knot.lock").exists());
        assert!(dst.path().join(".knot/index_state.json").exists());
    }

    /// Issue #64: a source entry whose name only starts with `.knot`, at the
    /// root or deeper, is mirrored and pruned like any other; a `.knot`
    /// below the root is no indexer state and is pruned too.
    #[test]
    fn test_sync_prunes_deleted_knot_prefixed_entries() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let (src_path, dst_path) = (src.path().to_str().unwrap(), dst.path().to_str().unwrap());
        fs::create_dir_all(src.path().join(".knotes")).unwrap();
        fs::create_dir_all(src.path().join("src/.knotty")).unwrap();
        fs::write(src.path().join(".knotes/notes.py"), "x = 1\n").unwrap();
        fs::write(src.path().join(".knot-env.py"), "x = 1\n").unwrap();
        fs::write(src.path().join("src/.knotty/k.py"), "x = 1\n").unwrap();
        fs::write(src.path().join("src/app.py"), "x = 1\n").unwrap();
        sync_local_working_tree(src_path, dst_path).unwrap();
        for mirrored in [".knotes/notes.py", ".knot-env.py", "src/.knotty/k.py"] {
            assert!(dst.path().join(mirrored).exists(), "{mirrored}");
        }

        fs::remove_dir_all(src.path().join(".knotes")).unwrap();
        fs::remove_file(src.path().join(".knot-env.py")).unwrap();
        fs::remove_dir_all(src.path().join("src/.knotty")).unwrap();
        fs::create_dir_all(dst.path().join("src/.knot")).unwrap();
        fs::create_dir_all(dst.path().join(".knot")).unwrap();
        sync_local_working_tree(src_path, dst_path).unwrap();

        for pruned in [".knotes", ".knot-env.py", "src/.knotty", "src/.knot"] {
            assert!(!dst.path().join(pruned).exists(), "{pruned}");
        }
        assert!(dst.path().join(".knot").is_dir(), "the indexer state");
        assert!(dst.path().join("src/app.py").exists());
    }

    /// Issue #66: an entry that changes type in the source between two syncs
    /// takes its new type in the mirror.
    #[test]
    fn test_sync_replaces_entries_that_change_type() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let (src_path, dst_path) = (src.path().to_str().unwrap(), dst.path().to_str().unwrap());
        fs::create_dir_all(src.path().join("legacy")).unwrap();
        fs::write(src.path().join("legacy/old_mod.py"), "x = 1\n").unwrap();
        fs::write(src.path().join("helpers"), "notes\n").unwrap();
        sync_local_working_tree(src_path, dst_path).unwrap();

        fs::remove_dir_all(src.path().join("legacy")).unwrap();
        fs::write(src.path().join("legacy"), "notes\n").unwrap();
        fs::remove_file(src.path().join("helpers")).unwrap();
        fs::create_dir_all(src.path().join("helpers")).unwrap();
        fs::write(src.path().join("helpers/util.py"), "x = 1\n").unwrap();
        sync_local_working_tree(src_path, dst_path).unwrap();

        assert_eq!(
            fs::read_to_string(dst.path().join("legacy")).unwrap(),
            "notes\n"
        );
        assert!(dst.path().join("helpers/util.py").is_file());
    }

    #[test]
    fn test_sync_skips_target_dir() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let dst_path = dst.path().to_string_lossy().to_string();

        // Simulate a Rust project with a fat target/ directory
        fs::create_dir_all(src.path().join("target").join("debug")).unwrap();
        fs::write(
            src.path().join("target").join("debug").join("big_binary"),
            "x".repeat(10_000).as_bytes(),
        )
        .unwrap();
        fs::write(src.path().join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

        assert!(dst.path().join("Cargo.toml").exists());
        assert!(!dst.path().join("target").exists());
        assert!(!dst.path().join("target").join("debug").exists());
    }

    #[test]
    fn test_sync_skips_node_modules_dir() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let dst_path = dst.path().to_string_lossy().to_string();

        fs::create_dir_all(src.path().join("node_modules").join("react")).unwrap();
        fs::write(
            src.path()
                .join("node_modules")
                .join("react")
                .join("index.js"),
            b"module.exports = {};",
        )
        .unwrap();
        fs::write(src.path().join("package.json"), "{}\n").unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

        assert!(dst.path().join("package.json").exists());
        assert!(!dst.path().join("node_modules").exists());
    }

    #[test]
    fn test_sync_prunes_existing_artifact_dir() {
        // The mirror was populated by a previous (unfiltered) sync and has
        // accumulated `target/` and `node_modules/`. The next sync must
        // clean them out so they don't linger forever.
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let dst_path = dst.path().to_string_lossy().to_string();

        fs::write(src.path().join("file.java"), "class F {}").unwrap();

        // Seed dst with leftover artifacts from a prior bad run
        fs::create_dir_all(dst.path().join("target")).unwrap();
        fs::write(dst.path().join("target").join("junk.o"), b"junk").unwrap();
        fs::create_dir_all(dst.path().join("node_modules").join("react")).unwrap();
        fs::write(
            dst.path()
                .join("node_modules")
                .join("react")
                .join("index.js"),
            b"old",
        )
        .unwrap();
        // Also a source file already in dst that should be preserved
        fs::write(dst.path().join("file.java"), "class F {}").unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

        assert!(dst.path().join("file.java").exists());
        assert!(!dst.path().join("target").exists());
        assert!(!dst.path().join("node_modules").exists());
    }

    #[test]
    fn test_sync_skips_nested_artifact_dir() {
        // Artifact dirs must be skipped wherever they appear in the tree,
        // not only at the root.
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let dst_path = dst.path().to_string_lossy().to_string();

        fs::create_dir_all(src.path().join("services").join("api").join("target")).unwrap();
        fs::write(
            src.path()
                .join("services")
                .join("api")
                .join("target")
                .join("artifact"),
            b"x",
        )
        .unwrap();
        fs::write(
            src.path().join("services").join("api").join("main.rs"),
            b"fn main() {}",
        )
        .unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

        assert!(
            dst.path()
                .join("services")
                .join("api")
                .join("main.rs")
                .exists()
        );
        assert!(
            !dst.path()
                .join("services")
                .join("api")
                .join("target")
                .exists()
        );
    }

    #[test]
    fn test_should_skip_dir_known_entries() {
        assert!(should_skip_dir("target"));
        assert!(should_skip_dir("node_modules"));
        assert!(should_skip_dir(".gradle"));
        assert!(should_skip_dir("build"));
        assert!(should_skip_dir("dist"));
        assert!(should_skip_dir("__pycache__"));
        assert!(should_skip_dir(".idea"));
    }

    #[test]
    fn test_should_skip_dir_legit_dirs() {
        // Dirs that look superficially similar but must NOT be skipped
        assert!(!should_skip_dir("src"));
        assert!(!should_skip_dir("tests"));
        assert!(!should_skip_dir("targeted")); // suffix-only — we match exact
        assert!(!should_skip_dir("my-target"));
    }

    #[cfg(unix)]
    mod readonly_tests {
        use super::*;
        use std::os::unix::fs::PermissionsExt;

        /// Issue #37: a repository directory that cannot be opened for
        /// reading still refuses a source inside it.
        #[test]
        fn test_check_source_location_refuses_inside_an_unreadable_dst() {
            let dir = TempDir::new().unwrap();
            let dst = dir.path().join("ws").join("app");
            let src = dst.join("inner").join("app");
            fs::create_dir_all(&src).unwrap();
            fs::set_permissions(&dst, fs::Permissions::from_mode(0o300)).unwrap();
            let result = check_source_location(&src, &dst);
            fs::set_permissions(&dst, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(result.unwrap_err().contains("is or lies inside"));
        }

        /// First sync must succeed even when the source file is read-only.
        /// `fs::copy` will mirror the `0o444` permission to the destination;
        /// what matters is that the write itself is allowed.
        #[test]
        fn test_sync_copies_readonly_source_file() {
            let src = TempDir::new().unwrap();
            let dst = TempDir::new().unwrap();
            let dst_path = dst.path().to_string_lossy().to_string();

            let file = src.path().join("ro.txt");
            fs::write(&file, "data").unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();

            sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

            assert_eq!(
                fs::read_to_string(dst.path().join("ro.txt")).unwrap(),
                "data"
            );
        }

        /// The critical regression: after a first sync, the destination file
        /// is read-only (mirrored from source). The second sync would fail
        /// with `Permission denied (os error 13)` without `make_writable`.
        #[test]
        fn test_sync_overwrites_readonly_destination_file() {
            let src = TempDir::new().unwrap();
            let dst = TempDir::new().unwrap();
            let dst_path = dst.path().to_string_lossy().to_string();

            fs::write(src.path().join("a.txt"), "v1").unwrap();
            sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

            // Force the destination read-only to simulate the failure mode
            // (e.g. second sync mirroring a `chmod 444` source).
            let dst_file = dst.path().join("a.txt");
            fs::set_permissions(&dst_file, fs::Permissions::from_mode(0o444)).unwrap();

            // Modify the source and re-sync. Without `make_writable` this
            // would fail with EACCES from `fs::copy` opening the dst.
            fs::write(src.path().join("a.txt"), "v2").unwrap();
            sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

            assert_eq!(fs::read_to_string(&dst_file).unwrap(), "v2");
        }

        /// Re-syncing must also work when the destination *directory* is
        /// read-only (`0o555`). Without `make_writable`, the inner
        /// `fs::copy` would fail with EACCES because the parent denies
        /// writes.
        #[test]
        fn test_sync_overwrites_into_readonly_destination_dir() {
            let src = TempDir::new().unwrap();
            let dst = TempDir::new().unwrap();
            let dst_path = dst.path().to_string_lossy().to_string();

            fs::create_dir_all(src.path().join("sub")).unwrap();
            fs::write(src.path().join("sub").join("a.txt"), "v1").unwrap();
            sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

            let dst_sub = dst.path().join("sub");
            fs::set_permissions(&dst_sub, fs::Permissions::from_mode(0o555)).unwrap();

            fs::write(src.path().join("sub").join("a.txt"), "v2").unwrap();
            sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

            assert_eq!(fs::read_to_string(dst_sub.join("a.txt")).unwrap(), "v2");
        }

        /// `make_writable` must be a no-op for paths that don't exist
        /// (e.g. first sync of a brand-new file).
        #[test]
        fn test_make_writable_missing_path_is_noop() {
            let dir = TempDir::new().unwrap();
            let missing = dir.path().join("nope.txt");
            assert!(make_writable(&missing).is_ok());
        }

        /// The production failure: a subdirectory owned by a different
        /// user (or `chmod 0` for any other reason) returns EACCES on
        /// `read_dir`. The sync must not abort — it must skip the
        /// unreadable subtree and copy everything else.
        #[test]
        fn test_sync_skips_unreadable_source_subdir() {
            let src = TempDir::new().unwrap();
            let dst = TempDir::new().unwrap();
            let dst_path = dst.path().to_string_lossy().to_string();

            fs::create_dir_all(src.path().join("readable")).unwrap();
            fs::write(src.path().join("readable").join("ok.txt"), "ok").unwrap();

            fs::create_dir_all(src.path().join("locked")).unwrap();
            fs::write(src.path().join("locked").join("secret.txt"), "secret").unwrap();

            // Strip all perms so even the owner cannot descend.
            fs::set_permissions(src.path().join("locked"), fs::Permissions::from_mode(0o000))
                .unwrap();

            let result = sync_local_working_tree(src.path().to_str().unwrap(), &dst_path);
            assert!(
                result.is_ok(),
                "sync must tolerate unreadable subdirs, got: {:?}",
                result.err()
            );

            // The readable subtree is mirrored normally.
            assert!(dst.path().join("readable").join("ok.txt").exists());
            assert_eq!(
                fs::read_to_string(dst.path().join("readable").join("ok.txt")).unwrap(),
                "ok"
            );
            // The locked subtree is not mirrored.
            assert!(!dst.path().join("locked").exists());

            // Restore perms so TempDir cleanup succeeds.
            let _ =
                fs::set_permissions(src.path().join("locked"), fs::Permissions::from_mode(0o755));
        }

        /// A source file owned by a different user (or `chmod 0`) cannot
        /// be read with `fs::copy` (EACCES on open). The sync must skip
        /// the file and keep going.
        #[test]
        fn test_sync_skips_unreadable_source_file() {
            let src = TempDir::new().unwrap();
            let dst = TempDir::new().unwrap();
            let dst_path = dst.path().to_string_lossy().to_string();

            fs::write(src.path().join("ok.txt"), "ok").unwrap();
            let locked = src.path().join("locked.txt");
            fs::write(&locked, "secret").unwrap();
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

            let result = sync_local_working_tree(src.path().to_str().unwrap(), &dst_path);
            assert!(
                result.is_ok(),
                "sync must tolerate unreadable files, got: {:?}",
                result.err()
            );

            assert!(dst.path().join("ok.txt").exists());
            // The locked file's bytes are not mirrored.
            assert!(!dst.path().join("locked.txt").exists());

            // Restore for TempDir cleanup.
            let _ = fs::set_permissions(&locked, fs::Permissions::from_mode(0o644));
        }

        /// Symlinks must be skipped, not followed. A symlink to
        /// `/etc/passwd` (or anywhere outside the source tree) would
        /// otherwise pull unrelated content into the mirror, and a
        /// broken symlink would error out the sync.
        #[test]
        fn test_sync_skips_symlinks() {
            let src = TempDir::new().unwrap();
            let dst = TempDir::new().unwrap();
            let dst_path = dst.path().to_string_lossy().to_string();

            fs::write(src.path().join("real.txt"), "real").unwrap();
            std::os::unix::fs::symlink("real.txt", src.path().join("link_to_real")).unwrap();
            std::os::unix::fs::symlink("/nonexistent/target", src.path().join("broken")).unwrap();
            std::os::unix::fs::symlink("/etc/passwd", src.path().join("escape")).unwrap();

            let result = sync_local_working_tree(src.path().to_str().unwrap(), &dst_path);
            assert!(result.is_ok(), "got: {:?}", result.err());

            assert!(dst.path().join("real.txt").exists());
            // No symlink was followed or copied as a symlink.
            assert!(!dst.path().join("link_to_real").exists());
            assert!(!dst.path().join("broken").exists());
            assert!(!dst.path().join("escape").exists());
        }

        /// Issue #66: a file the source replaces by a symlink leaves the
        /// mirror, since symlinks are not mirrored.
        #[test]
        fn test_sync_prunes_a_file_replaced_by_a_symlink() {
            let src = TempDir::new().unwrap();
            let dst = TempDir::new().unwrap();
            let (src_path, dst_path) = (src.path().to_str().unwrap(), dst.path().to_str().unwrap());
            fs::create_dir_all(src.path().join("src")).unwrap();
            fs::create_dir_all(src.path().join("shared")).unwrap();
            fs::write(src.path().join("src/config.py"), "x = 1\n").unwrap();
            fs::write(src.path().join("shared/real.py"), "x = 2\n").unwrap();
            sync_local_working_tree(src_path, dst_path).unwrap();
            assert!(dst.path().join("src/config.py").exists());

            fs::remove_file(src.path().join("src/config.py")).unwrap();
            std::os::unix::fs::symlink("../shared/real.py", src.path().join("src/config.py"))
                .unwrap();
            sync_local_working_tree(src_path, dst_path).unwrap();

            assert!(fs::symlink_metadata(dst.path().join("src/config.py")).is_err());
            assert!(dst.path().join("shared/real.py").exists());
        }
    }

    /// Top-level src must still fail clearly when it cannot be read.
    /// A repo whose root dir is unreadable should not silently produce
    /// an empty mirror.
    #[cfg(unix)]
    #[test]
    fn test_sync_fails_on_unreadable_top_level_src() {
        use std::os::unix::fs::PermissionsExt;
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let dst_path = dst.path().to_string_lossy().to_string();

        fs::set_permissions(src.path(), fs::Permissions::from_mode(0o000)).unwrap();

        let result = sync_local_working_tree(src.path().to_str().unwrap(), &dst_path);
        assert!(result.is_err(), "expected top-level EACCES to fail loudly");

        // Restore for TempDir cleanup.
        let _ = fs::set_permissions(src.path(), fs::Permissions::from_mode(0o755));
    }

    fn seed_state_file(repo: &Path, content: &str) {
        let knot_dir = repo.join(".knot");
        fs::create_dir_all(&knot_dir).unwrap();
        fs::write(knot_dir.join("index_state.json"), content).unwrap();
    }

    #[test]
    fn test_clear_stale_index_state_no_file() {
        let dir = TempDir::new().unwrap();
        assert!(!clear_stale_index_state(dir.path().to_str().unwrap()));
    }

    #[test]
    fn test_clear_stale_index_state_missing_version() {
        let dir = TempDir::new().unwrap();
        seed_state_file(dir.path(), r#"{"file_hashes":{"a.java":"deadbeef"}}"#);

        let removed = clear_stale_index_state(dir.path().to_str().unwrap());
        assert!(removed);
        assert!(!dir.path().join(".knot").join("index_state.json").exists());
    }

    #[test]
    fn test_clear_stale_index_state_with_version() {
        let dir = TempDir::new().unwrap();
        seed_state_file(
            dir.path(),
            r#"{"version":3,"file_hashes":{"a.java":"deadbeef"}}"#,
        );

        let removed = clear_stale_index_state(dir.path().to_str().unwrap());
        assert!(!removed);
        assert!(dir.path().join(".knot").join("index_state.json").exists());
    }

    #[test]
    fn test_clear_stale_index_state_corrupt() {
        let dir = TempDir::new().unwrap();
        seed_state_file(dir.path(), "this is not json {{{");

        let removed = clear_stale_index_state(dir.path().to_str().unwrap());
        assert!(!removed);
        // Do not destroy unreadable content — leave it for human inspection.
        assert!(dir.path().join(".knot").join("index_state.json").exists());
    }

    #[test]
    fn test_clear_stale_index_state_not_object() {
        let dir = TempDir::new().unwrap();
        seed_state_file(dir.path(), "[1, 2, 3]");

        let removed = clear_stale_index_state(dir.path().to_str().unwrap());
        assert!(!removed);
        assert!(dir.path().join(".knot").join("index_state.json").exists());
    }

    #[test]
    fn test_sync_preserves_mirror_knot_state_when_source_has_no_knot() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();

        fs::write(src.path().join("main.rs"), b"fn main(){}").unwrap();
        fs::create_dir_all(dst.path().join(".knot")).unwrap();
        let mirror_state = r#"{"version":3,"file_hashes":{"main.rs":"deadbeef"}}"#;
        fs::write(dst.path().join(".knot/index_state.json"), mirror_state).unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), dst.path().to_str().unwrap())
            .unwrap();

        let final_state = fs::read_to_string(dst.path().join(".knot/index_state.json")).unwrap();
        assert_eq!(final_state, mirror_state);
        assert!(dst.path().join("main.rs").exists());
    }

    #[test]
    fn test_sync_preserves_mirror_knot_state_when_source_has_legacy_knot() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();

        fs::create_dir_all(src.path().join(".knot")).unwrap();
        let legacy_state = r#"{"file_hashes":{"old.rs":"deadbeef"}}"#;
        fs::write(src.path().join(".knot/index_state.json"), legacy_state).unwrap();
        fs::write(src.path().join("main.rs"), b"fn main(){}").unwrap();

        fs::create_dir_all(dst.path().join(".knot")).unwrap();
        let mirror_state = r#"{"version":3,"file_hashes":{"main.rs":"abc123","lib.rs":"def456"}}"#;
        fs::write(dst.path().join(".knot/index_state.json"), mirror_state).unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), dst.path().to_str().unwrap())
            .unwrap();

        let final_state = fs::read_to_string(dst.path().join(".knot/index_state.json")).unwrap();
        assert_eq!(
            final_state, mirror_state,
            "Mirror state must survive the sync regardless the source it has"
        );
    }

    #[test]
    fn test_sync_skips_source_knot_lock() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();

        fs::write(src.path().join(".knot.lock"), b"pid:1234").unwrap();
        fs::write(src.path().join("file.rs"), b"fn main(){}").unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), dst.path().to_str().unwrap())
            .unwrap();

        assert!(!dst.path().join(".knot.lock").exists());
        assert!(dst.path().join("file.rs").exists());
    }

    #[test]
    fn test_sync_skips_entire_source_knot_subtree() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();

        fs::create_dir_all(src.path().join(".knot/fastembed_cache")).unwrap();
        fs::write(
            src.path().join(".knot/fastembed_cache/blob.bin"),
            b"binary blob",
        )
        .unwrap();
        fs::write(src.path().join("main.rs"), b"fn main(){}").unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), dst.path().to_str().unwrap())
            .unwrap();

        assert!(
            !dst.path().join(".knot").exists(),
            "copy_tree must not create any '.knot/' in the mirror if it already contained it"
        );
        assert!(dst.path().join("main.rs").exists());
    }

    #[test]
    fn test_sync_skip_is_exact_match_not_prefix() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();

        fs::write(src.path().join(".knotrc"), b"user config").unwrap();
        fs::write(src.path().join("main.rs"), b"fn main(){}").unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), dst.path().to_str().unwrap())
            .unwrap();

        assert!(
            dst.path().join(".knotrc").exists(),
            "The skip must be exact: '.knot' and '.knot.lock', NOT a prefix '.knot*'"
        );
        assert!(dst.path().join("main.rs").exists());
    }

    #[test]
    fn test_sync_gitignore_skips_matching_files() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();

        fs::write(src.path().join(".gitignore"), "*.log\n").unwrap();
        fs::write(src.path().join("app.log"), b"log data").unwrap();
        fs::write(src.path().join("main.rs"), b"fn main(){}").unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), dst.path().to_str().unwrap())
            .unwrap();

        assert!(!dst.path().join("app.log").exists());
        assert!(dst.path().join("main.rs").exists());
        assert!(dst.path().join(".gitignore").exists());
    }

    #[test]
    fn test_sync_gitignore_skips_matching_directories() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();

        fs::write(src.path().join(".gitignore"), "logs/\n").unwrap();
        fs::create_dir_all(src.path().join("logs")).unwrap();
        fs::write(src.path().join("logs/app.log"), b"log data").unwrap();
        fs::write(src.path().join("main.rs"), b"fn main(){}").unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), dst.path().to_str().unwrap())
            .unwrap();

        assert!(!dst.path().join("logs").exists());
        assert!(dst.path().join("main.rs").exists());
    }

    #[test]
    fn test_sync_gitignore_negation_pattern() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();

        fs::write(src.path().join(".gitignore"), "*.log\n!important.log\n").unwrap();
        fs::write(src.path().join("app.log"), b"log data").unwrap();
        fs::write(src.path().join("important.log"), b"important data").unwrap();
        fs::write(src.path().join("main.rs"), b"fn main(){}").unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), dst.path().to_str().unwrap())
            .unwrap();

        assert!(!dst.path().join("app.log").exists());
        assert!(dst.path().join("important.log").exists());
        assert!(dst.path().join("main.rs").exists());
    }

    #[test]
    fn test_sync_gitignore_nested_gitignore_files() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();

        fs::write(src.path().join(".gitignore"), "*.log\n").unwrap();
        fs::create_dir_all(src.path().join("src")).unwrap();
        fs::write(src.path().join("src/.gitignore"), "*.tmp\n").unwrap();
        fs::write(src.path().join("src/main.rs"), b"fn main(){}").unwrap();
        fs::write(src.path().join("src/temp.tmp"), b"temp data").unwrap();
        fs::write(src.path().join("app.log"), b"log data").unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), dst.path().to_str().unwrap())
            .unwrap();

        assert!(!dst.path().join("app.log").exists());
        assert!(!dst.path().join("src/temp.tmp").exists());
        assert!(dst.path().join("src/main.rs").exists());
    }

    /// Issue #65: a pattern with a slash in a nested `.gitignore` is
    /// anchored to that file's directory, as git reads it; the copy, the
    /// prune and the fingerprint agree on it.
    #[test]
    fn test_sync_gitignore_nested_anchored_patterns() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let api = src.path().join("services/api");
        fs::create_dir_all(api.join("generated")).unwrap();
        fs::create_dir_all(api.join("config")).unwrap();
        fs::create_dir_all(src.path().join("generated")).unwrap();
        fs::write(
            api.join(".gitignore"),
            "/generated/\nconfig/local_settings.py\n",
        )
        .unwrap();
        fs::write(api.join("generated/client.py"), "x = 1\n").unwrap();
        fs::write(api.join("config/local_settings.py"), "x = 1\n").unwrap();
        fs::write(api.join("config/settings.py"), "x = 1\n").unwrap();
        fs::write(src.path().join("generated/root.py"), "x = 1\n").unwrap();
        let (src_path, dst_path) = (src.path().to_str().unwrap(), dst.path().to_str().unwrap());

        sync_local_working_tree(src_path, dst_path).unwrap();
        let mirrored = |p: &str| dst.path().join(p).exists();
        assert!(!mirrored("services/api/generated/client.py"));
        assert!(!mirrored("services/api/config/local_settings.py"));
        assert!(mirrored("services/api/config/settings.py"));
        assert!(
            mirrored("generated/root.py"),
            "anchored to services/api only"
        );

        // A mirror holding them from before is pruned.
        fs::create_dir_all(dst.path().join("services/api/generated")).unwrap();
        fs::write(dst.path().join("services/api/generated/client.py"), "").unwrap();
        fs::write(dst.path().join("services/api/config/local_settings.py"), "").unwrap();
        let before = source_fingerprint(src_path, dst_path).unwrap();
        sync_local_working_tree(src_path, dst_path).unwrap();
        assert!(!mirrored("services/api/generated"));
        assert!(!mirrored("services/api/config/local_settings.py"));

        // An edit of an ignored file does not change the fingerprint.
        fs::write(api.join("config/local_settings.py"), "x = 22\n").unwrap();
        assert_eq!(source_fingerprint(src_path, dst_path).unwrap(), before);
    }

    /// A nested `.gitignore` overrides its parents for the paths below it.
    #[test]
    fn test_sync_gitignore_nested_negation_overrides_the_root() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        fs::write(src.path().join(".gitignore"), "*.gen.py\n").unwrap();
        fs::create_dir_all(src.path().join("keep")).unwrap();
        fs::write(src.path().join("keep/.gitignore"), "!*.gen.py\n").unwrap();
        fs::write(src.path().join("a.gen.py"), "x = 1\n").unwrap();
        fs::write(src.path().join("keep/b.gen.py"), "x = 1\n").unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), dst.path().to_str().unwrap())
            .unwrap();

        assert!(!dst.path().join("a.gen.py").exists());
        assert!(dst.path().join("keep/b.gen.py").exists());
    }

    /// Issue #131: for git, a nested `.gitignore` that un-ignores a directory
    /// says nothing of the files in it, which those above still ignore. The
    /// copy, the prune and the fingerprint agree on it.
    #[test]
    fn test_sync_gitignore_unignored_directory_keeps_the_rules_of_its_files() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let local = src.path().join("tools/local");
        fs::create_dir_all(&local).unwrap();
        fs::write(src.path().join(".gitignore"), "secrets_*.py\n").unwrap();
        fs::write(src.path().join("tools/.gitignore"), "!local/\n").unwrap();
        fs::write(local.join("run.py"), "x = 1\n").unwrap();
        fs::write(local.join("secrets_dev.py"), "x = 1\n").unwrap();
        // A mirror an earlier version made holds the ignored file.
        fs::create_dir_all(dst.path().join("tools/local")).unwrap();
        fs::write(dst.path().join("tools/local/secrets_dev.py"), "").unwrap();
        let (src_path, dst_path) = (src.path().to_str().unwrap(), dst.path().to_str().unwrap());

        sync_local_working_tree(src_path, dst_path).unwrap();

        assert!(dst.path().join("tools/local/run.py").exists());
        assert!(!dst.path().join("tools/local/secrets_dev.py").exists());
        let before = source_fingerprint(src_path, dst_path).unwrap();
        fs::write(local.join("secrets_dev.py"), "x = 22\n").unwrap();
        assert_eq!(source_fingerprint(src_path, dst_path).unwrap(), before);
    }

    /// The names of the files the indexer finds in the mirror `dst`.
    fn indexable(dst: &Path) -> Vec<String> {
        knot::pipeline::input::discover_files(dst.to_str().unwrap(), false)
            .unwrap()
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    /// Issue #128: the `.gitignore` of a repository that holds the workspace
    /// leaves no file of a mirror out of the index, nor does its `.ignore`
    /// (knot#295), and those of the source still apply. Each sync keeps it
    /// so, and a workspace that no repository holds gets a mirror without a
    /// `.git`.
    #[test]
    fn test_sync_sets_the_mirror_apart_from_a_repository_above() {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("src");
        fs::create_dir_all(src.join("lib")).unwrap();
        fs::write(src.join(".gitignore"), "lib/gen.py\n").unwrap();
        for file in ["main.py", "lib/util.py", "lib/gen.py"] {
            fs::write(src.join(file), "x = 1\n").unwrap();
        }
        let holder = dir.path().join("holder");
        let dst = holder.join("ws").join("app");
        fs::create_dir_all(&dst).unwrap();
        let sync = || sync_local_working_tree(src.to_str().unwrap(), dst.to_str().unwrap());

        sync().unwrap();
        assert!(!dst.join(".git").exists(), "nothing to set it apart from");

        fs::create_dir(holder.join(".git")).unwrap();
        for ignored in ["lib/", "*"] {
            for file in [".gitignore", ".ignore"] {
                fs::write(holder.join(file), format!("{ignored}\n")).unwrap();
            }
            for _ in 0..2 {
                sync().unwrap();
                assert_eq!(indexable(&dst), ["util.py", "main.py"], "{ignored}");
            }
        }

        fs::remove_dir(holder.join(".git")).unwrap();
        sync().unwrap();
        assert!(!dst.join(".git").exists());
        assert_eq!(indexable(&dst), ["util.py", "main.py"]);
    }

    #[test]
    fn test_sync_gitignore_directory_negation_does_not_unignore_files() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let source = src.path().to_str().unwrap();
        let mirror = dst.path().to_str().unwrap();
        fs::create_dir_all(src.path().join("tools/local")).unwrap();
        fs::write(
            src.path().join("tools/.gitignore"),
            "!local/\n!local/keep.gen.py\n",
        )
        .unwrap();
        fs::write(src.path().join("tools/local/a.gen.py"), "a = 1\n").unwrap();
        fs::write(src.path().join("tools/local/keep.gen.py"), "b = 2\n").unwrap();
        sync_local_working_tree(source, mirror).unwrap();
        assert!(dst.path().join("tools/local/a.gen.py").exists());

        // Re-include the directory, but only the explicitly named generated file.
        fs::write(src.path().join(".gitignore"), "local/\n*.gen.py\n").unwrap();
        fs::write(src.path().join("tools/local/new.gen.py"), "c = 3\n").unwrap();
        sync_local_working_tree(source, mirror).unwrap();
        assert!(!dst.path().join("tools/local/a.gen.py").exists());
        assert!(!dst.path().join("tools/local/new.gen.py").exists());
        assert!(dst.path().join("tools/local/keep.gen.py").exists());

        let before = source_fingerprint(source, mirror).unwrap();
        fs::write(src.path().join("tools/local/a.gen.py"), "a = 4\n").unwrap();
        assert_eq!(source_fingerprint(source, mirror).unwrap(), before);
    }

    #[test]
    fn test_sync_gitignore_wildcard_pattern() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();

        fs::write(src.path().join(".gitignore"), "*.pyc\n").unwrap();
        fs::write(src.path().join("module.pyc"), b"compiled").unwrap();
        fs::write(src.path().join("module.py"), b"source").unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), dst.path().to_str().unwrap())
            .unwrap();

        assert!(!dst.path().join("module.pyc").exists());
        assert!(dst.path().join("module.py").exists());
    }

    #[test]
    fn test_sync_gitignore_prunes_previously_copied_ignored_files() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();
        let dst_path = dst.path().to_string_lossy().to_string();

        fs::write(src.path().join("app.log"), b"log data").unwrap();
        fs::write(src.path().join("main.rs"), b"fn main(){}").unwrap();
        sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();
        assert!(dst.path().join("app.log").exists());

        fs::write(src.path().join(".gitignore"), "*.log\n").unwrap();
        sync_local_working_tree(src.path().to_str().unwrap(), &dst_path).unwrap();

        assert!(!dst.path().join("app.log").exists());
        assert!(dst.path().join("main.rs").exists());
    }

    #[test]
    fn test_sync_no_gitignore_copies_everything() {
        let src = TempDir::new().unwrap();
        let dst = TempDir::new().unwrap();

        fs::write(src.path().join("app.log"), b"log data").unwrap();
        fs::write(src.path().join("main.rs"), b"fn main(){}").unwrap();

        sync_local_working_tree(src.path().to_str().unwrap(), dst.path().to_str().unwrap())
            .unwrap();

        assert!(dst.path().join("app.log").exists());
        assert!(dst.path().join("main.rs").exists());
    }

    /// The source tree of the fingerprint tests: a mirrored file in a
    /// subdirectory, and entries the mirror leaves out.
    fn fingerprint_tree() -> (TempDir, String, String) {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("src");
        fs::create_dir_all(src.join("pkg")).unwrap();
        fs::create_dir_all(src.join(".git")).unwrap();
        fs::create_dir_all(src.join("target")).unwrap();
        fs::write(src.join(".gitignore"), "*.log\n").unwrap();
        fs::write(src.join("pkg/a.py"), "x = 1\n").unwrap();
        fs::write(src.join("app.log"), "log\n").unwrap();
        fs::write(src.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(src.join("target/out.bin"), "bin").unwrap();
        let dst = dir.path().join("ws").join("repo");
        let (src, dst) = (
            src.to_string_lossy().into_owned(),
            dst.to_string_lossy().into_owned(),
        );
        (dir, src, dst)
    }

    /// Issue #57: an edit, a new file, a deletion or a touch changes the
    /// fingerprint; an entry the mirror leaves out does not, and neither
    /// does reading it again.
    #[test]
    fn test_source_fingerprint_follows_the_mirrored_files_only() {
        let (dir, src, dst) = fingerprint_tree();
        let root = dir.path().join("src");
        let fingerprint = || source_fingerprint(&src, &dst).unwrap();
        let first = fingerprint();
        assert_eq!(first, fingerprint(), "reading twice gives the same");

        fs::write(root.join("app.log"), "more log\n").unwrap();
        fs::write(root.join(".git/HEAD"), "ref: refs/heads/other\n").unwrap();
        fs::write(root.join("target/out.bin"), "rebuilt").unwrap();
        fs::create_dir_all(root.join("node_modules/x")).unwrap();
        fs::write(root.join("node_modules/x/i.js"), "1").unwrap();
        assert_eq!(fingerprint(), first, "entries the mirror leaves out");

        let mut seen = vec![first];
        let mut changed = |what: &str| {
            let now = fingerprint();
            assert!(!seen.contains(&now), "{what} changes the fingerprint");
            seen.push(now);
        };
        fs::write(root.join("pkg/a.py"), "x = 22\n").unwrap();
        changed("an edit");
        fs::write(root.join("pkg/b.py"), "").unwrap();
        changed("a new file");
        fs::remove_file(root.join("pkg/b.py")).unwrap();
        fs::rename(root.join("pkg/a.py"), root.join("pkg/c.py")).unwrap();
        changed("a rename");
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        fs::File::options()
            .write(true)
            .open(root.join("pkg/c.py"))
            .unwrap()
            .set_modified(later)
            .unwrap();
        changed("a touch");
        fs::write(root.join(".gitignore"), "").unwrap();
        changed("a .gitignore that no longer hides app.log");
    }

    /// Issue #57: the fingerprint covers exactly the files the mirror holds.
    #[test]
    fn test_source_fingerprint_covers_the_mirrored_files() {
        let (_dir, src, dst) = fingerprint_tree();
        sync_local_working_tree(&src, &dst).unwrap();
        let src_path = PathBuf::from(&src);
        let tree = SourceTree {
            root: &src_path,
            workspace: None,
        };
        let mut fingerprinted = Vec::new();
        collect_mirrored_files(
            &src_path,
            &tree,
            &Ignores::root(&src_path),
            &mut fingerprinted,
        );
        let mut fingerprinted: Vec<String> = fingerprinted.into_iter().map(|f| f.0).collect();
        fingerprinted.sort();
        let mut mirrored: Vec<String> = ignore::WalkBuilder::new(&dst)
            .standard_filters(false)
            .build()
            .flatten()
            .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
            .map(|e| {
                e.path()
                    .strip_prefix(&dst)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        mirrored.sort();
        assert_eq!(fingerprinted, mirrored);
        assert_eq!(
            fingerprinted,
            [
                ".gitignore",
                &Path::new("pkg").join("a.py").to_string_lossy()
            ]
        );
    }

    #[test]
    fn test_source_fingerprint_of_a_missing_source_fails() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("missing").to_string_lossy().into_owned();
        assert!(source_fingerprint(&missing, &dir.path().join("ws/r").to_string_lossy()).is_err());
    }
}
