//! Ratatui lower pane. Only a successfully displayed snapshot gets an ACK.
use crate::{
    metrics::{Display, Settings},
    wire::{Channel, Control, Decoder, Frame, Role, Snapshot},
};
use crossterm::{
    event::{Event, EventStream, KeyCode, KeyEventKind},
    terminal::{disable_raw_mode, enable_raw_mode},
};
use futures_util::{Stream, StreamExt};
use ratatui::{
    Terminal,
    backend::{Backend, CrosstermBackend},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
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

fn number<T: ToString>(n: Option<T>) -> String {
    n.map(|v| v.to_string()).unwrap_or_else(|| "—".into())
}

fn percent(n: Option<u8>, unit: &str) -> String {
    number(n.map(|n| format!("{n}% {unit}")))
}

fn duration(s: u64) -> String {
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h{:02}m", s / 3600, s % 3600 / 60),
        _ => format!("{}d{}h", s / 86400, s % 86400 / 3600),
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
        format!("{:02}/{:02} ", t.month() as u8, t.day())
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

struct Layout<'a> {
    cfg: &'a Settings,
    width: usize,
    now: u64,
    rows: Page,
}
impl Layout<'_> {
    fn field(&self, label: &str, value: impl Into<Row>) -> Row {
        let mut row = value.into();
        let prefix = if self.width >= 22 {
            format!("{label:<10}")
        } else if self.width > label.width() + 3 {
            format!("{label} ")
        } else {
            String::new()
        };
        if !prefix.is_empty() {
            row.spans
                .insert(0, Span::styled(prefix, style(self.cfg, "label")));
        }
        row
    }

    // Keep related columns together on wide panes, then split before paginating.
    fn group(&mut self, fields: Vec<Row>) {
        if fields.is_empty() {
            return;
        }
        let cell = self.width / fields.len();
        let need = fields.iter().map(Row::width).sum::<usize>() + 2 * (fields.len() - 1);
        if fields.len() > 1 && need <= self.width {
            let aligned = fields.iter().all(|f| f.width() + 2 <= cell);
            let gap = 2 + (self.width - need) / (fields.len() - 1);
            let mut line = Line::default();
            for (i, f) in fields.into_iter().enumerate() {
                if i > 0 {
                    let pad = if aligned {
                        i * cell - line.width()
                    } else {
                        gap
                    };
                    line.push_span(" ".repeat(pad));
                }
                line.spans.extend(f.spans);
            }
            self.rows.push(line);
        } else {
            for mut f in fields {
                clip(&mut f, self.width);
                self.rows.push(f);
            }
        }
    }

    fn bar(&self, value: Option<u8>, size: usize) -> String {
        let Some(p) = value else { return String::new() };
        let full = (usize::from(p.min(100)) * size + 50) / 100;
        let fill = |key: &str, n| self.cfg.colors[key].repeat(n);
        fill("barFilled", full) + &fill("barEmpty", size - full) + " "
    }

    fn usage(&mut self, s: &Snapshot) {
        let m = &s.metrics;
        let d = &self.cfg.display;
        if !d.show_usage {
            return;
        }
        let pair = |bars: bool, pace: bool| {
            let mut items = vec![];
            for (name, left, reset, window) in [
                ("5h", m.usage_5h_left_pct, m.usage_5h_reset_at, 18000u64),
                (
                    "Weekly",
                    m.usage_week_left_pct,
                    m.usage_week_reset_at,
                    604800,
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
                    let time = match d.time_format.as_str() {
                        "absolute" => absolute,
                        "both" | "elapsedAndAbsolute" => format!("{relative} ({absolute})"),
                        _ => relative,
                    };
                    suffix += if d.show_reset_label { " ↻ " } else { " " };
                    suffix += &time;
                    if pace
                        && d.usage_pace
                        && let Some(p) = used
                    {
                        let expected = 100 * (window.saturating_sub(remain)) / window;
                        suffix += &format!(" {:+}% pace", i64::from(p) - expected as i64);
                    }
                }
                let bar = self.bar(p, 10);
                if bars
                    && d.usage_bar_enabled
                    && value.width() + suffix.width() + bar.width() + 10 <= self.width
                {
                    value = format!("{name} {bar}{}", percent(p, unit));
                }
                if value.width() > self.width {
                    let short = if name == "Weekly" { "W" } else { name };
                    value = format!("{short} {}", percent(p, unit));
                    if value.width() > self.width {
                        value = percent(p, unit);
                    }
                }
                let mut row = Line::from(Span::styled(value, style(self.cfg, key)));
                if !suffix.is_empty() {
                    row.push_span(Span::styled(suffix, style(self.cfg, "label")));
                }
                items.push(row);
            }
            let week = items.pop().unwrap();
            let row = items.pop().unwrap();
            (row, week)
        };
        for (bars, pace) in [(true, true), (false, true), (false, false)] {
            let (five, week) = pair(bars, pace);
            let mut row = self.field("◷ Usage", five);
            if row.width() + 3 + week.width() <= self.width {
                row.push_span(Span::styled(" │ ", style(self.cfg, "label")));
                row.spans.extend(week.spans);
                self.rows.push(row);
                return;
            }
        }
        let (five, week) = pair(true, true);
        for item in [five, week] {
            let row = if item.width() + 10 <= self.width {
                self.field("◷ Usage", item)
            } else {
                item
            };
            self.group(vec![row]);
        }
    }

    fn context(&self, s: &Snapshot) -> Row {
        let d = &self.cfg.display;
        let m = &s.metrics;
        let session = m.session.as_deref();
        let tokens = format!(
            "{}/{}",
            number(session.and_then(|v| v.context_tokens)),
            number(session.and_then(|v| v.context_window))
        );
        let used = m.context_used_pct;
        let value = match d.context_value.as_str() {
            "remaining" => percent(used.map(|p| 100u8.saturating_sub(p)), "left"),
            "percent" => percent(used, "used"),
            "tokens" => format!("{tokens} tokens"),
            _ => format!("{} ({tokens})", percent(used, "used")),
        };
        let bar = self.bar(used, 20);
        let value = if d.show_context_bar && bar.width() + value.width() + 10 <= self.width {
            bar + &value
        } else {
            value
        };
        let key = match used {
            Some(85..) => "critical",
            Some(70..) => "warning",
            _ => "context",
        };
        let amount = Span::styled(value, style(self.cfg, key));
        if self.width < 21 || amount.width() + 10 > self.width {
            Line::from(amount)
        } else {
            self.field("◌ Context", amount)
        }
    }

    fn git(&self, s: &Snapshot) -> Vec<Row> {
        let cfg = self.cfg;
        let opts = &cfg.git_status;
        if !opts.enabled {
            return vec![];
        }
        let Some(g) = s.metrics.git.as_deref() else {
            return vec![self.field("⑂ Git", "—")];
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
        let mut row = self.field("⑂ Git", Span::styled("git:(", style(cfg, "git")));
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

    fn details(&mut self, s: &Snapshot, project: Vec<Row>) {
        let m = &s.metrics;
        let d = &self.cfg.display;
        let empty = Default::default();
        let session = m.session.as_deref().unwrap_or(&empty);
        let unknown = Default::default();
        let h = m.history.as_deref().unwrap_or(&unknown);
        let mut tokens = vec![];
        if d.show_session_tokens {
            let total = session
                .input_tokens
                .and_then(|n| n.checked_add(session.output_tokens?));
            tokens.push(self.field(
                "ⓘ Tokens",
                format!(
                    "↓ {} in │ ↑ {} out │ {} total",
                    number(session.input_tokens),
                    number(session.output_tokens),
                    number(total)
                ),
            ));
        }
        let mut cache = vec![];
        if d.show_prompt_cache {
            cache.push(format!(
                "read {} │ write {} │ other {}",
                number(session.cache_read_tokens),
                number(session.cache_write_tokens),
                number(session.other_input_tokens)
            ));
        }
        if d.show_cache_hit_rate {
            cache.push(format!(
                "hit {}",
                number(m.cache_hit_pct.map(|n| format!("{n}%")))
            ));
        }
        if !cache.is_empty() {
            tokens.push(self.field("ⓘ Cache", cache.join(" │ ")));
        }
        self.group(tokens);
        self.group(project);
        let mut session_fields = vec![];
        if d.show_session_name {
            session_fields.push(self.field("ⓘ Session", number(session.name.as_ref())));
        }
        if d.full_panel {
            session_fields.push(self.field("ⓘ Thread", s.thread.clone()));
        }
        self.group(session_fields);

        if d.full_panel {
            let mut times = vec![];
            if d.show_session_start_date {
                times.push(number(h.started_at.map(|at| clock(at, d, true))));
            }
            if d.show_duration {
                times.push(format!(
                    "age {}",
                    number(h.started_at.map(|at| duration(self.now.saturating_sub(at))))
                ));
            }
            if d.show_last_response_at {
                times.push(format!(
                    "last {}",
                    number(h.finished_at.map(|at| clock(at, d, false)))
                ));
            }
            let mut timing = vec![];
            if !times.is_empty() {
                timing.push(self.field("ⓘ Time", times.join(" │ ")));
            }
            let mut turns = vec![format!("{} turns", number(h.turns))];
            if d.show_duration {
                turns.push(format!(
                    "active {}",
                    number(h.elapsed_ms.map(|ms| duration(ms / 1000)))
                ));
            }
            if d.show_speed {
                turns.push(format!(
                    "avg {} out/s",
                    number(
                        m.output_per_second(self.now * 1000)
                            .map(|v| format!("{v:.1}"))
                    )
                ));
            }
            if d.show_compactions {
                turns.push(format!("compactions {}", number(h.compactions)));
            }
            timing.push(self.field("ⓘ Turns", turns.join(" │ ")));
            self.group(timing);

            let mut tools = vec![];
            if d.show_tools {
                tools.push(self.field(
                    "ⓘ Tools",
                    format!(
                        "shell {} │ edits {} │ search {} │ other {}",
                        number(h.shell),
                        number(h.edits),
                        number(h.searches),
                        number(h.dynamic)
                    ),
                ));
            }
            if d.show_agents {
                tools.push(self.field("ⓘ Agents", format!("spawned {}", number(h.agents))));
            }
            if d.show_mcp {
                tools.push(self.field("ⓘ MCP", format!("calls {}", number(h.mcp))));
            }
            if d.show_skills {
                tools.push(self.field("ⓘ Skills", format!("invocations {}", number(h.skills))));
            }
            self.group(tools);
        }
        let mut bottom = vec![];
        if d.full_panel && d.show_todos {
            let mut tasks = format!("plans {}", number(h.plans));
            if h.goal_status.is_some() || h.goal_tokens.is_some() || h.goal_budget.is_some() {
                tasks += &format!(
                    " │ {} {}/{}",
                    number(h.goal_status.as_ref()),
                    number(h.goal_tokens),
                    number(h.goal_budget)
                );
            }
            bottom.push(self.field("ⓘ Tasks", tasks));
        }
        if d.show_cost {
            bottom.push(self.field(
                "ⓘ Cost",
                format!(
                    "USD {} │ credits {}",
                    number(session.cost_usd.as_ref()),
                    number(session.credits.as_ref())
                ),
            ));
        }
        self.group(bottom);
    }

    fn build(mut self, s: &Snapshot, height: usize) -> Page {
        let cfg = self.cfg;
        let d = &cfg.display;
        let session = s.metrics.session.as_deref();
        if d.show_model {
            let model = number(session.and_then(|v| v.model.as_ref()));
            let effort = session
                .and_then(|v| v.effort.as_deref())
                .filter(|_| d.show_effort_level)
                .map(|e| format!(" ◑ {e}"))
                .unwrap_or_default();
            self.group(vec![self.field(
                "◈ Model",
                Span::styled(
                    format!("[{model}{effort}]"),
                    style(cfg, "model").add_modifier(Modifier::BOLD),
                ),
            )]);
        }
        let mut project = vec![];
        let mut auth = vec![];
        if let Some(v) = session
            && d.show_auth
        {
            if let Some(t) = &v.headline {
                auth.push(t.as_str());
            }
            if d.show_auth_user
                && let Some(t) = &v.account_label
            {
                auth.push(t.as_str());
            }
        }
        if d.show_project || !auth.is_empty() {
            let mut text = auth.join(" │ ");
            if d.show_project {
                if !text.is_empty() {
                    text.insert_str(0, " │ ");
                }
                let path = number(session.and_then(|v| v.project.as_ref()));
                let budget = self
                    .width
                    .saturating_sub(self.field("⑂ Project", "").width() + text.width());
                text.insert_str(0, &fit(&path, budget, true));
            }
            project.push(self.field("⑂ Project", Span::styled(text, style(cfg, "project"))));
        }
        let tall = height >= 6;
        if tall {
            self.group(std::mem::take(&mut project));
        }
        self.usage(s);
        let mut git = self.git(s);
        if tall && git.len() <= 1 {
            let context = self.context(s);
            if let Some(row) = git.first_mut()
                && s.metrics.git.is_some()
                && row.width() + 4 + context.width() <= self.width
            {
                row.push_span(Span::styled(" │", style(cfg, "label")));
            }
            git.push(context);
            self.group(git);
        } else {
            self.group(vec![self.context(s)]);
            for row in git {
                self.group(vec![row]);
            }
        }
        if !tall && height < 5 {
            self.group(std::mem::take(&mut project));
        }
        self.details(s, project);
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
    // The full UTC stamp and pager need 30 columns. When they would take
    // more than half the pane, keep the metrics intact and page the time.
    let separate = idle && width < 60;
    let reserve = if width >= 24 {
        9
    } else if width >= 7 {
        6
    } else {
        0
    };
    if rows.len() + usize::from(separate) > height && reserve > 0 {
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
        if separate {
            let space = width - reserve;
            let label = match space {
                20.. => format!("Updated {at} UTC"),
                14.. => format!("◷ {at} UTC"),
                _ => fit(at, space, false),
            };
            rows.push(Line::from(Span::styled(label, style(settings, "warning"))));
        } else {
            stamp = Some(format!("Updated {at} UTC"));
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
                let stamp = fit(stamp, space - 2, true);
                clip(last, space - stamp.width() - 1);
                last.push_span(" ".repeat(space - stamp.width() - last.width()));
                last.push_span(Span::styled(stamp, style(settings, "warning")));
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

#[derive(Default)]
struct Panel {
    current: Option<Snapshot>,
    page: usize,
    idle_at: Option<Instant>,
}

impl Panel {
    fn redraw<B: Backend>(
        &mut self,
        terminal: &mut Terminal<B>,
        cfg: &Settings,
        next: bool,
    ) -> io::Result<()> {
        let Some(s) = &self.current else {
            return Ok(());
        };
        let mut painted = false;
        terminal
            .draw(|frame| {
                let area = frame.area();
                if area.is_empty() {
                    return;
                }
                let mut all = paginate(s, (area.width, area.height), cfg, self.idle_at.is_none());
                self.page = self.page.min(all.len() - 1);
                if next {
                    self.page = (self.page + 1) % all.len();
                }
                let page = all.swap_remove(self.page);
                frame.render_widget(Paragraph::new(page), area);
                painted = true;
            })
            .map_err(|_| io::Error::other("panel draw failed"))?;
        if !painted {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(())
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
    send(
        control,
        Frame::Control {
            message: Control::Ready,
        },
    )
    .await?;
    let mut supervisor = Decoder::new(Channel::Control, Role::Supervisor);
    let mut panel = Panel::default();
    let mut socket: Option<UnixStream> = None;
    let mut provider = Decoder::new(Channel::Data, Role::Provider);
    let mut commands = [0; 256];
    let mut buf = [0; 4096];
    loop {
        let idle = async {
            if let Some(at) = panel.idle_at {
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
            _ = idle => {
                panel.idle_at = None;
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
        term.backend_mut().resize(204, 5);
        panel.redraw(&mut term, &cfg, false).unwrap();
        assert_eq!(panel.page, 1);
        term.backend_mut().resize(204, 10);
        panel.redraw(&mut term, &cfg, false).unwrap();
        assert_eq!(panel.page, 0);
    }
}
