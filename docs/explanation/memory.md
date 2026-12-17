---
title: Memory and background priority
kind: explanation
summary: How Pult keeps the sessions it runs from slowing down the computer, pauses one when memory runs out and empties build caches when the disk is nearly full.
covers:
  - src/memory.rs
  - src/workspace/memory_watch.rs
---

# Memory and background priority

Several Claude Code sessions, each with its own build tools, dev servers and MCP servers, can take most of a Mac's
memory and processor. This page explains what Pult does about it: which sessions it sends to the background, when it
pauses one, and when it empties cache folders. All of it is set on the **Memory** page of
[Settings](../reference/settings.md).

## How it works

Every ten seconds Pult looks at the sessions running in its own terminals. Each session is a child process of Pult,
and so is everything the session started. Pult takes the whole process tree of each session and measures its memory
the way Activity Monitor shows it. The measuring runs off the window's thread.

Each session is put into one of three groups:

| Group | Which sessions |
|---|---|
| Busy | The open project, and every session whose turn is going or that waits for a decision |
| Important | Projects you marked **Important project** in the project's context menu |
| Idle | All other running sessions |

### Priority

The whole tree of an idle session goes to the macOS background priority. Its processes keep running, but on spare
cores and with throttled disk and network. The moment a turn starts, or you open the project, the tree gets its
normal priority back. Busy and important sessions are never sent to the background. Pult changes the priority only of
processes whose state changed since the last round.

The project's **Session** panel shows a **Memory** row: how much the session's tree takes, and "normal priority",
"in the background" or "important".

### Pausing when memory runs out

The computer counts as short of memory when macOS reports critical memory pressure, or when free memory, as macOS
counts it, is under the threshold you set (5, 10, 15 or 20 percent; 10 by default). The warning level of memory
pressure alone does not count.

When the shortage has lasted 30 seconds, Pult pauses the largest idle session. This is the ordinary pause: the
conversation is kept, and **Continue** picks it up where it was (see [Sessions](sessions.md)). A notification names
the session and how much memory it took. After a pause Pult waits at least two minutes before it pauses another one,
and the shortage has to last 30 seconds again.

Pult never pauses the open project, a session whose turn is going or that waits for a decision, or an important
project. If nothing is idle, nothing is paused.

### Emptying caches when the disk is nearly full

At most once every ten minutes Pult checks the free space on the disk with your home folder. Under 15 GB free, it
empties these folders in your home folder:

- `Library/Caches/go-build`
- `Library/Caches/Homebrew`
- `Library/Developer/Xcode/DerivedData`
- `.npm/_cacache`
- `Library/Caches/pip`
- `.cache/uv`

The folders themselves stay; only their contents are removed. A folder that is a symbolic link is skipped. A
notification says how much space was freed.

### Switching it off

The **Memory** page of Settings has four controls:

| Control | What it does |
|---|---|
| **Look after the sessions' memory** | Turns the whole feature on or off. Off: every session Pult sent to the background gets its priority back, and nothing else is done |
| **Pause a session when memory runs out** | Off: only priorities change, no session is paused |
| **Memory runs out below** | The free-memory threshold |
| **Empty caches when the disk is nearly full** | Turns cache cleaning on or off |

The choices are kept in `memory.json` in Pult's data folder, on this computer only. When Pult quits, every session it
sent to the background gets its normal priority back.

## Why it is this way

- **Only Pult's own sessions are touched.** The browser, messengers and system processes are left alone. Pult knows
  exactly which processes belong to which session because they are its children.
- **Background priority instead of stopping.** An idle session that is waiting for you still answers at once when
  you come back. It only gives way to the work you are doing now.
- **The largest idle session is paused**, because one pause frees the most memory and the paused conversation is not
  lost. The 30-second wait and the two-minute gap keep a short peak from pausing several sessions in a row.
- **Caches are safe to empty.** Their tools rebuild them on demand. Only folders named in the list, inside your home
  folder, are touched.

## Limits

- Sessions started outside Pult are not measured, prioritised or paused.
- The memory of a tree is read every ten seconds, so a fast spike can be missed.
- A process that is not your own cannot change priority; Pult skips it.
- Emptying caches makes the next build or package install slower.
