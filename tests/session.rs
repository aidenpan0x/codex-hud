include!("support/fixture.rs");

fn tmux(store: &Store, args: &[&str]) -> String {
    let out = Command::new("tmux")
        .args(["-N", "-S"])
        .arg(store.tmux())
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}", out);
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

async fn reserve(store: &Store) -> (UnixStream, bool) {
    let mut control = UnixStream::connect(store.control()).await.unwrap();
    control.write_all(&frame(Control::Attach)).await.unwrap();
    use codex_hud_rs::wire::{Channel, Decoder, Role};
    let mut decoder = Decoder::new(Channel::Control, Role::Supervisor);
    let granted = timeout(Duration::from_secs(1), async {
        loop {
            let byte = control.read_u8().await.unwrap();
            if let Some(Frame::Control { message }) = decoder.push(&[byte]).unwrap().pop() {
                break matches!(message, Control::Reserved(_));
            }
        }
    })
    .await
    .unwrap();
    (control, granted)
}

#[tokio::test]
async fn single_attach_exit_wins() {
    let f = Fixture::new("hold");
    let (store, launcher) = f.live().await;
    let pid = store.load().unwrap().upper_pid;
    assert!(!reserve(&store).await.1);
    drop(launcher);
    until(|| session::list(&f.root()).unwrap()[0].status == Status::Available).await;
    let (a, b) = tokio::join!(reserve(&store), reserve(&store));
    assert_eq!(usize::from(a.1) + usize::from(b.1), 1);
    let mut winner = if a.1 { a.0 } else { b.0 };
    assert_eq!(store.load().unwrap().upper_pid, pid);
    assert_eq!(f.calls(), [pid]);
    fs::write(f.0.path().join("exit42"), []).unwrap();
    fs::remove_file(f.0.path().join("hold")).unwrap();
    expect(&mut winner, Control::End(42)).await;
    assert_eq!(store.result().unwrap(), Some(42));
    winner.write_all(&frame(Control::Receipt)).await.unwrap();
    until(|| !store.dir().exists()).await;
}

#[tokio::test]
async fn retained_result_outlives_disconnection() {
    let f = Fixture::new("hold");
    let (store, launcher) = f.live().await;
    fs::write(f.0.path().join("exit42"), []).unwrap();
    fs::remove_file(f.0.path().join("hold")).unwrap();
    until(|| store.result().ok().flatten() == Some(42)).await;
    drop(launcher);
    sleep(Duration::from_millis(500)).await;
    assert_eq!(
        tmux(
            &store,
            &[
                "display-message",
                "-p",
                "-t",
                &store.load().unwrap().upper,
                "#{pane_dead}"
            ]
        ),
        "1"
    );
    sleep(Duration::from_millis(1500)).await;
    assert_eq!(store.result().unwrap(), Some(42));
    assert!(store.claim().is_err());
    assert!(
        !Command::new("tmux")
            .args(["-N", "-S"])
            .arg(store.tmux())
            .arg("has-session")
            .output()
            .unwrap()
            .status
            .success()
    );
    sleep(Duration::from_millis(1750)).await;
    assert_eq!(store.result().unwrap(), Some(42));
    until(|| !store.dir().exists()).await;
}

#[tokio::test]
async fn exit_before_attach_and_crash() {
    let mut outcomes = vec![];
    for code in [0, 42, 143, 125] {
        let f = Fixture::new("hold");
        let (store, mut launcher) = f.live().await;
        let pid = store.load().unwrap().upper_pid;
        match code {
            125 => {
                tmux(&store, &["kill-server"]);
            }
            143 => assert_eq!(unsafe { libc::kill(pid as _, libc::SIGTERM) }, 0),
            _ => {
                if code == 42 {
                    fs::write(f.0.path().join("exit42"), []).unwrap();
                }
                fs::remove_file(f.0.path().join("hold")).unwrap();
            }
        }
        expect(&mut launcher, Control::End(code)).await;
        outcomes.push(store.result().unwrap().unwrap());
        launcher.write_all(&frame(Control::Receipt)).await.unwrap();
        until(|| !store.dir().exists()).await;
        assert_eq!(f.calls(), [pid]);
    }
    assert_eq!(outcomes, [0, 42, 143, 125]);
}

