//! The files Git reports as changed, for `git add` and `git restore` (ADR-0037).
//!
//! Unlike the rest of this completion, Git is run, with a short deadline. Without
//! an answer the file names are completed as for any other command.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{MAIN_SEPARATOR, Path};
use std::time::{Duration, Instant};

use rustyline::completion::Pair;

use crate::app::completion::files;
use crate::app::completion::matching::{CASES, Case};
use crate::app::completion::quoting::{PathWord, split_whole_path};
use crate::git::query;

/// How long `Tab` waits for Git, all queries included.
const TIMEOUT: Duration = Duration::from_millis(500);
/// A longer answer is not used: a part of the changes would pass for all of them.
const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
const MAX_ENTRIES: usize = 20_000;

/// Which changes the command being typed can act on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Selection {
    /// What `git add` takes: changes of the working tree and new files.
    Addable,
    /// The same without the new files, for `-u` and `-p`.
    Tracked,
    /// What `git restore` takes back from the index.
    WorkTree,
    /// What `git restore --staged` takes back from `HEAD`.
    Staged,
    /// What `git restore --staged --worktree` takes back.
    StagedOrWorkTree,
}

impl Selection {
    /// Whether the two status letters of `git status` make a file relevant.
    fn includes(self, index: u8, tree: u8) -> bool {
        let tracked = index != b'?';
        match self {
            Self::Addable => tree != b' ',
            Self::Tracked | Self::WorkTree => tracked && tree != b' ',
            Self::Staged => tracked && index != b' ',
            Self::StagedOrWorkTree => tracked,
        }
    }
}

/// The selection `command` asks for. `None` when it is not `git add` or `git
/// restore`, or has an option that makes other files relevant, such as `--force`
/// or `--source`. Options not listed here, abbreviations included, count as such.
pub(super) fn selection(command: &[&str]) -> Option<Selection> {
    let ["git", subcommand @ ("add" | "restore"), rest @ ..] = command else {
        return None;
    };
    let restore = *subcommand == "restore";
    let (mut tracked_only, mut staged, mut work_tree) = (false, false, false);
    for &word in rest.iter().take_while(|&&word| word != "--") {
        let Some(option) = word.strip_prefix('-') else {
            continue;
        };
        if restore {
            match option {
                "-staged" => staged = true,
                "-worktree" => work_tree = true,
                "-patch" | "-quiet" | "-progress" | "-no-progress" => {}
                _ if option.starts_with('-') => return None,
                _ => {
                    for letter in option.chars() {
                        match letter {
                            'S' => staged = true,
                            'W' => work_tree = true,
                            'p' | 'q' => {}
                            _ => return None,
                        }
                    }
                }
            }
        } else {
            match option {
                "-update" | "-patch" => tracked_only = true,
                "-all" | "-dry-run" | "-verbose" | "-interactive" | "-edit" | "-intent-to-add"
                | "-ignore-errors" | "-sparse" | "-no-ignore-removal" => {}
                _ if option.starts_with('-') => return None,
                _ => {
                    for letter in option.chars() {
                        match letter {
                            'u' | 'p' => tracked_only = true,
                            'A' | 'n' | 'v' | 'i' | 'e' | 'N' => {}
                            _ => return None,
                        }
                    }
                }
            }
        }
    }
    Some(match (restore, staged, work_tree) {
        (false, ..) if tracked_only => Selection::Tracked,
        (false, ..) => Selection::Addable,
        (true, false, _) => Selection::WorkTree,
        (true, true, false) => Selection::Staged,
        (true, true, true) => Selection::StagedOrWorkTree,
    })
}

/// How Git is run. Only the tests change it.
pub(super) struct Runner {
    pub(super) program: Option<OsString>,
    /// Variables set (or unset) on top of those of the shell.
    pub(super) environment: Vec<(OsString, Option<OsString>)>,
    pub(super) timeout: Duration,
}

impl Default for Runner {
    fn default() -> Self {
        Self {
            program: None,
            environment: Vec::new(),
            timeout: TIMEOUT,
        }
    }
}

impl Runner {
    fn output(&self, directory: &Path, arguments: &[&str], deadline: Instant) -> Option<Vec<u8>> {
        let mut command = query::command(self.program.as_deref(), directory);
        command.args(arguments);
        for (name, value) in &self.environment {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        query::output_within(command, deadline, MAX_OUTPUT_BYTES)
    }

    /// The candidates for `word`, a path typed in `directory`, and where in it
    /// they go. They may be none. `None` when Git cannot tell: it is absent,
    /// slow or fails, or the path leaves the repository or is not relative.
    pub(super) fn complete(
        &self,
        directory: &Path,
        selection: Selection,
        word: &str,
    ) -> Option<(usize, Vec<Pair>)> {
        let path = split_whole_path(word, cfg!(windows));
        let typed = Path::new(&path.directory);
        if path.home || typed.has_root() || typed.is_absolute() {
            return None;
        }
        let deadline = Instant::now() + self.timeout;
        // `git status` names the files from the top of the working tree.
        let prefix = self.output(directory, &["rev-parse", "--show-prefix"], deadline)?;
        let prefix = std::str::from_utf8(&prefix).ok()?.trim_end_matches('\n');
        let windows = cfg!(windows);
        let written = from_top(prefix, &path.directory, windows)?;
        let base = from_top(prefix, &unescape(&path.directory, windows), windows)?;
        // A directory typed so that Git reads something else is not completed.
        let separator = |character| character == '/' || (windows && character == '\\');
        if path.directory.starts_with(['-', ':'])
            || (path.directory.split(separator))
                .any(|part| escape(&unescape(part, windows), windows) != part)
        {
            return Some((path.start, Vec::new()));
        }
        let status = self.output(
            directory,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--no-renames",
                "--untracked-files=all",
                // Looking inside a submodule runs Git with its configuration.
                "--ignore-submodules=dirty",
            ],
            deadline,
        )?;
        let names = names_under(&status, &base, selection)?;
        let found = CASES
            .into_iter()
            .map(|case| {
                candidates(&names, &path, case, |name| {
                    pathspec(&status, &base, &written, name, windows)
                })
            })
            .find(|found| !found.is_empty())
            .unwrap_or_default();
        Some((path.start, found))
    }
}

