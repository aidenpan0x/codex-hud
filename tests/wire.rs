use codex_hud_rs::wire::{Channel, Control, Decoder, Frame, Key, Role, authorize};
const SNAPSHOT: &str = r#"{"v":1,"type":"snapshot","connection":"c3","generation":8,"seq":41,"thread":"demo","collected_at":"2026-12-19T05:00:00Z","metrics":{"context_used_pct":3,"usage_5h_left_pct":0,"usage_week_left_pct":81}}"#;
const ACK: &str = r#"{"v":1,"type":"ack","connection":"c3","generation":8,"seq":41}"#;

#[test]
fn split_coalesced_and_oversized_frames() {
    let both = format!("{SNAPSHOT}\n{ACK}\n").into_bytes();
    let mut decoder = Decoder::default();
    assert!(decoder.push(&both[..3]).unwrap().is_empty());
    let frames = decoder.push(&both[3..]).unwrap();
    assert_eq!(frames.len(), 2);
    let Frame::Snapshot(s) = &frames[0] else {
        panic!("expected snapshot")
    };
    assert_eq!(s.metrics.usage_5h_left_pct, Some(0));
    assert_eq!(s.metrics.usage_week_left_pct, Some(81));
    assert_eq!(s.metrics.cache_hit_pct, None);
    assert_eq!(frames[1], Frame::Ack(s.key.clone()));
    assert_eq!(
        s.key,
        Key {
            connection: "c3".into(),
            generation: 8,
            seq: 41
        }
    );
    assert!(Decoder::default().push(&vec![b'x'; 65536]).is_err());
    assert!(authorize(Role::Panel, &Control::Release).is_err());
}

#[test]
fn split_utf8_waits_for_newline() {
    let line = SNAPSHOT.replace("demo", "线程");
    let mut decoder = Decoder::default();
    for byte in line.bytes() {
        assert!(decoder.push(&[byte]).unwrap().is_empty());
    }
    let frames = decoder.push(b"\n").unwrap();
    assert!(matches!(&frames[..], [Frame::Snapshot(s)] if s.thread == "线程"));
}

#[test]
fn length_includes_newline_and_resets_for_each_frame() {
    let exact = format!("{ACK:65535}\n");
    let mut decoder = Decoder::default();
    assert_eq!(decoder.push(exact.repeat(2).as_bytes()).unwrap().len(), 2);
    assert!(decoder.push(&exact.as_bytes()[..65535]).unwrap().is_empty());
    assert!(decoder.push(b" \n").is_err());
    assert!(
        Decoder::default()
            .push(format!(" {ACK:65535}\n").as_bytes())
            .is_err()
    );
}

