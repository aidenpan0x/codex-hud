use codex_hud_rs::entry::{Capabilities, Entry, Invocation, Provider, Route, direct, route};
use std::{
    env,
    ffi::OsString,
    fs,
    io::Write,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{PermissionsExt, symlink},
    },
    path::Path,
    process::{self, Command, Stdio},
};

const READY: Capabilities = Capabilities {
    tmux: true,
    single_sender: true,
};

fn interactive(entry: Entry, args: &[&str]) -> Invocation {
    Invocation {
        entry,
        args: args.iter().map(OsString::from).collect(),
        cli: Some("/bin/sh".into()),
        cwd: env::current_dir().unwrap(),
        tty: [true; 3],
        size: (80, 16),
        inside_tmux: false,
        tmux_found: true,
        provider: Provider::Default,
        capabilities: READY,
    }
}

#[test]
fn route_matrix_and_opaque_args() {
    use Entry::*;
    use Route::*;
    let cases: &[(Entry, &[&str], Route)] = &[
        (Auto, &[], Hud),
        (Auto, &["resume", "--last"], Hud),
        (Auto, &["fork"], Hud),
        (Auto, &["-m", "gpt"], Direct),
        (Auto, &["here"], Direct),
        (Auto, &["sessions"], Direct),
        (Auto, &["attach", "id"], Direct),
        (Explicit, &["--model", "gpt"], Hud),
        (Explicit, &["-m", "gpt", "resume", "--last"], Hud),
        (Explicit, &["--model=gpt", "exec"], Direct),
        (Explicit, &["exec", "resume"], Direct),
        (Auto, &["exec"], Direct),
        (Explicit, &["review"], Direct),
        (Explicit, &["--help"], Direct),
        (Explicit, &["--no-daemon"], Direct),
        (Explicit, &["resume", "--version"], Direct),
        (Explicit, &["-c", "tui.status_line_provider=false"], Direct),
        (
            Explicit,
            &["--config=tui.status_line_provider.server='other'"],
            Direct,
        ),
        (
            Auto,
            &["resume", "-cmcp_servers.codex-hud.enabled=false"],
            Direct,
        ),
        (Explicit, &["--config", "unknown=true"], Direct),
        (Explicit, &["--profile", "other"], Direct),
        (Explicit, &["--unknown"], Direct),
    ];
    for &(entry, args, want) in cases {
        assert_eq!(route(&interactive(entry, args)), want, "{entry:?} {args:?}");
    }
    let base = interactive(Auto, &[]);
    for tty in [
        [false, true, true],
        [true, false, true],
        [true, true, false],
    ] {
        let piped = Invocation {
            tty,
            ..base.clone()
        };
        assert_eq!(route(&piped), Route::Direct);
    }
    let other_auto = Invocation {
        provider: Provider::Other,
        ..base.clone()
    };
    let other_explicit = Invocation {
        entry: Explicit,
        ..other_auto.clone()
    };
    assert_eq!(route(&other_auto), Route::Direct);
    assert_eq!(route(&other_explicit), Route::Hud);
    assert_eq!(
        route(&Invocation {
            provider: Provider::Legacy,
            ..base.clone()
        }),
        Hud
    );
    for i in [
        Invocation {
            size: (80, 15),
            ..base.clone()
        },
        Invocation {
            inside_tmux: true,
            ..base.clone()
        },
        Invocation {
            tmux_found: false,
            ..base.clone()
        },
        Invocation {
            provider: Provider::Unknown,
            ..other_explicit
        },
        Invocation {
            capabilities: Capabilities {
                tmux: false,
                ..READY
            },
            ..base.clone()
        },
        Invocation {
            capabilities: Capabilities {
                single_sender: false,
                ..READY
            },
            ..base.clone()
        },
    ] {
        assert_eq!(route(&i), Direct);
    }
    let dir = tempfile::tempdir().unwrap();
    let alias = dir.path().join("codex");
    symlink(env::current_exe().unwrap(), &alias).unwrap();
    for cli in [None, Some(dir.path().join("absent")), Some(alias)] {
        let rejected = Invocation {
            cli,
            tty: [false; 3],
            ..base.clone()
        };
        assert_eq!(route(&rejected), Reject);
        assert!(direct(&rejected).is_err());
    }
}

#[test]
fn explicit_management_precedes_cli_and_never_falls_through() {
    use Route::*;
    let cases: &[(&[&str], Route)] = &[
        (&["here"], Here),
        (&["here", "extra"], Reject),
        (&["sessions"], Sessions),
        (&["attach", "id"], Attach),
        (&["sessions", "extra"], Reject),
        (&["attach"], Reject),
        (&["attach", ""], Reject),
        (&["attach", "a", "b"], Reject),
    ];
    for &(args, want) in cases {
        let mut i = interactive(Entry::Explicit, args);
        assert_eq!(route(&i), want);
        i.cli = Some("/usr/bin/true".into());
        assert!(direct(&i).is_err());
        i.cli = None;
        assert_eq!(route(&i), want);
    }
}

#[test]
fn saved_provider_selection() {
    use Provider::*;
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    assert_eq!(Provider::load(dir.path(), dir.path()), Default);
    for (saved, want) in [
        ("[tui]", Default),
        (
            "[tui]\nstatus_line_provider={server='codex-hud',tool='statusline'}",
            Legacy,
        ),
        (
            "[tui.status_line_provider]\nserver='other'\ntool='statusline'",
            Other,
        ),
        ("[tui]\nstatus_line_provider=false", Unknown),
        ("[mcp_servers.codex-hud]\nenabled=false", Unknown),
        ("profile='other'", Unknown),
        ("[mcp_servers.codex-hud]\nargs=42", Unknown),
        ("[malformed", Unknown),
    ] {
        fs::write(&config, saved).unwrap();
        assert_eq!(Provider::load(dir.path(), dir.path()), want, "{saved}");
        assert_eq!(fs::read_to_string(&config).unwrap(), saved);
    }
    fs::write(config, "").unwrap();
    fs::create_dir(dir.path().join(".codex")).unwrap();
    fs::write(dir.path().join(".codex/config.toml"), "[tui]").unwrap();
    assert_eq!(Provider::load(dir.path(), dir.path()), Unknown);
}

