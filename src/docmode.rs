//! Documentation mode: in a git repository that has it on, a change of the code is followed by a change of `docs/`,
//! or by a recorded reason why it needs none (`docs_standard.rs` holds the standard itself).
//!
//! - The mode belongs to a **repository**, not to a project or a session. Pult keeps the list of repositories with
//!   the mode on (`docs-repos.json` in its data folder; each computer's own changes travel as `shared/docs-<computer>.json`,
//!   the later change of an entry wins). A repository is known by its `origin` (without user and password), else by
//!   its first commit, so it is the same entry wherever it lies on each computer.
//! - A working copy is checked when its repository is on **and** `docs/.docs.toml` is in it: a computer whose copy
//!   hasn't been pulled yet waits. The file is the standard's settings, never the switch.
//! - Every session Pult starts has the hooks in its own `--settings` (`session_settings`); `pult docs hook` answers
//!   them and does nothing when no repository is on. A session is checked on every on-repository it changes, from any
//!   project or subproject, inside or outside the project folder. Claude Code outside Pult is not checked.
//! - What is undocumented is the difference between a working copy's **base** (the last state known to be documented,
//!   a commit under `refs/pult/docs/…`) and its working state. A turn that ends with such files of its own is not let
//!   go (`Stop` answers `block`). What slips through — an interrupted turn, an API error, giving up after repeated
//!   blocks — stays as debt. A repository first touched in the middle of a turn joins it before the tool runs
//!   (`PreToolUse`), so earlier changes are never blamed on the turn.
//! - Changes made between turns (by hand, `git pull`) are taken into the base without questions, and so are the files
//!   a `git checkout`/`pull` inside a turn brought; the optional pre-commit check is what looks at changes by hand.
//! - "Continue here" carries a working copy's base and debt with its code (`carried`, `adopt`).

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    process::Stdio,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::code::{git, git_command, run, working_tree};
use crate::docs_standard::{self as standard, Fault, SettingsError};

/// This computer's own changes of the list of repositories.
const REGISTRY: &str = "docs-repos.json";
/// Repositories' identities by working copy (`top → id`): also where each repository lies on this computer.
const IDS: &str = "ids.json";
/// Sessions that were told the standard, and for which repositories.
const INTRODUCED: &str = "introduced.json";
pub const SKIPS_KEPT: usize = 200;
/// How many times in a row a turn is not let go before Pult gives up and leaves the debt (Claude Code itself
/// gives up after 8).
const BLOCKS: u32 = 3;
/// A turn that has said nothing for this long is not "running" any more.
const STALE: u64 = 6 * 3600;
/// The blob of a file that doesn't exist.
const GONE: &str = "gone";
/// Marks Pult's pre-commit hook.
const PRECOMMIT_MARK: &str = "# pult-docs";
const SETTLED_KEPT: usize = 4000;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|time| time.as_secs()).unwrap_or_default()
}

fn short_hash(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().take(8).map(|byte| format!("{byte:02x}")).collect()
}

fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn write_file(path: &Path, text: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let draft = path.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&draft, text).and_then(|()| fs::rename(&draft, path)).map_err(|error| error.to_string())
}

/// Run `work` under an exclusive lock of `lock` (hooks of several sessions run at the same time).
fn locked<T>(lock: &Path, work: impl FnOnce() -> T) -> Result<T, String> {
    if let Some(parent) = lock.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let file = fs::OpenOptions::new().create(true).append(true).open(lock).map_err(|error| error.to_string())?;
    use std::os::fd::AsRawFd as _;
    // SAFETY: a lock on a file this function holds open; released when it is closed.
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
    Ok(work())
}

fn read_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> T {
    fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

// ───────────────────────────── the list of repositories ─────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub on: bool,
    /// When it was switched (the later switch wins between computers).
    pub at: u64,
    /// The repository's folder name, for people.
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skip {
    pub at: u64,
    /// The project (and subproject) whose session gave the reason ("" — unknown).
    #[serde(default)]
    pub sub: String,
    pub files: Vec<String>,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default)]
    pub repos: BTreeMap<String, Entry>,
    /// Reasons given instead of documentation, by repository, oldest first.
    #[serde(default)]
    pub skips: BTreeMap<String, Vec<Skip>>,
}

impl Registry {
    pub fn is_on(&self, id: &str) -> bool {
        self.repos.get(id).is_some_and(|entry| entry.on)
    }

    pub fn any_on(&self) -> bool {
        self.repos.values().any(|entry| entry.on)
    }

    /// Fold another computer's list in: the later switch of an entry wins, reasons add up.
    fn merge(&mut self, other: Registry) {
        for (id, entry) in other.repos {
            match self.repos.get(&id) {
                Some(mine) if mine.at >= entry.at => {}
                _ => {
                    self.repos.insert(id, entry);
                }
            }
        }
        for (id, skips) in other.skips {
            let all = self.skips.entry(id).or_default();
            for skip in skips {
                if !all.contains(&skip) {
                    all.push(skip);
                }
            }
            all.sort_by_key(|skip| skip.at);
            let from = all.len().saturating_sub(SKIPS_KEPT);
            all.drain(..from);
        }
    }
}

fn own_registry(data: &Path) -> PathBuf {
    data.join(REGISTRY)
}

/// The list as all computers have it: this computer's own changes and those that came from the others.
pub fn registry(data: &Path) -> Registry {
    let mut all: Registry = read_json(&own_registry(data));
    if let Ok(entries) = fs::read_dir(data.join("shared")) {
        for entry in entries.flatten() {
            if is_shared_file(&entry.file_name().to_string_lossy()) {
                all.merge(read_json(&entry.path()));
            }
        }
    }
    all
}

/// The file a computer shares its changes of the list in.
pub fn shared_file(device: &str) -> String {
    format!("docs-{device}.json")
}

pub fn is_shared_file(name: &str) -> bool {
    !name.contains('/') && name.starts_with("docs-") && name.ends_with(".json")
}

/// Change this computer's own list. Only its own entries go into it, merged with what it knew.
fn edit_registry(data: &Path, work: impl FnOnce(&mut Registry)) -> Result<(), String> {
    let path = own_registry(data);
    locked(&path.with_extension("lock"), || {
        let mut own: Registry = read_json(&path);
        work(&mut own);
        write_file(&path, &(serde_json::to_string_pretty(&own).map_err(|error| error.to_string())? + "\n"))
    })?
}

fn switch_entry(data: &Path, id: &str, name: &str, on: bool) -> Result<(), String> {
    edit_registry(data, |own| {
        own.repos.insert(id.to_string(), Entry { on, at: now(), name: name.to_string() });
    })
}

fn add_skips(data: &Path, id: &str, added: Vec<Skip>) {
    if added.is_empty() {
        return;
    }
    let _ = edit_registry(data, |own| {
        let all = own.skips.entry(id.to_string()).or_default();
        all.extend(added);
        let from = all.len().saturating_sub(SKIPS_KEPT);
        all.drain(..from);
    });
}

/// Reasons given in a repository, newest first, from every computer.
pub fn skips(data: &Path, id: &str) -> Vec<Skip> {
    let mut all = registry(data).skips.remove(id).unwrap_or_default();
    all.reverse();
    all
}

// ───────────────────────────── which repository ─────────────────────────────

/// The working copy a path belongs to (the folder at the top of its checkout or worktree).
pub fn top_of(path: &Path) -> Option<PathBuf> {
    let mut dir = if path.is_dir() { path.to_path_buf() } else { path.parent()?.to_path_buf() };
    while !dir.is_dir() {
        dir = dir.parent()?.to_path_buf();
    }
    git(&dir, &["rev-parse", "--show-toplevel"]).ok().filter(|top| !top.is_empty()).map(|top| real(Path::new(&top)))
}

/// `origin` as one string for every way of writing it: no scheme, user or password, host in lower case, no `.git`.
pub fn normalize_remote(url: &str) -> String {
    let url = url.trim();
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let (host, path) = match rest.split_once('/') {
        Some((host, path)) if url.contains("://") => (host, path),
        _ => match rest.split_once(':') {
            Some((host, path)) => (host, path),
            None => (rest, ""),
        },
    };
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    let host = host.split(':').next().unwrap_or(host).to_lowercase();
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    format!("{host}/{path}")
}

/// A repository's identity, the same on every computer: its `origin`, else its first commit. `None` — a repository
/// without a commit.
pub fn repo_id(top: &Path) -> Option<String> {
    if let Ok(url) = git(top, &["config", "--get", "remote.origin.url"])
        && !url.is_empty()
    {
        return Some(normalize_remote(&url));
    }
    let roots = git(top, &["rev-list", "--max-parents=0", "HEAD"]).ok()?;
    let mut roots: Vec<&str> = roots.lines().collect();
    roots.sort_unstable();
    roots.first().map(|root| format!("root:{root}"))
}

