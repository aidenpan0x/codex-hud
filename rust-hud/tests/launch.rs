use codex_hud_rs::{
    entry::{Capabilities, Entry, Invocation, Provider},
    launch::{Launch, start_with},
    store::{State, Store},
    wire::{Control, Frame},
};
use std::{
    ffi::OsString,
    fs,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::{sleep, timeout},
};

fn examples() -> &'static Path {
    static BUILD: OnceLock<PathBuf> = OnceLock::new();
    BUILD.get_or_init(|| {
        let build = Command::new(env!("CARGO"))
            .args([
                "build",
                "--locked",
                "--example",
                "fake_codex",
                "--example",
                "launch_driver",
                "--message-format=json-render-diagnostics",
            ])
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        String::from_utf8(build.stdout)
            .unwrap()
            .lines()
            .filter_map(|s| serde_json::from_str::<serde_json::Value>(s).ok())
            .find_map(|j| {
                Some(
                    PathBuf::from(j["executable"].as_str()?)
                        .parent()?
                        .to_owned(),
                )
            })
            .unwrap()
    })
}
struct Fixture(TempDir);
impl Fixture {
    fn new(flag: &str) -> Self {
        examples();
        let d = tempfile::tempdir_in("/private/tmp").unwrap();
        fs::write(d.path().join(flag), []).unwrap();
        Self(d)
    }
    fn root(&self) -> PathBuf {
        self.0.path().join("root")
    }
    fn args(&self) -> Vec<OsString> {
        vec![
            "-m".into(),
            OsString::from_vec(b"one ' \" \n\xff $(touch injected);".to_vec()),
        ]
    }
    async fn launch(&self) -> Launch {
        let i = Invocation {
            entry: Entry::Explicit,
            args: self.args(),
            cli: Some(examples().join("fake_codex")),
            cwd: self.0.path().into(),
            tty: [true; 3],
            size: (100, 30),
            inside_tmux: false,
            tmux_found: true,
            provider: Provider::Default,
            capabilities: Capabilities {
                tmux: true,
                single_sender: true,
            },
        };
        let helper = self.0.path().join("helper");
        let driver = if helper.exists() {
            helper
        } else {
            examples().join("launch_driver")
        };
        start_with(i, &self.root(), &driver).await.unwrap()
    }
    fn calls(&self) -> Vec<u32> {
        fs::read_to_string(self.0.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .map(|n| n.parse().unwrap())
            .collect()
    }
    fn argv(&self, pid: u32) -> Vec<OsString> {
        let data = fs::read(self.0.path().join(format!("argv-{pid}"))).unwrap();
        data.strip_suffix(&[0])
            .unwrap()
            .split(|b| *b == 0)
            .map(|s| OsString::from_vec(s.to_vec()))
            .collect()
    }
    async fn live(&self) -> (Store, UnixStream) {
        let result = self.launch().await;
        let Launch::Released { id, control } = result else {
            panic!("expected released session")
        };
        let store = Store::open(&self.root(), &id).unwrap();
        let r = store.load().unwrap();
        assert_eq!(r.state, State::Released);
        assert!(r.panel.is_some());
        assert!(store.claim().is_err());
        until(|| !self.calls().is_empty()).await;
        assert_eq!(self.calls(), [r.upper_pid]);
        (store, control)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.path().join("hold"));
        if let Ok(entries) = fs::read_dir(self.root()) {
            for d in entries.flatten() {
                let socket = d.path().join("tmux");
                if std::thread::panicking() && socket.exists() {
                    let _ = Command::new("tmux")
                        .args(["-N", "-S"])
                        .arg(socket)
                        .args(["kill-server"])
                        .output();
                }
            }
        }
    }
}
async fn until(f: impl Fn() -> bool) {
    timeout(Duration::from_secs(2), async {
        while !f() {
            sleep(Duration::from_millis(20)).await
        }
    })
    .await
    .unwrap()
}
async fn finished(store: &Store) {
    // A durable result precedes tmux cleanup. Keep the TempDir alive until
    // the owning supervisor relinquishes its lock and the server is gone.
    until(|| store.result().ok().flatten() == Some(0) && store.claim().is_ok()).await;
    let output = Command::new("tmux")
        .args(["-N", "-S"])
        .arg(store.tmux())
        .arg("has-session")
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "private tmux server still running"
    );
}

fn frame(message: Control) -> Vec<u8> {
    Frame::Control { message }.encode().unwrap()
}
async fn expect(stream: &mut UnixStream, message: Control) {
    let mut line = vec![0; frame(message).len()];
    timeout(Duration::from_secs(2), stream.read_exact(&mut line))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(line, frame(message));
}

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
    sleep(Duration::from_millis(4500)).await;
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
    let (store, _launcher) = f.live().await;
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
    let (store, _launcher) = f.live().await;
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
    let binding = || tmux(&["list-keys", "-T", "root", "F8"]);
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
if [ "$4" = list-panes ] && [ -f fail-first ]; then
    mv fail-first injected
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
