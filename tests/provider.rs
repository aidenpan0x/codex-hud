use codex_hud_rs::{
    codex::URI,
    metrics::Settings,
    provider::run_provider_io,
    wire::{Channel, Control, Decoder, Frame, Key, Role, Snapshot},
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{
        self, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
        DuplexStream,
    },
    net::UnixStream,
    sync::mpsc,
    task::{JoinHandle, yield_now},
    time::{Instant, advance, timeout},
};

async fn line<S: AsyncRead + Unpin>(s: &mut BufReader<S>) -> Vec<u8> {
    let mut buf = vec![];
    let n = timeout(Duration::from_secs(2), s.read_until(b'\n', &mut buf))
        .await
        .unwrap()
        .unwrap();
    assert!(n > 0, "expected a complete frame before EOF");
    buf
}

async fn send(s: &mut (impl AsyncWrite + Unpin), f: Frame) {
    s.write_all(&f.encode().unwrap()).await.unwrap();
    settle().await;
}

async fn settle() {
    // Let pending socket events run without letting paused time advance.
    for _ in 0..8 {
        yield_now().await;
    }
}

struct Peer {
    mcp: BufReader<DuplexStream>,
    control: Option<BufReader<UnixStream>>,
    sockets: mpsc::UnboundedReceiver<DuplexStream>,
    task: JoinHandle<io::Result<()>>,
    home: tempfile::TempDir,
}

impl Peer {
    async fn start(capacity: usize) -> Self {
        Self::with_settings(capacity, Settings::default()).await
    }

    async fn with_settings(capacity: usize, mut settings: Settings) -> Self {
        let (client, provider) = UnixStream::pair().unwrap();
        let (mcp, stdio) = io::duplex(8192);
        let (stdin, stdout) = io::split(stdio);
        let (tx, sockets) = mpsc::unbounded_channel();
        let home = tempfile::tempdir().unwrap();
        settings.display.full_panel = false;
        settings.git_status.enabled = false;
        let task = tokio::spawn(run_provider_io(
            provider,
            move || {
                let (panel, data) = io::duplex(capacity);
                tx.send(panel).unwrap();
                std::future::ready(Ok(data))
            },
            settings,
            home.path().into(),
            stdin,
            stdout,
        ));
        let mut peer = Self {
            mcp: BufReader::new(mcp),
            control: Some(BufReader::new(client)),
            sockets,
            task,
            home,
        };
        // No stdin bytes have been sent.
        peer.expect(Control::Register).await;
        peer
    }

    async fn expect(&mut self, message: Control) {
        let frame = line(self.control.as_mut().unwrap()).await;
        assert_eq!(
            Decoder::new(Channel::Control, Role::Provider)
                .push(&frame)
                .unwrap(),
            [Frame::Control { message }]
        );
    }

    async fn control(&mut self, message: Control) {
        send(self.control.as_mut().unwrap(), Frame::Control { message }).await;
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Value {
        let data = json!({"jsonrpc":"2.0","id":"rpc","method":method,"params":params});
        self.mcp
            .write_all(format!("{data}\n").as_bytes())
            .await
            .unwrap();
        let reply: Value = serde_json::from_slice(&line(&mut self.mcp).await).unwrap();
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["id"], "rpc");
        reply
    }

    async fn read(&mut self, thread: &str, cwd: &str) -> bool {
        let params = json!({"uri":URI,"_meta":{"com.openai/codex-statusline-state":{
            "thread":{"id":thread,"workspace":{"cwd":cwd},"model":{"id":"demo\u{001b}[31m"},
                "usage":{"context":{"used_percentage":0}}},
            "account":{"rate_limits":[{"primary_limit":{"window_minutes":300,"used_percent":100}}]},
            "untouched":"private"
        }}});
        let reply = self.rpc("resources/read", params).await;
        let content = &reply["result"]["contents"][0];
        assert_eq!(content["uri"], URI);
        assert_eq!(content["mimeType"], "application/json");
        let ui: Value = serde_json::from_str(content["text"].as_str().unwrap()).unwrap();
        if ui.is_null() {
            return false;
        }
        assert_eq!(ui["type"], "text");
        let text = ui["children"][0].as_str().unwrap();
        assert!(
            text.contains("demo") && text.contains("0% used") && text.contains("5h 0% left"),
            "{text}"
        );
        assert!(!text.contains("private") && !text.contains('\x1b'));
        true
    }

    async fn socket(&mut self) -> BufReader<DuplexStream> {
        BufReader::new(
            timeout(Duration::from_secs(1), self.sockets.recv())
                .await
                .unwrap()
                .unwrap(),
        )
    }

