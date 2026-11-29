//! Documentation mode: in a project that has it on, a change of the code is followed by a change of `docs/`, or
//! by a recorded reason why it needs none (`docs_standard.rs` holds the standard itself).
//!
//! - The project's setting is `<project>/.pult/docmode.json` (it travels between computers with `.pult`): the
//!   repositories inside the project folder it applies to, and whether commits are checked too.
//! - Pult starts the project's sessions with hooks in their own `--settings` file (`session_settings`); nothing of
//!   the person's Claude Code settings or of the repository is touched. `pult docs hook` answers them.
//! - What is not documented yet is the difference between a repository's **base** (the last state known to be
//!   documented, a commit under `refs/pult/…`) and its working state. A turn that ends with such files of its own
//!   is not let go (`Stop` answers `block`). What slips through — an interrupted turn, an API error, Claude Code
//!   giving up after repeated blocks — stays in the base as debt.
//! - Changes made between turns, outside the sessions (the person's own edits, a pull, a switch of branch), are
//!   taken into the base without questions; the optional pre-commit check is what looks at those.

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

/// The project's setting, inside its `.pult` folder.
const CONFIG: &str = "docmode.json";
/// Reasons given instead of documentation, newest last.
const SKIPS: &str = "docmode-skips.jsonl";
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

// ───────────────────────────── the project's setting ─────────────────────────────

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub enabled: bool,
    /// Repositories, relative to the project folder; `.` — the folder itself.
    pub repos: Vec<String>,
    #[serde(default)]
    pub precommit: bool,
}

fn config_path(folder: &Path) -> PathBuf {
    folder.join(crate::sync::DOT_PULT).join(CONFIG)
}

