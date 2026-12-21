//! Claude Code sessions: each Pult project has one pinned to it.
//!
//! Since 0.3.0 a session is a plain interactive `claude` running in the project's terminal inside Pult — a child of
//! Pult, so macOS attributes what it does (permissions, App Management) to Pult and not to a versioned Claude Code
//! binary, the way iTerm works. Pult owns the process: it starts it (`launch_args` + `launch`), pauses it (closes
//! the terminal: SIGHUP, Claude Code finishes writing the transcript), and after a restart of Pult starts again every
//! session that was running (`runs.rs`). What a running session is doing comes from the live registry
//! `~/.claude/sessions/<pid>.json` (`live_sessions`, `agents_from_live`) and from the program's own reports over
//! OSC 7501 (`program_status.rs`); no `claude agents` poll.
//!
//! Background sessions (`claude --bg`) of Pult 0.2 and older are read once, to move them in (`try_agents`).
//! The list of a folder's transcripts comes from the file names `~/.claude/projects/<folder>/<id>.jsonl`
//! (this location is documented); the title from the contents is best effort.

use std::{
    collections::HashMap,
    fs,
    io::{BufRead as _, BufReader},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{Duration, Instant, SystemTime},
};

use serde::Deserialize;

use crate::i18n::t;

/// What the session is doing now — for the icon in the project list and the "Session" section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    /// Claude is answering or running a command.
    Working,
    /// Claude asked a question or is waiting for permission.
    Waiting,
    /// The turn is over; the session is waiting for the next message.
    Ready,
    /// No process: paused, unloaded when idle, or after a reboot. The transcript is on disk.
    Stopped,
}

/// A line of `claude agents --json`.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Agent {
    /// The background session's short id — used by `attach` and `stop`. Sessions open in a window have none.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(rename = "sessionId", default)]
    pub session_id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub status: Option<String>,
    /// State at the supervisor: `stopped` — stopped (`claude stop`, pause); anything else without `pid` —
    /// unloaded when idle but alive: `attach` will start it.
    #[serde(default)]
    pub state: Option<String>,
    /// Session name (`-n` / `/rename`).
    #[serde(default)]
    pub name: Option<String>,
    /// The session's working folder.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    /// What the session waits for when its status is `waiting` (`input needed`…), from the live registry.
    #[serde(skip)]
    pub waiting_for: Option<String>,
    /// The program behind the session when it isn't Claude Code itself: `fclaude` (its record says so).
    #[serde(skip)]
    pub engine: Option<String>,
    /// What answers in that program: Fuck Claude's own agent (`fuckmode`). Builds before 2.1.332-159 also had
    /// `normal`, where Claude Code answered.
    #[serde(skip)]
    pub mode: Option<String>,
}

impl Agent {
    pub fn is_background(&self) -> bool {
        self.kind == "background"
    }

    pub fn is_running(&self) -> bool {
        self.pid.is_some()
    }

    /// Stopped by a pause (not just unloaded when idle), or ended (`done`): `attach` doesn't bring an ended one
    /// back, Continue restarts it (`resume` → `respawn`).
    pub fn is_stopped(&self) -> bool {
        !self.is_running() && matches!(self.state.as_deref(), Some("stopped" | "done"))
    }

    /// Take what the process says about itself in the live registry (see `Live`), fresher than the supervisor's
    /// list. Returns whether anything shown changed.
    pub fn apply_live(&mut self, live: &Live) -> bool {
        let before = (self.status.clone(), self.state.clone(), self.waiting_for.clone(), self.name.clone());
        let known = matches!(live.status.as_deref(), Some("busy" | "waiting" | "idle" | "shell"));
        if known && self.status != live.status {
            self.status = live.status.clone();
            // The supervisor's `state` was read with the previous status and would contradict the new one: a turn
            // that started is `working`; between turns (`idle`, or `shell` — only a background command still
            // runs) it is `done`. `waiting` is read from the status alone.
            match live.status.as_deref() {
                Some("busy") => self.state = Some("working".into()),
                Some("idle" | "shell") => self.state = Some("done".into()),
                _ => {}
            }
        }
        self.waiting_for = live.waiting_for.clone().filter(|_| self.status.as_deref() == Some("waiting"));
        self.engine = live.engine.clone();
        self.mode = live.mode.clone();
        if live.name.is_some() {
            self.name = live.name.clone();
        }
        before != (self.status.clone(), self.state.clone(), self.waiting_for.clone(), self.name.clone())
    }

    pub fn activity(&self) -> Activity {
        if self.is_stopped() {
            return Activity::Stopped;
        }
        if !self.is_running() {
            return Activity::Ready;
        }
        // A finished turn (`state: done`) stays "busy" while background shells it started keep running (a dev
        // server, a test backend): Claude itself is waiting for the user, so that is Ready, not Working.
        if self.state.as_deref() == Some("done") && self.status.as_deref() != Some("waiting") {
            return Activity::Ready;
        }
        match self.status.as_deref() {
            Some("busy" | "shell") => Activity::Working,
            Some("waiting") => Activity::Waiting,
            _ => Activity::Ready,
        }
    }
}

/// What a running `claude` process writes about itself to `~/.claude/sessions/<pid>.json`: read from the file,
/// without starting a process (`claude agents` takes one every time and is slow when the Mac is short of memory).
/// An internal format, read defensively like `jobs/<id>/state.json`; a record that is missing or unreadable
/// just means the supervisor's list is used alone.
#[derive(Clone, Debug, PartialEq)]
pub struct Live {
    pub session_id: String,
    /// `busy` — working on a turn, `waiting` — something waits on the person (`waiting_for` says what), `idle` —
    /// between turns, `shell` — between turns with a background command still running.
    pub status: Option<String>,
    pub waiting_for: Option<String>,
    pub name: Option<String>,
    /// `procStart`: tells this process from another that got the same pid later.
    pub proc_start: String,
    /// `interactive` — a `claude` in a terminal (Pult's or another one), `bg` — a background session.
    pub kind: String,
    pub cwd: Option<PathBuf>,
    /// `fclaude` when Fuck Claude runs the session; Claude Code writes no such field.
    pub engine: Option<String>,
    /// Fuck Claude's mode: `fuckmode`; builds before 2.1.332-159 also wrote `normal`.
    pub mode: Option<String>,
    /// Processes this one started to run the same conversation (Fuck Claude's `claude` for a turn): not a second
    /// window on it.
    pub children: Vec<u32>,
}

fn parse_live(bytes: &[u8]) -> Option<(u32, Live)> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let pid = u32::try_from(value.get("pid")?.as_u64()?).ok()?;
    let text = |key: &str| value.get(key).and_then(serde_json::Value::as_str).filter(|text| !text.is_empty()).map(str::to_string);
    Some((
        pid,
        Live {
            session_id: text("sessionId")?,
            status: text("status"),
            waiting_for: text("waitingFor"),
            name: text("name"),
            proc_start: text("procStart").unwrap_or_default(),
            kind: text("kind").unwrap_or_default(),
            cwd: text("cwd").map(PathBuf::from),
            engine: text("engine"),
            mode: text("mode"),
            children: value
                .get("childPids")
                .and_then(serde_json::Value::as_array)
                .map(|pids| pids.iter().filter_map(|pid| u32::try_from(pid.as_u64()?).ok()).collect())
                .unwrap_or_default(),
        },
    ))
}

