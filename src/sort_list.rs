//! The "No project" tab of the Sessions window: sessions that belong to no project, grouped by the folder they ran
//! in, and the service clutter as one row at the end. A decision is made for a whole folder — make it a project, put
//! its sessions among a project's previous ones, or delete them — or, inside the folder, for one session. The
//! sorting is `triage.rs`, the deleting `trash.rs`.

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::SystemTime,
};

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IndexPath, Sizable as _, StyledExt as _, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    checkbox::Checkbox,
    dialog::{DialogAction, DialogClose},
    h_flex,
    input::Escape as InputEscape,
    list::{ListDelegate, ListItem, ListState},
    menu::{DropdownMenu as _, PopupMenuItem},
    notification::Notification,
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Render, SharedString, Styled as _, Task, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_kit::assets::IconName as AssetIcon;

use crate::catalog::{self, Period, Said, Session, Speaker};
use crate::i18n::{count, t};
use crate::triage::{self, Group, Place, Sorted};
use crate::workspace::Workspace;

/// A project sessions can be put into: key, title, and its subprojects (key, title) when it is split.
#[derive(Clone, Debug)]
pub struct Target {
    pub key: Option<String>,
    pub title: String,
    pub folder: std::path::PathBuf,
    pub subs: Vec<(String, String)>,
}

/// One row of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    Group(usize),
    Junk,
    /// A session of the folder that is open: its index in the group.
    Session(usize),
}

/// Deleting or cleaning in progress.
pub struct Busy {
    pub label: &'static str,
    pub done: Arc<AtomicUsize>,
    pub total: usize,
}

pub struct SortList {
    workspace: WeakEntity<Workspace>,
    known: triage::Known,
    targets: Vec<Target>,
    sorted: Sorted,
    loading: bool,
    error: Option<String>,
    /// The folder open now (index into `sorted.groups`).
    inside: Option<usize>,
    query: String,
    sections: Vec<(SharedString, Vec<Item>)>,
    selected: Option<Item>,
    pressed: Option<usize>,
    pub busy: Option<Busy>,
}

impl SortList {
    pub fn new(workspace: WeakEntity<Workspace>, known: triage::Known, targets: Vec<Target>) -> Self {
        Self {
            workspace,
            known,
            targets,
            sorted: Sorted::default(),
            loading: true,
            error: None,
            inside: None,
            query: String::new(),
            sections: Vec::new(),
            selected: None,
            pressed: None,
            busy: None,
        }
    }

    pub fn waiting(&self) -> usize {
        self.sorted.waiting()
    }

    pub fn loading(&self) -> bool {
        self.loading
    }

    pub fn inside(&self) -> Option<&Group> {
        self.inside.and_then(|index| self.sorted.groups.get(index))
    }

    fn load(&mut self, scanned: Result<Vec<Session>, String>) {
        self.loading = false;
        match scanned {
            Ok(sessions) => {
                self.error = None;
                self.sorted = triage::sort(sessions, &self.known, SystemTime::now());
                // A project's own sessions are moved by the workspace; here they are simply not shown.
                self.sorted.attach.clear();
            }
            Err(error) => self.error = Some(error),
        }
        if self.inside.is_some_and(|index| index >= self.sorted.groups.len()) {
            self.inside = None;
        }
        self.refilter();
    }

    fn matches(&self, session: &Session) -> bool {
        if self.query.is_empty() {
            return true;
        }
        let text = [
            session.label().unwrap_or(""),
            session.last.as_ref().map_or("", |said| said.text.as_str()),
            &session.cwd.as_ref().map(|cwd| cwd.to_string_lossy().into_owned()).unwrap_or_default(),
        ]
        .join("\n")
        .to_lowercase();
        self.query.split_whitespace().all(|word| text.contains(&word.to_lowercase()))
    }

