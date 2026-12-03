//! Sessions without a project in the window: the count for "Sort sessions" in the sidebar, sessions of a project's
//! folder moved to its previous ones without asking, deletions that came from other computers, the daily cleaning
//! of service clutter; and "Continue here" for a session open in another window. The sorting itself is
//! `triage.rs`, the deleting `trash.rs`, the closing in the other window `takeover.rs`.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::{AppContext as _, Context, SharedString, Window};

use super::{Activity, Workspace};
use crate::catalog;
use crate::i18n::t;
use crate::triage::{self, Sorted};

/// How often the sessions are sorted again in the background.
const EVERY: Duration = Duration::from_secs(600);

/// A session being taken from another window.
#[derive(Clone, Debug)]
pub(super) enum Take {
    Closing { program: Option<String> },
    Failed { program: Option<String>, refusal: crate::takeover::Refusal },
}

#[derive(Default)]
pub(super) struct SortState {
    pub sorted: Option<Arc<Sorted>>,
    running: bool,
    /// Sort again once the running one ends (something changed meanwhile).
    again: bool,
    at: Option<Instant>,
    /// Project → a session of it being taken from another window.
    pub taking: HashMap<String, Take>,
}

/// What a background round did besides sorting.
#[derive(Default)]
struct Round {
    sorted: Sorted,
    /// Deleted because another computer deleted them.
    remote: usize,
    /// Service sessions cleaned automatically, and their size.
    cleaned: usize,
    cleaned_bytes: u64,
}

/// "DD.MM" of a moment, for a previous session's "until".
pub(crate) fn day_month(time: SystemTime) -> String {
    let (_, month, day, ..) = catalog::local(time);
    format!("{day:02}.{month:02}")
}

/// The name of the folder deleted sessions go to the Trash in.
pub(crate) fn trash_label() -> String {
    let (_, month, day, hour, minute) = catalog::local(SystemTime::now());
    tr!("triage.trash_folder", when = format!("{day:02}.{month:02} {hour:02}.{minute:02}"))
}

impl Workspace {
    /// What sorting needs to know now: whose sessions are whose, which run, which are deleted.
    pub(crate) fn sorting_known(&self) -> triage::Known {
        let mut known = triage::Known { home: dirs::home_dir().unwrap_or_default(), ..Default::default() };
        for project in &self.projects {
            known.bound.extend(project.session().map(str::to_string));
            known.bound.extend(project.previous().iter().map(|previous| previous.id.clone()));
        }
        // The projects of every computer, also those not added here.
        let paths = crate::sync::Paths::real();
        if let Ok(entries) = std::fs::read_dir(crate::sync::shared_dir(&paths)) {
            for entry in entries.filter_map(Result::ok) {
                let Some(snapshot) = std::fs::read_to_string(entry.path())
                    .ok()
                    .and_then(|text| serde_json::from_str::<crate::projects::SharedProjects>(&text).ok())
                else {
                    continue;
                };
                for project in snapshot.projects.values() {
                    known.bound.extend(project.session.clone());
                    known.bound.extend(project.previous.iter().map(|previous| previous.id.clone()));
                }
            }
        }
        known.live = self.agents.iter().filter(|agent| agent.is_running()).map(|agent| agent.session_id.clone()).collect();
        known.deleted = crate::trash::all(&paths);
        let mut seen = std::collections::HashSet::new();
        for project in &self.projects {
            if !seen.insert(project.folder().to_string()) {
                continue;
            }
            let split = self.projects.iter().any(|other| other.folder() == project.folder() && other.sub().is_some());
            known.folders.push(triage::Folder {
                key: (!split).then(|| project.id().to_string()),
                name: project.folder().to_string(),
                path: project.path().to_path_buf(),
            });
        }
        known
    }

    /// Sessions waiting in "Sort sessions".
    pub(crate) fn waiting_sessions(&self) -> usize {
        self.sorting.sorted.as_ref().map_or(0, |sorted| sorted.waiting())
    }

    /// Sort again soon: something was pinned, deleted or created.
    pub(crate) fn request_sort(&mut self, cx: &mut Context<Self>) {
        if self.sorting.running {
            self.sorting.again = true;
        } else {
            self.sort_sessions(cx);
        }
    }

