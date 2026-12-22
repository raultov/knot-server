//! Runs `git` for the server: without a terminal to prompt on, with a limit
//! on how long it may wait for a remote, and in a process group of its own,
//! so that giving up on it, or dropping it when the server stops, also ends
//! the helpers it started (`git-remote-http`, `ssh`, `git-upload-pack`).

use std::process::{ExitStatus, Output, Stdio};
use std::time::Duration;

use tokio::io::AsyncReadExt as _;
use tokio::process::{Child, Command};

/// How long a terminated git and its helpers have to remove their lock and
/// temporary files before they are killed.
#[cfg(unix)]
const TERMINATION_GRACE: Duration = Duration::from_secs(2);

/// How much of the end of git's stderr is kept for an error message.
const STDERR_TAIL_BYTES: usize = 8 * 1024;

/// A running git. Dropping it before it was waited for terminates its group.
struct GitProcess {
    child: Child,
    /// The process id, also the group's, until the process has ended.
    running: Option<u32>,
}

impl GitProcess {
    fn spawn(cmd: &mut Command) -> std::io::Result<Self> {
        cmd.env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        let child = cmd.spawn()?;
        let running = child.id();
        Ok(Self { child, running })
    }

    async fn wait(&mut self) -> std::io::Result<ExitStatus> {
        let status = self.child.wait().await?;
        self.running = None;
        Ok(status)
    }
}

impl Drop for GitProcess {
    fn drop(&mut self) {
        if let Some(id) = self.running {
            terminate_group(&mut self.child, id);
        }
    }
}

/// Ask the group `id` to end, then kill what is left of it after
/// [`TERMINATION_GRACE`]. Synchronous, since it also runs while the runtime
/// shuts down; git ends within milliseconds of the request.
#[cfg(unix)]
fn terminate_group(child: &mut Child, id: u32) {
    use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};

    let Some(group) = i32::try_from(id).ok().and_then(Pid::from_raw) else {
        return;
    };
    let _ = kill_process_group(group, Signal::TERM);
    let deadline = std::time::Instant::now() + TERMINATION_GRACE;
    while std::time::Instant::now() < deadline {
        // Reaps git itself, which otherwise stays in the group as a zombie.
        let _ = child.try_wait();
        if test_kill_process_group(group).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = kill_process_group(group, Signal::KILL);
}

