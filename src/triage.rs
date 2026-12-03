//! Sorting the sessions that belong to no project. No session is to be lost: each goes to a project, to a project's
//! previous sessions, or to the Trash. Sessions of a project's folder go to its previous sessions without asking;
//! the rest wait in "Sort sessions", grouped by the folder they ran in. Service clutter (`claude -p` and scripts,
//! empty starts, temporary folders) is not a lost session: it is counted apart and cleaned apart.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use crate::catalog::{Junk, Session};

/// A session younger than this is not clutter yet: a script may still be using it.
pub const FRESH: Duration = Duration::from_secs(3600);
/// Automatic cleaning takes only clutter untouched for this long.
pub const STALE: Duration = Duration::from_secs(24 * 3600);

/// A project as sorting needs it.
#[derive(Clone, Debug)]
pub struct Folder {
    /// The project's key; a split project has none (its subproject is the person's choice).
    pub key: Option<String>,
    /// The folder name of the project (`ACME`), for the hint at a split project.
    pub name: String,
    pub path: PathBuf,
}

/// What Pult knows when it sorts.
#[derive(Clone, Debug, Default)]
pub struct Known {
    /// Pinned to a project or among a project's previous sessions, on this computer or another.
    pub bound: HashSet<String>,
    /// Running now (in Pult or in another window).
    pub live: HashSet<String>,
    /// Deleted on this computer or another.
    pub deleted: HashSet<String>,
    pub folders: Vec<Folder>,
    pub home: PathBuf,
}

/// Where a group of sessions ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// A folder that is there.
    Folder(PathBuf),
    /// A folder that is gone.
    Gone(PathBuf),
    /// The home folder.
    Home,
    /// The folder of a split project: the person chooses the subproject (folder name).
    Split(String, PathBuf),
    /// The transcript names no folder.
    Unknown,
}

impl Place {
    pub fn path(&self) -> Option<&Path> {
        match self {
            Place::Folder(path) | Place::Gone(path) | Place::Split(_, path) => Some(path),
            Place::Home | Place::Unknown => None,
        }
    }
}

/// Sessions of one folder, newest first.
#[derive(Clone, Debug)]
pub struct Group {
    pub place: Place,
    pub sessions: Vec<Session>,
}

impl Group {
    pub fn newest(&self) -> &Session {
        &self.sessions[0]
    }
}

/// The sorted sessions.
#[derive(Clone, Debug, Default)]
pub struct Sorted {
    /// Sessions of a project's folder: (project key, session) — they go to its previous sessions by themselves.
    pub attach: Vec<(String, Session)>,
    /// Sessions waiting for the person, grouped by folder, the group with the newest session first.
    pub groups: Vec<Group>,
    /// Service clutter that may be cleaned now.
    pub junk: Vec<Session>,
}

impl Sorted {
    /// How many sessions wait for the person.
    pub fn waiting(&self) -> usize {
        self.groups.iter().map(|group| group.sessions.len()).sum()
    }

    pub fn junk_bytes(&self) -> u64 {
        self.junk.iter().map(|session| session.bytes).sum()
    }

    /// Clutter by kind: scripts, empty, temporary.
    pub fn junk_counts(&self) -> (usize, usize, usize) {
        let count = |kind| self.junk.iter().filter(|session| session.junk() == Some(kind)).count();
        (count(Junk::Script), count(Junk::Empty), count(Junk::Temp))
    }
}

/// `inner` is `outer` or inside it; letters compared without case (macOS disks ignore it: `~/Projects` and
/// `~/PROJECTS` are one folder).
pub fn within(inner: &Path, outer: &Path) -> bool {
    let (inner, outer) = (inner.to_string_lossy().to_lowercase(), outer.to_string_lossy().to_lowercase());
    let outer = outer.trim_end_matches('/');
    inner == outer || inner.strip_prefix(outer).is_some_and(|rest| rest.starts_with('/'))
}