    fn refilter(&mut self) {
        let mut sections: Vec<(SharedString, Vec<Item>)> = Vec::new();
        match self.inside() {
            Some(group) => {
                let now = SystemTime::now();
                for (period, title) in [
                    (Period::Today, t("sessions_all.today")),
                    (Period::Yesterday, t("sessions_all.yesterday")),
                    (Period::Week, t("sessions_all.this_week")),
                    (Period::Earlier, t("sessions_all.earlier")),
                ] {
                    let items: Vec<Item> = group
                        .sessions
                        .iter()
                        .enumerate()
                        .filter(|(_, session)| catalog::period(session.modified, now) == period && self.matches(session))
                        .map(|(index, _)| Item::Session(index))
                        .collect();
                    sections.push((title.into(), items));
                }
            }
            None => {
                let groups: Vec<Item> = self
                    .sorted
                    .groups
                    .iter()
                    .enumerate()
                    .filter(|(_, group)| {
                        let name = group_title(group).to_lowercase();
                        self.query.split_whitespace().all(|word| name.contains(&word.to_lowercase()))
                            || group.sessions.iter().any(|session| self.matches(session))
                    })
                    .map(|(index, _)| Item::Group(index))
                    .collect();
                sections.push((t("triage.section_no_project").into(), groups));
                if !self.sorted.junk.is_empty() && self.query.is_empty() {
                    sections.push((t("triage.section_more").into(), vec![Item::Junk]));
                }
            }
        }
        sections.retain(|(_, items)| !items.is_empty());
        self.sections = sections;
        if self.selected.is_none_or(|selected| !self.sections.iter().any(|(_, items)| items.contains(&selected))) {
            self.selected = self.sections.first().and_then(|(_, items)| items.first().copied());
        }
    }

    pub fn selection_path(&self) -> Option<IndexPath> {
        let selected = self.selected?;
        self.sections.iter().enumerate().find_map(|(section, (_, items))| {
            items.iter().position(|item| *item == selected).map(|row| IndexPath::new(row).section(section))
        })
    }

    fn item_at(&self, ix: IndexPath) -> Option<Item> {
        self.sections.get(ix.section).and_then(|(_, items)| items.get(ix.row)).copied()
    }

    /// The sessions a decision for the selection is about, newest first.
    fn chosen(&self) -> Vec<&Session> {
        match (self.selected, self.inside()) {
            (Some(Item::Group(index)), _) => self.sorted.groups.get(index).map(|group| group.sessions.iter().collect()).unwrap_or_default(),
            (Some(Item::Session(index)), Some(group)) => group.sessions.get(index).into_iter().collect(),
            (Some(Item::Junk), _) => self.sorted.junk.iter().collect(),
            _ => Vec::new(),
        }
    }

    /// The group the selection belongs to.
    fn chosen_group(&self) -> Option<&Group> {
        match self.selected {
            Some(Item::Group(index)) => self.sorted.groups.get(index),
            Some(Item::Session(_)) => self.inside(),
            _ => None,
        }
    }

    pub fn junk_selected(&self) -> bool {
        self.selected == Some(Item::Junk)
    }

    /// Sessions of the selection that run now — never deleted.
    fn running(&self) -> usize {
        self.chosen().iter().filter(|session| self.known.live.contains(&session.id)).count()
    }

    pub fn has_selection(&self) -> bool {
        !self.chosen().is_empty()
    }

    /// Why "Delete…" is unavailable.
    pub fn delete_blocked(&self) -> Option<String> {
        let chosen = self.chosen();
        (!chosen.is_empty() && chosen.iter().all(|session| self.known.live.contains(&session.id)))
            .then(|| t("triage.running_cant_delete").to_string())
    }

    fn open_group(&mut self, index: usize) {
        self.inside = Some(index);
        self.selected = None;
        self.refilter();
    }

    pub fn leave_group(&mut self) {
        let index = self.inside.take();
        self.selected = index.map(Item::Group);
        self.refilter();
    }

    pub fn targets(&self) -> &[Target] {
        &self.targets
    }

    /// The project with the folder of the selection, first in "To project".
    pub fn matching_target(&self) -> Option<usize> {
        let path = self.chosen_group().and_then(|group| group.place.path())?.to_path_buf();
        self.targets.iter().position(|target| triage::within(&path, &target.folder))
    }
}