fn opaque_args() -> Vec<OsString> {
    vec![
        "exec".into(),
        "a b".into(),
        "'\"".into(),
        "c\nd".into(),
        OsString::from_vec(vec![0xff]),
        "".into(),
    ]
}

// Re-enter the test executable to isolate real inherited streams and environment.
fn worker(mode: &str) {
    let mut i = Invocation::current(Entry::Explicit, opaque_args(), READY).unwrap();
    assert_eq!(i.tty, [false; 3]);
    assert_eq!(i.provider, Provider::Other);
    assert!(!i.tmux_found && !i.inside_tmux);
    assert_eq!(route(&i), Route::Direct);
    i.cwd = i.cwd.join("work dir");
    if mode != "pipe" {
        i.tty = [true; 3];
        i.size = (80, 16);
        if mode == "missing" {
            i.args = vec!["resume".into(), "--last".into()];
        }
    }
    print!("\0");
    std::io::stdout().flush().unwrap();
    process::exit(direct(&i).unwrap());
}

#[test]
fn direct_cli_replaces_launcher_for_pid_targeted_signals() {
    let dir = tempfile::tempdir().unwrap();
    let cli = dir.path().join("codex");
    fs::write(&cli, "#!/bin/sh\necho $$\n").unwrap();
    fs::set_permissions(cli, fs::Permissions::from_mode(0o700)).unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_codex-hud-rs"))
        .args(["exec", "demo"])
        .env_clear()
        .env("PATH", dir.path())
        .env("HOME", dir.path())
        .current_dir(dir.path())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        pid.to_string()
    );
}

#[test]
fn direct_preserves_opaque_args_cwd_streams_and_exit() {
    if let Ok(mode) = env::var("HUD_TEST_WORKER") {
        worker(&mode);
    }
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let cwd = home.join("work dir");
    fs::create_dir(&cwd).unwrap();
    fs::write(
        home.join("config.toml"),
        "[tui.status_line_provider]\nserver='other'\ntool='statusline'",
    )
    .unwrap();
    let cli = home.join("codex");
    fs::write(
        &cli,
        r#"#!/bin/sh
printf '%s\0' "$PWD" "$@"
/bin/cat
exit 42
"#,
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    for mode in ["pipe", "exec", "missing"] {
        let mut child = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "direct_preserves_opaque_args_cwd_streams_and_exit",
                "--nocapture",
            ])
            .env_clear()
            .env("HUD_TEST_WORKER", mode)
            .env("HOME", &home)
            .env("CODEX_HOME", &home)
            .env("PATH", &home)
            .current_dir(&home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(b"stdin").unwrap();
        let captured = child.wait_with_output().unwrap();
        assert_eq!(captured.status.code(), Some(42), "{captured:?}");
        let mut fields = captured.stdout.split(|b| *b == 0);
        fields.next(); // test harness banner
        assert_eq!(
            Path::new(std::ffi::OsStr::from_bytes(fields.next().unwrap())),
            cwd
        );
        let mut argv: Vec<_> = fields.map(|b| OsString::from_vec(b.to_vec())).collect();
        assert_eq!(argv.pop().unwrap(), "stdin");
        if mode == "missing" {
            assert_eq!(argv, ["resume", "--last"]);
            let hint = String::from_utf8(captured.stderr).unwrap();
            assert_eq!(hint.matches("brew install tmux").count(), 1);
        } else {
            assert_eq!(argv, opaque_args());
            assert!(captured.stderr.is_empty());
        }
    }
}

#[test]
fn path_skips_programs_only_executable_by_others() {
    if env::var_os("HUD_PATH_WORKER").is_some() {
        let i = Invocation::current(Entry::Auto, vec![], READY).unwrap();
        let usable = i.cwd.join("usable");
        assert_eq!(
            (i.cli.as_ref(), i.tmux_found),
            (Some(&usable.join("codex")), false)
        );
        assert_eq!(direct(&i).unwrap(), 42);
        symlink(usable.join("codex"), usable.join("tmux")).unwrap();
        assert!(
            Invocation::current(Entry::Auto, vec![], READY)
                .unwrap()
                .tmux_found
        );
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let denied = root.path().join("denied");
    let usable = root.path().join("usable");
    fs::create_dir(&denied).unwrap();
    fs::create_dir(&usable).unwrap();
    for (program, mode) in [
        (denied.join("codex"), 0o601),
        (denied.join("tmux"), 0o601),
        (usable.join("codex"), 0o700),
    ] {
        fs::write(&program, "#!/bin/sh\nexit 42\n").unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(mode)).unwrap();
    }
    // A privileged test runner may still be allowed to execute a 0601 file.
    if Command::new(denied.join("codex")).status().is_ok() {
        return;
    }
    let observed = Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            "path_skips_programs_only_executable_by_others",
            "--nocapture",
        ])
        .current_dir(root.path())
        .env_clear()
        .env("HUD_PATH_WORKER", "1")
        .env("HOME", root.path())
        .env("PATH", "denied:usable")
        .output()
        .unwrap();
    assert!(observed.status.success(), "{observed:?}");
}
