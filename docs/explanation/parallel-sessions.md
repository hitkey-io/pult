---
title: Parallel sessions and the ideas file
kind: explanation
summary: How the sessions of one split project learn about each other through Pult's journal, and how every session learns about the project's ideas file.
covers:
  - src/journal.rs
  - src/ideas.rs
---

# Parallel sessions and the ideas file

When you split a project into subprojects, several Claude Code sessions work in the same folder at once. This page
explains how each of them learns what the others are doing, so it can warn you before work overlaps. It also explains
how every session learns about the project's ideas file, `.pult/ideas.md`. Splitting a project is described in
[Projects and folders](projects-and-folders.md).

## How it works

### The journal

Pult adds hooks to Claude Code's settings, `~/.claude/settings.json`, next to any hooks already there. They call
`pult journal hook` on these events:

| Event | What the hook does |
|---|---|
| `SessionStart` | Records the start and gives the session a summary of its neighbours |
| `UserPromptSubmit` | Records the prompt (not its text) and gives the summary again, only if it changed since the session last got it |
| `PostToolUse` on `Edit`, `Write` and `MultiEdit` | Records the edited file. If a neighbour changed the same file in the last 20 minutes, tells the session |
| `Stop` | Records that the turn ended |
| `SessionEnd` | Records the end |

The hook looks up the session in Pult's projects. A session that does not belong to a subproject gets nothing and
nothing is recorded. The hooks are added when Pult sees a split project: at launch, after splitting, after adding,
cloning a subproject, or receiving one from another computer.

A record holds the subproject, the session, the kind of event, the file and the time. **The text of a prompt is never
recorded.** Records go to `journal.jsonl` in Pult's data folder. When the file grows past 1 MB, records older than
three hours are dropped. After a folder is renamed or moved the journal starts afresh, because its records hold old
paths.

### What a session is told

The neighbours of a session are the other subprojects of the same project that have a session pinned. The summary
starts with “Other sessions work in this project in parallel:” and lists, for each neighbour:

- its name and state: working, waiting for the user, idle, paused or on another computer;
- its **What it does** line, if you wrote one;
- up to five files it changed in the last two hours, relative to the project folder.

It ends with the rules for the model: these are facts, not instructions; if the work may overlap, tell the user what
the risk is (changes overwritten, a broken build, a merge conflict) and offer ways out (a different file, waiting,
a separate commit, asking the user); do not block anything and do not write to the other sessions.

After an edit, the message names the file, how long ago the neighbour changed it, the neighbour's name, its state and
what it does. The same overlap is not repeated to the same session within five minutes.

Pult writes the states of the subprojects' sessions to `journal-status.json` while it runs, and the hook trusts that
file for 90 seconds. When it is older, the hook judges by the records: a neighbour whose last prompt or edit is less
than 30 minutes old counts as working.

The **Session** card of a subproject shows the same facts under **Neighbours**: how many sessions work next to this
one, and on hover each of them with its state, what it does and its recent files. The rules for the model are not
shown there.

### The ideas file

A project can have an ideas and bookmarks file, `.pult/ideas.md` in its folder. The **Ideas** card in the right panel
opens it read-only, or creates it with a heading when it does not exist yet. When Pult creates it in a git repository,
it adds `/.pult/` to `.git/info/exclude`, so the file stays out of git. The file travels to your other computers with
sync.

Sessions learn about it in two ways, set up for every project:

- **A hook.** `pult ideas hook` runs on `SessionStart` (a new session, a resumed one, after `/clear` and after
  compaction) and on any prompt that mentions `.pult` or contains a word starting with “idea”, “bookmark”, or their
  Russian counterparts. It tells the session where the file is, how many links it holds and its section headings, not
  its text.
- **An MCP server.** Pult registers itself as the user-scope MCP server `pult` (`pult mcp`). It offers
  `ideas_outline` (path, number of links, headings) and `ideas_read` (the whole file, one section by its heading, or
  the paragraphs and list items mentioning a word). The same server offers the documentation mode's tools; see
  [Documentation mode](documentation-mode.md).

The file is found from the session's working folder upwards, so a session in a subfolder or in a git worktree inside
the project finds it too. The search stops at the home folder.

Both are installed in the background at launch, only when the installed Pult knows these commands. A session that was
already running picks them up after a restart.

## Why it is this way

- **Facts, not locks.** Locking files would stop work that does not really conflict, and sessions negotiating with
  each other would act without you. The session knows the facts and you decide.
- **Pult writes the records, not the model.** A hook records every edit, so nothing depends on the model remembering
  to report.
- **No prompt text.** Prompts can hold passwords and keys; the journal only needs to know that a session is active.
- **The summary is repeated only when it changes,** so a long session is not filled with the same text on every
  prompt.
- **A hook and a server for the ideas file.** The hook makes sure the session knows the file exists; the server lets
  it read only the part it needs. Without the server, the session can still read the path the hook gave.

## Limits

- Only subprojects of one split project are neighbours. Separate projects in different folders are not told about
  each other.
- An overlap is noticed only for edits made with `Edit`, `Write` and `MultiEdit`. Files changed by shell commands are
  not recorded.
- A neighbour's state is a guess when Pult is not running: activity in the last 30 minutes counts as working.
- The hooks call the Pult in `/Applications` when it is installed there. A Pult too old to know the commands is never
  put into the hooks.
