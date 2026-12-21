//! Pult window: title bar, project list, the Claude session terminal and the Connected to Claude panel.
//!
//! Each project has one pinned Claude Code session (see `sessions`). Every 3 seconds Pult
//! asks Claude Code what the sessions are doing and uses that to draw the list icons and the
//! Session section, and to decide what to show in place of the terminal.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};

use gpui_kit::component::{
    ActiveTheme as _, Collapsible, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, Theme, ThemeMode,
    TitleBar, WindowExt as _,
    accordion::Accordion,
    button::{Button, ButtonVariant, ButtonVariants as _},
    h_flex,
    kbd::Kbd,
    menu::{DropdownMenu as _, PopupMenuItem},
    select::{Select, SelectEvent, SelectItem, SelectState},
    notification::Notification,
    radio::Radio,
    resizable::{h_resizable, resizable_panel},
    sidebar::{Sidebar, SidebarCollapsible, SidebarGroup, SidebarItem, SidebarMenu, SidebarMenuItem},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::{
    AnyElement, AnyWindowHandle, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, Keystroke, MouseButton, ParentElement as _, PathPromptOptions, Render, SharedString, Styled as _,
    StatefulInteractiveElement as _, Window, div, prelude::FluentBuilder as _, px, rems,
};

use crate::actions::{
    AddFolders, AllSessions, SortSessions, ClearTerminal, CloneSubproject, CopyPath, GoBack, GoForward, NewProject, NewSubproject, OpenModels, OpenPalette, OpenSettings, PauseOthers,
    RemoveProject, RenameInPult, RenameProject, RestartSession, RevealInFinder, SplitProject, SwitchSession, ToggleImportant, ToggleInfo, TogglePause, ToggleSidebar, ToggleTheme, UseBedrock, UseClaude, UseDeepseek, UseGlm, UseMinimax, ZoomIn,
    ZoomOut, ZoomReset,
};
use gpui_kit::assets::IconName as AssetIcon;

use crate::claude::{ClaudeSetup, Scoped};
use crate::i18n::t;
use crate::dialogs::{self, PaletteAction};
use crate::migrate::{self, Move};

mod docs_card;
mod memory_watch;
mod sorting;
pub(crate) use sorting::{day_month, trash_label};
use crate::projects::{Project, ProjectStore, ThemePref, display_path, key_for, split_key};
use crate::rename::{self, Target};
use crate::sessions::{self, Activity, Agent, Transcript};
use crate::program_status::{Report, State};
use crate::terminal::{self, ClearBlocked, FontSizeChanged, ProcessExited, ProgramStatus, Terminal};

/// How often the live registry is read (`~/.claude/sessions`): files only, no process is started. What the running
/// sessions do, and which are running at all, comes from there.
const LIVE_TICK: Duration = Duration::from_secs(1);
/// How often the slower work runs: the memory of the session processes (`ps`), projects and sessions from other
/// computers, presence, the code rows.
const FULL: Duration = Duration::from_secs(15);
/// The same while macOS is short of memory.
const FULL_PRESSED: Duration = Duration::from_secs(45);
/// At most this many sessions start at once when Pult starts again the ones that were running.
const STARTS_AT_ONCE: usize = 2;
/// How long to wait for a closed session's process to exit before starting it again.
const EXIT_WAIT: Duration = Duration::from_secs(10);

/// What one full poll brings: the running sessions, the memory of their processes, whether `claude` is missing,
/// and the live registry it was read from.
type Polled = (Option<Vec<Agent>>, HashMap<u32, u64>, bool, HashMap<u32, sessions::Live>);

/// Folder move progress — shown by the move window.
pub struct MoveState {
    pub labels: Vec<&'static str>,
    /// Step in progress; `None` — the move finished or was rolled back.
    pub step: Option<usize>,
    pub error: Option<String>,
    pub done: bool,
}

/// A project the folder move will affect — a row in the move window.
pub struct Affected {
    /// The project folder: a split project gives one row per subproject.
    pub folder: String,
    pub name: String,
    pub state: &'static str,
    pub tone: Tone,
}

#[derive(Clone, Copy)]
pub enum Tone {
    Muted,
    Warning,
}

/// Fuck Claude is on, but the session started through Claude Code: why.
#[derive(Clone, Copy)]
enum FellBack {
    /// Its program is gone or doesn't start.
    Missing,
    /// The installed build needs a flag Pult no longer passes (older than `fclaude::SINGLE_BUILD`).
    OldBuild,
}

pub struct Workspace {
    /// The documentation mode cards (`workspace/docs_card.rs`).
    docs: docs_card::DocsState,
    /// Priority and memory of the sessions Pult runs (`memory_watch.rs`).
    memwatch: memory_watch::MemoryWatch,
    /// Sessions without a project, and sessions being taken from another window (`workspace/sorting.rs`).
    sorting: sorting::SortState,
    store: ProjectStore,
    projects: Vec<Project>,
    selected: Option<String>,
    history: Vec<String>,
    history_index: usize,
    sidebar_open: bool,
    info_open: bool,
    /// Expanded sections of the Connected to Claude panel.
    info_sections: Vec<usize>,
    terminal: Entity<Terminal>,
    focus_handle: FocusHandle,

    /// Where sessions run: here (`presence.json`) and on other computers (`presence.rs`).
    presence: crate::presence::Presence,
    remote: std::collections::BTreeMap<String, crate::presence::Remote>,
    /// What the program in an open project terminal last reported about itself (OSC 7501), by project. Only
    /// while that terminal is connected to it: the terminal says when the program is gone.
    program_status: HashMap<String, Report>,
    /// Projects whose session is being moved here from another computer: the session and when it was requested.
    handoff: HashMap<String, (String, u64)>,
    /// Projects whose session came here with "Continue here": from which computer (the steps stay on screen
    /// until it has started).
    moved_from: HashMap<String, String>,
    /// Projects whose code from another computer is being laid down before the session starts.
    restoring: HashMap<String, crate::code::Manifest>,
    /// Projects whose code from another computer didn't go into place: why, and the snapshot.
    code_stuck: HashMap<String, (crate::code::Stuck, crate::code::Manifest)>,
    /// Notifications from background work, shown at the next frame (it has no window at hand).
    notices: Vec<Notification>,
    /// Projects whose session is being stopped here for a move: waiting for the process to exit.
    releasing: HashMap<String, String>,
    /// When the server was last asked for updates during a move.
    pulled_for_move: Option<std::time::Instant>,

    /// GLM is connected (a key is saved): a project can be moved to it. Cached, the session panel draws it every frame.
    glm_key: bool,
    /// The same for MiniMax.
    minimax_key: bool,
    deepseek_key: bool,
    bedrock_key: bool,
    /// Bedrock's main model is another maker's: its sessions go through Pult's local address (and Fuck Claude).
    bedrock_pult: bool,
    /// The session panel's choice of models (`Select`): the current project's provider; its items are greyed out
    /// for providers without a key.
    models_select: Entity<SelectState<ModelChoices>>,
    /// The project, provider and items the Select was last set to, so a frame doesn't fight the user's choice.
    models_select_for: Option<(String, ModelTarget, Vec<bool>, Vec<String>)>,

    /// The running `claude` processes, Pult's and others', from the live registry (`sessions::agents_from_live`).
    agents: Vec<Agent>,
    /// The first full poll is done: before that, "no such session is running" means nothing.
    agents_loaded: bool,
    /// A full poll is under way: no second one is started meanwhile.
    polling: bool,
    /// When the last full poll ended.
    last_full: Option<std::time::Instant>,
    /// What the running processes wrote about themselves at the last read (see `sessions::Live`).
    live: HashMap<u32, sessions::Live>,
    /// Pult's own session processes: project → pid of the `claude` in its terminal. Pult started them; they end when
    /// Pult closes the terminal (pause, restart, quit) or by themselves (`ended`).
    procs: HashMap<String, u32>,
    /// Projects whose session process ended by itself (not by Pult): the last line it left in the terminal.
    ended: HashMap<String, Option<String>>,
    /// What `run.json` holds now (`runs.rs`): which sessions were running and whether a turn went on.
    runs: crate::runs::Runs,
    /// `run.json` was read at launch and the sessions in it were queued: from now on it is kept up to date.
    runs_loaded: bool,
    /// Sessions that were running when Pult last stopped and are not started again yet, in order; each with whether
    /// its turn was cut off.
    to_start: std::collections::VecDeque<(String, bool)>,
    /// Projects whose cut-off turn Pult continues once the session is ready: when it was started.
    continue_turn: HashMap<String, std::time::Instant>,
    /// Pult is quitting or updating: its own closing of the terminals is not "the sessions stopped".
    quitting: bool,
    /// Pult 0.2's background sessions are being stopped to start again in Pult's terminals (once, `begin_runs`).
    moving_in: bool,
    /// The "Code" row of the session panel, refreshed with every poll (no file reads while drawing).
    code_rows: HashMap<String, crate::code::Summary>,
    /// Sessions pinned during this run: a new one may still be empty and missing from Claude
    /// Code's list — such sessions are not dropped as nonexistent.
    bound_here: HashSet<String>,
    /// Memory of session processes, MB, by pid.
    memory: HashMap<u32, u64>,
    /// Projects whose session is starting right now.
    starting: HashSet<String>,
    /// Projects whose session restarts as soon as its turn ends: a language server was installed or removed,
    /// and Claude Code reads plugins and rules only when a session starts.
    restart_when_free: HashSet<String>,
    /// How new sessions start (Settings → Fuck Claude), read when it changes, not on every frame.
    pub(crate) fclaude_engine: crate::fclaude::Engine,
    /// Error from the last session start — shown in the placeholder.
    errors: HashMap<String, (Failure, String)>,
    /// Session started right in the project terminal (the folder wasn't trusted yet, or a pick from
    /// Claude Code's list): its id is found by the terminal process and pinned.
    pending_bind: HashMap<String, u32>,
    /// Projects whose pinned session turned out empty and was dropped: the placeholder explains why.
    dropped: HashSet<String>,
    /// Claude Code not found: the session list is empty and the shell can't find `claude`.
    claude_missing: bool,
    /// Projects paused during this run: don't attach to their session until they are continued.
    paused: HashSet<String>,
    /// Projects continued after a pause: while Claude Code still lists the session as stopped.
    resumed: HashSet<String>,
    /// When `/rename` was last sent to the project's session — at most once every 30 s.
    renamed: HashMap<String, std::time::Instant>,
    /// Projects where another session is being chosen.
    switching: HashSet<String>,
    /// Session selected in the list (not pinned yet).
    choice: HashMap<String, String>,
    /// The folder's conversations to choose from; read when the chooser opens.
    transcripts: HashMap<String, Vec<Transcript>>,
    previous_open: bool,
    /// Folder being moved right now: don't attach to its sessions.
    moving: Option<PathBuf>,
    /// Projects in the folder being moved that weren't paused — they continue after the move.
    moving_live: HashSet<String>,
    settings_window: Option<AnyWindowHandle>,
    move_state: Option<MoveState>,
    /// The subproject last opened in each split project: clicking the project row goes back to it.
    last_sub: HashMap<String, String>,
    /// A split project whose subprojects must be unfolded in the sidebar: one of them was just opened.
    reveal: Option<String>,
    /// `/rename` commands Pult typed into a session's input and when: checked a few seconds later.
    typed: HashMap<String, (String, std::time::Instant)>,
    /// Projects whose session did not take Pult's `/rename`: not tried again while Pult runs.
    rename_failed: HashSet<String>,
    /// The current subproject's neighbours as its session knows them (`journal::neighbours_of`), shown in the
    /// session panel; empty for an ordinary project.
    neighbours: Vec<crate::journal::Neighbour>,
    /// Project keys that changed (split, merge, rename): a session start that was running at that moment
    /// still reports under the key it began with.
    rekeyed: HashMap<String, String>,
    _appearance: Option<gpui_kit::Subscription>,
    _quit: Option<gpui_kit::Subscription>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = ProjectStore::load();
        terminal::profile::set_theme(store.terminal_theme());
        let projects = store.list();
        // The project that was open when Pult quit; otherwise the first one.
        let selected = store
            .last_selected()
            .map(str::to_string)
            .or_else(|| projects.first().map(|project| project.id().to_string()));
        // For checking the look without clicks: `PULT_SHOW=<project key>` opens that project (`MAPLE/Finance`).
        let selected = std::env::var("PULT_SHOW")
            .ok()
            .filter(|key| projects.iter().any(|project| project.id() == key.as_str()))
            .or(selected);
        // Split projects need the journal hooks (they may have been split before, or on another computer).
        if projects.iter().any(|project| project.sub().is_some()) {
            crate::journal::ensure_hooks();
        }
        let font_size = store.terminal_font_size();
        let terminal = cx.new(|cx| Terminal::new(font_size, cx));
        let models_select = cx.new(|cx| SelectState::new(model_choices(&[true; 5], &[]), None, window, cx).searchable(true));
        cx.subscribe_in(&models_select, window, |this, _, event: &SelectEvent<ModelChoices>, window, cx| {
            let SelectEvent::Confirm(Some(target)) = event else { return };
            let Some(id) = this.current().map(|project| project.id().to_string()) else { return };
            match target {
                ModelTarget::Provider(provider) => this.switch_project_provider(&id, *provider, false, window, cx),
                ModelTarget::BedrockModel(model) => this.switch_bedrock_model(&id, model.clone(), false, window, cx),
            }
            // Refused or asked first: the Select goes back to what the project actually uses.
            this.models_select_for = None;
            cx.notify();
        })
        .detach();
        cx.subscribe(&terminal, |this, _, event: &FontSizeChanged, _| {
            this.store.set_terminal_font_size(event.0);
        })
        .detach();
        cx.subscribe(&terminal, |this, _, event: &ProgramStatus, cx| {
            let changed = match &event.report {
                // The program withdrew its record: nothing is known about it now.
                Some(report) if report.state == State::Clear => this.program_status.remove(&event.id).is_some(),
                Some(report) => this.program_status.insert(event.id.clone(), report.clone()) != Some(report.clone()),
                None => this.program_status.remove(&event.id).is_some(),
            };
            if changed {
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&terminal, |this, _, event: &ProcessExited, cx| this.on_exit(event, cx)).detach();
        cx.subscribe_in(&terminal, window, |_, _, event: &ClearBlocked, window, cx| {
            window.push_notification(
                Notification::info(tr!("workspace.event_is_turned_off_in", event = event.0)),
                cx,
            );
        })
        .detach();
        let mut this = Self {
            store,
            projects,
            selected: None,
            history: Vec::new(),
            history_index: 0,
            sidebar_open: true,
            info_open: false,
            info_sections: Vec::new(),
            terminal,
            focus_handle: cx.focus_handle(),
            presence: crate::presence::Presence::load(),
            remote: Default::default(),
            handoff: HashMap::new(),
            moved_from: HashMap::new(),
            restoring: HashMap::new(),
            code_stuck: HashMap::new(),
            notices: Vec::new(),
            releasing: HashMap::new(),
            pulled_for_move: None,
            glm_key: false,
            minimax_key: false,
            deepseek_key: false,
            bedrock_key: false,
            bedrock_pult: false,
            models_select,
            models_select_for: None,
            agents: Vec::new(),
            agents_loaded: false,
            polling: false,
            last_full: None,
            live: HashMap::new(),
            procs: HashMap::new(),
            ended: HashMap::new(),
            runs: crate::runs::Runs::default(),
            runs_loaded: false,
            to_start: Default::default(),
            continue_turn: HashMap::new(),
            docs: Default::default(),
            memwatch: Default::default(),
            sorting: Default::default(),
            quitting: false,
            moving_in: false,
            code_rows: HashMap::new(),
            bound_here: HashSet::new(),
            memory: HashMap::new(),
            starting: HashSet::new(),
            restart_when_free: HashSet::new(),
            fclaude_engine: crate::fclaude::engine(&crate::sync::Paths::real().app),
            program_status: HashMap::new(),
            errors: HashMap::new(),
            pending_bind: HashMap::new(),
            dropped: HashSet::new(),
            claude_missing: false,
            paused: HashSet::new(),
            resumed: HashSet::new(),
            switching: HashSet::new(),
            renamed: HashMap::new(),
            choice: HashMap::new(),
            transcripts: HashMap::new(),
            previous_open: false,
            moving: None,
            moving_live: HashSet::new(),
            settings_window: None,
            move_state: None,
            last_sub: HashMap::new(),
            reveal: None,
            rekeyed: HashMap::new(),
            neighbours: Vec::new(),
            typed: HashMap::new(),
            rename_failed: HashSet::new(),
            _appearance: None,
            _quit: None,
        };
        this.apply_theme(cx);
        // However Pult goes away (⌘Q, an update, logout or shutdown): `run.json` keeps what was running, and Pult's
        // own closing of the terminals isn't taken for the sessions stopping.
        this._quit = Some(cx.on_app_quit(|this, _| {
            this.record_runs();
            this.quitting = true;
            async {}
        }));
        // System: the theme follows the macOS appearance.
        this._appearance = Some(cx.observe_window_appearance(window, |this, _, cx| {
            if this.store.theme() == ThemePref::System {
                this.apply_theme(cx);
            }
        }));
        // Pult remembers its window frame like any Mac app (Apple HIG: Remember Window State).
        cx.observe_window_bounds(window, |this, window, _| {
            let bounds = window.bounds();
            this.store.set_window_frame([
                bounds.origin.x / px(1.),
                bounds.origin.y / px(1.),
                bounds.size.width / px(1.),
                bounds.size.height / px(1.),
            ]);
        })
        .detach();
        // Updates: found automatically — a notification; from the Check for Updates… menu — the window or an answer right away.
        if let Some(updater) = crate::update::updater(cx) {
            // The update button in the sidebar follows the updater's state.
            cx.observe(&updater, |_, _, cx| cx.notify()).detach();
            cx.subscribe_in(&updater, window, |this, _, event: &crate::update::UpdateEvent, window, cx| {
                use crate::update::{Origin, UpdateEvent};
                match event {
                    // Found automatically: the sidebar shows a button at its bottom; a notification only when
                    // the sidebar is hidden and the button is out of sight.
                    UpdateEvent::Found(Origin::Auto) => {
                        if !this.sidebar_open {
                            window.push_notification(crate::update::notice(cx), cx);
                        }
                    }
                    UpdateEvent::Found(Origin::Menu) => crate::update::open_dialog(window, cx),
                    UpdateEvent::Latest(Origin::Menu) => {
                        window.push_notification(tr!("workspace.you_have_latest_version_env", env = env!("CARGO_PKG_VERSION")), cx)
                    }
                    UpdateEvent::CheckFailed(Origin::Menu, error) => window.push_notification(Notification::error(error.clone()), cx),
                    _ => {}
                }
            })
            .detach();
        }
        if let Some(version) = crate::update::take_installed() {
            cx.defer_in(window, move |_, window, cx| window.push_notification(tr!("workspace.pult_updated_to_version", version = version), cx));
        }
        if let Some(id) = selected {
            this.select(&id, window, cx);
            // The launch selection is not the user opening a subproject: a folded project stays folded.
            this.reveal = None;
        }
        // Every ten seconds: the priority and memory of the sessions Pult runs (`memory_watch.rs`).
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor().timer(memory_watch::TICK).await;
            if this.update_in(cx, |this, window, cx| this.memory_tick(window, cx)).is_err() {
                break;
            }
        })
        .detach();
        // Polls run in the background only — the window never waits for them. Every second the live registry is read
        // from files (which sessions run and what they do); every `FULL` (less often when memory is short) the slower
        // work runs too; never two at once.
        cx.spawn(async move |this, cx| {
            let mut first = true;
            loop {
                if !first {
                    cx.background_executor().timer(LIVE_TICK).await;
                }
                first = false;
                let pressed = cx.background_spawn(async { sessions::memory_pressure() >= 2 }).await;
                let every = if pressed { FULL_PRESSED } else { FULL };
                let Ok(full) = this.update(cx, |this, _| {
                    let go = this.last_full.is_none_or(|at| at.elapsed() >= every);
                    if go && this.polling {
                        return false;
                    }
                    if go {
                        this.polling = true;
                    }
                    go
                }) else {
                    break;
                };
                if full {
                    let result = cx.background_spawn(async { poll_agents() }).await;
                    if this.update(cx, |this, cx| this.on_agents(result, cx)).is_err() {
                        break;
                    }
                } else {
                    let live = cx.background_spawn(async { sessions::live_sessions() }).await;
                    if this.update(cx, |this, cx| this.on_live(live, cx)).is_err() {
                        break;
                    }
                }
            }
        })
        .detach();
        // The key the `@z_ai/coding-helper` utility saved is taken once, at launch: the GLM choice works at once.
        crate::models::adopt_helper_key(&crate::sync::Paths::real());
        // The same for a MiniMax key that MiniMax's own setup wrote into Claude Code's settings.
        crate::models::adopt_minimax_key(&crate::sync::Paths::real());
        // Before 0.2.0 GLM was switched on for everything in `~/.claude/settings.json`: now it is per project.
        crate::models::migrate_global(&crate::sync::Paths::real());
        // Since 0.3.1 a project without a choice of its own is on Claude: the ones that followed "GLM by default" keep GLM.
        if crate::models::take_default_glm(&crate::sync::Paths::real()) {
            this.store.set_providers(crate::models::provider_key(crate::models::Provider::Glm), false);
            this.reload();
        }
        this.refresh_models();
        // Bedrock's models are tried with the key once a day, so the panel greys out the ones the account can't use
        // and stops greying out one the company opens.
        cx.spawn(async move |this, cx| {
            loop {
                let paths = crate::sync::Paths::real();
                let stale = crate::models::bedrock_access_stale(&paths);
                if stale && cx.background_spawn(async move { crate::models::refresh_bedrock_access(&paths) }).await {
                    let alive = this.update(cx, |this, cx| {
                        this.refresh_models();
                        this.models_select_for = None;
                        cx.notify();
                    });
                    if alive.is_err() {
                        return;
                    }
                }
                cx.background_executor().timer(std::time::Duration::from_secs(60 * 60)).await;
            }
        })
        .detach();
        // A newer Fuck Claude build: said once a launch and then once a day, while it is installed.
        cx.spawn(async move |this, cx| {
            let mut told: Option<String> = None;
            loop {
                cx.background_executor().timer(Duration::from_secs(20)).await;
                let newer = cx
                    .background_spawn(async {
                        let data = crate::sync::Paths::real().app;
                        let have = crate::fclaude::settings(&data).version?;
                        if !crate::fclaude::present(&data) {
                            return None;
                        }
                        let build = crate::fclaude::latest().ok()?;
                        crate::fclaude::newer(&build.version, &have).then_some(build.version)
                    })
                    .await;
                if let Some(version) = newer.filter(|version| told.as_ref() != Some(version)) {
                    let note = tr!("fclaude.update_available", version = version);
                    told = Some(version);
                    if this.update(cx, |this, cx| {
                        this.notices.push(Notification::info(note));
                        cx.notify();
                    }).is_err() {
                        break;
                    }
                }
                cx.background_executor().timer(Duration::from_secs(24 * 3600)).await;
            }
        })
        .detach();
        this
    }

    fn current(&self) -> Option<&Project> {
        let id = self.selected.as_ref()?;
        self.projects.iter().find(|project| project.id() == id)
    }

    fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|project| project.id() == id)
    }

    /// The running process of a session: Pult's own first (another `claude` may have the same conversation open in
    /// another terminal).
    fn agent(&self, session: &str) -> Option<&Agent> {
        let mut found = self.agents.iter().filter(|agent| agent.session_id == session);
        let first = found.next()?;
        if self.is_ours(first) {
            return Some(first);
        }
        found.find(|agent| self.is_ours(agent)).or(Some(first))
    }

    /// The process is one Pult started in a project terminal.
    fn is_ours(&self, agent: &Agent) -> bool {
        agent.pid.is_some_and(|pid| self.procs.values().any(|ours| *ours == pid))
    }

    /// The project's background session of Pult 0.2 is being moved into Pult's terminal right now.
    fn moving_in_here(&self, project: &Project) -> bool {
        self.moving_in && project.session().and_then(|session| self.agent(session)).is_some_and(Agent::is_background)
    }

    /// The project's session process is Pult's and still runs (it may not be in the registry yet).
    fn runs_here(&self, id: &str) -> bool {
        self.procs.get(id).is_some_and(|pid| sessions::alive(*pid))
    }

    /// The project's session runs on another computer (and not here): that computer's name.
    fn elsewhere(&self, project: &Project) -> Option<String> {
        let session = project.session()?;
        if self.agent(session).is_some_and(Agent::is_running) || self.handoff.contains_key(project.id()) {
            return None;
        }
        let remote = self.remote.get(session)?;
        let now = crate::presence::unix_now();
        // Another computer just asked for the session (it was already released here) — also "there",
        // even before it has started it: Continue here at that moment would launch a second one.
        let claimed = self.presence.claimed.get(session).copied().unwrap_or(0);
        let taking = remote.takeover_at > claimed && now.saturating_sub(remote.takeover_at) < 600;
        // Went silent while running there, and not taken here since: maybe still running there (a computer that
        // only lost its connection must not have its sessions started a second time).
        let silent = remote.silent(now) && remote.active_at > claimed;
        (remote.active(now) || taking || silent).then(|| remote.device.clone())
    }

    /// The session ran on another computer after it last ran here (or never ran here).
    fn last_ran_elsewhere(&self, session: &str) -> bool {
        let Some(remote) = self.remote.get(session) else {
            return false;
        };
        let here = self.presence.active.get(session).copied().max(self.presence.claimed.get(session).copied()).unwrap_or(0);
        remote.active_at > here
    }

    /// Continue here: ask the other computer for the session. It pauses it, the whole conversation
    /// arrives here — then the session starts here (`track_presence`).
    fn take_over(&mut self, project: &Project, cx: &mut Context<Self>) {
        let Some(session) = project.session().map(str::to_string) else {
            return;
        };
        let now = crate::presence::unix_now();
        self.errors.remove(project.id());
        self.handoff.insert(project.id().to_string(), (session.clone(), now));
        if let Some(remote) = self.remote.get(&session) {
            self.moved_from.insert(project.id().to_string(), remote.device.clone());
        }
        self.code_stuck.remove(project.id());
        self.presence.takeover.insert(session, now);
        self.presence.save();
        crate::sync::pull_now();
        self.pulled_for_move = Some(std::time::Instant::now());
        cx.notify();
    }

    /// The code snapshot the other computer made after stopping the session has arrived (or code isn't carried here).
    fn code_arrived(&self, session: &str, released_at: u64) -> bool {
        if !crate::code::enabled() {
            return true;
        }
        let paths = crate::sync::Paths::real();
        crate::code::manifest(&paths, session).is_some_and(|manifest| manifest.at >= released_at && crate::code::ready(&paths, &manifest))
    }

    /// Lay a session's code from another computer down, then start the session in it.
    fn restore_code(&mut self, project: &Project, manifest: crate::code::Manifest, cx: &mut Context<Self>) {
        let id = project.id().to_string();
        self.restoring.insert(id.clone(), manifest.clone());
        self.errors.remove(&id);
        self.moved_from.entry(id.clone()).or_insert_with(|| manifest.device_name.clone());
        cx.notify();
        let folder = project.path().to_path_buf();
        let transcript = project.session().and_then(|session| sessions::transcript_path(project.path(), session));
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let paths = crate::sync::Paths::real();
                    // The bundle may still be on its way after its description.
                    let mut waited = 0;
                    while !crate::code::ready(&paths, &manifest) {
                        if waited >= 60 {
                            return Err((crate::code::Stuck::NotArrived, manifest));
                        }
                        let _ = crate::sync::pull(&paths);
                        std::thread::sleep(Duration::from_secs(3));
                        waited += 3;
                    }
                    crate::code::restore(&paths, &folder, &manifest, transcript.as_deref()).map_err(|stuck| (stuck, manifest))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let id = this.live_key(&id);
                let device = this.restoring.remove(&id).map(|manifest| manifest.device_name).unwrap_or_default();
                match result {
                    Ok(restored) => {
                        if let Some((wanted, used)) = restored.renamed {
                            this.notices.push(Notification::info(tr!(
                                "code.branch_renamed",
                                device = device,
                                wanted = wanted,
                                used = used
                            )));
                        }
                        if let Some(project) = this.project(&id).cloned() {
                            this.resume(&project, cx);
                        }
                    }
                    Err((stuck, manifest)) => {
                        this.code_stuck.insert(id, (stuck, manifest));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// "Continue without code": the snapshot isn't asked about again, the session starts with the code that's here.
    fn continue_without_code(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some((stuck, manifest)) = self.code_stuck.remove(id) else { return };
        crate::code::skip(&crate::sync::Paths::real(), &manifest);
        let text = match stuck {
            crate::code::Stuck::Dirty { branch, .. } => {
                tr!("code.continues_without_code_kept", device = manifest.device_name, branch = branch)
            }
            _ => tr!("code.continues_without_code", device = manifest.device_name),
        };
        self.notices.push(Notification::info(text));
        if let Some(project) = self.project(id).cloned() {
            self.resume(&project, cx);
        }
        cx.notify();
    }

    /// "Cancel" on stuck code: the session stays paused here; its code is where it was.
    fn keep_code_there(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some((_, manifest)) = self.code_stuck.remove(id) else { return };
        self.moved_from.remove(id);
        self.paused.insert(id.to_string());
        self.notices.push(Notification::info(tr!("code.paused_code_stayed", device = manifest.device_name)));
        cx.notify();
    }

    /// "Try again" on stuck code.
    fn retry_code(&mut self, id: &str, cx: &mut Context<Self>) {
        self.code_stuck.remove(id);
        if let Some(project) = self.project(id).cloned() {
            self.resume(&project, cx);
        }
        cx.notify();
    }

    /// The code step of a move: what comes, or why nothing does.
    fn code_step(&self, session: &str) -> (SharedString, terminal::Step) {
        let paths = crate::sync::Paths::real();
        if !crate::code::enabled() {
            return (t("code.step_off_here").into(), terminal::Step::Skip);
        }
        let manifest = crate::code::manifest(&paths, session).filter(|manifest| crate::sync::config(&paths).is_none_or(|config| config.device != manifest.device));
        let Some(manifest) = manifest else {
            return (t("code.step_receiving").into(), terminal::Step::Wait);
        };
        let label: SharedString = match manifest.status {
            crate::code::Status::Off => tr!("code.step_off_there", device = manifest.device_name).into(),
            crate::code::Status::Nogit => t("code.step_nogit").into(),
            crate::code::Status::Big => t("code.step_big").into(),
            crate::code::Status::Ok if manifest.worktree => {
                tr!("code.step_worktree", name = manifest.worktree_name, files = crate::i18n::count(manifest.files as u64, "code.changed_files")).into()
            }
            crate::code::Status::Ok if manifest.files > 0 => {
                tr!("code.step_files", files = crate::i18n::count(manifest.files as u64, "code.changed_files")).into()
            }
            crate::code::Status::Ok => t("code.step_no_changes").into(),
        };
        let carried = manifest.status == crate::code::Status::Ok && (manifest.worktree || manifest.files > 0 || !manifest.bundle.is_empty());
        (label, if carried || manifest.status == crate::code::Status::Big { terminal::Step::Wait } else { terminal::Step::Skip })
    }

    /// The four steps of a move, `current` — the one in progress.
    fn move_steps(&self, session: &str, device: &str, current: usize) -> Vec<(SharedString, terminal::Step)> {
        let (code_label, code_kind) = self.code_step(session);
        let labels: [(SharedString, bool); 4] = [
            (tr!("code.step_pause_there", device = device).into(), false),
            (t("code.step_conversation").into(), false),
            (code_label, code_kind == terminal::Step::Skip),
            (t("code.step_continue").into(), false),
        ];
        labels
            .into_iter()
            .enumerate()
            .map(|(index, (label, skip))| {
                let step = if skip {
                    terminal::Step::Skip
                } else if index < current {
                    terminal::Step::Done
                } else if index == current {
                    terminal::Step::Now
                } else {
                    terminal::Step::Wait
                };
                (label, step)
            })
            .collect()
    }

    fn cancel_take_over(&mut self, id: &str, cx: &mut Context<Self>) {
        self.moved_from.remove(id);
        if let Some((session, _)) = self.handoff.remove(id) {
            self.presence.takeover.remove(&session);
            self.presence.save();
        }
        cx.notify();
    }

    /// Once per poll: mark sessions running here, hand over a session another computer asked for,
    /// and start the one being moved here once its conversation has fully arrived.
    fn track_presence(&mut self, cx: &mut Context<Self>) {
        let paths = crate::sync::Paths::real();
        let Some(own) = crate::sync::own_snapshot(&paths) else {
            return;
        };
        let now = crate::presence::unix_now();
        self.remote = crate::presence::remote(&crate::sync::shared_dir(&paths), &own);
        let mut changed = false;

        // Running here: pinned sessions with a live process. A just-started one is "claimed".
        let running: Vec<String> = self
            .projects
            .iter()
            .filter_map(Project::session)
            .filter(|session| self.agent(session).is_some_and(Agent::is_running))
            .map(str::to_string)
            .collect();
        for session in &running {
            if !self.presence.active.contains_key(session) {
                self.presence.claim(session, now);
                // The move is done once the session is running here: until then the request stays, so
                // the other computer doesn't start it again while it is starting here.
                self.presence.takeover.remove(session);
                changed = true;
            }
        }
        changed |= self.presence.beat(&running, now);

        // Another computer asked for the session after it was started here — pause it.
        let asked: Vec<(String, String)> = self
            .projects
            .iter()
            .filter_map(|project| {
                let session = project.session()?;
                let remote = self.remote.get(session)?;
                let claimed = self.presence.claimed.get(session).copied().unwrap_or(0);
                (running.iter().any(|running| running == session)
                    && remote.takeover_at > claimed
                    && now.saturating_sub(remote.takeover_at) < 600
                    && !self.releasing.contains_key(project.id()))
                .then(|| (project.id().to_string(), session.to_string()))
            })
            .collect();
        for (id, session) in asked {
            self.stop_process(&id, cx);
            self.paused.insert(id.clone());
            self.releasing.insert(id, session);
        }
        // A session stopped for a move has exited: its conversation is now final.
        let released: Vec<(String, String)> = self
            .releasing
            .iter()
            .filter(|(_, session)| !self.agent(session).is_some_and(Agent::is_running))
            .map(|(id, session)| (id.clone(), session.clone()))
            .collect();
        for (id, session) in released {
            self.releasing.remove(&id);
            let Some(project) = self.project(&id).cloned() else { continue };
            let len = sessions::transcript_len(project.path(), &session);
            self.presence.active.remove(&session);
            self.presence.released.insert(session.clone(), crate::presence::Released { at: now, len, code: true });
            if let Some(transcript) = sessions::transcript_path(project.path(), &session) {
                crate::sync::push_transcript_now(transcript);
            }
            changed = true;
        }

        // Moving here: the other computer released the session (or is silent) and the conversation fully arrived.
        let moving: Vec<(String, String, u64)> =
            self.handoff.iter().map(|(id, (session, since))| (id.clone(), session.clone(), *since)).collect();
        for (id, session, since) in moving {
            let Some(project) = self.project(&id).cloned() else {
                self.handoff.remove(&id);
                continue;
            };
            let remote = self.remote.get(&session).cloned().unwrap_or_default();
            let len = sessions::transcript_len(project.path(), &session);
            let released = remote.released.filter(|released| released.at >= since);
            let ready = match released {
                Some(released) => len >= released.len && (!released.code || self.code_arrived(&session, released.at)),
                None => !remote.active(now),
            };
            if ready {
                self.handoff.remove(&id);
                self.presence.claim(&session, now);
                changed = true;
                self.paused.remove(&id);
                self.resumed.remove(&id);
                self.resume(&project, cx);
            } else if now.saturating_sub(since) > 180 {
                self.handoff.remove(&id);
                self.presence.takeover.remove(&session);
                changed = true;
                self.moved_from.remove(&id);
                self.errors.insert(
                    id,
                    (
                        Failure::Move,
                        tr!("workspace.device_didn_t_respond_for", device = remote.device),
                    ),
                );
            } else if self.pulled_for_move.is_none_or(|last| last.elapsed().as_secs() >= 5) {
                crate::sync::pull_now();
                self.pulled_for_move = Some(std::time::Instant::now());
            }
        }
        if changed {
            self.presence.save();
        }
    }

    /// What the project's pinned session is doing; `None` — no session, or the folder is gone.
    fn activity(&self, project: &Project) -> Option<Activity> {
        if !project.exists() {
            return None;
        }
        if self.starting.contains(project.id())
            || self.handoff.contains_key(project.id())
            || self.restoring.contains_key(project.id())
            || self.to_start.iter().any(|(id, _)| id == project.id())
            || self.moving_in_here(project)
        {
            return Some(Activity::Working);
        }
        // The session ended by itself: the person decides (Try Again or a new session).
        if self.ended.contains_key(project.id()) {
            return Some(Activity::Waiting);
        }
        // The code from another computer didn't go into place: the person decides.
        if self.code_stuck.contains_key(project.id()) {
            return Some(Activity::Waiting);
        }
        let session = project.session()?;
        if self.is_paused(project) {
            return Some(Activity::Stopped);
        }
        // An open terminal hears the program itself: at once, and not a poll later.
        if let Some(report) = self.program_status.get(project.id()) {
            return Some(activity_of(report.state));
        }
        match self.agent(session) {
            Some(agent) => Some(agent.activity()),
            // Pult's process has started and Claude Code hasn't written about itself yet.
            None if self.runs_here(project.id()) => Some(Activity::Working),
            None => Some(Activity::Stopped),
        }
    }

    /// Project is paused: paused here, or its session has no process and wasn't started in this run (Pult doesn't
    /// start it again after a launch unless it was running when Pult stopped — `runs.rs`). Opening such a project
    /// doesn't continue it: only the Continue button does.
    fn is_paused(&self, project: &Project) -> bool {
        let id = project.id();
        if self.paused.contains(id) {
            return true;
        }
        if self.runs_here(id) || self.to_start.iter().any(|(queued, _)| queued == id) {
            return false;
        }
        match project.session().and_then(|session| self.agent(session)) {
            Some(agent) => !agent.is_running() && !self.resumed.contains(id),
            None => !self.resumed.contains(id),
        }
    }

    fn reload(&mut self) {
        self.projects = self.store.list();
    }

    fn is_moving(&self, project: &Project) -> bool {
        self.moving.as_deref().is_some_and(|dir| migrate::is_under(project.path(), dir))
    }

    pub(crate) fn root(&self) -> PathBuf {
        self.store.root().to_path_buf()
    }

    /// How many Pult projects are in the main folder (a split project is one).
    pub(crate) fn root_count(&self) -> usize {
        self.projects
            .iter()
            .filter(|project| self.store.in_root(project.path()))
            .map(Project::folder)
            .collect::<HashSet<_>>()
            .len()
    }

    pub(crate) fn font_size(&self, cx: &gpui_kit::App) -> f32 {
        self.terminal.read(cx).font_size()
    }

    pub(crate) fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        self.terminal.update(cx, |terminal, cx| terminal.set_font_size(size, cx));
    }

    pub(crate) fn terminal_theme(&self) -> terminal::profile::Theme {
        self.store.terminal_theme()
    }

    /// Repaint every terminal and its placeholders in `theme`; fonts and sizes stay.
    pub(crate) fn set_terminal_theme(&mut self, theme: terminal::profile::Theme, cx: &mut Context<Self>) {
        self.store.set_terminal_theme(theme);
        terminal::profile::set_theme(theme);
        self.terminal.update(cx, |_, cx| cx.notify());
        cx.notify();
        cx.refresh_windows();
    }

    /// Pult projects inside the folder and what will happen to their session during the move.
    pub(crate) fn affected(&self, dir: &Path) -> Vec<Affected> {
        self.projects
            .iter()
            .filter(|project| migrate::is_under(project.path(), dir))
            .map(|project| {
                let (state, tone) = match (project.session(), self.activity(project)) {
                    (None, _) => (t("workspace.no_session"), Tone::Muted),
                    (_, Some(Activity::Working)) => (t("workspace.claude_is_working_current_turn"), Tone::Warning),
                    (_, Some(Activity::Stopped)) => (t("workspace.paused"), Tone::Muted),
                    _ => (t("workspace.will_pause_and_continue"), Tone::Muted),
                };
                Affected { folder: project.folder().to_string(), name: project.title(), state, tone }
            })
            .collect()
    }

    /// Claude Code sessions inside the folder that are open outside Pult (in another terminal or window).
    pub(crate) fn blockers(&self, dir: &Path, cx: &gpui_kit::App) -> Vec<PathBuf> {
        let terminal = self.terminal.read(cx);
        let ours: Vec<u32> = self.projects.iter().filter_map(|project| terminal.pid(project.id())).collect();
        migrate::blockers(&self.agents, dir, &ours)
    }

    pub(crate) fn refresh_agents(&mut self, cx: &mut Context<Self>) {
        self.refresh(cx);
    }

    /// Before a move: close the terminals of the folder's projects and don't attach to them while the move runs.
    pub(crate) fn begin_move(&mut self, dir: &Path, cx: &mut Context<Self>) {
        self.moving = Some(dir.to_path_buf());
        let inside: Vec<Project> =
            self.projects.iter().filter(|project| migrate::is_under(project.path(), dir)).cloned().collect();
        self.moving_live = inside
            .iter()
            .filter(|project| project.session().is_some() && !self.is_paused(project))
            .map(|project| project.id().to_string())
            .collect();
        // Their `claude` processes exit (SIGHUP); the move waits for that before touching the transcripts.
        for project in &inside {
            self.stop_process(project.id(), cx);
            self.pending_bind.remove(project.id());
        }
        self.sync_terminal(cx);
        cx.notify();
    }

    /// Folder and Claude data moved: Pult switches to the new paths.
    pub(crate) fn finish_move(&mut self, to: &Path, target: &Target, cx: &mut Context<Self>) {
        match target {
            Target::Root => {
                self.store.move_root(to.to_path_buf());
                self.reload();
            }
            Target::Project(id) => {
                let folder = split_key(id).0.to_string();
                let before: Vec<String> = self.siblings(&folder).iter().map(|project| project.id().to_string()).collect();
                if let Ok(new_id) = self.store.relocate(id, to.to_path_buf()) {
                    self.reload();
                    let new_folder = split_key(&new_id).0.to_string();
                    for old in before {
                        self.rekey(&old, &key_for(&new_folder, split_key(&old).1));
                    }
                    if let Some(last) = self.last_sub.remove(&folder) {
                        self.last_sub.insert(new_folder.clone(), key_for(&new_folder, split_key(&last).1));
                    }
                }
            }
        }
        crate::journal::reset(&crate::journal::data_dir());
        self.moving = Some(to.to_path_buf());
        cx.notify();
    }

    /// Move finished: the sessions that ran start again, at the new paths.
    pub(crate) fn end_move(&mut self, cx: &mut Context<Self>) {
        self.moving = None;
        self.start_moved(cx);
    }

    /// Move failed and was rolled back: the sessions that ran start again, at the old paths.
    pub(crate) fn abort_move(&mut self, cx: &mut Context<Self>) {
        self.moving = None;
        self.start_moved(cx);
    }

    fn start_moved(&mut self, cx: &mut Context<Self>) {
        for id in std::mem::take(&mut self.moving_live) {
            if let Some(project) = self.project(&id).cloned() {
                self.resume(&project, cx);
            }
        }
        self.refresh(cx);
        cx.notify();
    }

    /// The project's folder was renamed — its id (the folder name) changes to the new one everywhere.
    fn rekey(&mut self, old: &str, new: &str) {
        if old == new {
            return;
        }
        // Nothing lives under the new key yet; leftovers of a removed project with that name go.
        self.forget_state(new);
        if let Some(report) = self.program_status.remove(old) {
            self.program_status.insert(new.to_string(), report);
        }
        self.rekeyed.remove(new);
        self.rekeyed.insert(old.to_string(), new.to_string());
        if self.selected.as_deref() == Some(old) {
            self.selected = Some(new.to_string());
        }
        for entry in &mut self.history {
            if entry == old {
                *entry = new.to_string();
            }
        }
        for set in [&mut self.paused, &mut self.resumed, &mut self.switching, &mut self.starting, &mut self.moving_live] {
            if set.remove(old) {
                set.insert(new.to_string());
            }
        }
        if let Some(value) = self.handoff.remove(old) {
            self.handoff.insert(new.to_string(), value);
        }
        if let Some(value) = self.releasing.remove(old) {
            self.releasing.insert(new.to_string(), value);
        }
        if let Some(value) = self.pending_bind.remove(old) {
            self.pending_bind.insert(new.to_string(), value);
        }
        self.renamed.remove(old);
        self.choice.remove(old);
        self.transcripts.remove(old);
        self.errors.remove(old);
    }

    /// The key a project has now, given the key it had when something started (see `rekeyed`).
    fn live_key(&self, id: &str) -> String {
        let mut id = id.to_string();
        for _ in 0..4 {
            match self.rekeyed.get(&id) {
                Some(next) if self.project(&id).is_none() => id = next.clone(),
                _ => break,
            }
        }
        id
    }

    /// A project left Pult: nothing of its state may reach a project that gets the same key later.
    /// `starting` is left to the start that is running — it clears the flag itself.
    fn forget_state(&mut self, id: &str) {
        for set in [&mut self.paused, &mut self.resumed, &mut self.switching, &mut self.dropped, &mut self.moving_live] {
            set.remove(id);
        }
        self.pending_bind.remove(id);
        self.renamed.remove(id);
        self.choice.remove(id);
        self.transcripts.remove(id);
        self.errors.remove(id);
        self.program_status.remove(id);
        self.releasing.remove(id);
        if let Some((session, _)) = self.handoff.remove(id) {
            self.presence.takeover.remove(&session);
            self.presence.save();
        }
    }

    /// The projects of one folder: the project itself, or its subprojects in order.
    fn siblings(&self, folder: &str) -> Vec<&Project> {
        self.projects.iter().filter(|project| project.folder() == folder).collect()
    }

    /// The sidebar reports that a split project was folded or unfolded: remember it.
    fn set_folder_open(&mut self, folder: &str, open: bool, cx: &mut Context<Self>) {
        self.store.set_collapsed(folder, !open);
        if open && self.reveal.as_deref() == Some(folder) {
            self.reveal = None;
        }
        cx.notify();
    }

    pub(crate) fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.open_settings_at(None, cx);
    }

    /// Settings on a given page (an index in `settings::PAGES`): a window that is already open is closed and
    /// opened again — a Settings window can't be told to switch its page.
    pub(crate) fn open_settings_at(&mut self, page: Option<usize>, cx: &mut Context<Self>) {
        if let Some(handle) = self.settings_window {
            if page.is_none() && handle.update(cx, |_, window, _| window.activate_window()).is_ok() {
                return;
            }
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        // The window opens after Pult is updated: its first frame reads Pult.
        let weak = cx.entity().downgrade();
        cx.spawn(async move |this, cx| {
            let handle = cx.update(|cx| crate::settings::open(weak, page, cx));
            let _ = this.update(cx, |this, _| this.settings_window = handle);
        })
        .detach();
    }

    /// Reread which providers have a key (a small file).
    pub(crate) fn refresh_models(&mut self) {
        let config = crate::models::load(&crate::sync::Paths::real());
        self.glm_key = config.connected(crate::models::Provider::Glm);
        self.minimax_key = config.connected(crate::models::Provider::Minimax);
        self.deepseek_key = config.connected(crate::models::Provider::Deepseek);
        self.bedrock_key = config.connected(crate::models::Provider::Bedrock);
        self.bedrock_pult = config.bedrock.through_pult();
    }

    /// The provider can be chosen for a project on this computer.
    pub(crate) fn connected(&self, provider: crate::models::Provider) -> bool {
        match provider {
            crate::models::Provider::Claude => true,
            crate::models::Provider::Glm => self.glm_key,
            crate::models::Provider::Minimax => self.minimax_key,
            crate::models::Provider::Deepseek => self.deepseek_key,
            crate::models::Provider::Bedrock => self.bedrock_key,
        }
    }

    /// The models a project's sessions use: its own choice, else Claude.
    pub(crate) fn provider_of(&self, project: &Project) -> crate::models::Provider {
        project.provider().and_then(crate::models::provider_from_key).unwrap_or(crate::models::Provider::Claude)
    }

    /// The `--settings` value a session of this project is started with. Without a key a GLM or MiniMax project
    /// can't start: the error says where to add it.
    fn models_flag(&self, project: &Project) -> Result<String, String> {
        let paths = crate::sync::Paths::real();
        let provider = self.provider_of(project);
        let flag = crate::models::session_flag(&paths, provider).map_err(|error| match error.strip_prefix("route: ") {
            // Pult couldn't open its local address for Bedrock's other models.
            Some(reason) => tr!("models.br_route_failed", name = project.title(), reason = reason),
            None => tr!("models.need_key", name = crate::models::provider_name(provider)),
        })?;
        // Every session has the hooks of documentation mode: they check the repositories under it that it changes.
        let exe = std::env::current_exe().unwrap_or_else(|_| crate::sync::hook_exe());
        let pin = crate::docmode::needs_pin(&paths.app, project.path());
        crate::docmode::session_settings(&paths.app, &flag, &exe, pin)
    }

    fn use_claude(&mut self, _: &UseClaude, window: &mut Window, cx: &mut Context<Self>) {
        self.use_provider(crate::models::Provider::Claude, window, cx);
    }

    fn use_glm(&mut self, _: &UseGlm, window: &mut Window, cx: &mut Context<Self>) {
        self.use_provider(crate::models::Provider::Glm, window, cx);
    }

    fn use_minimax(&mut self, _: &UseMinimax, window: &mut Window, cx: &mut Context<Self>) {
        self.use_provider(crate::models::Provider::Minimax, window, cx);
    }

    fn use_deepseek(&mut self, _: &UseDeepseek, window: &mut Window, cx: &mut Context<Self>) {
        self.use_provider(crate::models::Provider::Deepseek, window, cx);
    }

    fn use_bedrock(&mut self, _: &UseBedrock, window: &mut Window, cx: &mut Context<Self>) {
        self.use_provider(crate::models::Provider::Bedrock, window, cx);
    }

    fn open_models(&mut self, _: &OpenModels, _: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_at(Some(crate::settings::MODELS_PAGE), cx);
    }

    /// The chip, the menu and ⌘K: the current project's models.
    pub(crate) fn use_provider(&mut self, to: crate::models::Provider, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_models();
        if let Some(id) = self.selected.clone() {
            self.switch_project_provider(&id, to, false, window, cx);
        }
    }

    /// Move one project to `to`: its choice is saved (and shared), and its session comes back on the new models —
    /// a running one at once (a turn in progress asks first), a stopped one when it is continued.
    fn switch_project_provider(&mut self, id: &str, to: crate::models::Provider, confirmed: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project(id).cloned() else {
            return;
        };
        if self.provider_of(&project) == to {
            return;
        }
        let need_key = tr!("models.need_key", name = crate::models::provider_name(to));
        if !self.connected(to) {
            self.open_settings_at(Some(crate::settings::MODELS_PAGE), cx);
            window.push_notification(need_key, cx);
            return;
        }
        if crate::models::session_flag(&crate::sync::Paths::real(), to).is_err() {
            window.push_notification(need_key, cx);
            return;
        }
        let key = crate::models::provider_key(to);
        let apply: std::rc::Rc<dyn Fn(&mut Self, &str)> = std::rc::Rc::new(move |this: &mut Self, id: &str| this.store.set_provider(id, key));
        self.finish_switch(id, project, crate::models::provider_name(to), confirmed, apply, window, cx);
    }

    /// A concrete Bedrock model from the session panel's list ("Kimi K3.1 (Bedrock)"): the project goes to Bedrock with
    /// that main model. The light model keeps the main model's kind; a running session restarts, as when the provider
    /// changes. Bedrock's main model is one for the computer, so every project on Bedrock gets it.
    fn switch_bedrock_model(&mut self, id: &str, model: String, confirmed: bool, window: &mut Window, cx: &mut Context<Self>) {
        use crate::models::Provider;
        let Some(project) = self.project(id).cloned() else { return };
        let paths = crate::sync::Paths::real();
        let config = crate::models::load(&paths);
        if self.provider_of(&project) == Provider::Bedrock && config.bedrock.main_model() == model {
            return;
        }
        if !self.connected(Provider::Bedrock) {
            self.open_settings_at(Some(crate::settings::MODELS_PAGE), cx);
            window.push_notification(tr!("models.need_key", name = crate::models::provider_name(Provider::Bedrock)), cx);
            return;
        }
        let name: &'static str = Box::leak(
            tr!("models.bedrock_model", name = config.bedrock.choices().into_iter().find(|choice| choice.id == model).map(|choice| choice.name).unwrap_or_else(|| model.clone()))
                .into_boxed_str(),
        );
        let apply: std::rc::Rc<dyn Fn(&mut Self, &str)> = std::rc::Rc::new(move |this: &mut Self, id: &str| {
            let paths = crate::sync::Paths::real();
            let mut config = crate::models::load(&paths);
            let other = !crate::models::is_claude_id(&model);
            let small_other = !config.bedrock.small.is_empty() && !crate::models::is_claude_id(&config.bedrock.small);
            if other && !small_other {
                config.bedrock.small = model.clone();
            } else if !other && small_other {
                config.bedrock.small.clear();
            }
            config.bedrock.main = model.clone();
            if crate::models::save(&paths, &config).is_ok() {
                crate::models::refresh_sessions(&paths);
            }
            this.store.set_provider(id, crate::models::provider_key(Provider::Bedrock));
            this.refresh_models();
        });
        self.finish_switch(id, project, name, confirmed, apply, window, cx);
    }

    /// The common end of switching the provider or the Bedrock model: ask when a turn is running, then `apply` the
    /// choice, restart the session and say what happened. Nothing is saved before the owner agrees.
    fn finish_switch(
        &mut self,
        id: &str,
        project: Project,
        name: &'static str,
        confirmed: bool,
        apply: std::rc::Rc<dyn Fn(&mut Self, &str)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let running = self.runs_here(id) && !self.is_paused(&project);
        let working = running && matches!(self.activity(&project), Some(Activity::Working | Activity::Waiting));
        if working && !confirmed {
            let workspace = cx.entity().downgrade();
            let id = id.to_string();
            let title = tr!("models.project_ask_title", name = project.name(), to = name);
            window.open_alert_dialog(cx, move |alert, _, _| {
                let (workspace, id, project, apply) = (workspace.clone(), id.clone(), project.clone(), apply.clone());
                alert
                    .title(SharedString::from(title.clone()))
                    .description(t("workspace.claude_is_working_right_now_2"))
                    .show_cancel(true)
                    .cancel_text(t("common.cancel"))
                    .ok_text(t("models.project_switch"))
                    .ok_variant(ButtonVariant::Danger)
                    .on_ok(move |_, window, cx| {
                        let (project, apply) = (project.clone(), apply.clone());
                        let _ = workspace.update(cx, |this, cx| this.finish_switch(&id, project, name, true, apply, window, cx));
                        true
                    })
            });
            return;
        }
        apply(self, id);
        self.reload();
        let title = project.name().to_string();
        if running {
            let task = self.relaunch(id, cx);
            cx.spawn_in(window, async move |this, cx| {
                let started = task.await;
                let _ = this.update_in(cx, |_, window, cx| {
                    if started {
                        window.push_notification(tr!("models.project_done", name = title, to = name), cx);
                    }
                });
            })
            .detach();
        } else {
            window.push_notification(tr!("models.project_later", name = title, to = name), cx);
        }
        cx.notify();
    }

    /// Settings → Models → "Disconnect GLM…" / "Disconnect MiniMax…": every project on it goes back to Claude (running
    /// sessions restart on it), then the key is forgotten.
    pub(crate) fn disconnect_provider(&mut self, provider: crate::models::Provider, cx: &mut Context<Self>) -> Result<(), String> {
        let moved: Vec<(String, String)> = self
            .projects
            .iter()
            .filter(|project| self.provider_of(project) == provider)
            .map(|project| (project.id().to_string(), project.title()))
            .collect();
        for (id, _) in &moved {
            self.store.set_provider(id, crate::models::provider_key(crate::models::Provider::Claude));
        }
        self.reload();
        for (id, _) in &moved {
            if self.runs_here(id) && self.project(id).is_some_and(|project| !self.is_paused(project)) {
                self.relaunch(id, cx).detach();
            }
        }
        crate::models::disconnect(&crate::sync::Paths::real(), provider)?;
        self.refresh_models();
        let name = crate::models::provider_name(provider);
        let notice = if moved.is_empty() {
            tr!("models.disconnected", name = name)
        } else {
            tr!(
                "models.disconnected_moved",
                name = name,
                names = moved.iter().map(|(_, name)| format!("«{name}»")).collect::<Vec<_>>().join(", ")
            )
        };
        self.notices.push(notice.into());
        cx.notify();
        Ok(())
    }

    /// The projects on `provider` (Settings → Models names them when it is disconnected).
    pub(crate) fn projects_on(&self, provider: crate::models::Provider) -> Vec<String> {
        self.projects
            .iter()
            .filter(|project| self.provider_of(project) == provider)
            .map(Project::title)
            .collect()
    }

    /// "Rename in Pult…": the project's name in Pult only; the folder stays as it is.
    fn rename_in_pult(&mut self, _: &RenameInPult, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.current().cloned() else {
            return;
        };
        dialogs::open_label(
            cx.entity().downgrade(),
            project.id().to_string(),
            project.label().to_string(),
            project.folder().to_string(),
            display_path(project.path()),
            window,
            cx,
        );
    }

    pub(crate) fn set_label(&mut self, id: &str, name: &str, cx: &mut Context<Self>) {
        self.store.set_label(id, name);
        self.reload();
        cx.notify();
    }

    fn rename_project(&mut self, _: &RenameProject, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.current().cloned().filter(Project::exists) else {
            return;
        };
        rename::open(
            cx.entity().downgrade(),
            Target::Project(project.id().to_string()),
            project.path().to_path_buf(),
            window,
            cx,
        );
    }

    fn select(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(id) {
            return;
        }
        self.history.truncate(self.history_index + 1);
        self.history.push(id.to_string());
        self.history_index = self.history.len() - 1;
        self.show(Some(id.to_string()), window, cx);
    }

    fn show(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        // Leaving a project leaves its session running in its terminal: every project's session lives in Pult.
        self.selected = id;
        if let Some(selected) = self.selected.clone() {
            self.store.set_last_selected(&selected);
        }
        if let Some(project) = self.current()
            && project.sub().is_some()
        {
            let (folder, id) = (project.folder().to_string(), project.id().to_string());
            if self.store.is_collapsed(&folder) {
                self.reveal = Some(folder.clone());
            }
            self.last_sub.insert(folder, id);
        }
        // Session list to choose from — fresh each time a project without a session is opened.
        if let Some(project) = self.current().cloned()
            && (project.session().is_none() || self.switching.contains(project.id()))
        {
            self.load_transcripts(project.id());
        }
        self.sync_terminal(cx);
        self.refresh_neighbours();
        self.terminal.update(cx, |terminal, cx| terminal.focus(window, cx));
        cx.notify();
    }

    /// Bring the current project's terminal in line with its session.
    fn sync_terminal(&mut self, cx: &mut Context<Self>) {
        // Opened a project whose session last ran on another computer: the conversation is already here — start it
        // right away, as if it ran here. One paused in this Pult is left alone.
        if let Some(project) = self.current().cloned()
            && let Some(session) = project.session()
            && self.agents_loaded
            && project.exists()
            && !self.is_moving(&project)
            && self.agent(session).is_none()
            && self.last_ran_elsewhere(session)
            && !self.paused.contains(project.id())
            && !self.starting.contains(project.id())
            && !self.resumed.contains(project.id())
            && !self.errors.contains_key(project.id())
            && !self.pending_bind.contains_key(project.id())
            && !self.handoff.contains_key(project.id())
            && !self.restoring.contains_key(project.id())
            && !self.code_stuck.contains_key(project.id())
            && self.elsewhere(&project).is_none()
            && sessions::has_transcript(project.path(), session)
        {
            self.resume(&project, cx);
            return;
        }
        // Show the project's terminal when its session (or a `claude` the person ran there) is in it; otherwise the
        // placeholder says why not.
        let target = self.current().cloned().and_then(|project| {
            if !project.exists() || self.is_moving(&project) {
                return None;
            }
            let id = project.id().to_string();
            self.terminal.read(cx).is_open(&id).then_some(id)
        });
        self.terminal.update(cx, |terminal, cx| terminal.show(target.as_deref(), cx));
    }

    /// The live registry was read (every second between full polls): the running sessions and what they do.
    fn on_live(&mut self, live: HashMap<u32, sessions::Live>, cx: &mut Context<Self>) {
        if self.take_live(live) {
            self.enforce_names(cx);
            cx.notify();
        }
        self.after_live(cx);
    }

    /// Rebuild the running sessions from the registry. A process that went on in another session (`/clear`,
    /// `/resume`, `/branch`) takes its project along. Returns whether anything shown changed.
    fn take_live(&mut self, live: HashMap<u32, sessions::Live>) -> bool {
        let agents = sessions::agents_from_live(&live);
        let switched: Vec<(String, String)> = agents
            .iter()
            .filter_map(|agent| {
                let old = self.agents.iter().find(|old| old.pid == agent.pid)?;
                (old.session_id != agent.session_id).then(|| (old.session_id.clone(), agent.session_id.clone()))
            })
            .collect();
        // What is shown of each running session: its process, conversation, status and name.
        let key = |agents: &[Agent]| -> Vec<String> {
            agents
                .iter()
                .map(|agent| format!("{:?}|{}|{:?}|{:?}|{:?}", agent.pid, agent.session_id, agent.status, agent.waiting_for, agent.name))
                .collect()
        };
        let mut changed = key(&agents) != key(&self.agents);
        self.agents = agents;
        self.live = live;
        for (old, new) in switched {
            changed |= self.follow_switch(&old, &new);
        }
        changed
    }

    /// Every second, after the registry was read: `run.json`, queued starts, cut-off turns, waiting restarts.
    fn after_live(&mut self, cx: &mut Context<Self>) {
        self.start_queued(cx);
        self.continue_turns(cx);
        self.restart_freed(cx);
        self.refresh_docs(cx);
        self.record_runs();
    }

    /// The process of a project's pinned session went on in another session (`/clear`, `/branch`, `/resume`
    /// typed in a window of its own): the project follows it, as it would otherwise show a pause while Claude is
    /// at work in the next one and Continue would start a copy. A session pinned elsewhere is never taken.
    fn follow_switch(&mut self, old: &str, new: &str) -> bool {
        if self.moving.is_some() {
            return false;
        }
        let Some(project) = self.projects.iter().find(|project| project.session() == Some(old)).cloned() else {
            return false;
        };
        if self.projects.iter().any(|other| other.session() == Some(new)) {
            return false;
        }
        self.store.bind(project.id(), new);
        self.bound_here.insert(new.to_string());
        self.reload();
        self.notices.push(Notification::info(tr!("workspace.session_followed", name = project.title())));
        true
    }

    fn on_agents(&mut self, (_, memory, missing, live): Polled, cx: &mut Context<Self>) {
        self.polling = false;
        self.refresh_models();
        self.last_full = Some(std::time::Instant::now());
        self.take_live(live);
        self.memory = memory;
        self.claude_missing = missing;
        let first = !std::mem::replace(&mut self.agents_loaded, true);
        let paths = crate::sync::Paths::real();
        self.code_rows = self
            .projects
            .iter()
            .filter_map(Project::session)
            .map(|session| (session.to_string(), crate::code::summary(&paths, session)))
            .collect();
        self.track_presence(cx);
        self.sort_when_due(cx);
        // Started: the steps of a move are no longer needed.
        self.moved_from.retain(|id, _| {
            self.starting.contains(id) || self.restoring.contains_key(id) || self.handoff.contains_key(id) || self.code_stuck.contains_key(id)
        });
        self.share_states();
        // Projects and sessions from other computers (they arrive with sync). Not during a folder
        // move: the list briefly disagrees with the disk then.
        if self.moving.is_none() {
            let adopted = self.store.adopt_shared(&crate::sync::shared_dir(&crate::sync::Paths::real()), sessions::session_has_conversation);
            for id in &adopted.removed {
                self.forget_state(id);
                self.history.retain(|entry| entry != id);
                self.terminal.update(cx, |terminal, cx| terminal.close(id, cx));
            }
            self.history_index = self.history.len().saturating_sub(1);
            if adopted.changed {
                self.reload();
                if self.projects.iter().any(|project| project.sub().is_some()) {
                    crate::journal::ensure_hooks();
                }
                if let Some(gone) = self.selected.clone().filter(|id| self.project(id).is_none()) {
                    let same_folder = self.siblings(split_key(&gone).0).first().map(|project| project.id().to_string());
                    self.selected = same_folder
                        .or_else(|| self.history.last().cloned())
                        .or_else(|| self.projects.first().map(|project| project.id().to_string()));
                }
            }
        }
        // A pinned session that exists neither in Claude Code nor as a conversation on disk (started and closed without
        // writing anything) is dropped: it can't be started, and Continue would hit "session not found".
        // A session that was running when Pult stopped is started again under its id, conversation or not.
        let ran = crate::runs::Runs::load(&crate::sync::Paths::real().app);
        let empty: Vec<(String, String)> = self
            .projects
            .iter()
            .filter(|project| project.exists() && !self.is_moving(project))
            .filter(|project| !self.starting.contains(project.id()) && !self.pending_bind.contains_key(project.id()))
            .filter_map(|project| {
                let session = project.session()?;
                (!self.bound_here.contains(session)
                    && !ran.sessions.values().any(|run| run.session == session)
                    && self.agent(session).is_none()
                    && !sessions::has_transcript(project.path(), session))
                    .then(|| (project.id().to_string(), session.to_string()))
            })
            .collect();
        for (id, session) in &empty {
            self.store.forget_session(id, session);
            self.dropped.insert(id.clone());
        }
        if !empty.is_empty() {
            self.reload();
        }
        // A session started in the project terminal showed up in the list — pin it.
        let found: Vec<(String, String)> = self
            .pending_bind
            .iter()
            .filter_map(|(id, pid)| {
                let agent = self.agents.iter().find(|agent| agent.pid == Some(*pid))?;
                Some((id.clone(), agent.session_id.clone()))
            })
            .collect();
        for (id, session) in found {
            self.pending_bind.remove(&id);
            self.store.bind(&id, &session);
            self.bound_here.insert(session.clone());
            self.reload();
        }
        // The project terminal closed and no session was chosen — forget the pending bind.
        let closed: Vec<String> = self
            .pending_bind
            .keys()
            .filter(|id| !self.terminal.read(cx).is_open(id))
            .cloned()
            .collect();
        for id in closed {
            self.pending_bind.remove(&id);
        }
        if first {
            self.ensure_docs_hooks(cx);
            self.begin_runs(cx);
        }
        self.sync_terminal(cx);
        self.enforce_names(cx);
        self.after_live(cx);
        cx.notify();
    }

    /// A project's main session is always named `<project>-main`. Pult fixes any other name itself:
    /// when the session is free (turn finished), attached in Pult's terminal, and the input line is empty,
    /// it sends `/rename`. While Claude is working it stays out of the way.
    fn enforce_names(&mut self, cx: &mut Context<Self>) {
        let now = std::time::Instant::now();
        // A command typed earlier: it worked (the name is right now), or it is still sitting in the input — then
        // it is taken out again and not tried any more. Nothing of Pult's stays in the user's input.
        let checks: Vec<(String, String, bool)> = self
            .typed
            .iter()
            .filter(|(_, (_, at))| now.duration_since(*at).as_secs() >= 8)
            .map(|(id, (command, _))| {
                let done = self
                    .project(id)
                    .and_then(|project| Some((project.session_name(), self.agent(project.session()?)?.name.clone()?)))
                    .is_some_and(|(expected, name)| expected == name);
                (id.clone(), command.clone(), done)
            })
            .collect();
        for (id, command, done) in checks {
            self.typed.remove(&id);
            if !done {
                self.terminal.update(cx, |terminal, _| terminal.erase_typed(&id, &command));
                self.rename_failed.insert(id);
            }
        }
        // Leftovers of earlier versions: `/rename <this project's name>` stuck in the input of a session (typed
        // while it was starting). Only Pult types exactly that, so it is taken out once the terminal has settled —
        // in its first half minute only: later the same text may be the user's own.
        let leftovers: Vec<(String, Vec<String>)> = self
            .projects
            .iter()
            .filter(|project| !self.rename_failed.contains(project.id()) && !self.typed.contains_key(project.id()))
            .filter(|project| self.terminal.read(cx).age(project.id()).is_some_and(|age| (5..30).contains(&age.as_secs())))
            .map(|project| {
                let names = [project.session_name(), sessions::main_name(project.folder())];
                (project.id().to_string(), names.iter().map(|name| format!("/rename {name}")).collect())
            })
            .collect();
        for (id, commands) in leftovers {
            for command in commands {
                if self.terminal.update(cx, |terminal, _| terminal.erase_typed(&id, &command)) {
                    break;
                }
            }
        }
        let targets: Vec<(String, String)> = self
            .projects
            .iter()
            .filter(|project| !self.is_moving(project) && !self.rename_failed.contains(project.id()))
            .filter_map(|project| {
                let agent = self.agent(project.session()?)?;
                let expected = project.session_name();
                let ours = self.is_ours(agent);
                let due = self
                    .renamed
                    .get(project.id())
                    .is_none_or(|last| now.duration_since(*last).as_secs() >= 30);
                // Only a session that is up and waiting for input, whose name Claude Code knows and which has been
                // on screen for a few seconds. A paused or just-starting session reports no name (and comes back
                // with its own name from the conversation), and keys typed while it starts get lost.
                let settled = self.terminal.read(cx).age(project.id()).is_some_and(|age| age.as_secs() >= 5);
                (ours
                    && due
                    && settled
                    && agent.is_running()
                    && agent.status.as_deref() == Some("idle")
                    && agent.name.as_deref().is_some_and(|name| name != expected))
                .then(|| (project.id().to_string(), expected))
            })
            .collect();
        for (id, name) in targets {
            let command = format!("/rename {name}");
            let sent = self.terminal.update(cx, |terminal, _| terminal.send_command(&id, &command));
            if sent {
                self.renamed.insert(id.clone(), now);
                self.typed.insert(id, (command, now));
            }
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.polling, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async { poll_agents() }).await;
            let _ = this.update(cx, |this, cx| this.on_agents(result, cx));
        })
        .detach();
    }

    /// Start the pinned session in the project terminal from where it left off.
    fn resume(&mut self, project: &Project, cx: &mut Context<Self>) {
        let Some(session) = project.session().map(str::to_string) else {
            return;
        };
        let id = project.id().to_string();
        if self.elsewhere(project).is_some() {
            self.take_over(project, cx);
            return;
        }
        if self.restoring.contains_key(&id) || self.code_stuck.contains_key(&id) {
            return;
        }
        // Code from another computer comes first: the session starts in it.
        if let Some(manifest) = crate::code::pending(&crate::sync::Paths::real(), &session) {
            self.restore_code(project, manifest, cx);
            return;
        }
        // Already running in Pult: just show it.
        if self.runs_here(&id) {
            self.paused.remove(&id);
            self.resumed.insert(id);
            self.sync_terminal(cx);
            cx.notify();
            return;
        }
        // Open in a terminal that isn't Pult's: a second process on one conversation would interleave both.
        // Only a process that is really there: the registry can still list one that has just exited.
        if self.agent(&session).and_then(|agent| agent.pid).is_some_and(sessions::alive) {
            return;
        }
        // A new session that never got a message has no transcript yet: it starts again under the same id.
        // A transcript file without messages (a cancelled /resume, say) still takes the id: `--session-id` would
        // be refused ("already in use"), `--resume` opens it.
        let start = if sessions::has_transcript(project.path(), &session) || sessions::transcript_path(project.path(), &session).is_some() {
            sessions::Start::Resume
        } else {
            sessions::Start::New
        };
        // A session whose conversation was deleted is not started empty under its id: that would pass a blank
        // conversation off as the old one.
        if start == sessions::Start::New && crate::trash::all(&crate::sync::Paths::real()).contains(&session) {
            self.errors.insert(id.clone(), (Failure::Resume, t("workspace.transcript_deleted").to_string()));
            cx.notify();
            return;
        }
        self.launch(&id, start, &session, Failure::Resume, cx);
    }

    /// Start `claude` for the project's session in its terminal (`sessions::launch_args`): the name, the models and
    /// "no permission prompts" are Pult's of this moment. The login environment is read off the main thread.
    fn launch(&mut self, id: &str, start: sessions::Start, session: &str, failure: Failure, cx: &mut Context<Self>) {
        let Some(project) = self.project(id).cloned() else {
            return;
        };
        let flag = match self.models_flag(&project) {
            Ok(flag) => flag,
            Err(message) => {
                self.errors.insert(id.to_string(), (failure, message));
                cx.notify();
                return;
            }
        };
        if !self.starting.insert(id.to_string()) {
            return;
        }
        self.errors.remove(id);
        self.ended.remove(id);
        self.dropped.remove(id);
        self.paused.remove(id);
        self.resumed.insert(id.to_string());
        let mut args = sessions::launch_args(start, session, &project.session_name(), &flag, None);
        let provider = self.provider_of(&project);
        let (id, folder, session) = (id.to_string(), project.path().to_path_buf(), session.to_string());
        cx.spawn(async move |this, cx| {
            // A session that went on in a worktree of the project (`.claude/worktrees/<task>`, Pult 0.2 and older)
            // starts there: Claude Code looks for the conversation in the folder it starts in.
            let (cwd, launch, fell_back) = cx
                .background_spawn(async move {
                    let transcript = match start {
                        sessions::Start::Resume => sessions::transcript_path(&folder, &session),
                        sessions::Start::New => None,
                    };
                    let cwd = transcript
                        .as_deref()
                        .and_then(crate::code::last_cwd)
                        .filter(|cwd| cwd.starts_with(&folder));
                    let last = transcript.as_deref().and_then(sessions::last_requested_model);
                    // No dialogs about plugins in Pult's sessions: languages are switched on in Pult's settings.
                    crate::lsp::silence_offers();
                    if let Some(model) = sessions::model_override(last.as_deref(), provider, sessions::chosen_model().as_deref()) {
                        args.extend(["--model".to_string(), model]);
                    }
                    // Through Fuck Claude when it is on (Settings → Fuck Claude); its program gone or its build too
                    // old — on Claude Code.
                    let data = crate::sync::Paths::real().app;
                    let launch = sessions::launch(args);
                    let (launch, fell_back) = match engine_for(crate::fclaude::engine(&data), provider, crate::models::bedrock_through_pult(&crate::sync::Paths::real())) {
                        crate::fclaude::Engine::Fclaude => (crate::fclaude::wrap(launch, &crate::fclaude::program(&data)), None),
                        crate::fclaude::Engine::Claude => {
                            // On, but not started through it: the reason is said once the session is up.
                            let settings = crate::fclaude::settings(&data);
                            let why = if !settings.enabled || provider == crate::models::Provider::Bedrock {
                                None
                            } else if crate::fclaude::present(&data) && !crate::fclaude::usable(&settings) {
                                Some(FellBack::OldBuild)
                            } else {
                                Some(FellBack::Missing)
                            };
                            (launch, why)
                        }
                    };
                    (cwd.unwrap_or(folder), launch, fell_back)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let id = this.live_key(&id);
                // Paused or removed meanwhile.
                if !this.starting.remove(&id) || this.project(&id).is_none() {
                    cx.notify();
                    return;
                }
                match this.terminal.update(cx, |terminal, cx| terminal.run(&id, cwd, launch, cx)) {
                    Some(pid) => {
                        this.procs.insert(id.clone(), pid);
                        if let Some(why) = fell_back && let Some(project) = this.project(&id) {
                            let text = match why {
                                FellBack::Missing => tr!("fclaude.fell_back", name = project.title()),
                                FellBack::OldBuild => tr!("fclaude.fell_back_old_build", name = project.title()),
                            };
                            this.notices.push(Notification::warning(text));
                        }
                    }
                    None => {
                        this.errors.insert(id.clone(), (failure, t("workspace.terminal_couldn_t_start").to_string()));
                    }
                }
                this.sync_terminal(cx);
                this.record_runs();
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Close the project's terminal: its `claude` gets SIGHUP, finishes writing the transcript and exits. Returns its
    /// pid, to wait for.
    fn stop_process(&mut self, id: &str, cx: &mut Context<Self>) -> Option<u32> {
        let pid = self.procs.remove(id);
        self.starting.remove(id);
        self.continue_turn.remove(id);
        self.terminal.update(cx, |terminal, cx| terminal.close(id, cx));
        pid
    }

    /// Start the project's session again: close it, wait for its process to exit, start it from where it left off
    /// with the flags of this moment (other models, a new plugin). Resolves to whether it was started again.
    fn relaunch(&mut self, id: &str, cx: &mut Context<Self>) -> gpui_kit::Task<bool> {
        let pid = self.stop_process(id, cx);
        // The spinner while the old process exits.
        self.starting.insert(id.to_string());
        self.errors.remove(id);
        let id = id.to_string();
        cx.notify();
        cx.spawn(async move |this, cx| {
            if let Some(pid) = pid {
                cx.background_spawn(async move { wait_exit(pid, EXIT_WAIT) }).await;
            }
            this.update(cx, |this, cx| {
                // The registry is read once a second: the process that just exited is still listed, and `resume`
                // would take it for the session being open in another terminal.
                if let Some(pid) = pid {
                    this.agents.retain(|agent| agent.pid != Some(pid));
                    this.live.remove(&pid);
                }
                let id = this.live_key(&id);
                // Paused meanwhile.
                if !this.starting.remove(&id) {
                    return false;
                }
                let Some(project) = this.project(&id).cloned() else {
                    return false;
                };
                this.resume(&project, cx);
                this.starting.contains(&id) || this.runs_here(&id)
            })
            .unwrap_or(false)
        })
    }

    /// A project terminal's process ended by itself — `/exit`, a crash, a kill. Pult's own closing doesn't come
    /// here (the terminal is gone before the process ends).
    fn on_exit(&mut self, event: &ProcessExited, cx: &mut Context<Self>) {
        let id = event.id.clone();
        if event.pid.is_none() || self.procs.get(&id) != event.pid.as_ref() {
            return;
        }
        self.procs.remove(&id);
        self.continue_turn.remove(&id);
        if self.quitting {
            return;
        }
        self.ended.insert(id.clone(), event.last_line.clone());
        self.terminal.update(cx, |terminal, cx| terminal.close(&id, cx));
        self.record_runs();
        self.sync_terminal(cx);
        cx.notify();
    }

    /// Keep `run.json` in line with what runs (`runs.rs`): rewritten whenever a session starts or stops and
    /// whenever a turn begins or ends, so it holds after a crash too. Not while quitting: Pult's own closing of
    /// the terminals is not "the sessions stopped".
    fn record_runs(&mut self) {
        if !self.runs_loaded || self.quitting {
            return;
        }
        let mut runs = crate::runs::Runs { sessions: Default::default(), moved_in: self.runs.moved_in };
        for project in &self.projects {
            let Some(session) = project.session() else {
                continue;
            };
            let id = project.id();
            let busy = match self.to_start.iter().find(|(queued, _)| queued == id) {
                Some((_, busy)) => *busy,
                None if self.runs_here(id) || self.starting.contains(id) => {
                    self.continue_turn.contains_key(id)
                        || self.agent(session).filter(|agent| self.is_ours(agent)).map(Agent::activity) == Some(Activity::Working)
                }
                None => continue,
            };
            runs.sessions.insert(id.to_string(), crate::runs::Run { session: session.to_string(), busy });
        }
        if runs != self.runs {
            runs.save(&crate::sync::Paths::real().app);
            self.runs = runs;
        }
    }

    /// The first poll of this run: Pult 0.2's background sessions move into Pult's terminals (once), then what was
    /// running when Pult last stopped is queued to start again.
    fn begin_runs(&mut self, cx: &mut Context<Self>) {
        let app = crate::sync::Paths::real().app;
        if crate::runs::Runs::load(&app).moved_in {
            self.queue_runs();
            return;
        }
        let pinned: Vec<(String, String)> =
            self.projects.iter().filter_map(|project| Some((project.id().to_string(), project.session()?.to_string()))).collect();
        self.moving_in = true;
        cx.spawn(async move |this, cx| {
            let moved = cx.background_spawn(async move { sessions::move_in(&pinned) }).await;
            let _ = this.update(cx, |this, cx| {
                let mut runs = crate::runs::Runs::load(&app);
                for moved in &moved {
                    runs.sessions.insert(moved.id.clone(), crate::runs::Run { session: moved.session.clone(), busy: moved.busy });
                }
                runs.moved_in = true;
                runs.save(&app);
                this.moving_in = false;
                this.queue_runs();
                if !moved.is_empty() {
                    this.notices.push(Notification::info(crate::i18n::count(moved.len() as u64, "workspace.moved_in_sessions")));
                }
                this.after_live(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Sessions run in Pult's terminals right now (closing the window would stop them).
    pub(crate) fn has_sessions(&self) -> bool {
        self.procs.values().any(|pid| sessions::alive(*pid))
    }

    /// The sessions answering right now (a turn going on, or a question waiting for the person): quitting cuts them
    /// off, so it asks first (`exit.rs`).
    pub(crate) fn busy_sessions(&self) -> Vec<crate::exit::Busy> {
        self.projects
            .iter()
            .filter(|project| self.runs_here(project.id()))
            .filter_map(|project| match self.activity(project) {
                Some(Activity::Working) => Some(crate::exit::Busy { title: project.title(), waiting: false }),
                Some(Activity::Waiting) => Some(crate::exit::Busy { title: project.title(), waiting: true }),
                _ => None,
            })
            .collect()
    }

    /// Before quitting or updating: `run.json` says what runs (and which turns are cut off), the sessions are closed
    /// (SIGHUP: Claude Code finishes the transcript, its `SessionEnd` hooks send it) and marked released for the
    /// other computers. Resolves once they have exited (at most a few seconds).
    pub(crate) fn shutdown(&mut self, cx: &mut Context<Self>) -> gpui_kit::Task<()> {
        self.record_runs();
        self.memory_release();
        self.quitting = true;
        // Each running session: its project, process, and folder with conversation (for the release marks).
        type Closing = (String, u32, Option<(PathBuf, String)>);
        let closing: Vec<Closing> = self
            .procs
            .iter()
            .map(|(id, pid)| {
                let session = self.project(id).and_then(|project| Some((project.path().to_path_buf(), project.session()?.to_string())));
                (id.clone(), *pid, session)
            })
            .collect();
        for (id, _, _) in &closing {
            self.stop_process(id, cx);
        }
        cx.spawn(async move |this, cx| {
            let pids: Vec<u32> = closing.iter().map(|(_, pid, _)| *pid).collect();
            cx.background_spawn(async move {
                for pid in pids {
                    wait_exit(pid, Duration::from_secs(5));
                }
            })
            .await;
            let _ = this.update(cx, |this, _| {
                let now = crate::presence::unix_now();
                for (_, _, session) in closing {
                    let Some((path, session)) = session else { continue };
                    let len = sessions::transcript_len(&path, &session);
                    this.presence.active.remove(&session);
                    this.presence.released.insert(session, crate::presence::Released { at: now, len, code: false });
                }
                this.presence.save();
            });
        })
    }

    /// At launch: the sessions that were running when Pult last stopped are queued to start again.
    fn queue_runs(&mut self) {
        self.runs = crate::runs::Runs::load(&crate::sync::Paths::real().app);
        let list = {
            let candidates: Vec<crate::runs::Candidate> = self
                .projects
                .iter()
                .map(|project| crate::runs::Candidate {
                    id: project.id(),
                    session: project.session(),
                    startable: project.exists() && !self.is_moving(project) && self.elsewhere(project).is_none(),
                })
                .collect();
            self.runs.to_start(&candidates, self.selected.as_deref())
        };
        self.to_start = list.into();
        self.runs_loaded = true;
    }

    /// Start the queued sessions, `STARTS_AT_ONCE` at a time: a session counts as starting until Claude Code has
    /// written about itself in the registry.
    fn start_queued(&mut self, cx: &mut Context<Self>) {
        if !self.runs_loaded || self.quitting {
            return;
        }
        loop {
            let waiting = self.starting.len()
                + self.procs.values().filter(|pid| !self.agents.iter().any(|agent| agent.pid == Some(**pid))).count();
            if waiting >= STARTS_AT_ONCE {
                break;
            }
            let Some((id, busy)) = self.to_start.pop_front() else {
                break;
            };
            let Some(project) = self.project(&id).cloned() else {
                continue;
            };
            if !project.exists() || self.elsewhere(&project).is_some() || self.paused.contains(&id) {
                continue;
            }
            if busy {
                self.continue_turn.insert(id.clone(), std::time::Instant::now());
            }
            self.resume(&project, cx);
        }
    }

    /// A turn cut off when Pult stopped is continued once its session is ready again (only into an empty input
    /// line). A turn the person starts meanwhile, a pause, or five minutes without becoming ready drop it.
    fn continue_turns(&mut self, cx: &mut Context<Self>) {
        if self.continue_turn.is_empty() {
            return;
        }
        let mut done = Vec::new();
        let mut sent = Vec::new();
        let waiting: Vec<(String, std::time::Instant)> = self.continue_turn.iter().map(|(id, since)| (id.clone(), *since)).collect();
        for (id, since) in &waiting {
            let Some(project) = self.project(id) else {
                done.push(id.clone());
                continue;
            };
            let listed = project.session().and_then(|session| self.agent(session)).is_some_and(|agent| self.is_ours(agent));
            let title = project.title();
            match self.activity(project) {
                _ if since.elapsed() > Duration::from_secs(300) || !(self.runs_here(id) || self.starting.contains(id)) => {
                    done.push(id.clone())
                }
                Some(Activity::Working) if listed => done.push(id.clone()),
                Some(Activity::Ready) if listed && since.elapsed() >= Duration::from_secs(2) => {
                    let text = t("workspace.continue_cut_off_turn");
                    if self.submit_prompt(id, text, cx) {
                        sent.push((id.clone(), title));
                        done.push(id.clone());
                    }
                }
                _ => {}
            }
        }
        for id in &done {
            self.continue_turn.remove(id);
        }
        for (id, title) in sent {
            let _ = id;
            self.notices.push(Notification::info(tr!("workspace.turn_continued", name = title)));
            cx.notify();
        }
    }

    /// Type a request into the project's session and send it, only into an empty input line. `true` if typed.
    fn submit_prompt(&mut self, id: &str, text: &str, cx: &mut Context<Self>) -> bool {
        if !self.terminal.update(cx, |terminal, _| terminal.type_text(id, text)) {
            return false;
        }
        // Enter a moment later, on its own: Claude Code takes it as "send", not as a line of the pasted text.
        let (terminal, id) = (self.terminal.clone(), id.to_string());
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            terminal.update(cx, |terminal, _| terminal.write_raw(&id, b"\r".to_vec()));
        })
        .detach();
        true
    }

    /// A new conversation for the project, under an id Pult chooses: pinned at once, started in its terminal.
    fn new_session(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project(id).cloned() else {
            return;
        };
        if let Err(message) = self.models_flag(&project) {
            window.push_notification(message, cx);
            return;
        }
        let session = match sessions::new_session_id() {
            Ok(session) => session,
            Err(error) => {
                window.push_notification(Notification::error(error.to_string()), cx);
                return;
            }
        };
        self.switching.remove(id);
        self.stop_process(id, cx);
        let old = project.session().map(str::to_string);
        self.store.bind(id, &session);
        self.bound_here.insert(session.clone());
        self.reload();
        self.notify_bound(id, old, window, cx);
        self.launch(id, sessions::Start::New, &session, Failure::New, cx);
    }

    /// Pin the session selected in the list.
    fn bind_choice(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.choice.remove(id) else {
            return;
        };
        // One conversation belongs to one subproject.
        let folder = split_key(id).0;
        if let Some(owner) = self
            .siblings(folder)
            .into_iter()
            .find(|other| other.id() != id && other.session() == Some(session.as_str()))
        {
            window.push_notification(tr!("workspace.session_belongs_to_subproject", name = owner.name()), cx);
            return;
        }
        let old = self.project(id).and_then(Project::session).map(str::to_string);
        self.switching.remove(id);
        self.stop_process(id, cx);
        self.store.bind(id, &session);
        self.bound_here.insert(session.clone());
        self.reload();
        self.notify_bound(id, old, window, cx);
        if let Some(project) = self.project(id).cloned()
            && self.activity(&project) == Some(Activity::Stopped)
        {
            self.resume(&project, cx);
        }
        self.sync_terminal(cx);
        cx.notify();
    }

    fn notify_bound(&mut self, id: &str, old: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        match old {
            Some(old) => {
                let workspace = cx.entity().downgrade();
                let id = id.to_string();
                window.push_notification(
                    Notification::new()
                        .message(t("workspace.pinned_another_session_previous_one"))
                        .action(move |_, _, _| {
                            let (workspace, id, old) = (workspace.clone(), id.clone(), old.clone());
                            Button::new("restore-session").outline().small().label(t("workspace.restore")).on_click(
                                move |_, window, cx| {
                                    let _ = workspace
                                        .update(cx, |this, cx| this.restore(&id, &old, window, cx));
                                },
                            )
                        }),
                    cx,
                );
            }
            None => {
                let name = self.project(id).map(|project| project.name().to_string()).unwrap_or_default();
                window.push_notification(tr!("workspace.session_pinned_to_name", name = name), cx);
            }
        }
    }

    /// Restore a previous session.
    fn restore(&mut self, id: &str, session: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.choice.insert(id.to_string(), session.to_string());
        self.bind_choice(id, window, cx);
    }

    /// Reread the folder's conversations for choosing a session.
    fn load_transcripts(&mut self, id: &str) {
        if let Some(project) = self.project(id) {
            let taken: HashSet<&str> = self
                .siblings(project.folder())
                .into_iter()
                .filter(|other| other.id() != id)
                .filter_map(|other| other.session())
                .collect();
            let mut list = sessions::transcripts(project.path());
            list.retain(|transcript| !taken.contains(transcript.id.as_str()));
            self.transcripts.insert(id.to_string(), list);
        }
    }

    fn start_switch(&mut self, id: &str, cx: &mut Context<Self>) {
        self.load_transcripts(id);
        if self.project(id).is_some_and(|project| project.session().is_some()) {
            self.switching.insert(id.to_string());
        }
        self.info_open = true;
        cx.notify();
    }

    fn pause(&mut self, id: &str, confirmed: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project(id).cloned() else {
            return;
        };
        let open = self.terminal.read(cx).is_open(id) || self.starting.contains(id) || self.to_start.iter().any(|(queued, _)| queued == id);
        if !open {
            return;
        }
        if self.activity(&project) == Some(Activity::Working) && self.runs_here(id) && !confirmed {
            let workspace = cx.entity().downgrade();
            let id = id.to_string();
            let title = tr!("workspace.stop_claude_in_name", name = project.name());
            window.open_alert_dialog(cx, move |alert, _, _| {
                let (workspace, id) = (workspace.clone(), id.clone());
                alert
                    .title(SharedString::from(title.clone()))
                    .description(t("workspace.claude_is_working_right_now"))
                    .show_cancel(true)
                    .cancel_text(t("common.cancel"))
                    .ok_text(t("workspace.stop"))
                    .ok_variant(ButtonVariant::Danger)
                    .on_ok(move |_, window, cx| {
                        let _ = workspace.update(cx, |this, cx| this.pause(&id, true, window, cx));
                        true
                    })
            });
            return;
        }
        self.stop_process(id, cx);
        self.pending_bind.remove(id);
        self.to_start.retain(|(queued, _)| queued != id);
        self.paused.insert(id.to_string());
        self.resumed.remove(id);
        self.ended.remove(id);
        self.record_runs();
        self.sync_terminal(cx);
        window.push_notification(tr!("workspace.name_is_paused_conversation_is", name = project.name()), cx);
        cx.notify();
    }

    /// Whether the project's session can be restarted: it runs in Pult, and nothing else is being done to it
    /// (starting, handing over, moving to another computer).
    fn can_restart(&self, project: &Project) -> bool {
        if self.elsewhere(project).is_some() || self.is_paused(project) {
            return false;
        }
        if self.starting.contains(project.id()) || self.handoff.contains_key(project.id()) {
            return false;
        }
        self.runs_here(project.id())
    }

    /// Settings → Fuck Claude changed how sessions start (on, off, the mode, a new build): the running sessions
    /// restart through the new program — idle ones now, the others when their turn is over. Returns the counts.
    /// Settings → Fuck Claude changed: every running session of Pult's projects restarts now, also one in the middle
    /// of a turn (the owner's rule: switching the engine must not wait). A cut-off turn is continued once the session
    /// is back, as after Pult's own restart. Returns how many restart; the second number is always 0.
    pub(crate) fn fclaude_changed(&mut self, cx: &mut Context<Self>) -> (usize, usize) {
        self.fclaude_engine = crate::fclaude::engine(&crate::sync::Paths::real().app);
        let ids: Vec<(String, bool)> = self
            .projects
            .iter()
            .filter(|project| self.can_restart(project))
            .map(|project| (project.id().to_string(), self.activity(project) == Some(Activity::Working)))
            .collect();
        for (id, _) in &ids {
            self.restart_when_free.remove(id);
        }
        for (id, working) in &ids {
            let restart = self.relaunch(id, cx);
            if !working {
                restart.detach();
                continue;
            }
            let id = id.clone();
            cx.spawn(async move |this, cx| {
                if restart.await {
                    let _ = this.update(cx, |this, _| {
                        this.continue_turn.insert(id, std::time::Instant::now());
                    });
                }
            })
            .detach();
        }
        cx.notify();
        (ids.len(), 0)
    }

    /// Whether the running session already answers through the program Settings → Fuck Claude says. One started
    /// before a switch, or through Fuck Claude's since removed normal mode, doesn't.
    fn runs_the_way_it_should(&self, agent: &Agent, project: &Project) -> bool {
        let fuck = agent.engine.as_deref() == Some("fclaude");
        match engine_for(self.fclaude_engine, self.provider_of(project), self.bedrock_pult) {
            crate::fclaude::Engine::Claude => !fuck,
            crate::fclaude::Engine::Fclaude => fuck && agent.mode.as_deref() == Some("fuckmode"),
        }
    }

    /// Sessions of Pult's projects that run here, and how many of them already run the way Settings → Fuck Claude
    /// says (for "Restarting sessions: 2 of 4 · 1 waits for its turn to end").
    pub(crate) fn fclaude_progress(&self) -> (usize, usize, usize) {
        let (mut total, mut done, mut waiting) = (0, 0, 0);
        for project in &self.projects {
            let Some(agent) = project.session().and_then(|session| self.agent(session)).filter(|agent| self.is_ours(agent)) else {
                continue;
            };
            total += 1;
            if self.runs_the_way_it_should(agent, project) {
                done += 1;
            } else if self.restart_when_free.contains(project.id()) {
                waiting += 1;
            }
        }
        (total, done, waiting)
    }

    /// A language server was installed or removed (Settings → Languages): the running sessions of Pult's projects
    /// restart so they pick it up — idle ones now, the others as soon as their turn ends (a turn isn't cut off).
    /// Returns how many restart now and how many wait.
    pub(crate) fn restart_for_tools(&mut self, cx: &mut Context<Self>) -> (usize, usize) {
        let (mut now, mut later) = (Vec::new(), Vec::new());
        for project in self.projects.iter().filter(|project| self.can_restart(project)) {
            match self.activity(project) {
                Some(Activity::Ready) => now.push(project.id().to_string()),
                _ => later.push(project.id().to_string()),
            }
        }
        for id in &now {
            self.restart_quietly(id, cx);
        }
        let counts = (now.len(), later.len());
        self.restart_when_free.extend(later);
        counts
    }

    /// Restart the sessions that were waiting for their turn to end.
    fn restart_freed(&mut self, cx: &mut Context<Self>) {
        if self.restart_when_free.is_empty() {
            return;
        }
        let mut free = Vec::new();
        let mut gone = Vec::new();
        for id in &self.restart_when_free {
            match self.projects.iter().find(|project| project.id() == id) {
                Some(project) if self.can_restart(project) => {
                    if self.activity(project) == Some(Activity::Ready) {
                        free.push(id.clone());
                    }
                }
                _ => gone.push(id.clone()),
            }
        }
        for id in gone.iter().chain(&free) {
            self.restart_when_free.remove(id);
        }
        for id in free {
            self.restart_quietly(&id, cx);
        }
    }

    /// `restart_session` without the question and the notification: the person didn't ask for this restart.
    fn restart_quietly(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.project(id).is_some_and(|project| self.can_restart(project)) {
            self.relaunch(id, cx).detach();
        }
    }

    fn restart_current(&mut self, _: &RestartSession, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.selected.clone() {
            self.restart_session(&id, false, window, cx);
        }
    }

    /// Restart the project's session: close it, wait for its process to exit, start it from where it left off —
    /// the same id, name and conversation. A turn that runs or waits for a decision is cut off, so it asks first.
    fn restart_session(&mut self, id: &str, confirmed: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project(id).cloned() else {
            return;
        };
        if !self.can_restart(&project) {
            return;
        }
        if matches!(self.activity(&project), Some(Activity::Working | Activity::Waiting)) && !confirmed {
            let workspace = cx.entity().downgrade();
            let id = id.to_string();
            let title = tr!("workspace.restart_name", name = project.name());
            window.open_alert_dialog(cx, move |alert, _, _| {
                let (workspace, id) = (workspace.clone(), id.clone());
                alert
                    .title(SharedString::from(title.clone()))
                    .description(t("workspace.claude_is_working_right_now_2"))
                    .show_cancel(true)
                    .cancel_text(t("common.cancel"))
                    .ok_text(t("workspace.restart"))
                    .ok_variant(ButtonVariant::Danger)
                    .on_ok(move |_, window, cx| {
                        let _ = workspace.update(cx, |this, cx| this.restart_session(&id, true, window, cx));
                        true
                    })
            });
            return;
        }
        let name = project.name().to_string();
        let task = self.relaunch(id, cx);
        cx.spawn_in(window, async move |this, cx| {
            let started = task.await;
            let _ = this.update_in(cx, |_, window, cx| {
                if started {
                    window.push_notification(tr!("workspace.name_restarted", name = name), cx);
                }
            });
        })
        .detach();
    }

    /// Label and availability of the pause command for a project (the … menu, context menu, Session).
    fn pause_command(&self, project: &Project) -> (&'static str, bool) {
        if self.elsewhere(project).is_some() {
            return (t("workspace.continue_here"), true);
        }
        let busy = self.starting.contains(project.id()) || self.handoff.contains_key(project.id());
        match self.activity(project) {
            Some(Activity::Stopped) => (t("workspace.continue"), !busy),
            Some(_) => (t("workspace.pause"), !busy),
            None => (t("workspace.pause"), false),
        }
    }

    /// "Important project": its session is never sent to the background or paused for memory.
    fn toggle_important(&mut self, _: &ToggleImportant, _: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        let now = !self.store.is_important(&id);
        self.store.set_important(&id, now);
        cx.notify();
    }

    fn toggle_pause(&mut self, _: &TogglePause, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.current().cloned() else {
            return;
        };
        match self.activity(&project) {
            Some(Activity::Stopped) => self.resume(&project, cx),
            Some(_) => self.pause(project.id(), false, window, cx),
            None => {}
        }
    }

    fn pause_others(&mut self, _: &PauseOthers, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.selected.clone();
        let targets: Vec<String> = self
            .projects
            .iter()
            .filter(|project| Some(project.id()) != current.as_deref() && self.runs_here(project.id()))
            .filter(|project| matches!(self.activity(project), Some(Activity::Ready | Activity::Waiting)))
            .map(|project| project.id().to_string())
            .collect();
        for id in &targets {
            self.stop_process(id, cx);
            self.paused.insert(id.clone());
            self.resumed.remove(id);
        }
        self.record_runs();
        let message = if targets.is_empty() {
            t("workspace.nothing_to_pause").to_string()
        } else {
            crate::i18n::count(targets.len() as u64, "workspace.paused_count_session_sessions_that")
        };
        window.push_notification(message, cx);
        cx.notify();
    }

    fn switch_session(&mut self, _: &SwitchSession, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.selected.clone() {
            self.start_switch(&id, cx);
        }
    }

    fn go_back(&mut self, _: &GoBack, window: &mut Window, cx: &mut Context<Self>) {
        if self.history_index > 0 {
            self.history_index -= 1;
            let id = self.history[self.history_index].clone();
            self.show(Some(id), window, cx);
        }
    }

    fn go_forward(&mut self, _: &GoForward, window: &mut Window, cx: &mut Context<Self>) {
        if self.history_index + 1 < self.history.len() {
            self.history_index += 1;
            let id = self.history[self.history_index].clone();
            self.show(Some(id), window, cx);
        }
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        cx.notify();
    }

    fn toggle_theme(&mut self, _: &ToggleTheme, _: &mut Window, cx: &mut Context<Self>) {
        let pref = if cx.theme().is_dark() { ThemePref::Light } else { ThemePref::Dark };
        self.set_theme(pref, cx);
    }

    pub(crate) fn language_pref(&self) -> crate::i18n::LangPref {
        self.store.language()
    }

    /// Change the language: strings, the macOS menu and all windows redraw right away.
    pub(crate) fn set_language(&mut self, pref: crate::i18n::LangPref, cx: &mut Context<Self>) {
        self.store.set_language(pref);
        crate::i18n::apply(pref);
        crate::install_menus(cx);
        cx.refresh_windows();
    }

    pub(crate) fn theme_pref(&self) -> ThemePref {
        self.store.theme()
    }

    pub(crate) fn set_theme(&mut self, pref: ThemePref, cx: &mut Context<Self>) {
        self.store.set_theme(pref);
        self.apply_theme(cx);
    }

    /// App-wide theme (the Pult window and the settings window).
    fn apply_theme(&mut self, cx: &mut Context<Self>) {
        match self.store.theme() {
            ThemePref::System => Theme::sync_system_appearance(None, cx),
            ThemePref::Light => Theme::change(ThemeMode::Light, None, cx),
            ThemePref::Dark => Theme::change(ThemeMode::Dark, None, cx),
        }
        cx.refresh_windows();
    }

    fn toggle_info(&mut self, _: &ToggleInfo, _: &mut Window, cx: &mut Context<Self>) {
        self.info_open = !self.info_open;
        if self.info_open
            && let Some(project) = self.current().cloned()
            && project.session().is_none()
        {
            self.load_transcripts(project.id());
        }
        cx.notify();
    }

    fn copy_path(&mut self, _: &CopyPath, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.current() {
            let path = project.path().display().to_string();
            cx.write_to_clipboard(ClipboardItem::new_string(path));
            window.push_notification(t("workspace.path_copied"), cx);
        }
    }

    fn reveal_in_finder(&mut self, _: &RevealInFinder, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(project) = self.current() {
            cx.reveal_path(project.path());
        }
    }

    fn zoom_in(&mut self, _: &ZoomIn, _: &mut Window, cx: &mut Context<Self>) {
        self.terminal.update(cx, |terminal, cx| terminal.zoom(1., cx));
    }

    fn zoom_out(&mut self, _: &ZoomOut, _: &mut Window, cx: &mut Context<Self>) {
        self.terminal.update(cx, |terminal, cx| terminal.zoom(-1., cx));
    }

    fn zoom_reset(&mut self, _: &ZoomReset, _: &mut Window, cx: &mut Context<Self>) {
        self.terminal.update(cx, |terminal, cx| terminal.reset_zoom(cx));
    }

    fn clear_terminal(&mut self, _: &ClearTerminal, _: &mut Window, cx: &mut Context<Self>) {
        self.terminal.update(cx, |terminal, cx| terminal.clear_current(cx));
    }

    fn new_project(&mut self, _: &NewProject, window: &mut Window, cx: &mut Context<Self>) {
        if self.store.needs_root() {
            self.pick_root(AfterRoot::NewProject, window, cx);
            return;
        }
        let root = display_path(self.store.root());
        dialogs::open_new_project(cx.entity().downgrade(), root, window, cx);
    }

    /// First launch: ask for the main folder (any folder on the computer), then go on with what was asked for.
    fn pick_root(&mut self, after: AfterRoot, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t("common.choose").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await
                && let Some(path) = paths.pop()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    if let Err(error) = this.set_root(path) {
                        window.push_notification(error, cx);
                        return;
                    }
                    cx.notify();
                    match after {
                        AfterRoot::NewProject => this.new_project(&NewProject, window, cx),
                        // An empty folder has nothing to offer: the "No projects" placeholder takes over.
                        AfterRoot::AddFolders if !this.store.candidates().is_empty() => {
                            this.add_folders(&AddFolders, window, cx)
                        }
                        AfterRoot::AddFolders => {}
                    }
                });
            }
        })
        .detach();
    }

    /// Make `path` the main folder without moving anything (only while Pult has no projects).
    pub(crate) fn set_root(&mut self, path: PathBuf) -> Result<(), String> {
        self.store.choose_root(path)?;
        self.reload();
        Ok(())
    }

    pub(crate) fn needs_root(&self) -> bool {
        self.store.needs_root()
    }

    pub(crate) fn has_projects(&self) -> bool {
        !self.projects.is_empty()
    }

    fn add_folders(&mut self, _: &AddFolders, window: &mut Window, cx: &mut Context<Self>) {
        if self.store.needs_root() {
            self.pick_root(AfterRoot::AddFolders, window, cx);
            return;
        }
        let candidates = self
            .store
            .candidates()
            .into_iter()
            .map(|path| {
                let count = sessions::transcript_count(&path);
                (path, count)
            })
            .collect();
        let root = display_path(self.store.root());
        dialogs::open_add_folders(cx.entity().downgrade(), root, candidates, window, cx);
    }

    /// "Create in the main folder" for a project from another computer whose folder isn't here.
    pub(crate) fn place_in_root(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match self.store.place_in_root(id) {
            Ok(()) => {
                self.reload();
                self.select(id, window, cx);
            }
            Err(error) => window.push_notification(tr!("workspace.could_not_create_folder", error = error), cx),
        }
        cx.notify();
    }

    /// "Other folder…": Finder's chooser, any folders on the computer. Pult remembers where they are; nothing is moved.
    pub(crate) fn add_other_folders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: true, prompt: Some(t("common.choose").into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            if paths.is_empty() {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| this.add_paths(paths, window, cx));
        })
        .detach();
    }

    fn sort_sessions_action(&mut self, _: &SortSessions, window: &mut Window, cx: &mut Context<Self>) {
        self.open_sessions_window(true, window, cx);
    }

    fn all_sessions(&mut self, _: &AllSessions, window: &mut Window, cx: &mut Context<Self>) {
        self.open_sessions_window(self.waiting_sessions() > 0, window, cx);
    }

    /// The Sessions window on its "No project" tab (`sorting`) or on "All".
    pub(crate) fn open_sessions_window(&mut self, sorting: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.open_all_sessions_with(None, Some(sorting), window, cx);
    }

    /// Projects sessions can be put into, for "To project".
    fn sort_targets(&self) -> Vec<crate::sort_list::Target> {
        let mut targets: Vec<crate::sort_list::Target> = Vec::new();
        for project in &self.projects {
            match project.sub() {
                None => targets.push(crate::sort_list::Target {
                    key: Some(project.id().to_string()),
                    title: project.title(),
                    folder: project.path().to_path_buf(),
                    subs: Vec::new(),
                }),
                Some(sub) => {
                    let entry = (project.id().to_string(), sub.to_string());
                    match targets.iter_mut().find(|target| target.key.is_none() && target.folder == project.path()) {
                        Some(target) => target.subs.push(entry),
                        None => targets.push(crate::sort_list::Target {
                            key: None,
                            title: project.label().to_string(),
                            folder: project.path().to_path_buf(),
                            subs: vec![entry],
                        }),
                    }
                }
            }
        }
        targets.sort_by_key(|target| target.title.to_lowercase());
        targets
    }

    /// "To project": sessions go to the project's previous ones.
    pub(crate) fn put_into_project(&mut self, key: &str, sessions: &[(String, String)], cx: &mut Context<Self>) -> usize {
        let added = self.store.add_previous(key, sessions);
        self.reload();
        self.request_sort(cx);
        cx.notify();
        added
    }

    /// "All sessions": every conversation on this computer; with `pin`, to choose a session for that project.
    pub(crate) fn open_all_sessions(&mut self, pin: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_all_sessions_with(pin, None, window, cx);
    }

    fn open_all_sessions_with(&mut self, pin: Option<String>, sorting: Option<bool>, window: &mut Window, cx: &mut Context<Self>) {
        let mut known = crate::all_sessions::Known::default();
        for project in &self.projects {
            let title = project.title();
            if let Some(session) = project.session() {
                known.pinned.insert(session.to_string(), (project.id().to_string(), title.clone()));
            }
            for old in project.previous() {
                known.previous.entry(old.id.clone()).or_insert_with(|| (project.id().to_string(), title.clone()));
            }
        }
        known.elsewhere = self
            .agents
            .iter()
            .filter(|agent| agent.is_running() && !self.is_ours(agent) && !known.pinned.contains_key(&agent.session_id))
            .map(|agent| agent.session_id.clone())
            .collect();
        known.protected = crate::trash::protected(&crate::sync::Paths::real());
        known.protected.extend(self.projects.iter().filter_map(|project| project.session().map(str::to_string)));
        known.protected.extend(self.agents.iter().filter(|agent| agent.is_running()).map(|agent| agent.session_id.clone()));
        let purpose = match pin.and_then(|key| self.project(&key).cloned()) {
            Some(project) => {
                known.folder = Some(project.path().to_path_buf());
                crate::all_sessions::Purpose::Pin { key: project.id().to_string(), title: project.title() }
            }
            None => crate::all_sessions::Purpose::Browse,
        };
        let sort = match purpose {
            crate::all_sessions::Purpose::Browse => {
                Some((self.sorting_known(), self.sort_targets(), sorting.unwrap_or(self.waiting_sessions() > 0)))
            }
            crate::all_sessions::Purpose::Pin { .. } => None,
        };
        crate::all_sessions::open(cx.entity().downgrade(), purpose, known, sort, window, cx);
    }

    /// Where a project made from a session working in `folder` would live.
    fn place_for(&self, folder: Option<PathBuf>) -> crate::all_sessions::Place {
        use crate::all_sessions::Place;
        let root = self.store.root().to_path_buf();
        let Some(folder) = folder.filter(|folder| *folder != root) else {
            return if self.store.needs_root() { Place::Pick } else { Place::New { root } };
        };
        if let Some(name) = self.store.folder_holding(&folder) {
            let subs = self.store.subs(&name);
            return Place::Inside { folder: name, ordinary: subs.is_empty(), taken: subs };
        }
        // Deeper inside the main folder: the main folder's child is the project, as for any project there.
        let folder = match folder.strip_prefix(&root).ok().and_then(|rest| rest.components().next()) {
            Some(first) if !self.store.needs_root() => root.join(first),
            _ => folder,
        };
        Place::Folder(folder)
    }

    fn project_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.projects.iter().map(|project| project.folder().to_string()).collect();
        names.dedup();
        names
    }

    /// "Create project…" in "All sessions": the window over the list.
    pub(crate) fn open_project_from_session(
        &mut self,
        session: crate::catalog::Session,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_project_from_sessions(session, label, Vec::new(), window, cx);
    }

    /// The same for a folder's sessions: the newest is pinned, `rest` go to the project's previous ones.
    pub(crate) fn open_project_from_sessions(
        &mut self,
        session: crate::catalog::Session,
        label: String,
        rest: Vec<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let place = self.place_for(crate::all_sessions::usable_folder(session.cwd.as_deref()));
        crate::all_sessions::open_from_session(cx.entity().downgrade(), session, label, rest, place, self.project_names(), window, cx);
    }

    /// The same window for a folder the person chose.
    pub(crate) fn open_project_from_folder(
        &mut self,
        session: crate::catalog::Session,
        label: String,
        rest: Vec<(String, String)>,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let place = match self.store.folder_holding(&folder) {
            Some(_) => self.place_for(Some(folder)),
            None => crate::all_sessions::Place::Folder(folder),
        };
        crate::all_sessions::open_from_session(cx.entity().downgrade(), session, label, rest, place, self.project_names(), window, cx);
    }

    pub(crate) fn open_project_by_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.select(key, window, cx);
    }

    /// Pin a session chosen in "All sessions" to a project, and open the project.
    pub(crate) fn pin_session(&mut self, key: &str, session: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.select(key, window, cx);
        self.choice.insert(key.to_string(), session.to_string());
        self.bind_choice(key, window, cx);
    }

    /// Make the project (or subproject) a session belongs to, pin the session and open it there.
    pub(crate) fn create_from_session(
        &mut self,
        session: &str,
        place: crate::all_sessions::Place,
        name: &str,
        main_name: &str,
        rest: &[(String, String)],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use crate::all_sessions::Place;
        let made = match place {
            Place::Folder(path) => {
                self.store.add_folder(&path).map(|key| (key.clone(), tr!("sessions_all.project_created", name = key)))
            }
            Place::New { .. } => self.store.create(name).map(|project| {
                let key = project.id().to_string();
                (key.clone(), tr!("sessions_all.project_created", name = key))
            }),
            Place::Inside { folder, ordinary: true, .. } => self.store.split(&folder, main_name, name).map(|(kept, new)| {
                crate::journal::ensure_hooks();
                self.reload();
                self.rekey(&folder, &kept);
                self.terminal.update(cx, |terminal, _| terminal.rekey(&folder, &kept));
                (new, tr!("sessions_all.subproject_added", name = name, folder = folder))
            }),
            Place::Inside { folder, ordinary: false, .. } => self.store.add_sub(&folder, name).map(|key| {
                crate::journal::ensure_hooks();
                (key, tr!("sessions_all.subproject_added", name = name, folder = folder))
            }),
            Place::Pick => return false,
        };
        let (key, message) = match made {
            Ok(made) => made,
            Err(message) => {
                window.push_notification(message, cx);
                return false;
            }
        };
        self.store.bind(&key, session);
        self.store.add_previous(&key, rest);
        self.bound_here.insert(session.to_string());
        self.reload();
        self.request_sort(cx);
        window.close_all_dialogs(cx);
        self.select(&key, window, cx);
        if let Some(project) = self.project(&key).cloned()
            && self.activity(&project) == Some(Activity::Stopped)
        {
            self.resume(&project, cx);
        }
        self.sync_terminal(cx);
        window.push_notification(message, cx);
        cx.notify();
        true
    }

    pub(crate) fn add_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let added = self.store.add(&paths);
        self.reload();
        match added.as_slice() {
            [] => window.push_notification(t("workspace.these_folders_are_already_in"), cx),
            [one] => {
                window.push_notification(tr!("workspace.added_folder_one", one = one), cx);
                let one = one.clone();
                self.select(&one, window, cx);
            }
            many => {
                window.push_notification(
                    crate::i18n::count(many.len() as u64, "workspace.added_count_folder"),
                    cx,
                );
                let first = many[0].clone();
                self.select(&first, window, cx);
            }
        }
        cx.notify();
    }

    /// The project folder was moved by hand: point to its new location, anywhere on the computer.
    /// Claude Code's conversation, memory and trust follow it; the session stays the same.
    fn relocate(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t("common.choose").into()),
        });
        let id = id.to_string();
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await
                && let Some(path) = paths.pop()
            {
                let _ = this.update_in(cx, |this, window, cx| this.relocate_to(&id, path, window, cx));
            }
        })
        .detach();
    }

    fn relocate_to(&mut self, id: &str, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project(id).cloned() else {
            return;
        };
        // The new place may be anywhere on the computer. A project that leaves the main folder (or comes into it)
        // changes whether other computers see it: it is shared only while it lies directly in the main folder.
        let new_name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        if new_name != project.folder() && !self.siblings(&new_name).is_empty() {
            window.push_notification(tr!("workspace.project_new_name_is_already", new_name = new_name), cx);
            return;
        }
        let from = project.path().to_path_buf();
        self.start_move(Target::Project(id.to_string()), from, path, false, window, cx);
    }

    /// Move a folder (the main one or a project's) together with Claude Code data: one step at a time,
    /// progress goes to `move_state` (shown by the move window). An error before the last step rolls back.
    /// `move_folder: false` — the folder was already moved by hand, only Claude data moves.
    pub(crate) fn start_move(
        &mut self,
        target: Target,
        from: PathBuf,
        to: PathBuf,
        move_folder: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.move_state.as_ref().is_some_and(|state| state.step.is_some()) {
            return;
        }
        let names = match &target {
            Target::Project(id) => {
                let new_name = to.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                self.siblings(split_key(id).0)
                    .into_iter()
                    .map(|project| (project.session_name(), sessions::session_name(&new_name, project.sub())))
                    .collect()
            }
            Target::Root => Vec::new(),
        };
        let mut job = Move::new(from.clone(), to.clone(), move_folder, names);
        self.move_state = Some(MoveState {
            labels: migrate::step_labels(move_folder, target == Target::Root),
            step: Some(0),
            error: None,
            done: false,
        });
        self.begin_move(&from, cx);
        cx.spawn_in(window, async move |this, cx| {
            let mut failed = None;
            for step in 0..job.steps() {
                let _ = this.update(cx, |this, cx| {
                    if let Some(state) = &mut this.move_state {
                        state.step = Some(step);
                    }
                    // Folder and data are moved — Pult switches to the new paths before
                    // sessions come up, so it recognizes them right away.
                    if job.is_last(step) {
                        this.finish_move(&to, &target, cx);
                    }
                    cx.notify();
                });
                let (back, result) = cx
                    .background_spawn(async move {
                        let result = job.run_step(step);
                        (job, result)
                    })
                    .await;
                job = back;
                if let Err(error) = result {
                    if !job.is_last(step) {
                        let _ = cx.background_spawn(async move { job.rollback() }).await;
                        let _ = this.update_in(cx, |this, window, cx| {
                            this.abort_move(cx);
                            let message = tr!("workspace.error_everything_was_put_back", error = sentence(&error));
                            if let Some(state) = &mut this.move_state {
                                state.step = None;
                                state.error = Some(message.clone());
                            }
                            window.push_notification(message, cx);
                            cx.notify();
                        });
                        return;
                    }
                    // Data is already in its new place: a session that didn't start is no reason to roll back.
                    failed = Some(error);
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.end_move(cx);
                if let Some(state) = &mut this.move_state {
                    state.step = None;
                    state.done = true;
                }
                let message = failed.unwrap_or_else(|| match target {
                    Target::Root => tr!("workspace.main_folder_is_now_to", to = display_path(&to)),
                    Target::Project(_) => tr!("workspace.project_is_now_to_session", to = display_path(&to)),
                });
                window.push_notification(message, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn move_state(&self) -> Option<&MoveState> {
        self.move_state.as_ref()
    }

    fn open_palette(&mut self, _: &OpenPalette, window: &mut Window, cx: &mut Context<Self>) {
        let projects = self
            .projects
            .iter()
            .map(|project| (project.id().to_string(), project.title(), display_path(project.path())))
            .collect();
        let pause = self.current().cloned().and_then(|project| {
            let label = match self.activity(&project)? {
                Activity::Stopped => tr!("workspace.continue_name", name = project.name()),
                _ => tr!("workspace.pause_name", name = project.name()),
            };
            Some(label)
        });
        let rename = self
            .current()
            .filter(|project| project.exists())
            .map(|project| tr!("workspace.rename_name", name = project.folder()));
        let rename_in_pult = self.current().map(|project| tr!("workspace.rename_in_pult_cmd", name = project.label()));
        let subproject = self.current().filter(|project| project.exists()).and_then(|project| {
            if project.sub().is_some() {
                let label = tr!("workspace.new_subproject_in_name_cmd", name = project.folder());
                Some((label, PaletteAction::NewSubproject))
            } else if project.session().is_some() {
                let label = tr!("workspace.split_name_into_subprojects_cmd", name = project.name());
                Some((label, PaletteAction::SplitProject))
            } else {
                None
            }
        });
        let restart = self
            .current()
            .filter(|project| self.can_restart(project))
            .map(|project| tr!("workspace.restart_name_cmd", name = project.name()));
        let clone = self
            .current()
            .filter(|project| self.can_clone(project))
            .map(|project| tr!("workspace.clone_name_cmd", name = project.name()));
        dialogs::open_palette(
            cx.entity().downgrade(),
            projects,
            dialogs::CurrentCommands {
                pause,
                restart,
                rename,
                rename_in_pult,
                subproject,
                clone,
                provider: self.current().map(|project| self.provider_of(project)).unwrap_or(crate::models::Provider::Claude),
                fclaude: crate::fclaude::present(&crate::sync::Paths::real().app),
            },
            self.sidebar_open,
            self.info_open,
            window,
            cx,
        );
    }

    /// Action chosen in the search window.
    pub(crate) fn run_palette(&mut self, action: PaletteAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            PaletteAction::Project(id) => self.select(&id, window, cx),
            PaletteAction::NewProject => self.new_project(&NewProject, window, cx),
            PaletteAction::AddFolders => self.add_folders(&AddFolders, window, cx),
            PaletteAction::AllSessions => self.open_all_sessions(None, window, cx),
            PaletteAction::TerminalTheme(theme) => self.set_terminal_theme(theme, cx),
            PaletteAction::TogglePause => self.toggle_pause(&TogglePause, window, cx),
            PaletteAction::RestartSession => self.restart_current(&RestartSession, window, cx),
            PaletteAction::PauseOthers => self.pause_others(&PauseOthers, window, cx),
            PaletteAction::ToggleSidebar => self.toggle_sidebar(&ToggleSidebar, window, cx),
            PaletteAction::ToggleInfo => self.toggle_info(&ToggleInfo, window, cx),
            PaletteAction::Settings => self.open_settings(cx),
            PaletteAction::UseProvider(to) => self.use_provider(to, window, cx),
            PaletteAction::ModelsSettings => self.open_settings_at(Some(crate::settings::MODELS_PAGE), cx),
            PaletteAction::FclaudeSettings => self.open_settings_at(Some(crate::settings::FCLAUDE_PAGE), cx),
            PaletteAction::RenameProject => self.rename_project(&RenameProject, window, cx),
            PaletteAction::RenameInPult => self.rename_in_pult(&RenameInPult, window, cx),
            PaletteAction::SplitProject => self.split_current(&SplitProject, window, cx),
            PaletteAction::NewSubproject => self.new_subproject(&NewSubproject, window, cx),
            PaletteAction::CloneSubproject => self.clone_current(&CloneSubproject, window, cx),
            PaletteAction::Theme(pref) => self.set_theme(pref, cx),
        }
    }

    /// New project: a folder in the main folder and a new session right away.
    pub(crate) fn create_project(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.store.create(name) {
            Ok(project) => {
                let id = project.id().to_string();
                self.reload();
                self.select(&id, window, cx);
                self.new_session(&id, window, cx);
                true
            }
            Err(message) => {
                window.push_notification(message, cx);
                false
            }
        }
    }

    /// "Split into subprojects…": the current conversation becomes the first subproject.
    fn split_current(&mut self, _: &SplitProject, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.current().cloned() else {
            return;
        };
        if project.sub().is_some() {
            return self.open_new_subproject(project.folder(), window, cx);
        }
        if !project.exists() || project.session().is_none() {
            window.push_notification(t("workspace.choose_session_before_split"), cx);
            return;
        }
        dialogs::open_split(
            cx.entity().downgrade(),
            project.id().to_string(),
            project.folder().to_string(),
            self.store.subs(project.folder()),
            window,
            cx,
        );
    }

    /// "New subproject…": one more conversation in a split project; an ordinary project is split first.
    fn new_subproject(&mut self, _: &NewSubproject, window: &mut Window, cx: &mut Context<Self>) {
        match self.current().cloned() {
            Some(project) if project.sub().is_some() => self.open_new_subproject(project.folder(), window, cx),
            Some(_) => self.split_current(&SplitProject, window, cx),
            None => {}
        }
    }

    fn open_new_subproject(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.siblings(folder).first().map(|project| display_path(project.path())) else {
            return;
        };
        dialogs::open_new_subproject(
            cx.entity().downgrade(),
            folder.to_string(),
            path,
            self.store.subs(folder),
            window,
            cx,
        );
    }

    /// Split the project: its conversation stays as the first subproject, the second one starts new.
    pub(crate) fn split_project(
        &mut self,
        id: &str,
        (first, first_about): (&str, &str),
        (second, second_about): (&str, &str),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.store.split(id, first, second) {
            Ok((kept, new)) => {
                let folder = split_key(id).0.to_string();
                self.store.set_about(&kept, first_about);
                self.store.set_about(&new, second_about);
                crate::journal::ensure_hooks();
                self.reload();
                self.rekey(id, &kept);
                self.terminal.update(cx, |terminal, _| terminal.rekey(id, &kept));
                self.select(&new, window, cx);
                self.new_session(&new, window, cx);
                window.push_notification(
                    tr!("workspace.name_split_into_first_and_second", name = folder, first = first.trim(), second = second.trim()),
                    cx,
                );
                true
            }
            Err(message) => {
                window.push_notification(message, cx);
                false
            }
        }
    }

    /// One more subproject in a split project, with a new session right away.
    pub(crate) fn create_subproject(
        &mut self,
        folder: &str,
        name: &str,
        about: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.store.add_sub(folder, name) {
            Ok(id) => {
                self.store.set_about(&id, about);
                crate::journal::ensure_hooks();
                self.reload();
                self.select(&id, window, cx);
                self.new_session(&id, window, cx);
                true
            }
            Err(message) => {
                window.push_notification(message, cx);
                false
            }
        }
    }

    /// A subproject's conversation can be copied: it has one here, its folder is in place, and the session
    /// isn't running on another computer or still starting (the copy could miss the latest turns).
    fn can_clone(&self, project: &Project) -> bool {
        let Some(session) = project.session() else {
            return false;
        };
        project.sub().is_some()
            && project.exists()
            && !self.starting.contains(project.id())
            && self.elsewhere(project).is_none()
            && sessions::has_transcript(project.path(), session)
    }

    /// "Clone…": the window asking for the new subproject's name.
    fn clone_current(&mut self, _: &CloneSubproject, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.current().cloned().filter(|project| self.can_clone(project)) else {
            return;
        };
        let busy = matches!(self.activity(&project), Some(Activity::Working | Activity::Waiting));
        dialogs::open_clone_subproject(
            cx.entity().downgrade(),
            project.id().to_string(),
            project.name().to_string(),
            project.folder().to_string(),
            self.store.subs(project.folder()),
            busy,
            window,
            cx,
        );
    }

    /// A new subproject in the same project that starts from a copy of `source`'s conversation and goes on
    /// separately; `source` is left as it is.
    pub(crate) fn clone_subproject(
        &mut self,
        source: &str,
        name: &str,
        about: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(original) = self.project(source).cloned() else {
            return false;
        };
        let Some(session) = original.session().map(str::to_string) else {
            return false;
        };
        let id = match self.store.add_sub(original.folder(), name) {
            Ok(id) => id,
            Err(message) => {
                window.push_notification(message, cx);
                return false;
            }
        };
        self.store.set_about(&id, about);
        // The copy goes on with the models of the original.
        let provider = self.provider_of(&original);
        self.store.set_provider(&id, crate::models::provider_key(provider));
        crate::journal::ensure_hooks();
        self.reload();
        self.select(&id, window, cx);
        let Some(project) = self.project(&id).cloned() else {
            return true;
        };
        if let Err(message) = self.models_flag(&project) {
            window.push_notification(message, cx);
            return true;
        }
        self.starting.insert(id.clone());
        let cwd = project.path().to_path_buf();
        let (new_name, source_name) = (project.name().to_string(), original.name().to_string());
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_spawn(async move { sessions::copy_session(&cwd, &session) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                let id = this.live_key(&id);
                this.starting.remove(&id);
                match result {
                    Ok(copy) => {
                        this.store.bind(&id, &copy);
                        this.bound_here.insert(copy.clone());
                        this.reload();
                        this.launch(&id, sessions::Start::Resume, &copy, Failure::New, cx);
                        window.push_notification(
                            tr!("workspace.cloned_from", name = new_name, source = source_name),
                            cx,
                        );
                    }
                    Err(message) => {
                        this.errors.insert(id.clone(), (Failure::New, message));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
        true
    }

    /// Write what the subproject does; the neighbours' sessions will read it.
    pub(crate) fn set_about(&mut self, id: &str, text: &str, cx: &mut Context<Self>) {
        self.store.set_about(id, text);
        self.reload();
        self.refresh_neighbours();
        cx.notify();
    }

    fn open_about_dialog(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project(id) else {
            return;
        };
        dialogs::open_about(
            cx.entity().downgrade(),
            id.to_string(),
            tr!("workspace.what_it_does_title", name = project.name()),
            project.about().to_string(),
            window,
            cx,
        );
    }

    /// Tell the journal hooks how the sessions of split projects are doing (they can't ask Claude Code
    /// themselves), and refresh what the current session knows about its neighbours.
    fn share_states(&mut self) {
        if self.projects.iter().any(|project| project.sub().is_some()) {
            let states: std::collections::BTreeMap<String, &'static str> = self
                .projects
                .iter()
                .filter(|project| project.sub().is_some() && project.session().is_some())
                .map(|project| {
                    let state = if self.elsewhere(project).is_some() {
                        "remote"
                    } else {
                        match self.activity(project) {
                            Some(Activity::Working) => "working",
                            Some(Activity::Waiting) => "waiting",
                            Some(Activity::Stopped) => "paused",
                            _ => "idle",
                        }
                    };
                    (project.id().to_string(), state)
                })
                .collect();
            crate::journal::write_status(&crate::journal::data_dir(), &states);
        }
        self.refresh_neighbours();
    }

    fn refresh_neighbours(&mut self) {
        self.neighbours = match self.current() {
            Some(project) if project.sub().is_some() => crate::journal::neighbours_of(&crate::journal::data_dir(), project.id()),
            _ => Vec::new(),
        };
    }

    /// Stop the project's session if it runs in Pult: the project is leaving Pult.
    fn stop_session_of(&mut self, id: &str, cx: &mut Context<Self>) {
        self.stop_process(id, cx);
        self.to_start.retain(|(queued, _)| queued != id);
        self.record_runs();
    }

    /// For checking without clicks: `PULT_DO` runs commands at launch, separated by `;` —
    /// `add:<folder>`, `new:<name>`, `split:<project>:<first>:<second>`, `sub:<project>:<name>`, `about:<key>:<text>`, `remove:<key>`,
    /// `show:<key>`, `info` (open the session panel), `dark` (dark theme).
    pub(crate) fn run_script(&mut self, script: &str, window: &mut Window, cx: &mut Context<Self>) {
        for command in script.split(';') {
            let parts: Vec<&str> = command.trim().split(':').collect();
            match parts.as_slice() {
                ["add", folder] => self.add_paths(vec![self.store.root().join(folder)], window, cx),
                // any folder by its full path (a project outside the main folder)
                ["addpath", path] => self.add_paths(vec![PathBuf::from(path)], window, cx),
                ["addwindow"] => self.add_folders(&AddFolders, window, cx),
                ["label", key, name] => self.set_label(key, name, cx),
                ["labelwindow"] => self.rename_in_pult(&RenameInPult, window, cx),
                ["new", name] => {
                    self.create_project(name, window, cx);
                }
                ["split", id, first, second] => {
                    self.split_project(id, (first, ""), (second, ""), window, cx);
                }
                ["sub", folder, name] => {
                    self.create_subproject(folder, name, "", window, cx);
                }
                ["about", id, text] => self.set_about(id, text, cx),
                ["remove", id] => self.forget_project(id, window, cx),
                ["show", id] => self.select(id, window, cx),
                // Sessions without clicks: a new one, pause, continue, restart, and a message typed into it.
                ["session", id] => self.new_session(id, window, cx),
                ["pause", id] => self.pause(id, true, window, cx),
                ["continue", id] => {
                    if let Some(project) = self.project(id).cloned() {
                        self.resume(&project, cx);
                    }
                }
                ["restart", id] => self.restart_session(id, true, window, cx),
                // `after:<seconds>:<command>` — the command later (a session needs time to start).
                ["after", seconds, rest @ ..] => {
                    let seconds: u64 = seconds.parse().unwrap_or(1);
                    let command = rest.join(":");
                    cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor().timer(Duration::from_secs(seconds)).await;
                        let _ = this.update_in(cx, |this, window, cx| this.run_script(&command, window, cx));
                    })
                    .detach();
                }
                // Keys into the session's terminal: `key:<project>:down,enter,esc`.
                ["key", id, keys] => {
                    let bytes: Vec<u8> = keys
                        .split(',')
                        .flat_map(|key| match key {
                            "down" => b"\x1b[B".to_vec(),
                            "up" => b"\x1b[A".to_vec(),
                            "left" => b"\x1b[D".to_vec(),
                            "enter" => b"\r".to_vec(),
                            "esc" => b"\x1b".to_vec(),
                            other => other.as_bytes().to_vec(),
                        })
                        .collect();
                    self.terminal.update(cx, |terminal, _| terminal.write_raw(id, bytes));
                }
                ["quit"] => crate::exit::request(crate::exit::Exit::Quit, Box::new(|cx| cx.quit()), None, cx),
                ["say", id, text] => {
                    let _ = self.terminal.update(cx, |terminal, _| terminal.send_command(id, text));
                }
                // The stuck-code screen as it looks, without a second computer: `code-stuck:<project>:<dirty|clone|big|…>`.
                ["code-stuck", id, kind] => {
                    let manifest = crate::code::Manifest { device_name: "Test computer".into(), ..Default::default() };
                    let stuck = match *kind {
                        "dirty" => crate::code::Stuck::Dirty { files: 2, branch: "pult/11111111-virtualnaya-mashina".into() },
                        "clone" => crate::code::Stuck::Clone { remote: "https://example.com/hitkey-io/pult.git".into() },
                        "big" => crate::code::Stuck::Big { megabytes: 31 },
                        "norepo" => crate::code::Stuck::NoRepo,
                        "arrived" => crate::code::Stuck::NotArrived,
                        _ => crate::code::Stuck::Fetch,
                    };
                    self.code_stuck.insert(id.to_string(), (stuck, manifest));
                }
                ["info"] => self.info_open = true,
                // The session panel's models Select, focused (then `PULT_KEYS=space` opens it).
                ["models-focus"] => self.models_select.update(cx, |state, cx| state.focus(window, cx)),
                ["dark"] => gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, Some(window), cx),
                ["ideas", id] => self.open_ideas(id, window, cx),
                ["docs-enable", ..] | ["docs-add", ..] => self.docs_script(&parts, window, cx),
                ["resume", id] => {
                    if let Some(project) = self.project(id).cloned() {
                        self.resume(&project, cx);
                    }
                }
                _ => {}
            }
        }
    }

    /// For checking the look without clicks (`PULT_DIALOG=remove-project`): the confirmation of removing the
    /// current project with all its subprojects.
    pub(crate) fn confirm_remove_current_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(folder) = self.current().map(|project| project.folder().to_string()) {
            self.confirm_remove_folder(&folder, window, cx);
        }
    }

    /// "Remove from Pult…" on a split project's row: the project with all its subprojects.
    fn confirm_remove_folder(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.siblings(folder).len();
        if count == 0 {
            return;
        }
        let workspace = cx.entity().downgrade();
        let title = tr!("workspace.remove_name_from_pult", name = folder);
        let description = tr!("workspace.project_and_subprojects_will_be_removed", count = count);
        let folder = folder.to_string();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (workspace, folder) = (workspace.clone(), folder.clone());
            alert
                .title(SharedString::from(title.clone()))
                .description(SharedString::from(description.clone()))
                .show_cancel(true)
                .cancel_text(t("common.cancel"))
                .ok_text(t("workspace.remove"))
                .on_ok(move |_, window, cx| {
                    let _ = workspace.update(cx, |this, cx| this.forget_folder(&folder, window, cx));
                    true
                })
        });
    }

    fn forget_folder(&mut self, folder: &str, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.siblings(folder).iter().map(|project| project.id().to_string()).collect();
        for id in &ids {
            self.stop_session_of(id, cx);
            self.forget_state(id);
            self.terminal.update(cx, |terminal, cx| terminal.close(id, cx));
        }
        self.store.remove_folder(folder);
        self.last_sub.remove(folder);
        self.reload();
        self.history.retain(|entry| !ids.contains(entry));
        self.history_index = self.history.len().saturating_sub(1);
        if self.selected.as_ref().is_some_and(|selected| ids.contains(selected)) {
            let next = self
                .history
                .last()
                .cloned()
                .or_else(|| self.projects.first().map(|project| project.id().to_string()));
            if let Some(next) = &next
                && self.history.is_empty()
            {
                self.history.push(next.clone());
                self.history_index = 0;
            }
            self.selected = None;
            self.show(next, window, cx);
        }
        window.push_notification(tr!("workspace.name_removed_with_subprojects", name = folder), cx);
        cx.notify();
    }

    fn remove_project(&mut self, _: &RemoveProject, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.current().cloned() else {
            return;
        };
        let workspace = cx.entity().downgrade();
        let (title, description) = match project.sub() {
            Some(sub) => {
                let mut description: String = t("workspace.subproject_will_be_removed").into();
                // Two subprojects now: after this one goes, the project is ordinary again.
                if let [first, second] = self.siblings(project.folder()).as_slice() {
                    let left = if first.id() == project.id() { second } else { first };
                    description.push(' ');
                    description.push_str(&tr!(
                        "workspace.one_subproject_will_remain",
                        folder = project.folder(),
                        name = left.name()
                    ));
                }
                (tr!("workspace.remove_subproject_name", name = sub), description)
            }
            None => (
                tr!("workspace.remove_name_from_pult", name = project.name()),
                t("workspace.project_will_be_removed_from").to_string(),
            ),
        };
        window.open_alert_dialog(cx, move |alert, _, _| {
            let workspace = workspace.clone();
            let id = project.id().to_string();
            alert
                .title(SharedString::from(title.clone()))
                .description(SharedString::from(description.clone()))
                .show_cancel(true)
                .cancel_text(t("common.cancel"))
                .ok_text(t("workspace.remove"))
                .on_ok(move |_, window, cx| {
                    let _ = workspace.update(cx, |this, cx| this.forget_project(&id, window, cx));
                    true
                })
        });
    }

    fn forget_project(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_session_of(id, cx);
        let name = self.project(id).map(|project| project.name().to_string()).unwrap_or_default();
        let (folder, sub) = split_key(id);
        let (folder, was_sub) = (folder.to_string(), sub.is_some());
        let merged = self.store.remove(id);
        self.reload();
        self.forget_state(id);
        self.history.retain(|entry| entry != id);
        self.terminal.update(cx, |terminal, cx| terminal.close(id, cx));
        if self.last_sub.get(&folder).is_some_and(|last| last == id) {
            self.last_sub.remove(&folder);
        }
        // One subproject left: the project is ordinary again, and its terminal stays as it is.
        if let Some(only) = &merged {
            let old = key_for(&folder, Some(only));
            self.rekey(&old, &folder);
            self.terminal.update(cx, |terminal, _| terminal.rekey(&old, &folder));
            self.last_sub.remove(&folder);
        }
        self.history_index = self.history.len().saturating_sub(1);
        // After a subproject the user stays in the same project.
        let stay = was_sub.then(|| self.siblings(&folder).first().map(|project| project.id().to_string())).flatten();
        let next = stay
            .or_else(|| self.history.last().cloned())
            .or_else(|| self.projects.first().map(|project| project.id().to_string()));
        // The project shown next is part of the navigation history, like any project the user opens.
        if let Some(next) = &next
            && self.history.last() != Some(next)
        {
            self.history.push(next.clone());
        }
        self.history_index = self.history.len().saturating_sub(1);
        self.selected = None;
        self.show(next, window, cx);
        let message = match (was_sub, merged) {
            (true, Some(only)) => {
                tr!("workspace.subproject_removed_project_ordinary", name = name, folder = folder, only = only)
            }
            (true, None) => tr!("workspace.subproject_removed", name = name),
            (false, _) => tr!("workspace.name_removed_from_pult_folder", name = name),
        };
        window.push_notification(message, cx);
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.current();
        let has_project = current.is_some();
        let title: SharedString = current.map(Project::title).unwrap_or_else(|| t("common.pult").into()).into();
        let is_sub = current.is_some_and(|project| project.sub().is_some());
        let can_clone = current.is_some_and(|project| self.can_clone(project));
        let can_split = current.is_some_and(|project| project.sub().is_none() && project.exists() && project.session().is_some());
        let (pause_label, can_pause) = current.map(|project| self.pause_command(project)).unwrap_or((t("workspace.pause"), false));
        let can_switch = current.is_some_and(Project::exists);
        let can_restart = current.is_some_and(|project| self.can_restart(project));
        let switch_label = if current.and_then(Project::session).is_some() {
            t("common.change_session")
        } else {
            t("workspace.choose_session")
        };
        let is_dark = cx.theme().is_dark();

        TitleBar::new()
            .child(
                h_flex()
                    .gap_1()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new("toggle-sidebar")
                            .ghost()
                            .small()
                            .icon(IconName::PanelLeft)
                            .tooltip(if self.sidebar_open {
                                t("common.hide_sidebar")
                            } else {
                                t("common.show_sidebar")
                            })
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(ToggleSidebar), cx)
                            }),
                    )
                    .child(
                        Button::new("go-back")
                            .ghost()
                            .small()
                            .icon(IconName::ChevronLeft)
                            .tooltip(t("common.back"))
                            .disabled(self.history_index == 0)
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(GoBack), cx)),
                    )
                    .child(
                        Button::new("go-forward")
                            .ghost()
                            .small()
                            .icon(IconName::ChevronRight)
                            .tooltip(t("common.forward"))
                            .disabled(self.history_index + 1 >= self.history.len())
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(GoForward), cx)
                            }),
                    )
                    .child(div().pl_2().min_w_0().truncate().text_sm().font_medium().child(title))
                    .child(
                        Button::new("project-actions")
                            .ghost()
                            .small()
                            .icon(IconName::Ellipsis)
                            .tooltip(t("workspace.project_actions"))
                            .disabled(!has_project)
                            .dropdown_menu(move |menu, _, _| {
                                menu.menu(t("common.copy_path"), Box::new(CopyPath))
                                    .menu(t("common.connected_to_claude"), Box::new(ToggleInfo))
                                    .separator()
                                    .menu_with_disabled(pause_label, Box::new(TogglePause), !can_pause)
                                    .menu_with_disabled(t("common.restart_session"), Box::new(RestartSession), !can_restart)
                                    .menu_with_disabled(switch_label, Box::new(SwitchSession), !can_switch)
                                    .menu(t("common.clear_terminal_screen"), Box::new(ClearTerminal))
                                    .menu(t("common.rename_in_pult"), Box::new(RenameInPult))
                                    .menu_with_disabled(t("common.rename_project"), Box::new(RenameProject), !can_switch)
                                    .separator()
                                    .when(can_split, |menu| {
                                        menu.menu(t("common.split_into_subprojects"), Box::new(SplitProject))
                                    })
                                    .when(is_sub, |menu| menu.menu(t("common.new_subproject"), Box::new(NewSubproject)))
                                    .when(is_sub, |menu| {
                                        menu.menu_with_disabled(t("common.clone_subproject"), Box::new(CloneSubproject), !can_clone)
                                    })
                                    .menu(
                                        if is_sub { t("common.remove_subproject") } else { t("common.remove_from_pult") },
                                        Box::new(RemoveProject),
                                    )
                            }),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .pr_2()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new("search")
                            .outline()
                            .small()
                            .w(rems(12.5))
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenPalette), cx))
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap_1()
                                    .child(Icon::new(IconName::Search).size_3p5())
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_left()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(t("common.search")),
                                    )
                                    .child(Kbd::new(Keystroke::parse(crate::key("cmd-k")).unwrap())),
                            ),
                    )
                    .child(
                        Button::new("toggle-theme")
                            .ghost()
                            .small()
                            .icon(if is_dark { IconName::Sun } else { IconName::Moon })
                            .tooltip(if is_dark { t("common.light_theme") } else { t("common.dark_theme") })
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(ToggleTheme), cx)
                            }),
                    )
                    .child(
                        Button::new("open-settings")
                            .ghost()
                            .small()
                            .icon(Icon::new(AssetIcon::Settings))
                            .tooltip(t("common.settings_2"))
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenSettings), cx)),
                    )
                    .child(
                        Button::new("toggle-info")
                            .ghost()
                            .small()
                            .icon(IconName::PanelRight)
                            .tooltip(if self.info_open {
                                t("workspace.hide_connected_to_claude")
                            } else {
                                t("workspace.show_connected_to_claude")
                            })
                            .disabled(!has_project)
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(ToggleInfo), cx)),
                    ),
            )
    }

    /// A project's (or a subproject's) row in the sidebar, and what is going on in it — for the summary a
    /// folded project shows.
    fn project_row(&self, project: &Project, cx: &mut Context<Self>) -> (SidebarMenuItem, Option<Urgent>) {
        let workspace = cx.entity().downgrade();
        let (muted, info, warning) = (cx.theme().muted_foreground, cx.theme().info, cx.theme().warning);
        let id = project.id().to_string();
        let workspace = workspace.clone();
        let missing = !project.exists();
        let activity = self.activity(project);
        let remote = self.elsewhere(project).is_some();
        let state = if missing && project.unplaced() {
            t("workspace.folder_not_chosen")
        } else if missing {
            t("workspace.folder_not_found")
        } else if remote {
            t("workspace.on_another_computer")
        } else if self.pending_bind.contains_key(project.id()) {
            t("workspace.waiting_for_answer_in_terminal")
        } else if project.session().is_none() {
            t("workspace.no_session_chosen")
        } else if self.ended.contains_key(project.id()) {
            t("workspace.session_ended")
        } else if self.continue_turn.contains_key(project.id()) {
            t("workspace.turn_cut_off")
        } else {
            match activity {
                Some(Activity::Working) => t("workspace.working"),
                Some(Activity::Waiting) => t("workspace.waiting_for_you"),
                Some(Activity::Stopped) => t("workspace.paused"),
                _ => t("workspace.ready"),
            }
        };
        let asking = self.pending_bind.contains_key(project.id());
        let on = self.selected.as_deref() == Some(project.id());
        // A project where nothing is going on (paused, another computer, no session, no folder) is dimmed,
        // as in the mockup; the selected one isn't — it is highlighted anyway.
        let quiet = !on
            && !asking
            && (missing || remote || project.session().is_none() || activity == Some(Activity::Stopped));
        let tip = remote_tip(state, self.elsewhere(project));
        let mut label_style = gpui_kit::StyleRefinement::default();
        if quiet {
            label_style.text.color = Some(muted);
        }
        // For the folded project's summary: what is going on in this row.
        let urgent = if missing || remote {
            None
        } else if asking || activity == Some(Activity::Waiting) {
            Some(Urgent::Waiting)
        } else if activity == Some(Activity::Working) {
            Some(Urgent::Working)
        } else if activity == Some(Activity::Stopped) {
            Some(Urgent::Paused)
        } else {
            None
        };
        let is_sub = project.sub().is_some();
        let can_clone = self.can_clone(project);
        let can_split = !is_sub && !missing && project.session().is_some();
        let provider = self.provider_of(project);
        let other = provider != crate::models::Provider::Claude;
        let has_state = missing || remote || asking || activity.is_some_and(|activity| activity != Activity::Ready);
        // A turn cut off when Pult stopped, being continued: said in the row until the turn starts.
        let cut_off = self.continue_turn.contains_key(project.id());
        let item = SidebarMenuItem::new(project.name().to_string())
            .accessibility_label(format!("{}, {tip}", project.name()))
            .label_style(label_style)
            .active(on)
            .when(has_state || other || cut_off, |item| {
                let id = id.clone();
                item.suffix(move |_, _| -> AnyElement {
                    // A project on GLM or MiniMax says so in its row: which models answer is part of what the row is.
                    let mark = other.then(|| div().text_xs().text_color(muted).child(crate::models::provider_name(provider)));
                    let note = cut_off.then(|| div().text_xs().text_color(muted).child(t("workspace.turn_cut_off")));
                    let icon = if !has_state {
                        div().into_any_element()
                    } else if missing {
                        Icon::new(AssetIcon::TriangleAlert).xsmall().text_color(warning).into_any_element()
                    } else if remote {
                        Icon::new(AssetIcon::Laptop).xsmall().text_color(muted).into_any_element()
                    } else if asking {
                        div().size_2().rounded_full().bg(info).into_any_element()
                    } else {
                        match activity {
                            Some(Activity::Working) => Spinner::new().xsmall().color(muted).into_any_element(),
                            Some(Activity::Waiting) => div().size_2().rounded_full().bg(info).into_any_element(),
                            _ => Icon::new(AssetIcon::Pause).xsmall().text_color(muted).into_any_element(),
                        }
                    };
                    // State icon with a text tooltip: color and shape are not the only signal.
                    let tip = tip.clone();
                    let state = div()
                        .id(SharedString::from(format!("state-{id}")))
                        .flex()
                        .items_center()
                        .child(icon)
                        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx));
                    h_flex().gap_1p5().children(note).children(mark).when(has_state, |row| row.child(state)).into_any_element()
                })
            })
            .context_menu({
                // Right click: the project becomes current and the menu commands apply to it (Apple HIG:
                // a context menu on the object; the same commands are in …, File and ⌘K).
                let (workspace, id) = (workspace.clone(), id.clone());
                let (pause, can_pause) = self.pause_command(project);
                let can_restart = self.can_restart(project);
                let switch = if project.session().is_some() { t("common.change_session") } else { t("workspace.choose_session") };
                let important = self.store.is_important(&id);
                move |menu, window, cx| {
                    let (workspace, id) = (workspace.clone(), id.clone());
                    window.defer(cx, move |window, cx| {
                        let _ = workspace.update(cx, |this, cx| this.select(&id, window, cx));
                    });
                    menu.menu_with_disabled(pause, Box::new(TogglePause), !can_pause)
                        .menu_with_disabled(t("common.restart_session"), Box::new(RestartSession), !can_restart)
                        .menu_with_disabled(switch, Box::new(SwitchSession), missing)
                        .menu_with_check(t("memory.important"), important, Box::new(ToggleImportant))
                        .separator()
                        .menu(t("common.copy_path"), Box::new(CopyPath))
                        .menu_with_disabled(t("common.show_in_finder"), Box::new(RevealInFinder), missing)
                        .separator()
                        .when(can_split, |menu| menu.menu(t("common.split_into_subprojects"), Box::new(SplitProject)))
                        .when(is_sub, |menu| menu.menu(t("common.new_subproject"), Box::new(NewSubproject)))
                        .when(is_sub, |menu| {
                            menu.menu_with_disabled(t("common.clone_subproject"), Box::new(CloneSubproject), !can_clone)
                        })
                        .menu(t("common.rename_in_pult"), Box::new(RenameInPult))
                        .menu_with_disabled(t("common.rename_project"), Box::new(RenameProject), missing)
                        .menu(
                            if is_sub { t("common.remove_subproject") } else { t("common.remove_from_pult") },
                            Box::new(RemoveProject),
                        )
                }
            })
            .on_click(move |_, window, cx| {
                let _ = workspace.update(cx, |this, cx| this.select(&id, window, cx));
            });
        (item, urgent)
    }

    /// The row of a project split into subprojects: its subprojects go under it (the Kit's submenu). Folded,
    /// it shows the most urgent of what is going on inside.
    fn folder_row(&self, folder: &str, kids: &[&Project], cx: &mut Context<Self>) -> (SharedString, SidebarMenuItem) {
        let workspace = cx.entity().downgrade();
        let (muted, info) = (cx.theme().muted_foreground, cx.theme().info);
        let key: SharedString = format!("project-{folder}/").into();
        let (children, states): (Vec<SidebarMenuItem>, Vec<Option<Urgent>>) =
            kids.iter().map(|kid| self.project_row(kid, cx)).unzip();
        let summary = if states.contains(&Some(Urgent::Waiting)) {
            Some(Urgent::Waiting)
        } else if states.contains(&Some(Urgent::Working)) {
            Some(Urgent::Working)
        } else if states.iter().all(|state| *state == Some(Urgent::Paused)) {
            Some(Urgent::Paused)
        } else {
            None
        };
        let stored_open = !self.store.is_collapsed(folder);
        let reveal = self.reveal.as_deref() == Some(folder);
        let inside = self.current().is_some_and(|project| project.sub().is_some() && project.folder() == folder);
        let count = crate::i18n::count(kids.len() as u64, "workspace.count_subprojects");
        let tip: SharedString = match summary {
            Some(Urgent::Waiting) => format!("{count} · {}", t("workspace.waiting_for_you")),
            Some(Urgent::Working) => format!("{count} · {}", t("workspace.working")),
            Some(Urgent::Paused) => format!("{count} · {}", t("workspace.paused")),
            None => count,
        }
        .into();
        // A click on the project goes back to the subproject opened last.
        let target = self
            .last_sub
            .get(folder)
            .filter(|last| kids.iter().any(|kid| kid.id() == last.as_str()))
            .cloned()
            .unwrap_or_else(|| kids[0].id().to_string());
        let path = kids[0].path().to_path_buf();
        let missing = !kids[0].exists();
        // The name in Pult (the folder's unless renamed in Pult); the row's key stays the folder.
        let label = kids[0].label().to_string();
        let item = SidebarMenuItem::new(label.clone())
            .accessibility_label(format!("{label}, {tip}"))
            .active(!stored_open && inside)
            .default_open(stored_open)
            .click_to_open(true)
            .children(children)
            .suffix({
                let (workspace, key, folder, tip) = (workspace.clone(), key.clone(), folder.to_string(), tip.clone());
                move |window, cx| -> AnyElement {
                    // The row keeps "unfolded" in its own state, keyed by the row id (GPUI Kit 0.10,
                    // `SidebarMenuItem::render`); this is that same state. Pult reads it to show the summary
                    // only on a folded project, unfolds the project when one of its subprojects is opened,
                    // and remembers the choice across launches.
                    let state = window.use_keyed_state(gpui_kit::ElementId::from(key.clone()), cx, |_, _| stored_open);
                    let mut open = *state.read(cx);
                    if reveal && !open {
                        state.update(cx, |open, cx| {
                            *open = true;
                            cx.notify();
                        });
                        open = true;
                    }
                    if open != stored_open || reveal {
                        let (workspace, folder) = (workspace.clone(), folder.clone());
                        cx.defer(move |cx| {
                            let _ = workspace.update(cx, |this, cx| this.set_folder_open(&folder, open, cx));
                        });
                    }
                    let Some(summary) = summary.filter(|_| !open) else {
                        return div().into_any_element();
                    };
                    let icon = match summary {
                        Urgent::Working => Spinner::new().xsmall().color(muted).into_any_element(),
                        Urgent::Waiting => div().size_2().rounded_full().bg(info).into_any_element(),
                        Urgent::Paused => Icon::new(AssetIcon::Pause).xsmall().text_color(muted).into_any_element(),
                    };
                    let tip = tip.clone();
                    div()
                        .id(SharedString::from(format!("state-{folder}/")))
                        .flex()
                        .items_center()
                        .child(icon)
                        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                        .into_any_element()
                }
            })
            .context_menu({
                // The commands apply to the whole project, not to the subproject that is open.
                let (workspace, folder) = (workspace.clone(), folder.to_string());
                move |menu, _, _| {
                    let new_sub = {
                        let (workspace, folder) = (workspace.clone(), folder.clone());
                        move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                            let _ = workspace.update(cx, |this, cx| this.open_new_subproject(&folder, window, cx));
                        }
                    };
                    let copy = {
                        let path = path.clone();
                        move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                            cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
                            window.push_notification(t("workspace.path_copied"), cx);
                        }
                    };
                    let show = {
                        let path = path.clone();
                        move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut gpui_kit::App| cx.reveal_path(&path)
                    };
                    let remove = {
                        let (workspace, folder) = (workspace.clone(), folder.clone());
                        move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                            let _ = workspace.update(cx, |this, cx| this.confirm_remove_folder(&folder, window, cx));
                        }
                    };
                    menu.item(PopupMenuItem::new(t("common.new_subproject")).disabled(missing).on_click(new_sub))
                        .separator()
                        .item(PopupMenuItem::new(t("common.copy_path")).on_click(copy))
                        .item(PopupMenuItem::new(t("common.show_in_finder")).disabled(missing).on_click(show))
                        .separator()
                        .item(PopupMenuItem::new(t("common.remove_from_pult")).on_click(remove))
                }
            })
            .on_click(move |_, window, cx| {
                let _ = workspace.update(cx, |this, cx| this.select(&target, window, cx));
            });
        (key, item)
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // Projects go by folder; the subprojects of one folder are next to each other, in their own order.
        let mut items: Vec<(SharedString, SidebarMenuItem)> = Vec::new();
        let mut index = 0;
        while index < self.projects.len() {
            let project = &self.projects[index];
            if project.sub().is_none() {
                items.push((format!("project-{}", project.id()).into(), self.project_row(project, cx).0));
                index += 1;
                continue;
            }
            let folder = project.folder().to_string();
            let kids: Vec<&Project> = self.projects[index..]
                .iter()
                .take_while(|other| other.sub().is_some() && other.folder() == folder)
                .collect();
            index += kids.len();
            items.push(self.folder_row(&folder, &kids, cx));
        }

        let shortcut = |keys: &'static str| {
            move |_: &mut Window, _: &mut gpui_kit::App| {
                Keystroke::parse(keys)
                    .ok()
                    .map(|stroke| Kbd::new(stroke).into_any_element())
                    .unwrap_or_else(|| div().into_any_element())
            }
        };
        let new_project = SidebarMenuItem::new(t("common.new_project"))
            .icon(IconName::Plus)
            // "Ctrl+Shift+N" is too wide for the sidebar: the label would be cut.
            .when(cfg!(target_os = "macos"), |item| item.suffix(shortcut("cmd-n")))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(NewProject), cx));
        let add_folders = SidebarMenuItem::new(t("common.add_folders"))
            .icon(Icon::new(AssetIcon::FolderPlus))
            .when(cfg!(target_os = "macos"), |item| item.suffix(shortcut("cmd-o")))
            .on_click(|_, window, cx| window.dispatch_action(Box::new(AddFolders), cx));
        // "Sort sessions" — only while some session belongs to no project; the count is its badge.
        let waiting = self.waiting_sessions();
        let sort_sessions = (waiting > 0).then(|| {
            SidebarMenuItem::new(t("triage.menu_item"))
                .icon(Icon::new(AssetIcon::Inbox))
                .suffix(move |_: &mut Window, cx: &mut gpui_kit::App| crate::all_sessions::badge(&waiting.to_string(), cx))
                .on_click(|_, window, cx| window.dispatch_action(Box::new(SortSessions), cx))
        });

        Sidebar::new("projects")
            .collapsible(SidebarCollapsible::Offcanvas)
            .collapsed(!self.sidebar_open)
            .child(SidebarSection::Actions(Box::new(
                SidebarMenu::new().gap_0p5().children([new_project, add_folders].into_iter().chain(sort_sessions)),
            )))
            // On first launch the empty Projects group is hidden: the placeholder on the right covers that.
            .when(!items.is_empty(), |this| {
                this.child(SidebarSection::Projects(
                    SidebarGroup::new(t("common.projects")).child(ProjectTree { rows: items, collapsed: false }),
                ))
            })
            .when_some(self.render_update_button(cx), |this, button| this.footer(button))
    }

    /// The button at the bottom of the sidebar while a new version is available or being installed; it opens
    /// the update window. Nothing otherwise.
    fn render_update_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::update::Phase;
        let updater = crate::update::updater(cx)?;
        let state = updater.read(cx);
        let version = state.release.as_ref()?.version.clone();
        let busy = state.busy();
        if !busy && !matches!(state.phase, Phase::Available | Phase::Failed(_)) {
            return None;
        }
        let label = if busy {
            tr!("update.updating_to_version", version = version)
        } else {
            tr!("workspace.update_to_version", version = version)
        };
        Some(
            Button::new("sidebar-update")
                .outline()
                .small()
                .w_full()
                .when(busy, |this| this.loading(true))
                .when(!busy, |this| this.icon(Icon::new(AssetIcon::Download)))
                .label(label)
                .tooltip(tr!("workspace.update_tooltip", current = env!("CARGO_PKG_VERSION")))
                .on_click(|_, window, cx| crate::update::open_dialog(window, cx))
                .into_any_element(),
        )
    }

    /// What to show in place of the terminal, if not the terminal itself.
    fn render_placeholder(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let workspace = cx.entity().downgrade();
        let Some(project) = self.current().cloned() else {
            if self.store.needs_root() {
                return Some(terminal::placeholder(
                    t("workspace.where_are_your_projects"),
                    t("workspace.choose_folder_that_holds"),
                    vec![
                        Button::new("empty-root")
                            .label(t("workspace.choose_folder"))
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(AddFolders), cx)),
                        Button::new("empty-root-sessions")
                            .label(t("sessions_all.menu_item"))
                            .on_click(|_, window, cx| window.dispatch_action(Box::new(AllSessions), cx)),
                    ],
                    cx,
                ));
            }
            return Some(terminal::placeholder(
                t("workspace.no_projects"),
                t("sessions_all.no_projects_text"),
                vec![
                    Button::new("empty-new")
                        .label(t("common.new_project"))
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(NewProject), cx)),
                    Button::new("empty-sessions")
                        .label(t("sessions_all.menu_item"))
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(AllSessions), cx)),
                    Button::new("empty-add")
                        .label(t("common.add_folders"))
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(AddFolders), cx)),
                ],
                cx,
            ));
        };
        let id = project.id().to_string();
        if self.is_moving(&project) {
            return Some(terminal::placeholder_with(
                t("workspace.moving_folder"),
                t("workspace.session_is_paused_while_folder"),
                Vec::new(),
                true,
                cx,
            ));
        }
        if !project.exists() {
            let relocate = {
                let (workspace, id) = (workspace.clone(), id.clone());
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                    let _ = workspace.update(cx, |this, cx| this.relocate(&id, window, cx));
                }
            };
            if project.unplaced() {
                let create = {
                    let (workspace, id) = (workspace.clone(), id.clone());
                    move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                        let _ = workspace.update(cx, |this, cx| this.place_in_root(&id, window, cx));
                    }
                };
                return Some(terminal::placeholder(
                    t("workspace.project_from_another_computer"),
                    tr!("workspace.where_does_it_lie_here", root = display_path(self.store.root()), folder = project.folder()),
                    vec![
                        Button::new("unplaced-create").label(t("workspace.create_in_main_folder")).on_click(create),
                        Button::new("unplaced-locate").label(t("workspace.locate_folder")).on_click(relocate),
                    ],
                    cx,
                ));
            }
            return Some(terminal::placeholder(
                t("workspace.folder_not_found_2"),
                tr!("workspace.path_is_no_longer_there", path = display_path(project.path())),
                vec![
                    Button::new("missing-remove")
                        .label(t("common.remove_from_pult"))
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(RemoveProject), cx)),
                    Button::new("missing-relocate").label(t("workspace.locate_folder")).on_click(relocate),
                ],
                cx,
            ));
        }
        if self.pending_bind.contains_key(&id) {
            return None;
        }
        if self.claude_missing {
            let check = Button::new("claude-check").label(t("common.check_again")).on_click({
                let workspace = workspace.clone();
                move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut gpui_kit::App| {
                    let _ = workspace.update(cx, |this, cx| this.refresh(cx));
                }
            });
            return Some(terminal::placeholder_no_claude(check, cx));
        }
        if let Some((failure, error)) = self.errors.get(&id) {
            let failure = *failure;
            let retry = {
                let (workspace, id) = (workspace.clone(), id.clone());
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                    let _ = workspace.update(cx, |this, cx| {
                        let Some(project) = this.project(&id).cloned() else { return };
                        match failure {
                            Failure::New => this.new_session(&id, window, cx),
                            Failure::Move => this.take_over(&project, cx),
                            Failure::Resume => this.resume(&project, cx),
                        }
                    });
                }
            };
            let title = match failure {
                Failure::New => t("workspace.new_session_didn_t_start"),
                Failure::Move => t("workspace.couldn_t_move_session"),
                Failure::Resume => t("workspace.couldn_t_start_session"),
            };
            let mut buttons = Vec::new();
            if failure == Failure::New {
                let (workspace, id) = (workspace.clone(), id.clone());
                buttons.push(Button::new("error-choose").label(t("workspace.choose_existing")).on_click(
                    move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut gpui_kit::App| {
                        let _ = workspace.update(cx, |this, cx| {
                            this.errors.remove(&id);
                            this.start_switch(&id, cx);
                        });
                    },
                ));
            }
            buttons.push(Button::new("error-retry").label(t("common.try_again")).on_click(retry));
            return Some(terminal::placeholder(title, error.clone(), buttons, cx));
        }
        let Some(session) = project.session() else {
            let (new_session, choose) = {
                let (workspace, id) = (workspace.clone(), id.clone());
                let workspace2 = workspace.clone();
                let id2 = id.clone();
                (
                    move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                        let _ = workspace.update(cx, |this, cx| this.new_session(&id, window, cx));
                    },
                    move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut gpui_kit::App| {
                        let _ = workspace2.update(cx, |this, cx| this.start_switch(&id2, cx));
                    },
                )
            };
            let starting = self.starting.contains(&id);
            // Pult unpinned the session itself: it is the first of the previous ones, and comes back in one click.
            let dropped = self.dropped.contains(&id).then(|| project.previous().first().map(|old| old.id.clone())).flatten();
            let text = if starting {
                tr!("workspace.starting_new_session_for_name", name = project.name())
            } else if dropped.is_some() {
                t("sessions_all.dropped_text").to_string()
            } else {
                tr!("workspace.name_keeps_one_pinned_claude", name = project.name())
            };
            let all = {
                let (workspace, id) = (workspace.clone(), id.clone());
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                    let _ = workspace.update(cx, |this, cx| this.open_all_sessions(Some(id.clone()), window, cx));
                }
            };
            let buttons = match (starting, dropped) {
                (true, _) => Vec::new(),
                (false, Some(old)) => {
                    let back = {
                        let (workspace, id) = (workspace.clone(), id.clone());
                        move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                            let _ = workspace.update(cx, |this, cx| this.restore(&id, &old, window, cx));
                        }
                    };
                    vec![
                        Button::new("unbound-restore").label(t("sessions_all.restore_previous")).on_click(back),
                        Button::new("unbound-all").label(t("sessions_all.menu_item")).on_click(all),
                        Button::new("unbound-new").label(t("workspace.new_session")).on_click(new_session),
                    ]
                }
                (false, None) => vec![
                    Button::new("unbound-choose").label(t("workspace.choose_existing")).on_click(choose),
                    Button::new("unbound-all").label(t("sessions_all.menu_item")).on_click(all),
                    Button::new("unbound-new").label(t("workspace.new_session")).on_click(new_session),
                ],
            };
            return Some(terminal::placeholder_with(
                if starting { t("workspace.session_is_starting") } else { t("workspace.no_session_chosen_2") },
                text,
                buttons,
                starting,
                cx,
            ));
        };
        if let Some((_, since)) = self.handoff.get(&id) {
            let device = self.remote.get(session).map(|remote| remote.device.clone()).unwrap_or_default();
            let cancel = {
                let (workspace, id) = (workspace.clone(), id.clone());
                move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut gpui_kit::App| {
                    let _ = workspace.update(cx, |this, cx| this.cancel_take_over(&id, cx));
                }
            };
            let remote = self.remote.get(session).cloned().unwrap_or_default();
            let released = remote.released.filter(|released| released.at >= *since);
            let current = match released {
                None => 0,
                Some(released) if sessions::transcript_len(project.path(), session) < released.len => 1,
                Some(_) => 2,
            };
            let text = crate::sync::is_failing().then(|| SharedString::from(t("workspace.can_t_reach_sync_server")));
            return Some(terminal::placeholder_steps(
                tr!("workspace.moving_session_from_device", device = device),
                text,
                self.move_steps(session, &device, current),
                vec![Button::new("moving-cancel").label(t("common.cancel")).on_click(cancel)],
                cx,
            ));
        }
        if let Some(manifest) = self.restoring.get(&id) {
            let device = self.moved_from.get(&id).cloned().unwrap_or_else(|| manifest.device_name.clone());
            return Some(terminal::placeholder_steps(
                tr!("workspace.moving_session_from_device", device = device),
                None,
                self.move_steps(session, &device, 2),
                Vec::new(),
                cx,
            ));
        }
        if let Some((stuck, manifest)) = self.code_stuck.get(&id) {
            let device = manifest.device_name.clone();
            let action = |name: &'static str, label: &'static str, work: fn(&mut Workspace, &str, &mut Context<Workspace>)| {
                let (workspace, id) = (workspace.clone(), id.clone());
                Button::new(name).label(label).on_click(move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut gpui_kit::App| {
                    let _ = workspace.update(cx, |this, cx| work(this, &id, cx));
                })
            };
            let without = action("code-without", t("code.continue_without_code"), Workspace::continue_without_code);
            let (text, buttons): (String, Vec<Button>) = match stuck {
                crate::code::Stuck::Dirty { files, branch } => (
                    tr!(
                        "code.dirty",
                        name = project.name(),
                        files = crate::i18n::count(*files as u64, "code.files"),
                        branch = branch
                    ),
                    vec![action("code-cancel", t("common.cancel"), Workspace::keep_code_there), without],
                ),
                crate::code::Stuck::Big { megabytes } => (
                    tr!("code.big", device = device, size = megabytes),
                    vec![action("code-cancel", t("common.cancel"), Workspace::keep_code_there), without],
                ),
                crate::code::Stuck::NoRepo => (
                    tr!("code.no_repo", name = project.name()),
                    vec![action("code-cancel", t("common.cancel"), Workspace::keep_code_there), without],
                ),
                crate::code::Stuck::Fetch => (
                    t("code.fetch").to_string(),
                    vec![without, action("code-retry", t("common.try_again"), Workspace::retry_code)],
                ),
                crate::code::Stuck::Clone { remote } => (
                    tr!("code.clone", remote = remote),
                    vec![without, action("code-retry", t("common.try_again"), Workspace::retry_code)],
                ),
                crate::code::Stuck::NotArrived => (
                    tr!("code.not_arrived", device = device),
                    vec![without, action("code-retry", t("common.try_again"), Workspace::retry_code)],
                ),
                crate::code::Stuck::Failed(message) => (
                    tr!("code.failed", message = message),
                    vec![without, action("code-retry", t("common.try_again"), Workspace::retry_code)],
                ),
            };
            return Some(terminal::placeholder(tr!("code.not_in_place", device = device), text, buttons, cx));
        }
        if let Some(device) = self.elsewhere(&project) {
            let take = {
                let (workspace, id) = (workspace.clone(), id.clone());
                move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut gpui_kit::App| {
                    let _ = workspace.update(cx, |this, cx| {
                        if let Some(project) = this.project(&id).cloned() {
                            this.take_over(&project, cx);
                        }
                    });
                }
            };
            let silent = self.remote.get(session).filter(|remote| remote.silent(crate::presence::unix_now()));
            let carries = matches!(self.code_rows.get(session), Some(crate::code::Summary::Carried { .. }));
            let (title, text) = if self.presence.released.contains_key(session) {
                let text = if carries { t("code.paused_here_code_went") } else { t("workspace.it_s_paused_here_so") };
                (tr!("workspace.session_continued_on_device", device = device), text.to_string())
            } else if let Some(remote) = silent {
                let minutes = crate::presence::unix_now().saturating_sub(remote.active_at) / 60;
                (
                    tr!("workspace.session_is_open_on_device", device = device),
                    tr!("workspace.device_silent_session_may_run", device = device, ago = crate::i18n::count(minutes.max(1), "journal.minutes_ago")),
                )
            } else {
                (
                    tr!("workspace.session_is_open_on_device", device = device),
                    if crate::code::enabled() { t("code.session_runs_in_one_place") } else { t("workspace.session_runs_in_one_place") }
                        .to_string(),
                )
            };
            return Some(terminal::placeholder(
                title,
                text,
                vec![Button::new("elsewhere-take").label(t("workspace.continue_here")).on_click(take)],
                cx,
            ));
        }
        if self.starting.contains(&id)
            && let Some(device) = self.moved_from.get(&id)
        {
            return Some(terminal::placeholder_steps(
                tr!("workspace.moving_session_from_device", device = device),
                None,
                self.move_steps(session, device, 3),
                Vec::new(),
                cx,
            ));
        }
        if self.starting.contains(&id) || self.to_start.iter().any(|(queued, _)| *queued == id) || self.moving_in_here(&project) {
            return Some(terminal::placeholder_with(
                t("workspace.session_is_starting"),
                tr!("workspace.picking_up_name_where_it", name = project.name()),
                Vec::new(),
                true,
                cx,
            ));
        }
        // The session runs in its terminal: the terminal shows it.
        if self.terminal.read(cx).is_open(&id) {
            return None;
        }
        if let Some(last_line) = self.ended.get(&id) {
            let (resume, new_session) = {
                let (workspace, id) = (workspace.clone(), id.clone());
                let workspace2 = workspace.clone();
                let id2 = id.clone();
                (
                    move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut gpui_kit::App| {
                        let _ = workspace.update(cx, |this, cx| {
                            if let Some(project) = this.project(&id).cloned() {
                                this.resume(&project, cx);
                            }
                        });
                    },
                    move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                        let _ = workspace2.update(cx, |this, cx| this.new_session(&id2, window, cx));
                    },
                )
            };
            let text = match last_line {
                Some(line) => tr!("workspace.session_ended_last_line", line = line),
                None => t("workspace.session_ended_no_line").to_string(),
            };
            return Some(terminal::placeholder(
                t("workspace.session_ended"),
                text,
                vec![
                    Button::new("failed-new").label(t("workspace.new_session")).on_click(new_session),
                    Button::new("failed-retry").label(t("common.try_again")).on_click(resume),
                ],
                cx,
            ));
        }
        match self.agent(session) {
            Some(agent) if agent.is_running() => {
                if self.is_ours(agent) {
                    None
                } else {
                    let switch = {
                        let (workspace, id) = (workspace.clone(), id.clone());
                        move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut gpui_kit::App| {
                            let _ = workspace.update(cx, |this, cx| this.start_switch(&id, cx));
                        }
                    };
                    let take = {
                        let (workspace, id) = (workspace.clone(), id.clone());
                        move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                            let _ = workspace.update(cx, |this, cx| this.confirm_take_from_window(&id, window, cx));
                        }
                    };
                    let retry = {
                        let (workspace, id) = (workspace.clone(), id.clone());
                        move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut gpui_kit::App| {
                            let _ = workspace.update(cx, |this, cx| this.take_from_window(&id, cx));
                        }
                    };
                    Some(self.render_taking(&id, session, take, retry, switch, cx))
                }
            }
            _ => {
                let resume = {
                    let (workspace, id) = (workspace.clone(), id.clone());
                    move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut gpui_kit::App| {
                        let _ = workspace.update(cx, |this, cx| {
                            if let Some(project) = this.project(&id).cloned() {
                                this.resume(&project, cx);
                            }
                        });
                    }
                };
                Some(terminal::placeholder(
                    tr!("workspace.name_is_paused", name = project.name()),
                    t("workspace.claude_is_stopped_and_uses"),
                    vec![Button::new("paused-resume").label(t("workspace.continue")).on_click(resume)],
                    cx,
                ))
            }
        }
    }

    /// The Session section of the right panel.
    /// The project's ideas file: notes and bookmarks in `.pult/` that travel with the sessions (`sync::DOT_PULT`).
    fn ideas_path(project: &Project) -> PathBuf {
        project.path().join(crate::sync::DOT_PULT).join("ideas.md")
    }

    /// "Ideas" in the right panel: open the project's ideas file for a quick look, or create it.
    fn render_ideas(&self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        let (muted, border) = (cx.theme().muted_foreground, cx.theme().border);
        let path = Self::ideas_path(project);
        let exists = path.is_file();
        let workspace = cx.entity().downgrade();
        let id = project.id().to_string();
        let header = h_flex()
            .py_1p5()
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(border)
            .font_medium()
            .child(Icon::new(AssetIcon::Lightbulb).xsmall())
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .child(t("workspace.ideas"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_normal()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_xs()
                            .text_color(muted)
                            .child(".pult/ideas.md"),
                    ),
            );
        let open = move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
            let _ = workspace.update(cx, |this, cx| this.open_ideas(&id, window, cx));
        };
        let body = v_flex()
            .p_2()
            .gap_2()
            .child(div().text_color(muted).child(if exists { t("workspace.ideas_hint") } else { t("workspace.ideas_none") }))
            .child(
                div().child(
                    Button::new("ideas-open")
                        .outline()
                        .small()
                        .label(if exists { t("workspace.ideas_open") } else { t("workspace.ideas_create") })
                        .disabled(!project.exists())
                        .on_click(open),
                ),
            );
        v_flex()
            .border_1()
            .border_color(border)
            .rounded(cx.theme().radius_lg)
            .text_sm()
            .child(header)
            .child(body)
            .into_any_element()
    }

    /// Show the ideas file in a sheet, read-only (Markdown through the Kit's `TextView`). A missing file is created
    /// first with a heading, so "Create" lands in the same view.
    fn open_ideas(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project(id).cloned() else {
            return;
        };
        let path = Self::ideas_path(&project);
        if !path.is_file() {
            let text = tr!("workspace.ideas_template", name = project.name());
            let created = path.parent().map(std::fs::create_dir_all).unwrap_or(Ok(())).and_then(|()| std::fs::write(&path, text));
            if let Err(error) = created {
                window.push_notification(tr!("workspace.ideas_create_failed", error = error), cx);
                return;
            }
            crate::sync::exclude_from_git(project.path());
            cx.notify();
        }
        let text: SharedString = match std::fs::read_to_string(&path) {
            Ok(text) => text.into(),
            Err(error) => {
                window.push_notification(tr!("workspace.ideas_read_failed", error = error), cx);
                return;
            }
        };
        let title: SharedString = tr!("workspace.ideas_title", name = project.name()).into();
        window.open_sheet(cx, move |sheet, _, _| {
            let (reveal, edit) = (path.clone(), path.clone());
            sheet
                .title(title.clone())
                .size(px(560.))
                .child(
                    div().px_1().child(
                        gpui_kit::component::text::TextView::markdown("ideas-view", text.clone()).selectable(true),
                    ),
                )
                .footer(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("ideas-reveal")
                                .ghost()
                                .label(t("common.show_in_finder"))
                                .on_click(move |_, _, cx| cx.reveal_path(&reveal)),
                        )
                        .child(
                            Button::new("ideas-edit")
                                .outline()
                                .label(t("workspace.ideas_edit"))
                                .on_click(move |_, _, cx| cx.open_with_system(&edit)),
                        ),
                )
        });
    }

    /// The "Neighbours" value: how many sessions work next to this one, and on hover a card with each of them —
    /// its state, what it does, the files it changed in the last two hours. The rules the session gets with the same
    /// facts are for the model and are not shown.
    fn render_neighbours(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (success, info) = (theme.success, theme.info);
        let total = self.neighbours.len() as u64;
        let working = self.neighbours.iter().filter(|neighbour| neighbour.state == "working").count() as u64;
        let summary = if working > 0 {
            tr!("workspace.neighbours_summary", sessions = crate::i18n::count(total, "workspace.neighbour_sessions"), working = crate::i18n::count(working, "workspace.neighbours_working"))
        } else {
            crate::i18n::count(total, "workspace.neighbour_sessions")
        };
        let neighbours = self.neighbours.clone();
        gpui_kit::component::hover_card::HoverCard::new("session-neighbours")
            .anchor(gpui_kit::Anchor::TopLeft)
            .trigger(div().id("session-neighbours-trigger").child(SharedString::from(summary)))
            .content(move |_, _, cx| {
                let theme = cx.theme();
                let muted = theme.muted_foreground;
                v_flex().w_72().gap_2().text_sm().children(neighbours.iter().map(|neighbour| {
                    let dot = match neighbour.state {
                        "working" => success,
                        "waiting" => info,
                        _ => muted,
                    };
                    v_flex()
                        .gap_0p5()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .child(div().flex_none().size_2().rounded_full().bg(dot))
                                .child(div().min_w_0().truncate().font_medium().child(SharedString::from(neighbour.name.clone())))
                                .child(div().flex_none().text_xs().text_color(muted).child(neighbour.state_word())),
                        )
                        .when(!neighbour.about.is_empty(), |this| {
                            this.child(div().pl_3p5().text_xs().text_color(muted).child(SharedString::from(neighbour.about.clone())))
                        })
                        .when(!neighbour.files.is_empty(), |this| {
                            this.child(
                                div()
                                    .pl_3p5()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(SharedString::from(tr!("journal.edited_in_two_hours", files = neighbour.files.join(", ")))),
                            )
                        })
                }))
            })
            .into_any_element()
    }

    fn render_session(&self, project: &Project, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let workspace = cx.entity().downgrade();
        let id = project.id().to_string();
        let activity = self.activity(project);
        let switching = self.switching.contains(&id);

        let remote = self.elsewhere(project).is_some();
        let state = activity.map(|activity| match activity {
            _ if remote => (t("workspace.on_another_computer_2"), muted),
            Activity::Working if self.handoff.contains_key(&id) => (t("workspace.moving"), muted),
            Activity::Working if self.starting.contains(&id) => (t("workspace.starting"), muted),
            Activity::Working => (t("workspace.working_2"), theme.success),
            Activity::Waiting => (t("workspace.waiting_for_you_2"), theme.info),
            Activity::Ready => (t("workspace.ready_2"), muted),
            Activity::Stopped => (t("workspace.paused_2"), muted),
        });
        // Like an Accordion (small) section header: py 6, px 8, icon gap 4 — aligned with Plugins.
        let header = h_flex()
            .py_1p5()
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(border)
            .font_medium()
            .child(Icon::new(AssetIcon::MessageSquare).xsmall())
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1p5()
                    .child(t("workspace.session"))
                    .when(project.session().is_some() && project.exists() && !switching, |this| {
                        this.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_normal()
                                .font_family(theme.mono_font_family.clone())
                                .text_xs()
                                .text_color(muted)
                                .child(project.session_name()),
                        )
                    }),
            )
            .when_some(state.filter(|_| project.session().is_some() && !switching), |this, (label, color)| {
                this.child(
                    h_flex()
                        .gap_1p5()
                        .text_xs()
                        .font_normal()
                        .text_color(muted)
                        .child(div().size_2().rounded_full().bg(color))
                        .child(label),
                )
            });

        let body: AnyElement = if !project.exists() {
            let relocate = {
                let (workspace, id) = (workspace.clone(), id.clone());
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                    let _ = workspace.update(cx, |this, cx| this.relocate(&id, window, cx));
                }
            };
            let unplaced = project.unplaced();
            v_flex()
                .p_2()
                .gap_2()
                .child(if unplaced { t("workspace.project_from_another_computer") } else { t("workspace.folder_not_found_2") })
                .child(
                    div()
                        .text_color(muted)
                        .child(if unplaced { t("workspace.say_where_project_lies") } else { t("workspace.session_is_saved_locate_project") }),
                )
                .child(
                    div().child(
                        Button::new("session-relocate").outline().small().label(t("workspace.locate_folder")).on_click(relocate),
                    ),
                )
                .into_any_element()
        } else if let (Some(session), false) = (project.session(), switching) {
            self.render_bound(project, session, activity, cx)
        } else {
            self.render_pick(project, switching, cx)
        };

        v_flex()
            .border_1()
            .border_color(border)
            .rounded(cx.theme().radius_lg)
            .text_sm()
            .child(header)
            .child(body)
            .into_any_element()
    }

    /// The "Models" row of the session panel: the project's choice, Claude, GLM or MiniMax. A running session restarts on
    /// the new one; a paused one (or one on another computer) gets it when it starts here.
    fn render_models_row(&self, project: &Project, paused: bool, remote: bool, starting: bool, cx: &mut Context<Self>) -> AnyElement {
        use crate::models::Provider;
        let muted = cx.theme().muted_foreground;
        let provider = self.provider_of(project);
        const ALL: [Provider; 5] = [Provider::Claude, Provider::Glm, Provider::Minimax, Provider::Deepseek, Provider::Bedrock];
        // A Select (Design Guides: a longer set of choices): a row of four buttons doesn't fit the panel.
        // Bedrock adds its models to the list: wide enough for "Qwen3-Coder-30B-A3B-Instruct (Bedrock)", with a search.
        let group = Select::new(&self.models_select)
            .xsmall()
            .disabled(starting)
            .menu_width(px(300.))
            .menu_max_h(px(360.))
            .search_placeholder(t("models.row_search"));
        let missing = ALL.iter().any(|each| !self.connected(*each) && provider != *each);
        let note: Option<SharedString> = if starting {
            Some(t("models.row_restarting").into())
        } else if remote {
            Some(t("models.row_remote").into())
        } else if paused {
            Some(t("models.row_paused").into())
        } else {
            None
        };
        v_flex()
            .items_start()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .child(group)
                    .when(starting, |this| this.child(Spinner::new().xsmall().color(muted))),
            )
            .when_some(note, |this, note| this.child(div().text_xs().text_color(muted).child(note)))
            .when(missing, |this| {
                this.child(
                    Button::new("session-models-connect")
                        .ghost()
                        .xsmall()
                        .label(t("models.row_connect"))
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenModels), cx)),
                )
            })
            .into_any_element()
    }

    /// Keep the models Select on the current project's provider and its items' availability in step with the keys.
    fn sync_models_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::models::Provider;
        let Some(project) = self.current().cloned() else { return };
        let provider = self.provider_of(&project);
        let available: Vec<bool> =
            [Provider::Claude, Provider::Glm, Provider::Minimax, Provider::Deepseek, Provider::Bedrock]
                .iter()
                .map(|each| self.connected(*each) || *each == provider)
                .collect();
        let bedrock = crate::models::load(&crate::sync::Paths::real()).bedrock;
        let models = if self.connected(Provider::Bedrock) { bedrock.choices() } else { Vec::new() };
        let ids: Vec<String> = models.iter().map(|model| model.id.clone()).collect();
        let target = if provider == Provider::Bedrock { ModelTarget::BedrockModel(bedrock.main_model()) } else { ModelTarget::Provider(provider) };
        let items_changed = self.models_select_for.as_ref().is_none_or(|(_, _, old_available, old_ids)| *old_available != available || *old_ids != ids);
        let want = (project.id().to_string(), target.clone(), available.clone(), ids);
        if self.models_select_for.as_ref() == Some(&want) {
            return;
        }
        self.models_select_for = Some(want);
        self.models_select.update(cx, |state, cx| {
            if items_changed {
                state.set_items(model_choices(&available, &models), window, cx);
            }
            state.set_selected_value(&target, window, cx);
        });
    }

    fn render_bound(&self, project: &Project, session: &str, activity: Option<Activity>, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, border, mono) = (theme.muted_foreground, theme.border, theme.mono_font_family.clone());
        let workspace = cx.entity().downgrade();
        let id = project.id().to_string();
        let agent = self.agent(session);
        // Where the process runs, and its memory: in Pult (its child, permissions go to Pult) or in another terminal.
        let process: String = match agent.filter(|agent| agent.is_running()) {
            Some(agent) => {
                let place = if self.is_ours(agent) { t("workspace.process_in_pult") } else { t("workspace.process_elsewhere") };
                // Through which program: said only while Fuck Claude is on or the session still runs through it.
                let fuck = agent.engine.as_deref() == Some("fclaude");
                let bedrock = self.provider_of(project) == crate::models::Provider::Bedrock && !self.bedrock_pult;
                let through_fclaude = engine_for(self.fclaude_engine, self.provider_of(project), self.bedrock_pult) == crate::fclaude::Engine::Fclaude;
                let place = match (self.runs_the_way_it_should(agent, project), through_fclaude) {
                    // Fuck Claude is on, but it doesn't speak to Bedrock: the session runs through Claude Code.
                    (true, false) if bedrock && self.fclaude_engine == crate::fclaude::Engine::Fclaude => {
                        format!("{} · {place} · {}", t("fclaude.claude_code"), t("models.br_no_fclaude"))
                    }
                    (true, true) => format!("{} · {place}", t("fclaude.name")),
                    (true, false) => place.to_string(),
                    // Started before the switch: restarts as soon as its turn is over.
                    _ => {
                        let now = if fuck { t("fclaude.name") } else { t("fclaude.claude_code") };
                        format!("{now} · {}", t("fclaude.after_turn"))
                    }
                };
                match agent.pid.and_then(|pid| self.memory.get(&pid)) {
                    Some(mb) => format!("{place} · {}", tr!("workspace.mb_mb", mb = mb)),
                    None => place,
                }
            }
            None if self.runs_here(&id) => t("workspace.process_in_pult").to_string(),
            None => "—".into(),
        };
        let last = sessions::last_activity(project.path(), session)
            .map(sessions::ago)
            .unwrap_or_else(|| "—".into());
        let row = |label: &'static str, value: AnyElement| {
            h_flex()
                .min_h_6()
                .gap_2()
                .child(div().w_24().flex_none().text_color(muted).child(label))
                .child(div().flex_1().min_w_0().child(value))
        };
        let session_full = session.to_string();
        let paused = activity == Some(Activity::Stopped);
        let remote = self.elsewhere(project).is_some();
        let starting = self.starting.contains(&id) || self.handoff.contains_key(&id);

        let pause = {
            let (workspace, id) = (workspace.clone(), id.clone());
            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                let _ = workspace.update(cx, |this, cx| {
                    if paused {
                        if let Some(project) = this.project(&id).cloned() {
                            this.resume(&project, cx);
                        }
                    } else {
                        this.pause(&id, false, window, cx);
                    }
                });
            }
        };
        let switch = {
            let (workspace, id) = (workspace.clone(), id.clone());
            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut gpui_kit::App| {
                let _ = workspace.update(cx, |this, cx| this.start_switch(&id, cx));
            }
        };

        let previous = project.previous();
        v_flex()
            .child(
                v_flex()
                    .px_2()
                    .py_1p5()
                    .gap_1()
                    .child(row(t("workspace.activity"), div().child(last).into_any_element()))
                    .when_some(
                        agent.filter(|_| activity == Some(Activity::Waiting)).and_then(|agent| agent.waiting_for.clone()),
                        |this, reason| {
                            // Claude Code writes the reason in English; the one it always writes is translated.
                            let text: SharedString = match reason.as_str() {
                                "input needed" => t("workspace.waiting_reason_input").into(),
                                _ => reason.into(),
                            };
                            this.child(row(t("workspace.waiting_row"), div().child(text).into_any_element()))
                        },
                    )
                    .when(project.sub().is_some(), |this| {
                        let change = {
                            let (workspace, id) = (workspace.clone(), id.clone());
                            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                                let _ = workspace.update(cx, |this, cx| this.open_about_dialog(&id, window, cx));
                            }
                        };
                        let about = project.about().to_string();
                        this.child(row(
                            t("workspace.what_it_does_row"),
                            // The text takes the whole width, the button goes under it: the value column is narrow.
                            v_flex()
                                .items_start()
                                .gap_1()
                                .child(if about.is_empty() {
                                    div().min_w_0().text_color(muted).child(t("workspace.not_set"))
                                } else {
                                    div().min_w_0().child(SharedString::from(about))
                                })
                                .child(
                                    Button::new("session-about")
                                        .outline()
                                        .xsmall()
                                        .label(t("workspace.change_about"))
                                        .on_click(change),
                                )
                                .into_any_element(),
                        ))
                    })
                    // Up to three lines: the label stands at the first one, as at "Code".
                    .child(
                        h_flex()
                            .items_start()
                            .min_h_6()
                            .gap_2()
                            .child(div().w_24().flex_none().mt_0p5().text_color(muted).child(t("models.row")))
                            .child(div().flex_1().min_w_0().child(self.render_models_row(project, paused, remote, starting, cx))),
                    )
                    .child(row(t("workspace.process_row"), div().child(process).into_any_element()))
                    .when_some(self.memory_row(&id), |this, text| {
                        this.child(row(t("memory.row"), div().child(SharedString::from(text)).into_any_element()))
                    })
                    // Every start goes without permission prompts (the owner's decision): nothing to switch.
                    .child(row(t("workspace.permissions"), div().child(t("workspace.no_prompts")).into_any_element()))
                    .child({
                        let (main, note, warn): (SharedString, SharedString, bool) =
                            match self.code_rows.get(session).cloned().unwrap_or(crate::code::Summary::None) {
                                crate::code::Summary::NoSync => (t("code.row_not_carried").into(), t("code.row_no_sync").into(), false),
                                crate::code::Summary::Off => (t("code.row_not_carried").into(), t("code.row_off").into(), false),
                                crate::code::Summary::Nogit => (t("code.row_not_carried").into(), t("code.row_nogit").into(), false),
                                crate::code::Summary::Big { megabytes } => {
                                    (t("code.row_not_carried").into(), tr!("code.row_big", size = megabytes).into(), true)
                                }
                                crate::code::Summary::None => (t("code.row_no_snapshot").into(), t("code.row_after_answer").into(), false),
                                crate::code::Summary::Carried { worktree, files, at } => {
                                    let place = match worktree {
                                        Some(name) => tr!("code.row_worktree", name = name),
                                        None => t("code.row_checkout").to_string(),
                                    };
                                    let changes = if files == 0 {
                                        t("code.row_no_changes").to_string()
                                    } else {
                                        crate::i18n::count(files as u64, "code.changed_files")
                                    };
                                    let when = sessions::ago(std::time::UNIX_EPOCH + Duration::from_secs(at));
                                    (format!("{place} · {changes}").into(), tr!("code.row_snapshot", when = when).into(), false)
                                }
                            };
                        let warning = cx.theme().warning;
                        // Two lines: the label stands at the first one.
                        h_flex()
                            .items_start()
                            .min_h_6()
                            .gap_2()
                            .child(div().w_24().flex_none().text_color(muted).child(t("code.row")))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().min_w_0().child(main))
                                    .child(
                                        h_flex()
                                            .items_start()
                                            .gap_1()
                                            .text_xs()
                                            .text_color(if warn { cx.theme().foreground } else { muted })
                                            .when(warn, |this| {
                                                this.child(Icon::new(AssetIcon::TriangleAlert).xsmall().mt_0p5().text_color(warning))
                                            })
                                            .child(div().min_w_0().child(note)),
                                    ),
                            )
                    })
                    // What this subproject's session knows about the others: the count here, who they are on hover.
                    .when(!self.neighbours.is_empty(), |this| {
                        this.child(row(t("workspace.neighbours_row"), self.render_neighbours(cx)))
                    })
                    .child(row(
                        "ID",
                        h_flex()
                            .gap_1()
                            .child(
                                div()
                                    .font_family(mono)
                                    .text_xs()
                                    .child(sessions::short_id(session).to_string()),
                            )
                            .child(
                                Button::new("copy-session-id")
                                    .ghost()
                                    .xsmall()
                                    .icon(Icon::new(AssetIcon::Copy))
                                    .tooltip(t("workspace.copy_session_id"))
                                    .on_click(move |_, window, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(session_full.clone()));
                                        window.push_notification(t("workspace.session_id_copied"), cx);
                                    }),
                            )
                            .into_any_element(),
                    )),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .px_2()
                    .pb_2()
                    .gap_2()
                    .child(
                        Button::new("session-pause")
                            .outline()
                            .small()
                            .icon(Icon::new(if paused { AssetIcon::Play } else { AssetIcon::Pause }))
                            .label(if remote { t("workspace.continue_here") } else if paused { t("workspace.continue") } else { t("workspace.pause") })
                            .disabled(starting)
                            .on_click(pause),
                    )
                    .child(Button::new("session-switch").outline().small().label(t("common.change_session")).on_click(switch)),
            )
            .when(!previous.is_empty(), |this| {
                let toggle = cx.listener(|this, _: &gpui_kit::ClickEvent, _, cx| {
                    this.previous_open = !this.previous_open;
                    cx.notify();
                });
                this.child(
                    v_flex()
                        .border_t_1()
                        .border_color(border)
                        .child(
                            Button::new("previous-toggle")
                                .ghost()
                                .small()
                                .w_full()
                                .rounded_none()
                                .child(
                                    h_flex()
                                        .w_full()
                                        .gap_1()
                                        .child(t("workspace.previous_sessions"))
                                        .child(div().text_color(muted).child(previous.len().to_string()))
                                        .child(div().flex_1())
                                        .child(
                                            Icon::new(if self.previous_open {
                                                IconName::ChevronUp
                                            } else {
                                                IconName::ChevronDown
                                            })
                                            .xsmall()
                                            .text_color(muted),
                                        ),
                                )
                                .on_click(toggle),
                        )
                        .when(self.previous_open, |this| {
                            this.child(v_flex().px_1().pb_1p5().children(previous.iter().map(|previous| {
                                let restore = {
                                    let (workspace, id, session) =
                                        (workspace.clone(), id.clone(), previous.id.clone());
                                    move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                                        let _ = workspace
                                            .update(cx, |this, cx| this.restore(&id, &session, window, cx));
                                    }
                                };
                                h_flex()
                                    .min_h_10()
                                    .px_2()
                                    .gap_2()
                                    .rounded(cx.theme().radius)
                                    .hover(|this| this.bg(cx.theme().accent))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(div().truncate().child(sessions::short_id(&previous.id).to_string()))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .child(tr!("workspace.until_until", until = previous.until)),
                                            ),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!("restore-{}", previous.id)))
                                            .ghost()
                                            .xsmall()
                                            .label(t("workspace.restore"))
                                            .on_click(restore),
                                    )
                            })))
                        }),
                )
            })
            .into_any_element()
    }

    fn render_pick(&self, project: &Project, switching: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, warning, foreground) = (theme.muted_foreground, theme.warning, theme.foreground);
        let workspace = cx.entity().downgrade();
        let id = project.id().to_string();
        let running: HashSet<&str> = self
            .agents
            .iter()
            .filter(|agent| agent.is_running())
            .map(|agent| agent.session_id.as_str())
            .collect();
        let list: Vec<&Transcript> = self
            .transcripts
            .get(&id)
            .map(|list| list.iter().filter(|item| Some(item.id.as_str()) != project.session()).collect())
            .unwrap_or_default();
        let chosen = self.choice.get(&id).cloned();
        let starting = self.starting.contains(&id);
        let has_list = !list.is_empty();

        let new_session = {
            let (workspace, id) = (workspace.clone(), id.clone());
            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                let _ = workspace.update(cx, |this, cx| this.new_session(&id, window, cx));
            }
        };
        let cancel = {
            let (workspace, id) = (workspace.clone(), id.clone());
            move |_: &gpui_kit::ClickEvent, _: &mut Window, cx: &mut gpui_kit::App| {
                let _ = workspace.update(cx, |this, cx| {
                    this.switching.remove(&id);
                    this.choice.remove(&id);
                    cx.notify();
                });
            }
        };
        let bind = {
            let (workspace, id) = (workspace.clone(), id.clone());
            move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                let _ = workspace.update(cx, |this, cx| this.bind_choice(&id, window, cx));
            }
        };

        let new_button = Button::new("session-new")
            .small()
            .w_full()
            .icon(IconName::Plus)
            .label(t("workspace.new_session"))
            .loading(starting)
            .on_click(new_session);
        let new_button = if list.is_empty() { new_button.primary() } else { new_button.outline() };

        v_flex()
            .p_2()
            .gap_3()
            .child(div().text_color(muted).child(if switching {
                t("workspace.current_session_moves_to_previous")
            } else {
                t("workspace.each_project_keeps_one_pinned")
            }))
            .child(new_button)
            .child(
                v_flex()
                    .gap_0p5()
                    .child(h_flex().h_6().text_xs().text_color(muted).child(t("workspace.sessions_in_this_folder")))
                    .when(list.is_empty(), |this| {
                        this.child(div().py_2().text_color(muted).child(t("workspace.no_sessions_in_this_folder")))
                    })
                    .children(list.into_iter().map(|item| {
                        let busy = running.contains(item.id.as_str());
                        let checked = chosen.as_deref() == Some(item.id.as_str());
                        let choose = {
                            let (workspace, id, session) = (workspace.clone(), id.clone(), item.id.clone());
                            move |_: &bool, _: &mut Window, cx: &mut gpui_kit::App| {
                                let _ = workspace.update(cx, |this, cx| {
                                    this.choice.insert(id.clone(), session.clone());
                                    cx.notify();
                                });
                            }
                        };
                        let meta = if busy {
                            t("workspace.open_in_another_window").to_string()
                        } else {
                            format!("{} · {}", sessions::ago(item.modified), sessions::size_label(item.size))
                        };
                        Radio::new(SharedString::from(format!("pick-{}", item.id)))
                            .checked(checked)
                            .disabled(busy)
                            .on_click(choose)
                            .w_full()
                            .py_1()
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .child(div().truncate().child(item.title.clone()))
                                    .child(
                                        // Yellow text is unreadable on a light background: the color goes on the icon, the text stays normal.
                                        h_flex()
                                            .gap_1()
                                            .text_xs()
                                            .text_color(if busy { foreground } else { muted })
                                            .when(busy, |this| {
                                                this.child(Icon::new(AssetIcon::TriangleAlert).xsmall().text_color(warning))
                                            })
                                            .child(meta),
                                    ),
                            )
                    })),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .when(switching, |this| {
                        this.child(Button::new("session-cancel").outline().small().label(t("common.cancel")).on_click(cancel))
                    })
                    .when(has_list, |this| {
                        this.child(
                            Button::new("session-bind")
                                .primary()
                                .small()
                                .label(t("workspace.pin"))
                                .disabled(chosen.is_none())
                                .on_click(bind),
                        )
                    }),
            )
            // Any session of the computer, not only this folder's.
            .child(h_flex().child(Button::new("session-all").ghost().small().label(t("sessions_all.menu_item")).on_click({
                let (workspace, id) = (workspace.clone(), id.clone());
                move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
                    let _ = workspace.update(cx, |this, cx| this.open_all_sessions(Some(id.clone()), window, cx));
                }
            })))
            .into_any_element()
    }

    fn render_info(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(project) = self.current().cloned() else {
            return div().into_any_element();
        };
        let setup = ClaudeSetup::read(project.path());
        let open = |index: usize| self.info_sections.contains(&index);
        let sections = [
            (Icon::new(AssetIcon::Puzzle), t("workspace.plugins"), &setup.plugins, false),
            (Icon::new(AssetIcon::Sparkles), t("workspace.skills"), &setup.skills, false),
            (Icon::new(AssetIcon::ScrollText), t("workspace.rules"), &setup.rules, true),
        ];
        let mut accordion = Accordion::new("claude-setup")
            .h_auto()
            .bordered(true)
            .multiple(true)
            .small()
            .on_toggle_click(cx.listener(|this, open: &[usize], _, cx| {
                this.info_sections = open.to_vec();
                cx.notify();
            }));
        for (index, (icon, title, scoped, mono)) in sections.into_iter().enumerate() {
            accordion = accordion.item(|item| {
                item.icon(icon)
                    .open(open(index))
                    .title(
                        h_flex()
                            .gap_1()
                            .child(title)
                            .child(
                                div()
                                    .font_normal()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(scoped.len().to_string()),
                            ),
                    )
                    .child(render_scoped(scoped, mono, cx))
            });
        }
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(
                h_flex()
                    .h_10()
                    .flex_none()
                    .pl_4()
                    .pr_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .text_sm()
                    .child(div().flex_1().font_medium().child(t("common.connected_to_claude")))
                    .child(
                        Button::new("close-info")
                            .ghost()
                            .small()
                            .icon(IconName::Close)
                            .tooltip(t("workspace.hide_connected_to_claude"))
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(ToggleInfo), cx)
                            }),
                    ),
            )
            .child(
                div()
                    .id("claude-setup-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .p_3()
                            .gap_3()
                            .child(self.render_session(&project, cx))
                            .child(self.render_ideas(&project, cx))
                            .child(self.render_docs(&project, cx))
                            .child(accordion),
                    ),
            )
            .into_any_element()
    }
}

