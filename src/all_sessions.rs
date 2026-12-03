//! The "All sessions" window: every Claude Code conversation on this computer in one list, with a readable title
//! and the last message, so a person who knows nothing of folders can tell what each one was about. Any session
//! can become a project, or be pinned to the open one. Pult reads transcripts here and never writes, moves or
//! deletes one.
//!
//! The list is GPUI Kit's `List` (search, groups, one row height, keyboard). The "Project from a session" window
//! opens over it; cancelling it returns to the list on the same row.

use gpui_kit::base::Selectable as _;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::SystemTime,
};

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, IndexPath, Sizable as _, StyledExt as _, WindowExt as _,
    menu::ContextMenuExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    dialog::{DialogAction, DialogClose},
    h_flex,
    input::{Escape as InputEscape, Input, InputState},
    list::{List, ListDelegate, ListItem, ListState},
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    PathPromptOptions, Render, SharedString, Styled as _, Task, WeakEntity, Window, div, prelude::FluentBuilder as _, px,
};

use crate::catalog::{self, Period, Said, Speaker};
use crate::i18n::t;
use crate::projects::{display_path, folder_name};
use crate::workspace::Workspace;
use gpui_kit::assets::IconName as AssetIcon;

/// Why the window was opened.
#[derive(Clone, Debug)]
pub enum Purpose {
    /// Look through every session; any can become a project.
    Browse,
    /// Choose a session for this project (key, title).
    Pin { key: String, title: String },
}

/// What Pult knows of the sessions when the window opens.
#[derive(Clone, Debug, Default)]
pub struct Known {
    /// Session → the project it is pinned to (key, title).
    pub pinned: HashMap<String, (String, String)>,
    /// Session → a project that keeps it among its previous sessions (key, title).
    pub previous: HashMap<String, (String, String)>,
    /// Sessions running in a terminal that isn't Pult's.
    pub elsewhere: HashSet<String>,
    /// Folder of the project a session is chosen for: its sessions come first.
    pub folder: Option<PathBuf>,
    /// Pinned or previous anywhere (every computer's snapshot) or running: "Delete…" is never offered.
    pub protected: HashSet<String>,
}

/// Whose a session is, as the row shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Link {
    None,
    Pinned { key: String, title: String },
    Previous { key: String, title: String },
}

struct Row {
    session: catalog::Session,
    /// The title line: the project's name for a project's session.
    label: String,
    link: Link,
    elsewhere: bool,
    service: bool,
    when: String,
    period: Period,
    in_folder: bool,
    /// Lowercase text the search looks in.
    haystack: String,
}

/// What a button or Enter does with the selected session.
#[derive(Clone, Debug)]
enum Act {
    Create,
    Open(String),
    Restore(String),
    Pin(String),
}

/// The list: every session, the visible groups, the selection.
pub struct Sessions {
    workspace: WeakEntity<Workspace>,
    purpose: Purpose,
    known: Known,
    rows: Vec<Row>,
    loading: bool,
    error: Option<String>,
    show_service: bool,
    query: String,
    /// The visible groups in order, each non-empty: title and rows (indexes into `rows`).
    groups: Vec<(SharedString, Vec<usize>)>,
    /// The selected session (by id: it stays selected while the groups change).
    selected: Option<String>,
    /// Click count of the last press on a row: one click selects, a double click or Enter acts.
    pressed: Option<usize>,
}

impl Sessions {
    fn new(workspace: WeakEntity<Workspace>, purpose: Purpose, known: Known) -> Self {
        Self {
            workspace,
            purpose,
            known,
            rows: Vec::new(),
            loading: true,
            error: None,
            show_service: false,
            query: String::new(),
            groups: Vec::new(),
            selected: None,
            pressed: None,
        }
    }

