//! Deleting Claude Code sessions: everything of a session goes to the macOS Trash as one folder, and a mark in
//! the shared projects snapshot (`deleted`) tells the other computers to do the same and not to take the session
//! from the server again. A pinned session, a previous one of a project and a running one are never deleted: the
//! callers make sure of that, and a mark from another computer passes such a session over.

use std::{
    collections::{BTreeMap, HashSet},
    ffi::{CStr, CString, c_char, c_void},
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
    /// The Trash refused the folder: it stayed at this path (the sessions are gone from Claude Code all the same).
    pub left_at: Option<(PathBuf, String)>,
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

/// Settings → General «Clean service sessions by themselves» and when it was last done (`cleaning.json`).
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct Cleaning {
    #[serde(default = "yes")]
    pub auto: bool,
    #[serde(default)]
    pub at: u64,
    /// The person has cleaned once by hand or turned the setting on: the first cleaning is never Pult's own.
    #[serde(default)]
    pub armed: bool,
}

fn yes() -> bool {
    true
}

impl Default for Cleaning {
    fn default() -> Self {
        Self { auto: true, at: 0, armed: false }
    }
}

impl Cleaning {
    pub fn load(app: &Path) -> Self {
        fs::read_to_string(app.join("cleaning.json")).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    }

    pub fn save(&self, app: &Path) {
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = fs::create_dir_all(app);
            let _ = fs::write(app.join("cleaning.json"), text + "\n");
        }
    }

    /// Automatic cleaning is due: on, armed by the person, and not done for a day.
    pub fn due(&self) -> bool {
        self.auto && self.armed && now().saturating_sub(self.at) >= 24 * 3600
    }

    pub fn done_now(app: &Path) {
        let mut cleaning = Self::load(app);
        cleaning.at = now();
        cleaning.save(app);
    }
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
    let stage = paths.claude.join(format!(".pult-trash-{}-{}", now(), std::process::id()));
    for (index, (id, transcripts)) in sessions.iter().enumerate() {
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
        gone.done.push(id.clone());
        progress(index + 1);
    }
    mark(&paths.app, &gone.done, now());
    if !stage.exists() {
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
    if cfg!(test) {
        gone.left_at = Some((target, String::from("test")));
    } else if let Err(error) = to_trash(&target) {
        gone.left_at = Some((target, error));
    }
    gone
}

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
        let (folder, _) = gone.left_at.expect("tests keep the folder");
        assert!(folder.join("projects").join("-Users-x-one").join(format!("{id}.jsonl")).exists());
        assert!(folder.join("projects").join("-Users-x-one").join(id).join("subagents").exists());
        assert!(folder.join("file-history").join(id).exists());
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
