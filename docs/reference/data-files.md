---
title: Data files
kind: reference
summary: Every file Pult keeps in its data folder, and every file it reads or writes under ~/.claude.
covers:
  - src/runs.rs
  - src/projects.rs
  - src/models.rs
  - src/sync.rs
  - src/journal.rs
  - src/trash.rs
  - src/memory.rs
  - src/update.rs
---

# Data files

This page lists the files Pult keeps in its data folder, `~/Library/Application Support/pult/`, and the files it
reads or writes in Claude Code's folders. Paths in the first tables are relative to the data folder.

## Projects and the window

| File | What it holds |
|---|---|
| `state.json` | The main folder, the projects (folder, pinned session, previous sessions, subproject name and description, model provider, name in Pult, when each was pinned and added), projects removed from Pult, folded and important projects, the project open at quit, theme, language, window frame, terminal font size and terminal theme |
| `run.json` | Which projects had a running session and whether a turn was going on. Rewritten whenever that changes; read at launch to start the sessions again |
| `presence.json` | Which sessions run on this computer, which were started here, asked for, or released for another computer |
| `backups/claude-<time>.json` | A copy of `~/.claude.json` made before a folder is moved. The last ten are kept |

## Model providers

| File | What it holds |
|---|---|
| `models.json` | Created with mode 600. The GLM plan, key and models; the MiniMax and DeepSeek keys; the Bedrock key, region, models and the list of models AWS gave for the key (each with whether it goes through Pult's local address and whether the account can use it, tried once a day); the values of Claude Code settings that GLM replaced, from older versions |
| `glm-session.json`, `minimax-session.json`, `deepseek-session.json`, `bedrock-session.json` | Created with mode 600. The settings a session of a project on that provider is started with (`--settings`), including the provider's key; the GLM, MiniMax and DeepSeek files compact at one million tokens; none sets the effort level |
| `claude-settings.bak-models.json` | A copy of `~/.claude/settings.json` taken once, before Pult first changed its model settings |

See [Models](../explanation/models.md).

## Sync

| File | What it holds |
|---|---|
| `sync.json` | Created with mode 600. The server address, server name, this computer's id and name, and the device key |
| `sync-state.json` | What the server has accepted and what was received from it. A cache: the server is the source of truth |
| `sync-status.json` | When everything last got through, the last error, bytes sent and received, files skipped, conflicts |
| `sync.log`, `sync.log.old` | Errors of sending and receiving. Over 1 MB the log is renamed to `sync.log.old` and starts over |
| `network.log`, `network.log.old` | Failed downloads of updates and Fuck Claude builds: time, what was fetched, the host and the error as it came. Over 1 MB the log is renamed to `network.log.old` and starts over |
| `sync.lock`, `pull.lock` | Locks, so that only one sender and one receiver run at a time |
| `shared/projects-<computer>.json` | Each computer's projects snapshot: projects, removed projects, computer name, presence, deleted sessions |
| `shared/docs-<computer>.json` | Each computer's changes of the documentation mode's list of repositories |
| `claude-settings.bak-sync.json` | A copy of `~/.claude/settings.json` taken before Pult last changed its hooks or settings |
| `code.json`, `code.lock` | Whether code travels with sessions on this computer, and which code snapshots this computer made, laid down or skipped |
| `code/<session>.json`, `code/<session>.bundle` | A session's code snapshot: its description and a git bundle |

See [Sync](../explanation/sync.md).

## Parallel sessions

| File | What it holds |
|---|---|
| `journal.jsonl` | One record per event of a subproject's session: subproject, session, event, file, time. Records older than three hours are dropped when the file grows past 1 MB. Prompt text is never recorded |
| `journal-seen.json` | Which summary each session was last given, and when it was last told about an overlap |
| `journal-status.json` | How the running Pult sees each project's session: working, waiting, idle, paused or on another computer |

See [Parallel sessions](../explanation/parallel-sessions.md).

## Sessions and deletion

| File | What it holds |
|---|---|
| `deleted.json` | Sessions deleted on this computer, with the time. Travels in the projects snapshot |
| `deletions.jsonl` | One line per deleted session: time, id, transcript paths, size, the Trash folder name, and whether the Trash took it or refused it |

See [All sessions, sorting and the Trash](../explanation/session-list-and-cleanup.md).

## Documentation mode

| File | What it holds |
|---|---|
| `docs-repos.json` | This computer's changes of the list of repositories with the mode on, and recorded skip reasons |
| `docmode/ids.json` | The identity of each repository, by its working copy on this computer |
| `docmode/introduced.json` | Sessions that were given the standard, and for which repositories |
| `docmode/copies/<hash>.json` | One working copy's state: its base and the turns going on in it |
| `docmode/session-<hash>.json` | Created with mode 600. Session settings with the documentation hooks added |

See [Documentation mode](../explanation/documentation-mode.md).

## Memory, updates and Fuck Claude

| File | What it holds |
|---|---|
| `memory.json` | The choices on the **Memory** page of Settings: on or off, pause when memory runs out, free-memory threshold, empty caches |
| `update.json` | Whether to check for updates automatically, when the last check was, and the version that was installed last |
| `fclaude/fclaude` | Pult's own copy of the Fuck Claude program |
| `fclaude/settings.json` | Whether sessions run through Fuck Claude, and which version is installed |

See [Memory and background priority](../explanation/memory.md), [Updates](../explanation/updates.md) and
[Models](../explanation/models.md).

## Diagnostics

| File | What it holds |
|---|---|
| `trace-input` | When present, Pult writes keyboard input latency to `trace-input.log` |
| `trace-status` | When present, Pult writes the state reports of programs in its terminals to `trace-status.log` |
| `frame-source` | When present, chooses how the terminal is redrawn: `metal`, `cvdisplaylink`, or a number of frames per second |
| `claude-daemon.plist` | Left by Pult 0.2 and older. Pult removes it once the old background-session supervisor has exited |

## Claude Code's files

Pult reads and writes these files of Claude Code. They are Claude Code's own; their format can change with a new
version of Claude Code.

| Path | Read | Written |
|---|---|---|
| `~/.claude/projects/<folder>/<session>.jsonl` and the session's folder next to it | Titles, requests and last messages for the session list; the folder a session worked in; sent by sync | Received by sync (appended to, never replaced); a `worktree-state` line when code arrives or a folder is moved; a new transcript when a subproject is cloned; moved when a folder is moved; moved to the Trash when a session is deleted |
| `~/.claude/projects/<folder>/memory/` | Sent by sync | Received by sync |
| `~/.claude/file-history/<session>` | Sent by sync | Received by sync; moved to the Trash with its session |
| `~/.claude/tasks/<session>`, `~/.claude/session-env/<session>`, `~/.claude/todos/<session>…` | — | Moved to the Trash with their session |
| `~/.claude/sessions/<pid>.json` | Which sessions run, in which process, and what they do | — |
| `~/.claude/jobs/<id>/state.json` | Background sessions of Pult 0.2 and older | Rewritten when a folder is moved |
| `~/.claude/daemon.lock` | Whether the background-session supervisor is alive | — |
| `~/.claude/settings.json` | The chosen model, the full-screen setting, a MiniMax key set up by MiniMax's own tool | Pult's hooks (sync, parallel sessions, ideas); `cleanupPeriodDays`, so that Claude Code keeps transcripts; model variables written by older versions are removed |
| `~/.claude/rules/pult-lsp-<language>.md` | — | Written and removed in Settings → Languages |
| `~/.claude/plugins/installed_plugins.json` | — | Project paths rewritten when a folder is moved |
| `~/.claude/skills/`, `~/.claude/CLAUDE.md`, `~/.claude/rules/` | Shown in the **Connected to Claude** panel | — |
| `~/.claude.json` | — | Plugin and language-server offers turned off; paths rewritten when a folder is moved |

While a deletion runs, the session's files are gathered in a temporary folder `~/.claude/.pult-trash-<time>-<pid>`,
which is renamed to the dated name and moved to the Trash.

## Elsewhere

| Path | What it holds |
|---|---|
| `~/Library/Caches/pult/update/Pult-<version>.dmg` | A downloaded update installer; `.part` while it downloads |
| `<project>/.pult/` | Files of the project that travel between computers with sync, such as `ideas.md` |