    fn load(&mut self, scanned: Result<Vec<catalog::Session>, String>) {
        self.loading = false;
        let sessions = match scanned {
            Ok(sessions) => sessions,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        self.error = None;
        let now = SystemTime::now();
        let own = match &self.purpose {
            Purpose::Pin { key, .. } => self.known.pinned.iter().find(|(_, (owner, _))| owner == key).map(|(id, _)| id.clone()),
            Purpose::Browse => None,
        };
        self.rows = sessions
            .into_iter()
            // The project's own session is not offered to it again.
            .filter(|session| Some(&session.id) != own.as_ref())
            .map(|session| {
                let link = if let Some((key, title)) = self.known.pinned.get(&session.id) {
                    Link::Pinned { key: key.clone(), title: title.clone() }
                } else if let Some((key, title)) = self.known.previous.get(&session.id) {
                    Link::Previous { key: key.clone(), title: title.clone() }
                } else {
                    Link::None
                };
                let label = match &link {
                    Link::Pinned { title, .. } => title.clone(),
                    _ => session.label().map(str::to_string).unwrap_or_else(|| t("sessions_all.no_messages").into()),
                };
                let in_folder = match (&self.known.folder, &session.cwd) {
                    (Some(folder), Some(cwd)) => cwd.starts_with(folder),
                    _ => false,
                };
                let haystack = [
                    label.as_str(),
                    session.title.as_deref().unwrap_or(""),
                    session.first.as_deref().unwrap_or(""),
                    session.last.as_ref().map_or("", |said| said.text.as_str()),
                    match &link {
                        Link::Pinned { title, .. } | Link::Previous { title, .. } => title.as_str(),
                        Link::None => "",
                    },
                ]
                .join("\n")
                .to_lowercase();
                Row {
                    label,
                    elsewhere: self.known.elsewhere.contains(&session.id),
                    // A project's session is never hidden, whatever it holds.
                    service: session.is_service() && link == Link::None,
                    when: when(session.modified, now),
                    period: catalog::period(session.modified, now),
                    in_folder,
                    haystack,
                    link,
                    session,
                }
            })
            .collect();
        self.refilter();
    }

    /// Rows that match the search, of the groups to show.
    fn matches(&self, row: &Row) -> bool {
        self.query.split_whitespace().all(|word| row.haystack.contains(&word.to_lowercase()))
    }

    fn refilter(&mut self) {
        let visible: Vec<usize> = (0..self.rows.len())
            .filter(|&index| (self.show_service || !self.rows[index].service) && self.matches(&self.rows[index]))
            .collect();
        let mut groups: Vec<(SharedString, Vec<usize>)> = match self.purpose {
            Purpose::Browse => [
                (Period::Today, t("sessions_all.today")),
                (Period::Yesterday, t("sessions_all.yesterday")),
                (Period::Week, t("sessions_all.this_week")),
                (Period::Earlier, t("sessions_all.earlier")),
            ]
            .into_iter()
            .map(|(period, title)| {
                (SharedString::from(title), visible.iter().copied().filter(|&index| self.rows[index].period == period).collect())
            })
            .collect(),
            Purpose::Pin { .. } => vec![
                (
                    SharedString::from(t("sessions_all.in_project_folder")),
                    visible.iter().copied().filter(|&index| self.rows[index].in_folder).collect(),
                ),
                (
                    SharedString::from(t("sessions_all.others")),
                    visible.iter().copied().filter(|&index| !self.rows[index].in_folder).collect(),
                ),
            ],
        };
        groups.retain(|(_, rows)| !rows.is_empty());
        self.groups = groups;
    }

    /// Where the selected session is now, or the first row when it is gone.
    fn selection_path(&self) -> Option<IndexPath> {
        let at = |id: &str| {
            self.groups.iter().enumerate().find_map(|(section, (_, rows))| {
                rows.iter().position(|&index| self.rows[index].session.id == id).map(|row| IndexPath::new(row).section(section))
            })
        };
        self.selected.as_deref().and_then(at).or_else(|| (!self.groups.is_empty()).then(IndexPath::default))
    }

    fn row_at(&self, ix: IndexPath) -> Option<&Row> {
        self.groups.get(ix.section).and_then(|(_, rows)| rows.get(ix.row)).map(|&index| &self.rows[index])
    }

    fn selected_row(&self) -> Option<&Row> {
        let id = self.selected.as_deref()?;
        self.rows.iter().find(|row| row.session.id == id)
    }

    /// Sessions shown without a search: the window's count.
    fn shown_total(&self) -> usize {
        self.rows.iter().filter(|row| self.show_service || !row.service).count()
    }

    fn visible(&self) -> usize {
        self.groups.iter().map(|(_, rows)| rows.len()).sum()
    }

    fn service_total(&self) -> usize {
        self.rows.iter().filter(|row| row.service).count()
    }

    /// Hidden rows that would match the search.
    fn hidden_matches(&self) -> usize {
        if self.show_service {
            return 0;
        }
        self.rows.iter().filter(|row| row.service && self.matches(row)).count()
    }

    /// What the selected session offers: the main action, a second one, or why there is none.
    fn offer(&self) -> Offer {
        match self.selected_row() {
            Some(row) => self.offer_for(row),
            None => Offer::default(),
        }
    }

    /// What a session offers, for the bottom line and its right-click menu.
    fn offer_for(&self, row: &Row) -> Offer {
        if row.elsewhere {
            return Offer { why: Some((t("sessions_all.close_other_window").into(), true)), ..Offer::default() };
        }
        let deletable = row.link == Link::None && !self.known.protected.contains(&row.session.id);
        if row.session.is_empty() {
            let delete = matches!(self.purpose, Purpose::Browse) && deletable;
            return Offer { why: Some((t("sessions_all.no_messages_in_session").into(), false)), delete, ..Offer::default() };
        }
        match (&self.purpose, &row.link) {
            (Purpose::Browse, Link::Pinned { key, title }) => {
                Offer { main: Some((tr!("sessions_all.open_name", name = title), Act::Open(key.clone()))), ..Offer::default() }
            }
            (Purpose::Browse, Link::Previous { key, title }) => Offer {
                main: Some((t("sessions_all.create_project").into(), Act::Create)),
                second: Some((tr!("sessions_all.restore_to_name", name = title), Act::Restore(key.clone()))),
                why: None,
                delete: false,
            },
            (Purpose::Browse, Link::None) => {
                Offer { main: Some((t("sessions_all.create_project").into(), Act::Create)), delete: deletable, ..Offer::default() }
            }
            // One session — one project: a session pinned elsewhere is opened there, not taken.
            (Purpose::Pin { .. }, Link::Pinned { key, title }) => Offer {
                second: Some((tr!("sessions_all.open_name", name = title), Act::Open(key.clone()))),
                why: Some((tr!("sessions_all.pinned_to_name", name = title), false)),
                main: None,
                delete: false,
            },
            (Purpose::Pin { key, title }, _) => {
                Offer { main: Some((tr!("sessions_all.pin_to_name", name = title), Act::Pin(key.clone()))), ..Offer::default() }
            }
        }
    }

    fn run(&mut self, act: Act, window: &mut Window, cx: &mut App) {
        let Some(row) = self.selected_row() else {
            return;
        };
        let session = row.session.clone();
        let label = row.label.clone();
        let workspace = self.workspace.clone();
        match act {
            Act::Create => {
                let _ = workspace.update(cx, |this, cx| this.open_project_from_session(session, label, window, cx));
            }
            Act::Open(key) => {
                window.close_dialog(cx);
                let _ = workspace.update(cx, |this, cx| this.open_project_by_key(&key, window, cx));
            }
            Act::Restore(key) => {
                window.close_dialog(cx);
                let _ = workspace.update(cx, |this, cx| this.pin_session(&key, &session.id, window, cx));
            }
            Act::Pin(key) => {
                window.close_dialog(cx);
                let _ = workspace.update(cx, |this, cx| this.pin_session(&key, &session.id, window, cx));
            }
        }
    }
}

/// The bottom line for the selected session.
#[derive(Default)]
struct Offer {
    /// The main button: label and what it does; `None` with `disabled` — shown, but unavailable.
    main: Option<(String, Act)>,
    second: Option<(String, Act)>,
    /// Why the main action is unavailable, and whether the window icon goes with it.
    why: Option<(String, bool)>,
    /// A session of no project, not running: it can be deleted.
    delete: bool,
}

/// When the session was last active: the time today, "yesterday", else the date.
pub fn when(time: SystemTime, now: SystemTime) -> String {
    let (year, month, day, hour, minute) = catalog::local(time);
    match catalog::period(time, now) {
        Period::Today => format!("{hour:02}:{minute:02}"),
        Period::Yesterday => t("sessions.yesterday").to_string(),
        _ => {
            let months: Vec<&str> = t("sessions_all.months").split(',').collect();
            let month = months.get(month as usize - 1).copied().unwrap_or("");
            if year == catalog::local(now).0 {
                tr!("sessions_all.date", day = day, month = month)
            } else {
                tr!("sessions_all.date_year", day = day, month = month, year = year)
            }
        }
    }
}

impl ListDelegate for Sessions {
    type Item = ListItem;

