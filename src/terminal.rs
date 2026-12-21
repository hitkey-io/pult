//! Project terminal: a PTY and the `alacritty_terminal` emulator (as in Zed).
//!
//! The project terminal runs Claude Code for its pinned session (`claude attach` or
//! `claude --resume`); Pult decides what to launch, the terminal only shows it. Switching
//! between projects does not interrupt processes. The screen is drawn as `StyledText` lines in the
//! look of an iTerm2 profile; mouse selection, ⌘C / ⌘V, scrollback with the wheel, zoom
//! ⌘+ / ⌘− / ⌘0 and pinch. `/clear`, `/reset`, `/new` are not sent: each project has
//! one pinned session, and `/compact` frees up context.

use std::{
    borrow::Cow,
    cell::Cell as StdCell,
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

use alacritty_terminal::{
    event::{Event as TermEvent, EventListener, WindowSize},
    event_loop::{EventLoop, EventLoopSender, Msg},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    sync::FairMutex,
    term::{Config, Term, TermMode, cell::Flags, color::Colors},
    tty,
    vte::ansi::{Color, NamedColor, Processor},
};
use futures::{StreamExt as _, channel::mpsc};

use crate::i18n::t;
use gpui_kit::component::{
    ActiveTheme as _, StyledExt as _, button::Button, h_flex, v_flex,
};
use gpui_kit::{
    App, Bounds, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable,
    FontStyle, FontWeight, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    ModifiersChangedEvent, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, PinchEvent, Pixels, Render, ScrollEvent,
    AnyElement, SharedString, StrikethroughStyle, Styled as _, StyledText, Task,
    TextRun, TouchPhase, UnderlineStyle, Window, canvas, div, font, prelude::FluentBuilder as _, px,
    rgb,
};

/// Terminal colours and font, as in an iTerm2 profile.
///
/// This is terminal content, not app chrome — the only
/// exception to the "theme tokens only" rule: the terminal looks like iTerm2
/// in any window theme. A cell is measured the way iTerm2 does: glyph width and line height
/// of the font (Monaco 22 → 13.2 × 30). Zoom — ⌘+ / ⌘− / ⌘0 and pinch.
pub(crate) mod profile {
    #[cfg(target_os = "macos")]
    pub fn font_name(_: &gpui_kit::App) -> &'static str {
        "Monaco"
    }

    /// The first installed one: all are as wide as the cell (0.6 of the size). The package brings DejaVu; the archive
    /// takes what the system has, and a proportional font would tear the grid apart.
    #[cfg(not(target_os = "macos"))]
    pub fn font_name(cx: &gpui_kit::App) -> &'static str {
        const FONTS: [&str; 5] = ["DejaVu Sans Mono", "Noto Sans Mono", "Liberation Mono", "Noto Mono", "FreeMono"];
        static FOUND: std::sync::OnceLock<&str> = std::sync::OnceLock::new();
        FOUND.get_or_init(|| {
            let installed = cx.text_system().all_font_names();
            FONTS.into_iter().find(|font| installed.iter().any(|name| name == font)).unwrap_or(FONTS[0])
        })
    }

    pub const FONT_SIZE: f32 = 22.;
    /// Zoom limits, as with iTerm2's ⌘+ / ⌘−.
    pub const MIN_FONT_SIZE: f32 = 9.;
    pub const MAX_FONT_SIZE: f32 = 72.;
    /// Monaco glyph width and line height per 1 pt (CoreText: 13.202 and 29.337 at 22 pt).
    pub const ADVANCE_PER_PT: f32 = 13.202 / 22.;
    pub const LINE_PER_PT: f32 = 29.337 / 22.;
    pub const SIDE_MARGIN: f32 = 5.;
    pub const TOP_BOTTOM_MARGIN: f32 = 2.;
    pub const SCROLLBACK: usize = 10_000;
    /// The terminal's colours: the canvas, the text, the cursor, ANSI 0–15, and the placeholders drawn on the
    /// canvas. Fonts and sizes are the same in every theme.
    pub struct Palette {
        pub background: u32,
        pub foreground: u32,
        pub bold: u32,
        pub cursor: u32,
        pub cursor_text: u32,
        pub selection: u32,
        pub selected_text: u32,
        pub ansi: [u32; 16],
        /// Placeholders on the terminal canvas (no projects, no session chosen, paused).
        pub empty_title: u32,
        pub empty_hint: u32,
        pub empty_button_border: u32,
    }

    /// iTerm2's Default profile.
    pub const DARK: Palette = Palette {
        background: 0x15191F,
        foreground: 0xDCDCDC,
        bold: 0xFFFFFF,
        cursor: 0xFFFFFF,
        cursor_text: 0x000000,
        selection: 0xB3D7FF,
        selected_text: 0x000000,
        ansi: [
            0x14191E, 0xB43C2A, 0x00C200, 0xC7C400, 0x2744C7, 0xC040BE, 0x00C5C7, 0xC7C7C7,
            0x686868, 0xDD7975, 0x58E790, 0xECE100, 0xA7ABF2, 0xE17EE1, 0x60FDFF, 0xFFFFFF,
        ],
        empty_title: 0xFAFAFA,
        empty_hint: 0xA3A3A3,
        empty_button_border: 0x2F2F2F,
    };

    /// macOS Terminal's Basic profile: white canvas, black text, grey cursor, Terminal's ANSI colours.
    pub const LIGHT: Palette = Palette {
        background: 0xFFFFFF,
        foreground: 0x000000,
        bold: 0x000000,
        cursor: 0xA3A3A3,
        cursor_text: 0xFFFFFF,
        selection: 0xB3D7FF,
        selected_text: 0x000000,
        ansi: [
            0x000000, 0x990000, 0x00A600, 0x999900, 0x0000B2, 0xB200B2, 0x00A6B2, 0xBFBFBF,
            0x666666, 0xE50000, 0x00D900, 0xE5E500, 0x0000FF, 0xE500E5, 0x00E5E5, 0xE5E5E5,
        ],
        empty_title: 0x0A0A0A,
        empty_hint: 0x737373,
        empty_button_border: 0xD4D4D4,
    };

    /// Which colours the terminal uses. Saved per computer (`terminal_theme` in `state.json`).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
    #[serde(rename_all = "lowercase")]
    pub enum Theme {
        #[default]
        Dark,
        Light,
    }

    static LIGHT_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// Switch every terminal to `theme`; the next frame draws it.
    pub fn set_theme(theme: Theme) {
        LIGHT_ON.store(theme == Theme::Light, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn theme() -> Theme {
        if LIGHT_ON.load(std::sync::atomic::Ordering::Relaxed) { Theme::Light } else { Theme::Dark }
    }

    pub fn palette() -> &'static Palette {
        match theme() {
            Theme::Dark => &DARK,
            Theme::Light => &LIGHT,
        }
    }
}

/// A link in the terminal text: its address and the cells it covers (may wrap to the next line).
#[derive(Clone, PartialEq)]
struct Link {
    url: String,
    cells: Vec<Point>,
}

/// Link under a cell: first OSC 8 (the program marked the link itself, as Claude Code does),
/// then an address in the text (`http://`, `https://`, `file://`), following long-line wraps.
fn link_at(term: &Term<Listener>, point: Point) -> Option<Link> {
    let grid = term.grid();
    let columns = term.columns();
    if point.line < grid.topmost_line() || point.line > grid.bottommost_line() || point.column.0 >= columns {
        return None;
    }
    if let Some(link) = grid[point.line][point.column].hyperlink() {
        let id = link.id().to_string();
        let same = |at: Point| grid[at.line][at.column].hyperlink().is_some_and(|other| other.id() == id);
        let mut cells = Vec::new();
        for line in (point.line.0 - 2).max(grid.topmost_line().0)..=(point.line.0 + 2).min(grid.bottommost_line().0) {
            for column in 0..columns {
                let at = Point::new(Line(line), Column(column));
                if same(at) {
                    cells.push(at);
                }
            }
        }
        return Some(Link { url: link.uri().to_string(), cells });
    }
    // Logical line: adjacent screen lines joined by wrapping.
    let mut first = point.line;
    while first > grid.topmost_line() && grid[first - 1usize][Column(columns - 1)].flags.contains(Flags::WRAPLINE) {
        first -= 1;
    }
    let mut cells = Vec::new();
    let mut text = String::new();
    let mut line = first;
    loop {
        for column in 0..columns {
            let cell = &grid[line][Column(column)];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            cells.push(Point::new(line, Column(column)));
            text.push(if cell.c == '\0' { ' ' } else { cell.c });
        }
        if line >= grid.bottommost_line() || !grid[line][Column(columns - 1)].flags.contains(Flags::WRAPLINE) {
            break;
        }
        line += 1;
    }
    let chars: Vec<char> = text.chars().collect();
    let index = cells.iter().position(|cell| *cell == point)?;
    let stop = |char: char| char.is_whitespace() || "<>\"'`│|()[]{}«»".contains(char);
    let mut start = index;
    while start > 0 && !stop(chars[start - 1]) {
        start -= 1;
    }
    let mut end = index;
    while end < chars.len() && !stop(chars[end]) {
        end += 1;
    }
    let mut word: String = chars[start..end].iter().collect();
    let offset = ["https://", "http://", "file://"].iter().filter_map(|scheme| word.find(scheme)).min()?;
    let start = start + word[..offset].chars().count();
    word = word[offset..].to_string();
    while word.ends_with(['.', ',', ';', ':', '!', '?']) {
        word.pop();
        end -= 1;
    }
    (start <= index && index < end && word.len() > "https://".len())
        .then(|| Link { url: word, cells: cells[start..end].to_vec() })
}

