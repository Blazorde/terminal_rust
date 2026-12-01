# ADR-0037: Git completion of remotes, stash entries, changed files and `git -C`

- Status: Accepted
- Date: 2026-11-26
- Decision makers: Terminal Rust team

Completes [ADR-0019](0019-git-completion.md) and
[ADR-0036](0036-smarter-completion.md). It replaces these parts:

- remote names, stash entries and `git -C dir`, left out by point 6 of ADR-0019,
  and remotes and stash entries, left out by point 8 of ADR-0036;
- point 2 of ADR-0019 for the first argument of `fetch`, `pull` and `push`, and
  for `git branch` when it deletes;
- point 4 of ADR-0019 for the `git remote` and `git stash` actions listed below,
  and for `git add` and `git restore`;
- for `git add` and `git restore` only, the rules that no process is started
  (point 7 of ADR-0036) and that Git is never started (point 3 of ADR-0019), and
  modified files, left out by point 8 of ADR-0036.

The rest still applies: every other completion starts no process. With `git -C`,
the search for the repository starts from the directory of `-C`, not from the
current one.

## Context

`git push <Tab>` offered branches and tags where Git expects a remote, and
`git branch -d <Tab>` offered tags and the current branch. Stash entries had to be
typed by hand. After `git -C dir`, only file names of the current directory were
offered. The repository files were also read whole and whatever their type, so a
FIFO or a link to a device in their place could block `Tab` or fill the memory.

`git add <Tab>` and `git restore <Tab>` offered every file. Which ones changed
depends on the index, the ignore rules and the contents of the files, which only
Git reads reliably.

## Decision

1. The `-C <dir>` pairs before the subcommand add up as for Git: a relative value
   starts from the previous one, an absolute value replaces it and an empty one
   changes nothing. References, remotes, stash entries, branches and file names
   are then those of that directory. Subcommands and options come from fixed
   lists, whatever the directory, and are still completed after `-C`. The value of
   `-C` completes to directories only. Redirections stay relative to the current
   directory.
2. Nothing is evaluated. This applies to the values of `-C` already typed and to
   the directory part of the one being typed. When one of them holds `$`, a
   backquote, `{`, a history reference or an unquoted pattern, or names no
   existing directory, nothing is read from any directory: neither names from a
   repository nor file or directory names. Subcommands and options are still
   completed. The name after that directory part is compared as written: with
   `git -C sub/a{<Tab>`, `sub/` is read, `a{` is matched literally and a match is
   written in quotes.
3. The first argument of `fetch`, `pull` and `push`, after the options and their
   values, and of `git remote remove`, `rename`, `show`, `prune`, `set-url` and
   `get-url`, completes to the remotes instead of the references. Without a match
   the file names are completed. Later arguments of `fetch`, `pull` and `push`
   keep the references. Remotes are read from the `config` file of the repository,
   the shared one for a linked worktree, and not from `refs/remotes`.
4. After `git stash pop`, `apply`, `drop` or `show`, the entries are `stash@{n}`,
   counted from the end of `logs/refs/stash` in the shared Git directory: the last
   line is `stash@{0}`. They are inserted quoted (`'stash@{0}'`), and a word that
   starts with a quote still completes. Messages are not shown. At most 100
   entries are offered, sorted as text.
5. Once `git branch` has `-d`, `-D` or `--delete`, alone or grouped as in `-dr`,
   the following arguments complete to local branches without the one checked out
   in the working tree (compared without case on macOS and Windows). With `-r` or
   `--remotes` they complete to remote branches. Tags are never offered.
6. Only regular files are opened, links followed, and each read is bounded: 64 KiB
   for `.git`, `commondir` and `HEAD`, 8 MiB for `packed-refs`, 1 MiB and 1,000
   remotes for `config`, the last 256 KiB of the stash log, and 5,000 references.
7. After `git add` and `git restore`, Git is asked which files changed, and only
   those are offered, one directory level at a time, even when none matches:
   - `add`: changes of the working tree and untracked files, without the
     untracked ones after `-u` or `-p`;
   - `restore`: changes of the working tree; with `--staged`, staged changes;
     with `--staged --worktree`, both.

   An option keeps all file names unless it is known not to make other files
   relevant: `--force`, `--renormalize`, `--source`, `--ours` and abbreviated
   options are among those that keep them. `-C <dir>` and point 2 apply.
8. The queries are `git rev-parse --show-prefix` then `git status
   --porcelain=v1 -z --no-renames --untracked-files=all
   --ignore-submodules=dirty`, with `--no-optional-locks`, `-c
   core.fsmonitor=false`, `GIT_NO_LAZY_FETCH=1`, `GIT_TERMINAL_PROMPT=0`, and
   standard input and error closed. Together they have 500 ms, each answer at
   most 1 MiB, and at most 20,000 entries are read. On Unix, Git runs in its own
   process group, which is killed with it. When Git is absent, slow, too verbose
   or fails, or the path typed is absolute, starts with `~` or leaves the
   repository, all file names are completed as before.
9. **Not included**: configuration keys, Git aliases, other global options of
   Git (`--no-pager`, `-c`), the `-C` of `env` and the `-D` of `sudo`, `git remote
   rm`, `set-head`, `set-branches` and `update`, and `git stash branch`.

