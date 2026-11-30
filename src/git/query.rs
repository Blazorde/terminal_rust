//! Short read-only Git queries whose answer is only a convenience: they are
//! bounded in time and size, and any failure gives no answer.

use std::ffi::OsStr;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// How long a killed query is given to close its output.
const CLOSE_GRACE: Duration = Duration::from_millis(100);

/// `git` in `directory`, with the environment of the shell, that takes no
/// optional lock, never asks anything and does not start a file system monitor.
pub(crate) fn command(program: Option<&OsStr>, directory: &Path) -> Command {
    let mut command = match program {
        Some(program) => Command::new(program),
        None => Command::new(super::git_program()),
    };
    super::apply_git_environment(&mut command);
    // `-C` and not a working directory of the child, which a relative entry of
    // `PATH` would search for `git` itself.
    command
        // The monitor named by a repository configuration is a program.
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
        .arg("-C")
        .arg(directory)
        // A partial clone would otherwise fetch, which runs the remote's programs.
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    command
}

/// The standard output of `command` if it succeeds before `deadline` and prints
/// at most `limit` bytes. Otherwise it is killed, with its process group on Unix.
pub(crate) fn output_within(
    mut command: Command,
    deadline: Instant,
    limit: usize,
) -> Option<Vec<u8>> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // A group of its own, so that what Git starts can be killed with it.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);

    let mut child = command.spawn().ok()?;
    let Some(stdout) = child.stdout.take() else {
        stop(&mut child);
        return None;
    };
    let (sender, receiver) = mpsc::channel();
    let reader = thread::Builder::new().spawn(move || {
        let mut bytes = Vec::new();
        let read = stdout
            .take((limit as u64).saturating_add(1))
            .read_to_end(&mut bytes);
        // The pipe is closed by now: a child that prints more cannot block.
        let _ = sender.send(read.is_ok_and(|_| bytes.len() <= limit).then_some(bytes));
    });
    let Ok(reader) = reader else {
        stop(&mut child);
        return None;
    };

    let received = receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    let closed = received.is_ok();
    let output = match received {
        Ok(Some(bytes)) => succeeds_before(&mut child, deadline).then_some(bytes),
        _ => {
            stop(&mut child);
            None
        }
    };
    // A process that left the group can hold the pipe open: its reader is then
    // left to end with it rather than freezing the line editor.
    if closed || receiver.recv_timeout(CLOSE_GRACE).is_ok() {
        let _ = reader.join();
    }
    output
}

/// Whether `child` succeeds before `deadline`. It is reaped in every case.
fn succeeds_before(child: &mut Child, deadline: Instant) -> bool {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(2)),
            _ => {
                stop(child);
                return false;
            }
        }
    }
}

/// Kill and reap `child`, which must not have been reaped yet: until then its
/// number is sure to name its group.
fn stop(child: &mut Child) {
    #[cfg(unix)]
    if let Some(group) = i32::try_from(child.id())
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    fn run(script: &str, timeout: Duration, limit: usize) -> (Option<Vec<u8>>, Duration) {
        let started = Instant::now();
        let output = output_within(shell(script), started + timeout, limit);
        (output, started.elapsed())
    }

    #[test]
    fn only_a_short_successful_answer_is_given() {
        let long = Duration::from_secs(20);

        assert_eq!(run("printf abcd", long, 4).0, Some(b"abcd".to_vec()));
        assert_eq!(run("printf abcde", long, 4).0, None);
        assert_eq!(run("printf abcd; exit 1", long, 4).0, None);
        // Endless output is cut at the limit, long before the deadline.
        let (output, elapsed) = run("while :; do echo y; done", long, 1_000);
        assert_eq!(output, None);
        assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
    }

    #[test]
    fn a_slow_command_is_killed_with_what_it_started() {
        // The second one leaves a process behind that keeps the output open.
        for tail in ["wait", "exit 0"] {
            let file = crate::utils::path::temp_path("query", tail.split(' ').next().unwrap());
            let script = format!("sleep 30 & echo $! > '{}'; {tail}", file.display());
            let (output, elapsed) = run(&script, Duration::from_millis(500), 100);

            assert_eq!(output, None);
            assert!(elapsed < Duration::from_secs(10), "{elapsed:?}");
            let pid = std::fs::read_to_string(&file).expect("pid file");
            let _ = std::fs::remove_file(&file);
            assert!(ends_soon(pid.trim()), "{tail}: {pid} still runs");
        }
    }

    /// Whether the process `pid` is gone, or only waits to be reaped, within 5 s.
    fn ends_soon(pid: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let state = Command::new("ps")
                .args(["-o", "stat=", "-p", pid])
                .output()
                .expect("ps");
            let state = String::from_utf8_lossy(&state.stdout);
            if state.trim().is_empty() || state.trim().starts_with('Z') {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }
}
