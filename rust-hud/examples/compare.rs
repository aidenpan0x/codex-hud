//! macOS only. Run with absolute baseline and candidate paths, optionally
//! followed by --smoke. Preserve stdout as NDJSON. Only the final accepted
//! field of a full, successful run is a verdict.
use anyhow::{Context, Result, ensure};
use codex_hud_rs::performance::{Idle, Run, Samples, Usage, evaluate, summarize};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

// Walk only the launcher and its detached tmux server. The CLI is
// excluded by PID, but both of its provider children are measured.
#[derive(Clone)]
struct Process {
    tmux: bool,
    started: (u64, u64),
    usage: Usage,
}

type Census = BTreeMap<i32, Process>;

struct Session {
    launcher: i32,
    server: i32,
    peers: [i32; 2],
    expected: usize,
}

// libproc task CPU counters are Mach absolute ticks, not nanoseconds.
// libc still provides this system ABI, but suggests a separate Mach crate.
#[allow(deprecated)]
fn nanos(ticks: u64) -> Result<u64> {
    let mut base = libc::mach_timebase_info_data_t { numer: 0, denom: 0 };
    // SAFETY: the kernel fills this structure on success.
    ensure!(unsafe { libc::mach_timebase_info(&mut base) } == 0);
    Ok((u128::from(ticks) * u128::from(base.numer) / u128::from(base.denom)).try_into()?)
}

fn collect(pid: i32, cli: i32, census: &mut Census) -> Result<()> {
    if pid != cli {
        // SAFETY: proc_pidinfo copies a fixed-size proc_taskallinfo into
        // the supplied buffer. pbi_comm is a fixed-width byte array.
        let mut info: libc::proc_taskallinfo = unsafe { std::mem::zeroed() };
        let size = size_of_val(&info) as i32;
        ensure!(
            unsafe {
                libc::proc_pidinfo(
                    pid,
                    libc::PROC_PIDTASKALLINFO,
                    0,
                    (&raw mut info).cast(),
                    size,
                )
            } == size,
            "process disappeared"
        );
        let tmux = info.pbsd.pbi_comm.map(|v| v as u8).starts_with(b"tmux");
        let ticks = info.ptinfo.pti_total_user + info.ptinfo.pti_total_system;
        census.insert(
            pid,
            Process {
                tmux,
                started: (info.pbsd.pbi_start_tvsec, info.pbsd.pbi_start_tvusec),
                usage: Usage {
                    rss_bytes: info.ptinfo.pti_resident_size,
                    cpu_ns: nanos(ticks)?,
                },
            },
        );
    }
    let mut children = [0i32; 64];
    // SAFETY: this writable array has exactly the given byte capacity.
    let count = unsafe {
        libc::proc_listchildpids(
            pid,
            children.as_mut_ptr().cast(),
            size_of_val(&children) as i32,
        )
    };
    ensure!(
        count >= 0 && (count as usize) < children.len(),
        "invalid child list"
    );
    for child in &children[..count as usize] {
        collect(*child, cli, census)?;
    }
    Ok(())
}

