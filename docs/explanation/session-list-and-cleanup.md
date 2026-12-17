---
title: All sessions, sorting and the Trash
kind: explanation
summary: How Pult lists every Claude Code conversation on the computer, sorts the ones that belong to no project, deletes sessions safely and takes over a session open in another window.
covers:
  - src/all_sessions.rs
  - src/catalog.rs
  - src/triage.rs
  - src/trash.rs
  - src/sort_list.rs
  - src/workspace/sorting.rs
---

# All sessions, sorting and the Trash

Claude Code keeps a conversation for every session ever started on your computer, wherever it was started. This page
explains how Pult shows all of them, how it decides which ones belong to no project, what happens when you delete a
session, and how **Continue here…** brings a session from another terminal into Pult. For how a project's own session
runs, see [Sessions](sessions.md).

## How it works

### Reading the conversations

Pult reads every transcript (`<session id>.jsonl`) under `~/.claude/projects`. Transcripts can grow very large, so
Pult reads only the first 256 KB and the last 1 MB of each one. From these it takes:

- the title: the name you gave the session, else the title Claude Code made up;
- the first request you typed;
- the last message worth showing. If your last word is short ("ok", "yes"), Claude's last reply is shown instead;
- the folder the session last worked in. A git worktree under `.claude/worktrees/` counts as its repository;
- how Claude Code was started (from a terminal, or from a script through `claude -p` or the Agent SDK).

Slash commands of Claude Code itself (`/clear`, `/model`, `/compact` and similar) are not counted as requests. A
command that runs a skill is. The same conversation found in two data folders is listed once, by its newer copy.
Pult never writes, moves or deletes a transcript while reading.

### Service sessions

A session is a *service* session when it was started by a script or a program, when it has no request and no reply,
or when it ran in a temporary folder of the system or inside `~/.claude`. These are not conversations with you. They
are hidden unless you tick **Show empty and service sessions**.

### The Sessions window

**File → All sessions…** (⇧⌘O), the command palette, and the empty-window placeholder open the **Sessions** window.
It has two views, switched by the **No project | All** buttons at the top. ⇧⌘O opens **No project** when something
waits there, else **All**. The **Sort sessions** item in the sidebar opens **No project**. It appears only while
some session belongs to no project, with the number of folders waiting as its badge.

**All** lists every session, grouped into **Today**, **Yesterday**, **This week** and **Earlier**. The search looks in
titles and last messages, not in whole conversations. One click selects a row; a double click or Enter does what the
main button says. The main button depends on the session:

| Session | Main action | Other action |
|---|---|---|
| Pinned to a project | **Open "…"** | — |
| Among a project's previous sessions | **Create project…** | **Return to "…"** |
| Of no project | **Create project…** | **Delete…** |
| Running in a terminal outside Pult | none: close the other window first | — |
| Without messages | none | **Delete…**, if it belongs to no project |

The same window opens as **Session for "…"** from a project's **Session** panel ("All sessions…") and from the
placeholder of a project without a session. Then the groups are **In the project folder** and **Others**, and the main
action is **Pin to "…"**. A session pinned to another project offers only **Open "…"**: one session belongs to one
project.

### Making a project from a session

**Create project…** opens **New project from a session**. Where the project lives depends on the folder the session
ran in:

- The folder exists and is not your home folder, a temporary folder, `~/.claude` or `~/Library`: the folder itself
  becomes the project and keeps its name. Nothing is moved. Deeper inside the main folder, the main folder's child is
  the project.
- The folder is inside an existing project: the session becomes a subproject of that project. If the project is not
  split yet, you also name its current session ("Main" by default).
- The folder is gone: Pult creates a new folder in the main folder with the name you type. The conversation is kept
  whole. Without a main folder you pick a folder.

The session is pinned to the new project. When you make a project from a whole folder in **No project**, the newest
session is pinned and the others go to the project's previous sessions. See
[Projects and folders](projects-and-folders.md) for subprojects and the main folder.

### Sorting sessions without a project

In the background Pult sorts every session at launch, every ten minutes, and after you pin, delete or create
something. A session is skipped when it is pinned or among the previous sessions of any project, on this computer or
on another one (Pult reads the project snapshots of the other computers, see [Sync](sync.md)), or when it was deleted
anywhere. The rest are sorted like this:

