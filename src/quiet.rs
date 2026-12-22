//! Keep stdin, the controlling tty and the foreground PID with Codex. Only
//! stdout needs a relay, and Codex requires it to remain a terminal.
use std::{
    env,
    fs::File,
    io::{self, Read, Write},
    os::fd::{AsFd, AsRawFd, FromRawFd},
    path::Path,
    process::Command,
    time::{Duration, Instant},
};
use tokio::{
    io::unix::AsyncFd,
    signal::unix::{SignalKind, signal},
};

fn size() -> io::Result<libc::winsize> {
    // SAFETY: the ioctl writes one winsize to the supplied buffer.
    unsafe {
        let mut ws = std::mem::zeroed();
        if libc::ioctl(1, libc::TIOCGWINSZ, &mut ws) < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(ws)
    }
}

pub fn output(socket: &Path) -> io::Result<File> {
    let mut ws = size()?;
    // SAFETY: openpty initializes two owned descriptors on success. Copy the
    // real tty settings before switching the output-only slave to raw mode.
    let (master, slave) = unsafe {
        let mut attrs = std::mem::zeroed();
        if libc::tcgetattr(1, &mut attrs) < 0 {
            return Err(io::Error::last_os_error());
        }
        libc::cfmakeraw(&mut attrs);
        let (mut m, mut s) = (-1, -1);
        if libc::openpty(&mut m, &mut s, std::ptr::null_mut(), &mut attrs, &mut ws) < 0 {
            return Err(io::Error::last_os_error());
        }
        (File::from_raw_fd(m), File::from_raw_fd(s))
    };
    // The relay must not keep its own slave open after Codex exits.
    for file in [&master, &slave] {
        // SAFETY: both descriptors are live and owned here.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    // exec preserves the foreground process. Its exit closes the slave,
    // so the relay exits on EOF without an extra parent waiting for Codex.
    let _relay = Command::new(env::current_exe()?)
        .arg("__quiet_stdout")
        .arg(socket)
        .stdin(master)
        .spawn()?;
    Ok(slave)
}

const LABEL: &str = "Initializing status line…";

// Match the label on the row above the hints. Codex may move straight to
// the next row instead of resetting colors after painting the last word.
struct Footer {
    draws: Vec<String>,
}

impl Footer {
    fn new(rows: u16) -> Self {
        let r = rows.saturating_sub(1);
        let mut draws = Vec::new();
        let delta = format!("Initializing\x1b[{r};16Hstatus\x1b[{r};23Hline…");
        for style in ["", "\x1b[39;49m"] {
            for start in [
                format!("\x1b[{r};1H{style}  "),
                format!("\x1b[{r};3H{style}"),
            ] {
                draws.push(format!("{start}{LABEL}"));
                draws.push(format!("{start}{delta}"));
            }
        }
        Self { draws }
    }

    // Return the safe prefix, retaining a possible partial draw across reads.
    fn filter(&self, bytes: &mut Vec<u8>) -> usize {
        let mut i = 0;
        while let Some(off) = bytes[i..].iter().position(|&b| b == 0x1b) {
            i += off;
            if let Some(draw) = self.draws.iter().find(|s| {
                bytes[i..].starts_with(s.as_bytes())
                    && matches!(bytes.get(i + s.len()), Some(b'\x1b' | b'\r' | b'\n'))
            }) {
                // Preserve cursor jumps, style and the following control sequence.
                let mut blank = draw.clone();
                for word in LABEL.split_whitespace() {
                    blank = blank.replace(word, &" ".repeat(word.chars().count()));
                }
                bytes.splice(i..i + draw.len(), blank.bytes());
                i += blank.len();
            } else if self
                .draws
                .iter()
                .any(|s| s.as_bytes().starts_with(&bytes[i..]))
            {
                return i;
            } else {
                i += 1;
            }
        }
        bytes.len()
    }
}

pub async fn relay() -> io::Result<()> {
    let mut resize = signal(SignalKind::window_change())?;
    let master = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let fd = master.as_raw_fd();
    // SAFETY: this process is the sole reader of the PTY master.
    if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: master owns its descriptor and is never replaced or closed
    // while registered with this runtime.
    let input = unsafe { AsyncFd::register(master)? };
    let mut out = io::stdout().lock();
    let mut buf = [0; 16384];
    let mut bytes = Vec::with_capacity(buf.len() + 128);
    let until = Instant::now() + Duration::from_secs(15);
    let mut ws = size()?;
    let mut footer = Footer::new(ws.ws_row);
    loop {
        let n = tokio::select! {
            _ = resize.recv() => {
                ws = size()?;
                // SAFETY: the live master receives one initialized winsize.
                unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &ws); }
                footer = Footer::new(ws.ws_row);
                continue;
            }
            _ = tokio::time::sleep(Duration::from_millis(20)), if !bytes.is_empty() => {
                out.write_all(&bytes)?;
                out.flush()?;
                bytes.clear();
                continue;
            }
            result = input.readable() => {
                match result?.try_io(|master| master.get_ref().read(&mut buf)) {
                    Err(_) => continue,
                    Ok(Err(e)) if e.raw_os_error() == Some(libc::EIO) => break,
                    Ok(result) => result?,
                }
            }
        };
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
        let ready = if Instant::now() < until {
            footer.filter(&mut bytes)
        } else {
            bytes.len()
        };
        out.write_all(&bytes[..ready])?;
        out.flush()?;
        bytes.drain(..ready);
    }
    out.write_all(&bytes)?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter_at_every_boundary(text: &str, expected: &str) {
        let footer = Footer::new(46);
        for split in 0..=text.len() {
            let mut bytes = Vec::new();
            let mut out = Vec::new();
            for chunk in [&text.as_bytes()[..split], &text.as_bytes()[split..]] {
                bytes.extend_from_slice(chunk);
                let n = footer.filter(&mut bytes);
                out.extend(bytes.drain(..n));
            }
            assert_eq!(out, expected.as_bytes(), "split at {split}");
        }
    }

    #[test]
    fn footer_can_jump_straight_to_shortcuts_without_resetting_color() {
        let hints = "\x1b[46;3H\x1b[1m←\x1b[46;9H\x1b[22magen\x1b[46;14Hts · ? for shortcuts";
        let delta = "\x1b[45;3HInitializing\x1b[45;16Hstatus\x1b[45;23Hline…";
        let blank = "\x1b[45;3H            \x1b[45;16H      \x1b[45;23H     ";
        for suffix in [hints, "\x1b[39m\x1b[49m\x1b[0m"] {
            filter_at_every_boundary(&format!("{delta}{suffix}"), &format!("{blank}{suffix}"));
        }
        let prose = format!("ordinary {LABEL}\x1b[11;3H{LABEL}\x1b[39m\x1b[45;3H{LABEL} more");
        filter_at_every_boundary(&prose, &prose);
    }

    #[test]
    fn full_draw_keeps_styles_and_cursor_position() {
        for prefix in [
            "\x1b[45;1H\x1b[39;49m  ",
            "\x1b[45;3H\x1b[39;49m",
            "\x1b[45;3H",
        ] {
            for suffix in ["\x1b[39m", "\x1b[46;3H? for shortcuts"] {
                filter_at_every_boundary(
                    &format!("{prefix}{LABEL}{suffix}"),
                    &format!("{prefix}{}{suffix}", " ".repeat(25)),
                );
            }
        }
    }
}