// The benchmark executable doubles as a local Codex stand-in. Never
// resolve a real CLI, read a login, request a model, or use shell eval.
fn fixture() -> Result<()> {
    let tmux = env::var("TMUX")?;
    fs::write("server", &tmux)?;
    let args = env::args().collect::<Vec<_>>();
    let value = |key: &str| {
        args.iter()
            .find_map(|a| a.strip_prefix(key))
            .context("missing MCP override")
    };
    let command: String = serde_json::from_str(value("mcp_servers.codex-hud.command=")?)?;
    let argv: Vec<String> = serde_json::from_str(value("mcp_servers.codex-hud.args=")?)?;
    let mut peers = Vec::new();
    for _ in 0..2 {
        let mut peer = Command::new(&command)
            .args(&argv)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        writeln!(
            peer.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"replay","version":"1"}}})
        )?;
        peers.push(peer);
    }
    fs::write(
        "pids",
        format!("{} {} {}", std::process::id(), peers[0].id(), peers[1].id()),
    )?;
    for peer in &mut peers {
        let mut line = String::new();
        BufReader::new(peer.stdout.as_mut().unwrap()).read_line(&mut line)?;
        ensure!(serde_json::from_str::<Value>(&line)?["result"].is_object());
        writeln!(
            peer.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )?;
    }
    // Just one candidate receives statusline reads. Keep both alive
    // until the entire run is over, including the output workload.
    let request = json!({"jsonrpc":"2.0","id":2,"method":"resources/read","params":{
    "uri":"ui://codex-hud/footer","_meta":{"com.openai/codex-statusline-state":{
        "thread":{"id":"bench","model":{"id":"fixture-v1"},"workspace":{"cwd":"/fixture"},"usage":{"context":{"used_percentage":37}}}
    }}}});
    writeln!(peers[0].stdin.as_mut().unwrap(), "{request}")?;
    let mut line = String::new();
    BufReader::new(peers[0].stdout.as_mut().unwrap()).read_line(&mut line)?;
    ensure!(serde_json::from_str::<Value>(&line)?["result"]["contents"].is_array());

    crossterm::terminal::enable_raw_mode()?;
    let mut key = [0u8];
    let mut input = io::stdin().lock();
    input.read_exact(&mut key)?;
    ensure!(key == [b'+']);
    let mut out = io::stdout().lock();
    for i in 0..100 {
        let mut echoed = false;
        for batch in 0..32 {
            for _ in 0..2 {
                write!(out, "output {i:03} {batch:02} {:0160}\r\n", i)?;
            }
            if batch == 1 {
                write!(out, "burst-{i:03}\r\n")?;
            }
            out.flush()?;
            if !echoed && readable(0, 0)? {
                input.read_exact(&mut key)?;
                ensure!(key == [b'x']);
                write!(out, "echo-{i:03}-x\r\n")?;
                out.flush()?;
                echoed = true;
            }
            sleep(Duration::from_millis(2));
        }
        ensure!(echoed, "missed input during burst");
    }
    write!(out, "burst-end\r\n")?;
    out.flush()?;
    input.read_exact(&mut key)?;
    ensure!(key == [b'q']);
    for mut peer in peers {
        drop(peer.stdin.take());
        peer.wait()?;
    }
    Ok(())
}

fn readable(fd: i32, millis: i32) -> Result<bool> {
    let mut p = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid pollfd for the duration of the call.
    match unsafe { libc::poll(&mut p, 1, millis) } {
        -1 => Err(io::Error::last_os_error().into()),
        count => Ok(count > 0),
    }
}

// The CLI alone prints numbered burst and echo markers. Pane heights
// vary between versions. An echo at the bottom of the CLI counts immediately.
fn visible(screen: &vt100::Parser, needle: &str) -> bool {
    screen
        .screen()
        .rows(0, 204)
        .any(|text| text.contains(needle))
}

#[test]
fn recognize_echo_on_last_upper_row_before_scroll() {
    let mut screen = vt100::Parser::new(62, 204, 0);
    screen.process(b"\x1b[57;1Hecho-012-x\x1b[59;1Hfixture-v1");
    assert!(visible(&screen, "echo-012-x"));
    assert!(visible(&screen, "fixture-v1"));
}

struct Trial {
    home: tempfile::TempDir,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    input: Box<dyn Write + Send>,
    output: Box<dyn Read + Send>,
    screen: vt100::Parser,
}