/// Leave out the records of processes another record started for the same conversation (`childPids`): the
/// `claude` Fuck Claude runs a turn with writes a record of its own.
fn without_children(mut live: HashMap<u32, Live>) -> HashMap<u32, Live> {
    let children: Vec<(u32, String)> = live
        .values()
        .flat_map(|parent| parent.children.iter().map(move |child| (*child, parent.session_id.clone())))
        .collect();
    for (child, session) in children {
        if live.get(&child).is_some_and(|record| record.session_id == session) {
            live.remove(&child);
        }
    }
    live
}

/// The live registry: running processes by pid. Dead ones (a file left behind by a crash) are left out.
pub fn live_sessions() -> HashMap<u32, Live> {
    let Some(dir) = dirs::home_dir().map(|home| home.join(".claude").join("sessions")) else {
        return HashMap::new();
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return HashMap::new();
    };
    let live = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|extension| extension == "json"))
        .filter_map(|entry| parse_live(&fs::read(entry.path()).ok()?))
        .filter(|(pid, _)| alive(*pid))
        .collect();
    without_children(live)
}

/// The running sessions as `Agent`s, from the live registry alone: every `claude` process, Pult's and others'.
/// A session has an entry only while its process runs.
pub fn agents_from_live(live: &HashMap<u32, Live>) -> Vec<Agent> {
    let mut agents: Vec<Agent> = live
        .iter()
        .map(|(pid, live)| {
            let mut agent = Agent {
                session_id: live.session_id.clone(),
                kind: if live.kind == "bg" { "background".into() } else { live.kind.clone() },
                pid: Some(*pid),
                cwd: live.cwd.clone(),
                ..Agent::default()
            };
            agent.apply_live(live);
            agent
        })
        .collect();
    agents.sort_by_key(|agent| agent.pid);
    agents
}

/// A saved transcript of the folder.
#[derive(Clone, Debug)]
pub struct Transcript {
    pub id: String,
    pub title: String,
    pub modified: SystemTime,
    pub size: u64,
}

/// Every session Pult starts runs without permission prompts.
/// `attach` takes no flags: an attached session keeps the mode it was started in.
pub const SKIP_PERMISSIONS: &str = "--dangerously-skip-permissions";

/// Sessions of a project work in its folder together, not each in a worktree of its own: what one changes,
/// the others see at once: nothing is isolated from the neighbours. Claude Code
/// otherwise moves a background session in a repository into `.claude/worktrees/<task>` before its first
/// edit (`worktree.bgIsolation`, on by default). The flag is kept in the session's respawn flags, so it holds
/// across restarts; the `CLAUDE_BG_ISOLATION` variable is not carried into a background session (checked
/// on Claude Code 2.1.330).
pub const SHARED_CHECKOUT: [&str; 2] = ["--settings", r#"{"worktree":{"bgIsolation":"none"}}"#];

/// How a session starts in Pult's terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// A new conversation under an id Pult chose (`new_session_id`).
    New,
    /// The pinned conversation, from where it left off: the same id, the transcript goes on.
    Resume,
}

/// The `claude` arguments of a session in Pult's terminal. Built at every start, not kept anywhere: the name,
/// "no permission prompts" (`SKIP_PERMISSIONS`, the owner's decision) and the project's models (`settings` — the
/// `--settings` value, `models::session_flag`) always come from Pult's own state of the moment.
pub fn launch_args(start: Start, session_id: &str, name: &str, settings: &str, model: Option<&str>) -> Vec<String> {
    let first = match start {
        Start::New => "--session-id",
        Start::Resume => "--resume",
    };
    let mut args: Vec<String> =
        [first, session_id, "-n", name, SKIP_PERMISSIONS, "--settings", settings].into_iter().map(str::to_string).collect();
    if let Some(model) = model {
        args.extend(["--model".to_string(), model.to_string()]);
    }
    args
}

/// The model a resumed session has to be told explicitly. On `--resume` Claude Code goes back to the model of the
/// conversation's last answer (`requestedModel`) — after the project moved from GLM to Claude that is a GLM model,
/// which Anthropic doesn't serve (and the same between any two providers). Then: Claude — the model chosen in Claude
/// Code's settings (`opus` without one); GLM, MiniMax, DeepSeek and Bedrock — `opus`, which their settings turn into
/// their own model.
pub fn model_override(last: Option<&str>, provider: crate::models::Provider, chosen: Option<&str>) -> Option<String> {
    if crate::models::provider_of_model(last?) == provider {
        return None;
    }
    match provider {
        crate::models::Provider::Claude => Some(chosen.filter(|model| !model.is_empty()).unwrap_or("opus").to_string()),
        crate::models::Provider::Glm | crate::models::Provider::Minimax | crate::models::Provider::Deepseek | crate::models::Provider::Bedrock => {
            Some("opus".to_string())
        }
    }
}

/// The model the conversation's last answer was asked of (`requestedModel` of the last `assistant` line).
/// Reads the end of the transcript only.
pub fn last_requested_model(transcript: &Path) -> Option<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut file = fs::File::open(transcript).ok()?;
    let length = file.metadata().ok()?.len();
    let mut tail = Vec::new();
    for window in [1u64 << 20, 8 << 20] {
        file.seek(SeekFrom::Start(length.saturating_sub(window))).ok()?;
        tail.clear();
        file.by_ref().take(window).read_to_end(&mut tail).ok()?;
        let text = String::from_utf8_lossy(&tail);
        for line in text.lines().rev() {
            if !line.contains("\"requestedModel\"") {
                continue;
            }
            let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            if value.get("type").and_then(|kind| kind.as_str()) == Some("assistant")
                && let Some(model) = value.get("requestedModel").and_then(|model| model.as_str())
            {
                return Some(model.to_string());
            }
        }
        if window >= length {
            break;
        }
    }
    None
}

/// The model chosen in Claude Code's own settings (`"model"`), if any.
pub fn chosen_model() -> Option<String> {
    let path = dirs::home_dir()?.join(".claude/settings.json");
    let value: serde_json::Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    value.get("model")?.as_str().map(str::to_string)
}

/// What Pult's terminal runs for a session: the program, its arguments and the environment on top of Pult's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// `claude <args>` with the user's login environment, like a new iTerm tab: `claude` straight, so the terminal's
/// child process is Claude Code itself (its pid is the one in the live registry). Without an answer from the login
/// shell — through `zsh -lc`, as before. Reads the login shell (cached for an hour): call off the main thread.
pub fn launch(args: Vec<String>) -> Launch {
    let mut launch = match login_env() {
        Some(env) => Launch { program: env.claude, args, env: env.vars },
        None => {
            let mut all = vec!["-lc".to_string(), EXEC_CLAUDE.to_string(), "claude".to_string()];
            all.extend(args);
            Launch { program: PathBuf::from(SHELL), args: all, env: Vec::new() }
        }
    };
    if wants_fullscreen(&dirs::home_dir().unwrap_or_default().join(".claude/settings.json")) {
        launch.env.retain(|(name, _)| name != NO_FLICKER);
        launch.env.push((NO_FLICKER.to_string(), "1".to_string()));
    }
    launch.env.retain(|(name, _)| name != NO_AGENT_VIEW);
    launch.env.push((NO_AGENT_VIEW.to_string(), "1".to_string()));
    launch
}

