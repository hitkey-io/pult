<!-- This index is generated from the front matter of the pages. -->

# Documentation

## How-to guides

- [Build and release Pult](how-to/build-and-release.md) — Build Pult.app from source, make a signed and notarized installer, and publish it as an update.
- [Connect another computer](how-to/connect-another-computer.md) — Run the pult-syncd sync server and connect each of your computers to it from Settings.
- [Set up language servers](how-to/set-up-language-servers.md) — Install a language server for Claude Code sessions from Settings → Languages, and remove it again.
- [Use another model provider](how-to/use-another-model-provider.md) — Connect GLM, MiniMax, DeepSeek or Amazon Bedrock in Settings → Models and switch a project's sessions to it.

## Reference

- [Command line](reference/command-line.md) — Every `pult <subcommand>` that runs without a window, with its arguments and exit codes.
- [Data files](reference/data-files.md) — Every file Pult keeps in its data folder, and every file it reads or writes under ~/.claude.
- [Keyboard shortcuts and menus](reference/keyboard-shortcuts.md) — Every keyboard shortcut Pult binds and every item of its macOS menus.
- [Settings](reference/settings.md) — Every page and item of the Settings window, in the order Pult shows them.

## Explanation

- [All sessions, sorting and the Trash](explanation/session-list-and-cleanup.md) — How Pult lists every Claude Code conversation on the computer, sorts the ones that belong to no project, deletes sessions safely and takes over a session open in another window.
- [Documentation mode](explanation/documentation-mode.md) — How Pult makes sessions document every code change in a repository, or record why a change needs no documentation.
- [How Pult is put together](explanation/architecture.md) — The main window, the project list, the right panel and the search window, and how they fit around the sessions Pult runs.
- [How Pult updates itself](explanation/updates.md) — Where Pult learns about a new version, what it checks before installing, and how the swap happens.
- [Memory and background priority](explanation/memory.md) — How Pult keeps the sessions it runs from slowing down the computer, pauses one when memory runs out and empties build caches when the disk is nearly full.
- [Model providers and Fuck Claude](explanation/models.md) — How each project's sessions talk to Claude, GLM, MiniMax, DeepSeek or Amazon Bedrock, and how the optional Fuck Claude program replaces Claude Code.
- [Network connections and certificates](explanation/network-connections.md) — How Pult makes HTTPS requests, why macOS checks the certificates, and what happens when a certificate is not trusted.
- [Parallel sessions and the ideas file](explanation/parallel-sessions.md) — How the sessions of one split project learn about each other through Pult's journal, and how every session learns about the project's ideas file.
- [Projects and folders](explanation/projects-and-folders.md) — What a project is in Pult, the main folder, subprojects, names in Pult, and how a folder moves together with everything Claude Code remembers about it.
- [Pult on Linux](explanation/linux.md) — What Pult does differently on Linux — packages, windows, processes and memory, the Trash and updates.
- [Sessions](explanation/sessions.md) — How Pult runs each project's Claude Code session in its own terminal, how it knows what the session is doing, and what pause, continue, restart and quitting do.
- [Sync between computers](explanation/sync.md) — How sessions, their code, projects and "where a session runs" travel between your computers through a sync server.
- [The terminal](explanation/terminal.md) — How the built-in terminal runs each project's session, how it handles the keyboard, the mouse, links and the clipboard, and what it looks like.
