include!("support/fixture.rs");

use codex_hud_rs::{session, tmux::Tmux};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};

fn tmux(s: &Store, args: &[&str]) -> String {
    let out = Command::new("tmux")
        .args(["-N", "-S"])
        .arg(s.tmux())
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn foreground(f: &Fixture, id: Option<&str>) -> Box<dyn portable_pty::Child + Send + Sync> {
    let mut cmd = CommandBuilder::new(examples().join("launch_driver"));
    cmd.cwd(f.0.path());
    cmd.arg(if id.is_some() { "attach" } else { "start" });
    cmd.arg(f.root());
    if let Some(id) = id {
        cmd.arg(id);
    }
    terminal(cmd)
}

fn terminal(mut cmd: CommandBuilder) -> Box<dyn portable_pty::Child + Send + Sync> {
    let pty = native_pty_system()
        .openpty(PtySize {
            rows: 30,
            cols: 100,
            ..Default::default()
        })
        .unwrap();
    cmd.env("TERM", "xterm-256color");
    let child = pty.slave.spawn_command(cmd).unwrap();
    let mut reader = pty.master.try_clone_reader().unwrap();
    std::thread::spawn(move || std::io::copy(&mut reader, &mut std::io::sink()));
    child
}

fn crash(f: &Fixture) {
    let pid: i32 = fs::read_to_string(f.0.path().join("supervisor-pid"))
        .unwrap()
        .parse()
        .unwrap();
    assert!(pid > 1);
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
}

fn exit42(f: &Fixture) {
    fs::write(f.0.path().join("exit42"), []).unwrap();
    fs::remove_file(f.0.path().join("hold")).unwrap();
}
fn clients(s: &Store) -> String {
    tmux(s, &["list-clients", "-F", "#{client_pid}"])
}

#[tokio::test]
async fn original_launcher_survives_crash() {
    let f = Fixture::new("hold");
    let mut child = foreground(&f, None);
    until(|| !f.calls().is_empty()).await;
    let s = Store::open(&f.root(), &session::list(&f.root()).unwrap()[0].id).unwrap();
    until(|| !clients(&s).is_empty()).await;
    let client = clients(&s);
    let pid = s.load().unwrap().upper_pid;
    tmux(&s, &["bind-key", "-n", "F8", "display-message", "stale"]);
    tmux(&s, &["set-hook", "-gu", "pane-died"]);
    tmux(&s, &["set-hook", "-gu", "pane-exited"]);
    crash(&f);
    until(|| s.load().is_ok_and(|r| r.panel.is_none()) || clients(&s).is_empty()).await;
    assert_eq!(clients(&s), client);
    assert!(!tmux(&s, &["list-keys", "-T", "root"]).contains("F8"));
    until(|| tmux(&s, &["list-panes", "-a", "-F", "#{pane_pid}"]) == pid.to_string()).await;
    exit42(&f);
    let original_launcher_code = timeout(Duration::from_secs(2), async {
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status.exit_code();
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("replacement did not re-arm exit monitoring");
    assert_eq!(original_launcher_code, 42);
    finished(&s).await;
    assert_eq!(f.calls(), [pid]);
}

#[tokio::test]
async fn only_one_replacement() {
    let f = Fixture::new("hold");
    let (s, launcher) = f.live().await;
    let pid = s.load().unwrap().upper_pid;
    drop(launcher);
    until(|| !s.dir().join("reserved").exists()).await;
    crash(&f);
    until(|| s.claim().is_ok()).await;
    let mut a = foreground(&f, Some(s.id()));
    let mut b = foreground(&f, Some(s.id()));
    let mut winner = timeout(Duration::from_secs(4), async {
        loop {
            if let Some(status) = a.try_wait().unwrap() {
                assert!(!status.success());
                break b;
            }
            if let Some(status) = b.try_wait().unwrap() {
                assert!(!status.success());
                break a;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        winner.try_wait().unwrap().is_none(),
        "neither launcher took over"
    );
    until(|| !clients(&s).is_empty()).await;
    assert_eq!(clients(&s).lines().count(), 1);
    assert!(s.claim().is_err());
    assert_eq!(f.calls(), [pid]);
    exit42(&f);
    assert_eq!(winner.wait().unwrap().exit_code(), 42);
    finished(&s).await;
    until(|| f.0.path().join("replacements").exists()).await;
    let replacement_count = fs::read(f.0.path().join("replacements")).unwrap().len();
    assert_eq!(replacement_count, 1);
}

#[tokio::test]
async fn saved_result_after_crash_completes_cleanup() {
    let f = Fixture::new("hold");
    let (s, mut launcher) = f.live().await;
    let pid = s.load().unwrap().upper_pid;
    exit42(&f);
    expect(&mut launcher, Control::End(42)).await;
    crash(&f);
    until(|| s.claim().is_ok()).await;
    let mut child = foreground(&f, Some(s.id()));
    let status = timeout(Duration::from_secs(2), async {
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("cleanup must not delay result delivery");
    assert_eq!(status.exit_code(), 42);
    sleep(Duration::from_secs(2)).await;
    assert_eq!(s.result().unwrap(), Some(42));
    assert!(s.claim().is_err());
    assert!(
        !Command::new("tmux")
            .args(["-N", "-S"])
            .arg(s.tmux())
            .arg("has-session")
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(f.calls(), [pid]);
    timeout(Duration::from_secs(4), async {
        while s.dir().exists() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("dead supervisor left the private session behind");
    finished(&s).await;
}

#[tokio::test]
async fn saved_result_without_service() {
    let f = Fixture::new("hold");
    let (s, launcher) = f.live().await;
    exit42(&f);
    until(|| s.result().ok().flatten() == Some(42)).await;
    let mut launcher = launcher;
    expect(&mut launcher, Control::End(42)).await;
    drop(launcher);
    sleep(Duration::from_secs(2)).await;
    assert_eq!(session::attach_with(&f.root(), s.id()).await.ok(), Some(42));
    timeout(Duration::from_secs(3), async {
        while s.dir().exists() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn wedged_owner_preserves_server() {
    let f = Fixture::new("hold");
    let (s, mut launcher) = f.live().await;
    launcher.write_all(&frame(Control::Release)).await.unwrap();
    expect(&mut launcher, Control::Released).await;
    crash(&f);
    until(|| s.claim().is_ok()).await;
    let owner = s.claim().unwrap();
    let start = std::time::Instant::now();
    let locked_timeout_code = session::attach_with(&f.root(), s.id()).await.ok();
    assert_eq!(locked_timeout_code, Some(125));
    assert!((2.9..3.6).contains(&start.elapsed().as_secs_f64()));
    assert_eq!(
        tmux(&s, &["list-panes", "-a", "-F", "#{pane_pid}"]),
        s.load().unwrap().upper_pid.to_string()
    );
    assert_eq!(
        launcher.read_u8().await.unwrap_err().kind(),
        std::io::ErrorKind::UnexpectedEof
    );
    drop(owner);
    exit42(&f);
    until(|| tmux(&s, &["list-panes", "-a", "-F", "#{pane_dead}"]) == "1").await;
    assert_eq!(foreground(&f, Some(s.id())).wait().unwrap().exit_code(), 42);
    finished(&s).await;
}

struct Pause(i32);
impl Drop for Pause {
    fn drop(&mut self) {
        unsafe {
            libc::kill(self.0, libc::SIGCONT);
        }
    }
}

#[tokio::test]
async fn retry_when_elected_helper_dies_before_reply() {
    let f = Fixture::new("hold");
    let (s, launcher) = f.live().await;
    drop(launcher);
    until(|| !s.dir().join("reserved").exists()).await;
    crash(&f);
    until(|| s.claim().is_ok()).await;
    fs::write(f.0.path().join("kill-first"), []).unwrap();
    exit42(&f);
    until(|| tmux(&s, &["list-panes", "-a", "-F", "#{pane_dead}"]) == "1").await;
    let code = foreground(&f, Some(s.id())).wait().unwrap().exit_code();
    assert!(f.0.path().join("failed-election").exists());
    assert_eq!(code, 42);
    finished(&s).await;
}

#[tokio::test]
async fn takeover_keeps_exit_for_original_launcher() {
    let f = Fixture::new("hold");
    let mut child = foreground(&f, None);
    until(|| !f.calls().is_empty()).await;
    let s = Store::open(&f.root(), &session::list(&f.root()).unwrap()[0].id).unwrap();
    until(|| !clients(&s).is_empty()).await;
    let pid = child.process_id().unwrap() as i32;
    assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
    let guard = Pause(pid);
    crash(&f);
    until(|| s.claim().is_ok()).await;
    assert!(!foreground(&f, Some(s.id())).wait().unwrap().success());
    assert!(s.claim().is_err());
    exit42(&f);
    until(|| {
        !Command::new("tmux")
            .args(["-N", "-S"])
            .arg(s.tmux())
            .arg("has-session")
            .output()
            .unwrap()
            .status
            .success()
    })
    .await;
    sleep(Duration::from_millis(100)).await;
    drop(guard);
    assert_eq!(child.wait().unwrap().exit_code(), 42);
    sleep(Duration::from_secs(2)).await;
    finished(&s).await;
}

#[tokio::test]
async fn timeout_detaches_only_own_client() {
    let f = Fixture::new("hold");
    let mut child = foreground(&f, None);
    until(|| !f.calls().is_empty()).await;
    let s = Store::open(&f.root(), &session::list(&f.root()).unwrap()[0].id).unwrap();
    until(|| !clients(&s).is_empty()).await;
    let mut cmd = CommandBuilder::new("tmux");
    cmd.args(["-N", "-S"]);
    cmd.arg(s.tmux());
    cmd.args(["attach-session", "-E", "-t", &s.load().unwrap().session]);
    let mut other = terminal(cmd);
    until(|| clients(&s).lines().count() == 2).await;

    // Freeze the foreground only until we hold the dead manager's lock.
    let pid = child.process_id().unwrap() as i32;
    assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
    let guard = Pause(pid);
    crash(&f);
    until(|| s.claim().is_ok()).await;
    let owner = s.claim().unwrap();
    drop(guard);
    assert_eq!(child.wait().unwrap().exit_code(), 125);
    until(|| clients(&s).lines().count() == 1).await;
    assert_eq!(clients(&s), other.process_id().unwrap().to_string());
    drop(owner);

    // A stale pending grant must be cancelled even when the external
    // client prevents granting a fresh reservation.
    tmux(&s, &["set", "-s", "@hud_ticket", "t123"]);
    assert!(!foreground(&f, Some(s.id())).wait().unwrap().success());
    assert_eq!(tmux(&s, &["show-options", "-sv", "@hud_ticket"]), "closed");
    assert_eq!(clients(&s), other.process_id().unwrap().to_string());
    tmux(&s, &["detach-client"]);
    other.wait().unwrap();
    exit42(&f);
    finished(&s).await;
}

#[tokio::test]
async fn released_but_gate_lost_never_replays() {
    let f = Fixture::new("hold");
    let s = Store::create(&f.root()).unwrap();
    let owner = s.claim().unwrap();
    let tm = Tmux::create_with_upper(
        &s.tmux(),
        (100, 30),
        s.id(),
        &["/bin/sh".into(), "-c".into(), "exit 125".into()],
    )
    .unwrap();
    until(|| tm.inspect().unwrap().dead).await;
    owner
        .save(&s.record(&tm.inspect().unwrap(), State::Released).unwrap())
        .unwrap();
    drop(owner);
    assert_eq!(
        foreground(&f, Some(s.id())).wait().unwrap().exit_code(),
        125
    );
    finished(&s).await;
    assert!(f.calls().is_empty());
}
