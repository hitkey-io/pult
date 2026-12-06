//! Documentation mode in the window: the "Documentation" card of the open session, the window that switches the mode
//! on for one repository, the list of reasons given instead of documentation, and what Settings → Documentation
//! reads. The work itself is in `docmode.rs`.

use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    dialog::DialogClose,
    h_flex,
    input::Escape as InputEscape,
    menu::{DropdownMenu as _, PopupMenuItem},
    notification::Notification,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::{
    AnyElement, AppContext as _, ClipboardItem, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render, SharedString,
    Styled as _, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::assets::IconName as AssetIcon;

use super::{Activity, Workspace};
use crate::docmode::{self, Broken, HookTaken, RepoStatus, Scan};
use crate::docs_standard::{self as standard, Fault, SettingsError};
use crate::i18n::{count, t};
use crate::projects::Project;

/// How often the card of the session on screen is looked at again (it runs git).
const REFRESH: Duration = Duration::from_secs(4);
const FILES_SHOWN: usize = 3;

/// What the card of one session shows.
#[derive(Clone, Default)]
struct SessionDocs {
    /// The working copy the session's folder is in.
    own: Option<RepoStatus>,
    /// The working copies it changed, most changed first (its own one not repeated).
    changed: Vec<RepoStatus>,
    /// The transcript read so far.
    scan: Scan,
}

#[derive(Default)]
pub(crate) struct DocsState {
    sessions: HashMap<String, SessionDocs>,
    loading: bool,
    loaded: Option<(String, Instant)>,
    /// Sessions whose group of repositories without the mode is open.
    expanded: BTreeSet<String>,
    /// Working copies added to a session's card by hand ("Add repository…").
    added: HashMap<String, Vec<PathBuf>>,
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

/// Where a working copy lies, for people: from the main folder when it is inside it, else from the home folder.
pub(crate) fn place(root: &Path, top: &Path) -> String {
    match top.strip_prefix(root) {
        Ok(rest) if !rest.as_os_str().is_empty() => rest.display().to_string(),
        _ => crate::projects::display_path(top),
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

/// The working copy a session's folder is in, and where its transcript is (both off the window's thread).
fn session_place(folder: &Path, session: &str) -> (Option<PathBuf>, Option<PathBuf>) {
    let transcript = crate::sessions::transcript_path(folder, session);
    let cwd = transcript.as_deref().and_then(crate::code::last_cwd).filter(|cwd| cwd.is_dir()).unwrap_or_else(|| folder.to_path_buf());
    (docmode::top_of(&cwd), transcript)
}

impl Workspace {
    /// Look at the open session's card again, off the window's thread, if the card is visible and it is time.
    pub(crate) fn refresh_docs(&mut self, cx: &mut Context<Self>) {
        if !self.info_open || self.docs.loading {
            return;
        }
        let Some(project) = self.current().filter(|project| project.exists()).cloned() else {
            return;
        };
        let Some(session) = project.session().map(str::to_string) else {
            return;
        };
        if self.docs.loaded.as_ref().is_some_and(|(seen, at)| *seen == session && at.elapsed() < REFRESH) {
            return;
        }
        self.docs.loading = true;
        let mut scan = self.docs.sessions.get(&session).map(|docs| docs.scan.clone()).unwrap_or_default();
        let added = self.docs.added.get(&session).cloned().unwrap_or_default();
        let data = crate::sync::Paths::real().app;
        let folder = project.path().to_path_buf();
        cx.spawn(async move |this, cx| {
            let (docs, session) = cx
                .background_spawn(async move {
                    let (own_top, transcript) = session_place(&folder, &session);
                    if let Some(transcript) = &transcript {
                        scan.update(transcript);
                    }
                    let registry = docmode::registry(&data);
                    let own = own_top.as_deref().map(|top| docmode::repo_status(&data, &registry, top));
                    let mut tops: Vec<PathBuf> = scan.tops();
                    for top in added {
                        if !tops.contains(&top) {
                            tops.push(top);
                        }
                    }
                    let changed = tops
                        .into_iter()
                        .filter(|top| Some(top) != own_top.as_ref())
                        .map(|top| docmode::repo_status(&data, &registry, &top))
                        .collect();
                    (SessionDocs { own, changed, scan }, session)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.docs.loading = false;
                this.docs.loaded = Some((session.clone(), Instant::now()));
                this.docs.sessions.insert(session, docs);
                cx.notify();
            });
        })
        .detach();
    }

    fn forget_docs(&mut self, cx: &mut Context<Self>) {
        self.docs.loaded = None;
        self.refresh_docs(cx);
    }

    /// Once at launch, off the window's thread: 0.4.0's per-project settings go into the list, repositories in the
    /// projects get known (an entry from another computer finds its copy here), commit hooks of repositories switched
    /// off elsewhere go.
    pub(crate) fn ensure_docs_hooks(&self, cx: &mut Context<Self>) {
        let folders: Vec<PathBuf> = self.projects.iter().map(|project| project.path().to_path_buf()).collect::<BTreeSet<_>>().into_iter().collect();
        let data = crate::sync::Paths::real().app;
        let exe = std::env::current_exe().unwrap_or_else(|_| crate::sync::hook_exe());
        cx.background_spawn(async move {
            docmode::migrate(&data, &folders);
            docmode::discover(&data, &folders);
            docmode::ensure_precommit(&data, &exe);
        })
        .detach();
    }

    /// Why a request about the documentation can't be sent into this project's session now.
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
        let (muted, border, info, success) = (theme.muted_foreground, theme.border, theme.info, theme.success);
        let docs = project.session().and_then(|session| self.docs.sessions.get(session)).filter(|_| project.exists());
        let rows: Vec<&RepoStatus> = docs.map(|docs| docs.own.iter().chain(docs.changed.iter()).collect()).unwrap_or_default();
        let state = if rows.iter().any(|row| row.writing) {
            Some((t("docs.state_writing"), info))
        } else if rows.iter().any(|row| row.on && (!row.debt.is_empty() || !row.faults.is_empty())) {
            Some((t("docs.state_owed"), info))
        } else if rows.iter().any(|row| row.on && !row.waiting_pull && row.broken.is_none()) {
            Some((t("docs.state_done"), success))
        } else {
            None
        };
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
            })
            .when(project.session().is_some(), |this| {
                let (workspace, id) = (cx.entity().downgrade(), project.id().to_string());
                this.child(
                    Button::new("docs-add")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Plus)
                        .tooltip(t("docs.add_repository"))
                        .on_click(move |_, window, cx| {
                            let _ = workspace.update(cx, |this, cx| this.add_docs_repository(&id, window, cx));
                        }),
                )
            });

        let mut body = v_flex().p_2().gap_1().items_start();
        match docs {
            None if project.session().is_none() => body = body.child(div().text_color(muted).child(t("docs.ask_no_session"))),
            None => {
                body = body.child(h_flex().gap_2().child(Spinner::new().xsmall().color(muted)).child(div().text_color(muted).child(t("docs.looking"))))
            }
            Some(docs) => {
                // The session's own repository first, then the ones it changed; those under the mode stand as rows,
                // the rest fold into one group: they are there to be switched on, not read.
                let all: Vec<(bool, &RepoStatus)> =
                    docs.own.iter().map(|row| (true, row)).chain(docs.changed.iter().map(|row| (false, row))).collect();
                let (on, off): (Vec<_>, Vec<_>) = all.into_iter().partition(|(_, row)| row.on);
                for (index, (own, row)) in on.iter().enumerate() {
                    body = body.child(self.render_repo_row(project, row, *own, index, cx));
                }
                if !off.is_empty() {
                    let session = project.session().unwrap_or_default().to_string();
                    let open = self.docs.expanded.contains(&session);
                    let workspace = cx.entity().downgrade();
                    body = body.child(
                        h_flex().w_full().when(!on.is_empty(), |this| this.pt_1().border_t_1().border_color(border)).child(
                            Button::new("docs-off-group")
                                .ghost()
                                .small()
                                .icon(if open { IconName::ChevronDown } else { IconName::ChevronRight })
                                .label(SharedString::from(tr!("docs.without_mode", count = off.len())))
                                .on_click(move |_, _, cx| {
                                    let _ = workspace.update(cx, |this, cx| {
                                        if !this.docs.expanded.remove(&session) {
                                            this.docs.expanded.insert(session.clone());
                                        }
                                        cx.notify();
                                    });
                                }),
                        ),
                    );
                    if open {
                        for (index, (own, row)) in off.iter().enumerate() {
                            body = body.child(self.render_off_row(project, row, *own, on.len() + index, cx));
                        }
                    }
                }
                if docs.own.is_none() && docs.changed.is_empty() {
                    body = body.child(div().text_color(muted).child(t("docs.nothing_changed")));
                }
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

    /// A working copy without the mode, in the folded group: its name and place, and a quiet "Switch on…".
    fn render_off_row(&self, project: &Project, row: &RepoStatus, own: bool, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, mono) = (theme.muted_foreground, theme.mono_font_family.clone());
        let (workspace, id, top) = (cx.entity().downgrade(), project.id().to_string(), row.path.clone());
        let remote = self.elsewhere(project).is_some();
        h_flex()
            .w_full()
            .gap_2()
            .py_1()
            .pl_5()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .min_w_0()
                            .child(div().min_w_0().truncate().child(SharedString::from(row.name.clone())))
                            .when(own, |this| this.child(div().flex_none().text_xs().text_color(muted).child(t("docs.session_folder")))),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(mono)
                            .text_xs()
                            .text_color(muted)
                            .child(SharedString::from(place(self.store.root(), &row.path))),
                    ),
            )
            .child(
                Button::new(("docs-on", index)).ghost().xsmall().label(t("docs.enable")).disabled(remote).on_click(move |_, window, cx| {
                    let _ = workspace.update(cx, |this, cx| this.open_docs_enable(&id, top.clone(), window, cx));
                }),
            )
            .into_any_element()
    }

    /// One working copy under the mode in the card: its name and place, its state, and what can be done.
    fn render_repo_row(&self, project: &Project, row: &RepoStatus, own: bool, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let menu = row.id.clone().filter(|_| row.on).map(|repo| self.render_row_menu(row, repo, index, cx));
        let theme = cx.theme();
        let (muted, border, mono, danger, info, success) =
            (theme.muted_foreground, theme.border, theme.mono_font_family.clone(), theme.danger, theme.info, theme.success);
        let workspace = cx.entity().downgrade();
        let id = project.id().to_string();
        let (state, color) = if row.waiting_pull {
            (t("docs.row_waiting_pull").to_string(), muted)
        } else if row.broken.is_some() {
            (t("docs.state_broken").to_string(), danger)
        } else if row.writing {
            (t("docs.state_writing").to_string(), info)
        } else if !row.debt.is_empty() {
            (tr!("docs.row_owed", count = row.debt.len()), info)
        } else if !row.faults.is_empty() {
            (count(row.faults.len() as u64, "docs.faults"), info)
        } else if row.busy {
            (t("docs.row_after_answer").to_string(), muted)
        } else {
            (t("docs.state_done").to_string(), success)
        };
        let mut block = v_flex()
            .w_full()
            .gap_0p5()
            .py_1p5()
            .when(index > 0, |this| this.border_t_1().border_color(border))
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_1p5()
                            .min_w_0()
                            .child(div().min_w_0().truncate().child(SharedString::from(row.name.clone())))
                            .when(own, |this| this.child(div().flex_none().text_xs().text_color(muted).child(t("docs.session_folder")))),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_1()
                            .child(div().text_xs().text_color(color).child(SharedString::from(state)))
                            .children(menu),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .truncate()
                    .font_family(mono.clone())
                    .text_xs()
                    .text_color(muted)
                    .child(SharedString::from(place(self.store.root(), &row.path))),
            );
        let note = |text: String, color| div().text_xs().text_color(color).child(SharedString::from(text));

        if row.waiting_pull {
            return block.child(note(t("docs.waiting_pull").to_string(), muted)).into_any_element();
        }
        if let Some(broken) = &row.broken {
            let text = match broken {
                Broken::Settings(SettingsError::Syntax(line)) => tr!("docs.broken_settings", line = line),
                Broken::Settings(SettingsError::Newer(version)) => tr!("docs.broken_newer", version = version, ours = standard::VERSION),
                Broken::Git(error) => tr!("docs.broken_git", error = error.lines().next().unwrap_or_default()),
            };
            block = block.child(note(text, danger));
            let action = match broken {
                Broken::Settings(SettingsError::Newer(_)) => Button::new(("docs-update", index))
                    .outline()
                    .small()
                    .label(t("docs.check_updates"))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(crate::actions::CheckForUpdates), cx)),
                Broken::Settings(_) => {
                    let file = row.path.join(standard::SETTINGS_FILE);
                    Button::new(("docs-open-settings", index)).outline().small().label(t("docs.open_file")).on_click(move |_, _, cx| cx.open_with_system(&file))
                }
                Broken::Git(_) => {
                    let workspace = workspace.clone();
                    Button::new(("docs-retry", index)).outline().small().label(t("docs.retry")).on_click(move |_, _, cx| {
                        let _ = workspace.update(cx, |this, cx| this.forget_docs(cx));
                    })
                }
            };
            return block.child(div().pt_1().child(action)).into_any_element();
        }
        if row.writing {
            block = block.child(
                h_flex().gap_2().child(Spinner::new().xsmall().color(muted)).child(div().text_xs().child(t("docs.writing"))),
            );
        } else if !row.debt.is_empty() {
            for file in row.debt.iter().take(FILES_SHOWN) {
                block = block.child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap_1()
                        .child(div().min_w_0().truncate().font_family(mono.clone()).text_xs().child(SharedString::from(short_path(file))))
                        .when(row.unattributed.contains(file), |this| {
                            this.child(
                                div()
                                    .flex_none()
                                    .px_1()
                                    .rounded(cx.theme().radius)
                                    .border_1()
                                    .border_color(border)
                                    .text_xs()
                                    .text_color(muted)
                                    .child(t("docs.not_this_session")),
                            )
                        }),
                );
            }
            if row.debt.len() > FILES_SHOWN {
                block = block.child(note(tr!("docs.more_files", count = row.debt.len() - FILES_SHOWN), muted));
            }
        }
        if !row.writing && !row.faults.is_empty() {
            for (file, fault) in row.faults.iter().take(FILES_SHOWN) {
                block = block.child(note(format!("{} — {}", short_path(file), fault_text(fault)), theme.foreground));
            }
            if row.faults.len() > FILES_SHOWN {
                block = block.child(note(tr!("docs.more_files", count = row.faults.len() - FILES_SHOWN), muted));
            }
        }
        let owed = !row.writing && (!row.debt.is_empty() || !row.faults.is_empty());
        let refused = self.cannot_ask(project);
        if owed && let Some(reason) = refused {
            block = block.child(note(reason.to_string(), muted));
        }
        let mut actions = h_flex().flex_wrap().gap_2().pt_1();
        let mut any = false;
        if owed {
            let (workspace, id, top) = (workspace.clone(), id.clone(), row.path.clone());
            actions = actions.child(Button::new(("docs-document", index)).outline().small().label(t("docs.document")).disabled(refused.is_some()).on_click(
                move |_, window, cx| {
                    let text = tr!("docs.prompt_document", path = top.display());
                    let _ = workspace.update(cx, |this, cx| this.ask_session(&id, text, window, cx));
                },
            ));
            any = true;
        } else if !row.has_pages && !row.writing && !row.busy {
            let (workspace, id, top) = (workspace.clone(), id.clone(), row.path.clone());
            actions = actions.child(Button::new(("docs-create", index)).outline().small().label(t("docs.create")).disabled(refused.is_some()).on_click(
                move |_, window, cx| {
                    let _ = workspace.update(cx, |this, cx| this.open_docs_create(&id, top.clone(), window, cx));
                },
            ));
            any = true;
        }
        if row.skips > 0
            && let Some(repo) = row.id.clone()
        {
            let (workspace, name) = (workspace.clone(), row.name.clone());
            actions = actions.child(Button::new(("docs-skips", index)).ghost().small().label(SharedString::from(tr!("docs.skips", count = row.skips))).on_click(
                move |_, window, cx| {
                    let _ = workspace.update(cx, |this, cx| this.open_docs_skips(&repo, &name, window, cx));
                },
            ));
            any = true;
        }
        if any {
            block = block.child(actions);
        }
        block.into_any_element()
    }

    /// The "…" menu of a repository under the mode: the commit check here, and switching the mode off.
    fn render_row_menu(&self, row: &RepoStatus, repo: String, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let workspace = cx.entity().downgrade();
        let (checked, name) = (row.commit_check, row.name.clone());
        Button::new(("docs-row-menu", index))
            .ghost()
            .xsmall()
            .icon(IconName::Ellipsis)
            .dropdown_menu(move |menu, _, _| {
                let (check, off, repo_check, repo_off, name) = (workspace.clone(), workspace.clone(), repo.clone(), repo.clone(), name.clone());
                menu.item(PopupMenuItem::new(t("docs.precommit")).checked(checked).on_click(move |_, window, cx| {
                    let _ = check.update(cx, |this, cx| this.docs_commit_check(&repo_check, !checked, window, cx));
                }))
                .separator()
                .item(PopupMenuItem::new(t("docs.switch_off")).on_click(move |_, window, cx| {
                    let (off, repo, name) = (off.clone(), repo_off.clone(), name.clone());
                    let title = tr!("docs.off_title", name = name);
                    window.open_alert_dialog(cx, move |alert, _, _| {
                        let (off, repo, name) = (off.clone(), repo.clone(), name.clone());
                        alert
                            .title(SharedString::from(title.clone()))
                            .description(t("docs.off_body"))
                            .show_cancel(true)
                            .cancel_text(t("common.cancel"))
                            .ok_text(t("docs.off_ok"))
                            .on_ok(move |_, window, cx| {
                                let _ = off.update(cx, |this, cx| this.docs_switch_off(&repo, &name, window, cx));
                                true
                            })
                    });
                }))
            })
            .into_any_element()
    }

    /// "Add repository…": any folder in git goes on the card of this session; one not under the mode yet opens the
    /// window that switches it on.
    pub(crate) fn add_docs_repository(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.project(id).and_then(|project| project.session()).map(str::to_string) else {
            return;
        };
        let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(t("common.choose").into()) });
        let id = id.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = paths.await else { return };
            let Some(path) = paths.pop() else { return };
            let data = crate::sync::Paths::real().app;
            let found = cx
                .background_spawn(async move {
                    let top = docmode::top_of(&path)?;
                    let on = docmode::id_of(&data, &top).is_some_and(|repo| docmode::registry(&data).is_on(&repo));
                    Some((top, on))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some((top, on)) = found else {
                    window.push_notification(t("docs.not_a_repository"), cx);
                    return;
                };
                let added = this.docs.added.entry(session).or_default();
                if !added.contains(&top) {
                    added.push(top.clone());
                }
                this.forget_docs(cx);
                if !on {
                    this.open_docs_enable(&id, top, window, cx);
                }
            });
        })
        .detach();
    }

    /// The window that switches the mode on for one repository. What it says about the repository is gathered first,
    /// off the window's thread.
    pub(crate) fn open_docs_enable(&mut self, _id: &str, top: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.store.root().to_path_buf();
        cx.spawn_in(window, async move |this, cx| {
            let input = {
                let top = top.clone();
                cx.background_spawn(async move {
                    EnableInput {
                        name: docmode::repo_name(&top),
                        place: place(&root, &top),
                        taken: docmode::precommit_taken(&top),
                        hooks_off: docmode::hooks_disabled(&top),
                        old_docs: docmode::docs_without_settings(&top),
                        top,
                    }
                })
                .await
            };
            let _ = this.update_in(cx, |_, window, cx| open_enable(cx.entity().downgrade(), input, window, cx));
        })
        .detach();
    }

    /// The window switched the mode on.
    fn docs_enabled(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        window.push_notification(Notification::info(tr!("docs.switched_on", name = name)), cx);
        crate::sync::share_projects_now();
        self.forget_docs(cx);
        cx.notify();
    }

    /// "Turn off documentation mode…" in a row's menu, confirmed.
    pub(crate) fn docs_switch_off(&mut self, id: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let data = crate::sync::Paths::real().app;
        let exe = std::env::current_exe().unwrap_or_else(|_| crate::sync::hook_exe());
        match docmode::switch_off(&data, id, &exe) {
            Ok(()) => window.push_notification(Notification::info(tr!("docs.switched_off", name = name)), cx),
            Err(error) => window.push_notification(tr!("docs.save_failed", error = error), cx),
        }
        crate::sync::share_projects_now();
        self.forget_docs(cx);
        cx.notify();
    }

    /// "Check before a commit" in a row's menu: the commit check of a repository on this computer.
    pub(crate) fn docs_commit_check(&mut self, id: &str, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let data = crate::sync::Paths::real().app;
        let exe = std::env::current_exe().unwrap_or_else(|_| crate::sync::hook_exe());
        if let Err(error) = docmode::set_commit_check(&data, id, on, &exe) {
            window.push_notification(tr!("docs.save_failed", error = error), cx);
        }
        self.forget_docs(cx);
        cx.notify();
    }

    fn open_docs_create(&mut self, id: &str, top: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = cx.entity().downgrade();
        let id = id.to_string();
        let title = tr!("docs.create_title", name = docmode::repo_name(&top));
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (workspace, id, top) = (workspace.clone(), id.clone(), top.clone());
            alert
                .title(SharedString::from(title.clone()))
                .description(t("docs.create_body"))
                .show_cancel(true)
                .cancel_text(t("common.cancel"))
                .ok_text(t("docs.create_ok"))
                .on_ok(move |_, window, cx| {
                    let _ = workspace.update(cx, |this, cx| this.create_docs(&id, &top, window, cx));
                    true
                })
        });
    }

    /// Keep a copy of the README that will be rewritten, then ask the session to write the documentation.
    fn create_docs(&mut self, id: &str, top: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(folder) = self.project(id).map(|project| project.path().to_path_buf()) else {
            return;
        };
        if let Err(error) = back_up_readme(&folder, top) {
            window.push_notification(tr!("docs.backup_failed", error = error), cx);
            return;
        }
        self.ask_session(id, tr!("docs.prompt_create", path = top.display()), window, cx);
    }

    fn open_docs_skips(&mut self, repo: &str, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let skips = docmode::skips(&crate::sync::Paths::real().app, repo);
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

    /// For checking without clicks (`PULT_DO`): `docs-enable:<project>:<folder>`, `docs-add:<project>`.
    pub(crate) fn docs_script(&mut self, parts: &[&str], window: &mut Window, cx: &mut Context<Self>) {
        match parts {
            ["docs-enable", id, folder] => {
                if let Some(top) = docmode::top_of(Path::new(folder)) {
                    self.open_docs_enable(id, top, window, cx);
                }
            }
            ["docs-add", id] => self.add_docs_repository(id, window, cx),
            _ => {}
        }
    }
}

