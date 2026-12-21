//! "Continue here" for a session open in another window (iTerm2, Terminal, VS Code…): Pult closes it there and
//! starts it in its own terminal under the same id. The process is the one Claude Code's live registry
//! (`~/.claude/sessions/<pid>.json`) gives for that session; before any signal the record is read again, so a pid
//! that went to another process is never touched.

#[cfg(target_os = "macos")]
use std::{ffi::c_void, path::PathBuf};
use std::{
    time::{Duration, Instant},
};

/// How long Claude Code gets to finish the transcript after the hangup.
const GRACE: Duration = Duration::from_secs(10);

/// Why the session could not be closed there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The process belongs to another macOS user.
    NotOurs,
    /// It was still there after the hangup and the kill.
    Stuck,
}

#[cfg(target_os = "macos")]
/// The app a process runs under: the first `.app` among its ancestors ("iTerm2", "Terminal", "Visual Studio Code").
pub fn program_of(pid: u32) -> Option<String> {
    let mut pid = pid;
    for _ in 0..24 {
        if let Some(app) = path_of(pid).and_then(|path| app_in(&path)) {
            return Some(app);
        }
        pid = parent_of(pid).filter(|&parent| parent > 1 && parent != pid)?;
    }
    None
}

/// The terminal or editor a process runs under: the first known one among its ancestors.
#[cfg(not(target_os = "macos"))]
pub fn program_of(pid: u32) -> Option<String> {
    let mut pid = pid;
    for _ in 0..24 {
        if let Some(name) = crate::linux::program_name(pid).and_then(|name| crate::linux::known_program(&name)) {
            return Some(name.to_string());
        }
        pid = crate::linux::parent_of(pid).filter(|&parent| parent > 1 && parent != pid)?;
    }
    None
}

#[cfg(target_os = "macos")]
/// The name of the outermost `.app` in an executable's path.
fn app_in(path: &std::path::Path) -> Option<String> {
    let app = path.components().find_map(|part| {
        let name = part.as_os_str().to_string_lossy();
        name.strip_suffix(".app").map(str::to_string)
    })?;
    // iTerm2 lives in "iTerm.app".
    Some(if app == "iTerm" { String::from("iTerm2") } else { app })
}

#[cfg(target_os = "macos")]
fn path_of(pid: u32) -> Option<PathBuf> {
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is as large as the call says it writes at most.
    let length = unsafe { libc::proc_pidpath(pid as libc::c_int, buffer.as_mut_ptr() as *mut c_void, buffer.len() as u32) };
    (length > 0).then(|| PathBuf::from(String::from_utf8_lossy(&buffer[..length as usize]).into_owned()))
}

#[cfg(target_os = "macos")]
fn parent_of(pid: u32) -> Option<u32> {
    // SAFETY: `proc_bsdinfo` is plain data; the call fills at most `size` bytes of it.
    unsafe {
        let mut info: libc::proc_bsdinfo = std::mem::zeroed();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let got = libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDTBSDINFO, 0, &mut info as *mut _ as *mut c_void, size);
        (got == size).then_some(info.pbi_ppid)
    }
}

/// The live record of `pid` still names `session`.
fn still_that_session(pid: u32, session: &str) -> bool {
    let Some(home) = dirs::home_dir() else {
        return false;
    };
    std::fs::read_to_string(home.join(".claude").join("sessions").join(format!("{pid}.json")))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|record| record.get("sessionId").and_then(serde_json::Value::as_str).map(|id| id == session))
        .unwrap_or(false)
}

fn wait_gone(pid: u32, within: Duration) -> bool {
    let started = Instant::now();
    while started.elapsed() < within {
        if !crate::sessions::alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    !crate::sessions::alive(pid)
}

/// Close the session there: a hangup, as when its window is closed (Claude Code finishes the transcript), and after
/// `GRACE` a kill. A process gone already, or one that is no longer this session, counts as closed.
pub fn close(pid: u32, session: &str) -> Result<(), Refusal> {
    if !crate::sessions::alive(pid) || !still_that_session(pid, session) {
        return Ok(());
    }
    let Ok(target) = libc::pid_t::try_from(pid) else {
        return Ok(());
    };
    // SAFETY: a signal to the one process the registry names for this session, checked just above.
    if unsafe { libc::kill(target, libc::SIGHUP) } != 0 {
        return match std::io::Error::last_os_error().raw_os_error() {
            Some(libc::ESRCH) => Ok(()),
            _ => Err(Refusal::NotOurs),
        };
    }
    if wait_gone(pid, GRACE) {
        return Ok(());
    }
    // SAFETY: the same process, still running after the hangup.
    unsafe { libc::kill(target, libc::SIGKILL) };
    if wait_gone(pid, Duration::from_secs(3)) { Ok(()) } else { Err(Refusal::Stuck) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "macos")]
    fn the_app_is_the_outermost_bundle() {
        assert_eq!(app_in(std::path::Path::new("/Applications/iTerm.app/Contents/MacOS/iTerm2")).as_deref(), Some("iTerm2"));
        assert_eq!(
            app_in(std::path::Path::new("/Applications/Visual Studio Code.app/Contents/Frameworks/Code Helper.app/Contents/MacOS/x"))
                .as_deref(),
            Some("Visual Studio Code")
        );
        assert_eq!(app_in(std::path::Path::new("/bin/zsh")), None);
    }

    #[test]
    fn a_process_of_another_session_is_not_touched() {
        // This test's own process has no live record: nothing is sent to it.
        assert_eq!(close(std::process::id(), "no-such-session"), Ok(()));
        assert!(crate::sessions::alive(std::process::id()));
    }
}
