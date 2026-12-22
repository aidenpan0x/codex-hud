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

// Codex 0.179 paints a full row or just the changed words above the hints.
// Match only those exact cursor positions and style changes.
struct Footer {
    draws: [String; 3],
    blank: String,
}

impl Footer {
    fn new(rows: u16) -> Self {
        let r = rows.saturating_sub(1);
        let full = format!("\x1b[{r};1H\x1b[39;49m  {LABEL}\x1b[39m");
        let delta = format!("\x1b[{r};3HInitializing\x1b[{r};16Hstatus\x1b[{r};23Hline…\x1b[39m");
        let styled = format!("\x1b[{r};3H\x1b[39;49m{LABEL}\x1b[39m");
        Self {
            blank: full.replace(LABEL, &" ".repeat(LABEL.chars().count())),
            draws: [full, delta, styled],
        }
    }

    // Return the safe prefix, retaining a possible partial draw across reads.
    fn filter(&self, bytes: &mut Vec<u8>) -> usize {
        let mut i = 0;
        while let Some(off) = bytes[i..].iter().position(|&b| b == 0x1b) {
            i += off;
            if let Some(draw) = self
                .draws
                .iter()
                .find(|s| bytes[i..].starts_with(s.as_bytes()))
            {
                bytes.splice(i..i + draw.len(), self.blank.bytes());
                i += self.blank.len();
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

    #[test]
    fn only_the_styled_footer_is_hidden_across_every_read_boundary() {
        let footer = Footer::new(38);
        let prose = format!("ordinary {LABEL} {}", Footer::new(12).draws[0]);
        let text = format!("{prose} {} done", footer.draws.join(" "));
        let expected = format!("{prose} {0} {0} {0} done", footer.blank);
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
}
