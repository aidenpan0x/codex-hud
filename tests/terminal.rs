//! Opt-in macOS acceptance tests. Every tmux command names a fixture socket.
use anyhow::{Result, ensure};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const INIT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/integration/hud.zsh");
const FAKE: &str = r#"#!/usr/bin/env python3
import json, os, sys, tty
with open('calls', 'a') as log:
    print(json.dumps([os.getpid(),sys.argv[1:]]),file=log)
if '--no-daemon' not in sys.argv:
    print('direct')
    sys.exit(42)
tty.setraw(0)
if os.path.exists("mouse"):
    print('\033[?1003h\033[?1006h', end='')
print('\033[?2004h' + ''.join('scroll-%d\r\n'%i for i in range(500)), flush=True)
with open('input', 'wb', buffering=0) as f:
    while True:
        data = os.read(0,4096)
        if not data: break
        f.write(data)
        if b'\x03' in data: break
sys.exit(42)
"#;

fn wait(mut check: impl FnMut() -> bool, label: &str) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out waiting for {label}"
        );
        thread::sleep(Duration::from_millis(40));
    }
}

struct Terminal {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    keys: Box<dyn Write + Send>,
    output: Box<dyn Read + Send>,
}
impl Terminal {
    fn send(&mut self, b: &[u8]) {
        self.keys.write_all(b).unwrap()
    }
    fn drain(&mut self) -> String {
        let mut bytes = vec![];
        let _ = self.output.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    }
    fn finish(mut self) -> (u32, String) {
        let mut out = String::new();
        let mut code = None;
        wait(
            || {
                out += &self.drain();
                code = self.child.try_wait().unwrap();
                code.is_some()
            },
            "launcher exit",
        );
        out += &self.drain();
        (code.unwrap().exit_code(), out)
    }
}
fn size(rows: u16) -> PtySize {
    PtySize {
        rows,
        cols: 204,
        ..Default::default()
    }
}

