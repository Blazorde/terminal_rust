use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::utils::job_control::{self, Finished};

pub(crate) mod query;

/// How long the prompt waits for `git status` before leaving the segment out.
const PROMPT_GIT_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptGitInfo {
    pub branch: String,
    pub dirty: bool,
}

#[derive(Debug)]
pub enum GitCommandError {
    GitUnavailable(io::Error),
    CurrentDirectory(io::Error),
    CommandFailed(Option<i32>),
}

impl fmt::Display for GitCommandError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GitUnavailable(error) => {
                write!(formatter, "git: executable unavailable: {error}")
            }
            Self::CurrentDirectory(error) => {
                write!(formatter, "git: unable to read current directory: {error}")
            }
            Self::CommandFailed(Some(code)) => {
                write!(formatter, "git: command failed with exit code {code}")
            }
            Self::CommandFailed(None) => write!(formatter, "git: command terminated by signal"),
        }
    }
}

impl std::error::Error for GitCommandError {}

/// Returns whether `path` belongs to a non-bare Git working tree.
///
/// A missing Git executable, an invalid path, and a directory outside a
/// repository are all treated as `false` so Git detection never prevents the
/// shell from starting.
pub fn is_inside_work_tree(path: &Path) -> bool {
    is_inside_work_tree_with_program(path, git_program())
}

/// Collects the branch and working-tree state with one stable porcelain call.
///
/// Git being unavailable, a directory outside a repository, or malformed
/// output all disable the optional prompt segment instead of failing the shell.
pub fn prompt_info(path: &Path) -> Option<PromptGitInfo> {
    prompt_info_with_program(path, git_program())
}

/// The command that runs Git with `args` in the current directory, with the
/// bundled runtime's environment and the shell's exports, for a pipeline stage
/// that connects its streams itself.
pub(crate) fn native_command(args: &[String]) -> Command {
    let mut command = Command::new(git_program());
    apply_git_environment(&mut command);
    command.args(args);
    command
}

pub fn run_native_command(path: &Path, args: &[String]) -> Result<ExitStatus, GitCommandError> {
    run_native_command_with_program(path, args, git_program())
}

fn git_program() -> OsString {
    std::env::var_os("TERMINAL_RUST_GIT").unwrap_or_else(|| OsString::from("git"))
}

fn run_native_command_with_program(
    path: &Path,
    args: &[String],
    program: impl AsRef<OsStr>,
) -> Result<ExitStatus, GitCommandError> {
    let mut command = Command::new(program);
    apply_git_environment(&mut command);
    command
        .current_dir(path)
        .args(args)
        // Inherit all three standard streams so Git can use the terminal for
        // pagers, editors, SSH prompts, credential helpers, and other tools.
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    let text = format!("git {}", args.join(" "));
    match job_control::run_foreground(command, text.trim())
        .map_err(GitCommandError::GitUnavailable)?
    {
        Finished::Exited(status) if status.success() => Ok(status),
        Finished::Exited(status) => Err(GitCommandError::CommandFailed(status.code())),
        // `Ctrl+Z` in a pager or an editor Git started: the job says so itself.
        Finished::Stopped => Ok(job_control::success_status()),
    }
}

fn is_inside_work_tree_with_program(path: &Path, program: impl AsRef<OsStr>) -> bool {
    let mut command = Command::new(program);
    apply_git_environment(&mut command);
    let output = command
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "--is-inside-work-tree"])
        .stderr(Stdio::null())
        .output();

    let Ok(output) = output else {
        return false;
    };

    output.status.success() && output_means_inside(&output.stdout)
}

fn prompt_info_with_program(path: &Path, program: impl AsRef<OsStr>) -> Option<PromptGitInfo> {
    let mut command = Command::new(program);
    apply_git_environment(&mut command);
    command
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(path)
        .args([
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=normal",
        ]);
    let stdout = output_within(&mut command, PROMPT_GIT_TIMEOUT)?;
    parse_prompt_status(&stdout)
}