/// `.pult/backups/README-<repository>-<time>.md` of the project, if the repository has a README.
fn back_up_readme(folder: &Path, top: &Path) -> Result<(), String> {
    let readme = top.join("README.md");
    if !readme.is_file() {
        return Ok(());
    }
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|time| time.as_secs()).unwrap_or_default();
    let backups = folder.join(crate::sync::DOT_PULT).join("backups");
    std::fs::create_dir_all(&backups).map_err(|error| error.to_string())?;
    crate::sync::exclude_from_git(folder);
    std::fs::copy(&readme, backups.join(format!("README-{}-{at}.md", docmode::repo_name(top)))).map_err(|error| error.to_string())?;
    Ok(())
}

// ───────────────────────────── switching on ─────────────────────────────

struct EnableInput {
    top: PathBuf,
    name: String,
    place: String,
    taken: Option<HookTaken>,
    /// The repository's Claude Code settings switch all hooks off.
    hooks_off: bool,
    /// `docs/` has pages written before the mode.
    old_docs: bool,
}

struct DocsEnable {
    workspace: WeakEntity<Workspace>,
    input: EnableInput,
    precommit: bool,
    saving: bool,
    error: Option<String>,
}

impl DocsEnable {
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.saving = true;
        self.error = None;
        let (top, precommit) = (self.input.top.clone(), self.precommit && self.input.taken.is_none());
        let data = crate::sync::Paths::real().app;
        let exe = std::env::current_exe().unwrap_or_else(|_| crate::sync::hook_exe());
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_spawn(async move { docmode::switch_on(&data, &top, precommit, &exe) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(_) => {
                        window.close_dialog(cx);
                        let name = this.input.name.clone();
                        let _ = this.workspace.update(cx, |workspace, cx| workspace.docs_enabled(&name, window, cx));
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

impl Render for DocsEnable {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, border, danger, warning, mono) = (theme.muted_foreground, theme.border, theme.danger, theme.warning, theme.mono_font_family.clone());
        let radius = theme.radius;
        let alert = |text: &'static str| div().p_2().border_1().border_color(warning).rounded(radius).text_xs().child(text);
        let taken = self.input.taken.is_some();
        let command = docmode::precommit_command(&std::env::current_exe().unwrap_or_else(|_| crate::sync::hook_exe()));
        v_flex()
            .gap_3()
            .text_sm()
            .child(div().mt(px(-8.)).font_family(mono).text_xs().text_color(muted).child(SharedString::from(self.input.place.clone())))
            .child(div().text_color(muted).child(t("docs.setup_body")))
            .when(self.input.old_docs, |this| this.child(alert(t("docs.old_docs"))))
            .when(self.input.hooks_off, |this| this.child(alert(t("docs.hooks_off"))))
            .child(div().h(px(1.)).bg(border))
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        Checkbox::new("docs-precommit")
                            .checked(self.precommit && !taken)
                            .disabled(taken)
                            .label(t("docs.precommit"))
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.precommit = *checked;
                                cx.notify();
                            })),
                    )
                    .child(div().pl_6().text_xs().text_color(muted).child(if taken { t("docs.precommit_taken") } else { t("docs.precommit_hint") })),
            )
            .when(taken, |this| {
                this.child(div().child(Button::new("docs-copy-hook").outline().xsmall().label(t("docs.copy_command")).on_click(move |_, window, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                    window.push_notification(t("docs.command_copied"), cx);
                })))
            })
            .child(div().text_xs().text_color(muted).child(t("docs.setup_files")))
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_xs().text_color(danger).child(SharedString::from(tr!("docs.save_failed", error = error))))
            })
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(div().flex_none().child(DialogClose::new().child(Button::new("docs-cancel").outline().label(t("common.cancel")))))
                    .child(
                        Button::new("docs-save")
                            .primary()
                            .label(t("docs.switch_on"))
                            .disabled(self.saving)
                            .loading(self.saving)
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            )
    }
}

fn open_enable(workspace: WeakEntity<Workspace>, input: EnableInput, window: &mut Window, cx: &mut Context<Workspace>) {
    let title: SharedString = tr!("docs.setup_title", name = input.name).into();
    let view: Entity<DocsEnable> = cx.new(|_| DocsEnable { workspace, input, precommit: false, saving: false, error: None });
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
