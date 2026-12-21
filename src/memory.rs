//! Memory and priority of the sessions Pult runs (replaces the separate system-wide watcher the owner used before).
//!
//! Pult touches only its own sessions: each session is a child of Pult (its terminal's process), and so is everything
//! the session started — `node`, `rustc`, dev servers, MCP servers. Nothing else on the computer is slowed down: the
//! browser, messengers and system processes are left alone.
//!
//! - **Priority.** The open project, and every session whose turn is going or that waits for a decision, run as usual.
//!   An idle session's whole tree goes to the background (`PRIO_DARWIN_BG`: it still runs, but on spare cores and with
//!   throttled disk and network). The moment a turn starts or the project is opened, the tree is given its priority
//!   back. A project marked important is never sent to the background.
//! - **Memory.** Each session's tree is measured (`phys_footprint`, the number Activity Monitor shows as Memory). When
//!   macOS reports critical pressure, or free memory stays under the threshold, the largest idle background session is
//!   paused — the ordinary pause, the conversation is kept and "Continue" picks it up where it was. Never the open
//!   project, a session with a turn going or waiting for a decision, or an important project; at most one pause every
//!   two minutes.
//! - **Disk.** With little free space left, cache folders inside the home folder are emptied (`cleanup`).
//!
//! The decisions are plain functions over plain data, so they are tested without processes.

use std::collections::{HashMap, HashSet};

#[cfg(not(target_os = "macos"))]
use crate::linux::children;
#[cfg(not(target_os = "macos"))]
pub use crate::linux::{footprint, free_share, set_background};

#[cfg(target_os = "macos")]
/// darwin's per-process priority class for `setpriority` and its background value.
const PRIO_DARWIN_PROCESS: libc::c_int = 4;
#[cfg(target_os = "macos")]
const PRIO_DARWIN_BG: libc::c_int = 0x1000;

pub const GB: f64 = 1024.0 * 1024.0 * 1024.0;

/// The pids under `root`, `root` first; children of children too. Stops at 4096 processes.
pub fn tree(root: u32) -> Vec<u32> {
    let mut out = vec![root];
    let mut seen: HashSet<u32> = HashSet::from([root]);
    let mut i = 0;
    while i < out.len() && out.len() < 4096 {
        for child in children(out[i]) {
            if seen.insert(child) {
                out.push(child);
            }
        }
        i += 1;
    }
    out
}

