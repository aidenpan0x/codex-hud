//! Test-only counting Codex substitute. Runs exclusively in a fixture directory.
use std::{
    env,
    fs::{OpenOptions, write},
    io::Write,
    os::unix::ffi::OsStrExt,
    path::Path,
    time::Duration,
};
fn main() -> std::io::Result<()> {
    let mut call = Vec::new();
    for arg in env::args_os().skip(1) {
        call.extend_from_slice(arg.as_bytes());
        call.push(0);
    }
    let pid = std::process::id();
    write(format!("argv-{pid}"), call)?;
    writeln!(
        OpenOptions::new().create(true).append(true).open("calls")?,
        "{pid}"
    )?;
    for _ in 0..1500 {
        if !Path::new("hold").exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if Path::new("exit42").exists() {
        std::process::exit(42)
    }
    Ok(())
}