/// The title of a group: the folder's name; one session — its own title.
fn group_title(group: &Group) -> String {
    if group.sessions.len() == 1 {
        return group.sessions[0].label().map(str::to_string).unwrap_or_else(|| t("sessions_all.no_messages").into());
    }
    match &group.place {
        Place::Folder(path) | Place::Gone(path) | Place::Split(_, path) => {
            path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
        }
        Place::Home => t("triage.home").to_string(),
        Place::Unknown => t("triage.no_folder").to_string(),
    }
}

fn said(session: &Session) -> (Option<&'static str>, String) {
    match &session.last {
        Some(Said { by: Speaker::Person, text }) => (Some(t("sessions_all.you")), text.clone()),
        Some(Said { by: Speaker::Claude, text }) => (Some(t("sessions_all.claude")), text.clone()),
        None => (None, t("sessions_all.last_not_read").to_string()),
    }
}

impl ListDelegate for SortList {
    type Item = ListItem;

    fn perform_search(&mut self, query: &str, window: &mut Window, cx: &mut Context<ListState<Self>>) -> Task<()> {
        self.query = query.trim().to_string();
        self.refilter();
        cx.spawn_in(window, async move |state, cx| {
            let _ = state.update_in(cx, |state, window, cx| {
                let path = state.delegate().selection_path();
                state.set_selected_index(path, window, cx);
            });
        })
    }

    fn sections_count(&self, _: &App) -> usize {
        self.sections.len().max(1)
    }

    fn items_count(&self, section: usize, _: &App) -> usize {
        self.sections.get(section).map_or(0, |(_, items)| items.len())
    }

    fn render_section_header(&mut self, section: usize, _: &mut Window, cx: &mut Context<ListState<Self>>) -> Option<impl IntoElement> {
        let (title, _) = self.sections.get(section)?;
        Some(div().px_3().pt_2().pb_1().text_xs().text_color(cx.theme().muted_foreground).child(title.clone()))
    }