#[cfg(target_os = "macos")]
fn children(pid: u32) -> Vec<u32> {
    let mut buffer = vec![0 as libc::pid_t; 256];
    loop {
        let bytes = (buffer.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int;
        // SAFETY: the buffer is `bytes` long and lives for the call.
        let n = unsafe { libc::proc_listchildpids(pid as libc::pid_t, buffer.as_mut_ptr().cast(), bytes) };
        if n <= 0 {
            return Vec::new();
        }
        // The call answers in pids (not bytes) on current macOS; a full buffer may mean more.
        let count = n as usize;
        if count >= buffer.len() && buffer.len() < 16384 {
            buffer.resize(buffer.len() * 4, 0);
            continue;
        }
        return buffer[..count.min(buffer.len())].iter().filter(|pid| **pid > 0).map(|pid| *pid as u32).collect();
    }
}

#[cfg(target_os = "macos")]
/// Memory a process takes, as Activity Monitor counts it (bytes); 0 when it can't be read.
pub fn footprint(pid: u32) -> u64 {
    // SAFETY: zeroed is a valid value for this plain struct.
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: the buffer is a rusage_info_v2, which is what flavor RUSAGE_INFO_V2 writes.
    let found = unsafe {
        libc::proc_pid_rusage(pid as libc::c_int, libc::RUSAGE_INFO_V2, (&raw mut info).cast::<libc::c_void>().cast())
    };
    if found == 0 { info.ri_phys_footprint } else { 0 }
}

/// Memory a whole tree takes (bytes).
pub fn tree_footprint(pids: &[u32]) -> u64 {
    pids.iter().map(|pid| footprint(*pid)).sum()
}

#[cfg(target_os = "macos")]
/// Send a process to the background or bring it back. False when it couldn't be done (gone, not ours).
pub fn set_background(pid: u32, background: bool) -> bool {
    let prio = if background { PRIO_DARWIN_BG } else { 0 };
    // SAFETY: plain syscall on a pid.
    unsafe { libc::setpriority(PRIO_DARWIN_PROCESS, pid as libc::id_t, prio) == 0 }
}

#[cfg(target_os = "macos")]
/// Free memory as a share of all memory (0.0–1.0), as `memory_pressure` prints it; None when unknown.
pub fn free_share() -> Option<f64> {
    let total = sysctl_u64(c"hw.memsize")? as f64;
    let level = sysctl_u64(c"kern.memorystatus_level")?; // percent of memory free, as macOS sees it
    (total > 0.0).then_some(level as f64 / 100.0)
}

#[cfg(target_os = "macos")]
fn sysctl_u64(name: &std::ffi::CStr) -> Option<u64> {
    let mut value: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    // SAFETY: the name is NUL-terminated; buffer and size are the locals above.
    let found = unsafe { libc::sysctlbyname(name.as_ptr(), (&raw mut value).cast(), &mut size, std::ptr::null_mut(), 0) };
    if found != 0 {
        return None;
    }
    // A 4-byte value lands in the low half.
    Some(if size == 4 { value & 0xFFFF_FFFF } else { value })
}

// ───────────────────────────── settings ─────────────────────────────

/// The owner's choices, in `memory.json` in Pult's data folder (this computer only).
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Pult manages its sessions' priority and memory at all.
    pub enabled: bool,
    /// Under this share of free memory (0.05–0.30) the largest idle session is paused.
    pub free_below: f64,
    /// Pause an idle session when memory is short (else only the priorities).
    pub pause_when_short: bool,
    /// Empty cache folders when the disk is nearly full.
    pub clean_caches: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { enabled: true, free_below: 0.10, pause_when_short: true, clean_caches: true }
    }
}

fn settings_path() -> std::path::PathBuf {
    crate::sync::Paths::real().app.join("memory.json")
}

pub fn settings() -> Settings {
    std::fs::read(settings_path()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

pub fn save_settings(settings: &Settings) -> Result<(), String> {
    let path = settings_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    }
    let part = path.with_extension("json.part");
    std::fs::write(&part, serde_json::to_vec_pretty(settings).map_err(|error| error.to_string())?).map_err(|error| error.to_string())?;
    std::fs::rename(&part, &path).map_err(|error| error.to_string())
}

pub fn enabled() -> bool {
    settings().enabled
}

pub fn free_threshold() -> f64 {
    settings().free_below.clamp(0.05, 0.30)
}

// ───────────────────────────── disk ─────────────────────────────

/// Under this much free disk space (bytes) the cache folders are emptied.
/// Less on Linux: its system disks are often small, and macOS itself needs more room for updates and swap.
pub const DISK_LOW: u64 = if cfg!(target_os = "macos") { 15 } else { 5 } * 1024 * 1024 * 1024;

/// Build and package caches in the home folder: rebuilt by their tools on demand, safe to empty.
const CACHE_DIRS: &[&str] = &[
    "Library/Caches/go-build",
    "Library/Caches/Homebrew",
    "Library/Developer/Xcode/DerivedData",
    ".npm/_cacache",
    "Library/Caches/pip",
    ".cache/go-build",
    ".cache/pip",
    ".cache/uv",
];

/// Free space on the disk the home folder is on (bytes).
pub fn disk_free(path: &std::path::Path) -> Option<u64> {
    let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    // SAFETY: zeroed is a valid statfs; the path is NUL-terminated.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    Some(stat.f_bavail as u64 * stat.f_bsize as u64)
}

/// Empty the cache folders inside `home` (the folders themselves stay). Returns the bytes freed on the disk.
/// Only plain folders directly named above, inside `home`; symbolic links are not followed.
pub fn clean_caches(home: &std::path::Path) -> u64 {
    let before = disk_free(home).unwrap_or(0);
    for dir in CACHE_DIRS {
        let dir = home.join(dir);
        let Ok(meta) = std::fs::symlink_metadata(&dir) else { continue };
        if !meta.is_dir() || !dir.starts_with(home) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let removed = match entry.file_type() {
                Ok(kind) if kind.is_dir() => std::fs::remove_dir_all(&path),
                Ok(_) => std::fs::remove_file(&path),
                Err(error) => Err(error),
            };
            let _ = removed;
        }
    }
    disk_free(home).unwrap_or(before).saturating_sub(before)
}

