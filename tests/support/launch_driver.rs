//! Test-only role dispatcher. No user configuration, account, or real CLI.
use codex_hud_rs::{
    launch::wait_and_exec,
    metrics::Settings,
    panel::run_panel,
    supervisor::serve,
    wire::{Control, Frame},
};
use std::{
    env,
    io::{BufRead, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::net::UnixStream;

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let mut args = env::args_os().skip(1);
    let role = args.next().unwrap();
    let socket = PathBuf::from(args.next().unwrap());
    match role.to_str().unwrap() {
        "__supervise" if Path::new("stall").exists() => {
            std::thread::sleep(Duration::from_secs(4));
            Ok(())
        }
        "__supervise"
            if Path::new("late-reply").exists() || Path::new("partial-reply").exists() =>
        {
            use codex_hud_rs::store::{Record, State, Store};
            use std::os::fd::AsFd;
            let dir = socket.parent().unwrap();
            let id = dir.file_name().unwrap().to_str().unwrap();
            let store = Store::open(dir.parent().unwrap(), id)?;
            let owner = store.claim()?;
            let _server = tokio::net::UnixListener::bind(store.tmux())?;
            let mut stream = std::io::stdin().lock();
            stream.read_until(b'\n', &mut vec![])?;
            let mut peer = std::fs::File::from(stream.as_fd().try_clone_to_owned()?);
            peer.write_all(
                &Frame::Control {
                    message: Control::Prepared,
                }
                .encode()?,
            )?;
            stream.read_until(b'\n', &mut vec![])?;
            owner.save(&Record {
                id: id.into(),
                tmux: store.tmux(),
                session: "$0".into(),
                window: "@0".into(),
                upper: "%0".into(),
                upper_pid: 1,
                panel: None,
                state: State::Released,
            })?;
            let release = Frame::Control {
                message: Control::Released,
            }
            .encode()?;
            let split = if Path::new("partial-reply").exists() {
                release.len() / 2
            } else {
                0
            };
            peer.write_all(&release[..split])?;
            std::thread::sleep(Duration::from_millis(1200));
            stream.read_until(b'\n', &mut vec![])?;
            owner.save_result(42)?;
            peer.write_all(
                &[
                    &release[split..],
                    &Frame::Control {
                        message: Control::End(42),
                    }
                    .encode()?,
                ]
                .concat(),
            )?;
            let mut receipt = vec![];
            stream.read_until(b'\n', &mut receipt)?;
            std::fs::write("receipt", receipt)
        }
        "__supervise" if Path::new("lose").exists() => {
            let mut stream = std::io::stdin().lock();
            stream.read_until(b'\n', &mut vec![])?;
            // A peer which closes immediately after receiving the first request.
            use std::os::fd::AsFd;
            let mut peer = std::fs::File::from(stream.as_fd().try_clone_to_owned()?);
            peer.write_all(
                &Frame::Control {
                    message: Control::Prepared,
                }
                .encode()?,
            )?;
            let mut request = vec![];
            stream.read_until(b'\n', &mut request)?;
            std::fs::write("request", request)
        }
        "__supervise" => {
            std::fs::write("supervisor-pid", std::process::id().to_string())?;
            // Protocol fixtures release the upper before simulating clients.
            serve(
                &socket,
                Settings {
                    keep_alive: true,
                    ..Settings::default()
                },
            )
            .await
        }
        "__wait" => {
            if Path::new("late-upper").exists() {
                std::fs::write("waiting-pid", std::process::id().to_string())?;
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            wait_and_exec(&socket)
        }
        "__recover" => {
            if std::fs::rename("kill-first", "failed-election").is_ok() {
                // Lose a claimed election before any response reaches the caller.
                let dir = socket.parent().unwrap();
                let store = codex_hud_rs::store::Store::open(
                    dir.parent().unwrap(),
                    dir.file_name().unwrap().to_str().unwrap(),
                )?;
                let _owner = store.claim()?;
                unsafe {
                    libc::raise(libc::SIGKILL);
                }
            }
            // Record completed takeovers, excluding unsuccessful lock contenders.
            codex_hud_rs::supervisor::replace(&socket).await?;
            std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open("replacements")?
                .write_all(b"1")
        }
        "__panel" => {
            let s = UnixStream::connect(&socket).await?;
            if Path::new("late-ready").exists() {
                tokio::time::sleep(Duration::from_millis(1200)).await;
            }
            if Path::new("slow").exists() {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            run_panel(s, socket.with_file_name("data"), Settings::default()).await
        }
        "start" => {
            use codex_hud_rs::{
                entry::{Capabilities, Entry, Invocation, Provider},
                launch::{Launch, start_with},
                session,
                store::Store,
            };
            let helper = env::current_exe()?;
            let launch = start_with(
                Invocation {
                    entry: Entry::Explicit,
                    args: vec![],
                    cli: Some(helper.with_file_name("fake_codex")),
                    cwd: env::current_dir()?,
                    tty: [true; 3],
                    size: (100, 30),
                    inside_tmux: false,
                    tmux_found: true,
                    provider: Provider::Default,
                    capabilities: Capabilities {
                        tmux: true,
                        single_sender: true,
                    },
                },
                &socket,
                &helper,
            )
            .await?;
            let Launch::Released { id, control } = launch else {
                panic!()
            };
            std::process::exit(session::join(&Store::open(&socket, &id)?, control).await?)
        }
        "attach" => {
            let id = args.next().unwrap();
            std::process::exit(
                codex_hud_rs::session::attach_with(&socket, id.to_str().unwrap()).await?,
            )
        }
        _ => panic!(),
    }
}
