---
title: The terminal
kind: explanation
summary: How the built-in terminal runs each project's session, how it handles the keyboard, the mouse, links and the clipboard, and what it looks like.
covers:
  - src/terminal.rs
---

# The terminal

Each project's session runs in a terminal built into Pult. This page explains how that terminal works, how it sends
keys and mouse events to Claude Code, what it does with links, the clipboard and dropped files, and how it looks. What
the terminal runs is decided elsewhere; see [Sessions](sessions.md). Its shortcuts are listed in
[Keyboard shortcuts](../reference/keyboard-shortcuts.md).

## How it works

### One terminal per project

Every project has its own terminal: a pseudo-terminal with the `alacritty_terminal` emulator behind it, keeping 10 000
lines of history. Switching to another project shows that project's terminal; the processes of the others keep
running. The terminal reports itself as `xterm-256color` with true colour, and sets `LANG=en_US.UTF-8` when Pult has
no language of its own, which is the case when it is opened from the Finder.

When Pult closes a terminal (pause, restart, quit), the program gets SIGHUP. The terminal keeps reading its output
until it exits, so a program in the middle of writing can finish; after 10 seconds it gets SIGKILL. When the program
exits by itself, the terminal says “[Disconnected from the Claude session — press Enter to reconnect]”, and Enter
starts the same command again.

Between the program and the emulator, Pult listens for the state reports Claude Code sends about itself and takes
them out of the output; see [Sessions](sessions.md).

### Keyboard

Keys are sent the way iTerm2 sends them, as xterm sequences.

| Key | Sent |
|---|---|
| Enter | CR |
| Shift+Enter, Option+Enter | A new line in Claude Code: `CSI 13;<mods>u` when the program turned on the kitty keyboard protocol, otherwise ESC CR |
| Ctrl+Enter | `CSI 13;5u`. Claude Code reads it as “send the queued message now” |
| Option + a Latin letter or digit | ESC and the key (Meta), as iTerm2's “Option key: Esc+”. Claude Code's Option+P (model) and Option+T (thinking) need this |
| Option + other keys | The character macOS types |
| Tab, Shift+Tab | Sent to the program, not used to move focus in the window |
| Ctrl + a letter | The control character |
| Arrows, Home, End, Page Up/Down, F1–F12 | xterm sequences, with modifiers |

Typing scrolls the terminal back to the bottom and clears the selection.

Pult does not let three commands through: when the input line holds `/clear`, `/reset` or `/new` and you press Enter,
nothing is sent and a notice says the command is turned off in Pult. Each project keeps one pinned session; `/compact`
frees context.

### Mouse and selection

When the program asks for the mouse (Claude Code in its full-screen view does), clicks, drags and the wheel go to the
program, and the program selects and copies itself. Hold Option to select with the terminal instead.

Otherwise the terminal selects: drag for characters, double-click for a word, triple-click for a line. The selection is
copied to the clipboard when you release the button, as in iTerm2. ⌘C copies it too. A click without dragging leaves
the clipboard alone.

The wheel scrolls the history. In full-screen programs that use the alternate screen (vim, less) it sends the arrow
keys instead.

### Links

Hold ⌘ and a link under the pointer is underlined and the pointer becomes a hand. ⌘-click opens it in your browser;
the click is not passed to the program. A link is either one the program marked (Claude Code marks its links) or an
address in the text starting with `http://`, `https://` or `file://`, also when it wraps onto the next line.

### Paste and dropped files

⌘V and **Edit → Paste** paste the clipboard's text, wrapped as a bracketed paste when the program asks for it.
Dropping files from the Finder pastes their paths, separated by spaces, with special characters escaped by `\`.
Claude Code turns the path of an image into an attachment.

A program may write to the clipboard. A request to read the clipboard is never answered: any output shown in the
terminal could make that request, and the clipboard may hold a password.

### Look and size

The terminal has two themes, set in **Settings → General → Terminal theme** or from the search window:

| Theme | Based on |
|---|---|
| Dark | iTerm2's Default profile: background `#15191F`, text `#DCDCDC`, white cursor |
| Light | macOS Terminal's Basic profile: white background, black text, grey cursor |

Bold text in one of the eight normal colours is drawn in its bright variant. The font is Monaco at 22 points. ⌘+ and
⌘− change the size by one point, ⌘0 goes back to 22, and a trackpad pinch zooms smoothly; the size stays between 9
and 72 and is remembered. The terminal's colours do not follow the app theme. The empty-state messages shown in place
of a terminal use the terminal's colours too.

The terminal fits its grid to its area on every change of the window, the divider or the panel, as iTerm2 does.

**Clear terminal screen** erases the history and the screen and asks the program to redraw itself.

## Why it is this way

- **As iTerm2.** Claude Code is tuned for real terminals. Sending the same keys and mouse reports as iTerm2 keeps its
  shortcuts, its selection and its full-screen view working.
- **The terminal reads a closing program to the end.** A program that writes while Pult closes it would otherwise
  block on a full buffer and never handle the hang-up signal.
- **No clipboard reading.** Copying out of the terminal is useful; letting printed output read the clipboard is a risk
  with no benefit here.
- **Its own colours.** The terminal shows content, not part of the app's frame, so it keeps a terminal's look in
  either app theme.

## Limits

- The terminal reads text only from key presses. It has no text input handler, so text that macOS inserts by other
  means, such as dictation, does not reach it.
- There are no tabs: one terminal per project.
