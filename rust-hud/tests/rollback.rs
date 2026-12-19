//! macOS rehearsal. The only simulated program is the upper-pane Codex CLI.
use anyhow::{Result, ensure};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::{
    env, fs,
    io::{self, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

const CLI: &str = r#"#!/bin/zsh -f
case "$*" in
  *server.mjs*--panel*) role=node ;;
  *codex-hud-rs*provider*) role=rust ;;
  *) exit 2 ;;
esac
echo $$ >> "$HOME/$role.calls"
while read -rt 30 key; do
    echo $$ > "$HOME/$role.$key"
    [[ $key == done ]] && exit 42
done
"#;

fn wait(mut check: impl FnMut() -> bool, label: &str) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < Duration::from_secs(10), "{label}");
        thread::sleep(Duration::from_millis(40));
    }
}

struct Install(tempfile::TempDir);

impl Install {
    fn shell(&self, cmd: &str) -> Result<Terminal> {
        let h = self.0.path();
        let pty = native_pty_system().openpty(PtySize {
            rows: 62,
            cols: 204,
            ..Default::default()
        })?;
        let mut command = CommandBuilder::new("/bin/zsh");
        command.args(["-dic", cmd]);
        command.env_clear();
        command.cwd(h);
        for key in ["HOME", "ZDOTDIR", "TMPDIR"] {
            command.env(key, h);
        }
        command.env("TERM", "xterm-256color");
        command.env("LANG", "en_US.UTF-8");
        command.env(
            "PATH",
            format!("{}/.local/bin:{}", h.display(), env::var("PATH")?),
        );
        command.env("CODEX_HOME", h.join(".codex"));
        command.env("CODEX_HUD_CONFIG", h.join("local.json"));
        command.env("CODEX_HUD_RUNTIME_DIR", h.join("run"));
        command.env(
            "NODE_INIT",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../codex/hud.zsh"),
        );
        let child = pty.slave.spawn_command(command)?;
        let mut reader = pty.master.try_clone_reader()?;
        thread::spawn(move || {
            let _ = io::copy(&mut reader, &mut io::sink());
        });
        Ok(Terminal {
            child,
            input: pty.master.take_writer()?,
        })
    }

    fn sessions(&self) -> Result<String> {
        let h = self.0.path();
        let output = Command::new(h.join("trial/codex-hud-rs"))
            .arg("sessions")
            .env_clear()
            .current_dir(h)
            .env("HOME", h)
            .env("CODEX_HOME", h.join(".codex"))
            .env("PATH", env::var("PATH")?)
            .env("CODEX_HUD_RUNTIME_DIR", h.join("run"))
            .output()?;
        ensure!(output.status.success());
        Ok(String::from_utf8(output.stdout)?)
    }
}

impl Drop for Install {
    fn drop(&mut self) {
        if let Ok(entries) = self.0.path().join("run").read_dir() {
            for entry in entries.flatten() {
                let _ = Command::new("tmux")
                    .arg("-S")
                    .arg(entry.path().join("tmux"))
                    .arg("kill-server")
                    .output();
            }
        }
    }
}

struct Terminal {
    child: Box<dyn portable_pty::Child + Send + Sync>,
    input: Box<dyn Write + Send>,
}

impl Terminal {
    fn finish(mut self) -> Result<u32> {
        wait(|| self.child.try_wait().unwrap().is_some(), "launcher exit");
        Ok(self.child.wait()?.exit_code())
    }

    fn probe(&mut self, home: &Path, role: &str, key: &str) -> Result<String> {
        let ack = home.join(format!("{role}.{key}"));
        writeln!(self.input, "{key}")?;
        wait(
            || fs::read_to_string(&ack).is_ok_and(|s| !s.is_empty()),
            "upper input",
        );
        Ok(fs::read_to_string(ack)?)
    }
}