/// Sort `sessions` (every conversation of this computer) at `now`.
pub fn sort(sessions: Vec<Session>, known: &Known, now: SystemTime) -> Sorted {
    let mut sorted = Sorted::default();
    let mut groups: HashMap<String, Group> = HashMap::new();
    for session in sessions {
        if known.deleted.contains(&session.id) || known.bound.contains(&session.id) {
            continue;
        }
        let live = known.live.contains(&session.id);
        if session.is_service() {
            let fresh = now.duration_since(session.modified).map_or(true, |age| age < FRESH);
            if !live && !fresh {
                sorted.junk.push(session);
            }
            continue;
        }
        let project = session.cwd.as_deref().and_then(|cwd| {
            // The deepest project folder holding the session's folder.
            known.folders.iter().filter(|folder| within(cwd, &folder.path)).max_by_key(|folder| folder.path.as_os_str().len())
        });
        let place = match (project, session.cwd.as_deref()) {
            (Some(Folder { key: Some(key), .. }), _) => {
                sorted.attach.push((key.clone(), session));
                continue;
            }
            (Some(Folder { name, path, .. }), _) => Place::Split(name.clone(), path.clone()),
            (None, Some(cwd)) if cwd == known.home => Place::Home,
            (None, Some(cwd)) if cwd.is_dir() => Place::Folder(cwd.to_path_buf()),
            (None, Some(cwd)) => Place::Gone(cwd.to_path_buf()),
            (None, None) => Place::Unknown,
        };
        let key = match &place {
            Place::Folder(path) | Place::Gone(path) | Place::Split(_, path) => path.to_string_lossy().to_lowercase(),
            Place::Home => String::from("~"),
            Place::Unknown => String::new(),
        };
        groups.entry(key).or_insert_with(|| Group { place, sessions: Vec::new() }).sessions.push(session);
    }
    for group in groups.values_mut() {
        group.sessions.sort_by_key(|session| std::cmp::Reverse(session.modified));
    }
    let mut groups: Vec<Group> = groups.into_values().collect();
    groups.sort_by_key(|group| std::cmp::Reverse(group.newest().modified));
    sorted.groups = groups;
    sorted.junk.sort_by_key(|session| std::cmp::Reverse(session.modified));
    sorted
}

