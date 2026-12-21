//! Deleting Claude Code sessions, only on the person's confirmation: everything of a session goes to the macOS
//! Trash as one folder. A pinned session, a previous one of any project (on any computer) and a running one are
//! never deleted: `delete` itself reads them from disk at the moment it runs and refuses them, whatever the caller
//! passed. A session is marked deleted (`deleted.json`) only once its folder is in the Trash; when the Trash refuses,
//! every file goes back where it was. Every deletion is written to `deletions.jsonl` in Pult's data folder.

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::sync::Paths;

/// What a deletion did.
#[derive(Debug, Default)]
pub struct Gone {
    /// Sessions that are gone now.
    pub done: Vec<String>,
    /// Sessions that stayed, with the reason.
    pub failed: Vec<(String, String)>,
    pub bytes: u64,
    /// The Trash refused the folder: the files went back where they were; the reason.
    pub refused: Option<String>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

fn own_file(app: &Path) -> PathBuf {
    app.join("deleted.json")
}

/// Sessions this computer deleted, with the time.
pub fn own(app: &Path) -> BTreeMap<String, u64> {
    fs::read_to_string(own_file(app)).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// Remember sessions as deleted here (they go out with the projects snapshot).
pub fn mark(app: &Path, ids: &[String], at: u64) {
    if ids.is_empty() {
        return;
    }
    let mut marks = own(app);
    for id in ids {
        marks.entry(id.clone()).or_insert(at);
    }
    if let Ok(text) = serde_json::to_string_pretty(&marks) {
        let path = own_file(app);
        let temp = path.with_extension("json.tmp");
        if fs::write(&temp, text + "\n").is_ok() {
            let _ = fs::rename(&temp, &path);
        }
    }
}

/// Sessions deleted on the other computers: the `deleted` of every projects snapshot in `shared`.
pub fn others(shared: &Path) -> BTreeMap<String, u64> {
    let mut marks = BTreeMap::new();
    let Ok(entries) = fs::read_dir(shared) else {
        return marks;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("projects-") || !name.ends_with(".json") {
            continue;
        }
        let Some(snapshot) = fs::read_to_string(entry.path()).ok().and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        else {
            continue;
        };
        if let Some(deleted) = snapshot.get("deleted").and_then(serde_json::Value::as_object) {
            for (id, at) in deleted {
                let at = at.as_u64().unwrap_or(0);
                let known = marks.entry(id.clone()).or_insert(at);
                *known = (*known).max(at);
            }
        }
    }
    marks
}

/// Every session deleted anywhere.
pub fn all(paths: &Paths) -> HashSet<String> {
    own(&paths.app).into_keys().chain(others(&crate::sync::shared_dir(paths)).into_keys()).collect()
}

/// Sessions that may not be deleted now: pinned to a project or among a project's previous sessions — in this
/// computer's `state.json` and in every computer's projects snapshot — and running (Claude Code's live registry).
pub fn protected(paths: &Paths) -> HashSet<String> {
    let mut ids = bound(paths);
    ids.extend(running(paths));
    ids
}

/// Pinned and previous sessions of every project, read from disk now.
pub fn bound(paths: &Paths) -> HashSet<String> {
    use serde_json::Value;
    let mut ids = HashSet::new();
    let mut take = |project: &Value| {
        if let Some(session) = project.get("session").and_then(Value::as_str) {
            ids.insert(session.to_string());
        }
        for previous in project.get("previous").and_then(Value::as_array).into_iter().flatten() {
            if let Some(id) = previous.get("id").and_then(Value::as_str) {
                ids.insert(id.to_string());
            }
        }
    };
    let read = |path: &Path| fs::read_to_string(path).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok());
    if let Some(state) = read(&paths.app.join("state.json")) {
        for project in state.get("projects").and_then(Value::as_array).into_iter().flatten() {
            take(project);
        }
    }
    if let Ok(entries) = fs::read_dir(crate::sync::shared_dir(paths)) {
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("projects-") || !name.ends_with(".json") {
                continue;
            }
            if let Some(snapshot) = read(&entry.path()) {
                for project in snapshot.get("projects").and_then(Value::as_object).into_iter().flat_map(|projects| projects.values()) {
                    take(project);
                }
            }
        }
    }
    ids
}