struct Fixture {
    home: tempfile::TempDir,
    path: String,
    root: PathBuf,
}
impl Fixture {
    fn new(fake: bool) -> Result<Self> {
        let home = tempfile::tempdir_in("/private/tmp")?;
        let h = home.path();
        let root = h.join("run");
        fs::create_dir(h.join(".codex"))?;
        fs::create_dir(h.join("codex"))?;
        fs::write(h.join("codex/local.json"), r#"{"panel":{"height":1}}"#)?;
        fs::write(
            h.join(".tmux.conf"),
            "set -s exit-unattached on\nbind -n F8 kill-server\n",
        )?;
        if fake {
            fs::write(h.join("codex/bin"), FAKE)?;
            fs::set_permissions(h.join("codex/bin"), fs::Permissions::from_mode(0o700))?;
            symlink(h.join("codex/bin"), h.join("codex/codex"))?;
        }
        let binary = env!("CARGO_BIN_EXE_codex-hud-rs");
        symlink(binary, h.join("codex/codex-hud-rs"))?;
        let path = format!("{}/codex:{}", h.display(), env::var("PATH")?);
        Ok(Self { home, path, root })
    }
    fn file(&self, name: &str) -> PathBuf {
        self.home.path().join(name)
    }
    fn shell(&self, cmd: &str) -> Result<Terminal> {
        let pty = native_pty_system().openpty(size(62))?;
        let mut c = CommandBuilder::new("/bin/zsh");
        c.args(["-fic", cmd]);
        c.env_clear();
        c.cwd(self.home.path());
        c.env("PATH", &self.path);
        c.env("HOME", self.home.path());
        c.env("TMPDIR", self.home.path());
        c.env("CODEX_HOME", self.file(".codex"));
        c.env("CODEX_HUD_RUNTIME_DIR", &self.root);
        c.env("HUD_INIT", INIT);
        c.env("TERM", "xterm-256color");
        c.env("LANG", "en_US.UTF-8");
        for proxy in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"] {
            c.env(proxy, "http://127.0.0.1:1");
        }
        let child = pty.slave.spawn_command(c)?;
        drop(pty.slave);
        let master = pty.master;
        let fd = master.as_raw_fd().unwrap();
        // SAFETY: the master owns fd until all its clones close. Drain on demand
        // so dropping the terminal closes every master descriptor, simulating a hangup.
        ensure!(unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } == 0);
        let keys = master.take_writer()?;
        let output = master.try_clone_reader()?;
        Ok(Terminal {
            master,
            child,
            keys,
            output,
        })
    }
    fn sessions(&self) -> String {
        let o = Command::new(self.file("codex/codex-hud-rs"))
            .arg("sessions")
            .env_clear()
            .env("HOME", self.home.path())
            .env("PATH", &self.path)
            .env("CODEX_HUD_RUNTIME_DIR", &self.root)
            .output()
            .unwrap();
        assert!(o.status.success());
        String::from_utf8(o.stdout).unwrap()
    }
    fn dir(&self) -> PathBuf {
        self.root
            .read_dir()
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
    }
    fn tmux(&self, args: &[&str]) -> String {
        tmux(&self.dir().join("tmux"), args)
    }
    fn show(&self, fmt: &str) -> String {
        self.tmux(&["display-message", "-p", "-t", "%0", fmt])
    }
    fn capture(&self, target: &str) -> String {
        self.tmux(&["capture-pane", "-p", "-t", target])
    }
    fn ready(&self, t: &mut Terminal) -> String {
        let mut out = String::new();
        wait(
            || {
                out += &t.drain();
                assert!(
                    t.child.try_wait().unwrap().is_none(),
                    "expected active private session, got {out}"
                );
                self.root.is_dir()
                    && self.sessions().contains("使用中")
                    && self.show("#{session_attached}") == "1"
            },
            "attached PTY",
        );
        self.show("#{pane_pid}")
    }
    fn verify(&self, pid: &str) {
        assert_eq!(self.show("#{pane_pid}"), pid);
        assert_eq!(self.show("#{pane_active}"), "1");
        let calls = fs::read_to_string(self.file("calls")).unwrap();
        assert_eq!(calls.lines().count(), 1);
        assert!(calls.starts_with(&format!("[{pid},")));
    }
    fn cleaned(&self) {
        wait(
            || self.root.read_dir().unwrap().next().is_none(),
            "owned resources released",
        )
    }
}

fn tmux(socket: &Path, args: &[&str]) -> String {
    let o = Command::new("tmux")
        .env_clear()
        .env("PATH", env::var_os("PATH").unwrap())
        .arg("-N")
        .arg("-S")
        .arg(socket)
        .args(args)
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_owned()
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if self.file("original").exists() {
            tmux(&self.file("original"), &["kill-server"]);
        }
        if let Ok(entries) = self.root.read_dir() {
            for e in entries.flatten() {
                tmux(&e.path().join("tmux"), &["kill-server"]);
            }
        }
    }
}