#[cfg(windows)]
fn terminate_group(_child: &mut Child, id: u32) {
    let _ = std::process::Command::new("taskkill")
        .args(["/T", "/F", "/PID", &id.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Run `cmd` and collect its output; `None` when it has not ended within
/// `limit`.
pub async fn output_within(cmd: &mut Command, limit: Duration) -> std::io::Result<Option<Output>> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut git = GitProcess::spawn(cmd)?;
    let mut out = git.child.stdout.take().expect("stdout is piped");
    let mut err = git.child.stderr.take().expect("stderr is piped");
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let ended = tokio::time::timeout(limit, async {
        tokio::try_join!(
            out.read_to_end(&mut stdout),
            err.read_to_end(&mut stderr),
            git.wait()
        )
    })
    .await;
    match ended {
        Ok(result) => {
            let (_, _, status) = result?;
            Ok(Some(Output {
                status,
                stdout,
                stderr,
            }))
        }
        Err(_) => Ok(None),
    }
}

/// Run `cmd`, named `what` in errors, and fail unless it succeeds. With
/// `max_silence`, also give up once git has written nothing to stderr for
/// that long: `--progress` makes a transfer write there as long as it moves,
/// however long it takes.
pub async fn run(
    cmd: &mut Command,
    what: &str,
    max_silence: Option<Duration>,
) -> anyhow::Result<()> {
    cmd.stderr(Stdio::piped());
    let mut git = GitProcess::spawn(cmd)?;
    let mut err = git.child.stderr.take().expect("stderr is piped");
    let mut tail = Vec::new();
    let mut chunk = [0u8; 4096];
    let silence = max_silence.unwrap_or(Duration::MAX);
    loop {
        match tokio::time::timeout(silence, err.read(&mut chunk)).await {
            Ok(Ok(0)) => break,
            Ok(read) => {
                tail.extend_from_slice(&chunk[..read?]);
                let excess = tail.len().saturating_sub(STDERR_TAIL_BYTES);
                tail.drain(..excess);
            }
            Err(_) => anyhow::bail!("{what} made no progress for {}s", silence.as_secs()),
        }
    }
    let status = git.wait().await?;
    anyhow::ensure!(
        status.success(),
        "{what} failed with exit code: {:?}: {}",
        status.code(),
        messages(&String::from_utf8_lossy(&tail))
    );
    Ok(())
}

/// The lines of git's stderr that are not progress.
fn messages(stderr: &str) -> String {
    stderr
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.contains("% (") && !line.ends_with(", done."))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_messages_leave_progress_out() {
        let stderr = "Cloning into 'x'...\nremote: Counting objects: 100% (3/3), done.\n\
                      Receiving objects:  50% (1/2)\rReceiving objects: 100% (2/2), done.\n\
                      fatal: early EOF\n";
        assert_eq!(messages(stderr), "Cloning into 'x'...\nfatal: early EOF");
    }

    #[cfg(unix)]
    mod unix {
        use super::super::*;
        use std::path::Path;
        use tempfile::TempDir;

        /// A shell that starts a helper, writes the helper's pid to `pid`
        /// and waits for it, as git does with `git-upload-pack`.
        fn with_helper(dir: &Path) -> Command {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", "sleep 300 & echo $! > pid.tmp; mv pid.tmp pid; wait"])
                .current_dir(dir);
            cmd
        }

        fn helper_pid(dir: &Path) -> Option<rustix::process::Pid> {
            let pid = std::fs::read_to_string(dir.join("pid")).ok()?;
            rustix::process::Pid::from_raw(pid.trim().parse().ok()?)
        }

        /// The helper is reaped by init, some time after it ends.
        async fn assert_ends(pid: rustix::process::Pid) {
            for _ in 0..500 {
                if rustix::process::test_kill_process(pid).is_err() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("the helper {pid:?} still runs");
        }

        /// Issue #74: giving up on git ends its helpers too.
        #[tokio::test]
        async fn test_a_timeout_ends_the_helpers() {
            let dir = TempDir::new().unwrap();
            let output = output_within(&mut with_helper(dir.path()), Duration::from_secs(1))
                .await
                .unwrap();
            assert!(output.is_none());
            assert_ends(helper_pid(dir.path()).expect("the helper started")).await;
        }

        /// Issue #77: a runtime shutting down with a git running does not
        /// wait for it, and leaves no helper behind.
        #[test]
        fn test_a_runtime_shutdown_ends_git_and_its_helpers() {
            let dir = TempDir::new().unwrap();
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let path = dir.path().to_path_buf();
            runtime.spawn(async move { run(&mut with_helper(&path), "git", None).await });
            let pid = (0..500)
                .find_map(|_| {
                    std::thread::sleep(Duration::from_millis(10));
                    helper_pid(dir.path())
                })
                .expect("the helper started");
            let stopping = std::time::Instant::now();
            drop(runtime);
            assert!(stopping.elapsed() < Duration::from_secs(30));
            tokio::runtime::Runtime::new()
                .unwrap()
                .block_on(assert_ends(pid));
        }

        #[tokio::test]
        async fn test_run_gives_up_on_silence_only() {
            let mut talking = Command::new("sh");
            talking.args([
                "-c",
                "for i in 1 2 3 4 5 6; do echo $i >&2; sleep 0.5; done",
            ]);
            run(&mut talking, "talking", Some(Duration::from_secs(2)))
                .await
                .unwrap();

            let mut silent = Command::new("sh");
            silent.args(["-c", "sleep 300"]);
            let err = run(&mut silent, "silent", Some(Duration::from_secs(1)))
                .await
                .unwrap_err();
            assert_eq!(err.to_string(), "silent made no progress for 1s");
        }

        #[tokio::test]
        async fn test_run_reports_what_git_said() {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", "echo 'fatal: nope' >&2; exit 3"]);
            let err = run(&mut cmd, "git x", None).await.unwrap_err();
            assert_eq!(
                err.to_string(),
                "git x failed with exit code: Some(3): fatal: nope"
            );
        }
    }
}