fn ids_path(data: &Path) -> PathBuf {
    state_dir(data).join(IDS)
}

/// The identity of a working copy's repository, remembered (it is needed on every edit a session makes).
pub fn id_of(data: &Path, top: &Path) -> Option<String> {
    let key = real(top).to_string_lossy().into_owned();
    let known: BTreeMap<String, String> = read_json(&ids_path(data));
    if let Some(id) = known.get(&key) {
        return Some(id.clone());
    }
    let id = repo_id(top)?;
    let path = ids_path(data);
    let _ = locked(&path.with_extension("lock"), || {
        let mut known: BTreeMap<String, String> = read_json(&path);
        known.insert(key, id.clone());
        let _ = write_file(&path, &serde_json::to_string_pretty(&known).unwrap_or_default());
    });
    Some(id)
}

/// Where a repository lies on this computer: its working copies that are still there.
pub fn local_tops(data: &Path, id: &str) -> Vec<PathBuf> {
    let known: BTreeMap<String, String> = read_json(&ids_path(data));
    known.into_iter().filter(|(_, other)| other == id).map(|(top, _)| PathBuf::from(top)).filter(|top| top.join(".git").exists()).collect()
}

/// Remember the identities of the repositories in some folders, so that an entry from another computer finds its
/// copy here.
pub fn discover(data: &Path, folders: &[PathBuf]) {
    for folder in folders {
        for relative in repositories(folder) {
            let top = if relative == "." { folder.clone() } else { folder.join(&relative) };
            let _ = id_of(data, &top);
        }
    }
}

/// A working copy under the mode: its repository is on and the standard's settings file has reached it.
fn active(data: &Path, registry: &Registry, top: &Path) -> Option<String> {
    let id = id_of(data, top)?;
    (registry.is_on(&id) && top.join(standard::SETTINGS_FILE).is_file()).then_some(id)
}

/// The repository's folder name (of its main checkout, for a worktree).
pub fn repo_name(top: &Path) -> String {
    let main = git(top, &["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .ok()
        .map(PathBuf::from)
        .filter(|common| common.file_name().is_some_and(|name| name == ".git"))
        .and_then(|common| common.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| top.to_path_buf());
    main.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The git repositories of a project folder: itself and those inside it, three folders deep. Hidden folders and
/// folders of dependencies and builds are not looked into.
pub fn repositories(folder: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, depth: u32, found: &mut Vec<String>) {
        if dir.join(".git").exists() {
            let relative = dir.strip_prefix(base).map(|path| path.to_string_lossy().into_owned()).unwrap_or_default();
            found.push(if relative.is_empty() { ".".to_string() } else { relative });
        }
        if depth == 0 {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let skip = name.starts_with('.') || matches!(name.as_str(), "node_modules" | "target" | "vendor" | "Pods" | "build" | "dist");
            if !skip && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                walk(base, &entry.path(), depth - 1, found);
            }
        }
    }
    let mut found = Vec::new();
    walk(folder, folder, 3, &mut found);
    found.sort();
    found
}

/// Why commits of a repository can't be checked: it has hooks of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookTaken {
    /// Another `pre-commit` is there.
    Foreign,
    /// `core.hooksPath` points elsewhere (husky and the like).
    HooksPath,
}

fn precommit_path(repo: &Path) -> Result<PathBuf, String> {
    git(repo, &["rev-parse", "--path-format=absolute", "--git-path", "hooks/pre-commit"]).map(PathBuf::from)
}

pub fn precommit_taken(repo: &Path) -> Option<HookTaken> {
    if git(repo, &["config", "--get", "core.hooksPath"]).is_ok_and(|value| !value.is_empty()) {
        return Some(HookTaken::HooksPath);
    }
    let path = precommit_path(repo).ok()?;
    let text = fs::read_to_string(path).ok()?;
    (!text.contains(PRECOMMIT_MARK)).then_some(HookTaken::Foreign)
}

/// The line a person adds to a hook of their own.
pub fn precommit_command(exe: &Path) -> String {
    format!("'{}' docs check --staged || exit 1", exe.display())
}

/// Put Pult's pre-commit hook into a repository, or take it out. A hook that isn't Pult's is never touched.
pub fn set_precommit(repo: &Path, on: bool, exe: &Path) -> Result<(), String> {
    if precommit_taken(repo).is_some() {
        return Ok(());
    }
    let path = precommit_path(repo)?;
    if !on {
        if path.exists() {
            fs::remove_file(&path).map_err(|error| error.to_string())?;
        }
        return Ok(());
    }
    // Without Pult on this computer the commit goes through: the hook is a help, not a lock.
    let text = format!(
        "#!/bin/sh\n{PRECOMMIT_MARK}: checks that a commit's changes are documented (docs/.docs.toml)\n[ -x '{exe}' ] || exit 0\nexec '{exe}' docs check --staged\n",
        exe = exe.display()
    );
    write_file(&path, &text)?;
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).map_err(|error| error.to_string())
}

/// The settings file and an index in a repository that doesn't have them. Existing files stay as they are.
fn prepare_repository(repo: &Path) -> Result<Vec<PathBuf>, String> {
    let mut made = Vec::new();
    let files = [(standard::SETTINGS_FILE, standard::default_settings()), (standard::INDEX_FILE, standard::index(&BTreeMap::new()))];
    for (name, text) in files {
        let path = repo.join(name);
        if !path.exists() {
            if let Err(error) = write_file(&path, &text) {
                return Err(format!("{}: {error}", path.display()));
            }
            made.push(path);
        }
    }
    Ok(made)
}

// ───────────────────────────── switching on and off ─────────────────────────────

/// Switch the mode on for the repository of a working copy: the standard's files where they are missing, the base
/// to count debt from (what is there now needs no documentation), the pre-commit hook, the entry in the list.
/// Nothing changes if a file can't be written.
pub fn switch_on(data: &Path, top: &Path, precommit: bool, exe: &Path) -> Result<String, String> {
    let id = id_of(data, top).ok_or("the repository has no commits yet")?;
    let made = prepare_repository(top)?;
    if let Err(error) = set_precommit(top, precommit, exe) {
        for path in made {
            let _ = fs::remove_file(path);
        }
        return Err(error);
    }
    with_state(data, top, |state| *state = State::default())?;
    if let Ok(tree) = snapshot(data, top) {
        with_state(data, top, |state| state.start_from(top, &tree))?;
    }
    switch_entry(data, &id, &repo_name(top), true)?;
    Ok(id)
}

/// Stop checking a repository everywhere; `docs/` stays, Pult's own commit hooks here go.
pub fn switch_off(data: &Path, id: &str, exe: &Path) -> Result<(), String> {
    let name = registry(data).repos.get(id).map(|entry| entry.name.clone()).unwrap_or_default();
    switch_entry(data, id, &name, false)?;
    for top in local_tops(data, id) {
        let _ = set_precommit(&top, false, exe);
    }
    Ok(())
}

/// The commit check of a repository on this computer (it is a choice of each computer, not shared).
pub fn set_commit_check(data: &Path, id: &str, on: bool, exe: &Path) -> Result<(), String> {
    for top in local_tops(data, id) {
        set_precommit(&top, on, exe)?;
    }
    Ok(())
}

/// Whether Pult's pre-commit hook is in a working copy.
pub fn commit_check(top: &Path) -> bool {
    precommit_path(top).ok().and_then(|path| fs::read_to_string(path).ok()).is_some_and(|text| text.contains(PRECOMMIT_MARK))
}

/// On a computer where a repository was switched off elsewhere: Pult's commit hooks of it go.
pub fn ensure_precommit(data: &Path, exe: &Path) {
    for (id, entry) in registry(data).repos {
        if !entry.on {
            let _ = set_commit_check(data, &id, false, exe);
        }
    }
}

