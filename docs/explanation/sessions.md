---
title: Sessions
kind: explanation
summary: How Pult runs each project's Claude Code session in its own terminal, how it knows what the session is doing, and what pause, continue, restart and quitting do.
covers:
  - src/sessions.rs
  - src/runs.rs
  - src/exit.rs
  - src/claude.rs
  - src/program_status.rs
  - src/privacy.rs
---

# Sessions

Every project in Pult has one pinned Claude Code session. This page explains how Pult starts that session, how it
follows what the session is doing, what **Pause**, **Continue**, **Restart Session** and **Change session…** do, and
what happens to the sessions when Pult quits, crashes or updates itself. Projects themselves are explained in
[Projects and folders](projects-and-folders.md); the terminal the session runs in, in [The terminal](terminal.md).

## How it works

### A session is a `claude` process inside Pult

A session is an ordinary interactive `claude` running in the project's terminal. It is Pult's child process, so macOS
gives what it does (permissions, screen recording) to Pult. Pult builds the command every time it starts a session:

| Argument | Why |
|---|---|
| `--session-id <id>` | A new conversation, under an id Pult chooses |
| `--resume <id>` | The pinned conversation, from where it left off |
| `-n <name>` | The session name, `<project>-main` or `<project>-<subproject>` |
| `--dangerously-skip-permissions` | Every session Pult starts runs without permission prompts. The **Session** card says **Permissions: No prompts** |
| `--settings <…>` | The project's model provider and the hooks of the documentation mode; also tells Claude Code not to move the session into a git worktree of its own, so all sessions of a project work in the same checkout |
| `--model <model>` | Only when the conversation last answered on another provider than the project uses now; see [Model providers](models.md) |

Pult runs `claude` with your login environment, the one a new terminal tab gets, so the session finds the tools on
your `PATH`. It reads that environment from one login shell and keeps it for an hour. It also sets
`CLAUDE_CODE_DISABLE_AGENT_VIEW=1`, and `CLAUDE_CODE_NO_FLICKER=1` when your Claude Code settings choose the
full-screen view (`"tui": "fullscreen"`).

When Fuck Claude is on, Pult starts the same command through it instead (see [Model providers](models.md)), except
for a project on one of Amazon Bedrock's Claude models: Fuck Claude does not speak to Claude Code's Bedrock mode, so
those sessions stay on `claude`, and the **Process** row of the **Session** card says "Fuck Claude doesn’t work with
Bedrock". Bedrock's other makers' models go through Pult's local address and start through Fuck Claude as usual.

If Claude Code is not installed, the terminal's place shows **Claude Code not found** with a link to its installation
page and **Check again**.

### What the session is doing

Pult shows one of four activities for a session:

| Activity | In the list | Meaning |
|---|---|---|
| Working | Spinner | Claude is answering or running a command |
| Waiting for you | Blue dot | Claude asked a question or waits for a permission |
| Ready | No icon | The turn is over |
| Paused | Pause icon | No process. The conversation is on disk |

Pult learns this from two sources. While the terminal is open, Claude Code reports its state through the terminal
itself: Pult answers its question about which states it understands (`idle`, `working`, `done`, `blocked`, `error`),
takes the reports out of the output and shows them at once. `blocked` and `error` show as **Waiting for you**. Without
a report, Pult reads Claude Code's registry, `~/.claude/sessions/<pid>.json`, once a second. A turn that finished while
a background command of the session still runs (a dev server, say) counts as Ready.

The **Session** card in the right panel shows the activity, when the session last wrote to its conversation, what it
waits for, the process (**in Pult** or **in another window**) with its memory, the session id (a button copies it),
**Pause** or **Continue**, **Change session…** and **Previous sessions**.

### Pause, continue and restart

| Command | What it does |
|---|---|
| **Pause** (⇧⌘P) | Closes the terminal. Claude Code gets SIGHUP, finishes writing the conversation and exits. Asks first if Claude is working: the turn would stop |
| **Continue** (⇧⌘P) | Starts the pinned session again with `--resume`, same id and conversation |
| **Restart Session** | Closes the session, waits for the process to exit, and starts it again with the arguments of this moment. Asks first if a turn is going or waits for you |
| **Pause all except current** | Pauses every other session that is ready or waiting for you. Working sessions are left running |
| **Change session…** | Lists the conversations saved in the project's folder (newest first, without those pinned to other subprojects). **Pin** makes one the project's session; the current one goes to **Previous sessions**. **New session** starts a new conversation |