    fn perform_search(&mut self, query: &str, window: &mut Window, cx: &mut Context<ListState<Self>>) -> Task<()> {
        self.query = query.trim().to_string();
        self.refilter();
        // The list selects the first row itself while it has rows; after an empty result it selects nothing.
        cx.spawn_in(window, async move |state, cx| {
            let _ = state.update_in(cx, |state, window, cx| {
                if state.selected_index().is_none()
                    && let Some(first) = state.delegate().selection_path()
                {
                    state.set_selected_index(Some(first), window, cx);
                }
            });
        })
    }

    fn sections_count(&self, _: &App) -> usize {
        self.groups.len().max(1)
    }

    fn items_count(&self, section: usize, _: &App) -> usize {
        self.groups.get(section).map_or(0, |(_, rows)| rows.len())
    }

    fn render_section_header(
        &mut self,
        section: usize,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<impl IntoElement> {
        let (title, _) = self.groups.get(section)?;
        Some(div().px_3().pt_2().pb_1().text_xs().text_color(cx.theme().muted_foreground).child(title.clone()))
    }

    fn render_item(&mut self, ix: IndexPath, _: &mut Window, cx: &mut Context<ListState<Self>>) -> Option<ListItem> {
        let row = self.row_at(ix)?;
        let theme = cx.theme();
        let (muted, foreground) = (theme.muted_foreground, theme.foreground);
        let state = cx.entity().downgrade();
        let (who, text) = match &row.session.last {
            Some(Said { by: Speaker::Person, text }) => (Some(t("sessions_all.you")), text.clone()),
            Some(Said { by: Speaker::Claude, text }) => (Some(t("sessions_all.claude")), text.clone()),
            None if row.session.is_empty() => (None, t("sessions_all.no_requests").to_string()),
            None => (None, t("sessions_all.last_not_read").to_string()),
        };
        let mark: Option<gpui_kit::AnyElement> = if row.elsewhere {
            Some(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .text_xs()
                    .text_color(foreground)
                    .child(Icon::new(AssetIcon::AppWindow).xsmall().text_color(muted))
                    .child(t("sessions_all.open_elsewhere"))
                    .into_any_element(),
            )
        } else {
            match &row.link {
                Link::Pinned { .. } => Some(badge(t("sessions_all.project"), cx)),
                Link::Previous { .. } => Some(badge(t("sessions_all.previous"), cx)),
                Link::None => None,
            }
        };
        let full = format!("{}. {}", row.label, text);
        let selected = self.selected.as_deref() == Some(row.session.id.as_str());
        let offer = self.offer_for(row);
        let (right, id) = (cx.entity().downgrade(), row.session.id.clone());
        let entity = cx.entity();
        let menu = move |menu: gpui_kit::component::menu::PopupMenu, _: &mut Window, _: &mut Context<gpui_kit::component::menu::PopupMenu>| {
            let mut menu = menu;
            for (label, act) in offer.main.iter().chain(offer.second.iter()).cloned() {
                let entity = entity.clone();
                menu = menu.item(gpui_kit::component::menu::PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    let act = act.clone();
                    entity.update(cx, |state, cx| {
                        state.delegate_mut().run(act, window, cx);
                        cx.notify();
                    });
                }));
            }
            if offer.delete {
                let entity = entity.clone();
                menu = menu.separator().item(
                    gpui_kit::component::menu::PopupMenuItem::new(t("triage.delete_ellipsis"))
                        .on_click(move |_, window, cx| confirm_delete_one(entity.clone(), window, cx)),
                );
            }
            menu
        };
        Some(
            ListItem::new(SharedString::from(format!("session-{}", row.session.id)))
                .py_1p5()
                .accessibility_label(full)
                .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                    let count = event.click_count;
                    let _ = state.update(cx, |state, _| state.delegate_mut().pressed = Some(count));
                })
                // A right click selects the row first: the menu acts on the selection.
                .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                    let _ = right.update(cx, |state, cx| {
                        state.delegate_mut().selected = Some(id.clone());
                        let path = state.delegate().selection_path();
                        state.set_selected_index(path, window, cx);
                        cx.notify();
                    });
                })
                .map(|this| selection_border(this, selected, cx))
                .child(
                    v_flex()
                        .id(SharedString::from(format!("row-{}", row.session.id)))
                        .w_full()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .w_full()
                                .gap_3()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .font_medium()
                                        .when(row.service, |this| this.font_normal().text_color(muted))
                                        .child(row.label.clone()),
                                )
                                .child(div().flex_none().text_sm().text_color(muted).child(row.when.clone())),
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
                                .children(mark),
                        )
                        .context_menu(menu),
                ),
        )
    }

    fn render_empty(&mut self, _: &mut Window, cx: &mut Context<ListState<Self>>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let state = cx.entity().downgrade();
        let (title, text, button): (&str, String, Option<Button>) = if let Some(error) = &self.error {
            let retry = {
                let state = state.clone();
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                    if let Some(state) = state.upgrade() {
                        scan_into(state, window, cx);
                    }
                }
            };
            let _ = error;
            (
                t("sessions_all.cant_read"),
                t("sessions_all.cant_read_text").to_string(),
                Some(Button::new("all-sessions-retry").outline().label(t("common.try_again")).on_click(retry)),
            )
        } else if self.rows.is_empty() {
            let new = |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                window.close_dialog(cx);
                window.dispatch_action(Box::new(crate::actions::NewProject), cx);
            };
            (
                t("sessions_all.none_yet"),
                t("sessions_all.none_yet_text").to_string(),
                Some(Button::new("all-sessions-new").primary().label(t("common.new_project")).on_click(new)),
            )
        } else if self.query.is_empty() && !self.show_service {
            // Everything here is empty or from temporary folders.
            let show = {
                let state = state.clone();
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = state.update(cx, |state, cx| set_show_service(state, true, window, cx));
                }
            };
            (
                t("sessions_all.only_service"),
                tr!("sessions_all.only_service_text", count = self.service_total()),
                Some(Button::new("all-sessions-show").outline().label(t("sessions_all.show_service_button")).on_click(show)),
            )
        } else if self.hidden_matches() > 0 {
            let show = {
                let state = state.clone();
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = state.update(cx, |state, cx| set_show_service(state, true, window, cx));
                }
            };
            (
                t("sessions_all.nothing_found"),
                tr!("sessions_all.only_hidden_match", query = self.query),
                Some(Button::new("all-sessions-show").outline().label(t("sessions_all.show_service_button")).on_click(show)),
            )
        } else {
            let reset = move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                let _ = state.update(cx, |state, cx| state.set_query("", window, cx));
            };
            (
                t("sessions_all.nothing_found"),
                tr!("sessions_all.nothing_found_text", query = self.query),
                Some(Button::new("all-sessions-reset").outline().label(t("sessions_all.reset_search")).on_click(reset)),
            )
        };
        let failed = self.error.is_some();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .px_8()
            .py_6()
            .text_center()
            .child(div().font_semibold().child(title))
            .child(
                h_flex()
                    .gap_1p5()
                    .items_start()
                    .max_w(px(380.))
                    .text_sm()
                    .text_color(if failed { cx.theme().danger } else { muted })
                    .when(failed, |this| this.child(Icon::new(IconName::CircleX).xsmall()))
                    .child(div().child(text)),
            )
            .children(button)
    }

    fn loading(&self, _: &App) -> bool {
        self.loading
    }

    fn set_selected_index(&mut self, ix: Option<IndexPath>, _: &mut Window, _: &mut Context<ListState<Self>>) {
        self.selected = ix.and_then(|ix| self.row_at(ix)).map(|row| row.session.id.clone());
    }

    fn confirm(&mut self, _: bool, window: &mut Window, cx: &mut Context<ListState<Self>>) {
        // A single click only selects; a double click and Enter do what the main button says.
        if self.pressed.take().is_some_and(|count| count < 2) {
            cx.notify();
            return;
        }
        if let Some((_, act)) = self.offer().main {
            self.run(act, window, cx);
        }
    }
}