/// Wait for a closed session's process to exit (SIGHUP was sent when its terminal closed). One that is still there
/// after `limit` gets SIGTERM, then SIGKILL: a second process on the same conversation must never start beside it.
fn wait_exit(pid: u32, limit: Duration) {
    let gone = |within: Duration| {
        let deadline = std::time::Instant::now() + within;
        while sessions::alive(pid) {
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        true
    };
    if gone(limit) {
        return;
    }
    let Ok(raw) = libc::pid_t::try_from(pid) else {
        return;
    };
    // SAFETY: a signal to a process Pult started; the pid was checked alive a moment ago.
    unsafe { libc::kill(raw, libc::SIGTERM) };
    if !gone(Duration::from_secs(3)) {
        // SAFETY: as above.
        unsafe { libc::kill(raw, libc::SIGKILL) };
        gone(Duration::from_secs(2));
    }
}

/// The running sessions and the memory of their processes.
fn poll_agents() -> Polled {
    let live = sessions::live_sessions();
    let agents = Some(sessions::agents_from_live(&live));
    let missing = !sessions::installed();
    let memory = agents
        .iter()
        .flatten()
        .filter_map(|agent| agent.pid)
        .filter_map(|pid| Some((pid, sessions::memory_mb(pid)?)))
        .collect();
    (agents, memory, missing, live)
}

/// A complete sentence: ends with a period (move messages sometimes lack one).
fn sentence(text: &str) -> String {
    let text = text.trim_end();
    if text.ends_with(['.', '!', '?', '…']) { text.to_string() } else { format!("{text}.") }
}

/// What failed: it decides what Try again does.
/// What to do once the main folder is chosen on a first launch.
#[derive(Clone, Copy)]
enum AfterRoot {
    AddFolders,
    NewProject,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Failure {
    /// Start the pinned session.
    Resume,
    /// Start a new session.
    New,
    /// Move the session from another computer.
    Move,
}

/// What a state the program reported means for the project. `error` is for the person to look at, as a
/// question or a permission is: the program stopped and says why.
fn activity_of(state: State) -> Activity {
    match state {
        State::Working => Activity::Working,
        State::Blocked | State::Error => Activity::Waiting,
        State::Idle | State::Done => Activity::Ready,
        State::Clear => Activity::Ready,
    }
}

/// Tooltip on a list state icon: for a session on another computer — with that computer's name.
fn remote_tip(state: &str, device: Option<String>) -> SharedString {
    match device {
        Some(device) => tr!("workspace.open_on_device", device = device).into(),
        None => {
            let mut chars = state.chars();
            chars.next().map(|first| first.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default().into()
        }
    }
}

/// Sidebar sections, as in the mockup: actions on top separately,
/// below them the Projects group (items 2 px apart). `Sidebar` takes children of a single type.
#[derive(Clone)]
enum SidebarSection {
    Actions(Box<SidebarMenu>),
    Projects(SidebarGroup<ProjectTree>),
}

/// What a folded project reports about its subprojects, most urgent first.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Urgent {
    Waiting,
    Working,
    Paused,
}

/// The project rows of the sidebar. Like the Kit's `SidebarMenu`, but every row is rendered under an id made
/// of the project's name instead of its position in the list: the Kit keeps "subprojects unfolded" by row id,
/// and with positions that state would jump to a neighbour whenever a project is added or removed.
#[derive(Clone)]
struct ProjectTree {
    rows: Vec<(SharedString, SidebarMenuItem)>,
    collapsed: bool,
}

impl Collapsible for ProjectTree {
    fn collapsed(mut self, collapsed: bool) -> Self {
        self.collapsed = collapsed;
        self
    }

    fn is_collapsed(&self) -> bool {
        self.collapsed
    }
}

impl SidebarItem for ProjectTree {
    fn render(
        self,
        _: impl Into<gpui_kit::ElementId>,
        window: &mut Window,
        cx: &mut gpui_kit::App,
    ) -> impl IntoElement {
        let collapsed = self.collapsed;
        v_flex().gap_0p5().children(
            self.rows
                .into_iter()
                .map(|(key, row)| SidebarItem::render(row.collapsed(collapsed), key, window, cx).into_any_element())
                .collect::<Vec<_>>(),
        )
    }
}

impl Collapsible for SidebarSection {
    fn collapsed(self, collapsed: bool) -> Self {
        match self {
            Self::Actions(menu) => Self::Actions(Box::new(menu.collapsed(collapsed))),
            Self::Projects(group) => Self::Projects(group.collapsed(collapsed)),
        }
    }

    fn is_collapsed(&self) -> bool {
        match self {
            Self::Actions(menu) => menu.is_collapsed(),
            Self::Projects(group) => group.is_collapsed(),
        }
    }
}

impl SidebarItem for SidebarSection {
    fn render(
        self,
        id: impl Into<gpui_kit::ElementId>,
        window: &mut Window,
        cx: &mut gpui_kit::App,
    ) -> impl IntoElement {
        match self {
            Self::Actions(menu) => SidebarItem::render(*menu, id, window, cx).into_any_element(),
            // A gap between sections, like between Sidebar groups (gap_y_3).
            Self::Projects(group) => div()
                .pt_3()
                .child(SidebarItem::render(group, id, window, cx))
                .into_any_element(),
        }
    }
}

/// Two subgroups of a section: In this project and All projects, like sidebar groups.
fn render_scoped(scoped: &Scoped, mono: bool, cx: &Context<Workspace>) -> impl IntoElement {
    let group = |label: &'static str, names: &[String]| {
        v_flex()
            .child(
                h_flex()
                    .h_6()
                    .px_2()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(label),
            )
            .when(names.is_empty(), |this| {
                this.child(
                    h_flex()
                        .h_7()
                        .px_2()
                        .text_color(cx.theme().muted_foreground)
                        .child(t("workspace.none")),
                )
            })
            .children(names.iter().map(|name| {
                h_flex()
                    .h_7()
                    .px_2()
                    .when(mono, |this| {
                        this.font_family(cx.theme().mono_font_family.clone())
                            .text_xs()
                    })
                    .child(div().truncate().child(name.clone()))
            }))
    };
    v_flex()
        .mx(rems(-0.5))
        .child(group(t("workspace.in_this_project"), &scoped.project))
        .child(group(t("workspace.all_projects"), &scoped.global))
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &gpui_kit::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.notices.is_empty() {
            let notices = std::mem::take(&mut self.notices);
            cx.defer_in(window, move |_, window, cx| {
                for notice in notices {
                    window.push_notification(notice, cx);
                }
            });
        }
        self.sync_models_select(window, cx);
        let placeholder = self.render_placeholder(cx);
        // A placeholder is in place of the terminal but focus stayed on it (it isn't on screen) — button commands
        // and keys then go nowhere. Focus the window.
        // Only if focus is on the hidden terminal or on nothing: an open window (dialog) is left alone.
        let stale = self.terminal.read(cx).focus_handle(cx).is_focused(window) || window.focused(cx).is_none();
        if placeholder.is_some() && stale {
            self.focus_handle.focus(window, cx);
        } else if placeholder.is_none() && self.focus_handle.is_focused(window) {
            self.terminal.update(cx, |terminal, cx| terminal.focus(window, cx));
        }
        v_flex()
            .size_full()
            .key_context("Workspace")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::go_back))
            .on_action(cx.listener(Self::go_forward))
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::toggle_info))
            .on_action(cx.listener(Self::toggle_theme))
            .on_action(cx.listener(Self::copy_path))
            .on_action(cx.listener(Self::reveal_in_finder))
            .on_action(cx.listener(Self::clear_terminal))
            .on_action(cx.listener(Self::zoom_in))
            .on_action(cx.listener(Self::zoom_out))
            .on_action(cx.listener(Self::zoom_reset))
            .on_action(cx.listener(Self::new_project))
            .on_action(cx.listener(Self::add_folders))
            .on_action(cx.listener(Self::all_sessions))
            .on_action(cx.listener(Self::sort_sessions_action))
            .on_action(cx.listener(Self::toggle_pause))
            .on_action(cx.listener(Self::toggle_important))
            .on_action(cx.listener(Self::restart_current))
            .on_action(cx.listener(Self::pause_others))
            .on_action(cx.listener(Self::switch_session))
            .on_action(cx.listener(Self::open_palette))
            .on_action(cx.listener(Self::remove_project))
            .on_action(cx.listener(Self::rename_project))
            .on_action(cx.listener(Self::rename_in_pult))
            .on_action(cx.listener(Self::split_current))
            .on_action(cx.listener(Self::new_subproject))
            .on_action(cx.listener(Self::clone_current))
            .on_action(cx.listener(Self::use_claude))
            .on_action(cx.listener(Self::use_glm))
            .on_action(cx.listener(Self::use_minimax))
            .on_action(cx.listener(Self::use_deepseek))
            .on_action(cx.listener(Self::use_bedrock))
            .on_action(cx.listener(Self::open_models))
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_title_bar(cx))
            .child(
                h_flex()
                    .items_stretch()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_sidebar(cx))
                    .child(
                        div().flex_1().min_w_0().h_full().child(
                            h_resizable("main-split")
                                .child(resizable_panel().child(match placeholder {
                                    Some(placeholder) => placeholder,
                                    None => self.terminal.clone().into_any_element(),
                                }))
                                .child(
                                    resizable_panel()
                                        .visible(self.info_open && self.current().is_some())
                                        .size(px(320.))
                                        .size_range(px(260.)..px(480.))
                                        // The width the panel opened with (or was
                                        // dragged to). Without `fixed`, GPUI Kit keeps it still
                                        // only in the first frame, and from the next redraw
                                        // (~1 s) the panel shrinks to 260: the terminal remembers the full
                                        // window width recorded while the panel was hidden.
                                        .fixed()
                                        .child(self.render_info(cx)),
                                ),
                        ),
                    ),
            )
    }
}

