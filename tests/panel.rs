use codex_hud::{
    metrics::{Collector, Settings},
    panel::{pages, run_panel_io},
    wire::{
        Control, Decoder, FileChange, Frame, Git, History, Key, Metrics, Session, Snapshot,
        ToolResult,
    },
};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use futures_util::{StreamExt, stream};
use ratatui::{
    Terminal, TerminalOptions, Viewport,
    backend::{CrosstermBackend, TestBackend},
    layout::Rect,
    style::Color,
};
use std::{io, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};
use unicode_width::UnicodeWidthStr;

fn sample() -> Snapshot {
    Snapshot {
        thread: "t".into(),
        collected_at: "2026-12-19T05:00:00Z".into(),
        key: Key {
            connection: "c1".into(),
            generation: 1,
            seq: 1,
        },
        metrics: Metrics {
            context_used_pct: Some(3),
            usage_5h_left_pct: Some(0),
            usage_week_left_pct: Some(81),
            cache_hit_pct: Some(88),
            session: Some(Box::new(Session {
                project: Some(format!("/{}/目录/e\u{301}👩‍💻", "项目".repeat(40))),
                model: Some("测👩‍💻e\u{301}".into()),
                effort: Some("high".into()),
                context_tokens: Some(9000),
                context_window: Some(258000),
                input_tokens: Some(79400),
                output_tokens: Some(371),
                account_label: Some("private".into()),
                ..Default::default()
            })),
            ..Default::default()
        },
    }
}
fn lines(s: &Snapshot, size: (u16, u16), cfg: &Settings) -> Vec<String> {
    pages(s, size, cfg)
        .into_iter()
        .flatten()
        .map(|r| r.to_string())
        .collect()
}

#[test]
fn labels_never_cut_a_zwj_sequence() {
    let home = tempfile::tempdir().unwrap();
    let mut collector = Collector::new(Settings::default(), home.path().into());
    let prefix = "x".repeat(511);
    let status =
        serde_json::from_value(serde_json::json!({"thread":{"name":format!("{prefix}👩‍💻!")}}))
            .unwrap();
    let name = collector
        .update(status, 0)
        .metrics
        .session
        .unwrap()
        .name
        .unwrap();
    assert!(name == prefix || name == format!("{prefix}👩‍💻"), "{name}");
}

#[test]
fn worktree_label_is_opt_in_and_sanitized() {
    let home = tempfile::tempdir().unwrap();
    let mut cfg = Settings::default();
    for enabled in [true, false] {
        cfg.git_status.show_worktree = enabled;
        let mut collector = Collector::new(cfg.clone(), home.path().into());
        let status=serde_json::from_value(serde_json::json!({"thread":{"workspace":{"git_worktree":"/private/root/feature\u{1b}[31m-A"}}})).unwrap();
        let mut s = collector.update(status, 0);
        s.metrics.git = Some(Box::default());
        let wire = Frame::Snapshot(s.clone()).encode().unwrap();
        let data = String::from_utf8(wire).unwrap();
        assert_eq!(data.contains("feature-A"), enabled);
        assert!(!data.contains("private/root"));
        let text = lines(&s, (204, 10), &cfg).join("\n");
        assert_eq!(text.contains("⎇ feature-A"), enabled);
    }
}

#[test]
fn narrow_pages_keep_clusters_path_tail_and_numbers() {
    let s = sample();
    let cfg = Settings::default();
    for w in 1..=120 {
        let pages = pages(&s, (w, 1), &cfg);
        assert!(pages.len() > 1 && pages.len() < 100);
        for (i, p) in pages.iter().enumerate() {
            assert_eq!(p.len(), 1);
            let line = p[0].to_string();
            assert!(line.width() <= usize::from(w), "{w} {line}");
            if w >= 16 {
                assert!(
                    line.contains(&format!("{}/{}", i + 1, pages.len())),
                    "{line}"
                );
            }
            let rest = line.replace("👩‍💻", "").replace("e\u{301}", "");
            assert!(!rest.contains(['👩', '💻', '\u{301}', '\u{200d}']));
        }
    }
    assert!(lines(&s, (1, 1), &cfg).iter().any(|l| l == "…"));
    let text = lines(&s, (36, 3), &cfg).join("\n");
    for part in ["目录/e\u{301}👩‍💻", "0% left", "81% left", "3%"] {
        assert!(text.contains(part), "{text}");
    }
}