    fn render_item(&mut self, ix: IndexPath, _: &mut Window, cx: &mut Context<ListState<Self>>) -> Option<ListItem> {
        let item = self.item_at(ix)?;
        let theme = cx.theme();
        let (muted, foreground) = (theme.muted_foreground, theme.foreground);
        let now = SystemTime::now();
        let (id, title, number, date, who, text, mark, icon): (
            String,
            String,
            Option<String>,
            String,
            Option<&'static str>,
            String,
            Option<String>,
            Option<Icon>,
        ) = match item {
            Item::Group(index) => {
                let group = &self.sorted.groups[index];
                let newest = group.newest();
                let (who, text) = said(newest);
                let mark = match &group.place {
                    Place::Gone(_) => Some(t("triage.folder_gone").to_string()),
                    Place::Split(name, _) => Some(tr!("triage.split_hint", name = name)),
                    _ => None,
                };
                (
                    format!("group-{index}"),
                    group_title(group),
                    Some(count(group.sessions.len() as u64, "triage.sessions")),
                    crate::all_sessions::when(newest.modified, now),
                    who,
                    text,
                    mark,
                    None,
                )
            }
            Item::Junk => (
                "junk".into(),
                t("triage.junk_title").to_string(),
                Some(self.sorted.junk.len().to_string()),
                crate::sync::size_label(self.sorted.junk_bytes()),
                None,
                t("triage.junk_text").to_string(),
                None,
                Some(Icon::new(AssetIcon::Brush)),
            ),
            Item::Session(index) => {
                let session = &self.inside()?.sessions[index];
                let (who, text) = said(session);
                let running = self.known.live.contains(&session.id);
                (
                    format!("session-{}", session.id),
                    session.label().map(str::to_string).unwrap_or_else(|| t("sessions_all.no_messages").into()),
                    None,
                    crate::all_sessions::when(session.modified, now),
                    who,
                    text,
                    running.then(|| t("sessions_all.open_elsewhere").to_string()),
                    None,
                )
            }
        };
        let state = cx.entity().downgrade();
        let accessible = format!("{title}. {text}");
        Some(
            ListItem::new(SharedString::from(id))
                .py_1p5()
                .accessibility_label(accessible)
                .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                    let clicks = event.click_count;
                    let _ = state.update(cx, |state, _| state.delegate_mut().pressed = Some(clicks));
                })
                .child(
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .w_full()
                                .gap_2()
                                .when_some(icon, |this, icon| this.child(icon.xsmall().text_color(muted)))
                                .child(div().flex_shrink_1().min_w_0().truncate().font_medium().child(title))
                                .when_some(number, |this, number| this.child(div().flex_none().text_xs().text_color(muted).child(number)))
                                .child(div().flex_1())
                                .child(div().flex_none().text_xs().text_color(muted).child(date)),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .gap_3()
                                .text_sm()
                                .text_color(muted)
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_1()
                                        .when_some(who, |this, who| this.child(div().flex_none().font_medium().child(who)))
                                        .child(div().min_w_0().truncate().child(text)),
                                )
                                .when_some(mark, |this, mark| {
                                    this.child(div().flex_none().text_xs().text_color(foreground).child(mark))
                                }),
                        ),
                ),
        )
    }

    fn render_empty(&mut self, _: &mut Window, cx: &mut Context<ListState<Self>>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let (title, text) = if self.error.is_some() {
            (t("sessions_all.cant_read"), t("sessions_all.cant_read_text").to_string())
        } else if !self.query.is_empty() {
            (t("sessions_all.nothing_found"), tr!("sessions_all.nothing_found_text", query = self.query))
        } else {
            (t("triage.all_sorted"), t("triage.all_sorted_text").to_string())
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .px_8()
            .py_6()
            .text_center()
            .when(self.error.is_none() && self.query.is_empty(), |this| {
                this.child(Icon::new(AssetIcon::Check).text_color(cx.theme().success))
            })
            .child(div().font_semibold().child(title))
            .child(div().max_w(px(380.)).text_sm().text_color(muted).child(text))
    }

    fn loading(&self, _: &App) -> bool {
        self.loading
    }

    fn set_selected_index(&mut self, ix: Option<IndexPath>, _: &mut Window, _: &mut Context<ListState<Self>>) {
        self.selected = ix.and_then(|ix| self.item_at(ix));
    }

    fn confirm(&mut self, _: bool, window: &mut Window, cx: &mut Context<ListState<Self>>) {
        // One click selects; a double click or Enter opens a folder, or does what the main button says.
        if self.pressed.take().is_some_and(|clicks| clicks < 2) {
            cx.notify();
            return;
        }
        match self.selected {
            Some(Item::Group(index)) if self.sorted.groups[index].sessions.len() > 1 => {
                self.open_group(index);
                let path = self.selection_path();
                cx.defer_in(window, move |state, window, cx| state.set_selected_index(path, window, cx));
                cx.notify();
            }
            Some(Item::Junk) => confirm_clean(cx.entity(), window, cx),
            Some(_) => create(cx.entity(), window, cx),
            None => {}
        }
    }
}

/// Read every transcript in the background and fill the list.
pub fn scan_into(state: Entity<ListState<SortList>>, window: &mut Window, cx: &mut App) {
    state.update(cx, |state, cx| {
        state.delegate_mut().loading = true;
        cx.notify();
    });
    let scan = cx.background_spawn(async {
        match catalog::projects_dir() {
            Some(dir) => catalog::scan(&dir),
            None => Ok(Vec::new()),
        }
    });
    let weak = state.downgrade();
    window
        .spawn(cx, async move |cx| {
            let scanned = scan.await;
            let _ = weak.update_in(cx, |state, window, cx| {
                // Deleted meanwhile (by this window, or from another computer) — known again.
                let deleted = crate::trash::all(&crate::sync::Paths::real());
                let delegate = state.delegate_mut();
                delegate.known.deleted = deleted;
                delegate.load(scanned);
                let path = state.delegate().selection_path();
                state.set_selected_index(path, window, cx);
                cx.notify();
            });
        })
        .detach();
}

