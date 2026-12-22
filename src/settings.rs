//! "Settings" window (⌘,): a separate window, as is customary on macOS, built on the GPUI Kit `Settings` component.
//! "General" — theme and terminal font size, "Folders" — the main folder (one for all of Pult),
//! "Sync" — the server Claude Code sessions are sent to (`crate::sync`).

use std::time::{Duration, UNIX_EPOCH};

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, TitleBar, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    progress::Progress,
    h_flex,
    alert::Alert,
    input::{Escape as InputEscape, Input, InputEvent, InputState, OtpEvent, OtpInput, OtpState},
    label::Label,
    menu::{DropdownMenu as _, PopupMenuItem},
    setting::{NumberFieldOptions, SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, Settings},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render, SharedString,
    Styled as _, Subscription, WeakEntity, Window, WindowBounds, WindowOptions, div, prelude::FluentBuilder as _, px, size,
};
use gpui_kit::assets::IconName as AssetIcon;

use crate::fclaude;
use crate::i18n::{LangPref, count, t};
use crate::lsp;
use crate::models;
use crate::projects::{ThemePref, display_path};
use crate::rename::{self, Target};
use crate::sessions;
use crate::sync;
use crate::terminal::profile;
use crate::update::{self, Phase as UpdatePhase};
use crate::workspace::Workspace;

/// Step of connecting to the sync server.
enum Phase {
    /// Not connected: the address field.
    Off,
    /// Server found and sent the owner a code: the code field.
    Code { address: String, api: String, pairing: String, server: String, via: String, code: Entity<OtpState>, _watch: Subscription },
    On,
}

/// The "Sync" page.
struct SyncUi {
    address: Entity<InputState>,
    phase: Phase,
    /// A request to the server is in progress (lookup, confirmation, disconnect).
    busy: bool,
    /// A push started by the "Send now" button is in progress.
    pushing: bool,
    /// What failed on the current step; shown next to that step's field.
    error: Option<String>,
    /// How much the server stores and how much free space it has.
    server: Option<(u64, u64)>,
    ticks: u32,
    /// Time of the last successful push the window has already seen.
    sent_at: u64,
}

/// Where the check of a provider's key stands (GLM, MiniMax).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Check {
    Idle,
    Checking,
    Ok,
    Rejected,
    Offline,
    /// The provider accepts the key, but a request has nothing to charge (MiniMax).
    NoBalance,
}

/// The "Models" page.
struct ModelsUi {
    key: Entity<InputState>,
    check: Check,
    /// "Connect GLM…" was pressed: the plan and key fields are shown though no key is saved yet.
    connecting: bool,
    /// MiniMax's key field, its check and its "Connect MiniMax…", the same as GLM's.
    mm_key: Entity<InputState>,
    mm_check: Check,
    mm_connecting: bool,
    /// DeepSeek's, the same again.
    ds_key: Entity<InputState>,
    ds_check: Check,
    ds_connecting: bool,
    /// Bedrock's key field, its check and its "Connect Bedrock…", the same again; and the check of each of its two
    /// models (they are chosen from a list, and AWS can list a model the account can't use).
    br_key: Entity<InputState>,
    br_check: Check,
    br_connecting: bool,
    br_main: ModelState,
    br_small: ModelState,
    /// The login shell sets its own `ANTHROPIC_*` variables (found once, in the background).
    shell_env: bool,
    /// The login shell sends Claude Code to Bedrock (`CLAUDE_CODE_USE_BEDROCK`, `AWS_BEARER_TOKEN_BEDROCK`).
    bedrock_shell: bool,
}

/// Where the check of a chosen Bedrock model stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ModelState {
    Idle,
    Checking,
    Open,
    Closed,
    Offline,
}

impl From<models::ModelCheck> for ModelState {
    fn from(check: models::ModelCheck) -> Self {
        match check {
            models::ModelCheck::Open => ModelState::Open,
            models::ModelCheck::Closed => ModelState::Closed,
            models::ModelCheck::Rejected | models::ModelCheck::Offline => ModelState::Offline,
        }
    }
}

/// The "Languages" page: what is in place per language (`None` — still checking), the step each install is on,
/// what failed.
struct LanguagesUi {
    statuses: Option<Vec<lsp::Status>>,
    busy: std::collections::HashMap<&'static str, Option<lsp::Step>>,
    errors: std::collections::HashMap<&'static str, lsp::Failure>,
}

/// The "Fuck Claude" page: what this computer chose and has, the newest published build, an install in progress.
struct FclaudeUi {
    settings: fclaude::Settings,
    present: bool,
    latest: Option<fclaude::Build>,
    checking: bool,
    failure: Option<fclaude::Failure>,
    install: Option<FclaudeInstall>,
}

/// An install or update on its way: bytes received of the build's size, the cancel flag, checking once downloaded.
struct FclaudeInstall {
    received: std::sync::Arc<std::sync::atomic::AtomicU64>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    total: u64,
    first: bool,
}

/// The index of the "Fuck Claude" page.
pub const FCLAUDE_PAGE: usize = 5;

/// The index of the "Models" page: Settings opened from the chip in the title bar lands on it.
pub const MODELS_PAGE: usize = 1;

pub struct SettingsView {
    workspace: WeakEntity<Workspace>,
    sync: SyncUi,
    models: ModelsUi,
    languages: LanguagesUi,
    fclaude: FclaudeUi,
    /// The page the window was opened on.
    start_page: SelectIndex,
    _subscriptions: Vec<Subscription>,
}

pub fn projects_label(n: usize) -> String {
    count(n as u64, "settings.count_project")
}

fn files_label(n: u64) -> String {
    count(n, "settings.count_file").replacen(&n.to_string(), &grouped(n), 1)
}

/// Digit groups: a narrow no-break space in Russian ("1 240"), a comma in English ("1,240").
fn grouped(number: u64) -> String {
    let separator = if crate::i18n::is_ru() { '\u{202f}' } else { ',' };
    let digits = number.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(separator);
        }
        out.push(digit);
    }
    out
}

/// What is happening with sending right now.
enum SyncState {
    Sending(String),
    Failed(String),
    Idle(String),
}

fn sync_state(status: &sync::Status, pushing: bool) -> SyncState {
    if status.pending > 0 {
        return SyncState::Sending(tr!("settings.pending_left_to_send", pending = files_label(status.pending)));
    }
    if pushing {
        return SyncState::Sending(t("settings.sending").into());
    }
    if let Some(error) = &status.error
        && status.error_at >= status.ok_at
    {
        return SyncState::Failed(error.clone());
    }
    match status.ok_at {
        0 => SyncState::Idle(t("settings.nothing_sent_yet").into()),
        at => {
            let when = sessions::ago(UNIX_EPOCH + Duration::from_secs(at));
            let when = if when == t("sessions.just_now") { t("settings.just_now").to_string() } else { when };
            let mut text = tr!("settings.all_sent_when", when = when);
            if status.skipped > 0 {
                text.push_str(&tr!("settings.too_large_to_send_skipped", skipped = files_label(status.skipped)));
            }
            SyncState::Idle(text)
        }
    }
}

impl SettingsView {
    fn general(&self, cx: &mut Context<Self>) -> SettingPage {
        let workspace = self.workspace.clone();
        let (read, write) = (workspace.clone(), workspace.clone());
        let (lang_read, lang_write) = (workspace.clone(), workspace.clone());
        let (term_read, term_write) = (workspace.clone(), workspace.clone());
        let (theme_read, theme_write) = (workspace.clone(), workspace);
        let page = SettingPage::new(t("settings.general")).icon(Icon::new(AssetIcon::SlidersHorizontal)).group(
            // No group titles: in Settings a group title becomes a sub-item in the sidebar,
            // and we don't want those there.
            SettingGroup::new()
                .item(
                    SettingItem::new(
                        t("settings.theme"),
                        SettingField::dropdown(
                            vec![
                                ("system".into(), t("settings.system").into()),
                                ("light".into(), t("settings.light").into()),
                                ("dark".into(), t("settings.dark").into()),
                            ],
                            move |cx| {
                                let pref = theme_read
                                    .upgrade()
                                    .map(|workspace| workspace.read(cx).theme_pref())
                                    .unwrap_or_default();
                                match pref {
                                    ThemePref::System => "system".into(),
                                    ThemePref::Light => "light".into(),
                                    ThemePref::Dark => "dark".into(),
                                }
                            },
                            move |value, cx| {
                                let pref = match value.as_ref() {
                                    "light" => ThemePref::Light,
                                    "dark" => ThemePref::Dark,
                                    _ => ThemePref::System,
                                };
                                if let Some(workspace) = theme_write.upgrade() {
                                    workspace.update(cx, |workspace, cx| workspace.set_theme(pref, cx));
                                }
                            },
                        ),
                    )
                    .description(t("settings.terminal_always_uses_iterm2_colors")),
                )
                .item(
                    // Language names — each in its own language, so someone who can't read the other one can still find it.
                    SettingItem::new(
                        t("settings.language"),
                        SettingField::dropdown(
                            vec![
                                ("system".into(), t("settings.system").into()),
                                ("ru".into(), "Русский".into()),
                                ("en".into(), "English".into()),
                            ],
                            move |cx| {
                                let pref = lang_read
                                    .upgrade()
                                    .map(|workspace| workspace.read(cx).language_pref())
                                    .unwrap_or_default();
                                match pref {
                                    LangPref::System => "system".into(),
                                    LangPref::Ru => "ru".into(),
                                    LangPref::En => "en".into(),
                                }
                            },
                            move |value, cx| {
                                let pref = match value.as_ref() {
                                    "ru" => LangPref::Ru,
                                    "en" => LangPref::En,
                                    _ => LangPref::System,
                                };
                                if let Some(workspace) = lang_write.upgrade() {
                                    workspace.update(cx, |workspace, cx| workspace.set_language(pref, cx));
                                }
                            },
                        ),
                    )
                    .description(t("settings.system_russian_if_macos_is")),
                )
                .item(
                    SettingItem::new(
                        t("settings.terminal_theme"),
                        SettingField::dropdown(
                            vec![
                                ("dark".into(), t("settings.terminal_dark").into()),
                                ("light".into(), t("settings.terminal_light").into()),
                            ],
                            move |cx| {
                                let theme = term_read.upgrade().map(|workspace| workspace.read(cx).terminal_theme()).unwrap_or_default();
                                match theme {
                                    profile::Theme::Dark => "dark".into(),
                                    profile::Theme::Light => "light".into(),
                                }
                            },
                            move |value, cx| {
                                let theme = if value.as_ref() == "light" { profile::Theme::Light } else { profile::Theme::Dark };
                                if let Some(workspace) = term_write.upgrade() {
                                    workspace.update(cx, |workspace, cx| workspace.set_terminal_theme(theme, cx));
                                }
                            },
                        ),
                    )
                    .description(t("settings.terminal_theme_description")),
                )
                .item(
                    SettingItem::new(
                        t("settings.terminal_font_size"),
                        SettingField::number_input(
                            NumberFieldOptions {
                                min: f64::from(profile::MIN_FONT_SIZE),
                                max: f64::from(profile::MAX_FONT_SIZE),
                                step: 1.,
                            },
                            move |cx| {
                                read.upgrade()
                                    .map(|workspace| f64::from(workspace.read(cx).font_size(cx)))
                                    .unwrap_or(f64::from(profile::FONT_SIZE))
                            },
                            move |size, cx| {
                                if let Some(workspace) = write.upgrade() {
                                    workspace.update(cx, |workspace, cx| workspace.set_font_size(size as f32, cx));
                                }
                            },
                        )
                        .default_value(f64::from(profile::FONT_SIZE)),
                    )
                    .description(t("settings.same_as_0_in_terminal")),
                ),
        )
        .group(self.updates(cx));
        #[cfg(target_os = "macos")]
        let page = page.group(Self::screen_capture());
        page
    }