#[test]
fn paged_context_keeps_the_token_unit_at_thirty_columns() {
    let mut cfg = Settings::default();
    cfg.display.context_value = "tokens".into();
    let text = lines(&sample(), (30, 1), &cfg).join("\n");
    assert!(text.contains("9000/258000 tokens"), "{text}");
}

#[test]
fn priorities_colors_units_and_display_settings() {
    let mut s = sample();
    s.thread = "private-thread-id".into();
    let mut cfg = Settings::default();
    cfg.colors.insert("context".into(), "#abcd01".into());
    let first = pages(&s, (140, 3), &cfg);
    let first = &first[0];
    assert!(first[0].to_string().starts_with("[测👩‍💻e\u{301} ◑ high]"));
    assert!(first[1].to_string().starts_with("Context "));
    assert!(first[1].to_string().contains(" │ Usage "));
    assert!(
        first[1]
            .spans
            .iter()
            .any(|sp| sp.style.fg == Some(Color::Rgb(171, 205, 1)))
    );
    let wide = pages(&s, (204, 10), &cfg);
    assert_eq!(wide.len(), 1);
    let text = lines(&s, (204, 10), &cfg).join("\n");
    for part in [
        "测👩‍💻e\u{301}",
        "high",
        "/目录/",
        "Weekly",
        "3%",
        "0% left",
        "81% left",
        "█",
        "░",
        "Tokens",
        "Cache",
        "88%",
        "Cost",
    ] {
        assert!(text.contains(part), "missing {part}\n{text}");
    }
    assert!(!text.contains("private"));
    assert!(!text.contains("Thread "));
    s.metrics.usage_week_left_pct = None;
    s.metrics.usage_5h_reset_at = Some(1797656415);
    let d = &mut cfg.display;
    d.usage_value = "percent".into();
    d.context_value = "remaining".into();
    d.time_format = "both".into();
    d.show_model = false;
    d.show_effort_level = false;
    d.show_context_bar = false;
    d.show_memory_usage = false;
    d.usage_bar_enabled = false;
    d.show_tools = false;
    d.show_prompt_cache = false;
    d.show_session_name = false;
    cfg.git_status.enabled = false;
    let text = lines(&s, (204, 10), &cfg).join("\n");
    for part in ["100% used", "97%", "Weekly —", "↻", ":", "88%"] {
        assert!(text.contains(part), "missing {part}\n{text}");
    }
    for part in ["█", "░", "RAM", "[测", "git:(", " read ", "high"] {
        assert!(!text.contains(part), "{text}");
    }
}

async fn read(socket: &mut UnixStream) -> Frame {
    let mut decoder = Decoder::default();
    loop {
        let mut buf = [0; 1];
        assert_eq!(
            socket.read(&mut buf).await.unwrap(),
            1,
            "expected a complete HUD frame"
        );
        if let Some(f) = decoder.push(&buf).unwrap().pop() {
            return f;
        }
    }
}
async fn send(socket: &mut UnixStream, s: Snapshot) {
    socket
        .write_all(&Frame::Snapshot(s).encode().unwrap())
        .await
        .unwrap();
}
fn f8() -> Event {
    Event::Key(KeyEvent::new(KeyCode::F(8), KeyModifiers::NONE))
}
fn screen(term: &Terminal<TestBackend>) -> String {
    let mut cells = term.backend().buffer().content.iter();
    let mut visible = String::new();
    while let Some(c) = cells.next() {
        visible += c.symbol();
        // A wide glyph covers the following terminal cell(s).
        for _ in 1..c.symbol().width() {
            cells.next();
        }
    }
    visible
}