/// After a decision: read again, and let the window sort again too (the sidebar count).
fn refresh(state: &Entity<ListState<SortList>>, window: &mut Window, cx: &mut App) {
    let workspace = state.read(cx).delegate().workspace.clone();
    let _ = workspace.update(cx, |this, cx| this.request_sort(cx));
    scan_into(state.clone(), window, cx);
}

/// "Create project…": the window from "All sessions", for the newest session; the rest of the folder go to the
/// new project's previous sessions.
pub fn create(state: Entity<ListState<SortList>>, window: &mut Window, cx: &mut App) {
    let delegate = state.read(cx).delegate();
    let chosen: Vec<Session> = delegate.chosen().into_iter().cloned().collect();
    let Some(newest) = chosen.first().cloned() else {
        return;
    };
    let label = match (delegate.selected, delegate.chosen_group()) {
        (Some(Item::Group(_)), Some(group)) if chosen.len() > 1 => {
            format!("{} · {}", group_title(group), count(chosen.len() as u64, "triage.sessions"))
        }
        _ => newest.label().map(str::to_string).unwrap_or_else(|| t("sessions_all.no_messages").into()),
    };
    let rest: Vec<(String, String)> =
        chosen[1..].iter().map(|session| (session.id.clone(), crate::workspace::day_month(session.modified))).collect();
    let workspace = delegate.workspace.clone();
    let _ = workspace.update(cx, |this, cx| this.open_project_from_sessions(newest, label, rest, window, cx));
}

/// "To project": the selection goes to the project's previous sessions.
pub fn put_into(state: Entity<ListState<SortList>>, key: String, title: String, window: &mut Window, cx: &mut App) {
    let delegate = state.read(cx).delegate();
    let sessions: Vec<(String, String)> = delegate
        .chosen()
        .iter()
        .map(|session| (session.id.clone(), crate::workspace::day_month(session.modified)))
        .collect();
    let workspace = delegate.workspace.clone();
    let added = workspace.update(cx, |this, cx| this.put_into_project(&key, &sessions, cx)).unwrap_or(0);
    window.push_notification(tr!("triage.put_into", count = count(added as u64, "triage.sessions"), name = title), cx);
    state.update(cx, |state, _| {
        let delegate = state.delegate_mut();
        if delegate.selected.is_some_and(|item| matches!(item, Item::Session(_))) && delegate.inside().is_some_and(|group| group.sessions.len() <= 1) {
            delegate.inside = None;
        }
    });
    refresh(&state, window, cx);
}

/// Delete the selection (running sessions stay), after asking.
pub fn confirm_delete(state: Entity<ListState<SortList>>, window: &mut Window, cx: &mut App) {
    let delegate = state.read(cx).delegate();
    let chosen: Vec<Session> =
        delegate.chosen().into_iter().filter(|session| !delegate.known.live.contains(&session.id)).cloned().collect();
    if chosen.is_empty() {
        return;
    }
    let running = delegate.running();
    let title = match (delegate.selected, delegate.chosen_group()) {
        (Some(Item::Group(_)), Some(group)) if delegate.chosen().len() > 1 => {
            tr!("triage.delete_group_title", count = count(chosen.len() as u64, "triage.sessions"), name = group_title(group))
        }
        _ => tr!("triage.delete_one_title", name = chosen[0].label().unwrap_or(t("sessions_all.no_messages"))),
    };
    let mut description = if chosen.len() == 1 { t("triage.delete_one_text") } else { t("triage.delete_many_text") }.to_string();
    if running > 0 {
        description.push(' ');
        description.push_str(&count(running as u64, "triage.running_stays"));
    }
    let ok = if chosen.len() == 1 {
        t("triage.delete_one_button").to_string()
    } else {
        tr!("triage.delete_many_button", count = count(chosen.len() as u64, "triage.sessions"))
    };
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (state, chosen) = (state.clone(), chosen.clone());
        alert
            .title(SharedString::from(title.clone()))
            .description(SharedString::from(description.clone()))
            .show_cancel(true)
            .cancel_text(t("common.cancel"))
            .ok_text(SharedString::from(ok.clone()))
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                remove(state.clone(), chosen.clone(), t("triage.deleting"), false, window, cx);
                true
            })
    });
}

