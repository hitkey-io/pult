//! Quitting and updating while sessions are mid-turn.
//!
//! Every session runs in Pult's own terminal, so quitting (or installing an update, which quits) stops them all.
//! With no turn going on Pult just quits: `run.json` (`runs.rs`) already says which sessions ran, and they start again
//! at the next launch. With turns going on, a window asks first: cancel, quit now (the turns are cut off and continued
//! after the launch), or quit once they are done — then a second window counts down the sessions still answering.

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::DialogFooter,
    h_flex,
    progress::Progress,
    spinner::Spinner,
    v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FontWeight, IntoElement, ParentElement as _, Render, Styled as _, WeakEntity, Window,
    div, prelude::FluentBuilder as _, px,
};

use crate::i18n::t;
use crate::workspace::Workspace;

/// Why Pult is going away: the texts differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Quit,
    Update,
}

/// What runs once the sessions are closed: quit, or swap in the update.
pub type Then = Box<dyn FnOnce(&mut App)>;

/// A session answering when Pult was asked to quit: its project's title and whether it waits for a decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Busy {
    pub title: String,
    pub waiting: bool,
}

enum Phase {
    Ask,
    /// Quitting once these are done; `total` — how many there were.
    Waiting { total: usize },
    Leaving,
}

pub struct ExitView {
    workspace: WeakEntity<Workspace>,
    exit: Exit,
    busy: Vec<Busy>,
    phase: Phase,
    then: Option<Then>,
    /// Runs when the person cancels (the update goes back to "available").
    cancelled: Option<Then>,
}

/// Quit or update: right away when no turn is going on, after asking when some are. `cancelled` runs if the person
/// cancels.
pub fn request(exit: Exit, then: Then, cancelled: Option<Then>, cx: &mut App) {
    // After the current update: the caller may be in the middle of updating the workspace this reads.
    cx.defer(move |cx| request_now(exit, then, cancelled, cx));
}

fn request_now(exit: Exit, then: Then, cancelled: Option<Then>, cx: &mut App) {
    let Some((workspace, window)) = crate::main_workspace(cx) else {
        then(cx);
        return;
    };
    let busy = workspace.read(cx).busy_sessions();
    if busy.is_empty() {
        leave(workspace.downgrade(), then, cx);
        return;
    }
    let _ = window.update(cx, |_, window, cx| {
        let view = cx.new(|_| ExitView { workspace: workspace.downgrade(), exit, busy, phase: Phase::Ask, then: Some(then), cancelled });
        show(view, window, cx);
    });
}

/// Close every session (their state is in `run.json`), then quit or update.
fn leave(workspace: WeakEntity<Workspace>, then: Then, cx: &mut App) {
    let Ok(task) = workspace.update(cx, |workspace, cx| workspace.shutdown(cx)) else {
        then(cx);
        return;
    };
    cx.spawn(async move |cx| {
        task.await;
        cx.update(|cx| then(cx));
    })
    .detach();
}

impl ExitView {
    /// Cancelled (the button or Esc): nothing leaves later.
    fn cancel(&mut self, cx: &mut Context<Self>) {
        if matches!(self.phase, Phase::Leaving) {
            return;
        }
        self.phase = Phase::Ask;
        self.then = None;
        if let Some(cancelled) = self.cancelled.take() {
            cancelled(cx);
        }
        cx.notify();
    }

    fn now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.phase = Phase::Leaving;
        cx.notify();
        window.close_dialog(cx);
        if let Some(then) = self.then.take() {
            leave(self.workspace.clone(), then, cx);
        }
    }

    fn when_done(&mut self, cx: &mut Context<Self>) {
        self.phase = Phase::Waiting { total: self.busy.len() };
        cx.notify();
        // Every half second: who is still answering. The last one done — Pult leaves by itself.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
                let Ok(going) = this.update(cx, |this, cx| {
                    if !matches!(this.phase, Phase::Waiting { .. }) {
                        return false;
                    }
                    this.busy = this.workspace.read_with(cx, |workspace, _| workspace.busy_sessions()).unwrap_or_default();
                    cx.notify();
                    true
                }) else {
                    break;
                };
                if !going {
                    break;
                }
                let done = this.update(cx, |this, _| this.busy.is_empty()).unwrap_or(false);
                if done {
                    let _ = this.update_in(cx, |this, window, cx| this.now(window, cx));
                    break;
                }
            }
        })
        .detach();
    }
}

fn names(busy: &[Busy]) -> String {
    busy.iter()
        .map(|busy| if busy.waiting { tr!("exit.waiting_name", name = busy.title) } else { busy.title.clone() })
        .collect::<Vec<_>>()
        .join(", ")
}

