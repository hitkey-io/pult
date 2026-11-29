//! Documentation mode in the window: the "Documentation" card of the right panel, the setup window, "Create
//! documentation" and the list of reasons given instead of documentation. The work itself is in `docmode.rs`.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    dialog::DialogClose,
    h_flex,
    input::{Escape as InputEscape, Input, InputState},
    menu::{ContextMenuExt as _, PopupMenuItem},
    scroll::ScrollableElement as _,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::{
    AnyElement, AppContext as _, ClipboardItem, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, WeakEntity, Window, div, prelude::FluentBuilder as _, px, rems,
};
use gpui_kit::assets::IconName as AssetIcon;

use super::{Activity, Workspace};
use crate::docmode::{self, Broken, Config, HookTaken, RepoStatus, Skip};
use crate::docs_standard::{self as standard, Fault, SettingsError};
use crate::i18n::{count, t};
use crate::projects::Project;

/// How often the card of the project on screen is looked at again (it runs git).
const REFRESH: Duration = Duration::from_secs(4);
/// How long the list of a folder's repositories is trusted: finding them walks the folder.
const REPOS_FOR: Duration = Duration::from_secs(120);
const ROWS_SHOWN: usize = 4;
const FILES_SHOWN: usize = 3;

/// What the card of one project folder shows.
#[derive(Clone, Default)]
pub(crate) struct DocsView {
    config: Config,
    /// Every git repository of the folder, and when they were looked for.
    repos: Vec<String>,
    repos_at: Option<Instant>,
    statuses: Vec<RepoStatus>,
    skips: Vec<Skip>,
}

#[derive(Default)]
pub(crate) struct DocsState {
    views: std::collections::HashMap<PathBuf, DocsView>,
    loading: bool,
    loaded: Option<(PathBuf, Instant)>,
    /// All repositories of the card are listed, not only the first ones.
    expanded: bool,
    /// Folders whose sessions are being restarted to take the new setting.
    applying: BTreeSet<PathBuf>,
    /// Projects that were paused when the setting changed: their sessions take it when continued.
    later: BTreeSet<String>,
}

fn load(data: &Path, folder: &Path, known: Option<(Vec<String>, Instant)>) -> DocsView {
    let config = docmode::config(folder);
    // The folder isn't walked every few seconds. With the mode on its repositories are already chosen.
    let (repos, repos_at) = match known {
        Some((repos, at)) if config.enabled || at.elapsed() < REPOS_FOR => (repos, at),
        _ => (docmode::repositories(folder), Instant::now()),
    };
    let statuses = if config.enabled { docmode::status(data, folder) } else { Vec::new() };
    let skips = if config.enabled { docmode::skips(folder) } else { Vec::new() };
    DocsView { config, repos, repos_at: Some(repos_at), statuses, skips }
}

/// A long path keeps its first folder and its file name: those tell files apart.
fn short_path(path: &str) -> String {
    const LIMIT: usize = 42;
    if path.chars().count() <= LIMIT {
        return path.to_string();
    }
    match (path.split_once('/'), path.rsplit_once('/')) {
        (Some((first, _)), Some((_, last))) if first.len() + last.len() + 3 < path.len() => format!("{first}/…/{last}"),
        _ => path.to_string(),
    }
}

fn fault_text(fault: &Fault) -> String {
    match fault {
        Fault::NoFrontMatter => t("docs.fault_no_front_matter").into(),
        Fault::NoField(field) => tr!("docs.fault_no_field", field = field),
        Fault::Kind(kind) => tr!("docs.fault_kind", kind = kind),
        Fault::Title => t("docs.fault_title").into(),
        Fault::BrokenLink(link) => tr!("docs.fault_link", link = link),
        Fault::ReadmeLong(lines) => tr!("docs.fault_long", lines = lines, limit = standard::README_LIMIT),
        Fault::ReadmeNoDocs => t("docs.fault_no_docs_link").into(),
        Fault::CoversNothing(pattern) => tr!("docs.fault_covers", pattern = pattern),
    }
}

/// How long ago a reason was given.
fn when(at: u64) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|time| time.as_secs()).unwrap_or(at);
    match now.saturating_sub(at) {
        0..60 => t("docs.just_now").into(),
        age @ 60..3600 => tr!("docs.minutes_ago", count = age / 60),
        age @ 3600..86400 => tr!("docs.hours_ago", count = age / 3600),
        age => tr!("docs.days_ago", count = age / 86400),
    }
}