/// Tells the window that the user changed the font size (so it can be remembered).
pub struct FontSizeChanged(pub f32);

impl EventEmitter<FontSizeChanged> for Terminal {}

/// Pult did not send a command that would replace the pinned session (`/clear` and synonyms).
pub struct ClearBlocked(pub String);

impl EventEmitter<ClearBlocked> for Terminal {}

/// The program in a project terminal reported its state over OSC 7501 (Claude Code does). `None` — it stopped
/// reporting: the terminal's process ended or the terminal was closed.
pub struct ProgramStatus {
    pub id: String,
    pub report: Option<crate::program_status::Report>,
}

impl EventEmitter<ProgramStatus> for Terminal {}

/// A project terminal's process ended by itself (not closed by Pult): its pid, and the last line it left on the
/// screen (what Claude Code said last — often the reason).
pub struct ProcessExited {
    pub id: String,
    pub pid: Option<u32>,
    pub last_line: Option<String>,
}

impl EventEmitter<ProcessExited> for Terminal {}

/// Emulator and PTY events arrive on the reader thread — forward them to the UI through a channel.
#[derive(Clone)]
struct Listener(mpsc::UnboundedSender<TermEvent>);

impl EventListener for Listener {
    fn send_event(&self, event: TermEvent) {
        let _ = self.0.unbounded_send(event);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct GridSize {
    columns: usize,
    lines: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.lines
    }

    fn screen_lines(&self) -> usize {
        self.lines
    }

    fn columns(&self) -> usize {
        self.columns
    }
}

struct Session {
    cwd: PathBuf,
    /// The program, its arguments and extra environment — used to restart the process on Enter after it exits.
    program: PathBuf,
    args: Vec<String>,
    env: Vec<(String, String)>,
    pid: Option<u32>,
    term: Arc<FairMutex<Term<Listener>>>,
    pty: EventLoopSender,
    size: GridSize,
    exited: bool,
    /// When the process was started: a program that has just started is still drawing itself.
    opened: std::time::Instant,
    /// Tells this process's events from those of a later one under the same project key.
    serial: u64,
    _events: Task<()>,
    _status: Task<()>,
}

impl Session {
    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let _ = self.pty.send(Msg::Input(bytes.into()));
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.pty.send(Msg::Shutdown);
    }
}

pub struct Terminal {
    sessions: HashMap<String, Session>,
    /// Closed terminals whose process hasn't exited yet: their output is still read (and dropped), or a program
    /// that keeps writing — Claude Code mid-turn — blocks on a full PTY and never gets to handle its SIGHUP.
    closing: Vec<Session>,
    next_serial: u64,
    /// A project key that changed while its terminal was running (`rekey`): the process still reports
    /// events under the key it was started with.
    aliases: HashMap<String, String>,
    current: Option<String>,
    focus_handle: FocusHandle,
    font_size: f32,
    /// Terminal area bounds from the previous frame — used to compute the grid size.
    bounds: Rc<StdCell<Option<Bounds<Pixels>>>>,
    selecting: bool,
    /// Left button pressed and forwarded to the program (mouse mode): motion and release go to it too.
    /// Keeps the last cell so motion within one cell is not sent.
    reporting: Option<(usize, usize)>,
    /// Link under the pointer while ⌘ is held (as in iTerm2): the address and the cells to underline.
    hovered_link: Option<Link>,
    /// Last pointer position — to find a link when ⌘ is pressed without moving the mouse.
    last_mouse: Option<gpui_kit::Point<Pixels>>,
    scroll_remainder: f32,
    /// Input latency trace (when a `trace-input` file exists in Pult's data folder): when a key was pressed.
    trace_key: Option<std::time::Instant>,
    trace_frame: Option<std::time::Instant>,
}

/// Input latency log: `~/Library/Application Support/pult/trace-input.log`, enabled by a `trace-input`
/// file next to it. For hunting delays.
fn trace(line: &str) {
    use std::io::Write as _;
    static FILE: std::sync::OnceLock<Option<std::sync::Mutex<std::fs::File>>> = std::sync::OnceLock::new();
    let file = FILE.get_or_init(|| {
        let dir = dirs::data_dir()?.join("pult");
        dir.join("trace-input").exists().then(|| {
            std::fs::OpenOptions::new().create(true).append(true).open(dir.join("trace-input.log")).ok().map(std::sync::Mutex::new)
        })?
    });
    if let Some(file) = file
        && let Ok(mut file) = file.lock()
    {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let _ = writeln!(file, "{}.{:03} {line}", now.as_secs(), now.subsec_millis());
    }
}

impl Terminal {
    pub fn new(font_size: Option<f32>, cx: &mut Context<Self>) -> Self {
        Self {
            sessions: HashMap::new(),
            closing: Vec::new(),
            next_serial: 0,
            aliases: HashMap::new(),
            current: None,
            focus_handle: cx.focus_handle().tab_stop(true),
            font_size: font_size
                .unwrap_or(profile::FONT_SIZE)
                .clamp(profile::MIN_FONT_SIZE, profile::MAX_FONT_SIZE),
            bounds: Rc::new(StdCell::new(None)),
            selecting: false,
            reporting: None,
            hovered_link: None,
            last_mouse: None,
            scroll_remainder: 0.,
            trace_key: None,
            trace_frame: None,
        }
    }

    /// Which project is shown; `None` — no terminal (a Pult placeholder takes its place).
    pub fn show(&mut self, id: Option<&str>, cx: &mut Context<Self>) {
        self.current = id.map(str::to_string);
        cx.notify();
    }

    /// Run a program in the project terminal (a Claude Code session: `sessions::launch`); if the same process is
    /// already running, keep it. Returns the process id.
    pub fn run(&mut self, id: &str, cwd: PathBuf, launch: crate::sessions::Launch, cx: &mut Context<Self>) -> Option<u32> {
        if let Some(session) = self.sessions.get(id).filter(|session| !session.exited)
            && session.program == launch.program
            && session.args == launch.args
        {
            return session.pid;
        }
        self.close(id, cx);
        self.spawn(id.to_string(), cwd, launch, cx);
        cx.notify();
        self.pid(id)
    }