/// Run `command` and return its standard output if it succeeds before `timeout`.
///
/// `git status` can take many seconds in a huge repository or on a slow network
/// disk, and the prompt waits for it. Past the deadline the process is killed and
/// the segment is left out rather than freezing every prompt.
fn output_within(command: &mut Command, timeout: Duration) -> Option<Vec<u8>> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    // Read on a thread so a full pipe cannot block the child while we wait.
    let reader = thread::spawn(move || {
        let mut buffer = Vec::new();
        stdout.read_to_end(&mut buffer).ok().map(|_| buffer)
    });

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    reader.join().ok().flatten()
                } else {
                    None
                };
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            // Timed out, or the status cannot be read. The reader thread ends once
            // the pipe closes; it is not joined, a grandchild may still hold it.
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

fn apply_git_environment(command: &mut Command) {
    if let Some(exec_path) = std::env::var_os("TERMINAL_RUST_GIT_EXEC_PATH") {
        command.env("GIT_EXEC_PATH", exec_path);
    }
    if let Some(template_dir) = std::env::var_os("TERMINAL_RUST_GIT_TEMPLATE_DIR") {
        command.env("GIT_TEMPLATE_DIR", template_dir);
    }
    if let Some(ca_bundle) = std::env::var_os("TERMINAL_RUST_GIT_CA_BUNDLE") {
        command.env("GIT_SSL_CAINFO", ca_bundle);
    }
    // Exported variables come last so the user can override the bundled values.
    crate::utils::shell_env::prepare_child(command);
}

fn parse_prompt_status(stdout: &[u8]) -> Option<PromptGitInfo> {
    let output = std::str::from_utf8(stdout).ok()?;
    let mut head = None;
    let mut oid = None;
    let mut dirty = false;

    for line in output.lines() {
        if let Some(value) = line.strip_prefix("# branch.head ") {
            head = Some(value.trim());
        } else if let Some(value) = line.strip_prefix("# branch.oid ") {
            oid = Some(value.trim());
        } else if !line.starts_with("# ") && !line.is_empty() {
            dirty = true;
        }
    }

    let head = head?;
    let branch = if head == "(detached)" {
        let short_oid = oid
            .filter(|value| *value != "(initial)")
            .map(|value| &value[..value.len().min(7)])
            .unwrap_or("unknown");
        format!("detached@{short_oid}")
    } else {
        head.to_string()
    };

    Some(PromptGitInfo { branch, dirty })
}