/// Pult 0.4.0 kept the mode per project folder (`.pult/docmode.json`): its repositories go into the list, with their
/// bases, debt and reasons. The old files are renamed, so this happens once.
pub fn migrate(data: &Path, folders: &[PathBuf]) {
    #[derive(Deserialize, Default)]
    struct Old {
        #[serde(default)]
        enabled: bool,
        #[serde(default)]
        repos: Vec<String>,
    }
    for folder in folders {
        let dot = folder.join(crate::sync::DOT_PULT);
        let config = dot.join("docmode.json");
        if !config.is_file() {
            continue;
        }
        let old: Old = read_json(&config);
        let skips: Vec<Skip> = fs::read_to_string(dot.join("docmode-skips.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        let mut ids = Vec::new();
        if old.enabled {
            for relative in &old.repos {
                let top = if relative == "." { folder.clone() } else { folder.join(relative) };
                if let Some(id) = top.join(".git").exists().then(|| id_of(data, &top)).flatten() {
                    let _ = switch_entry(data, &id, &repo_name(&top), true);
                    ids.push((relative.clone(), id));
                }
            }
        }
        for (relative, id) in &ids {
            // Reasons named their files "<repository>/<file>" when the project had several repositories.
            let prefix = format!("{relative}/");
            let mine: Vec<Skip> = skips
                .iter()
                .filter(|skip| ids.len() == 1 || skip.files.iter().any(|file| file.starts_with(&prefix)))
                .cloned()
                .collect();
            add_skips(data, id, mine);
        }
        let _ = fs::rename(&config, dot.join("docmode.json.migrated"));
        let _ = fs::rename(dot.join("docmode-skips.jsonl"), dot.join("docmode-skips.jsonl.migrated"));
    }
}

// ───────────────────────────── what a computer remembers about a repository ─────────────────────────────

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Turn {
    /// A turn is going on, or was cut off before its end.
    open: bool,
    /// The working state when it started.
    start: String,
    /// Files its editing tools wrote.
    tools: BTreeSet<String>,
    blocks: u32,
    /// It wasn't let go and is writing documentation now.
    blocked: bool,
    seen: u64,
    /// The commit checked out when it started: what a checkout or pull inside the turn brought isn't its change.
    #[serde(default)]
    head: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Waiver {
    /// Path → the blob the reason was given for: a later change of the file needs documentation again.
    files: BTreeMap<String, String>,
    reason: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct State {
    /// The working copy this state is about.
    #[serde(default)]
    path: String,
    /// Commit holding the last documented state ("" — not counting yet).
    #[serde(default)]
    base: String,
    /// The working state at the last event.
    #[serde(default)]
    last_seen: String,
    /// Files known to be undocumented.
    #[serde(default)]
    debt: BTreeSet<String>,
    /// Debt files and the session that left them; one missing was changed with no author known.
    #[serde(default)]
    authors: BTreeMap<String, String>,
    #[serde(default)]
    sessions: BTreeMap<String, Turn>,
    #[serde(default)]
    waivers: Vec<Waiver>,
    /// States of files that passed (path → blob): a commit of such a file passes too.
    #[serde(default)]
    settled: BTreeMap<String, String>,
}

impl State {
    fn start_from(&mut self, repo: &Path, tree: &str) {
        if let Ok(base) = keep(repo, tree) {
            self.base = base;
            self.last_seen = tree.to_string();
        }
    }

    fn running(&self, except: &str, at: u64) -> bool {
        self.sessions.iter().any(|(id, turn)| id != except && turn.open && at.saturating_sub(turn.seen) < STALE)
    }

    fn any_running(&self, at: u64) -> bool {
        self.running("", at)
    }
}

fn state_dir(data: &Path) -> PathBuf {
    data.join("docmode")
}

fn state_path(data: &Path, repo: &Path) -> PathBuf {
    let name = format!("{}.json", short_hash(&real(repo).to_string_lossy()));
    let path = state_dir(data).join("copies").join(&name);
    let old = state_dir(data).join(&name);
    if !path.exists() && old.is_file() {
        let _ = fs::create_dir_all(state_dir(data).join("copies"));
        let _ = fs::rename(&old, &path);
    }
    path
}

/// The working copies where a session has a turn going on (or cut off).
fn open_turns(data: &Path, session: &str) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(state_dir(data).join("copies")) else { return Vec::new() };
    entries
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .filter_map(|entry| {
            let state: State = read_json(&entry.path());
            state.sessions.get(session).is_some_and(|turn| turn.open).then(|| PathBuf::from(state.path)).filter(|path| path.is_dir())
        })
        .collect()
}

fn load_state(data: &Path, repo: &Path) -> State {
    fs::read_to_string(state_path(data, repo)).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// Read, change and write a repository's state under a lock: hooks of several sessions run at the same time.
fn with_state<T>(data: &Path, repo: &Path, work: impl FnOnce(&mut State) -> T) -> Result<T, String> {
    let path = state_path(data, repo);
    fs::create_dir_all(path.parent().unwrap_or(&path)).map_err(|error| error.to_string())?;
    let lock = fs::OpenOptions::new().create(true).append(true).open(path.with_extension("lock")).map_err(|error| error.to_string())?;
    use std::os::fd::AsRawFd as _;
    // SAFETY: a lock on a file this function holds open; released when it is closed.
    unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) };
    let mut state = load_state(data, repo);
    state.path = real(repo).to_string_lossy().into_owned();
    let result = work(&mut state);
    write_file(&path, &serde_json::to_string(&state).map_err(|error| error.to_string())?)?;
    Ok(result)
}

// ───────────────────────────── git ─────────────────────────────

/// The working state of a repository as a tree.
fn snapshot(data: &Path, repo: &Path) -> Result<String, String> {
    fs::create_dir_all(state_dir(data)).map_err(|error| error.to_string())?;
    let scratch = state_dir(data).join(format!("index-{}-{}", std::process::id(), short_hash(&repo.to_string_lossy())));
    working_tree(repo, &scratch)
}

/// Keep a tree from git's clean-up: a commit of it under a ref of Pult's own (one per working copy).
fn keep(repo: &Path, tree: &str) -> Result<String, String> {
    let mut command = git_command(repo, &["commit-tree", tree, "-m", "Documented state"]);
    for (key, value) in [("GIT_AUTHOR_NAME", "Pult"), ("GIT_AUTHOR_EMAIL", "pult@localhost"), ("GIT_COMMITTER_NAME", "Pult"), ("GIT_COMMITTER_EMAIL", "pult@localhost")] {
        command.env(key, value);
    }
    let commit = run(command)?;
    git(repo, &["update-ref", &format!("refs/pult/docs/{}", short_hash(&real(repo).to_string_lossy())), &commit])?;
    Ok(commit)
}

#[derive(Clone, Debug)]
struct Change {
    path: String,
    old_mode: String,
    /// `GONE` — the file was added.
    old: String,
    new_mode: String,
    /// `GONE` — the file was deleted.
    new: String,
}

/// Files that differ between two states. Nested repositories (git links) are not files.
fn diff(repo: &Path, from: &str, to: &str) -> Result<Vec<Change>, String> {
    let out = git(repo, &["diff-tree", "-r", "-z", "--raw", "--no-renames", "--no-abbrev", from, to])?;
    let mut parts = out.split('\0');
    let mut changes = Vec::new();
    while let (Some(meta), Some(path)) = (parts.next(), parts.next()) {
        let mut fields = meta.trim_start_matches(':').split(' ');
        let (Some(old_mode), Some(new_mode), Some(old), Some(new)) = (fields.next(), fields.next(), fields.next(), fields.next()) else { continue };
        if old_mode == "160000" || new_mode == "160000" {
            continue;
        }
        let blob = |mode: &str, hash: &str| if mode == "000000" { GONE.to_string() } else { hash.to_string() };
        changes.push(Change { path: path.to_string(), old_mode: old_mode.into(), old: blob(old_mode, old), new_mode: new_mode.into(), new: blob(new_mode, new) });
    }
    Ok(changes)
}

/// Every file of a state: path → blob.
fn files_of(repo: &Path, tree: &str) -> Result<BTreeMap<String, String>, String> {
    let out = git(repo, &["ls-tree", "-r", "-z", "--full-tree", tree])?;
    Ok(out
        .split('\0')
        .filter_map(|entry| {
            let (meta, path) = entry.split_once('\t')?;
            let mut fields = meta.split(' ');
            let (mode, _, blob) = (fields.next()?, fields.next()?, fields.next()?);
            (mode != "160000").then(|| (path.to_string(), blob.to_string()))
        })
        .collect())
}

/// The contents of several blobs at once.
fn blobs(repo: &Path, hashes: &[&str]) -> Result<Vec<String>, String> {
    if hashes.is_empty() {
        return Ok(Vec::new());
    }
    let mut command = git_command(repo, &["cat-file", "--batch"]);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    let mut stdin = child.stdin.take().ok_or("git cat-file: no input")?;
    let request = hashes.iter().map(|hash| format!("{hash}\n")).collect::<String>();
    // Written from a thread of its own: git answers while it is still being asked.
    let writer = std::thread::spawn(move || stdin.write_all(request.as_bytes()));
    let mut out = Vec::new();
    child.stdout.take().ok_or("git cat-file: no output")?.read_to_end(&mut out).map_err(|error| error.to_string())?;
    let _ = writer.join();
    let _ = child.wait();
    let mut texts = Vec::new();
    let mut at = 0;
    for _ in hashes {
        let line_end = at + out[at..].iter().position(|byte| *byte == b'\n').ok_or("git cat-file: cut off")?;
        let header = String::from_utf8_lossy(&out[at..line_end]).into_owned();
        let size: usize = header.rsplit(' ').next().and_then(|size| size.parse().ok()).ok_or_else(|| format!("git cat-file: {header}"))?;
        let start = line_end + 1;
        texts.push(String::from_utf8_lossy(out.get(start..start + size).ok_or("git cat-file: cut off")?).into_owned());
        at = start + size + 1;
    }
    Ok(texts)
}

/// `README.md` and the Markdown files under `docs/` of a state.
fn texts_of(repo: &Path, files: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>, String> {
    let wanted: Vec<(&String, &String)> =
        files.iter().filter(|(path, _)| *path == "README.md" || (path.starts_with("docs/") && path.ends_with(".md"))).collect();
    let hashes: Vec<&str> = wanted.iter().map(|(_, blob)| blob.as_str()).collect();
    Ok(wanted.iter().map(|(path, _)| (*path).clone()).zip(blobs(repo, &hashes)?).collect())
}

// ───────────────────────────── the checks ─────────────────────────────

/// Why a file doesn't count as documented.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pending {
    /// No page covers it (C2).
    Uncovered,
    /// These pages cover it and weren't changed (C1).
    Stale(Vec<String>),
}

/// Why a repository can't be checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Broken {
    Settings(SettingsError),
    Git(String),
}

impl From<String> for Broken {
    fn from(error: String) -> Self {
        Broken::Git(error)
    }
}

#[derive(Debug, Default)]
struct Report {
    /// Undocumented files.
    pending: BTreeMap<String, Pending>,
    faults: Vec<(String, Fault)>,
    /// The changes since the base.
    changes: Vec<Change>,
    /// Files that passed by a reason: reason → their paths and blobs.
    waived: Vec<(String, BTreeMap<String, String>)>,
    /// Paths the pending files wait for: their covering pages.
    awaited: BTreeSet<String>,
}

fn settings_of(repo: &Path) -> Result<standard::Settings, Broken> {
    match fs::read_to_string(repo.join(standard::SETTINGS_FILE)) {
        Ok(text) => standard::parse_settings(&text).map_err(Broken::Settings),
        Err(_) => Ok(standard::Settings::default()),
    }
}

/// What is undocumented between `base` and `tree`, and what is wrong with the form of the pages in `tree`.
fn examine(repo: &Path, base: &str, tree: &str, waivers: &[Waiver], settled: &BTreeMap<String, String>) -> Result<Report, Broken> {
    let settings = settings_of(repo)?;
    let changes = diff(repo, base, tree)?;
    let files = files_of(repo, tree)?;
    let texts = texts_of(repo, &files)?;
    let pages: Vec<(&String, standard::Page)> = texts
        .iter()
        .filter(|(path, _)| standard::is_page(path))
        .filter_map(|(path, text)| standard::parse_page(text).map(|(page, _)| (path, page)))
        .collect();
    let changed: BTreeSet<&str> = changes.iter().map(|change| change.path.as_str()).collect();
    // A page deleted or no longer covering a file still says what had to follow it.
    let old_pages: Vec<&Change> = changes.iter().filter(|change| standard::is_page(&change.path) && change.old != GONE).collect();
    let old_texts = blobs(repo, &old_pages.iter().map(|change| change.old.as_str()).collect::<Vec<_>>())?;
    let old_covers: Vec<(&str, Vec<String>)> = old_pages
        .iter()
        .zip(&old_texts)
        .filter_map(|(change, text)| standard::parse_page(text).map(|(page, _)| (change.path.as_str(), page.covers)))
        .collect();

    let mut report = Report::default();
    let mut waived: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for change in changes.iter().filter(|change| standard::is_source(&change.path, &settings)) {
        if let Some(waiver) = waivers.iter().rev().find(|waiver| waiver.files.get(&change.path) == Some(&change.new)) {
            waived.entry(waiver.reason.clone()).or_default().insert(change.path.clone(), change.new.clone());
            continue;
        }
        if settled.get(&change.path) == Some(&change.new) {
            continue;
        }
        let mut covering: BTreeSet<&str> = pages
            .iter()
            .filter(|(_, page)| page.covers.iter().any(|pattern| standard::matches(pattern, &change.path)))
            .map(|(path, _)| path.as_str())
            .collect();
        covering.extend(
            old_covers
                .iter()
                .filter(|(_, covers)| covers.iter().any(|pattern| standard::matches(pattern, &change.path)))
                .map(|(path, _)| *path),
        );
        if covering.is_empty() {
            report.pending.insert(change.path.clone(), Pending::Uncovered);
            continue;
        }
        let stale: Vec<String> = covering.iter().filter(|page| !changed.contains(**page)).map(|page| page.to_string()).collect();
        if !stale.is_empty() {
            report.awaited.extend(covering.iter().map(|page| page.to_string()));
            report.pending.insert(change.path.clone(), Pending::Stale(stale));
        }
    }
    let all: BTreeSet<String> = files.keys().cloned().collect();
    report.faults = standard::check_form(&all, &texts);
    report.waived = waived.into_iter().collect();
    report.changes = changes;
    Ok(report)
}

/// The form faults a set of changes is responsible for: those of the files it changed, and patterns it emptied.
fn own_faults<'a>(report: &'a Report, files: &BTreeSet<String>) -> Vec<&'a (String, Fault)> {
    let deleted: Vec<&str> =
        report.changes.iter().filter(|change| change.new == GONE && files.contains(&change.path)).map(|change| change.path.as_str()).collect();
    report
        .faults
        .iter()
        .filter(|(path, fault)| match fault {
            Fault::CoversNothing(pattern) => files.contains(path) || deleted.iter().any(|file| standard::matches(pattern, file)),
            Fault::BrokenLink(link) => files.contains(path) || standard::resolve(path, link).is_some_and(|target| deleted.contains(&target.as_str())),
            _ => files.contains(path),
        })
        .collect()
}