/// Move sessions to the Trash in the background; the bottom line shows how far it got.
fn remove(state: Entity<ListState<SortList>>, sessions: Vec<Session>, label: &'static str, junk: bool, window: &mut Window, cx: &mut App) {
    let done = Arc::new(AtomicUsize::new(0));
    state.update(cx, |state, cx| {
        state.delegate_mut().busy = Some(Busy { label, done: done.clone(), total: sessions.len() });
        cx.notify();
    });
    let list: Vec<(String, Vec<std::path::PathBuf>)> = sessions.iter().map(|session| (session.id.clone(), session.files.clone())).collect();
    let progress = done.clone();
    let task = cx.background_spawn(async move {
        let paths = crate::sync::Paths::real();
        crate::trash::delete(&paths, &list, &crate::workspace::trash_label(), &|done| progress.store(done, Ordering::Relaxed))
    });
    // The bottom line follows the count while it runs.
    let ticking = state.downgrade();
    window
        .spawn(cx, async move |cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
                let Ok(going) = ticking.update(cx, |state, cx| {
                    cx.notify();
                    state.delegate().busy.is_some()
                }) else {
                    break;
                };
                if !going {
                    break;
                }
            }
        })
        .detach();
    let weak = state.downgrade();
    window
        .spawn(cx, async move |cx| {
            let gone = task.await;
            let _ = cx.update(|window, cx| {
                let Some(state) = weak.upgrade() else {
                    return;
                };
                state.update(cx, |state, cx| {
                    let delegate = state.delegate_mut();
                    delegate.busy = None;
                    if delegate.inside().is_some_and(|group| group.sessions.iter().all(|session| gone.done.contains(&session.id))) {
                        delegate.inside = None;
                    }
                    cx.notify();
                });
                let size = crate::sync::size_label(gone.bytes);
                let message = if junk {
                    tr!("triage.cleaned", count = count(gone.done.len() as u64, "triage.sessions"), size = size)
                } else {
                    tr!("triage.deleted", count = count(gone.done.len() as u64, "triage.sessions"))
                };
                window.push_notification(message, cx);
                if !gone.failed.is_empty() {
                    let reason = gone.failed[0].1.clone();
                    window.push_notification(
                        Notification::error(tr!(
                            "triage.partly",
                            done = gone.done.len(),
                            total = gone.done.len() + gone.failed.len(),
                            reason = reason
                        )),
                        cx,
                    );
                }
                if let Some((path, error)) = gone.left_at {
                    window.push_notification(
                        Notification::error(tr!("triage.not_in_trash", path = crate::projects::display_path(&path), reason = error)),
                        cx,
                    );
                }
                refresh(&state, window, cx);
            });
        })
        .detach();
}

/// "Clean…": what goes, how much, and whether to clean by itself from now on.
pub fn confirm_clean(state: Entity<ListState<SortList>>, window: &mut Window, cx: &mut App) {
    let delegate = state.read(cx).delegate();
    let junk = delegate.sorted.junk.clone();
    if junk.is_empty() {
        return;
    }
    let (scripts, empty, temp) = delegate.sorted.junk_counts();
    let bytes = delegate.sorted.junk_bytes();
    let auto = crate::trash::Cleaning::load(&crate::sync::Paths::real().app).auto;
    let content = cx.new(|_| Clean { state: state.clone(), junk, scripts, empty, temp, bytes, auto, focus: None });
    window.open_dialog(cx, move |dialog, window, cx| {
        content.update(cx, |content, cx| {
            if content.focus.is_none() {
                content.focus = Some(cx.focus_handle());
            }
            if let Some(focus) = &content.focus {
                focus.focus(window, cx);
            }
        });
        let ok = content.clone();
        dialog.w(px(440.)).close_button(false).child(content.clone()).on_ok(move |_, window, cx| {
            let content = ok.read(cx);
            let (state, junk, auto) = (content.state.clone(), content.junk.clone(), content.auto);
            let app = crate::sync::Paths::real().app;
            let mut cleaning = crate::trash::Cleaning::load(&app);
            cleaning.auto = auto;
            cleaning.armed = true;
            cleaning.at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs());
            cleaning.save(&app);
            remove(state, junk, t("triage.cleaning"), true, window, cx);
            true
        })
    });
}

