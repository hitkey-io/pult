---
title: Documentation mode
kind: explanation
summary: How Pult makes sessions document every code change in a repository, or record why a change needs no documentation.
covers:
  - src/docmode.rs
  - src/docs_standard.rs
  - src/workspace/docs_card.rs
  - assets/docs-standard.md
---

# Documentation mode

This page explains what happens when you turn on documentation mode for a git repository: how Pult tells sessions
about the standard, how it notices undocumented changes, and when it holds a session's answer back until the
documentation follows the code.

## How it works

### The standard

The rules a repository follows are in [`assets/docs-standard.md`](../../assets/docs-standard.md), built into Pult.
A repository under the mode has `docs/.docs.toml`:

```toml
standard = 1
ignore = ["target/**", "node_modules/**", "vendor/**", "**/*.lock", "**/tests/**", ".github/**"]
```

A changed file needs documentation when it is not under `docs/`, not `README.md`, `CHANGELOG.md` or a `LICENSE` file,
not inside `.pult/` or `.claude/`, and not matched by `ignore`. Such a file is documented when every page whose
`covers` matches it changed as well. A file that no page covers is undocumented too. In patterns, `**` stands for any
number of folders, `*` for anything within a name, `?` for one character, and a pattern ending in `/` for everything
under that folder.

Pult also checks the form of `README.md` and of the pages under `docs/`: front matter with `title`, `kind` and
`summary`, a `kind` that matches the folder, `title` as the only level-one heading, relative links that lead to an
existing file, `covers` patterns that match a file, a `README.md` of at most 100 lines with a link to `docs/README.md`.

Pult rewrites `docs/README.md` from the pages' front matter, grouped by kind, while its first line is Pult's marker
comment. An index without the marker was written by a person and is left alone.

### Turning it on

The mode belongs to a repository, not to a project or a session. You turn it on from the **Documentation** card in the
side panel, or with `pult docs on <repository> [--commits]` (see [Command line](../reference/command-line.md)). Pult then:

1. writes `docs/.docs.toml` and `docs/README.md` if they are missing;
2. records the current state of the working copy as the documented state, so existing code needs no pages;
3. puts its pre-commit hook in place if you asked for it;
4. adds the repository to its list, `docs-repos.json` in Pult's data folder.

A repository is known by its `origin` without user name and password, or by its first commit when it has no `origin`.
So it is the same entry wherever its working copy lies on each computer. Each computer's own changes of the list travel
as `shared/docs-<computer>.json`, and the later change of an entry wins (see [Sync](sync.md)).

A working copy is checked only when its repository is on and `docs/.docs.toml` is in it. On a computer whose copy has
not been pulled yet, the card says "waiting for git pull" and nothing is checked.

### Hooks in every session

Every session Pult starts gets hooks in its `--settings` value, which run `pult docs hook`. They do nothing while no
repository is on. The events:

| Event | What Pult does |
|-------|----------------|
| `SessionStart` | tells the session which repositories in its folder are under the mode, the standard's text, how to record a reason, and earlier debt |
| `UserPromptSubmit` | starts a turn in those working copies and reminds the session of debt |
| `PreToolUse` (Edit, Write, MultiEdit, NotebookEdit, Bash) | a working copy touched for the first time joins the turn before the tool runs |
| `PostToolUse` (Edit, Write, MultiEdit, NotebookEdit) | records the edited file as the turn's own; the first edit in a repository the session was not told about brings the standard |
| `Stop` | checks the turn's own files and holds the answer back if they are undocumented |
| `SessionEnd` | records what a cut-off turn left undocumented as debt |

A session is checked in every repository under the mode it changes, inside or outside its project folder. If a
repository's own Claude Code settings set `disableAllHooks`, Pult sets it back to `false` for its sessions, which
switches all hooks on again, not only the documentation check.

### The base and the debt

For each working copy Pult keeps a base: the last state known to be documented, kept as a commit under
`refs/pult/docs/…` in that repository. What is undocumented is the difference between the base and the working state.

