//! Fuck Claude (`fclaude`): an experimental stand-in for the `claude` program that Pult can run its sessions
//! through. It takes Claude Code's flags, writes the same live registry and transcripts, and answers either through
//! the installed `claude` (the normal mode) or through its own agent (`--fuckmode`).
//!
//! Pult installs its own copy from the published build (`MANIFEST`) into its data folder and never uses another
//! one. Two settings for all sessions of this computer: run them through Fuck Claude, and the mode. A copy that is
//! gone or doesn't start leaves the sessions on Claude Code.

use sha2::{Digest as _, Sha256};
use std::fs;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

/// The description of the newest published build.
pub const MANIFEST: &str = "https://pult.hitkey.io/fclaude.json";

/// The published build: what `scripts/publish-fclaude.sh` writes.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Build {
    pub version: String,
    pub sha256: String,
    pub size: u64,
    pub url: String,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// What this computer chose and has: `settings.json` beside the program in Pult's data folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    /// Sessions run through Fuck Claude.
    #[serde(default)]
    pub enabled: bool,
    /// The mode of all sessions: Fuck Claude's own agent instead of Claude Code.
    #[serde(default)]
    pub fuckmode: bool,
    /// The published version that is installed.
    #[serde(default)]
    pub version: Option<String>,
}

/// Where Pult keeps its copy: `<data>/fclaude/`.
pub fn folder(data: &Path) -> PathBuf {
    data.join("fclaude")
}

pub fn program(data: &Path) -> PathBuf {
    folder(data).join("fclaude")
}

fn settings_path(data: &Path) -> PathBuf {
    folder(data).join("settings.json")
}

pub fn settings(data: &Path) -> Settings {
    fs::read(settings_path(data)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

pub fn save_settings(data: &Path, settings: &Settings) -> Result<(), String> {
    let path = settings_path(data);
    fs::create_dir_all(folder(data)).map_err(|error| error.to_string())?;
    let part = path.with_extension("json.part");
    fs::write(&part, serde_json::to_vec_pretty(settings).map_err(|error| error.to_string())?).map_err(|error| error.to_string())?;
    fs::rename(&part, &path).map_err(|error| error.to_string())
}

/// The program is in place and may be run (not whether it starts: `starts` asks it).
pub fn present(data: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    fs::metadata(program(data)).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// The program answers `--version` within a few seconds.
pub fn starts(program: &Path) -> bool {
    let Ok(mut child) = std::process::Command::new(program)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return false;
    };
    for _ in 0..50 {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => return false,
        }
    }
    let _ = child.kill();
    false
}

/// How sessions start right now on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Claude,
    Fclaude { fuckmode: bool },
}

/// The engine of a new launch: Fuck Claude when it is on and its program is in place.
pub fn engine(data: &Path) -> Engine {
    let settings = settings(data);
    if settings.enabled && present(data) { Engine::Fclaude { fuckmode: settings.fuckmode } } else { Engine::Claude }
}

/// Run a session through Fuck Claude instead of `claude`: the same arguments (it takes Claude Code's flags), plus
/// `--fuckmode` in that mode. The `claude` the login environment found is handed over as `CLAUDE_BIN`, so the
/// normal mode answers with the same Claude Code as a session without Fuck Claude.
pub fn wrap(launch: crate::sessions::Launch, program: &Path, fuckmode: bool) -> crate::sessions::Launch {
    let crate::sessions::Launch { program: claude, mut args, mut env } = launch;
    // Without a login environment the launch is `zsh -lc 'exec claude "$@"' claude <args>`: the arguments start
    // after the first three.
    if claude.ends_with("zsh") && args.first().is_some_and(|arg| arg == "-lc") {
        args.drain(..3.min(args.len()));
    } else {
        env.retain(|(name, _)| name != "CLAUDE_BIN");
        env.push(("CLAUDE_BIN".to_string(), claude.to_string_lossy().into_owned()));
    }
    if fuckmode {
        args.insert(0, "--fuckmode".to_string());
    }
    crate::sessions::Launch { program: program.to_path_buf(), args, env }
}