/// The selected row keeps an outline even when the list has no focus: the list's own fill alone is too faint.
/// The outline is the row's own border (transparent when not selected, so rows don't shift).
pub(crate) fn selection_border(item: ListItem, selected: bool, cx: &App) -> ListItem {
    let color = if selected { cx.theme().list_active_border } else { gpui_kit::transparent_black() };
    item.rounded(cx.theme().radius).border_1().border_color(color)
}

pub(crate) fn badge(text: &str, cx: &App) -> gpui_kit::AnyElement {
    div()
        .flex_none()
        .px_1p5()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().secondary)
        .text_xs()
        .text_color(cx.theme().secondary_foreground)
        .child(text.to_string())
        .into_any_element()
}

fn set_show_service(state: &mut ListState<Sessions>, show: bool, window: &mut Window, cx: &mut Context<ListState<Sessions>>) {
    let delegate = state.delegate_mut();
    delegate.show_service = show;
    delegate.refilter();
    let path = state.delegate().selection_path();
    state.set_selected_index(path, window, cx);
    cx.notify();
}

/// Read every transcript in the background and fill the list.
fn scan_into(state: Entity<ListState<Sessions>>, window: &mut Window, cx: &mut App) {
    state.update(cx, |state, cx| {
        let delegate = state.delegate_mut();
        delegate.loading = true;
        delegate.error = None;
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
                state.delegate_mut().load(scanned);
                let path = state.delegate().selection_path();
                state.set_selected_index(path, window, cx);
                cx.notify();
            });
        })
        .detach();
}

