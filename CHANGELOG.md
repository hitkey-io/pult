# Changelog

All notable changes to Pult are listed here, newest first. The format follows
[Keep a Changelog](https://keepachangelog.com), and versions follow [Semantic Versioning](https://semver.org).

## [Unreleased]

## [0.12.3] - 2026-12-26

### Fixed

- Moving a project from Claude to MiniMax or DeepSeek no longer shows its context as full and compacts it: their sessions compact at one million tokens, like Claude's and GLM's, not at 512K and 768K.
- The effort you set with `/effort` or in Claude Code's settings stays in MiniMax and DeepSeek sessions; Pult no longer forces the maximum.

## [0.12.2] - 2026-12-20

### Changed

- Bedrock's models the company's account can't use (no payment method in AWS Marketplace, not available for the account, Anthropic's form not filled in) are greyed out in the Models menus, last and marked "closed in AWS". Pult tries every model with the key when it is saved and once a day.

## [0.12.1] - 2026-12-20

### Changed

- The session panel's Models menu lists Bedrock's models by name, such as "Kimi K3.1 (Bedrock)", so you pick the model there instead of in Settings; the menu has a search field.

## [0.12.0] - 2026-12-20

### Added

- Bedrock's other models: GLM, Kimi, Qwen, MiniMax, Devstral, Grok, GPT and the rest that AWS serves for your key. Pult runs them through a local address on your computer that translates between Claude Code and AWS, so they work even while the company's Claude models are closed, and through Fuck Claude too.
- Bedrock's model menu has two sections, Claude and other models; the light model is always of the same kind as the main one.

## [0.11.0] - 2026-12-20

### Added

- Amazon Bedrock joins Claude, GLM, MiniMax and DeepSeek: Claude through your company's AWS account. In Settings → Models choose the region and paste a Bedrock API key; Pult checks it and loads the Claude models AWS offers for it.
- Bedrock's main and light models are chosen from that list (Claude Sonnet 5 and Claude Haiku 5.5 by default). A model is checked when you choose it, and the row says when AWS lists it but your account can't use it.
- A warning in Settings → Models when your shell sets `CLAUDE_CODE_USE_BEDROCK` or `AWS_BEARER_TOKEN_BEDROCK`, which would send every project to Bedrock.

### Changed

- A Bedrock project's sessions run through Claude Code even when Fuck Claude is on, because Fuck Claude doesn't work with Bedrock; the session panel says so.

## [0.10.2] - 2026-12-17

### Fixed

- Fuck Claude builds and Pult updates download on a Mac whose security software inspects HTTPS with its own trusted root certificate: macOS now checks certificates instead of a list built into Pult. A certificate macOS doesn't trust is still refused, and the window now says so instead of "the download broke off".

### Added

- `network.log` in Pult's data folder records why a download failed.

## [0.10.1] - 2026-12-15

### Changed

- The Models row in the session panel is a menu with the current provider, so all four fit.
- API keys in Settings → Models are saved with Enter or the Save button that appears next to the field; Esc puts the saved key back.

## [0.10.0] - 2026-12-15

### Added

- Settings → Models → DeepSeek: paste an API key from the DeepSeek Platform; Pult checks it against your balance and says so if the account is empty.
- DeepSeek joins Claude, GLM and MiniMax: a project can run its sessions on deepseek-flash, chosen in its Models row or with ⌘K.

## [0.9.0] - 2026-12-14

### Added

- "Rename in Pult…" gives a project its own name in Pult; the folder and its sessions stay as they are, and the name goes to your other computers.
- A project can live in any folder: Add folders has "Other folder…", and "Locate folder…" takes a folder anywhere on the computer; Pult only remembers where it is, nothing is moved.

### Changed

- A project from another computer whose folder isn't here is no longer given an empty folder: it asks — "Create in the main folder" or "Locate folder…".
- A project outside the main folder stays on this computer; projects in the main folder sync as before.

## [0.8.4] - 2026-12-13

### Added

- Pult looks after its sessions' memory: idle sessions and everything they started run in the background, while the open project and sessions at work keep their priority; only Pult's own sessions are touched.
- When memory runs out, the largest idle session is paused — the conversation is kept and Continue picks it up; never the open project, a session at work or a project marked important.
- Settings → Memory: switch it on or off, choose the threshold, pause when short, empty caches when the disk is nearly full; the session panel shows each session's memory.

### Fixed

- A session no longer stops taking input after a pult command run inside it: the shell Pult reads the environment from no longer takes the session's terminal.

## [0.8.3] - 2026-12-06

### Added

- The session panel shows a subproject's neighbours as one row, "Neighbours: 2 sessions · 1 working"; hovering it shows who they are, what they do and which files they changed in the last two hours.

### Changed

- The Documentation card lists the repositories under the mode first; the others are folded into "Without the mode: N", each with a quiet "Switch on…"; "Add repository…" is a + in the card's header.

## [0.8.2] - 2026-12-05

### Changed

