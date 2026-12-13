//! The window's side of `memory.rs`: every ten seconds it measures the sessions Pult runs, sends idle ones to the
//! background and back, and pauses the largest idle one when the computer is short of memory. The measuring runs off
//! the window's thread; only the decisions and the pause happen on it.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui_kit::component::WindowExt as _;
use gpui_kit::{AppContext as _, Context, Window};

use super::{Activity, Workspace};
use crate::i18n::t;
use crate::memory::{self, Limits, Session, Use};

/// How often the sessions are measured.
pub(crate) const TICK: Duration = Duration::from_secs(10);
/// How often the disk is looked at for cleaning (and the least time between two cleanings).
const CLEAN_EVERY: Duration = Duration::from_secs(10 * 60);
/// Actions remembered for the session panel and Settings.
const LOG_KEPT: usize = 30;

#[derive(Default)]
pub(crate) struct MemoryWatch {
    /// What Pult last set: pid → in the background.
    set: HashMap<u32, bool>,
    /// The last measurement: project key → memory of its session's tree, bytes.
    pub(crate) bytes: HashMap<String, u64>,
    /// Since when the computer has been short of memory.
    short_since: Option<Instant>,
    /// When Pult last paused a session for memory.
    last_pause: Option<Instant>,
    /// A measurement is going on.
    busy: bool,
    /// When the cache folders were last emptied.
    last_clean: Option<Instant>,
    /// The last actions, newest last: (when, text).
    pub(crate) log: Vec<(std::time::SystemTime, String)>,
}

impl MemoryWatch {
    fn note(&mut self, text: String) {
        self.log.push((std::time::SystemTime::now(), text));
        if self.log.len() > LOG_KEPT {
            self.log.remove(0);
        }
    }
}

/// `PULT_MEMORY=dry`: decide and log, change nothing (for watching it on a real computer first).
fn dry() -> bool {
    std::env::var("PULT_MEMORY").is_ok_and(|value| value == "dry")
}

impl Workspace {
    /// How each running session is used now: the open project, a turn going or a decision waiting — busy; marked
    /// important — important; else idle. Only sessions running in Pult's own terminals.
    fn memory_uses(&self) -> Vec<(String, u32, Use)> {
        let open = self.selected.clone();
        self.procs
            .iter()
            .filter(|(_, pid)| crate::sessions::alive(**pid))
            .map(|(id, pid)| {
                let busy = open.as_deref() == Some(id.as_str())
                    || self.project(id).and_then(|project| self.activity(project)).is_some_and(|activity| matches!(activity, Activity::Working | Activity::Waiting));
                let use_ = if busy {
                    Use::Busy
                } else if self.store.is_important(id) {
                    Use::Important
                } else {
                    Use::Idle
                };
                (id.clone(), *pid, use_)
            })
            .collect()
    }