    /// Close the project terminal: its process gets SIGHUP (Claude Code finishes writing the transcript and exits).
    /// Until it has exited its output is still read; one still there after 10 s gets SIGKILL.
    pub fn close(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(session) = self.sessions.remove(id) {
            match session.pid.filter(|pid| !session.exited && crate::sessions::alive(*pid)) {
                Some(pid) => {
                    signal(pid, libc::SIGHUP);
                    let serial = session.serial;
                    self.closing.push(session);
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(std::time::Duration::from_secs(10)).await;
                        let _ = this.update(cx, |this, _| {
                            if this.closing.iter().any(|session| session.serial == serial) {
                                signal(pid, libc::SIGKILL);
                            }
                        });
                        cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
                        let _ = this.update(cx, |this, _| this.closing.retain(|session| session.serial != serial));
                    })
                    .detach();
                }
                None => drop(session),
            }
        }
        cx.emit(ProgramStatus { id: id.to_string(), report: None });
    }

    /// The project's key changed (split into subprojects, or merged back): its terminal keeps running.
    pub fn rekey(&mut self, old: &str, new: &str) {
        if old == new {
            return;
        }
        self.aliases.remove(new);
        if let Some(session) = self.sessions.remove(old) {
            self.sessions.insert(new.to_string(), session);
            self.aliases.insert(old.to_string(), new.to_string());
        }
        if self.current.as_deref() == Some(old) {
            self.current = Some(new.to_string());
        }
    }

    pub fn is_open(&self, id: &str) -> bool {
        self.sessions.get(id).is_some_and(|session| !session.exited)
    }

    /// Send a Claude Code command to the project terminal, only if the input line is empty —
    /// so it doesn't mix with what the user is typing. `true` if sent.
    pub fn send_command(&mut self, id: &str, command: &str) -> bool {
        let Some(session) = self.sessions.get(id).filter(|session| !session.exited) else {
            return false;
        };
        if !input_is_empty(&session.term.lock()) {
            return false;
        }
        session.write(format!("{command}\r").into_bytes());
        true
    }

    /// Type text into the input line of the project's program, only if that line is empty; Enter is not pressed
    /// (sent together, Claude Code reads it as part of a paste: a line break, not "send"). `true` if typed.
    pub fn type_text(&mut self, id: &str, text: &str) -> bool {
        let Some(session) = self.sessions.get(id).filter(|session| !session.exited) else {
            return false;
        };
        if !input_is_empty(&session.term.lock()) {
            return false;
        }
        session.write(text.as_bytes().to_vec());
        true
    }

    /// Bytes straight into the project's terminal (checks without clicks: `PULT_DO_FILE`).
    pub fn write_raw(&mut self, id: &str, bytes: Vec<u8>) {
        if let Some(session) = self.sessions.get(id).filter(|session| !session.exited) {
            session.write(bytes);
        }
    }

    /// How long the project's terminal process has been running.
    pub fn age(&self, id: &str) -> Option<std::time::Duration> {
        self.sessions.get(id).filter(|session| !session.exited).map(|session| session.opened.elapsed())
    }

    /// A command Pult typed was not run and is still sitting in the input line: take it out again, so nothing of
    /// Pult's is left in the user's input. `true` if it was there.
    pub fn erase_typed(&mut self, id: &str, command: &str) -> bool {
        let Some(session) = self.sessions.get(id).filter(|session| !session.exited) else {
            return false;
        };
        let count = typed_left(&session.term.lock(), command);
        if count == 0 {
            return false;
        }
        session.write(vec![0x7f; count]);
        true
    }

    /// The project terminal's process — Pult uses it to find a session started right in the terminal.
    pub fn pid(&self, id: &str) -> Option<u32> {
        self.sessions.get(id).filter(|session| !session.exited)?.pid
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
    }

    /// Erase scrollback and the screen; the program redraws itself on ^L.
    pub fn clear_current(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.current_session() {
            {
                let mut term = session.term.lock();
                term.selection = None;
                term.grid_mut().clear_history();
            }
            session.write(&b"\x0c"[..]);
            cx.notify();
        }
    }

    /// ⌘+ / ⌘− — 1 pt step, ⌘0 — the size from the iTerm2 profile.
    pub fn zoom(&mut self, step: f32, cx: &mut Context<Self>) {
        self.set_font_size((self.font_size + step).round(), cx);
    }

    pub fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        self.set_font_size(profile::FONT_SIZE, cx);
    }

    pub fn font_size(&self) -> f32 {
        self.font_size
    }

    pub fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        let size = size.clamp(profile::MIN_FONT_SIZE, profile::MAX_FONT_SIZE);
        if size != self.font_size {
            self.font_size = size;
            cx.emit(FontSizeChanged(size));
            cx.notify();
        }
    }

    fn cell(&self) -> (f32, f32) {
        (
            self.font_size * profile::ADVANCE_PER_PT,
            (self.font_size * profile::LINE_PER_PT).ceil(),
        )
    }

    /// How many columns and rows fit in the terminal area.
    fn grid_size(&self) -> GridSize {
        let (cell_width, line_height) = self.cell();
        let Some(bounds) = self.bounds.get() else {
            return GridSize { columns: 80, lines: 24 };
        };
        let width = f32::from(bounds.size.width) - 2. * profile::SIDE_MARGIN;
        let height = f32::from(bounds.size.height) - 2. * profile::TOP_BOTTOM_MARGIN;
        GridSize {
            columns: ((width / cell_width).floor() as usize).max(2),
            lines: ((height / line_height).floor() as usize).max(1),
        }
    }

    fn window_size(&self, size: GridSize) -> WindowSize {
        let (cell_width, line_height) = self.cell();
        WindowSize {
            num_lines: size.lines as u16,
            num_cols: size.columns as u16,
            cell_width: cell_width.round() as u16,
            cell_height: line_height as u16,
        }
    }

    fn spawn(&mut self, id: String, cwd: PathBuf, launch: crate::sessions::Launch, cx: &mut Context<Self>) {
        let crate::sessions::Launch { program, args, env: extra } = launch;
        self.aliases.remove(&id);
        let size = self.grid_size();
        let (sender, mut events) = mpsc::unbounded();
        let listener = Listener(sender);
        let config = Config {
            scrolling_history: profile::SCROLLBACK,
            ..Config::default()
        };
        let term = Arc::new(FairMutex::new(Term::new(config, &size, listener.clone())));

        // The login environment first: the terminal's own variables win over it.
        let mut env: HashMap<String, String> = extra.iter().cloned().collect();
        env.insert("TERM".to_string(), "xterm-256color".to_string());
        env.insert("COLORTERM".to_string(), "truecolor".to_string());
        if std::env::var_os("LANG").is_none() && !env.contains_key("LANG") {
            // An app launched from Finder has no LANG — without it zsh breaks Cyrillic.
            env.insert("LANG".to_string(), "en_US.UTF-8".to_string());
        }
        let options = tty::Options {
            shell: Some(tty::Shell::new(program.to_string_lossy().into_owned(), args.clone())),
            working_directory: Some(cwd.clone()),
            drain_on_exit: false,
            env,
        };
        let pty = match tty::new(&options, self.window_size(size), 0) {
            Ok(pty) => pty,
            Err(error) => {
                write_note(&term, &tr!("terminal.couldn_t_start_terminal_error", error = error));
                return;
            }
        };
        let pid = Some(pty.child().id());
        // The PTY answers the program's status query and keeps its reports out of the terminal.
        let (status_tx, mut status_rx) = crate::program_status::channel();
        let pty = crate::program_status::StatusPty::new(pty, status_tx);
        let event_loop = match EventLoop::new(term.clone(), listener, pty, false, false) {
            Ok(event_loop) => event_loop,
            Err(error) => {
                write_note(&term, &tr!("terminal.couldn_t_start_terminal_error", error = error));
                return;
            }
        };
        let pty = event_loop.channel();
        event_loop.spawn();

        let session_id = id.clone();
        let status_id = id.clone();
        let serial = self.next_serial;
        self.next_serial += 1;
        let status = cx.spawn(async move |this, cx| {
            while let Some(report) = status_rx.next().await {
                let alive = this
                    .update(cx, |this, cx| this.on_program_status(&status_id, serial, report, cx))
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });
        let events = cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                let alive = this
                    .update(cx, |this, cx| this.on_term_event(&session_id, serial, event, cx))
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });
        self.sessions.insert(
            id,
            Session {
                cwd,
                program,
                args,
                env: extra,
                pid,
                term,
                pty,
                size,
                exited: false,
                opened: std::time::Instant::now(),
                serial,
                _events: events,
                _status: status,
            },
        );
    }

    /// The key a terminal started under `id` has now (it may have changed since — `rekey`).
    fn live_key(&self, id: &str) -> String {
        let mut id = id.to_string();
        for _ in 0..4 {
            match self.aliases.get(&id) {
                Some(next) if !self.sessions.contains_key(&id) => id = next.clone(),
                _ => break,
            }
        }
        id
    }

    /// A program in a project terminal reported its state; the window shows it for that project.
    fn on_program_status(&mut self, id: &str, serial: u64, report: crate::program_status::Report, cx: &mut Context<Self>) {
        let id = self.live_key(id);
        if self.sessions.get(&id).is_none_or(|session| session.serial != serial) {
            return;
        }
        crate::program_status::trace(&format!("{id} {}", report.describe()));
        if self.sessions.contains_key(&id) {
            cx.emit(ProgramStatus { id, report: Some(report) });
        }
    }

    fn on_term_event(&mut self, id: &str, serial: u64, event: TermEvent, cx: &mut Context<Self>) {
        let id = self.live_key(id);
        let id = id.as_str();
        // An event of a closed terminal (or of an earlier process under this key): only its exit matters.
        if self.sessions.get(id).is_none_or(|session| session.serial != serial) {
            if matches!(event, TermEvent::ChildExit(_) | TermEvent::Exit) {
                self.closing.retain(|session| session.serial != serial);
            }
            return;
        }
        let reported_size = self
            .sessions
            .get(id)
            .map(|session| self.window_size(session.size));
        let Some(session) = self.sessions.get_mut(id) else {
            return;
        };
        let mut ended = false;
        match event {
            TermEvent::Wakeup => {
                if let Some(key) = self.trace_key {
                    trace(&format!("  pty output +{} ms", key.elapsed().as_millis()));
                }
            }
            TermEvent::MouseCursorDirty | TermEvent::CursorBlinkingChange => {}
            TermEvent::PtyWrite(text) => session.write(text.into_bytes()),
            TermEvent::ClipboardStore(_, text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text))
            }
            // A program asking to read the clipboard (OSC 52) is never answered: anything printed in the
            // terminal — a file shown with `cat`, a log — could ask, and the clipboard may hold a password.
            // Copying (`ClipboardStore`) still works.
            TermEvent::ClipboardLoad(..) => return,
            TermEvent::TextAreaSizeRequest(format) => {
                if let Some(size) = reported_size {
                    session.write(format(size).into_bytes());
                }
            }
            TermEvent::ColorRequest(index, format) => {
                let color = session.term.lock().colors()[index].unwrap_or_else(|| {
                    let value = default_color(index);
                    alacritty_terminal::vte::ansi::Rgb {
                        r: (value >> 16) as u8,
                        g: (value >> 8) as u8,
                        b: value as u8,
                    }
                });
                session.write(format(color).into_bytes());
            }
            TermEvent::ChildExit(_) | TermEvent::Exit => {
                if !session.exited {
                    session.exited = true;
                    ended = true;
                    let last_line = last_line(&session.term.lock());
                    cx.emit(ProcessExited { id: id.to_string(), pid: session.pid, last_line });
                    write_note(
                        &session.term,
                        t("terminal.disconnected_from_claude_session_press"),
                    );
                }
            }
            TermEvent::Title(_) | TermEvent::ResetTitle | TermEvent::Bell => return,
        }
        // The program is gone: what it last reported no longer says what the session is doing.
        if ended {
            cx.emit(ProgramStatus { id: id.to_string(), report: None });
        }
        if self.current.as_deref() == Some(id) {
            cx.notify();
        }
    }

    fn current_session(&self) -> Option<&Session> {
        self.sessions.get(self.current.as_ref()?)
    }

    /// Fit the grid and PTY to the terminal area at once, on every change (a window resized, a divider
    /// dragged, a panel shown or hidden, zoom) — as iTerm2 does. Holding the size back during a drag
    /// would make the terminal lag behind the window.
    fn sync_size(&mut self) {
        let size = self.grid_size();
        let window_size = self.window_size(size);
        let Some(session) = self.current.as_ref().and_then(|id| self.sessions.get_mut(id)) else {
            return;
        };
        if session.size != size {
            session.size = size;
            session.term.lock().resize(size);
            let _ = session.pty.send(Msg::Resize(window_size));
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let now = std::time::Instant::now();
        trace(&format!("key {:?}", event.keystroke.key));
        self.trace_key = Some(now);
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        let Some(id) = self.current.clone() else {
            return;
        };

        if terminal_command(modifiers) {
            match keystroke.key.as_str() {
                "c" => {
                    let text = self
                        .sessions
                        .get(&id)
                        .and_then(|session| session.term.lock().selection_to_string());
                    if let Some(text) = text.filter(|text| !text.is_empty()) {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        cx.stop_propagation();
                    }
                }
                "v" if self.paste(cx) => cx.stop_propagation(),
                _ => {}
            }
            return;
        }

        if self.sessions.get(&id).is_some_and(|session| session.exited) {
            if keystroke.key == "enter" {
                if let Some(session) = self.sessions.remove(&id) {
                    let cwd = session.cwd.clone();
                    let launch = crate::sessions::Launch {
                        program: session.program.clone(),
                        args: session.args.clone(),
                        env: session.env.clone(),
                    };
                    drop(session);
                    cx.emit(ProgramStatus { id: id.clone(), report: None });
                    self.spawn(id, cwd, launch, cx);
                    cx.notify();
                }
                cx.stop_propagation();
            }
            return;
        }

        let Some(session) = self.sessions.get(&id) else {
            return;
        };
        if keystroke.key == "enter" && !modifiers.shift && !modifiers.alt && !modifiers.control
            && let Some(command) = session_switch_command(&session.term.lock())
        {
            cx.emit(ClearBlocked(command));
            cx.stop_propagation();
            return;
        }
        let mode = *session.term.lock().mode();
        let Some(bytes) = key_bytes(event, mode) else {
            return;
        };
        session.write(bytes);
        self.after_input(&id, cx);
        cx.stop_propagation();
    }

    /// A key that GPUI intercepts with a binding (Tab) — straight to the program in the terminal.
    fn send_key(&mut self, bytes: &'static [u8], cx: &mut Context<Self>) {
        let Some(id) = self.current.clone() else {
            return;
        };
        if let Some(session) = self.sessions.get(&id).filter(|session| !session.exited) {
            session.write(bytes);
            self.after_input(&id, cx);
        }
    }

    /// Input scrolls back to the bottom and clears the selection — as in iTerm2.
    fn after_input(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(session) = self.sessions.get(id) {
            let mut term = session.term.lock();
            term.selection = None;
            term.scroll_display(Scroll::Bottom);
        }
        cx.notify();
    }

    /// Grid cell under the pointer.
    fn point_at(&self, position: gpui_kit::Point<Pixels>, display_offset: usize) -> (Point, Side) {
        let (cell_width, line_height) = self.cell();
        let origin = self.bounds.get().map(|bounds| bounds.origin).unwrap_or_default();
        let size = self.grid_size();
        let x = (f32::from(position.x) - f32::from(origin.x) - profile::SIDE_MARGIN).max(0.);
        let y = (f32::from(position.y) - f32::from(origin.y) - profile::TOP_BOTTOM_MARGIN).max(0.);
        let column = ((x / cell_width) as usize).min(size.columns - 1);
        let row = ((y / line_height) as usize).min(size.lines - 1);
        let side = if x % cell_width > cell_width / 2. {
            Side::Right
        } else {
            Side::Left
        };
        (
            Point::new(Line(row as i32 - display_offset as i32), Column(column)),
            side,
        )
    }

    /// Screen cell (column, row from 1) under the pointer — for mouse reports to the program.
    fn report_cell(&self, position: gpui_kit::Point<Pixels>, display_offset: usize) -> (usize, usize) {
        let (point, _) = self.point_at(position, display_offset);
        (point.column.0 + 1, (point.line.0 + display_offset as i32).max(0) as usize + 1)
    }

    /// Mouse report in the format the program enabled (SGR or legacy X10).
    fn mouse_report(mode: TermMode, button: usize, (column, row): (usize, usize), release: bool) -> Vec<u8> {
        if mode.contains(TermMode::SGR_MOUSE) {
            format!("\x1b[<{button};{column};{row}{}", if release { 'm' } else { 'M' }).into_bytes()
        } else {
            let encode = |value: usize| (32 + value).min(255) as u8;
            let button = if release { 3 } else { button };
            vec![0x1b, b'[', b'M', encode(button), encode(column), encode(row)]
        }
    }

    fn modifier_bits(modifiers: gpui_kit::Modifiers) -> usize {
        4 * usize::from(modifiers.shift) + 8 * usize::from(modifiers.alt) + 16 * usize::from(modifiers.control)
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus(window, cx);
        // ⌘+click on a link opens it in the browser, as in iTerm2. Such a click is not passed to the program.
        if link_modifier(event.modifiers) {
            self.update_hovered_link(event.position, true, cx);
            if let Some(link) = self.hovered_link.clone() {
                cx.open_url(&link.url);
                return;
            }
        }
        let Some(session) = self.current_session() else {
            return;
        };
        // The program wants the mouse (Claude Code in full-screen mode) — as in iTerm2: the press goes to it,
        // and it does selection and copying itself (with a "copied to clipboard" notice).
        // With ⌥ — the terminal's own selection, as Claude Code hints ("hold ⌥ … for native copy").
        let mode = *session.term.lock().mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !event.modifiers.alt {
            let display_offset = session.term.lock().grid().display_offset();
            let cell = self.report_cell(event.position, display_offset);
            let button = Self::modifier_bits(event.modifiers);
            session.write(Self::mouse_report(mode, button, cell, false));
            if let Some(session) = self.current_session() {
                session.term.lock().selection = None;
            }
            self.reporting = Some(cell);
            cx.notify();
            return;
        }
        let mut term = session.term.lock();
        let (point, side) = self.point_at(event.position, term.grid().display_offset());
        let kind = match event.click_count {
            2 => SelectionType::Semantic,
            3.. => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        term.selection = Some(Selection::new(kind, point, side));
        drop(term);
        self.selecting = true;
        cx.notify();
    }

    /// Find the link under the pointer (only with ⌘ held) and redraw the underline.
    fn update_hovered_link(&mut self, position: gpui_kit::Point<Pixels>, command: bool, cx: &mut Context<Self>) {
        self.last_mouse = Some(position);
        let link = command
            .then(|| {
                let session = self.current_session()?;
                let term = session.term.lock();
                let (point, _) = self.point_at(position, term.grid().display_offset());
                link_at(&term, point)
            })
            .flatten();
        if link != self.hovered_link {
            self.hovered_link = link;
            cx.notify();
        }
    }

    fn on_modifiers_changed(&mut self, event: &ModifiersChangedEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(position) = self.last_mouse {
            self.update_hovered_link(position, link_modifier(event.modifiers), cx);
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.update_hovered_link(event.position, link_modifier(event.modifiers), cx);
        if let Some(last) = self.reporting {
            if event.pressed_button != Some(MouseButton::Left) {
                return;
            }
            let Some(session) = self.current_session() else {
                return;
            };
            let mode = *session.term.lock().mode();
            if !mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) {
                return;
            }
            let display_offset = session.term.lock().grid().display_offset();
            let cell = self.report_cell(event.position, display_offset);
            if cell != last {
                session.write(Self::mouse_report(mode, 32 + Self::modifier_bits(event.modifiers), cell, false));
                self.reporting = Some(cell);
            }
            return;
        }
        if !self.selecting || event.pressed_button != Some(MouseButton::Left) {
            self.selecting = false;
            return;
        }
        let Some(session) = self.current_session() else {
            return;
        };
        let mut term = session.term.lock();
        let (point, side) = self.point_at(event.position, term.grid().display_offset());
        if let Some(selection) = term.selection.as_mut() {
            selection.update(point, side);
        }
        drop(term);
        cx.notify();
    }

    /// As in iTerm2 ("Copy to pasteboard on selection", on by default): once the button is released,
    /// the selection is already on the clipboard. A click without dragging (empty selection) leaves the clipboard alone.
    fn on_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.reporting.take().is_some() {
            if let Some(session) = self.current_session() {
                let mode = *session.term.lock().mode();
                let display_offset = session.term.lock().grid().display_offset();
                let cell = self.report_cell(event.position, display_offset);
                session.write(Self::mouse_report(mode, Self::modifier_bits(event.modifiers), cell, true));
            }
            return;
        }
        if !std::mem::take(&mut self.selecting) {
            return;
        }
        self.copy_selection(cx);
    }

    /// Copy the selected text to the clipboard. `true` if there was something to copy.
    /// Paste text from the clipboard (⌘V and Edit → Paste): with bracketed paste if the program asks for it.
    fn paste(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.current.clone() else {
            return false;
        };
        let text = cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default();
        let Some(session) = self.sessions.get(&id) else {
            return false;
        };
        let bracketed = session.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        let bytes = if bracketed { format!("\x1b[200~{text}\x1b[201~") } else { text };
        session.write(bytes.into_bytes());
        self.after_input(&id, cx);
        true
    }

    /// Files dropped: their paths, shell-escaped and space-separated, as a paste (iTerm2 does
    /// the same). Claude Code turns an image path into an "[Image #1]" attachment.
    fn drop_paths(&mut self, paths: &[std::path::PathBuf], cx: &mut Context<Self>) {
        let Some(id) = self.current.clone() else {
            return;
        };
        let Some(session) = self.sessions.get(&id).filter(|session| !session.exited) else {
            return;
        };
        let text = paths.iter().map(|path| shell_escape(&path.to_string_lossy())).collect::<Vec<_>>().join(" ") + " ";
        let bracketed = session.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        let bytes = if bracketed { format!("\x1b[200~{text}\x1b[201~") } else { text };
        session.write(bytes.into_bytes());
        self.after_input(&id, cx);
    }

    fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self
            .current_session()
            .and_then(|session| session.term.lock().selection_to_string())
            .filter(|text| !text.trim().is_empty());
        match text {
            Some(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                true
            }
            None => false,
        }
    }

    /// The wheel scrolls history; in full-screen programs (vim, less) — via arrow keys, as in iTerm2.
    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let (_, line_height) = self.cell();
        let delta = f32::from(event.delta.pixel_delta(px(line_height)).y) / line_height;
        self.scroll_remainder += delta;
        let lines = self.scroll_remainder.trunc() as i32;
        if lines == 0 {
            return;
        }
        self.scroll_remainder -= lines as f32;
        let Some(session) = self.current_session() else {
            return;
        };
        let mode = *session.term.lock().mode();
        if mode.intersects(TermMode::MOUSE_MODE) {
            // The program wants mouse events (Claude Code, vim with mouse=a): the wheel is buttons 64/65,
            // as iTerm2 sends. Arrows stay with the keyboard: in Claude Code they scroll the input history.
            let display_offset = session.term.lock().grid().display_offset();
            let cell = self.report_cell(event.position, display_offset);
            let button = if lines > 0 { 64 } else { 65 } + Self::modifier_bits(event.modifiers);
            session.write(Self::mouse_report(mode, button, cell, false).repeat(lines.unsigned_abs() as usize));
        } else if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
            let key: &[u8] = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            session.write(key.repeat(lines.unsigned_abs() as usize));
        } else {
            session.term.lock().scroll_display(Scroll::Delta(lines));
        }
        cx.notify();
    }

    /// Trackpad pinch zooms smoothly; the rounded size is remembered when the gesture ends.
    fn on_pinch(&mut self, event: &PinchEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event.phase {
            TouchPhase::Ended | TouchPhase::Cancelled => {
                self.set_font_size(self.font_size.round(), cx);
                cx.emit(FontSizeChanged(self.font_size));
            }
            _ => {
                self.font_size = (self.font_size * (1. + event.delta))
                    .clamp(profile::MIN_FONT_SIZE, profile::MAX_FONT_SIZE);
                cx.notify();
            }
        }
    }
}

