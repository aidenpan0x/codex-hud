use codex_hud_rs::{
    layout::{
        Action::*,
        Layout,
        LayoutEvent::{self, *},
        height,
    },
    metrics::Settings,
    tmux::Targets as View,
};

fn view() -> View {
    View {
        marker: "hud".into(),
        session: "$1".into(),
        window: "@2".into(),
        upper: "%3".into(),
        upper_pid: 42,
        panel: Some("%4".into()),
        extra: false,
        clients: 1,
        width: 204,
        height: 62,
        upper_height: 51,
        panel_height: 10,
        active: true,
        zoomed: false,
        dead: false,
        exit_code: None,
    }
}

fn shown() -> Layout {
    let mut l = Layout::new(&Settings::default(), 0);
    assert!(l.apply(Targets(&view()), 0).is_empty());
    assert!(!l.ready());
    assert_eq!(l.apply(Ready(1), 1), [Bind(1), Visibility(true)]);
    assert!(l.visible());
    l
}

fn collapse(l: &mut Layout) -> View {
    let mut v = view();
    v.height = 15;
    assert!(l.apply(Targets(&v), 10).is_empty());
    assert_eq!(l.apply(Tick, 110), [Visibility(false), Unbind, Release(1)]);
    v.panel = None;
    v.panel_height = 0;
    v
}

fn rebuild() -> Layout {
    let mut l = shown();
    let mut v = collapse(&mut l);
    v.height = 16;
    assert!(l.apply(Targets(&v), 120).is_empty());
    assert_eq!(l.apply(Tick, 220), [Rebuild(2, 3)]);
    assert!(!l.ready());
    assert_eq!(l.deadline(), Some(1220));
    l
}

#[test]
fn height_reserves_space_for_codex_and_separator() {
    assert_eq!(
        [15, 16, 29, 30, 44, 45, 59, 60].map(|h| height(h, true, None)),
        [0, 3, 3, 5, 5, 8, 8, 10]
    );
    assert_eq!(height(62, false, None), 6);
    assert_eq!(height(62, true, Some(15)), 15);
    assert_eq!(height(62, false, Some(15)), 15);
    assert_eq!(height(62, false, Some(0)), 6);
    assert_eq!(height(16, true, Some(20)), 3);
    assert_eq!(height(16, true, Some(1)), 1);
    assert_eq!(height(15, true, Some(1)), 0);
    assert_eq!(height(0, true, Some(1)), 0);
}

#[test]
fn resize_does_not_revive_faults() {
    let mut l = shown();
    let mut v = collapse(&mut l);
    let recover = |l: &mut Layout, v: &mut View, start: u64| {
        let mut actions = vec![];
        for (t, h) in [(0, 16), (70, 30), (80, 45)] {
            v.height = h;
            actions.extend(l.apply(Targets(v), start + t));
        }
        assert!(actions.is_empty());
        actions.extend(l.apply(Tick, start + 180));
        actions.extend(l.apply(Tick, start + 181));
        actions.iter().filter(|a| matches!(a, Rebuild(..))).count()
    };
    let rebuilds_after_shrink = recover(&mut l, &mut v, 120);
    assert_eq!(l.instance(), 2);
    for e in [Exited(1), Fault(1), Ready(1)] {
        assert!(l.apply(e, 310).is_empty());
    }
    assert_eq!(l.apply(Ready(2), 320), [Bind(2), Visibility(true)]);
    assert!(l.apply(Exited(1), 330).is_empty());
    assert_eq!(
        l.apply(Fault(2), 340),
        [Visibility(false), Unbind, Release(2)]
    );
    assert!(l.apply(Ready(2), 350).is_empty());
    v.height = 15;
    assert!(l.apply(Targets(&v), 360).is_empty());
    let rebuilds_after_fault = recover(&mut l, &mut v, 480);
    assert_eq!((rebuilds_after_shrink, rebuilds_after_fault), (1, 0));
    assert!(!l.visible());
    assert_eq!(l.deadline(), None);
}

#[test]
fn repeated_readbacks_do_not_postpone_or_reissue_resize() {
    let mut l = shown();
    let mut v = view();
    v.height = 44;
    assert!(l.apply(Targets(&v), 10).is_empty());
    v.height = 45;
    assert!(l.apply(Targets(&v), 80).is_empty());
    assert!(l.apply(Targets(&v), 110).is_empty());
    assert_eq!(l.deadline(), Some(180));
    assert!(l.apply(Tick, 179).is_empty());
    assert_eq!(l.apply(Tick, 180), [Resize(1, 8)]);
    v.panel_height = 8;
    assert!(l.apply(Targets(&v), 190).is_empty());
    assert!(l.apply(Tick, 290).is_empty());
    assert_eq!(l.deadline(), None);
}

