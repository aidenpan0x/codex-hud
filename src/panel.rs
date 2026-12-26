//! Ratatui lower pane. Only a successfully displayed snapshot gets an ACK.
use crate::{
    format::{context_text, count, number, percent, tokens},
    metrics::{Display, Settings},
    wire::{Channel, Control, Decoder, Frame, History, Role, Session, Snapshot},
};
use crossterm::{
    event::{Event, EventStream, KeyCode, KeyEventKind},
    terminal::{disable_raw_mode, enable_raw_mode},
};
use futures_util::{Stream, StreamExt};
use ratatui::{
    Terminal,
    backend::{Backend, CrosstermBackend},
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Widget,
};
use std::{future::pending, io, path::PathBuf, time::Duration};
use time::{OffsetDateTime, UtcOffset};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    time::{Instant, sleep_until, timeout},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub type Page = Vec<Line<'static>>;
type Row = Line<'static>;

fn style(cfg: &Settings, key: &str) -> Style {
    let Some(value) = cfg.colors.get(key) else {
        return Style::default();
    };
    let color = match value.as_str() {
        "dim" => return Style::default().add_modifier(Modifier::DIM),
        "brightBlue" => Color::LightBlue,
        "brightMagenta" => Color::LightMagenta,
        _ => value.parse().unwrap_or(Color::Reset),
    };
    Style::default().fg(color)
}