/// A path for the shell, as iTerm2 pastes it on drag and drop: special characters escaped with `\`.
fn shell_escape(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for char in path.chars() {
        if char.is_whitespace() || "\\'\"`$&|;<>()[]{}*?!#~^".contains(char) {
            out.push('\\');
        }
        out.push(char);
    }
    out
}

/// The terminal's own copy and paste: ⌘ on macOS, Ctrl+Shift on Linux (Ctrl alone belongs to the program).
fn terminal_command(modifiers: gpui_kit::Modifiers) -> bool {
    if cfg!(target_os = "macos") { modifiers.platform } else { modifiers.platform || (modifiers.control && modifiers.shift && !modifiers.alt) }
}

/// What opens the link under the pointer: ⌘ on macOS, Ctrl on Linux.
fn link_modifier(modifiers: gpui_kit::Modifiers) -> bool {
    if cfg!(target_os = "macos") { modifiers.platform } else { modifiers.control }
}

/// Byte sequence for a key, as iTerm2 sends it (xterm).
fn key_bytes(event: &KeyDownEvent, mode: TermMode) -> Option<Vec<u8>> {
    let keystroke = &event.keystroke;
    let modifiers = keystroke.modifiers;
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    // xterm modifier: 1 + Shift + 2·Option + 4·Control.
    let code = 1
        + u8::from(modifiers.shift)
        + 2 * u8::from(modifiers.alt)
        + 4 * u8::from(modifiers.control);
    let cursor = |letter: char| -> Vec<u8> {
        if code > 1 {
            format!("\x1b[1;{code}{letter}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{letter}").into_bytes()
        } else {
            format!("\x1b[{letter}").into_bytes()
        }
    };
    let tilde = |number: u8| -> Vec<u8> {
        if code > 1 {
            format!("\x1b[{number};{code}~").into_bytes()
        } else {
            format!("\x1b[{number}~").into_bytes()
        }
    };
    let bytes = match keystroke.key.as_str() {
        // Shift+Enter is a new line in Claude Code, as in iTerm2: to a program that enabled the kitty keyboard
        // protocol — CSI 13;<mod>u, otherwise ESC CR (Option+Enter sends that too; Claude Code reads it as a
        // line break). Plain Enter is CR.
        "enter" if code > 1 && mode.contains(TermMode::DISAMBIGUATE_ESC_CODES) => format!("\x1b[13;{code}u").into_bytes(),
        // Ctrl+Enter has no legacy form of its own (it would be a plain CR, a second Enter). Claude Code reads
        // CSI 13;5u as "send the queued message now" whether or not the terminal took its keyboard mode.
        "enter" if modifiers.control => format!("\x1b[13;{code}u").into_bytes(),
        "enter" if modifiers.shift || modifiers.alt => b"\x1b\r".to_vec(),
        "enter" => b"\r".to_vec(),
        "backspace" if modifiers.alt => b"\x1b\x7f".to_vec(),
        "backspace" => b"\x7f".to_vec(),
        "tab" if modifiers.shift => b"\x1b[Z".to_vec(),
        "tab" => b"\t".to_vec(),
        "escape" => b"\x1b".to_vec(),
        "up" => cursor('A'),
        "down" => cursor('B'),
        "right" => cursor('C'),
        "left" => cursor('D'),
        "home" => cursor('H'),
        "end" => cursor('F'),
        "insert" => tilde(2),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "f1" => b"\x1bOP".to_vec(),
        "f2" => b"\x1bOQ".to_vec(),
        "f3" => b"\x1bOR".to_vec(),
        "f4" => b"\x1bOS".to_vec(),
        "f5" => tilde(15),
        "f6" => tilde(17),
        "f7" => tilde(18),
        "f8" => tilde(19),
        "f9" => tilde(20),
        "f10" => tilde(21),
        "f11" => tilde(23),
        "f12" => tilde(24),
        "space" if modifiers.control => vec![0],
        key if modifiers.control && key.chars().count() == 1 => {
            let character = key.chars().next()?.to_ascii_lowercase();
            match character {
                'a'..='z' => vec![character as u8 & 0x1f],
                '[' => vec![0x1b],
                '\\' => vec![0x1c],
                ']' => vec![0x1d],
                '/' | '-' => vec![0x1f],
                _ => return None,
            }
        }
        // Option + a Latin letter or digit is Meta, as iTerm2's "Option key: Esc+": ESC and the key. Claude Code's
        // own shortcuts are Meta ones (Option+P — model, Option+T — thinking, Option+B/F — by word); without this
        // macOS gives "π", "†"… Other keys with Option (dashes, quotes, other layouts) still type their character.
        key if modifiers.alt && !modifiers.platform && key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() => {
            let character = key.as_bytes()[0];
            let character = if modifiers.shift { character.to_ascii_uppercase() } else { character.to_ascii_lowercase() };
            vec![0x1b, character]
        }
        _ => {
            let text = keystroke.key_char.as_ref()?;
            if text.chars().any(char::is_control) {
                return None;
            }
            text.as_bytes().to_vec()
        }
    };
    Some(bytes)
}

