---
title: Pult on Linux
kind: explanation
summary: What Pult does differently on Linux — packages, windows, processes and memory, the Trash and updates.
covers:
  - src/linux.rs
  - assets/linux/**
---

# Pult on Linux

Pult on Linux is the same program as on macOS. The other pages describe macOS; this page lists what is different.
For the shortcuts, see [Keyboard shortcuts and menus](../reference/keyboard-shortcuts.md).

## How it works

| Part | On Linux |
|---|---|
| Data folder | `~/.local/share/pult/` (`$XDG_DATA_HOME/pult`) instead of `~/Library/Application Support/pult/` |
| Display | Wayland or X11, drawn with Vulkan |
| Closing the main window | Quits Pult, with the same question while sessions are answering. There is no Dock to bring a hidden window back from |
| Menu bar | None. The commands are in the … menu, the right-click menus, the search window and Settings |
| Terminal font | DejaVu Sans Mono, or another monospaced font the system has |
| Login environment | Read from your own shell (`$SHELL`), started once as a login and interactive shell |
| Session memory | Memory only the process holds, in RAM and in swap (`RssAnon` and `VmSwap` in `/proc`) |
| Free memory | `MemAvailable` as a share of `MemTotal`. Under 4% counts as a critical shortage, under 8% as a warning |
| Idle sessions | Only their disk access goes to the background |
| Caches | Emptied under 5 GB of free disk space (15 GB on macOS); also `~/.cache/go-build` and `~/.cache/pip` |
| Deleted sessions | Go to the desktop's Trash, `~/.local/share/Trash` |
| Language servers | **Install** also puts in what is missing (Go, rustup, npm, clangd) with apt, dnf or pacman; the system asks for the password. npm packages go to `~/.local` when npm's own folder belongs to the system. sourcekit-lsp has to be installed by hand |

### Updates

Pult reads `https://pult.hitkey.io/latest-linux.json` on the same schedule as on macOS. When a newer version is there,
**Open download page** opens its GitHub release; you install the package yourself and restart Pult.

## Why it is this way

- **Idle sessions keep their CPU priority.** Without extra rights a Linux program can lower a process's CPU priority
  but not raise it back, and a session must get its speed back the moment its turn starts. Disk priority can be raised
  back.
- **Pult doesn't replace itself.** A package belongs to the system's package manager. On macOS Pult checks the
  signature of the developer team before a swap; Linux packages have no such signature.

## Limits

- Fuck Claude has no published Linux build, so its settings are hidden.
- macOS's screen recording permission has no counterpart, so its row in Settings → General is hidden.
