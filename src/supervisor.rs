//! One serialized owner of the private tmux server and sender grant.
use crate::{
    launch::{self, Bootstrap, MAX, PREPARE, invalid, receive, send},
    layout::{Action, Layout, LayoutEvent, height},
    metrics::Settings,
    ownership::SenderGrant,
    store::{Owner, State, Store},
    tmux::{PanelCommand, Targets, Tmux},
    wire::{Channel, Control, Decoder, Role},
};
use std::{
    collections::BTreeMap,
    env, fs,
    future::pending,
    io::{self, ErrorKind, Result},
    os::fd::{AsFd, AsRawFd},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    time::{Instant, sleep_until, timeout, timeout_at},
};

struct Peer {
    socket: UnixStream,
    decoder: Decoder,
    identified: bool,
}
impl Peer {
    fn in_upper_session(&self, tmux: &Tmux) -> bool {
        self.socket
            .peer_cred()
            .ok()
            .and_then(|c| c.pid())
            .is_some_and(|pid| tmux.in_upper_session(pid))
    }

    fn new(socket: UnixStream, role: Role) -> Self {
        Self {
            socket,
            decoder: Decoder::new(Channel::Control, role),
            identified: true,
        }
    }
    async fn read(&mut self) -> Result<Control> {
        receive(&mut self.socket, &mut self.decoder).await
    }
}

fn store_for(socket: &Path) -> Result<Store> {
    let dir = socket.parent().ok_or_else(invalid)?;
    let store = Store::open(
        dir.parent().ok_or_else(invalid)?,
        dir.file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(invalid)?,
    )?;
    if store.control() != socket {
        return Err(invalid());
    }
    Ok(store)
}

pub async fn serve(socket: &Path, mut settings: Settings) -> Result<()> {
    let store = store_for(socket)?;
    let owner = store.claim()?;
    let listener = UnixListener::bind(socket)?;
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(store.dir().join("settings.json"))?;
    // Resolve before MCP filters the environment or changes working directory.
    let cwd = env::current_dir()?;
    let home = crate::entry::codex_home(&cwd).ok_or_else(invalid)?;
    settings.startup_directory = cwd.to_str().map(PathBuf::from);
    serde_json::to_writer(file, &(&settings, home))?;
    run(owner, listener, settings).await
}

/// Detached successor. Only the winner can replace the stale listener.
pub async fn replace(socket: &Path) -> Result<()> {
    let store = store_for(socket)?;
    let launcher = Peer::new(inherited()?, Role::Launcher);
    let owner = store.claim()?;
    if store.result()?.is_some() {
        return finish_saved(&owner).await;
    }
    if store.load()?.state != State::Released {
        return Err(invalid());
    }
    let tmux = Tmux::recorded(&store)?;
    tmux.rearm()?;
    if socket.try_exists()? {
        fs::remove_file(socket)?;
    }
    let listener = UnixListener::bind(socket)?;
    let mut layout = Layout::new(&Settings::default(), 0);
    layout.apply(LayoutEvent::Disable, 0);
    // A replacement must honor the original session's lifetime even if
    // the user has edited local.json. Preserve unknown legacy sessions.
    let keep_alive = fs::read(store.dir().join("settings.json"))
        .ok()
        .and_then(|data| serde_json::from_slice::<(Settings, PathBuf)>(&data).ok())
        .is_none_or(|(settings, _)| settings.keep_alive);
    let mut session = Session {
        owner,
        tmux,
        keep_alive,
        layout,
        panel: None,
        project: None,
        launcher: None,
        awaiting_resume: false,
        expires: None,
        candidates: BTreeMap::new(),
        grant: SenderGrant::default(),
        next: 0,
        provider_deadline: None,
    };
    session.manage(listener, Some(launcher)).await
}

