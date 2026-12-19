use anyhow::{Context, Result, ensure};
use codex_hud_rs::codex::{decode_status, hud_args};
use codex_hud_rs::ownership::SenderGrant;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::{
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixListener},
    path::Path,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[derive(Debug)]
pub struct Capabilities {
    pub hud_instances_per_session: usize,
    pub active_senders_per_session: usize,
    pub register_ms: u128,
    pub summary_cycle: [bool; 3],
    pub hints_visible: bool,
    pub config_unchanged: bool,
    pub sockets_isolated: bool,
}

// A disposable stdio MCP peer. Only the test executable is substituted. Codex
// must pass the actual provider arguments and originate all statusline reads.
const PEER: &str = r#"#!/usr/bin/env python3
import json, pathlib, socket, sys, os, time, select
home = pathlib.Path(__file__).parent
role = sys.argv[1]
def record(what):
    with (home/'events').open('a') as f:
        print(what, os.getpid(), time.monotonic_ns()//1000000, file=f)
record(role)
def sample_concurrency():
    live = 0
    for event in (home/'events').read_text().splitlines():
        kind, pid, _ = event.split()
        if kind in ('provider', 'codex-hud'):
            try:
                os.kill(int(pid), 0)  # Check existence only. No signal is sent.
                live += 1
            except ProcessLookupError:
                pass
    record('alive-'+str(live))
if role == 'provider':
    sample_concurrency()
    control = socket.socket(socket.AF_UNIX)
    control.connect(str(pathlib.Path(sys.argv[2]).with_name('control.sock')))
    control.sendall(b'R')
    data = None
    pending = None
    requested = False
uri = 'ui://codex-hud/footer'
tool = dict(name='statusline', description='Test status line',
            inputSchema={'type':'object','properties':{},'additionalProperties':False},
            _meta={'openai/ui':{'entrypoints':[dict(type='statusline',resourceUri=uri)]}})
resource = dict(name='footer',uri=uri,mimeType='application/json')
methods = {
    'initialize':dict(protocolVersion='2025-06-18',capabilities=dict(tools={},resources={}),
                      serverInfo=dict(name='hud-probe',version='0.1.0')),
    'ping':{},'tools/list':dict(tools=[tool]),'resources/list':dict(resources=[resource]),
    'resources/templates/list':dict(resourceTemplates=[])}
for line in sys.stdin:
    request = json.loads(line)
    if 'id' not in request:
        continue
    method = request['method']
    record(method)
    reply = dict(jsonrpc='2.0',id=request['id'])
    if method == 'resources/read':
        if role != 'provider':
            record('unexpected-read')
            break
        sample_concurrency()
        params = request['params']
        if params.get('uri') != uri or not params.get('_meta',{}).get('com.openai/codex-statusline-state'):
            raise ValueError('unexpected resource read')
        if not requested:
            requested = True
            control.sendall(b'C')
            pending = line
        # Never wait for authorization. Use a native summary while pending.
        elif select.select([control], [], [], 0)[0]:
            if control.recv(1) == b'G':
                data = socket.socket(socket.AF_UNIX)
                data.connect(sys.argv[2])
                data.sendall((home.name+'\n'+pending).encode())
                record('granted')
            elif data:
                data.close()
                data = None
        if data:
            data.sendall(line.encode())
            record('sent')
        step = (home/'step').read_text()
        marker = 'HUD' + home.name + step + ' 3%'
        tree = None if data and step == '2' else dict(type='text',props={},children=[marker])
        reply['result'] = dict(contents=[dict(uri=uri,mimeType='application/json',text=json.dumps(tree))])
        record('read-'+step)
    elif method in methods:
        reply['result'] = methods[method]
    else:
        reply['error'] = dict(code=-32601,message='Method not found')
    print(json.dumps(reply), flush=True)
"#;

fn prepare(home: &Path, saved: &str) -> Result<String> {
    fs::create_dir_all(home.join(".codex"))?;
    let peer = home.join("peer");
    fs::write(&peer, PEER)?;
    fs::set_permissions(&peer, fs::Permissions::from_mode(0o700))?;
    fs::write(home.join("step"), "1")?;
    let mut config = format!(
        r#"
model = "gpt-5.4"
model_provider = "local-probe"
cli_auth_credentials_store = "file"
check_for_update_on_startup = false

[model_providers.local-probe]
name = "Local probe"
base_url = "http://127.0.0.1:1/v1"
wire_api = "responses"
requires_openai_auth = false

[projects.{home:?}]
trust_level = "trusted"

[tui]
screen_reader_detection_done = true
"#
    );
    if saved != "default" {
        config.push_str(&format!(
            r#"status_line_provider = {{ server = "{saved}", tool = "statusline" }}

[mcp_servers.{saved}]
command = {peer:?}
args = ["{saved}"]
"#
        ));
    }
    fs::write(home.join(".codex/config.toml"), &config)?;
    Ok(config)
}

// One controller per PTY. IDs are local accept indexes, never client claims.
// Test-only control bytes are independent of both MCP and the data socket.
#[derive(Default)]
struct Controller {
    grant: SenderGrant,
    connections: Vec<std::os::unix::net::UnixStream>,
    registrations: usize,
    first_ms: Option<u128>,
    grantee: Option<u64>,
}

impl Controller {
    fn poll(&mut self, socket: &UnixListener, start: Instant) -> Result<()> {
        while let Ok((stream, _)) = socket.accept() {
            stream.set_nonblocking(true)?;
            self.connections.push(stream);
        }
        for (index, stream) in self.connections.iter_mut().enumerate() {
            let id = index as u64;
            let mut cmd = [0; 1];
            loop {
                match stream.read(&mut cmd) {
                    Ok(0) => {
                        self.grant.disconnect(id);
                        break;
                    }
                    Ok(_) if cmd[0] == b'R' => {
                        self.first_ms
                            .get_or_insert_with(|| start.elapsed().as_millis());
                        self.registrations += 1;
                        self.grant.register(id);
                    }
                    Ok(_) if cmd[0] == b'C' => {
                        if self.grant.claim(id) {
                            self.grantee = Some(id);
                            stream.write_all(b"G")?;
                        } else {
                            stream.write_all(b"D")?;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(e) => return Err(e.into()),
                    _ => anyhow::bail!("unknown control request"),
                }
            }
        }
        Ok(())
    }
}

fn session(home: &Path, saved: &str) -> Result<Capabilities> {
    let config = prepare(home, saved)?;
    let socket = home.join("data.sock");
    let control = UnixListener::bind(home.join("control.sock"))?;
    control.set_nonblocking(true)?;
    let mut controller = Controller::default();
    let listener = UnixListener::bind(&socket)?;
    listener.set_nonblocking(true)?;
    let id = home.file_name().unwrap().to_str().unwrap();
    let pty = native_pty_system().openpty(PtySize {
        rows: 62,
        cols: 204,
        ..Default::default()
    })?;
    let mut cmd = CommandBuilder::new("codex");
    cmd.env_clear();
    cmd.cwd(home);
    cmd.env("HOME", home);
    cmd.env("CODEX_HOME", home.join(".codex"));
    cmd.env("TMPDIR", home);
    cmd.env("PATH", std::env::var_os("PATH").unwrap());
    cmd.env("TERM", "xterm-256color");
    cmd.env("LANG", "en_US.UTF-8");
    for proxy in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"] {
        cmd.env(proxy, "http://127.0.0.1:1");
    }
    cmd.arg("--strict-config");
    for arg in hud_args(&socket) {
        if arg
            .as_encoded_bytes()
            .starts_with(b"mcp_servers.codex-hud.command=")
        {
            cmd.arg(format!(
                "mcp_servers.codex-hud.command={:?}",
                home.join("peer")
            ));
        } else {
            cmd.arg(arg);
        }
    }
    let mut reader = pty.master.try_clone_reader()?;
    let mut writer = pty.master.take_writer()?;
    let start = Instant::now();
    let mut child = pty.slave.spawn_command(cmd)?;
    drop(pty.slave);
    let (send, recv) = mpsc::channel();
    let drain = thread::spawn(move || {
        let mut buf = [0; 8192];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || send.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut parser = vt100::Parser::new(62, 204, 0);

    let mut cycle = [false; 3];
    let mut stage = 0;
    let mut hints = true;
    let mut peers = vec![];
    let result = (|| -> Result<_> {
        while start.elapsed() < Duration::from_secs(12) {
            if let Ok(bytes) = recv.recv_timeout(Duration::from_millis(20)) {
                parser.process(&bytes);
                if bytes.windows(4).any(|w| w == b"\x1b[6n") {
                    writer.write_all(b"\x1b[1;1R")?;
                }
                if bytes.windows(4).any(|w| w == b"\x1b[?u") {
                    writer.write_all(b"\x1b[?0u\x1b[?1;2c")?;
                }
            }
            controller.poll(&control, start)?;
            while let Ok((stream, _)) = listener.accept() {
                ensure!(
                    controller
                        .grantee
                        .is_some_and(|id| controller.grant.can_send(id)),
                    "data connection without grant"
                );
                peers.push(stream);
            }
            if controller.first_ms.is_none() && start.elapsed().as_secs() >= 5 {
                break;
            }
            if child.try_wait()?.is_some() {
                break;
            }
            let screen = parser.screen().contents();
            let events = fs::read_to_string(home.join("events")).unwrap_or_default();
            let shown = screen.contains(&format!("HUD{id}"));
            let expected = if stage == 1 {
                !screen.contains("HUD")
            } else {
                screen.contains(&format!("HUD{id}{} 3%", stage + 1))
            };
            if events.contains(&format!("read-{}", stage + 1))
                && expected
                && screen.contains("? for shortcuts")
            {
                cycle[stage] = shown;
                hints &= screen.contains("? for shortcuts");
                stage += 1;
                if stage == 3 {
                    break;
                }
                fs::write(home.join("step"), (stage + 1).to_string())?;
            }
        }
        Ok(())
    })();
    let _ = child.kill();
    child.wait()?;
    drop(pty.master);
    drop(writer);
    drain.join().unwrap();
    result?;
    let events = fs::read_to_string(home.join("events")).unwrap_or_default();
    let mut processes = Vec::new();
    let mut readers = std::collections::HashSet::new();
    // PIDs are observations only, never used for authorization.
    let mut granted = std::collections::HashSet::new();
    let mut sent = std::collections::HashSet::new();
    let mut peak = 0;
    let mut timeline = Vec::new();
    let mut origin = None;
    for event in events.lines() {
        let mut parts = event.split_whitespace();
        let method = parts.next().context("missing method")?;
        let pid = parts.next().context("missing pid")?;
        let ms: u64 = parts.next().context("missing timestamp")?.parse()?;
        if matches!(method, "provider" | "codex-hud") {
            processes.push(pid);
        }
        if let Some(n) = method.strip_prefix("alive-") {
            peak = peak.max(n.parse::<usize>()?);
        } else if let Some(p) = processes.iter().position(|x| *x == pid) {
            let elapsed = ms.saturating_sub(*origin.get_or_insert(ms));
            timeline.push(format!("+{elapsed}ms P{} {method}", p + 1));
        }
        match method {
            "resources/read" => {
                readers.insert(pid);
            }
            "granted" => {
                granted.insert(pid);
            }
            "sent" => {
                sent.insert(pid);
            }
            _ => (),
        }
    }
    eprintln!(
        "{id} starts={} peak={peak} readers={} {}",
        processes.len(),
        readers.len(),
        timeline.join(", ")
    );
    let mut decoded = 0;
    let mut sockets_isolated = peers.len() == 1;
    let mut active_senders = 0;
    ensure!(
        sent == granted && sent.is_subset(&readers),
        "sender did not receive a read and grant"
    );
    for mut peer in peers {
        let mut data = String::new();
        peer.set_nonblocking(true)?;
        match peer.read_to_string(&mut data) {
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => (),
            Err(e) => return Err(e.into()),
        }
        let mut lines = data.lines();
        sockets_isolated &= lines.next() == Some(id);
        let before = decoded;
        for line in lines {
            let state = decode_status(line.as_bytes())?;
            let workspace = state
                .thread
                .and_then(|t| t.workspace)
                .context("missing real workspace")?;
            sockets_isolated &= workspace.cwd.as_deref() == home.to_str();
            decoded += 1;
        }
        if decoded > before {
            active_senders += 1;
        }
    }
    ensure!(
        !events.contains("unexpected-read"),
        "wrong statusline provider"
    );
    if saved == "other" {
        ensure!(
            events.lines().any(|e| e.starts_with("other ")),
            "lost unrelated MCP server"
        );
    }
    eprintln!(
        "{id} registered={} senders={active_senders}",
        controller.registrations
    );
    ensure!(
        active_senders == sent.len(),
        "sender/data connection mismatch"
    );
    ensure!(
        controller.registrations == processes.len()
            && controller.connections.len() == processes.len(),
        "registration mismatch"
    );
    if stage == 3 {
        ensure!(decoded >= 3, "missing statusline data");
    }
    Ok(Capabilities {
        hud_instances_per_session: processes.len(),
        active_senders_per_session: active_senders,
        register_ms: controller.first_ms.unwrap_or(u128::MAX),
        summary_cycle: cycle,
        hints_visible: hints && stage == 3,
        config_unchanged: fs::read_to_string(home.join(".codex/config.toml"))? == config,
        sockets_isolated,
    })
}

pub fn probe_codex(home: &Path) -> Result<Capabilities> {
    let home = home.canonicalize()?;
    let mut last = None;
    let mut failed = None;
    for saved in ["default", "codex-hud", "other"] {
        let pair = thread::scope(|scope| {
            let a = scope.spawn(|| session(&home.join(format!("{saved}A")), saved));
            let b = scope.spawn(|| session(&home.join(format!("{saved}B")), saved));
            [a.join().unwrap(), b.join().unwrap()]
        });
        for result in pair {
            let c = result.with_context(|| format!("saved provider {saved}"))?;
            eprintln!("{saved}: {c:?}");
            if c.hud_instances_per_session < 1
                || c.active_senders_per_session != 1
                || c.register_ms > 5000
                || c.summary_cycle != [true, false, true]
                || !c.hints_visible
                || !c.config_unchanged
                || !c.sockets_isolated
            {
                failed = Some(c);
                continue;
            }
            last = Some(c);
        }
    }
    Ok(failed.or(last).unwrap())
}
