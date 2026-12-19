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
        "__supervise" => serve(&socket, Settings::default()).await,
        "__wait" => {
            if Path::new("late-upper").exists() {
                std::fs::write("waiting-pid", std::process::id().to_string())?;
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            wait_and_exec(&socket)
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
        _ => panic!(),
    }
}