impl Workspace {
    /// Look at the project on screen again, off the window's thread, if its card is visible and it is time.
    pub(crate) fn refresh_docs(&mut self, cx: &mut Context<Self>) {
        if !self.info_open || self.docs.loading {
            return;
        }
        let Some(folder) = self.current().filter(|project| project.exists()).map(|project| project.path().to_path_buf()) else {
            return;
        };
        if self.docs.loaded.as_ref().is_some_and(|(seen, at)| *seen == folder && at.elapsed() < REFRESH) {
            return;
        }
        self.docs.loading = true;
        let known = self.docs.views.get(&folder).and_then(|view| Some((view.repos.clone(), view.repos_at?)));
        let data = crate::sync::Paths::real().app;
        cx.spawn(async move |this, cx| {
            let view = {
                let folder = folder.clone();
                cx.background_spawn(async move { load(&data, &folder, known) }).await
            };
            let _ = this.update(cx, |this, cx| {
                this.docs.loading = false;
                this.docs.loaded = Some((folder.clone(), Instant::now()));
                this.docs.views.insert(folder, view);
                cx.notify();
            });
        })
        .detach();
    }

    /// Commit checks of documentation mode switched on elsewhere arrive with the projects' `.pult`: put the hooks in.
    pub(crate) fn ensure_docs_hooks(&self, cx: &mut Context<Self>) {
        let folders: BTreeSet<PathBuf> = self.projects.iter().map(|project| project.path().to_path_buf()).collect();
        let exe = std::env::current_exe().unwrap_or_else(|_| crate::sync::hook_exe());
        cx.background_spawn(async move {
            for folder in folders {
                docmode::ensure_precommit(&folder, &exe);
            }
        })
        .detach();
    }

    /// Forget "restarting" once no session of the folder restarts or waits to.
    pub(crate) fn settle_docs(&mut self) {
        let projects = &self.projects;
        let busy = |id: &str| self.starting.contains(id) || self.restart_when_free.contains(id);
        // Continued: its session started with the new setting.
        self.docs.later.retain(|id| !self.starting.contains(id) && !self.procs.contains_key(id));
        self.docs.applying.retain(|folder| projects.iter().any(|project| project.path() == folder && busy(project.id())));
    }

    fn forget_docs(&mut self, cx: &mut Context<Self>) {
        self.docs.loaded = None;
        self.refresh_docs(cx);
    }

    /// The projects (subprojects too) that live in a folder.
    fn projects_in(&self, folder: &Path) -> Vec<Project> {
        self.projects.iter().filter(|project| project.path() == folder).cloned().collect()
    }

    /// The setting changed: the folder's sessions take it when they start, so running ones restart — at once when
    /// they are free, otherwise after their answer.
    fn restart_for_docs(&mut self, folder: &Path, cx: &mut Context<Self>) {
        let paused: Vec<String> = self
            .projects_in(folder)
            .iter()
            .filter(|project| project.session().is_some() && self.is_paused(project))
            .map(|project| project.id().to_string())
            .collect();
        self.docs.later.extend(paused);
        let projects: Vec<Project> = self.projects_in(folder).into_iter().filter(|project| self.can_restart(project)).collect();
        for project in projects {
            self.docs.applying.insert(folder.to_path_buf());
            if self.activity(&project) == Some(Activity::Ready) {
                self.restart_quietly(project.id(), cx);
            } else {
                self.restart_when_free.insert(project.id().to_string());
            }
        }
    }