    #[cfg(target_os = "macos")]
    /// "Screen recording": whether programs in sessions may record the screen; macOS doesn't list Pult by itself,
    /// so the button opens the page and shows Pult in Finder.
    fn screen_capture() -> SettingGroup {
        let allowed = crate::privacy::screen_capture_allowed();
        SettingGroup::new().item(SettingItem::render(move |_, _, cx| {
            let theme = cx.theme();
            h_flex()
                .w_full()
                .justify_between()
                .gap_3()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(Label::new(t("settings.screen_capture")).text_sm())
                        .child(div().text_sm().text_color(theme.muted_foreground).child(if allowed {
                            t("settings.screen_capture_on")
                        } else {
                            t("settings.screen_capture_off")
                        })),
                )
                .child(if allowed {
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .text_sm()
                        .child(Icon::new(AssetIcon::Check).small().text_color(theme.success))
                        .child(t("settings.screen_capture_allowed"))
                        .into_any_element()
                } else {
                    Button::new("screen-capture-open")
                        .outline()
                        .flex_shrink_0()
                        .label(t("settings.screen_capture_open"))
                        .on_click(|_, _, _| crate::privacy::open_screen_capture_settings())
                        .into_any_element()
                })
        }))
    }

    /// "Updates": the version and its status, "Check" / "Update…", automatic checks.
    fn updates(&self, cx: &mut Context<Self>) -> SettingGroup {
        let (phase, version, checked_at) = update::updater(cx)
            .map(|updater| {
                let state = updater.read(cx);
                (state.phase.clone(), state.release.as_ref().map(|release| release.version.clone()), state.checked_at)
            })
            .unwrap_or((UpdatePhase::Idle, None, 0));
        let new = version.clone().unwrap_or_default();
        let checked = match checked_at {
            0 => t("settings.not_checked_yet").to_string(),
            at => {
                let when = sessions::ago(UNIX_EPOCH + Duration::from_secs(at));
                if when == t("sessions.just_now") {
                    t("settings.checked_just_now").to_string()
                } else {
                    tr!("settings.checked_when", when = when)
                }
            }
        };
        let (line, problem): (SharedString, bool) = match &phase {
            UpdatePhase::Checking => (t("settings.checking").into(), false),
            UpdatePhase::Available => (tr!("settings.version_new_is_available", new = new).into(), false),
            UpdatePhase::Downloading | UpdatePhase::Verifying | UpdatePhase::Installing => {
                (tr!("settings.updating_to_new", new = new).into(), false)
            }
            UpdatePhase::CheckFailed(error) => (error.clone(), true),
            UpdatePhase::Failed(_) => {
                (tr!("settings.version_new_is_available_last", new = new).into(), false)
            }
            UpdatePhase::Idle if checked_at == 0 => (t("settings.updates_haven_t_been_checked").into(), false),
            UpdatePhase::Latest | UpdatePhase::Idle => (tr!("settings.latest_version_checked", checked = checked).into(), false),
        };
        let spinning = matches!(phase, UpdatePhase::Checking | UpdatePhase::Downloading | UpdatePhase::Verifying | UpdatePhase::Installing);
        let offer = version.is_some() && !matches!(phase, UpdatePhase::Latest | UpdatePhase::Checking | UpdatePhase::CheckFailed(_));
        let row = SettingItem::render(move |_, _, cx| {
            let color = if problem { cx.theme().danger } else { cx.theme().muted_foreground };
            h_flex()
                .w_full()
                .justify_between()
                .gap_3()
                .child(
                    v_flex().flex_1().min_w_0().child(Label::new(tr!("settings.version_env", env = env!("CARGO_PKG_VERSION"))).text_sm()).child(
                        h_flex()
                            .items_start()
                            .gap_1p5()
                            .text_sm()
                            .text_color(color)
                            .when(spinning, |row| row.child(div().mt_0p5().child(Spinner::new().small())))
                            .when(problem, |row| row.child(Icon::new(AssetIcon::TriangleAlert).small().mt_0p5().text_color(color)))
                            .child(div().flex_1().min_w_0().child(line.clone())),
                    ),
                )
                .child(if offer {
                    Button::new("update-offer").primary().label(t("common.update")).on_click(|_, window, cx| update::open_dialog(window, cx))
                } else {
                    Button::new("update-check")
                        .outline()
                        .label(t("settings.check"))
                        .disabled(spinning)
                        .on_click(|_, _, cx| update::check_now(update::Origin::Settings, cx))
                })
        });
        SettingGroup::new()
            .item(row)
            .item(
                SettingItem::new(
                    t("settings.check_automatically"),
                    SettingField::switch(|_| update::auto(), |on, _| update::set_auto(on)),
                )
                .description(t("settings.when_pult_starts_and_once")),
            )
    }

    fn folders(&self) -> SettingPage {
        let workspace = self.workspace.clone();
        SettingPage::new(t("settings.folders")).icon(Icon::new(AssetIcon::Folder)).group(
            SettingGroup::new()
                .title(t("common.main_folder"))
                .description(t("settings.one_for_all_of_pult"))
                .item(SettingItem::render(move |_, _, cx| {
                    let Some(entity) = workspace.upgrade() else {
                        return div().into_any_element();
                    };
                    let (root, count, empty, unchosen) = {
                        let workspace = entity.read(cx);
                        (workspace.root(), workspace.root_count(), !workspace.has_projects(), workspace.needs_root())
                    };
                    let workspace = workspace.clone();
                    let chooser = workspace.clone();
                    let from = root.clone();
                    let choose_label = if unchosen { t("workspace.choose_folder") } else { t("settings.choose_another") };
                    h_flex()
                        .w_full()
                        .gap_3()
                        .child(Icon::new(AssetIcon::Folder).small().text_color(cx.theme().muted_foreground))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .when(unchosen, |this| {
                                    this.child(div().text_sm().text_color(cx.theme().muted_foreground).child(t("settings.not_chosen")))
                                })
                                .when(!unchosen, |this| {
                                    this.child(
                                        div()
                                            .truncate()
                                            .font_family(cx.theme().mono_font_family.clone())
                                            .text_sm()
                                            .child(display_path(&root)),
                                    )
                                    .child(
                                        div().text_sm().text_color(cx.theme().muted_foreground).child(projects_label(count)),
                                    )
                                }),
                        )
                        // With no projects yet the main folder can simply be another one; with projects it is
                        // moved instead, so they stay inside it.
                        .when(empty, |this| {
                            this.child(Button::new("root-choose").outline().label(choose_label).on_click(
                                move |_, window, cx| {
                                    let paths = cx.prompt_for_paths(PathPromptOptions {
                                        files: false,
                                        directories: true,
                                        multiple: false,
                                        prompt: Some(t("common.choose").into()),
                                    });
                                    let workspace = chooser.clone();
                                    window
                                        .spawn(cx, async move |cx| {
                                            if let Ok(Ok(Some(mut paths))) = paths.await
                                                && let Some(path) = paths.pop()
                                            {
                                                let _ = cx.update(|window, cx| {
                                                    match workspace.update(cx, |workspace, cx| {
                                                        let result = workspace.set_root(path);
                                                        cx.notify();
                                                        result
                                                    }) {
                                                        Ok(Err(error)) => window.push_notification(error, cx),
                                                        _ => window.refresh(),
                                                    }
                                                });
                                            }
                                        })
                                        .detach();
                                },
                            ))
                        })
                        // Nothing to move until a folder is chosen.
                        .when(!unchosen, |this| {
                            this.child(Button::new("root-change").outline().label(t("settings.change")).on_click(
                                move |_, window, cx| {
                                    rename::open(workspace.clone(), Target::Root, from.clone(), window, cx);
                                },
                            ))
                        })
                        .into_any_element()
                })),
        )
    }

    // ───────────────────────── sync ─────────────────────────

    /// Find the server by address and ask it for a connection code.
    fn sync_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = self.sync.address.read(cx).value().trim().to_string();
        if address.is_empty() || self.sync.busy || !matches!(self.sync.phase, Phase::Off) {
            return;
        }
        self.sync.busy = true;
        self.sync.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let found = cx
                .background_spawn({
                    let address = address.clone();
                    async move {
                        let (found, api) = sync::discover(&address)?;
                        let pairing = sync::pair_start(&api, &sync::computer_name())?;
                        Ok::<_, String>((found.name, api, pairing))
                    }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.sync.busy = false;
                match found {
                    Ok((server, api, pairing)) => {
                        // The code field has as many digits as the server said; a complete code is sent automatically.
                        let code = cx.new(|cx| OtpState::new(pairing.digits, window, cx));
                        let watch = cx.subscribe_in(&code, window, |this, _, event: &OtpEvent, window, cx| match event {
                            OtpEvent::Complete => this.sync_confirm(window, cx),
                            OtpEvent::Change => {
                                this.sync.error = None;
                                cx.notify();
                            }
                            _ => {}
                        });
                        code.read(cx).focus_handle(cx).focus(window, cx);
                        this.sync.phase =
                            Phase::Code { address, api, pairing: pairing.id, server, via: pairing.via, code: code.clone(), _watch: watch };
                        // For checking the layout: `PULT_SYNC_CODE` — the code is already entered and sent.
                        if let Ok(preset) = std::env::var("PULT_SYNC_CODE") {
                            code.update(cx, |code, cx| code.set_value(preset, window, cx));
                            this.sync_confirm(window, cx);
                        }
                    }
                    Err(error) => this.sync.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Exchange the code for this computer's key, install the Claude Code hooks and start sending.
    fn sync_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Phase::Code { address, api, pairing, code, .. } = &self.sync.phase else {
            return;
        };
        let entered = code.read(cx).value().trim().to_string();
        if entered.chars().count() < code.read(cx).len() || self.sync.busy {
            return;
        }
        let (address, api, pairing, code) = (address.clone(), api.clone(), pairing.clone(), code.clone());
        self.sync.busy = true;
        self.sync.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let paths = sync::Paths::real();
                    sync::pair_finish(&paths, &address, &api, &sync::computer_name(), &pairing, &entered)?;
                    sync::install_hooks(&paths, &sync::hook_exe())?;
                    Ok::<_, String>(())
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.sync.busy = false;
                match result {
                    Ok(()) => {
                        this.sync.phase = Phase::On;
                        this.sync_push(cx);
                    }
                    Err(error) => {
                        // Wrong code: the field is cleared and focused again, the reason is shown under it.
                        code.update(cx, |code, cx| code.set_value("", window, cx));
                        code.read(cx).focus_handle(cx).focus(window, cx);
                        this.sync.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Go back to the server address.
    fn sync_cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync.phase = Phase::Off;
        self.sync.error = None;
        self.sync.address.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Send everything new now, without waiting for a hook or the periodic pass.
    fn sync_push(&mut self, cx: &mut Context<Self>) {
        if self.sync.pushing {
            return;
        }
        self.sync.pushing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let _ = cx.background_spawn(async { sync::push(&sync::Paths::real(), &sync::Scope::All) }).await;
            let _ = this.update(cx, |this, cx| {
                this.sync.pushing = false;
                this.sync_refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn sync_disconnect(&mut self, cx: &mut Context<Self>) {
        self.sync.busy = true;
        self.sync.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async { sync::disconnect(&sync::Paths::real()) }).await;
            let _ = this.update(cx, |this, cx| {
                this.sync.busy = false;
                match result {
                    Ok(()) => {
                        this.sync.server = None;
                        this.sync.phase = Phase::Off;
                    }
                    // Disconnect failed — the computer stays connected, the reason is shown under the server row.
                    Err(error) => this.sync.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Ask the server how much it stores.
    fn sync_refresh(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.sync.phase, Phase::On) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let server = cx.background_spawn(async { sync::server_status(&sync::Paths::real()) }).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(server) = server {
                    let number = |key: &str| server.get(key).and_then(|value| value.as_u64()).unwrap_or_default();
                    this.sync.server = Some((number("raw_bytes"), number("free_bytes")));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The "Sync" page. Steps: server address → connection code → status.
    /// Row titles and descriptions are the same size as regular settings rows (`SettingItem::new`),
    /// fields and buttons are regular size; a step's error sits under its field.
    fn sync_page(&self, cx: &mut Context<Self>) -> SettingPage {
        let view = cx.entity().downgrade();
        let busy = self.sync.busy;
        let error = self.sync.error.clone().map(SharedString::from);
        let group = SettingGroup::new().title(t("settings.server")).description(t("settings.pult_copies_claude_code_transcripts"));
        let group = match &self.sync.phase {
            Phase::Off => {
                let address = self.sync.address.clone();
                let empty = address.read(cx).value().trim().is_empty();
                group.item(SettingItem::render(move |_, _, cx| {
                    let view = view.clone();
                    v_flex().w_full().gap_3().child(Label::new(t("settings.server_address")).text_sm()).child(
                        v_flex()
                            .gap_2()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(div().flex_1().min_w_0().child(Input::new(&address).disabled(busy)))
                                    .child(
                                        Button::new("sync-connect")
                                            .primary()
                                            .label(t("settings.get_code"))
                                            .loading(busy)
                                            .disabled(empty || busy)
                                            .on_click(move |_, window, cx| {
                                                let _ = view.update(cx, |this, cx| this.sync_connect(window, cx));
                                            }),
                                    ),
                            )
                            .when_some(error.clone(), |this, error| this.child(problem(error, cx))),
                    )
                }))
            }
            Phase::Code { address, server, via, code, .. } => {
                let code = code.clone();
                let short = code.read(cx).value().chars().count() < code.read(cx).len();
                let (server, address) = (SharedString::from(server.clone()), SharedString::from(bare_address(address)));
                let hint: SharedString = if via == "telegram" {
                    t("settings.server_sent_you_code_in").into()
                } else {
                    t("settings.code_is_in_server_log").into()
                };
                group.item(server_row(server, address, None, None)).item(SettingItem::render(move |_, _, cx| {
                    let (confirm, cancel) = (view.clone(), view.clone());
                    v_flex()
                        .w_full()
                        .gap_3()
                        .child(
                            v_flex().child(Label::new(t("settings.connection_code")).text_sm()).child(
                                div().text_sm().text_color(cx.theme().muted_foreground).child(hint.clone()),
                            ),
                        )
                        .child(
                            v_flex()
                                .gap_2()
                                .child(
                                    // In a narrow window the buttons wrap under the code field and stay at the right edge.
                                    h_flex()
                                        .flex_wrap()
                                        .justify_between()
                                        .gap_3()
                                        .child(OtpInput::new(&code).groups(2).disabled(busy))
                                        .child(
                                            h_flex()
                                                .ml_auto()
                                                .gap_2()
                                                .child(Button::new("sync-cancel").outline().label(t("common.cancel")).disabled(busy).on_click(
                                                    move |_, window, cx| {
                                                        let _ = cancel.update(cx, |this, cx| this.sync_cancel(window, cx));
                                                    },
                                                ))
                                                .child(
                                                    Button::new("sync-confirm")
                                                        .primary()
                                                        .label(t("settings.connect"))
                                                        .loading(busy)
                                                        .disabled(short || busy)
                                                        .on_click(move |_, window, cx| {
                                                            let _ = confirm.update(cx, |this, cx| this.sync_confirm(window, cx));
                                                        }),
                                                ),
                                        ),
                                )
                                .when_some(error.clone(), |this, error| this.child(problem(error, cx))),
                        )
                }))
            }
            Phase::On => {
                let config = sync::config(&sync::Paths::real());
                let (server, address, computer) = config
                    .map(|config| (config.server_name, config.address, config.device_name))
                    .unwrap_or_default();
                let state = sync_state(&sync::status(&sync::Paths::real()), self.sync.pushing);
                let working = matches!(state, SyncState::Sending(_));
                let failed = matches!(state, SyncState::Failed(_));
                let state: SharedString = match state {
                    SyncState::Sending(text) | SyncState::Failed(text) | SyncState::Idle(text) => text.into(),
                };
                let stored: SharedString = match self.sync.server {
                    Some((raw, free)) => tr!("settings.raw_free_free", raw = sync::size_label(raw), free = sync::size_label(free)).into(),
                    None => "—".into(),
                };
                let computer = SharedString::from(computer);
                let (ask, push) = (view.clone(), view.clone());
                let title = SharedString::from(tr!("settings.disconnect_server", server = server));
                let off: RowRun = std::rc::Rc::new(move |window, cx| {
                    let (view, title) = (ask.clone(), title.clone());
                    window.open_alert_dialog(cx, move |alert, _, _| {
                        let view = view.clone();
                        alert
                            .title(title.clone())
                            .description(t("settings.this_computer_will_stop_sending"))
                            .show_cancel(true)
                            .cancel_text(t("common.cancel"))
                            .ok_text(t("settings.disconnect"))
                            .on_ok(move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| this.sync_disconnect(cx));
                                true
                            })
                    });
                });
                group
                    .item(server_row(server.into(), bare_address(&address).into(), Some((t("settings.disconnect_2"), busy, off)), error))
                    .item(SettingItem::render(move |_, _, cx| {
                        let push = push.clone();
                        // Yellow text on a light background is unreadable: on failure the text keeps its normal color, the icon warns.
                        let color = if failed { cx.theme().foreground } else { cx.theme().muted_foreground };
                        h_flex()
                            .w_full()
                            .justify_between()
                            .gap_3()
                            .child(
                                v_flex().flex_1().min_w_0().child(Label::new(t("settings.status")).text_sm()).child(
                                    h_flex()
                                        .items_start()
                                        .gap_1p5()
                                        .text_sm()
                                        .text_color(color)
                                        .when(working, |row| row.child(div().mt_0p5().child(Spinner::new().small())))
                                        .when(failed, |row| {
                                            row.child(Icon::new(AssetIcon::TriangleAlert).small().mt_0p5().text_color(cx.theme().warning))
                                        })
                                        .child(div().flex_1().min_w_0().child(state.clone())),
                                ),
                            )
                            .child(Button::new("sync-now").outline().label(t("settings.send_now")).disabled(working).on_click(
                                move |_, _, cx| {
                                    let _ = push.update(cx, |this, cx| this.sync_push(cx));
                                },
                            ))
                    }))
                    .item(
                        SettingItem::new(
                            t("code.setting"),
                            SettingField::switch(|_| crate::code::enabled(), |on, _| crate::code::set_enabled(on)),
                        )
                        .description(t("code.setting_description")),
                    )
                    .item(value_row(t("settings.this_computer"), computer))
                    .item(value_row(t("settings.on_server"), stored))
                    .footer(|_, _| {
                        t("settings.new_data_goes_to_server")
                    })
            }
        };
        SettingPage::new(t("settings.sync")).icon(Icon::new(AssetIcon::RefreshCw)).group(group)
    }
}

/// Change the saved model settings. The session files follow (sessions of GLM and MiniMax projects read them when
/// they start; running ones pick them up at their next restart).
fn edit_config(workspace: &WeakEntity<Workspace>, cx: &mut App, change: impl FnOnce(&mut models::Config)) {
    let paths = crate::sync::Paths::real();
    let mut config = models::load(&paths);
    change(&mut config);
    if models::save(&paths, &config).is_ok() {
        models::refresh_sessions(&paths);
    }
    let _ = workspace.update(cx, |workspace, cx| {
        workspace.refresh_models();
        cx.notify();
    });
}

fn model_options() -> Vec<(SharedString, SharedString)> {
    models::MODELS.iter().map(|name| ((*name).into(), (*name).into())).collect()
}

impl SettingsView {
    /// "Models": who Claude Code talks to, and what GLM is given.
    fn languages_refresh(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let statuses = cx.background_spawn(async { lsp::statuses() }).await;
            let _ = this.update(cx, |this, cx| {
                this.languages.statuses = Some(statuses);
                cx.notify();
            });
        })
        .detach();
    }

    /// "Install": every step in turn; one that is done already passes at once.
    fn languages_install(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(language) = lsp::language(id) else { return };
        if self.languages.busy.contains_key(id) {
            return;
        }
        self.languages.errors.remove(id);
        self.languages.busy.insert(id, Some(lsp::Step::Server));
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let mut failed = None;
            for step in lsp::STEPS {
                let _ = this.update(cx, |this, cx| {
                    this.languages.busy.insert(id, Some(step));
                    cx.notify();
                });
                if let Err(failure) = cx.background_spawn(async move { lsp::run_step(language, step) }).await {
                    failed = Some(failure);
                    break;
                }
            }
            let statuses = cx.background_spawn(async { lsp::statuses() }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.languages.busy.remove(id);
                this.languages.statuses = Some(statuses);
                match failed {
                    Some(failure) => {
                        this.languages.errors.insert(id, failure);
                    }
                    None => {
                        let restarted = this.languages_restart(cx);
                        window.push_notification(restart_note(tr!("lsp.done", name = language.name), "lsp.restart_pick", restarted), cx)
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn languages_remove(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(language) = lsp::language(id) else { return };
        if self.languages.busy.contains_key(id) {
            return;
        }
        self.languages.errors.remove(id);
        self.languages.busy.insert(id, None);
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_spawn(async move { lsp::remove(language) }).await;
            let statuses = cx.background_spawn(async { lsp::statuses() }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.languages.busy.remove(id);
                this.languages.statuses = Some(statuses);
                match result {
                    Err(failure) => {
                        this.languages.errors.insert(id, failure);
                    }
                    Ok(stays) => window.push_notification(
                        restart_note(match stays {
                            None => tr!("lsp.removed", name = language.name),
                            Some(reason) => {
                                let why = match reason {
                                    lsp::Stays::Xcode => t("lsp.stays_xcode"),
                                    lsp::Stays::Foreign => t("lsp.stays_foreign"),
                                };
                                tr!("lsp.removed_kept", name = language.name, server = language.server, why = why)
                            }
                        }, "lsp.restart_drop", this.languages_restart(cx)),
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Claude Code reads plugins and rules when a session starts: running sessions restart to see the change.
    fn languages_restart(&mut self, cx: &mut Context<Self>) -> (usize, usize) {
        self.workspace.update(cx, |workspace, cx| workspace.restart_for_tools(cx)).unwrap_or_default()
    }

    /// Read what is published (and what is on disk) again.
    fn fclaude_check(&mut self, cx: &mut Context<Self>) {
        if self.fclaude.checking {
            return;
        }
        self.fclaude.checking = true;
        self.fclaude.failure = self.fclaude.failure.filter(|failure| *failure != fclaude::Failure::NoNetwork);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let latest = cx.background_spawn(async { fclaude::latest() }).await;
            let _ = this.update(cx, |this, cx| {
                let data = sync::Paths::real().app;
                this.fclaude.checking = false;
                this.fclaude.settings = fclaude::settings(&data);
                this.fclaude.present = fclaude::present(&data);
                match latest {
                    Ok(build) => this.fclaude.latest = Some(build),
                    Err(failure) => {
                        if !this.fclaude.present {
                            this.fclaude.failure = Some(failure);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Install the newest build, or update to it.
    fn fclaude_install(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.fclaude.install.is_some() {
            return;
        }
        let Some(build) = self.fclaude.latest.clone() else {
            self.fclaude_check(cx);
            return;
        };
        let first = !self.fclaude.present;
        let received = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.fclaude.failure = None;
        self.fclaude.install = Some(FclaudeInstall { received: received.clone(), cancel: cancel.clone(), total: build.size, first });
        cx.notify();
        // The progress bar moves while the download runs.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let going = this.update(cx, |this, cx| {
                    cx.notify();
                    this.fclaude.install.is_some()
                });
                if !matches!(going, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let data = sync::Paths::real().app;
            let result = cx
                .background_spawn({
                    let build = build.clone();
                    async move { fclaude::install(&data, &build, &received, &cancel) }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let data = sync::Paths::real().app;
                this.fclaude.install = None;
                this.fclaude.settings = fclaude::settings(&data);
                this.fclaude.present = fclaude::present(&data);
                match result {
                    Ok(()) if first => window.push_notification(tr!("fclaude.installed", version = build.version), cx),
                    Ok(()) => {
                        let restarted = this.fclaude_restart(cx);
                        window.push_notification(restart_note(tr!("fclaude.updated", version = build.version), "fclaude.restart_lead", restarted), cx)
                    }
                    Err(fclaude::Failure::Cancelled) => {}
                    Err(failure) => this.fclaude.failure = Some(failure),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn fclaude_restart(&mut self, cx: &mut Context<Self>) -> (usize, usize) {
        self.workspace.update(cx, |workspace, cx| workspace.fclaude_changed(cx)).unwrap_or_default()
    }

    /// Change what sessions start with: through Fuck Claude or through Claude Code. Running sessions restart.
    fn fclaude_set(&mut self, enabled: bool, window: &mut Window, cx: &mut Context<Self>) {
        let data = sync::Paths::real().app;
        let mut settings = fclaude::settings(&data);
        if settings.enabled == enabled {
            return;
        }
        settings.enabled = enabled;
        if let Err(error) = fclaude::save_settings(&data, &settings) {
            window.push_notification(gpui_kit::component::notification::Notification::error(error), cx);
            return;
        }
        self.fclaude.settings = settings;
        let restarted = self.fclaude_restart(cx);
        let head = if enabled { t("fclaude.now_fclaude") } else { t("fclaude.now_claude") };
        window.push_notification(restart_note(head.to_string(), "fclaude.restart_lead", restarted), cx);
        cx.notify();
    }

    fn fclaude_remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let data = sync::Paths::real().app;
        if let Err(error) = fclaude::remove(&data) {
            window.push_notification(gpui_kit::component::notification::Notification::error(error), cx);
            return;
        }
        let was_on = self.fclaude.settings.enabled;
        self.fclaude.settings = fclaude::settings(&data);
        self.fclaude.present = false;
        let restarted = if was_on { self.fclaude_restart(cx) } else { (0, 0) };
        window.push_notification(restart_note(t("fclaude.removed").to_string(), "fclaude.restart_lead", restarted), cx);
        cx.notify();
    }

    fn fclaude_page(&self, cx: &mut Context<Self>) -> SettingPage {
        let view = cx.entity().downgrade();
        let ui = &self.fclaude;
        let settings = ui.settings.clone();
        let present = ui.present;
        let usable = fclaude::usable(&settings);
        let checking = ui.checking;
        let failure = ui.failure;
        let latest = ui.latest.clone();
        let installing = ui.install.as_ref().map(|install| {
            let received = install.received.load(std::sync::atomic::Ordering::Relaxed);
            (received, install.total, install.first)
        });
        let progress = self.workspace.upgrade().map(|workspace| workspace.read(cx).fclaude_progress()).unwrap_or_default();
        let mut group = SettingGroup::new().item(SettingItem::render(|_, _, cx| {
            div().text_sm().text_color(cx.theme().muted_foreground).child(t("fclaude.intro"))
        }));
        // The program is gone though it was installed and on: sessions run on Claude Code meanwhile.
        if !present && settings.enabled {
            group = group.item(SettingItem::render(|_, _, cx| warning(t("fclaude.missing").into(), cx).into_any_element()));
        }
        // A build older than the first single-mode one: started without a flag it would run its since removed normal
        // mode, so the sessions stay on Claude Code until it is updated.
        if present && !usable {
            let text: SharedString = match settings.version.as_deref() {
                Some(have) => tr!("fclaude.too_old", have = have, need = fclaude::SINGLE_BUILD).into(),
                None => tr!("fclaude.too_old_unknown", need = fclaude::SINGLE_BUILD).into(),
            };
            group = group.item(SettingItem::render(move |_, _, cx| warning(text.clone(), cx).into_any_element()));
        }
        // The version row: what is installed or can be, the install on its way, a failure.
        let (title, line): (&'static str, SharedString) = match (installing, present) {
            (Some((received, total, _)), _) if received < total => (
                t("fclaude.downloading"),
                tr!("fclaude.downloaded", got = megabytes(received), size = megabytes(total)).into(),
            ),
            (Some(_), _) => (t("fclaude.installing"), t("fclaude.checking_build").into()),
            (None, true) => (
                t("fclaude.version"),
                match (settings.version.as_deref(), latest.as_ref()) {
                    (Some(have), Some(build)) if fclaude::newer(&build.version, have) => {
                        tr!("fclaude.version_newer", have = have, new = build.version).into()
                    }
                    (Some(have), Some(_)) => tr!("fclaude.version_latest", have = have).into(),
                    (Some(have), None) => have.to_string().into(),
                    (None, _) => t("fclaude.version_unknown").into(),
                },
            ),
            (None, false) => (
                t("fclaude.not_installed"),
                match (&latest, checking) {
                    (Some(build), _) => tr!("fclaude.to_install", version = build.version, size = megabytes(build.size)).into(),
                    (None, true) => t("fclaude.checking_version").into(),
                    (None, false) => SharedString::default(),
                },
            ),
        };
        let spinning = matches!(installing, Some((received, total, _)) if received >= total) || (checking && latest.is_none() && !present);
        let downloading = installing.filter(|(received, total, _)| received < total);
        let update_ready = present && latest.as_ref().zip(settings.version.as_deref()).is_some_and(|(build, have)| fclaude::newer(&build.version, have));
        let failure_text: Option<SharedString> = failure.map(|failure| fclaude_failure(failure).into());
        let (act, cancel) = (view.clone(), view.clone());
        group = group.item(SettingItem::render(move |_, _, cx| {
            let (act, cancel) = (act.clone(), cancel.clone());
            let muted = cx.theme().muted_foreground;
            let button = if downloading.is_some() {
                Some(
                    Button::new("fclaude-cancel").outline().label(t("common.cancel")).on_click(move |_, _, cx| {
                        let _ = cancel.update(cx, |this, cx| {
                            if let Some(install) = &this.fclaude.install {
                                install.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                            }
                            cx.notify();
                        });
                    }),
                )
            } else if installing.is_some() {
                Some(Button::new("fclaude-cancel").outline().label(t("common.cancel")).disabled(true))
            } else if !present || update_ready || failure_text.is_some() {
                let label = match (present, failure_text.is_some(), settings.enabled) {
                    (_, true, _) => t("lsp.retry"),
                    (true, false, _) => t("fclaude.update"),
                    (false, false, true) => t("fclaude.reinstall"),
                    (false, false, false) => t("fclaude.install"),
                };
                let primary = !present && failure_text.is_none();
                let button = Button::new("fclaude-install").label(label).on_click(move |_, window, cx| {
                    let _ = act.update(cx, |this, cx| {
                        if this.fclaude.latest.is_none() || this.fclaude.failure == Some(fclaude::Failure::NoNetwork) {
                            this.fclaude.failure = None;
                            this.fclaude_check(cx);
                        } else {
                            this.fclaude_install(window, cx);
                        }
                    });
                });
                Some(if primary { button.primary() } else { button.outline() })
            } else {
                None
            };
            v_flex()
                .w_full()
                .gap_1()
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .items_center()
                        .gap_3()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(Label::new(title).text_sm())
                                .when(!line.is_empty(), |this| {
                                    this.child(
                                        h_flex()
                                            .items_start()
                                            .gap_1p5()
                                            .text_sm()
                                            .text_color(muted)
                                            .when(spinning, |row| row.child(div().mt_0p5().child(Spinner::new().small())))
                                            .child(div().flex_1().min_w_0().child(line.clone())),
                                    )
                                })
                                .when_some(downloading, |this, (received, total, _)| {
                                    let value = if total == 0 { 0. } else { received as f32 * 100. / total as f32 };
                                    this.child(div().mt_1().w(px(220.)).child(Progress::new("fclaude-progress").value(value)))
                                }),
                        )
                        .children(button),
                )
                .when_some(failure_text.clone(), |this, text| this.child(problem(text, cx)))
                .into_any_element()
        }));
        if update_ready && settings.enabled {
            group = group.item(SettingItem::render(|_, _, cx| {
                div().text_sm().text_color(cx.theme().muted_foreground).child(t("fclaude.update_restarts")).into_any_element()
            }));
        }
        if present {
            let (total, done, waiting) = progress;
            let restarting = done < total;
            let hint: SharedString = match (settings.enabled, usable) {
                (true, true) if restarting => SharedString::default(),
                (true, true) => count(total as u64, "fclaude.through").into(),
                (false, true) => t("fclaude.switch_hint").into(),
                // Off until the build is updated: the warning above says so.
                (_, false) => SharedString::default(),
            };
            let (read, write) = (view.clone(), view.clone());
            group = group.item(
                SettingItem::new(
                    t("fclaude.switch"),
                    SettingField::switch(
                        move |cx| read.upgrade().is_some_and(|view| view.read(cx).fclaude.settings.enabled),
                        move |on, cx| {
                            let Some(view) = write.upgrade() else { return };
                            let Some(window) = cx.active_window() else { return };
                            // The switch reports the click while the settings window is being updated, and updating
                            // that window again from here fails silently. Run it once the current update is done.
                            cx.defer(move |cx| {
                                let _ = window.update(cx, |_, window, cx| {
                                    view.update(cx, |view, cx| view.fclaude_set(on, window, cx))
                                });
                            });
                        },
                    ),
                )
                .disabled(!usable)
                .description(hint),
            );
            if settings.enabled && restarting {
                let line: SharedString = if waiting > 0 {
                    tr!("fclaude.restarting_wait", done = done, total = total, waiting = waiting).into()
                } else {
                    tr!("fclaude.restarting", done = done, total = total).into()
                };
                group = group.item(SettingItem::render(move |_, _, cx| {
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(Spinner::new().small())
                        .child(line.clone())
                        .into_any_element()
                }));
            }
            let remove = view.clone();
            group = group.item(SettingItem::render(move |_, _, cx| {
                let remove = remove.clone();
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(t("fclaude.remove_row")).text_sm())
                            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(t("fclaude.remove_hint"))),
                    )
                    .child(Button::new("fclaude-remove").outline().label(t("fclaude.remove")).on_click(move |_, window, cx| {
                        let view = remove.clone();
                        window.open_alert_dialog(cx, move |alert, _, _| {
                            let view = view.clone();
                            alert
                                .title(t("fclaude.remove_title"))
                                .description(t("fclaude.remove_body"))
                                .show_cancel(true)
                                .cancel_text(t("common.cancel"))
                                .ok_text(t("fclaude.remove_ok"))
                                .ok_variant(ButtonVariant::Danger)
                                .on_ok(move |_, window, cx| {
                                    let _ = view.update(cx, |this, cx| this.fclaude_remove(window, cx));
                                    true
                                })
                        });
                    }))
                    .into_any_element()
            }));
        }
        SettingPage::new(t("fclaude.page")).icon(Icon::new(AssetIcon::FlaskConical)).group(group)
    }

    fn languages_page(&self, cx: &mut Context<Self>) -> SettingPage {
        let view = cx.entity().downgrade();
        let mut group = SettingGroup::new().item(SettingItem::render(|_, _, cx| {
            div().text_sm().text_color(cx.theme().muted_foreground).child(t("lsp.intro"))
        }));
        for (index, language) in lsp::LANGUAGES.iter().enumerate() {
            let status = self.languages.statuses.as_ref().and_then(|statuses| statuses.get(index).cloned());
            let busy = self.languages.busy.get(language.id).copied();
            let error = self.languages.errors.get(language.id).map(|failure| failure_text(language, failure));
            let (install, remove) = (view.clone(), view.clone());
            let id = language.id;
            let name = language.name;
            let line: SharedString = match (&busy, &status) {
                (Some(Some(step)), _) => step_text(language, *step).into(),
                (Some(None), _) => t("lsp.removing").into(),
                (None, None) => t("lsp.checking").into(),
                (None, Some(status)) => status_text(language, status).into(),
            };
            let working = busy.is_some() || status.is_none();
            let ready = status.as_ref().is_some_and(lsp::Status::ready);
            let removable = status.as_ref().is_some_and(lsp::Status::any);
            // Why the server will stay when removed: said in the window before the user agrees.
            let stays = status.as_ref().and_then(|status| status.stays);
            group = group.item(SettingItem::render(move |_, _, cx| {
                let (install, remove) = (install.clone(), remove.clone());
                let failed = error.is_some();
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_start()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(name).text_sm())
                            .child(
                                h_flex()
                                    .items_start()
                                    .gap_1p5()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .when(working, |row| row.child(div().mt_0p5().child(Spinner::new().small())))
                                    .child(div().flex_1().min_w_0().child(line.clone())),
                            )
                            .when_some(error.clone(), |this, error| this.child(div().mt_1().child(problem(error, cx)))),
                    )
                    .when(removable && ready && !failed, |row| {
                        row.child(
                            Button::new(SharedString::from(format!("lsp-remove-{id}")))
                                .outline()
                                .small()
                                .label(t("lsp.remove"))
                                .disabled(working)
                                .on_click(move |_, window, cx| {
                                    let view = remove.clone();
                                    let body = SharedString::from(match stays {
                                        None => tr!("lsp.remove_body", server = language.server),
                                        Some(lsp::Stays::Xcode) => tr!("lsp.remove_body_xcode", server = language.server),
                                        Some(lsp::Stays::Foreign) => tr!("lsp.remove_body_foreign", server = language.server),
                                    });
                                    window.open_alert_dialog(cx, move |alert, _, _| {
                                        let view = view.clone();
                                        alert
                                            .title(tr!("lsp.remove_title", name = name))
                                            .description(body.clone())
                                            .show_cancel(true)
                                            .cancel_text(t("common.cancel"))
                                            .ok_text(t("lsp.remove_ok"))
                                            .ok_variant(ButtonVariant::Danger)
                                            .on_ok(move |_, window, cx| {
                                                let _ = view.update(cx, |this, cx| this.languages_remove(id, window, cx));
                                                true
                                            })
                                    });
                                }),
                        )
                    })
                    .when(!ready || failed, |row| {
                        row.child(
                            Button::new(SharedString::from(format!("lsp-install-{id}")))
                                .primary()
                                .small()
                                .label(if failed { t("lsp.retry") } else { t("lsp.install") })
                                .loading(busy.is_some())
                                .disabled(working)
                                .on_click(move |_, window, cx| {
                                    let _ = install.update(cx, |this, cx| this.languages_install(id, window, cx));
                                }),
                        )
                    })
            }));
        }
        SettingPage::new(t("lsp.page")).icon(Icon::new(AssetIcon::SquareTerminal)).group(group)
    }

    /// "Save" and Esc for a provider's key row: save = commit and check; Esc = put the saved key back in the field.
    fn key_actions(&self, id: &'static str, saved: String, provider: models::Provider, cx: &mut Context<Self>) -> KeyActions {
        let view = cx.entity().downgrade();
        let save = {
            let view = view.clone();
            std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                let _ = view.update(cx, |this, cx| match provider {
                    models::Provider::Minimax => this.minimax_key_commit(true, cx),
                    models::Provider::Deepseek => this.deepseek_key_commit(true, cx),
                    models::Provider::Bedrock => this.bedrock_key_commit(true, cx),
                    _ => this.models_key_commit(true, cx),
                });
            }) as std::rc::Rc<dyn Fn(&mut Window, &mut App)>
        };
        let revert = {
            let saved = saved.clone();
            std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
                let _ = view.update(cx, |this, cx| {
                    let field = match provider {
                        models::Provider::Minimax => this.models.mm_key.clone(),
                        models::Provider::Deepseek => this.models.ds_key.clone(),
                        models::Provider::Bedrock => this.models.br_key.clone(),
                        _ => this.models.key.clone(),
                    };
                    field.update(cx, |key, cx| key.set_value(saved.clone(), window, cx));
                    cx.notify();
                });
            }) as std::rc::Rc<dyn Fn(&mut Window, &mut App)>
        };
        KeyActions { id, saved, save, revert }
    }

    fn models_page(&self, cx: &mut Context<Self>) -> SettingPage {
        let workspace = self.workspace.clone();
        let view = cx.entity().downgrade();
        let paths = crate::sync::Paths::real();
        let config = models::load(&paths);
        let connected = config.has_key();
        let connecting = self.models.connecting && !connected;
        let glm_projects =
            workspace.upgrade().map(|workspace| workspace.read(cx).projects_on(models::Provider::Glm)).unwrap_or_default();
        let mm_projects =
            workspace.upgrade().map(|workspace| workspace.read(cx).projects_on(models::Provider::Minimax)).unwrap_or_default();
        let mm_connected = config.connected(models::Provider::Minimax);
        let mm_connecting = self.models.mm_connecting && !mm_connected;
        let ds_projects =
            workspace.upgrade().map(|workspace| workspace.read(cx).projects_on(models::Provider::Deepseek)).unwrap_or_default();
        let ds_connected = config.connected(models::Provider::Deepseek);
        let ds_connecting = self.models.ds_connecting && !ds_connected;

        // Claude: always there, nothing to choose.
        let claude_item = SettingItem::render(|_, _, cx| {
            let theme = cx.theme();
            h_flex()
                .w_full()
                .justify_between()
                .gap_3()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(Label::new(t("models.claude_title")).text_sm())
                        .child(div().text_sm().text_color(theme.muted_foreground).child(t("models.claude_hint"))),
                )
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .gap_1()
                        .text_sm()
                        .child(Icon::new(AssetIcon::Check).small().text_color(theme.success))
                        .child(t("models.connected")),
                )
        });
        let (plan_read, plan_write, plan_view) = (config.plan, workspace.clone(), view.clone());
        let plan_item = SettingItem::new(
            t("models.plan_title"),
            SettingField::dropdown(
                vec![("global".into(), t("models.plan_global").into()), ("china".into(), t("models.plan_china").into())],
                move |_| if plan_read == models::Plan::China { "china".into() } else { "global".into() },
                move |value, cx| {
                    let plan = if value.as_ref() == "china" { models::Plan::China } else { models::Plan::Global };
                    edit_config(&plan_write, cx, |config| config.plan = plan);
                    // The key belongs to one of the two services: check it against the new one.
                    let _ = plan_view.update(cx, |view, cx| view.models_key_commit(true, cx));
                },
            ),
        )
        .description(t("models.plan_hint"));

        let key_item = key_row(
            self.models.key.clone(),
            self.models.check,
            KeyNotes { empty: t("models.key_empty"), offline: t("models.key_offline"), no_balance: None, rejected: None },
            self.key_actions("models-glm-key", config.key.clone(), models::Provider::Glm, cx),
            cx,
        );

        let (main_write, small_write) = (workspace.clone(), workspace.clone());
        let (main_value, small_value) = (config.main.clone(), config.small.clone());
        let main_item = SettingItem::new(
            t("models.main_title"),
            SettingField::dropdown(
                model_options(),
                move |_| main_value.clone().into(),
                move |value, cx| edit_config(&main_write, cx, |config| config.main = value.to_string()),
            ),
        )
        .description(t("models.main_hint"));
        let small_item = SettingItem::new(
            t("models.small_title"),
            SettingField::dropdown(
                model_options(),
                move |_| small_value.clone().into(),
                move |value, cx| edit_config(&small_write, cx, |config| config.small = value.to_string()),
            ),
        )
        .description(t("models.small_hint"));

        // Headings as the first row, not group titles: titled groups would become a submenu of the page in the sidebar.
        let claude = SettingGroup::new().item(group_heading(t("models.claude_group"))).item(claude_item);
        let mut glm = SettingGroup::new().item(group_heading(t("models.glm_group")));
        if connected {
            let disconnect = disconnect_handler(view.clone(), workspace.clone(), models::Provider::Glm, glm_projects.clone());
            glm = glm
                .item(plan_item)
                .item(key_item)
                .item(main_item)
                .item(small_item)
                .item(SettingItem::render(move |_, _, _| {
                    h_flex().w_full().justify_end().child(
                        Button::new("models-disconnect").label(t("models.disconnect")).on_click(disconnect.clone()),
                    )
                }));
        } else if connecting {
            let cancel = {
                let view = view.clone();
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |this, cx| {
                        this.models.key.update(cx, |key, cx| key.set_value("", window, cx));
                        this.models.check = Check::Idle;
                        this.models.connecting = false;
                        cx.notify();
                    });
                }
            };
            glm = glm.item(plan_item).item(key_item).item(SettingItem::render(move |_, _, _| {
                h_flex()
                    .w_full()
                    .justify_end()
                    .child(Button::new("models-connect-cancel").outline().label(t("common.cancel")).on_click(cancel.clone()))
            }));
        } else {
            let connect = {
                let view = view.clone();
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |this, cx| {
                        this.models.connecting = true;
                        this.models.key.update(cx, |key, cx| key.focus(window, cx));
                        cx.notify();
                    });
                }
            };
            glm = glm.item(SettingItem::render(move |_, _, cx| {
                h_flex()
                    .w_full()
                    .justify_between()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(t("models.glm_off_title")).text_sm())
                            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(t("models.glm_off_hint"))),
                    )
                    .child(
                        Button::new("models-connect")
                            .primary()
                            .flex_shrink_0()
                            .label(t("models.connect"))
                            .on_click(connect.clone()),
                    )
            }));
        }
        // MiniMax: the same states as GLM, plus one of its own — there are two kinds of MiniMax keys; no plan and no
        // model to choose (one address, one model).
        let mut minimax = SettingGroup::new().item(group_heading(t("models.mm_group")));
        let mm_key_item = key_row(
            self.models.mm_key.clone(),
            self.models.mm_check,
            KeyNotes {
                empty: t("models.mm_key_empty"),
                offline: t("models.mm_key_offline"),
                no_balance: Some((t("models.mm_key_no_balance"), t("models.mm_plan_link"), models::MINIMAX_PLAN_URL)),
                rejected: None,
            },
            self.key_actions("models-mm-key", config.minimax.key.clone(), models::Provider::Minimax, cx),
            cx,
        );
        if mm_connected {
            let disconnect = disconnect_handler(view.clone(), workspace.clone(), models::Provider::Minimax, mm_projects);
            minimax = minimax
                .item(mm_key_item)
                .item(SettingItem::render(|_, _, cx| {
                    h_flex()
                        .w_full()
                        .justify_between()
                        .gap_3()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(Label::new(t("models.mm_model_title")).text_sm())
                                .child(div().text_sm().text_color(cx.theme().muted_foreground).child(t("models.mm_model_hint"))),
                        )
                        .child(div().flex_shrink_0().text_sm().child(models::MINIMAX_MODEL))
                }))
                .item(SettingItem::render(move |_, _, _| {
                    h_flex().w_full().justify_end().child(
                        Button::new("models-mm-disconnect")
                            .label(t("models.mm_disconnect"))
                            .on_click(disconnect.clone()),
                    )
                }));
        } else if mm_connecting {
            let cancel = {
                let view = view.clone();
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |this, cx| {
                        this.models.mm_key.update(cx, |key, cx| key.set_value("", window, cx));
                        this.models.mm_check = Check::Idle;
                        this.models.mm_connecting = false;
                        cx.notify();
                    });
                }
            };
            minimax = minimax.item(mm_key_item).item(SettingItem::render(move |_, _, _| {
                h_flex()
                    .w_full()
                    .justify_end()
                    .child(Button::new("models-mm-connect-cancel").outline().label(t("common.cancel")).on_click(cancel.clone()))
            }));
        } else {
            let connect = {
                let view = view.clone();
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |this, cx| {
                        this.models.mm_connecting = true;
                        this.models.mm_key.update(cx, |key, cx| key.focus(window, cx));
                        cx.notify();
                    });
                }
            };
            minimax = minimax.item(SettingItem::render(move |_, _, cx| {
                h_flex()
                    .w_full()
                    .justify_between()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(t("models.glm_off_title")).text_sm())
                            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(t("models.mm_off_hint")))
                            // The page with the M Plan key: the platform's own API keys look just as official and
                            // don't spend the M Plan quota and Credits.
                            .child(div().mt_0p5().child(plan_page("models-mm-plan-page", t("models.mm_plan_link"), models::MINIMAX_PLAN_URL))),
                    )
                    .child(
                        Button::new("models-mm-connect")
                            .primary()
                            .flex_shrink_0()
                            .label(t("models.mm_connect"))
                            .on_click(connect.clone()),
                    )
            }));
        }

        // DeepSeek: the same states as MiniMax; its account can be empty (nothing to pay with).
        let mut deepseek = SettingGroup::new().item(group_heading(t("models.ds_group")));
        let ds_key_item = key_row(
            self.models.ds_key.clone(),
            self.models.ds_check,
            KeyNotes {
                empty: t("models.ds_key_empty"),
                offline: t("models.ds_key_offline"),
                no_balance: Some((t("models.ds_key_no_balance"), t("models.ds_keys_link"), models::DEEPSEEK_KEYS_URL)),
                rejected: None,
            },
            self.key_actions("models-ds-key", config.deepseek.key.clone(), models::Provider::Deepseek, cx),
            cx,
        );
        if ds_connected {
            let disconnect = disconnect_handler(view.clone(), workspace.clone(), models::Provider::Deepseek, ds_projects);
            deepseek = deepseek
                .item(ds_key_item)
                .item(SettingItem::render(|_, _, cx| {
                    h_flex()
                        .w_full()
                        .justify_between()
                        .gap_3()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(Label::new(t("models.mm_model_title")).text_sm())
                                .child(div().text_sm().text_color(cx.theme().muted_foreground).child(t("models.ds_model_hint"))),
                        )
                        .child(div().flex_shrink_0().text_sm().child(models::DEEPSEEK_MODEL))
                }))
                .item(SettingItem::render(move |_, _, _| {
                    h_flex().w_full().justify_end().child(
                        Button::new("models-ds-disconnect")
                            .label(t("models.ds_disconnect"))
                            .on_click(disconnect.clone()),
                    )
                }));
        } else if ds_connecting {
            let cancel = {
                let view = view.clone();
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |this, cx| {
                        this.models.ds_key.update(cx, |key, cx| key.set_value("", window, cx));
                        this.models.ds_check = Check::Idle;
                        this.models.ds_connecting = false;
                        cx.notify();
                    });
                }
            };
            deepseek = deepseek.item(ds_key_item).item(SettingItem::render(move |_, _, _| {
                h_flex()
                    .w_full()
                    .justify_end()
                    .child(Button::new("models-ds-connect-cancel").outline().label(t("common.cancel")).on_click(cancel.clone()))
            }));
        } else {
            let connect = {
                let view = view.clone();
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |this, cx| {
                        this.models.ds_connecting = true;
                        this.models.ds_key.update(cx, |key, cx| key.focus(window, cx));
                        cx.notify();
                    });
                }
            };
            deepseek = deepseek.item(SettingItem::render(move |_, _, cx| {
                h_flex()
                    .w_full()
                    .justify_between()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(t("models.glm_off_title")).text_sm())
                            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(t("models.ds_off_hint")))
                            .child(div().mt_0p5().child(plan_page("models-ds-keys-page", t("models.ds_keys_link"), models::DEEPSEEK_KEYS_URL))),
                    )
                    .child(
                        Button::new("models-ds-connect")
                            .primary()
                            .flex_shrink_0()
                            .label(t("models.ds_connect"))
                            .on_click(connect.clone()),
                    )
            }));
        }

        let bedrock = self.bedrock_group(&config, cx);
        let br_connected = config.connected(models::Provider::Bedrock);
        let mut page = SettingPage::new(t("models.page"))
            .icon(Icon::new(AssetIcon::Bot))
            .group(claude)
            .group(glm)
            .group(minimax)
            .group(deepseek)
            .group(bedrock);
        // Warnings concern every provider that isn't Claude: once, under all of them.
        if connected || mm_connected || ds_connected || br_connected {
            let mut warnings = Vec::new();
            if self.models.shell_env {
                warnings.push(SettingItem::render(|_, _, _| Alert::warning("models-shell", t("models.warn_shell")).into_any_element()));
            }
            if let Some(model) = models::pinned_claude_model(&paths) {
                let text: SharedString = tr!("models.warn_model", model = model).into();
                warnings.push(SettingItem::render(move |_, _, _| Alert::warning("models-pinned", text.clone()).into_any_element()));
            }
            if !warnings.is_empty() {
                page = page.group(warnings.into_iter().fold(SettingGroup::new(), |group, item| group.item(item)));
            }
        }
        page
    }

    /// Amazon Bedrock: Claude through a company's AWS account — a region, a Bedrock API key and two models from the
    /// list AWS gives for the key. Not connected / connecting / connected, as the other providers; the warning about the
    /// shell is shown in every state (the company's instruction tells people to put Bedrock in `~/.zshrc`).
    fn bedrock_group(&self, config: &models::Config, cx: &mut Context<Self>) -> SettingGroup {
        let workspace = self.workspace.clone();
        let view = cx.entity().downgrade();
        let connected = config.connected(models::Provider::Bedrock);
        let connecting = self.models.br_connecting && !connected;
        let mut group = SettingGroup::new().item(group_heading(t("models.br_group")));

        let region_item = {
            let (region, write, view) = (config.bedrock.region.clone(), workspace.clone(), view.clone());
            let mut options: Vec<(SharedString, SharedString)> =
                models::BEDROCK_REGIONS.iter().map(|code| ((*code).into(), region_label(code).into())).collect();
            if !models::BEDROCK_REGIONS.contains(&region.as_str()) {
                options.insert(0, (region.clone().into(), region.clone().into()));
            }
            SettingItem::new(
                t("models.br_region_title"),
                SettingField::scrollable_dropdown(options, move |_| region.clone().into(), move |value, cx| {
                    let region = value.to_string();
                    edit_config(&write, cx, move |config| {
                        // The list belongs to the region it was asked in.
                        config.bedrock.region = region;
                        config.bedrock.models.clear();
                    });
                    let _ = view.update(cx, |view, cx| view.bedrock_key_commit(true, cx));
                }),
            )
            .description(t("models.br_region_hint"))
        };
        let key_item = key_row(
            self.models.br_key.clone(),
            self.models.br_check,
            KeyNotes {
                empty: t("models.br_key_empty"),
                offline: t("models.br_key_offline"),
                no_balance: None,
                rejected: Some(t("models.br_key_rejected")),
            },
            self.key_actions("models-br-key", config.bedrock.key.clone(), models::Provider::Bedrock, cx),
            cx,
        );

        if connected {
            let projects =
                workspace.upgrade().map(|workspace| workspace.read(cx).projects_on(models::Provider::Bedrock)).unwrap_or_default();
            let disconnect = disconnect_handler(view.clone(), workspace.clone(), models::Provider::Bedrock, projects);
            let choices = config.bedrock.choices();
            let name_of = |id: &str| choices.iter().find(|model| model.id == id).map(|model| model.name.clone()).unwrap_or_else(|| id.to_string());
            let (main, small) = (config.bedrock.main_model(), config.bedrock.small_model());
            let through_pult = config.bedrock.through_pult();
            let model_item = |role: Role, current: String, title: &'static str, hint: &'static str| {
                // The main model offers both kinds, in two sections; the light one only the main model's kind.
                let sections: Vec<(&'static str, Vec<models::BedrockModel>)> = [(false, t("models.br_section_claude")), (true, t("models.br_section_other"))]
                    .into_iter()
                    .filter(|(other, _)| role == Role::Main || *other == through_pult)
                    .map(|(other, label)| {
                        // Closed models after the open ones of their section.
                        let mut list: Vec<models::BedrockModel> = choices.iter().filter(|model| model.other == other).cloned().collect();
                        list.sort_by_key(|model| model.closed);
                        (label, list)
                    })
                    .filter(|(_, list)| !list.is_empty())
                    .collect();
                let label: SharedString = name_of(&current).into();
                let (write, view) = (workspace.clone(), view.clone());
                SettingItem::new(
                    title,
                    SettingField::render(move |_, _, _| {
                        let (sections, current, write, view) = (sections.clone(), current.clone(), write.clone(), view.clone());
                        Button::new(SharedString::from(format!("models-br-{}", if role == Role::Main { "main" } else { "small" })))
                            .outline()
                            .dropdown_caret(true)
                            // Long AWS names (Qwen3-Coder-30B-A3B-Instruct) end with an ellipsis, not past the window.
                            .max_w(px(200.))
                            .label(label.clone())
                            .accessibility_label(format!("{title}: {label}"))
                            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |menu, _, _| {
                                let mut menu = menu.scrollable(true).max_h(px(480.));
                                let sectioned = sections.len() > 1;
                                for (index, (heading, list)) in sections.iter().enumerate() {
                                    if index > 0 {
                                        menu = menu.separator();
                                    }
                                    if sectioned {
                                        menu = menu.label(*heading);
                                    }
                                    for model in list {
                                        let text = if model.closed {
                                            tr!("models.br_closed_item", name = model.name)
                                        } else if model.legacy {
                                            tr!("models.br_legacy", name = model.name)
                                        } else {
                                            model.name.clone()
                                        };
                                        let (id, write, view) = (model.id.clone(), write.clone(), view.clone());
                                        let disabled = model.closed && model.id != current;
                                        menu = menu.item(PopupMenuItem::new(text).checked(model.id == current).disabled(disabled).on_click(move |_, _, cx| {
                                            let stored = id.clone();
                                            edit_config(&write, cx, move |config| match role {
                                                Role::Main => config.bedrock.main = stored,
                                                Role::Small => config.bedrock.small = stored,
                                            });
                                            let id = id.clone();
                                            let _ = view.update(cx, |view, cx| view.bedrock_model_check(role, id, cx));
                                        }));
                                    }
                                }
                                menu
                            })
                    }),
                )
                .description(hint)
            };
            let (main_hint, small_hint) = if through_pult {
                (t("models.br_main_hint_pult"), t("models.br_small_hint_pult"))
            } else {
                (t("models.br_main_hint"), t("models.br_small_hint"))
            };
            group = group
                .item(region_item)
                .item(key_item)
                .item(model_item(Role::Main, main.clone(), t("models.main_title"), main_hint));
            if let Some(item) = model_state_row(self.models.br_main, name_of(&main)) {
                group = group.item(item);
            }
            group = group.item(model_item(Role::Small, small.clone(), t("models.small_title"), small_hint));
            if let Some(item) = model_state_row(self.models.br_small, name_of(&small)) {
                group = group.item(item);
            }
            group = group.item(SettingItem::render(move |_, _, cx| {
                h_flex()
                    .w_full()
                    .justify_between()
                    .gap_3()
                    .child(div().flex_1().min_w_0().text_sm().text_color(cx.theme().muted_foreground).child(t("models.br_no_search")))
                    .child(
                        Button::new("models-br-disconnect")
                            .flex_shrink_0()
                            .label(t("models.br_disconnect"))
                            .on_click(disconnect.clone()),
                    )
            }));
        } else if connecting {
            let cancel = {
                let view = view.clone();
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |this, cx| {
                        this.models.br_key.update(cx, |key, cx| key.set_value("", window, cx));
                        this.models.br_check = Check::Idle;
                        this.models.br_connecting = false;
                        cx.notify();
                    });
                }
            };
            group = group.item(region_item).item(key_item).item(SettingItem::render(move |_, _, _| {
                h_flex()
                    .w_full()
                    .justify_end()
                    .child(Button::new("models-br-connect-cancel").outline().label(t("common.cancel")).on_click(cancel.clone()))
            }));
        } else {
            let connect = {
                let view = view.clone();
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |this, cx| {
                        this.models.br_connecting = true;
                        this.models.br_key.update(cx, |key, cx| key.focus(window, cx));
                        cx.notify();
                    });
                }
            };
            group = group.item(SettingItem::render(move |_, _, cx| {
                h_flex()
                    .w_full()
                    .justify_between()
                    .gap_3()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(t("models.glm_off_title")).text_sm())
                            .child(div().text_sm().text_color(cx.theme().muted_foreground).child(t("models.br_off_hint"))),
                    )
                    .child(
                        Button::new("models-br-connect")
                            .primary()
                            .flex_shrink_0()
                            .label(t("models.br_connect"))
                            .on_click(connect.clone()),
                    )
            }));
        }
        if self.models.bedrock_shell {
            group = group.item(SettingItem::render(|_, _, _| Alert::warning("models-br-shell", t("models.br_warn_shell")).into_any_element()));
        }
        group
    }

    /// Bedrock's key field was committed (Enter, "Save", a new region): save the key, check it and take the list of
    /// models AWS gives for it.
    fn bedrock_key_commit(&mut self, force: bool, cx: &mut Context<Self>) {
        let value = self.models.br_key.read(cx).value().trim().to_string();
        let config = models::load(&crate::sync::Paths::real());
        if value != config.bedrock.key {
            let key = value.clone();
            edit_config(&self.workspace, cx, move |config| {
                config.bedrock.key = key;
                config.bedrock.models.clear();
            });
        } else if !force && matches!(self.models.br_check, Check::Ok | Check::Checking) {
            return;
        }
        self.models.br_main = ModelState::Idle;
        self.models.br_small = ModelState::Idle;
        if value.is_empty() {
            self.models.br_check = Check::Idle;
            cx.notify();
            return;
        }
        self.models.br_check = Check::Checking;
        self.models.br_main = ModelState::Checking;
        self.models.br_small = ModelState::Checking;
        cx.notify();
        let (region, main, small) = (config.bedrock.region.clone(), config.bedrock.main.clone(), config.bedrock.small.clone());
        cx.spawn(async move |this, cx| {
            let key = value.clone();
            let result = cx.background_spawn(async move { models::check_bedrock_key(&key, &region, &main, &small) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.models.br_key.read(cx).value().trim() != value {
                    return;
                }
                this.models.br_check = match result.key {
                    models::KeyCheck::Valid => Check::Ok,
                    models::KeyCheck::Rejected | models::KeyCheck::NoBalance => Check::Rejected,
                    models::KeyCheck::Offline => Check::Offline,
                };
                this.models.br_main = result.main.map(ModelState::from).unwrap_or(ModelState::Idle);
                this.models.br_small = result.small.map(ModelState::from).unwrap_or(ModelState::Idle);
                if this.models.br_check == Check::Rejected {
                    // A refused key isn't Bedrock connected: it stays in the field, not in the settings.
                    this.models.br_connecting = true;
                    this.models.br_main = ModelState::Idle;
                    this.models.br_small = ModelState::Idle;
                    edit_config(&this.workspace, cx, |config| config.bedrock.key.clear());
                } else if !result.models.is_empty() {
                    let listed = result.models;
                    edit_config(&this.workspace, cx, move |config| {
                        config.bedrock.models = listed;
                        config.bedrock.checked_at =
                            std::time::SystemTime::now().duration_since(UNIX_EPOCH).map(|time| time.as_secs()).unwrap_or(0);
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A Bedrock model was chosen: the smallest request a session makes says whether the account can use it.
    fn bedrock_model_check(&mut self, role: Role, model: String, cx: &mut Context<Self>) {
        let config = models::load(&crate::sync::Paths::real());
        fn state(this: &mut SettingsView, role: Role) -> &mut ModelState {
            match role {
                Role::Main => &mut this.models.br_main,
                Role::Small => &mut this.models.br_small,
            }
        }
        *state(self, role) = ModelState::Checking;
        cx.notify();
        let (key, region, asked) = (config.bedrock.key.clone(), config.bedrock.region.clone(), model.clone());
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { models::check_bedrock_model(&key, &region, &asked) }).await;
            let _ = this.update(cx, |this, cx| {
                // Another model was chosen meanwhile: the answer is about the one before.
                let config = models::load(&crate::sync::Paths::real());
                let now = match role {
                    Role::Main => config.bedrock.main_model(),
                    Role::Small => config.bedrock.small_model(),
                };
                if now != model {
                    return;
                }
                *state(this, role) = result.into();
                // The mark of the model follows its check, so the menus grey it out (or stop).
                if matches!(result, models::ModelCheck::Open | models::ModelCheck::Closed) {
                    let closed = result == models::ModelCheck::Closed;
                    edit_config(&this.workspace, cx, move |config| {
                        if let Some(entry) = config.bedrock.models.iter_mut().find(|entry| entry.id == model) {
                            entry.closed = closed;
                        }
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// MiniMax's key field was committed (Enter, leaving the field): save the key and check it.
    /// `force` — check even if the key is the same and was already found valid.
    fn minimax_key_commit(&mut self, force: bool, cx: &mut Context<Self>) {
        let value = self.models.mm_key.read(cx).value().trim().to_string();
        let paths = crate::sync::Paths::real();
        let config = models::load(&paths);
        if value != config.minimax.key {
            let key = value.clone();
            edit_config(&self.workspace, cx, move |config| config.minimax.key = key);
        } else if !force && matches!(self.models.mm_check, Check::Ok | Check::Checking) {
            return;
        }
        if value.is_empty() {
            self.models.mm_check = Check::Idle;
            cx.notify();
            return;
        }
        self.models.mm_check = Check::Checking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let key = value.clone();
            let result = cx.background_spawn(async move { models::check_minimax_key(&key) }).await;
            let _ = this.update(cx, |this, cx| {
                // The key changed while it was being checked: the answer is about another one.
                if this.models.mm_key.read(cx).value().trim() != value {
                    return;
                }
                this.models.mm_check = match result {
                    models::KeyCheck::Valid => Check::Ok,
                    models::KeyCheck::Rejected => Check::Rejected,
                    models::KeyCheck::Offline => Check::Offline,
                    models::KeyCheck::NoBalance => Check::NoBalance,
                };
                // A key that doesn't fit — or has nothing to pay with — isn't MiniMax connected: it stays in the
                // field, not in the settings.
                if matches!(this.models.mm_check, Check::Rejected | Check::NoBalance) {
                    this.models.mm_connecting = true;
                    edit_config(&this.workspace, cx, |config| config.minimax.key.clear());
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// DeepSeek's key field was committed (Enter, leaving the field): save the key and check it.
    fn deepseek_key_commit(&mut self, force: bool, cx: &mut Context<Self>) {
        let value = self.models.ds_key.read(cx).value().trim().to_string();
        let config = models::load(&crate::sync::Paths::real());
        if value != config.deepseek.key {
            let key = value.clone();
            edit_config(&self.workspace, cx, move |config| config.deepseek.key = key);
        } else if !force && matches!(self.models.ds_check, Check::Ok | Check::Checking) {
            return;
        }
        if value.is_empty() {
            self.models.ds_check = Check::Idle;
            cx.notify();
            return;
        }
        self.models.ds_check = Check::Checking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let key = value.clone();
            let result = cx.background_spawn(async move { models::check_deepseek_key(&key) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.models.ds_key.read(cx).value().trim() != value {
                    return;
                }
                this.models.ds_check = match result {
                    models::KeyCheck::Valid => Check::Ok,
                    models::KeyCheck::Rejected => Check::Rejected,
                    models::KeyCheck::Offline => Check::Offline,
                    models::KeyCheck::NoBalance => Check::NoBalance,
                };
                // A key that doesn't fit — or an account with nothing to pay with — isn't DeepSeek connected.
                if matches!(this.models.ds_check, Check::Rejected | Check::NoBalance) {
                    this.models.ds_connecting = true;
                    edit_config(&this.workspace, cx, |config| config.deepseek.key.clear());
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The key field was committed (Enter, leaving the field) or the plan changed: save the key and check it.
    /// `force` — check even if the key is the same and was already found valid.
    fn models_key_commit(&mut self, force: bool, cx: &mut Context<Self>) {
        let value = self.models.key.read(cx).value().trim().to_string();
        let paths = crate::sync::Paths::real();
        let mut config = models::load(&paths);
        if value != config.key {
            let key = value.clone();
            edit_config(&self.workspace, cx, move |config| {
                config.key = key;
                config.disconnected = false;
            });
            config = models::load(&paths);
        } else if !force && matches!(self.models.check, Check::Ok | Check::Checking) {
            return;
        }
        if value.is_empty() {
            self.models.check = Check::Idle;
            cx.notify();
            return;
        }
        self.models.check = Check::Checking;
        cx.notify();
        let plan = config.plan;
        cx.spawn(async move |this, cx| {
            let key = value.clone();
            let result = cx.background_spawn(async move { models::check_key(plan, &key) }).await;
            let _ = this.update(cx, |this, cx| {
                // The key changed while it was being checked: the answer is about another one.
                if this.models.key.read(cx).value().trim() != value {
                    return;
                }
                this.models.check = match result {
                    models::KeyCheck::Valid => Check::Ok,
                    // Z.ai's list of models never says this: a key it accepts works.
                    models::KeyCheck::Rejected | models::KeyCheck::NoBalance => Check::Rejected,
                    models::KeyCheck::Offline => Check::Offline,
                };
                // A key that doesn't fit isn't GLM connected: it stays in the field, not in the settings.
                if this.models.check == Check::Rejected {
                    this.models.connecting = true;
                    edit_config(&this.workspace, cx, |config| config.key.clear());
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// A web page named on its own line under a text: the kit's link — reachable with Tab, opened with Enter or Space.
/// Settings → Memory: how Pult keeps its sessions from eating each other's memory (`memory.rs`).
fn memory_page() -> SettingPage {
    use crate::memory;
    let change = |edit: fn(&mut memory::Settings, bool)| {
        move |on: bool, _: &mut gpui_kit::App| {
            let mut settings = memory::settings();
            edit(&mut settings, on);
            let _ = memory::save_settings(&settings);
        }
    };
    SettingPage::new(t("memory.page")).icon(Icon::new(AssetIcon::Gauge)).group(
        SettingGroup::new()
            .item(
                SettingItem::new(t("memory.enabled"), SettingField::switch(|_| memory::settings().enabled, change(|s, on| s.enabled = on)))
                    .description(t("memory.enabled_hint")),
            )
            .item(
                SettingItem::new(
                    t("memory.pause_when_short"),
                    SettingField::switch(|_| memory::settings().pause_when_short, change(|s, on| s.pause_when_short = on)),
                )
                .description(t("memory.pause_when_short_hint")),
            )
            .item(
                SettingItem::new(
                    t("memory.threshold"),
                    SettingField::dropdown(
                        [5u32, 10, 15, 20].iter().map(|n| (n.to_string().into(), format!("{n} %").into())).collect(),
                        |_| ((memory::free_threshold() * 100.0).round() as u32).to_string().into(),
                        |value: SharedString, _| {
                            if let Ok(n) = value.parse::<f64>() {
                                let mut settings = memory::settings();
                                settings.free_below = n / 100.0;
                                let _ = memory::save_settings(&settings);
                            }
                        },
                    ),
                )
                .description(t("memory.threshold_hint")),
            )
            .item(
                SettingItem::new(t("memory.clean_caches"), SettingField::switch(|_| memory::settings().clean_caches, change(|s, on| s.clean_caches = on)))
                    .description(t("memory.clean_caches_hint")),
            ),
    )
}

/// Which of Bedrock's two models.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Main,
    Small,
}

/// "eu-central-1 · Frankfurt".
fn region_label(code: &str) -> String {
    let city = match code {
        "eu-central-1" => t("models.br_city_frankfurt"),
        "eu-west-1" => t("models.br_city_ireland"),
        "eu-west-3" => t("models.br_city_paris"),
        "eu-north-1" => t("models.br_city_stockholm"),
        "eu-south-1" => t("models.br_city_milan"),
        "us-east-1" => t("models.br_city_virginia"),
        "us-east-2" => t("models.br_city_ohio"),
        "us-west-2" => t("models.br_city_oregon"),
        "ca-central-1" => t("models.br_city_canada"),
        "ap-northeast-1" => t("models.br_city_tokyo"),
        "ap-southeast-2" => t("models.br_city_sydney"),
        "ap-south-1" => t("models.br_city_mumbai"),
        _ => return code.to_string(),
    };
    format!("{code} · {city}")
}

/// The line under a Bedrock model while it is checked or after a check that found something to say; nothing when it is
/// open or wasn't checked.
fn model_state_row(state: ModelState, name: String) -> Option<SettingItem> {
    let text: SharedString = match state {
        ModelState::Idle | ModelState::Open => return None,
        ModelState::Checking => t("models.br_model_checking").into(),
        ModelState::Closed => tr!("models.br_model_closed", name = name).into(),
        ModelState::Offline => t("models.br_model_offline").into(),
    };
    Some(SettingItem::render(move |_, _, cx| {
        let muted = cx.theme().muted_foreground;
        h_flex()
            .w_full()
            .items_start()
            .gap_1p5()
            .text_sm()
            .text_color(muted)
            .when(state == ModelState::Checking, |row| row.child(div().mt_0p5().child(Spinner::new().small())))
            .when(state != ModelState::Checking, |row| {
                row.child(Icon::new(AssetIcon::TriangleAlert).small().mt_0p5().text_color(cx.theme().warning))
            })
            .child(div().flex_1().min_w_0().child(text.clone()))
    }))
}

fn plan_page(id: &'static str, label: &'static str, url: &'static str) -> impl IntoElement {
    h_flex().child(Button::new(id).link().label(label).on_click(move |_, _, cx| cx.open_url(url)))
}

/// What the "API key" row says under its title, besides the words the check has for every provider.
struct KeyNotes {
    /// The field is empty.
    empty: &'static str,
    /// The provider didn't answer: the key is kept anyway.
    offline: &'static str,
    /// The provider accepts the key, but a request has nothing to charge — and the page to take the right key from,
    /// as the link's label and address. MiniMax only: its standard platform keys don't spend the M Plan quota and
    /// Credits. `None` where one kind of key is all the provider has.
    no_balance: Option<(&'static str, &'static str, &'static str)>,
    /// What a refused key means, where the generic words don't say it (Bedrock: an expired key or another region).
    rejected: Option<&'static str>,
}

/// The "API key" row of a provider: the masked field and a line saying where its check stands.
/// What the row's "Save" does, and what Esc / "Cancel" puts back (the saved key).
struct KeyActions {
    id: &'static str,
    saved: String,
    save: std::rc::Rc<dyn Fn(&mut Window, &mut App)>,
    revert: std::rc::Rc<dyn Fn(&mut Window, &mut App)>,
}

fn key_row(key: Entity<InputState>, check: Check, notes: KeyNotes, actions: KeyActions, cx: &App) -> SettingItem {
    let value = key.read(cx).value().trim().to_string();
    let has_key = !value.is_empty();
    // The field holds something other than what is saved: it isn't in effect until "Save" (or Enter). After a refused
    // key the saved one is empty and the field still holds the refused key — "Save" stays to try again.
    let edited = value != actions.saved.trim() && has_key;
    let checking = check == Check::Checking;
    SettingItem::render(move |_, _, cx| {
        let muted = cx.theme().muted_foreground;
        // The line of the state, and the page to take the key from where the row asks for one.
        let (line, page) = match (check, notes.no_balance) {
            (Check::Checking, _) => (t("models.key_checking"), None),
            // Typed but not saved: say so, and how to save or put the saved key back.
            (Check::Idle | Check::Ok | Check::Offline, _) if edited => (t("models.key_unsaved"), None),
            (Check::Ok, _) => (t("models.key_ok"), None),
            (Check::Rejected, _) | (Check::NoBalance, None) => (notes.rejected.unwrap_or(t("models.key_rejected")), None),
            (Check::Offline, _) => (notes.offline, None),
            (Check::NoBalance, Some((text, label, url))) => (text, Some((label, url))),
            (Check::Idle, Some((_, label, url))) if !has_key => (notes.empty, Some((label, url))),
            (Check::Idle, _) if has_key => (t("models.key_saved"), None),
            (Check::Idle, _) => (notes.empty, None),
        };
        let warned = matches!(check, Check::Rejected | Check::Offline | Check::NoBalance);
        h_flex()
            .w_full()
            .justify_between()
            .gap_3()
            .child(
                v_flex().flex_1().min_w_0().child(Label::new(t("models.key_title")).text_sm()).child(
                    h_flex()
                        .items_start()
                        .gap_1p5()
                        .text_sm()
                        .text_color(muted)
                        .when(check == Check::Checking, |row| row.child(div().mt_0p5().child(Spinner::new().small())))
                        .when(check == Check::Ok, |row| row.child(Icon::new(AssetIcon::Check).small().mt_0p5().text_color(cx.theme().success)))
                        .when(warned, |row| row.child(Icon::new(AssetIcon::TriangleAlert).small().mt_0p5().text_color(cx.theme().warning)))
                        .child(
                            v_flex().flex_1().min_w_0().gap_0p5().child(div().child(line)).when_some(page, |text, (label, url)| {
                                text.child(plan_page("key-notes-page", label, url))
                            }),
                        ),
                ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .gap_2()
                    .items_center()
                    .on_action({
                        let revert = actions.revert.clone();
                        move |_: &InputEscape, window, cx| revert(window, cx)
                    })
                    .child(div().w(px(200.)).child(Input::new(&key)))
                    .when(edited || checking, |row| {
                        let save = actions.save.clone();
                        row.child(
                            Button::new(SharedString::from(format!("{}-save", actions.id)))
                                .primary()
                                .label(t("models.key_save"))
                                .loading(checking)
                                .disabled(checking)
                                .on_click(move |_, window, cx| save(window, cx)),
                        )
                    }),
            )
    })
}

/// "Disconnect GLM…" / "Disconnect MiniMax…": asks, names the projects that go back to Claude, then disconnects.
fn disconnect_handler(
    view: WeakEntity<SettingsView>,
    workspace: WeakEntity<Workspace>,
    provider: models::Provider,
    names: Vec<String>,
) -> impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + Clone + 'static {
    move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
        let name = models::provider_name(provider);
        let body: SharedString = if names.is_empty() {
            t("models.disconnect_body").into()
        } else {
            tr!("models.disconnect_body_moved", names = names.iter().map(|name| format!("«{name}»")).collect::<Vec<_>>().join(", ")).into()
        };
        let title: SharedString = tr!("models.disconnect_title", name = name).into();
        let (view, workspace) = (view.clone(), workspace.clone());
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, workspace) = (view.clone(), workspace.clone());
            alert
                .title(title.clone())
                .description(body.clone())
                .show_cancel(true)
                .cancel_text(t("common.cancel"))
                .ok_text(t("models.disconnect_ok"))
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    let failed = workspace.update(cx, |workspace, cx| workspace.disconnect_provider(provider, cx)).ok().and_then(Result::err);
                    let _ = view.update(cx, |this, cx| {
                        let models = &mut this.models;
                        let (key, check, connecting) = match provider {
                            models::Provider::Minimax => (&models.mm_key, &mut models.mm_check, &mut models.mm_connecting),
                            models::Provider::Deepseek => (&models.ds_key, &mut models.ds_check, &mut models.ds_connecting),
                            models::Provider::Bedrock => (&models.br_key, &mut models.br_check, &mut models.br_connecting),
                            _ => (&models.key, &mut models.check, &mut models.connecting),
                        };
                        *check = Check::Idle;
                        *connecting = false;
                        key.clone().update(cx, |key, cx| key.set_value("", window, cx));
                        cx.notify();
                    });
                    if let Some(reason) = failed {
                        window.push_notification(tr!("models.write_failed", reason = reason), cx);
                    }
                    true
                })
        });
    }
}

/// Server address without the scheme — as people type it.
fn bare_address(address: &str) -> String {
    address.trim_start_matches("https://").trim_start_matches("http://").to_string()
}

/// What failed and what to do about it — a line under the field it belongs to.
/// An icon next to the color: the error reads even without color.
/// The install or removal message, with how many sessions restart now and after their turn.
fn restart_note(head: String, key: &'static str, (now, later): (usize, usize)) -> String {
    if now + later == 0 {
        return head;
    }
    let tail = match (now, later) {
        (now, 0) => tr!("lsp.restart_now", now = now),
        (0, later) => tr!("lsp.restart_later", later = later),
        (now, later) => tr!("lsp.restart_both", now = now, later = later),
    };
    let lead = t(key);
    format!("{head} {lead}: {tail}.")
}

fn status_text(language: &lsp::Language, status: &lsp::Status) -> String {
    let server = status.server.as_ref().map(|_| language.server);
    match (server, status.plugin, status.rule) {
        (Some(server), true, true) => tr!("lsp.ready", server = server),
        (Some(server), false, false) => tr!("lsp.not_connected", server = server),
        (None, true, _) => tr!("lsp.no_server_plugin_on", server = language.server),
        (Some(server), plugin, _) => {
            let missing = match plugin {
                false if !status.rule => t("lsp.missing_both"),
                false => t("lsp.missing_plugin"),
                true => t("lsp.missing_rule"),
            };
            tr!("lsp.partial", server = server, missing = missing)
        }
        (None, false, _) if status.server_hidden.is_some() => tr!("lsp.hidden", server = language.server),
        (None, false, _) => tr!("lsp.not_installed", server = language.server),
    }
}

fn step_text(language: &lsp::Language, step: lsp::Step) -> String {
    match step {
        lsp::Step::Server => tr!("lsp.step_server", server = language.server),
        lsp::Step::Link => t("lsp.step_link").into(),
        lsp::Step::Plugin => tr!("lsp.step_plugin", plugin = language.plugin),
        lsp::Step::Rule => t("lsp.step_rule").into(),
    }
}

fn failure_text(language: &lsp::Language, failure: &lsp::Failure) -> SharedString {
    match failure {
        lsp::Failure::NoTool(tool) => tr!("lsp.no_tool", tool = tool),
        lsp::Failure::Refused(tool) => tr!("linux.refused", tool = tool),
        lsp::Failure::NoXcode => t("lsp.no_xcode").into(),
        lsp::Failure::Command(line) if line.is_empty() => tr!("lsp.command_failed", server = language.server),
        lsp::Failure::Command(line) => tr!("lsp.command_failed_line", server = language.server, line = line),
        lsp::Failure::NotFound => tr!("lsp.not_found", server = language.server),
        lsp::Failure::Plugin(line) => tr!("lsp.plugin_failed", plugin = language.plugin, line = line),
        lsp::Failure::Io(line) => tr!("lsp.io_failed", line = line),
    }
    .into()
}

/// A warning line: the icon in the warning color, the text in the normal one (yellow text doesn't read on white).
fn warning(text: SharedString, cx: &App) -> impl IntoElement {
    h_flex()
        .items_start()
        .gap_1p5()
        .text_sm()
        .child(Icon::new(AssetIcon::TriangleAlert).small().mt_0p5().text_color(cx.theme().warning))
        .child(div().flex_1().min_w_0().child(text))
}

fn fclaude_failure(failure: fclaude::Failure) -> &'static str {
    match failure {
        fclaude::Failure::NoNetwork => t("fclaude.fail_network"),
        fclaude::Failure::Interrupted => t("fclaude.fail_interrupted"),
        fclaude::Failure::Certificate => t("fclaude.fail_certificate"),
        fclaude::Failure::Mismatch => t("fclaude.fail_mismatch"),
        fclaude::Failure::Disk => t("fclaude.fail_disk"),
        fclaude::Failure::WontRun => t("fclaude.fail_wont_run"),
        fclaude::Failure::Cancelled => "",
    }
}

/// Megabytes with one decimal, as in the update window.
fn megabytes(bytes: u64) -> String {
    let value = bytes as f64 / 1_048_576.;
    crate::i18n::decimal(&tr!("update.megabytes", value = value : {:.1}))
}

fn problem(text: SharedString, cx: &App) -> impl IntoElement {
    let color = cx.theme().danger;
    h_flex()
        .items_start()
        .gap_1p5()
        .text_sm()
        .text_color(color)
        .child(Icon::new(AssetIcon::TriangleAlert).small().mt_0p5().text_color(color))
        .child(div().flex_1().min_w_0().child(text))
}

/// Action on the right of the server row: button label, whether it's disabled, what it does.
type RowRun = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;
type RowAction = (&'static str, bool, RowRun);

/// Server row: name, address and, if any, an action on the right; below it — what failed with this server.
fn server_row(name: SharedString, address: SharedString, action: Option<RowAction>, error: Option<SharedString>) -> SettingItem {
    SettingItem::render(move |_, _, cx| {
        v_flex()
            .w_full()
            .gap_2()
            .child(
                h_flex()
                    .gap_3()
                    .child(Icon::new(AssetIcon::Server).small().text_color(cx.theme().muted_foreground))
                    .child(
                        v_flex().flex_1().min_w_0().child(Label::new(name.clone()).text_sm()).child(
                            div()
                                .truncate()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(address.clone()),
                        ),
                    )
                    .when_some(action.clone(), |row, (label, disabled, run)| {
                        row.child(
                            Button::new("sync-server-action")
                                .outline()
                                .label(label)
                                .disabled(disabled)
                                .on_click(move |_, window, cx| run(window, cx)),
                        )
                    }),
            )
            .when_some(error.clone(), |this, error| this.child(problem(error, cx)))
    })
}

/// A "title — value" row. Text is the same size as a regular settings row, but the value is
/// always on the right: a regular row in a narrow window puts the field under the title, which short words don't need.
fn value_row(title: &'static str, value: SharedString) -> SettingItem {
    SettingItem::render(move |_, _, cx| {
        h_flex()
            .w_full()
            .justify_between()
            .gap_3()
            .child(Label::new(title).text_sm())
            .child(div().min_w_0().truncate().text_sm().text_color(cx.theme().muted_foreground).child(value.clone()))
    })
}

/// A heading row at the top of a group, drawn like a group title.
fn group_heading(title: &'static str) -> SettingItem {
    SettingItem::render(move |_, _, cx| div().text_sm().text_color(cx.theme().muted_foreground).child(title).into_any_element())
}

/// Which page to open the window on. For checking the layout: `PULT_SETTINGS_PAGE=2` opens Settings
/// on the third page right at launch.
fn start_page(requested: Option<usize>) -> SelectIndex {
    let page_ix = requested.or_else(|| std::env::var("PULT_SETTINGS_PAGE").ok().and_then(|page| page.parse().ok())).unwrap_or(0);
    SelectIndex { page_ix, group_ix: None }
}

impl Render for SettingsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut pages = vec![self.general(cx), self.models_page(cx), self.languages_page(cx), self.folders(), self.sync_page(cx)];
        // Fuck Claude is published for macOS only.
        if cfg!(target_os = "macos") {
            pages.push(self.fclaude_page(cx));
        }
        pages.push(memory_page());
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(TitleBar::new().child(div().flex_1().text_center().text_sm().font_medium().child(t("common.settings_2"))))
            .child(div().flex_1().min_h_0().child(
                Settings::new("settings")
                    .sidebar_width(px(200.))
                    // Search in Settings isn't needed, and Settings can't turn it off —
                    // so the sidebar header is hidden.
                    .header_style(&hidden())
                    .default_selected_index(self.start_page)
                    .pages(pages),
            ))
    }
}

/// Style that hides an element entirely.
fn hidden() -> gpui_kit::StyleRefinement {
    gpui_kit::StyleRefinement { display: Some(gpui_kit::Display::None), ..Default::default() }
}

/// Open the Settings window; returns it so a second ⌘, doesn't open another one.
pub fn open(workspace: WeakEntity<Workspace>, page: Option<usize>, cx: &mut App) -> Option<AnyWindowHandle> {
    // For checking the layout: `PULT_SETTINGS_SIZE=560x560` — a window of that size (the smallest is 560×560).
    let (width, height) = std::env::var("PULT_SETTINGS_SIZE")
        .ok()
        .and_then(|value| value.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))))
        .unwrap_or((760., 640.));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(width), px(height)), cx))),
        window_min_size: Some(size(px(560.), px(560.))),
        app_id: Some("io.hitkey.pult".into()),
        // The window draws its own frame: the close, minimize and maximize buttons then sit in the title bar's row, as
        // on macOS, instead of in a second bar the desktop adds above it.
        window_decorations: Some(gpui_kit::WindowDecorations::Client),
        ..TitleBar::window_options()
    };
    gpui_kit::open_window(options, cx, |window, cx| {
        if !cfg!(target_os = "macos") {
            window.set_window_title(t("common.settings_2"));
        }
        cx.new(|cx| {
            let mut subscriptions = Vec::new();
            if let Some(entity) = workspace.upgrade() {
                subscriptions.push(cx.observe(&entity, |_, _, cx| cx.notify()));
            }
            if let Some(updater) = update::updater(cx) {
                subscriptions.push(cx.observe(&updater, |_, _, cx| cx.notify()));
            }
            // For checking the layout: `PULT_SYNC_ADDRESS` — the address is already entered and connecting has started.
            let preset = std::env::var("PULT_SYNC_ADDRESS").unwrap_or_default();
            let address = cx.new(|cx| {
                InputState::new(window, cx).placeholder("sync.example.com").default_value(preset.clone())
            });
            subscriptions.push(cx.subscribe_in(&address, window, |this: &mut SettingsView, _, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::PressEnter { .. } => this.sync_connect(window, cx),
                    InputEvent::Change => {
                        this.sync.error = None;
                        cx.notify();
                    }
                    _ => {}
                }
            }));
            let phase = if sync::config(&sync::Paths::real()).is_some() { Phase::On } else { Phase::Off };
            let saved_key = models::load(&crate::sync::Paths::real()).key;
            let key = cx.new(|cx| {
                let mut state = InputState::new(window, cx).placeholder(t("models.key_placeholder")).default_value(saved_key.clone());
                state.set_masked(true, window, cx);
                state
            });
            subscriptions.push(cx.subscribe_in(&key, window, |this: &mut SettingsView, _, event: &InputEvent, _, cx| {
                // Saved only on purpose — Enter or "Save" — never by leaving the field.
                match event {
                    InputEvent::PressEnter { .. } => this.models_key_commit(false, cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                }
            }));
            let saved_mm = models::load(&crate::sync::Paths::real()).minimax.key;
            // For checking the layout: `PULT_MM_CHECK=no-balance` — the field holds a key MiniMax accepted but had
            // nothing to charge.
            let (mm_preset, mm_check) = match std::env::var("PULT_MM_CHECK").as_deref() {
                Ok("no-balance") => (Some("sk-op-00000000000000000000000000000000000000000000000000".to_string()), Check::NoBalance),
                _ => (None, Check::Idle),
            };
            let mm_key = cx.new(|cx| {
                let mut state =
                    InputState::new(window, cx).placeholder(t("models.mm_key_placeholder")).default_value(mm_preset.unwrap_or(saved_mm.clone()));
                state.set_masked(true, window, cx);
                state
            });
            subscriptions.push(cx.subscribe_in(&mm_key, window, |this: &mut SettingsView, _, event: &InputEvent, _, cx| {
                // Saved only on purpose — Enter or "Save" — never by leaving the field.
                match event {
                    InputEvent::PressEnter { .. } => this.minimax_key_commit(false, cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                }
            }));
            let saved_ds = models::load(&crate::sync::Paths::real()).deepseek.key;
            // For checking the layout: `PULT_DS_TYPED=1` — DeepSeek's field holds a key that isn't saved yet.
            let ds_typed = std::env::var("PULT_DS_TYPED").is_ok().then(|| "sk-00000000000000000000000000000000".to_string());
            let ds_key = cx.new(|cx| {
                let mut state =
                    InputState::new(window, cx).placeholder(t("models.ds_key_placeholder")).default_value(ds_typed.unwrap_or(saved_ds.clone()));
                state.set_masked(true, window, cx);
                state
            });
            subscriptions.push(cx.subscribe_in(&ds_key, window, |this: &mut SettingsView, _, event: &InputEvent, _, cx| {
                // Saved only on purpose — Enter or "Save" — never by leaving the field.
                match event {
                    InputEvent::PressEnter { .. } => this.deepseek_key_commit(false, cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                }
            }));
            let saved_br = models::load(&crate::sync::Paths::real()).bedrock.key;
            let br_key = cx.new(|cx| {
                let mut state = InputState::new(window, cx).placeholder(t("models.br_key_placeholder")).default_value(saved_br.clone());
                state.set_masked(true, window, cx);
                state
            });
            subscriptions.push(cx.subscribe_in(&br_key, window, |this: &mut SettingsView, _, event: &InputEvent, _, cx| {
                // Saved only on purpose — Enter or "Save" — never by leaving the field.
                match event {
                    InputEvent::PressEnter { .. } => this.bedrock_key_commit(false, cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                }
            }));
            let mut view = SettingsView {
                workspace,
                sync: SyncUi { address, phase, busy: false, pushing: false, error: None, server: None, ticks: 0, sent_at: 0 },
                models: ModelsUi {
                    key,
                    check: Check::Idle,
                    connecting: false,
                    mm_key,
                    mm_check,
                    mm_connecting: mm_check == Check::NoBalance,
                    ds_key,
                    ds_check: Check::Idle,
                    ds_connecting: std::env::var("PULT_DS_TYPED").is_ok(),
                    br_key,
                    br_check: Check::Idle,
                    br_connecting: false,
                    br_main: ModelState::Idle,
                    br_small: ModelState::Idle,
                    shell_env: false,
                    bedrock_shell: false,
                },
                languages: LanguagesUi { statuses: None, busy: Default::default(), errors: Default::default() },
                fclaude: FclaudeUi {
                    settings: fclaude::settings(&sync::Paths::real().app),
                    present: fclaude::present(&sync::Paths::real().app),
                    latest: None,
                    checking: false,
                    failure: None,
                    install: None,
                },
                start_page: start_page(page),
                _subscriptions: subscriptions,
            };
            // Does the login shell set its own `ANTHROPIC_*`? It starts a shell the first time — not on the window's thread.
            cx.spawn(async move |this, cx| {
                let (found, bedrock) = cx
                    .background_spawn(async {
                        (sessions::login_has_any(&models::SHELL_NAMES), sessions::login_has_any(&models::BEDROCK_SHELL_NAMES))
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.models.shell_env = found;
                    this.models.bedrock_shell = bedrock;
                    cx.notify();
                });
            })
            .detach();
            view.sync_refresh(cx);
            view.languages_refresh(cx);
            view.fclaude_check(cx);
            if !preset.is_empty() && matches!(view.sync.phase, Phase::Off) {
                view.sync_connect(window, cx);
            }
            // Sending state changes outside Pult (hooks, periodic pass): the window rereads it on its own.
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                    let alive = this.update(cx, |this, cx| {
                        this.sync.ticks += 1;
                        // Something reached the server — refresh "On the server" right away, otherwise every half minute.
                        let sent_at = sync::status(&sync::Paths::real()).ok_at;
                        if sent_at != this.sync.sent_at || this.sync.ticks.is_multiple_of(15) {
                            this.sync.sent_at = sent_at;
                            this.sync_refresh(cx);
                        }
                        if matches!(this.sync.phase, Phase::On) {
                            cx.notify();
                        }
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            })
            .detach();
            view
        })
    })
    .ok()
    .map(|(handle, _)| handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(ok_at: u64, error: Option<&str>, error_at: u64, pending: u64) -> sync::Status {
        sync::Status { ok_at, error: error.map(str::to_string), error_at, pending, ..Default::default() }
    }

    #[test]
    fn sending_wins_over_everything() {
        assert!(matches!(sync_state(&status(10, Some("No connection."), 20, 1240), false), SyncState::Sending(text) if text == tr!("settings.pending_left_to_send", pending = files_label(1240)) && text.contains("1\u{202f}240")));
        assert!(matches!(sync_state(&status(10, None, 0, 0), true), SyncState::Sending(_)));
    }

    #[test]
    fn a_newer_error_is_shown_until_the_next_success() {
        assert!(matches!(sync_state(&status(10, Some("No connection."), 20, 0), false), SyncState::Failed(text) if text == "No connection."));
        assert!(matches!(sync_state(&status(30, Some("No connection."), 20, 0), false), SyncState::Idle(_)));
    }

    #[test]
    fn nothing_sent_yet() {
        assert!(matches!(sync_state(&status(0, None, 0, 0), false), SyncState::Idle(text) if text == t("settings.nothing_sent_yet")));
    }

    #[test]
    fn numbers_are_grouped() {
        assert_eq!(grouped(7), "7");
        assert_eq!(grouped(1240), "1\u{202f}240");
        assert_eq!(grouped(1234567), "1\u{202f}234\u{202f}567");
    }
}
