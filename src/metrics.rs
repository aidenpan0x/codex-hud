//! Typed HUD metrics. Only explicitly selected display values cross the socket.
use crate::{
    codex::Status,
    wire::{FileChange, Git, History, Key, Metrics, Session, Snapshot, ToolResult},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::{self, Read},
    os::fd::OwnedFd,
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        net::UnixStream,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, serde::Serialize, Deserialize)]
pub struct Settings {
    pub display: Display,
    pub git_status: GitStatus,
    pub colors: BTreeMap<String, String>,
    /// None means the full path or automatic height, respectively.
    pub path_levels: Option<usize>,
    pub panel_height: Option<u16>,
    #[serde(default)]
    pub auto_attach: bool,
    /// Older frozen sessions were always detachable. New launches opt in.
    #[serde(default = "enabled")]
    pub keep_alive: bool,
    /// Private launch directory used to verify the active workspace.
    #[serde(default)]
    pub startup_directory: Option<PathBuf>,
}
#[derive(Clone, Debug, serde::Serialize, Deserialize)]
pub struct Display {
    pub full_panel: bool,
    #[serde(default = "enabled")]
    pub show_native_fallback: bool,
    pub show_model: bool,
    pub show_project: bool,
    pub show_effort_level: bool,
    pub show_session_name: bool,
    pub show_cost: bool,
    pub show_context_bar: bool,
    pub show_session_tokens: bool,
    pub show_usage: bool,
    pub usage_bar_enabled: bool,
    pub show_reset_label: bool,
    pub usage_pace: bool,
    #[serde(default)]
    pub usage_caution_threshold: Option<u8>,
    #[serde(default = "enabled")]
    pub show_memory_usage: bool,
    pub show_prompt_cache: bool,
    pub show_cache_hit_rate: bool,
    pub show_tools: bool,
    pub show_skills: bool,
    pub show_mcp: bool,
    pub show_agents: bool,
    pub show_todos: bool,
    pub show_duration: bool,
    pub show_speed: bool,
    pub show_compactions: bool,
    pub show_session_start_date: bool,
    pub show_last_response_at: bool,
    pub show_auth: bool,
    pub show_auth_plan: bool,
    pub show_auth_user: bool,
    pub auth_user_full_email: bool,
    pub show_clock_seconds: bool,
    pub auth_user_length: usize,
    pub time_format: String,
    pub usage_value: String,
    pub context_value: String,
    pub hour_cycle: String,
}
#[derive(Clone, Debug, serde::Serialize, Deserialize)]
pub struct GitStatus {
    pub enabled: bool,
    pub show_dirty: bool,
    pub show_ahead_behind: bool,
    pub show_file_stats: bool,
    pub show_worktree: bool,
    pub protected_branches: Vec<String>,
    pub push_warning_threshold: u64,
    pub push_critical_threshold: u64,
    pub branch_overflow: String,
}