/// Claude Code's agent view off (`disableAgentView`): no ← for agents, `/background`, `--bg`, on-demand daemon.
/// One ← on an empty input line otherwise sends the session to a background job under a new id, and the project's
/// session in Pult stops being the one the person talks to. Pult runs the sessions itself, so it needs none of that.
const NO_AGENT_VIEW: &str = "CLAUDE_CODE_DISABLE_AGENT_VIEW";

/// Forces Claude Code's fullscreen renderer. Claude Code turns fullscreen off for the whole Mac after two launches
/// that died before their first frame — and Pult closes sessions that are still starting (pause, quit, restart),
/// which counts as such a death. Without fullscreen the input line and the status jump up and down with the output.
const NO_FLICKER: &str = "CLAUDE_CODE_NO_FLICKER";

/// The person chose fullscreen in Claude Code (`"tui": "fullscreen"` in its settings).
fn wants_fullscreen(settings: &Path) -> bool {
    fs::read(settings)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .is_some_and(|value| value.get("tui").and_then(|tui| tui.as_str()) == Some("fullscreen"))
}

/// The project's main session name: the folder in lowercase, underscores and spaces as hyphens, plus `-main`
/// (`EMBER` → `ember-main`, `CEDAR_GARDEN` → `cedar-garden-main`). Like git's main branch:
/// branches via `/branch` are `<project>-<topic>`. The suffix makes the name unambiguous for
/// `claude attach` (which also accepts a part of the name).
pub fn main_name(folder: &str) -> String {
    let base: String = folder
        .to_lowercase()
        .chars()
        .map(|char| if char.is_alphanumeric() { char } else { '-' })
        .collect();
    let base = base.split('-').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-");
    format!("{base}-main")
}

/// The pinned session's name: `<project>-main` for an ordinary project, `<project>-<subproject>` for a
/// subproject, with the subproject name in Latin letters: a Cyrillic name is transliterated (`maple-finansy`).
pub fn session_name(folder: &str, sub: Option<&str>) -> String {
    let main = main_name(folder);
    let Some(sub) = sub else {
        return main;
    };
    let base = main.strip_suffix("-main").unwrap_or(&main);
    let slug = latin_slug(sub);
    format!("{base}-{}", if slug.is_empty() { "sub".to_string() } else { slug })
}

/// A name as a lowercase Latin slug: Cyrillic transliterated, everything else that isn't a letter or a
/// digit becomes a hyphen.
pub(crate) fn latin_slug(name: &str) -> String {
    let mut out = String::new();
    for char in name.to_lowercase().chars() {
        let latin = match char {
            'а' => "a", 'б' => "b", 'в' => "v", 'г' => "g", 'д' => "d", 'е' | 'ё' | 'э' => "e", 'ж' => "zh",
            'з' => "z", 'и' => "i", 'й' | 'ы' => "y", 'к' => "k", 'л' => "l", 'м' => "m", 'н' => "n",
            'о' => "o", 'п' => "p", 'р' => "r", 'с' => "s", 'т' => "t", 'у' => "u", 'ф' => "f", 'х' => "h",
            'ц' => "c", 'ч' => "ch", 'ш' => "sh", 'щ' => "sch", 'ъ' | 'ь' => "", 'ю' => "yu", 'я' => "ya",
            other if other.is_ascii_alphanumeric() => {
                out.push(other);
                continue;
            }
            _ => "-",
        };
        out.push_str(latin);
    }
    out.split('-').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-")
}

/// Running `claude` in `zsh -lc`: the command from the login PATH, or else `~/.local/bin/claude`,
/// where the Claude Code installer puts it (it adds the path to `.zshrc`, which `-l` doesn't read:
/// on a clean Mac Pult couldn't find `claude` at all).
#[cfg(target_os = "macos")]
const EXEC_CLAUDE: &str = "exec \"${commands[claude]:-$HOME/.local/bin/claude}\" \"$@\"";
#[cfg(not(target_os = "macos"))]
const EXEC_CLAUDE: &str = "claude=$(command -v claude) || claude=$HOME/.local/bin/claude; exec \"$claude\" \"$@\"";

/// The shell that runs Pult's own scripts. zsh comes with macOS; on Linux only `sh` is always there.
pub const SHELL: &str = if cfg!(target_os = "macos") { "/bin/zsh" } else { "/bin/sh" };

/// The user's login shell as a command that prints where `claude` is and the environment, after the marker.
#[cfg(target_os = "macos")]
fn env_command() -> Command {
    let mut command = Command::new(SHELL);
    command
        .arg("-lic")
        .arg(format!("printf '\\n{ENV_MARKER}\\0%s\\0' \"${{commands[claude]:-$HOME/.local/bin/claude}}\"; env -0"));
    command
}

/// The person's own shell (`$SHELL`: bash, zsh, fish…) reads its profile and hands over to `sh`, so the script is the
/// same whatever the shell's language, and an alias named `claude` isn't taken for the program.
#[cfg(not(target_os = "macos"))]
fn env_command() -> Command {
    let shell = std::env::var_os("SHELL").map(PathBuf::from).filter(|shell| shell.is_file()).unwrap_or_else(|| "/bin/bash".into());
    let mut command = Command::new(if shell.is_file() { shell } else { PathBuf::from(SHELL) });
    command.arg("-lic").arg(format!(
        "exec /bin/sh -c 'claude=$(command -v claude) || claude=$HOME/.local/bin/claude; printf \"\\n{ENV_MARKER}\\0%s\\0\" \"$claude\"; env -0'"
    ));
    command
}

/// The user's login environment and where `claude` is, read from one login shell and kept for an hour.
#[derive(Clone)]
struct LoginEnv {
    claude: PathBuf,
    vars: Vec<(String, String)>,
}

/// Pult opened from Finder has no user PATH and LANG, and a background session inherits the environment —
/// without the login one its commands won't find brew, cargo and the rest. It is read once, not on every call:
/// `zsh -l` runs `~/.zprofile`, and Pult calls `claude` every few seconds: a profile line that starts a heavy
/// background process would pile such processes up until memory runs out.
fn login_env() -> Option<LoginEnv> {
    static CACHE: std::sync::Mutex<Option<(Instant, LoginEnv)>> = std::sync::Mutex::new(None);
    if let Ok(cache) = CACHE.lock()
        && let Some((at, env)) = cache.as_ref()
        && at.elapsed() < Duration::from_secs(3600)
    {
        return Some(env.clone());
    }
    // Login *and* interactive, like a new terminal tab: most PATH lines live in `~/.zshrc` (Homebrew, Go,
    // Bun…), and without them the sessions' tools — language servers like `gopls` among them — aren't found.
    // `.zshrc` may print (shell integration escapes), so the answer starts after a marker.
    let mut command = env_command();
    command.stdin(Stdio::null());
    detach_from_terminal(&mut command);
    let output = output_within(&mut command, Duration::from_secs(20)).ok()?;
    let env = parse_login_env(&output.stdout)?;
    if let Ok(mut cache) = CACHE.lock() {
        *cache = Some((Instant::now(), env.clone()));
    }
    Some(env)
}

