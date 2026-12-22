//! Routing and transparent execution for both CLI entry points.
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Error, ErrorKind, IsTerminal, Result, Write},
    os::unix::{
        fs::MetadataExt,
        process::{CommandExt, ExitStatusExt},
    },
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Entry {
    Auto,
    Explicit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Route {
    Direct,
    Hud,
    Sessions,
    Here,
    Attach,
    Reject,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Provider {
    Default,
    Legacy,
    Other,
    Unknown,
}

#[derive(Clone, Copy)]
pub struct Capabilities {
    /// Required private server features have been verified for this tmux.
    pub tmux: bool,
    /// Scoped provider selection and supervisor authorization are available.
    /// Multiple MCP connections may handshake.
    pub single_sender: bool,
}

#[derive(Clone)]
pub struct Invocation {
    pub entry: Entry,
    pub args: Vec<OsString>,
    pub cli: Option<PathBuf>,
    pub cwd: PathBuf,
    /// stdin, stdout, stderr
    pub tty: [bool; 3],
    pub size: (u16, u16),
    pub inside_tmux: bool,
    pub tmux_found: bool,
    pub provider: Provider,
    pub capabilities: Capabilities,
}

impl Provider {
    /// Read CODEX_HOME/config.toml. Delegate layered or uncertain configurations
    /// to Codex itself rather than guessing which provider would be effective.
    pub fn load(home: &Path, cwd: &Path) -> Self {
        for parent in cwd.ancestors() {
            let project = parent.join(".codex");
            if project != home && project.join("config.toml").try_exists().unwrap_or(true) {
                return Self::Unknown;
            }
        }
        let text = match fs::read_to_string(home.join("config.toml")) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Self::Default,
            Err(_) => return Self::Unknown,
        };
        let Ok(config) = text.parse::<toml::Table>() else {
            return Self::Unknown;
        };
        if config.contains_key("profile") {
            return Self::Unknown;
        }
        if let Some(servers) = config.get("mcp_servers") {
            let Some(servers) = servers.as_table() else {
                return Self::Unknown;
            };
            if let Some(hud) = servers.get("codex-hud") {
                // Only command and args are replaced by codex::hud_args.
                let Some(hud) = hud.as_table() else {
                    return Self::Unknown;
                };
                if hud.iter().any(|(key, value)| match key.as_str() {
                    "command" => value.as_str().is_none_or(str::is_empty),
                    "args" => value
                        .as_array()
                        .is_none_or(|args| args.iter().any(|item| !item.is_str())),
                    "enabled" => value.as_bool() != Some(true),
                    _ => true,
                }) {
                    return Self::Unknown;
                }
            }
        }
        let Some(tui) = config.get("tui") else {
            return Self::Default;
        };
        let Some(tui) = tui.as_table() else {
            return Self::Unknown;
        };
        let Some(provider) = tui.get("status_line_provider") else {
            return Self::Default;
        };
        let string = |key: &str| provider.get(key)?.as_str().filter(|s| !s.is_empty());
        match (string("server"), string("tool")) {
            (Some("codex-hud"), Some("statusline")) => Self::Legacy,
            (Some(_), Some(_)) => Self::Other,
            _ => Self::Unknown,
        }
    }
}

fn executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()) else {
        return false;
    };
    // SAFETY: name owns a NUL-terminated Unix path throughout the call.
    unsafe { libc::faccessat(libc::AT_FDCWD, name.as_ptr(), libc::X_OK, libc::AT_EACCESS) == 0 }
}

fn lookup(name: &str, cwd: &Path) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| cwd.join(dir).join(name))
        .find(|file| executable(file))
}

fn terminal_size() -> (u16, u16) {
    let mut size = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCGWINSZ writes one winsize to the supplied live buffer.
    if unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) } == 0 {
        (size.ws_col, size.ws_row)
    } else {
        (0, 0)
    }
}

pub(crate) fn codex_home(cwd: &Path) -> Option<PathBuf> {
    env::var_os("CODEX_HOME")
        .or_else(|| env::var_os("HOME").map(|h| Path::new(&h).join(".codex").into_os_string()))
        .filter(|h| !h.is_empty())
        .map(|h| cwd.join(h))
}

