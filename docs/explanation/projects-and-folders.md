---
title: Projects and folders
kind: explanation
summary: What a project is in Pult, the main folder, subprojects, names in Pult, and how a folder moves together with everything Claude Code remembers about it.
covers:
  - src/projects.rs
  - src/rename.rs
  - src/migrate.rs
---

# Projects and folders

This page explains what Pult counts as a project, where projects live, how a project is split into subprojects, the
difference between renaming a project in Pult and renaming its folder, and what happens when a folder moves. How the
project's session runs is in [Sessions](sessions.md); how projects travel to other computers is in
[Sync between computers](sync.md).

## How it works

### A project is a folder with one session

A project is a folder you added to Pult, with one Claude Code session pinned to it. Pult only knows the folders you
added; a new folder that appears on disk does not become a project by itself. Pult never deletes a folder or a
conversation from disk: **Remove from Pult…** only takes the project out of the list.

Each project also keeps a list of **Previous sessions**: when you pin another session, the old one goes there with the
date it was replaced, and **Restore** pins it again.

Everything about projects is stored in `state.json` in Pult's data folder (see
[Data files](../reference/data-files.md)). Inside Pult a project is known by its folder's name, so two projects can
not have folders with the same name.

### The main folder

All new projects are created in one **main folder**. By default it is `~/Projects`, but on the first launch Pult has
not chosen it yet: **New project…** and **Add folders…** first ask you to choose a folder. Until then nothing is
created, and nothing arrives from other computers.

| Command | What it does |
|---|---|
| **New project…** | Creates a folder in the main folder and pins a new session to it at once. Spaces in the name become `_`. The name can not start with a dot or contain `/` or `:` |
| **Add folders…** | Lists the folders of the main folder that are not in Pult yet, with how many Claude Code sessions each has. **Other folder…** adds any folder on the computer |

A project outside the main folder stays on this computer: only projects directly in the main folder are shared with
your other computers, because only there the folder's name means the same thing on every computer.

**Settings → Folders** shows the main folder. While Pult has no projects you can choose another one. Once there are
projects, **Change…** moves the folder instead, so the projects stay inside it.

### Names

A project has three names:

| Name | Where it comes from | Changed with |
|---|---|---|
| Folder name | The folder on disk; it is the project's key in Pult | **Rename project…** (moves the folder) |
| Name in Pult | Shown in the list; the folder's name unless you gave another | **Rename in Pult…** (the folder is not touched; an empty field goes back to the folder's name). At most 80 characters |
| Session name | Made from the folder name: lowercase, every other character a hyphen, then `-main` (`Notes` gives `notes-main`) | Follows the folder |

A subproject's session is called `<project>-<subproject>`, with the subproject name in Latin letters: Cyrillic is
transliterated (`Финансы` gives `finansy`).

### Subprojects

**Split into subprojects…** turns one project into several, each with its own Claude conversation in the same folder.
The folder is shared: subprojects may work on any files of it, and their work may overlap. The current conversation
becomes the first subproject; the second starts with a new session. **New subproject…** adds one more to a split
project. **Clone…** adds a subproject that starts from a copy of an existing subproject's conversation; see
[Sessions](sessions.md).

In the list a split project is a row with its subprojects under it, and its title reads `Project › Subproject`.
Inside Pult a subproject is known as `folder/subproject`. Subproject names in one project must differ, ignoring case.

Each subproject can have a one-line **What it does** (at most 200 characters). Line breaks, control characters and
invisible characters are removed from it. The sessions of the other subprojects read this line; see
[Parallel sessions](parallel-sessions.md).

One conversation belongs to one subproject. When a split project is left with one subproject (you removed the
others), it becomes an ordinary project again, with that subproject's conversation.

### Projects on several computers

With sync, adding, removing, splitting, the name in Pult, the subproject descriptions and the model provider travel
to your other computers. When two computers disagree, the later change wins. A project that arrives without a folder
on this computer shows **Project from another computer**: **Create in the main folder** makes an empty folder there
(the code comes in when the session starts), **Locate folder…** points to the folder where you keep it. See
[Sync between computers](sync.md).

### Moving a folder

Claude Code remembers a project by its absolute path in many places. If a folder is renamed and those places are not
fixed, the session loses its conversation, its memory and the folder's trust. Pult moves the folder and fixes them in
one operation. It runs for:

- **Rename project…**: a new name for the project's folder, in the same place;
- **Settings → Folders → Change…**: a new name and location for the main folder with all its projects;
- **Locate folder…**: the folder was already moved by hand, so only Claude Code's data follows it.

The window shows the new name (and, for the main folder, the location), which projects are affected and what happens
to each, then the steps:

1. **Pausing the session** (or sessions). The sessions inside the folder are closed and Pult waits for their
   processes to exit. If Claude Code is open on that folder outside Pult, the move stops: such a session can not be
   closed from outside.
2. **Saving a backup** of `~/.claude.json` to `backups/claude-<time>.json` in Pult's data folder. The last ten are kept.
3. **Moving the folder on disk.** A folder can not be moved to another disk. Skipped by **Locate folder…**.
4. **Moving Claude Code transcripts, memory and trust**:
   - the transcript and memory folders Claude Code keeps under a name made from the old path;
   - `~/.claude.json`: the project keys (trust, approved MCP servers) and every path value;
   - `~/.claude/plugins/installed_plugins.json`;
   - `~/.claude/jobs/<id>/state.json` of background sessions from older Pult versions;
   - the git worktree links between a repository and its worktrees;
   - a `worktree-state` line in each transcript, so a session that worked in a git worktree starts there again.
5. **Continuing the session** (or sessions) at the new path.

If any step before the last fails, everything goes back as it was and the sessions continue at the old path. If a
session does not start in the last step, the move stays done and Pult names that session; click **Continue** in the
project.

On a Mac the disk usually ignores case, so `~/Code` and `~/CODE` are the same folder. Pult treats a change of case as a
rename and fixes records written in any case.

## Why it is this way

- **Only added folders.** Showing every folder of the main folder made the list long and full of folders that never
  had a session. A project is something you chose to work on.
- **The folder name is the key.** It is the same on every computer even when the main folder lives elsewhere, so
  projects can be matched between computers without an id of their own.
- **The subprojects share the folder.** A subproject is a separate conversation, not a separate copy of the code: what
  one changes, the others see at once. Telling sessions about each other is the job of the
  [journal](parallel-sessions.md), not of separate copies.
- **The move does not use `claude rm`.** For a session in a git worktree it deletes the worktree itself.
- **A full rollback.** A half-moved folder would leave sessions pointing at paths that exist in some files and not in
  others, so Pult keeps the old contents of every file it changes and puts them back on failure.

## Limits

- Two projects can not have folders with the same name, even in different places.
- A folder can not be moved to another disk, and not into itself.
- The move stops when Claude Code is open on the folder in a terminal or window that is not Pult's. Close it there and
  try again.
- `~/.claude/history.jsonl` (the ↑ history of prompts) is not rewritten: running sessions keep appending to it.