impl Trial {
    fn start(entry: &Path, node: bool, config: &Path) -> Result<(Self, Instant)> {
        let home = tempfile::tempdir_in("/private/tmp")?;
        let h = home.path();
        fs::create_dir(h.join(".codex"))?;
        symlink(env::current_exe()?, h.join("codex"))?;
        let pair = native_pty_system().openpty(PtySize {
            rows: 62,
            cols: 204,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        let mut cmd = if node {
            CommandBuilder::new("node")
        } else {
            CommandBuilder::new(entry)
        };
        if node {
            cmd.arg(entry);
        }
        cmd.env_clear();
        cmd.cwd(h);
        cmd.env("HOME", h);
        cmd.env("TMPDIR", h);
        cmd.env("CODEX_HOME", h.join(".codex"));
        cmd.env("CODEX_HUD_CONFIG", config);
        cmd.env("CODEX_HUD_RUNTIME_DIR", h.join("run"));
        cmd.env("TERM", "xterm-256color");
        cmd.env("LANG", "en_US.UTF-8");
        cmd.env("PATH", format!("{}:{}", h.display(), env::var("PATH")?));
        let master = pair.master;
        let input = master.take_writer()?;
        let output = master.try_clone_reader()?;
        let screen = vt100::Parser::new(62, 204, 0);
        let start = Instant::now();
        let child = pair.slave.spawn_command(cmd)?;
        Ok((
            Self {
                home,
                master,
                child,
                input,
                output,
                screen,
            },
            start,
        ))
    }

    fn wait_visible(&mut self, needle: &str) -> Result<()> {
        let start = Instant::now();
        let mut buf = [0; 16384];
        while start.elapsed() < Duration::from_secs(5) {
            if readable(self.master.as_raw_fd().unwrap(), 100)? {
                let size = self.output.read(&mut buf)?;
                ensure!(size > 0, "entry exited before {needle}");
                self.screen.process(&buf[..size]);
                if visible(&self.screen, needle) {
                    return Ok(());
                }
            }
        }
        anyhow::bail!("timeout awaiting {needle}")
    }

    fn finish(&mut self, pids: &[i32]) -> Result<()> {
        self.input.write_all(b"q")?;
        for _ in 0..500 {
            if let Some(status) = self.child.try_wait()? {
                ensure!(status.success(), "launcher failed");
                if pids.iter().all(|pid| {
                    // SAFETY: signal 0 checks for existence without sending a signal.
                    (unsafe { libc::kill(*pid, 0) }) == -1
                }) {
                    return Ok(());
                }
            }
            sleep(Duration::from_millis(10));
        }
        anyhow::bail!("fixture or private session still alive")
    }
}

impl Drop for Trial {
    fn drop(&mut self) {
        if let Ok(server) = fs::read_to_string(self.home.path().join("server"))
            && let Some((socket, _)) = server.split_once(',')
            && Path::new(socket).exists()
        {
            let _ = Command::new("tmux")
                .env_clear()
                .env("HOME", self.home.path())
                .env("PATH", env::var_os("PATH").unwrap_or_default())
                .args(["-N", "-S", socket, "kill-server"])
                .output();
            for _ in 0..100 {
                if let Ok(Some(_)) = self.child.try_wait() {
                    return;
                }
                sleep(Duration::from_millis(10));
            }
        }
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Session {
    fn snapshot(
        &self,
        previous: &Census,
        mut read: impl FnMut() -> Result<Census>,
    ) -> Result<Census> {
        // A just-forked probe can briefly retain the provider's name.
        // Wait for the expected baseline only BEFORE the idle interval.
        // During the interval only retry incomplete libproc reads, e.g.
        // a tmux query client exiting between listchildpids and pidinfo.
        for attempt in 0..=20 {
            if attempt > 0 {
                sleep(Duration::from_millis(2));
            }
            let current = match read() {
                Ok(c) => c,
                Err(_) if attempt < 20 => continue,
                Err(e) => return Err(e),
            };
            let count = current.values().filter(|p| !p.tmux).count();
            let complete = count == self.expected
                && current.len() >= count + 2
                && current.get(&self.server).is_some_and(|p| p.tmux)
                && [self.launcher, self.peers[0], self.peers[1]]
                    .iter()
                    .all(|pid| current.get(pid).is_some_and(|p| !p.tmux));
            if !complete && previous.is_empty() && attempt < 20 {
                continue;
            }
            ensure!(
                complete,
                "incomplete census ({count} HUD, {} total)",
                current.len()
            );
            for (pid, old) in previous {
                if !old.tmux || *pid == self.server {
                    let new = current.get(pid).context("required process disappeared")?;
                    ensure!(
                        old.started == new.started && old.tmux == new.tmux,
                        "process identity changed"
                    );
                    ensure!(new.usage.cpu_ns >= old.usage.cpu_ns, "CPU counter reset");
                }
            }
            return Ok(current);
        }
        unreachable!()
    }
}

fn measure(entry: &Path, node: bool, config: &Path, smoke: bool) -> Result<(Run, usize, usize)> {
    let (mut trial, start) = Trial::start(entry, node, config)?;
    trial.wait_visible("fixture-v1")?;
    let cold_ns = start.elapsed().as_nanos() as u64;
    let launcher = trial.child.process_id().context("launcher PID")? as i32;
    let home = trial.home.path();
    let server: i32 = fs::read_to_string(home.join("server"))?
        .split(',')
        .nth(1)
        .context("server PID")?
        .parse()?;
    let ids = fs::read_to_string(home.join("pids"))?
        .split_whitespace()
        .map(str::parse::<i32>)
        .collect::<Result<Vec<_>, _>>()?;
    let [cli, first, second]: [i32; 3] = ids
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid fixture PIDs"))?;
    let expected = if node { 4 } else { 5 };
    let session = Session {
        launcher,
        server,
        peers: [first, second],
        expected,
    };
    let mut idle = Vec::new();
    let mut previous = Census::new();
    let mut tmux_cpu = 0;
    let mut observed = vec![cli];
    let mut epoch = None;
    for second in 0..=if smoke { 2 } else { 60 } {
        if let Some(start) = epoch {
            sleep(Duration::from_secs(second).saturating_sub(Instant::now().duration_since(start)));
        }
        let current = session
            .snapshot(&previous, || {
                let mut census = Census::new();
                collect(launcher, cli, &mut census)?;
                collect(server, cli, &mut census)?;
                Ok(census)
            })
            .with_context(|| format!("idle second {second}"))?;
        // No retries may shorten the measured interval. Record the time of
        // the successful initial snapshot and schedule from that instant.
        let now = Instant::now();
        let elapsed_ns = now.duration_since(*epoch.get_or_insert(now)).as_nanos() as u64;
        ensure!(
            elapsed_ns <= second * 1_000_000_000 + 250_000_000,
            "missed sampling deadline"
        );

        let mut hud = Usage::default();
        let mut tmux = Usage::default();
        for (&pid, process) in &current {
            let usage = &process.usage;
            if !observed.contains(&pid) {
                observed.push(pid);
            }
            if process.tmux {
                tmux.rss_bytes += usage.rss_bytes;
                let before = previous
                    .get(&pid)
                    .filter(|p| p.started == process.started)
                    .map_or(0, |p| p.usage.cpu_ns);
                tmux_cpu += usage
                    .cpu_ns
                    .checked_sub(before)
                    .context("tmux counter reset")?;
            } else {
                hud.rss_bytes += usage.rss_bytes;
                hud.cpu_ns += usage.cpu_ns;
            }
        }
        tmux.cpu_ns = tmux_cpu;
        previous = current;
        idle.push(Idle {
            elapsed_ns,
            hud,
            tmux,
        });
    }
    let mut key_ns = Vec::new();
    trial.input.write_all(b"+")?;
    for i in 0..100 {
        trial.wait_visible(&format!("burst-{i:03}"))?;
        let echo = format!("echo-{i:03}-x");
        let start = Instant::now();
        trial.input.write_all(b"x")?;
        trial.wait_visible(&echo)?;
        key_ns.push(start.elapsed().as_nanos() as u64);
    }
    trial.wait_visible("burst-end")?;
    trial.finish(&observed)?;
    Ok((
        Run {
            cold_ns,
            idle,
            key_ns,
        },
        expected,
        previous.len() - expected,
    ))
}

fn emit(value: Value) -> Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{value}")?;
    out.flush()?;
    Ok(())
}

fn main() -> Result<()> {
    if env::args()
        .next()
        .is_some_and(|name| Path::new(&name).file_name().is_some_and(|n| n == "codex"))
    {
        return fixture();
    }
    let args: Vec<PathBuf> = env::args_os().skip(1).map(PathBuf::from).collect();
    let smoke = args.len() == 3 && args[2] == Path::new("--smoke");
    ensure!(
        smoke || args.len() == 2,
        "expected NODE_ENTRY RUST_ENTRY [--smoke]"
    );
    ensure!(args[..2].iter().all(|f| f.is_absolute() && f.is_file()));
    let config = args[0].with_file_name("config.json");
    ensure!(
        config.is_file() && !args[0].with_file_name("local.json").try_exists()?,
        "need clean Node baseline without local settings"
    );
    let version = |program: &str, flag: &str| -> Result<String> {
        let out = Command::new(program).arg(flag).output()?;
        ensure!(out.status.success());
        Ok(String::from_utf8(out.stdout)?.trim().to_string())
    };
    let versions = json!({"node":version("node","--version")?,"tmux":version("tmux","-V")?,"arch":env::consts::ARCH,"os":version("sw_vers","-productVersion")?,"candidate":env!("CARGO_PKG_VERSION"),"replay":1});
    let mut samples = [Samples::new(), Samples::new()];
    let rounds = if smoke { 1 } else { 30 };
    for index in 1..=rounds {
        for (i, kind) in ["node", "rust"].iter().enumerate() {
            let (sample, hud, tmux) = measure(&args[i], i == 0, &config, smoke)
                .with_context(|| format!("{kind} run {index}"))?;
            emit(
                json!({"versions":versions,"smoke":smoke,"kind":kind,"index":index,"hud_processes":hud,"tmux_processes_end":tmux,"sample":sample}),
            )?;
            samples[i].push(sample);
        }
    }
    let [node, rust] = samples;
    if smoke {
        return emit(json!({"smoke":true,"accepted":null}));
    }
    let accepted = evaluate(&node, &rust)?;
    let (node, rust) = (summarize(&node)?, summarize(&rust)?);
    emit(
        json!({"smoke":false,"runs_each":rounds,"idle_samples_each":rounds*60,"keys_each":rounds*100,
        "node":node,"rust":rust,"checks":node.compare(&rust),"accepted":accepted}),
    )
}

#[test]
fn transient_fork_must_clear_before_idle_can_start() {
    let session = Session {
        launcher: 1,
        server: 2,
        peers: [3, 4],
        expected: 5,
    };
    let hud = Process {
        tmux: false,
        started: (123, 0),
        usage: Usage {
            cpu_ns: 200,
            rss_bytes: 100,
        },
    };
    let tmux = Process {
        tmux: true,
        ..hud.clone()
    };
    let stable = Census::from([
        (1, hud.clone()),
        (2, tmux.clone()),
        (3, hud.clone()),
        (4, hud.clone()),
        (5, hud.clone()),
        (6, hud.clone()),
        (7, tmux.clone()),
        (8, tmux.clone()),
    ]);
    let mut fork = stable.clone();
    fork.insert(9, hud.clone());
    let mut snapshots = [fork.clone(), stable.clone()].into_iter();
    let got = session
        .snapshot(&Census::new(), || Ok(snapshots.next().unwrap()))
        .unwrap();
    assert_eq!(got.len(), 8);
    assert!(
        session
            .snapshot(&Census::new(), || Ok(fork.clone()))
            .is_err()
    );

    let mut reused = stable.clone();
    reused.get_mut(&5).unwrap().started.1 += 1;
    assert!(session.snapshot(&stable, || Ok(reused.clone())).is_err());
    let mut missing = stable.clone();
    missing.remove(&3);
    missing.insert(9, hud);
    assert!(
        session
            .snapshot(&Census::new(), || Ok(missing.clone()))
            .is_err()
    );
    // A new process after the idle clock starts must never be silently
    // dropped by resampling a lower-cost tree.
    snapshots = [fork, stable.clone()].into_iter();
    assert!(
        session
            .snapshot(&stable, || Ok(snapshots.next().unwrap()))
            .is_err()
    );
}