/// Start `command` in a session of its own, with no controlling terminal. An interactive shell (`zsh -i`) started
/// from inside a terminal — `pult …` run by a session's command, a hook — takes that terminal's foreground and
/// doesn't give it back; the session it belongs to then can't read its own terminal and stops taking input
/// (12.12.2026: `tpgid` pointed at a group that was gone). With its own session the shell has no terminal to take.
fn detach_from_terminal(command: &mut Command) {
    use std::os::unix::process::CommandExt as _;
    // SAFETY: `setsid` is async-signal-safe and touches only the child between fork and exec.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
}

const ENV_MARKER: &str = "@@PULT-ENV@@";

fn parse_login_env(stdout: &[u8]) -> Option<LoginEnv> {
    let marker = format!("{ENV_MARKER}\0");
    let start = memchr::memmem::find(stdout, marker.as_bytes())? + marker.len();
    let mut parts = stdout[start..].split(|byte| *byte == 0);
    let claude = PathBuf::from(String::from_utf8_lossy(parts.next()?).into_owned());
    let vars = parts
        .filter_map(|part| {
            let text = String::from_utf8_lossy(part);
            let (key, value) = text.split_once('=')?;
            (!key.is_empty() && !matches!(key, "PWD" | "OLDPWD" | "SHLVL" | "_")).then(|| (key.to_string(), value.to_string()))
        })
        .collect();
    (!claude.as_os_str().is_empty()).then_some(LoginEnv { claude, vars })
}

/// A shell command with the user's login environment (their PATH: `go`, `npm`, `rustup`…).
pub fn login_command(script: &str) -> Command {
    let mut command = Command::new(SHELL);
    match login_env() {
        Some(env) => {
            command.arg("-c").arg(script).envs(env.vars);
        }
        None => {
            command.arg("-lc").arg(script);
        }
    }
    command.stdin(Stdio::null());
    command
}

/// `claude` with the user's login environment.
pub fn claude(cwd: &Path, args: &[&str]) -> Command {
    let mut command = match login_env() {
        Some(env) => {
            let mut command = Command::new(&env.claude);
            command.args(args).envs(env.vars);
            command
        }
        // The login shell didn't answer: as before, through it.
        None => {
            let mut command = Command::new(SHELL);
            command.arg("-lc").arg(EXEC_CLAUDE).arg("claude").args(args);
            command
        }
    };
    command.current_dir(cwd);
    if std::env::var_os("LANG").is_none() {
        command.env("LANG", "en_US.UTF-8");
    }
    command
}

#[cfg(not(target_os = "macos"))]
pub use crate::linux::memory_pressure;

#[cfg(target_os = "macos")]
/// How hard macOS is pressed for memory: 1 — normal, 2 — warning, 4 — critical (0 — unknown).
pub fn memory_pressure() -> u32 {
    let mut value: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    // SAFETY: the name is a NUL-terminated string; the buffer and its size are the variables above.
    let found = unsafe {
        libc::sysctlbyname(
            c"kern.memorystatus_vm_pressure_level".as_ptr(),
            (&raw mut value).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if found == 0 { value.max(0) as u32 } else { 0 }
}

/// A call with a time limit: a hung `claude` doesn't block Pult. If it doesn't fit, the process is killed
/// and the result is a `TimedOut` error.
pub fn output_within(command: &mut Command, limit: Duration) -> std::io::Result<Output> {
    use std::io::Read as _;
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let out = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(pipe) = stdout.as_mut() {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });
    let err = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(pipe) = stderr.as_mut() {
            let _ = pipe.read_to_end(&mut buffer);
        }
        buffer
    });
    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "claude didn't respond in time"));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    Ok(Output { status, stdout: out.join().unwrap_or_default(), stderr: err.join().unwrap_or_default() })
}

/// The shell couldn't find `claude`.
/// Whether Claude Code is installed: the user's shell finds `claude` (or it lies where the installer puts it).
pub fn installed() -> bool {
    if let Some(env) = login_env() {
        return env.claude.is_file();
    }
    let mut command = Command::new(SHELL);
    command.arg("-lc").arg("command -v claude >/dev/null || test -x \"$HOME/.local/bin/claude\"");
    output_within(&mut command, Duration::from_secs(15)).is_ok_and(|output| output.status.success())
}

/// The label of the launchd job Pult 0.2 and older used to start the Claude Code supervisor.
const DAEMON_LABEL: &str = "io.hitkey.pult.claude-daemon";

/// Pult 0.2 started the background-session supervisor as a launchd job of its own. Sessions no longer go through
/// it: once the supervisor has exited (it is transient — with no sessions left it quits), the job is unloaded and
/// its file removed. While it still runs (background sessions Pult didn't start), it is left alone and tried again
/// at the next launch. Returns whether nothing of the job is left.
pub fn retire_daemon_job() -> bool {
    let Some(home) = dirs::home_dir() else {
        return true;
    };
    let plist = dirs::data_dir().unwrap_or_else(|| home.join("Library/Application Support")).join("pult").join("claude-daemon.plist");
    // No file of ours: the job (if any) isn't this Pult's — another profile's, or already gone.
    if !plist.exists() {
        return true;
    }
    let Ok(meta) = fs::metadata(&home) else {
        return true;
    };
    let uid = std::os::unix::fs::MetadataExt::uid(&meta);
    let job = format!("gui/{uid}/{DAEMON_LABEL}");
    let loaded = Command::new("/bin/launchctl").args(["print", &job]).output().is_ok_and(|output| output.status.success());
    if !loaded {
        let _ = fs::remove_file(&plist);
        return true;
    }
    if daemon_alive() {
        return false;
    }
    let _ = Command::new("/bin/launchctl").args(["bootout", &job]).output();
    let _ = fs::remove_file(&plist);
    true
}

/// Whether the supervisor is alive: its pid is in `~/.claude/daemon.lock`.
fn daemon_alive() -> bool {
    let Some(home) = dirs::home_dir() else {
        return true;
    };
    fs::read_to_string(home.join(".claude/daemon.lock"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|lock| lock.get("pid").and_then(serde_json::Value::as_u64))
        .is_some_and(|pid| alive(pid as u32))
}

/// A pinned session of Pult 0.2 that ran in the background: to start again in Pult's terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MovedIn {
    /// The project key.
    pub id: String,
    pub session: String,
    /// It was in the middle of a turn.
    pub busy: bool,
}

/// What a background job's `state.json` says about its session: the short id, the supervisor's state, when.
fn job_of(state: &serde_json::Value) -> Option<(String, String, String, String)> {
    let text = |key: &str| state.get(key).and_then(serde_json::Value::as_str).map(str::to_string);
    Some((text("sessionId")?, text("daemonShort")?, text("state").unwrap_or_default(), text("updatedAt").unwrap_or_default()))
}

/// Which pinned sessions (project key, session) Pult 0.2 kept alive in the background, from the jobs' `state.json`
/// (newest job of a session wins): not stopped, not failed. Each with its short id and whether a turn was going on.
pub fn background_jobs(claude_dir: &Path, pinned: &[(String, String)]) -> Vec<(MovedIn, String)> {
    let mut newest: HashMap<String, (String, String, String)> = HashMap::new();
    for entry in fs::read_dir(claude_dir.join("jobs")).into_iter().flatten().filter_map(Result::ok) {
        let Some(state) = fs::read(entry.path().join("state.json")).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()) else {
            continue;
        };
        let Some((session, short, job_state, updated)) = job_of(&state) else {
            continue;
        };
        if newest.get(&session).is_none_or(|(_, _, seen)| *seen < updated) {
            newest.insert(session, (short, job_state, updated));
        }
    }
    pinned
        .iter()
        .filter_map(|(id, session)| {
            let (short, state, _) = newest.get(session)?;
            (!matches!(state.as_str(), "stopped" | "failed" | "")).then(|| {
                (MovedIn { id: id.clone(), session: session.clone(), busy: state == "working" }, short.clone())
            })
        })
        .collect()
}