For `git add` and `git restore`, the line written must make Git act on the file
chosen and on no other. A name that starts with `-` or `:` gets `./` in front.
`*`, `?` and `[`, and `\` outside Windows, are written `[*]`, `[?]`, `[[]` and
`[\\]`. A name is not offered when `git status` reports another file that the
written form also names as it is, and nothing is offered after a typed directory
that Git would read as an option or a pattern. Ordinary file completion does not
do this.

A directory cannot be named that way: Git does not apply a pattern that names a
directory to the files in it, and refuses `git add '[[]id]/'`. A directory whose
name holds one of those characters, and what is completed inside it, is written
`:(literal)` followed by the typed path and the real names, quoted, as in
`':(literal)[id]'/`. On Windows the `\` of the typed directory become `/` when
`:(literal)` is first put in front. A quoted word that starts with `:(literal)` is
completed with real names only. Without a quote the word is cut at `(`, and
`:(literal)` is not recognised.

## Options considered

- Ask Git (`git remote`, `git stash list`, `git branch`): follows the included and
  global configurations, the other worktrees and every reference format, but
  starts a process on `Tab`.
- Take the remotes from `refs/remotes`: it holds tracking branches, so a remote
  that was never fetched would be missing.
- Compare the index with the files without Git: no process, but it would copy
  the index formats, the ignore rules and the conversions of Git.
- Offer all files after the changed ones, or when none matches: the changes would
  be lost among them.
- Write `:(literal)` for every name that needs it, files included: one form, but
  the whole typed path would be rewritten where a pattern in its last name is
  enough.
- Fall back to the current directory when the value of `-C` is unknown: it would
  offer the names of another repository.

## Consequences

### Positive

- The names offered match what the command expects at that place.
- A special file in place of a repository file no longer blocks `Tab` or fills the
  memory.
- `git add` and `git restore` no longer offer files they have nothing to do with.

### What a repository can still run on `Tab`

`git status` reads the contents of a file whose date or size changed, through the
`clean` or `process` filter that the attributes give it. A filter named by the
local, global or system configuration therefore runs on `Tab`, as it does for
`git status`. The prompt of this shell runs `git status` too, without the
settings of point 8 ([ADR-0002](0002-non-blocking-git-detection.md)). Both kinds
of filter in a local configuration ran in a check with Git 2.56.1, and no option
of `git status` that turns every filter off was found. In the same checks, the `post-index-change` and `pre-commit`
hooks did not run, nor did a filter configured only in a submodule, which does run
without `--ignore-submodules=dirty`. A copy of an untrusted repository, its
`.git` included, should be treated as able to run programs.

### Negative

- Remotes declared in files named by `include.path` or `includeIf`, in the global
  or system configuration, in `config.worktree` or in the old `remotes` and
  `branches` directories of the Git directory are not offered.
- A branch checked out in another worktree, or being rebased or bisected, is still
  offered for deletion.
- The options that take a value are listed by hand. For remotes, such an option
  written in a group or abbreviated is not recognised. For `git branch`,
  abbreviated long options are not recognised.
- When several references, remotes or branches that must be quoted or escaped
  share a start, the first `Tab` writes that start and the next one no longer
  recognises it. Only stash entries handle this.
- Only the completion of changed files reads `:(literal)`. When Git is not asked
  or gives no answer, for instance after `git add -f`, nothing is completed after
  it. With `GIT_LITERAL_PATHSPECS` set, Git takes it for part of the name and
  refuses the line.
- With the reftable backend there are no references, branches or stash entries.
  Remotes stay in `config` and should still be completed; this is deduced from the
  code and not tested.
- A file replaced between the check of its type and its opening is not covered.
- `Tab` can wait a little over half a second after `git add` and `git restore`, and
  a repository that always takes longer never gets the shorter list.
- Changes inside a submodule are not offered, only a new commit of it.
- The path typed is compared with the names of Git as text: through a link to a
  directory, or in another case, nothing matches.
- Hidden files still need a leading dot. A file that has an unresolved conflict is
  offered to `git restore`, which refuses it without `--ours`, `--theirs` or
  `--merge`.
- A process that Git starts and that leaves its process group, or on Windows any
  process it starts, can outlive the deadline.
- An old Git, from before `core.fsmonitor` accepted a boolean, would take `false`
  for the path of a hook, and one that does not know `GIT_NO_LAZY_FETCH` would
  ignore it. Neither case was tested, nor was a partial clone.

## Validation

- Tests on real repositories made by `git init` with an isolated configuration.
  They run `git add`, `restore` and `restore --staged` on directories named like
  patterns, alone and for a file inside, from the top and from a subdirectory.
- The lines written for Windows are read back by the parser in a test that runs
  on every system. That Git for Windows takes their `\` for a separator is read
  from its source and not tested alone.
- An integration test runs, with the shell binary, the lines that `Tab` writes for
  stash entries.
- Mutations of the main rules make tests fail, among them removing the file
  system monitor setting, the submodule option and the kill of the process group.
- Tests cover a Git that is too slow, absent or outside a repository, and a
  repository whose monitor would run.
- `Tab` after `git add` and `git restore` was tried with the shell in a
  pseudo-terminal.
- Validation was done on Linux. Nothing was tried by hand on Windows or macOS.