// ───────────────────────────── decisions ─────────────────────────────

/// How a session is doing, as the window sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    /// The open project, a turn going, or waiting for a decision.
    Busy,
    /// Marked important by the owner.
    Important,
    /// Nothing going on.
    Idle,
}

/// One running session, for the decisions.
#[derive(Clone, Debug)]
pub struct Session {
    pub id: String,
    pub use_: Use,
    /// Memory of its whole tree, bytes.
    pub bytes: u64,
}

/// The settings the decisions read.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Under this share of free memory the computer counts as short of memory.
    pub free_below: f64,
    /// How long the shortage must last before a session is paused, seconds.
    pub sustain_secs: u64,
    /// The least time between two pauses, seconds.
    pub cooldown_secs: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self { free_below: 0.10, sustain_secs: 30, cooldown_secs: 120 }
    }
}

/// What the memory state is, from macOS's pressure level (1 normal, 2 warning, 4 critical) and the free share.
pub fn short_of_memory(pressure: u32, free: Option<f64>, limits: &Limits) -> bool {
    pressure >= 4 || free.is_some_and(|share| share < limits.free_below)
}

/// Which session to pause now: the largest idle one, or none. `short_since` — seconds the shortage has lasted;
/// `since_last_pause` — seconds since Pult last paused a session for memory (None: never).
pub fn to_pause<'a>(sessions: &'a [Session], short_since: Option<u64>, since_last_pause: Option<u64>, limits: &Limits) -> Option<&'a Session> {
    let lasted = short_since?;
    if lasted < limits.sustain_secs {
        return None;
    }
    if since_last_pause.is_some_and(|secs| secs < limits.cooldown_secs) {
        return None;
    }
    sessions.iter().filter(|session| session.use_ == Use::Idle && session.bytes > 0).max_by_key(|session| session.bytes)
}

/// The pids whose priority must change: (pid, to background). `now` — every session's tree and whether it should be
/// in the background; `was` — what Pult set last time (pid → background).
pub fn priority_changes(now: &[(Vec<u32>, bool)], was: &HashMap<u32, bool>) -> Vec<(u32, bool)> {
    let mut out = Vec::new();
    let mut wanted: HashMap<u32, bool> = HashMap::new();
    for (pids, background) in now {
        for pid in pids {
            // A process in two trees (can't happen, but) keeps the foreground.
            let entry = wanted.entry(*pid).or_insert(*background);
            *entry = *entry && *background;
        }
    }
    for (pid, background) in &wanted {
        if was.get(pid).copied().unwrap_or(false) != *background {
            out.push((*pid, *background));
        }
    }
    out.sort();
    out
}

