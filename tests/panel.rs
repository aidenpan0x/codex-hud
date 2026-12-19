use codex_hud_rs::{
    metrics::{Collector, Settings},
    panel::{pages, run_panel_io},
    wire::{Control, Decoder, Frame, Key, Metrics, Session, Snapshot},
};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use futures_util::stream;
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
    let mut cfg = Settings::default();
    cfg.colors.insert("context".into(), "#abcd01".into());
    let first = pages(&s, (140, 3), &cfg);
    let first = &first[0];
    for (row, name) in first.iter().zip(["Model", "Usage", "Context"]) {
        assert!(row.to_string().contains(name));
    }
    assert!(
        first[2]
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
        "Project",
        "Weekly",
        "3%",
        "0% left",
        "81% left",
        "█",
        "░",
        "Git",
        "Tokens",
        "Cache",
        "88%",
        "Time",
        "Tools",
        "Session",
        "Cost",
    ] {
        assert!(text.contains(part), "missing {part}\n{text}");
    }
    assert!(!text.contains("private"));
    s.metrics.usage_week_left_pct = None;
    s.metrics.usage_5h_reset_at = Some(1797656415);
    let d = &mut cfg.display;
    d.usage_value = "percent".into();
    d.context_value = "remaining".into();
    d.time_format = "both".into();
    d.show_model = false;
    d.show_effort_level = false;
    d.show_context_bar = false;
    d.usage_bar_enabled = false;
    d.show_tools = false;
    d.show_prompt_cache = false;
    d.show_session_name = false;
    cfg.git_status.enabled = false;
    let text = lines(&s, (204, 10), &cfg).join("\n");
    for part in ["100% used", "97%", "Weekly —", "↻", ":", "88%"] {
        assert!(text.contains(part), "missing {part}\n{text}");
    }
    for part in [
        "█", "░", "Model", "Git", "Session", "Tools", " read ", "high",
    ] {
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
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("data");
    let (control, mut boss) = UnixStream::pair().unwrap();
    let mut term = Terminal::new(TestBackend::new(width, 1)).unwrap();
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
async fn idle_single_row_keeps_metrics_readable_across_f8() {
    let n = pages(&sample(), (24, 1), &Settings::default()).len();
    for (steps, value) in [
        (1, "0% left"),
        (2, "81% left"),
        (3, "3% used"),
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
        assert!(text.contains(&format!("{expected}/{n}")), "{text}");
        assert_eq!(text.contains("05:00:00"), idle == 15, "{text}");
        if expected == 1 {
            assert!(text.contains("测👩‍💻e\u{301}"), "{text}");
        }
    }
}

#[tokio::test]
async fn failed_draw_has_no_ack() {
    struct Broken;
    impl io::Write for Broken {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
    }
    let mut term = Terminal::with_options(
        CrosstermBackend::new(Broken),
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
fn git_line_summary_separates_inline_context_only() {
    let mut s = sample();
    let mut cfg = Settings::default();
    s.metrics.git = Some(Box::new(codex_hud_rs::wire::Git {
        branch: Some("main".into()),
        modified: Some(2),
        ahead: Some(1),
        behind: Some(0),
        insertions: Some(33),
        deletions: Some(43),
        ..Default::default()
    }));
    let wide = lines(&s, (204, 10), &cfg);
    assert!(
        wide.iter()
            .any(|row| row.contains("git:(main* ↑1 [+33 -43]) │ ") && row.contains("Context"))
    );
    let split = lines(&s, (55, 10), &cfg);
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
    s.metrics.git = Some(Box::new(codex_hud_rs::wire::Git {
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
        for key in ["Model", "5h", "Weekly", "Context"] {
            assert!(text.contains(key), "{text}");
        }
        if height == 5 {
            for key in ["Git", "Tokens"] {
                assert!(text.contains(key), "{text}");
            }
        }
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