- A Fuck Claude build older than 2.1.332-159 is not started: its sessions run through Claude Code, and Settings → Fuck Claude says so and offers "Update".

### Removed

- Fuck Claude has a single mode: Pult starts sessions through fclaude without a flag, as its build 2.1.332-159 does; the "Normal | Fuckmode" switch, the palette commands of the mode and its notifications are gone.

## [0.8.1] - 2026-12-05

### Changed

- MiniMax: a key is checked with a trial request, so a key that has nothing to pay with — a standard platform key instead of an M Plan one — is reported in Settings instead of failing in the session with “insufficient balance”.
- Settings → Models has a link to the page with the M Plan key (Plan Details).

## [0.8.0] - 2026-12-05

### Added

- MiniMax models for a project: connect an M Plan key in Settings → Models, then pick MiniMax in the project's session panel or with ⌘K.

### Changed

- The session panel's Models switch works from the keyboard too.

## [0.7.4] - 2026-12-05

### Fixed

- The Folders page of Settings has its name back (it showed "settings.folders").

## [0.7.3] - 2026-12-03

### Changed

- The "No project" count and the sidebar badge show how many folders wait in the list, not how many sessions are inside them.

## [0.7.2] - 2026-12-03

### Changed

- A pinned session, one kept among a project's previous sessions (on any computer) and a running one can't be deleted, from any window.
- If the Trash refuses, nothing is deleted: every file stays in its place.
- Every deletion is written to a journal in Pult's data folder.

### Fixed

- Pult never deletes sessions by itself: automatic cleaning of service sessions is removed, and deletions made on another computer no longer delete anything here.
- A pinned session whose conversation was deleted is no longer started again as an empty one.

## [0.7.1] - 2026-12-03

### Added

- "No project | All" is a button group you can switch with the keyboard.

### Changed

- The Sessions window is simpler: every row looks the same, with the number of sessions and the date on the right.
- No search when sorting sessions; inside a folder a path line takes you back.
- Right-click a row for its commands; Delete removes the selected folder or session.

## [0.7.0] - 2026-12-03

### Added

- Sort sessions: sessions that belong to no project wait in the sidebar, grouped by folder — make a project of them, put them into a project, or delete them.
- A session open in another window can be continued here: Pult closes it there and opens it in its own terminal.

### Changed

- Sessions that ran in a project's folder join its previous sessions by themselves.
- Service sessions (runs from scripts, empty ones, temporary folders) are cleaned apart, and once a day by themselves if you keep it on.
- Deleted sessions go to the Trash and are deleted on your other computers too.

## [0.6.2] - 2026-12-03

### Fixed

- A session stays the project's one session: the left arrow in Claude Code no longer moves it to the background under another id.
- Sessions that never got a message are no longer listed among the folder's sessions.

## [0.6.1] - 2026-12-02

### Added

- Terminal theme in Settings → General and in the palette: dark as iTerm2, or light as macOS Terminal (white canvas, black text); fonts stay the same.

## [0.6.0] - 2026-12-01

### Added

- All sessions (⇧⌘O): every Claude Code conversation on this computer with its title and last message, grouped by day, with search.

### Changed

- Any session becomes a project in its own folder, wherever it lies, or a subproject of the project it worked in.
- A session Pult unpins because it can't start stays among the project's previous sessions and comes back in one click.
- Conversations rewritten by other tools are recognized; one without messages resumes under its id.

## [0.5.2] - 2026-11-30

### Changed

- Ctrl+Enter sends a queued message to Claude Code right away.
- Turning Fuck Claude on or off and switching its mode restart sessions at once, even in the middle of a turn; Pult then continues the cut-off turn.

## [0.5.1] - 2026-11-29

### Fixed

- The "Run sessions through Fuck Claude" switch in Settings turns on and off again.

## [0.5.0] - 2026-11-29

### Added

- Turning it on or off, switching the mode and installing a new build restart the running sessions; a session in the middle of a turn restarts after its reply.
- The command palette turns Fuckmode on and off and opens the Fuck Claude settings.
- Pult tells you when a new Fuck Claude build is available.

### Changed

- Settings → Fuck Claude: install an experimental build of Claude Code and run every session through it, in the normal mode or in Fuckmode.

## [0.4.1] - 2026-11-29

### Changed

- Documentation mode belongs to a repository now: turn it on once and every Pult session that changes that repository keeps its docs/ up to date, on every computer.
- The Documentation card lists the repositories the session changed; the check before a commit and turning the mode off are in the "…" menu of a row.
- Documentation debt moves to another computer together with the session's code.

### Fixed

- Settings → Models no longer has a submenu in the sidebar.

## [0.4.0] - 2026-11-29

### Added

- Documentation mode: turn it on for a project and its repositories, and changes of the code have to reach docs/ or get a written reason; what slips through is shown as debt.
- Optional check before a commit, for changes made outside Pult.
- One documentation standard: how-to, reference, explanation and tutorials, a short README, pages tied to the code they describe.