#[tokio::test]
async fn interrupted_and_expired_reservations() {
    let f = Fixture::new("hold");
    let (store, launcher) = f.live().await;
    drop(launcher);
    until(|| session::list(&f.root()).unwrap()[0].status == Status::Available).await;
    let (a, accepted) = reserve(&store).await;
    assert!(accepted);
    drop(a);
    until(|| session::list(&f.root()).unwrap()[0].status == Status::Available).await;
    let (stale, accepted) = reserve(&store).await;
    assert!(accepted);
    assert!(!reserve(&store).await.1);
    sleep(Duration::from_millis(2700)).await;
    assert!(!reserve(&store).await.1);
    until(|| session::list(&f.root()).unwrap()[0].status == Status::Available).await;
    let (mut next, accepted) = reserve(&store).await;
    assert!(accepted);
    drop(stale);
    fs::remove_file(f.0.path().join("hold")).unwrap();
    expect(&mut next, Control::End(0)).await;
    next.write_all(&frame(Control::Receipt)).await.unwrap();
    finished(&store).await;
}

#[tokio::test]
async fn foreign_pane_survives() {
    let f = Fixture::new("hold");
    let (store, mut launcher) = f.live().await;
    let extra = tmux(
        &store,
        &["split-window", "-dP", "-F", "#{pane_id}", "sleep", "20"],
    );
    until(|| store.load().is_ok_and(|r| r.panel.is_none())).await;
    fs::remove_file(f.0.path().join("hold")).unwrap();
    expect(&mut launcher, Control::Retained).await;
    expect(&mut launcher, Control::End(0)).await;
    launcher.write_all(&frame(Control::Receipt)).await.unwrap();
    until(|| store.claim().is_ok()).await;
    assert_eq!(
        tmux(
            &store,
            &["display-message", "-p", "-t", &extra, "#{pane_dead}"]
        ),
        "0"
    );
    assert!(!store.dir().join("exit.json").exists());
    tmux(&store, &["kill-server"]);
}

use codex_hud_rs::session::{self, Status};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};