/// "Delete…" for the selected session of no project: after asking, to the Trash; the list is read again.
fn confirm_delete_one(state: Entity<ListState<Sessions>>, window: &mut Window, cx: &mut App) {
    let Some(row) = state.read(cx).delegate().selected_row() else {
        return;
    };
    let session = row.session.clone();
    let title = tr!("triage.delete_one_title", name = row.label);
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (state, session) = (state.clone(), session.clone());
        alert
            .title(SharedString::from(title.clone()))
            .description(t("triage.delete_one_text"))
            .show_cancel(true)
            .cancel_text(t("common.cancel"))
            .ok_text(t("triage.delete_one_button"))
            .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                let list = vec![(session.id.clone(), session.files.clone())];
                let task = cx.background_spawn(async move {
                    crate::trash::delete(&crate::sync::Paths::real(), &list, &crate::workspace::trash_label(), &|_| {})
                });
                let weak = state.downgrade();
                window
                    .spawn(cx, async move |cx| {
                        let gone = task.await;
                        let _ = cx.update(|window, cx| {
                            let message = match gone.failed.first() {
                                Some((_, reason)) => tr!("triage.partly", done = 0, total = 1, reason = reason),
                                None => tr!("triage.deleted", count = crate::i18n::count(1, "triage.sessions")),
                            };
                            window.push_notification(message, cx);
                            if let Some(state) = weak.upgrade() {
                                let workspace = state.read(cx).delegate().workspace.clone();
                                let _ = workspace.update(cx, |this, cx| this.request_sort(cx));
                                scan_into(state, window, cx);
                            }
                        });
                    })
                    .detach();
                true
            })
    });
}

/// The window's content: title and count, the list, the bottom line.
struct Chrome {
    state: Entity<ListState<Sessions>>,
    /// The "No project" list (browsing only, not when a session is chosen for a project).
    sort: Option<Entity<ListState<crate::sort_list::SortList>>>,
    /// "No project" is shown, not "All".
    sorting: bool,
    title: String,
    focused: bool,
}

/// Show "No project" (`sorting`) or "All"; the list shown takes the focus on the next frame.
fn switch_tab(chrome: &WeakEntity<Chrome>, sorting: bool, cx: &mut App) {
    let _ = chrome.update(cx, |chrome, cx| {
        chrome.sorting = sorting;
        chrome.focused = false;
        cx.notify();
    });
}

impl Chrome {
    /// Two equal segments over the whole width: "No project 88" | "All 112".
    fn tabs(&self, cx: &mut Context<Self>) -> Option<gpui_kit::AnyElement> {
        let sort = self.sort.as_ref()?;
        let sort_list = sort.read(cx).delegate();
        let waiting = (!sort_list.loading()).then(|| sort_list.waiting());
        let all = self.state.read(cx).delegate();
        let total = (!all.loading && all.error.is_none()).then(|| all.shown_total());
        let label = |name: &str, value: Option<usize>| match value {
            Some(value) => format!("{name} · {value}"),
            None => name.to_string(),
        };
        let this = cx.entity().downgrade();
        Some(
            div()
                .px_5()
                .pb_2()
                .child(
                    // The same control as every other two-way choice in Pult ("Claude | GLM", "Normal | Fuckmode").
                    gpui_kit::component::button::ButtonGroup::new("sessions-tabs")
                        .outline()
                        // Each button switches by itself: the group's own callback hears only the mouse, so Enter and
                        // Space on a focused button would do nothing.
                        .child(Button::new("sessions-tab-sort").label(label(t("triage.tab_no_project"), waiting)).selected(self.sorting).on_click({
                            let this = this.clone();
                            move |_, _, cx| switch_tab(&this, true, cx)
                        }))
                        .child(Button::new("sessions-tab-all").label(label(t("triage.tab_all"), total)).selected(!self.sorting).on_click({
                            let this = this.clone();
                            move |_, _, cx| switch_tab(&this, false, cx)
                        })),
                )
                .into_any_element(),
        )
    }
}

impl Render for Chrome {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focused {
            self.focused = true;
            match (&self.sort, self.sorting) {
                (Some(sort), true) => sort.update(cx, |state, cx| state.focus(window, cx)),
                _ => self.state.update(cx, |state, cx| state.focus(window, cx)),
            }
        }
        let height = (window.viewport_size().height - px(160.)).clamp(px(320.), px(600.));
        let tabs = self.tabs(cx);
        let close = |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| window.close_dialog(cx);
        let header = |title: String| {
            h_flex()
                .px_5()
                .pt_4()
                .pb_3()
                .gap_2()
                .items_center()
                .child(div().text_base().font_semibold().child(title))
                .child(div().flex_1())
                .child(Button::new("all-sessions-close").ghost().small().icon(IconName::Close).tooltip(t("sessions_all.close")).on_click(close))
        };
        if let (Some(sort), true) = (self.sort.clone(), self.sorting) {
            let delete = {
                let sort = sort.clone();
                move |event: &gpui_kit::KeyDownEvent, window: &mut Window, cx: &mut App| {
                    if matches!(event.keystroke.key.as_str(), "backspace" | "delete") {
                        crate::sort_list::delete_key(&sort, window, cx);
                    }
                }
            };
            return v_flex()
                .h(height)
                .w_full()
                .child(header(self.title.clone()))
                .children(tabs)
                .children(crate::sort_list::back_line(&sort, cx))
                .child(div().flex_1().min_h_0().px_2().on_key_down(delete).child(List::new(&sort)))
                .child(crate::sort_list::footer(&sort, cx))
                .into_any_element();
        }
        let muted = cx.theme().muted_foreground;
        let delegate = self.state.read(cx).delegate();
        let count = if delegate.loading || delegate.error.is_some() {
            String::new()
        } else if delegate.query.is_empty() {
            delegate.shown_total().to_string()
        } else {
            tr!("sessions_all.of_total", shown = delegate.visible(), total = delegate.shown_total())
        };
        let offer = delegate.offer();
        let service = delegate.service_total();
        let show_service = delegate.show_service;
        let empty_computer = !delegate.loading && delegate.error.is_none() && delegate.rows.is_empty();
        let disabled_label = match &delegate.purpose {
            Purpose::Pin { title, .. } => tr!("sessions_all.pin_to_name", name = title),
            Purpose::Browse => t("sessions_all.create_project").to_string(),
        };