    /// Why "Document" can't be pressed for this project now.
    fn cannot_ask(&self, project: &Project) -> Option<&'static str> {
        if project.session().is_none() {
            Some(t("docs.ask_no_session"))
        } else if self.elsewhere(project).is_some() {
            Some(t("docs.ask_elsewhere"))
        } else if self.is_paused(project) {
            Some(t("docs.ask_paused"))
        } else if !self.runs_here(project.id()) || self.starting.contains(project.id()) {
            Some(t("docs.ask_not_running"))
        } else if matches!(self.activity(project), Some(Activity::Working | Activity::Waiting)) {
            Some(t("docs.ask_busy"))
        } else {
            None
        }
    }

    /// Send a request about the documentation into the project's session.
    fn ask_session(&mut self, id: &str, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.submit_prompt(id, &text, cx) {
            window.push_notification(t("docs.asked"), cx);
        } else {
            window.push_notification(t("docs.input_not_empty"), cx);
        }
    }

    pub(crate) fn render_docs(&self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, border, mono) = (theme.muted_foreground, theme.border, theme.mono_font_family.clone());
        let (success, info, danger) = (theme.success, theme.info, theme.danger);
        let workspace = cx.entity().downgrade();
        let id = project.id().to_string();
        let view = self.docs.views.get(project.path()).filter(|_| project.exists());

        // The state in the header.
        let state = view.filter(|view| view.config.enabled).map(|view| {
            let any = |test: fn(&RepoStatus) -> bool| view.statuses.iter().any(test);
            if any(|status| status.broken.is_some()) {
                (t("docs.state_broken"), danger)
            } else if any(|status| status.writing.is_some()) {
                (t("docs.state_writing"), info)
            } else if any(|status| !status.debt.is_empty() || !status.faults.is_empty()) {
                (t("docs.state_owed"), info)
            } else if any(|status| status.busy) {
                (t("docs.state_waiting"), muted)
            } else if !any(|status| status.has_pages) {
                (t("docs.state_on"), success)
            } else {
                (t("docs.state_done"), success)
            }
        });
        let header = h_flex()
            .py_1p5()
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(border)
            .font_medium()
            .child(Icon::new(AssetIcon::BookOpen).xsmall())
            .child(div().flex_1().min_w_0().child(t("docs.title")))
            .when_some(state, |this, (label, color)| {
                this.child(
                    h_flex().gap_1p5().text_xs().font_normal().text_color(muted).child(div().size_2().rounded_full().bg(color)).child(label),
                )
            });

        let setup = |label: &'static str, ghost: bool, off: bool| {
            let (workspace, id) = (workspace.clone(), id.clone());
            let button = Button::new("docs-setup").small().label(label).disabled(off).on_click(move |_, window, cx| {
                let _ = workspace.update(cx, |this, cx| this.open_docs_setup(&id, window, cx));
            });
            if ghost { button.ghost() } else { button.outline() }
        };
        let spinner = |text: &'static str| h_flex().gap_2().child(Spinner::new().xsmall().color(muted)).child(div().text_color(muted).child(text));
        let note = |text: String| div().text_xs().text_color(muted).child(SharedString::from(text));

        let mut body = v_flex().p_2().gap_2().items_start();
        match view {
            _ if !project.exists() => {
                body = body.child(div().text_color(muted).child(t("docs.no_folder"))).child(setup(t("docs.enable"), false, true));
            }
            None => body = body.child(spinner(t("docs.looking"))).child(setup(t("docs.enable"), false, true)),
            Some(view) if !view.config.enabled => {
                let none = view.repos.is_empty();
                body = body
                    .child(div().text_color(muted).child(if none { t("docs.need_git") } else { t("docs.off_hint") }))
                    .child(setup(t("docs.enable"), false, none));
            }
            Some(view) => {
                let folder = project.path().to_path_buf();
                let broken: Vec<&RepoStatus> = view.statuses.iter().filter(|status| status.broken.is_some()).collect();
                let debt: Vec<String> = view
                    .statuses
                    .iter()
                    .flat_map(|status| {
                        status.debt.iter().map(|file| if view.statuses.len() > 1 { format!("{}/{file}", status.name) } else { file.clone() })
                    })
                    .collect();
                let faults: Vec<(String, String)> = view
                    .statuses
                    .iter()
                    .flat_map(|status| {
                        status.faults.iter().map(|(file, fault)| {
                            let file = if view.statuses.len() > 1 { format!("{}/{file}", status.name) } else { file.clone() };
                            (file, fault_text(fault))
                        })
                    })
                    .collect();
                let writing = view.statuses.iter().find_map(|status| status.writing.clone());
                let busy = view.statuses.iter().any(|status| status.busy);
                let has_pages = view.statuses.iter().any(|status| status.has_pages);

                if self.docs.applying.contains(&folder) {
                    let restarting = self.projects_in(&folder).iter().any(|other| self.starting.contains(other.id()));
                    let waiting = self.projects_in(&folder).iter().any(|other| self.restart_when_free.contains(other.id()));
                    if restarting {
                        body = body.child(spinner(t("docs.restarting")));
                    } else if waiting {
                        body = body.child(div().text_color(muted).child(t("docs.after_answer")));
                    }
                } else if self.docs.later.contains(&id) && self.is_paused(project) {
                    body = body.child(div().text_color(muted).child(t("docs.on_continue")));
                }

                if view.statuses.len() > 1 {
                    let all = self.docs.expanded;
                    let shown = if all { view.statuses.len() } else { view.statuses.len().min(ROWS_SHOWN) };
                    let rows = view.statuses.iter().take(shown).enumerate().map(|(index, status)| {
                        let (text, color) = if status.broken.is_some() {
                            (t("docs.state_broken").to_string(), danger)
                        } else if !status.debt.is_empty() {
                            (tr!("docs.row_owed", count = status.debt.len()), info)
                        } else if !status.faults.is_empty() {
                            (tr!("docs.row_faults", count = status.faults.len()), info)
                        } else if !status.has_pages {
                            (t("docs.row_empty").to_string(), muted)
                        } else {
                            (t("docs.state_done").to_string(), muted)
                        };
                        let docs = status.path.join("docs");
                        h_flex()
                            .id(("docs-repo", index))
                            .w_full()
                            .justify_between()
                            .gap_2()
                            .child(div().min_w_0().truncate().child(SharedString::from(status.name.clone())))
                            .child(div().flex_none().text_xs().text_color(color).child(SharedString::from(text)))
                            .context_menu(move |menu, _, _| {
                                let docs = docs.clone();
                                menu.item(PopupMenuItem::new(t("docs.open_docs")).on_click(move |_, _, cx| cx.open_with_system(&docs)))
                            })
                    });
                    body = body.child(v_flex().w_full().gap_1().children(rows));
                    if view.statuses.len() > ROWS_SHOWN {
                        let label = if all { t("docs.fewer").to_string() } else { tr!("docs.more_rows", count = view.statuses.len() - ROWS_SHOWN) };
                        let workspace = workspace.clone();
                        body = body.child(Button::new("docs-rows").ghost().xsmall().label(SharedString::from(label)).on_click(move |_, _, cx| {
                            let _ = workspace.update(cx, |this, cx| {
                                this.docs.expanded = !this.docs.expanded;
                                cx.notify();
                            });
                        }));
                    }
                }

                for status in &broken {
                    let text = match status.broken.as_ref() {
                        Some(Broken::Settings(SettingsError::Syntax(line))) => tr!("docs.broken_settings", repo = status.name, line = line),
                        Some(Broken::Settings(SettingsError::Newer(version))) => {
                            tr!("docs.broken_newer", repo = status.name, version = version, ours = standard::VERSION)
                        }
                        Some(Broken::Git(error)) => tr!("docs.broken_git", repo = status.name, error = error.lines().next().unwrap_or_default()),
                        None => continue,
                    };
                    body = body.child(div().text_xs().text_color(danger).child(SharedString::from(text)));
                }

                if let Some(file) = &writing {
                    body = body.child(spinner(t("docs.writing")));
                    if !file.is_empty() {
                        body = body.child(note(tr!("docs.writing_file", file = short_path(file))));
                    }
                } else if !debt.is_empty() {
                    body = body.child(div().child(SharedString::from(count(debt.len() as u64, "docs.owed_files"))));
                    for file in debt.iter().take(FILES_SHOWN) {
                        body = body.child(
                            div().w_full().min_w_0().truncate().font_family(mono.clone()).text_xs().child(SharedString::from(short_path(file))),
                        );
                    }
                    if debt.len() > FILES_SHOWN {
                        body = body.child(note(tr!("docs.more_files", count = debt.len() - FILES_SHOWN)));
                    }
                }
                if writing.is_none() && !faults.is_empty() {
                    body = body.child(div().child(SharedString::from(count(faults.len() as u64, "docs.faults"))));
                    for (file, what) in faults.iter().take(FILES_SHOWN) {
                        body = body.child(div().text_xs().child(SharedString::from(format!("{} — {what}", short_path(file)))));
                    }
                    if faults.len() > FILES_SHOWN {
                        body = body.child(note(tr!("docs.more_files", count = faults.len() - FILES_SHOWN)));
                    }
                }
                let owed = writing.is_none() && (!debt.is_empty() || !faults.is_empty());
                if !owed && writing.is_none() && broken.is_empty() {
                    let text = if busy {
                        t("docs.after_answer_check").to_string()
                    } else if !has_pages {
                        t("docs.no_pages_yet").to_string()
                    } else {
                        let mut text = count(view.config.repos.len() as u64, "docs.repositories");
                        if self.projects_in(&folder).len() > 1 {
                            text = format!("{text} · {}", tr!("docs.shared_by_subprojects", name = project.folder()));
                        }
                        text
                    };
                    body = body.child(div().text_color(muted).child(SharedString::from(text)));
                }

                if !view.skips.is_empty() {
                    let (workspace, folder, name) = (workspace.clone(), folder.clone(), project.folder().to_string());
                    let label = tr!("docs.skips", count = view.skips.len());
                    body = body.child(Button::new("docs-skips").ghost().xsmall().label(SharedString::from(label)).on_click(move |_, window, cx| {
                        let _ = workspace.update(cx, |this, cx| this.open_docs_skips(&folder, &name, window, cx));
                    }));
                }

                let refused = self.cannot_ask(project);
                if owed && let Some(reason) = refused {
                    body = body.child(note(reason.to_string()));
                }

                let mut actions = h_flex().flex_wrap().gap_2();
                if let Some(status) = broken.first() {
                    match status.broken.as_ref() {
                        Some(Broken::Settings(SettingsError::Newer(_))) => {
                            actions = actions.child(Button::new("docs-update").outline().small().label(t("docs.check_updates")).on_click(
                                |_, window, cx| window.dispatch_action(Box::new(crate::actions::CheckForUpdates), cx),
                            ));
                        }
                        Some(Broken::Settings(_)) => {
                            let file = status.path.join(standard::SETTINGS_FILE);
                            actions = actions.child(
                                Button::new("docs-open-settings").outline().small().label(t("docs.open_file")).on_click(move |_, _, cx| cx.open_with_system(&file)),
                            );
                        }
                        _ => {
                            let workspace = workspace.clone();
                            actions = actions.child(Button::new("docs-retry").outline().small().label(t("docs.retry")).on_click(move |_, _, cx| {
                                let _ = workspace.update(cx, |this, cx| this.forget_docs(cx));
                            }));
                        }
                    }
                } else if owed {
                    let (workspace, id) = (workspace.clone(), id.clone());
                    actions = actions.child(
                        Button::new("docs-document").outline().small().label(t("docs.document")).disabled(refused.is_some()).on_click(
                            move |_, window, cx| {
                                let _ = workspace.update(cx, |this, cx| this.ask_session(&id, t("docs.prompt_document").to_string(), window, cx));
                            },
                        ),
                    );
                } else if !has_pages && writing.is_none() && !busy {
                    let (workspace, id) = (workspace.clone(), id.clone());
                    actions = actions.child(
                        Button::new("docs-create").outline().small().label(t("docs.create")).disabled(refused.is_some()).on_click(
                            move |_, window, cx| {
                                let _ = workspace.update(cx, |this, cx| this.open_docs_create(&id, window, cx));
                            },
                        ),
                    );
                } else if view.statuses.len() == 1 {
                    let docs = view.statuses[0].path.join("docs");
                    actions = actions
                        .child(Button::new("docs-open").outline().small().label(t("docs.open_docs")).on_click(move |_, _, cx| cx.open_with_system(&docs)));
                }
                body = body.child(actions.child(setup(t("docs.configure"), true, false)));
            }
        }
        v_flex()
            .border_1()
            .border_color(border)
            .rounded(cx.theme().radius_lg)
            .text_sm()
            .child(header)
            .child(body)
            .into_any_element()
    }

    /// The setup window: which repositories the mode applies to and whether commits are checked. What the window
    /// shows about the repositories is gathered first, off the window's thread.
    pub(crate) fn open_docs_setup(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project(id).filter(|project| project.exists()).cloned() else {
            return;
        };
        let folder = project.path().to_path_buf();
        let name = project.folder().to_string();
        let shared = self.projects_in(&folder).len() > 1;
        cx.spawn_in(window, async move |this, cx| {
            let (config, repos) = {
                let folder = folder.clone();
                cx.background_spawn(async move {
                    let repos: Vec<RepoChoice> = docmode::repositories(&folder)
                        .into_iter()
                        .map(|relative| {
                            let path = if relative == "." { folder.clone() } else { folder.join(&relative) };
                            RepoChoice { taken: docmode::precommit_taken(&path), hooks_off: docmode::hooks_disabled(&path), relative }
                        })
                        .collect();
                    (docmode::config(&folder), repos)
                })
                .await
            };
            let _ = this.update_in(cx, |_, window, cx| {
                if repos.is_empty() {
                    window.push_notification(t("docs.need_git"), cx);
                    return;
                }
                open_setup(cx.entity().downgrade(), SetupInput { folder, name, shared, config, repos }, window, cx);
            });
        })
        .detach();
    }

    /// The setup window saved the setting.
    fn docs_saved(&mut self, folder: &Path, was: bool, now: bool, changed: bool, window: &mut Window, cx: &mut Context<Self>) {
        if changed && (was || now) {
            self.restart_for_docs(folder, cx);
        }
        if was && !now {
            window.push_notification(t("docs.switched_off"), cx);
        }
        self.docs.views.remove(folder);
        self.forget_docs(cx);
        cx.notify();
    }

    fn open_docs_create(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project(id).cloned() else {
            return;
        };
        let workspace = cx.entity().downgrade();
        let id = id.to_string();
        let title = tr!("docs.create_title", name = project.folder());
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (workspace, id) = (workspace.clone(), id.clone());
            alert
                .title(SharedString::from(title.clone()))
                .description(t("docs.create_body"))
                .show_cancel(true)
                .cancel_text(t("common.cancel"))
                .ok_text(t("docs.create_ok"))
                .on_ok(move |_, window, cx| {
                    let _ = workspace.update(cx, |this, cx| this.create_docs(&id, window, cx));
                    true
                })
        });
    }

    /// Keep a copy of the READMEs that will be rewritten, then ask the session to write the documentation.
    fn create_docs(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project(id).cloned() else {
            return;
        };
        let folder = project.path().to_path_buf();
        if let Err(error) = back_up_readmes(&folder, &docmode::config(&folder).repos) {
            window.push_notification(tr!("docs.backup_failed", error = error), cx);
            return;
        }
        self.ask_session(id, t("docs.prompt_create").to_string(), window, cx);
    }

    fn open_docs_skips(&mut self, folder: &Path, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut skips = docmode::skips(folder);
        skips.reverse();
        let title: SharedString = tr!("docs.skips_title", name = name).into();
        window.open_sheet(cx, move |sheet, _, cx| {
            let theme = cx.theme();
            let (muted, border, mono) = (theme.muted_foreground, theme.border, theme.mono_font_family.clone());
            let rows = skips.iter().map(|skip| {
                let from = if skip.sub.is_empty() { when(skip.at) } else { format!("{} · {}", when(skip.at), skip.sub) };
                v_flex()
                    .gap_0p5()
                    .pb_2p5()
                    .border_b_1()
                    .border_color(border)
                    .child(div().text_xs().text_color(muted).child(SharedString::from(from)))
                    .child(div().font_family(mono.clone()).text_xs().child(SharedString::from(skip.files.join(", "))))
                    .child(div().text_sm().child(SharedString::from(skip.reason.clone())))
            });
            sheet.title(title.clone()).size(px(480.)).child(
                v_flex().px_1().gap_3().children(rows).child(
                    div().text_xs().text_color(muted).child(SharedString::from(tr!("docs.skips_kept", count = docmode::SKIPS_KEPT))),
                ),
            )
        });
    }

    /// For checking without clicks (`PULT_DO`): `docs-setup:<key>`, `docs-create:<key>`, `docs-skips:<key>`.
    pub(crate) fn docs_script(&mut self, command: &str, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match command {
            "docs-setup" => self.open_docs_setup(id, window, cx),
            "docs-create" => self.open_docs_create(id, window, cx),
            "docs-skips" => {
                if let Some(project) = self.project(id).cloned() {
                    self.open_docs_skips(project.path(), project.folder(), window, cx);
                }
            }
            _ => {}
        }
    }
}