### Fixed

- Sessions no longer stop to offer plugins: languages are switched on in Settings → Languages.

## [0.3.4] - 2026-11-28

### Fixed

- Settings → General shows whether programs in sessions may record the screen; "Open Settings…" opens the right page and shows Pult in Finder to drag into the list (macOS no longer adds apps there by itself).
- Pult no longer asks for screen recording at every launch.

## [0.3.3] - 2026-11-28

### Added

- Programs in sessions can ask macOS for the camera, microphone, contacts, calendars, location, photos and AppleScript: Pult now declares them as a terminal does, and macOS shows its request instead of refusing silently.

## [0.3.2] - 2026-11-28

### Changed

- Switching a running session between Claude and GLM restarts it again instead of leaving it paused.

### Fixed

- The installer build no longer registers extra copies of Pult with macOS, so Privacy settings list the installed one.
- The Models row of the Session panel lines up with the other rows.

## [0.3.1] - 2026-11-28

### Added

- Settings → Models only connects GLM: Claude is always there, GLM is added with its key and can be disconnected; new projects use Claude.

### Changed

- A session moved from GLM to Claude (or back) answers with the project's models, not the ones of its last reply.
- Pult asks macOS for screen recording at launch, so it is already listed in Settings → Privacy → Screen Recording: only the switch is left to turn on.

### Fixed

- Sessions keep Claude Code's fullscreen view: the input line and the status no longer jump up and down.

### Removed

- Models are chosen per project in the Session panel (Claude or GLM); the title bar chip and the "all projects" switch are gone.

## [0.3.0] - 2026-11-28

### Added

- Sessions now run inside Pult, in each project's terminal, instead of in the background under Claude Code. macOS permissions (files, App Management and others) are granted to Pult, not to a new Claude Code binary after every Claude update.

### Changed

- Pult remembers which sessions were running: after it quits, crashes or updates, it starts them again with the same conversation, and a turn that was cut off is continued by itself.
- Quitting or updating while sessions are answering asks first: quit now, or quit when they are done.
- On the first launch the background sessions of earlier versions move into Pult; the conversations stay as they are.

## [0.2.5] - 2026-11-28

### Fixed

- Settings → Languages: the automatic session restart after installing or removing a language no longer fails with “Couldn’t start the session” or leaves a stray copy of the session behind.

## [0.2.4] - 2026-11-28

### Changed

- Settings → Languages: after “Install” or “Remove…” the running sessions of your projects restart on their own so they pick the change up at once — idle ones right away, busy ones as soon as their turn ends. The conversation goes on.

## [0.2.3] - 2026-11-28

### Changed

- Settings → Languages: “Remove…” now takes away everything “Install” put in place — the Claude Code plugin, the rule, the link and the server. A server that is part of Xcode or was installed by something else stays, and the window says so before you agree.

## [0.2.2] - 2026-11-28

### Fixed

- Settings → Languages: the Claude Code plugin is now installed when it is missing. For a language whose plugin was not installed yet, “Install” used to stop with “didn’t turn on”.

## [0.2.1] - 2026-11-28

### Added

- Settings → Languages: one button per language installs its language server, makes it visible to every session, turns on the Claude Code plugin and adds a rule that tells sessions to use it. Go, Swift, Rust, TypeScript and JavaScript, Python, C and C++.

## [0.2.0] - 2026-11-28

### Added

- Each project now has its own models: Claude or GLM. Switch one from the chip in the title bar or the project menu; Settings → Models moves every project at once.
- After an update the Dock and Finder show the new app icon right away.

## [0.1.8] - 2026-11-28

### Added

- New app icon: a neon green robot on black.

## [0.1.7] - 2026-11-27

### Changed

- Claude Code sessions now know about the project's ideas file, also after resume and compaction, and read it through Pult's own MCP server (ideas_outline, ideas_read).

## [0.1.6] - 2026-11-27

### Added

- New Ideas block in the right panel: a quick read-only look at the project's .pult/ideas.md, or create it.

## [0.1.5] - 2026-11-27

### Added

- Each project can keep a .pult folder (notes, bookmarks) that travels with its sessions to your other computers and stays out of git.

## [0.1.4] - 2026-11-27

### Added

- New "Restart Session" command in the project menu, the File menu and the command palette.

### Changed

- Option with a letter now works as Meta in the terminal, so Claude Code shortcuts such as Option+P (choose the model) work.

## [0.1.3] - 2026-11-26

### Changed

- The state of the open project (working, waiting, ready) now comes from Claude Code itself, so it changes at once.

## [0.1.2] - 2026-11-26

### Added

- Clone a subproject: a new subproject starts from a copy of its conversation and goes on separately.

## [0.1.1] - 2026-11-26

### Added

- While Pult has no projects, Settings → Folders can switch the main folder without moving it.

### Changed

- On first launch Pult asks which folder holds your projects; any folder on the computer will do.

## [0.1.0] - 2026-11-26

### Added

- First public release.