// ───────────────────────── published builds ─────────────────────────

/// Why an install or a check didn't work: shown under the row, with "Retry".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The description of the build couldn't be read.
    NoNetwork,
    /// The download broke off.
    Interrupted,
    /// What came isn't what was published.
    Mismatch,
    /// Couldn't write into Pult's folder (no space, no rights).
    Disk,
    /// The downloaded program doesn't start.
    WontRun,
    Cancelled,
}

fn agent(timeout: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_global(timeout)
        .timeout_per_read(Some(Duration::from_secs(120)))
        .http_status_as_error(false)
        .user_agent(concat!("pult/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

pub fn parse_build(text: &str) -> Option<Build> {
    let build: Build = serde_json::from_str(text).ok()?;
    (build.url.starts_with("https://") && build.sha256.len() == 64 && !build.version.is_empty()).then_some(build)
}

/// The newest published build.
pub fn latest() -> Result<Build, Failure> {
    let mut response = agent(Some(Duration::from_secs(30))).get(MANIFEST).call().map_err(|_| Failure::NoNetwork)?;
    if response.status().as_u16() != 200 {
        return Err(Failure::NoNetwork);
    }
    let text = response.body_mut().read_to_string().map_err(|_| Failure::NoNetwork)?;
    parse_build(&text).ok_or(Failure::NoNetwork)
}

/// `a` is a newer build than `b`: `2.1.332-120` after `2.1.332-115`, `2.1.333-1` after both.
pub fn newer(a: &str, b: &str) -> bool {
    let parts = |version: &str| -> Vec<u64> { version.split(['.', '-']).map(|part| part.trim().parse().unwrap_or(0)).collect() };
    parts(a) > parts(b)
}

/// Download, check and put the build in place. `received` counts the bytes as they come. Settings keep everything
/// but the version; a program already there is replaced only once the new one has started.
pub fn install(data: &Path, build: &Build, received: &AtomicU64, cancel: &AtomicBool) -> Result<(), Failure> {
    let dir = folder(data);
    fs::create_dir_all(&dir).map_err(|_| Failure::Disk)?;
    let work = dir.join(".install");
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(|_| Failure::Disk)?;
    let result = install_into(&work, data, build, received, cancel);
    let _ = fs::remove_dir_all(&work);
    result
}

fn install_into(work: &Path, data: &Path, build: &Build, received: &AtomicU64, cancel: &AtomicBool) -> Result<(), Failure> {
    let zip = work.join("fclaude.zip");
    let mut response = agent(None).get(&build.url).call().map_err(|_| Failure::Interrupted)?;
    if response.status().as_u16() != 200 {
        return Err(Failure::Interrupted);
    }
    let mut body = response.body_mut().as_reader();
    let mut out = fs::File::create(&zip).map_err(|_| Failure::Disk)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 << 10];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(Failure::Cancelled);
        }
        let read = body.read(&mut buffer).map_err(|_| Failure::Interrupted)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        out.write_all(&buffer[..read]).map_err(|_| Failure::Disk)?;
        received.fetch_add(read as u64, Ordering::Relaxed);
    }
    drop(out);
    let sha: String = hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    if sha != build.sha256 {
        return Err(Failure::Mismatch);
    }
    let unpacked = work.join("unpacked");
    let status = std::process::Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(&zip)
        .arg(&unpacked)
        .status()
        .map_err(|_| Failure::Disk)?;
    if !status.success() {
        return Err(Failure::Mismatch);
    }
    let new = unpacked.join("fclaude");
    if !new.is_file() {
        return Err(Failure::Mismatch);
    }
    let _ = std::process::Command::new("/usr/bin/xattr").arg("-c").arg(&new).status();
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&new, fs::Permissions::from_mode(0o755)).map_err(|_| Failure::Disk)?;
    }
    if !starts(&new) {
        return Err(Failure::WontRun);
    }
    // A rename, not a copy over the old file: running sessions keep theirs, and macOS kills a binary copied over a
    // signed one.
    fs::rename(&new, program(data)).map_err(|_| Failure::Disk)?;
    let mut settings = settings(data);
    settings.version = Some(build.version.clone());
    save_settings(data, &settings).map_err(|_| Failure::Disk)
}

