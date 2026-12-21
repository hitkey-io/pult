# Pult

A macOS and Linux desktop app for people who keep several projects going in Claude Code at once: one window, one session per project, all of them running side by side.

Each project in the sidebar has its own pinned Claude Code session in its own terminal. Pult keeps the sessions
running, remembers them across restarts, can split a project into parallel subprojects that know about each other,
and can carry sessions and uncommitted code to your other computers.

## Install

Download the latest `Pult-<version>.dmg` from
[GitHub Releases](https://github.com/hitkey-io/pult/releases), open it and drag Pult into Applications.
Pult updates itself after that.

On Linux, download the package for your processor from the same page: `pult_<version>_<arch>.deb` for Debian and Ubuntu
(`sudo apt install ./pult_<version>_<arch>.deb`), or `pult-<version>-<arch>.tar.gz` for other distributions. What is
different there is in [Pult on Linux](docs/explanation/linux.md).

Pult needs [Claude Code](https://code.claude.com) installed for your user.

## Quick start

1. Open Pult. On the first launch it asks for the main folder that holds your projects.
2. Add a project: **File → Add folders…** (⌘O) for folders in the main folder, or **Other folder…** for any folder.
3. Select the project. Pult starts its Claude Code session in the terminal on the right.
4. Press ⌘K for the command palette and ⌘, for Settings.

To build from source:

```sh
./scripts/bundle.sh && open target/debug/Pult.app   # macOS
cargo run                                           # Linux
```

## Documentation

- [Documentation index](docs/README.md)
- [How Pult fits together](docs/explanation/architecture.md)
- [Sessions](docs/explanation/sessions.md)
- [Sync between computers](docs/explanation/sync.md)
- [Settings](docs/reference/settings.md)
- [Keyboard shortcuts](docs/reference/keyboard-shortcuts.md)
- [Changelog](CHANGELOG.md)

## License

No license has been published for this repository yet. All rights are reserved by the authors.