fn duration(s: u64) -> String {
    // A rolling seconds/minutes field must not shift the rest of its row.
    match s {
        0..60 => format!("{s:02}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        3600..86400 => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
        _ => format!("{}d {:02}h", s / 86400, s % 86400 / 3600),
    }
}

fn clock(at: u64, d: &Display, date: bool) -> String {
    let Some(t) = i64::try_from(at)
        .ok()
        .and_then(|v| OffsetDateTime::from_unix_timestamp(v).ok())
    else {
        return "—".into();
    };
    let t = UtcOffset::local_offset_at(t)
        .ok()
        .and_then(|offset| t.checked_to_offset(offset))
        .unwrap_or(t);
    let mut text = if date {
        format!("{} ", t.date())
    } else {
        String::new()
    };
    let h = t.hour();
    let hour = match d.hour_cycle.as_str() {
        "h11" => h % 12,
        "h12" => (h + 11) % 12 + 1,
        "h24" if h == 0 => 24,
        _ => h,
    };
    text += &format!("{hour:02}:{:02}", t.minute());
    if d.show_clock_seconds {
        text += &format!(":{:02}", t.second());
    }
    if matches!(d.hour_cycle.as_str(), "h11" | "h12") {
        text += if h < 12 { "am" } else { "pm" };
    }
    text
}

// Split at terminal cells, keeping a whole grapheme on one side of the cut.
fn fit(s: &str, width: usize, tail: bool) -> String {
    if width == 0 {
        return String::new();
    }
    if s.width() <= width {
        return s.into();
    }
    let mut left = width - 1;
    let mut take = |g: &&str| {
        if let Some(rest) = left.checked_sub(g.width()) {
            left = rest;
            true
        } else {
            false
        }
    };
    if tail {
        let mut kept: Vec<_> = s.graphemes(true).rev().take_while(&mut take).collect();
        kept.reverse();
        format!("…{}", kept.concat())
    } else {
        s.graphemes(true).take_while(&mut take).collect::<String>() + "…"
    }
}

fn clip(row: &mut Row, width: usize) {
    if row.width() <= width {
        return;
    }
    if width == 0 {
        row.spans.clear();
        return;
    }
    let mut left = width - 1;
    for (i, span) in row.spans.iter_mut().enumerate() {
        if let Some(rest) = left.checked_sub(span.width()) {
            left = rest;
            continue;
        }
        span.content = fit(&format!("{}…", span.content), left + 1, false).into();
        row.spans.truncate(i + 1);
        break;
    }
}

// Git's wrap policy preserves the suffix and consumes even a too-wide glyph.
fn wrap(row: Row, width: usize) -> Page {
    let mut rows = vec![];
    let mut line = Line::default();
    let mut used = 0;
    for span in row.spans {
        let mut part = String::new();
        for g in span.content.graphemes(true) {
            let value = if g.width() > width { "…" } else { g };
            if used + value.width() > width {
                line.push_span(Span::styled(std::mem::take(&mut part), span.style));
                rows.push(std::mem::take(&mut line));
                used = 0;
            }
            used += value.width();
            part += value;
        }
        line.push_span(Span::styled(part, span.style));
    }
    rows.push(line);
    rows
}

// Estimate system memory in GiB. Keep one host port for the panel lifetime.
#[cfg(target_os = "macos")]
fn memory() -> Option<(f64, f64)> {
    static HOST: std::sync::OnceLock<libc::mach_port_t> = std::sync::OnceLock::new();
    // SAFETY: HOST_VM_INFO64 writes at most the supplied count of integer slots
    // into its matching zero-initialized C struct. sysconf takes no pointers.
    unsafe {
        #[allow(deprecated)] // libc still provides this Mach binding on macOS.
        let host = *HOST.get_or_init(|| libc::mach_host_self());
        let mut stats: libc::vm_statistics64 = std::mem::zeroed();
        let mut count = libc::HOST_VM_INFO64_COUNT;
        let result = libc::host_statistics64(
            host,
            libc::HOST_VM_INFO64,
            std::ptr::from_mut(&mut stats).cast(),
            &mut count,
        );
        let pages = libc::sysconf(libc::_SC_PHYS_PAGES);
        let size = libc::sysconf(libc::_SC_PAGESIZE);
        if result != libc::KERN_SUCCESS || pages <= 0 || size <= 0 {
            return None;
        }
        let scale = size as f64 / 1073741824.0;
        let used = i64::from(stats.internal_page_count)
            + i64::from(stats.wire_count)
            + i64::from(stats.compressor_page_count)
            - i64::from(stats.purgeable_count);
        Some((used.clamp(0, pages) as f64 * scale, pages as f64 * scale))
    }
}

#[cfg(not(target_os = "macos"))]
fn memory() -> Option<(f64, f64)> {
    None
}

struct Layout<'a> {
    cfg: &'a Settings,
    width: usize,
    now: u64,
    rows: Page,
}
impl Layout<'_> {
    fn push(&mut self, row: impl Into<Row>) {
        let mut row = row.into();
        clip(&mut row, self.width);
        self.rows.push(row);
    }

    // Wrap at field boundaries. A separator always belongs between two fields.
    fn append(&mut self, line: &mut Row, sep: &'static str, field: impl Into<Row>) {
        let field = field.into();
        if !line.spans.is_empty() {
            if line.width() + sep.width() + field.width() > self.width {
                self.push(std::mem::take(line));
            } else {
                line.push_span(Span::styled(sep, style(self.cfg, "track")));
            }
        }
        line.spans.extend(field.spans);
    }

    fn group<T: Into<Row>>(&mut self, fields: impl IntoIterator<Item = T>) {
        let mut line = Row::default();
        for field in fields {
            self.append(&mut line, " │ ", field);
        }
        if !line.spans.is_empty() {
            self.push(line);
        }
    }

    fn bar(&self, value: Option<u8>, size: usize, key: &str) -> Row {
        let Some(p) = value else {
            return Row::default();
        };
        let full = (usize::from(p.min(100)) * size + 50) / 100;
        Line::from(vec![
            Span::styled(
                self.cfg.colors["barFilled"].repeat(full),
                style(self.cfg, key),
            ),
            Span::styled(
                self.cfg.colors["barEmpty"].repeat(size - full),
                style(self.cfg, "track"),
            ),
            Span::raw(" "),
        ])
    }

    fn meters(&mut self, s: &Snapshot) {
        let m = &s.metrics;
        let d = &self.cfg.display;
        let mut context = self.context(s, 10);
        if !d.show_usage {
            self.push(context);
            return;
        }
        if m.usage_5h_left_pct.is_none()
            && m.usage_week_left_pct.is_none()
            && m.usage_5h_reset_at.is_none()
            && m.usage_week_reset_at.is_none()
        {
            self.append(&mut context, " │ ", "Usage —");
            self.push(context);
            return;
        }
        let pair = |size: usize, pace: bool| {
            let mut items = vec![];
            for (name, left, reset, window, used_bps) in [
                (
                    "5h",
                    m.usage_5h_left_pct,
                    m.usage_5h_reset_at,
                    18000u64,
                    m.usage_5h_used_bps,
                ),
                (
                    "Weekly",
                    m.usage_week_left_pct,
                    m.usage_week_reset_at,
                    604800,
                    m.usage_week_used_bps,
                ),
            ] {
                let used = left.map(|p| 100u8.saturating_sub(p));
                let (p, unit) = if d.usage_value == "percent" {
                    (used, "used")
                } else {
                    (left, "left")
                };
                let key = match used {
                    Some(90..) => "critical",
                    Some(75..) => "usageWarning",
                    Some(p) if d.usage_caution_threshold.is_some_and(|at| p >= at) => {
                        "usageCaution"
                    }
                    _ => "usage",
                };
                let mut value = format!("{name} {}", percent(p, unit));
                let mut suffix = String::new();
                if let Some(at) = reset {
                    let remain = at.saturating_sub(self.now);
                    let relative = duration(if d.time_format.starts_with("elapsed") {
                        window.saturating_sub(remain)
                    } else {
                        remain
                    });
                    let absolute = clock(at, d, window > 86400);
                    let prefix = if d.show_reset_label { " ↻ " } else { " " };
                    let time = if d.time_format == "absolute" {
                        &absolute
                    } else {
                        &relative
                    };
                    // Drop optional detail as a unit, never halfway through a time.
                    let available = self.width.saturating_sub(value.width());
                    if prefix.width() + time.width() <= available {
                        suffix += prefix;
                        suffix += time;
                        if matches!(d.time_format.as_str(), "both" | "elapsedAndAbsolute")
                            && suffix.width() + absolute.width() + 3 <= available
                        {
                            suffix += &format!(" ({absolute})");
                        }
                    }
                    if pace
                        && d.usage_pace
                        && let Some(p) = used
                    {
                        let consumed = used_bps.map_or(f64::from(p), |v| f64::from(v) / 100.);
                        let expected = 100. * window.saturating_sub(remain) as f64 / window as f64;
                        let pace = format!(" {:+}% pace", (consumed - expected).round() as i64);
                        if suffix.width() + pace.width() <= available {
                            suffix += &pace;
                        }
                    }
                }
                let bar = self.bar(p, size, key);
                let show_bar = size > 0
                    && p.is_some()
                    && d.usage_bar_enabled
                    && value.width() + suffix.width() + bar.width() + 10 <= self.width;
                if value.width() > self.width {
                    let short = if name == "Weekly" { "W" } else { name };
                    value = format!("{short} {}", percent(p, unit));
                    if value.width() > self.width {
                        value = percent(p, unit);
                    }
                }
                let mut row = if show_bar {
                    let mut row =
                        Line::from(Span::styled(format!("{name} "), style(self.cfg, key)));
                    row.spans.extend(bar.spans);
                    row.push_span(Span::styled(
                        percent(p, unit),
                        style(self.cfg, key).add_modifier(Modifier::BOLD),
                    ));
                    row
                } else {
                    Line::from(Span::styled(value, style(self.cfg, key)))
                };
                if !suffix.is_empty() {
                    row.push_span(Span::styled(suffix, style(self.cfg, "label")));
                }
                items.push(row);
            }
            let week = items.pop().unwrap();
            let row = items.pop().unwrap();
            (row, week)
        };
        for (bars, pace) in [(10, true), (6, true), (0, true), (0, false)] {
            let (five, week) = pair(bars, pace);
            let mut row = Line::from(Span::styled("Usage ", style(self.cfg, "label")));
            if row.width() + five.width() + 3 + week.width() <= self.width {
                row.spans.extend(five.spans);
                row.push_span(Span::styled(" │ ", style(self.cfg, "track")));
                row.spans.extend(week.spans);
                // Keep all three meters together when shorter bars are enough.
                if bars == 10 && context.width() + 3 + row.width() > self.width {
                    let compact = self.context(s, 6);
                    let (short, weekly) = pair(6, true);
                    if compact.width() + 3 + 6 + short.width() + 3 + weekly.width() <= self.width {
                        context = compact;
                        continue;
                    }
                }
                self.append(&mut context, " │ ", row);
                self.push(context);
                return;
            }
        }
        let (five, week) = pair(10, true);
        self.push(context);
        for mut item in [five, week] {
            if item.width() + 6 <= self.width {
                item.spans
                    .insert(0, Span::styled("Usage ", style(self.cfg, "label")));
            }
            self.push(item);
        }
    }

    fn context(&self, s: &Snapshot, size: usize) -> Row {
        let d = &self.cfg.display;
        let m = &s.metrics;
        let used = m.context_used_pct;
        let value = context_text(m, d, Some(self.width));
        let key = match used {
            Some(85..) => "critical",
            Some(70..) => "warning",
            _ => "context",
        };
        let amount = Span::styled(value, style(self.cfg, key).add_modifier(Modifier::BOLD));
        if amount.width() + 8 > self.width {
            return Line::from(amount);
        }
        let mut row = Line::from(Span::styled("Context ", style(self.cfg, "label")));
        let bar = self.bar(used, size, key);
        if d.show_context_bar && bar.width() + amount.width() + 8 <= self.width {
            row.spans.extend(bar.spans);
        }
        row.push_span(amount);
        row
    }

    fn git(&self, s: &Snapshot) -> Vec<Row> {
        let cfg = self.cfg;
        let opts = &cfg.git_status;
        if !opts.enabled {
            return vec![];
        }
        let Some(g) = s.metrics.git.as_deref() else {
            return vec![];
        };
        let mut branch = g.branch.clone().unwrap_or_else(|| "—".into());
        let key = if opts.protected_branches.contains(&branch) {
            "critical"
        } else {
            "gitBranch"
        };
        let counts = [g.modified, g.added, g.deleted, g.untracked];
        if opts.show_dirty && counts.into_iter().flatten().any(|n| n > 0) {
            branch.push('*');
        }
        let mut row = Line::from(Span::styled("git:(", style(cfg, "git")));
        row.push_span(Span::styled(branch, style(cfg, key)));
        if opts.show_ahead_behind {
            if let Some(n @ 1..) = g.ahead {
                let key = if opts.push_critical_threshold > 0 && n >= opts.push_critical_threshold {
                    "critical"
                } else if opts.push_warning_threshold > 0 && n >= opts.push_warning_threshold {
                    "warning"
                } else {
                    "gitBranch"
                };
                row.push_span(Span::styled(format!(" ↑{n}"), style(cfg, key)));
            }
            if let Some(n @ 1..) = g.behind {
                row.push_span(Span::styled(format!(" ↓{n}"), style(cfg, "gitBranch")));
            }
        }
        if opts.show_file_stats
            && let (Some(added), Some(removed)) = (g.insertions, g.deletions)
            && (added > 0 || removed > 0)
        {
            row.push_span(Span::styled(
                format!(" [+{added} -{removed}]"),
                style(cfg, "gitBranch"),
            ));
        }
        row.push_span(Span::styled(")", style(cfg, "git")));
        if opts.show_worktree
            && let Some(name) = s.metrics.session.as_ref().and_then(|s| s.worktree.as_ref())
        {
            row.push_span(Span::styled(format!(" ⎇ {name}"), style(cfg, "git")));
        }
        if opts.branch_overflow == "wrap" && row.width() > self.width {
            wrap(row, self.width)
        } else {
            vec![row]
        }
    }

    fn header(&mut self, s: &Snapshot, session: &Session, h: &History) {
        let cfg = self.cfg;
        let d = &cfg.display;
        let mut line = Row::default();
        if d.show_model {
            let model = number(session.model.as_ref());
            let effort = session
                .effort
                .as_deref()
                .filter(|_| d.show_effort_level)
                .map(|e| {
                    let symbol = match e {
                        "low" | "minimal" => "○",
                        "medium" => "◔",
                        "high" => "◑",
                        "xhigh" | "extra" => "◕",
                        "max" => "●",
                        _ => return format!(" {e}"),
                    };
                    format!(" {symbol} {e}")
                })
                .unwrap_or_default();
            line.push_span(Span::styled(
                format!("[{model}{effort}]"),
                style(cfg, "model").add_modifier(Modifier::BOLD),
            ));
        }
        if d.show_project
            && let Some(path) = &session.project
        {
            let path = fit(path, self.width, true);
            self.append(&mut line, " ", Span::styled(path, style(cfg, "project")));
        }
        for git in self.git(s) {
            self.append(&mut line, " ", git);
        }
        if d.show_session_name
            && let Some(name) = &session.name
        {
            self.append(
                &mut line,
                " │ ",
                format!("\"{}\"", fit(name, self.width.saturating_sub(2), false)),
            );
        }
        let mut details = Vec::<Row>::new();
        if d.full_panel {
            if let Some(version) = &h.cli_version {
                details.push(format!("Codex v{}", version.trim_start_matches('v')).into());
            }
            if d.show_duration
                && let Some(start) = h.started_at
            {
                details.push(format!("⏱ {}", duration(self.now.saturating_sub(start))).into());
            }
            if d.show_speed
                && let Some(speed) = s.metrics.output_per_second(self.now * 1000)
            {
                details.push(format!("out: {speed:.1} tok/s").into());
            }
        }
        if d.show_auth {
            let mut auth = vec![];
            if let Some(t) = &session.headline {
                auth.push(t.as_str());
            }
            if d.show_auth_user
                && let Some(t) = &session.account_label
            {
                auth.push(t);
            }
            if !auth.is_empty() {
                details.push(Span::styled(auth.join(" · "), style(cfg, "project")).into());
            }
        }
        // Move the whole session summary down before wrapping individual fields.
        let extra: usize = details.iter().map(|field| 3 + field.width()).sum();
        if !line.spans.is_empty() && line.width() + extra > self.width {
            self.push(std::mem::take(&mut line));
        }
        for field in details {
            self.append(&mut line, " │ ", field);
        }
        if !line.spans.is_empty() {
            self.push(line);
        }
        if cfg.git_status.enabled
            && cfg.git_status.show_file_stats
            && let Some(git) = &s.metrics.git
        {
            let mut files = Row::default();
            for file in &git.files {
                let diff = format!("(+{} -{})", file.added, file.removed);
                let name = fit(
                    &file.name,
                    self.width.saturating_sub(1 + diff.width()),
                    true,
                );
                let text = format!("~{name}{diff}");
                self.append(&mut files, " ", Span::styled(text, style(cfg, "gitBranch")));
            }
            if git.more_files > 0 {
                self.append(&mut files, " ", format!("+{} more", git.more_files));
            }
            if !files.spans.is_empty() {
                self.push(files);
            }
        }
    }

    fn resources(&mut self, s: &Snapshot, session: &Session) {
        let d = &self.cfg.display;
        let mut fields: Vec<Row> = vec![];
        if d.show_cache_hit_rate {
            let hit = match (session.cache_read_tokens, session.input_tokens) {
                (Some(r), Some(n)) if n > 0 && r <= n => {
                    format!("{:.1}%", r as f64 * 100.0 / n as f64)
                }
                _ => number(s.metrics.cache_hit_pct.map(|n| format!("{n}%"))),
            };
            fields.push((format!("Cache hit {hit}")).into());
        }
        if d.show_prompt_cache {
            if !d.show_session_tokens
                && let Some(n) = session.cache_read_tokens
            {
                fields.push((format!("Cache read {}", tokens(Some(n)))).into());
            }
            if let Some(n @ 1..) = session.cache_write_tokens {
                fields.push((format!("Cache write {}", tokens(Some(n)))).into());
            }
            if let Some(n @ 1..) = session.other_input_tokens
                && !d.show_session_tokens
            {
                fields.push((format!("Other input {}", tokens(Some(n)))).into());
            }
        }
        if d.full_panel
            && d.show_memory_usage
            && let Some((used, total)) = memory()
        {
            let pct = (100.0 * used / total).round() as u8;
            let bar = self.bar(Some(pct), 10, "label");
            let value = format!("{used:.1} GB / {total:.0} GB ({pct}%)");
            if 11 + bar.width() + value.width() <= self.width {
                let mut row = Row::from("Approx RAM ");
                row.spans.extend(bar.spans);
                row.push_span(value);
                fields.push(row);
            } else if 11 + value.width() <= self.width {
                fields.push((format!("Approx RAM {value}")).into());
            } else {
                fields.push((format!("RAM {pct}%")).into());
            }
        }
        if d.show_cost {
            fields.push(
                (format!(
                    "Cost {}",
                    number(
                        session
                            .cost_usd
                            .as_ref()
                            .and_then(|v| v.as_f64())
                            .map(|v| format!("~${v:.2}"))
                    )
                ))
                .into(),
            );
            if let Some(credits) = &session.credits {
                fields.push((format!("Credits {credits}")).into());
            }
        }
        if d.show_session_tokens {
            let total = session
                .input_tokens
                .and_then(|n| n.checked_add(session.output_tokens?));
            let cached = session.cache_read_tokens.filter(|_| d.show_prompt_cache);
            let input = session
                .input_tokens
                .and_then(|n| n.checked_sub(cached.unwrap_or(0)));
            let mut parts = vec![format!("in: {}", tokens(input))];
            if cached.is_some() {
                parts.push(format!("cache: {}", tokens(cached)));
            }
            parts.push(format!("out: {}", tokens(session.output_tokens)));
            let total = format!("Tokens {}", tokens(total));
            let summary = format!("{total} ({})", parts.join(", "));
            if summary.width() <= self.width {
                fields.push((summary).into());
            } else {
                fields.push((total).into());
                fields.extend(parts.into_iter().map(Row::from));
            }
        }
        self.group(fields);
    }

    fn session_info(&mut self, h: &History) {
        let d = &self.cfg.display;
        let mut status = vec![];
        if d.show_mcp
            && let Some(calls) = h.mcp
        {
            status.push(count(calls, "MCP call"));
        }
        if h.active_since.is_some() {
            status.push("◐ active".into());
        } else if h.turns.is_some() {
            status.push("○ idle".into());
        }
        if let Some(mode) = &h.approval {
            status.push(format!("perm: {mode}"));
        }
        if let Some(mode) = &h.sandbox {
            status.push(format!("sandbox: {mode}"));
        }
        if let Some(n) = h.turns {
            status.push(count(n, "turn"));
        }
        if d.show_compactions
            && let Some(n @ 1..) = h.compactions
        {
            status.push(count(n, "compaction"));
        }
        if d.show_agents
            && let Some(n @ 1..) = h.agents
        {
            status.push(count(n, "agent"));
        }
        if d.show_todos {
            if let Some(n @ 1..) = h.plans {
                status.push(count(n, "plan"));
            }
            if h.goal_status.is_some() || h.goal_tokens.is_some() || h.goal_budget.is_some() {
                status.push(format!(
                    "Goal {} {}/{}",
                    number(h.goal_status.as_ref()),
                    number(h.goal_tokens),
                    number(h.goal_budget)
                ));
            }
        }
        self.group(status);
        let mut times = vec![];
        if d.show_session_start_date
            && let Some(at) = h.started_at
        {
            times.push(format!("Started: {}", clock(at, d, true)));
        }
        if d.show_last_response_at
            && let Some(at) = h.finished_at
        {
            times.push(format!(
                "Last {} ago",
                duration(self.now.saturating_sub(at))
            ));
        }
        self.group(times);
    }

    fn activity(&mut self, h: &History) {
        let d = &self.cfg.display;
        let mut tools = Row::default();
        if d.show_tools {
            for result in &h.tool_results {
                let (icon, color) = match result.status.as_str() {
                    "completed" => ("✓ ", "usage"),
                    "failed" => ("✗ ", "critical"),
                    "inProgress" => ("◐ ", "warning"),
                    _ => ("", "label"),
                };
                self.append(
                    &mut tools,
                    " │ ",
                    Span::styled(
                        format!("{icon}{} ×{}", result.tool, result.count),
                        style(self.cfg, color),
                    ),
                );
            }
            if h.tool_results.is_empty() {
                for (name, count) in [
                    ("run_command", h.shell),
                    ("edit_file", h.edits),
                    ("web_search", h.searches),
                    ("dynamic", h.dynamic),
                ] {
                    if let Some(n @ 1..) = count {
                        self.append(&mut tools, " │ ", format!("{name} ×{n}"));
                    }
                }
            }
        }
        for (show, label, count, names) in [
            (d.show_skills, "Skills", h.skills, &h.skill_names),
            (d.show_mcp, "MCPs", h.mcp, &h.mcp_names),
        ] {
            if !show {
                continue;
            }
            if !names.is_empty() {
                let title = format!("{label} ({}):", names.len());
                let summary = format!("{title} {}", names.join(", "));
                if summary.width() <= self.width {
                    self.append(&mut tools, " │ ", summary);
                } else {
                    self.append(&mut tools, " │ ", title);
                    for (i, name) in names.iter().enumerate() {
                        self.append(&mut tools, if i == 0 { " " } else { ", " }, name.clone());
                    }
                }
            } else if let Some(n @ 1..) = count {
                self.append(&mut tools, " │ ", format!("{label} ({n})"));
            }
        }
        if !tools.spans.is_empty() {
            self.push(tools);
        }
    }

    fn build(mut self, s: &Snapshot, height: usize) -> Page {
        let d = &self.cfg.display;
        let empty = Session::default();
        let session = s.metrics.session.as_deref().unwrap_or(&empty);
        let history = History::default();
        let h = s.metrics.history.as_deref().unwrap_or(&history);
        self.header(s, session, h);
        let header = self.rows.len();
        self.meters(s);
        // Long paths and file lists must not push the meters off page one.
        if header > 1 && (height < 6 || self.rows.len() > height) {
            self.rows[1..].rotate_left(header - 1);
        }
        self.resources(s, session);
        if d.full_panel {
            self.session_info(h);
            let start = self.rows.len();
            self.activity(h);
            // A divider should never occupy the last row or create a page.
            if self.rows.len() > start
                && start % height + 1 < height
                && !self.rows.len().is_multiple_of(height)
            {
                self.rows.insert(
                    start,
                    Line::from(Span::styled(
                        "─".repeat(self.width),
                        style(self.cfg, "track"),
                    )),
                );
            }
        }
        self.rows
    }
}

