use codex_hud_rs::{
    entry::{Capabilities, Entry, Invocation, Provider},
    launch::{Launch, start_with},
    store::{State, Store},
    wire::{Control, Frame},
};
use std::{
    ffi::OsString,
    fs,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    time::Duration,
};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::{sleep, timeout},
};

fn examples() -> &'static Path {
    static BUILD: OnceLock<PathBuf> = OnceLock::new();
    BUILD.get_or_init(|| {
        let build = Command::new(env!("CARGO"))
            .args([
                "build",
                "--locked",
                "--example",
                "fake_codex",
                "--example",
                "launch_driver",
                "--message-format=json-render-diagnostics",
            ])
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        String::from_utf8(build.stdout)
            .unwrap()
            .lines()
            .filter_map(|s| serde_json::from_str::<serde_json::Value>(s).ok())
            .find_map(|j| {
                Some(
                    PathBuf::from(j["executable"].as_str()?)
                        .parent()?
                        .to_owned(),
                )
            })
            .unwrap()
    })
}
struct Fixture(TempDir);
impl Fixture {
    fn new(flag: &str) -> Self {
        examples();
        let d = tempfile::tempdir_in("/private/tmp").unwrap();
        fs::write(d.path().join(flag), []).unwrap();
        Self(d)
    }
    fn root(&self) -> PathBuf {
        self.0.path().join("root")
    }
    fn args(&self) -> Vec<OsString> {
        vec![
            "-m".into(),
            OsString::from_vec(b"one ' \" \n\xff $(touch injected);".to_vec()),
        ]
    }
    async fn launch(&self) -> Launch {
        let i = Invocation {
            entry: Entry::Explicit,
            args: self.args(),
            cli: Some(examples().join("fake_codex")),
            cwd: self.0.path().into(),
            tty: [true; 3],
            size: (100, 30),
            inside_tmux: false,
            tmux_found: true,
            provider: Provider::Default,
            capabilities: Capabilities {
                tmux: true,
                single_sender: true,
            },
        };
        let helper = self.0.path().join("helper");
        let driver = if helper.exists() {
            helper
        } else {
            examples().join("launch_driver")
        };
        start_with(i, &self.root(), &driver).await.unwrap()
    }
    fn calls(&self) -> Vec<u32> {
        fs::read_to_string(self.0.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .map(|n| n.parse().unwrap())
            .collect()
    }
    #[allow(dead_code)]
    fn argv(&self, pid: u32) -> Vec<OsString> {
        let data = fs::read(self.0.path().join(format!("argv-{pid}"))).unwrap();
        data.strip_suffix(&[0])
            .unwrap()
            .split(|b| *b == 0)
            .map(|s| OsString::from_vec(s.to_vec()))
            .collect()
    }
    async fn live(&self) -> (Store, UnixStream) {
        let result = self.launch().await;
        let Launch::Released { id, control } = result else {
            panic!("expected released session")
        };
        let store = Store::open(&self.root(), &id).unwrap();
        let r = store.load().unwrap();
        assert_eq!(r.state, State::Released);
        assert!(r.panel.is_some());
        assert!(store.claim().is_err());
        until(|| !self.calls().is_empty()).await;
        assert_eq!(self.calls(), [r.upper_pid]);
        (store, control.socket)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.path().join("hold"));
        if let Ok(entries) = fs::read_dir(self.root()) {
            for d in entries.flatten() {
                let socket = d.path().join("tmux");
                if std::thread::panicking() && socket.exists() {
                    let _ = Command::new("tmux")
                        .args(["-N", "-S"])
                        .arg(socket)
                        .args(["kill-server"])
                        .output();
                }
            }
        }
    }
}
async fn until(f: impl Fn() -> bool) {
    timeout(Duration::from_secs(2), async {
        while !f() {
            sleep(Duration::from_millis(20)).await
        }
    })
    .await
    .unwrap()
}
async fn finished(store: &Store) {
    until(|| !store.dir().exists()).await;
    let output = Command::new("tmux")
        .args(["-N", "-S"])
        .arg(store.tmux())
        .arg("has-session")
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "private tmux server still running"
    );
}

fn frame(message: Control) -> Vec<u8> {
    Frame::Control { message }.encode().unwrap()
}
async fn expect(stream: &mut UnixStream, message: Control) {
    let mut line = vec![0; frame(message).len()];
    timeout(Duration::from_secs(2), stream.read_exact(&mut line))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(line, frame(message));
}