#[test]
#[ignore = "macOS interactive zsh, private tmux and Node"]
fn rollback_preserves_live_session() -> Result<()> {
    let install = Install(tempfile::tempdir_in("/private/tmp")?);
    let h = install.0.path();
    for name in [".local", ".local/bin", ".codex", "trial", "backup"] {
        fs::create_dir(h.join(name))?;
    }
    fs::write(h.join(".local/bin/codex"), CLI)?;
    fs::set_permissions(
        h.join(".local/bin/codex"),
        fs::Permissions::from_mode(0o700),
    )?;
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"));
    let binary = h.join("trial/codex-hud-rs");
    fs::copy(env!("CARGO_BIN_EXE_codex-hud-rs"), &binary)?;
    fs::copy(repo.join("integration/hud.zsh"), h.join("trial/hud.zsh"))?;
    symlink(&binary, h.join(".local/bin/codex-hud-rs"))?;
    let link = h.join(".local/bin/codex-hud");
    symlink(repo.join("../codex/codex-hud.mjs"), &link)?;
    let wrapper = h.join("hud.zsh");
    fs::write(&wrapper, "source \"$NODE_INIT\"\n")?;
    fs::write(h.join(".zshrc"), "source \"$HOME/hud.zsh\"\n")?;
    fs::write(h.join(".codex/config.toml"), "# personal\n")?;
    fs::write(
        h.join("local.json"),
        "{\"display\":{\"showUsage\":false}}\n",
    )?;
    let original = fs::read_link(&link)?;
    let configs = || {
        [".zshrc", "hud.zsh", ".codex/config.toml", "local.json"]
            .map(|s| fs::read(h.join(s)).unwrap())
    };
    let before = configs();
    let mut node = install.shell("codex")?;
    wait(|| h.join("node.calls").exists(), "original Node wrapper");
    let node_pid = node.probe(h, "node", "before")?;

    symlink(fs::read_link(&link)?, h.join("backup/link"))?;
    fs::copy(&wrapper, h.join("backup/wrapper"))?;
    symlink(&binary, h.join(".local/bin/new"))?;
    fs::rename(h.join(".local/bin/new"), &link)?;
    fs::write(&wrapper, "source \"$HOME/trial/hud.zsh\"\n")?;
    let mut trial = install.shell("codex")?;
    wait(
        || h.join("rust.calls").exists() && install.sessions().unwrap().contains("使用中"),
        "trial",
    );
    let pid = trial.probe(h, "rust", "before")?;
    let id = install.sessions()?.split_once(' ').unwrap().0.to_owned();
    trial.input.write_all(b"\x02d")?;
    assert_eq!(trial.finish()?, 0);
    assert_eq!(install.sessions()?, format!("{id} 可接回\n"));

    symlink(
        fs::read_link(h.join("backup/link"))?,
        h.join(".local/bin/new"),
    )?;
    fs::rename(h.join(".local/bin/new"), &link)?;
    fs::copy(h.join("backup/wrapper"), &wrapper)?;
    assert_eq!(fs::read_link(&link)?, original);
    assert_eq!(configs(), before);
    assert_eq!(node.probe(h, "node", "done")?, node_pid);
    assert_eq!(node.finish()?, 0);
    let mut restored = install.shell("codex")?;
    wait(
        || {
            fs::read_to_string(h.join("node.calls"))
                .unwrap()
                .lines()
                .count()
                == 2
        },
        "restored Node wrapper",
    );
    assert_ne!(restored.probe(h, "node", "restored")?, node_pid);
    restored.input.write_all(b"done\n")?;
    assert_eq!(restored.finish()?, 0);
    let mut attached = install.shell(&format!("$HOME/trial/codex-hud-rs attach {id}"))?;
    wait(
        || install.sessions().unwrap() == format!("{id} 使用中\n"),
        "reattached",
    );
    assert_eq!(attached.probe(h, "rust", "done")?, pid);
    assert_eq!(attached.finish()?, 42);
    assert_eq!(fs::read_to_string(h.join("rust.calls"))?, pid);
    wait(
        || h.join("run").read_dir().unwrap().next().is_none(),
        "session cleanup",
    );
    Ok(())
}