/// Sessions whose Claude Code process is alive now, in any terminal (`~/.claude/sessions/<pid>.json`).
pub fn running(paths: &Paths) -> HashSet<String> {
    let mut ids = HashSet::new();
    let Ok(entries) = fs::read_dir(paths.claude.join("sessions")) else {
        return ids;
    };
    for entry in entries.filter_map(Result::ok) {
        let Some(record) = fs::read_to_string(entry.path()).ok().and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        else {
            continue;
        };
        let pid = record.get("pid").and_then(serde_json::Value::as_u64).and_then(|pid| u32::try_from(pid).ok());
        if let (Some(pid), Some(id)) = (pid, record.get("sessionId").and_then(serde_json::Value::as_str))
            && crate::sessions::alive(pid)
        {
            ids.insert(id.to_string());
        }
    }
    ids
}

/// One line of `deletions.jsonl`.
fn journal(app: &Path, at: u64, label: &str, outcome: &str, entries: &[(String, Vec<PathBuf>, u64)]) {
    use std::io::Write as _;
    let _ = fs::create_dir_all(app);
    let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(app.join("deletions.jsonl")) else {
        return;
    };
    for (id, files, bytes) in entries {
        let line = serde_json::json!({
            "at": at,
            "id": id,
            "files": files.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(),
            "bytes": bytes,
            "folder": label,
            "outcome": outcome,
        });
        let _ = writeln!(file, "{line}");
    }
}

/// Put everything staged for deletion back where it came from.
fn restore(stage: &Path, paths: &Paths) {
    fn walk(dir: &Path, rel: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            out.push(rel.join(entry.file_name()));
        }
    }
    // Top-level entries of the stage mirror `~/.claude` (and `pult/` mirrors Pult's data folder): move each
    // deepest existing piece back, folder by folder.
    fn back(from: &Path, to: &Path) {
        if !to.exists() {
            if let Some(parent) = to.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if fs::rename(from, to).is_ok() {
                return;
            }
        }
        if from.is_dir() {
            let mut children = Vec::new();
            walk(from, Path::new(""), &mut children);
            for child in children {
                back(&from.join(&child), &to.join(&child));
            }
        }
    }
    let mut top = Vec::new();
    walk(stage, Path::new(""), &mut top);
    for rel in top {
        let to = if rel == Path::new("pult") { paths.app.clone() } else { paths.claude.join(&rel) };
        back(&stage.join(&rel), &to);
    }
    let _ = fs::remove_dir_all(stage);
}

/// Move a path under `stage`, keeping its place below `base`.
fn stage_move(path: &Path, base: &Path, stage: &Path) -> std::io::Result<u64> {
    let rel = path.strip_prefix(base).map_err(|_| std::io::Error::other("outside"))?;
    let to = stage.join(rel);
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    let size = if path.is_dir() { crate::catalog::dir_size(path) } else { fs::metadata(path).map_or(0, |meta| meta.len()) };
    fs::rename(path, &to)?;
    Ok(size)
}