pub fn pages(snapshot: &Snapshot, size: (u16, u16), settings: &Settings) -> Vec<Page> {
    paginate(snapshot, size, settings, false)
}

fn paginate(snapshot: &Snapshot, size: (u16, u16), settings: &Settings, idle: bool) -> Vec<Page> {
    let (width, height) = (usize::from(size.0.max(1)), usize::from(size.1.max(1)));
    let now = OffsetDateTime::now_utc().unix_timestamp().max(0) as u64;
    let build = |width| {
        Layout {
            cfg: settings,
            width,
            now,
            rows: vec![],
        }
        .build(snapshot, height)
    };
    let mut rows = build(width);
    let reserve = if width >= 24 {
        9
    } else if width >= 7 {
        6
    } else {
        0
    };
    let paged = rows.len() > height;
    if paged && reserve > 0 {
        rows = build(width - reserve);
    }
    let mut stamp = None;
    if idle {
        let at = snapshot
            .collected_at
            .split_once('T')
            .map(|(_, time)| time)
            .unwrap_or(&snapshot.collected_at);
        let at = at.split('.').next().unwrap_or(at).trim_end_matches('Z');
        // If any page would lose data, put the timestamp in its own row.
        let full = format!("Updated {at} UTC");
        let available = if paged { width - reserve } else { width };
        if width < 60
            || rows.chunks(height).any(|chunk| {
                chunk
                    .last()
                    .is_some_and(|last| last.width() + 1 + full.width() > available)
            })
        {
            if !paged && rows.len() == height && reserve > 0 {
                rows = build(width - reserve);
            }
            let space = width - reserve;
            let label = match space {
                _ if full.width() <= space => full,
                _ if at.width() + 6 <= space => format!("◷ {at} UTC"),
                _ => fit(at, space, false),
            };
            rows.push(Line::from(Span::styled(label, style(settings, "warning"))));
        } else {
            stamp = Some(full);
        }
    }
    let total = rows.len().div_ceil(height);
    rows.chunks(height)
        .enumerate()
        .map(|(i, chunk)| {
            let mut page = chunk.to_vec();
            let mut badge = format!("{}/{total}", i + 1);
            if width >= 24 {
                badge.insert_str(0, "F8 ");
            }
            let show = total > 1 && badge.len() + 1 < width;
            let space = if show { width - badge.len() - 1 } else { width };
            let last = page.last_mut().unwrap();
            if let Some(stamp) = &stamp {
                last.push_span(" ".repeat(space.saturating_sub(stamp.width() + last.width())));
                last.push_span(Span::styled(stamp.clone(), style(settings, "warning")));
            }
            if show {
                clip(last, space);
                last.push_span(" ".repeat(width - badge.len() - last.width()));
                last.push_span(Span::styled(
                    badge,
                    style(settings, "label").add_modifier(Modifier::BOLD),
                ));
            }
            page
        })
        .collect()
}