        let state = self.state.clone();
        let button = |id: &'static str, label: String, act: Act, primary: bool| {
            let state = state.clone();
            let button = Button::new(id).label(label).on_click(move |_, window, cx| {
                let act = act.clone();
                state.update(cx, |state, cx| {
                    state.delegate_mut().run(act, window, cx);
                    cx.notify();
                });
            });
            if primary { button.primary() } else { button.outline() }
        };
        let mut buttons: Vec<Button> = Vec::new();
        if offer.delete {
            let state = self.state.clone();
            buttons.push(Button::new("all-sessions-delete").outline().label(t("triage.delete_ellipsis")).on_click(move |_, window, cx| {
                confirm_delete_one(state.clone(), window, cx);
            }));
        }
        if let Some((label, act)) = offer.second {
            buttons.push(button("all-sessions-second", label, act, false));
        }
        match offer.main {
            Some((label, act)) => buttons.push(button("all-sessions-main", label, act, true)),
            None => buttons.push(Button::new("all-sessions-main").primary().label(disabled_label).disabled(true)),
        }
        let toggle = {
            let state = self.state.clone();
            move |checked: &bool, window: &mut Window, cx: &mut App| {
                let show = *checked;
                state.update(cx, |state, cx| set_show_service(state, show, window, cx));
            }
        };
        // With tabs the counts are on them; alone (choosing a session for a project) the count is by the title.
        let title = if tabs.is_some() || count.is_empty() { self.title.clone() } else { format!("{} · {count}", self.title) };
        v_flex()
            .h(height)
            .w_full()
            .child(header(title))
            .children(tabs)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .px_2()
                    .child(List::new(&self.state).search_placeholder(t("sessions_all.search_placeholder"))),
            )
            .when(!empty_computer, |this| {
                this.child(
                    h_flex()
                        .px_5()
                        .py_3()
                        .gap_3()
                        .flex_wrap()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w(px(220.))
                                .gap_1()
                                .child(
                                    Checkbox::new("all-sessions-service")
                                        .label(tr!("sessions_all.show_service", count = service))
                                        .checked(show_service)
                                        .on_click(toggle),
                                )
                                .when_some(offer.why, |this, (why, window_icon)| {
                                    this.child(
                                        h_flex()
                                            .items_start()
                                            .gap_1()
                                            .text_xs()
                                            .text_color(muted)
                                            .when(window_icon, |this| {
                                                this.child(Icon::new(AssetIcon::AppWindow).xsmall().flex_none().mt_0p5())
                                            })
                                            .child(div().flex_1().min_w_0().child(why)),
                                    )
                                }),
                        )
                        .child(h_flex().gap_2().ml_auto().children(buttons)),
                )
            })
            .into_any_element()
    }
}

/// Open the window. `known` — what Pult knows of the sessions now; `sort` — for the "No project" view (browsing
/// only), and whether it is shown first.
pub fn open(
    workspace: WeakEntity<Workspace>,
    purpose: Purpose,
    known: Known,
    sort: Option<(crate::triage::Known, Vec<crate::sort_list::Target>, bool)>,
    window: &mut Window,
    cx: &mut App,
) {
    let title = match &purpose {
        Purpose::Browse => t("triage.window_title").to_string(),
        Purpose::Pin { title, .. } => tr!("sessions_all.title_for_name", name = title),
    };
    let sorting = sort.as_ref().is_some_and(|(_, _, first)| *first);
    let sort = sort.map(|(known, targets, _)| {
        let workspace = workspace.clone();
        let state = cx.new(|cx| ListState::new(crate::sort_list::SortList::new(workspace, known, targets), window, cx));
        crate::sort_list::scan_into(state.clone(), window, cx);
        state
    });
    // Search only where a session is picked out of all of them for a project; browsing has none (owner's call).
    let searchable = matches!(purpose, Purpose::Pin { .. });
    let state = cx.new(|cx| ListState::new(Sessions::new(workspace, purpose, known), window, cx).searchable(searchable));
    scan_into(state.clone(), window, cx);
    let chrome = cx.new(|cx| {
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        if let Some(sort) = &sort {
            cx.observe(sort, |_, _, cx| cx.notify()).detach();
        }
        Chrome { state: state.clone(), sort, sorting, title, focused: false }
    });
    window.open_dialog(cx, move |dialog, _, _| {
        dialog.w(px(640.)).margin_top(px(64.)).p_0().close_button(false).child(chrome.clone())
    });
}

/// Where a project made from a session will live.
#[derive(Clone, Debug)]
pub enum Place {
    /// The session's folder becomes the project, named after the folder.
    Folder(PathBuf),
    /// The session worked inside this project's folder: it becomes a subproject. `ordinary` — the project isn't
    /// split yet, so its current conversation needs a name too.
    Inside { folder: String, ordinary: bool, taken: Vec<String> },
    /// No folder to use: a new one in the main folder, named by the person.
    New { root: PathBuf },
    /// No folder to use and no main folder yet: the person picks a folder.
    Pick,
}