/// The components, from the top of the working tree, of the directory `typed`
/// in the directory `prefix`. `None` when it is above the top.
fn from_top(prefix: &str, typed: &str, windows: bool) -> Option<Vec<String>> {
    let mut components: Vec<String> = Vec::new();
    let separator = |character| character == '/' || (windows && character == '\\');
    for part in prefix.split('/').chain(typed.split(separator)) {
        match part {
            "" | "." => {}
            ".." => {
                components.pop()?;
            }
            _ => components.push(part.to_string()),
        }
    }
    Some(components)
}

/// The names directly in `base` that are, or hold, a relevant file, each with
/// whether it is a directory. `None` when there are too many entries.
fn names_under(
    status: &[u8],
    base: &[String],
    selection: Selection,
) -> Option<BTreeSet<(String, bool)>> {
    let mut names = BTreeSet::new();
    let entries = status.split(|&byte| byte == 0).filter(|it| !it.is_empty());
    for (number, entry) in entries.enumerate() {
        if number == MAX_ENTRIES {
            return None;
        }
        let [index, tree, b' ', path @ ..] = entry else {
            continue;
        };
        let Ok(path) = std::str::from_utf8(path) else {
            continue;
        };
        if !selection.includes(*index, *tree) {
            continue;
        }
        // A repository inside this one is reported as `name/`.
        let mut parts = path.split('/');
        if base.iter().all(|wanted| parts.next() == Some(wanted))
            && let Some(name) = parts.next().filter(|name| !name.is_empty())
        {
            names.insert((name.to_string(), parts.next().is_some()));
        }
    }
    Some(names)
}

/// `name` as a pattern that Git matches with this name only.
fn escape(name: &str, windows: bool) -> String {
    let mut escaped = String::new();
    for character in name.chars() {
        match character {
            '*' | '?' | '[' => escaped.extend(['[', character, ']']),
            '\\' if !windows => escaped.push_str(r"[\\]"),
            _ => escaped.push(character),
        }
    }
    escaped
}

fn unescape(path: &str, windows: bool) -> String {
    let path = path.replace("[*]", "*").replace("[?]", "?");
    let path = if windows {
        path
    } else {
        path.replace(r"[\\]", r"\")
    };
    path.replace("[[]", "[")
}

/// What to write after the typed directory so that Git acts on `name` only
/// (ADR-0037). `None` when Git would also take another file for it.
fn pathspec(
    status: &[u8],
    base: &[String],
    written: &[String],
    name: &str,
    windows: bool,
) -> Option<String> {
    let escaped = escape(name, windows);
    // Git also compares a pattern as it is written.
    let literal: Vec<&str> = written
        .iter()
        .map(String::as_str)
        .chain([escaped.as_str()])
        .collect();
    let real = base.iter().map(String::as_str).chain([name]);
    let taken = || {
        status.split(|&byte| byte == 0).any(|entry| {
            let Some(path) = entry.get(3..) else {
                return false;
            };
            let mut parts = path.split(|&byte| byte == b'/');
            literal
                .iter()
                .all(|wanted| parts.next() == Some(wanted.as_bytes()))
        })
    };
    (literal.iter().copied().eq(real) || !taken()).then_some(escaped)
}

fn candidates(
    names: &BTreeSet<(String, bool)>,
    path: &PathWord<'_>,
    case: Case,
    pathspec: impl Fn(&str) -> Option<String>,
) -> Vec<Pair> {
    let separator = path.separator.unwrap_or(MAIN_SEPARATOR);
    names
        .iter()
        .filter(|(name, _)| {
            let hidden = name.starts_with('.') && !path.name.starts_with('.');
            // What `Tab` already wrote of a pattern still names its file.
            let typed = case.starts_with(name, &path.name)
                || case.starts_with(&escape(name, cfg!(windows)), &path.name);
            !hidden && typed
        })
        .filter_map(|(name, is_directory)| {
            let mut written = pathspec(name)?;
            // A first `-` makes an option, a first `:` pathspec magic.
            if path.directory.is_empty() && written.starts_with(['-', ':']) {
                written.insert_str(0, "./");
            }
            let mut pair =
                files::candidate(path, written, *is_directory, separator, cfg!(windows))?;
            pair.display = name.clone();
            if *is_directory {
                pair.display.push(MAIN_SEPARATOR);
            }
            Some(pair)
        })
        .collect()
}