/// `.pult/backups/README-<repository>-<time>.md` for every chosen repository that has a README.
fn back_up_readmes(folder: &Path, repos: &[String]) -> Result<(), String> {
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|time| time.as_secs()).unwrap_or_default();
    for relative in repos {
        let repo = if relative == "." { folder.to_path_buf() } else { folder.join(relative) };
        let readme = repo.join("README.md");
        if !readme.is_file() {
            continue;
        }
        let backups = folder.join(crate::sync::DOT_PULT).join("backups");
        std::fs::create_dir_all(&backups).map_err(|error| error.to_string())?;
        let name = if relative == "." { "root".to_string() } else { relative.replace('/', "-") };
        std::fs::copy(&readme, backups.join(format!("README-{name}-{at}.md"))).map_err(|error| error.to_string())?;
    }
    Ok(())
}

// ───────────────────────────── the setup window ─────────────────────────────

#[derive(Clone)]
struct RepoChoice {
    relative: String,
    taken: Option<HookTaken>,
    /// The repository's Claude Code settings switch all hooks off.
    hooks_off: bool,
}

struct SetupInput {
    folder: PathBuf,
    name: String,
    shared: bool,
    config: Config,
    repos: Vec<RepoChoice>,
}

struct DocsSetup {
    workspace: WeakEntity<Workspace>,
    input: SetupInput,
    selected: BTreeSet<String>,
    precommit: bool,
    filter: Entity<InputState>,
    saving: bool,
    error: Option<String>,
}

