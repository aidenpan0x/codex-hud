include!("support/fixture.rs");
use std::time::Instant;

#[tokio::test]
async fn lost_release_never_replays() {
    let f = Fixture::new("lose");
    assert!(
        matches!(f.launch().await, Launch::Unknown { .. }),
        "lost reply must bar fallback"
    );
    assert_eq!(
        fs::read(f.0.path().join("request")).unwrap(),
        frame(Control::Release)
    );
    assert!(f.calls().is_empty());
}
#[tokio::test]
async fn preparation_deadlines_fall_back_once() {
    for (flag, budget) in [("slow", 1), ("stall", 3)] {
        let f = Fixture::new(flag);
        let start = Instant::now();
        assert!(matches!(f.launch().await, Launch::Direct(0)));
        assert!(
            (Duration::from_secs(budget)..Duration::from_secs(budget + 1))
                .contains(&start.elapsed())
        );
        assert_eq!(f.calls().len(), 1);
        assert_eq!(f.argv(f.calls()[0]), f.args());
        until(|| fs::read_dir(f.root()).unwrap().next().is_none()).await;
    }
}
#[tokio::test]
async fn duplicate_release_and_registration_timeout_preserve_the_upper() {
    let f = Fixture::new("hold");
    let (store, mut launcher) = f.live().await;
    let pid = store.load().unwrap().upper_pid;
    let mut expected: Vec<OsString> = vec![
        "--no-daemon".into(),
        "-c".into(),
        format!(
            "mcp_servers.codex-hud.command={:?}",
            std::env::current_exe().unwrap()
        )
        .into(),
        "-c".into(),
        format!(
            "mcp_servers.codex-hud.args=[\"provider\",{:?}]",
            store.data()
        )
        .into(),
        "-c".into(),
        r#"tui.status_line_provider={server="codex-hud",tool="statusline"}"#.into(),
    ];
    expected.extend(f.args());
    assert_eq!(f.argv(pid), expected);
    assert!(!f.0.path().join("injected").exists());
    assert!(
        !fs::read_to_string(store.dir().join("record.json"))
            .unwrap()
            .contains("injected")
    );
    launcher.write_all(&frame(Control::Release)).await.unwrap();
    expect(&mut launcher, Control::Released).await;
    sleep(Duration::from_millis(14500)).await;
    assert!(store.load().unwrap().panel.is_some());
    until(|| store.load().unwrap().panel.is_none()).await;
    let mut late = UnixStream::connect(store.control()).await.unwrap();
    late.write_all(&[frame(Control::Register), frame(Control::Claim)].concat())
        .await
        .unwrap();
    expect(&mut late, Control::Deny).await;
    assert_eq!(store.load().unwrap().upper_pid, pid);
    assert_eq!(f.calls(), [pid]);
    assert_eq!(unsafe { libc::kill(pid as _, 0) }, 0);
    fs::remove_file(f.0.path().join("hold")).unwrap();
    finished(&store).await;
}
#[tokio::test]
async fn registration_is_per_socket_and_grant_cannot_transfer() {
    let f = Fixture::new("hold");
    let (store, mut launcher) = f.live().await;
    let mut a = UnixStream::connect(store.control()).await.unwrap();
    let mut b = UnixStream::connect(store.control()).await.unwrap();
    a.write_all(&frame(Control::Register)).await.unwrap();
    b.write_all(
        &[
            frame(Control::Register),
            frame(Control::Claim),
            frame(Control::Claim),
        ]
        .concat(),
    )
    .await
    .unwrap();
    for _ in 0..2 {
        expect(&mut b, Control::Grant).await;
        expect(&mut b, Control::Visibility(false)).await;
    }
    a.write_all(&frame(Control::Claim)).await.unwrap();
    expect(&mut a, Control::Deny).await;
    drop(b);
    until(|| store.load().unwrap().panel.is_none()).await;
    a.write_all(&frame(Control::Claim)).await.unwrap();
    expect(&mut a, Control::Deny).await;
    assert_eq!(f.calls(), [store.load().unwrap().upper_pid]);
    fs::remove_file(f.0.path().join("hold")).unwrap();
    expect(&mut launcher, Control::End(0)).await;
    launcher.write_all(&frame(Control::Receipt)).await.unwrap();
    finished(&store).await;
}

