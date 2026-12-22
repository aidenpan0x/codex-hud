//! A one-way boundary. Only errors from prepare() can cause direct execution.
use crate::{
    codex::hud_args,
    entry::{self, Invocation, Route},
    store::{State, Store, runtime_root},
    wire::{Channel, Control, Decoder, Frame, Role},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, BufRead, Error, ErrorKind, Result},
    os::{
        fd::OwnedFd,
        unix::{ffi::OsStringExt, net::UnixStream as Socket, process::CommandExt},
    },
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::{Instant, timeout},
};

#[derive(Debug)]
pub enum Launch {
    Direct(i32),
    Released { id: String, control: Handoff },
    Unknown { id: String },
}
/// A timed-out release reply may have supplied part of a frame. The buffered
/// bytes belong to this socket until join consumes the acknowledgement.
pub struct Handoff {
    pub socket: UnixStream,
    pub(crate) pending: Option<Decoder>,
}

impl std::fmt::Debug for Handoff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handoff")
            .field("waiting_for_release", &self.pending.is_some())
            .finish()
    }
}

impl From<UnixStream> for Handoff {
    fn from(socket: UnixStream) -> Self {
        Self {
            socket,
            pending: None,
        }
    }
}

pub(crate) const PREPARE: Duration = Duration::from_secs(3);
pub(crate) const MAX: u64 = 65536;

/// Only sent over the inherited launcher connection and the single-use
/// upper gate, before either socket switches to the role-checked protocol.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Bootstrap {
    pub v: u8,
    pub size: (u16, u16),
    pub argv: Vec<String>,
}

pub(crate) fn invalid() -> Error {
    ErrorKind::InvalidData.into()
}
pub(crate) async fn send(socket: &mut UnixStream, message: Control) -> Result<()> {
    let bytes = Frame::Control { message }.encode()?;
    timeout(Duration::from_millis(100), socket.write_all(&bytes)).await?
}

/// Keep the decoder across select! cancellations. Do not over-read a
/// subsequent frame when handing the launcher stream to attach.
pub(crate) async fn receive(socket: &mut UnixStream, decoder: &mut Decoder) -> Result<Control> {
    loop {
        let b = socket.read_u8().await?;
        if let Some(frame) = decoder.push(&[b])?.pop() {
            return match frame {
                Frame::Control { message } => Ok(message),
                _ => Err(invalid()),
            };
        }
    }
}

pub async fn start(i: Invocation) -> Result<Launch> {
    start_with(i, &runtime_root(), &env::current_exe()?).await
}

/// Explicit runtime directory and helper binary for isolated deployments.
pub async fn start_with(i: Invocation, root: &Path, helper: &Path) -> Result<Launch> {
    start_using(i, root, helper, entry::direct).await
}

/// The CLI owns its process even when preparation falls back to direct mode.
pub async fn start_cli(i: Invocation, root: &Path) -> Result<Launch> {
    start_using(i, root, &env::current_exe()?, entry::exec_direct).await
}

async fn start_using(
    i: Invocation,
    root: &Path,
    helper: &Path,
    direct: fn(&Invocation) -> Result<i32>,
) -> Result<Launch> {
    match entry::route(&i) {
        Route::Direct => return direct(&i).map(Launch::Direct),
        Route::Hud => (),
        _ => return Err(ErrorKind::InvalidInput.into()),
    }
    let started = Instant::now();
    let Ok(store) = Store::create(root) else {
        return direct(&i).map(Launch::Direct);
    };
    let Ok(Ok(mut control)) =
        tokio::time::timeout_at(started + PREPARE, prepare(&i, &store, helper)).await
    else {
        // Dropping the only launcher stream invalidated the pending permit.
        // A supervisor holding the lock performs its own verified cleanup.
        if let Ok(owner) = store.claim() {
            discard(&owner, false);
        }
        return direct(&i).map(Launch::Direct);
    };
    // From this point a partial write or a lost reply can never run direct.
    let id = store.id().to_owned();
    let mut decoder = Decoder::new(Channel::Control, Role::Supervisor);
    let request = async {
        send(&mut control, Control::Release).await?;
        receive(&mut control, &mut decoder).await
    };
    let acknowledged = matches!(
        timeout(Duration::from_secs(1), request).await,
        Ok(Ok(Control::Released))
    );
    if acknowledged
        || store
            .load()
            .is_ok_and(|r| matches!(r.state, State::Released | State::Exited))
    {
        let control = Handoff {
            socket: control,
            pending: (!acknowledged).then_some(decoder),
        };
        Ok(Launch::Released { id, control })
    } else {
        Ok(Launch::Unknown { id })
    }
}

