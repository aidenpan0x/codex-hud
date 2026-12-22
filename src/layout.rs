//! Pure supervisor-side layout state. Times are monotonic milliseconds.
use crate::{metrics::Settings, tmux::Targets};

#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    Bind(u64),
    Unbind,
    Visibility(bool),
    Resize(u64, u16),
    Release(u64),
    Rebuild(u64, u16),
}

pub enum LayoutEvent<'a> {
    Targets(&'a Targets),
    Ready(u64),
    Exited(u64),
    Fault(u64),
    Disable,
    Tick,
}

pub fn height(h: u16, full: bool, manual: Option<u16>) -> u16 {
    // tmux uses whole rows. Round the 8% increase for 3, 5, 8 and 14 rows.
    let auto = match h {
        0..=15 => return 0,
        16..=29 => 3,
        30..=44 => 5,
        45..=59 => 9,
        _ => 15,
    };
    manual
        .filter(|&n| n != 0)
        .unwrap_or(if full { auto } else { auto.min(6) })
        .min(h - 13)
}

const READY_MS: u64 = 1000;
const RESIZE_MS: u64 = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Starting { until: u64 },
    Ready,
    Collapsed,
    Disabled,
}

pub struct Layout {
    full: bool,
    manual: Option<u16>,
    instance: u64,
    phase: Phase,
    exposed: bool,
    visible: bool,
    rows: u16,
    actual: u16,
    resize_at: Option<u64>,
}

impl Layout {
    /// Start at the first panel split. Feed the verified post-split targets
    /// before exposing the panel. The supervisor owns the total startup budget.
    pub fn new(settings: &Settings, now: u64) -> Self {
        Self {
            full: settings.display.full_panel,
            manual: settings.panel_height,
            instance: 1,
            phase: Phase::Starting {
                until: now.saturating_add(READY_MS),
            },
            exposed: false,
            visible: false,
            rows: 0,
            actual: 0,
            resize_at: None,
        }
    }

    /// Tag the panel connection with this ID at creation, never on receipt.
    pub fn instance(&self) -> u64 {
        self.instance
    }
    pub fn ready(&self) -> bool {
        self.phase == Phase::Ready
    }
    pub(crate) fn disabled(&self) -> bool {
        self.phase == Phase::Disabled
    }
    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn deadline(&self) -> Option<u64> {
        match self.phase {
            Phase::Starting { until } => Some(self.resize_at.map_or(until, |at| at.min(until))),
            _ => self.resize_at,
        }
    }

    fn hide(&mut self, out: &mut Vec<Action>) {
        if self.visible {
            self.visible = false;
            out.extend([Action::Visibility(false), Action::Unbind]);
        }
    }

    fn remove(&mut self, next: Phase, present: bool) -> Vec<Action> {
        let mut out = vec![];
        self.phase = next;
        self.resize_at = None;
        self.hide(&mut out);
        if present {
            out.push(Action::Release(self.instance));
        }
        out
    }

    /// Apply returned actions serially to the verified pane for that instance.
    /// Feed a fresh inspect() after tmux changes and Disable on supervisor-wide
    /// failure (e.g. loss of the active provider, even while collapsed).
    pub fn apply(&mut self, event: LayoutEvent<'_>, now: u64) -> Vec<Action> {
        use LayoutEvent::*;
        let mut out = vec![];
        if self.phase == Phase::Disabled {
            return out;
        }
        let live = self.phase != Phase::Collapsed;
        let present = live && !matches!(event, Targets(t) if t.panel.is_none());
        if matches!(self.phase, Phase::Starting { until } if now >= until) {
            return self.remove(Phase::Disabled, present);
        }

        match event {
            Disable => return self.remove(Phase::Disabled, present),
            Exited(id) | Fault(id) if live && id == self.instance => {
                return self.remove(Phase::Disabled, present);
            }
            Ready(id) if id == self.instance && matches!(self.phase, Phase::Starting { .. }) => {
                self.phase = Phase::Ready;
            }
            Targets(t) => {
                if t.dead || t.extra || live != t.panel.is_some() {
                    return self.remove(Phase::Disabled, present);
                }
                let was_exposed = self.exposed;
                self.exposed = t.clients == 1 && t.active && !t.zoomed;
                let changed = self.rows != t.height || self.actual != t.panel_height;
                self.rows = t.height;
                self.actual = t.panel_height;
                // Don't let an in-progress rebuild time out during the
                // debounce interval after the window becomes too small.
                if t.height < 16 && matches!(self.phase, Phase::Starting { .. }) {
                    return self.remove(Phase::Collapsed, true);
                }
                if !self.exposed {
                    self.resize_at = None;
                    self.hide(&mut out);
                    return out;
                }
                if changed && was_exposed {
                    self.resize_at = Some(now.saturating_add(RESIZE_MS));
                }
            }
            Tick | Ready(_) | Exited(_) | Fault(_) => {}
        }

        if !self.exposed || self.resize_at.is_some_and(|at| now < at) {
            return out;
        }
        self.resize_at = None;
        let want = height(self.rows, self.full, self.manual);
        if want == 0 {
            return self.remove(Phase::Collapsed, live);
        }
        if !live {
            self.instance += 1;
            self.phase = Phase::Starting {
                until: now.saturating_add(READY_MS),
            };
            self.actual = want;
            out.push(Action::Rebuild(self.instance, want));
        } else if self.actual != want {
            self.actual = want;
            out.push(Action::Resize(self.instance, want));
        }
        if self.ready() && !self.visible {
            self.visible = true;
            out.extend([Action::Bind(self.instance), Action::Visibility(true)]);
        }
        out
    }
}