/// Remove Pult's copy and switch it off. Fuck Claude's own settings (`~/.forgecode`) stay.
pub fn remove(data: &Path) -> Result<(), String> {
    match fs::remove_file(program(data)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    save_settings(data, &Settings::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::Launch;

    #[test]
    fn builds_are_ordered_by_their_numbers() {
        assert!(newer("2.1.332-120", "2.1.332-115"));
        assert!(newer("2.1.333-1", "2.1.332-120"));
        assert!(!newer("2.1.332-115", "2.1.332-115"));
        assert!(!newer("2.1.332-9", "2.1.332-10"));
    }

    #[test]
    fn a_build_is_taken_only_over_https_with_its_checksum() {
        let good = r#"{"version":"2.1.332-115","sha256":"0235529200000000000000000000000000000000000000000000000000000000","size":4187618,"url":"https://example.com/f.zip","arch":"arm64","notes":[]}"#;
        assert_eq!(parse_build(good).map(|build| build.size), Some(4187618));
        assert!(parse_build(&good.replace("https://", "http://")).is_none());
        assert!(parse_build(&good.replace("02355292", "")).is_none());
    }

    #[test]
    fn a_session_runs_through_fclaude_with_the_same_flags() {
        let launch = Launch {
            program: PathBuf::from("/opt/tools/claude"),
            args: vec!["--resume".into(), "x".into()],
            env: vec![("PATH".into(), "/bin".into())],
        };
        let wrapped = wrap(launch.clone(), Path::new("/data/fclaude/fclaude"), false);
        assert_eq!(wrapped.program, PathBuf::from("/data/fclaude/fclaude"));
        assert_eq!(wrapped.args, ["--resume", "x"]);
        assert!(wrapped.env.contains(&("CLAUDE_BIN".into(), "/opt/tools/claude".into())));
        assert_eq!(wrap(launch, Path::new("/f"), true).args[0], "--fuckmode");
        let shell = Launch {
            program: PathBuf::from("/bin/zsh"),
            args: vec!["-lc".into(), "exec …".into(), "claude".into(), "--resume".into(), "x".into()],
            env: Vec::new(),
        };
        assert_eq!(wrap(shell, Path::new("/f"), false).args, ["--resume", "x"]);
    }

    /// The real published build into `PULT_FCLAUDE_DATA`:
    /// `PULT_FCLAUDE_DATA=<folder> cargo test live_fclaude_install -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_fclaude_install() {
        let data = PathBuf::from(std::env::var("PULT_FCLAUDE_DATA").expect("PULT_FCLAUDE_DATA"));
        let build = latest().expect("the published build");
        let (received, cancel) = (AtomicU64::new(0), AtomicBool::new(false));
        install(&data, &build, &received, &cancel).expect("installed");
        assert_eq!(received.load(Ordering::Relaxed), build.size);
        assert!(present(&data) && starts(&program(&data)));
        assert_eq!(settings(&data).version.as_deref(), Some(build.version.as_str()));
        println!("installed {} into {}", build.version, data.display());
    }

    #[test]
    fn sessions_stay_on_claude_until_the_program_is_there() {
        let data = std::env::temp_dir().join(format!("pult-fclaude-{}", std::process::id()));
        let _ = fs::remove_dir_all(&data);
        save_settings(&data, &Settings { enabled: true, fuckmode: true, version: Some("1-1".into()) }).unwrap();
        assert_eq!(engine(&data), Engine::Claude);
        fs::write(program(&data), "#!/bin/sh\n").unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(program(&data), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(engine(&data), Engine::Fclaude { fuckmode: true });
        remove(&data).unwrap();
        assert_eq!((engine(&data), settings(&data)), (Engine::Claude, Settings::default()));
        let _ = fs::remove_dir_all(&data);
    }
}
