//! Every Claude Code conversation on this computer, for the "All sessions" window. Only the start and the end of
//! each transcript are read (transcripts grow to a gigabyte): its title, the first request and the last message,
//! the folder it last worked in. Nothing here writes to a transcript.

use std::{
    collections::HashMap,
    fs,
    io::{Read as _, Seek as _, SeekFrom},
    path::{Path, PathBuf},
    time::SystemTime,
};

/// Bytes read from the start of a transcript: the first request and the first working folder are there.
const HEAD: u64 = 256 << 10;
/// Bytes read from its end: the last messages, the latest title and working folder.
const TAIL: u64 = 1 << 20;
/// A shown message is cut to this many characters; the window cuts it again to its width.
const SHOWN: usize = 300;

/// Who wrote the shown message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speaker {
    Person,
    Claude,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    pub by: Speaker,
    pub text: String,
}

/// One conversation as the list shows it.
#[derive(Clone, Debug)]
pub struct Session {
    pub id: String,
    /// The name given to the session, or the one Claude Code made up.
    pub title: Option<String>,
    /// The first request of the person.
    pub first: Option<String>,
    /// The last message worth showing: the person's, or Claude's when the person's last word is a short "yes".
    pub last: Option<Said>,
    /// The folder the session last worked in; a worktree under `.claude/worktrees/` counts as its repository.
    pub cwd: Option<PathBuf>,
    pub modified: SystemTime,
    /// How Claude Code was started: `cli` for a person at a terminal, `sdk-cli` for `claude -p` and the Agent SDK,
    /// `claude-vscode`, `claude-desktop`… `None` in old transcripts.
    pub entrypoint: Option<String>,
    /// Every copy of the transcript (a conversation can sit in two data folders).
    pub files: Vec<PathBuf>,
    /// Size of all its copies, bytes.
    pub bytes: u64,
    /// Claude answered in it at least once (a reply was seen at its start or end).
    pub answered: bool,
}

/// Why a session is service clutter rather than a conversation of the person's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Junk {
    /// Started by a script or a program: `claude -p`, the Agent SDK.
    Script,
    /// Not one request in it.
    Empty,
    /// It ran in a temporary folder (tests, probes).
    Temp,
}

impl Session {
    /// The line the list shows first: the session's own name, else what the person asked first, else last.
    pub fn label(&self) -> Option<&str> {
        self.title.as_deref().or(self.first.as_deref()).or(match &self.last {
            Some(Said { by: Speaker::Person, text }) => Some(text.as_str()),
            _ => None,
        })
    }

    /// Nothing was said in it: no request of the person's was found and Claude never answered.
    pub fn is_empty(&self) -> bool {
        self.first.is_none() && self.last.is_none() && !self.answered
    }

    /// It ran in a temporary folder (tests, probes, one-off runs), or inside Claude Code's own data.
    pub fn in_temp_folder(&self) -> bool {
        let claude = dirs::home_dir().unwrap_or_default().join(".claude");
        self.cwd.as_deref().is_some_and(|cwd| is_temporary(cwd) || cwd.starts_with(&claude))
    }

    /// Started by a script or a program, not by a person at a terminal.
    pub fn is_scripted(&self) -> bool {
        self.entrypoint.as_deref().is_some_and(is_scripted)
    }

    /// Why it is clutter, if it is.
    pub fn junk(&self) -> Option<Junk> {
        if self.is_scripted() {
            Some(Junk::Script)
        } else if self.is_empty() {
            Some(Junk::Empty)
        } else if self.in_temp_folder() {
            Some(Junk::Temp)
        } else {
            None
        }
    }

    /// Hidden unless the person asks for everything: started by a script, empty, or from a temporary folder.
    pub fn is_service(&self) -> bool {
        self.junk().is_some()
    }
}

/// An entrypoint of a run that no person typed into: `sdk-cli`, `sdk-ts`, `sdk-py`.
pub fn is_scripted(entrypoint: &str) -> bool {
    entrypoint.starts_with("sdk")
}