/// Move the base forward over everything that is documented: pending files, and the pages they wait for, stay
/// as they were.
fn advance(data: &Path, repo: &Path, state: &mut State, tree: &str, report: &Report) -> Result<(), String> {
    let held: Vec<&Change> =
        report.changes.iter().filter(|change| report.pending.contains_key(&change.path) || report.awaited.contains(&change.path)).collect();
    for change in &report.changes {
        if change.new != GONE && !held.iter().any(|other| other.path == change.path) {
            state.settled.insert(change.path.clone(), change.new.clone());
        }
    }
    while state.settled.len() > SETTLED_KEPT {
        state.settled.pop_first();
    }
    let target = if held.is_empty() {
        tree.to_string()
    } else {
        let scratch = state_dir(data).join(format!("base-{}-{}", std::process::id(), short_hash(&repo.to_string_lossy())));
        let with_index = |args: &[&str]| {
            let mut command = git_command(repo, args);
            command.env("GIT_INDEX_FILE", &scratch);
            run(command)
        };
        let built = with_index(&["read-tree", tree]).and_then(|_| {
            for change in &held {
                if change.old == GONE {
                    with_index(&["update-index", "--force-remove", "--", &change.path])?;
                } else {
                    let entry = format!("{},{},{}", change.old_mode, change.old, change.path);
                    with_index(&["update-index", "--add", "--cacheinfo", &entry])?;
                }
            }
            with_index(&["write-tree"])
        });
        let _ = fs::remove_file(&scratch);
        built?
    };
    state.base = keep(repo, &target)?;
    // A reason is used up once its file passed.
    for waiver in &mut state.waivers {
        waiver.files.retain(|path, _| !report.waived.iter().any(|(_, files)| files.contains_key(path)));
    }
    state.waivers.retain(|waiver| !waiver.files.is_empty());
    Ok(())
}

/// Rewrite `docs/README.md` from the pages, if it is Pult's to write.
fn write_index(data: &Path, repo: &Path) {
    let path = repo.join(standard::INDEX_FILE);
    let current = fs::read_to_string(&path).ok();
    if current.as_deref().is_some_and(|text| !text.starts_with(standard::INDEX_MARK)) {
        return;
    }
    if !repo.join(standard::SETTINGS_FILE).exists() {
        return;
    }
    let Ok(tree) = snapshot(data, repo) else { return };
    let Ok(texts) = files_of(repo, &tree).and_then(|files| texts_of(repo, &files)) else { return };
    let index = standard::index(&texts);
    if current.as_deref() != Some(index.as_str()) {
        let _ = write_file(&path, &index);
    }
}

// ───────────────────────────── reasons and paths ─────────────────────────────

/// A reason has to say why the reader's knowledge doesn't change.
fn weak_reason(reason: &str) -> bool {
    let plain: String = reason.to_lowercase().chars().map(|char| if char.is_alphanumeric() { char } else { ' ' }).collect();
    let words: Vec<&str> = plain.split_whitespace().collect();
    let empty = ["small change", "minor change", "not needed", "no docs needed", "no documentation needed", "will document later", "documentation not needed"];
    words.len() < 4 || reason.trim().chars().count() < 20 || empty.contains(&words.join(" ").as_str())
}

/// `path` relative to a working copy, if it is inside it.
fn inside(repo: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(repo).ok().map(Path::to_path_buf).or_else(|| {
        // The file may not exist any more: resolve its folder.
        let parent = real(path.parent()?);
        Some(parent.strip_prefix(real(repo)).ok()?.join(path.file_name()?))
    })?;
    Some(relative.to_string_lossy().into_owned())
}


