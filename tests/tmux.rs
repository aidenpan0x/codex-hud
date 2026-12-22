use anyhow::{Result, ensure};
use codex_hud_rs::tmux::{PanelCommand, Targets, Tmux};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::{
    ffi::OsString,
    fs,
    io::Write,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

fn tmux(socket: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("tmux")
        .args(["-N", "-S"])
        .arg(socket)
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "tmux fixture: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn command(script: &str) -> [OsString; 3] {
    ["/bin/sh".into(), "-c".into(), script.into()]
}

// tmux 3.7b can return empty output for a direct F8 lookup.
fn f8_binding(socket: &Path) -> Result<Option<String>> {
    Ok(tmux(socket, &["list-keys"])?
        .lines()
        .find(|line| line.split_whitespace().skip(2).take(2).eq(["root", "F8"]))
        .map(str::to_owned))
}

fn until(server: &Tmux, ready: impl Fn(&Targets) -> bool) -> Result<Targets> {
    let start = Instant::now();
    loop {
        let actual = server.inspect()?;
        if ready(&actual) {
            return Ok(actual);
        }
        ensure!(
            start.elapsed() < Duration::from_secs(3),
            "timeout {actual:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn detach(socket: &Path, server: &Tmux, initial: &Targets) -> Result<bool> {
    let pty = native_pty_system().openpty(PtySize {
        rows: 62,
        cols: 204,
        ..Default::default()
    })?;
    let mut cmd = CommandBuilder::new("tmux");
    cmd.env("TERM", "xterm-256color");
    cmd.args(["-N", "-S"]);
    cmd.arg(socket);
    cmd.args(["attach-session", "-E", "-t", &initial.session]);
    let mut child = pty.slave.spawn_command(cmd)?;
    drop(pty.slave);
    // macOS can hold the exiting client open until its terminal output drains.
    let mut reader = pty.master.try_clone_reader()?;
    let drain = thread::spawn(move || std::io::copy(&mut reader, &mut std::io::sink()));
    until(server, |t| t.clients == 1)?;
    let mut writer = pty.master.take_writer()?;
    writer.write_all(b"\x02d")?;
    let after = until(server, |t| t.clients == 0)?;
    let status = child.wait()?;
    let _ = drain.join().unwrap();
    Ok(status.success() && !after.dead && initial.upper_pid == after.upper_pid)
}

struct Observed {
    exit_codes: [i32; 3],
    upper_retained: bool,
    detached_alive: bool,
    default_unchanged: bool,
    extra_pane_alive: bool,
}

#[test]
#[ignore = "requires real tmux and PTY"]
fn private_server_preserves_exit() -> Result<()> {
    // Use a subprocess so the isolated home cannot affect another test thread.
    if std::env::var_os("HUD_TMUX_FIXTURE").is_none() {
        let home = tempfile::tempdir_in("/private/tmp")?;
        let status = Command::new(std::env::current_exe()?)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", home.path())
            .env("TMPDIR", home.path())
            .env("SHELL", "/bin/sh")
            .env("HUD_TMUX_FIXTURE", "1")
            .current_dir(home.path())
            .args([
                "--exact",
                "private_server_preserves_exit",
                "--ignored",
                "--nocapture",
            ])
            .status()?;
        ensure!(status.success(), "tmux fixture failed");
        return Ok(());
    }
    ensure!(
        std::env::current_dir()? == Path::new(&std::env::var_os("HOME").unwrap()).canonicalize()?
            && std::env::current_dir()?.starts_with(Path::new("/tmp").canonicalize()?)
    );
    let config = "set -s exit-unattached on\nset -g destroy-unattached on\nset -g mouse on\nbind-key -n F8 display-message conflict\n";
    fs::write(".tmux.conf", config)?;
    removed_upper_releases_only_panel()?;
    let observed = probe()?;
    assert_eq!(observed.exit_codes, [0, 42, 143]);
    assert!(observed.upper_retained && observed.detached_alive);
    assert!(observed.default_unchanged && observed.extra_pane_alive);
    assert_eq!(fs::read_to_string(".tmux.conf")?, config);
    eprintln!(
        "exit codes={:?}, PTY detached, external pane retained",
        observed.exit_codes
    );
    Ok(())
}

struct Fixture(std::path::PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = tmux(&self.0, &["set", "-s", "exit-unattached", "on"]);
    }
}

fn probe() -> Result<Observed> {
    let root = std::env::current_dir()?;
    // The stand-in for a user's server always has an explicit test socket.
    let reference = root.join("reference");
    ensure!(
        Command::new("tmux")
            .args(["-f", "/dev/null", "-S"])
            .arg(&reference)
            .args([
                "new-session",
                "-d",
                "/bin/sleep",
                "6",
                ";",
                "set",
                "-g",
                "mouse",
                "on",
                ";",
                "bind-key",
                "-n",
                "F8",
                "display-message",
                "conflict"
            ])
            .status()?
            .success()
    );
    let original = f8_binding(&reference)?;
    assert!(
        original
            .as_ref()
            .is_some_and(|binding| binding.contains("conflict"))
    );
    let socket = root.join("a");
    let _guard = Fixture(socket.clone());
    let mut a = Tmux::create_with_upper(
        &socket,
        (204, 62),
        "sessionA",
        &command("echo $$ >>starts; read -r x; exit 42"),
    )?;
    let initial = a.inspect()?;
    eprintln!("first {initial:?}");
    assert_eq!(initial.marker, "sessionA");
    assert_eq!((initial.width, initial.height), (204, 62));
    assert!(
        initial.session.starts_with('$')
            && initial.window.starts_with('@')
            && initial.upper.starts_with('%')
    );
    assert!(Tmux::create(&socket, (80, 24)).is_err());
    let prefix = tmux(&socket, &["list-keys", "-T", "prefix"])?;
    for allowed in ["detach-client", "resize-pane -Z", "copy-mode"] {
        assert!(prefix.contains(allowed), "{prefix}");
    }
    for blocked in [
        "new-window",
        "split-window",
        "kill-pane",
        "swap-pane",
        "command-prompt",
    ] {
        assert!(!prefix.contains(blocked));
    }
    for (scope, option) in [
        ("-s", "exit-unattached"),
        ("-g", "destroy-unattached"),
        ("-g", "status"),
    ] {
        assert_eq!(
            tmux(&socket, &["show-options", scope, "-v", option])?,
            "off"
        );
    }
    assert_eq!(tmux(&socket, &["show-options", "-g", "-v", "mouse"])?, "on");
    let detached_alive = detach(&socket, &a, &initial)?;
    let reserved = root.join("reserved");
    let _reserved_guard = Fixture(reserved.clone());
    let server = Tmux::create(&reserved, (80, 24))?;
    assert!(server.inspect()?.upper_pid > 0);
    server.cleanup()?;
    assert!(
        server.inspect().is_err(),
        "unreleased reservation was left behind"
    );
    let mut codes = [-1; 3];
    for (index, script) in [(0, "exit 0"), (2, "kill -TERM $$")] {
        let other = root.join(format!("b{index}"));
        let _guard = Fixture(other.clone());
        let mut b = Tmux::create_with_upper(&other, (90, 25), "sessionB", &command(script))?;
        let event = b.next_event()?;
        eprintln!("fast {event:?}");
        assert!(event.dead);
        codes[index] = event.exit_code.unwrap();
        b.cleanup()?;
        assert!(b.inspect().is_err());
    }
    let panel = a.split_panel(10, &command("exec /bin/sleep 6"))?;
    assert_eq!(a.inspect()?.panel_height, 10);
    assert_eq!(
        tmux(
            &socket,
            &["show-options", "-pAv", "-t", &panel, "remain-on-exit"]
        )?,
        "off"
    );
    a.apply(PanelCommand::Bind(&panel))?;
    assert!(a.apply(PanelCommand::Release(&initial.upper)).is_err());
    let extra = tmux(
        &socket,
        &[
            "split-window",
            "-dt",
            &initial.upper,
            "-P",
            "-F",
            "#{pane_id}",
            "/bin/sleep",
            "5",
        ],
    )?;
    assert!(a.inspect()?.extra);
    assert!(a.split_panel(3, &command("exit 0")).is_err());
    // Ensure the blocking hook path works even when the exit is not yet available.
    let outcome = thread::scope(|scope| -> Result<Targets> {
        let notify = scope.spawn(|| -> Result<()> {
            thread::sleep(Duration::from_millis(120));
            tmux(&socket, &["send-keys", "-t", &initial.upper, "Enter"])?;
            Ok(())
        });
        let (send, recv) = std::sync::mpsc::channel();
        let waiter = scope.spawn(|| -> Result<Targets> {
            loop {
                let event = a.next_event()?;
                if event.dead {
                    return Ok(event);
                }
            }
        });
        let wake_socket = socket.clone();
        let watchdog = scope.spawn(move || {
            if recv.recv_timeout(Duration::from_secs(2)).is_err() {
                let _ = tmux(&wake_socket, &["wait-for", "-S", "hud"]);
                return false;
            }
            true
        });
        let outcome = waiter.join().unwrap()?;
        let _ = send.send(());
        ensure!(watchdog.join().unwrap(), "missing pane-died wakeup");
        notify.join().unwrap()?;
        Ok(outcome)
    })?;
    codes[1] = outcome.exit_code.unwrap();
    let upper_retained = outcome.upper == initial.upper && outcome.upper_pid == initial.upper_pid;
    tmux(&socket, &["set", "-s", "@hud", "foreign"])?;
    assert!(a.cleanup().is_err());
    tmux(&socket, &["set", "-s", "@hud", "sessionA"])?;
    assert_eq!(a.inspect()?.panel.as_deref(), Some(panel.as_str()));
    a.cleanup()?;
    let panes = tmux(
        &socket,
        &["list-panes", "-a", "-F", "#{pane_id} #{pane_dead}"],
    )?;
    assert!(!panes.contains(&panel));
    assert!(panes.contains(&format!("{} 1", initial.upper)));
    assert!(f8_binding(&socket)?.is_none());
    let starts = fs::read_to_string("starts")?;
    assert_eq!(starts.trim(), initial.upper_pid.to_string());
    eprintln!("starts={starts:?}, cleaned panel={panel}, retained={panes:?}");
    let observed = Observed {
        exit_codes: codes,
        upper_retained,
        detached_alive,
        default_unchanged: f8_binding(&reference)? == original
            && tmux(&reference, &["show-options", "-gv", "mouse"])? == "on",
        extra_pane_alive: panes.lines().any(|p| p == format!("{extra} 0")),
    };
    // Only remove the already-dead fixture. The external sleep exits on its own.
    tmux(&socket, &["kill-pane", "-t", &initial.upper])?;
    Ok(observed)
}
fn removed_upper_releases_only_panel() -> Result<()> {
    let socket = std::env::current_dir()?.join("lost-upper");
    let _guard = Fixture(socket.clone());
    let mut server = Tmux::create_with_upper(
        &socket,
        (100, 40),
        "lostUpper",
        &command("echo $$ >> lost-starts; exec /bin/sleep 6"),
    )?;
    let initial = server.inspect()?;
    let panel = server.split_panel(5, &command("exec /bin/sleep 6"))?;
    server.apply(PanelCommand::Bind(&panel))?;
    assert!(f8_binding(&socket)?.is_some_and(|binding| binding.contains(&panel)));
    let extra = tmux(
        &socket,
        &[
            "split-window",
            "-dt",
            &initial.upper,
            "-P",
            "-F",
            "#{pane_id}",
            "/bin/sleep",
            "5",
        ],
    )?;
    // Pane creation can finish before the shell writes its startup marker.
    until(&server, |_| {
        fs::metadata("lost-starts").is_ok_and(|m| m.len() > 0)
    })?;
    let starts = fs::read_to_string("lost-starts")?;
    assert_eq!(starts.trim(), initial.upper_pid.to_string());
    tmux(&socket, &["kill-pane", "-t", &initial.upper])?;
    assert!(
        server.inspect().is_err(),
        "a missing upper has no trusted exit status"
    );
    tmux(&socket, &["set", "-s", "@hud", "unrelated"])?;
    assert!(server.cleanup().is_err());
    tmux(&socket, &["set", "-s", "@hud", "lostUpper"])?;
    let cleanup = server.cleanup();
    let survivors = tmux(
        &socket,
        &["list-panes", "-a", "-F", "#{pane_id} #{pane_dead}"],
    )?;
    eprintln!(
        "removed upper PID={} starts={starts:?} panel={panel} survivors={survivors:?}",
        initial.upper_pid
    );
    assert_eq!(survivors, format!("{extra} 0"));
    cleanup?;
    assert!(f8_binding(&socket)?.is_none());
    assert!(server.inspect().is_err());
    Ok(())
}

#[test]
fn cleanup_continues_if_panel_exits_during_kill() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    // Inject a pane death immediately before the verified command reaches tmux.
    if std::env::var_os("HUD_KILL_RACE").is_none() {
        let dir = tempfile::tempdir_in("/private/tmp")?;
        let script = dir.path().join("tmux");
        fs::write(
            &script,
            r#"#!/bin/sh
PATH="$ORIGINAL_PATH"
if [ "$4" = kill-pane ] && [ "$6" = "$(cat panel 2>/dev/null)" ]; then
    tmux "$@" || exit 1
    touch raced
fi
exec tmux "$@"
"#,
        )?;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700))?;
        let old = std::env::var_os("PATH").unwrap();
        let path = std::env::join_paths(
            std::iter::once(dir.path().to_owned()).chain(std::env::split_paths(&old)),
        )?;
        let status = Command::new(std::env::current_exe()?)
            .current_dir(dir.path())
            .env_clear()
            .env("HUD_KILL_RACE", "yes")
            .env("HOME", dir.path())
            .env("ORIGINAL_PATH", old)
            .env("PATH", path)
            .args([
                "--exact",
                "cleanup_continues_if_panel_exits_during_kill",
                "--nocapture",
            ])
            .status()?;
        ensure!(
            status.success(),
            "cleanup race left the verified upper behind"
        );
        return Ok(());
    }
    let socket = std::env::current_dir()?.join("race");
    let _guard = Fixture(socket.clone());
    let mut server = Tmux::create_with_upper(&socket, (80, 30), "race", &command("read -r x"))?;
    let upper = server.inspect()?.upper;
    let panel = server.split_panel(5, &command("exec /bin/sleep 10"))?;
    fs::write("panel", panel)?;
    tmux(&socket, &["send-keys", "-t", &upper, "Enter"])?;
    until(&server, |t| t.dead)?;
    let result = server.cleanup();
    assert!(Path::new("raced").exists());
    assert!(server.inspect().is_err(), "dead upper left behind");
    result?;
    Ok(())
}