/// What the models Select chooses: a provider alone, or a concrete Bedrock model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ModelTarget {
    Provider(crate::models::Provider),
    BedrockModel(String),
}

/// An item in the models Select: its title, and whether it can be chosen here (a key is saved).
#[derive(Clone)]
pub(crate) struct ModelChoice {
    target: ModelTarget,
    title: String,
    available: bool,
}

impl SelectItem for ModelChoice {
    type Value = ModelTarget;

    fn title(&self) -> SharedString {
        self.title.clone().into()
    }

    fn value(&self) -> &Self::Value {
        &self.target
    }

    fn disabled(&self) -> bool {
        !self.available
    }
}

/// The program a project's sessions start through: Fuck Claude when it is on, except for Bedrock, which it doesn't
/// speak to through Claude Code's Bedrock mode — those sessions run through Claude Code.
fn engine_for(engine: crate::fclaude::Engine, provider: crate::models::Provider, bedrock_pult: bool) -> crate::fclaude::Engine {
    // Another maker's model goes through Pult's local address — an ordinary `ANTHROPIC_BASE_URL`, which Fuck Claude
    // speaks; only Claude through Claude Code's Bedrock mode can't go through it.
    let bedrock_mode = provider == crate::models::Provider::Bedrock && !bedrock_pult;
    if bedrock_mode { crate::fclaude::Engine::Claude } else { engine }
}