impl Invocation {
    /// Pass only the original Codex arguments (excluding `argv[0]`).
    pub fn current(entry: Entry, args: Vec<OsString>, capabilities: Capabilities) -> Result<Self> {
        let cwd = env::current_dir()?;
        Ok(Self {
            entry,
            args,
            cli: lookup("codex", &cwd),
            tty: [
                io::stdin().is_terminal(),
                io::stdout().is_terminal(),
                io::stderr().is_terminal(),
            ],
            size: terminal_size(),
            inside_tmux: env::var_os("TMUX").is_some() || env::var_os("TMUX_PANE").is_some(),
            tmux_found: lookup("tmux", &cwd).is_some(),
            provider: codex_home(&cwd).map_or(Provider::Unknown, |h| Provider::load(&h, &cwd)),
            cwd,
            capabilities,
        })
    }

    fn real_cli(&self) -> Result<&Path> {
        let cli = self
            .cli
            .as_deref()
            .filter(|path| path.is_absolute() && executable(path))
            .ok_or_else(|| Error::new(ErrorKind::NotFound, "Codex CLI unavailable"))?;
        let wrapper = env::current_exe()?.metadata()?;
        let target = cli.metadata()?;
        if (wrapper.dev(), wrapper.ino()) == (target.dev(), target.ino()) {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "recursive Codex wrapper",
            ));
        }
        Ok(cli)
    }
}

// Recognize only known interactive shapes. In particular, never try to interpret
// opaque -c values, profiles, or unknown options before forwarding them.
fn interactive(i: &Invocation) -> bool {
    if i.tty != [true; 3] || i.inside_tmux {
        return false;
    }
    let mut args = i.args.iter();
    let mut history = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("resume" | "fork") if !history => history = true,
            Some("--last" | "--all") if history => (),
            Some("-m" | "--model") if i.entry == Entry::Explicit => {
                if !args
                    .next()
                    .is_some_and(|v| !v.is_empty() && !v.as_encoded_bytes().starts_with(b"-"))
                {
                    return false;
                }
            }
            Some(arg)
                if i.entry == Entry::Explicit
                    && arg.strip_prefix("--model=").is_some_and(|v| !v.is_empty()) => {}
            Some("--no-alt-screen") if i.entry == Entry::Explicit => (),
            _ => return false,
        }
    }
    true
}

fn candidate(i: &Invocation) -> bool {
    interactive(i)
        && match i.provider {
            Provider::Unknown => false,
            Provider::Other => i.entry == Entry::Explicit,
            Provider::Legacy | Provider::Default => true,
        }
}

fn management(i: &Invocation) -> Option<Route> {
    if i.entry == Entry::Explicit {
        match i.args.as_slice() {
            [name] if name == "here" => return Some(Route::Here),
            [name, ..] if name == "here" => return Some(Route::Reject),
            [name] if name == "sessions" => return Some(Route::Sessions),
            [name, id] if name == "attach" && !id.is_empty() => return Some(Route::Attach),
            [name, ..] if name == "sessions" || name == "attach" => return Some(Route::Reject),
            _ => (),
        }
    }
    None
}

pub fn route(i: &Invocation) -> Route {
    if let Some(action) = management(i) {
        return action;
    }
    if i.real_cli().is_err() {
        return Route::Reject;
    }
    if !candidate(i)
        || i.size.1 < 16
        || !i.tmux_found
        || !i.capabilities.tmux
        || !i.capabilities.single_sender
    {
        return Route::Direct;
    }
    Route::Hud
}

fn direct_command(i: &Invocation) -> Result<Command> {
    if management(i).is_some() {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "HUD management command",
        ));
    }
    let cli = i.real_cli()?;
    if !i.tmux_found && candidate(i) {
        let _ = writeln!(
            io::stderr(),
            "Codex HUD requires tmux. Install with brew install tmux"
        );
    }
    let mut cmd = Command::new(cli);
    cmd.args(&i.args).current_dir(&i.cwd);
    Ok(cmd)
}

/// Replace the standalone launcher so PID-targeted signals reach Codex.
pub fn exec_direct(i: &Invocation) -> Result<i32> {
    Err(direct_command(i)?.exec())
}

/// Embedded callers must retain their own process.
pub fn direct(i: &Invocation) -> Result<i32> {
    let status = direct_command(i)?.status()?;
    Ok(status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
}