/// Retain the visible lines and their terminal cells. Even an empty draw on
/// Crossterm writes style resets, so skip the backend entirely for empty diffs.
#[derive(Default)]
struct Screen {
    area: Rect,
    rows: Vec<(Row, Buffer)>,
}

impl Screen {
    fn update<B: Backend>(
        &mut self,
        terminal: &mut Terminal<B>,
        area: Rect,
        mut page: Page,
    ) -> Result<(), B::Error> {
        if self.area.is_empty() {
            terminal.hide_cursor()?;
        }
        if self.area != area {
            // Ratatui clears the viewport on a real resize.
            self.area = area;
            self.rows = area
                .rows()
                .map(|r| (Row::default(), Buffer::empty(r)))
                .collect();
        }

        // Missing rows on a shorter page must erase the previous text.
        page.resize_with(self.rows.len(), Row::default);
        let mut changes = Vec::new();
        for (i, line) in page.into_iter().enumerate() {
            let (old, cells) = &self.rows[i];
            if *old != line {
                let mut next = Buffer::empty(cells.area);
                (&line).render(cells.area, &mut next);
                changes.push((i, line, next));
            }
        }
        let mut updates = changes
            .iter()
            .flat_map(|(i, _, next)| self.rows[*i].1.diff_iter(next))
            .peekable();
        if updates.peek().is_some() {
            let backend = terminal.backend_mut();
            backend.draw(updates)?;
            backend.flush()?;
        }
        for (i, line, cells) in changes {
            self.rows[i] = (line, cells);
        }
        Ok(())
    }
}

