//! Private tmux transport. The caller owns the session directory and its lock.
use std::{
    ffi::OsString,
    fs::{self, File},
    io::{Error, ErrorKind, Read, Result},
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Targets {
    pub marker: String,
    pub session: String,
    pub window: String,
    pub upper: String,
    pub upper_pid: u32,
    pub panel: Option<String>,
    pub extra: bool,
    pub clients: usize,
    pub width: u16,
    pub height: u16,
    pub upper_height: u16,
    pub panel_height: u16,
    pub active: bool,
    pub zoomed: bool,
    pub dead: bool,
    pub exit_code: Option<i32>,
}

/// A notification is only a hint. Always return the authoritative snapshot.
pub type Event = Targets;

pub enum PanelCommand<'a> {
    Bind(&'a str),
    Unbind,
    Resize(&'a str, u16),
    Release(&'a str),
}

// Panel ownership is independent of whether the original upper still exists.
struct Verified {
    upper: Option<Targets>,
    panel: Option<String>,
    panel_height: u16,
    extra: bool,
}

pub struct Tmux {
    socket: PathBuf,
    identity: (u64, u64),
    marker: String,
    session: String,
    window: String,
    upper: String,
    upper_pid: u32,
    panel: Option<(String, u32)>,
    reservation: bool,
}

fn invalid() -> Error {
    Error::new(ErrorKind::InvalidData, "invalid tmux target or response")
}

fn identity(socket: &Path) -> Result<(u64, u64)> {
    let meta = fs::symlink_metadata(socket)?;
    if !meta.file_type().is_socket() {
        return Err(invalid());
    }
    Ok((meta.dev(), meta.ino()))
}

fn id(value: &str, prefix: char) -> Result<String> {
    value
        .strip_prefix(prefix)
        .ok_or_else(invalid)?
        .parse::<u32>()
        .map_err(|_| invalid())?;
    Ok(value.to_owned())
}

fn number<T: std::str::FromStr>(value: &str) -> Result<T> {
    value.parse().map_err(|_| invalid())
}

// tmux parses an argument ending in ';' as a command separator, and a
// single argument as shell source. Only launch the internal helpers here.
// The gated helper receives opaque Codex arguments over its control channel.
fn helper(argv: &[OsString]) -> Result<()> {
    if argv.len() < 2
        || argv[0].is_empty()
        || argv.iter().any(|a| a.as_encoded_bytes().ends_with(b";"))
    {
        return Err(invalid());
    }
    Ok(())
}

fn client(socket: &Path, first: bool) -> Command {
    let mut cmd = Command::new("tmux");
    cmd.env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped());
    if first {
        cmd.args(["-f", "/dev/null"]);
    } else {
        cmd.arg("-N");
    }
    cmd.arg("-S").arg(socket);
    cmd
}

fn run(cmd: &mut Command) -> Result<String> {
    let mut child = cmd.spawn()?;
    let start = Instant::now();
    // Output is normally one or two fixed-field rows. Never wait indefinitely
    // for a wedged server (including a server emitting excessive output).
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err(Error::other("tmux command failed"));
            }
            let mut text = String::new();
            child
                .stdout
                .take()
                .ok_or_else(invalid)?
                .read_to_string(&mut text)?;
            return Ok(text.trim_end_matches('\n').to_owned());
        }
        if start.elapsed() >= Duration::from_secs(1) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ErrorKind::TimedOut.into());
        }
        thread::sleep(Duration::from_millis(2));
    }
}

impl Tmux {
    /// tmux makes the upper pane's initial process its Unix session leader.
    /// Codex execs in place and its stdio providers inherit that session.
    pub(crate) fn in_upper_session(&self, pid: libc::pid_t) -> bool {
        // SAFETY: getsid only queries the kernel for the peer's session.
        pid > 0 && u32::try_from(unsafe { libc::getsid(pid) }) == Ok(self.upper_pid)
    }

    /// Reserve a private upper pane. Real launches use create_with_upper
    /// to supply the session's marker and its waiting helper.
    pub fn create(socket: &Path, size: (u16, u16)) -> Result<Self> {
        let mut bytes = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        let mut server = Self::create_with_upper(
            socket,
            size,
            &format!("{:032x}", u128::from_ne_bytes(bytes)),
            &["/bin/cat".into(), "-u".into()],
        )?;
        server.reservation = true;
        if let Err(error) = server.inspect() {
            let _ = server.cleanup_verified();
            return Err(error);
        }
        Ok(server)
    }