    /// One round: measure off the window's thread, then set priorities and maybe pause one session.
    pub(crate) fn memory_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.memwatch.busy {
            return;
        }
        // Switched off in Settings: whatever Pult sent to the background comes back, and nothing more is done.
        if !crate::memory::enabled() {
            self.memory_release();
            self.memwatch.bytes.clear();
            return;
        }
        self.memwatch.busy = true;
        let uses = self.memory_uses();
        cx.spawn_in(window, async move |this, cx| {
            let measured = cx
                .background_spawn(async move {
                    let sessions: Vec<(String, Vec<u32>, Use, u64)> = uses
                        .into_iter()
                        .map(|(id, pid, use_)| {
                            let pids = memory::tree(pid);
                            let bytes = memory::tree_footprint(&pids);
                            (id, pids, use_, bytes)
                        })
                        .collect();
                    let pressure = crate::sessions::memory_pressure();
                    let free = memory::free_share();
                    (sessions, pressure, free)
                })
                .await;
            let clean = this.update(cx, |this, _| {
                let due = this.memwatch.last_clean.is_none_or(|at| at.elapsed() >= CLEAN_EVERY);
                if due && crate::memory::settings().clean_caches && !dry() {
                    this.memwatch.last_clean = Some(Instant::now());
                    true
                } else {
                    false
                }
            });
            let freed = cx
                .background_spawn(async move {
                    let home = dirs::home_dir()?;
                    if !clean.unwrap_or(false) || memory::disk_free(&home)? >= memory::DISK_LOW {
                        return None;
                    }
                    Some(memory::clean_caches(&home))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.memwatch.busy = false;
                if let Some(bytes) = freed {
                    let text = tr!("memory.cleaned", size = memory::human(bytes));
                    this.memwatch.note(text.clone());
                    window.push_notification(text, cx);
                }
                this.memory_apply(measured, window, cx);
            });
        })
        .detach();
    }

    fn memory_apply(&mut self, (sessions, pressure, free): (Vec<(String, Vec<u32>, Use, u64)>, u32, Option<f64>), window: &mut Window, cx: &mut Context<Self>) {
        let limits = Limits { free_below: crate::memory::free_threshold(), ..Limits::default() };
        let dry = dry();
        self.memwatch.bytes = sessions.iter().map(|(id, _, _, bytes)| (id.clone(), *bytes)).collect();

        // Priorities: idle trees to the background, the rest back.
        let wanted: Vec<(Vec<u32>, bool)> = sessions.iter().map(|(_, pids, use_, _)| (pids.clone(), *use_ == Use::Idle)).collect();
        for (pid, background) in memory::priority_changes(&wanted, &self.memwatch.set) {
            if dry || memory::set_background(pid, background) {
                self.memwatch.set.insert(pid, background);
            } else {
                self.memwatch.set.remove(&pid);
            }
        }
        // Processes that are gone are forgotten.
        let alive: std::collections::HashSet<u32> = sessions.iter().flat_map(|(_, pids, _, _)| pids.iter().copied()).collect();
        self.memwatch.set.retain(|pid, _| alive.contains(pid));

        // Memory: pause the largest idle session when the shortage lasts.
        let short = memory::short_of_memory(pressure, free, &limits);
        if short {
            self.memwatch.short_since.get_or_insert_with(Instant::now);
        } else {
            self.memwatch.short_since = None;
        }
        let plain: Vec<Session> = sessions.iter().map(|(id, _, use_, bytes)| Session { id: id.clone(), use_: *use_, bytes: *bytes }).collect();
        let lasted = self.memwatch.short_since.map(|since| since.elapsed().as_secs());
        let since_pause = self.memwatch.last_pause.map(|at| at.elapsed().as_secs());
        if !crate::memory::settings().pause_when_short {
            return;
        }
        let Some(victim) = memory::to_pause(&plain, lasted, since_pause, &limits).cloned() else {
            return;
        };
        let name = self.project(&victim.id).map(|project| project.name().to_string()).unwrap_or_else(|| victim.id.clone());
        let size = memory::human(victim.bytes);
        self.memwatch.last_pause = Some(Instant::now());
        self.memwatch.short_since = None;
        let text = tr!("memory.paused_for_memory", name = name, size = size);
        self.memwatch.note(text.clone());
        if dry {
            eprintln!("PULT_MEMORY=dry: would pause {} ({size})", victim.id);
            return;
        }
        self.pause(&victim.id, true, window, cx);
        window.push_notification(text, cx);
    }

    /// The "Memory" row of the session panel: how much the session's tree takes and whether it runs in the background.
    pub(crate) fn memory_row(&self, id: &str) -> Option<String> {
        let bytes = *self.memwatch.bytes.get(id)?;
        let pid = self.procs.get(id)?;
        let background = self.memwatch.set.get(pid).copied().unwrap_or(false);
        let priority = if self.store.is_important(id) {
            t("memory.priority_important")
        } else if background {
            t("memory.priority_background")
        } else {
            t("memory.priority_normal")
        };
        Some(format!("{} · {priority}", memory::human(bytes)))
    }

    /// Bring every session Pult sent to the background back (Pult is quitting or the feature is switched off).
    pub(crate) fn memory_release(&mut self) {
        for (pid, background) in self.memwatch.set.drain() {
            if background && !dry() {
                memory::set_background(pid, false);
            }
        }
    }
}
