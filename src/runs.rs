//! Which sessions were running, so that Pult can start them again after it quits, crashes or updates itself.
//!
//! Every session runs in Pult's own terminal (`sessions::launch`), so when Pult is gone the sessions are gone too.
//! `run.json` in Pult's data folder says which projects had a running session and whether a turn was going on.
//! It is rewritten whenever that changes (not only at quit), so it holds after a crash or `kill -9` as well.
//! At launch Pult starts the listed sessions again, with the same conversation; a turn that was cut off is
//! continued. A paused session is not listed: it stays paused.

use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};

const FILE: &str = "run.json";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Runs {
    /// Project key → its running session.
    #[serde(default)]
    pub sessions: BTreeMap<String, Run>,
    /// The background sessions of Pult 0.2 and older were moved into Pult's terminals (once).
    #[serde(default)]
    pub moved_in: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub session: String,
    /// A turn was going on (Claude was working or waiting for a decision).
    #[serde(default)]
    pub busy: bool,
}

/// A project as the start-up decision needs it.
pub struct Candidate<'a> {
    pub id: &'a str,
    pub session: Option<&'a str>,
    /// Its folder exists and it isn't running on another computer.
    pub startable: bool,
}

impl Runs {
    pub fn load(app: &Path) -> Self {
        std::fs::read(app.join(FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, app: &Path) {
        if let Ok(text) = serde_json::to_vec_pretty(self) {
            let _ = crate::sync::write_file(&app.join(FILE), &text, false);
        }
    }

    /// What to start at launch, in order: the project shown first, then the others as listed. Only a project that
    /// still has the same session pinned (another computer may have changed it meanwhile) and can start here.
    /// Each with whether its turn was cut off.
    pub fn to_start(&self, projects: &[Candidate], shown: Option<&str>) -> Vec<(String, bool)> {
        let mut list: Vec<(String, bool)> = projects
            .iter()
            .filter(|project| project.startable)
            .filter_map(|project| {
                let run = self.sessions.get(project.id)?;
                (project.session == Some(run.session.as_str())).then(|| (project.id.to_string(), run.busy))
            })
            .collect();
        if let Some(index) = shown.and_then(|shown| list.iter().position(|(id, _)| id == shown)) {
            let first = list.remove(index);
            list.insert(0, first);
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(entries: &[(&str, &str, bool)]) -> Runs {
        Runs {
            sessions: entries
                .iter()
                .map(|(id, session, busy)| (id.to_string(), Run { session: session.to_string(), busy: *busy }))
                .collect(),
            moved_in: true,
        }
    }

    #[test]
    fn the_shown_project_starts_first_and_a_cut_off_turn_is_remembered() {
        let runs = runs(&[("ASH", "s1", false), ("MAPLE", "s2", true), ("OAK", "s3", false)]);
        let projects = [
            Candidate { id: "ASH", session: Some("s1"), startable: true },
            Candidate { id: "MAPLE", session: Some("s2"), startable: true },
            Candidate { id: "OAK", session: Some("s3"), startable: true },
        ];
        assert_eq!(
            runs.to_start(&projects, Some("MAPLE")),
            [("MAPLE".to_string(), true), ("ASH".to_string(), false), ("OAK".to_string(), false)]
        );
    }

    #[test]
    fn a_project_that_cannot_start_here_or_changed_its_session_is_left_alone() {
        let runs = runs(&[("ASH", "s1", false), ("MAPLE", "s2", false), ("ELM", "s4", false)]);
        let projects = [
            // Running on another computer, or its folder is gone.
            Candidate { id: "ASH", session: Some("s1"), startable: false },
            // Another session was pinned to it since.
            Candidate { id: "MAPLE", session: Some("s9"), startable: true },
            // Paused: not in the file at all.
            Candidate { id: "OAK", session: Some("s3"), startable: true },
        ];
        assert!(runs.to_start(&projects, None).is_empty(), "ELM is no longer a project");
    }

    #[test]
    fn the_file_survives_a_round_trip_and_a_missing_one_means_nothing_ran() {
        let dir = std::env::temp_dir().join(format!("pult-runs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(Runs::load(&dir), Runs::default());
        let saved = runs(&[("ASH", "s1", true)]);
        saved.save(&dir);
        assert_eq!(Runs::load(&dir), saved);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