async fn panel_text(width: u16, before: usize, change: bool, idle: u64, after: usize) -> String {
    panel_at(width, 1, before, change, idle, after).await
}
async fn panel_at(
    width: u16,
    height: u16,
    before: usize,
    change: bool,
    idle: u64,
    after: usize,
) -> String {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data");
    let (control, mut boss) = UnixStream::pair().unwrap();
    let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
    let cfg = Settings::default();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let events = stream::poll_fn(|cx| rx.poll_recv(cx));
    let run = run_panel_io(control, path.clone(), cfg, &mut term, events);
    let driver = async move {
        assert_eq!(
            read(&mut boss).await,
            Frame::Control {
                message: Control::Ready
            }
        );
        let mut peer = UnixStream::connect(&path).await.unwrap();
        let mut s = sample();
        send(&mut peer, s.clone()).await;
        assert_eq!(read(&mut peer).await, Frame::Ack(s.key.clone()));
        for _ in 0..before {
            tx.send(Ok(f8())).unwrap();
        }
        for _ in 0..before + 2 {
            tokio::task::yield_now().await;
        }
        if change {
            drop(peer);
            peer = UnixStream::connect(&path).await.unwrap();
            s.key.connection = "c2".into();
            s.key.generation = 2;
            send(&mut peer, s.clone()).await;
            assert_eq!(read(&mut peer).await, Frame::Ack(s.key.clone()));
        }
        tokio::time::advance(Duration::from_secs(idle)).await;
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        for _ in 0..after {
            tx.send(Ok(f8())).unwrap();
        }
        for _ in 0..after + 2 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            peer.try_read(&mut [0; 1]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        drop(boss);
        (tx, peer)
    };
    let (result, _keep) = tokio::join!(run, driver);
    result.unwrap();
    screen(&term)
}

#[tokio::test(start_paused = true)]
async fn idle_stamp_does_not_hide_weekly_usage() {
    let text = panel_at(70, 3, 0, false, 15, 0).await;
    assert!(text.contains("81% left"), "{text}");
    let stamp = panel_at(70, 3, 0, false, 15, 2).await;
    assert!(stamp.contains("Updated 05:00:00 UTC"), "{stamp}");
}

#[tokio::test]
async fn reset_countdown_updates_without_new_frames() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data");
    let (control, mut boss) = UnixStream::pair().unwrap();
    let mut term = Terminal::new(TestBackend::new(204, 10)).unwrap();
    let run = run_panel_io(
        control,
        path.clone(),
        Settings::default(),
        &mut term,
        stream::pending(),
    );
    let drive = async move {
        let _ = read(&mut boss).await;
        let mut peer = UnixStream::connect(path).await.unwrap();
        let mut s = sample();
        s.metrics.usage_5h_reset_at =
            Some(time::OffsetDateTime::now_utc().unix_timestamp() as u64 + 1);
        send(&mut peer, s).await;
        assert!(matches!(read(&mut peer).await, Frame::Ack(_)));
        tokio::time::sleep(Duration::from_millis(1250)).await;
    };
    let (result, _) = tokio::join!(run, drive);
    result.unwrap();
    assert!(screen(&term).contains("↻ 00s"), "{}", screen(&term));
}

#[test]
fn pace_rounds_the_difference_and_caution_uses_configured_threshold() {
    let home = tempfile::tempdir().unwrap();
    let mut cfg = Settings::load(std::path::Path::new("local.example.json")).unwrap();
    cfg.colors.insert("usageCaution".into(), "#abcdef".into());
    let reset = time::OffsetDateTime::now_utc().unix_timestamp() + 8856;
    let status = serde_json::from_value(serde_json::json!({"account":{"rate_limits":[
        {"primary_limit":{"used_percent":50.6,"window_minutes":300,"resets_at":reset}}
    ]}}))
    .unwrap();
    let s = Collector::new(cfg.clone(), home.path().into()).update(status, 0);
    let rows = pages(&s, (204, 10), &cfg);
    assert!(
        rows.iter()
            .flatten()
            .any(|row| row.to_string().contains("+0% pace"))
    );
    assert!(
        rows.iter().flatten().flat_map(|r| &r.spans).any(
            |sp| sp.content.starts_with("5h") && sp.style.fg == Some(Color::Rgb(171, 205, 239))
        )
    );
}