/// Move Pult 0.2's background sessions in (once): the live ones are stopped (`claude stop` — their supervisor is
/// running, so this starts nothing new) and waited for; the sessions to start again in Pult's terminal are returned.
/// Then Pult's old launchd job for the supervisor goes once it has exited.
pub fn move_in(pinned: &[(String, String)]) -> Vec<MovedIn> {
    let claude_dir = dirs::home_dir().unwrap_or_default().join(".claude");
    let jobs = background_jobs(&claude_dir, pinned);
    let live = live_sessions();
    let running: Vec<(u32, &str)> = jobs
        .iter()
        .filter_map(|(moved, short)| {
            let pid = live.iter().find(|(_, live)| live.kind == "bg" && live.session_id == moved.session).map(|(pid, _)| *pid)?;
            Some((pid, short.as_str()))
        })
        .collect();
    if daemon_alive() {
        for (_, short) in &jobs {
            stop(short);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    while running.iter().any(|(pid, _)| alive(*pid)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(250));
    }
    retire_daemon_job();
    jobs.into_iter().map(|(moved, _)| moved).collect()
}


/// A copy of `source`'s conversation under a new id, to start as a session of its own: it remembers everything
/// said so far and goes on separately. Returns the new id. A line still being written (the source is answering) is
/// left out. Copied by Pult rather than with `--fork-session`, so the copy exists before its first answer.
pub fn copy_session(cwd: &Path, source: &str) -> Result<String, String> {
    let from = transcript_path(cwd, source).ok_or_else(|| t("sessions.no_conversation_to_copy").to_string())?;
    let id = new_session_id().map_err(|error| tr!("sessions.couldn_t_copy_conversation", error = error))?;
    copy_transcript(&from, &transcripts_dir(cwd), source, &id).map_err(|error| tr!("sessions.couldn_t_copy_conversation", error = error))?;
    Ok(id)
}

/// Write `from` (the conversation of `source`) into `dir` as `<id>.jsonl`, the session id in each record
/// replaced, and copy the session's own folder (subagents, tool results) beside it.
fn copy_transcript(from: &Path, dir: &Path, source: &str, id: &str) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let text = fs::read_to_string(from)?;
    let mut out = String::with_capacity(text.len());
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let Ok(mut record) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if record.get("sessionId").and_then(|value| value.as_str()) == Some(source) {
            record["sessionId"] = serde_json::Value::String(id.to_string());
        }
        out.push_str(&record.to_string());
        out.push('\n');
    }
    let target = dir.join(format!("{id}.jsonl"));
    fs::write(&target, out)?;
    if let Some(folder) = from.parent().map(|parent| parent.join(source))
        && folder.is_dir()
        && let Err(error) = copy_dir(&folder, &dir.join(id))
    {
        let _ = fs::remove_file(&target);
        return Err(error);
    }
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_dir(&entry.path(), &to.join(entry.file_name()))?;
        } else if kind.is_file() {
            fs::copy(entry.path(), to.join(entry.file_name()))?;
        }
    }
    Ok(())
}

/// A random (version 4) UUID, the form Claude Code uses for session ids.
pub fn new_session_id() -> std::io::Result<String> {
    use std::io::Read as _;
    let mut bytes = [0u8; 16];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32]))
}

/// `~/.claude/jobs/<short id>/state.json` — how Claude Code restarts a background session: working
/// folder, git worktree, name, flags (`respawnFlags`). An internal file — best effort.
pub fn job_state_path(short_id: &str) -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(".claude").join("jobs").join(short_id).join("state.json")
}

/// Restart a background session (not Pult's — one that was running in a folder being moved) from its
/// `state.json`: same id, name, flags and git worktree. Whether it was restarted.
pub fn respawn(short_id: &str) -> bool {
    let home = dirs::home_dir().unwrap_or_default();
    output_within(&mut claude(&home, &["respawn", short_id]), Duration::from_secs(60)).is_ok_and(|output| {
        String::from_utf8_lossy(&output.stdout).lines().chain(String::from_utf8_lossy(&output.stderr).lines()).any(|line| line.trim().starts_with("restarted "))
    })
}

/// Whether the login shell's environment sets any of these variables. Starts a shell the first time in an hour —
/// run it in the background.
pub fn login_has_any(names: &[&str]) -> bool {
    login_env().is_some_and(|env| env.vars.iter().any(|(name, value)| !value.is_empty() && names.contains(&name.as_str())))
}

/// Whether a process is alive. Without running `ps`: the window asks this on every terminal check, and
/// starting a process on the main thread slowed down input in a virtual machine.
pub fn alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 sends nothing, it only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM) }
}

/// Pause: the process stops, the transcript stays.
pub fn stop(short_id: &str) {
    let home = dirs::home_dir().unwrap_or_default();
    let _ = output_within(&mut claude(&home, &["stop", short_id]), Duration::from_secs(30));
}

/// How much memory the process takes, in megabytes.
pub fn memory_mb(pid: u32) -> Option<u64> {
    let output = Command::new("/bin/ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let kb: u64 = String::from_utf8_lossy(&output.stdout).trim().parse().ok()?;
    Some(kb / 1024)
}

/// The folder where Claude Code keeps a project's transcripts: the path with everything except letters and digits as "-".
fn transcripts_dir(project: &Path) -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(".claude").join("projects").join(crate::migrate::encode(project))
}

/// Whether this computer has the session's transcript (for example, it came from another computer).
/// Searched in all data folders: the session could run in a git worktree inside the project
/// (`<project>/…/.claude/worktrees/<task>`), with its transcript in that worktree's data folder. Claude Code
/// restarts such a session from the project root as well and appends to the same file.
///
/// It must be an actual conversation: a just-started session with nothing written yet has the file, but
/// it holds only a name (`custom-title`, `agent-name`). Claude Code can't restart such a session ("source
/// session … not found").
pub fn has_transcript(project: &Path, session: &str) -> bool {
    // A conversation, once it appears, doesn't disappear — checked ones are remembered: the window asks every 3 s.
    static KNOWN: std::sync::Mutex<Option<std::collections::HashSet<String>>> = std::sync::Mutex::new(None);
    if KNOWN.lock().is_ok_and(|known| known.as_ref().is_some_and(|known| known.contains(session))) {
        return true;
    }
    let found = transcript_path(project, session).is_some_and(|path| has_conversation(&path));
    if found && let Ok(mut known) = KNOWN.lock() {
        known.get_or_insert_with(Default::default).insert(session.to_string());
    }
    found
}

/// Length of the session's transcript on this computer (0 — it isn't here).
pub fn transcript_len(project: &Path, session: &str) -> u64 {
    transcript_path(project, session).and_then(|path| fs::metadata(path).ok()).map_or(0, |meta| meta.len())
}