    /// Return the identity from the creation command first. The caller must
    /// hold this handle across the initial inspect so a transient read error
    /// cannot orphan a reserved pane.
    pub fn create_with_upper(
        socket: &Path,
        (width, height): (u16, u16),
        marker: &str,
        argv: &[OsString],
    ) -> Result<Self> {
        if !socket.is_absolute()
            || width == 0
            || height == 0
            || marker.is_empty()
            || !marker
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        {
            return Err(invalid());
        }
        match fs::symlink_metadata(socket) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
            Ok(_) => return Err(ErrorKind::AlreadyExists.into()),
        }
        helper(argv)?;
        // Install retention and hooks on the same command queue as creation,
        // before the event loop can reap even an immediately exiting child.
        const CREATED: &str = "#{session_id} #{window_id} #{pane_id} #{pane_pid}";
        let mut cmd = client(socket, true);
        cmd.args([
            "new-session",
            "-dP",
            "-F",
            CREATED,
            "-x",
            &width.to_string(),
            "-y",
            &height.to_string(),
            "--",
        ])
        .args(argv)
        .args([";", "set", "-s", "@hud", marker])
        // Preserve the original PID even if the client loses its reply.
        .args([";", "set", "-sF", "@hud_created", CREATED])
        .args([";", "set", "-p", "remain-on-exit", "on"])
        .args([";", "set", "-s", "exit-unattached", "off"])
        .args([";", "set", "-g", "destroy-unattached", "off"])
        .args([";", "set", "-g", "status", "off"])
        .args([";", "set", "-g", "mouse", "on"])
        .args([";", "set", "-sF", "@hud_upper", "#{pane_id}"])
        .args([";", "unbind-key", "-a", "-T", "root"])
        .args([";", "unbind-key", "-a", "-T", "prefix"])
        .args([";", "bind-key", "d", "detach-client"])
        .args([";", "bind-key", "[", "copy-mode"])
        .args([";", "bind-key", "]", "paste-buffer", "-p"])
        .args([";", "bind-key", "C-b", "send-prefix"])
        .args([";", "bind-key", "z", "resize-pane", "-Z"]);
        // Never select the HUD on mouse input. Forward application events only
        // over the original upper pane, falling back to scrollback in inline mode.
        for key in [
            "WheelUpPane",
            "WheelDownPane",
            "MouseDown1Pane",
            "MouseDrag1Pane",
            "MouseDragEnd1Pane",
            "MouseUp1Pane",
            "DoubleClick1Pane",
            "TripleClick1Pane",
        ] {
            cmd.args([
                ";",
                "bind-key",
                "-n",
                key,
                "if-shell",
                "-F",
                "-t",
                "=",
                "#{&&:#{==:#{pane_id},#{@hud_upper}},#{mouse_any_flag}}",
                "send-keys -M",
            ]);
            if key == "WheelUpPane" {
                cmd.arg("if-shell -F -t = '#{==:#{pane_id},#{@hud_upper}}' 'copy-mode -et ='");
            }
        }
        for hook in [
            "pane-died",
            "pane-exited",
            "client-attached",
            "client-detached",
            "window-layout-changed",
            "window-resized",
            "session-window-changed",
            "window-linked",
            "window-unlinked",
            "session-created",
            "session-closed",
        ] {
            cmd.args([";", "set-hook", "-g", hook, "wait-for -S hud"]);
        }
        let output = run(&mut cmd)?;
        Self::created(socket, marker, &output)
    }

    pub(crate) fn pending_waiter(store: &crate::store::Store) -> Result<Self> {
        store.check_sockets()?;
        let socket = store.tmux();
        let key = identity(&socket)?;
        let output = run(client(&socket, false).args(["show-options", "-sv", "@hud_created"]))?;
        let waiter = Self::created(&socket, store.id(), &output)?;
        if waiter.identity != key {
            return Err(invalid());
        }
        waiter.inspect()?;
        Ok(waiter)
    }

    fn created(socket: &Path, marker: &str, output: &str) -> Result<Self> {
        let [session, window, upper, pid] = output.split_whitespace().collect::<Vec<_>>()[..]
        else {
            return Err(invalid());
        };
        Ok(Self {
            socket: socket.into(),
            identity: identity(socket)?,
            marker: marker.into(),
            session: id(session, '$')?,
            window: id(window, '@')?,
            upper: id(upper, '%')?,
            upper_pid: number(pid)?,
            panel: None,
            reservation: false,
        })
    }

    /// Only treat the recorded upper as known. In particular a persisted pane
    /// ID alone cannot confer permission to kill or resize another process.
    pub(crate) fn recorded_upper(store: &crate::store::Store) -> Result<Targets> {
        Self::recorded(store)?.inspect()
    }

    pub(crate) fn recorded(store: &crate::store::Store) -> Result<Self> {
        store.check_sockets()?;
        let r = store.load()?;
        Ok(Self {
            identity: identity(&r.tmux)?,
            socket: r.tmux,
            marker: r.id,
            session: r.session,
            window: r.window,
            upper: r.upper,
            upper_pid: r.upper_pid,
            panel: None,
            reservation: false,
        })
    }

    /// The gate lives in the server that will execute attach-session. Closing
    /// the launcher socket cannot cancel an already forked, suspended client.
    pub(crate) fn issue_ticket(&self) -> Result<u64> {
        let mut bytes = [0u8; 8];
        File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        let ticket = u64::from_ne_bytes(bytes);
        self.set_ticket(&format!("t{ticket:x}"))?;
        Ok(ticket)
    }

    /// Expire only the unconsumed grant on the same queue as attach.
    /// An unrelated client can be present while this grant is still pending.
    pub(crate) fn expire_ticket(&self) -> Result<bool> {
        self.verify()?;
        let previous = run(self.command()?.args([
            "if-shell",
            "-F",
            "-t",
            &self.upper,
            "#{==:#{@hud_ticket},used}",
            "display-message -p used",
            "set-option -s @hud_ticket closed",
        ]))?;
        Ok(previous != "used")
    }

    pub(crate) fn ticket_used(&self) -> Result<bool> {
        self.verify()?;
        Ok(run(self.command()?.args(["show-options", "-sv", "@hud_ticket"]))? == "used")
    }

    pub(crate) fn revoke_ticket(&self) -> Result<()> {
        self.set_ticket("closed")
    }

    fn set_ticket(&self, value: &str) -> Result<()> {
        self.verify()?;
        run(self
            .command()?
            .args(["set-option", "-s", "@hud_ticket", value]))?;
        Ok(())
    }

    pub(crate) fn attach(
        store: &crate::store::Store,
        t: &Targets,
        ticket: u64,
    ) -> Result<tokio::process::Child> {
        // if-shell -F evaluates the format inside tmux, with no shell. Its
        // command list contains only validated numeric tmux IDs.
        let condition = format!(
            "#{{&&:#{{==:#{{@hud_ticket}},t{ticket:x}}},#{{&&:#{{==:#{{session_attached}},0}},#{{==:#{{pane_dead}},0}}}}}}"
        );
        let attach = format!(
            "set-option -s @hud_ticket used ; attach-session -E -t '{}:{}'",
            t.session, t.window
        );
        tokio::process::Command::new("tmux")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE")
            .args(["-N", "-S"])
            .arg(store.tmux())
            .args(["if-shell", "-F", "-t", &t.upper, &condition, &attach])
            .kill_on_drop(true)
            .spawn()
    }

    pub(crate) fn attached(store: &crate::store::Store, pid: u32) -> Result<bool> {
        let t = Self::recorded_upper(store)?;
        if t.clients == 0 {
            return Ok(false);
        }
        let rows = run(client(&store.tmux(), false).args([
            "list-clients",
            "-t",
            &t.session,
            "-F",
            "#{client_pid}",
        ]))?;
        Ok(rows.lines().any(|row| row.parse() == Ok(pid)))
    }

    pub(crate) fn gone(&self) -> bool {
        match identity(&self.socket) {
            Err(e) => e.kind() == ErrorKind::NotFound,
            Ok(key) if key == self.identity => {
                std::os::unix::net::UnixStream::connect(&self.socket).is_err_and(|e| {
                    matches!(e.kind(), ErrorKind::ConnectionRefused | ErrorKind::NotFound)
                })
            }
            _ => false,
        }
    }

    fn command(&self) -> Result<Command> {
        if identity(&self.socket)? != self.identity {
            return Err(invalid());
        }
        Ok(client(&self.socket, false))
    }

    fn verify(&self) -> Result<Verified> {
        const FIELDS: &str = concat!(
            "#{@hud}|#{session_id}|#{window_id}|#{pane_id}|#{pane_pid}|#{session_attached}|",
            "#{window_width}|#{window_height}|#{pane_height}|#{window_active}|#{window_zoomed_flag}|",
            "#{pane_dead}|#{pane_dead_status}|#{pane_dead_signal}"
        );
        let rows = run(self.command()?.args(["list-panes", "-a", "-F", FIELDS]))?;
        if rows.is_empty() {
            return Err(invalid());
        }
        let mut upper_state = None;
        let mut panel = None;
        let mut panel_height = 0;
        let mut extra = false;
        for row in rows.lines() {
            let [
                marker,
                session,
                window,
                pane,
                pid,
                clients,
                width,
                height,
                ph,
                active,
                zoomed,
                dead,
                status,
                signal,
            ] = row.split('|').collect::<Vec<_>>()[..]
            else {
                return Err(invalid());
            };
            if marker != self.marker {
                return Err(invalid());
            }
            if session != self.session || window != self.window {
                extra = true;
                continue;
            }
            if pane == self.upper {
                let dead = match dead {
                    "1" => true,
                    "0" => false,
                    _ => return Err(invalid()),
                };
                if (!dead || !pid.is_empty()) && number::<u32>(pid)? != self.upper_pid {
                    return Err(invalid());
                }
                upper_state = Some(Targets {
                    marker: marker.into(),
                    session: session.into(),
                    window: window.into(),
                    upper: pane.into(),
                    upper_pid: self.upper_pid,
                    panel: None,
                    extra: false,
                    clients: number(clients)?,
                    width: number(width)?,
                    height: number(height)?,
                    upper_height: number(ph)?,
                    panel_height: 0,
                    active: active == "1",
                    zoomed: zoomed == "1",
                    dead,
                    exit_code: if dead {
                        exit_code(status, signal)
                    } else {
                        None
                    },
                });
            } else if self
                .panel
                .as_ref()
                .is_some_and(|(p, n)| pane == p && pid.parse::<u32>() == Ok(*n))
            {
                panel = Some(pane.to_owned());
                panel_height = number(ph)?;
            } else {
                extra = true;
            }
        }
        Ok(Verified {
            upper: upper_state,
            panel,
            panel_height,
            extra,
        })
    }

    pub fn inspect(&self) -> Result<Targets> {
        self.inspect_upper()?.ok_or_else(invalid)
    }

    /// None requires a successful census of the verified server.
    pub(crate) fn inspect_upper(&self) -> Result<Option<Targets>> {
        let Verified {
            upper,
            panel,
            panel_height,
            extra,
        } = self.verify()?;
        let Some(mut targets) = upper else {
            return Ok(None);
        };
        targets.panel = panel;
        targets.panel_height = panel_height;
        targets.extra = extra;
        Ok(Some(targets))
    }

    pub(crate) fn registration_hint(&self, target: &Targets) -> Result<()> {
        run(self.command()?.args([
            "display-message",
            "-t",
            &target.upper,
            "-d",
            "4000",
            "Codex HUD: Check provider registration",
        ]))?;
        Ok(())
    }

    pub(crate) fn rearm(&self) -> Result<()> {
        self.inspect()?;
        // Reinstall the private death hook before the successor's readback.
        // Wake any orphaned wait-for process left behind by SIGKILL.
        run(self.command()?.args([
            "set-hook",
            "-g",
            "pane-died",
            "wait-for -S hud",
            ";",
            "wait-for",
            "-S",
            "hud",
        ]))?;
        Ok(())
    }

    /// Avoid making the traditional detach shortcut terminate live work.
    pub(crate) fn disable_detach(&self) -> Result<()> {
        run(self.command()?.args([
            "bind-key",
            "d",
            "display-message",
            "Detach disabled. Exit Codex with /exit.",
        ]))?;
        Ok(())
    }

    pub(crate) fn watch(&self) -> Result<tokio::process::Child> {
        tokio::process::Command::from(self.command()?)
            .args(["wait-for", "hud"])
            .kill_on_drop(true)
            .spawn()
    }

    pub fn next_event(&mut self) -> Result<Event> {
        let current = self.inspect()?;
        if current.dead {
            return Ok(current);
        }
        let status = self.command()?.args(["wait-for", "hud"]).status()?;
        if !status.success() {
            return Err(Error::other("tmux event channel closed"));
        }
        self.inspect()
    }

    pub fn split_panel(&mut self, height: u16, argv: &[OsString]) -> Result<String> {
        helper(argv)?;
        let current = self.inspect()?;
        if current.extra
            || current.dead
            || current.panel.is_some()
            || height == 0
            || height > current.height.saturating_sub(13)
        {
            return Err(invalid());
        }
        let output = run(self
            .command()?
            .args([
                "split-window",
                "-dvP",
                "-F",
                "#{pane_id} #{pane_pid}",
                "-t",
                &self.upper,
                "-l",
                &height.to_string(),
                "--",
            ])
            .args(argv))?;
        let (pane, pid) = output.split_once(' ').ok_or_else(invalid)?;
        self.panel = Some((id(pane, '%')?, number(pid)?));
        Ok(pane.into())
    }

    /// Revalidate ownership before generating a command for the requested pane.
    pub fn apply(&self, action: PanelCommand<'_>) -> Result<()> {
        let current = self.verify()?;
        let layout = current.upper.as_ref().filter(|t| !current.extra && !t.dead);
        let owns = |p: &str| current.panel.as_deref() == Some(p);
        let mut cmd = self.command()?;
        match action {
            PanelCommand::Unbind => cmd.args(["unbind-key", "-n", "F8"]),
            PanelCommand::Release(p) if owns(p) => cmd.args(["kill-pane", "-t", p]),
            PanelCommand::Bind(p) if owns(p) && layout.is_some() => {
                cmd.args(["bind-key", "-n", "F8", "send-keys", "-t", p, "F8"])
            }
            PanelCommand::Resize(p, h)
                if owns(p)
                    && layout.is_some_and(|t| (1..=t.height.saturating_sub(13)).contains(&h)) =>
            {
                cmd.args(["resize-pane", "-t", p, "-y", &h.to_string()])
            }
            _ => return Err(invalid()),
        };
        run(&mut cmd)?;
        Ok(())
    }

    pub fn cleanup(&self) -> Result<()> {
        self.cleanup_verified().map(|_| ())
    }

    /// Only for an unreleased gate. Consuming the handle prevents any
    /// subsequent release. The upper may still be waiting to connect.
    pub(crate) fn cancel_waiter(mut self) -> Result<bool> {
        self.reservation = true;
        self.cleanup_verified()
    }

    /// True only after removing the last verified target without extra panes.
    pub(crate) fn cleanup_verified(&self) -> Result<bool> {
        self.cleanup_panes(false)
    }

    /// Only the supervisor of a terminal-bound session may close a live upper.
    pub(crate) fn close_unattached(&self) -> Result<bool> {
        self.cleanup_panes(true)
    }

    fn cleanup_panes(&self, close_unattached: bool) -> Result<bool> {
        self.apply(PanelCommand::Unbind)?;
        let verified = self.verify()?;
        if let Some(panel) = verified.panel
            && let Err(error) = self.apply(PanelCommand::Release(&panel))
            && self.verify()?.panel.is_some()
        {
            return Err(error);
        }
        if verified.upper.is_none() {
            return Ok(false);
        }
        let current = self.inspect()?;
        // Check again on tmux's command queue in case a client connected
        // or the pane was respawned since the last census.
        if close_unattached && !current.dead && current.clients == 0 {
            let condition = format!(
                "#{{&&:#{{==:#{{session_attached}},0}},#{{==:#{{pane_pid}},{}}}}}",
                self.upper_pid
            );
            let kill = format!("kill-pane -t {}", self.upper);
            // The server socket may still accept connections briefly after
            // the last pane was removed. Use the command result instead.
            let result = run(self.command()?.args([
                "if-shell",
                "-F",
                "-t",
                &self.upper,
                &condition,
                &kill,
                "display-message -p retained",
            ]))?;
            return Ok(!current.extra && result.is_empty());
        }
        // Never kill an entire server. tmux exits when genuinely empty.
        if !current.extra && (current.dead || self.reservation) {
            run(self.command()?.args(["kill-pane", "-t", &self.upper]))?;
            return Ok(true);
        }
        Ok(false)
    }
}

fn exit_code(status: &str, signal: &str) -> Option<i32> {
    if signal.is_empty() || signal == "0" {
        return Some(status.parse::<u8>().ok()?.into());
    }
    // macOS tmux reports lower-case Darwin signal names, older versions
    // may print the number or a SIG-prefixed name.
    const SIGNALS: [&str; 31] = [
        "hup", "int", "quit", "ill", "trap", "abrt", "emt", "fpe", "kill", "bus", "segv", "sys",
        "pipe", "alrm", "term", "urg", "stop", "tstp", "cont", "chld", "ttin", "ttou", "io",
        "xcpu", "xfsz", "vtalrm", "prof", "winch", "info", "usr1", "usr2",
    ];
    let signal = signal.to_ascii_lowercase();
    let signal = signal.strip_prefix("sig").unwrap_or(&signal);
    let n = signal
        .parse::<usize>()
        .ok()
        .or_else(|| SIGNALS.iter().position(|s| *s == signal).map(|i| i + 1))?;
    (1..=SIGNALS.len()).contains(&n).then_some(128 + n as i32)
}