#[derive(Default)]
struct Panel {
    current: Option<Snapshot>,
    page: usize,
    idle_at: Option<Instant>,
    tick_at: Option<Instant>,
    screen: Screen,
}

impl Panel {
    fn ticking(s: &Snapshot, d: &Display) -> bool {
        let m = &s.metrics;
        let now = OffsetDateTime::now_utc().unix_timestamp().max(0) as u64;
        (d.show_usage
            && (d.time_format != "absolute" || d.usage_pace)
            && [m.usage_5h_reset_at, m.usage_week_reset_at]
                .into_iter()
                .flatten()
                .any(|at| at > now))
            || (d.full_panel
                && m.history.as_ref().is_some_and(|h| {
                    (d.show_duration && h.started_at.is_some())
                        || (d.show_last_response_at && h.finished_at.is_some())
                        || (d.show_speed && h.active_since.is_some())
                }))
    }

    fn redraw<B: Backend>(
        &mut self,
        terminal: &mut Terminal<B>,
        cfg: &Settings,
        next: bool,
    ) -> io::Result<()> {
        terminal
            .autoresize()
            .map_err(|_| io::Error::other("panel resize failed"))?;
        let area = terminal.get_frame().area();
        if area.is_empty() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let Some(s) = &self.current else {
            return self
                .screen
                .update(terminal, area, Vec::new())
                .map_err(|_| io::Error::other("panel draw failed"));
        };
        let mut all = paginate(s, (area.width, area.height), cfg, self.idle_at.is_none());
        self.tick_at =
            Self::ticking(s, &cfg.display).then(|| Instant::now() + Duration::from_secs(1));
        self.page = self.page.min(all.len() - 1);
        if next {
            self.page = (self.page + 1) % all.len();
        }
        self.screen
            .update(terminal, area, all.swap_remove(self.page))
            .map_err(|_| io::Error::other("panel draw failed"))
    }
}

