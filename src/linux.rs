//! What Pult reads from Linux itself where the macOS version asks darwin's own calls: processes and memory from
//! `/proc`, the Trash by the freedesktop.org specification, the computer's name.

use std::{
    fs,
    io::Write as _,
    os::unix::ffi::OsStrExt as _,
    path::{Path, PathBuf},
};

/// A number of kilobytes from a `Name:   123 kB` line, in bytes.
fn kilobytes(text: &str, name: &str) -> Option<u64> {
    let line = text.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
    Some(line.split_whitespace().next()?.parse::<u64>().ok()? * 1024)
}

// ───────────────────────────── processes ─────────────────────────────

/// The parent of a process: the fourth field of `/proc/<pid>/stat`. The name before it is in brackets and may hold
/// anything, brackets and spaces too, so the fields are counted from the last bracket.
pub fn parent_of(pid: u32) -> Option<u32> {
    parent_in(&fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

fn parent_in(stat: &str) -> Option<u32> {
    stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

/// The processes started by any thread of `pid`.
pub fn children(pid: u32) -> Vec<u32> {
    let Ok(threads) = fs::read_dir(format!("/proc/{pid}/task")) else { return Vec::new() };
    threads
        .flatten()
        .filter_map(|thread| fs::read_to_string(thread.path().join("children")).ok())
        .flat_map(|text| text.split_whitespace().filter_map(|pid| pid.parse().ok()).collect::<Vec<u32>>())
        .collect()
}

/// Memory only this process holds, in RAM and in swap (bytes): what would come back if it went away. Files and
/// libraries shared with others are not counted, so a tree's processes can be added up.
pub fn footprint(pid: u32) -> u64 {
    let Ok(status) = fs::read_to_string(format!("/proc/{pid}/status")) else { return 0 };
    kilobytes(&status, "RssAnon").unwrap_or(0) + kilobytes(&status, "VmSwap").unwrap_or(0)
}

/// Disk access of every thread of the process only when nobody else needs the disk, or as usual again.
///
/// The CPU priority stays: without extra rights Linux lets a program lower it but not raise it back, and a session
/// must get its speed back the moment its turn starts.
pub fn set_background(pid: u32, background: bool) -> bool {
    const WHO_PROCESS: libc::c_int = 1;
    const CLASS_IDLE: libc::c_int = 3 << 13;
    let value: libc::c_int = if background { CLASS_IDLE } else { 0 };
    let Ok(threads) = fs::read_dir(format!("/proc/{pid}/task")) else { return false };
    let mut done = false;
    for thread in threads.flatten() {
        let Some(tid) = thread.file_name().to_str().and_then(|tid| tid.parse::<libc::c_int>().ok()) else { continue };
        // SAFETY: a plain system call on a thread id.
        done |= unsafe { libc::syscall(libc::SYS_ioprio_set, WHO_PROCESS, tid, value) } == 0;
    }
    done
}

// ───────────────────────────── memory ─────────────────────────────

/// Memory programs can still take without swapping, as a share of all memory.
pub fn free_share() -> Option<f64> {
    share_in(&fs::read_to_string("/proc/meminfo").ok()?)
}

fn share_in(meminfo: &str) -> Option<f64> {
    let total = kilobytes(meminfo, "MemTotal")?;
    let available = kilobytes(meminfo, "MemAvailable")?;
    (total > 0).then(|| available as f64 / total as f64)
}

/// The scale macOS uses: 1 — normal, 2 — warning, 4 — critical, 0 — unknown.
pub fn memory_pressure() -> u32 {
    match free_share() {
        None => 0,
        Some(share) if share < 0.04 => 4,
        Some(share) if share < 0.08 => 2,
        Some(_) => 1,
    }
}

// ───────────────────────────── the computer ─────────────────────────────

/// The name set in the system settings, or the host name.
pub fn computer_name() -> Option<String> {
    let pretty = fs::read_to_string("/etc/machine-info").ok().and_then(|text| {
        let value = text.lines().find_map(|line| line.strip_prefix("PRETTY_HOSTNAME="))?;
        Some(value.trim().trim_matches(['"', '\'']).to_string())
    });
    pretty
        .filter(|name| !name.is_empty())
        .or_else(|| fs::read_to_string("/proc/sys/kernel/hostname").ok().map(|name| name.trim().to_string()))
        .filter(|name| !name.is_empty())
}

/// The terminal or editor a program name belongs to.
pub fn known_program(name: &str) -> Option<&'static str> {
    Some(match name {
        "gnome-terminal-server" | "gnome-terminal-" => "GNOME Terminal",
        "ptyxis" | "ptyxis-agent" => "Ptyxis",
        "kgx" | "gnome-console" => "GNOME Console",
        "konsole" => "Konsole",
        "yakuake" => "Yakuake",
        "xfce4-terminal" => "Xfce Terminal",
        "mate-terminal" => "MATE Terminal",
        "cutefish-terminal" | "cutefish-termin" => "Cutefish Terminal",
        "tilix" => "Tilix",
        "terminator" => "Terminator",
        "kitty" => "kitty",
        "alacritty" => "Alacritty",
        "wezterm-gui" => "WezTerm",
        "ghostty" => "Ghostty",
        "foot" | "footclient" => "foot",
        "xterm" => "XTerm",
        "code" | "code-insiders" => "Visual Studio Code",
        "codium" => "VSCodium",
        "cursor" => "Cursor",
        "zed-editor" | "zed" => "Zed",
        "pult" => "Pult",
        _ => return None,
    })
}

/// The name of a process's program: its file, or the short name the kernel keeps when the file can't be read.
pub fn program_name(pid: u32) -> Option<String> {
    fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned()))
        .or_else(|| fs::read_to_string(format!("/proc/{pid}/comm")).ok().map(|name| name.trim().to_string()))
}

