---
title: How Pult updates itself
kind: explanation
summary: Where Pult learns about a new version, what it checks before installing, and how the swap happens.
covers:
  - src/update.rs
---

# How Pult updates itself

This page explains how Pult finds a new version, what it verifies before it replaces itself, and what happens to the
running sessions during an update. To publish a version, see [Build and release](../how-to/build-and-release.md).

## How it works

### Finding a new version

Pult reads `https://pult.hitkey.io/latest.json`. The file names the newest version, the sha256 and size of its
installer, the installer address (a GitHub release of `hitkey-io/pult`) and the "What's new" lines. No key or account
is needed. A description whose installer address is not HTTPS is refused.

A version is newer when its dot-separated numbers compare higher than the running version.

Checks happen:

- 15 seconds after launch, and then once a day, when **Check automatically** is on (Settings → General). It is on by
  default. A new version shows as a button "Update to …" at the bottom of the sidebar, or as a notification
  "Version … is available" when the sidebar is hidden. Other results stay silent.
- From **Pult → Check for updates…**. A new version opens the update window at once; otherwise a notification says
  "You have the latest version" or what went wrong.
- From the **Check** button in Settings → General. The result shows in the same row.

The time of the last check and the automatic setting are kept in `update.json` in Pult's data folder.

### Installing

The window "Update Pult to …?" lists what is new and says that Pult will close and reopen. **Update** starts:

1. **Asks again for the newest version.** One published since the last check is the one installed.
2. **Downloads** the installer to `~/Library/Caches/pult/update/`, computing the sha256 on the way. A mismatch
   discards the file. **Cancel** stops the download. The server's certificate is checked by macOS; a certificate
   macOS doesn't trust is reported as such, not as a broken download (see
   [Network connections and certificates](network-connections.md)).
3. **Verifies.** Pult mounts the installer, copies `Pult.app` next to the installed app as `.Pult-update.app`, and
   checks that:
   - `codesign --verify --deep --strict` passes;
   - the team identifier of the signature is Pult's developer team;
   - the version in its `Info.plist` is the version promised.

   Any failure removes the copy, and nothing is installed.
4. **Installs.** Pult closes its sessions (see below) and quits. A short script waits for the process to exit,
   renames the old app aside, moves the new one into its place, and opens it. If the move fails, the old app is put
   back. The script also refreshes the app's record in LaunchServices and restarts the Dock, so the icon is current.

After the next launch Pult shows "Pult updated to …".

Only an installed Pult can update itself: it must run from a `Pult.app` bundle in a folder it can write to, such as
Applications.

### Sessions during an update

Sessions run in Pult's own terminals, so an update stops them, as quitting does. When no session is answering, Pult
closes them and updates; they start again after the relaunch. When some are answering, a window lists them and
offers:

| Button | What happens |
|--------|--------------|
| **Cancel** | Nothing; the update stays available |
| **Update Now** | The answers are cut off; after the update Pult starts the sessions again and asks them to go on |
| **Update When Done** | Pult waits for the sessions to finish, then updates |

### Updating from the command line

`pult update check` and `pult update install` do the same without a window. `install` waits only for its own process
to exit, so quit a running Pult first. See [Command line](../reference/command-line.md).

## Why it is this way

- **A static file, not a server.** `latest.json` on GitHub Pages and installers in GitHub Releases need no running
  service and no key, so every computer gets updates, connected to sync or not.
- **Checks before the swap.** The description and the installer come over the network. The checksum catches a broken
  download; the signature and team identifier catch an installer that is not Pult's; the version check catches a
  mix-up. Until all three pass, the installed app is not touched.
- **The swap after quitting.** A running app cannot replace its own bundle safely. Waiting for the process to exit
  and keeping the old app aside until the new one is in place means a failure leaves a working Pult.

## Limits

- Pult that is not in a writable folder, or not run from its `.app` bundle, cannot update itself. Install the new
  version by hand.
- An installer that is signed but not by Pult's team is refused, including a build you sign yourself.