const WRITE: Duration = Duration::from_millis(100);
async fn send(socket: &mut UnixStream, frame: Frame) -> io::Result<()> {
    timeout(WRITE, socket.write_all(&frame.encode()?)).await?
}

async fn serve<B: Backend>(
    control: &mut UnixStream,
    data: PathBuf,
    cfg: &Settings,
    terminal: &mut Terminal<B>,
    mut events: impl Stream<Item = io::Result<Event>> + Unpin,
) -> io::Result<()> {
    let listener = UnixListener::bind(data)?;
    let mut panel = Panel::default();
    panel.redraw(terminal, cfg, false)?;
    send(
        control,
        Frame::Control {
            message: Control::Ready,
        },
    )
    .await?;
    let mut supervisor = Decoder::new(Channel::Control, Role::Supervisor);
    let mut socket: Option<UnixStream> = None;
    let mut provider = Decoder::new(Channel::Data, Role::Provider);
    let mut commands = [0; 256];
    let mut buf = [0; 4096];
    loop {
        let timer = async {
            if let Some(at) = panel.idle_at.into_iter().chain(panel.tick_at).min() {
                sleep_until(at).await
            } else {
                pending().await
            }
        };
        tokio::select! {
            n = control.read(&mut commands) => {
                let n = n?;
                if n == 0 { return Ok(()) }
                for msg in supervisor.push(&commands[..n])? {
                    match msg {
                        Frame::Control { message: Control::End(_) } => return Ok(()),
                        // Older supervisors may still send a startup warning.
                        Frame::Control { message: Control::SlowRegistration } => {},
                        // Visibility is enforced by the supervisor and authorized provider.
                        Frame::Control { message: Control::Visibility(_) } => {},
                        _ => return Err(io::ErrorKind::InvalidData.into()),
                    }
                }
            }
            accepted = listener.accept() => {
                socket = Some(accepted?.0);
                provider = Decoder::new(Channel::Data, Role::Provider);
            }
            n = async { socket.as_mut().unwrap().read(&mut buf).await }, if socket.is_some() => {
                let n = match n {
                    Ok(0) | Err(_) => {
                        socket = None;
                        continue;
                    }
                    Ok(n) => n,
                };
                for frame in provider.push(&buf[..n])? {
                    let Frame::Snapshot(s) = frame else { unreachable!() };
                    if panel.current.as_ref().is_none_or(|old| {
                        old.key.generation != s.key.generation || old.thread != s.thread
                    }) {
                        panel.page = 0;
                    }
                    let key = s.key.clone();
                    panel.current = Some(s);
                    panel.idle_at = Some(Instant::now() + Duration::from_secs(15));
                    panel.redraw(terminal, cfg, false)?;
                    // The sender may intentionally close the stream on a generation change.
                    if let Err(e) = send(socket.as_mut().unwrap(), Frame::Ack(key)).await {
                        if matches!(e.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset) {
                            socket = None;
                            break;
                        }
                        return Err(e);
                    }
                }
            }
            event = events.next() => match event.transpose()? {
                Some(Event::Key(key)) if key.code == KeyCode::F(8) && key.kind == KeyEventKind::Press => {
                    panel.redraw(terminal, cfg, true)?;
                }
                Some(Event::Resize(..)) => panel.redraw(terminal, cfg, false)?,
                None => return Err(io::ErrorKind::UnexpectedEof.into()),
                _ => {}
            },
            _ = timer => {
                panel.tick_at = None;
                if panel.idle_at.is_some_and(|at| at <= Instant::now()) {
                    panel.idle_at = None;
                }
                panel.redraw(terminal, cfg, false)?;
            }
        }
    }
}