    /// The background round: every transcript is read (a second or so), deletions from other computers are applied,
    /// clutter is cleaned once a day when that is on, the rest is sorted.
    pub(super) fn sort_sessions(&mut self, cx: &mut Context<Self>) {
        if self.sorting.running || !self.agents_loaded {
            return;
        }
        self.sorting.running = true;
        self.sorting.again = false;
        let known = self.sorting_known();
        let task = cx.background_spawn(async move {
            let paths = crate::sync::Paths::real();
            let Some(dir) = catalog::projects_dir() else {
                return Round::default();
            };
            let Ok(mut sessions) = catalog::scan(&dir) else {
                return Round::default();
            };
            let mut round = Round::default();
            // Deleted on another computer: gone here too, unless a project keeps it or it runs.
            let own = crate::trash::own(&paths.app);
            let remote = crate::trash::others(&crate::sync::shared_dir(&paths));
            let doomed: Vec<(String, Vec<std::path::PathBuf>)> = sessions
                .iter()
                .filter(|session| {
                    remote.contains_key(&session.id)
                        && !own.contains_key(&session.id)
                        && !known.bound.contains(&session.id)
                        && !known.live.contains(&session.id)
                })
                .map(|session| (session.id.clone(), session.files.clone()))
                .collect();
            if !doomed.is_empty() {
                let gone = crate::trash::delete(&paths, &doomed, &trash_label(), &|_| {});
                round.remote = gone.done.len();
                sessions.retain(|session| !gone.done.contains(&session.id));
            }
            let mut known = known;
            known.deleted = crate::trash::all(&paths);
            let mut sorted = triage::sort(sessions, &known, SystemTime::now());
            let cleaning = crate::trash::Cleaning::load(&paths.app);
            if cleaning.due() {
                let stale = triage::stale_junk(&sorted, SystemTime::now());
                if !stale.is_empty() {
                    let list: Vec<(String, Vec<std::path::PathBuf>)> =
                        stale.iter().map(|session| (session.id.clone(), session.files.clone())).collect();
                    let gone = crate::trash::delete(&paths, &list, &trash_label(), &|_| {});
                    round.cleaned = gone.done.len();
                    round.cleaned_bytes = gone.bytes;
                    sorted.junk.retain(|session| !gone.done.contains(&session.id));
                }
                crate::trash::Cleaning::done_now(&paths.app);
            }
            round.sorted = sorted;
            round
        });
        cx.spawn(async move |this, cx| {
            let round = task.await;
            let _ = this.update(cx, |this, cx| this.sorted(round, cx));
        })
        .detach();
    }

    fn sorted(&mut self, round: Round, cx: &mut Context<Self>) {
        self.sorting.running = false;
        self.sorting.at = Some(Instant::now());
        let mut sorted = round.sorted;
        // A project's own folder: its sessions go to its previous ones, nobody is asked.
        let mut by_project: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for (key, session) in std::mem::take(&mut sorted.attach) {
            by_project.entry(key).or_default().push((session.id.clone(), day_month(session.modified)));
        }
        let mut attached = 0;
        for (key, sessions) in by_project {
            attached += self.store.add_previous(&key, &sessions);
        }
        if attached > 0 {
            self.reload();
        }
        if round.remote > 0 {
            self.notices.push(Notification::info(crate::i18n::count(round.remote as u64, "triage.deleted_elsewhere")));
        }
        if round.cleaned > 0 {
            self.notices.push(Notification::info(tr!(
                "triage.cleaned_auto",
                count = crate::i18n::count(round.cleaned as u64, "triage.sessions"),
                size = crate::sync::size_label(round.cleaned_bytes)
            )));
        }
        self.sorting.sorted = Some(Arc::new(sorted));
        if std::mem::take(&mut self.sorting.again) {
            self.sort_sessions(cx);
        }
        cx.notify();
    }

    /// The periodic round: at launch (once the sessions are known) and every ten minutes.
    pub(super) fn sort_when_due(&mut self, cx: &mut Context<Self>) {
        if self.sorting.at.is_none_or(|at| at.elapsed() >= EVERY) {
            self.sort_sessions(cx);
        }
    }

    /// The process of the session in another window, if it is one.
    fn foreign(&self, session: &str) -> Option<(u32, bool)> {
        let agent = self.agents.iter().find(|agent| agent.session_id == session && agent.is_running() && !self.is_ours(agent))?;
        Some((agent.pid?, agent.is_background()))
    }

    /// The app the session is open in ("iTerm2"); `None` — not known, or a background job of Claude Code.
    pub(super) fn foreign_program(&self, session: &str) -> (Option<String>, bool) {
        match self.foreign(session) {
            Some((_, true)) => (None, true),
            Some((pid, false)) => (crate::takeover::program_of(pid), false),
            None => (None, false),
        }
    }