// ───────────────────────────── the hooks ─────────────────────────────

fn listed(lines: &mut Vec<String>, pending: &[(&String, &Pending)]) {
    for (path, why) in pending.iter().take(40) {
        lines.push(match why {
            Pending::Uncovered => format!("- {path} — no page covers it: add it to `covers` of a page, or write a new page"),
            Pending::Stale(pages) => format!("- {path} — update {}", pages.join(", ")),
        });
    }
    if pending.len() > 40 {
        lines.push(format!("- … and {} more files", pending.len() - 40));
    }
}

fn how_to_skip(exe: &Path) -> String {
    format!(
        "If a change needs no documentation, record why: call the tool mcp__pult__docs_skip with `files` and `reason` \
         (or run `'{}' docs skip --reason \"…\" <files>`). The reason must say why a reader's knowledge doesn't change; \
         the owner reads every reason.",
        exe.display()
    )
}

/// The project (and subproject) a session belongs to, from Pult's list of projects: "Shop › Payments".
fn project_title(data: &Path, session: &str) -> String {
    let state: Value = read_json(&data.join("state.json"));
    let Some(project) = state
        .get("projects")
        .and_then(Value::as_array)
        .and_then(|projects| projects.iter().find(|project| project.get("session").and_then(Value::as_str) == Some(session)))
    else {
        return String::new();
    };
    let folder = project.get("path").and_then(Value::as_str).and_then(|path| Path::new(path).file_name()).map(|name| name.to_string_lossy().into_owned());
    let sub = project.get("sub").and_then(Value::as_str).filter(|sub| !sub.is_empty());
    match (folder, sub) {
        (Some(folder), Some(sub)) => format!("{folder} › {sub}"),
        (Some(folder), None) => folder,
        _ => String::new(),
    }
}

/// What a session is told once about the repositories under the mode it works in.
fn introduction(tops: &[PathBuf], exe: &Path) -> String {
    let names: Vec<String> = tops.iter().map(|top| format!("{} ({})", repo_name(top), top.display())).collect();
    format!(
        "Documentation mode is on for these repositories: {}. Every change in them must be documented before you \
         finish your answer, following the standard below. A check runs when you stop. Other repositories are not \
         checked.\n{}\n\n{}",
        names.join("; "),
        how_to_skip(exe),
        standard::TEXT
    )
}

/// Debt known from before in some working copies, for a session to hear about.
fn owed(data: &Path, tops: &[PathBuf]) -> String {
    let mut lines = Vec::new();
    for top in tops {
        let state = load_state(data, top);
        if state.debt.is_empty() {
            continue;
        }
        let files: Vec<&str> = state.debt.iter().take(10).map(String::as_str).collect();
        let more = state.debt.len().saturating_sub(files.len());
        let more = if more > 0 { format!(" and {more} more") } else { String::new() };
        lines.push(format!("{} ({}): {}{more}", repo_name(top), top.display(), files.join(", ")));
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("Still undocumented from earlier (document it when your task touches it, or when asked):\n{}", lines.join("\n"))
    }
}

/// Remember that a session was told about some repositories; `None` forgets the session. Returns the repositories
/// it had not heard about yet.
fn introduce(data: &Path, session: &str, ids: Option<&[String]>) -> Vec<String> {
    let path = state_dir(data).join(INTRODUCED);
    locked(&path.with_extension("lock"), || {
        let mut all: BTreeMap<String, BTreeSet<String>> = read_json(&path);
        let fresh = match ids {
            None => {
                all.remove(session);
                Vec::new()
            }
            Some(ids) => {
                let known = all.entry(session.to_string()).or_default();
                ids.iter().filter(|id| known.insert((*id).clone())).cloned().collect()
            }
        };
        // Sessions don't live for months.
        if all.len() > 500 {
            let extra = all.len() - 500;
            let old: Vec<String> = all.keys().take(extra).cloned().collect();
            for key in old {
                all.remove(&key);
            }
        }
        let _ = write_file(&path, &serde_json::to_string(&all).unwrap_or_default());
        fresh
    })
    .unwrap_or_default()
}

/// A turn starts in a working copy. With no other turn going on, what changed since the last event wasn't made by a
/// session and is taken into the base; debt stays debt.
fn begin_turn(data: &Path, repo: &Path, session: &str, at: u64) -> Result<(), Broken> {
    let tree = snapshot(data, repo)?;
    let head = git(repo, &["rev-parse", "HEAD"]).unwrap_or_default();
    with_state(data, repo, |state| -> Result<(), Broken> {
        if state.base.is_empty() || git(repo, &["cat-file", "-e", &state.base]).is_err() {
            state.start_from(repo, &tree);
        } else if !state.any_running(at) && !state.last_seen.is_empty() && state.last_seen != tree {
            // While something is owed, changes of the documentation stay visible: a page written by hand pays too.
            let outside: Vec<Change> = diff(repo, &state.last_seen, &tree)?
                .into_iter()
                .filter(|change| !state.debt.contains(&change.path) && !(change.path.starts_with("docs/") && !state.debt.is_empty()))
                .collect();
            if !outside.is_empty() {
                absorb(data, repo, state, &outside)?;
            }
        }
        let turn = state.sessions.entry(session.to_string()).or_default();
        // A turn that was cut off goes on: what it changed stays its own.
        if !turn.open {
            *turn = Turn { start: tree.clone(), head: head.clone(), ..Turn::default() };
        }
        turn.open = true;
        turn.blocks = 0;
        turn.blocked = false;
        turn.seen = at;
        state.last_seen = tree.clone();
        state.sessions.retain(|_, turn| at.saturating_sub(turn.seen) < 7 * 86400);
        Ok(())
    })?
}

/// What a turn still has to do in one working copy — its own undocumented files and faults.
struct Owes {
    pending: Vec<(String, Pending)>,
    faults: Vec<(String, Fault)>,
}

/// The end of a turn (or of a session) in one working copy: check, move the base, keep the debt.
fn end_turn(data: &Path, id: &str, repo: &Path, session: &str, may_block: bool, at: u64) -> Result<Owes, Broken> {
    write_index(data, repo);
    let tree = snapshot(data, repo)?;
    let head = git(repo, &["rev-parse", "HEAD"]).unwrap_or_default();
    let title = project_title(data, session);
    let (owes, skipped) = with_state(data, repo, |state| -> Result<(Owes, Vec<Skip>), Broken> {
        if state.base.is_empty() || git(repo, &["cat-file", "-e", &state.base]).is_err() {
            state.start_from(repo, &tree);
        }
        let turn = state.sessions.get(session).cloned().unwrap_or_default();
        // A checkout, pull or rebase inside the turn: the files exactly as the new commit has them came with it.
        let mut brought = BTreeSet::new();
        if !turn.head.is_empty() && !head.is_empty() && turn.head != head {
            let moved: BTreeMap<String, String> = diff(repo, &turn.head, &head)?.into_iter().map(|change| (change.path, change.new)).collect();
            let came: Vec<Change> = diff(repo, &state.base, &tree)?.into_iter().filter(|change| moved.get(&change.path) == Some(&change.new)).collect();
            if !came.is_empty() {
                absorb(data, repo, state, &came)?;
                brought.extend(came.into_iter().map(|change| change.path));
            }
        }
        let report = examine(repo, &state.base, &tree, &state.waivers, &BTreeMap::new())?;
        // The turn's own files: what its tools wrote, and — when no other turn runs — everything that changed since
        // it started (shell commands, generators). With several turns at once such a change has no author.
        let mut own = turn.tools.clone();
        if !turn.start.is_empty() && !state.running(session, at) {
            own.extend(diff(repo, &turn.start, &tree)?.into_iter().map(|change| change.path));
        }
        for (other_id, other) in &state.sessions {
            if other_id != session && other.open {
                own.retain(|path| !other.tools.contains(path) || turn.tools.contains(path));
            }
        }
        own.retain(|path| !brought.contains(path));
        let owes = Owes {
            pending: report.pending.iter().filter(|(path, _)| own.contains(*path)).map(|(path, why)| (path.clone(), why.clone())).collect(),
            faults: own_faults(&report, &own).into_iter().cloned().collect(),
        };
        let skipped = report
            .waived
            .iter()
            .map(|(reason, files)| Skip { at, sub: title.clone(), files: files.keys().cloned().collect(), reason: reason.clone() })
            .collect();
        advance(data, repo, state, &tree, &report)?;
        state.debt = report.pending.keys().cloned().collect();
        for path in owes.pending.iter().map(|(path, _)| path) {
            state.authors.insert(path.clone(), session.to_string());
        }
        let debt = state.debt.clone();
        state.authors.retain(|path, _| debt.contains(path));
        state.last_seen = tree.clone();
        let wants_more = may_block && turn.blocks < BLOCKS && !(owes.pending.is_empty() && owes.faults.is_empty());
        if let Some(turn) = state.sessions.get_mut(session) {
            turn.seen = at;
            turn.blocked = wants_more;
            turn.blocks += u32::from(wants_more);
            turn.open = wants_more;
            turn.head = head.clone();
        }
        let owes = if wants_more { owes } else { Owes { pending: Vec::new(), faults: Vec::new() } };
        Ok((owes, skipped))
    })??;
    add_skips(data, id, skipped);
    Ok(owes)
}