At the end of a turn, Pult works out the turn's own files: those its tools wrote, and, when no other turn runs in the
same working copy, everything that changed since the turn started. Files a `git checkout`, `pull` or `rebase` inside
the turn brought are not the turn's. If any of the turn's own files is undocumented or has a fault of form, `Stop`
answers `block` with the list of files and the pages to update. The session goes on working. After three blocks in a
row Pult lets the answer go, and what is still undocumented stays as debt.

The base then moves forward over everything that is documented. Undocumented files and the pages they wait for stay at
their old state.

Changes made between turns, by hand or by `git pull`, are taken into the base without questions. When you continue a
session on another computer, the base and the debt travel with its code (see [Sync](sync.md)).

### Recording a reason

When a change needs no documentation, the session records why. It calls the `docs_skip` tool of Pult's MCP server, or
runs `pult docs skip --reason "…" <files>`. Pult refuses a reason shorter than 20 characters or with fewer than four words, or one like
"not needed" or "small change", and it refuses files that are not among the changed files. A reason covers the files
in the state they had when it was given; a later change needs a new one. Reasons are kept per repository, the last
200, and the card shows them under **Skipped: N**. The `docs_status` tool and `pult docs status` list what is
undocumented now.

### The pre-commit check

**Check before a commit too** puts a `pre-commit` hook into `.git/hooks` of the working copy on this computer. It runs
`pult docs check --staged`, which compares the staged files with `HEAD` and stops the commit when code is undocumented.
`git commit --no-verify` skips it. Without Pult on the computer, or when the check cannot run, the commit goes through.
A repository that has its own `pre-commit`, or sets `core.hooksPath`, is not changed; the window offers the line to add
by hand. Whether the check is on is a choice of each computer.

### The Documentation card

The side panel shows a **Documentation** card for the open session. It lists the working copy of the session's folder
and the repositories the session edited, read from its transcript, most edited first. **Add repository…** adds any
other git folder. Repositories without the mode fold into **Without the mode: N**, each with **Turn on…**.

A repository under the mode shows one of these states: all documented, undocumented: N, form errors, writing, checked
after the answer, waiting for git pull, or not checked. Up to three files are listed; a file changed while another
turn ran in the same copy is marked "not by this session". The buttons:

| Button | What it does |
|--------|--------------|
| **Document** | sends the session a request to document what is still undocumented |
| **Create documentation…** | for a repository without pages: keeps a copy of `README.md` in the project's `.pult/backups/`, then asks the session to write `README.md` and the pages |
| **Skipped: N** | shows the reasons given in this repository |
| **…** → **Check before a commit too** | puts the pre-commit hook in or takes it out on this computer |
| **…** → **Turn off documentation mode…** | stops checking in every session on every computer; `docs/` stays |

A request can be sent only while the session runs here, is not paused and is not answering, and while its input line
is empty.

## Why it is this way

- **A repository, not a project.** One repository can be changed from several projects and subprojects, and one
  project can hold several repositories. Tying the mode to the repository checks every session that changes it.
- **A reason instead of forced pages.** Some changes do not change what a reader knows. A recorded reason keeps them
  out of the way and shows them to the owner instead of hiding them.
- **Only the turn's own files.** Holding back an answer for changes made by hand or by another session would block
  work that the session did not do.
- **Three blocks, then debt.** Claude Code gives up on a hook that blocks too often; Pult stops first and keeps the
  rest visible as debt.
- **The settings file arrives through git.** A computer starts checking a repository only when its working copy has
  the standard's settings, so nothing is checked against files that have not arrived yet.

## Limits

- Claude Code started outside Pult is not checked. The pre-commit check is the only thing that sees those changes.
- With several turns running in one working copy, a change made by a shell command has no known author and is not
  held against either turn.
- Pult checks that the covering pages changed and that their form is right, not that the text is true or complete.
- A repository that follows a newer standard than this Pult knows is not checked.