    async fn grant(&mut self) -> BufReader<DuplexStream> {
        assert!(self.read("a", "/a").await);
        self.expect(Control::Claim).await;
        self.control(Control::Grant).await;
        assert!(self.sockets.is_empty());
        self.control(Control::Visibility(true)).await;
        self.socket().await
    }

    async fn finish(mut self) {
        self.mcp.shutdown().await.unwrap();
        self.task.await.unwrap().unwrap();
        assert!(line_tail(&mut self.mcp).await.is_empty(), "extra stdout");
    }
}

async fn line_tail(r: &mut BufReader<DuplexStream>) -> Vec<u8> {
    let mut buf = Vec::new();
    r.read_to_end(&mut buf).await.unwrap();
    buf
}

async fn snapshot(s: &mut BufReader<impl AsyncRead + Unpin>) -> Snapshot {
    let mut data = Decoder::new(Channel::Data, Role::Provider)
        .push(&line(s).await)
        .unwrap();
    let Frame::Snapshot(frame) = data.pop().unwrap() else {
        panic!()
    };
    frame
}

async fn ack(s: &mut BufReader<DuplexStream>, k: Key) {
    send(s, Frame::Ack(k)).await;
}

#[tokio::test(start_paused = true)]
async fn provider_keeps_answering() {
    let mut p = Peer::start(2048).await;
    let mut panel = p.grant().await;
    for seq in 1..=40 {
        if seq > 1 {
            assert!(!p.read("a", "/a").await);
        }
        let k = snapshot(&mut panel).await.key;
        assert_eq!(k.seq, seq);
        ack(&mut panel, k).await;
    }
    advance(Duration::from_millis(2000)).await;
    let first = p.read("a", "/a").await;
    let frame = snapshot(&mut panel).await;
    assert_eq!(frame.key.seq, 41);
    advance(Duration::from_millis(30)).await;
    ack(&mut panel, frame.key).await;
    advance(Duration::from_millis(50)).await;
    let second = p.read("a", "/a").await;
    assert_eq!(snapshot(&mut panel).await.key.seq, 42);
    advance(Duration::from_millis(1000)).await;
    settle().await;
    p.expect(Control::Fault).await;
    let third = p.read("a", "/a").await;
    assert_eq!([first, second, third], [true, false, true]);
    p.control(Control::Visibility(true)).await;
    assert!(p.sockets.is_empty());
    p.finish().await;
}

#[tokio::test(start_paused = true)]
async fn blocked_writer_cannot_delay_stdio_or_renew_deadline() {
    let mut p = Peer::start(1).await;
    let mut panel = p.grant().await;
    assert_eq!(panel.read_u8().await.unwrap(), b'{');
    let start = Instant::now();
    assert!(p.read("a", "/a").await);
    assert_eq!(start.elapsed(), Duration::ZERO);
    advance(Duration::from_millis(99)).await;
    assert!(p.read("a", "/a").await);
    advance(Duration::from_millis(1)).await;
    p.expect(Control::Fault).await;
    assert!(start.elapsed() <= Duration::from_millis(101));
    p.finish().await;
}

#[tokio::test(start_paused = true)]
async fn native_statusline_off_keeps_panel_updates_without_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("local.json");
    std::fs::write(&path, r#"{"display":{"nativeStatusline":"off"}}"#).unwrap();
    let settings = Settings::load(&path).unwrap();
    // The provider receives the supervisor's serialized settings.
    let frozen = serde_json::to_vec(&settings).unwrap();
    let mut p = Peer::with_settings(2048, serde_json::from_slice(&frozen).unwrap()).await;
    assert!(!p.read("a", "/a").await);
    p.expect(Control::Claim).await;
    p.control(Control::Grant).await;
    p.control(Control::Visibility(true)).await;
    let mut panel = p.socket().await;
    let first = snapshot(&mut panel).await;
    assert_eq!(first.thread, "a");
    ack(&mut panel, first.key).await;
    assert!(!p.read("a", "/a").await);
    assert!(!p.read("b", "/b").await);
    let mut next = p.socket().await;
    assert_eq!(snapshot(&mut next).await.thread, "b");
    p.control(Control::Visibility(false)).await;
    assert!(!p.read("b", "/b").await);
    drop(p.control.take());
    settle().await;
    assert!(!p.read("b", "/b").await);
    p.finish().await;
}