impl Render for ExitView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        match self.phase {
            Phase::Ask => div()
                .text_sm()
                .text_color(muted)
                .child(match (self.exit, self.busy.len() == 1) {
                    (Exit::Quit, true) => tr!("exit.ask_quit_one", names = names(&self.busy)),
                    (Exit::Quit, false) => tr!("exit.ask_quit", names = names(&self.busy)),
                    (Exit::Update, true) => tr!("exit.ask_update_one", names = names(&self.busy)),
                    (Exit::Update, false) => tr!("exit.ask_update", names = names(&self.busy)),
                })
                .into_any_element(),
            Phase::Waiting { total } => {
                let left = self.busy.len();
                let done = total.saturating_sub(left);
                v_flex()
                    .gap_3()
                    .text_sm()
                    .child(Progress::new("exit-progress").value(if total == 0 { 100. } else { done as f32 * 100. / total as f32 }))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_start()
                            .text_color(muted)
                            .child(Spinner::new().small())
                            .child(div().flex_1().min_w_0().child(tr!("exit.left", left = left, total = total, names = names(&self.busy)))),
                    )
                    .into_any_element()
            }
            Phase::Leaving => h_flex().gap_2().text_sm().text_color(muted).child(Spinner::new().small()).child(t("exit.leaving")).into_any_element(),
        }
    }
}

fn show(view: Entity<ExitView>, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, _, cx| {
        let state = view.read(cx);
        let update = state.exit == Exit::Update;
        let title = match state.phase {
            Phase::Ask => crate::i18n::count(state.busy.len() as u64, "exit.sessions_working"),
            Phase::Waiting { .. } if update => t("exit.waiting_title_update").to_string(),
            Phase::Waiting { .. } => t("exit.waiting_title_quit").to_string(),
            Phase::Leaving => t("exit.leaving").to_string(),
        };
        let cancel = {
            let view = view.clone();
            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                view.update(cx, |view, cx| view.cancel(cx));
                window.close_dialog(cx);
            }
        };
        let now = {
            let view = view.clone();
            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| view.update(cx, |view, cx| view.now(window, cx))
        };
        let when_done = {
            let view = view.clone();
            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut App| view.update(cx, |view, cx| view.when_done(cx))
        };
        let now_label = if update { t("exit.update_now") } else { t("exit.quit_now") };
        let footer = match state.phase {
            Phase::Ask => Some(
                DialogFooter::new()
                    .child(Button::new("exit-cancel").outline().label(t("common.cancel")).on_click(cancel))
                    .child(Button::new("exit-now").outline().label(now_label).on_click(now))
                    .child(
                        Button::new("exit-when-done")
                            .primary()
                            .label(if update { t("exit.update_when_done") } else { t("exit.quit_when_done") })
                            .on_click(when_done),
                    ),
            ),
            Phase::Waiting { .. } => Some(
                DialogFooter::new()
                    .child(Button::new("exit-cancel").outline().label(t("common.cancel")).on_click(cancel))
                    .child(Button::new("exit-now").outline().label(now_label).on_click(now)),
            ),
            Phase::Leaving => None,
        };
        let leaving = matches!(state.phase, Phase::Leaving);
        dialog
            .w(px(480.))
            .close_button(false)
            .keyboard(!leaving)
            .overlay_closable(false)
            .on_cancel({
                // Esc: the same as Cancel — nothing quits later.
                let view = view.clone();
                move |_, _, cx| {
                    view.update(cx, |view, cx| view.cancel(cx));
                    true
                }
            })
            .title(div().text_base().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(view.clone())
            .when_some(footer, |dialog, footer| dialog.footer(footer))
    });
}

/// For checking the look without sessions: `PULT_DIALOG=exit-ask|exit-wait|exit-update`.
pub fn demo(workspace: WeakEntity<Workspace>, kind: &str, window: &mut Window, cx: &mut App) {
    let busy = vec![
        Busy { title: "MAPLE".into(), waiting: false },
        Busy { title: "WILLOW › Roadmap".into(), waiting: true },
        Busy { title: "LOTUS".into(), waiting: false },
    ];
    let (exit, phase) = match kind {
        "exit-wait" => (Exit::Quit, Phase::Waiting { total: 3 }),
        "exit-update" => (Exit::Update, Phase::Ask),
        _ => (Exit::Quit, Phase::Ask),
    };
    let busy = if matches!(phase, Phase::Waiting { .. }) { busy[1..].to_vec() } else { busy };
    let view = cx.new(|_| ExitView { workspace, exit, busy, phase, then: None, cancelled: None });
    show(view, window, cx);
}