pub(crate) fn discard(owner: &crate::store::Owner, removed: bool) {
    let store = owner.store();
    let uncommitted = match store.load() {
        Ok(r) => r.state == State::Preparing,
        Err(e) => e.kind() == ErrorKind::NotFound,
    };
    if uncommitted
        && (removed
            || fs::symlink_metadata(store.tmux()).is_err_and(|e| e.kind() == ErrorKind::NotFound))
    {
        let _ = fs::remove_dir_all(store.dir());
    }
}

async fn prepare(i: &Invocation, store: &Store, helper: &Path) -> Result<UnixStream> {
    let flags = hud_args(&store.data());
    if flags.is_empty() {
        return Err(invalid());
    }
    let cli = i.cli.as_ref().ok_or_else(invalid)?.as_os_str().to_owned();
    let argv = std::iter::once(&cli)
        .chain(&flags)
        .chain(&i.args)
        .map(|s| STANDARD.encode(s.as_encoded_bytes()))
        .collect();
    let mut frame = serde_json::to_vec(&Bootstrap {
        v: 1,
        size: i.size,
        argv,
    })?;
    frame.push(b'\n');
    if frame.len() > MAX as usize {
        return Err(invalid());
    }
    let mut control = background(
        Command::new(helper)
            .arg("__supervise")
            .arg(store.control())
            .current_dir(&i.cwd),
    )?;
    control.write_all(&frame).await?;
    if receive(
        &mut control,
        &mut Decoder::new(Channel::Control, Role::Supervisor),
    )
    .await?
        != Control::Prepared
    {
        return Err(invalid());
    }
    Ok(control)
}

pub(crate) fn background(cmd: &mut Command) -> Result<UnixStream> {
    let (a, b) = Socket::pair()?;
    a.set_nonblocking(true)?;
    let control = UnixStream::from_std(a)?;
    cmd.stdin(Stdio::from(OwnedFd::from(b)))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: setsid is async-signal-safe. No allocation before exec.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = cmd.spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(control)
}

pub fn wait_and_exec(socket: &Path) -> Result<()> {
    wait_and_exec_with(socket, |_| {})
}

/// Apply per-session terminal settings only after the supervisor releases the CLI.
pub fn wait_and_exec_with(socket: &Path, configure: impl FnOnce(&mut Command)) -> Result<()> {
    let deadline = std::time::Instant::now() + PREPARE;
    let mut reader = io::BufReader::new(Socket::connect(socket)?);
    let mut read_frame = || -> Result<Vec<u8>> {
        let mut line = Vec::new();
        loop {
            reader.get_ref().set_read_timeout(Some(
                deadline.saturating_duration_since(std::time::Instant::now()),
            ))?;
            let bytes = reader.fill_buf()?;
            if bytes.is_empty() {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            let n = bytes
                .iter()
                .position(|&b| b == b'\n')
                .map_or(bytes.len(), |n| n + 1);
            if line.len() + n > MAX as usize {
                return Err(invalid());
            }
            line.extend_from_slice(&bytes[..n]);
            reader.consume(n);
            if line.last() == Some(&b'\n') {
                return Ok(line);
            }
        }
    };
    let line = read_frame()?;
    let boot: Bootstrap = serde_json::from_slice(&line)?;
    if boot.v != 1 {
        return Err(invalid());
    }
    let argv = boot
        .argv
        .into_iter()
        .map(|s| {
            STANDARD
                .decode(s)
                .map(OsString::from_vec)
                .map_err(|_| invalid())
        })
        .collect::<Result<Vec<_>>>()?;
    let (cli, args) = argv.split_first().ok_or_else(invalid)?;
    if !Path::new(cli).is_absolute() {
        return Err(invalid());
    }
    let line = read_frame()?;
    if std::time::Instant::now() >= deadline
        || Decoder::new(Channel::Control, Role::Supervisor).push(&line)?
            != [Frame::Control {
                message: Control::Released,
            }]
    {
        return Err(invalid());
    }
    drop(reader);
    let mut cmd = Command::new(cli);
    configure(&mut cmd);
    Err(cmd.args(args).exec())
}