// ───────────────────────────── packages ─────────────────────────────

/// What came of installing a program with the system's package manager.
#[derive(Debug, PartialEq, Eq)]
pub enum Package {
    Installed,
    /// The password window was closed, or the person may not install packages.
    Refused,
    /// The package manager's last line.
    Failed(String),
    /// No package manager or package Pult knows.
    Unknown,
}

/// The command that installs the package with `tool`, for the package manager `manager`.
fn package_command(manager: &str, tool: &str) -> Option<Vec<&'static str>> {
    let (mut command, names): (Vec<&'static str>, [&'static str; 4]) = match manager {
        "apt-get" => (
            vec!["/usr/bin/env", "DEBIAN_FRONTEND=noninteractive", "apt-get", "install", "-y", "--no-install-recommends"],
            ["golang-go", "rustup", "npm", "clangd"],
        ),
        "dnf" => (vec!["dnf", "install", "-y"], ["golang", "rustup", "npm", "clang-tools-extra"]),
        "pacman" => (vec!["pacman", "-S", "--needed", "--noconfirm"], ["go", "rustup", "npm", "clang"]),
        _ => return None,
    };
    let index = ["go", "rustup", "npm", "clangd"].iter().position(|known| *known == tool)?;
    command.push(names[index]);
    Some(command)
}

/// Install the package with `tool`. The system's own window asks for the password (`pkexec`).
pub fn install_package(tool: &str) -> Package {
    let Some(command) = ["apt-get", "dnf", "pacman"]
        .into_iter()
        .find(|manager| Path::new("/usr/bin").join(manager).exists())
        .and_then(|manager| package_command(manager, tool))
    else {
        return Package::Unknown;
    };
    let Ok(output) = std::process::Command::new("pkexec").args(command).stdin(std::process::Stdio::null()).output() else {
        return Package::Unknown;
    };
    match output.status.code() {
        Some(0) => Package::Installed,
        // pkexec's own answers: the window was closed, or it couldn't get the permission.
        Some(126 | 127) => Package::Refused,
        _ => {
            let text = if output.stderr.is_empty() { &output.stdout } else { &output.stderr };
            let text = String::from_utf8_lossy(text);
            Package::Failed(text.lines().rev().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default().chars().take(300).collect())
        }
    }
}

/// This user may write into the folder.
pub fn writable(dir: &Path) -> bool {
    let Ok(path) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return false };
    // SAFETY: the path is NUL-terminated; the call only checks.
    unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
}

// ───────────────────────────── the Trash ─────────────────────────────

/// One item to the Trash of the desktop (freedesktop.org Trash specification): the home Trash when the item is on
/// the same disk, otherwise through `gio`, which knows the Trash folders of other disks.
pub fn to_trash(path: &Path) -> Result<(), String> {
    let trash = dirs::data_dir().ok_or("no data folder")?.join("Trash");
    match into(&trash, path) {
        Ok(()) => Ok(()),
        Err(error) if error.raw_os_error() == Some(libc::EXDEV) => {
            let output = std::process::Command::new("gio").arg("trash").arg("--").arg(path).output().map_err(|_| error.to_string())?;
            if output.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&output.stderr).trim().to_string()) }
        }
        Err(error) => Err(error.to_string()),
    }
}