impl DocsSetup {
    fn label(&self, relative: &str) -> String {
        if relative == "." { self.input.name.clone() } else { relative.to_string() }
    }

    fn save(&mut self, enabled: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.saving = true;
        self.error = None;
        let before = self.input.config.clone();
        let wanted = if enabled {
            Config { enabled: true, repos: self.selected.iter().cloned().collect(), precommit: self.precommit }
        } else {
            Config { enabled: false, ..before.clone() }
        };
        let (folder, data) = (self.input.folder.clone(), crate::sync::Paths::real().app);
        let exe = std::env::current_exe().unwrap_or_else(|_| crate::sync::hook_exe());
        cx.spawn_in(window, async move |this, cx| {
            let result = {
                let (folder, wanted) = (folder.clone(), wanted.clone());
                cx.background_spawn(async move { docmode::apply(&data, &folder, &wanted, &exe) }).await
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        window.close_dialog(cx);
                        // The commit check alone doesn't concern running sessions.
                        let changed = before.enabled != wanted.enabled || before.repos != wanted.repos;
                        let _ = this
                            .workspace
                            .update(cx, |workspace, cx| workspace.docs_saved(&folder, before.enabled, wanted.enabled, changed, window, cx));
                    }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for DocsSetup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, border, danger, warning) = (theme.muted_foreground, theme.border, theme.danger, theme.warning);
        let radius = theme.radius;
        let was = self.input.config.enabled;
        let many = self.input.repos.len() > 8;
        let needle = self.filter.read(cx).value().trim().to_lowercase();
        let visible: Vec<&RepoChoice> =
            self.input.repos.iter().filter(|repo| self.label(&repo.relative).to_lowercase().contains(&needle)).collect();
        let rows: Vec<AnyElement> = visible
            .iter()
            .enumerate()
            .map(|(index, repo)| {
                let relative = repo.relative.clone();
                Checkbox::new(("docs-choice", index))
                    .checked(self.selected.contains(&relative))
                    .label(self.label(&relative))
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if *checked {
                            this.selected.insert(relative.clone());
                        } else {
                            this.selected.remove(&relative);
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();

        let chosen: Vec<&RepoChoice> = self.input.repos.iter().filter(|repo| self.selected.contains(&repo.relative)).collect();
        let hooks_off: Vec<String> = chosen.iter().filter(|repo| repo.hooks_off).map(|repo| self.label(&repo.relative)).collect();
        let taken: Vec<String> = chosen.iter().filter(|repo| repo.taken.is_some()).map(|repo| self.label(&repo.relative)).collect();
        // Every chosen repository has hooks of its own: there is nothing the check could be put into.
        let no_precommit = !chosen.is_empty() && taken.len() == chosen.len();
        let command = docmode::precommit_command(&std::env::current_exe().unwrap_or_else(|_| crate::sync::hook_exe()));

        v_flex()
            .gap_3()
            .text_sm()
            .child(div().text_color(muted).child(t("docs.setup_body")))
            .when(self.input.shared, |this| {
                this.child(div().text_xs().text_color(muted).child(SharedString::from(tr!("docs.shared_by_subprojects", name = self.input.name))))
            })
            .when(many, |this| this.child(Input::new(&self.filter)))
            .child(
                v_flex()
                    .gap_2()
                    .max_h(rems(11.))
                    .overflow_y_scrollbar()
                    .when(rows.is_empty(), |this| {
                        this.child(div().text_color(muted).child(SharedString::from(tr!("docs.filter_empty", filter = needle))))
                    })
                    .children(rows),
            )
            .when(many, |this| {
                this.child(div().text_xs().text_color(muted).child(SharedString::from(tr!(
                    "docs.chosen",
                    count = self.selected.len(),
                    total = self.input.repos.len()
                ))))
            })
            .when(!hooks_off.is_empty(), |this| {
                this.child(
                    div()
                        .p_2()
                        .border_1()
                        .border_color(warning)
                        .rounded(radius)
                        .text_xs()
                        .child(SharedString::from(tr!("docs.hooks_off", repos = hooks_off.join(", ")))),
                )
            })
            .child(div().h(px(1.)).bg(border))
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        Checkbox::new("docs-precommit")
                            .checked(self.precommit && !no_precommit)
                            .disabled(no_precommit)
                            .label(t("docs.precommit"))
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.precommit = *checked;
                                cx.notify();
                            })),
                    )
                    .child(div().pl_6().text_xs().text_color(muted).child(t("docs.precommit_hint"))),
            )
            .when(!taken.is_empty(), |this| {
                this.child(
                    v_flex()
                        .items_start()
                        .gap_1()
                        .child(div().text_xs().text_color(muted).child(SharedString::from(tr!("docs.precommit_taken", repos = taken.join(", ")))))
                        .child(Button::new("docs-copy-hook").outline().xsmall().label(t("docs.copy_command")).on_click(move |_, window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                            window.push_notification(t("docs.command_copied"), cx);
                        })),
                )
            })
            .when(!was, |this| this.child(div().text_xs().text_color(muted).child(t("docs.setup_files"))))
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_xs().text_color(danger).child(SharedString::from(tr!("docs.save_failed", error = error))))
            })
            .child(
                h_flex()
                    .gap_2()
                    .when(was, |this| {
                        this.child(Button::new("docs-off").outline().label(t("docs.switch_off")).disabled(self.saving).on_click(
                            cx.listener(|this, _, window, cx| this.save(false, window, cx)),
                        ))
                    })
                    .child(div().flex_1())
                    .child(div().flex_none().child(DialogClose::new().child(Button::new("docs-cancel").outline().label(t("common.cancel")))))
                    .child(
                        Button::new("docs-save")
                            .primary()
                            .label(if was { t("docs.save") } else { t("docs.switch_on") })
                            .disabled(self.selected.is_empty() || self.saving)
                            .loading(self.saving)
                            .on_click(cx.listener(|this, _, window, cx| this.save(true, window, cx))),
                    ),
            )
    }
}