struct Clean {
    state: Entity<ListState<SortList>>,
    junk: Vec<Session>,
    scripts: usize,
    empty: usize,
    temp: usize,
    bytes: u64,
    auto: bool,
    focus: Option<FocusHandle>,
}

impl Focusable for Clean {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.focus.clone().unwrap_or_else(|| cx.focus_handle())
    }
}

impl Render for Clean {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let line = |label: &'static str, value: String| {
            h_flex().justify_between().child(div().child(label)).child(div().text_color(muted).child(value))
        };
        let toggle = cx.listener(|this, checked: &bool, _, cx| {
            this.auto = *checked;
            cx.notify();
        });
        v_flex()
            .gap_3()
            .on_action(|_: &InputEscape, window, cx| window.close_dialog(cx))
            .child(div().text_base().font_semibold().child(t("triage.clean_title")))
            .child(div().text_sm().text_color(muted).child(t("triage.clean_text")))
            .child(
                v_flex()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.muted)
                    .child(line(t("triage.kind_scripts"), self.scripts.to_string()))
                    .child(line(t("triage.kind_empty"), self.empty.to_string()))
                    .child(line(t("triage.kind_temp"), self.temp.to_string()))
                    .child(
                        h_flex()
                            .justify_between()
                            .pt_1()
                            .border_t_1()
                            .border_color(theme.border)
                            .child(div().child(t("triage.total")))
                            .child(div().child(crate::sync::size_label(self.bytes))),
                    ),
            )
            .child(div().text_xs().text_color(muted).child(t("triage.clean_where")))
            .child(Checkbox::new("clean-auto").label(t("triage.clean_auto")).checked(self.auto).on_click(toggle))
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(div().flex_none().child(DialogClose::new().child(Button::new("clean-cancel").outline().label(t("common.cancel")))))
                    .child(div().flex_none().child(DialogAction::new().child(
                        Button::new("clean-ok").danger().label(tr!("triage.clean_button", count = self.junk.len())),
                    ))),
            )
    }
}