/// A transcript that is clutter by its first records alone (sync skips it): started by a script, or in a temporary
/// folder. Reads at most 64 KB.
pub fn quick_junk(path: &Path) -> bool {
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut head = vec![0; 64 << 10];
    let Ok(read) = file.read(&mut head) else {
        return false;
    };
    let head = String::from_utf8_lossy(&head[..read]);
    for line in head.lines().filter(|line| line.starts_with('{') && (line.contains("\"entrypoint\"") || line.contains("\"cwd\""))) {
        let Some(record) = parse(line) else {
            continue;
        };
        if record.get("entrypoint").and_then(serde_json::Value::as_str).is_some_and(is_scripted) {
            return true;
        }
        if let Some(cwd) = record.get("cwd").and_then(serde_json::Value::as_str) {
            return is_temporary(Path::new(cwd));
        }
    }
    false
}

/// A temporary folder of the system. A home folder is never one, wherever it lies.
pub fn is_temporary(path: &Path) -> bool {
    let home = dirs::home_dir().unwrap_or_default();
    !path.starts_with(&home)
        && ["/tmp", "/private/tmp", "/var/folders", "/private/var/folders"].iter().any(|temp| path.starts_with(temp))
}

/// `~/.claude/projects` of this computer.
pub fn projects_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".claude").join("projects"))
}

/// Every conversation under `projects_dir`, newest first. A conversation copied into two data folders is listed
/// once (the newer copy). `Err` only when the folder itself can't be read; a missing folder is no sessions.
pub fn scan(projects_dir: &Path) -> Result<Vec<Session>, String> {
    let folders = match fs::read_dir(projects_dir) {
        Ok(folders) => folders,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    let mut found: HashMap<String, Session> = HashMap::new();
    for folder in folders.filter_map(Result::ok) {
        let Ok(files) = fs::read_dir(folder.path()) else {
            continue;
        };
        for file in files.filter_map(Result::ok) {
            let path = file.path();
            let Some(id) = session_id(&path) else {
                continue;
            };
            let Ok(meta) = file.metadata() else {
                continue;
            };
            if !meta.is_file() || meta.len() == 0 {
                continue;
            }
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            let size = meta.len() + dir_size(&path.with_extension(""));
            if let Some(known) = found.get_mut(&id)
                && known.modified >= modified
            {
                known.files.push(path);
                known.bytes += size;
                continue;
            }
            let (head, tail) = read_ends(&path, meta.len()).unwrap_or_default();
            let mut session = read(&id, &head, &tail, modified);
            if let Some(older) = found.remove(&id) {
                session.files = older.files;
                session.bytes = older.bytes;
            }
            session.files.push(path);
            session.bytes += size;
            found.insert(id.clone(), session);
        }
    }
    let mut sessions: Vec<Session> = found.into_values().collect();
    sessions.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.id.cmp(&b.id)));
    Ok(sessions)
}

/// Bytes of everything in a folder (a session's subagents and tool output); 0 when there is none.
pub fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => dir_size(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |meta| meta.len()),
            _ => 0,
        })
        .sum()
}

/// The session id of a transcript file: `<uuid>.jsonl`.
pub fn session_id(path: &Path) -> Option<String> {
    if path.extension()? != "jsonl" {
        return None;
    }
    let id = path.file_stem()?.to_str()?;
    (id.len() == 36 && id.matches('-').count() == 4 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))
        .then(|| id.to_string())
}

/// The start and the end of a file as text; a small file is read once and given as both.
fn read_ends(path: &Path, size: u64) -> std::io::Result<(String, String)> {
    let mut file = fs::File::open(path)?;
    if size <= HEAD + TAIL {
        let mut all = Vec::new();
        file.read_to_end(&mut all)?;
        let text = String::from_utf8_lossy(&all).into_owned();
        return Ok((text.clone(), text));
    }
    let mut head = vec![0; HEAD as usize];
    file.read_exact(&mut head)?;
    file.seek(SeekFrom::Start(size - TAIL))?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail)?;
    // The cut lines at the edges are not records.
    let head = String::from_utf8_lossy(&head);
    let head = head.rsplit_once('\n').map_or("", |(whole, _)| whole).to_string();
    let tail = String::from_utf8_lossy(&tail);
    let tail = tail.split_once('\n').map_or("", |(_, whole)| whole).to_string();
    Ok((head, tail))
}