- A session that ran in a project's folder, or inside it, goes to that project's previous sessions without asking.
  Folder names are compared without case, like the macOS disk.
- A session in the folder of a split project waits, marked "needs a subproject": you choose the subproject.
- Every other session waits in **No project**, grouped by the folder it ran in. A group can be a folder, a folder that
  is gone ("no folder"), the **Home folder**, or **No folder** when the transcript names none.
- Service sessions go to one row, **Service and empty**, at the end. A service session that is running, or that
  changed less than an hour ago, is left out: a script may still be using it.

The background round never deletes anything.

In **No project** a decision is made for a whole folder, or, after you open a folder, for one session. The buttons
are **Create project…**, **To project** (the sessions go to a project's previous sessions; the project of the same
folder is offered first, a split project is a submenu), and **Delete…**. The **Service and empty** row offers
**Clean…**, which shows how many runs from scripts, empty sessions and sessions in temporary folders it will remove.
Delete and Backspace on the list ask to delete, or to clean. A right click shows the same actions and **Show in
Finder**.

### Deleting

A session is deleted only after you confirm. Everything of the session goes into one folder named
"Deleted Claude Code sessions" with the date and time, and that folder goes to the macOS Trash:

- the transcript and the session's own folder next to it (subagents, tool output), from every data folder;
- `~/.claude/file-history/<id>`, `~/.claude/tasks/<id>`, `~/.claude/session-env/<id>`, and the files in
  `~/.claude/todos` whose names start with the session id;
- Pult's code snapshot of the session, if there is one.

Right before it deletes, Pult reads from disk which sessions are pinned or previous in any project (its own
`state.json` and every computer's snapshot) and which are running (`~/.claude/sessions/<pid>.json`). It refuses those,
whatever was selected. If the Trash refuses the folder, every file goes back where it was and nothing is marked as
deleted.

A session counts as deleted only once its folder is in the Trash. The mark is kept in `deleted.json` and travels to
your other computers in the projects snapshot. There the session leaves the **No project** view and is not received
again by sync, but its files are not deleted: nothing on another computer is removed automatically. Each deletion is also
written to `deletions.jsonl`. See [Data files](../reference/data-files.md).

If you start a project whose pinned session was deleted, Pult does not start an empty conversation under the old id.
It says the conversation was deleted and suggests restoring it from the Trash or starting a new session.

### Continue here

When a project's session is open in another terminal (iTerm2, Terminal, an editor) or runs as a background job of
Claude Code, the project shows **Session is open in another window** instead of the terminal, with the name of the
app the session runs in. Pult finds the app by walking up the process's parents to the first `.app`.

**Continue here…** asks first. It warns that a reply being written there is cut off (Pult continues it here) and that
text typed there and not sent is lost. Then Pult:

1. Stops a background job with `claude stop`.
2. Reads the live record of the process again and checks it still belongs to this session. A process that now runs
   something else is never touched.
3. Sends a hangup, as when a window is closed, so Claude Code finishes the transcript.
4. After 10 seconds sends a kill, and waits 3 seconds more.
5. Starts the session in its own terminal under the same id, and continues a turn that was cut off.

If the process belongs to another macOS user, or does not close even when forced, Pult says so and offers
**Try again** and **Change session**.

## Why it is this way

- **No session is lost.** Every conversation ends up in a project, among a project's previous sessions, or in the
  Trash. Sessions of a project's folder are attached without asking because there is no other sensible place for
  them.
- **Only the ends of each transcript are read**, so that scanning several hundred conversations takes about a second
  and does not depend on their size.
- **Deletion is guarded at the moment it runs**, not by what the window believed when it opened. A list can be
  stale, and a session pinned on another computer is not visible in this computer's projects. The Trash, instead of
  permanent removal, keeps every deletion reversible until you empty it.
- **Nothing is deleted automatically**, on this computer or on another one. Marks from other computers only hide
  sessions.
- **Continue here** checks the live record before each signal because a process id can be reused by another program.

## Limits

- The search does not look inside whole conversations.
- A session that sorting attaches to a project goes to its previous sessions, not to a specific subproject of a split
  project.
- A session restored from the Trash by hand stays marked as deleted: it is not sorted again and sync does not
  receive it.
- **Continue here** loses text typed and not sent in the other window.