#[test]
fn hidden_panels_pause_and_recheck_actual_height_on_return() {
    for hidden in [
        View {
            clients: 0,
            ..view()
        },
        View {
            zoomed: true,
            ..view()
        },
        View {
            active: false,
            ..view()
        },
    ] {
        let mut l = shown();
        assert_eq!(l.apply(Targets(&hidden), 10), [Visibility(false), Unbind]);
        assert!(
            l.apply(
                Targets(&View {
                    height: 10,
                    ..hidden
                }),
                20
            )
            .is_empty()
        );
        assert!(l.apply(Tick, 2000).is_empty());
        assert!(l.ready() && !l.visible());
        assert_eq!(
            l.apply(
                Targets(&View {
                    panel_height: 4,
                    ..view()
                }),
                2100
            ),
            [Resize(1, 10), Bind(1), Visibility(true)]
        );
    }
}

#[test]
fn detached_collapse_waits_for_client() {
    let mut l = shown();
    let mut v = collapse(&mut l);
    v.clients = 0;
    v.height = 30;
    assert!(l.apply(Targets(&v), 200).is_empty());
    assert!(l.apply(Tick, 400).is_empty());
    v.clients = 1;
    assert_eq!(l.apply(Targets(&v), 500), [Rebuild(2, 5)]);
}

#[test]
fn deadlines_apply_even_without_ticks() {
    for e in [Ready(2), Tick, Targets(&view())] {
        let mut l = rebuild();
        assert_eq!(l.apply(e, 1220), [Release(2)]);
        assert!(l.apply(Ready(2), 1221).is_empty());
        assert!(!l.ready());
        assert_eq!(l.deadline(), None);
    }
    let mut l = rebuild();
    assert_eq!(l.apply(Ready(2), 1219), [Bind(2), Visibility(true)]);
    assert!(l.apply(Tick, 1220).is_empty());
}

#[test]
fn shrink_during_rebuild_cancels_old_timeout_and_allows_fresh_instance() {
    let mut l = rebuild();
    let mut v = View {
        height: 15,
        panel: Some("%5".into()),
        ..view()
    };
    assert_eq!(l.apply(Targets(&v), 1200), [Release(2)]);
    assert!(l.apply(Tick, 1220).is_empty());
    assert!(l.apply(Ready(2), 1221).is_empty());
    v.panel = None;
    v.height = 60;
    assert!(l.apply(Targets(&v), 1250).is_empty());
    assert_eq!(l.apply(Tick, 1350), [Rebuild(3, 10)]);
}

#[test]
fn terminal_events_cancel_pending_work() {
    for e in [
        Targets(&View {
            extra: true,
            ..view()
        }),
        Targets(&View {
            dead: true,
            ..view()
        }),
        LayoutEvent::Disable,
        Exited(1),
    ] {
        let mut l = shown();
        assert!(
            l.apply(
                Targets(&View {
                    height: 15,
                    ..view()
                }),
                10
            )
            .is_empty()
        );
        assert_eq!(l.apply(e, 110), [Visibility(false), Unbind, Release(1)]);
        assert_eq!(l.deadline(), None);
        assert!(l.apply(Targets(&view()), 120).is_empty());
        assert!(l.apply(Tick, 220).is_empty());
    }
}

#[test]
fn missing_pane_does_not_turn_into_intentional_collapse() {
    let mut l = shown();
    assert_eq!(
        l.apply(
            Targets(&View {
                panel: None,
                height: 15,
                ..view()
            }),
            10
        ),
        [Visibility(false), Unbind]
    );
    assert!(l.apply(Targets(&view()), 200).is_empty());
    assert_eq!(l.deadline(), None);
}

#[test]
fn shrink_and_detach_during_rebuild_must_not_latch_a_timeout() {
    let mut l = rebuild();
    let mut v = View {
        clients: 0,
        height: 15,
        panel: Some("%5".into()),
        ..view()
    };
    assert_eq!(l.apply(Targets(&v), 1200), [Release(2)]);
    assert_eq!(l.deadline(), None);
    v.panel = None;
    v.height = 45;
    assert!(l.apply(Targets(&v), 1300).is_empty());
    v.clients = 1;
    assert_eq!(l.apply(Targets(&v), 1400), [Rebuild(3, 8)]);
}

#[test]
fn provider_loss_while_collapsed_also_disables_rebuild() {
    let mut l = shown();
    let mut v = collapse(&mut l);
    v.height = 30;
    assert!(l.apply(Targets(&v), 120).is_empty());
    assert!(l.apply(Disable, 130).is_empty());
    assert_eq!(l.deadline(), None);
    assert!(l.apply(Tick, 220).is_empty());
}

#[test]
fn ready_before_attach_stays_hidden_and_uses_manual_height_at_attach() {
    let settings = Settings {
        panel_height: Some(1),
        ..Settings::default()
    };
    let mut l = Layout::new(&settings, 100);
    assert_eq!(l.deadline(), Some(1100));
    assert!(
        l.apply(
            Targets(&View {
                clients: 0,
                ..view()
            }),
            120
        )
        .is_empty()
    );
    assert!(l.apply(Ready(1), 130).is_empty());
    assert!(l.ready() && !l.visible());
    assert_eq!(l.deadline(), None);
    assert_eq!(
        l.apply(Targets(&view()), 1500),
        [Resize(1, 1), Bind(1), Visibility(true)]
    );
}