/// One session from the start and the end of its transcript. Reading stops as soon as everything is found, and a
/// line is parsed only when a cheap look says it may hold what is still missing: a tail is a megabyte, mostly tool
/// output.
pub fn read(id: &str, head: &str, tail: &str, modified: SystemTime) -> Session {
    let title = last_title(tail, "customTitle")
        .or_else(|| last_title(head, "customTitle"))
        .or_else(|| last_title(tail, "aiTitle"))
        .or_else(|| last_title(head, "aiTitle"));
    let mut cwd = None;
    let (mut person, mut claude): (Option<(usize, String)>, Option<(usize, String)>) = (None, None);
    for (from_end, line) in tail.lines().rev().filter(|line| line.starts_with('{')).enumerate() {
        if person.is_some() && claude.is_some() && cwd.is_some() {
            break;
        }
        let wanted = (person.is_none() && may_be_request(line)) || (claude.is_none() && may_be_reply(line));
        if !wanted && (cwd.is_some() || !line.contains("\"cwd\"")) {
            continue;
        }
        let Some(record) = parse(line) else {
            continue;
        };
        if cwd.is_none() {
            cwd = working_folder(&record);
        }
        // `said` wants the later one to have the larger number.
        if person.is_none() && let Some(text) = person_text(&record) {
            person = Some((usize::MAX - from_end, text));
        }
        if claude.is_none() && let Some(text) = claude_text(&record) {
            claude = Some((usize::MAX - from_end, text));
        }
    }
    let mut first = None;
    let mut entrypoint = None;
    for line in head.lines().filter(|line| line.starts_with('{')) {
        if first.is_some() && cwd.is_some() && entrypoint.is_some() {
            break;
        }
        if entrypoint.is_none() && line.contains("\"entrypoint\"") {
            entrypoint = parse(line)
                .and_then(|record| record.get("entrypoint").and_then(serde_json::Value::as_str).map(str::to_string));
        }
        if first.is_none() && may_be_request(line) {
            let record = parse(line);
            first = record.as_ref().and_then(person_text);
            if cwd.is_none() {
                cwd = record.as_ref().and_then(working_folder);
            }
        } else if cwd.is_none() && line.contains("\"cwd\"") {
            cwd = parse(line).as_ref().and_then(working_folder);
        }
    }
    Session {
        id: id.to_string(),
        title,
        first,
        last: said(person, claude),
        cwd,
        modified,
        entrypoint,
        files: Vec::new(),
        bytes: 0,
        answered: answered(head) || answered(tail),
    }
}

/// Claude answered the person somewhere in `text`: a reply of the main conversation (not a subagent's, not the
/// "No response requested." to a service record).
fn answered(text: &str) -> bool {
    text.lines().any(|line| {
        line.contains("\"type\":\"assistant\"") && !line.contains("\"isSidechain\":true") && !line.contains("No response requested.")
    })
}

fn parse(line: &str) -> Option<serde_json::Value> {
    serde_json::from_str(line).ok()
}

/// The last record in `text` that sets `key` to a title. A message that only mentions the key is passed over.
fn last_title(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut end = text.len();
    while let Some(at) = text[..end].rfind(&needle) {
        let start = text[..at].rfind('\n').map_or(0, |newline| newline + 1);
        let stop = text[at..].find('\n').map_or(text.len(), |newline| at + newline);
        if let Some(title) = parse(&text[start..stop]).and_then(|record| title_of(&record, key)) {
            return Some(title);
        }
        end = start;
    }
    None
}

/// A line that may be a request of the person: of a user, and not a tool result.
fn may_be_request(line: &str) -> bool {
    line.contains("\"user\"") && !line.contains("\"tool_result\"")
}

/// A line that may be a reply with text.
fn may_be_reply(line: &str) -> bool {
    line.contains("\"assistant\"") && line.contains("\"text\"")
}

fn title_of(record: &serde_json::Value, key: &str) -> Option<String> {
    record.get(key).and_then(serde_json::Value::as_str).map(one_line).filter(|title| !title.is_empty())
}

fn working_folder(record: &serde_json::Value) -> Option<PathBuf> {
    let cwd = record.get("cwd").and_then(serde_json::Value::as_str)?;
    Some(PathBuf::from(cwd.split("/.claude/worktrees/").next().unwrap_or(cwd)))
}