    /// "Continue here…": ask before closing the session in the other window.
    pub(crate) fn confirm_take_from_window(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project(id).cloned() else {
            return;
        };
        let Some(session) = project.session().map(str::to_string) else {
            return;
        };
        let (program, background) = self.foreign_program(&session);
        let busy = self.agents.iter().any(|agent| {
            agent.session_id == session && agent.is_running() && !self.is_ours(agent) && agent.status.as_deref() == Some("busy")
        });
        let place = match (&program, background) {
            (_, true) => t("triage.in_background").to_string(),
            (Some(program), false) => tr!("triage.in_program", program = program),
            (None, false) => t("triage.in_another_window").to_string(),
        };
        let title = tr!("triage.close_there_title", name = project.title(), place = place);
        let mut description = t("triage.close_there_text").to_string();
        if busy {
            description.push(' ');
            description.push_str(t("triage.close_there_busy"));
        }
        description.push(' ');
        description.push_str(&tr!("triage.close_there_unsent", place = place));
        let workspace = cx.entity().downgrade();
        let id = id.to_string();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (workspace, id) = (workspace.clone(), id.clone());
            alert
                .title(SharedString::from(title.clone()))
                .description(SharedString::from(description.clone()))
                .show_cancel(true)
                .cancel_text(t("common.cancel"))
                .ok_text(t("triage.close_and_continue"))
                .on_ok(move |_, _, cx| {
                    let _ = workspace.update(cx, |this, cx| this.take_from_window(&id, cx));
                    true
                })
        });
    }

    /// Close the session in the other window and start it here; a turn it was in is continued.
    pub(crate) fn take_from_window(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(project) = self.project(id).cloned() else {
            return;
        };
        let Some(session) = project.session().map(str::to_string) else {
            return;
        };
        let Some((pid, background)) = self.foreign(&session) else {
            self.sorting.taking.remove(id);
            self.resume(&project, cx);
            return;
        };
        let busy = self.activity(&project) == Some(Activity::Working);
        let program = if background { None } else { crate::takeover::program_of(pid) };
        self.sorting.taking.insert(id.to_string(), Take::Closing { program: program.clone() });
        cx.notify();
        let short = self.agents.iter().find(|agent| agent.pid == Some(pid)).and_then(|agent| agent.id.clone());
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    if background && let Some(short) = short {
                        crate::sessions::stop(&short);
                    }
                    crate::takeover::close(pid, &session)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.sorting.taking.remove(&id);
                        this.agents.retain(|agent| agent.pid != Some(pid));
                        if busy {
                            this.continue_turn.insert(id.clone(), Instant::now());
                        }
                        if let Some(project) = this.project(&id).cloned() {
                            this.resume(&project, cx);
                        }
                    }
                    Err(refusal) => {
                        this.sorting.taking.insert(id.clone(), Take::Failed { program, refusal });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// What stands in the terminal's place while the session is open in another window: the offer to continue
    /// here, the closing there, or why it could not be closed.
    pub(super) fn render_taking(
        &self,
        id: &str,
        session: &str,
        take: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
        retry: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
        switch: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut gpui_kit::App) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        use gpui_kit::component::button::Button;
        let place = |program: &Option<String>, background: bool| match (program, background) {
            (_, true) => t("triage.in_background").to_string(),
            (Some(program), false) => tr!("triage.in_program", program = program),
            (None, false) => t("triage.in_another_window").to_string(),
        };
        match self.sorting.taking.get(id) {
            Some(Take::Closing { program }) => {
                let place = place(program, program.is_none() && self.foreign_program(session).1);
                crate::terminal::placeholder_with(
                    tr!("triage.closing_title", place = place),
                    t("triage.closing_text").to_string(),
                    Vec::new(),
                    true,
                    cx,
                )
            }
            Some(Take::Failed { program, refusal }) => {
                let place = place(program, false);
                let text = match refusal {
                    crate::takeover::Refusal::NotOurs => t("triage.failed_not_ours"),
                    crate::takeover::Refusal::Stuck => t("triage.failed_stuck"),
                };
                crate::terminal::placeholder(
                    tr!("triage.failed_title", place = place),
                    text.to_string(),
                    vec![
                        Button::new("take-retry").label(t("common.try_again")).on_click(retry),
                        Button::new("take-switch").label(t("common.change_session")).on_click(switch),
                    ],
                    cx,
                )
            }
            None => {
                let (program, background) = self.foreign_program(session);
                let place = place(&program, background);
                crate::terminal::placeholder(
                    t("workspace.session_is_open_in_another"),
                    tr!("triage.open_there_text", place = place),
                    vec![
                        Button::new("take-here").label(t("triage.continue_here")).on_click(take),
                        Button::new("elsewhere-switch").label(t("common.change_session")).on_click(switch),
                    ],
                    cx,
                )
            }
        }
    }
}
