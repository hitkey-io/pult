---
title: Set up language servers
kind: how-to
summary: Install a language server for Claude Code sessions from Settings → Languages, and remove it again.
covers:
  - src/lsp.rs
---

# Set up language servers

Use this when you want Claude Code sessions to understand code through a language server (definitions, references,
errors) instead of searching text.

## Before you start

**Install** puts four things in place for a language:

1. the server;
2. a link to it in `~/.local/bin`, if the login shell does not find it already;
3. Claude Code's `<plugin>@claude-plugins-official` plugin, installed or turned on in user scope;
4. a rule, `~/.claude/rules/pult-lsp-<language>.md`, that tells sessions to use the server for that language's files.

The language's own tool must be on your login `PATH`:

| Language | Server | Plugin | Installed with | Files the rule covers |
|----------|--------|--------|----------------|-----------------------|
| Go | `gopls` | `gopls-lsp` | `go install golang.org/x/tools/gopls@latest` | `*.go`, `go.mod` |
| Swift | `sourcekit-lsp` | `swift-lsp` | Xcode or its Command Line Tools | `*.swift`, `Package.swift` |
| Rust | `rust-analyzer` | `rust-analyzer-lsp` | `rustup component add rust-analyzer` | `*.rs`, `Cargo.toml` |
| TypeScript, JavaScript | `typescript-language-server` | `typescript-lsp` | `npm install -g typescript typescript-language-server` | `*.ts`, `*.tsx`, `*.js`, `*.jsx`, `*.mts`, `*.cts` |
| Python | `pyright-langserver` | `pyright-lsp` | `npm install -g pyright` | `*.py`, `*.pyi` |
| C, C++ | `clangd` | `clangd-lsp` | Xcode or its Command Line Tools | `*.c`, `*.h`, `*.cc`, `*.cpp`, `*.cxx`, `*.hpp`, `*.m`, `*.mm` |

A server that is already installed is used as it is. Claude Code itself must be installed: Pult runs `claude plugin`
for the plugin step.

## Steps

1. Open Settings with ⌘, and choose **Languages**.
2. Wait until the row of your language stops saying **Checking…**.
3. Press **Install** in that row.

The row shows each step as it runs: "Installing <server>…", "Making the server visible to sessions…", "Turning on the
<plugin> plugin…", "Writing the rule…". A step that is already done passes at once, so **Retry** starts from the first
step.

When all steps are done, Pult restarts the running sessions of its projects so they load the plugin and the rule:
ready sessions at once, sessions in the middle of a turn when the turn ends. Sessions started outside Pult are not
restarted.

## Check the result

The row says **Ready · <server>, plugin and rule are on**, and a notification says "<language> is ready." with the
number of sessions restarting.

## If it does not work

| What the row says | What to do |
|-------------------|------------|
| <tool> isn’t found. Install it and press “Retry”. | Install `go`, `rustup` or `npm`, then press **Retry**. |
| Xcode’s Command Line Tools are missing… | Pult opened Apple's installer. Finish it and press **Retry**. |
| Installing <server> failed: <line> | The install command failed; its last line of output is shown. Fix the cause and press **Retry**. |
| <server> was installed but isn’t found. | Press **Retry**. |
| Claude Code didn’t turn on <plugin>. | Check that `claude` works in a terminal, then press **Retry**. |
| <server> is installed, but sessions don’t see it | The server is outside the login `PATH`. Press **Install** to add the link. |
| The plugin is on, but <server> isn’t found — sessions report “couldn’t start” | Press **Install** to put the server in place. |
| <server> is installed · the plugin is off / no rule | Press **Install** to finish the missing steps. |

Pult never replaces a file of your own in `~/.local/bin`; if one with the server's name is there and is not a link,
the step fails and says so.

## Remove a language

1. In Settings → **Languages**, press **Remove…** in the language's row.
2. Read what the window says will be removed, and press **Remove**.

Pult uninstalls the plugin, deletes the rule and its link, and uninstalls the server from where the language's
installer put it (`npm uninstall -g`, `rustup component remove`, or the `gopls` file in `$(go env GOPATH)/bin`). The
server stays when it is part of Xcode, or when the copy sessions use was installed by something else, such as
Homebrew; the window says so before you agree. Running sessions restart as after an install.

## Plugin offers in sessions

Pult turns off Claude Code's own offers of plugins before every session it starts. It sets `lspRecommendationDisabled`
and `claudeCodeHints.disabled` to `true` in `~/.claude.json` and changes nothing else in that file. So a session never
stops with a dialog about a plugin: a language is either set up here or off.