#[tokio::test]
async fn gate_rejects_eof_partial_and_wrong_permit() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let f = Fixture::new("gate-test");
    let path = f.0.path().join("gate");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let released = frame(Control::Released);
    for permit in [
        &[][..],
        &released[..released.len() / 2],
        &frame(Control::Release),
    ] {
        let mut child = Command::new(examples().join("launch_driver"))
            .args(["__wait"])
            .arg(&path)
            .current_dir(f.0.path())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let (mut gate, _) = timeout(Duration::from_secs(1), listener.accept())
            .await
            .expect("helper must wait on private gate")
            .unwrap();
        let payload = serde_json::json!({"v":1,"size":[100,30],"argv":[STANDARD.encode(examples().join("fake_codex").as_os_str().as_encoded_bytes())]});
        gate.write_all(format!("{payload}\n").as_bytes())
            .await
            .unwrap();
        gate.write_all(permit).await.unwrap();
        drop(gate);
        assert!(!child.wait().unwrap().success());
        assert!(f.calls().is_empty());
    }
}

#[tokio::test]
async fn half_request_cancels_preparation_before_cleanup() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::{os::fd::OwnedFd, process::Stdio};
    let f = Fixture::new("partial");
    let store = Store::create(&f.root()).unwrap();
    let (mut caller, child) = UnixStream::pair().unwrap();
    let stream = child.into_std().unwrap();
    let mut supervisor = Command::new(examples().join("launch_driver"))
        .arg("__supervise")
        .arg(store.control())
        .current_dir(f.0.path())
        .stdin(Stdio::from(OwnedFd::from(stream)))
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let payload = serde_json::json!({"v":1,"size":[100,30],"argv":[STANDARD.encode(examples().join("fake_codex").as_os_str().as_encoded_bytes())]});
    caller
        .write_all(format!("{payload}\n").as_bytes())
        .await
        .unwrap();
    expect(&mut caller, Control::Prepared).await;
    let pid = store.load().unwrap().upper_pid;
    let release = frame(Control::Release);
    caller
        .write_all(&release[..release.len() / 2])
        .await
        .unwrap();
    drop(caller);
    assert!(!supervisor.wait().unwrap().success());
    assert!(f.calls().is_empty());
    assert_ne!(unsafe { libc::kill(pid as _, 0) }, 0);
    assert!(!store.dir().exists());
}

