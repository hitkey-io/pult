---
title: Command line
kind: reference
summary: Every `pult <subcommand>` that runs without a window, with its arguments and exit codes.
covers:
  - src/main.rs
  - src/sync.rs
  - src/journal.rs
  - src/ideas.rs
  - src/docmode.rs
  - src/code.rs
  - src/update.rs
---

# Command line

This page lists the subcommands of the `pult` program that work without opening a window.

The program is inside the app: `/Applications/Pult.app/Contents/MacOS/pult`. Run without arguments, or with a first
argument not listed here, it opens the Pult window. Output and errors use the language chosen in Pult where the
command has translated texts.

## Subcommands

| Subcommand | Purpose | Details |
|------------|---------|---------|
| `sync` | Sync with the server | [sync](#sync) |
| `journal` | Journal of parallel sessions | [journal](#journal) |
| `ideas` | The project's ideas file | [ideas](#ideas) |
| `mcp` | MCP server for Claude Code sessions | [mcp](#mcp) |
| `docs` | Documentation mode | [docs](#docs) |
| `code` | Code snapshots of sessions | [code](#code) |
| `update` | Pult updates | [update](#update) |

## sync

See [Sync between computers](../explanation/sync.md).

| Command | What it does |
|---------|--------------|
| `pult sync connect <address> [--name NAME] [--token KEY]` | Connect this computer to a sync server and install the sync hooks. Without `--token` the server sends a code and the command reads it from standard input. `--name` sets the computer's name; the default is the computer name from System Settings. |
| `pult sync status` | Show the server, this computer's name, the last send, files left, files too large to send, the last error, and what the server stores and has free |
| `pult sync push [--transcript FILE] [--cwd FOLDER]` | Send what is new. With `--transcript`, only that session: its transcript, folder, project memory, file snapshots and code snapshot; `--cwd` is the folder the session works in. Without it, everything. |
| `pult sync pull` | Receive what is new from the server; prints the number of files and bytes and how many diverged |
| `pult sync disconnect` | Make the server forget this computer's key, remove the hooks and this computer's sync files. Data on the server stays. |
| `pult sync install-hooks` | Add the sync hooks to `~/.claude/settings.json` |
| `pult sync uninstall-hooks` | Remove the sync hooks |
| `pult sync hook` | Called by Claude Code hooks: reads the event from standard input and starts `pult sync push` for its transcript in the background |

Exit code: 0 on success, 1 on an error or an unknown command.

## journal

See [Parallel sessions](../explanation/parallel-sessions.md).

| Command | What it does |
|---------|--------------|
| `pult journal hook` | Called by Claude Code hooks: reads the event from standard input and prints what the session should know |
| `pult journal status` | Print, for each subproject, what its session is told about its neighbours |
| `pult journal install-hooks` | Add the journal hooks to `~/.claude/settings.json`; refused if the installed Pult is older than this one |
| `pult journal uninstall-hooks` | Remove the journal hooks |

Exit code: 0 on success, 1 on an error, 2 on an unknown command.

## ideas

| Command | What it does |
|---------|--------------|
| `pult ideas hook` | Called by Claude Code hooks on `SessionStart` and on prompts about ideas or bookmarks: prints the path, link count and section headings of `.pult/ideas.md` |
| `pult ideas install` | Add the ideas hook to `~/.claude/settings.json` and register the MCP server `pult` for the user (`claude mcp add --scope user pult -- <pult> mcp`), if the installed Pult knows these commands |
| `pult ideas show [folder]` | Print what the `ideas_outline` tool returns for a folder; the default is the current folder |

The ideas file is looked for from the folder upwards, not above the home folder.

Exit code: 0 on success, 1 when `show` finds nothing, 2 on an unknown command.

## mcp

`pult mcp` runs an MCP server over standard input and output, one JSON message per line. Claude Code sessions reach it
as the server `pult`. Its tools:

| Tool | Arguments | What it returns |
|------|-----------|-----------------|
| `ideas_outline` | `project_dir` | Path of `.pult/ideas.md`, number of links, section headings |
| `ideas_read` | `section`, `query`, `project_dir` | The whole file, one section by its heading, or the entries mentioning a word |
| `docs_status` | `project_dir` | Changed files still undocumented, and problems with the form of `README.md` and `docs/` |
| `docs_skip` | `files` (required), `reason` (required), `project_dir` | Records why the files need no documentation |

`project_dir` defaults to the session's folder (`CLAUDE_PROJECT_DIR`), then the current folder.

## docs

See [Documentation mode](../explanation/documentation-mode.md).

| Command | What it does |
|---------|--------------|
| `pult docs on <repository> [--commits]` | Turn the mode on for the git repository that holds the path. Adds the standard's missing files, starts counting changes from now, and with `--commits` installs the pre-commit check. |
| `pult docs off <repository>` | Turn the mode off for the repository everywhere and remove Pult's commit check here; `docs/` stays |
| `pult docs status [folder]` | Show undocumented changes and form problems for repositories in the folder; the default is the current folder |
| `pult docs skip --reason "…" <files>` | Record why the listed files need no documentation. Paths are relative to the current folder. A reason shorter than four words or 20 characters, or one like "not needed", is refused. |
| `pult docs check --staged` | The pre-commit check: fails if the staged changes are not documented |
| `pult docs hook` | Called by the hooks of sessions Pult starts |

Exit code: 0 on success, 1 on an error, 2 on an unknown command or a `skip` without `--reason`. `check --staged`
exits 1 when the commit has undocumented changes and 0 when the check cannot run.

## code

Commands to check code snapshots without the window. See [Sync between computers](../explanation/sync.md).

| Command | What it does |
|---------|--------------|
| `pult code status` | One line per snapshot in Pult's `code` folder: the first 8 characters of the session id, status, worktree or checkout, folder, branch, changed files, whether there is a bundle, the computer that made it, and `pending` if it is not laid down here yet |
| `pult code snapshot <session>` | Make this computer's snapshot of a pinned session's code now; prints `ok`, or a note when the session is not pinned or sync is not connected |
| `pult code restore <session>` | Lay a pending snapshot from another computer down in the session's project folder |

`<session>` is the full session id.

Exit code: 0 on success, 1 when there is nothing to snapshot or restore or restoring fails, 2 on an unknown command.

## update

See [How Pult updates itself](../explanation/updates.md).

| Command | What it does |
|---------|--------------|
| `pult update check` | Print the newest version and its size, or that you have the latest |
| `pult update install` | Download, verify and install the newest version. The swap waits only for this process to exit, so quit a running Pult first. |

When a check or download fails, `pult update` prints the reason — including a certificate that macOS didn't trust —
and the error is also written to `network.log` (see [Data files](data-files.md)).

Exit code: 0 on success, 1 on an error or an unknown command.