/// The supervisor owns the data path and removes it after the instance exits.
pub async fn run_panel_io<B: Backend>(
    mut control: UnixStream,
    data: PathBuf,
    settings: Settings,
    terminal: &mut Terminal<B>,
    events: impl Stream<Item = io::Result<Event>> + Unpin,
) -> io::Result<()> {
    let result = serve(&mut control, data, &settings, terminal, events).await;
    if result.is_err() {
        let _ = send(
            &mut control,
            Frame::Control {
                message: Control::Fault,
            },
        )
        .await;
    }
    result
}

pub async fn run_panel(control: UnixStream, data: PathBuf, settings: Settings) -> io::Result<()> {
    struct Raw;
    impl Drop for Raw {
        fn drop(&mut self) {
            let _ = disable_raw_mode();
        }
    }
    enable_raw_mode()?;
    let _raw = Raw;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    terminal.clear()?;
    run_panel_io(control, data, settings, &mut terminal, EventStream::new()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::Key;
    use ratatui::backend::TestBackend;

    #[test]
    fn ticking_values_keep_the_following_fields_in_place() {
        for (before, after) in [
            (9, 10),
            (69, 70),
            (119, 120),
            (4140, 4200),
            (118800, 122400),
        ] {
            assert_eq!(
                duration(before).width(),
                duration(after).width(),
                "{before} -> {after}"
            );
        }
    }

    #[test]
    fn shorter_page_erases_wide_glyphs_and_missing_rows() {
        let mut term = Terminal::new(TestBackend::new(12, 3)).unwrap();
        let area = term.get_frame().area();
        let mut screen = Screen::default();
        screen
            .update(&mut term, area, vec!["工具 100%".into(), "old".into()])
            .unwrap();
        screen.update(&mut term, area, vec!["X".into()]).unwrap();
        term.backend()
            .assert_buffer_lines(["X           ", "            ", "            "]);
    }

    #[test]
    fn resize_clamps_the_page_to_the_new_range() {
        let s = Snapshot {
            thread: "probe".into(),
            collected_at: "12:00".into(),
            key: Key {
                connection: "c1".into(),
                generation: 1,
                seq: 1,
            },
            metrics: Default::default(),
        };
        let mut panel = Panel {
            current: Some(s),
            idle_at: Some(Instant::now()),
            ..Default::default()
        };
        let mut term = Terminal::new(TestBackend::new(1, 1)).unwrap();
        let cfg = Settings::default();
        for _ in 0..5 {
            panel.redraw(&mut term, &cfg, true).unwrap();
        }
        assert_eq!(panel.page, 5);
        term.backend_mut().resize(204, 2);
        panel.redraw(&mut term, &cfg, false).unwrap();
        assert_eq!(panel.page, 1);
        term.backend_mut().resize(204, 10);
        panel.redraw(&mut term, &cfg, false).unwrap();
        assert_eq!(panel.page, 0);
    }
}