#[tokio::test(start_paused = true)]
async fn visibility_reconnect_and_scope_changes_discard_old_ack() {
    let mut p = Peer::start(2048).await;
    let mut panel = p.grant().await;
    let old = snapshot(&mut panel).await.key;
    ack(&mut panel, old.clone()).await;
    assert!(!p.read("a", "/a").await);
    p.control(Control::Visibility(false)).await;
    assert!(p.read("b", "/b").await);
    advance(Duration::from_secs(2)).await;
    p.control(Control::Visibility(true)).await;
    let mut new = p.socket().await;
    let frame = snapshot(&mut new).await;
    assert_ne!(frame.key.connection, old.connection);
    assert!(frame.key.generation > old.generation);
    assert_eq!(frame.thread, "b");
    ack(
        &mut new,
        Key {
            connection: old.connection,
            ..frame.key.clone()
        },
    )
    .await;
    assert!(p.read("b", "/b").await);
    ack(&mut new, frame.key).await;
    assert!(!p.read("b", "/b").await);
    assert!(p.read("b", "/c").await);
    let mut third = p.socket().await;
    let k = snapshot(&mut third).await.key;
    ack(&mut third, k).await;
    assert!(!p.read("b", "/c").await);
    assert!(p.read("c", "/c").await);
    let mut fourth = p.socket().await;
    let k = snapshot(&mut fourth).await.key;
    ack(&mut fourth, k).await;
    drop(p.control.take());
    settle().await;
    assert!(p.read("c", "/c").await);
    assert!(line_tail(&mut fourth).await.is_empty());
    p.finish().await;
}