A closed session's process that has not exited after 10 seconds gets SIGKILL. Before starting a session again, Pult
waits for the old process to exit, and stops it with SIGTERM and then SIGKILL if it does not: two processes must never
write the same conversation.

Opening a paused project does not continue it; only **Continue** does. Leaving a project leaves its session running.

### Things Pult keeps from changing the session

- **`/clear`, `/reset` and `/new` are not sent.** Pult reads the command on the input line before Enter and shows a
  notice instead: each project keeps one pinned session, and `/compact` frees context.
- **The agent view is off**, so a key in Claude Code can not move the session to a background job under a new id.
- **The name.** When a session's name is not the one Pult expects, Pult types `/rename <name>` into it: only when the
  session is idle, has been on screen for a few seconds and its input line is empty, and not more often than every 30
  seconds. If the command is still in the input line after 8 seconds, Pult takes it out again and stops trying.
- **`/clear`, `/branch` or `/resume` typed elsewhere.** When the process of a pinned session goes on in another
  conversation, the project follows it and says so, unless that conversation is pinned to another project.

When a session ends by itself (`/exit`, a crash), the terminal's place shows **Session ended** with the last line
Claude Code left on screen, **New session** and **Try again**. A pinned session that Claude Code does not know and that
has no message on disk is unpinned; it stays first among the previous sessions.

### Cloning a subproject

**Clone…** on a subproject makes a new subproject in the same project that starts from a copy of the conversation:
Pult writes the conversation under a new id, with the session's own folder beside it, and starts the copy with
`--resume`. From then on the two go separately. If Claude is answering in the original, the copy gets the conversation
up to that moment. The copy uses the original's model provider.

### Quitting, crashing and updating

Pult writes `run.json` in its data folder whenever a session starts or stops and whenever a turn begins or ends. It
says which projects had a running session and whether a turn was going on. At the next launch Pult starts those
sessions again: the project you look at first, then the rest, two at a time. A turn that was cut off is continued:
once the session is ready, Pult types “Continue from where you stopped: the previous turn was cut off.” into the
empty input line and presses Enter a moment later. A paused session is not in the file and stays paused. A project
whose session changed meanwhile, whose folder is gone, or whose session runs on another computer is skipped.

When you quit (⌘Q, or the window's update) with no turn going on, Pult closes the sessions and quits. With turns going
on, a window names the sessions still answering and offers **Cancel**, **Quit Now** (the turns are cut off and
continued after the next launch) and **Quit When Done**, which waits and then counts down the sessions still
answering. Esc is **Cancel**. Installing an update asks the same, with **Update Now** and **Update When Done**.
Closing the sessions waits at most 5 seconds for each process to exit.

### Screen recording

Because sessions are Pult's children, a program in a session that takes a screenshot needs screen recording for Pult.
macOS does not add Pult to that list by itself. **Settings → General** shows whether it is allowed, and **Open
Settings…** opens the macOS page and shows Pult in the Finder, to drag into the list. The permission stays after
updates.

## Why it is this way

- **Inside Pult, not in the background.** A background Claude Code session is not a child of the app, so macOS asks
  about permissions for the Claude Code binary of each version. As Pult's children, sessions use Pult's permissions.
- **One session per project, and its id never changes.** A project that silently moved to another conversation would
  show the wrong history and could start a second process on the old one.
- **`run.json` is written all the time,** not only at quit, so it is right after a crash or a forced quit.
- **Two at a time.** Starting every session at once after a launch competes for memory and the processor.

## Limits

- Sessions run only while Pult runs. Quitting Pult stops them; they start again at the next launch.
- A session started by hand in another terminal on the same conversation shows **Session is open in another window**.
  Pult does not start a second process; close it there and Pult connects by itself.
- Permission prompts are always off for sessions Pult starts.
- Older Pult versions ran sessions in the background. The first launch of a newer version stops those background
  sessions and starts them in Pult's terminals, once.
