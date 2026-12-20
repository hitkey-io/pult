---
title: How Pult is put together
kind: explanation
summary: The main window, the project list, the right panel and the search window, and how they fit around the sessions Pult runs.
covers:
  - src/main.rs
  - src/workspace.rs
  - src/dialogs.rs
  - src/i18n.rs
  - locales/**
---

# How Pult is put together

Pult is a macOS app that keeps one Claude Code session for each of your projects and shows it in a terminal. This page
explains what the main window is made of, what Pult does when it starts, how it learns what the sessions are doing,
and where the interface text comes from. The parts each have their own page: projects in
[Projects and folders](projects-and-folders.md), sessions in [Sessions](sessions.md), the terminal in
[The terminal](terminal.md).

## How it works

### One program, two ways to start

The same `pult` program is the app and a set of commands without a window. When it starts with `sync`, `journal`,
`ideas`, `mcp`, `docs`, `code` or `update` as its first argument, it does that job and exits; Claude Code hooks and
the MCP server use these. Any other start opens the window. The commands are listed in
[Command line](../reference/command-line.md).

Before the window opens, Pult:

- removes the variables Claude Code sets for its child processes (`CLAUDECODE`, `CLAUDE_CODE_*`, `CLAUDE_PID` and a
  few others), so that a session inside Pult does not think it is nested in another session when you start Pult from
  a terminal that runs Claude Code;
- raises its limit of open files to what macOS allows (at most 10 240): an app opened from the Finder starts with 256;
- in a virtual machine, draws frames with `CVDisplayLink`, which keeps typing responsive there;
- sets Claude Code to keep old transcripts instead of deleting them after 30 days, and starts the periodic sync work (see
  [Sync between computers](sync.md));
- in the background, registers the ideas hook and MCP server (see [Parallel sessions](parallel-sessions.md)).

### The main window

The window has four parts.

| Part | What is in it |
|---|---|
| Title bar | Show or hide the sidebar, **Back** and **Forward** through the projects you opened, the project's title, the **Project actions** menu (…), the **Search…** button (⌘K), the theme button, **Settings** and the button that shows **Connected to Claude** |
| Sidebar | **New project…**, **Add folders…**, **Sort sessions** with a count (only while some session belongs to no project), the **Projects** group, and an update button at the bottom while a new version is available |
| Middle | The project's terminal, or a placeholder that says why there is none and what you can do |
| Right panel | **Connected to Claude**: the **Session** card, **Ideas**, the documentation card, and the **Plugins**, **Skills** and **Rules** sections. 320 points wide by default, 260 to 480 when you drag it |

A row in the project list shows the project's state with an icon and a tooltip: a spinner while Claude works, a blue
dot while it waits for you, a pause icon when the session is paused, a laptop when the session runs on another
computer, a warning triangle when the folder is missing. A row is dimmed when nothing happens in it. A project on a
provider other than Claude shows the provider's name. A project split into subprojects is a row you can fold; folded,
it shows the most urgent state inside it (waiting, then working, then paused).

Right-click a row for its commands. The same commands are in the … menu, the **File** menu and the search window, and
they apply to the project you right-clicked.

The **Plugins**, **Skills** and **Rules** sections list what Claude Code loads for the project, in two groups:
**In this project** and **All projects**. Pult reads them from disk every time the panel is drawn:

| Section | Read from |
|---|---|
| Plugins | `enabledPlugins` in the project's `.claude/settings.json` and `.claude/settings.local.json`, and in `~/.claude/settings.json` |
| Skills | Folders with a `SKILL.md` in the project's `.claude/skills/` and in `~/.claude/skills/` |
| Rules | The project's `CLAUDE.md`, `CLAUDE.local.md`, `.claude/CLAUDE.md` and `.claude/rules/**/*.md`; `~/.claude/CLAUDE.md` and `~/.claude/rules/**/*.md` |

An item the project enables itself and that is also enabled for all projects is shown once, under the project.

### The search window

⌘K opens a search window with two groups. **Projects** lists every project with its path. **Commands** lists
**New project…**, **Settings…**, a switch to each other model provider for the current project (Claude, GLM,
MiniMax, DeepSeek, Bedrock), **Models:
settings…**, renaming, **Add folders…**, **All sessions…**, splitting or adding a subproject, cloning, pause or
continue, restart, **Pause all except current**, the sidebar and panel toggles, the three app themes and the other
terminal theme. Commands that act on the current project carry its name, for example “Pause “Notes””. Typing filters
the list; the arrows move through it.

### How Pult learns what the sessions do

Two loops run in the background, so the window never waits for them:

- Every second Pult reads Claude Code's live registry, the files `~/.claude/sessions/<pid>.json`. Each running
  `claude` process writes there which session it runs and whether it is busy, waiting or idle. No process is
  started for this.
- Every 15 seconds (45 when macOS is short of memory) Pult also measures the memory of the session processes,
  takes in projects and sessions that arrived from other computers, and updates the rest of the state.

A session's terminal also hears the program directly: Claude Code reports its state over the terminal, and that
report wins over the registry while the terminal is open. See [Sessions](sessions.md).

### Interface language and theme

The interface is in Russian or English. By default it follows macOS: Russian when the first preferred language is
Russian, English otherwise. **Settings → General → Language** pins either one, and the window, the menus and the
components redraw at once.

Every interface string lives in one file, `locales/app.yml`. Each key has an `en` and a `ru` text, grouped by the
part of the program that uses it. Texts with numbers have `one`, `few` and `many` forms. A test fails when a key lacks
one of the languages or when the code asks for a key that does not exist.

The app theme is **System**, **Light** or **Dark**; **System** follows the macOS appearance. The terminal has a theme
of its own (see [The terminal](terminal.md)). Pult remembers the window's position and size, and reopens it there if
it still fits on one of your screens.

## Why it is this way

- **Sessions live in the window's terminals.** Closing the main window would stop them, so while sessions run the red
  button and ⌘W hide Pult instead. The Dock icon brings the window back; ⌘Q quits.
- **Files instead of processes for status.** Asking Claude Code for its list of sessions means starting a process each
  time, which is slow when memory is short. The registry files can be read every second at no cost.
- **One place for every command.** The context menu, the … menu, the **File** menu and the search window offer the same
  commands, so you can work from whichever is nearest.

## Limits

- The interface has two languages, Russian and English.
- What the **Connected to Claude** panel shows is what Pult finds on disk. It does not ask Claude Code which plugins,
  skills or rules it actually loaded.
- The search window finds projects and commands, not text inside sessions. To find a session, use
  [All sessions](session-list-and-cleanup.md).