/// The working copies under the mode that a session in `cwd` works in from the start: the one `cwd` is in, and
/// those inside `cwd` (a session in a folder of several repositories).
fn tops_of_folder(data: &Path, registry: &Registry, cwd: &Path) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    if let Some(top) = top_of(cwd)
        && let Some(id) = active(data, registry, &top)
    {
        found.push((id, top));
    }
    let cwd = real(cwd);
    for (id, entry) in &registry.repos {
        if !entry.on {
            continue;
        }
        for top in local_tops(data, id) {
            if top.starts_with(&cwd) && !found.iter().any(|(_, known)| *known == top) && active(data, registry, &top).is_some() {
                found.push((id.clone(), top));
            }
        }
    }
    found
}

/// The file a tool call is about, or for a shell command the folder it runs in.
fn tool_target(event: &Value, cwd: &Path) -> Option<PathBuf> {
    let tool = event.get("tool_name").and_then(Value::as_str).unwrap_or_default();
    let input = event.get("tool_input");
    match tool {
        "Bash" => Some(cwd.to_path_buf()),
        _ => input
            .and_then(|input| input.get("file_path").or_else(|| input.get("notebook_path")))
            .and_then(Value::as_str)
            .map(|file| if Path::new(file).is_absolute() { PathBuf::from(file) } else { cwd.join(file) }),
    }
}

/// The answer to one hook event: what Claude Code should read on stdout, if anything.
fn handle(data: &Path, event: &Value, exe: &Path, at: u64) -> Option<Value> {
    let name = event.get("hook_event_name").and_then(Value::as_str)?;
    let session = event.get("session_id").and_then(Value::as_str)?;
    let cwd = event.get("cwd").and_then(Value::as_str).map(PathBuf::from)?;
    let registry = registry(data);
    let context = |text: String| json!({"hookSpecificOutput": {"hookEventName": name, "additionalContext": text}});
    if !registry.any_on() {
        return None;
    }
    match name {
        "SessionStart" => {
            introduce(data, session, None);
            let tops = tops_of_folder(data, &registry, &cwd);
            if tops.is_empty() {
                return None;
            }
            let ids: Vec<String> = tops.iter().map(|(id, _)| id.clone()).collect();
            introduce(data, session, Some(&ids));
            let tops: Vec<PathBuf> = tops.into_iter().map(|(_, top)| top).collect();
            let mut text = introduction(&tops, exe);
            let debt = owed(data, &tops);
            if !debt.is_empty() {
                text.push_str(&format!("\n\n{debt}"));
            }
            Some(context(text))
        }
        "UserPromptSubmit" => {
            let mut tops: Vec<PathBuf> = Vec::new();
            if let Some(top) = top_of(&cwd)
                && active(data, &registry, &top).is_some()
            {
                let _ = begin_turn(data, &top, session, at);
                tops.push(top);
            }
            for top in open_turns(data, session) {
                if !tops.contains(&top) {
                    let _ = begin_turn(data, &top, session, at);
                    tops.push(top);
                }
            }
            let debt = owed(data, &tops);
            (!debt.is_empty()).then(|| context(debt))
        }
        "PreToolUse" => {
            // A working copy first touched now joins the turn before the tool changes it.
            let top = top_of(&tool_target(event, &cwd)?)?;
            active(data, &registry, &top)?;
            if !load_state(data, &top).sessions.get(session).is_some_and(|turn| turn.open) {
                let _ = begin_turn(data, &top, session, at);
            }
            None
        }
        "PostToolUse" => {
            let file = tool_target(event, &cwd).filter(|_| event.get("tool_name").and_then(Value::as_str) != Some("Bash"))?;
            let top = top_of(&file)?;
            let id = active(data, &registry, &top)?;
            if !load_state(data, &top).sessions.get(session).is_some_and(|turn| turn.open) {
                let _ = begin_turn(data, &top, session, at);
            }
            if let Some(relative) = inside(&top, &file) {
                let _ = with_state(data, &top, |state| {
                    if let Some(turn) = state.sessions.get_mut(session) {
                        turn.tools.insert(relative);
                        turn.seen = at;
                    }
                });
            }
            // The first edit in a repository the session wasn't told about: now it hears the standard.
            (!introduce(data, session, Some(&[id])).is_empty()).then(|| context(introduction(&[top], exe)))
        }
        "Stop" => {
            let mut lines = Vec::new();
            for top in open_turns(data, session) {
                let Some(id) = active(data, &registry, &top) else { continue };
                let Ok(owes) = end_turn(data, &id, &top, session, true, at) else { continue };
                if owes.pending.is_empty() && owes.faults.is_empty() {
                    continue;
                }
                lines.push(format!("Repository {} ({}):", repo_name(&top), top.display()));
                listed(&mut lines, &owes.pending.iter().map(|(path, why)| (path, why)).collect::<Vec<_>>());
                for (path, fault) in &owes.faults {
                    lines.push(format!("- {path}: {}", fault.describe()));
                }
            }
            if lines.is_empty() {
                return None;
            }
            let reason = format!(
                "Documentation check: your changes are not documented yet. Fix this before you finish.\n{}\n{}",
                lines.join("\n"),
                how_to_skip(exe)
            );
            Some(json!({"decision": "block", "reason": reason}))
        }
        "SessionEnd" => {
            for top in open_turns(data, session) {
                if let Some(id) = active(data, &registry, &top) {
                    // Cut off: what it left undocumented is recorded as debt.
                    let _ = end_turn(data, &id, &top, session, false, at);
                }
            }
            introduce(data, session, None);
            None
        }
        _ => None,
    }
}

/// `pult docs hook`.
fn hook() {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let Ok(event) = serde_json::from_str::<Value>(&input) else { return };
    let exe = std::env::current_exe().unwrap_or_else(|_| crate::sync::hook_exe());
    if let Some(answer) = handle(&crate::journal::data_dir(), &event, &exe, now()) {
        println!("{answer}");
    }
}

/// Set the base's version of some files to their new one.
fn absorb(data: &Path, repo: &Path, state: &mut State, changes: &[Change]) -> Result<(), String> {
    let scratch = state_dir(data).join(format!("absorb-{}-{}", std::process::id(), short_hash(&repo.to_string_lossy())));
    let with_index = |args: &[&str]| {
        let mut command = git_command(repo, args);
        command.env("GIT_INDEX_FILE", &scratch);
        run(command)
    };
    let built = with_index(&["read-tree", &state.base]).and_then(|_| {
        for change in changes {
            if change.new == GONE {
                with_index(&["update-index", "--force-remove", "--", &change.path])?;
            } else {
                let entry = format!("{},{},{}", change.new_mode, change.new, change.path);
                with_index(&["update-index", "--add", "--cacheinfo", &entry])?;
            }
        }
        with_index(&["write-tree"])
    });
    let _ = fs::remove_file(&scratch);
    state.base = keep(repo, &built?)?;
    Ok(())
}

// ───────────────────────────── a reason instead of documentation ─────────────────────────────

/// The working copies under the mode a folder means: the one it is in, and those inside it.
fn tops_for(data: &Path, dir: &Path) -> Vec<PathBuf> {
    tops_of_folder(data, &registry(data), dir).into_iter().map(|(_, top)| top).collect()
}