// The original monotonic write instant was process-local. Restart the
// delivery grace period so a reconnect can still read the result.
async fn finish_saved(owner: &Owner) -> Result<()> {
    let store = owner.store();
    let start = Instant::now();
    if store.load()?.state == State::Preparing {
        return Err(invalid());
    }
    sleep_until(start + Duration::from_secs(1)).await;
    let removed = match Tmux::recorded(store) {
        Ok(tmux) if tmux.gone() => true,
        Ok(tmux) => {
            if !tmux.inspect()?.dead {
                return Err(invalid());
            }
            tmux.cleanup_verified()? || tmux.gone()
        }
        Err(_)
            if fs::symlink_metadata(store.tmux())
                .is_err_and(|e| e.kind() == ErrorKind::NotFound) =>
        {
            true
        }
        Err(e) => return Err(e),
    };
    sleep_until(start + Duration::from_secs(4)).await;
    retire(owner, removed)
}

fn retire(owner: &Owner, removed: bool) -> Result<()> {
    let store = owner.store();
    store.load()?;
    if removed {
        fs::remove_dir_all(store.dir())?;
    } else {
        // Keep the address and lock for manual cleanup of external targets.
        fs::remove_file(store.dir().join("exit.json"))?;
        fs::remove_file(store.dir().join("record.json"))?;
    }
    Ok(())
}

pub async fn supervise(owner: Owner, control: UnixListener) -> Result<()> {
    run(owner, control, Settings::default()).await
}