/// Text in the Claude Code input line (the line under the cursor without ">" and the frame).
fn input_line(term: &Term<Listener>) -> String {
    let cursor = term.grid().cursor.point;
    let row = &term.grid()[cursor.line];
    let line: String = (0..term.columns()).map(|column| row[Column(column)].c).collect();
    line.trim_matches(|char: char| char.is_whitespace() || char == '│' || char == '\0')
        .trim_start_matches(['>', '❯', '›'])
        .trim()
        .to_string()
}

/// A signal to a process the terminal started.
fn signal(pid: u32, signal: i32) {
    if let Ok(pid) = libc::pid_t::try_from(pid) {
        // SAFETY: a signal to the terminal's own child, checked alive by the caller.
        unsafe { libc::kill(pid, signal) };
    }
}

/// The last line with text on the screen, the cursor's row or above it.
fn last_line(term: &Term<Listener>) -> Option<String> {
    let cursor = term.grid().cursor.point.line.0;
    (0..=cursor.max(0)).rev().find_map(|line| {
        let row = &term.grid()[alacritty_terminal::index::Line(line)];
        let text: String = (0..term.columns()).map(|column| row[Column(column)].c).collect();
        let text = text.trim_matches(|char: char| char.is_whitespace() || char == '│' || char == '\0' || char == '─');
        (!text.is_empty()).then(|| text.to_string())
    })
}