#[tokio::test]
async fn launch_detach_and_two_real_clients() -> anyhow::Result<()> {
    use std::io::Read;
    let f = Fixture::new("hold");
    let spawn = |id: Option<&str>, rows| -> anyhow::Result<_> {
        let pty = native_pty_system().openpty(PtySize {
            rows,
            cols: 100,
            ..Default::default()
        })?;
        let mut cmd = CommandBuilder::new(examples().join("launch_driver"));
        cmd.env("TERM", "xterm-256color");
        cmd.cwd(f.0.path());
        cmd.arg(if id.is_some() { "attach" } else { "start" });
        cmd.arg(f.root());
        if let Some(id) = id {
            cmd.arg(id);
        }
        let child = pty.slave.spawn_command(cmd)?;
        let mut reader = pty.master.try_clone_reader()?;
        let output = std::thread::spawn(move || {
            let mut output = vec![];
            let _ = reader.read_to_end(&mut output);
            output
        });
        Ok((child, output))
    };
    assert!(session::list(&f.root())?.is_empty());
    let (mut first, output) = spawn(None, 30)?;
    until(|| !f.calls().is_empty()).await;
    let id = session::list(&f.root())?.remove(0).id;
    let store = Store::open(&f.root(), &id)?;
    let pid = store.load()?.upper_pid;
    let clients = || tmux(&store, &["list-clients", "-F", "#{client_height}"]);
    until(|| clients() == "30").await;
    assert_eq!(session::list(&f.root())?[0].status, Status::Busy);
    tmux(&store, &["detach-client"]);
    assert_eq!(first.wait()?.exit_code(), 0);
    let output = output.join().unwrap();
    assert!(
        String::from_utf8_lossy(&output).contains(&id),
        "{:?}",
        String::from_utf8_lossy(&output)
    );
    assert_eq!(session::list(&f.root())?[0].status, Status::Available);
    assert!(
        session::attach_with(&f.root(), "ffffffffffffffff")
            .await
            .is_err()
    );
    let (mut a, _ta) = spawn(Some(&id), 40)?;
    let (mut b, _tb) = spawn(Some(&id), 20)?;
    until(|| !clients().is_empty()).await;
    let mut winner = timeout(Duration::from_secs(2), async {
        loop {
            if let Some(status) = a.try_wait().unwrap() {
                assert!(!status.success());
                assert_eq!(clients(), "20");
                break b;
            }
            if let Some(status) = b.try_wait().unwrap() {
                assert!(!status.success());
                assert_eq!(clients(), "40");
                break a;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    sleep(Duration::from_millis(3200)).await;
    assert!(winner.try_wait()?.is_none());
    assert_eq!(store.load()?.upper_pid, pid);
    assert_eq!(f.calls(), [pid]);
    fs::write(f.0.path().join("exit42"), [])?;
    fs::remove_file(f.0.path().join("hold"))?;
    assert_eq!(winner.wait()?.exit_code(), 42);
    finished(&store).await;
    assert!(session::list(&f.root())?.is_empty());
    Ok(())
}

#[tokio::test]
async fn death_wins_even_if_detach_message_arrives_first() {
    let f = Fixture::new("hold");
    let (store, mut launcher) = f.live().await;
    tmux(&store, &["set-hook", "-gu", "pane-died"]);
    tmux(&store, &["set-hook", "-gu", "pane-exited"]);
    fs::write(f.0.path().join("exit42"), []).unwrap();
    fs::remove_file(f.0.path().join("hold")).unwrap();
    let target = store.load().unwrap().upper;
    until(|| {
        tmux(
            &store,
            &["display-message", "-p", "-t", &target, "#{pane_dead}"],
        ) == "1"
    })
    .await;
    launcher
        .write_all(&frame(Control::ClientGone))
        .await
        .unwrap();
    expect(&mut launcher, Control::End(42)).await;
    launcher.write_all(&frame(Control::Receipt)).await.unwrap();
    finished(&store).await;
}

#[tokio::test]
async fn mismatched_marker_refuses_attach_without_touching_targets() {
    let f = Fixture::new("hold");
    let (store, launcher) = f.live().await;
    drop(launcher);
    until(|| session::list(&f.root()).unwrap()[0].status == Status::Available).await;
    let pid = store.load().unwrap().upper_pid;
    tmux(&store, &["set", "-s", "@hud", "other"]);
    assert_eq!(session::list(&f.root()).unwrap()[0].status, Status::Expired);
    assert!(session::attach_with(&f.root(), store.id()).await.is_err());
    assert_eq!(f.calls(), [pid]);
    tmux(&store, &["set", "-s", "@hud", store.id()]);
    fs::remove_file(f.0.path().join("hold")).unwrap();
    finished(&store).await;
}

#[tokio::test]
async fn actual_client_blocks_fresh_reservation_without_launcher() -> anyhow::Result<()> {
    let f = Fixture::new("hold");
    let (store, launcher) = f.live().await;
    drop(launcher);
    until(|| session::list(&f.root()).unwrap()[0].status == Status::Available).await;
    let (mut pending, accepted) = reserve(&store).await;
    assert!(accepted);
    let pty = native_pty_system().openpty(PtySize {
        rows: 28,
        cols: 100,
        ..Default::default()
    })?;
    let mut cmd = CommandBuilder::new("tmux");
    cmd.env("TERM", "xterm-256color");
    cmd.args(["-N", "-S"]);
    cmd.arg(store.tmux());
    cmd.args(["attach-session", "-E", "-t", &store.load()?.session]);
    let mut external = pty.slave.spawn_command(cmd)?;
    drop(pty.slave);
    let mut reader = pty.master.try_clone_reader()?;
    let drain = std::thread::spawn(move || std::io::copy(&mut reader, &mut std::io::sink()));
    until(|| tmux(&store, &["list-clients", "-F", "#{client_height}"]) == "28").await;
    sleep(Duration::from_millis(3200)).await;
    expect(&mut pending, Control::Deny).await;
    assert!(!reserve(&store).await.1);
    assert_eq!(
        tmux(&store, &["list-clients", "-F", "#{client_height}"]),
        "28"
    );
    tmux(&store, &["detach-client"]);
    external.wait()?;
    let _ = drain.join().unwrap();
    fs::remove_file(f.0.path().join("hold"))?;
    finished(&store).await;
    Ok(())
}

#[tokio::test]
async fn expired_initial_grant_cannot_attach_late() -> anyhow::Result<()> {
    delayed_client(Competitor::Attached).await
}

#[tokio::test]
async fn expired_grant_cannot_use_another_pending_reservation() -> anyhow::Result<()> {
    delayed_client(Competitor::Pending).await
}

#[tokio::test]
async fn external_client_during_reservation_is_not_a_detach() -> anyhow::Result<()> {
    delayed_client(Competitor::External).await
}

enum Competitor {
    Attached,
    Pending,
    External,
}

async fn delayed_client(competitor: Competitor) -> anyhow::Result<()> {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new("hold");
    let spawn = |id: Option<&str>, rows| -> anyhow::Result<_> {
        let pty = native_pty_system().openpty(PtySize {
            rows,
            cols: 100,
            ..Default::default()
        })?;
        let mut cmd = CommandBuilder::new(examples().join("launch_driver"));
        cmd.env("TERM", "xterm-256color");
        if id.is_none() {
            cmd.env(
                "PATH",
                format!("{}:{}", f.0.path().display(), std::env::var("PATH")?),
            );
        }
        cmd.cwd(f.0.path());
        cmd.arg(if id.is_some() { "attach" } else { "start" });
        cmd.arg(f.root());
        if let Some(id) = id {
            cmd.arg(id);
        }
        let child = pty.slave.spawn_command(cmd)?;
        let mut reader = pty.master.try_clone_reader()?;
        let output = std::thread::spawn(move || {
            let mut output = vec![];
            let _ = reader.read_to_end(&mut output);
            output
        });
        Ok((child, output))
    };

    let script = f.0.path().join("tmux");
    fs::write(
        &script,
        r#"#!/bin/sh
PATH=${PATH#*:}
case "$*" in *attach-session*)
    trap '' TERM
    touch delayed
    while [ ! -f release ]; do sleep 0.01; done
    trap - TERM
    ;;
esac
exec tmux "$@"
"#,
    )?;
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700))?;
    let (mut first, _output) = spawn(None, 30)?;
    until(|| f.0.path().join("delayed").exists()).await;
    let id = session::list(&f.root())?.remove(0).id;
    let store = Store::open(&f.root(), &id)?;
    if matches!(competitor, Competitor::External) {
        let pty = native_pty_system().openpty(PtySize {
            rows: 28,
            cols: 100,
            ..Default::default()
        })?;
        let mut cmd = CommandBuilder::new("tmux");
        cmd.env("TERM", "xterm-256color");
        cmd.args(["-N", "-S"]);
        cmd.arg(store.tmux());
        cmd.args(["attach-session", "-E", "-t", &store.load()?.session]);
        let mut external = pty.slave.spawn_command(cmd)?;
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader()?;
        let drain = std::thread::spawn(move || std::io::copy(&mut reader, &mut std::io::sink()));
        until(|| tmux(&store, &["list-clients", "-F", "#{client_height}"]) == "28").await;

        fs::write(f.0.path().join("release"), [])?;
        let status = first.wait()?;
        let output = _output.join().unwrap();
        assert!(!status.success(), "rejected attach returned success");
        assert!(!String::from_utf8_lossy(&output).contains("Detached."));
        assert_eq!(
            tmux(&store, &["list-clients", "-F", "#{client_height}"]),
            "28"
        );
        tmux(&store, &["detach-client"]);
        external.wait()?;
        let _ = drain.join().unwrap();
        fs::remove_file(f.0.path().join("hold"))?;
        finished(&store).await;
        return Ok(());
    }
    let first_pid = first.process_id().unwrap() as i32;
    struct Resume(i32);
    impl Drop for Resume {
        fn drop(&mut self) {
            unsafe {
                libc::kill(self.0, libc::SIGCONT);
            }
        }
    }
    assert_eq!(unsafe { libc::kill(first_pid, libc::SIGSTOP) }, 0);
    let resume = Resume(first_pid);
    sleep(Duration::from_millis(3100)).await;
    until(|| session::list(&f.root()).unwrap()[0].status == Status::Available).await;
    let clients = || tmux(&store, &["list-clients", "-F", "#{client_height}"]);
    if matches!(competitor, Competitor::Pending) {
        let (mut winner, accepted) = reserve(&store).await;
        assert!(accepted);
        fs::write(f.0.path().join("release"), [])?;
        sleep(Duration::from_millis(200)).await;
        assert_eq!(clients(), "");
        drop(resume);
        assert!(!first.wait()?.success());
        fs::remove_file(f.0.path().join("hold"))?;
        expect(&mut winner, Control::End(0)).await;
        winner.write_all(&frame(Control::Receipt)).await?;
        finished(&store).await;
        return Ok(());
    }
    let (mut second, _output2) = spawn(Some(&id), 40)?;
    until(|| clients() == "40").await;
    fs::write(f.0.path().join("release"), [])?;
    sleep(Duration::from_millis(200)).await;
    assert_eq!(clients(), "40");
    assert_eq!(
        tmux(&store, &["display-message", "-p", "#{window_height}"]),
        "40"
    );
    drop(resume);
    assert!(!first.wait()?.success());
    fs::remove_file(f.0.path().join("hold"))?;
    assert_eq!(second.wait()?.exit_code(), 0);
    finished(&store).await;
    Ok(())
}
