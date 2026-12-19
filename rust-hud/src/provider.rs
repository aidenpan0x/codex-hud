//! Stdio MCP candidate. The supervisor alone grants access to the panel.
use crate::{
    codex::{Status, URI, decode_status},
    delivery::{Delivery, Health},
    metrics::{Collector, Settings},
    wire::{Channel, Control, Decoder, Frame, Metrics, Role, Snapshot},
};
use serde_json::{Value, json};
use std::{
    env,
    future::pending,
    io::ErrorKind,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{self, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::UnixStream,
    sync::watch,
    task::JoinSet,
    time::{Instant, sleep_until},
};

pub async fn run_provider(
    control: UnixStream,
    data: PathBuf,
    settings: Settings,
) -> io::Result<()> {
    let home = env::var_os("CODEX_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|p| p.join(".codex")))
        .ok_or(ErrorKind::NotFound)?;
    run_provider_io(
        control,
        move || UnixStream::connect(data.clone()),
        settings,
        home,
        io::stdin(),
        io::stdout(),
    )
    .await
}

// Only use fields from this request. No disk access or authority required.
// A JSON null resource removes the HUD, leaving Codex's own hints intact.
fn native(status: Status, settings: &Settings) -> Value {
    let mut m = Metrics::default();
    m.refresh(status, settings);
    let d = &settings.display;
    let session = m.session.as_deref().unwrap();
    let mut parts: Vec<String> = [&session.model, &session.effort, &session.project]
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let pct = |p: Option<u8>, left: bool| {
        p.map_or_else(
            || "—".into(),
            |p| {
                if left {
                    format!("{p}% left")
                } else {
                    format!("{p}% used")
                }
            },
        )
    };
    let left = d.context_value == "remaining";
    let mut context = pct(
        m.context_used_pct.map(|p| if left { 100 - p } else { p }),
        left,
    );
    if let Some(n) = session.context_tokens {
        let size = session
            .context_window
            .map(|size| format!("/{size}"))
            .unwrap_or_default();
        let tokens = format!("{n}{size} tokens");
        if d.context_value == "tokens" || m.context_used_pct.is_none() {
            context = tokens;
        } else if d.context_value == "both" {
            context.push_str(&format!(" {tokens}"));
        }
    }
    parts.push(format!("Context {context}"));
    if d.show_usage {
        for (name, value) in [
            ("5h", m.usage_5h_left_pct),
            ("Weekly", m.usage_week_left_pct),
        ] {
            let left = d.usage_value == "remaining";
            parts.push(format!(
                "{name} {}",
                pct(value.map(|p| if left { p } else { 100 - p }), left)
            ));
        }
    }
    json!({"type":"text","props":{},"children":[parts.join(" · ")]})
}

fn reply(line: &[u8], mut read: impl FnMut(Status) -> Value) -> Option<Value> {
    let error = |id: &Value, code: i32, message: &str| {
        Some(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}))
    };
    let Ok(req) = serde_json::from_slice::<Value>(line) else {
        return error(&Value::Null, -32700, "Parse error");
    };
    let Some(method) = req["method"].as_str().filter(|_| req["jsonrpc"] == "2.0") else {
        return error(&Value::Null, -32600, "Invalid request");
    };
    let id = req.get("id")?;
    if !id.is_string() && !id.is_number() {
        return error(&Value::Null, -32600, "Invalid request");
    }
    let result = match method {
        "initialize" => {
            json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{},"resources":{}},
            "serverInfo":{"name":"codex-hud","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools":[{"name":"statusline","title":"Codex HUD",
            "description":"Show the active Codex thread in the terminal footer.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false},
            "_meta":{"openai/ui":{"entrypoints":[{"type":"statusline","resourceUri":URI}]}}}]}),
        "resources/list" => {
            json!({"resources":[{"name":"footer","uri":URI,"mimeType":"application/json"}]})
        }
        "resources/templates/list" => json!({"resourceTemplates":[]}),
        "tools/call" if req["params"]["name"] == "statusline" => {
            json!({"content":[{"type":"text","text":format!("Status line resource: {URI}")}]})
        }
        "resources/read" => {
            if !req["params"]["_meta"]["com.openai/codex-statusline-state"].is_object() {
                return error(id, -32602, "Invalid parameters");
            }
            let Ok(status) = decode_status(line) else {
                return error(id, -32602, "Invalid parameters");
            };
            json!({"contents":[{"uri":URI,"mimeType":"application/json","text":read(status).to_string()}]})
        }
        "tools/call" => return error(id, -32602, "Invalid parameters"),
        _ => return error(id, -32601, "Method not found"),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

fn millis(start: Instant) -> u64 {
    start.elapsed().as_millis() as u64
}

async fn collect(
    mut input: watch::Receiver<Status>,
    output: watch::Sender<Option<Snapshot>>,
    settings: Settings,
    home: PathBuf,
    start: Instant,
) -> io::Result<()> {
    let background = settings.display.show_auth || settings.display.show_auth_user;
    let mut collector = Collector::new(settings, home);
    let mut jobs = JoinSet::new();
    input.mark_changed();
    loop {
        let next = tokio::select! {
            _ = input.changed() => Some(input.borrow_and_update().clone()),
            Some(result) = jobs.join_next(), if !jobs.is_empty() => {
                if !collector.accept(result?) {continue;}
                None
            }
        };
        let now = millis(start);
        let update = move || {
            let frame = match next {
                Some(status) => collector.update(status, now),
                None => collector.latest().unwrap(),
            };
            (collector, frame)
        };
        // Opt-in account fields involve local file reads. Keep them off
        // the MCP loop, just like Git and SQLite.
        let (updated, frame) = if background {
            tokio::task::spawn_blocking(update).await?
        } else {
            update()
        };
        collector = updated;
        output.send_replace(Some(frame));
        for job in collector.take_jobs(now) {
            jobs.spawn_blocking(move || job.run());
        }
    }
}

type Transfer = Pin<Box<dyn Future<Output = io::Result<()>> + Send>>;

// The connection, jobs, writer and all deadlines live inside one cancellable
// future. Dropping it discards partial writes and the entire ACK lease.
struct Active {
    input: watch::Sender<Status>,
    transfer: Transfer,
    delivery: Arc<Mutex<Delivery>>,
}

impl Active {
    fn start<S, F>(
        status: Status,
        settings: Settings,
        home: PathBuf,
        connect: F,
        key: (u64, u64),
        start: Instant,
    ) -> Self
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
        F: Future<Output = io::Result<S>> + Send + 'static,
    {
        let (input, rx) = watch::channel(status);
        let (tx, frames) = watch::channel(None);
        let delivery = Arc::new(Mutex::new(Delivery::default()));
        let state = delivery.clone();
        let transfer = Box::pin(async move {
            tokio::select! {
                result = collect(rx, tx, settings, home, start) => result,
                result = transmit(connect, frames, state, key, start) => result,
            }
        });
        Self {
            input,
            transfer,
            delivery,
        }
    }
}

// Poll both halves during a partial write. An ACK that arrives before
// the newline is written cannot validate that write.
enum Progress {
    Read(usize),
    Written(usize),
}

async fn progress<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut Option<(io::ReadHalf<S>, io::WriteHalf<S>)>,
    buf: &mut [u8],
    bytes: &[u8],
) -> io::Result<Progress> {
    let Some((reader, writer)) = socket else {
        return pending().await;
    };
    tokio::select! {
        biased;
        n = reader.read(buf) => Ok(Progress::Read(n?)),
        n = writer.write(bytes), if !bytes.is_empty() => Ok(Progress::Written(n?)),
    }
}