/// Everything of these sessions (transcripts with their folders, file history, tasks, todos, Pult's code
/// snapshots) into one folder named `label` in the Trash. `sessions` — id and its transcript copies. `progress` is
/// told how many are done after each one.
pub fn delete(paths: &Paths, sessions: &[(String, Vec<PathBuf>)], label: &str, progress: &dyn Fn(usize)) -> Gone {
    let mut gone = Gone::default();
    let shielded = protected(paths);
    let stage = paths.claude.join(format!(".pult-trash-{}-{}", now(), std::process::id()));
    let mut moved_entries: Vec<(String, Vec<PathBuf>, u64)> = Vec::new();
    for (index, (id, transcripts)) in sessions.iter().enumerate() {
        if shielded.contains(id) {
            gone.failed.push((id.clone(), crate::i18n::t("triage.protected").to_string()));
            progress(index + 1);
            continue;
        }
        let mut moved = 0u64;
        let mut failure = None;
        for transcript in transcripts {
            match stage_move(transcript, &paths.claude, &stage) {
                Ok(size) => moved += size,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    failure = Some(error.to_string());
                    break;
                }
            }
            let folder = transcript.with_extension("");
            if folder.is_dir() {
                moved += stage_move(&folder, &paths.claude, &stage).unwrap_or(0);
            }
        }
        if let Some(error) = failure {
            gone.failed.push((id.clone(), error));
            progress(index + 1);
            continue;
        }
        for kind in ["file-history", "tasks", "session-env"] {
            let path = paths.claude.join(kind).join(id);
            if path.exists() {
                moved += stage_move(&path, &paths.claude, &stage).unwrap_or(0);
            }
        }
        if let Ok(entries) = fs::read_dir(paths.claude.join("todos")) {
            for entry in entries.filter_map(Result::ok) {
                if entry.file_name().to_string_lossy().starts_with(id.as_str()) {
                    moved += stage_move(&entry.path(), &paths.claude, &stage).unwrap_or(0);
                }
            }
        }
        for (_, path) in crate::code::files(paths, id) {
            if let Ok(rel) = path.strip_prefix(&paths.app) {
                let to = stage.join("pult").join(rel);
                if let Some(parent) = to.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::rename(&path, &to);
            }
        }
        gone.bytes += moved;
        moved_entries.push((id.clone(), transcripts.clone(), moved));
        progress(index + 1);
    }
    let at = now();
    if moved_entries.is_empty() {
        let _ = fs::remove_dir_all(&stage);
        return gone;
    }
    // A visible name in the Trash; another deletion in the same minute gets a number.
    let mut named = paths.claude.join(label);
    let mut number = 2;
    while named.exists() {
        named = paths.claude.join(format!("{label} {number}"));
        number += 1;
    }
    let target = if fs::rename(&stage, &named).is_ok() { named } else { stage };
    // Tests keep the folder where it is: the real Trash is not theirs.
    let trashed = if cfg!(test) { Ok(()) } else { to_trash(&target) };
    match trashed {
        Ok(()) => {
            gone.done = moved_entries.iter().map(|(id, _, _)| id.clone()).collect();
            mark(&paths.app, &gone.done, at);
            journal(&paths.app, at, label, "trash", &moved_entries);
        }
        Err(error) => {
            // Nothing is lost when the Trash says no: every file goes back, nothing is marked.
            restore(&target, paths);
            gone.bytes = 0;
            for (id, _, _) in &moved_entries {
                gone.failed.push((id.clone(), error.clone()));
            }
            gone.refused = Some(error);
            journal(&paths.app, at, label, "refused", &moved_entries);
        }
    }
    gone
}