fn into(trash: &Path, path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    let path = std::path::absolute(path)?;
    let (files, info) = (trash.join("files"), trash.join("info"));
    for dir in [&files, &info] {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    let name = path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?.to_string_lossy().into_owned();
    let text = format!("[Trash Info]\nPath={}\nDeletionDate={}\n", percent(&path), now());
    // Creating the `.trashinfo` file is what takes the name: two programs can't get the same one.
    let mut number = 1;
    let (mut note, note_path, target) = loop {
        let name = if number == 1 { name.clone() } else { format!("{name}.{number}") };
        let (note, target): (PathBuf, PathBuf) = (info.join(format!("{name}.trashinfo")), files.join(&name));
        number += 1;
        if fs::symlink_metadata(&target).is_ok() {
            continue;
        }
        match fs::OpenOptions::new().write(true).create_new(true).open(&note) {
            Ok(file) => break (file, note, target),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let moved = note.write_all(text.as_bytes()).and_then(|()| fs::rename(&path, &target));
    if moved.is_err() {
        let _ = fs::remove_file(&note_path);
    }
    moved
}

/// A path as the specification wants it: percent-encoded bytes, slashes kept.
fn percent(path: &Path) -> String {
    path.as_os_str()
        .as_bytes()
        .iter()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => char::from(*byte).to_string(),
            other => format!("%{other:02X}"),
        })
        .collect()
}

/// Local time as `YYYY-MM-DDThh:mm:ss`.
fn now() -> String {
    // SAFETY: `time` takes a null pointer; `localtime_r` fills the zeroed struct it is given.
    let tm = unsafe {
        let seconds = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&seconds, &mut tm);
        tm
    };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_parent_is_read_past_any_name() {
        assert_eq!(parent_in("12 (a) b (c)) S 7 12 12 0"), Some(7));
        assert_eq!(parent_of(std::process::id()), Some(std::os::unix::process::parent_id()));
    }

    #[test]
    fn a_started_process_is_a_child_and_its_disk_priority_comes_back() {
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        let found = children(std::process::id()).contains(&pid);
        // SAFETY: a plain system call that only reads.
        let class = || unsafe { libc::syscall(libc::SYS_ioprio_get, 1, pid as libc::c_int) } >> 13;
        let (down, idle) = (set_background(pid, true), class());
        let (up, usual) = (set_background(pid, false), class());
        let _ = child.kill();
        let _ = child.wait();
        assert!(found && down && up);
        assert_eq!(idle, 3);
        assert_ne!(usual, 3);
    }

    #[test]
    fn a_missing_tool_has_a_package() {
        assert_eq!(package_command("apt-get", "go").unwrap().last(), Some(&"golang-go"));
        assert_eq!(package_command("pacman", "clangd").unwrap().last(), Some(&"clang"));
        // Swift is too big to be put in by a button, and other managers aren't known.
        assert!(package_command("apt-get", "sourcekit-lsp").is_none());
        assert!(package_command("apk", "go").is_none());
        assert!(!writable(Path::new("/proc/1/fd")) && writable(&std::env::temp_dir()));
    }

    #[test]
    fn free_memory_is_the_available_share() {
        assert_eq!(share_in("MemTotal:  1000 kB\nMemFree: 1 kB\nMemAvailable:  250 kB\n"), Some(0.25));
        assert_eq!(share_in("MemTotal: 1000 kB\n"), None);
    }

    #[test]
    fn the_trash_keeps_where_an_item_came_from() {
        let dir = std::env::temp_dir().join(format!("pult-linux-trash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let trash = dir.join("Trash");
        let item = dir.join("Удалённые 1%");
        for text in ["one", "two"] {
            fs::create_dir_all(&item).unwrap();
            fs::write(item.join("x"), text).unwrap();
            into(&trash, &item).unwrap();
            assert!(!item.exists());
        }
        assert_eq!(fs::read_to_string(trash.join("files/Удалённые 1%/x")).unwrap(), "one");
        assert_eq!(fs::read_to_string(trash.join("files/Удалённые 1%.2/x")).unwrap(), "two");
        let note = fs::read_to_string(trash.join("info/Удалённые 1%.trashinfo")).unwrap();
        assert!(note.starts_with("[Trash Info]\nPath=/") && note.contains("%201%25\nDeletionDate=2"), "{note}");
        // What can't be moved leaves no note behind.
        assert!(into(&trash, &dir.join("missing")).is_err());
        assert!(!trash.join("info/missing.trashinfo").exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