/// The input line is empty: nothing under the cursor, and no text on the line above it either (a command whose
/// Enter became a line break leaves the cursor on an empty second line).
fn input_is_empty(term: &Term<Listener>) -> bool {
    input_line(term).is_empty() && prompt_text_above(term).is_none()
}

/// Text of the input row right above the cursor ("❯ /rename x"), if that row is an input row.
fn prompt_text_above(term: &Term<Listener>) -> Option<String> {
    let cursor = term.grid().cursor.point;
    if cursor.line.0 <= 0 {
        return None;
    }
    let above = cursor.line - 1i32;
    let row = &term.grid()[above];
    let line: String = (0..term.columns()).map(|column| row[Column(column)].c).collect();
    let line = line.trim_matches(|char: char| char.is_whitespace() || char == '│' || char == '\0');
    let text = line.strip_prefix(['>', '❯', '›'])?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// How many Backspaces take `command` out of the input: its length when it is under the cursor, one more when its
/// Enter turned into a line break and the cursor sits on the empty line below it. 0 — it isn't there.
fn typed_left(term: &Term<Listener>, command: &str) -> usize {
    let length = command.chars().count();
    let here = input_line(term);
    if here == command {
        return length;
    }
    if here.is_empty() && prompt_text_above(term).as_deref() == Some(command) {
        return length + 1;
    }
    0
}

/// A command typed in the input line that would start a new session instead of the pinned one.
/// The Claude Code input line is the line under the cursor: "> /clear" (sometimes framed with "│").
fn session_switch_command(term: &Term<Listener>) -> Option<String> {
    let input = input_line(term);
    let command = input.split_whitespace().next()?;
    matches!(command, "/clear" | "/reset" | "/new").then(|| command.to_string())
}

/// A Pult service line written straight to the terminal screen (not to the shell).
fn write_note(term: &Arc<FairMutex<Term<Listener>>>, text: &str) {
    Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
        .advance(&mut *term.lock(), format!("\r\n{text}\r\n").as_bytes());
}

fn default_color(index: usize) -> u32 {
    match index {
        0..=15 => profile::palette().ansi[index],
        16..=231 => {
            let levels = [0x00, 0x5f, 0x87, 0xaf, 0xd7, 0xff];
            let value = index - 16;
            (levels[value / 36] << 16) | (levels[(value / 6) % 6] << 8) | levels[value % 6]
        }
        232..=255 => {
            let level = (8 + 10 * (index - 232)) as u32;
            (level << 16) | (level << 8) | level
        }
        _ if index == NamedColor::Background as usize => profile::palette().background,
        _ if index == NamedColor::Cursor as usize => profile::palette().cursor,
        _ if index == NamedColor::BrightForeground as usize => profile::palette().bold,
        _ => profile::palette().foreground,
    }
}

/// Cell color: first what the program set (OSC 4), then the iTerm2 profile.
fn resolve(color: Color, colors: &Colors, bold: bool) -> u32 {
    let index = match color {
        Color::Spec(rgb) => return (u32::from(rgb.r) << 16) | (u32::from(rgb.g) << 8) | u32::from(rgb.b),
        Color::Indexed(index) => usize::from(index),
        Color::Named(named) => {
            let index = named as usize;
            match named {
                // "Use Bright Bold" in the profile: bold text in normal colors is drawn bright.
                _ if bold && index < 8 => index + 8,
                NamedColor::Foreground if bold => NamedColor::BrightForeground as usize,
                NamedColor::DimForeground => NamedColor::Foreground as usize,
                _ if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize)
                    .contains(&index) =>
                {
                    index - NamedColor::DimBlack as usize
                }
                _ => index,
            }
        }
    };
    colors[index]
        .map(|rgb| (u32::from(rgb.r) << 16) | (u32::from(rgb.g) << 8) | u32::from(rgb.b))
        .unwrap_or_else(|| default_color(index))
}

fn dim(color: u32) -> u32 {
    let channel = |shift: u32| (((color >> shift) & 0xff) * 2 / 3) << shift;
    channel(16) | channel(8) | channel(0)
}

#[derive(Clone, Copy, PartialEq)]
struct CellStyle {
    fg: u32,
    bg: Option<u32>,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

impl Focusable for Terminal {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Terminal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = std::time::Instant::now();
        if let Some(key) = self.trace_key {
            let gap = self.trace_frame.map(|frame| now.duration_since(frame).as_millis()).unwrap_or(0);
            trace(&format!("  render +{} ms (previous frame {} ms ago)", key.elapsed().as_millis(), gap));
        }
        self.trace_frame = Some(now);
        self.sync_size();
        let focused = self.focus_handle.is_focused(window);
        let (cell_width, line_height) = self.cell();
        let font_size = self.font_size;
        let base_font = font(profile::font_name(cx));