fn flag(record: &serde_json::Value, key: &str) -> bool {
    record.get(key).and_then(serde_json::Value::as_bool) == Some(true)
}

/// What the person typed, if the record is a request of theirs (not a tool result, a command, a summary).
fn person_text(record: &serde_json::Value) -> Option<String> {
    if record.get("type").and_then(serde_json::Value::as_str) != Some("user")
        || flag(record, "isMeta")
        || flag(record, "isCompactSummary")
        || flag(record, "isSidechain")
    {
        return None;
    }
    let content = record.get("message")?.get("content")?;
    let text = match content {
        serde_json::Value::String(text) => text.as_str(),
        serde_json::Value::Array(parts) => {
            if parts.iter().any(|part| part.get("type").and_then(serde_json::Value::as_str) == Some("tool_result")) {
                return None;
            }
            parts
                .iter()
                .find(|part| part.get("type").and_then(serde_json::Value::as_str) == Some("text"))
                .and_then(|part| part.get("text"))
                .and_then(serde_json::Value::as_str)?
        }
        _ => return None,
    };
    if let Some(command) = command_text(text) {
        return command.map(|command| cut(&command));
    }
    let text = one_line(text);
    let noise = text.starts_with('<') || text.starts_with("[Request interrupted") || text.starts_with("Caveat:");
    (!text.is_empty() && !noise).then(|| cut(&text))
}

/// Commands of Claude Code itself: they say nothing about what a session is about.
const HOUSEKEEPING: [&str; 26] = [
    "clear", "compact", "exit", "quit", "model", "resume", "rename", "login", "logout", "config", "status", "cost",
    "help", "mcp", "permissions", "memory", "fast", "effort", "theme", "vim", "doctor", "context", "usage", "plugin",
    "hooks", "statusline",
];

/// A slash command typed by the person: `Some(Some("/skill args"))` — a request; `Some(None)` — a command of
/// Claude Code itself; `None` — not a command.
fn command_text(text: &str) -> Option<Option<String>> {
    let between = |open: &str, close: &str| {
        let start = text.find(open)? + open.len();
        let end = text[start..].find(close)? + start;
        Some(one_line(&text[start..end]))
    };
    let name = between("<command-name>", "</command-name>")?;
    let bare = name.trim_start_matches('/');
    if HOUSEKEEPING.contains(&bare) {
        return Some(None);
    }
    let args = between("<command-args>", "</command-args>").unwrap_or_default();
    let name = if name.starts_with('/') { name } else { format!("/{name}") };
    Some(Some(if args.is_empty() { name } else { format!("{name} {args}") }))
}

/// What Claude wrote, if the record is a reply with text.
fn claude_text(record: &serde_json::Value) -> Option<String> {
    if record.get("type").and_then(serde_json::Value::as_str) != Some("assistant") || flag(record, "isSidechain") {
        return None;
    }
    let content = record.get("message")?.get("content")?;
    let text = match content {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(parts) => parts
            .iter()
            .filter(|part| part.get("type").and_then(serde_json::Value::as_str) == Some("text"))
            .filter_map(|part| part.get("text").and_then(serde_json::Value::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        _ => return None,
    };
    let text = one_line(&plain(&text));
    (text.chars().count() >= 2 && text != "No response requested.").then(|| cut(&text))
}

/// The last message worth showing, from the person's last request and Claude's last reply (with their order).
/// A short last word of the person ("да", "ok") says nothing about the session: Claude's reply is shown instead.
fn said(person: Option<(usize, String)>, claude: Option<(usize, String)>) -> Option<Said> {
    match (person, claude) {
        (Some((at, text)), Some((claude_at, _))) if at > claude_at && !is_short(&text) && !text.starts_with('/') => {
            Some(Said { by: Speaker::Person, text })
        }
        (Some((_, text)), None) => Some(Said { by: Speaker::Person, text }),
        (_, Some((_, text))) => Some(Said { by: Speaker::Claude, text }),
        (None, None) => None,
    }
}

/// "да", "ок", "go on": too short to tell what the session is about.
fn is_short(text: &str) -> bool {
    text.chars().count() < 12 && text.split_whitespace().count() <= 2
}

/// Markdown marks and code blocks out: the list shows plain words.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        let line = line.trim_start_matches(|c: char| c == '#' || c == '>' || c == '|' || c.is_whitespace());
        let line = line.strip_prefix("- ").unwrap_or(line);
        out.push_str(&line.replace(['*', '`', '|'], ""));
        out.push(' ');
    }
    out
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cut(text: &str) -> String {
    match text.char_indices().nth(SHOWN) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

/// Which group of the list a moment falls in, by the local calendar day.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Period {
    Today,
    Yesterday,
    Week,
    Earlier,
}

/// Local calendar date of a moment: (year, month 1–12, day, hour, minute).
pub fn local(time: SystemTime) -> (i32, u32, u32, u32, u32) {
    let secs = time.duration_since(SystemTime::UNIX_EPOCH).map_or(0, |since| since.as_secs()) as libc::time_t;
    // SAFETY: `localtime_r` fills the `tm` it is given and keeps no pointer to it.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&secs, &mut tm);
        tm
    };
    (tm.tm_year + 1900, (tm.tm_mon + 1) as u32, tm.tm_mday as u32, tm.tm_hour as u32, tm.tm_min as u32)
}