/// The providers, in the order of Settings → Models.
pub(crate) type ModelChoices = gpui_kit::component::select::SearchableVec<ModelChoice>;

/// The providers, in the order of Settings → Models, then Bedrock's models as "Name (Bedrock)" when it is connected.
fn model_choices(available: &[bool], bedrock: &[crate::models::BedrockModel]) -> ModelChoices {
    ModelChoices::new(model_choice_items(available, bedrock))
}

fn model_choice_items(available: &[bool], bedrock: &[crate::models::BedrockModel]) -> Vec<ModelChoice> {
    use crate::models::Provider;
    let all = [Provider::Claude, Provider::Glm, Provider::Minimax, Provider::Deepseek, Provider::Bedrock];
    // With Bedrock connected its models stand in for the plain "Bedrock" item; without it, "Bedrock" stays, greyed out.
    let mut items: Vec<ModelChoice> = all
        .into_iter()
        .zip(available.iter().copied())
        .filter(|(provider, _)| *provider != Provider::Bedrock || bedrock.is_empty())
        .map(|(provider, available)| ModelChoice { title: crate::models::provider_name(provider).to_string(), target: ModelTarget::Provider(provider), available })
        .collect();
    // Models the account can't use go last, greyed out and saying so.
    let mut bedrock: Vec<&crate::models::BedrockModel> = bedrock.iter().collect();
    bedrock.sort_by_key(|model| model.closed);
    items.extend(bedrock.into_iter().map(|model| ModelChoice {
        title: if model.closed { tr!("models.bedrock_model_closed", name = model.name) } else { tr!("models.bedrock_model", name = model.name) },
        target: ModelTarget::BedrockModel(model.id.clone()),
        available: !model.closed,
    }));
    items
}

