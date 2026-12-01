use std::path::Path;
use std::time::Duration;

use super::test_repository::Sandbox;
use super::*;
use crate::app::completion::{line, listing};

/// A runner that reads no configuration but the one of the sandbox.
fn isolated(sandbox: &Sandbox) -> changes::Runner {
    let mut environment: Vec<_> = std::env::vars_os()
        .filter(|(name, _)| name.to_string_lossy().starts_with("GIT_"))
        .map(|(name, _)| (name, None))
        .collect();
    let home = sandbox.path().join("home");
    for (name, value) in [
        ("HOME", home.clone()),
        ("USERPROFILE", home.clone()),
        ("XDG_CONFIG_HOME", home),
        ("GIT_CONFIG_GLOBAL", sandbox.path().join("gitconfig")),
        ("GIT_CONFIG_NOSYSTEM", "1".into()),
    ] {
        environment.push((name.into(), Some(value.into_os_string())));
    }
    changes::Runner {
        program: None,
        environment,
        // The tests run side by side: the deadline of `Tab` is not what they check.
        timeout: Duration::from_secs(30),
    }
}

/// Where in `line`, typed in `directory`, the candidates go, and what they put
/// there. `None` when the completion is left to the file names.
fn answer(runner: changes::Runner, directory: &Path, line: &str) -> Option<(usize, Vec<String>)> {
    let at = line::analyze(line);
    let folders = Folders {
        current: directory,
        home: None,
    };
    let mut invocation = Invocation::read(&at.command, &folders);
    invocation.runner = runner;
    let (start, pairs) = invocation.changed_files(at.word)?;
    let replacements = pairs.into_iter().map(|pair| pair.replacement).collect();
    Some((at.start + start, replacements))
}

/// What replaces the word at the end of `line`.
fn offered_by(runner: changes::Runner, directory: &Path, line: &str) -> Option<Vec<String>> {
    answer(runner, directory, line).map(|(_, replacements)| replacements)
}

/// `line` as the editor leaves it with each candidate. An opening quote can stay
/// in front of what is replaced, and is part of the line the shell reads.
fn completed(runner: changes::Runner, directory: &Path, line: &str) -> Vec<String> {
    let (start, replacements) = answer(runner, directory, line).expect("answer");
    replacements
        .iter()
        .map(|replacement| {
            let inserted = listing::without_dangling_escape(replacement);
            format!("{}{inserted}", &line[..start])
        })
        .collect()
}

fn write(directory: &Path, name: &str, text: &str) {
    std::fs::write(directory.join(name), text).expect("file");
}

/// A repository where each state of a file has one, and `clean.txt` has none.
fn changed_repository(sandbox: &Sandbox) -> PathBuf {
    let root = sandbox.repository("repo", &[]);
    sandbox.directory("repo/sub/deep");
    for name in [
        "clean.txt",
        "edited.txt",
        "gone.txt",
        "staged.txt",
        "sub/deep/inner.txt",
        "sub/kept.txt",
    ] {
        write(&root, name, "one\n");
    }
    write(&root, ".gitignore", "ignored.txt\n");
    sandbox.git(&root, &["add", "."]);
    sandbox.git(&root, &["commit", "-q", "-m", "files"]);
    for name in ["edited.txt", "staged.txt", "sub/deep/inner.txt"] {
        write(&root, name, "two, longer\n");
    }
    sandbox.git(&root, &["add", "staged.txt"]);
    std::fs::remove_file(root.join("gone.txt")).expect("delete");
    write(&root, "new file.txt", "new\n");
    write(&root, "ignored.txt", "ignored\n");
    root
}

fn names(names: &[&str]) -> Option<Vec<String>> {
    Some(names.iter().map(|name| (*name).to_string()).collect())
}

/// `name` followed by the separator of the system, as a directory is completed.
fn folder(name: &str) -> String {
    format!("{name}{}", std::path::MAIN_SEPARATOR)
}

#[test]
fn add_and_restore_get_the_files_their_command_can_act_on() {
    let sandbox = Sandbox::new("changes");
    let root = changed_repository(&sandbox);
    let tab = |line: &str| offered_by(isolated(&sandbox), &root, line);
    let spaced = if cfg!(windows) {
        "'new file.txt'"
    } else {
        "new\\ file.txt"
    };
    let sub = folder("sub");

    assert_eq!(
        tab("git add "),
        names(&["edited.txt", "gone.txt", spaced, &sub])
    );
    for line in ["git add -u ", "git add --patch ", "git restore "] {
        assert_eq!(
            tab(line),
            names(&["edited.txt", "gone.txt", &sub]),
            "{line}"
        );
    }
    for line in ["git restore --staged ", "git restore -S "] {
        assert_eq!(tab(line), names(&["staged.txt"]), "{line}");
    }
    assert_eq!(
        tab("git restore -SW "),
        names(&["edited.txt", "gone.txt", "staged.txt", &sub])
    );
    // A file already typed changes nothing, and a quote stays open until the end.
    assert_eq!(tab("git add edited.txt 'new"), names(&["new file.txt'"]));
    assert_eq!(tab("git add -- ED"), names(&["edited.txt"]));
    // No change matches: the other files are not offered in their place.
    assert_eq!(tab("git add clean"), names(&[]));
}