fn output_means_inside(stdout: &[u8]) -> bool {
    std::str::from_utf8(stdout).is_ok_and(|output| output.trim() == "true")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    use crate::utils::path::temp_path;

    #[cfg(unix)]
    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[cfg(unix)]
    #[test]
    fn output_within_returns_the_output_of_a_quick_command() {
        let output = output_within(&mut shell("printf hello"), Duration::from_secs(10));

        assert_eq!(output, Some(b"hello".to_vec()));
    }

    #[cfg(unix)]
    #[test]
    fn output_within_gives_up_on_a_command_that_runs_too_long() {
        let started = Instant::now();

        let output = output_within(&mut shell("sleep 30"), Duration::from_millis(200));

        assert_eq!(output, None);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the wait must stop at the deadline, took {:?}",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn output_within_ignores_a_failing_command() {
        let output = output_within(&mut shell("echo partial; exit 1"), Duration::from_secs(10));

        assert_eq!(output, None);
    }

    #[cfg(unix)]
    #[test]
    fn output_within_does_not_block_on_output_larger_than_the_pipe() {
        let output = output_within(
            &mut shell("head -c 300000 /dev/zero"),
            Duration::from_secs(10),
        )
        .expect("a large output should be collected");

        assert_eq!(output.len(), 300_000);
    }

    #[test]
    fn output_within_reports_a_missing_program() {
        let mut command = Command::new("terminal-rust-no-such-program");

        assert_eq!(output_within(&mut command, Duration::from_secs(1)), None);
    }

    #[test]
    fn recognizes_git_inside_work_tree_output() {
        assert!(output_means_inside(b"true\n"));
        assert!(output_means_inside(b" true \r\n"));
    }

    #[test]
    fn rejects_non_work_tree_output() {
        assert!(!output_means_inside(b"false\n"));
        assert!(!output_means_inside(b"unexpected\n"));
        assert!(!output_means_inside(&[0xff]));
    }

    #[test]
    fn parses_clean_and_dirty_prompt_status() {
        let clean = parse_prompt_status(
            b"# branch.oid 0123456789abcdef\n# branch.head main\n# branch.upstream origin/main\n",
        );
        let dirty = parse_prompt_status(
            b"# branch.oid 0123456789abcdef\r\n# branch.head feature/test\r\n1 .M N... 100644 100644 100644 abc def file.txt\r\n? new.txt\r\n",
        );

        assert_eq!(
            clean,
            Some(PromptGitInfo {
                branch: "main".to_string(),
                dirty: false,
            })
        );
        assert_eq!(
            dirty,
            Some(PromptGitInfo {
                branch: "feature/test".to_string(),
                dirty: true,
            })
        );
    }

    #[test]
    fn gives_detached_head_a_stable_label() {
        let info =
            parse_prompt_status(b"# branch.oid 0123456789abcdef\n# branch.head (detached)\n");

        assert_eq!(
            info,
            Some(PromptGitInfo {
                branch: "detached@0123456".to_string(),
                dirty: false,
            })
        );
    }

    #[test]
    fn missing_git_disables_prompt_information() {
        let missing_program = temp_path("git", "missing-prompt-executable");

        assert!(prompt_info_with_program(Path::new("."), missing_program).is_none());
    }

    #[test]
    fn missing_git_is_treated_as_outside_repository() {
        let missing_program = temp_path("git", "missing-executable");

        assert!(!is_inside_work_tree_with_program(
            Path::new("."),
            &missing_program
        ));
    }

    #[test]
    fn detects_an_initialized_repository_when_git_is_available() {
        let directory = temp_path("git", "repository");
        fs::create_dir(&directory).expect("test repository should be created");

        let git_available = Command::new("git")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());

        if git_available {
            let initialized = Command::new("git")
                .args(["init", "--quiet"])
                .current_dir(&directory)
                .status()
                .expect("git should start");
            assert!(initialized.success());
            assert!(is_inside_work_tree(&directory));
        }

        fs::remove_dir_all(directory).expect("test repository should be removed");
    }

    #[test]
    fn directory_outside_git_is_not_a_work_tree() {
        let directory = temp_path("git", "outside");
        fs::create_dir(&directory).expect("test directory should be created");

        assert!(!is_inside_work_tree(&directory));

        fs::remove_dir(directory).expect("test directory should be removed");
    }

    #[test]
    fn developer_command_reports_a_missing_git_executable() {
        let missing_program = temp_path("git", "missing-command-executable");
        let result = run_native_command_with_program(
            Path::new("."),
            &["status".to_string()],
            &missing_program,
        );

        assert!(matches!(result, Err(GitCommandError::GitUnavailable(_))));
    }

    #[test]
    fn native_git_commands_run_inside_a_repository() {
        let directory = temp_path("git", "native-command-repository");
        fs::create_dir(&directory).expect("test repository should be created");

        let git_available = Command::new("git")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());

        if git_available {
            let initialized = Command::new("git")
                .args(["init", "--quiet"])
                .current_dir(&directory)
                .status()
                .expect("git should start");
            assert!(initialized.success());

            let configured = Command::new("git")
                .args([
                    "-c",
                    "user.name=Terminal Rust",
                    "-c",
                    "user.email=test@example.invalid",
                    "commit",
                    "--allow-empty",
                    "--quiet",
                    "-m",
                    "fixture",
                ])
                .current_dir(&directory)
                .status()
                .expect("fixture commit should start");
            assert!(configured.success());

            let created = run_native_command(
                &directory,
                &["branch".to_string(), "native-command-test".to_string()],
            )
            .expect("native branch creation should run");
            assert!(created.success());

            let deleted = run_native_command(
                &directory,
                &[
                    "branch".to_string(),
                    "--delete".to_string(),
                    "native-command-test".to_string(),
                ],
            )
            .expect("native branch deletion should run");
            assert!(deleted.success());
        }

        fs::remove_dir_all(directory).expect("test repository should be removed");
    }
}