/// Days from 1970-01-01 to a calendar date (proleptic Gregorian).
fn day_number(year: i32, month: u32, day: u32) -> i64 {
    let (y, m) = if month <= 2 { (year as i64 - 1, month as i64 + 9) } else { (year as i64, month as i64 - 3) };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The group of `time` as seen at `now`.
pub fn period(time: SystemTime, now: SystemTime) -> Period {
    let (ty, tm, td, ..) = local(time);
    let (ny, nm, nd, ..) = local(now);
    match day_number(ny, nm, nd) - day_number(ty, tm, td) {
        ..=0 => Period::Today,
        1 => Period::Yesterday,
        2..=6 => Period::Week,
        _ => Period::Earlier,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(value: serde_json::Value) -> String {
        format!("{value}\n")
    }
    fn person(text: &str) -> String {
        line(serde_json::json!({"type": "user", "message": {"role": "user", "content": text}}))
    }
    fn claude(text: &str) -> String {
        line(serde_json::json!({"type": "assistant", "message": {"content": [{"type": "text", "text": text}]}}))
    }

    #[test]
    fn the_last_message_says_what_the_session_is_about() {
        let text = [person("перенеси отчёты на новый шаблон"), claude("Готово: три отчёта переведены."), person("да")].concat();
        let session = read("s", &text, &text, SystemTime::UNIX_EPOCH);
        assert_eq!(session.first.as_deref(), Some("перенеси отчёты на новый шаблон"));
        assert_eq!(session.last, Some(Said { by: Speaker::Claude, text: "Готово: три отчёта переведены.".into() }), "a short «да» is skipped");
        let text = [claude("Готово."), person("а что с возвратами за сентябрь?")].concat();
        let session = read("s", &text, &text, SystemTime::UNIX_EPOCH);
        assert_eq!(session.last.unwrap().by, Speaker::Person);
    }

    #[test]
    fn service_records_are_not_messages() {
        let text = [
            line(serde_json::json!({"type": "user", "isMeta": true, "message": {"content": "meta"}})),
            line(serde_json::json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "x"}]}})),
            person("<command-name>/clear</command-name>"),
            line(serde_json::json!({"type": "user", "isCompactSummary": true, "message": {"content": "This session is being continued"}})),
            line(serde_json::json!({"type": "assistant", "isSidechain": true, "message": {"content": [{"type": "text", "text": "subagent says"}]}})),
            claude("No response requested."),
        ]
        .concat();
        let session = read("s", &text, &text, SystemTime::UNIX_EPOCH);
        assert!(session.is_empty(), "{session:?}");
        assert!(session.is_service());
    }

    #[test]
    fn a_skill_called_with_a_command_is_a_request() {
        let text = [
            person("<command-message>figma:figma-use</command-message>\n<command-name>/figma:figma-use</command-name>\n<command-args>нарисуй экран</command-args>"),
            line(serde_json::json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Read"}]}})),
        ]
        .concat();
        let session = read("s", &text, &text, SystemTime::UNIX_EPOCH);
        assert_eq!(session.first.as_deref(), Some("/figma:figma-use нарисуй экран"));
        assert!(!session.is_empty() && !session.is_service());
        let answered = line(serde_json::json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Read"}]}}));
        assert!(!read("s", &answered, &answered, SystemTime::UNIX_EPOCH).is_empty(), "Claude answered: not empty");
    }

    #[test]
    fn the_given_name_wins_over_the_made_up_one() {
        let text = [
            line(serde_json::json!({"type": "ai-title", "aiTitle": "Автоматизация браузера"})),
            person("сделай скриншот"),
            line(serde_json::json!({"type": "custom-title", "customTitle": "maple-main"})),
        ]
        .concat();
        let session = read("s", &text, &text, SystemTime::UNIX_EPOCH);
        assert_eq!(session.label(), Some("maple-main"));
        let text = [person("сделай скриншот"), claude("Сделал.")].concat();
        assert_eq!(read("s", &text, &text, SystemTime::UNIX_EPOCH).label(), Some("сделай скриншот"));
    }

    #[test]
    fn the_folder_is_the_last_one_and_a_worktree_counts_as_its_repository() {
        let text = [
            line(serde_json::json!({"type": "user", "cwd": "/Users/x/old", "message": {"content": "a"}})),
            line(serde_json::json!({"type": "user", "cwd": "/Users/x/repo/.claude/worktrees/task", "message": {"content": "b"}})),
        ]
        .concat();
        let session = read("s", &text, &text, SystemTime::UNIX_EPOCH);
        assert_eq!(session.cwd.as_deref(), Some(Path::new("/Users/x/repo")));
        let temp = line(serde_json::json!({"type": "user", "cwd": "/private/tmp/probe", "message": {"content": "hello there friend"}}));
        assert!(read("s", &temp, &temp, SystemTime::UNIX_EPOCH).is_service(), "a probe in /tmp is hidden");
    }

    #[test]
    fn markdown_and_code_do_not_reach_the_list() {
        let text = claude("## Итог\n\n**Готово.** Команда:\n```sh\nrm -rf x\n```\n- ветка удалена");
        let session = read("s", &text, &text, SystemTime::UNIX_EPOCH);
        assert_eq!(session.last.unwrap().text, "Итог Готово. Команда: ветка удалена");
    }

    #[test]
    fn transcripts_are_found_once_newest_first_and_others_skipped() {
        let dir = std::env::temp_dir().join(format!("pult-catalog-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (a, b) = (dir.join("-Users-x-one"), dir.join("-Users-x-two"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let id = "3f2a9c10-4b7e-4d21-9a8e-5c6b7d8e9f01";
        fs::write(a.join(format!("{id}.jsonl")), person("старая копия")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(b.join(format!("{id}.jsonl")), person("новая копия")).unwrap();
        fs::write(b.join("notes.jsonl"), person("не переписка")).unwrap();
        fs::write(b.join("11111111-2222-3333-4444-555555555555.jsonl"), "").unwrap();
        let sessions = scan(&dir).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].first.as_deref(), Some("новая копия"));
        assert!(scan(&dir.join("missing")).unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn days_fall_into_their_groups() {
        let day = std::time::Duration::from_secs(86_400);
        let now = SystemTime::now();
        assert_eq!(period(now, now), Period::Today);
        assert_eq!(period(now - day, now), Period::Yesterday);
        assert_eq!(period(now - day * 3, now), Period::Week);
        assert_eq!(period(now - day * 30, now), Period::Earlier);
        assert_eq!(day_number(1970, 1, 1), 0);
        assert_eq!(day_number(2026, 12, 1) - day_number(2026, 11, 30), 1);
    }

    /// The real transcripts of this computer: `cargo test live_catalog -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_catalog() {
        let started = std::time::Instant::now();
        let sessions = scan(&projects_dir().unwrap()).unwrap();
        let shown = sessions.iter().filter(|session| !session.is_service()).count();
        println!("{} sessions, {shown} shown, {:?}", sessions.len(), started.elapsed());
        for session in sessions.iter().filter(|session| !session.is_service()).take(12) {
            println!("{:?} | {:?}", session.label(), session.last.as_ref().map(|said| &said.text));
        }
    }
}