        // Screen lines: text + style runs, and the cursor for the unfocused outline.
        let mut rows: Vec<(String, Vec<TextRun>)> = Vec::new();
        let mut hollow_cursor = None;
        let hovered_link = self.hovered_link.as_ref();
        let pointer = hovered_link.is_some();
        if let Some(session) = self.current_session() {
            let term = session.term.lock();
            let content = term.renderable_content();
            let selection = content.selection;
            let cursor = content.cursor;
            let show_cursor = content.mode.contains(TermMode::SHOW_CURSOR);
            let display_offset = content.display_offset as i32;
            let colors = content.colors;
            let mut current_line = None;
            let mut runs_style: Vec<CellStyle> = Vec::new();
            let mut run_lengths: Vec<usize> = Vec::new();
            let mut text = String::new();
            let flush = |text: &mut String,
                             styles: &mut Vec<CellStyle>,
                             lengths: &mut Vec<usize>,
                             rows: &mut Vec<(String, Vec<TextRun>)>| {
                let runs = styles
                    .drain(..)
                    .zip(lengths.drain(..))
                    .map(|(style, len)| TextRun {
                        len,
                        font: gpui_kit::Font {
                            weight: if style.bold { FontWeight::BOLD } else { FontWeight::NORMAL },
                            style: if style.italic { FontStyle::Italic } else { FontStyle::Normal },
                            ..base_font.clone()
                        },
                        color: Hsla::from(rgb(style.fg)),
                        background_color: style.bg.map(|bg| Hsla::from(rgb(bg))),
                        underline: style.underline.then(|| UnderlineStyle {
                            thickness: px(1.),
                            color: Some(Hsla::from(rgb(style.fg))),
                            wavy: false,
                        }),
                        strikethrough: style.strike.then(|| StrikethroughStyle {
                            thickness: px(1.),
                            color: Some(Hsla::from(rgb(style.fg))),
                        }),
                    })
                    .collect();
                rows.push((std::mem::take(text), runs));
            };
            for indexed in content.display_iter {
                if current_line != Some(indexed.point.line) {
                    if current_line.is_some() {
                        flush(&mut text, &mut runs_style, &mut run_lengths, &mut rows);
                    }
                    current_line = Some(indexed.point.line);
                }
                let cell = indexed.cell;
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                let bold = cell.flags.contains(Flags::BOLD);
                let mut fg = resolve(cell.fg, colors, bold);
                let mut bg = match cell.bg {
                    Color::Named(NamedColor::Background) => None,
                    other => Some(resolve(other, colors, false)),
                };
                if cell.flags.contains(Flags::DIM) {
                    fg = dim(fg);
                }
                if cell.flags.contains(Flags::INVERSE) {
                    let back = bg.unwrap_or(profile::palette().background);
                    bg = Some(fg);
                    fg = back;
                }
                if cell.flags.contains(Flags::HIDDEN) {
                    fg = bg.unwrap_or(profile::palette().background);
                }
                let point = indexed.point;
                let in_link = hovered_link.is_some_and(|link| link.cells.contains(&point));
                if selection.is_some_and(|range| range.contains(point)) {
                    fg = profile::palette().selected_text;
                    bg = Some(profile::palette().selection);
                }
                let at_cursor = show_cursor && point == cursor.point;
                if at_cursor {
                    if focused {
                        fg = profile::palette().cursor_text;
                        bg = Some(profile::palette().cursor);
                    } else {
                        let row = point.line.0 + display_offset;
                        hollow_cursor = Some((point.column.0, row));
                    }
                }
                let style = CellStyle {
                    fg,
                    bg,
                    bold,
                    italic: cell.flags.contains(Flags::ITALIC),
                    underline: cell.flags.intersects(Flags::ALL_UNDERLINES) || in_link,
                    strike: cell.flags.contains(Flags::STRIKEOUT),
                };
                let before = text.len();
                text.push(if cell.c == '\0' { ' ' } else { cell.c });
                if let Some(extra) = cell.zerowidth() {
                    text.extend(extra.iter());
                }
                let len = text.len() - before;
                match runs_style.last() {
                    Some(last) if *last == style => *run_lengths.last_mut().unwrap() += len,
                    _ => {
                        runs_style.push(style);
                        run_lengths.push(len);
                    }
                }
            }
            if current_line.is_some() {
                flush(&mut text, &mut runs_style, &mut run_lengths, &mut rows);
            }
        }