// Exercise the shipped stdio role as a second candidate, including its real
// registration, asynchronous claim and ACK-gated native response.
struct Peer(Child, std::sync::mpsc::Receiver<std::io::Result<String>>);
impl Peer {
    fn new(f: &Fixture) -> Result<Self> {
        let child = Command::new(f.file("codex/codex-hud-rs"))
            .env_clear()
            .current_dir(f.home.path())
            .env("HOME", f.home.path())
            .env("PATH", &f.path)
            .arg("provider")
            .arg(f.dir().join("data"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        Ok(Self::from_child(child))
    }
    fn from_child(mut child: Child) -> Self {
        let reader = BufReader::new(child.stdout.take().unwrap());
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        thread::spawn(move || {
            for line in reader.lines() {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Self(child, rx)
    }
    fn read(&mut self) -> String {
        let req = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"resources/read","params":{"uri":"ui://codex-hud/footer","_meta":{"com.openai/codex-statusline-state":{
            "thread":{"id":"a","model":{"id":"other-candidate"},"workspace":{"cwd":"/fixture"},"usage":{"context":{"used_percentage":3}}},
            "account":{"rate_limits":[{"limit_id":"codex","primary_limit":{"used_percent":100,"window_minutes":300}}]}
        }}}});
        writeln!(self.0.stdin.as_mut().unwrap(), "{req}").unwrap();
        let line = match self.1.recv_timeout(Duration::from_secs(2)) {
            Ok(line) => line.unwrap(),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("MCP response timed out"),
            Err(_) => panic!("MCP provider closed stdout"),
        };
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        v["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[should_panic(expected = "MCP response timed out")]
fn stalled_partial_reply_has_a_deadline() {
    let child = Command::new("/bin/sh")
        .args(["-c", r#"read -r req; printf '{"result":'; exec sleep 4"#])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    Peer::from_child(child).read();
}

#[test]
#[ignore = "isolated account labels and private tmux server"]
fn filtered_peer_uses_launcher_home() -> Result<()> {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let f = Fixture::new(true)?;
    fs::create_dir(f.file("custom"))?;
    for (home, label) in [(".codex", "foreign"), ("custom", "selected")] {
        let claim = URL_SAFE_NO_PAD.encode(format!(r#"{{"email":"{label}@example.test"}}"#));
        let auth = serde_json::json!({"auth_mode":"chatgpt","tokens":{"id_token":format!("fake.{claim}.test")}});
        fs::write(f.file(home).join("auth.json"), auth.to_string())?;
    }
    fs::write(
        f.file("hud.json"),
        r#"{"display":{"showAuth":true,"showAuthUser":true}}"#,
    )?;
    let mut t = f.shell("CODEX_HOME=$HOME/custom CODEX_HUD_CONFIG=$HOME/hud.json codex-hud-rs")?;
    f.ready(&mut t);
    let mut peer = Peer::new(&f)?;
    wait(
        || {
            t.drain();
            peer.read();
            let panel = f.capture("%1");
            assert!(!panel.contains("foreign"), "provider used another home");
            panel.contains("selected")
        },
        "launcher account label",
    );
    t.send(b"\x03");
    assert_eq!(t.finish().0, 42);
    f.cleaned();
    Ok(())
}

#[test]
#[ignore = "isolated zsh and private tmux server"]
fn wheel_reaches_codex_only_and_keeps_focus() -> Result<()> {
    let f = Fixture::new(true)?;
    fs::write(f.file("mouse"), "")?;
    let mut t = f.shell("codex-hud-rs")?;
    let pid = f.ready(&mut t);
    wait(
        || {
            t.drain();
            f.file("input").exists()
        },
        "raw input",
    );
    assert_eq!(f.show("#{mouse}"), "1");
    t.send(b"\x1b[<64;10;5M\x1b[<65;10;5M\x1b[<64;10;62M!");
    wait(
        || {
            t.drain();
            fs::read(f.file("input")).is_ok_and(|v| v.ends_with(b"!"))
        },
        "wheel test",
    );
    assert_eq!(fs::read(f.file("input"))?, b"\x1b[<64;10;5M\x1b[<65;10;5M!");
    f.verify(&pid);
    t.send(b"\x03");
    assert_eq!(t.finish().0, 42);
    f.cleaned();
    Ok(())
}

#[test]
#[ignore = "isolated zsh and private tmux servers"]
fn terminal_contract() -> Result<()> {
    let a = Fixture::new(true)?;
    let original = a.file("original");
    let status = Command::new("tmux")
        .env_clear()
        .env("HOME", a.home.path())
        .env("PATH", &a.path)
        .arg("-S")
        .arg(&original)
        .args([
            "-f",
            "/dev/null",
            "new-session",
            "-d",
            "/bin/sleep",
            "120",
            ";",
            "bind-key",
            "-n",
            "F8",
            "display-message",
            "sentinel",
        ])
        .status()?;
    ensure!(status.success());
    // tmux 3.7b can return empty output for a single-key lookup.
    let sentinel_bound = || {
        tmux(&original, &["list-keys"]).lines().any(|line| {
            line.split_whitespace().skip(2).take(2).eq(["root", "F8"]) && line.contains("sentinel")
        })
    };
    assert!(sentinel_bound());
    let mut first = a.shell("source \"$HUD_INIT\" && codex")?;
    let pid = a.ready(&mut first);
    assert_eq!(a.show("#{pane_height}"), "46");
    let mut peer = Peer::new(&a)?;
    let summary = peer.read();
    assert!(
        summary.contains("Context") && summary.contains("5h 0% left"),
        "{summary}"
    );
    wait(
        || {
            first.drain();
            peer.read() == "null"
        },
        "draw ACK",
    );
    wait(
        || {
            first.drain();
            a.capture("%0").contains("scroll-499")
        },
        "long output",
    );
    let b = Fixture::new(true)?;
    let mut second = b.shell("source \"$HUD_INIT\" && codex fork --last")?;
    let other = b.ready(&mut second);
    assert_ne!(a.dir(), b.dir());
    let id = a.dir().file_name().unwrap().to_str().unwrap().to_string();
    assert_eq!(a.sessions(), format!("{id} 使用中\n"));
    first.master.resize(size(16))?;
    wait(
        || {
            first.drain();
            a.show("#{pane_height}") == "12" && a.capture("%1").contains("F8 1/")
        },
        "paged panel",
    );
    first.send(b"\x1b[19~");
    wait(
        || {
            first.drain();
            a.capture("%1").contains("F8 2/")
        },
        "F8 page change",
    );
    a.verify(&pid);
    first.send(b"\x02[");
    wait(|| a.show("#{pane_in_mode}") == "1", "copy mode");
    assert!(
        a.tmux(&["capture-pane", "-p", "-S", "-", "-t", "%0"])
            .lines()
            .any(|line| line == "scroll-0")
    );
    first.send(b"q");
    wait(|| a.show("#{pane_in_mode}") == "0", "leave copy mode");
    first.send(b"\x1b[<64;10;5M");
    wait(
        || a.show("#{pane_in_mode}") == "1",
        "inline wheel scrollback",
    );
    first.send(b"q");
    wait(
        || a.show("#{pane_in_mode}") == "0",
        "leave wheel scrollback",
    );
    let paste = "\x1b[200~中文👩‍💻e\u{301}\nsecond\x1b[201~".as_bytes();
    first.send(paste);
    wait(
        || fs::read(a.file("input")).is_ok_and(|b| b.ends_with(b"\x1b[201~")),
        "bracketed paste",
    );
    assert_eq!(fs::read(a.file("input"))?, paste);
    for (rows, height) in [
        (59, 9),
        (45, 9),
        (44, 5),
        (30, 5),
        (29, 3),
        (16, 3),
        (15, 0),
        (62, 15),
    ] {
        first.master.resize(size(rows))?;
        wait(
            || {
                first.drain();
                a.show("#{pane_height}")
                    == if height == 0 { rows } else { rows - height - 1 }.to_string()
            },
            "panel resize",
        );
        a.verify(&pid);
    }
    drop(first);
    wait(
        || a.sessions() == format!("{id} 可接回\n"),
        "hangup detached",
    );
    let mut attached = a.shell(&format!("codex-hud-rs attach {id}"))?;
    let mut rival = a.shell(&format!("codex-hud-rs attach {id}"))?;
    wait(
        || {
            attached.drain();
            rival.drain();
            attached.child.try_wait().unwrap().is_some()
                || rival.child.try_wait().unwrap().is_some()
        },
        "one attach denied",
    );
    if attached.child.try_wait()?.is_some() {
        std::mem::swap(&mut attached, &mut rival);
    }
    assert_ne!(rival.finish().0, 0);
    assert_eq!(a.ready(&mut attached), pid);
    a.verify(&pid);
    assert_ne!(a.shell("codex-hud-rs attach invalid")?.finish().0, 0);
    wait(|| peer.read() == "null", "reconnect ACK");
    // tmux can continue suspended jobs. Instead make the next visible
    // connection stay open and never read or acknowledge its first frame.
    let data = a.dir().join("data");
    fs::rename(&data, a.dir().join("old-data"))?;
    let stalled = std::os::unix::net::UnixListener::bind(&data)?;
    stalled.set_nonblocking(true)?;
    attached.send(b"\x02z");
    wait(
        || peer.read().contains("Context") && a.show("#{window_zoomed_flag}") == "1",
        "zoom revokes ACK",
    );
    attached.send(b"\x02z");
    let mut stream = None;
    wait(
        || {
            attached.drain();
            stream = stalled.accept().ok();
            stream.is_some()
        },
        "stalled data peer",
    );
    wait(
        || {
            attached.drain();
            peer.read().contains("Context") && a.show("#{window_panes}") == "1"
        },
        "stalled panel degrades",
    );
    a.verify(&pid);
    attached.send(b"\x03");
    assert_eq!(attached.finish().0, 42);
    assert!(fs::read(a.file("input"))?.ends_with(b"\x03"));
    a.cleaned();
    let mut output = String::new();
    wait(
        || {
            output += &second.drain();
            b.show("#{window_panes}") == "1" && output.contains("Check provider registration")
        },
        "late provider registration timeout",
    );
    b.verify(&other);
    // Match this fixture's exact unique control path, never a process name alone.
    let role = |name: &str| {
        Command::new("pgrep")
            .arg("-f")
            .arg(format!(
                " {name} {}$",
                b.dir()
                    .join("control")
                    .display()
                    .to_string()
                    .replace('.', r"\.")
            ))
            .output()
    };
    let mut supervisor = role("__supervise")?;
    // A single process scan can miss the supervisor under concurrent PTY load.
    // Retry only "no match", and still require one unambiguous PID below.
    if supervisor.status.code() == Some(1) {
        wait(
            || {
                supervisor = role("__supervise").unwrap();
                supervisor.status.code() != Some(1)
            },
            "original supervisor",
        );
    }
    ensure!(
        supervisor.status.success(),
        "supervisor lookup failed: {}",
        String::from_utf8_lossy(&supervisor.stderr)
    );
    let pid = std::str::from_utf8(&supervisor.stdout)?
        .trim()
        .parse::<i32>()?;
    ensure!(pid > 1);
    // SAFETY: only the matched supervisor of our disposable private server.
    ensure!(unsafe { libc::kill(pid, libc::SIGKILL) } == 0);
    wait(
        || {
            second.drain();
            b.sessions().contains("使用中") && role("__recover").is_ok_and(|s| s.status.success())
        },
        "replacement supervisor",
    );
    b.verify(&other);
    second.send(b"\x03");
    assert_eq!(second.finish().0, 42);
    b.cleaned();
    assert!(sentinel_bound());
    tmux(&original, &["kill-server"]);
    Ok(())
}

#[test]
#[ignore = "interactive isolated zsh"]
fn shell_routes_and_preserves_arguments() -> Result<()> {
    let f = Fixture::new(true)?;
    for (cmd, args) in [
        ("codex exec 'a b' '' $'\\n'", vec!["exec", "a b", "", "\n"]),
        (
            "codex resume -c 'tui.status_line_provider={}'",
            vec!["resume", "-c", "tui.status_line_provider={}"],
        ),
        ("codex </dev/null", vec![]),
        ("TERM=dumb codex", vec![]),
        ("env TERM=hud-unknown-terminal codex-hud-rs", vec![]),
        ("TMUX=outer codex", vec![]),
        ("codex sessions", vec!["sessions"]),
        (
            "codex-hud-rs -c 'mcp_servers.codex-hud.enabled=false'",
            vec!["-c", "mcp_servers.codex-hud.enabled=false"],
        ),
    ] {
        let (code, out) = f.shell(&format!("source \"$HUD_INIT\" && {cmd}"))?.finish();
        assert_eq!(code, 42, "{out}");
        assert_eq!(out.trim(), "direct");
        let calls = fs::read_to_string(f.file("calls"))?;
        let call: serde_json::Value = serde_json::from_str(calls.lines().next_back().unwrap())?;
        assert_eq!(call[1], serde_json::json!(args));
    }
    for pre in ["alias codex='print old'", "function codex { print old; }"] {
        let (_, out) = f
            .shell(&format!("{pre}; source \"$HUD_INIT\"; eval codex"))?
            .finish();
        assert_eq!(out.trim(), "old");
    }
    let (code, out) = f
        .shell("source \"$HUD_INIT\"; PATH=$HOME/codex:/usr/bin:/bin codex")?
        .finish();
    assert_eq!(code, 42, "{out}");
    assert_eq!(out.matches("brew install tmux").count(), 1, "{out}");
    assert!(!f.root.exists());
    Ok(())
}

// Seed a real turn with a known, nonzero usage snapshot. Only the model
// endpoint is simulated. The CLI creates and switches the MCP readers.
fn answer_turn(listener: &std::net::TcpListener, t: &mut Terminal) -> Result<()> {
    t.send(b"hello");
    thread::sleep(Duration::from_millis(150));
    t.send(b"\r");
    listener.set_nonblocking(true)?;
    let mut connection = None;
    wait(
        || {
            t.drain();
            connection = listener.accept().ok();
            connection.is_some()
        },
        "local model request",
    );
    let (mut socket, _) = connection.unwrap();
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut reader = BufReader::new(&socket);
    let mut length = None;
    for line in reader.by_ref().lines() {
        let line = line?;
        if line.is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.eq_ignore_ascii_case("content-length")
        {
            length = Some(value.trim().parse::<u64>()?);
        }
    }
    let length = length.expect("model request content length");
    ensure!(std::io::copy(&mut reader.take(length), &mut std::io::sink())? == length);
    let events = r#"data: {"type":"response.created","response":{"id":"resp_1","status":"in_progress"}}

data: {"type":"response.output_item.done","output_index":0,"item":{"type":"message","id":"msg_1","role":"assistant","content":[{"type":"output_text","text":"hi"}]}}

data: {"type":"response.completed","response":{"id":"resp_1","status":"completed","usage":{"input_tokens":80000,"output_tokens":14,"total_tokens":80014}}}

"#;
    write!(
        socket,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{events}"
    )?;
    Ok(())
}

#[test]
#[ignore = "isolated real Codex CLI with a loopback-only model fixture"]
fn native_hints_and_single_sender() -> Result<()> {
    let f = Fixture::new(false)?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let config = format!(
        r#"
model = "gpt-5.4"
model_context_window = 272000
model_provider = "local-probe"
cli_auth_credentials_store = "file"
check_for_update_on_startup = false
[model_providers.local-probe]
name = "Local probe"
base_url = "http://{}/v1"
wire_api = "responses"
requires_openai_auth = false
[projects.{:?}]
trust_level = "trusted"
[tui]
screen_reader_detection_done = true
"#,
        listener.local_addr()?,
        f.home.path()
    );
    fs::write(f.file(".codex/config.toml"), &config)?;
    fs::write(
        f.file("hud.json"),
        r#"{"panel":{"height":6},"display":{"showUsage":false}}"#,
    )?;
    let mut t = f.shell("NO_PROXY=127.0.0.1 CODEX_HUD_CONFIG=$HOME/hud.json codex-hud-rs")?;
    let pid = f.ready(&mut t);
    wait(
        || {
            t.drain();
            let upper = f.capture("%0");
            f.capture("%1").contains("Context")
                && upper.contains("? for shortcuts")
                && !upper.contains("Context")
        },
        "actual Codex read, ACK suppression and official hints",
    );
    assert_eq!(f.show("#{pane_height}"), "55");
    if f.show("#{alternate_on}") == "1" {
        assert_eq!(f.show("#{mouse_any_flag}"), "1", "Codex mouse tracking");
    }
    let mut competitor = Peer::new(&f)?;
    for _ in 0..10 {
        let response = competitor.read();
        assert!(
            response.contains("Context") && !response.contains("5h"),
            "{response}"
        );
        thread::sleep(Duration::from_millis(40));
    }
    assert!(!f.capture("%1").contains("other-candidate"));
    // /clear starts a fresh statusline provider while the old one is still
    // connected. The HUD must show the reset context before the next turn.
    for command in ["/clear", "/clear", "/new"] {
        answer_turn(&listener, &mut t)?;
        wait(
            || {
                t.drain();
                f.capture("%1").contains("80k/258k")
            },
            "nonzero context before switching threads",
        );
        assert!(!f.capture("%1").contains("Thread "));
        t.send(command.as_bytes());
        thread::sleep(Duration::from_millis(150));
        t.send(b"\r");
        wait(
            || {
                t.drain();
                let panel = f.capture("%1");
                panel.contains(" 0% (—/272k)") && !f.capture("%0").contains("Context")
            },
            "reset HUD context before another turn",
        );
        assert!(!f.capture("%1").contains("Thread "));
        assert!(competitor.read().contains("Context"));
        assert!(!f.capture("%1").contains("other-candidate"));
    }
    f.tmux(&["kill-pane", "-t", "%1"]);
    wait(
        || {
            t.drain();
            let upper = f.capture("%0");
            upper.contains("? for shortcuts") && upper.contains("Context") && !upper.contains("5h")
        },
        "native fallback with official hints",
    );
    assert_eq!(f.show("#{pane_pid}"), pid);
    assert_eq!(fs::read_to_string(f.file(".codex/config.toml"))?, config);
    t.send(b"\x04");
    thread::sleep(Duration::from_millis(200));
    t.send(b"\x04");
    let (code, output) = t.finish();
    assert_eq!(
        code,
        0,
        "{}",
        output
            .chars()
            .rev()
            .take(250)
            .collect::<String>()
            .chars()
            .rev()
            .collect::<String>()
    );
    f.cleaned();
    Ok(())
}

#[test]
#[ignore = "isolated first attach failure and provider exit"]
fn failed_attach_prints_retry_and_provider_loss_warns() -> Result<()> {
    let f = Fixture::new(true)?;
    let tmux = env::split_paths(&env::var_os("PATH").unwrap())
        .map(|p| p.join("tmux"))
        .find(|p| p.is_file())
        .unwrap();
    symlink(tmux, f.file("real-tmux"))?;
    let shim = f.file("codex/tmux");
    fs::write(
        &shim,
        r#"#!/bin/sh
case "$*" in
    *"attach-session -E"*) if mkdir "$HOME/failed-once" 2>/dev/null; then exit 1; fi ;;
esac
exec "$HOME/real-tmux" "$@"
"#,
    )?;
    fs::set_permissions(shim, fs::Permissions::from_mode(0o700))?;
    let (code, output) = f.shell("codex-hud-rs")?.finish();
    assert_eq!(code, 125);
    assert!(f.file("failed-once").exists());
    let id = f.dir().file_name().unwrap().to_str().unwrap().to_string();
    let retry = format!("codex-hud-rs attach {id}");
    assert!(output.contains(&retry), "{output}");
    let mut peer = Peer::new(&f)?;
    let pid = f.show("#{pane_pid}");
    let mut t = f.shell(&retry)?;
    assert_eq!(f.ready(&mut t), pid);
    wait(
        || {
            t.drain();
            peer.read() == "null"
        },
        "provider ACK",
    );
    drop(peer);
    let mut out = String::new();
    wait(
        || {
            out += &t.drain();
            out.contains("Check provider registration") && f.show("#{window_panes}") == "1"
        },
        "provider loss hint",
    );
    f.verify(&pid);
    t.send(b"\x03");
    assert_eq!(t.finish().0, 42);
    f.cleaned();
    Ok(())
}