#[cfg(not(target_os = "macos"))]
pub use crate::linux::to_trash;
#[cfg(target_os = "macos")]
pub use macos::to_trash;

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::path::Path;

    #[link(name = "Foundation", kind = "framework")]
    unsafe extern "C" {}

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
        fn objc_autoreleasePoolPush() -> *mut c_void;
        fn objc_autoreleasePoolPop(pool: *mut c_void);
    }

    type Id = *mut c_void;

    fn class(name: &CStr) -> Id {
        // SAFETY: looks a class up by its name; no state is changed.
        unsafe { objc_getClass(name.as_ptr()) }
    }

    fn sel(name: &CStr) -> Id {
        // SAFETY: registers or finds a selector name; always valid.
        unsafe { sel_registerName(name.as_ptr()) }
    }

    /// One item to the Trash with `-[NSFileManager trashItemAtURL:resultingItemURL:error:]`, as Finder does.
    pub fn to_trash(path: &Path) -> Result<(), String> {
        let text = CString::new(path.to_string_lossy().as_bytes()).map_err(|error| error.to_string())?;
        // SAFETY: every message goes to an object of the class that answers it, with the argument types of its
        // declaration; `objc_msgSend` is called through a pointer of exactly that signature. Objects made here are
        // autoreleased into the pool that is popped at the end.
        unsafe {
            let pool = objc_autoreleasePoolPush();
            let send0: extern "C" fn(Id, Id) -> Id = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let send_str: extern "C" fn(Id, Id, *const c_char) -> Id = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let send_obj: extern "C" fn(Id, Id, Id) -> Id = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let send_trash: extern "C" fn(Id, Id, Id, *mut Id, *mut Id) -> i8 =
                std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
            let send_utf8: extern "C" fn(Id, Id) -> *const c_char = std::mem::transmute(objc_msgSend as unsafe extern "C" fn());

            let manager = send0(class(c"NSFileManager"), sel(c"defaultManager"));
            let string = send_str(class(c"NSString"), sel(c"stringWithUTF8String:"), text.as_ptr());
            let url = send_obj(class(c"NSURL"), sel(c"fileURLWithPath:"), string);
            let mut error: Id = std::ptr::null_mut();
            let ok = send_trash(manager, sel(c"trashItemAtURL:resultingItemURL:error:"), url, std::ptr::null_mut(), &mut error) != 0;
            let result = if ok {
                Ok(())
            } else if error.is_null() {
                Err(String::from("the Trash refused it"))
            } else {
                let description = send0(error, sel(c"localizedDescription"));
                let utf8 = if description.is_null() { std::ptr::null() } else { send_utf8(description, sel(c"UTF8String")) };
                Err(if utf8.is_null() { String::from("the Trash refused it") } else { CStr::from_ptr(utf8).to_string_lossy().into_owned() })
            };
            objc_autoreleasePoolPop(pool);
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(dir: &Path) -> Paths {
        let mut paths = Paths::real();
        paths.claude = dir.join(".claude");
        paths.app = dir.join("app");
        paths
    }

    #[test]
    fn a_session_goes_to_the_trash_whole_and_is_marked() {
        let dir = std::env::temp_dir().join(format!("pult-trash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = paths(&dir);
        let id = "3f2a9c10-4b7e-4d21-9a8e-5c6b7d8e9f01";
        let data = paths.claude.join("projects").join("-Users-x-one");
        fs::create_dir_all(data.join(id).join("subagents")).unwrap();
        fs::create_dir_all(paths.claude.join("file-history").join(id)).unwrap();
        fs::create_dir_all(&paths.app).unwrap();
        let transcript = data.join(format!("{id}.jsonl"));
        fs::write(&transcript, "{}\n").unwrap();
        fs::write(data.join(id).join("subagents").join("a.jsonl"), "{}\n").unwrap();
        fs::write(paths.claude.join("file-history").join(id).join("x@v1"), "x").unwrap();
        let other = data.join("11111111-2222-3333-4444-555555555555.jsonl");
        fs::write(&other, "{}\n").unwrap();

        let gone = delete(&paths, &[(id.to_string(), vec![transcript.clone()])], "Deleted sessions test", &|_| {});
        assert_eq!(gone.done, [id]);
        assert!(gone.failed.is_empty());
        assert!(!transcript.exists() && !data.join(id).exists());
        assert!(!paths.claude.join("file-history").join(id).exists());
        assert!(other.exists(), "another session stays");
        assert!(own(&paths.app).contains_key(id));
        let folder = paths.claude.join("Deleted sessions test");
        assert!(folder.join("projects").join("-Users-x-one").join(format!("{id}.jsonl")).exists());
        assert!(folder.join("projects").join("-Users-x-one").join(id).join("subagents").exists());
        assert!(folder.join("file-history").join(id).exists());
        assert!(fs::read_to_string(paths.app.join("deletions.jsonl")).unwrap().contains(id));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinned_previous_and_running_sessions_are_never_deleted() {
        let dir = std::env::temp_dir().join(format!("pult-shield-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = paths(&dir);
        let data = paths.claude.join("projects").join("-Users-x-one");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(paths.app.join("shared")).unwrap();
        fs::create_dir_all(paths.claude.join("sessions")).unwrap();
        let (pinned, previous, elsewhere, running, free) = ("pinned-1", "previous-1", "other-computer-1", "running-1", "free-1");
        fs::write(
            paths.app.join("state.json"),
            format!(r#"{{"projects": [{{"path": "/x", "session": "{pinned}", "previous": [{{"id": "{previous}", "until": "01.12"}}]}}]}}"#),
        )
        .unwrap();
        fs::write(paths.app.join("shared").join("projects-vm.json"), format!(r#"{{"projects": {{"X": {{"session": "{elsewhere}"}}}}}}"#)).unwrap();
        fs::write(
            paths.claude.join("sessions").join("1.json"),
            format!(r#"{{"pid": {}, "sessionId": "{running}"}}"#, std::process::id()),
        )
        .unwrap();
        let list: Vec<(String, Vec<PathBuf>)> = [pinned, previous, elsewhere, running, free]
            .iter()
            .map(|id| {
                let transcript = data.join(format!("{id}.jsonl"));
                fs::write(&transcript, "{}\n").unwrap();
                (id.to_string(), vec![transcript])
            })
            .collect();
        let gone = delete(&paths, &list, "Deleted sessions shield", &|_| {});
        assert_eq!(gone.done, [free]);
        for id in [pinned, previous, elsewhere, running] {
            assert!(data.join(format!("{id}.jsonl")).exists(), "{id} stays");
            assert!(!own(&paths.app).contains_key(id), "{id} is not marked");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refused_trash_puts_every_file_back() {
        let dir = std::env::temp_dir().join(format!("pult-back-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = paths(&dir);
        let id = "back-1";
        let data = paths.claude.join("projects").join("-Users-x-one");
        fs::create_dir_all(data.join(id).join("subagents")).unwrap();
        fs::create_dir_all(paths.claude.join("file-history").join(id)).unwrap();
        fs::write(data.join(format!("{id}.jsonl")), "{}\n").unwrap();
        fs::write(data.join(id).join("subagents").join("a.jsonl"), "{}\n").unwrap();
        fs::write(paths.claude.join("file-history").join(id).join("x@v1"), "x").unwrap();
        let stage = paths.claude.join("staged");
        stage_move(&data.join(format!("{id}.jsonl")), &paths.claude, &stage).unwrap();
        stage_move(&data.join(id), &paths.claude, &stage).unwrap();
        stage_move(&paths.claude.join("file-history").join(id), &paths.claude, &stage).unwrap();
        assert!(!data.join(format!("{id}.jsonl")).exists());
        restore(&stage, &paths);
        assert!(data.join(format!("{id}.jsonl")).exists());
        assert!(data.join(id).join("subagents").join("a.jsonl").exists());
        assert!(paths.claude.join("file-history").join(id).join("x@v1").exists());
        assert!(!stage.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn marks_of_other_computers_are_read_from_their_snapshots() {
        let dir = std::env::temp_dir().join(format!("pult-marks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("projects-a.json"), r#"{"projects": {}, "deleted": {"s1": 10, "s2": 5}}"#).unwrap();
        fs::write(dir.join("projects-b.json"), r#"{"projects": {}, "deleted": {"s2": 7}}"#).unwrap();
        fs::write(dir.join("docs-a.json"), r#"{"deleted": {"x": 1}}"#).unwrap();
        let marks = others(&dir);
        assert_eq!(marks.get("s1"), Some(&10));
        assert_eq!(marks.get("s2"), Some(&7));
        assert!(!marks.contains_key("x"));
        let _ = fs::remove_dir_all(&dir);
    }
}