#[tokio::test]
async fn collapse_rebuild_and_external_panel_exit() -> anyhow::Result<()> {
    exercise_panel(false).await
}
#[tokio::test]
async fn provider_disconnect_does_not_abandon_the_upper() -> anyhow::Result<()> {
    exercise_panel(true).await
}
async fn exercise_panel(lose_provider: bool) -> anyhow::Result<()> {
    use portable_pty::{CommandBuilder, PtySize, native_pty_system};
    let f = Fixture::new("hold");
    let (store, mut launcher) = f.live().await;
    let r = store.load()?;
    let mut provider = UnixStream::connect(store.control()).await?;
    provider
        .write_all(&[frame(Control::Register), frame(Control::Claim)].concat())
        .await?;
    expect(&mut provider, Control::Grant).await;
    expect(&mut provider, Control::Visibility(false)).await;
    let size = |rows| PtySize {
        rows,
        cols: 100,
        ..Default::default()
    };
    let pty = native_pty_system().openpty(size(30))?;
    let mut cmd = CommandBuilder::new("tmux");
    cmd.env("TERM", "xterm-256color");
    cmd.args(["-N", "-S"]);
    cmd.arg(store.tmux());
    cmd.args(["attach-session", "-E", "-t", &r.session]);
    let mut child = pty.slave.spawn_command(cmd)?;
    drop(pty.slave);
    let tmux = |args: &[&str]| {
        let out = Command::new("tmux")
            .args(["-N", "-S"])
            .arg(store.tmux())
            .args(args)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    // tmux 3.7b can return empty output for a single-key lookup.
    let binding = || {
        tmux(&["list-keys"])
            .lines()
            .find(|line| line.split_whitespace().skip(2).take(2).eq(["root", "F8"]))
            .unwrap_or_default()
            .to_owned()
    };
    expect(&mut provider, Control::Visibility(true)).await;
    assert!(binding().contains(r.panel.as_ref().unwrap()));
    pty.master.resize(size(15))?;
    expect(&mut provider, Control::Visibility(false)).await;
    until(|| store.load().unwrap().panel.is_none()).await;
    assert!(binding().is_empty());
    pty.master.resize(size(30))?;
    expect(&mut provider, Control::Visibility(true)).await;
    let rebuilt = store.load()?.panel.unwrap();
    assert_ne!(Some(&rebuilt), r.panel.as_ref());
    assert!(binding().contains(&rebuilt));
    assert_eq!(
        tmux(&["display-message", "-p", "#{pane_id}"]).trim(),
        r.upper
    );
    if lose_provider {
        drop(provider);
        pty.master.resize(size(15))?;
    } else {
        tmux(&["kill-pane", "-t", &rebuilt]);
        expect(&mut provider, Control::Visibility(false)).await;
    }
    until(|| store.load().unwrap().panel.is_none()).await;
    assert!(binding().is_empty());
    if lose_provider {
        pty.master.resize(size(30))?;
        sleep(Duration::from_millis(400)).await;
        assert!(
            store.load()?.panel.is_none(),
            "provider fault allowed rebuild"
        );
        assert!(binding().is_empty());
    }
    assert_eq!(f.calls(), [r.upper_pid]);
    fs::remove_file(f.0.path().join("hold"))?;
    expect(&mut launcher, Control::End(0)).await;
    launcher.write_all(&frame(Control::Receipt)).await?;
    finished(&store).await;
    child.wait()?;
    Ok(())
}

#[tokio::test]
async fn cancelled_preparation_removes_a_delayed_waiter() {
    let f = Fixture::new("late-upper");
    assert!(matches!(f.launch().await, Launch::Direct(0)));
    assert_eq!(f.calls().len(), 1);
    let pid: i32 = fs::read_to_string(f.0.path().join("waiting-pid"))
        .unwrap()
        .parse()
        .unwrap();
    timeout(Duration::from_secs(4), async {
        while fs::read_dir(f.root()).unwrap().next().is_some() {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("cancelled waiter left a tmux session");
    until(|| unsafe { libc::kill(pid, 0) } != 0).await;
}

fn delayed_tmux(flag: &str) -> Fixture {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let f = Fixture::new(flag);
    symlink(examples().join("launch_driver"), f.0.path().join("driver")).unwrap();
    for (name, body) in [
        (
            "helper",
            r#"#!/bin/sh
export REAL_TMUX="$(command -v tmux)"
export PATH="$PWD:$PATH"
exec ./driver "$@"
"#,
        ),
        (
            "tmux",
            r#"#!/bin/sh
if [ "$4" = kill-pane ]; then
    echo "$6" >> removed
fi
if [ "$5" = new-session ] && [ -f lost-create ]; then
    "$REAL_TMUX" "$@" >/dev/null || exit 1
    if [ -f replace ]; then
        "$REAL_TMUX" -N -S "$4" respawn-pane -k -t %0 /bin/cat -u || exit 1
    fi
    "$REAL_TMUX" -N -S "$4" display-message -p '#{pane_pid}' > created-pid || exit 1
    exec sleep 3
fi
if [ "$4" = list-panes ] && [ -f fail-first ]; then
    mv fail-first injected
    exit 1
fi
if [ "$4" = list-panes ] && [ -f fail-live ]; then
    echo failed >> live-errors
    exit 1
fi
if [ "$4" = split-window ] && [ -f late-ready ]; then
    "$REAL_TMUX" "$@" || exit 1
    touch injected
    sleep 0.7
    exit 0
fi
exec "$REAL_TMUX" "$@"
"#,
        ),
    ] {
        let file = f.0.path().join(name);
        fs::write(&file, body).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o700)).unwrap();
    }
    f
}

#[tokio::test]
async fn lost_creation_reply_cancels_only_the_original_waiter() {
    for replace in [false, true] {
        let f = delayed_tmux("lost-create");
        if replace {
            fs::write(f.0.path().join("replace"), []).unwrap();
        }
        assert!(matches!(f.launch().await, Launch::Direct(0)));
        assert_eq!(f.calls().len(), 1);
        let pid: i32 = fs::read_to_string(f.0.path().join("created-pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(pid > 1);
        if replace {
            assert_eq!(unsafe { libc::kill(pid, 0) }, 0);
            let dir = fs::read_dir(f.root())
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            assert!(
                Command::new("tmux")
                    .args(["-N", "-S"])
                    .arg(dir.join("tmux"))
                    .arg("kill-server")
                    .status()
                    .unwrap()
                    .success()
            );
        } else {
            // Direct fallback can finish before the supervisor has removed
            // the cancelled session. Require both cleanup and process exit.
            until(|| fs::read_dir(f.root()).unwrap().next().is_none()).await;
            until(|| unsafe { libc::kill(pid, 0) } != 0).await;
        }
    }
}

#[tokio::test]
async fn failed_live_inspection_leaves_session_recoverable() {
    let f = delayed_tmux("hold");
    let (store, mut launcher) = f.live().await;
    let pid = store.load().unwrap().upper_pid;
    let fault = f.0.path().join("fail-live");
    fs::write(&fault, "").unwrap();
    assert!(
        Command::new("tmux")
            .args(["-N", "-S"])
            .arg(store.tmux())
            .args(["wait-for", "-S", "hud"])
            .status()
            .unwrap()
            .success()
    );
    until(|| {
        fs::read_to_string(f.0.path().join("live-errors")).is_ok_and(|s| s.lines().count() >= 2)
    })
    .await;
    let mut byte = [0];
    assert_eq!(
        timeout(Duration::from_secs(2), launcher.read(&mut byte))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    fs::remove_file(fault).unwrap();
    assert_eq!(store.result().unwrap(), None);
    assert_eq!(store.load().unwrap().state, State::Released);
    assert_eq!(store.load().unwrap().upper_pid, pid);
    assert!(
        Command::new("tmux")
            .args(["-N", "-S"])
            .arg(store.tmux())
            .args(["kill-server"])
            .status()
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn failed_first_inspection_keeps_cleanup_ownership() {
    let f = delayed_tmux("fail-first");
    assert!(matches!(f.launch().await, Launch::Direct(0)));
    assert!(f.0.path().join("injected").exists());
    assert_eq!(f.calls().len(), 1);
    until(|| fs::read_dir(f.root()).unwrap().next().is_none()).await;
}

#[tokio::test]
async fn ready_budget_includes_split_command_time() {
    let f = delayed_tmux("late-ready");
    let result = f.launch().await;
    assert!(f.0.path().join("injected").exists());
    assert!(
        matches!(result, Launch::Direct(0)),
        "late READY released Codex"
    );
    assert_eq!(f.calls().len(), 1);
    assert_eq!(f.argv(f.calls()[0]), f.args());
    until(|| fs::read_dir(f.root()).unwrap().next().is_none()).await;
}

#[tokio::test]
async fn multiple_death_notifications_remove_the_upper_once() {
    let f = delayed_tmux("hold");
    let (store, mut launcher) = f.live().await;
    let upper = store.load().unwrap().upper;
    fs::remove_file(f.0.path().join("hold")).unwrap();
    expect(&mut launcher, Control::End(0)).await;
    for _ in 0..2 {
        let output = Command::new("tmux")
            .args(["-N", "-S"])
            .arg(store.tmux())
            .args(["wait-for", "-S", "hud"])
            .output()
            .unwrap();
        assert!(output.status.success());
    }
    launcher.write_all(&frame(Control::Receipt)).await.unwrap();
    finished(&store).await;
    let removals = fs::read_to_string(f.0.path().join("removed")).unwrap();
    assert_eq!(removals.lines().filter(|pane| *pane == upper).count(), 1);
}

async fn delayed_handoff(flag: &str) {
    let f = Fixture::new(flag);
    let Launch::Released { id, control } = f.launch().await else {
        panic!("lost committed release")
    };
    let store = Store::open(&f.root(), &id).unwrap();
    let result = codex_hud_rs::session::join(&store, control).await;
    assert_eq!(result.ok(), Some(42));
    until(|| f.0.path().join("receipt").exists()).await;
    assert_eq!(
        fs::read(f.0.path().join("receipt")).unwrap(),
        frame(Control::Receipt)
    );
    assert!(f.calls().is_empty());
}
#[tokio::test]
async fn late_release_before_end() {
    delayed_handoff("late-reply").await;
}
#[tokio::test]
async fn partial_release_before_end() {
    delayed_handoff("partial-reply").await;
}

#[tokio::test]
async fn late_registration_after_soft_deadline_keeps_panel_and_upper() {
    let f = Fixture::new("hold");
    let (store, _launcher) = f.live().await;
    let before = store.load().unwrap();
    sleep(Duration::from_secs(6)).await;
    let mut provider = UnixStream::connect(store.control()).await.unwrap();
    provider
        .write_all(&[frame(Control::Register), frame(Control::Claim)].concat())
        .await
        .unwrap();
    expect(&mut provider, Control::Grant).await;
    assert_eq!(store.load().unwrap().panel, before.panel);
    assert_eq!(f.calls(), [before.upper_pid]);
    fs::remove_file(f.0.path().join("hold")).unwrap();
    finished(&store).await;
}

#[tokio::test]
async fn project_record_is_private_and_bound_to_the_live_upper() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new("hold");
    let (store, mut launcher) = f.live().await;
    let path = store.dir().join("project.json");
    let data = fs::read(&path).expect("missing project identity");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let meta: serde_json::Value = serde_json::from_slice(&data).unwrap();
    assert_eq!(meta["id"], store.id());
    assert_eq!(meta["upper_pid"], store.load().unwrap().upper_pid);
    assert_eq!(meta["version"], 1);
    assert!(!String::from_utf8(data).unwrap().contains("injected"));
    fs::remove_file(f.0.path().join("hold")).unwrap();
    expect(&mut launcher, Control::End(0)).await;
    launcher.write_all(&frame(Control::Receipt)).await.unwrap();
    finished(&store).await;
}