#[test]
fn tokens_mode_falls_back_to_known_percentage() {
    let mut s = sample();
    s.metrics.session = None;
    let mut cfg = Settings::default();
    cfg.display.context_value = "tokens".into();
    assert!(lines(&s, (120, 5), &cfg).join("\n").contains("3% used"));
}

#[tokio::test(start_paused = true)]
async fn idle_single_row_keeps_metrics_readable_across_f8() {
    let n = pages(&sample(), (24, 1), &Settings::default()).len();
    for (steps, value) in [
        (1, "3% used"),
        (2, "0% left"),
        (3, "81% left"),
        (n, "05:00:00"),
    ] {
        let text = panel_text(24, 0, false, 15, steps).await;
        assert!(text.contains(value), "{text}");
        assert!(text.contains(&format!("{}/{}", steps + 1, n + 1)), "{text}");
        assert!(text.width() <= 24);
    }
}

#[tokio::test(start_paused = true)]
async fn graphemes_fit_and_ack_after_draw() {
    let n = pages(&sample(), (80, 1), &Settings::default()).len();
    for (extra, change, idle) in [
        (0, false, 0),
        (1, false, 0),
        (1, true, 0),
        (1, false, 14),
        (1, false, 15),
    ] {
        let text = panel_text(80, n + extra, change, idle, 0).await;
        let expected = if change || extra == 0 { 1 } else { 2 };
        let total = n + usize::from(idle == 15);
        assert!(text.contains(&format!("{expected}/{total}")), "{text}");
        if idle == 15 {
            // The long path has its own page, so time must not displace any metrics.
            assert!(text.contains("3%"), "{text}");
            let stamp = panel_text(80, 0, false, idle, n).await;
            assert!(stamp.contains("05:00:00"), "{stamp}");
        }
        if expected == 1 {
            assert!(text.contains("测👩‍💻e\u{301}"), "{text}");
        }
    }
}