async fn transmit<S: AsyncRead + AsyncWrite + Unpin>(
    connect: impl Future<Output = io::Result<S>>,
    mut frames: watch::Receiver<Option<Snapshot>>,
    delivery: Arc<Mutex<Delivery>>,
    (connection, generation): (u64, u64),
    start: Instant,
) -> io::Result<()> {
    let mut connect = std::pin::pin!(connect);
    let mut socket: Option<(io::ReadHalf<S>, io::WriteHalf<S>)> = None;
    let mut decoder = Decoder::new(Channel::Data, Role::Panel);
    let mut buf = [0; 4096];
    let mut bytes = Vec::new();
    let mut written = 0;
    loop {
        let deadline = {
            let mut state = delivery.lock().unwrap();
            if state.tick(millis(start)) == Health::Fault {
                return Err(ErrorKind::TimedOut.into());
            }
            state.deadline()
        };
        let timeout = async {
            if let Some(ms) = deadline {
                sleep_until(start + Duration::from_millis(ms)).await;
            } else {
                pending().await
            }
        };
        let next = tokio::select! {
            _ = timeout => continue,
            _ = frames.changed() => {
                let mut frame = frames.borrow_and_update().clone().unwrap();
                frame.key.connection = format!("c{connection}");
                frame.key.generation = generation;
                delivery.lock().unwrap().offer(frame, millis(start))
            }
            ready = &mut connect, if socket.is_none() && !bytes.is_empty() => {
                socket = Some(io::split(ready?));
                continue;
            }
            event = progress(&mut socket, &mut buf, &bytes[written..]) => match event? {
                Progress::Read(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Progress::Written(0) => return Err(ErrorKind::WriteZero.into()),
                Progress::Written(n) => {
                    written += n;
                    if written == bytes.len() {
                        delivery.lock().unwrap().written(millis(start));
                        bytes.clear();
                        written = 0;
                    }
                    continue;
                }
                Progress::Read(n) => {
                    let mut next = None;
                    for ack in decoder.push(&buf[..n])? {
                        let Frame::Ack(key) = ack else { unreachable!() };
                        if let Some(frame) = delivery.lock().unwrap().ack(&key, millis(start)) {
                            next = Some(frame);
                        }
                    }
                    next
                }
            }
        };
        if let Some(frame) = next {
            bytes = Frame::Snapshot(frame).encode()?;
            written = 0;
        }
    }
}

#[derive(PartialEq, Default)]
enum Authority {
    #[default]
    Candidate,
    Requested,
    Granted,
    Disabled,
}

fn scope(s: &Status) -> (Option<&str>, Option<&str>) {
    let t = s.thread.as_ref();
    (
        t.and_then(|t| t.id.as_deref()),
        t.and_then(|t| t.workspace.as_ref()?.cwd.as_deref()),
    )
}

// Register has already primed the small control socket. At most two more
// short messages follow. On any failed or partial write, close the control
// connection so the supervisor revokes the grant.
fn notify(stream: &UnixStream, message: Control) -> bool {
    let bytes = Frame::Control { message }.encode().unwrap();
    stream.try_write(&bytes).ok() == Some(bytes.len())
}

#[derive(Default)]
struct Candidate {
    auth: Authority,
    // None means the supervisor has not sent its initial visibility yet.
    visible: Option<bool>,
    active: Option<Active>,
    latest: Option<Status>,
    generation: u64,
    connection: u64,
}

impl Candidate {
    fn disable(&mut self) {
        self.auth = Authority::Disabled;
        self.active = None;
        self.latest = None;
    }

    fn control(&mut self, frame: Frame) {
        let Frame::Control { message } = frame else {
            unreachable!()
        };
        match message {
            Control::Visibility(show) => {
                self.visible = Some(show);
                if !show {
                    self.active = None;
                    // A hidden provider cannot check for a change of identity.
                    // Wait for fresh status before showing workspace text again.
                    if let Some(account) = self.latest.as_mut().and_then(|s| s.account.as_mut()) {
                        account.workspace = None;
                    }
                }
            }
            Control::Grant if matches!(self.auth, Authority::Requested | Authority::Granted) => {
                self.auth = Authority::Granted;
            }
            _ => self.disable(),
        }
    }

    fn read(
        &mut self,
        mut status: Status,
        settings: &Settings,
        start: Instant,
        control: &mut Option<UnixStream>,
    ) -> Value {
        if self.auth == Authority::Candidate {
            if notify(control.as_ref().unwrap(), Control::Claim) {
                self.auth = Authority::Requested;
            } else {
                *control = None;
                self.disable();
            }
        }
        if self.auth == Authority::Disabled {
            return native(status, settings);
        }
        if self
            .latest
            .as_ref()
            .is_none_or(|s| scope(s) != scope(&status))
        {
            self.generation += 1;
            self.active = None;
        }
        // An explicit hide applies even to requests waiting for a grant.
        // Preserve the first read while the initial decision is outstanding.
        let hidden = match self.visible {
            Some(visible) => !visible,
            None => self.auth == Authority::Granted,
        };
        if let Some(account) = &mut status.account
            && (!settings.display.show_auth || hidden)
        {
            account.workspace = None;
        }
        self.latest = Some(status.clone());
        if let Some(active) = &self.active {
            active.input.send_replace(status.clone());
            if active.delivery.lock().unwrap().suppress(millis(start)) {
                return Value::Null;
            }
        }
        native(status, settings)
    }
}

// Advance the slice after every completed write. The surrounding select!
// can preempt the next write or flush at any byte without duplicating output.
async fn flush_reply(
    output: &mut (impl AsyncWrite + Unpin),
    response: &mut &[u8],
) -> io::Result<()> {
    while !response.is_empty() {
        let n = output.write(response).await?;
        if n == 0 {
            return Err(ErrorKind::WriteZero.into());
        }
        *response = &response[n..];
    }
    output.flush().await
}

/// Transport-injected form for embedded callers. The connector is invoked
/// only on a visible grant, and each invocation must return a fresh stream.
pub async fn run_provider_io<S, F>(
    mut control: UnixStream,
    connect: impl Fn() -> F,
    settings: Settings,
    home: PathBuf,
    input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    F: Future<Output = io::Result<S>> + Send + 'static,
{
    let start = Instant::now();
    let mut peer = Candidate::default();
    let registration = Frame::Control {
        message: Control::Register,
    }
    .encode()?;
    let mut control = if control.write_all(&registration).await.is_ok() {
        Some(control)
    } else {
        peer.disable();
        None
    };
    let mut decoder = Decoder::new(Channel::Control, Role::Supervisor);
    let mut buf = [0; 4096];
    let mut input = BufReader::new(input);
    let mut line = Vec::new();
    let mut response = Vec::new();
    let mut remaining: &[u8] = &[];
    loop {
        if peer.auth == Authority::Granted
            && peer.visible == Some(true)
            && peer.active.is_none()
            && let Some(status) = &peer.latest
        {
            peer.connection += 1;
            peer.active = Some(Active::start(
                status.clone(),
                settings.clone(),
                home.clone(),
                connect(),
                (peer.connection, peer.generation),
                start,
            ));
        }
        tokio::select! {
            biased;
            n = async { control.as_mut().unwrap().read(&mut buf).await }, if control.is_some() => {
                match n.and_then(|n| if n==0 { Err(ErrorKind::UnexpectedEof.into()) } else { decoder.push(&buf[..n]) }) {
                    Ok(events) => for event in events {peer.control(event);},
                    Err(_) => {
                        peer.disable();
                        control = None;
                    }
                }
            }
            _ = async { peer.active.as_mut().unwrap().transfer.as_mut().await }, if peer.active.is_some() => {
                if !notify(control.as_ref().unwrap(), Control::Fault) {control = None;}
                peer.disable();
            }
            result = flush_reply(&mut output, &mut remaining), if !response.is_empty() => {
                result?;
                remaining = &[];
                response.clear();
            }
            n = input.read_until(b'\n', &mut line), if response.is_empty() => {
                if n? == 0 {return Ok(());}
                let result = reply(&line, |status| peer.read(status, &settings, start, &mut control));
                line.clear();
                if let Some(reply) = result {
                    response = serde_json::to_vec(&reply)?;
                    response.push(b'\n');
                    remaining = &response;
                }
            }
        }
    }
}