fn inherited() -> Result<UnixStream> {
    let fd = io::stdin().as_fd().try_clone_to_owned()?;
    // The supervisor inherits this socket on fd 0. Leave exactly one reference
    // to it so expiring the initial reservation also disconnects the launcher.
    let null = fs::File::open("/dev/null")?;
    // SAFETY: this single-threaded helper owns stdin. dup2 atomically restores
    // a valid descriptor at fd 0 and closes the inherited socket reference.
    if unsafe { libc::dup2(null.as_raw_fd(), libc::STDIN_FILENO) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let socket = std::os::unix::net::UnixStream::from(fd);
    socket.set_nonblocking(true)?;
    UnixStream::from_std(socket)
}

const REGISTRATION_LIMIT: Duration = Duration::from_secs(15);

async fn run(owner: Owner, control: UnixListener, settings: Settings) -> Result<()> {
    let store = owner.store();
    // Recovery never enters the boot path. Refuse even a valid old record.
    if !matches!(store.load(), Err(e) if e.kind() == ErrorKind::NotFound) {
        return Err(invalid());
    }
    let mut tmux = None;
    let mut launcher = Peer::new(inherited()?, Role::Launcher);
    let preparation = async {
        let (panel, layout, gate) = timeout(
            PREPARE,
            prepare(&owner, &mut tmux, &mut launcher, &settings),
        )
        .await??;
        let actual = tmux.as_ref().ok_or_else(invalid)?.inspect()?;
        let at = release(&owner, &actual, gate).await?;
        Ok::<_, io::Error>((panel, layout, at, actual))
    }
    .await;
    let (panel, layout, released_at, actual) = match preparation {
        Ok(ready) => ready,
        Err(e) => {
            // Dropping the gate revoked permission before cleanup. The
            // tmux socket file may outlive a successfully removed server.
            let removed = tmux.is_some_and(|server| server.cancel_waiter().unwrap_or(false));
            launch::discard(&owner, removed);
            return Err(e);
        }
    };
    let tmux = tmux.ok_or_else(invalid)?;
    // Never replay a committed release, even if its launcher has vanished.
    let online = send(&mut launcher.socket, Control::Released).await.is_ok();
    let project = crate::project::Project::load(store).ok();
    let mut session = Session {
        owner,
        tmux,
        keep_alive: settings.keep_alive,
        layout,
        panel: Some(panel),
        project,
        launcher: None,
        awaiting_resume: false,
        expires: None,
        candidates: BTreeMap::new(),
        grant: SenderGrant::default(),
        next: 0,
        provider_deadline: Some(released_at + REGISTRATION_LIMIT),
    };
    if online {
        let reservation = session.reserve(&actual)?;
        session.set_launcher(launcher, reservation);
    }
    session.manage(control, None).await
}

async fn release(owner: &Owner, actual: &Targets, mut gate: UnixStream) -> Result<Instant> {
    let store = owner.store();
    if actual.dead
        || actual.clients != 0
        || actual.extra
        || actual.panel.is_none()
        || store.load()? != store.record(actual, State::Preparing)?
    {
        return Err(invalid());
    }
    owner.save(&store.record(actual, State::Released)?)?;
    let at = Instant::now();
    // There are no retries, including if only part of the permit was written.
    let _ = send(&mut gate, Control::Released).await;
    Ok(at)
}

async fn prepare(
    owner: &Owner,
    server: &mut Option<Tmux>,
    launcher: &mut Peer,
    settings: &Settings,
) -> Result<(Panel, Layout, UnixStream)> {
    let store = owner.store();
    let mut bytes = Vec::new();
    BufReader::new((&mut launcher.socket).take(MAX))
        .read_until(b'\n', &mut bytes)
        .await?;
    if bytes.last() != Some(&b'\n') {
        return Err(invalid());
    }
    let boot: Bootstrap = serde_json::from_slice(&bytes)?;
    if boot.v != 1 {
        return Err(invalid());
    }
    let gate_path = store.dir().join("gate");
    let listener = UnixListener::bind(&gate_path)?;
    // create_with_upper installs remain-on-exit and the death hook on
    // the creation command queue before we attempt to split the panel.
    let created = Tmux::create_with_upper(
        &store.tmux(),
        boot.size,
        store.id(),
        &[
            env::current_exe()?.into_os_string(),
            "__wait".into(),
            gate_path.clone().into_os_string(),
        ],
    );
    let tmux = match created {
        Ok(tmux) => server.insert(tmux),
        Err(e) => {
            if e.kind() != ErrorKind::AlreadyExists {
                *server = Tmux::pending_waiter(store).ok();
            }
            return Err(e);
        }
    };
    tmux.inspect()?;
    if !settings.keep_alive {
        tmux.disable_detach()?;
    }
    let (mut gate, _) = listener.accept().await?;
    fs::remove_file(gate_path)?;
    gate.write_all(&bytes).await?;
    let h = height(
        boot.size.1,
        settings.display.full_panel,
        settings.panel_height,
    );
    let at = Instant::now();
    let mut panel = Panel::split(store, tmux, 1, h)?;
    let mut layout = Layout::new(settings, 0);
    let targets = tmux.inspect()?;
    owner.save(&store.record(&targets, State::Preparing)?)?;
    layout.apply(LayoutEvent::Targets(&targets), 0);
    if timeout_at(at + Duration::from_secs(1), panel.read()).await?? != Control::Ready {
        return Err(invalid());
    }
    layout.apply(LayoutEvent::Ready(1), at.elapsed().as_millis() as u64);
    if !layout.ready() {
        return Err(invalid());
    }
    // Project discovery is optional. A failure must not prevent a manual session.
    let _ = crate::project::Project::record(store, targets.upper_pid);
    send(&mut launcher.socket, Control::Prepared).await?;
    tokio::select! {
        msg = launcher.read() => if msg? != Control::Release { return Err(invalid()) },
        _ = panel.read() => return Err(invalid()),
        _ = gate.read_u8() => return Err(io::Error::other("gate terminated")),
    }
    Ok((panel, layout, gate))
}

/// The listener is created before split-window. Its unique pathname binds
/// READY to that instance even if the previous child connects late.
struct Panel {
    id: u64,
    pane: String,
    path: PathBuf,
    listener: UnixListener,
    peer: Option<Peer>,
}
impl Panel {
    fn split(store: &Store, tmux: &mut Tmux, id: u64, h: u16) -> Result<Self> {
        let path = store.dir().join(format!("p{id}"));
        let listener = UnixListener::bind(&path)?;
        let pane = tmux.split_panel(
            h,
            &[
                env::current_exe()?.into_os_string(),
                "__panel".into(),
                path.clone().into_os_string(),
            ],
        )?;
        Ok(Self {
            id,
            pane,
            path,
            listener,
            peer: None,
        })
    }
    async fn read(&mut self) -> Result<Control> {
        if self.peer.is_none() {
            let (socket, _) = self.listener.accept().await?;
            self.peer = Some(Peer::new(socket, Role::Panel));
        }
        self.peer.as_mut().unwrap().read().await
    }
}
impl Drop for Panel {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct Session {
    owner: Owner,
    tmux: Tmux,
    keep_alive: bool,
    layout: Layout,
    panel: Option<Panel>,
    project: Option<crate::project::Project>,
    launcher: Option<Peer>,
    awaiting_resume: bool,
    expires: Option<Instant>,
    candidates: BTreeMap<u64, Peer>,
    grant: SenderGrant,
    next: u64,
    // First registration at startup, or first claim after an overlapping EOF.
    provider_deadline: Option<Instant>,
}

async fn candidate_message(peers: &mut BTreeMap<u64, Peer>) -> (u64, Result<Control>) {
    if peers.is_empty() {
        return pending().await;
    }
    let reads = peers
        .iter_mut()
        .map(|(&id, p)| Box::pin(async move { (id, p.read().await) }));
    futures_util::future::select_all(reads).await.0
}

struct Reservation(Instant);
impl Reservation {
    fn new() -> Self {
        Self(Instant::now() + Duration::from_secs(3))
    }
}

enum Outcome {
    Exited(i32),
    Interrupted,
}

impl Session {
    fn reserve(&mut self, actual: &Targets) -> Result<Reservation> {
        self.owner.store().verify(actual)?;
        if self.launcher.is_some() || actual.clients != 0 || actual.dead {
            return Err(invalid());
        }
        Ok(Reservation::new())
    }

    fn set_launcher(&mut self, peer: Peer, reservation: Reservation) {
        self.awaiting_resume = false;
        self.expires = Some(reservation.0);
        self.launcher = Some(peer);
        // Advisory for sessions only. Only this event loop can admit a peer.
        let _ = fs::create_dir(self.owner.store().dir().join("reserved"));
    }

    fn forget_launcher(&mut self) {
        self.expires = None;
        self.launcher = None;
        let _ = fs::remove_dir(self.owner.store().dir().join("reserved"));
    }

    fn finish(&mut self, outcome: Outcome, now: u64) -> Result<i32> {
        self.provider_deadline = None;
        self.layout.apply(LayoutEvent::Disable, now);
        let code = match outcome {
            Outcome::Exited(code) => code,
            Outcome::Interrupted => 125,
        };
        self.owner.save_result(code)?;
        let mut record = self.owner.store().load()?;
        record.state = State::Exited;
        self.owner.save(&record)?;
        Ok(code)
    }

    async fn manage(&mut self, control: UnixListener, takeover: Option<Peer>) -> Result<()> {
        let start = Instant::now();
        let actual = match self.monitor(control, takeover).await {
            Ok(targets) => Some(targets),
            Err(e) => match self.tmux.inspect_upper() {
                Ok(Some(t)) if t.dead => Some(t),
                Ok(None) => None,
                Err(_) if self.tmux.gone() => None,
                // A failed inspection is not an exit. Drop the lock and let
                // the launcher recover without publishing a spurious result.
                _ => return Err(e),
            },
        };
        let outcome = actual
            .as_ref()
            .and_then(|t| t.exit_code)
            .map_or(Outcome::Interrupted, Outcome::Exited);
        let code = self.finish(outcome, start.elapsed().as_millis() as u64)?;
        let written = Instant::now();
        let retained =
            actual.as_ref().is_some_and(|t| t.extra) || (actual.is_none() && !self.tmux.gone());
        let mut confirmed = self.launcher.is_none();
        if let Some(peer) = &mut self.launcher {
            if retained {
                let _ = send(&mut peer.socket, Control::Retained).await;
            }
            let _ = send(&mut peer.socket, Control::End(code as u8)).await;
            confirmed = Self::receipt(peer, written + Duration::from_secs(1)).await;
        }
        let cleanup = if !self.keep_alive && actual.as_ref().is_some_and(|t| !t.dead) {
            self.tmux.close_unattached()
        } else {
            self.tmux.cleanup_verified()
        };
        let removed = cleanup.unwrap_or(false) || self.tmux.gone();
        if self.awaiting_resume {
            // A competing attach cannot acknowledge the result on behalf
            // of the original launcher that is still reconnecting.
            sleep_until(written + Duration::from_secs(4)).await;
        } else if !confirmed && let Some(peer) = &mut self.launcher {
            Self::receipt(peer, written + Duration::from_secs(4)).await;
        }
        self.forget_launcher();
        retire(&self.owner, removed)
    }

    async fn receipt(peer: &mut Peer, until: Instant) -> bool {
        loop {
            match timeout_at(until, peer.read()).await {
                Ok(Ok(Control::Receipt)) => return true,
                Ok(Ok(Control::ClientGone | Control::Attach | Control::Resume(_)))
                    if Instant::now() < until =>
                {
                    continue;
                }
                _ => {
                    // An EOF after publication does not waive the recovery window.
                    sleep_until(until).await;
                    return false;
                }
            }
        }
    }

    async fn admit(&mut self, mut peer: Peer, request: Control, t: &Targets) -> Result<()> {
        peer.decoder = Decoder::new(Channel::Control, Role::Launcher);
        if let Control::ProjectAttach(revision) = request {
            let valid = self
                .project
                .as_ref()
                .is_some_and(|p| p.confirmed(revision, t.upper_pid))
                && !self.layout.disabled()
                && t.panel.is_some()
                && !t.dead
                && self.candidates.keys().any(|id| self.grant.can_send(*id));
            if !valid {
                let _ = send(&mut peer.socket, Control::Deny).await;
                return Ok(());
            }
        }
        let resuming = matches!(request,Control::Resume(pid) if self.launcher.is_none() && Tmux::attached(self.owner.store(),pid).unwrap_or(false));
        if t.dead && self.launcher.is_none() {
            if resuming {
                self.awaiting_resume = false;
            }
            self.launcher = Some(peer);
        } else if matches!(request, Control::Resume(_)) {
            if resuming {
                if send(&mut peer.socket, Control::Resumed).await.is_ok() {
                    self.awaiting_resume = false;
                    self.launcher = Some(peer);
                }
            } else {
                let _ = send(&mut peer.socket, Control::Deny).await;
            }
        } else if let Ok(reservation) = self.reserve(t) {
            let ticket = self.tmux.issue_ticket()?;
            if send(&mut peer.socket, Control::Reserved(ticket))
                .await
                .is_ok()
            {
                self.set_launcher(peer, reservation);
            } else {
                self.tmux.revoke_ticket()?;
            }
        } else {
            let _ = send(&mut peer.socket, Control::Deny).await;
        }
        Ok(())
    }

    async fn monitor(&mut self, control: UnixListener, takeover: Option<Peer>) -> Result<Targets> {
        let start = Instant::now();
        let now = || start.elapsed().as_millis() as u64;
        let mut watch = self.tmux.watch()?;
        if let Some(mut peer) = takeover {
            let t = self.tmux.inspect()?;
            // Cancel only pending tickets. A live client must keep proof of
            // its completed attach for a subsequent voluntary detach.
            let expired = self.tmux.expire_ticket()?;
            self.awaiting_resume = !expired && t.clients > 0;
            self.tmux.apply(PanelCommand::Unbind)?;
            self.forget_launcher();
            if !t.dead {
                // No panel PID was persisted. Treat any remaining pane as foreign.
                self.owner
                    .save(&self.owner.store().record(&t, State::Released)?)?;
            }
            if let Ok(Ok(request @ (Control::Attach | Control::Resume(_)))) =
                timeout(Duration::from_secs(1), peer.read()).await
            {
                let t = self.tmux.inspect()?;
                self.admit(peer, request, &t).await?;
                if t.dead {
                    return Ok(t);
                }
            }
        }
        // An orderly CLI exit can close MCP slightly before the upper dies.
        // Disable immediately, but report only to a still-live attached session.
        let mut hint_due: Option<Instant> = None;
        let mut hint_pending = false;
        let mut inspect = true;
        loop {
            if inspect {
                let t = self.tmux.inspect()?;
                // Startup has a launcher reservation before the first client
                // connects. On hangup, either socket can disappear first.
                if t.dead || (!self.keep_alive && self.launcher.is_none() && t.clients == 0) {
                    return Ok(t);
                }
                if hint_pending && t.clients > 0 && t.active && !t.extra {
                    let _ = self.tmux.registration_hint(&t);
                    hint_pending = false;
                }
                inspect = self.apply(LayoutEvent::Targets(&t), now()).await?;
                if inspect {
                    continue;
                }
            }
            let due = self
                .layout
                .deadline()
                .map(|n| start + Duration::from_millis(n));
            let event = tokio::select! {
                status = watch.wait() => {
                    if !status?.success() { return Err(invalid()) }
                    watch = self.tmux.watch()?;
                    inspect = true;
                    continue
                }
                _ = async { sleep_until(self.provider_deadline.unwrap()).await }, if self.provider_deadline.is_some() => {
                    self.provider_deadline = None;
                    hint_due=Some(Instant::now()+Duration::from_millis(500));
                    LayoutEvent::Disable
                }
                _=async{sleep_until(hint_due.unwrap()).await},if hint_due.is_some()=>{
                    hint_due=None;
                    hint_pending=true;
                    inspect=true;
                    continue
                }
                _ = async { sleep_until(due.unwrap()).await }, if due.is_some() => LayoutEvent::Tick,
                result = async { self.panel.as_mut().unwrap().read().await }, if self.panel.is_some() => {
                    let id = self.panel.as_ref().unwrap().id;
                    match result {
                        Ok(Control::Ready) => LayoutEvent::Ready(id),
                        _ => LayoutEvent::Fault(id),
                    }
                }
                _ = async { sleep_until(self.expires.unwrap()).await }, if self.expires.is_some() => {
                    let expired = self.tmux.expire_ticket()?;
                    let t = self.tmux.inspect()?;
                    if t.dead { return Ok(t); }
                    self.expires = None;
                    if expired {
                        if !self.keep_alive && t.clients == 0 { return Ok(t); }
                        if let Some(peer) = &mut self.launcher {
                            let _ = send(&mut peer.socket, Control::Deny).await;
                        }
                        self.forget_launcher();
                    }
                    continue
                }
                result = async { self.launcher.as_mut().unwrap().read().await }, if self.launcher.is_some() => {
                    let t = self.tmux.inspect()?;
                    if t.dead { return Ok(t); }
                    let peer = self.launcher.as_mut().unwrap();
                    match result {
                        Ok(Control::Release) if send(&mut peer.socket, Control::Released).await.is_ok() => continue,
                        Ok(Control::Attach) if self.expires.is_some_and(|at| Instant::now()<at) && t.clients == 0 => {
                            let ticket = self.tmux.issue_ticket()?;
                            if send(&mut peer.socket, Control::Reserved(ticket)).await.is_ok() { continue; }
                        }
                        _ => ()
                    }
                    // A false if-shell condition exits successfully without
                    // running attach-session. Only the true branch consumes the ticket.
                    let gone = matches!(result,Ok(Control::ClientGone));
                    let attached = gone && self.tmux.ticket_used().unwrap_or(false);
                    if !gone && t.clients>0 {
                        self.tmux.expire_ticket()?;
                    } else {
                        self.tmux.revoke_ticket()?;
                    }
                    let t = self.tmux.inspect()?;
                    if t.dead { return Ok(t); }
                    if !self.keep_alive && gone && t.clients == 0 { return Ok(t); }
                    let mut peer = self.launcher.take().unwrap();
                    self.forget_launcher();
                    inspect = true;
                    if gone {
                        let reply = if attached {Control::Detached} else {Control::Deny};
                        let _ = send(&mut peer.socket, reply).await;
                    }
                    continue
                }
                accepted = control.accept() => {
                    let (s, _) = accepted?;
                    self.next += 1;
                    self.candidates.insert(self.next, Peer {socket:s, decoder:Decoder::default(), identified:false});
                    continue
                }
                (id, msg) = candidate_message(&mut self.candidates) => {
                    if !self.candidates[&id].identified {
                        if let Ok(request @ (Control::Attach | Control::ProjectAttach(_) | Control::Resume(_)))=msg {
                            let peer = self.candidates.remove(&id).unwrap();
                            let t = self.tmux.inspect()?;
                            self.admit(peer,request,&t).await?;
                            if t.dead { return Ok(t); }
                            continue
                        }
                        let peer = self.candidates.get_mut(&id).unwrap();
                        peer.identified = true;
                        peer.decoder = Decoder::new(Channel::Control,Role::Provider);
                    }
                    let transport_fault=matches!(msg,Ok(Control::Fault));
                    if !self.provider(id, msg).await { continue }
                    if !transport_fault && !self.layout.disabled(){
                        hint_due=Some(Instant::now()+Duration::from_millis(500));
                    }
                    LayoutEvent::Disable
                }
            };
            inspect = self.apply(event, now()).await?;
        }
    }

    // /clear opens a new MCP reader before the previous reader exits. Only
    // allow a replacement from this pane, using the socket's kernel PID.
    async fn claim_reader(&mut self, id: u64) -> Result<bool> {
        if self.layout.disabled() {
            return Ok(false);
        }
        if self.grant.claim(id) {
            return Ok(true);
        }
        if !self.candidates[&id].in_upper_session(&self.tmux) {
            return Ok(false);
        }
        let already_closed = self.grant.switching();
        let Some(previous) = self.grant.handoff(id) else {
            return Ok(false);
        };
        if already_closed {
            self.provider_deadline = None;
            return Ok(true);
        }
        let mut old = self.candidates.remove(&previous).ok_or_else(invalid)?;
        // On control EOF the provider drops its data stream and ACK lease
        // before closing its end. Don't let a late connect evict the new one.
        if let Err(e) = old.socket.shutdown().await
            && e.kind() != ErrorKind::NotConnected
        {
            return Err(e);
        }
        let mut byte = [0];
        if timeout(Duration::from_millis(250), old.socket.read(&mut byte)).await?? != 0 {
            return Err(invalid());
        }
        Ok(true)
    }

    fn workspace(&mut self, verified: bool) {
        if let Some(project) = &mut self.project
            && project.update(self.owner.store(), verified).is_err()
        {
            self.project = None;
        }
    }

    // True means global disable.
    async fn provider(&mut self, id: u64, msg: Result<Control>) -> bool {
        if self.provider_deadline.is_some_and(|t| Instant::now() >= t) {
            self.provider_deadline = None;
            return true;
        }
        match msg {
            Ok(Control::Register) => {
                if !self.grant.switching() {
                    self.provider_deadline = None;
                }
                self.grant.register(id);
                return false;
            }
            Ok(Control::Workspace(matches)) if self.grant.can_send(id) => {
                self.workspace(matches);
                return false;
            }
            Ok(Control::Claim) => {
                let was_owner = self.grant.can_send(id);
                let claim = self.claim_reader(id).await;
                if !was_owner && matches!(claim, Ok(true)) {
                    self.workspace(false);
                }
                let socket = &mut self.candidates.get_mut(&id).unwrap().socket;
                let ok = match claim {
                    Ok(true) => {
                        send(socket, Control::Grant).await.is_ok()
                            && send(socket, Control::Visibility(self.layout.visible()))
                                .await
                                .is_ok()
                    }
                    Ok(false) => send(socket, Control::Deny).await.is_ok(),
                    Err(_) => false,
                };
                if ok {
                    return false;
                }
            }
            Err(e)
                if e.kind() == ErrorKind::UnexpectedEof
                    && !self.layout.disabled()
                    && self.grant.begin_switch(id, |next| {
                        self.candidates[&next].in_upper_session(&self.tmux)
                    }) =>
            {
                self.workspace(false);
                self.candidates.remove(&id);
                self.provider_deadline = Some(Instant::now() + Duration::from_millis(500));
                return false;
            }
            _ => (),
        }
        self.candidates.remove(&id);
        self.grant.disconnect(id)
    }

    fn pane(&self, id: u64) -> Result<&str> {
        self.panel
            .as_ref()
            .filter(|p| p.id == id)
            .map(|p| p.pane.as_str())
            .ok_or_else(invalid)
    }

    async fn apply(&mut self, event: LayoutEvent<'_>, now: u64) -> Result<bool> {
        let missing =
            matches!(event, LayoutEvent::Targets(t) if t.panel.is_none() && self.panel.is_some());
        let mut refresh = missing;
        if missing {
            self.panel = None;
        }
        for action in self.layout.apply(event, now) {
            match self.execute(action).await {
                Ok(changed) => refresh |= changed,
                Err(_) => {
                    // An asynchronous panel exit can race any action. Drop the
                    // data authority and recheck targets before removing a pane.
                    self.layout.apply(LayoutEvent::Disable, now);
                    self.candidates.clear();
                    let _ = self.tmux.apply(PanelCommand::Unbind);
                    if let Some(panel) = self.panel.take()
                        && self.tmux.inspect()?.panel.as_ref() == Some(&panel.pane)
                    {
                        let _ = self.tmux.apply(PanelCommand::Release(&panel.pane));
                    }
                    refresh = true;
                    break;
                }
            }
        }
        if refresh {
            self.owner.save(
                &self
                    .owner
                    .store()
                    .record(&self.tmux.inspect()?, State::Released)?,
            )?;
        }
        Ok(refresh)
    }

    async fn execute(&mut self, action: Action) -> Result<bool> {
        let mut refresh = false;
        match action {
            Action::Bind(id) => self.tmux.apply(PanelCommand::Bind(self.pane(id)?))?,
            Action::Unbind => self.tmux.apply(PanelCommand::Unbind)?,
            Action::Visibility(show) => {
                if let Some((&id, p)) = self
                    .candidates
                    .iter_mut()
                    .find(|(id, _)| self.grant.can_send(**id))
                    && send(&mut p.socket, Control::Visibility(show))
                        .await
                        .is_err()
                {
                    self.candidates.remove(&id);
                    self.grant.disconnect(id);
                    return Err(invalid());
                }
            }
            Action::Resize(id, h) => {
                self.tmux.apply(PanelCommand::Resize(self.pane(id)?, h))?;
                refresh = true;
            }
            Action::Release(id) => {
                let pane = self.pane(id)?.to_owned();
                if self.tmux.inspect()?.panel.as_ref() == Some(&pane) {
                    self.tmux.apply(PanelCommand::Release(&pane))?;
                }
                self.panel = None;
                refresh = true;
            }
            Action::Rebuild(id, h) => {
                let store = self.owner.store();
                if self.tmux.inspect()?.panel.is_some() {
                    return Err(invalid());
                }
                store.check_sockets()?;
                if store.data().try_exists()? {
                    fs::remove_file(store.data())?
                }
                self.panel = Some(Panel::split(store, &mut self.tmux, id, h)?);
                refresh = true;
            }
        }
        Ok(refresh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn crash_after_save_cannot_issue_a_second_permit() -> Result<()> {
        let d = tempfile::tempdir_in("/private/tmp")?;
        let store = Store::create(&d.path().join("sessions"))?;
        let owner = store.claim()?;
        let _socket = UnixListener::bind(store.tmux())?;
        let t = Targets {
            marker: store.id().to_owned(),
            session: "$0".into(),
            window: "@0".into(),
            upper: "%0".into(),
            upper_pid: 1,
            panel: Some("%1".into()),
            extra: false,
            clients: 0,
            width: 100,
            height: 30,
            upper_height: 24,
            panel_height: 5,
            active: true,
            zoomed: false,
            dead: false,
            exit_code: None,
        };
        owner.save(&store.record(&t, State::Preparing)?)?;
        let (gate, waiting) = UnixStream::pair()?;
        drop(waiting);
        release(&owner, &t, gate).await?;
        drop(owner);
        let next = store.claim()?;
        assert_eq!(store.load()?.state, State::Released);
        let (second, mut upper) = UnixStream::pair()?;
        assert!(
            release(&next, &t, second).await.is_err(),
            "persisted release was replayed"
        );
        assert_eq!(upper.read(&mut [0; 1]).await?, 0);
        Ok(())
    }
}
