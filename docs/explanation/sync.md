---
title: Sync between computers
kind: explanation
summary: How sessions, their code, projects and "where a session runs" travel between your computers through a sync server.
covers:
  - src/sync.rs
  - src/code.rs
  - src/presence.rs
  - src/takeover.rs
  - server/**
---

# Sync between computers

This page explains what Pult sends to a sync server, how another computer receives it, how a session moves from one
computer to another with its code, and what keeps two computers from running the same session at once. To set up a
server and connect a computer, see [Connect another computer](../how-to/connect-another-computer.md).

## How it works

### What goes to the server

Sync starts once this computer is connected (Settings → Sync). From then on Pult keeps a copy of every Claude Code
session on the server:

- the transcript `<id>.jsonl`;
- the session folder next to it (subagent logs, saved tool results, the title);
- the project memory (`memory/`);
- file snapshots in `~/.claude/file-history/<id>`;
- the `.pult` folder of each Pult project (notes, the ideas file);
- Pult's own files: the projects snapshot of this computer, the documentation mode list, and code snapshots.

Claude Code settings and its background-session records stay on each computer. Sessions that are deleted, and service
sessions (`claude -p`, sessions in temporary folders), are not sent.

### Places instead of paths

A file on the server is named by a *place* and a path inside it, never by a path on disk. A place is the Claude Code
data folder (`~/.claude/projects/<path with "-">`) without the part that differs between computers:

| Place | Meaning |
|-------|---------|
| `root:<rest>` | A folder inside Pult's main folder |
| `home:<rest>` | A folder inside the home folder |
| `abs:<name>` | Anything else, kept as is |
| `history:` | File snapshots |
| `pult:` | Pult's own files: projects snapshots, code snapshots, `.pult` folders |

Because of this, the main folder can have a different name and location on each computer. A data folder name is
ambiguous (`/a-b` and `/a/b` give the same name), so Pult reads the working folder recorded at the start of a
transcript to decide where the folder belongs.

### Sending

A transcript is only ever appended to. Pult sends only the bytes after what the server already accepted, compressed
with zstd, in chunks of up to 4 MB. The server accepts a chunk only at exactly its current end, so a retry can never
add the same bytes twice. When the server's end differs, it answers with its own end and Pult continues from there.

If the transcript was rewritten on this computer (the server's last 4 KB no longer match the file), Pult sends it again
from the start as a new *generation*. The server keeps the old one. A mismatch at an end that another computer wrote
means this copy is old; it is not sent, and receiving extends it instead.

Other files are sent whole when their size or time changes. Files larger than 24 MB are not sent; Settings and
`pult sync status` count them.

Sending runs on six connections at once. Small files and large ones are taken from both ends of the queue, so a fresh
turn goes out quickly while a large transcript does not start last.

What starts a send:

- Claude Code hooks after `UserPromptSubmit`, `Stop`, `SubagentStop`, `PreCompact` and `SessionEnd`. The hook hands
  the work to a background `pult sync push --transcript … --cwd …` and returns at once.
- Pult itself: every minute it sends the projects snapshot and receives; every five minutes it walks everything.
- Settings → Sync → **Send now**.

The cache of what the server accepted lives in `sync-state.json`. If it is lost, Pult asks the server what it has and
continues without sending everything again.

### Receiving

Every minute Pult asks the server for files changed since the last time (once an hour, for the full list) and places
each file where this computer keeps it. The rules make sure an old copy never replaces a newer one:

- A transcript that is not here is taken whole, unless it was here before and you deleted it.
- A shorter transcript here is appended to, but only after the last 4 KB here match the same bytes on the server.
  If they differ, the file is left alone and counted as a conflict.
- An existing transcript is never replaced as a whole.
- Another file is replaced only if it was not changed here since the last sync.
- A session deleted on this or another computer is not received again, unless one of your projects keeps it.

Pult also turns off Claude Code's automatic deletion of old transcripts: it sets `cleanupPeriodDays` to 36500 in
`~/.claude/settings.json` when the value there is smaller. Otherwise a transcript deleted by age on one computer would
come back from the server.

### Projects

Each computer sends `projects-<computer>.json`: the projects in its main folder, the session pinned to each, earlier
sessions, the description, the model provider and the name in Pult. Another computer adds projects added anywhere and
removes projects removed anywhere; when an add and a removal disagree, the later one wins. For the pinned session, a
project without one takes the other's, and of two different ones the one pinned later stays. Projects outside the main
folder belong to this computer only.

When a project from another computer has no folder here, Pult asks where it is or offers to create it in the main
folder.

### Code with the session

With **Carry code with the session** on (Settings → Sync, on by default), Pult also sends the code a pinned session
works on.

After every answer, Pult finds where the session works: its git worktree (`.claude/worktrees/<name>`) or the project's
own checkout. It makes a commit from the working state (uncommitted changes and new files, not files in `.gitignore`)
without touching your index or files. That commit and every commit the remotes do not have go into a git bundle.
`code/<session>.json` describes the snapshot and `code/<session>.bundle` holds it. If everything is already in the
remotes, there is no bundle. A bundle over 24 MB is not sent; the session panel says so.

Before a session from another computer starts here, Pult lays its code down:

1. If the repository is not here and the folder is empty, Pult clones `origin`. For an HTTPS address it also tries the
   SSH form (`git@host:path`).
2. It gets the commits from the bundle, and missing ones from `origin`.
3. An existing working copy is replaced only if it is still in the state this computer last sent or received, or it
   has no changes of its own. Otherwise the incoming code goes into a branch `pult/<session>-<computer>` and Pult
   stops and tells you. **Continue Without Code** starts the session without it.
4. The same branch is used when it is not here or can move forward without losing commits. Otherwise the code goes
   into `<branch>-<computer>`, and your branch stays as it was.
5. The uncommitted changes are laid on top, still uncommitted.
6. A `worktree-state` line with this computer's paths is added to the transcript, so Claude Code continues in the
   right folder.

### One session, one computer

A session must run on one computer at a time, or its transcript diverges. Each computer keeps `presence.json` and
shares it inside its projects snapshot:

| Field | Meaning |
|-------|---------|
| `active` | Sessions running here, with a mark refreshed once a minute |
| `claimed` | When a session was started here |
| `takeover` | This computer asked for the session |
| `released` | The session was stopped here for another computer: when, and how long the transcript was |

A session running on another computer is not started here. The project shows "Session is open on …" with
**Continue here**. Pressing it:

1. sets `takeover` and receives every 5 seconds;
2. the other computer pauses the session, writes `released` and sends the transcript and a fresh code snapshot;
3. this computer waits until the transcript has the released length and the code snapshot has arrived, then starts
   the session.

If the other computer does not answer within three minutes, the move fails with an error and **Try again**.

A computer that went silent while its session ran (no mark for more than 150 seconds, and no `released`) still owns
the session. It may have lost its connection with the session running. Pult shows when it was last heard from and
starts the session here only when you press **Continue here**.

### Continue here from another window

The same button exists for a session open in a terminal outside Pult on this computer, such as iTerm2 or an editor.
Pult finds the process in Claude Code's live registry (`~/.claude/sessions/<pid>.json`), reads the record again right
before acting, and sends a hangup, as when a window closes. After 10 seconds it sends a kill. A process of another
macOS user is not touched. See [Session list and cleanup](session-list-and-cleanup.md).

### The server

The server, `pult-syncd`, is a small Go program that stores files under its data folder:

- `streams/<aa>/<id>/` per file, where `<id>` is the sha256 of the place and file name: `meta.json`, `g<N>.zst`
  (zstd frames of a generation), `g<N>.idx`, `tail.bin`;
- `devices.json`: connected computers, with the sha256 of each key, never the key;
- `places.json`: what each place means;
- `updates/`: installers published with `pult-syncd publish`.

The protocol never deletes a transcript or a generation. For a whole file the server keeps the previous version.

A computer connects with an eight-digit code. The server sends it to its owner through Telegram when configured, or
writes it to its log. The code exchanges for a device key: 256 random bits, one per computer. Everything except the
service description, the pairing requests and the update endpoints needs that key.

## Why it is this way

- **Places, not paths.** Computers keep projects in different folders. A path would tie a session to one computer.
- **Append only at the server's end.** Transcripts can be hundreds of megabytes and connections drop. Accepting only
  the exact next bytes makes every retry safe and lets the server state be the truth.
- **Never replace a transcript.** A rewritten or diverged copy may hold the only record of a conversation. A
  generation or a conflict keeps both instead of choosing.
- **Silence is not release.** A computer that lost its connection may still run the session; starting it again would
  split the conversation. Only an explicit **Continue here** takes it.
- **Code in a branch, not over your changes.** Pult never overwrites work it does not know about.

## Limits

- The server stores transcripts as sent, without encryption. Anyone with access to its data folder can read them.
- The device key can read every transcript on the server. Keep it secret; disconnect a computer to revoke it.
- Files over 24 MB and code changes over 24 MB are not sent.
- Code is carried only for sessions pinned to a Pult project, and only from git repositories.
- A diverged transcript is left alone on both sides. Nothing merges it.
- A project's folder must exist here before its `.pult` files are received.
- Pult does not stop a `claude` process running outside Pult on another computer.