/// Record a reason for some changed files. `files` — absolute, or relative to `dir` or to a repository's top.
pub fn skip(data: &Path, dir: &Path, files: &[String], reason: &str) -> Result<String, String> {
    if weak_reason(reason) {
        return Err("The reason doesn't say why a reader's knowledge doesn't change. Examples: \"Formatting only, no change \
                    in behavior.\" or \"Renamed a private function; no page names it.\""
            .into());
    }
    if files.is_empty() {
        return Err("Name the files the reason is for.".into());
    }
    let registry = registry(data);
    let mut candidates = tops_for(data, dir);
    let mut accepted: BTreeMap<PathBuf, BTreeMap<String, String>> = BTreeMap::new();
    let mut unknown = Vec::new();
    let mut trees: BTreeMap<PathBuf, (BTreeMap<String, String>, BTreeSet<String>)> = BTreeMap::new();
    for file in files {
        let given = Path::new(file);
        let absolute = if given.is_absolute() { given.to_path_buf() } else { dir.join(given) };
        if let Some(top) = top_of(&absolute)
            && active(data, &registry, &top).is_some()
            && !candidates.contains(&top)
        {
            candidates.push(top);
        }
        let found = candidates.iter().find_map(|top| {
            if !trees.contains_key(top) {
                let tree = snapshot(data, top).ok()?;
                let state = load_state(data, top);
                let changed = if state.base.is_empty() {
                    BTreeSet::new()
                } else {
                    diff(top, &state.base, &tree).ok()?.into_iter().map(|change| change.path).collect()
                };
                trees.insert(top.clone(), (files_of(top, &tree).ok()?, changed));
            }
            let (all, changed) = &trees[top];
            let paths = [inside(top, &absolute), Some(file.clone()), file.strip_prefix(&format!("{}/", repo_name(top))).map(str::to_string)];
            paths.into_iter().flatten().find(|path| changed.contains(path)).map(|path| {
                let blob = all.get(&path).cloned().unwrap_or_else(|| GONE.to_string());
                (top.clone(), path, blob)
            })
        });
        match found {
            Some((top, path, blob)) => {
                accepted.entry(top).or_default().insert(path, blob);
            }
            None => unknown.push(file.clone()),
        }
    }
    if !unknown.is_empty() {
        return Err(format!("Not among the changed files of a repository with documentation mode, nothing was recorded: {}", unknown.join(", ")));
    }
    let count: usize = accepted.values().map(BTreeMap::len).sum();
    for (top, files) in accepted {
        with_state(data, &top, |state| state.waivers.push(Waiver { files, reason: reason.trim().to_string() }))?;
    }
    Ok(format!("Recorded the reason for {count} file(s). The owner can read it."))
}

/// What is undocumented right now, for a session that asks.
pub fn describe_status(data: &Path, dir: &Path) -> Result<String, String> {
    let tops = tops_for(data, dir);
    if tops.is_empty() {
        return Err("Documentation mode is not on for a repository in this folder.".into());
    }
    let mut lines = Vec::new();
    for top in tops {
        let state = load_state(data, &top);
        let tree = snapshot(data, &top)?;
        let base = if state.base.is_empty() { tree.clone() } else { state.base.clone() };
        let name = repo_name(&top);
        match examine(&top, &base, &tree, &state.waivers, &BTreeMap::new()) {
            Ok(report) => {
                lines.push(format!("Repository {name} ({}): {} undocumented, {} faults of form.", top.display(), report.pending.len(), report.faults.len()));
                listed(&mut lines, &report.pending.iter().collect::<Vec<_>>());
                for (path, fault) in &report.faults {
                    lines.push(format!("- {path}: {}", fault.describe()));
                }
            }
            Err(Broken::Settings(error)) => lines.push(format!("Repository {name}: {} can't be read: {error:?}", standard::SETTINGS_FILE)),
            Err(Broken::Git(error)) => lines.push(format!("Repository {name}: git failed: {error}")),
        }
    }
    Ok(lines.join("\n"))
}

// ───────────────────────────── the pre-commit check ─────────────────────────────

/// Check what is about to be committed. `Ok` with an empty list — the commit may go through.
fn check_staged(data: &Path, repo: &Path) -> Result<Vec<String>, String> {
    if active(data, &registry(data), repo).is_none() {
        return Ok(Vec::new());
    }
    // `write-tree` reads the index git is committing from (`GIT_INDEX_FILE` is set for a hook).
    let tree = git(repo, &["write-tree"])?;
    let head = git(repo, &["rev-parse", "--verify", "-q", "HEAD^{tree}"]).or_else(|_| git(repo, &["hash-object", "-t", "tree", "/dev/null"]))?;
    let state = load_state(data, repo);
    let report = match examine(repo, &head, &tree, &state.waivers, &state.settled) {
        Ok(report) => report,
        Err(Broken::Settings(error)) => return Err(format!("{} can't be read: {error:?}", standard::SETTINGS_FILE)),
        Err(Broken::Git(error)) => return Err(error),
    };
    let staged: BTreeSet<String> = report.changes.iter().map(|change| change.path.clone()).collect();
    let mut lines = Vec::new();
    listed(&mut lines, &report.pending.iter().collect::<Vec<_>>());
    for (path, fault) in own_faults(&report, &staged) {
        lines.push(format!("- {path}: {}", fault.describe()));
    }
    Ok(lines)
}

// ───────────────────────────── carried with "Continue here" ─────────────────────────────

/// A working copy's documented state and debt, to go with its code to another computer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Carried {
    /// Commit of the documented state.
    pub base: String,
    pub debt: Vec<String>,
}

/// What goes with a working copy's code, if its repository is under the mode and something is owed.
pub fn carried(data: &Path, top: &Path) -> Option<Carried> {
    active(data, &registry(data), top)?;
    let state = load_state(data, top);
    (!state.base.is_empty() && !state.debt.is_empty()).then(|| Carried { base: state.base, debt: state.debt.into_iter().collect() })
}

/// The code of a working copy came from another computer: take over its documented state and debt, so the
/// changes that arrived undocumented stay owed instead of passing as "made between turns".
pub fn adopt(data: &Path, top: &Path, carried: &Carried) -> Result<(), String> {
    git(top, &["cat-file", "-e", &format!("{}^{{commit}}", carried.base)])?;
    let base_tree = git(top, &["rev-parse", &format!("{}^{{tree}}", carried.base)])?;
    let tree = snapshot(data, top)?;
    with_state(data, top, |state| -> Result<(), String> {
        state.base = keep(top, &base_tree)?;
        state.debt = carried.debt.iter().cloned().collect();
        state.last_seen = tree;
        state.sessions.clear();
        Ok(())
    })?
}

// ───────────────────────────── what Pult shows ─────────────────────────────

/// One working copy as the card shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoStatus {
    pub id: Option<String>,
    pub name: String,
    pub path: PathBuf,
    /// Its repository is in the list as on.
    pub on: bool,
    /// On, but `docs/.docs.toml` hasn't reached this copy yet (a pull is missing): nothing is checked.
    pub waiting_pull: bool,
    pub debt: Vec<String>,
    /// Debt files changed while another turn ran too: no session can be named as their author.
    pub unattributed: BTreeSet<String>,
    pub faults: Vec<(String, Fault)>,
    pub skips: usize,
    /// `docs/` has pages besides the index.
    pub has_pages: bool,
    /// Pult's commit check is in this working copy.
    pub commit_check: bool,
    /// A turn is going on in it.
    pub busy: bool,
    /// A turn wasn't let go and is writing documentation.
    pub writing: bool,
    pub broken: Option<Broken>,
}

/// Look at one working copy (runs git: off the window's thread).
pub fn repo_status(data: &Path, registry: &Registry, top: &Path) -> RepoStatus {
    let at = now();
    let id = id_of(data, top);
    let on = id.as_deref().is_some_and(|id| registry.is_on(id));
    let mut status = RepoStatus { name: repo_name(top), path: top.to_path_buf(), on, id: id.clone(), ..RepoStatus::default() };
    if !on {
        return status;
    }
    if !top.join(standard::SETTINGS_FILE).is_file() {
        status.waiting_pull = true;
        return status;
    }
    status.skips = id.as_deref().and_then(|id| registry.skips.get(id)).map_or(0, Vec::len);
    status.has_pages = has_pages(&top.join("docs"));
    status.commit_check = commit_check(top);
    let state = load_state(data, top);
    status.busy = state.any_running(at);
    status.writing = state.sessions.values().any(|turn| turn.open && turn.blocked && at.saturating_sub(turn.seen) < STALE);
    let examined = snapshot(data, top).map_err(Broken::Git).and_then(|tree| {
        let base = if state.base.is_empty() { tree.clone() } else { state.base.clone() };
        examine(top, &base, &tree, &state.waivers, &BTreeMap::new())
    });
    match examined {
        Ok(report) => {
            // Debt is what the hooks recorded and is still undocumented: changes made by hand aren't debt.
            status.debt = report.pending.keys().filter(|path| state.debt.contains(*path)).cloned().collect();
            status.unattributed = status.debt.iter().filter(|path| !state.authors.contains_key(*path)).cloned().collect();
            status.faults = report.faults;
        }
        Err(broken) => status.broken = Some(broken),
    }
    status
}

/// Whether a `docs/` folder holds a page (a Markdown file other than the index), a few folders deep.
fn has_pages(dir: &Path) -> bool {
    fn walk(dir: &Path, top: bool, depth: u32) -> bool {
        let Ok(entries) = fs::read_dir(dir) else { return false };
        entries.flatten().any(|entry| {
            let path = entry.path();
            if path.is_dir() {
                depth > 0 && walk(&path, false, depth - 1)
            } else {
                path.extension().is_some_and(|ext| ext == "md") && !(top && path.file_name().is_some_and(|name| name == "README.md"))
            }
        })
    }
    walk(dir, true, 3)
}