fn read_local(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() || meta.len() > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut buf = Vec::new();
    f.take(limit + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(buf)
}

impl Default for Settings {
    fn default() -> Self {
        Self::parse(&Value::Null)
    }
}

fn enabled() -> bool {
    true
}

fn choice(v: &Value, allowed: &[&str]) -> String {
    v.as_str()
        .filter(|s| allowed.contains(s))
        .unwrap_or(allowed[0])
        .into()
}
impl Settings {
    pub(crate) fn directory_label(&self, cwd: &str) -> Option<String> {
        if !self.display.show_project {
            return None;
        }
        match self.path_levels {
            None => label(cwd),
            Some(n) => {
                let mut parts: Vec<_> = Path::new(cwd).iter().rev().take(n).collect();
                parts.reverse();
                label(&parts.into_iter().collect::<PathBuf>().to_string_lossy())
            }
        }
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        match read_local(path, 65536) {
            Ok(data) => serde_json::from_slice(&data)
                .map(|v| Self::parse(&v))
                .map_err(|_| io::ErrorKind::InvalidData.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }
    fn parse(root: &Value) -> Self {
        let d = &root["display"];
        let g = &root["gitStatus"];
        let mut colors = BTreeMap::<String, String>::from(
            [
                ("model", "#F5D58B"),
                ("project", "#C5D6E8"),
                ("gitBranch", "#B8B7EE"),
                ("context", "#67D4E5"),
                ("usage", "#83D6A7"),
                ("warning", "#F8BC66"),
                ("usageWarning", "#F8BC66"),
                ("critical", "#FF8396"),
                ("label", "#A4B4C8"),
                ("git", "#A4B4C8"),
                ("track", "#566980"),
                ("usageCaution", "#ECD687"),
                ("custom", "208"),
                ("barFilled", "█"),
                ("barEmpty", "░"),
            ]
            .map(|(key, value)| (key.into(), value.into())),
        );
        if let Some(overrides) = root["colors"].as_object() {
            for (k, v) in overrides {
                if matches!(k.as_str(), "barFilled" | "barEmpty") {
                    if let Some(s) = v.as_str()
                        && s.graphemes(true).count() == 1
                        && sanitize(s) == s
                        && !s.trim().is_empty()
                    {
                        colors.insert(k.clone(), s.into());
                    }
                    continue;
                }
                let value = match v {
                    Value::String(s)
                        if (s.len() == 7
                            && s.starts_with('#')
                            && s[1..].bytes().all(|b| b.is_ascii_hexdigit()))
                            || matches!(
                                s.as_str(),
                                "red"
                                    | "green"
                                    | "dim"
                                    | "yellow"
                                    | "magenta"
                                    | "cyan"
                                    | "brightBlue"
                                    | "brightMagenta"
                            ) =>
                    {
                        s.clone()
                    }
                    Value::Number(n) if n.as_u64().is_some_and(|v| v <= 255) => n.to_string(),
                    _ => continue,
                };
                if colors.contains_key(k) {
                    colors.insert(k.clone(), value);
                }
            }
        }
        let mut protected_branches = Vec::new();
        for name in g["protectedBranches"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(label)
        {
            let name: String = name.graphemes(true).take(100).collect();
            if !protected_branches.contains(&name) {
                protected_branches.push(name);
            }
            if protected_branches.len() == 20 {
                break;
            }
        }
        let threshold = |key: &str| g[key].as_f64().unwrap_or(0.0) as u64;
        Self {
            colors,
            path_levels: root["pathLevels"]
                .as_u64()
                .filter(|n| (1..=3).contains(n))
                .map(|n| n as usize),
            startup_directory: None,
            keep_alive: root["sessions"]["keepAlive"] == true,
            auto_attach: root["sessions"]["keepAlive"] == true
                && root["sessions"]["autoAttach"] == true,
            panel_height: root["panel"]["height"]
                .as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .filter(|n| *n > 0),
            display: Display {
                full_panel: d["fullPanel"].as_bool().unwrap_or(true),
                show_native_fallback: d["nativeStatusline"] != "off",
                show_model: d["showModel"].as_bool().unwrap_or(true),
                show_project: d["showProject"].as_bool().unwrap_or(true),
                show_effort_level: d["showEffortLevel"].as_bool().unwrap_or(true),
                show_session_name: d["showSessionName"].as_bool().unwrap_or(true),
                show_cost: d["showCost"].as_bool().unwrap_or(true),
                show_context_bar: d["showContextBar"].as_bool().unwrap_or(true),
                show_session_tokens: d["showSessionTokens"].as_bool().unwrap_or(true),
                show_usage: d["showUsage"].as_bool().unwrap_or(true),
                usage_bar_enabled: d["usageBarEnabled"].as_bool().unwrap_or(true),
                show_reset_label: d["showResetLabel"].as_bool().unwrap_or(true),
                usage_pace: d["usagePace"].as_bool().unwrap_or(true),
                usage_caution_threshold: d["usageCautionThreshold"]
                    .as_u64()
                    .filter(|&v| v <= 100)
                    .map(|v| v as u8),
                show_memory_usage: d["showMemoryUsage"].as_bool().unwrap_or(true),
                show_prompt_cache: d["showPromptCache"].as_bool().unwrap_or(true),
                show_cache_hit_rate: d["showCacheHitRate"].as_bool().unwrap_or(true),
                show_tools: d["showTools"].as_bool().unwrap_or(true),
                show_skills: d["showSkills"].as_bool().unwrap_or(true),
                show_mcp: d["showMcp"].as_bool().unwrap_or(true),
                show_agents: d["showAgents"].as_bool().unwrap_or(true)
                    && d["showAgentCount"].as_bool().unwrap_or(true),
                show_todos: d["showTodos"].as_bool().unwrap_or(true),
                show_duration: d["showDuration"].as_bool().unwrap_or(true),
                show_speed: d["showSpeed"].as_bool().unwrap_or(true),
                show_compactions: d["showCompactions"].as_bool().unwrap_or(true),
                show_session_start_date: d["showSessionStartDate"].as_bool().unwrap_or(true),
                show_last_response_at: d["showLastResponseAt"].as_bool().unwrap_or(true),
                show_auth: d["showAuth"].as_bool().unwrap_or(false),
                show_auth_plan: d["showAuthPlan"].as_bool().unwrap_or(false),
                show_auth_user: d["showAuthUser"].as_bool().unwrap_or(false),
                auth_user_full_email: d["authUserFullEmail"].as_bool().unwrap_or(false),
                show_clock_seconds: d["showClockSeconds"].as_bool().unwrap_or(false),
                auth_user_length: d["authUserLength"].as_u64().unwrap_or(8) as usize,
                usage_value: choice(&d["usageValue"], &["remaining", "percent"]),
                context_value: choice(
                    &d["contextValue"],
                    &["both", "percent", "tokens", "remaining"],
                ),
                time_format: choice(
                    &d["timeFormat"],
                    &[
                        "relative",
                        "absolute",
                        "both",
                        "elapsed",
                        "elapsedAndAbsolute",
                    ],
                ),
                hour_cycle: choice(&d["hourCycle"], &["auto", "h11", "h12", "h23", "h24"]),
            },
            git_status: GitStatus {
                enabled: g["enabled"].as_bool().unwrap_or(true),
                show_dirty: g["showDirty"].as_bool().unwrap_or(true),
                show_ahead_behind: g["showAheadBehind"].as_bool().unwrap_or(true),
                show_file_stats: g["showFileStats"].as_bool().unwrap_or(true),
                show_worktree: g["showWorktree"].as_bool().unwrap_or(false),
                protected_branches,
                push_warning_threshold: threshold("pushWarningThreshold"),
                push_critical_threshold: threshold("pushCriticalThreshold"),
                branch_overflow: choice(&g["branchOverflow"], &["wrap", "truncate"]),
            },
        }
    }
}

/// Remove ECMA-48 escape sequences including OSC hyperlinks and string payloads.
pub fn sanitize(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let control = match c {
            '\x1b' => match chars.next() {
                Some(c @ '@'..='_') => char::from(c as u8 + 64),
                Some(' '..='/') => {
                    chars.find(|c| !(' '..='/').contains(c));
                    continue;
                }
                _ => continue,
            },
            '\u{80}'..='\u{9f}' => c,
            c if crate::wire::display_control(c) => continue,
            c => {
                out.push(c);
                continue;
            }
        };
        match control {
            '\u{9b}' => {
                chars.find(|c| ('@'..='~').contains(c));
            }
            '\u{90}' | '\u{98}' | '\u{9d}'..='\u{9f}' => {
                while let Some(ch) = chars.next() {
                    if ch == '\u{9c}'
                        || (ch == '\x07' && control == '\u{9d}')
                        || (ch == '\x1b' && chars.next_if_eq(&'\\').is_some())
                    {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn label(s: &str) -> Option<String> {
    let s = sanitize(s);
    let s = s.trim();
    let mut remaining = 512;
    let bounded: String = s
        .graphemes(true)
        .take_while(|g| {
            remaining -= g.chars().count() as i64;
            remaining >= 0
        })
        .collect();
    (!bounded.is_empty()).then_some(bounded)
}

impl Display {
    /// A local display hint only. Never use this unverified claim for access control.
    pub fn account_label(&self, home: &Path) -> Option<String> {
        if !self.show_auth || !self.show_auth_user {
            return None;
        }
        #[derive(Deserialize)]
        struct Login {
            auth_mode: String,
            tokens: Tokens,
        }
        #[derive(Deserialize)]
        struct Tokens {
            id_token: String,
        }
        #[derive(Deserialize)]
        struct Claim {
            email: String,
            #[serde(rename = "https://api.openai.com/auth", default)]
            auth: serde_json::Value,
        }
        let login: Login =
            serde_json::from_slice(&read_local(&home.join("auth.json"), 1024 * 1024).ok()?).ok()?;
        if login.auth_mode != "chatgpt" {
            return None;
        }
        let mut parts = login.tokens.id_token.split('.');
        parts.next()?;
        let payload = parts.next()?;
        parts.next()?;
        if parts.next().is_some() {
            return None;
        }
        let Claim { email, auth } =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
        let (user, domain) = email.split_once('@')?;
        if user.is_empty()
            || domain.is_empty()
            || domain.contains('@')
            || email.len() > 254
            || email.chars().any(char::is_whitespace)
            || sanitize(&email) != email
        {
            return None;
        }
        let name = if self.auth_user_full_email {
            &email
        } else {
            user
        };
        let n = self.auth_user_length;
        let mut label = if n != 0 && name.graphemes(true).count() > n {
            name.graphemes(true).take(n - 1).collect::<String>() + "…"
        } else {
            name.to_owned()
        };
        if self.show_auth_plan
            && let Some(plan) = auth["chatgpt_plan_type"].as_str()
            && !plan.is_empty()
            && plan.len() <= 32
            && plan
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            label.push_str(" · ");
            // ChatGPT Business still uses the legacy "team" claim.
            let plan = if plan == "team" { "Business" } else { plan };
            label.push_str(&plan[..1].to_ascii_uppercase());
            label.push_str(&plan[1..]);
        }
        Some(label)
    }
}
fn percent(n: u64, d: u64) -> Option<u8> {
    (d > 0 && n <= d).then(|| ((n as u128 * 100 + d as u128 / 2) / d as u128) as u8)
}

impl Metrics {
    /// Wall time in Unix milliseconds. Include in-progress turns and tool waits.
    pub fn output_per_second(&self, unix_ms: u64) -> Option<f64> {
        let h = self.history.as_ref()?;
        let active = h
            .active_since
            .map(|at| unix_ms.saturating_sub(at.saturating_mul(1000)))
            .unwrap_or(0);
        let ms = h.elapsed_ms.unwrap_or_default().saturating_add(active);
        let output = self.session.as_ref()?.output_tokens?;
        (ms > 0).then(|| output as f64 * 1000.0 / ms as f64)
    }

    pub(crate) fn refresh(&mut self, status: Status, settings: &Settings) {
        let mut session = Session::default();
        let d = &settings.display;
        let thread = status.thread;
        if let Some(t) = &thread {
            if let Some(model) = &t.model {
                if d.show_model {
                    session.model = model
                        .display_name
                        .as_deref()
                        .and_then(label)
                        .or_else(|| model.id.as_deref().and_then(label));
                }
                if d.show_effort_level {
                    session.effort = model.reasoning_level.as_deref().and_then(label);
                }
            }
            if d.show_session_name {
                session.name = t.name.as_deref().and_then(label);
            }
            if settings.git_status.enabled && settings.git_status.show_worktree {
                session.worktree = t
                    .workspace
                    .as_ref()
                    .and_then(|w| w.git_worktree.as_deref())
                    .and_then(|name| Path::new(name).file_name()?.to_str())
                    .and_then(label);
            }
            if d.show_project
                && let Some(cwd) = t.workspace.as_ref().and_then(|w| w.cwd.as_deref())
            {
                session.project = settings.directory_label(cwd);
            }
        }
        let usage = thread.and_then(|t| t.usage);
        let ctx = usage.as_ref().and_then(|u| u.context.as_ref());
        session.context_tokens = ctx.and_then(|c| c.used_tokens);
        session.context_window = ctx.and_then(|c| c.context_window_size).filter(|n| *n > 0);
        self.context_used_pct = ctx
            .and_then(|c| c.used_percentage)
            .filter(|p| (0.0..=100.0).contains(p))
            .map(|p| p.round() as u8)
            .or_else(|| percent(session.context_tokens?, session.context_window?));
        let total = usage.as_ref().and_then(|u| u.total.as_ref());
        self.cache_hit_pct =
            total.and_then(|t| percent(t.cache_read_input_tokens?, t.total_input_tokens?));
        if let Some(t) = total {
            session.input_tokens = t.total_input_tokens;
            session.output_tokens = t.output_tokens;
            session.cache_read_tokens = t.cache_read_input_tokens;
            session.cache_write_tokens = t.cache_write_input_tokens;
            session.other_input_tokens = t.other_input_tokens;
        }
        if d.show_cost
            && let Some(cost) = usage.and_then(|u| u.cost)
        {
            let valid = |n: &serde_json::Number| n.as_f64().is_some_and(|f| f >= 0.0);
            session.cost_usd = cost.total_cost_usd.filter(valid);
            session.credits = cost.total_credits.filter(valid);
        }
        if d.show_auth {
            session.headline = status
                .account
                .as_ref()
                .and_then(|a| a.workspace.as_ref()?.headline.as_deref())
                .and_then(label);
        }
        self.session = Some(Box::new(session));
        let limits = status
            .account
            .and_then(|a| a.rate_limits)
            .unwrap_or_default();
        let pool = limits
            .iter()
            .find(|p| p.limit_id.as_deref() == Some("codex"))
            .or_else(|| if let [p] = &limits[..] { Some(p) } else { None });
        let window = |minutes| {
            let Some(p) = pool else {
                return (None, None, None);
            };
            let w = [p.primary_limit.as_ref(), p.secondary_limit.as_ref()]
                .into_iter()
                .flatten()
                .find(|w| {
                    w.window_minutes == Some(minutes) && w.used_percent.is_some_and(|v| v >= 0.0)
                });
            let used = w.and_then(|w| w.used_percent).map(|v| v.min(100.0));
            let left = used.map(|v| 100 - v.round() as u8);
            let reset = w
                .and_then(|w| w.resets_at)
                .and_then(|v| u64::try_from(v).ok());
            // Preserve fractional usage for pace without changing the integer bars.
            (
                left,
                reset,
                used.filter(|v| v.fract() != 0.0)
                    .map(|v| (v * 100.0).round() as u16),
            )
        };
        (
            self.usage_5h_left_pct,
            self.usage_5h_reset_at,
            self.usage_5h_used_bps,
        ) = window(300);
        (
            self.usage_week_left_pct,
            self.usage_week_reset_at,
            self.usage_week_used_bps,
        ) = window(10080);
    }
}

#[derive(Clone, Default, PartialEq)]
struct Scope {
    thread: String,
    cwd: PathBuf,
    generation: u64,
}

#[derive(Default)]
struct Slot {
    started: Option<u64>,
    pending: Option<Arc<AtomicBool>>,
}
impl Slot {
    fn start(&mut self, now: u64, ttl: u64) -> Option<Arc<AtomicBool>> {
        if self.pending.is_some() || self.started.is_some_and(|at| now.saturating_sub(at) < ttl) {
            return None;
        }
        self.started = Some(now);
        let token = Arc::new(AtomicBool::new(false));
        self.pending = Some(token.clone());
        Some(token)
    }
    fn finish(&mut self, token: &Arc<AtomicBool>) -> bool {
        if self
            .pending
            .as_ref()
            .is_none_or(|pending| !Arc::ptr_eq(pending, token))
        {
            return false;
        }
        self.pending = None;
        true
    }
    fn cancel(&mut self) {
        if let Some(token) = self.pending.take() {
            token.store(true, Ordering::Relaxed);
        }
        self.started = None;
    }
}

// Keep only file metadata. Distinct identities can share a truncated display label.
#[derive(PartialEq, serde::Serialize, Deserialize)]
pub(crate) struct AuthVersion {
    device: u64,
    inode: u64,
    ctime: i64,
    nanos: i64,
    size: u64,
}
impl AuthVersion {
    fn read(home: &Path) -> Option<Self> {
        Self::try_read(home).ok().flatten()
    }

    pub(crate) fn try_read(home: &Path) -> io::Result<Option<Self>> {
        let m = match home.join("auth.json").metadata() {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(Some(Self {
            device: m.dev(),
            inode: m.ino(),
            ctime: m.ctime(),
            nanos: m.ctime_nsec(),
            size: m.size(),
        }))
    }
}

/// One instance per authorized sender. All scheduling times are monotonic milliseconds.
pub struct Collector {
    settings: Settings,
    home: PathBuf,
    git: PathBuf,
    scope: Scope,
    seq: u64,
    metrics: Metrics,
    headline_version: Option<AuthVersion>,
    repo: Slot,
    history: Slot,
}
impl Collector {
    pub fn new(settings: Settings, home: PathBuf) -> Self {
        Self {
            settings,
            home,
            git: "git".into(),
            scope: Scope::default(),
            seq: 0,
            metrics: Metrics::default(),
            headline_version: None,
            repo: Slot::default(),
            history: Slot::default(),
        }
    }
    pub fn with_git(mut self, path: PathBuf) -> Self {
        self.git = path;
        self
    }

    pub fn update(&mut self, status: Status, _now: u64) -> Snapshot {
        let t = status.thread.as_ref();
        let thread = t.and_then(|t| t.id.clone()).unwrap_or_default();
        let cwd = t
            .and_then(|t| t.workspace.as_ref()?.cwd.as_ref())
            .map(PathBuf::from)
            .unwrap_or_default();
        if self.scope.generation == 0 || thread != self.scope.thread || cwd != self.scope.cwd {
            self.cancel();
            self.scope = Scope {
                thread,
                cwd,
                generation: self.scope.generation + 1,
            };
            self.metrics = Metrics::default();
        }
        if self.settings.display.show_auth {
            self.headline_version = AuthVersion::read(&self.home);
        }
        self.metrics.refresh(status, &self.settings);
        self.snapshot()
    }

    /// Call after accepting enrichment. Transport assigns key.connection before sending.
    pub fn latest(&mut self) -> Option<Snapshot> {
        (self.scope.generation != 0).then(|| self.snapshot())
    }

    fn snapshot(&mut self) -> Snapshot {
        self.seq += 1;
        let account_label = self.settings.display.account_label(&self.home);
        if let Some(session) = self.metrics.session.as_mut()
            && session.headline.is_some()
            && self.headline_version != AuthVersion::read(&self.home)
        {
            session.headline = None;
        }
        let mut metrics = self.metrics.clone();
        if let Some(session) = metrics.session.as_mut() {
            session.account_label = account_label;
        }
        Snapshot {
            key: Key {
                connection: "local".into(),
                seq: self.seq,
                generation: self.scope.generation,
            },
            thread: label(&self.scope.thread).unwrap_or_else(|| "unknown".into()),
            collected_at: OffsetDateTime::now_utc()
                .format(&Rfc3339)
                .expect("current UTC time"),
            metrics,
        }
    }

    /// Run returned work off the MCP loop. A slot stays occupied until accept or cancel.
    pub fn take_jobs(&mut self, now: u64) -> Vec<Job> {
        let mut jobs = vec![];
        // The TTL schedules a refresh. Keep the current scope's Git rows visible
        // until accept() replaces them with the result (including failure).
        if self.settings.git_status.enabled
            && self.scope.cwd.is_absolute()
            && let Some(token) = self.repo.start(now, GIT_TTL_MS)
        {
            jobs.push(Job {
                scope: self.scope.clone(),
                token,
                task: Task::Git {
                    path: self.git.clone(),
                    stats: self.settings.git_status.show_file_stats,
                },
            });
        }
        if self.settings.display.full_panel
            && !self.scope.thread.trim().is_empty()
            && let Some(token) = self.history.start(now, 2000)
        {
            jobs.push(Job {
                scope: self.scope.clone(),
                token,
                task: Task::History {
                    home: self.home.clone(),
                    activity: ActivitySettings {
                        tools: self.settings.display.show_tools,
                        skills: self.settings.display.show_skills,
                        mcp: self.settings.display.show_mcp,
                    },
                },
            });
        }
        jobs
    }

    pub fn cancel(&mut self) {
        self.repo.cancel();
        self.history.cancel();
        self.metrics.git = None;
        self.metrics.history = None;
    }

    pub fn accept(&mut self, result: Enrichment) -> bool {
        if result.scope != self.scope {
            return false;
        }
        match result.value {
            Data::Git(g) if self.repo.finish(&result.token) => self.metrics.git = g,
            Data::History(h) if self.history.finish(&result.token) => {
                self.metrics.history = Some(h)
            }
            _ => return false,
        }
        true
    }
}
impl Drop for Collector {
    fn drop(&mut self) {
        self.cancel()
    }
}

const GIT_TTL_MS: u64 = 3000;

struct ActivitySettings {
    tools: bool,
    skills: bool,
    mcp: bool,
}

enum Task {
    Git {
        path: PathBuf,
        stats: bool,
    },
    History {
        home: PathBuf,
        activity: ActivitySettings,
    },
}
enum Data {
    Git(Option<Box<Git>>),
    History(Box<History>),
}
pub struct Job {
    scope: Scope,
    token: Arc<AtomicBool>,
    task: Task,
}
pub struct Enrichment {
    scope: Scope,
    token: Arc<AtomicBool>,
    value: Data,
}
#[derive(Clone)]
struct Budget {
    token: Arc<AtomicBool>,
    until: Instant,
}
impl Budget {
    fn expired(&self) -> bool {
        self.token.load(Ordering::Relaxed) || Instant::now() >= self.until
    }
}
impl Job {
    pub fn run(self) -> Enrichment {
        let budget = Budget {
            token: self.token.clone(),
            until: Instant::now() + Duration::from_millis(500),
        };
        let value = match self.task {
            Task::Git { path, stats } => {
                Data::Git(git_status(&path, &self.scope.cwd, &budget, stats).map(Box::new))
            }
            Task::History { home, activity } => Data::History(Box::new(history(
                &home,
                &self.scope.thread,
                &budget,
                activity,
            ))),
        };
        Enrichment {
            scope: self.scope,
            token: self.token,
            value,
        }
    }
}
/// A bounded stream avoids deadlock when a large repository fills a subprocess pipe.
fn git_output(git: &Path, cwd: &Path, budget: &Budget, args: &[&str]) -> Option<Vec<u8>> {
    if budget.expired() {
        return None;
    }
    let (mut input, output) = UnixStream::pair().ok()?;
    input.set_nonblocking(true).ok()?;
    let mut child = Command::new(git)
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
        .args(args)
        .current_dir(cwd)
        .process_group(0)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(output)))
        .spawn()
        .ok()?;
    let mut bytes = Vec::new();
    let mut buf = [0; 8192];
    while !budget.expired() {
        match input.read(&mut buf) {
            Ok(0) => match child.try_wait() {
                Ok(Some(status)) => return status.success().then_some(bytes),
                Ok(None) => {}
                Err(_) => break,
            },
            Ok(n) if bytes.len() + n <= 1024 * 1024 => {
                bytes.extend_from_slice(&buf[..n]);
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            _ => break,
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    // SAFETY: the unreaped child leads its own process group. Stop its helpers too.
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.wait();
    None
}

fn git_status(git: &Path, cwd: &Path, budget: &Budget, stats: bool) -> Option<Git> {
    let data = git_output(
        git,
        cwd,
        budget,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "--untracked-files=normal",
            "--ignore-submodules=all",
            "--no-renames",
            "-z",
        ],
    )?;
    let mut g = parse_git(&data)?;
    let tracked = [g.modified, g.added, g.deleted]
        .into_iter()
        .flatten()
        .any(|n| n > 0);
    if stats && tracked {
        // Before the first commit only the index has a baseline (the empty tree).
        let base = if data
            .split(|b| *b == 0)
            .any(|r| r == b"# branch.oid (initial)")
        {
            "--cached"
        } else {
            "HEAD"
        };
        let args = [
            "diff",
            "--numstat",
            "-z",
            "--no-relative",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=all",
            "--find-renames=100%",
            base,
            "--",
        ];
        // A slow diff must not discard the branch or its upstream status.
        if let Some(bytes) = git_output(git, cwd, budget, &args)
            && let Some((added, removed, files, more)) = parse_numstat(&bytes)
        {
            g.insertions = Some(added);
            g.deletions = Some(removed);
            g.files = files;
            g.more_files = more;
        }
    }
    Some(g)
}

fn parse_numstat(data: &[u8]) -> Option<(u64, u64, Vec<FileChange>, u64)> {
    let mut files = Vec::new();
    let mut more = 0;
    let (mut added, mut removed) = (0u64, 0u64);
    let mut records = data.split(|b| *b == 0).filter(|r| !r.is_empty());
    while let Some(record) = records.next() {
        let mut fields = record.splitn(3, |b| *b == b'\t');
        let (plus, minus) = (fields.next()?, fields.next()?);
        // In --numstat -z a rename has an empty path followed by two NUL-separated paths.
        let mut path = fields.next()?;
        if path.is_empty() {
            records.next()?;
            path = records.next()?;
        }
        if plus == b"-" && minus == b"-" {
            continue; // Binary files have no line counts.
        }
        let plus = std::str::from_utf8(plus).ok()?.parse().ok()?;
        let minus = std::str::from_utf8(minus).ok()?.parse().ok()?;
        added = added.checked_add(plus)?;
        removed = removed.checked_add(minus)?;
        if plus == 0 && minus == 0 {
            continue;
        }
        // Keep the socket payload bounded even for large repository-wide diffs.
        if files.len() == 6 {
            more += 1;
        } else if let Some(name) = label(&String::from_utf8_lossy(
            path.rsplit(|b| *b == b'/').next()?,
        )) {
            files.push(FileChange {
                name,
                added: plus,
                removed: minus,
            });
        }
    }
    Some((added, removed, files, more))
}

fn parse_git(data: &[u8]) -> Option<Git> {
    let mut g = Git {
        modified: Some(0),
        added: Some(0),
        deleted: Some(0),
        untracked: Some(0),
        ..Default::default()
    };
    for record in data.split(|b| *b == 0) {
        if let Some(name) = record.strip_prefix(b"# branch.head ") {
            g.branch = label(&String::from_utf8_lossy(name));
        } else if let Some(counts) = record.strip_prefix(b"# branch.ab +") {
            let (ahead, behind) = std::str::from_utf8(counts).ok()?.split_once(" -")?;
            g.ahead = ahead.parse().ok();
            g.behind = behind.parse().ok();
        } else {
            let count = match record {
                [b'?', b' ', ..] => &mut g.untracked,
                [b'1', b' ', x, y, ..] if *x == b'D' || *y == b'D' => &mut g.deleted,
                [b'1', b' ', x, y, ..] if *x == b'A' || *y == b'A' => &mut g.added,
                [b'1' | b'u', b' ', ..] => &mut g.modified,
                _ => continue,
            };
            *count.as_mut()? += 1;
        }
    }
    g.branch.as_ref()?;
    Some(g)
}

fn database(path: &Path, budget: &Budget) -> Option<Connection> {
    if budget.expired() || !path.is_file() {
        return None;
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    db.busy_timeout(Duration::ZERO).ok()?;
    let stop = budget.clone();
    db.progress_handler(500, Some(move || stop.expired()));
    Some(db)
}

fn history(home: &Path, id: &str, budget: &Budget, settings: ActivitySettings) -> History {
    let mut h = History::default();
    if let Some(db) = database(&home.join("state_5.sqlite"), budget) {
        h.started_at = db
            .query_row("SELECT created_at FROM threads WHERE id=?", [id], |r| {
                r.get(0)
            })
            .ok();
        let field = |sql: &str| {
            db.query_row(sql, [id], |r| r.get::<_, String>(0))
                .ok()
                .as_deref()
                .and_then(label)
        };
        h.cli_version = field("SELECT cli_version FROM threads WHERE id=?");
        h.approval = field("SELECT approval_mode FROM threads WHERE id=?");
        h.sandbox = field("SELECT json_extract(sandbox_policy,'$.type') FROM threads WHERE id=?");
        h.agents = db
            .query_row(
                "SELECT (SELECT count(*) FROM thread_spawn_edges WHERE parent_thread_id=?1)
                 FROM threads WHERE id=?1",
                [id],
                |r| r.get(0),
            )
            .ok();
    }
    if let Some(db) = database(&home.join("thread_history_1.sqlite"), budget) {
        // Older schemas may lack individual timing columns.
        let number = |sql: &str| db.query_row(sql, [id], |r| r.get(0)).ok();
        h.turns = number("SELECT count(*) FROM thread_turns WHERE thread_id=? GROUP BY thread_id");
        h.elapsed_ms = number(
            "SELECT sum(duration_ms) FROM thread_turns WHERE thread_id=? AND status!='inProgress'",
        );
        h.active_since = number(
            "SELECT max(started_at) FROM thread_turns WHERE thread_id=? AND status='inProgress'",
        );
        h.finished_at = number(
            "SELECT max(completed_at) FROM thread_turns WHERE thread_id=? AND status='completed'",
        );
        if h.turns.is_some() {
            let _ = db.query_row(
                "SELECT count(CASE WHEN item_type='commandExecution' THEN 1 END),
            count(CASE WHEN item_type='fileChange' THEN 1 END),
            count(CASE WHEN item_type='webSearch' THEN 1 END),
            count(CASE WHEN item_type='dynamicToolCall' THEN 1 END),
            count(CASE WHEN item_type='mcpToolCall' THEN 1 END),
            count(CASE WHEN item_type='skillInvocation' THEN 1 END),
            count(CASE WHEN item_type='contextCompaction' THEN 1 END),
            count(CASE WHEN item_type='plan' THEN 1 END)
            FROM thread_items WHERE thread_id=?",
                [id],
                |r| {
                    h.shell = r.get(0).ok();
                    h.edits = r.get(1).ok();
                    h.searches = r.get(2).ok();
                    h.dynamic = r.get(3).ok();
                    h.mcp = r.get(4).ok();
                    h.skills = r.get(5).ok();
                    h.compactions = r.get(6).ok();
                    h.plans = r.get(7).ok();
                    Ok(())
                },
            );
            // Older databases may only have event counts.
            if settings.tools || settings.mcp || settings.skills {
                let _ = activity(&db, id, &mut h, settings);
            }
        }
    }
    if let Some(db) = database(&home.join("goals_1.sqlite"), budget) {
        h.goal_status = db
            .query_row(
                "SELECT status FROM thread_goals WHERE thread_id=?",
                [id],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .as_deref()
            .and_then(label);
        h.goal_tokens = db
            .query_row(
                "SELECT tokens_used FROM thread_goals WHERE thread_id=?",
                [id],
                |r| r.get(0),
            )
            .ok();
        h.goal_budget = db
            .query_row(
                "SELECT token_budget FROM thread_goals WHERE thread_id=?",
                [id],
                |r| r.get(0),
            )
            .ok();
    }
    h
}

// Only project status and public identifiers. Never send tool inputs, outputs or
// message bodies to the panel. Unknown status is kept separate from success.
fn activity(
    db: &Connection,
    id: &str,
    h: &mut History,
    settings: ActivitySettings,
) -> rusqlite::Result<()> {
    let mut query = db.prepare(
        "SELECT item_type,
            CASE item_type WHEN 'mcpToolCall' THEN json_extract(item_json,'$.server')
                           WHEN 'skillInvocation' THEN json_extract(item_json,'$.name')
                           ELSE CASE json_extract(item_json,'$.status')
                               WHEN 'completed' THEN 'completed' WHEN 'success' THEN 'completed'
                               WHEN 'inProgress' THEN 'inProgress'
                               WHEN 'failed' THEN 'failed' WHEN 'declined' THEN 'failed'
                               WHEN 'error' THEN 'failed'
                               ELSE 'unknown' END END AS detail,
            count(*)
         FROM thread_items WHERE thread_id=?1 AND (
            (?2 AND item_type IN ('commandExecution','fileChange','dynamicToolCall','webSearch'))
            OR (?3 AND item_type='skillInvocation') OR (?4 AND item_type='mcpToolCall'))
         GROUP BY item_type, detail ORDER BY count(*) DESC, item_type, detail",
    )?;
    let mut rows = query.query(rusqlite::params![
        id,
        settings.tools,
        settings.skills,
        settings.mcp
    ])?;
    let (mut tools, mut skills, mut mcps) = (vec![], vec![], vec![]);
    while let Some(row) = rows.next()? {
        let kind: String = row.get(0)?;
        let detail = row.get::<_, String>(1).ok().as_deref().and_then(label);
        let tool = match kind.as_str() {
            "commandExecution" => "run_command",
            "fileChange" => "edit_file",
            "webSearch" => "web_search",
            "dynamicToolCall" => "dynamic",
            _ => {
                let names = if kind == "skillInvocation" {
                    &mut skills
                } else {
                    &mut mcps
                };
                if names.len() < 8
                    && let Some(name) = detail
                {
                    names.push(name);
                }
                continue;
            }
        };
        tools.push(ToolResult {
            tool: tool.into(),
            status: detail.unwrap_or_else(|| "unknown".into()),
            count: row.get(2)?,
        });
    }
    h.tool_results = tools;
    h.skill_names = skills;
    h.mcp_names = mcps;
    Ok(())
}
