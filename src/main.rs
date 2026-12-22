use codex_hud_rs::{
    entry::{self, Capabilities, Entry, Invocation, Route},
    launch::{self, Launch},
    metrics::Settings,
    panel, provider,
    session::{self, Status},
    store::{Store, runtime_root},
    supervisor,
};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{ErrorKind, Result},
    path::{Path, PathBuf},
};
use tokio::net::UnixStream;

mod quiet;

fn absolute(key: &str) -> Result<Option<PathBuf>> {
    match env::var_os(key).map(PathBuf::from) {
        Some(p) if !p.is_absolute() => Err(ErrorKind::InvalidInput.into()),
        value => Ok(value),
    }
}

fn settings() -> Result<Settings> {
    let path = match absolute("CODEX_HUD_CONFIG")? {
        Some(p) => p,
        None => {
            let installed = env::current_exe()?.canonicalize()?.with_file_name("codex");
            if !installed.is_dir() {
                return Ok(Settings::default());
            }
            installed.join("local.json")
        }
    };
    Settings::load(&path)
}

// MCP need not inherit launcher environment. Each role, including a newly
// created panel after collapse, uses the supervisor's typed startup settings.
fn frozen(socket: &Path) -> Result<(Settings, PathBuf)> {
    let data = fs::read(socket.with_file_name("settings.json"))?;
    Ok(serde_json::from_slice(&data)?)
}

// A detached server can start even when its first client cannot attach.
// Check the caller's terminfo before release. Never emit a clear sequence.
async fn terminal_supported() -> bool {
    use std::{process::Stdio, time::Duration};
    let mut check = tokio::process::Command::new("/usr/bin/tput");
    check
        .arg("clear")
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    matches!(tokio::time::timeout(Duration::from_millis(250),check.status()).await,Ok(Ok(exit)) if exit.success())
}

fn retry(id: &str, reason: &str) -> Result<i32> {
    eprintln!("Codex HUD {reason}. Try: codex-hud-rs attach {id}");
    Ok(125)
}

async fn run(mut args: Vec<OsString>) -> Result<i32> {
    let entry = if args.first().is_some_and(|a| a == "--auto") {
        args.remove(0);
        Entry::Auto
    } else {
        if let [name, path] = args.as_slice() {
            let socket = Path::new(path);
            match name.to_str() {
                Some("__supervise") => {
                    return supervisor::serve(socket, settings()?).await.map(|_| 0);
                }
                Some("__recover") => return supervisor::replace(socket).await.map(|_| 0),
                Some("__quiet_stdout") => return quiet::relay().await.map(|_| 0),
                Some("__wait") => {
                    return launch::wait_and_exec_with(socket, |cmd| {
                        if frozen(socket).is_ok_and(|(cfg, _)| !cfg.display.show_native_fallback) {
                            // Hide the built-in metrics until the MCP provider takes over.
                            cmd.args(["-c", "tui.status_line=[]"]);
                            if let Ok(output) = quiet::output(socket) {
                                cmd.stdout(output);
                            }
                        }
                    })
                    .map(|_| 0);
                }
                Some("__panel") => {
                    let control = UnixStream::connect(socket).await?;
                    let cfg = frozen(socket)?.0;
                    panel::run_panel(control, socket.with_file_name("data"), cfg).await?;
                    return Ok(0);
                }
                Some("provider") => {
                    let control = UnixStream::connect(socket.with_file_name("control")).await?;
                    let (settings, home) = frozen(socket)?;
                    provider::run_provider(control, socket.to_owned(), settings, home).await?;
                    return Ok(0);
                }
                _ => (),
            }
        }
        Entry::Explicit
    };
    // The exact tmux commands are exercised on the private server in prepare,
    // before release. The scoped command routes every reader to SenderGrant.
    // Neither capability requires launching another Codex process.
    let invocation = Invocation::current(
        entry,
        args,
        Capabilities {
            tmux: env::var("TERM").is_ok_and(|term| !term.is_empty() && term != "dumb"),
            single_sender: env::current_exe()?.to_str().is_some(),
        },
    )?;
    let route = entry::route(&invocation);
    if route == Route::Direct || (route == Route::Hud && !terminal_supported().await) {
        return entry::exec_direct(&invocation);
    }
    let root = absolute("CODEX_HUD_RUNTIME_DIR")?.unwrap_or_else(runtime_root);
    let auto = route == Route::Hud
        && entry == Entry::Auto
        && invocation.args.is_empty()
        && settings().is_ok_and(|cfg| cfg.auto_attach);
    let guard = if route == Route::Here || auto {
        if route == Route::Here
            && (invocation.tty != [true; 3]
                || invocation.inside_tmux
                || invocation.size.1 < 16
                || !terminal_supported().await)
        {
            return Err(ErrorKind::InvalidInput.into());
        }
        match session::select_project(&root, auto).await? {
            session::ProjectAction::Done(code) => return Ok(code),
            session::ProjectAction::Launch(lock) => lock,
        }
    } else {
        None
    };
    match route {
        Route::Sessions => {
            for item in session::list(&root)? {
                let status = match item.status {
                    Status::Available => "可接回",
                    Status::Busy => "使用中",
                    Status::Unmanaged => "需恢复管理",
                    Status::Expired => "已失效",
                };
                println!("{} {status}", item.id);
            }
            Ok(0)
        }
        Route::Here => unreachable!(),
        Route::Attach => {
            let id = invocation.args[1].to_str().ok_or(ErrorKind::InvalidInput)?;
            session::attach_with(&root, id).await
        }
        Route::Hud => {
            let launched = launch::start_cli(invocation, &root).await?;
            drop(guard);
            match launched {
                Launch::Direct(code) => Ok(code),
                Launch::Unknown { id } => retry(&id, "launch unconfirmed"),
                Launch::Released { id, control } => {
                    let Ok(store) = Store::open(&root, &id) else {
                        return retry(&id, "session unavailable");
                    };
                    match session::join(&store, control).await {
                        Ok(code) => Ok(code),
                        Err(_) => retry(&id, "attach failed"),
                    }
                }
            }
        }
        Route::Reject => Err(ErrorKind::InvalidInput.into()),
        Route::Direct => unreachable!(),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let code = run(env::args_os().skip(1).collect())
        .await
        .unwrap_or_else(|err| {
            eprintln!("Codex HUD failed ({:?})", err.kind());
            125
        });
    std::process::exit(code)
}