pub fn config(folder: &Path) -> Config {
    fs::read_to_string(config_path(folder)).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

fn repo_path(folder: &Path, relative: &str) -> PathBuf {
    if relative == "." { folder.to_path_buf() } else { folder.join(relative) }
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

/// Save the project's setting and make the repositories ready: the settings file, the index, the base to count
/// debt from (what is there now needs no documentation) and the pre-commit hook. Nothing changes if a file can't
/// be written.
pub fn apply(data: &Path, folder: &Path, wanted: &Config, exe: &Path) -> Result<(), String> {
    let before = config(folder);
    let mut made = Vec::new();
    if wanted.enabled {
        for relative in &wanted.repos {
            match prepare_repository(&repo_path(folder, relative)) {
                Ok(files) => made.extend(files),
                Err(error) => {
                    for path in made {
                        let _ = fs::remove_file(path);
                    }
                    return Err(error);
                }
            }
        }
    }
    let text = serde_json::to_string_pretty(wanted).map_err(|error| error.to_string())?;
    write_file(&config_path(folder), &(text + "\n"))?;
    crate::sync::exclude_from_git(folder);
    for relative in before.repos.iter().chain(&wanted.repos).collect::<BTreeSet<_>>() {
        let repo = repo_path(folder, relative);
        let active = wanted.enabled && wanted.repos.contains(relative);
        set_precommit(&repo, active && wanted.precommit, exe)?;
        let was_active = before.enabled && before.repos.contains(relative);
        if active && !was_active {
            // Counting starts now: whatever was changed before is not debt.
            with_state(data, &repo, |state| *state = State::default())?;
            if let Ok(tree) = snapshot(data, &repo) {
                with_state(data, &repo, |state| state.start_from(&repo, &tree))?;
            }
        }
    }
    Ok(())
}

/// On a computer where the setting arrived with `.pult`: the pre-commit hooks it asks for.
pub fn ensure_precommit(folder: &Path, exe: &Path) {
    let config = config(folder);
    if !config.enabled {
        return;
    }
    for relative in &config.repos {
        let repo = repo_path(folder, relative);
        if repo.join(".git").exists() {
            let _ = set_precommit(&repo, config.precommit, exe);
        }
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
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Waiver {
    /// Path → the blob the reason was given for: a later change of the file needs documentation again.
    files: BTreeMap<String, String>,
    reason: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct State {
    /// Commit holding the last documented state ("" — not counting yet).
    #[serde(default)]
    base: String,
    /// The working state at the last event.
    #[serde(default)]
    last_seen: String,
    /// Files known to be undocumented.
    #[serde(default)]
    debt: BTreeSet<String>,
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
    state_dir(data).join(format!("{}.json", short_hash(&real(repo).to_string_lossy())))
}

fn load_state(data: &Path, repo: &Path) -> State {
    fs::read_to_string(state_path(data, repo)).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// Read, change and write a repository's state under a lock: hooks of several sessions run at the same time.
fn with_state<T>(data: &Path, repo: &Path, work: impl FnOnce(&mut State) -> T) -> Result<T, String> {
    let path = state_path(data, repo);
    fs::create_dir_all(state_dir(data)).map_err(|error| error.to_string())?;
    let lock = fs::OpenOptions::new().create(true).append(true).open(path.with_extension("lock")).map_err(|error| error.to_string())?;
    use std::os::fd::AsRawFd as _;
    // SAFETY: a lock on a file this function holds open; released when it is closed.
    unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) };
    let mut state = load_state(data, repo);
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

// ───────────────────────────── skips ─────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skip {
    pub at: u64,
    /// The subproject whose session gave the reason ("" — unknown).
    #[serde(default)]
    pub sub: String,
    pub files: Vec<String>,
    pub reason: String,
}

pub fn skips(folder: &Path) -> Vec<Skip> {
    let text = fs::read_to_string(folder.join(crate::sync::DOT_PULT).join(SKIPS)).unwrap_or_default();
    text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

fn record_skips(folder: &Path, added: Vec<Skip>) {
    if added.is_empty() {
        return;
    }
    let mut all = skips(folder);
    all.extend(added);
    let from = all.len().saturating_sub(SKIPS_KEPT);
    let text: String = all[from..].iter().filter_map(|skip| serde_json::to_string(skip).ok()).map(|line| line + "\n").collect();
    let _ = write_file(&folder.join(crate::sync::DOT_PULT).join(SKIPS), &text);
}

/// The subproject a session belongs to, from Pult's list of projects.
fn subproject_of(data: &Path, session: &str) -> String {
    let state: Value = fs::read_to_string(data.join("state.json")).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    state
        .get("projects")
        .and_then(Value::as_array)
        .and_then(|projects| projects.iter().find(|project| project.get("session").and_then(Value::as_str) == Some(session)))
        .and_then(|project| project.get("sub").and_then(Value::as_str))
        .unwrap_or_default()
        .to_string()
}

/// A reason has to say why the reader's knowledge doesn't change.
fn weak_reason(reason: &str) -> bool {
    let plain: String = reason.to_lowercase().chars().map(|char| if char.is_alphanumeric() { char } else { ' ' }).collect();
    let words: Vec<&str> = plain.split_whitespace().collect();
    let empty = ["small change", "minor change", "not needed", "no docs needed", "no documentation needed", "will document later", "documentation not needed"];
    words.len() < 4 || reason.trim().chars().count() < 20 || empty.contains(&words.join(" ").as_str())
}

// ───────────────────────────── where a session works ─────────────────────────────

/// The project with documentation mode that `cwd` belongs to, searched upwards, never above the home folder.
pub fn project_of(cwd: &Path) -> Option<(PathBuf, Config)> {
    let home = dirs::home_dir().unwrap_or_default();
    let mut dir = Some(cwd);
    while let Some(current) = dir {
        if config_path(current).is_file() {
            let config = config(current);
            return config.enabled.then(|| (current.to_path_buf(), config));
        }
        if current == home {
            break;
        }
        dir = current.parent();
    }
    None
}

/// The git directory shared by a repository and its worktrees.
fn common_dir(repo: &Path) -> Option<PathBuf> {
    git(repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).ok().map(|path| real(Path::new(&path)))
}

/// The working copies a session in `cwd` has to keep documented: every repository of the project, each as the
/// copy the session works in (its main checkout, or the worktree `cwd` is in).
fn working_copies(folder: &Path, config: &Config, cwd: &Path) -> Vec<PathBuf> {
    let mut copies: Vec<PathBuf> = config.repos.iter().map(|relative| repo_path(folder, relative)).filter(|repo| repo.join(".git").exists()).collect();
    if let Ok(top) = git(cwd, &["rev-parse", "--show-toplevel"]) {
        let top = real(Path::new(&top));
        if !copies.iter().any(|repo| real(repo) == top)
            && let Some(common) = common_dir(&top)
            && let Some(index) = copies.iter().position(|repo| common_dir(repo).as_ref() == Some(&common))
        {
            copies[index] = top;
        }
    }
    copies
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

/// How a repository is called in messages: its place in the project folder.
fn repo_name(folder: &Path, repo: &Path) -> String {
    match repo.strip_prefix(folder) {
        Ok(relative) if relative.as_os_str().is_empty() => folder.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default(),
        Ok(relative) => relative.to_string_lossy().into_owned(),
        Err(_) => repo.display().to_string(),
    }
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

/// What a session is told when it starts, resumes, or is cleared or compacted.
fn introduction(data: &Path, folder: &Path, copies: &[PathBuf], exe: &Path) -> String {
    let names: Vec<String> = copies.iter().map(|repo| format!("{} ({})", repo_name(folder, repo), repo.display())).collect();
    let mut text = format!(
        "Documentation mode is on for this project. Every change in these repositories must be documented before you \
         finish your answer, following the standard below. A check runs when you stop.\nRepositories: {}.\n{}\n\n{}",
        names.join("; "),
        how_to_skip(exe),
        standard::TEXT
    );
    let owed = owed(data, folder, copies);
    if !owed.is_empty() {
        text.push_str(&format!("\n\n{owed}"));
    }
    text
}

/// Debt known from before, for a session to hear about.
fn owed(data: &Path, folder: &Path, copies: &[PathBuf]) -> String {
    let mut lines = Vec::new();
    for repo in copies {
        let state = load_state(data, repo);
        if state.debt.is_empty() {
            continue;
        }
        let files: Vec<&str> = state.debt.iter().take(10).map(String::as_str).collect();
        let more = state.debt.len().saturating_sub(files.len());
        let more = if more > 0 { format!(" and {more} more") } else { String::new() };
        lines.push(format!("{}: {}{more}", repo_name(folder, repo), files.join(", ")));
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("Still undocumented from earlier (document it when your task touches it, or when asked):\n{}", lines.join("\n"))
    }
}

/// A turn starts. With no other turn going on, what changed since the last event wasn't made by a session and is
/// taken into the base; debt stays debt.
fn begin_turn(data: &Path, repo: &Path, session: &str, at: u64) -> Result<(), Broken> {
    let tree = snapshot(data, repo)?;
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
            *turn = Turn { start: tree.clone(), ..Turn::default() };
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

/// The end of a turn (or of a session) in one working copy: check, move the base, keep the debt. Returns what this
/// turn still has to do — its own undocumented files and faults.
struct Owes {
    pending: Vec<(String, Pending)>,
    faults: Vec<(String, Fault)>,
}

fn end_turn(data: &Path, folder: &Path, repo: &Path, session: &str, may_block: bool, at: u64) -> Result<Owes, Broken> {
    write_index(data, repo);
    let tree = snapshot(data, repo)?;
    let sub = subproject_of(data, session);
    let name = repo_name(folder, repo);
    let (owes, skipped) = with_state(data, repo, |state| -> Result<(Owes, Vec<Skip>), Broken> {
        if state.base.is_empty() || git(repo, &["cat-file", "-e", &state.base]).is_err() {
            state.start_from(repo, &tree);
        }
        let report = examine(repo, &state.base, &tree, &state.waivers, &BTreeMap::new())?;
        let turn = state.sessions.get(session).cloned().unwrap_or_default();
        // The turn's own files: what its tools wrote, and — when no other turn runs — everything that changed since
        // it started (shell commands, generators). With several turns at once such a change has no author.
        let mut own = turn.tools.clone();
        if !turn.start.is_empty() && !state.running(session, at) {
            own.extend(diff(repo, &turn.start, &tree)?.into_iter().map(|change| change.path));
        }
        for (id, other) in &state.sessions {
            if id != session && other.open {
                own.retain(|path| !other.tools.contains(path) || turn.tools.contains(path));
            }
        }
        let owes = Owes {
            pending: report.pending.iter().filter(|(path, _)| own.contains(*path)).map(|(path, why)| (path.clone(), why.clone())).collect(),
            faults: own_faults(&report, &own).into_iter().cloned().collect(),
        };
        let skipped = report
            .waived
            .iter()
            .map(|(reason, files)| Skip {
                at,
                sub: sub.clone(),
                files: files.keys().map(|path| if name.is_empty() { path.clone() } else { format!("{name}/{path}") }).collect(),
                reason: reason.clone(),
            })
            .collect();
        advance(data, repo, state, &tree, &report)?;
        state.debt = report.pending.keys().cloned().collect();
        state.last_seen = tree.clone();
        let wants_more = may_block && turn.blocks < BLOCKS && !(owes.pending.is_empty() && owes.faults.is_empty());
        if let Some(turn) = state.sessions.get_mut(session) {
            turn.seen = at;
            turn.blocked = wants_more;
            turn.blocks += u32::from(wants_more);
            turn.open = wants_more;
        }
        let owes = if wants_more { owes } else { Owes { pending: Vec::new(), faults: Vec::new() } };
        Ok((owes, skipped))
    })??;
    record_skips(folder, skipped);
    Ok(owes)
}

/// The answer to one hook event: what Claude Code should read on stdout, if anything.
fn handle(data: &Path, event: &Value, exe: &Path, at: u64) -> Option<Value> {
    let name = event.get("hook_event_name").and_then(Value::as_str)?;
    let session = event.get("session_id").and_then(Value::as_str)?;
    let cwd = event.get("cwd").and_then(Value::as_str).map(PathBuf::from)?;
    let (folder, config) = project_of(&cwd)?;
    let copies = working_copies(&folder, &config, &cwd);
    let context = |text: String| json!({"hookSpecificOutput": {"hookEventName": name, "additionalContext": text}});
    match name {
        "SessionStart" => Some(context(introduction(data, &folder, &copies, exe))),
        "UserPromptSubmit" => {
            for repo in &copies {
                let _ = begin_turn(data, repo, session, at);
            }
            let owed = owed(data, &folder, &copies);
            (!owed.is_empty()).then(|| context(owed))
        }
        "PostToolUse" => {
            let input = event.get("tool_input")?;
            let file = input.get("file_path").or_else(|| input.get("notebook_path")).and_then(Value::as_str)?;
            for repo in &copies {
                if let Some(relative) = inside(repo, Path::new(file)) {
                    let _ = with_state(data, repo, |state| {
                        if let Some(turn) = state.sessions.get_mut(session) {
                            turn.tools.insert(relative);
                            turn.seen = at;
                        }
                    });
                }
            }
            None
        }
        "Stop" => {
            let mut lines = Vec::new();
            for repo in &copies {
                let Ok(owes) = end_turn(data, &folder, repo, session, true, at) else { continue };
                if owes.pending.is_empty() && owes.faults.is_empty() {
                    continue;
                }
                lines.push(format!("Repository {} ({}):", repo_name(&folder, repo), repo.display()));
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
            for repo in &copies {
                let open = load_state(data, repo).sessions.get(session).is_some_and(|turn| turn.open);
                if open {
                    // Cut off: what it left undocumented is recorded as debt.
                    let _ = end_turn(data, &folder, repo, session, false, at);
                }
            }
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

// ───────────────────────────── a reason instead of documentation ─────────────────────────────

/// Record a reason for some files. `files` — paths relative to `dir`, to a repository of the project, or absolute.
pub fn skip(data: &Path, dir: &Path, files: &[String], reason: &str) -> Result<String, String> {
    let (folder, config) = project_of(dir).ok_or("Documentation mode is not on for this folder.")?;
    if weak_reason(reason) {
        return Err("The reason doesn't say why a reader's knowledge doesn't change. Examples: \"Formatting only, no change \
                    in behavior.\" or \"Renamed a private function; no page names it.\""
            .into());
    }
    if files.is_empty() {
        return Err("Name the files the reason is for.".into());
    }
    let copies = working_copies(&folder, &config, dir);
    let mut accepted: BTreeMap<PathBuf, BTreeMap<String, String>> = BTreeMap::new();
    let mut unknown = Vec::new();
    let mut trees: BTreeMap<PathBuf, (BTreeMap<String, String>, BTreeSet<String>)> = BTreeMap::new();
    for repo in &copies {
        let tree = snapshot(data, repo)?;
        let state = load_state(data, repo);
        let changed = if state.base.is_empty() {
            BTreeSet::new()
        } else {
            diff(repo, &state.base, &tree)?.into_iter().map(|change| change.path).collect()
        };
        trees.insert(repo.clone(), (files_of(repo, &tree)?, changed));
    }
    for file in files {
        let found = copies.iter().find_map(|repo| {
            let (all, changed) = &trees[repo];
            let given = Path::new(file);
            let candidates = [
                given.is_absolute().then(|| inside(repo, given)).flatten(),
                (!given.is_absolute()).then(|| inside(repo, &dir.join(given))).flatten(),
                Some(file.clone()),
                file.strip_prefix(&format!("{}/", repo_name(&folder, repo))).map(str::to_string),
            ];
            candidates.into_iter().flatten().find(|path| changed.contains(path)).map(|path| {
                let blob = all.get(&path).cloned().unwrap_or_else(|| GONE.to_string());
                (repo.clone(), path, blob)
            })
        });
        match found {
            Some((repo, path, blob)) => {
                accepted.entry(repo).or_default().insert(path, blob);
            }
            None => unknown.push(file.clone()),
        }
    }
    if !unknown.is_empty() {
        return Err(format!("Not among the changed files, nothing was recorded: {}", unknown.join(", ")));
    }
    let count: usize = accepted.values().map(BTreeMap::len).sum();
    for (repo, files) in accepted {
        with_state(data, &repo, |state| state.waivers.push(Waiver { files, reason: reason.trim().to_string() }))?;
    }
    Ok(format!("Recorded the reason for {count} file(s). The owner can read it."))
}

/// What is undocumented right now, for a session that asks.
pub fn describe_status(data: &Path, dir: &Path) -> Result<String, String> {
    let (folder, config) = project_of(dir).ok_or("Documentation mode is not on for this folder.")?;
    let mut lines = Vec::new();
    for repo in working_copies(&folder, &config, dir) {
        let state = load_state(data, &repo);
        let tree = snapshot(data, &repo)?;
        let base = if state.base.is_empty() { tree.clone() } else { state.base.clone() };
        match examine(&repo, &base, &tree, &state.waivers, &BTreeMap::new()) {
            Ok(report) => {
                lines.push(format!("Repository {}: {} undocumented, {} faults of form.", repo_name(&folder, &repo), report.pending.len(), report.faults.len()));
                listed(&mut lines, &report.pending.iter().collect::<Vec<_>>());
                for (path, fault) in &report.faults {
                    lines.push(format!("- {path}: {}", fault.describe()));
                }
            }
            Err(Broken::Settings(error)) => lines.push(format!("Repository {}: {} can't be read: {error:?}", repo_name(&folder, &repo), standard::SETTINGS_FILE)),
            Err(Broken::Git(error)) => lines.push(format!("Repository {}: git failed: {error}", repo_name(&folder, &repo))),
        }
    }
    Ok(lines.join("\n"))
}

// ───────────────────────────── the pre-commit check ─────────────────────────────

/// Check what is about to be committed. `Ok` with an empty list — the commit may go through.
fn check_staged(data: &Path, repo: &Path) -> Result<Vec<String>, String> {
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

// ───────────────────────────── what Pult shows ─────────────────────────────

/// One repository as the project's card shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoStatus {
    pub name: String,
    pub path: PathBuf,
    pub debt: Vec<String>,
    /// Faults of form, "file — what".
    pub faults: Vec<(String, Fault)>,
    pub has_pages: bool,
    /// A turn is going on in it.
    pub busy: bool,
    /// A turn wasn't let go and is writing documentation.
    pub writing: Option<String>,
    pub broken: Option<Broken>,
}

fn repo_status(data: &Path, folder: &Path, repo: &Path, at: u64) -> RepoStatus {
    let state = load_state(data, repo);
    let mut status = RepoStatus {
        name: repo_name(folder, repo),
        path: repo.to_path_buf(),
        busy: state.any_running(at),
        ..RepoStatus::default()
    };
    let writing = state.sessions.values().any(|turn| turn.open && turn.blocked && at.saturating_sub(turn.seen) < STALE);
    let examined = snapshot(data, repo).map_err(Broken::Git).and_then(|tree| {
        let files = files_of(repo, &tree)?;
        status.has_pages = files.keys().any(|path| standard::is_page(path));
        let base = if state.base.is_empty() { tree.clone() } else { state.base.clone() };
        examine(repo, &base, &tree, &state.waivers, &BTreeMap::new())
    });
    match examined {
        Ok(report) => {
            // Debt is what the hooks recorded and is still undocumented: changes made by hand aren't debt.
            status.debt = report.pending.keys().filter(|path| state.debt.contains(*path)).cloned().collect();
            if writing {
                status.writing = report.pending.keys().next().cloned().or_else(|| Some(String::new()));
            }
            status.faults = report.faults;
        }
        Err(broken) => status.broken = Some(broken),
    }
    status
}

/// Every working copy of the project's repositories that has something to say: the main checkouts, and worktrees
/// where debt was left.
pub fn status(data: &Path, folder: &Path) -> Vec<RepoStatus> {
    let config = config(folder);
    let at = now();
    let mut all = Vec::new();
    for relative in &config.repos {
        let repo = repo_path(folder, relative);
        if !repo.join(".git").exists() {
            continue;
        }
        all.push(repo_status(data, folder, &repo, at));
        let Ok(list) = git(&repo, &["worktree", "list", "--porcelain"]) else { continue };
        for path in list.lines().filter_map(|line| line.strip_prefix("worktree ")).map(PathBuf::from) {
            if real(&path) != real(&repo) && path.is_dir() {
                let state = load_state(data, &path);
                if !state.debt.is_empty() || state.any_running(at) {
                    all.push(repo_status(data, folder, &path, at));
                }
            }
        }
    }
    all
}

// ───────────────────────────── the sessions' settings ─────────────────────────────

/// The hooks a documented project's session runs with.
const EVENTS: [(&str, Option<&str>); 5] = [
    ("SessionStart", None),
    ("UserPromptSubmit", None),
    ("PostToolUse", Some("Edit|Write|MultiEdit|NotebookEdit")),
    ("Stop", None),
    ("SessionEnd", None),
];

/// `--settings` of a session of a documented project: the value it would have had (`flag`: JSON or a file) with the
/// documentation hooks. `disableAllHooks: false` keeps a repository's settings from switching the check off.
pub fn session_settings(data: &Path, flag: &str, exe: &Path) -> Result<String, String> {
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
    settings["disableAllHooks"] = json!(false);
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

/// `pult docs hook | status [folder] | skip --reason "…" <files> | check --staged | on <folder> <repo>… | off <folder>`
pub fn cli(args: &[String]) -> i32 {
    let data = crate::journal::data_dir();
    let here = std::env::current_dir().unwrap_or_default();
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
        Some("on") | Some("off") if args.len() >= 2 => {
            let on = args[0] == "on";
            let folder = real(Path::new(&args[1]));
            let mut wanted = config(&folder);
            wanted.enabled = on;
            if on {
                wanted.repos = if args.len() > 2 { args[2..].to_vec() } else { vec![".".to_string()] };
            }
            let exe = std::env::current_exe().unwrap_or_else(|_| crate::sync::hook_exe());
            answer(apply(&data, &folder, &wanted, &exe).map(|()| format!("Documentation mode is {} for {}", if on { "on" } else { "off" }, folder.display())))
        }
        _ => {
            eprintln!("pult docs hook | status [folder] | skip --reason \"…\" <files> | check --staged | on <folder> [repo…] | off <folder>");
            2
        }
    }
}

#[cfg(test)]
#[path = "docmode_tests.rs"]
mod tests;