/// The bottom line of the tab: why the selection can't be acted on, the progress, the buttons.
pub fn footer(state: &Entity<ListState<SortList>>, cx: &App) -> gpui_kit::AnyElement {
    let delegate = state.read(cx).delegate();
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    if let Some(busy) = &delegate.busy {
        let done = busy.done.load(Ordering::Relaxed);
        let value = if busy.total == 0 { 0. } else { done as f32 * 100. / busy.total as f32 };
        return h_flex()
            .px_4()
            .py_3()
            .gap_3()
            .border_t_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .gap_1()
                    .child(div().text_sm().child(tr!("triage.progress", label = busy.label, done = done, total = busy.total)))
                    .child(gpui_kit::component::progress::Progress::new("sort-progress").value(value)),
            )
            .into_any_element();
    }
    let selected = delegate.has_selection();
    let junk = delegate.junk_selected();
    let why: Option<String> = if junk {
        Some(t("triage.junk_why").to_string())
    } else {
        delegate.delete_blocked()
    };
    let mut buttons: Vec<gpui_kit::AnyElement> = Vec::new();
    if junk {
        let state = state.clone();
        buttons.push(
            Button::new("sort-clean")
                .danger()
                .label(t("triage.clean_ellipsis"))
                .on_click(move |_, window, cx| confirm_clean(state.clone(), window, cx))
                .into_any_element(),
        );
    } else if selected {
        let delete = {
            let state = state.clone();
            Button::new("sort-delete")
                .outline()
                .label(t("triage.delete_ellipsis"))
                .disabled(delegate.delete_blocked().is_some())
                .on_click(move |_, window, cx| confirm_delete(state.clone(), window, cx))
        };
        buttons.push(delete.into_any_element());
        let targets = delegate.targets().to_vec();
        let first = delegate.matching_target();
        let menu_state = state.clone();
        let into = Button::new("sort-into")
            .outline()
            .label(t("triage.into_project"))
            .dropdown_caret(true)
            .disabled(targets.is_empty())
            .dropdown_menu(move |menu, window, cx| {
                let mut menu = menu;
                let mut order: Vec<usize> = (0..targets.len()).collect();
                if let Some(first) = first {
                    order.retain(|&index| index != first);
                    order.insert(0, first);
                }
                for (position, index) in order.into_iter().enumerate() {
                    let target = targets[index].clone();
                    let same = Some(index) == first;
                    if target.subs.is_empty() {
                        let (state, key) = (menu_state.clone(), target.key.clone().unwrap_or_default());
                        let title = target.title.clone();
                        let label = if same { tr!("triage.same_folder", name = target.title) } else { target.title.clone() };
                        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                            put_into(state.clone(), key.clone(), title.clone(), window, cx);
                        }));
                    } else {
                        let subs = target.subs.clone();
                        let state = menu_state.clone();
                        menu = menu.submenu(target.title.clone(), window, cx, move |menu, _, _| {
                            let mut menu = menu;
                            for (key, title) in &subs {
                                let (state, key, title) = (state.clone(), key.clone(), title.clone());
                                menu = menu.item(PopupMenuItem::new(title.clone()).on_click(move |_, window, cx| {
                                    put_into(state.clone(), key.clone(), title.clone(), window, cx);
                                }));
                            }
                            menu
                        });
                    }
                    if same && position == 0 {
                        menu = menu.separator();
                    }
                }
                menu
            });
        buttons.push(into.into_any_element());
        let create_state = state.clone();
        buttons.push(
            Button::new("sort-create")
                .primary()
                .label(t("sessions_all.create_project"))
                .on_click(move |_, window, cx| create(create_state.clone(), window, cx))
                .into_any_element(),
        );
    }
    h_flex()
        .px_4()
        .py_3()
        .gap_3()
        .flex_wrap()
        .border_t_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .flex_1()
                .min_w(px(200.))
                .gap_1()
                .text_xs()
                .text_color(muted)
                .when_some(why, |this, why| {
                    this.when(!junk, |this| this.child(Icon::new(AssetIcon::AppWindow).xsmall())).child(why)
                }),
        )
        .child(h_flex().gap_2().ml_auto().flex_wrap().children(buttons))
        .into_any_element()
}

/// "‹ All folders" above the list when a folder is open.
pub fn back_line(state: &Entity<ListState<SortList>>, cx: &App) -> Option<gpui_kit::AnyElement> {
    let group = state.read(cx).delegate().inside()?;
    let title = group_title(group);
    let number = count(group.sessions.len() as u64, "triage.sessions");
    let state = state.clone();
    Some(
        h_flex()
            .px_4()
            .pb_2()
            .gap_2()
            .items_center()
            .child(
                Button::new("sort-back")
                    .ghost()
                    .small()
                    .icon(Icon::new(AssetIcon::ChevronLeft))
                    .label(t("triage.all_folders"))
                    .on_click(move |_, window, cx| {
                        state.update(cx, |state, cx| {
                            state.delegate_mut().leave_group();
                            let path = state.delegate().selection_path();
                            state.set_selected_index(path, window, cx);
                            cx.notify();
                        });
                    }),
            )
            .child(div().font_semibold().child(title))
            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(number))
            .into_any_element(),
    )
}