        let bounds = self.bounds.clone();
        let cursor_color = Hsla::from(rgb(profile::palette().cursor));
        div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_action(cx.listener(|this, _: &crate::actions::TerminalTab, _, cx| this.send_key(b"\t", cx)))
            .on_action(cx.listener(|this, _: &crate::actions::TerminalInterrupt, _, cx| this.send_key(b"\x03", cx)))
            .on_action(cx.listener(|this, _: &crate::actions::TerminalCopy, _, cx| {
                this.copy_selection(cx);
            }))
            // Edit → Copy / Paste from the menu.
            .on_action(cx.listener(|this, _: &gpui_kit::component::input::Copy, _, cx| {
                this.copy_selection(cx);
            }))
            .on_action(cx.listener(|this, _: &gpui_kit::component::input::Paste, _, cx| {
                this.paste(cx);
            }))
            .on_action(cx.listener(|this, _: &crate::actions::TerminalBackTab, _, cx| this.send_key(b"\x1b[Z", cx)))
            // Files from Finder: paths into the input line, as in iTerm2 (Claude Code recognizes images in them).
            .on_drop(cx.listener(|this, paths: &gpui_kit::ExternalPaths, window, cx| {
                this.drop_paths(paths.paths(), cx);
                this.focus_handle.focus(window, cx);
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            .when(pointer, |this| this.cursor_pointer())
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_pinch(cx.listener(Self::on_pinch))
            .relative()
            .size_full()
            .overflow_hidden()
            .px(px(profile::SIDE_MARGIN))
            .py(px(profile::TOP_BOTTOM_MARGIN))
            .bg(Hsla::from(rgb(profile::palette().background)))
            .text_color(Hsla::from(rgb(profile::palette().foreground)))
            .font_family(profile::font_name(cx))
            .text_size(px(font_size))
            .line_height(px(line_height))
            .child(
                canvas(
                    move |area, window, _| {
                        if bounds.get() != Some(area) {
                            bounds.set(Some(area));
                            window.refresh();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .children(rows.into_iter().map(move |(text, runs)| {
                div()
                    .h(px(line_height))
                    .whitespace_nowrap()
                    .child(StyledText::new(SharedString::from(text)).with_runs(runs))
            }))
            .when_some(hollow_cursor, |this, (column, row)| {
                this.child(
                    div()
                        .absolute()
                        .left(px(profile::SIDE_MARGIN + column as f32 * cell_width))
                        .top(px(profile::TOP_BOTTOM_MARGIN + row as f32 * line_height))
                        .w(px(cell_width))
                        .h(px(line_height))
                        .border_1()
                        .border_color(cursor_color),
                )
            })
    }
}

/// Placeholder in place of the terminal: a title, an explanation and up to two buttons (the last is the main
/// action). Colors come from the terminal profile: the placeholder sits on its background in any window theme.
pub fn placeholder(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    buttons: Vec<Button>,
    cx: &App,
) -> AnyElement {
    placeholder_with(title, text, buttons, false, cx)
}

/// "Claude Code not found" placeholder: an install link (an external resource — `Link`) and check again.
pub fn placeholder_no_claude(check: Button, cx: &App) -> AnyElement {
    v_flex()
        .id("terminal-placeholder")
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .px_6()
        .bg(Hsla::from(rgb(profile::palette().background)))
        .font_family(cx.theme().font_family.clone())
        .text_size(px(14.))
        .line_height(px(20.))
        .child(div().font_medium().text_color(Hsla::from(rgb(profile::palette().empty_title))).child(t("terminal.claude_code_not_found")))
        .child(
            div()
                .max_w(px(420.))
                .text_center()
                .text_color(Hsla::from(rgb(profile::palette().empty_hint)))
                .child(t("terminal.pult_runs_sessions_through_claude")),
        )
        .child(
            h_flex()
                .gap_3()
                .items_center()
                .child(
                    gpui_kit::component::link::Link::new("claude-install")
                        .href("https://docs.claude.com/en/docs/claude-code/setup")
                        // The theme's link color is unreadable on the dark terminal background — use our own, underline too.
                        .text_color(Hsla::from(rgb(profile::palette().empty_title)))
                        .text_decoration_1()
                        .text_decoration_color(Hsla::from(rgb(profile::palette().empty_hint)))
                        .child(t("terminal.how_to_install")),
                )
                .child(
                    check
                        .outline()
                        .bg(gpui_kit::transparent_black())
                        .border_color(Hsla::from(rgb(profile::palette().empty_button_border)))
                        .text_color(Hsla::from(rgb(profile::palette().empty_title))),
                ),
        )
        .into_any_element()
}

/// Placeholder; `busy` — work in progress (starting, moving): a spinner above the title instead of an ellipsis.
pub fn placeholder_with(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    buttons: Vec<Button>,
    busy: bool,
    cx: &App,
) -> AnyElement {
    v_flex()
        .id("terminal-placeholder")
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .px_6()
        .bg(Hsla::from(rgb(profile::palette().background)))
        .font_family(cx.theme().font_family.clone())
        .text_size(px(14.))
        .line_height(px(20.))
        .when(busy, |this| {
            this.child(gpui_kit::component::spinner::Spinner::new().color(Hsla::from(rgb(profile::palette().empty_hint))))
        })
        .child(
            div()
                .font_medium()
                .text_color(Hsla::from(rgb(profile::palette().empty_title)))
                .child(title.into()),
        )
        .child(
            div()
                .max_w(px(420.))
                .text_center()
                .text_color(Hsla::from(rgb(profile::palette().empty_hint)))
                .child(text.into()),
        )
        .when(!buttons.is_empty(), |this| {
            this.child(h_flex().gap_2().children(buttons.into_iter().map(|button| {
                button
                    .outline()
                    .bg(gpui_kit::transparent_black())
                    .border_color(Hsla::from(rgb(profile::palette().empty_button_border)))
                    .text_color(Hsla::from(rgb(profile::palette().empty_title)))
            })))
        })
        .into_any_element()
}

/// A step of a session move shown in its placeholder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Done,
    Now,
    Wait,
    /// Not needed this time (the label says why).
    Skip,
}

/// Placeholder with the steps of a long operation (a session moving from another computer).
pub fn placeholder_steps(
    title: impl Into<SharedString>,
    text: Option<SharedString>,
    steps: Vec<(SharedString, Step)>,
    buttons: Vec<Button>,
    cx: &App,
) -> AnyElement {
    use gpui_kit::component::Sizable as _;
    let bright = Hsla::from(rgb(profile::palette().empty_title));
    let dim = Hsla::from(rgb(profile::palette().empty_hint));
    v_flex()
        .id("terminal-placeholder")
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .px_6()
        .bg(Hsla::from(rgb(profile::palette().background)))
        .font_family(cx.theme().font_family.clone())
        .text_size(px(14.))
        .line_height(px(20.))
        .child(div().font_medium().text_color(bright).child(title.into()))
        .when_some(text, |this, text| this.child(div().max_w(px(420.)).text_center().text_color(dim).child(text)))
        .child(
            v_flex().max_w(px(420.)).gap_2().children(steps.into_iter().map(|(label, step)| {
                let icon = match step {
                    Step::Done => gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Check).small().text_color(bright).into_any_element(),
                    Step::Now => gpui_kit::component::spinner::Spinner::new().small().color(bright).into_any_element(),
                    Step::Wait => gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Circle).small().text_color(dim).into_any_element(),
                    Step::Skip => gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Minus).small().text_color(dim).into_any_element(),
                };
                let color = if matches!(step, Step::Done | Step::Now) { bright } else { dim };
                h_flex()
                    .items_start()
                    .gap_2()
                    .text_color(color)
                    .child(div().mt_0p5().flex_shrink_0().child(icon))
                    .child(div().min_w_0().child(label))
            })),
        )
        .when(!buttons.is_empty(), |this| {
            this.child(h_flex().gap_2().children(buttons.into_iter().map(|button| {
                button
                    .outline()
                    .bg(gpui_kit::transparent_black())
                    .border_color(Hsla::from(rgb(profile::palette().empty_button_border)))
                    .text_color(bright)
            })))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(source: &'static str, typed: &str) -> KeyDownEvent {
        let mut keystroke = gpui_kit::Keystroke::parse(source).unwrap();
        keystroke.key_char = Some(typed.to_string());
        KeyDownEvent { keystroke, is_held: false, prefer_character_input: false }
    }

    #[test]
    fn option_with_a_letter_is_meta_as_claude_code_expects() {
        // macOS types "π" for Option+P; Claude Code's model picker waits for ESC p.
        assert_eq!(key_bytes(&key("alt-p", "π"), TermMode::empty()), Some(b"\x1bp".to_vec()));
        assert_eq!(key_bytes(&key("alt-shift-p", "∏"), TermMode::empty()), Some(b"\x1bP".to_vec()));
        assert_eq!(key_bytes(&key("alt-t", "†"), TermMode::empty()), Some(b"\x1bt".to_vec()));
        // Option with punctuation still types the character (an en dash here), plain letters are untouched.
        assert_eq!(key_bytes(&key("alt--", "–"), TermMode::empty()), Some("–".as_bytes().to_vec()));
        assert_eq!(key_bytes(&key("p", "p"), TermMode::empty()), Some(b"p".to_vec()));
    }

    #[test]
    fn ctrl_enter_sends_the_queued_message_now() {
        // Plain Enter stays CR, Shift+Enter a line break; Ctrl+Enter must differ from Enter even without the
        // kitty keyboard mode, or Claude Code's "ctrl+enter to send now" does nothing.
        assert_eq!(key_bytes(&key("enter", ""), TermMode::empty()), Some(b"\r".to_vec()));
        assert_eq!(key_bytes(&key("shift-enter", ""), TermMode::empty()), Some(b"\x1b\r".to_vec()));
        assert_eq!(key_bytes(&key("ctrl-enter", ""), TermMode::empty()), Some(b"\x1b[13;5u".to_vec()));
    }

    #[test]
    fn dropped_paths_are_escaped_like_iterm2() {
        assert_eq!(shell_escape("/tmp/Écran partagé (2).png"), "/tmp/Écran\\ partagé\\ \\(2\\).png");
        assert_eq!(shell_escape("/tmp/plain.jpg"), "/tmp/plain.jpg");
        assert_eq!(shell_escape("/tmp/it's & $x"), "/tmp/it\\'s\\ \\&\\ \\$x");
    }

    fn term_with(text: &str, columns: usize) -> Term<Listener> {
        let (sender, _) = mpsc::unbounded();
        let size = GridSize { columns, lines: 4 };
        let mut term = Term::new(Config::default(), &size, Listener(sender));
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(&mut term, text.as_bytes());
        term
    }

    #[test]
    fn a_command_left_in_the_input_is_found() {
        // Under the cursor: as typed.
        let term = term_with("─── name ─\r\n❯ /rename a-b", 40);
        assert!(!input_is_empty(&term));
        assert_eq!(typed_left(&term, "/rename a-b"), 11);
        // Enter became a line break: the cursor is on an empty line under the command.
        let term = term_with("─── name ─\r\n❯ /rename a-b\r\n", 40);
        assert!(!input_is_empty(&term));
        assert_eq!(typed_left(&term, "/rename a-b"), 12);
        // Someone else's text is never erased.
        assert_eq!(typed_left(&term, "/rename other"), 0);
        // An empty input under the frame line.
        let term = term_with("─── name ─\r\n❯ ", 40);
        assert!(input_is_empty(&term));
        assert_eq!(typed_left(&term, "/rename a-b"), 0);
    }

    #[test]
    fn finds_plain_url() {
        let term = term_with("see https://github.com/x/y. ok", 60);
        let link = link_at(&term, Point::new(Line(0), Column(10))).unwrap();
        assert_eq!(link.url, "https://github.com/x/y");
        assert!(link_at(&term, Point::new(Line(0), Column(1))).is_none());
    }

    #[test]
    fn finds_wrapped_url() {
        let term = term_with("go https://example.com/very/long/path", 20);
        let link = link_at(&term, Point::new(Line(1), Column(3))).unwrap();
        assert_eq!(link.url, "https://example.com/very/long/path");
    }

    #[test]
    fn finds_osc8_link() {
        let term = term_with("\x1b]8;;https://claude.ai/x\x1b\\label\x1b]8;;\x1b\\ tail", 40);
        let link = link_at(&term, Point::new(Line(0), Column(2))).unwrap();
        assert_eq!(link.url, "https://claude.ai/x");
        assert_eq!(link.cells.len(), 5);
    }
}