#[test]
fn directories_are_completed_one_level_at_a_time() {
    let sandbox = Sandbox::new("changelevels");
    let root = changed_repository(&sandbox);
    let tab = |directory: &Path, line: &str| offered_by(isolated(&sandbox), directory, line);
    let deep = format!("sub/{}", "deep/");

    assert_eq!(tab(&root, "git add sub/"), names(&[&deep]));
    assert_eq!(
        tab(&root, "git add sub/deep/"),
        names(&["sub/deep/inner.txt"])
    );
    let inside = root.join("sub");
    assert_eq!(tab(&inside, "git add d"), names(&[&folder("deep")]));
    assert_eq!(tab(&inside, "git add ../ed"), names(&["../edited.txt"]));
    assert_eq!(tab(sandbox.path(), "git -C repo/sub add ../st"), names(&[]));
    assert_eq!(
        tab(sandbox.path(), "git -C repo restore --staged "),
        names(&["staged.txt"])
    );
}

#[test]
fn the_file_names_are_left_when_git_cannot_tell() {
    let sandbox = Sandbox::new("changefallback");
    let root = changed_repository(&sandbox);
    let tab = |line: &str| offered_by(isolated(&sandbox), &root, line);

    for line in [
        "git add -f ",
        "git add --force ",
        "git add --renormalize ",
        "git restore --source HEAD~1 ",
        "git restore -s HEAD ",
        "git restore --ours ",
        "git add ../",
        "git add /",
        "git add ~/",
        "git add -",
        "git -C $dir add ",
        "git -C ",
        "git rm ",
        "echo add ",
    ] {
        assert_eq!(tab(line), None, "{line}");
    }
    // Not a repository.
    let outside = sandbox.directory("outside");
    assert_eq!(offered_by(isolated(&sandbox), &outside, "git add "), None);
    let mut absent = isolated(&sandbox);
    absent.program = Some("terminal-rust-no-such-git".into());
    assert_eq!(offered_by(absent, &root, "git add "), None);
}

#[cfg(unix)]
fn script(sandbox: &Sandbox, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = sandbox.path().join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("script");
    path
}