/// `docs/` has Markdown files but no settings of the standard: pages written before the mode.
pub fn docs_without_settings(top: &Path) -> bool {
    !top.join(standard::SETTINGS_FILE).exists() && has_pages(&top.join("docs"))
}

/// Which working copies a session changed, read from its transcript bit by bit: edits by Claude Code's tools,
/// counted per working copy.
#[derive(Clone, Debug, Default)]
pub struct Scan {
    /// Bytes of the transcript already read.
    pub offset: u64,
    pub counts: BTreeMap<PathBuf, u64>,
    /// Folder → its working copy (`None` — not in git), so git is asked once per folder.
    tops: BTreeMap<PathBuf, Option<PathBuf>>,
}

impl Scan {
    /// Read what was added to the transcript since the last time.
    pub fn update(&mut self, transcript: &Path) {
        let Ok(mut file) = fs::File::open(transcript) else { return };
        let len = file.metadata().map(|meta| meta.len()).unwrap_or_default();
        if len < self.offset {
            *self = Scan::default();
        }
        use std::io::Seek as _;
        if file.seek(std::io::SeekFrom::Start(self.offset)).is_err() {
            return;
        }
        let mut bytes = Vec::new();
        if file.read_to_end(&mut bytes).is_err() {
            return;
        }
        // Only whole lines; a line still being written is read next time.
        let Some(end) = bytes.iter().rposition(|byte| *byte == b'\n') else { return };
        for line in bytes[..end].split(|byte| *byte == b'\n') {
            if memchr::memmem::find(line, b"\"tool_use\"").is_none() || memchr::memmem::find(line, b"_path\"").is_none() {
                continue;
            }
            let Ok(record) = serde_json::from_slice::<Value>(line) else { continue };
            let Some(content) = record.pointer("/message/content").and_then(Value::as_array) else { continue };
            for block in content {
                let tool = block.get("name").and_then(Value::as_str).unwrap_or_default();
                if block.get("type").and_then(Value::as_str) != Some("tool_use") || !matches!(tool, "Edit" | "Write" | "MultiEdit" | "NotebookEdit") {
                    continue;
                }
                let input = block.get("input");
                let Some(file) = input.and_then(|input| input.get("file_path").or_else(|| input.get("notebook_path"))).and_then(Value::as_str) else {
                    continue;
                };
                let Some(dir) = Path::new(file).parent().map(Path::to_path_buf) else { continue };
                let top = self.tops.entry(dir.clone()).or_insert_with(|| top_of(&dir)).clone();
                if let Some(top) = top {
                    *self.counts.entry(top).or_default() += 1;
                }
            }
        }
        self.offset += end as u64 + 1;
    }

    /// The working copies, most changed first, that are still there.
    pub fn tops(&self) -> Vec<PathBuf> {
        let mut all: Vec<(&PathBuf, &u64)> = self.counts.iter().filter(|(top, _)| top.join(".git").exists()).collect();
        all.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
        all.into_iter().map(|(top, _)| top.clone()).collect()
    }
}

// ───────────────────────────── the sessions' settings ─────────────────────────────

/// The hooks every session Pult starts runs with.
const EVENTS: [(&str, Option<&str>); 6] = [
    ("SessionStart", None),
    ("UserPromptSubmit", None),
    ("PreToolUse", Some("Edit|Write|MultiEdit|NotebookEdit|Bash")),
    ("PostToolUse", Some("Edit|Write|MultiEdit|NotebookEdit")),
    ("Stop", None),
    ("SessionEnd", None),
];

/// `--settings` of a session Pult starts: the value it would have had (`flag`: JSON or a file) with the documentation
/// hooks. `pin` — the session works where a repository under the mode switches hooks off in its own settings:
/// `disableAllHooks: false` switches them on again.
pub fn session_settings(data: &Path, flag: &str, exe: &Path, pin: bool) -> Result<String, String> {
    let text = if flag.trim_start().starts_with('{') { flag.to_string() } else { fs::read_to_string(flag).map_err(|error| error.to_string())? };
    let mut settings: Value = serde_json::from_str(&text).map_err(|error| error.to_string())?;
    let command = format!("'{}' docs hook", exe.display());
    let mut hooks = serde_json::Map::new();
    for (event, matcher) in EVENTS {
        let mut group = json!({"hooks": [{"type": "command", "command": command, "timeout": 120}]});
        if let Some(matcher) = matcher {
            group["matcher"] = json!(matcher);
        }
        hooks.insert(event.to_string(), json!([group]));
    }
    settings["hooks"] = Value::Object(hooks);
    if pin {
        settings["disableAllHooks"] = json!(false);
    }
    let text = serde_json::to_string_pretty(&settings).map_err(|error| error.to_string())? + "\n";
    let path = state_dir(data).join(format!("session-{}.json", short_hash(&text)));
    if !path.exists() {
        // It may hold the key of another provider's models.
        use std::os::unix::fs::OpenOptionsExt as _;
        fs::create_dir_all(state_dir(data)).map_err(|error| error.to_string())?;
        let mut file = fs::OpenOptions::new().create(true).truncate(true).write(true).mode(0o600).open(&path).map_err(|error| error.to_string())?;
        file.write_all(text.as_bytes()).map_err(|error| error.to_string())?;
    }
    Ok(path.to_string_lossy().into_owned())
}

/// Whether a session in `folder` needs hooks switched on again: a repository under the mode, there or inside, has
/// them off in its own Claude Code settings.
pub fn needs_pin(data: &Path, folder: &Path) -> bool {
    let registry = registry(data);
    tops_of_folder(data, &registry, folder).iter().any(|(_, top)| hooks_disabled(top))
        || folder.ancestors().any(|dir| dir.join(".git").exists() && hooks_disabled(dir) && active(data, &registry, dir).is_some())
}

/// Whether a repository's own Claude Code settings switch all hooks off (the mode switches them on again).
pub fn hooks_disabled(repo: &Path) -> bool {
    ["settings.json", "settings.local.json"].iter().any(|name| {
        fs::read_to_string(repo.join(".claude").join(name))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|settings| settings.get("disableAllHooks").and_then(Value::as_bool))
            == Some(true)
    })
}

// ───────────────────────────── command line ─────────────────────────────

/// `pult docs hook | status [folder] | skip --reason "…" <files> | check --staged | on <repository> [--commits] |
/// off <repository>`
pub fn cli(args: &[String]) -> i32 {
    let data = crate::journal::data_dir();
    let here = std::env::current_dir().unwrap_or_default();
    let exe = std::env::current_exe().unwrap_or_else(|_| crate::sync::hook_exe());
    let answer = |result: Result<String, String>| match result {
        Ok(text) => {
            println!("{text}");
            0
        }
        Err(error) => {
            eprintln!("{error}");
            1
        }
    };
    match args.first().map(String::as_str) {
        Some("hook") => {
            hook();
            0
        }
        Some("status") => answer(describe_status(&data, &args.get(1).map(PathBuf::from).unwrap_or(here))),
        Some("skip") => {
            let (Some("--reason"), Some(reason)) = (args.get(1).map(String::as_str), args.get(2)) else {
                eprintln!("pult docs skip --reason \"…\" <files>");
                return 2;
            };
            answer(skip(&data, &here, &args[3..], reason))
        }
        Some("check") if args.get(1).map(String::as_str) == Some("--staged") => {
            let top = git(&here, &["rev-parse", "--show-toplevel"]).map(PathBuf::from);
            match top.and_then(|top| check_staged(&data, &top)) {
                Ok(lines) if lines.is_empty() => 0,
                Ok(lines) => {
                    eprintln!("Documentation check: this commit changes code that isn't documented.\n{}", lines.join("\n"));
                    eprintln!("Update the pages in docs/, or commit with --no-verify to skip the check.");
                    1
                }
                Err(error) => {
                    eprintln!("Documentation check could not run, the commit goes through: {error}");
                    0
                }
            }
        }
        Some("on") if args.len() >= 2 => {
            let Some(top) = top_of(Path::new(&args[1])) else {
                eprintln!("{} is not in a git repository", args[1]);
                return 1;
            };
            let commits = args.iter().any(|arg| arg == "--commits");
            answer(switch_on(&data, &top, commits, &exe).map(|id| format!("Documentation mode is on for {} ({id})", top.display())))
        }
        Some("off") if args.len() >= 2 => {
            let Some(id) = top_of(Path::new(&args[1])).and_then(|top| id_of(&data, &top)) else {
                eprintln!("{} is not in a git repository", args[1]);
                return 1;
            };
            answer(switch_off(&data, &id, &exe).map(|()| format!("Documentation mode is off for {id}")))
        }
        _ => {
            eprintln!("pult docs hook | status [folder] | skip --reason \"…\" <files> | check --staged | on <repository> [--commits] | off <repository>");
            2
        }
    }
}

#[cfg(test)]
#[path = "docmode_tests.rs"]
mod tests;