/// Clutter old enough for automatic cleaning.
pub fn stale_junk(sorted: &Sorted, now: SystemTime) -> Vec<Session> {
    sorted.junk.iter().filter(|session| now.duration_since(session.modified).is_ok_and(|age| age >= STALE)).cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, cwd: Option<&str>, entrypoint: &str, said: bool, age_hours: u64) -> Session {
        Session {
            id: id.into(),
            title: None,
            first: said.then(|| "сделай отчёт".to_string()),
            last: None,
            cwd: cwd.map(PathBuf::from),
            modified: SystemTime::now() - Duration::from_secs(age_hours * 3600),
            entrypoint: Some(entrypoint.into()),
            files: Vec::new(),
            bytes: 100,
            answered: said,
        }
    }

    #[test]
    fn sessions_are_sorted_into_projects_groups_and_clutter() {
        let here = std::env::current_dir().unwrap();
        let home = dirs::home_dir().unwrap();
        let known = Known {
            bound: ["pinned".to_string()].into(),
            live: ["running-script".to_string()].into(),
            deleted: ["deleted".to_string()].into(),
            folders: vec![
                Folder { key: Some("PLAIN".into()), name: "PLAIN".into(), path: "/Users/x/PROJECTS/PLAIN".into() },
                Folder { key: None, name: "SPLIT".into(), path: "/Users/x/PROJECTS/SPLIT".into() },
            ],
            home: home.clone(),
        };
        let h = here.to_string_lossy().into_owned();
        let sessions = vec![
            session("pinned", Some("/Users/x/PROJECTS/PLAIN"), "cli", true, 5),
            session("deleted", Some(&h), "cli", true, 5),
            session("old-of-plain", Some("/Users/x/Projects/plain/src"), "cli", true, 5),
            session("of-split", Some("/Users/x/PROJECTS/SPLIT"), "cli", true, 5),
            session("here-1", Some(&h), "cli", true, 5),
            session("here-2", Some(&h), "claude-vscode", true, 2),
            session("at-home", Some(home.to_str().unwrap()), "cli", true, 5),
            session("gone", Some("/Users/x/no-such-folder"), "cli", true, 5),
            session("script", Some(&h), "sdk-cli", true, 5),
            session("running-script", Some(&h), "sdk-cli", true, 5),
            session("fresh-script", Some(&h), "sdk-cli", true, 0),
            session("empty", Some(&h), "cli", false, 5),
            session("probe", Some("/private/tmp/probe"), "cli", true, 5),
        ];
        let sorted = sort(sessions, &known, SystemTime::now());
        assert_eq!(sorted.attach.iter().map(|(key, s)| (key.as_str(), s.id.as_str())).collect::<Vec<_>>(), [("PLAIN", "old-of-plain")]);
        let here_group = sorted.groups.iter().find(|group| group.place == Place::Folder(here.clone())).unwrap();
        assert_eq!(here_group.sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["here-2", "here-1"], "newest first; VS Code is a person");
        assert!(sorted.groups.iter().any(|group| matches!(&group.place, Place::Split(name, _) if name == "SPLIT")));
        assert!(sorted.groups.iter().any(|group| group.place == Place::Home));
        assert!(sorted.groups.iter().any(|group| matches!(group.place, Place::Gone(_))));
        assert_eq!(sorted.waiting(), 5);
        let mut junk: Vec<&str> = sorted.junk.iter().map(|s| s.id.as_str()).collect();
        junk.sort();
        assert_eq!(junk, ["empty", "probe", "script"], "running and fresh clutter is not touched");
        assert_eq!(sorted.junk_counts(), (1, 1, 1));
        assert!(stale_junk(&sorted, SystemTime::now()).is_empty(), "five hours is not a day");
    }

    #[test]
    fn folders_compare_without_case_and_by_whole_names() {
        assert!(within(Path::new("/Users/x/Projects/A/b"), Path::new("/Users/x/PROJECTS/a")));
        assert!(within(Path::new("/Users/x/a"), Path::new("/Users/x/a/")));
        assert!(!within(Path::new("/Users/x/ab"), Path::new("/Users/x/a")));
    }

    /// The real transcripts of this computer, sorted against Pult's real projects — read only:
    /// `cargo test live_sort -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_sort() {
        let paths = crate::sync::Paths::real();
        let mut known = Known { home: dirs::home_dir().unwrap(), deleted: crate::trash::all(&paths), ..Default::default() };
        let state: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(paths.app.join("state.json")).unwrap()).unwrap();
        for project in state["projects"].as_array().unwrap() {
            let path = PathBuf::from(project["path"].as_str().unwrap());
            known.bound.extend(project["session"].as_str().map(str::to_string));
            for previous in project["previous"].as_array().into_iter().flatten() {
                known.bound.extend(previous["id"].as_str().map(str::to_string));
            }
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let split = project.get("sub").is_some_and(|sub| !sub.is_null());
            if !known.folders.iter().any(|folder: &Folder| folder.path == path) {
                known.folders.push(Folder { key: (!split).then(|| name.clone()), name, path });
            }
        }
        let started = std::time::Instant::now();
        let sessions = crate::catalog::scan(&crate::catalog::projects_dir().unwrap()).unwrap();
        let total = sessions.len();
        let sorted = sort(sessions, &known, SystemTime::now());
        println!("{total} transcripts, {:?}", started.elapsed());
        println!("to previous of their project: {}", sorted.attach.len());
        println!("waiting: {} in {} folders", sorted.waiting(), sorted.groups.len());
        for group in sorted.groups.iter().take(12) {
            println!("  {:?} — {}", group.place, group.sessions.len());
        }
        let (scripts, empty, temp) = sorted.junk_counts();
        println!("junk: {} ({scripts} scripts, {empty} empty, {temp} temporary), {} MB", sorted.junk.len(), sorted.junk_bytes() >> 20);
    }
}