/// The "Project from a session" window, over the list.
pub struct FromSession {
    workspace: WeakEntity<Workspace>,
    session: catalog::Session,
    label: String,
    /// The other sessions of the folder, for the project's previous ones (session, "DD.MM").
    rest: Vec<(String, String)>,
    place: Place,
    /// Folder names of Pult's projects: a second project of the same name can't be added.
    taken: Vec<String>,
    name: Entity<InputState>,
    main_name: Entity<InputState>,
}

impl FromSession {
    /// What is wrong now, shown under its field; `None` — the project can be made.
    fn issue(&self, cx: &App) -> Option<String> {
        let name = self.name.read(cx).value().trim().to_string();
        match &self.place {
            Place::Folder(path) => {
                let folder = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                self.taken.contains(&folder).then(|| tr!("sessions_all.name_taken_pick_folder", name = folder))
            }
            Place::Inside { taken, .. } => {
                if name.is_empty() {
                    None
                } else if taken.iter().any(|other| other.eq_ignore_ascii_case(&name)) {
                    Some(tr!("sessions_all.sub_taken", name = name))
                } else {
                    None
                }
            }
            Place::New { root } => {
                let folder = folder_name(&name);
                if folder.is_empty() {
                    None
                } else if folder.starts_with('.') || folder.contains('/') || folder.contains(':') {
                    Some(t("common.name_can_t_start_with").into())
                } else if self.taken.iter().any(|other| other == &folder) {
                    Some(tr!("sessions_all.name_taken", name = folder))
                } else if root.join(&folder).exists() {
                    Some(tr!("dialogs.folder_root_name_already_exists", root = display_path(root), name = folder))
                } else {
                    None
                }
            }
            Place::Pick => None,
        }
    }

    fn ready(&self, cx: &App) -> bool {
        let named = !self.name.read(cx).value().trim().is_empty();
        let main_named = !self.main_name.read(cx).value().trim().is_empty();
        self.issue(cx).is_none()
            && match &self.place {
                Place::Folder(_) => true,
                Place::Inside { ordinary, .. } => named && (!ordinary || main_named),
                Place::New { .. } => named,
                Place::Pick => false,
            }
    }

    /// What to make, once everything is filled in: the workspace, the session, where, the names.
    #[allow(clippy::type_complexity)]
    fn request(&self, cx: &App) -> Option<(WeakEntity<Workspace>, String, Place, String, String, Vec<(String, String)>)> {
        self.ready(cx).then(|| {
            (
                self.workspace.clone(),
                self.session.id.clone(),
                self.place.clone(),
                self.name.read(cx).value().trim().to_string(),
                self.main_name.read(cx).value().trim().to_string(),
                self.rest.clone(),
            )
        })
    }

    fn pick_folder(&self, window: &mut Window, cx: &mut App) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t("common.choose").into()),
        });
        let (workspace, session, label, rest) = (self.workspace.clone(), self.session.clone(), self.label.clone(), self.rest.clone());
        window
            .spawn(cx, async move |cx| {
                if let Ok(Ok(Some(mut paths))) = paths.await
                    && let Some(path) = paths.pop()
                {
                    let _ = cx.update(|window, cx| {
                        // The window is drawn again for the chosen folder.
                        window.close_dialog(cx);
                        let _ = workspace.update(cx, |this, cx| this.open_project_from_folder(session, label, rest, path, window, cx));
                    });
                }
            })
            .detach();
    }
}

impl Render for FromSession {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let issue = self.issue(cx);
        let ready = self.ready(cx);
        let summary = {
            let (who, text) = match &self.session.last {
                Some(Said { by: Speaker::Person, text }) => (Some(t("sessions_all.you")), text.clone()),
                Some(Said { by: Speaker::Claude, text }) => (Some(t("sessions_all.claude")), text.clone()),
                None => (None, String::new()),
            };
            v_flex()
                .gap_0p5()
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.border)
                .bg(theme.muted)
                .child(div().truncate().font_medium().child(self.label.clone()))
                .child(
                    h_flex()
                        .gap_1()
                        .text_sm()
                        .text_color(muted)
                        .when_some(who, |this, who| this.child(div().flex_none().font_medium().child(who)))
                        .child(div().min_w_0().truncate().child(text)),
                )
        };
        let field = |label: &'static str, input: &Entity<InputState>, problem: Option<String>| {
            v_flex()
                .gap_1p5()
                .child(div().child(label))
                .child(Input::new(input))
                .when_some(problem, |this, problem| {
                    this.child(
                        h_flex()
                            .gap_1p5()
                            .text_xs()
                            .text_color(danger)
                            .child(Icon::new(IconName::CircleX).xsmall())
                            .child(SharedString::from(problem)),
                    )
                })
        };
        let note = |text: String| div().text_sm().text_color(muted).child(text);
        let other = {
            let this = cx.entity().downgrade();
            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.pick_folder(window, cx));
            }
        };
        let other_button = |primary: bool| {
            let button = Button::new("from-session-folder").label(if primary {
                t("sessions_all.choose_folder")
            } else {
                t("sessions_all.other_folder")
            });
            let button = if primary { button.outline() } else { button.ghost() };
            button.on_click(other.clone())
        };
        let body = match &self.place {
            Place::Folder(path) => {
                let folder = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                v_flex()
                    .gap_2()
                    .child(note(tr!("sessions_all.project_is_folder", name = folder, path = display_path(path))))
                    .when_some(issue.clone(), |this, issue| {
                        this.child(
                            h_flex()
                                .gap_1p5()
                                .text_xs()
                                .text_color(danger)
                                .child(Icon::new(IconName::CircleX).xsmall())
                                .child(SharedString::from(issue)),
                        )
                    })
                    .child(h_flex().child(other_button(false)))
            }
            Place::Inside { folder, ordinary, .. } => v_flex()
                .gap_3()
                .child(note(tr!("sessions_all.becomes_subproject", name = folder)))
                .child(field(t("sessions_all.subproject_name"), &self.name, issue.clone()))
                .when(*ordinary, |this| {
                    this.child(field(
                        Box::leak(tr!("sessions_all.current_session_name", name = folder).into_boxed_str()),
                        &self.main_name,
                        None,
                    ))
                })
                .child(h_flex().child(other_button(false))),
            Place::New { root } => {
                let value = self.name.read(cx).value().to_string();
                let folder = folder_name(&value);
                let shown = if folder.is_empty() { "…".to_string() } else { folder };
                v_flex()
                    .gap_3()
                    .child(field(t("dialogs.name"), &self.name, issue.clone()))
                    .child(note(tr!("sessions_all.new_folder", path = format!("{}/{shown}", display_path(root)))))
                    .child(h_flex().child(other_button(false)))
            }
            Place::Pick => v_flex()
                .gap_3()
                .child(note(t("sessions_all.pick_folder_text").to_string()))
                .child(h_flex().child(other_button(true))),
        };
        let title = match &self.place {
            Place::Inside { .. } => t("sessions_all.new_subproject_title"),
            _ => t("sessions_all.new_project_title"),
        };
        let ok_label = match &self.place {
            Place::Inside { folder, .. } => tr!("sessions_all.add_to_name", name = folder),
            _ => t("sessions_all.create_project_button").to_string(),
        };
        v_flex()
            .gap_4()
            .on_action(|_: &InputEscape, window, cx| window.close_dialog(cx))
            .child(div().text_base().font_semibold().child(title))
            .child(summary)
            .child(body)
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(div().flex_none().child(
                        DialogClose::new().child(Button::new("from-session-cancel").outline().label(t("common.cancel"))),
                    ))
                    .child(div().flex_none().child(
                        DialogAction::new().child(
                            Button::new("from-session-create").primary().label(ok_label).disabled(!ready),
                        ),
                    )),
            )
    }
}