#[cfg(unix)]
#[test]
fn a_slow_git_is_given_up_for_the_file_names() {
    let sandbox = Sandbox::new("changeslow");
    let root = changed_repository(&sandbox);
    let mut slow = isolated(&sandbox);
    slow.program = Some(script(&sandbox, "slow-git", "sleep 30").into_os_string());
    slow.timeout = Duration::from_millis(300);
    let started = std::time::Instant::now();

    assert_eq!(offered_by(slow, &root, "git add "), None);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[cfg(unix)]
#[test]
fn the_monitor_of_a_repository_never_runs() {
    let sandbox = Sandbox::new("changemonitor");
    let root = changed_repository(&sandbox);
    let trace = sandbox.path().join("ran");
    let monitor = script(
        &sandbox,
        "monitor",
        &format!("echo ran >> '{}'", trace.display()),
    );
    let monitor = monitor.to_str().expect("utf-8");
    sandbox.git(&root, &["config", "core.fsmonitor", monitor]);
    // Without the setting of the completion, this very repository runs it.
    sandbox.git(&root, &["status"]);
    assert!(trace.exists(), "the monitor of the fixture does not run");
    std::fs::remove_file(&trace).expect("reset");

    assert!(offered_by(isolated(&sandbox), &root, "git add ").is_some());

    assert!(!trace.exists());
}

#[cfg(unix)]
#[test]
fn a_submodule_is_not_looked_into() {
    let sandbox = Sandbox::new("changesubmodule");
    let library = sandbox.repository("library", &[]);
    write(&library, "f.txt", "one\n");
    sandbox.git(&library, &["add", "."]);
    sandbox.git(&library, &["commit", "-q", "-m", "file"]);
    let root = sandbox.repository("repo", &[]);
    let url = library.to_str().expect("utf-8");
    let allow = "protocol.file.allow=always";
    sandbox.git(&root, &["-c", allow, "submodule", "-q", "add", url, "lib"]);
    sandbox.git(&root, &["commit", "-q", "-m", "submodule"]);
    // A filter that only the configuration and attributes of the submodule name.
    let trace = sandbox.path().join("ran");
    let filter = format!("echo ran >> '{}'; cat", trace.display());
    sandbox.git(&root.join("lib"), &["config", "filter.x.clean", &filter]);
    write(
        &root.join(".git/modules/lib/info"),
        "attributes",
        "*.txt filter=x\n",
    );
    write(&root.join("lib"), "f.txt", "two, longer\n");
    write(&root.join("lib"), "f.txt", "one\n");
    // Without the option of the completion, this very repository runs it.
    sandbox.git(&root, &["status"]);
    assert!(trace.exists(), "the filter of the fixture does not run");
    std::fs::remove_file(&trace).expect("reset");
    write(&root.join("lib"), "f.txt", "one\n");

    assert!(offered_by(isolated(&sandbox), &root, "git add ").is_some());

    assert!(!trace.exists());
}

/// The arguments of the line the shell reads, none of them a pattern of its own.
fn words(line: &str) -> Vec<String> {
    let words = crate::app::parser::parse_words(line, &|_| None).expect("words");
    assert!(words.iter().all(|word| word.pattern.is_none()), "{line}");
    words.into_iter().skip(1).map(|word| word.text).collect()
}

#[test]
fn a_name_git_would_read_otherwise_changes_that_file_only() {
    let others = ["ab", "bc", "i.tsx"];
    let mut cases = vec!["-A", "--force", "[id].tsx"];
    if cfg!(unix) {
        cases.extend([":(top)", ":!zz", "*", "a?", "b\\c"]);
    }
    for name in cases {
        for command in ["add", "restore"] {
            let sandbox = Sandbox::new("pathspec");
            let root = sandbox.repository("repo", &[]);
            let all: Vec<&str> = others.into_iter().chain([name]).collect();
            for file in &all {
                write(&root, file, "one\n");
            }
            sandbox.git(&root, &["--literal-pathspecs", "add", "."]);
            sandbox.git(&root, &["commit", "-q", "-m", "files"]);
            for file in &all {
                write(&root, file, "two, longer\n");
            }

            let line = format!("git {command} ");
            let mut offered = offered_by(isolated(&sandbox), &root, &line).expect("answer");
            offered.retain(|word| !others.contains(&word.as_str()));
            assert_eq!(offered.len(), 1, "{name}: {offered:?}");
            let arguments = words(&format!("{line}{}", offered[0]));
            let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
            sandbox.git(&root, &arguments);

            let status = sandbox.git_output(&root, &["status", "--porcelain"]);
            let touched = status
                .lines()
                .filter(|entry| match command {
                    "add" => entry.starts_with("M "),
                    _ => entry.starts_with(" M"),
                })
                .count();
            // `add` stages one file; `restore` leaves all the others changed.
            let wanted = if command == "add" { 1 } else { others.len() };
            assert_eq!(touched, wanted, "{command} {name}: {status}");
        }
    }
}

#[test]
fn a_pattern_directory_stays_exact_and_an_ambiguous_name_is_not_offered() {
    let sandbox = Sandbox::new("pathspec-folder");
    let root = sandbox.repository("repo", &[]);
    sandbox.directory("repo/[id]");
    sandbox.directory("repo/i");
    write(&root, "[id]/-x", "new\n");
    write(&root, "i/-x", "new\n");

    let tab = |line: &str| completed(isolated(&sandbox), &root, line);
    for typed in ["git add [", "git add '["] {
        let folder_line = tab(typed);
        assert_eq!(folder_line.len(), 1, "{folder_line:?}");
        let file_line = tab(&folder_line[0]);
        assert_eq!(file_line.len(), 1, "{file_line:?}");
        let arguments = words(&file_line[0]);
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        sandbox.git(&root, &arguments);
        let staged = sandbox.git_output(&root, &["diff", "--cached", "--name-only"]);
        assert_eq!(staged, "[id]/-x\n", "{typed}");
        sandbox.git(&root, &["reset", "-q"]);
    }

    // Git would take the file named like the pattern too.
    write(&root, "[[]z", "new\n");
    write(&root, "[z", "new\n");
    assert_eq!(tab("git add [z"), Vec::<String>::new());
}

/// The entries of `git status` that are in `before` and no longer in `after`.
fn gone(before: &str, after: &str) -> Vec<String> {
    let after: Vec<&str> = after.split('\0').collect();
    let mut entries: Vec<String> = before
        .split('\0')
        .filter(|entry| !after.contains(entry))
        .map(str::to_string)
        .collect();
    entries.sort();
    entries
}

#[test]
fn a_directory_named_like_a_pattern_is_taken_alone_and_completes_further() {
    // Each with a sibling that Git would take if the name were read as a pattern.
    let mut cases = vec![("[id]", "i")];
    if cfg!(unix) {
        cases.extend([("a*", "ab"), ("a?", "ab"), ("b\\c", "bc")]);
    }
    for (name, sibling) in cases {
        let sandbox = Sandbox::new("literalfolder");
        let root = sandbox.repository("repo", &[]);
        let folders = [name, sibling].map(|folder| [folder.to_string(), format!("sub/{folder}")]);
        let folders = folders.concat();
        let fill = |text: &str| {
            for folder in &folders {
                sandbox.directory(&format!("repo/{folder}"));
                write(&root, &format!("{folder}/old"), text);
            }
        };
        fill("one\n");
        sandbox.git(&root, &["--literal-pathspecs", "add", "."]);
        sandbox.git(&root, &["commit", "-q", "-m", "files"]);
        let status = || sandbox.git_output(&root, &["status", "--porcelain", "-z", "-uall"]);
        let inside = root.join("sub");
        let places = [
            (&root, "", name.to_string()),
            (&inside, "", format!("sub/{name}")),
            (&inside, "../", name.to_string()),
        ];

        for (from, up, target) in places {
            for command in ["add", "restore", "restore --staged"] {
                for alone in [true, false] {
                    sandbox.git(&root, &["reset", "-q"]);
                    fill("two, longer\n");
                    for folder in &folders {
                        write(&root, &format!("{folder}/new"), "new\n");
                    }
                    if command == "restore --staged" {
                        sandbox.git(&root, &["--literal-pathspecs", "add", "."]);
                    }
                    let tab = |line: &str| completed(isolated(&sandbox), from, line);

                    let mut lines = tab(&format!("git {command} {up}"));
                    lines.retain(|line| line.contains(":(literal)"));
                    assert_eq!(lines.len(), 1, "{name} {command}: {lines:?}");
                    let mut line = lines.remove(0);
                    let changed = format!("{target}/old");
                    let added = format!("{target}/new");
                    let mut wanted = match command {
                        "add" => vec![format!(" M {changed}"), format!("?? {added}")],
                        "restore" => vec![format!(" M {changed}")],
                        _ => vec![format!("A  {added}"), format!("M  {changed}")],
                    };
                    if !alone {
                        // The next `Tab` descends into the directory.
                        let files = tab(&line);
                        assert_eq!(files.len(), wanted.len(), "{line}: {files:?}");
                        line = files
                            .into_iter()
                            .find(|file| file.trim_end_matches('\'').ends_with("old"))
                            .expect("the changed file");
                        wanted.retain(|entry| entry.ends_with("/old"));
                    }
                    let before = status();
                    let arguments = words(&line);
                    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
                    sandbox.git(from, &arguments);

                    wanted.sort();
                    assert_eq!(gone(&before, &status()), wanted, "{line}");
                }
            }
        }
    }
}

#[test]
fn the_magic_covers_the_whole_path_and_stays_through_the_next_tabs() {
    let sandbox = Sandbox::new("literalnested");
    let root = sandbox.repository("repo", &[]);
    for folder in ["plain/[id]/[slug]", "[ab]", "[abc]"] {
        sandbox.directory(&format!("repo/{folder}"));
        write(&root, &format!("{folder}/page"), "new\n");
    }
    let tab = |line: &str| completed(isolated(&sandbox), &root, line);

    for typed in ["git add plain/", "git add 'plain/", "git add \"plain/"] {
        let mut line = typed.to_string();
        for _ in 0..3 {
            let mut lines = tab(&line);
            assert_eq!(lines.len(), 1, "{line}: {lines:?}");
            line = lines.remove(0);
        }
        let arguments = words(&line);
        assert_eq!(
            arguments,
            ["add", ":(literal)plain/[id]/[slug]/page"],
            "{line}"
        );
    }

    // What two names share ends inside the magic form, which the next `Tab` reads.
    for typed in ["git add ':(literal)[ab", "git add \":(literal)[ab"] {
        let read: Vec<_> = tab(typed).iter().map(|line| words_of_open(line)).collect();
        assert_eq!(read.len(), 2, "{typed}: {read:?}");
        assert!(
            read.iter().all(|word| word.starts_with(":(literal)[ab")),
            "{read:?}"
        );
    }
}

/// The argument of a line whose last word, a directory, has its quote still open.
fn words_of_open(line: &str) -> String {
    let quote = if line.contains('\'') { '\'' } else { '"' };
    // A Windows `\` would escape the closing quote.
    let open = line.trim_end_matches(['/', '\\']);
    words(&format!("{open}{quote}")).pop().expect("a word")
}
