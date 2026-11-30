//! Finding the repository around a directory and reading its files.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// The most bytes read from a file that holds a single path.
const MAX_POINTER_BYTES: usize = 64 * 1024;

/// The file at `path` when it is a regular one, links followed. Anything else is
/// not even opened: opening a FIFO waits for a writer.
fn open_regular(path: &Path) -> Option<File> {
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    File::open(path).ok()
}

/// The first `limit` bytes of a regular file. When the file is longer, the line
/// that the limit cuts is left out, so that no partial name or value is read.
pub(super) fn read_head(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    // One byte more than the limit tells a longer file from one that just fits.
    open_regular(path)?
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > limit {
        let end = bytes[..limit].iter().rposition(|&byte| byte == b'\n');
        bytes.truncate(end.map_or(0, |at| at + 1));
    }
    Some(bytes)
}

/// The last `limit` bytes of a regular file. When the file is longer, the line
/// that the limit cuts is left out.
pub(super) fn read_tail(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let mut file = open_regular(path)?;
    let length = file.metadata().ok()?.len();
    // One byte before the limit tells a cut line from one that starts right there.
    let window = (limit as u64).saturating_add(1);
    let from = length.saturating_sub(window);
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut bytes = Vec::new();
    file.take(window).read_to_end(&mut bytes).ok()?;
    if length > limit as u64 {
        let cut = bytes.iter().position(|&byte| byte == b'\n');
        bytes.drain(..cut.map_or(bytes.len(), |at| at + 1));
    }
    Some(bytes)
}

/// The lines of `bytes` that are UTF-8. The others are skipped, never altered.
pub(super) fn text_lines(bytes: &[u8]) -> impl Iterator<Item = &str> {
    bytes
        .split_inclusive(|&byte| byte == b'\n')
        .filter_map(|line| std::str::from_utf8(line).ok())
        .flat_map(str::lines)
}

/// The text of a file that holds a single path or ref: `.git`, `commondir`, `HEAD`.
pub(super) fn read_pointer(path: &Path) -> Option<String> {
    String::from_utf8(read_head(path, MAX_POINTER_BYTES)?).ok()
}

/// Add the files under `directory`, named relative to it (`feature/x`), reading
/// at most `limit` of them.
pub(super) fn collect_loose(directory: &Path, names: &mut BTreeSet<String>, limit: usize) {
    fn walk(root: &Path, current: &Path, names: &mut BTreeSet<String>, budget: &mut usize) {
        let Ok(entries) = fs::read_dir(current) else {
            return;
        };
        for entry in entries.flatten() {
            if *budget == 0 {
                return;
            }
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                walk(root, &path, names, budget);
            } else if file_type.is_file()
                && let Ok(relative) = path.strip_prefix(root)
            {
                *budget -= 1;
                names.insert(
                    relative
                        .components()
                        .map(|part| part.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/"),
                );
            }
        }
    }
    let mut budget = limit;
    walk(directory, directory, names, &mut budget);
}

/// The directory `git -C <value>` moves to when run in `from`. `None` when Git
/// could not move there.
pub(super) fn enter(from: &Path, value: &str) -> Option<PathBuf> {
    if value.is_empty() {
        return Some(from.to_path_buf());
    }
    let target = from.join(value);
    // Git changes directory, so `..` after a link leaves the target of the link, and
    // the walk up to the repository must start there too. Windows instead removes
    // `..` from the text of a path.
    let target = if cfg!(windows) {
        std::path::absolute(target)
    } else {
        fs::canonicalize(target)
    };
    target.ok().filter(|target| target.is_dir())
}

/// Whether `directory` is itself a Git directory, as in a bare repository.
fn is_git_directory(directory: &Path) -> bool {
    // `HEAD` may be a symbolic link to a ref that has no file.
    fs::symlink_metadata(directory.join("HEAD")).is_ok_and(|head| !head.is_dir())
        && directory.join("objects").is_dir()
        && directory.join("refs").is_dir()
}

/// The Git directory of the repository around `directory`, the one that holds its
/// `HEAD`: its `.git`, for a linked worktree and a submodule the one it names, or a
/// directory that is one itself.
pub(super) fn locate_worktree(directory: &Path) -> Option<PathBuf> {
    let mut current = Some(directory);
    while let Some(candidate) = current {
        let dot_git = candidate.join(".git");
        if dot_git.is_dir() {
            return Some(dot_git);
        }
        if dot_git.is_file() {
            // `gitdir: <path>`.
            let text = read_pointer(&dot_git)?;
            let target = text.trim().strip_prefix("gitdir:")?.trim();
            return Some(candidate.join(target));
        }
        if is_git_directory(candidate) {
            return Some(candidate.to_path_buf());
        }
        current = candidate.parent();
    }
    None
}

/// The directory that holds the `refs` of the repository around `directory`: its
/// Git directory, or for a linked worktree the shared directory named by `commondir`.
pub(super) fn locate(directory: &Path) -> Option<PathBuf> {
    let git_dir = locate_worktree(directory)?;
    Some(
        read_pointer(&git_dir.join("commondir"))
            .map_or_else(|| git_dir.clone(), |relative| git_dir.join(relative.trim())),
    )
}