fn open_setup(workspace: WeakEntity<Workspace>, input: SetupInput, window: &mut Window, cx: &mut Context<Workspace>) {
    let filter = cx.new(|cx| InputState::new(window, cx).placeholder(t("docs.filter")));
    let selected: BTreeSet<String> = if input.config.enabled {
        input.config.repos.iter().filter(|chosen| input.repos.iter().any(|repo| &repo.relative == *chosen)).cloned().collect()
    } else if input.repos.len() == 1 {
        // The only repository there is. With several, nothing is chosen: files go only where the person says.
        input.repos.iter().map(|repo| repo.relative.clone()).collect()
    } else {
        BTreeSet::new()
    };
    let title: SharedString = tr!("docs.setup_title", name = input.name).into();
    let precommit = input.config.precommit;
    let view = cx.new(|cx| {
        cx.observe(&filter, |_, _, cx| cx.notify()).detach();
        DocsSetup { workspace, input, selected, precommit, filter: filter.clone(), saving: false, error: None }
    });
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.w(px(460.)).close_button(false).child(
            v_flex()
                .gap_3()
                .on_action(|_: &InputEscape, window, cx| window.close_dialog(cx))
                .child(div().text_base().font_semibold().child(title.clone()))
                .child(view.clone()),
        )
    });
}