impl Focusable for FromSession {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.name.focus_handle(cx)
    }
}

/// A short name for a project from a session's title: its first words.
fn suggested_name(label: &str) -> String {
    let mut name = String::new();
    for word in label.split_whitespace() {
        if name.chars().count() + word.chars().count() > 32 {
            break;
        }
        if !name.is_empty() {
            name.push(' ');
        }
        name.push_str(word);
    }
    if name.is_empty() { label.chars().take(32).collect() } else { name }
}

/// Open "Project from a session" over the list.
#[allow(clippy::too_many_arguments)]
pub fn open_from_session(
    workspace: WeakEntity<Workspace>,
    session: catalog::Session,
    label: String,
    rest: Vec<(String, String)>,
    place: Place,
    taken: Vec<String>,
    window: &mut Window,
    cx: &mut App,
) {
    let suggested = suggested_name(&label);
    // Only a window with a name to type puts the keyboard into it; otherwise Enter and Esc belong to the window.
    let typed = matches!(place, Place::Inside { .. } | Place::New { .. });
    let name = cx.new(|cx| {
        let mut state = InputState::new(window, cx);
        state.set_value(suggested, window, cx);
        state
    });
    let main_name = cx.new(|cx| {
        let mut state = InputState::new(window, cx);
        state.set_value(t("sessions_all.main_subproject"), window, cx);
        state
    });
    let content = cx.new(|cx| {
        cx.observe(&name, |_, _, cx| cx.notify()).detach();
        cx.observe(&main_name, |_, _, cx| cx.notify()).detach();
        FromSession { workspace, session, label, rest, place, taken, name: name.clone(), main_name }
    });
    let focus_once = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus_once.replace(false) && typed {
            name.update(cx, |input, cx| input.select_all(window, cx));
            name.focus_handle(cx).focus(window, cx);
        }
        let content_for_ok = content.clone();
        dialog.w(px(440.)).close_button(false).child(content.clone()).on_ok(move |_, window, cx| {
            let Some((workspace, session, place, name, main_name, rest)) = content_for_ok.read(cx).request(cx) else {
                return false;
            };
            workspace
                .update(cx, |this, cx| this.create_from_session(&session, place, &name, &main_name, &rest, window, cx))
                .unwrap_or(false)
        })
    });
}

/// The folder a session can keep as its project's: it exists and is not a home, temporary or system folder.
pub fn usable_folder(cwd: Option<&Path>) -> Option<PathBuf> {
    let cwd = cwd?;
    let home = dirs::home_dir().unwrap_or_default();
    let unusable = cwd == home
        || cwd.parent().is_none()
        || catalog::is_temporary(cwd)
        || cwd.starts_with(home.join(".claude"))
        || cwd.starts_with(home.join("Library"))
        || cwd.components().count() <= 2;
    (!unusable && cwd.is_dir()).then(|| cwd.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_made_of_the_first_words() {
        assert_eq!(suggested_name("Перенос отчётов на новый шаблон"), "Перенос отчётов на новый шаблон");
        assert_eq!(suggested_name("Сверка платёжных статусов с банком за третий квартал"), "Сверка платёжных статусов с");
        assert_eq!(suggested_name(&"а".repeat(50)).chars().count(), 32);
    }

    #[test]
    fn home_temporary_and_missing_folders_are_not_kept() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(usable_folder(Some(&home)), None);
        assert_eq!(usable_folder(Some(Path::new("/private/tmp/probe"))), None);
        assert_eq!(usable_folder(Some(Path::new("/"))), None);
        assert_eq!(usable_folder(Some(&home.join("no-such-folder-for-pult"))), None);
        assert_eq!(usable_folder(None), None);
        let here = std::env::current_dir().unwrap();
        assert_eq!(usable_folder(Some(&here)).as_deref(), Some(here.as_path()));
    }
}