/// Bytes for people: "1.2 GB", "340 MB".
pub fn human(bytes: u64) -> String {
    let gb = bytes as f64 / GB;
    if gb >= 1.0 { format!("{gb:.1} GB") } else { format!("{} MB", (bytes as f64 / (1024.0 * 1024.0)).round() as u64) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(id: &str, use_: Use, gb: f64) -> Session {
        Session { id: id.into(), use_, bytes: (gb * GB) as u64 }
    }

    #[test]
    fn only_an_idle_session_is_paused_and_the_largest_one() {
        let limits = Limits::default();
        let all = [s("open", Use::Busy, 6.0), s("vip", Use::Important, 5.0), s("small", Use::Idle, 0.5), s("big", Use::Idle, 2.4)];
        assert_eq!(to_pause(&all, Some(40), None, &limits).map(|s| s.id.as_str()), Some("big"));
        // nothing idle — nothing paused, however short memory is
        let busy = [s("open", Use::Busy, 6.0), s("vip", Use::Important, 5.0)];
        assert!(to_pause(&busy, Some(400), None, &limits).is_none());
    }

    #[test]
    fn a_pause_waits_for_the_shortage_to_last_and_for_the_last_pause_to_settle() {
        let limits = Limits::default();
        let all = [s("big", Use::Idle, 2.4)];
        assert!(to_pause(&all, None, None, &limits).is_none());
        assert!(to_pause(&all, Some(10), None, &limits).is_none());
        assert!(to_pause(&all, Some(40), Some(60), &limits).is_none());
        assert!(to_pause(&all, Some(40), Some(200), &limits).is_some());
    }

    #[test]
    fn shortage_is_critical_pressure_or_little_free_memory() {
        let limits = Limits::default();
        assert!(!short_of_memory(2, Some(0.47), &limits)); // the warning level alone is everyday on this Mac
        assert!(short_of_memory(4, Some(0.47), &limits));
        assert!(short_of_memory(2, Some(0.08), &limits));
        assert!(!short_of_memory(1, None, &limits));
    }

    #[test]
    fn priority_changes_only_where_something_changed() {
        let was = HashMap::from([(10, true), (11, true), (20, false)]);
        let now = vec![(vec![10, 11, 12], true), (vec![20, 21], true), (vec![30], false)];
        // 12 newly in the background, 20 and 21 go to the background; 10 and 11 stay; 30 never was
        assert_eq!(priority_changes(&now, &was), vec![(12, true), (20, true), (21, true)]);
        let back = vec![(vec![10, 11], false)];
        assert_eq!(priority_changes(&back, &was), vec![(10, false), (11, false)]);
    }

    #[test]
    fn our_own_tree_and_memory_are_readable() {
        let me = std::process::id();
        let pids = tree(me);
        assert_eq!(pids[0], me);
        assert!(tree_footprint(&pids) > 0);
        assert!(free_share().is_some_and(|share| (0.0..=1.0).contains(&share)));
    }

    #[test]
    fn caches_are_emptied_inside_home_only_and_links_are_not_followed() {
        let home = std::env::temp_dir().join(format!("pult-clean-{}", std::process::id()));
        let outside = std::env::temp_dir().join(format!("pult-outside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(home.join(".npm/_cacache/a")).unwrap();
        std::fs::write(home.join(".npm/_cacache/a/blob"), b"x").unwrap();
        std::fs::create_dir_all(home.join("Library/Caches")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("keep"), b"x").unwrap();
        std::os::unix::fs::symlink(&outside, home.join("Library/Caches/pip")).unwrap();
        clean_caches(&home);
        assert!(home.join(".npm/_cacache").is_dir() && std::fs::read_dir(home.join(".npm/_cacache")).unwrap().next().is_none());
        assert!(outside.join("keep").exists(), "a linked folder outside home is not touched");
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// Live, read only: the trees of the Pult sessions running on this computer and what they take.
    /// `cargo test live_memory_trees -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_memory_trees() {
        let dir = dirs::home_dir().unwrap().join(".claude/sessions");
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
            let (Some(pid), Some(name)) = (value["pid"].as_u64(), value["name"].as_str()) else { continue };
            let pids = tree(pid as u32);
            println!("{name:28} pid {pid:6}  processes {:3}  {}", pids.len(), human(tree_footprint(&pids)));
        }
        println!("free share {:?}, pressure {}", free_share(), crate::sessions::memory_pressure());
    }

    #[test]
    fn bytes_read_for_people() {
        assert_eq!(human((1.2 * GB) as u64), "1.2 GB");
        assert_eq!(human(340 * 1024 * 1024), "340 MB");
    }
}