#[cfg(test)]
mod model_choice_tests {
    use super::*;

    fn titles(items: Vec<ModelChoice>) -> Vec<(String, bool)> {
        items.iter().map(|item| (item.title().to_string(), !item.disabled())).collect()
    }

    #[test]
    fn bedrocks_models_join_the_list_under_their_own_names() {
        crate::i18n::apply(crate::i18n::LangPref::Ru);
        let bedrock = vec![
            crate::models::BedrockModel { id: "eu.anthropic.claude-sonnet-5".into(), name: "Claude Sonnet 5".into(), legacy: false, other: false, closed: false },
            crate::models::BedrockModel { id: "global.moonshotai.kimi-k3.1".into(), name: "Kimi K3.1".into(), legacy: false, other: true, closed: true },
        ];
        let with = titles(model_choice_items(&[true, false, false, true, true], &bedrock));
        assert_eq!(
            with,
            [
                ("Claude".to_string(), true),
                ("GLM".to_string(), false),
                ("MiniMax".to_string(), false),
                ("DeepSeek".to_string(), true),
                ("Claude Sonnet 5 (Bedrock)".to_string(), true),
                ("Kimi K3.1 (Bedrock) — закрыта в AWS".to_string(), false),
            ],
            "the plain Bedrock item gives way to its models; a closed one is greyed out"
        );
        let without = titles(model_choice_items(&[true, false, false, false, false], &[]));
        assert_eq!(without.last(), Some(&("Bedrock".to_string(), false)), "without a key Bedrock stays, greyed out");
    }
}