pub fn transcript_path(project: &Path, session: &str) -> Option<PathBuf> {
    let file = format!("{session}.jsonl");
    let own = transcripts_dir(project).join(&file);
    if own.is_file() {
        return Some(own);
    }
    let all = dirs::home_dir().unwrap_or_default().join(".claude").join("projects");
    fs::read_dir(all)
        .ok()?
        .filter_map(Result::ok)
        .map(|dir| dir.path().join(&file))
        .find(|path| path.is_file())
}

/// The transcript has at least one message (only the beginning is read: transcripts can be half a gigabyte).
pub fn has_conversation(transcript: &Path) -> bool {
    use std::io::Read as _;
    let mut head = Vec::new();
    let read = fs::File::open(transcript).and_then(|file| file.take(4 << 20).read_to_end(&mut head));
    read.is_ok() && {
        let text = String::from_utf8_lossy(&head);
        has_message_record(&text)
    }
}

/// A line of the transcript that is a user or assistant message. Writers differ in spacing (`"type":"user"` from
/// Claude Code, `"type": "user"` from tools that rewrite the file), so the colon may have blanks around it.
fn has_message_record(text: &str) -> bool {
    let mut rest = text;
    while let Some(at) = rest.find("\"type\"") {
        rest = &rest[at + "\"type\"".len()..];
        let after = rest.trim_start().strip_prefix(':').map(str::trim_start);
        if after.is_some_and(|value| value.starts_with("\"user\"") || value.starts_with("\"assistant\"")) {
            return true;
        }
    }
    false
}

/// Whether the session with this id has a conversation — in any data folder (for the shared projects snapshot).
pub fn session_has_conversation(session: &str) -> bool {
    has_transcript(Path::new("/"), session)
}

/// How many transcripts the folder has — for the "Add folders" window.
pub fn transcript_count(project: &Path) -> usize {
    fs::read_dir(transcripts_dir(project))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))
                .count()
        })
        .unwrap_or(0)
}

/// Transcripts smaller than this are checked for having a message at all.
const EMPTY_BELOW: u64 = 64 << 10;

/// The folder's transcripts with a conversation in them, newest first.
pub fn transcripts(project: &Path) -> Vec<Transcript> {
    let Ok(entries) = fs::read_dir(transcripts_dir(project)) else {
        return Vec::new();
    };
    let mut list: Vec<Transcript> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension()? != "jsonl" {
                return None;
            }
            let id = path.file_stem()?.to_string_lossy().into_owned();
            let meta = entry.metadata().ok()?;
            // A session started and never written to holds only its name: nothing to return to, and Claude Code
            // can't resume it. Only small files are opened to check — a conversation is never that small.
            if meta.len() == 0 || (meta.len() < EMPTY_BELOW && !has_conversation(&path)) {
                return None;
            }
            Some(Transcript {
                title: title_of(&path).unwrap_or_else(|| short_id(&id).to_string()),
                id,
                modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                size: meta.len(),
            })
        })
        .collect();
    list.sort_by_key(|item| std::cmp::Reverse(item.modified));
    list
}

/// A transcript's title: the name given to the session, otherwise the first request. The line format
/// is internal and may change — on failure the short id is shown.
fn title_of(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut first_prompt = None;
    for line in BufReader::new(file).lines().take(400).map_while(Result::ok) {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        match value.get("type").and_then(|kind| kind.as_str()) {
            Some("custom-title") => {
                if let Some(title) = value.get("customTitle").and_then(|title| title.as_str()) {
                    return Some(clean(title));
                }
            }
            Some("summary") if first_prompt.is_none() => {
                if let Some(summary) = value.get("summary").and_then(|summary| summary.as_str()) {
                    first_prompt = Some(clean(summary));
                }
            }
            Some("user") if first_prompt.is_none() => {
                let content = value.get("message").and_then(|message| message.get("content"));
                let text = match content {
                    Some(serde_json::Value::String(text)) => Some(text.as_str()),
                    Some(serde_json::Value::Array(parts)) => parts
                        .iter()
                        .find_map(|part| part.get("text").and_then(|text| text.as_str())),
                    _ => None,
                };
                if let Some(text) = text.filter(|text| !text.starts_with('<')) {
                    first_prompt = Some(clean(text));
                }
            }
            _ => {}
        }
    }
    first_prompt
}

fn clean(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > 80 {
        format!("{}…", line.chars().take(80).collect::<String>())
    } else {
        line
    }
}

