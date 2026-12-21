---
title: Build and release Pult
kind: how-to
summary: Build Pult.app from source, make a signed and notarized installer, and publish it as an update.
covers:
  - scripts/**
  - Cargo.toml
---

# Build and release Pult

Use this when you want to run Pult from source, or publish a new version that installed copies pick up as an update.
How installed copies find and verify updates is explained in [How Pult updates itself](../explanation/updates.md).

## Before you start

- macOS 14 or newer with Xcode installed: the scripts use `xcrun actool`, `codesign`, `hdiutil` and, for releases,
  `xcrun notarytool` and `xcrun stapler`.
- Rust with Cargo. The package is `pult`, edition 2024; the version is `version` in `Cargo.toml`. HTTP goes through
  `ureq` with its `platform-verifier` feature, so the build links the macOS certificate verifier.
- For a release that others can install:
  - a Developer ID Application certificate in your login keychain;
  - a notarytool profile, stored once with `xcrun notarytool store-credentials <profile>`;
  - the GitHub CLI `gh`, signed in with permission to create releases in `hitkey-io/pult` and push to its `gh-pages`
    branch.

## Steps

### Build and run a development copy

1. From the repository folder, build a debug app:

   ```sh
   ./scripts/bundle.sh
   ```

   The script builds `pult`, compiles the icon from `assets/AppIcon.icon`, writes `Info.plist` with the version from
   `Cargo.toml`, signs the app ad hoc and prints its path, `target/debug/Pult.app`.
2. Open it:

   ```sh
   open target/debug/Pult.app
   ```

An ad hoc signature works only on the computer that built the app.

### Build a release app

1. Run:

   ```sh
   ./scripts/bundle.sh release
   ```

   This builds with `cargo build --release` into `target/release/Pult.app`. The build maps the home and repository
   paths to neutral ones, and the script stops with "the binary still holds paths from this computer" if any remain.

With `SIGN_IDENTITY` set, the app is signed with that identity, the hardened runtime, a timestamp and
`assets/Pult.entitlements`, as notarization requires. Without it, the app is signed ad hoc.

### Make the installer

1. Set the version in `Cargo.toml`.
2. Run, with your own values in place of the placeholders:

   ```sh
   SIGN_IDENTITY="Developer ID Application: <name> (<team>)" NOTARY_PROFILE=<profile> ./scripts/dmg.sh
   ```

   The script runs `bundle.sh release`, then makes `target/release/Pult-<version>.dmg`: a window with `Pult.app` and a
   shortcut to Applications. With `SIGN_IDENTITY` it signs the disk image; with `NOTARY_PROFILE` as well it submits
   the image for notarization, waits for the result and staples the ticket.

Without the two variables the installer is signed ad hoc and not notarized. A downloaded copy then shows "Apple could
not verify…" on first launch.

### Publish the update

1. Commit and push your changes. The release is made from the current commit.
2. Write the release notes to `scripts/notes/<version>.txt`, one line per item. These lines appear under "What's new"
   in the update window.
3. Build the notarized installer as above.
4. Run:

   ```sh
   sh ./scripts/publish-update.sh
   ```

   The script:
   - refuses to go on if the installer or the notes file is missing, or if the installer is not notarized;
   - creates the GitHub release `v<version>` in `hitkey-io/pult` with the installer attached;
   - writes `latest.json` with the version, sha256, size, download address and notes, and pushes it to the
     `gh-pages` branch, which GitHub Pages serves as `https://pult.hitkey.io/latest.json`.

### Build and publish the Linux packages

1. Install the build tools: a C and C++ compiler, `clang`, `cmake`, `pkg-config` and the development packages listed in
   `.github/workflows/linux.yml`.
2. To run a development copy, use `cargo run`.
3. To make packages for the computer's own architecture, run:

   ```sh
   ./scripts/linux.sh
   ```

   It makes `target/release/pult_<version>_<arch>.deb` and `target/release/pult-<version>-<arch>.tar.gz`. They need the
   glibc of the build system or newer.
4. For a release, take both architectures from the **Linux** workflow, which runs on every `v*` tag and builds on
   Ubuntu 22.04. Download its artifacts into one folder.
5. After the macOS release exists, run:

   ```sh
   ./scripts/publish-linux.sh <folder with the packages>
   ```

   It adds the four packages and their checksums to the GitHub release and points `latest-linux.json` on the `gh-pages`
   branch to it.

### Publish a Fuck Claude build

Pult installs the optional Fuck Claude program from the same GitHub Pages site (see
[Models](../explanation/models.md)). To publish a build of it:

1. Run, with the path of an fclaude checkout:

   ```sh
   FCLAUDE_SRC=<fclaude checkout> sh ./scripts/publish-fclaude.sh [notes-file]
   ```

   The script builds the checkout's last commit (not its working files) and refuses to publish a binary that contains
   your home folder, user name or git author name. The version is the program's own version plus the number of its
   commits, for example `2.1.332-418`. It creates the pre-release `fclaude-<version>` with `fclaude-macos.zip` and
   points `fclaude.json` on the `gh-pages` branch to it.

## Check the result

- `latest.json` shows the new version:

  ```sh
  curl https://pult.hitkey.io/latest.json
  ```

- On an installed older copy, `pult update check` reports the new version, or **Pult → Check for updates…** opens the
  update window.

## If it does not work

| Message | Cause and fix |
|---------|---------------|
| `the binary still holds paths from this computer` | A dependency kept a build path. Find it with `strings target/release/pult`, then rebuild. |
| `no target/release/Pult-<version>.dmg — run scripts/dmg.sh first` | Build the installer for the version in `Cargo.toml` |
| `no scripts/notes/<version>.txt — release notes, one line per item` | Write the notes file |
| `… is not notarized — build with SIGN_IDENTITY and NOTARY_PROFILE` | Build the installer again with both variables |
| The Dock shows an empty icon for a development build | Build again with `bundle.sh`; it replaces the whole bundle and refreshes its LaunchServices record |

Installed copies accept only an installer signed by Pult's own developer team, so an update you sign with another
identity is refused by them.