#[test]
fn rejects_malformed_and_private_fields_without_echoing_input() {
    for line in [
        ACK.replace("\"v\":1", "\"v\":2"),
        ACK.replace("\"v\":1,", ""),
        ACK.replace("\"v\":1", "\"v\":1,\"v\":1"),
        ACK.replace("\"ack\"", "\"other\""),
        ACK.replace("\"seq\":41", "\"seq\":41,\"seq\":42"),
        ACK.replace("41", "-1"),
        ACK.replace("c3", ""),
        SNAPSHOT.replace("demo", r#"demo\u001b[1m"#),
        SNAPSHOT.replace("81", "101"),
        SNAPSHOT.replace(
            "\"metrics\":{",
            "\"metrics\":{\"output\":\"SECRET_CANARY\",",
        ),
        SNAPSHOT.replace("\"metrics\":", "\"account\":\"SECRET_CANARY\",\"metrics\":"),
        r#"{"v":1,"type":"control","message":"register","connection":"SECRET_CANARY"}"#.into(),
        r#"{"v":1,"type":"control","message":"claim","pid":42}"#.into(),
        r#"{"v":1,"type":"control","message":{"visibility":{"visible":true,"role":"launcher"}}}"#
            .into(),
        r#"{"v":1,"type":"control","message":"SECRET_CANARY"}"#.into(),
        String::new(),
    ] {
        let err = Decoder::default()
            .push(format!("{line}\n").as_bytes())
            .expect_err(&line);
        assert!(!format!("{err:?}").contains("SECRET_CANARY"));
    }
    assert!(Decoder::default().push(b"\xff\n").is_err());
}

#[test]
fn control_permissions_are_bound_to_the_sender() {
    use Role::*;
    for (message, senders) in [
        (Control::Register, vec![Provider]),
        (Control::Claim, vec![Provider]),
        (Control::SlowRegistration, vec![Supervisor]),
        (Control::Grant, vec![Supervisor]),
        (Control::Deny, vec![Supervisor]),
        (Control::Ready, vec![Panel]),
        (Control::Prepared, vec![Supervisor]),
        (Control::Reserved(42), vec![Supervisor]),
        (Control::Attach, vec![Launcher]),
        (Control::ProjectAttach(3), vec![Launcher]),
        (Control::Workspace(true), vec![Provider]),
        (Control::ClientGone, vec![Launcher]),
        (Control::Detached, vec![Supervisor]),
        (Control::Retained, vec![Supervisor]),
        (Control::Release, vec![Launcher]),
        (Control::Released, vec![Supervisor]),
        (Control::Visibility(false), vec![Supervisor]),
        (Control::Fault, vec![Panel, Provider]),
        (Control::End(42), vec![Supervisor]),
        (Control::Receipt, vec![Launcher]),
    ] {
        let frame = Frame::Control { message };
        let line = frame.encode().unwrap();
        assert_eq!(line.last(), Some(&b'\n'));
        for sender in [Launcher, Supervisor, Panel, Provider] {
            let decoded = Decoder::new(Channel::Control, sender).push(&line);
            if senders.contains(&sender) {
                assert_eq!(decoded.unwrap(), std::slice::from_ref(&frame));
            } else {
                assert!(decoded.is_err(), "{sender:?} sent {message:?}");
            }
            assert!(Decoder::new(Channel::Data, sender).push(&line).is_err());
        }
    }
}

#[test]
fn data_is_directional_and_cannot_cross_channels() {
    for (line, allowed) in [(SNAPSHOT, Role::Provider), (ACK, Role::Panel)] {
        let bytes = format!("{line}\n").into_bytes();
        for sender in [
            Role::Launcher,
            Role::Supervisor,
            Role::Panel,
            Role::Provider,
        ] {
            assert!(Decoder::new(Channel::Control, sender).push(&bytes).is_err());
            let decoded = Decoder::new(Channel::Data, sender).push(&bytes);
            assert_eq!(decoded.is_ok(), sender == allowed);
            if let Ok(frames) = decoded {
                let encoded = frames[0].encode().unwrap();
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&encoded).unwrap(),
                    serde_json::from_str::<serde_json::Value>(line).unwrap()
                );
            }
        }
    }
}

#[test]
fn outbound_data_cannot_bypass_validation() {
    let mut decoded = Decoder::default()
        .push(format!("{ACK}\n").as_bytes())
        .unwrap();
    let Frame::Ack(key) = &mut decoded[0] else {
        panic!("expected ack")
    };
    key.connection = "a".repeat(65536);
    assert!(decoded[0].encode().is_err());
}

#[test]
fn requires_named_metric_fields() {
    let line = r#"{"v":1,"type":"snapshot","connection":"c3","generation":8,"seq":41,"thread":"demo","collected_at":"2026-12-19T05:00:00Z","metrics":[3,0,81,null]}"#;
    assert!(
        Decoder::default()
            .push(format!("{line}\n").as_bytes())
            .is_err()
    );
}

#[test]
fn rejects_positional_exit_code() {
    let line = r#"{"v":1,"type":"control","message":{"end":[42]}}"#;
    assert!(
        Decoder::default()
            .push(format!("{line}\n").as_bytes())
            .is_err()
    );
}