pub fn short_id(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

/// "just now", "12 min ago", "yesterday", then the date ("Mar 4" in English).
pub fn ago(time: SystemTime) -> String {
    let seconds = SystemTime::now()
        .duration_since(time)
        .map(|age| age.as_secs())
        .unwrap_or(0);
    match seconds {
        0..60 => t("sessions.just_now").into(),
        60..3600 => tr!("sessions.seconds_min_ago", seconds = seconds / 60),
        3600..86_400 => tr!("sessions.seconds_h_ago", seconds = seconds / 3600),
        86_400..172_800 => t("sessions.yesterday").into(),
        _ => {
            let format = if crate::i18n::is_ru() { "+%d.%m" } else { "+%b %e" };
            let seconds = time.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            // BSD's `date` takes the time with -r, GNU's with -d.
            let (flag, at) = if cfg!(target_os = "macos") { ("-r", seconds.to_string()) } else { ("-d", format!("@{seconds}")) };
            let output = Command::new("/bin/date")
                .env("LC_TIME", if crate::i18n::is_ru() { "ru_RU.UTF-8" } else { "en_US.UTF-8" })
                .args([flag, at.as_str(), format])
                .output()
                .ok();
            output
                .map(|output| String::from_utf8_lossy(&output.stdout).split_whitespace().collect::<Vec<_>>().join(" "))
                .unwrap_or_default()
        }
    }
}

/// "3.1 MB" (Russian uses a decimal comma).
pub fn size_label(bytes: u64) -> String {
    let mb = bytes as f64 / 1_048_576.;
    if mb < 0.1 {
        return tr!("sessions.max_kb", max = (bytes / 1024).max(1));
    }
    let number = format!("{mb:.1}");
    let number = if crate::i18n::is_ru() { number.replace('.', ",") } else { number };
    tr!("sessions.number_mb", number = number)
}

/// When the session last wrote to its transcript.
pub fn last_activity(project: &Path, session_id: &str) -> Option<SystemTime> {
    fs::metadata(transcripts_dir(project).join(format!("{session_id}.jsonl")))
        .and_then(|meta| meta.modified())
        .ok()
}

#[cfg(test)]
mod conversation_tests {
    use super::*;

    #[test]
    fn a_message_is_found_whatever_the_spacing() {
        assert!(has_message_record(r#"{"type":"user","message":{}}"#));
        assert!(has_message_record(r#"{"type": "assistant", "message": {}}"#));
        assert!(has_message_record("{\"type\" :\n \"user\"}"));
        assert!(has_message_record(r#"{"type":"mode"} {"type": "user"}"#), "a later line counts");
        assert!(!has_message_record(r#"{"type":"mode","mode":"normal"}"#));
        assert!(!has_message_record(r#"{"type":"cost-state","note":"user"}"#));
        assert!(!has_message_record(""));
    }
}

#[cfg(test)]
mod name_tests {
    use super::*;

    #[test]
    fn subproject_sessions_are_named_in_latin() {
        assert_eq!(session_name("EMBER", None), "ember-main");
        assert_eq!(session_name("MAPLE", Some("Отчёты")), "maple-otchety");
        assert_eq!(session_name("CEDAR_GARDEN", Some("Backend API")), "cedar-garden-backend-api");
        assert_eq!(session_name("MAPLE", Some("Щётки и ёлки")), "maple-schetki-i-elki");
        assert_eq!(session_name("MAPLE", Some("!!!")), "maple-sub");
    }
}

#[cfg(test)]
mod activity_tests {
    use super::*;

    /// The login shell must not take the terminal of whoever started Pult: run as a child of a process that owns a
    /// terminal, killed half-way (as a timeout does), it leaves that terminal's foreground with its owner.
    #[test]
    fn the_login_shell_leaves_the_terminal_alone() {
        let mut command = Command::new(SHELL);
        command.arg("-lic").arg("sleep 30").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        detach_from_terminal(&mut command);
        let mut child = command.spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        // A child in a session of its own: its session id is its pid, so it can't hold our terminal.
        let sid = unsafe { libc::getsid(child.id() as libc::pid_t) };
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(sid, child.id() as libc::pid_t);
    }

    #[test]
    fn login_env_is_read_from_one_shell() {
        let out = b"\x1b]1337;CurrentDir=/x\x07\n@@PULT-ENV@@\0/home/user/.local/bin/claude\0PATH=/opt/homebrew/bin:/usr/bin\0PWD=/x\0LANG=ru_RU.UTF-8\0EMPTY=\0SHLVL=1\0";
        let env = parse_login_env(out).unwrap();
        assert_eq!(env.claude, PathBuf::from("/home/user/.local/bin/claude"));
        let keys: Vec<&str> = env.vars.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(keys, ["PATH", "LANG", "EMPTY"], "the shell's own variables stay out");
        assert!(parse_login_env(b"").is_none());
        assert!(parse_login_env(b"/x/claude\0PATH=/bin\0").is_none(), "no marker — the shell said nothing useful");
    }

    /// The real shell of this Mac: `cargo test live_login_env -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_login_env() {
        let env = login_env().expect("the shell answered");
        let path = env.vars.iter().find(|(key, _)| key == "PATH").map(|(_, value)| value.clone()).unwrap_or_default();
        println!("claude: {}\nPATH: {path}", env.claude.display());
        assert!(env.claude.exists());
        let launch = launch(launch_args(Start::Resume, "x", "y", "{}", None));
        assert_eq!(launch.program, env.claude, "the terminal runs claude itself, not a shell around it");
    }

    #[test]
    fn every_session_runs_without_claude_codes_agent_view() {
        let launch = launch(launch_args(Start::Resume, "x", "y", "{}", None));
        let set: Vec<&str> = launch.env.iter().filter(|(name, _)| name == NO_AGENT_VIEW).map(|(_, value)| value.as_str()).collect();
        assert_eq!(set, ["1"], "one ← must not move the session to a background job under another id");
    }

    #[test]
    fn a_resumed_session_keeps_the_projects_models_not_the_last_answers() {
        use crate::models::Provider;
        let dir = std::env::temp_dir().join(format!("pult-model-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let transcript = dir.join("s.jsonl");
        fs::write(
            &transcript,
            concat!(
                r#"{"type":"assistant","requestedModel":"claude-opus-5-5"}"#, "\n",
                r#"{"type":"assistant","requestedModel":"glm-5.4[1m]","message":{"model":"glm-5.4"}}"#, "\n",
                r#"{"type":"cost-state","modelUsage":{}}"#, "\n",
            ),
        )
        .unwrap();
        let last = last_requested_model(&transcript);
        assert_eq!(last.as_deref(), Some("glm-5.4[1m]"));
        assert_eq!(model_override(last.as_deref(), Provider::Claude, Some("sonnet")).as_deref(), Some("sonnet"));
        assert_eq!(model_override(last.as_deref(), Provider::Claude, None).as_deref(), Some("opus"));
        assert_eq!(model_override(last.as_deref(), Provider::Glm, None), None, "already GLM's");
        assert_eq!(model_override(Some("claude-opus-5-5"), Provider::Glm, Some("claude-opus-5-5")).as_deref(), Some("opus"));
        assert_eq!(model_override(Some("claude-opus-5-5"), Provider::Claude, None), None);
        assert_eq!(model_override(None, Provider::Claude, None), None, "nothing answered yet");
        assert_eq!(model_override(last.as_deref(), Provider::Minimax, None).as_deref(), Some("opus"), "GLM's answer, MiniMax project");
        assert_eq!(model_override(Some("MiniMax-M4[1m]"), Provider::Minimax, None), None, "already MiniMax's");
        assert_eq!(model_override(Some("MiniMax-M4[1m]"), Provider::Claude, None).as_deref(), Some("opus"));
        assert_eq!(model_override(Some("MiniMax-M4[1m]"), Provider::Glm, None).as_deref(), Some("opus"));
        assert!(launch_args(Start::Resume, "x", "y", "{}", Some("opus")).ends_with(&["--model".to_string(), "opus".to_string()]));

        let settings = dir.join("settings.json");
        fs::write(&settings, r#"{"tui":"fullscreen"}"#).unwrap();
        assert!(wants_fullscreen(&settings));
        fs::write(&settings, r#"{"tui":"default"}"#).unwrap();
        assert!(!wants_fullscreen(&settings));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_session_starts_with_its_id_name_no_prompts_and_models() {
        let id = "0f1e2d3c-0000-4000-8000-000000000000";
        assert_eq!(
            launch_args(Start::New, id, "maple-main", r#"{"a":1}"#, None),
            ["--session-id", id, "-n", "maple-main", "--dangerously-skip-permissions", "--settings", r#"{"a":1}"#]
        );
        assert_eq!(launch_args(Start::Resume, id, "maple-main", "/x/glm-session.json", None)[..2], ["--resume", id]);
    }

    #[test]
    fn the_registry_lists_every_running_claude_as_a_session() {
        let (pid, live) = parse_live(
            br#"{"pid":42,"sessionId":"s1","cwd":"/p/maple","kind":"interactive","status":"busy","name":"maple-main","procStart":"t"}"#,
        )
        .unwrap();
        let (bg_pid, bg) = parse_live(br#"{"pid":7,"sessionId":"s2","kind":"bg","status":"idle"}"#).unwrap();
        let agents = agents_from_live(&HashMap::from([(pid, live), (bg_pid, bg)]));
        assert_eq!(agents.len(), 2);
        let ours = agents.iter().find(|agent| agent.pid == Some(42)).unwrap();
        assert_eq!((ours.session_id.as_str(), ours.kind.as_str()), ("s1", "interactive"));
        assert_eq!(ours.activity(), Activity::Working);
        assert_eq!(ours.cwd.as_deref(), Some(Path::new("/p/maple")));
        let other = agents.iter().find(|agent| agent.pid == Some(7)).unwrap();
        assert!(other.is_background(), "a background session from Pult 0.2 or elsewhere");
        assert_eq!(other.activity(), Activity::Ready);
    }

    #[test]
    fn a_live_record_is_read_defensively() {
        let json = br#"{"pid":12358,"sessionId":"0920f257","status":"waiting","waitingFor":"input needed","name":"x","procStart":"Tue Nov 24","future":{"a":1}}"#;
        let (pid, live) = parse_live(json).unwrap();
        assert_eq!(pid, 12358);
        assert_eq!(live.status.as_deref(), Some("waiting"));
        assert_eq!(live.waiting_for.as_deref(), Some("input needed"));
        assert!(parse_live(br#"{"pid":1}"#).is_none(), "no session id — not a session");
        assert!(parse_live(b"not json").is_none());
        assert!(parse_live(br#"{"pid":-4,"sessionId":"s"}"#).is_none());
    }

    #[test]
    fn a_copied_conversation_carries_the_new_id_and_the_session_folder() {
        let base = std::env::temp_dir().join(format!("pult-clone-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (from_dir, to_dir) = (base.join("from"), base.join("to"));
        fs::create_dir_all(from_dir.join("old/subagents")).unwrap();
        fs::write(from_dir.join("old/subagents/a.jsonl"), "{}\n").unwrap();
        let from = from_dir.join("old.jsonl");
        fs::write(
            &from,
            "{\"type\":\"user\",\"sessionId\":\"old\",\"text\":\"hi\"}\n\n{\"type\":\"summary\"}\n{\"type\":\"assistant\",\"sessionId\":\"old\",\"te",
        )
        .unwrap();
        let id = new_session_id().unwrap();
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
        copy_transcript(&from, &to_dir, "old", &id).unwrap();
        let copy = fs::read_to_string(to_dir.join(format!("{id}.jsonl"))).unwrap();
        let lines: Vec<&str> = copy.lines().collect();
        assert_eq!(lines.len(), 2, "the line still being written is left out");
        assert!(lines[0].contains(&id) && !lines[0].contains("\"old\""));
        assert_eq!(lines[1], "{\"type\":\"summary\"}");
        assert!(to_dir.join(&id).join("subagents/a.jsonl").is_file());
        assert!(fs::read_to_string(&from).unwrap().contains("\"sessionId\":\"old\""), "the original is untouched");
        let _ = fs::remove_dir_all(&base);
    }

    /// A real clone of an existing session: `PULT_CLONE_DIR=<trusted folder> PULT_CLONE_SOURCE=<session id>
    /// cargo test live_clone -- --ignored --nocapture`. Starts the copy in the background and stops it again.
    #[test]
    fn a_turn_s_own_claude_is_not_a_second_window() {
        let record = |pid: u32, session: &str, children: &str| {
            parse_live(format!(r#"{{"pid":{pid},"sessionId":"{session}","engine":"fclaude","mode":"normal","childPids":[{children}]}}"#).as_bytes()).unwrap()
        };
        let live: HashMap<u32, Live> = [record(10, "s", "11"), record(11, "s", ""), record(12, "other", ""), record(13, "t", "12")].into();
        let left = without_children(live);
        assert!(left.contains_key(&10) && !left.contains_key(&11), "the turn's claude of the same conversation goes");
        assert!(left.contains_key(&12), "a child of another conversation is a real window");
        assert_eq!((left[&10].engine.as_deref(), left[&10].mode.as_deref()), (Some("fclaude"), Some("normal")));
    }

    #[test]
    fn the_registry_is_fresher_than_the_list() {
        let live = |status: &str| Live {
            session_id: "s".into(),
            status: Some(status.into()),
            waiting_for: Some("input needed".into()),
            name: Some("fresh".into()),
            proc_start: String::new(),
            kind: "interactive".into(),
            cwd: None,
            engine: None,
            mode: None,
            children: Vec::new(),
        };
        // The list still says the turn is done; the process says it began another.
        let mut agent = Agent { pid: Some(5), status: Some("idle".into()), state: Some("done".into()), ..Agent::default() };
        assert_eq!(agent.activity(), Activity::Ready);
        assert!(agent.apply_live(&live("busy")));
        assert_eq!(agent.activity(), Activity::Working, "a stale `done` must not hide a new turn");
        assert_eq!(agent.name.as_deref(), Some("fresh"));
        assert_eq!(agent.waiting_for, None, "the reason is shown only while waiting");
        assert!(agent.apply_live(&live("waiting")));
        assert_eq!(agent.activity(), Activity::Waiting);
        assert_eq!(agent.waiting_for.as_deref(), Some("input needed"));
        assert!(agent.apply_live(&live("shell")));
        assert_eq!(agent.activity(), Activity::Ready, "a background command alone is not work");
        assert!(!agent.apply_live(&live("shell")), "nothing changed, nothing to redraw");
        // A status Pult doesn't know is left alone.
        assert!(!agent.apply_live(&Live { status: Some("dreaming".into()), ..live("shell") }));
        assert_eq!(agent.status.as_deref(), Some("shell"));
    }

    /// This Mac's real registry against the real list: `cargo test live_registry -- --ignored --nocapture`.
    #[test]
    fn the_background_sessions_of_pult_0_2_that_were_alive_move_in() {
        let dir = std::env::temp_dir().join(format!("pult-jobs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let job = |short: &str, session: &str, state: &str, updated: &str| {
            let path = dir.join("jobs").join(short);
            fs::create_dir_all(&path).unwrap();
            let state = serde_json::json!({"sessionId": session, "daemonShort": short, "state": state, "updatedAt": updated});
            fs::write(path.join("state.json"), state.to_string()).unwrap();
        };
        job("aaaa1111", "s-working", "working", "2026-11-28T10:00:00Z");
        job("bbbb2222", "s-idle", "done", "2026-11-28T10:00:00Z");
        job("cccc3333", "s-paused", "stopped", "2026-11-28T10:00:00Z");
        // An older job of the same session lost to a newer, stopped one.
        job("dddd4444", "s-again", "working", "2026-11-27T10:00:00Z");
        job("eeee5555", "s-again", "stopped", "2026-11-28T10:00:00Z");
        job("ffff6666", "s-not-pinned", "working", "2026-11-28T10:00:00Z");
        let pinned: Vec<(String, String)> = ["s-working", "s-idle", "s-paused", "s-again", "s-none"]
            .iter()
            .map(|session| (format!("P-{session}"), session.to_string()))
            .collect();
        let jobs = background_jobs(&dir, &pinned);
        let found: Vec<(&str, bool, &str)> = jobs.iter().map(|(moved, short)| (moved.session.as_str(), moved.busy, short.as_str())).collect();
        assert_eq!(found, [("s-working", true, "aaaa1111"), ("s-idle", false, "bbbb2222")]);
        assert_eq!(jobs[0].0.id, "P-s-working");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_ended_session_counts_as_stopped() {
        let agent = |state: &str, pid: Option<u32>| Agent { state: Some(state.into()), pid, kind: "background".into(), ..Agent::default() };
        assert!(agent("done", None).is_stopped());
        assert!(agent("stopped", None).is_stopped());
        assert!(!agent("blocked", None).is_stopped(), "unloaded when idle is alive");
        assert!(!agent("done", Some(5)).is_stopped());
    }

    fn agent(status: &str, state: &str) -> Agent {
        serde_json::from_value(serde_json::json!({
            "pid": 1, "id": "x", "sessionId": "s", "kind": "background", "status": status, "state": state
        }))
        .expect("agent")
    }

    #[test]
    fn finished_turn_with_background_shells_is_ready() {
        assert_eq!(agent("busy", "done").activity(), Activity::Ready);
        assert_eq!(agent("busy", "working").activity(), Activity::Working);
        assert_eq!(agent("waiting", "done").activity(), Activity::Waiting);
        assert_eq!(agent("idle", "done").activity(), Activity::Ready);
    }
}