#[tokio::test]
async fn panel_acks_unchanged_frames_silently_and_writes_only_changed_cells() {
    use std::{cell::RefCell, rc::Rc};
    #[derive(Default, Clone)]
    struct Output(Rc<RefCell<Vec<u8>>>);
    impl io::Write for Output {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let output = Output::default();
    let mut term = Terminal::with_options(
        CrosstermBackend::new(output.clone()),
        TerminalOptions {
            viewport: Viewport::Fixed(Rect::new(0, 0, 160, 10)),
        },
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data");
    let (control, mut boss) = UnixStream::pair().unwrap();
    let mut cfg = Settings::default();
    cfg.display.show_memory_usage = false;
    let run = run_panel_io(control, path.clone(), cfg, &mut term, stream::pending());
    let driver = async move {
        assert_eq!(
            read(&mut boss).await,
            Frame::Control {
                message: Control::Ready
            }
        );
        let mut peer = UnixStream::connect(path).await.unwrap();
        let mut s = sample();
        let mut screen = vt100::Parser::new(10, 160, 0);
        screen.process(&output.0.take());
        let startup = screen.screen().contents();
        assert!(startup.trim().is_empty(), "{startup:?}");
        for seq in 1..=3 {
            s.key.seq = seq;
            s.collected_at = format!("2026-12-19T05:00:0{seq}Z");
            if seq == 3 {
                s.metrics.cache_hit_pct = Some(89);
            }
            send(&mut peer, s.clone()).await;
            assert_eq!(read(&mut peer).await, Frame::Ack(s.key.clone()));
            let bytes = output.0.take();
            screen.process(&bytes);
            let data = String::from_utf8(bytes).unwrap();
            match seq {
                1 => {
                    assert!(screen.screen().contents().contains("Cache hit 88%"));
                    assert!(!screen.screen().contents().contains("Codex HUD"));
                }
                2 => assert!(data.is_empty(), "{data:?}"),
                _ => {
                    assert!(screen.screen().contents().contains("Cache hit 89%"));
                    assert!(
                        !data.contains("\x1b[?25l") && !data.contains("\x1b[2J"),
                        "{data:?}"
                    );
                    // Replay just this update on a blank display. Only the
                    // final digit of the percentage should have been sent.
                    let mut delta = vt100::Parser::new(10, 160, 0);
                    delta.process(data.as_bytes());
                    assert_eq!(delta.screen().contents().trim(), "9", "{data:?}");
                }
            }
        }
        drop(boss);
    };
    let (result, ()) = tokio::join!(run, driver);
    result.unwrap();
}

#[tokio::test]
async fn failed_draw_has_no_ack() {
    // Fail the first real snapshot after the panel signals readiness.
    let fail = std::rc::Rc::new(std::cell::Cell::new(false));
    struct Broken(std::rc::Rc<std::cell::Cell<bool>>);
    impl io::Write for Broken {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.0.get() {
                Err(io::ErrorKind::BrokenPipe.into())
            } else {
                Ok(bytes.len())
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut term = Terminal::with_options(
        CrosstermBackend::new(Broken(fail.clone())),
        TerminalOptions {
            viewport: Viewport::Fixed(Rect::new(0, 0, 80, 3)),
        },
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data");
    let (control, mut boss) = UnixStream::pair().unwrap();
    let run = run_panel_io(
        control,
        path.clone(),
        Settings::default(),
        &mut term,
        stream::pending(),
    );
    let driver = async move {
        assert_eq!(
            read(&mut boss).await,
            Frame::Control {
                message: Control::Ready
            }
        );
        fail.set(true);
        let mut peer = UnixStream::connect(&path).await.unwrap();
        send(&mut peer, sample()).await;
        assert_eq!(
            read(&mut boss).await,
            Frame::Control {
                message: Control::Fault
            }
        );
        let mut replies = Vec::new();
        peer.read_to_end(&mut replies).await.unwrap();
        assert!(replies.is_empty());
    };
    let (result, ()) = tokio::join!(run, driver);
    assert!(result.is_err());
}

#[test]
fn git_line_summary_is_between_project_and_quoted_title() {
    let mut s = sample();
    let mut cfg = Settings::default();
    s.metrics.git = Some(Box::new(codex_hud::wire::Git {
        branch: Some("main".into()),
        modified: Some(2),
        ahead: Some(1),
        behind: Some(0),
        insertions: Some(33),
        deletions: Some(43),
        ..Default::default()
    }));
    let session = s.metrics.session.as_mut().unwrap();
    session.project = Some("/workspace/demo".into());
    session.name = Some("Refine the footer".into());
    let wide = lines(&s, (204, 10), &cfg);
    assert!(wide.iter().any(|row| {
        row.contains(r#"] /workspace/demo git:(main* ↑1 [+33 -43]) │ "Refine the footer""#)
            && !row.contains("Context")
    }));
    let split = lines(&s, (40, 10), &cfg);
    assert!(
        split
            .iter()
            .any(|row| row.ends_with("git:(main* ↑1 [+33 -43])"))
    );
    cfg.git_status.show_file_stats = false;
    assert!(
        lines(&s, (204, 10), &cfg)
            .join("\n")
            .contains("git:(main* ↑1) │")
    );
}

#[test]
fn narrow_metrics_keep_units_and_git_wrap_consumes_the_whole_cluster() {
    let mut s = sample();
    let mut cfg = Settings::default();
    s.metrics.git = Some(Box::new(codex_hud::wire::Git {
        branch: Some("好👩‍💻Q".into()),
        ahead: Some(3),
        modified: Some(1),
        ..Default::default()
    }));
    let narrow = lines(&s, (24, 1), &cfg).join("\n");
    for part in ["0% left", "81% left", "3% used"] {
        assert!(narrow.contains(part), "{narrow}");
    }
    let tiny = lines(&s, (1, 1), &cfg);
    assert!(tiny.windows(3).any(|a| a == ["…", "…", "Q"]), "{tiny:?}");
    cfg.git_status.push_critical_threshold = 3;
    cfg.colors.insert("barFilled".into(), "◆".into());
    cfg.colors.insert("barEmpty".into(), "·".into());
    let wide = pages(&s, (204, 10), &cfg);
    assert!(
        wide[0]
            .iter()
            .flat_map(|r| &r.spans)
            .any(|s| s.content.contains("↑3") && s.style.fg == Some(Color::Rgb(255, 131, 150)))
    );
    let text = lines(&s, (204, 10), &cfg).join("\n");
    assert!(text.contains("Q* ↑3)"));
    assert!(text.contains("◆◆◆◆◆◆◆◆··"));
}

#[test]
fn short_pane_puts_context_before_low_priority_detail() {
    let mut s = sample();
    s.metrics.usage_week_reset_at = Some(1797656415);
    s.metrics.usage_5h_reset_at = Some(1797656415);
    for height in [3, 5] {
        let p = pages(&s, (80, height), &Settings::default());
        let text = p[0]
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        for key in ["◑ high]", "5h", "Weekly", "Context"] {
            assert!(text.contains(key), "{text}");
        }
        if height == 5 {
            for key in ["/目录/", "Cache hit"] {
                assert!(text.contains(key), "{text}");
            }
        }
    }
}

#[test]
fn long_file_lists_leave_room_for_meters_and_keep_diff_counts() {
    let mut s = sample();
    s.metrics.git = Some(Box::new(Git {
        branch: Some("main".into()),
        files: (0..6)
            .map(|i| FileChange {
                name: format!("{}-{i}.rs", "项目".repeat(20)),
                added: 123,
                removed: 40,
            })
            .collect(),
        ..Default::default()
    }));
    s.metrics.history = Some(Box::new(History {
        turns: Some(1),
        mcp: Some(1),
        ..Default::default()
    }));
    let now = time::OffsetDateTime::now_utc().unix_timestamp() as u64;
    s.metrics.usage_5h_reset_at = Some(now + 3600);
    s.metrics.usage_week_reset_at = Some(now + 86400);
    let mut cfg = Settings::default();
    cfg.display.time_format = "both".into();
    cfg.display.show_clock_seconds = true;
    for width in [36, 48, 60, 80] {
        let pages = pages(&s, (width, 8), &cfg);
        let first = pages[0]
            .iter()
            .map(|row| row.to_string())
            .collect::<Vec<_>>();
        for label in ["Context", "5h", "Weekly"] {
            let row = first.iter().find(|row| row.contains(label)).unwrap();
            assert!(!row.contains('…'), "{width}: {row}");
        }
        let text = pages
            .into_iter()
            .flatten()
            .map(|row| row.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(text.matches(".rs(+123 -40)").count(), 6, "{text}");
        assert!(text.contains("1 turn") && !text.contains("1 turns"));
        assert!(text.contains("1 MCP call") && !text.contains("1 MCP calls"));
    }
}

#[test]
fn narrow_full_context_keeps_unit() {
    let mut s = sample();
    s.metrics.context_used_pct = Some(100);
    for w in 27..=29 {
        let text = lines(&s, (w, 1), &Settings::default()).join("\n");
        assert!(text.contains("100% used"), "{w}: {text}");
    }
}

#[test]
fn session_rows_move_up_when_optional_details_are_missing() {
    let cfg = Settings::default();
    let mut s = sample();
    s.metrics.history = Some(Box::new(History {
        mcp: Some(5),
        turns: Some(3),
        ..Default::default()
    }));
    for height in [9, 15] {
        let rows = lines(&s, (172, height), &cfg);
        let tokens = rows.iter().position(|row| row.contains("Tokens ")).unwrap();
        assert!(rows[tokens + 1].starts_with("5 MCP calls"), "{rows:?}");
        assert_eq!(rows[tokens + 2], "─".repeat(172));
        assert!(rows.iter().all(|row| !row.trim().is_empty()));
    }
}

#[test]
fn expanded_layout_matches_project_meters_and_activity_order() {
    let mut cfg = Settings::default();
    cfg.display.show_auth = true;
    cfg.display.show_auth_user = true;
    let mut s = sample();
    let m = &mut s.metrics;
    m.usage_5h_left_pct = None;
    m.usage_week_left_pct = None;
    m.context_used_pct = Some(15);
    m.session = Some(Box::new(Session {
        model: Some("GPT-Demo".into()),
        effort: Some("medium".into()),
        project: Some("/workspace/demo".into()),
        name: Some("Refine the footer".into()),
        headline: Some("Workspace".into()),
        account_label: Some("demo".into()),
        input_tokens: Some(1_300_000),
        cache_read_tokens: Some(1_257_100),
        output_tokens: Some(9560),
        context_tokens: Some(69000),
        context_window: Some(1_000_000),
        cost_usd: Some(serde_json::Number::from_f64(0.856).unwrap()),
        ..Default::default()
    }));
    m.git = Some(Box::new(Git {
        branch: Some("main".into()),
        modified: Some(2),
        insertions: Some(847),
        deletions: Some(31),
        files: vec![
            FileChange {
                name: "metrics.rs".into(),
                added: 646,
                removed: 30,
            },
            FileChange {
                name: "panel.rs".into(),
                added: 201,
                removed: 1,
            },
        ],
        ..Default::default()
    }));
    let now = time::OffsetDateTime::now_utc().unix_timestamp() as u64;
    m.history = Some(Box::new(History {
        started_at: Some(now - 374),
        finished_at: Some(now - 9),
        turns: Some(2),
        elapsed_ms: Some(200000),
        cli_version: Some("0.179.0".into()),
        approval: Some("on-request".into()),
        sandbox: Some("workspace-write".into()),
        tool_results: vec![
            ToolResult {
                tool: "run_command".into(),
                status: "completed".into(),
                count: 7,
            },
            ToolResult {
                tool: "edit_file".into(),
                status: "failed".into(),
                count: 2,
            },
        ],
        mcp: Some(4),
        mcp_names: vec!["codegraph".into()],
        skills: Some(2),
        skill_names: vec!["review".into(), "verify".into()],
        ..Default::default()
    }));
    let rows = lines(&s, (185, 8), &cfg);
    let text = rows.join("\n");
    assert!(!text.contains("F8 "), "{text}");
    assert!(rows[0].starts_with(r#"[GPT-Demo ◔ medium] /workspace/demo git:(main* [+847 -31]) │ "Refine the footer" │ Codex v0.179.0 │ ⏱ 6m "#));
    assert!(rows[0].ends_with("s │ out: 47.8 tok/s │ Workspace · demo"));
    assert_eq!(rows[1], "~metrics.rs(+646 -30) ~panel.rs(+201 -1)");
    assert_eq!(rows[2], "Context ██░░░░░░░░ 15% (69k/1.0M) │ Usage —");
    assert!(rows[3].starts_with("Cache hit 96.7% │ "));
    #[cfg(target_os = "macos")]
    assert!(rows[3].contains(" │ Approx RAM "));
    assert!(rows[3].ends_with(" │ Cost ~$0.86 │ Tokens 1.3M (in: 43k, cache: 1.3M, out: 10k)"));
    assert!(text.contains("○ idle │ perm: on-request │ sandbox: workspace-write"));
    assert!(text.contains("Started: ") && text.contains(" │ Last "));
    assert!(rows[5].ends_with(" ago"), "{rows:?}");
    assert_eq!(rows[6], "─".repeat(185));
    assert_eq!(
        rows[7],
        "✓ run_command ×7 │ ✗ edit_file ×2 │ Skills (2): review, verify │ MCPs (1): codegraph"
    );
    for height in [9, 15] {
        let expanded = lines(&s, (185, height), &cfg);
        assert_eq!(expanded.len(), 8);
        assert!(expanded[4].starts_with("4 MCP calls │ ○ idle"));
        assert_eq!(expanded[7], rows[7]);
    }
    let mut manual = cfg.clone();
    manual.panel_height = Some(9);
    assert_eq!(lines(&s, (185, 9), &manual).len(), 8);

    let tight = lines(&s, (185, 7), &cfg);
    assert_eq!(tight.len(), 7);
    assert_eq!(tight[6], rows[7]);

    let medium = lines(&s, (128, 14), &cfg);
    assert!(medium[0].ends_with("\"Refine the footer\""));
    assert!(medium[1].starts_with("Codex v0.179.0 │ ⏱ "));
    assert!(medium[1].ends_with(" │ Workspace · demo"));
    for width in [32, 48, 80, 100, 130, 185] {
        let rows = lines(&s, (width, 40), &cfg);
        for row in &rows {
            assert!(row.width() <= usize::from(width), "{width}: {row}");
            assert!(
                !row.starts_with('│') && !row.ends_with('│'),
                "{width}: {row}"
            );
        }
        let text = rows.join("\n");
        for part in [
            "in: 43k",
            "cache: 1.3M",
            "out: 10k",
            "review",
            "verify",
            "codegraph",
        ] {
            assert!(text.contains(part), "{width}: {text}");
        }
    }
    cfg.git_status.show_file_stats = false;
    cfg.display.show_mcp = false;
    cfg.display.show_skills = false;
    cfg.display.show_tools = false;
    cfg.display.show_auth_user = false;
    let text = lines(&s, (185, 14), &cfg).join("\n");
    for hidden in [
        "─",
        "~metrics.rs",
        "[+847",
        "Skills",
        "MCP",
        "run_command",
        "Workspace ·",
    ] {
        assert!(!text.contains(hidden), "{text}");
    }
}

#[tokio::test(start_paused = true)]
async fn panel_stays_blank_on_resize_and_late_registration_until_first_snapshot() {
    for height in [1, 10] {
        let mut term = Terminal::new(TestBackend::new(100, height)).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (control, mut boss) = UnixStream::pair().unwrap();
        let cfg = Settings {
            startup_directory: Some("/work/project".into()),
            ..Settings::default()
        };
        let events =
            stream::iter([Ok(Event::Resize(100, height)), Ok(f8())]).chain(stream::pending());
        let run = run_panel_io(control, dir.path().join("data"), cfg, &mut term, events);
        let driver = async move {
            assert_eq!(
                read(&mut boss).await,
                Frame::Control {
                    message: Control::Ready
                }
            );
            tokio::time::advance(Duration::from_secs(4)).await;
            for message in [Control::SlowRegistration, Control::End(0)] {
                boss.write_all(&Frame::Control { message }.encode().unwrap())
                    .await
                    .unwrap();
            }
        };
        let (result, ()) = tokio::join!(run, driver);
        result.unwrap();
        let text = screen(&term);
        assert!(text.trim().is_empty(), "{text:?}");
    }
}

#[test]
fn compact_meters_share_a_row_and_keep_empty_tracks_neutral() {
    let mut cfg = Settings::default();
    cfg.colors.insert("track".into(), "#536478".into());
    for (width, size) in [(84, 6), (120, 10)] {
        let output = pages(&sample(), (width, 40), &cfg);
        let row = output
            .iter()
            .flatten()
            .find(|row| row.to_string().starts_with("Context "))
            .unwrap();
        let text = row.to_string();
        assert!(
            text.contains(&format!("5h {} 0% left", "░".repeat(size))),
            "{text}"
        );
        assert!(
            text.contains("Weekly") && text.contains("81% left"),
            "{text}"
        );
        let track = row
            .spans
            .iter()
            .find(|span| span.content == "░".repeat(size))
            .unwrap();
        assert_eq!(track.style.fg, Some(Color::Rgb(83, 100, 120)));
    }
}
