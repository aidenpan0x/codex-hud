use codex_hud_rs::{
    delivery::{Delivery, Health},
    wire::{Key, Snapshot},
};

fn frame(seq: u64) -> Snapshot {
    Snapshot {
        key: Key {
            connection: "c3".into(),
            generation: 8,
            seq,
        },
        thread: "demo".into(),
        collected_at: "2026-12-19T05:00:00Z".into(),
        metrics: Default::default(),
    }
}

#[test]
fn ack_lease_and_stalled_peer() {
    let mut d = Delivery::default();
    let f41 = frame(41);
    let k41 = f41.key.clone();
    let f42 = frame(42);
    d.offer(f41, 0);
    assert!(!d.suppress(0));
    d.written(10);
    assert!(!d.suppress(20));
    d.ack(&k41, 30);
    assert!(d.suppress(2029));
    assert!(!d.suppress(2030));
    d.offer(f42, 2100);
    d.written(2110);
    d.ack(&k41, 2200);
    assert_eq!(d.tick(3110), Health::Fault);
    assert!(!d.suppress(3110));
}

fn confirmed() -> Delivery {
    let mut d = Delivery::default();
    d.offer(frame(41), 0);
    d.written(10);
    d.ack(&frame(41).key, 30);
    d
}

#[test]
fn stalled_writer_expires_a_live_lease_even_before_tick() {
    let mut d = confirmed();
    d.offer(frame(42), 80);
    d.offer(frame(43), 150);
    assert_eq!(d.deadline(), Some(180));
    assert_eq!(d.tick(179), Health::Healthy);
    assert!(d.suppress(179));
    assert!(!d.suppress(180));
    d.written(180);
    assert_eq!(d.tick(180), Health::Fault);
    assert!(d.ack(&frame(42).key, 181).is_none());
    d.reset();
    assert!(d.offer(frame(44), 200).is_none());
    assert_eq!(d.tick(200), Health::Fault);
}

#[test]
fn ack_timeout_starts_at_write_completion_and_wins_ties() {
    let mut d = confirmed();
    d.offer(frame(42), 80);
    d.written(179);
    d.written(200);
    d.offer(frame(43), 900);
    assert_eq!(d.deadline(), Some(1179));
    assert_eq!(d.tick(1178), Health::Healthy);
    assert!(d.suppress(1178));
    assert!(!d.suppress(1179));
    assert!(d.ack(&frame(42).key, 1179).is_none());
    assert_eq!(d.tick(1179), Health::Fault);
    assert!(!d.suppress(1180));
}

#[test]
fn keeps_only_latest_pending_frame_and_starts_its_clock_on_promotion() {
    let mut d = Delivery::default();
    assert_eq!(d.offer(frame(41), 0), Some(frame(41)));
    for seq in 42..542 {
        assert!(d.offer(frame(seq), 10).is_none());
    }
    d.written(50);
    for seq in 542..1042 {
        assert!(d.offer(frame(seq), 900).is_none());
    }
    assert_eq!(d.ack(&frame(41).key, 1049), Some(frame(1041)));
    assert_eq!(d.deadline(), Some(1149));
    d.written(1050);
    assert!(d.ack(&frame(1041).key, 1060).is_none());
    assert_eq!(d.deadline(), None);
    assert!(d.suppress(3059));
}

#[test]
fn only_first_ack_of_written_current_key_can_grant_a_lease() {
    let mut d = Delivery::default();
    let key = frame(41).key;
    d.offer(frame(41), 0);
    d.ack(&key, 1);
    assert!(!d.suppress(1));
    d.written(10);
    for invalid in [
        Key {
            generation: 7,
            ..key.clone()
        },
        Key {
            connection: "old".into(),
            ..key.clone()
        },
        frame(40).key,
        frame(42).key,
    ] {
        d.ack(&invalid, 20);
        assert!(!d.suppress(20));
    }
    d.ack(&key, 30);
    d.ack(&key, 2000);
    assert!(d.suppress(2029));
    assert!(!d.suppress(2030));
    assert_eq!(d.tick(15030), Health::Healthy);
    assert!(!d.suppress(15030));
}

#[test]
fn hiding_cancels_queue_and_timers_and_requires_fresh_ack() {
    let mut d = confirmed();
    d.offer(frame(42), 80);
    d.written(90);
    d.offer(frame(43), 100);
    d.reset();
    assert!(!d.suppress(100));
    assert_eq!(d.deadline(), None);
    assert!(d.ack(&frame(42).key, 110).is_none());
    assert!(!d.suppress(110));
    assert_eq!(d.tick(15000), Health::Healthy);

    let mut next = frame(42);
    next.key.connection = "c4".into();
    assert_eq!(d.offer(next.clone(), 15000), Some(next.clone()));
    d.written(15001);
    d.ack(&frame(42).key, 15002);
    assert!(!d.suppress(15002));
    assert!(d.ack(&next.key, 15003).is_none());
    assert!(d.suppress(15003));
    d.reset();
    next.key.generation = 9;
    d.offer(next.clone(), 15004);
    d.written(15005);
    d.ack(
        &Key {
            generation: 8,
            ..next.key.clone()
        },
        15006,
    );
    assert!(!d.suppress(15006));
    d.ack(&next.key, 15007);
    assert!(d.suppress(15007));
}