#[tokio::test(start_paused = true)]
async fn discovery_and_denied_candidate_never_send() {
    let mut p = Peer::start(2048).await;
    assert_eq!(
        p.rpc("initialize", json!({})).await["result"]["capabilities"]["resources"],
        json!({})
    );
    p.mcp
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
        .await
        .unwrap();
    let tool = &p.rpc("tools/list", json!({})).await["result"]["tools"][0];
    assert_eq!(tool["name"], "statusline");
    assert_eq!(
        tool["_meta"]["openai/ui"]["entrypoints"][0],
        json!({"type":"statusline","resourceUri":URI})
    );
    assert_eq!(
        p.rpc("resources/list", json!({})).await["result"]["resources"][0]["uri"],
        URI
    );
    assert_eq!(
        p.rpc("resources/read", json!({"uri":URI})).await["error"]["code"],
        -32602
    );
    let array = json!({"uri":URI,"_meta":{"com.openai/codex-statusline-state":[null,null]}});
    assert_eq!(
        p.rpc("resources/read", array).await["error"]["code"],
        -32602
    );
    p.control(Control::Visibility(true)).await;
    let mut peek = [0u8; 1];
    let c = p.control.as_ref().unwrap();
    assert!(c.buffer().is_empty());
    assert_eq!(
        c.get_ref().try_read(&mut peek).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert!(p.read("a", "/a").await);
    p.expect(Control::Claim).await;
    assert!(p.read("a", "/a").await);
    assert!(p.sockets.is_empty());
    p.control(Control::Deny).await;
    assert!(p.read("a", "/a").await);
    assert!(p.sockets.is_empty());
    p.finish().await;
}

#[tokio::test]
async fn unix_panel_reconnect_drops_old_identity_and_rejects_wrong_role() {
    let home = tempfile::tempdir_in("/tmp").unwrap();
    rusqlite::Connection::open(home.path().join("state_5.sqlite")).unwrap()
        .execute_batch("CREATE TABLE threads (id TEXT, created_at INTEGER); INSERT INTO threads VALUES ('a', 1234);")
        .unwrap();
    let auth = home.path().join("auth.json");
    std::fs::write(&auth, b"{}").unwrap();
    let path = home.path().join("data");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let (client, provider) = UnixStream::pair().unwrap();
    let (mcp, stdio) = io::duplex(8192);
    let (stdin, stdout) = io::split(stdio);
    let mut settings = Settings::default();
    settings.display.full_panel = true;
    settings.display.show_auth = true;
    settings.git_status.enabled = false;
    let task = tokio::spawn(run_provider_io(
        provider,
        move || UnixStream::connect(path.clone()),
        settings,
        home.path().into(),
        stdin,
        stdout,
    ));
    let mut ctrl = BufReader::new(client);
    let mut mcp = BufReader::new(mcp);
    let frame = |message| Frame::Control { message };
    assert_eq!(
        line(&mut ctrl).await,
        frame(Control::Register).encode().unwrap()
    );
    let request = json!({"jsonrpc":"2.0","id":1,"method":"resources/read","params":{"uri":URI,"_meta":{"com.openai/codex-statusline-state":{"thread":{"id":"a"},"account":{"workspace":{"headline":"old-workspace"}}}}}});
    let request = format!("{request}\n");
    mcp.write_all(request.as_bytes()).await.unwrap();
    assert_eq!(
        line(&mut ctrl).await,
        frame(Control::Claim).encode().unwrap()
    );
    let _ = line(&mut mcp).await;
    send(&mut ctrl, frame(Control::Visibility(true))).await;
    send(&mut ctrl, frame(Control::Grant)).await;
    let accept = || async {
        BufReader::new(
            timeout(Duration::from_secs(2), listener.accept())
                .await
                .unwrap()
                .unwrap()
                .0,
        )
    };
    let mut first = accept().await;
    let mut first_frame = snapshot(&mut first).await;
    if first_frame.metrics.history.is_none() {
        send(&mut first, Frame::Ack(first_frame.key)).await;
        first_frame = snapshot(&mut first).await;
    }
    assert_eq!(first_frame.metrics.history.unwrap().started_at, Some(1234));
    assert_eq!(
        first_frame.metrics.session.unwrap().headline.as_deref(),
        Some("old-workspace")
    );
    mcp.write_all(request.as_bytes()).await.unwrap();
    let _ = line(&mut mcp).await;
    send(&mut ctrl, frame(Control::Visibility(false))).await;
    let mut tail = Vec::new();
    timeout(Duration::from_secs(2), first.read_to_end(&mut tail))
        .await
        .unwrap()
        .unwrap();
    std::fs::write(&auth, br#"{"new":true}"#).unwrap();
    send(&mut ctrl, frame(Control::Visibility(true))).await;
    let mut new = accept().await;
    let row = line(&mut new).await;
    assert!(
        !std::str::from_utf8(&row).unwrap().contains("old-workspace"),
        "old identity replayed after reconnect"
    );
    new.write_all(&row).await.unwrap(); // panel may ACK, never send snapshots
    assert_eq!(
        line(&mut ctrl).await,
        frame(Control::Fault).encode().unwrap()
    );
    mcp.write_all(request.as_bytes()).await.unwrap();
    let response: Value = serde_json::from_slice(&line(&mut mcp).await).unwrap();
    assert!(
        response["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Context")
    );
    mcp.shutdown().await.unwrap();
    task.await.unwrap().unwrap();
}

#[tokio::test(start_paused = true)]
async fn hide_cancels_partial_write_before_reconnecting() {
    let mut peer = Peer::start(1).await;
    let mut first = peer.grant().await;
    assert_eq!(first.read_u8().await.unwrap(), b'{');
    advance(Duration::from_millis(90)).await;
    peer.control(Control::Visibility(false)).await;
    assert!(line_tail(&mut first).await.len() <= 1);
    peer.control(Control::Visibility(true)).await;
    let mut second = peer.socket().await;
    advance(Duration::from_millis(20)).await;
    let k = snapshot(&mut second).await.key;
    ack(&mut second, k).await;
    assert!(!peer.read("a", "/a").await);
    peer.finish().await;
}

#[tokio::test]
async fn hidden_claim_cannot_replay_workspace_after_account_switch() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let mut settings = Settings::default();
    settings.display.show_auth = true;
    settings.display.show_auth_user = true;
    settings.display.auth_user_full_email = false;
    let mut p = Peer::with_settings(2048, settings).await;
    let auth = p.home.path().join("auth.json");
    let login = |name: &str| {
        let payload =
            URL_SAFE_NO_PAD.encode(json!({"email":format!("{name}@example.org")}).to_string());
        let fixture =
            json!({"auth_mode":"chatgpt","tokens":{"id_token":format!("test.{payload}.test")}});
        std::fs::write(&auth, fixture.to_string()).unwrap();
    };
    login("alice");
    p.control(Control::Visibility(false)).await;
    let request = |workspace: &str| {
        json!({"uri":URI,"_meta":{"com.openai/codex-statusline-state":{
            "thread":{"id":"demo"},"account":{"workspace":{"headline":workspace}}
        }}})
    };
    p.rpc("resources/read", request("workspace A")).await;
    p.expect(Control::Claim).await;
    p.control(Control::Grant).await;
    assert!(p.sockets.is_empty());
    login("bob");
    p.control(Control::Visibility(true)).await;
    let mut panel = p.socket().await;
    let frame = snapshot(&mut panel).await;
    let session = frame.metrics.session.unwrap();
    assert_eq!(session.account_label.as_deref(), Some("bob"));
    assert_eq!(session.headline, None);
    ack(&mut panel, frame.key).await;
    p.rpc("resources/read", request("workspace B")).await;
    let session = snapshot(&mut panel).await.metrics.session.unwrap();
    assert_eq!(session.headline.as_deref(), Some("workspace B"));
    p.finish().await;
}
