use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use codex_hud::{
    codex::Status,
    metrics::{Collector, Settings, sanitize},
    wire::{Decoder, Frame, Git},
};
use rusqlite::Connection;
use serde_json::json;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    time::{Duration, Instant},
};
use tempfile::tempdir;

#[test]
fn panel_frame_accepts_only_named_safe_metrics() {
    let mut data = json!({"v":1,"type":"snapshot","connection":"c1","generation":1,"seq":1,
        "thread":"demo","collected_at":"2026-12-19T05:00:00Z",
        "metrics":{"session":{"model":"codex","account_label":"demo","input_tokens":5},
          "history":{"turns":2},"git":{"branch":"main"},"usage_week_reset_at":10}});
    let parse = |v: &serde_json::Value| Decoder::default().push(format!("{v}\n").as_bytes());
    assert!(parse(&data).is_ok());
    for bad in [
        json!({"model":"bad\u{1b}[31m"}),
        json!({"model":"bad\u{202e}text"}),
        json!({"email":"SECRET_CANARY"}),
        json!(["demo"]),
    ] {
        data["metrics"]["session"] = bad;
        assert!(parse(&data).is_err());
    }
}

fn state(id: &str, dir: &Path) -> Status {
    serde_json::from_value(json!({
        "thread":{"id":id,"workspace":{"cwd":dir},"name":"test",
          "model":{"display_name":"\u{1b}[31mDemo\u{1b}[0m", "reasoning_level":"hi\ngh"},
          "usage":{"context":{"used_tokens":2,"context_window_size":8},
            "total":{"total_input_tokens":0,"output_tokens":9,"cache_read_input_tokens":0},
            "cost":{"total_cost_usd":0.25,"total_credits":0}},
          "body":"SECRET_CANARY","arguments":"SECRET_CANARY","output":"SECRET_CANARY"},
        "account":{"identity":"SECRET_CANARY","workspace":{"headline":"SECRET_CANARY"},
          "rate_limits":[{"limit_id":"codex",
             "secondary_limit":{"window_minutes":300,"used_percent":100,"resets_at":123},
             "primary_limit":{"window_minutes":10080,"used_percent":19}}]}}))
    .unwrap()
}

#[test]
fn metrics_survive_partial_data() {
    let home = tempdir().unwrap();
    let dir = home.path();
    let db = Connection::open(dir.join("state_5.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE threads(id,created_at); INSERT INTO threads VALUES ('A',10); BEGIN EXCLUSIVE;").unwrap();
    let mut collector =
        Collector::new(Settings::default(), dir.into()).with_git(dir.join("missing-git"));
    let s = collector.update(state("A", dir), 0);
    let m = &s.metrics;
    assert_eq!(m.usage_5h_left_pct, Some(0));
    assert_eq!(m.usage_week_left_pct, Some(81));
    assert_eq!(m.cache_hit_pct, None);
    assert_eq!(m.context_used_pct, Some(25));
    assert_eq!(m.usage_5h_reset_at, Some(123));
    let session = m.session.as_ref().unwrap();
    assert_eq!(session.model.as_deref(), Some("Demo"));
    assert_eq!(session.effort.as_deref(), Some("high"));
    assert_eq!(session.cost_usd.as_ref().unwrap().as_f64(), Some(0.25));
    assert_eq!(session.credits.as_ref().unwrap().as_u64(), Some(0));
    let serialized = String::from_utf8(Frame::Snapshot(s).encode().unwrap()).unwrap();
    assert!(!serialized.contains("SECRET_CANARY"));
    let start = Instant::now();
    let jobs = collector.take_jobs(0);
    assert_eq!(jobs.len(), 2);
    for j in jobs {
        assert!(collector.accept(j.run()));
    }
    assert!(start.elapsed() < Duration::from_secs(2));
    let m = collector.latest().unwrap().metrics;
    assert!(m.git.is_none());
    assert!(m.history.as_ref().is_none_or(|h| h.started_at.is_none()));
    db.execute_batch("ROLLBACK").unwrap();
    let first_a = collector.take_jobs(2500).pop().unwrap().run();
    collector.update(state("B", dir), 2600);
    let next = collector.update(state("A", dir), 2700);
    assert_eq!(next.key.generation, 3);
    assert!(!collector.accept(first_a));
    let old = collector.take_jobs(2700).pop().unwrap();
    let next = collector.update(state("A", &dir.join("other")), 2800);
    assert_eq!(next.key.generation, 4);
    assert!(!collector.accept(old.run()));
}

#[test]
fn weekly_only_and_valid_cache_without_cost() {
    let home = tempdir().unwrap();
    let mut collector = Collector::new(Settings::default(), home.path().into());
    let s=serde_json::from_value(json!({"thread":{"usage":{"context":{"used_percentage":0},
        "total":{"total_input_tokens":100,"cache_read_input_tokens":90,"cache_write_input_tokens":4}}},
        "account":{"rate_limits":[{"limit_id":"other"},{"limit_id":"codex","primary_limit":{"used_percent":0,"window_minutes":10080}}]}})).unwrap();
    let m = collector.update(s, 1).metrics;
    assert_eq!(m.usage_5h_left_pct, None);
    assert_eq!(m.usage_week_left_pct, Some(100));
    assert_eq!(m.cache_hit_pct, Some(90));
    assert_eq!(m.context_used_pct, Some(0));
    let session = m.session.unwrap();
    assert_eq!(session.cache_write_tokens, Some(4));
    assert_eq!(session.cost_usd, None);
    assert!(collector.take_jobs(1).is_empty());
}

#[test]
fn show_agent_count_can_hide_the_count() {
    let home = tempdir().unwrap();
    let path = home.path().join("local.json");
    fs::write(
        &path,
        r#"{"display":{"showAgents":true,"showAgentCount":false}}"#,
    )
    .unwrap();
    assert!(!Settings::load(&path).unwrap().display.show_agents);
}

#[test]
fn settings_are_read_only_and_jobs_obey_switches() {
    let home = tempdir().unwrap();
    let path = home.path().join("local.json");
    let input = r##"{"pathLevels":2,"unknown":"keep","display":{"fullPanel":false,"showSessionName":false,
      "usageValue":"percent","timeFormat":"both","showMcp":false},"colors":{"context":"#68D4EB"},
      "gitStatus":{"enabled":false},"panel":{"height":15}}"##;
    fs::write(&path, input).unwrap();
    let settings = Settings::load(&path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), input);
    assert_eq!(settings.panel_height, Some(15));
    assert_eq!(settings.path_levels, Some(2));
    assert_eq!(settings.display.usage_value, "percent");
    assert_eq!(settings.display.time_format, "both");
    assert!(!settings.display.show_mcp);
    assert_eq!(settings.colors["context"], "#68D4EB");
    assert_eq!(settings.colors["model"], "#F5D58B");
    assert_eq!(Settings::default().colors["context"], "#67D4E5");
    fs::write(&path, r#"{"panel":{"height":-1}}"#).unwrap();
    assert_eq!(Settings::load(&path).unwrap().panel_height, None);
    let mut c = Collector::new(settings, home.path().into());
    let s = c.update(state("A", Path::new("/secret/foo/project")), 0);
    assert!(c.take_jobs(0).is_empty());
    let session = s.metrics.session.unwrap();
    assert_eq!(session.project.as_deref(), Some("foo/project"));
    assert!(session.name.is_none());
}

#[test]
fn labels_are_opt_in_and_refreshed_before_resending() {
    let home = tempdir().unwrap();
    let dir = home.path();
    let login = |email: &str| {
        let claim =
            URL_SAFE_NO_PAD.encode(json!({"email":email,"identity":"SECRET_CANARY","https://api.openai.com/auth":{"chatgpt_plan_type":"team"}}).to_string());
        let auth = json!({"auth_mode":"chatgpt","tokens":{"id_token":format!("fake.{claim}.test"),"access_token":"SECRET_CANARY"}});
        fs::write(dir.join("auth.json"), auth.to_string()).unwrap();
    };
    login("developer@SECRET_CANARY");
    let mut settings = Settings::default();
    let mut c = Collector::new(settings.clone(), dir.into());
    assert!(
        c.update(state("A", dir), 0)
            .metrics
            .session
            .unwrap()
            .account_label
            .is_none()
    );
    settings.display.show_auth = true;
    settings.display.show_auth_user = true;
    let mut c = Collector::new(settings.clone(), dir.into());
    let mut display = settings.display.clone();
    display.show_auth_plan = true;
    display.auth_user_full_email = true;
    display.auth_user_length = 0;
    assert_eq!(
        display.account_label(dir).as_deref(),
        Some("developer@SECRET_CANARY · Business")
    );
    let workspace = |headline: &str| {
        let mut input = state("A", dir);
        input
            .account
            .as_mut()
            .unwrap()
            .workspace
            .as_mut()
            .unwrap()
            .headline = Some(headline.into());
        input
    };
    assert_eq!(
        c.update(workspace("Workspace A"), 0)
            .metrics
            .session
            .unwrap()
            .account_label
            .as_deref(),
        Some("develop…")
    );
    let message = |s| String::from_utf8(Frame::Snapshot(s).encode().unwrap()).unwrap();
    let fresh = message(c.latest().unwrap());
    assert!(fresh.contains("Workspace A"));
    assert!(!fresh.contains("SECRET_CANARY"));
    let result = c.take_jobs(0).pop().unwrap().run();
    login("bob@example.org");
    assert!(c.accept(result));
    let switched = message(c.latest().unwrap());
    assert!(!switched.contains("Workspace A"));
    assert!(switched.contains("bob"));
    assert_eq!(
        c.latest()
            .unwrap()
            .metrics
            .session
            .unwrap()
            .account_label
            .as_deref(),
        Some("bob")
    );
    assert!(message(c.update(workspace("Workspace B"), 1)).contains("Workspace B"));
    login("bob@other.example");
    assert!(!message(c.latest().unwrap()).contains("Workspace B"));
    assert!(message(c.update(workspace("Workspace C"), 2)).contains("Workspace C"));
    fs::remove_file(dir.join("auth.json")).unwrap();
    let logged_out = message(c.latest().unwrap());
    assert!(!logged_out.contains("Workspace C"));
    assert!(!logged_out.contains("bob"));
    login("a\u{202e}@example.org");
    assert!(
        c.latest()
            .unwrap()
            .metrics
            .session
            .unwrap()
            .account_label
            .is_none()
    );
    settings.display.auth_user_full_email = true;
    settings.display.auth_user_length = 0;
    login("alice@example.org");
    let mut c = Collector::new(settings, dir.into());
    let mut input = state("A", dir);
    input.account = None;
    let s = c.update(input, 5);
    assert_eq!(
        s.metrics.session.as_ref().unwrap().account_label.as_deref(),
        Some("alice@example.org")
    );
    assert!(
        !String::from_utf8(Frame::Snapshot(s).encode().unwrap())
            .unwrap()
            .contains("SECRET_CANARY")
    );
    fs::write(dir.join("auth.json"), "{}").unwrap();
    assert!(
        c.latest()
            .unwrap()
            .metrics
            .session
            .unwrap()
            .account_label
            .is_none()
    );
}

#[test]
fn strips_terminal_strings_and_direction_overrides() {
    assert_eq!(
        sanitize(
            "x\u{1b}]8;;SECRET_CANARY\u{1b}\\link\u{1b}]8;;\u{7}\n\u{202e}\u{9b}2J\u{1b}Pbad\u{1b}\\🎉"
        ),
        "xlink🎉"
    );
}

#[test]
fn history_limits_rows_to_thread_and_preserves_unrelated_fields() {
    let home = tempdir().unwrap();
    let dir = home.path();
    let run = |name: &str, query: &str| {
        Connection::open(dir.join(name))
            .unwrap()
            .execute_batch(query)
            .unwrap()
    };
    run(
        "state_5.sqlite",
        "CREATE TABLE threads(id,created_at);INSERT INTO threads VALUES('A',10);",
    );
    run("thread_history_1.sqlite","CREATE TABLE thread_turns(thread_id,duration_ms,status,started_at,completed_at);
      INSERT INTO thread_turns VALUES ('A',3000,'completed',10,13),('A',null,'inProgress',14,null),('B',1000,'completed',1,2);
      CREATE TABLE thread_items(thread_id,item_type,body);INSERT INTO thread_items VALUES('A','commandExecution','SECRET_CANARY'),('B','commandExecution','x'),('A','SECRET_CANARY','x');");
    run(
        "goals_1.sqlite",
        "CREATE TABLE thread_goals(thread_id,status,tokens_used,token_budget);INSERT INTO thread_goals VALUES ('A','active',2,7);",
    );
    let mut c = Collector::new(Settings::default(), dir.into());
    c.update(state("A", dir), 0);
    for job in c.take_jobs(0) {
        assert!(c.accept(job.run()));
    }
    let s = c.latest().unwrap();
    let h = s.metrics.history.as_ref().unwrap();
    assert_eq!(h.started_at, Some(10));
    assert_eq!(h.agents, None);
    assert_eq!(h.turns, Some(2));
    assert_eq!(h.shell, Some(1));
    assert_eq!(h.edits, Some(0));
    assert_eq!(h.goal_status.as_deref(), Some("active"));
    assert_eq!(h.goal_tokens, Some(2));
    assert_eq!(s.metrics.output_per_second(17000), Some(1.5));
    assert!(
        !String::from_utf8(Frame::Snapshot(s).encode().unwrap())
            .unwrap()
            .contains("SECRET_CANARY")
    );
}

fn run_git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=HUD",
            "-c",
            "user.email=hud@example.invalid",
        ])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed: {status}");
}

fn collect_git(dir: &Path) -> Git {
    let mut settings = Settings::default();
    settings.display.full_panel = false;
    let mut c = Collector::new(settings, dir.into());
    c.update(state("A", dir), 0);
    let job = c.take_jobs(0).pop().unwrap();
    assert!(c.accept(job.run()));
    *c.latest().unwrap().metrics.git.unwrap()
}

#[test]
fn local_status_preferences_cannot_hide_untracked_changes() {
    let dir = tempdir().unwrap();
    run_git(dir.path(), &["init", "-q"]);
    run_git(dir.path(), &["config", "status.showUntrackedFiles", "no"]);
    fs::write(dir.path().join("new"), "new").unwrap();
    assert_eq!(collect_git(dir.path()).untracked, Some(1));
}

#[test]
fn git_line_counts_compare_the_worktree_to_head() {
    let home = tempdir().unwrap();
    let dir = home.path();
    let git = |args: &[&str]| run_git(dir, args);
    let nested = dir.join("nested");
    fs::create_dir(&nested).unwrap();
    git(&["init", "-q"]);
    git(&["config", "diff.relative", "true"]);
    fs::write(dir.join("old"), "removed\n".repeat(43)).unwrap();
    git(&["add", "old"]);
    assert_eq!(collect_git(&nested).insertions, Some(43));
    git(&["commit", "-qm", "base"]);
    fs::write(dir.join("new"), "added\n".repeat(34)).unwrap();
    fs::write(dir.join("binary"), [0, 1, 2]).unwrap();
    git(&["add", "new", "binary"]);
    fs::write(dir.join("new"), "added\n".repeat(33)).unwrap();
    fs::remove_file(dir.join("old")).unwrap();
    fs::write(dir.join("untracked"), "ignore\n").unwrap();
    let g = collect_git(&nested);
    assert_eq!((g.insertions, g.deletions), (Some(33), Some(43)));
    assert_eq!(g.untracked, Some(1));
    assert_eq!(
        g.files
            .iter()
            .map(|f| (f.name.as_str(), f.added, f.removed))
            .collect::<Vec<_>>(),
        [("new", 33, 0), ("old", 0, 43)]
    );
    for i in 0..8 {
        fs::write(nested.join(format!("extra-{i}")), "x\n").unwrap();
    }
    git(&["add", "nested"]);
    let g = collect_git(&nested);
    assert_eq!(g.files.len(), 6);
    assert_eq!(g.more_files, 4);
    assert_eq!(g.insertions, Some(41));
    assert!(g.files.iter().all(|file| !file.name.contains('/')));
}

#[test]
fn git_line_counts_skip_pure_renames_without_losing_other_changes() {
    let home = tempdir().unwrap();
    let dir = home.path();
    let git = |args: &[&str]| run_git(dir, args);
    git(&["init", "-q"]);
    git(&["config", "diff.renames", "false"]);
    fs::write(dir.join("old"), "one\ntwo\nthree\n").unwrap();
    fs::write(dir.join("other"), "first\n").unwrap();
    git(&["add", "old", "other"]);
    git(&["commit", "-qm", "base"]);
    git(&["mv", "old", "new\tname\n"]);
    let g = collect_git(dir);
    assert_eq!((g.insertions, g.deletions), (Some(0), Some(0)));
    assert!(g.files.is_empty());
    fs::write(dir.join("other"), "first\nsecond\n").unwrap();
    let g = collect_git(dir);
    assert_eq!((g.insertions, g.deletions), (Some(1), Some(0)));
}

#[test]
fn git_refresh_keeps_previous_data_until_completion_and_kills_stalled_git() {
    let home = tempdir().unwrap();
    let dir = home.path();
    let mut settings = Settings::default();
    settings.display.full_panel = false;
    let git = dir.join("git");
    fs::write(
        &git,
        "#!/bin/sh\nprintf '# branch.head main\\0# branch.ab +3 -1\\0? SECRET_CANARY\\0'\n",
    )
    .unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o700)).unwrap();
    let mut c = Collector::new(settings, dir.into()).with_git(git.clone());
    c.update(state("A", dir), 0);
    let mut jobs = c.take_jobs(0);
    assert_eq!(jobs.len(), 1);
    assert!(c.take_jobs(4000).is_empty());
    assert!(c.accept(jobs.pop().unwrap().run()));
    let s = c.update(state("A", dir), 2999);
    let g = s.metrics.git.as_ref().unwrap();
    assert_eq!(g.branch.as_deref(), Some("main"));
    assert_eq!(g.ahead, Some(3));
    assert_eq!(g.untracked, Some(1));
    assert!(
        !String::from_utf8(Frame::Snapshot(s.clone()).encode().unwrap())
            .unwrap()
            .contains("SECRET_CANARY")
    );
    assert!(c.take_jobs(2999).is_empty());
    assert_eq!(c.update(state("A", dir), 3000).metrics.git, s.metrics.git);
    fs::write(&git, "#!/bin/sh\nexec /bin/sleep 5\n").unwrap();
    let j = c.take_jobs(3000).pop().unwrap();
    assert_eq!(c.update(state("A", dir), 3100).metrics.git, s.metrics.git);
    let start = Instant::now();
    assert!(c.accept(j.run()));
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(c.latest().unwrap().metrics.git.is_none());
    let j = c.take_jobs(6000).pop().unwrap();
    c.cancel();
    let start = Instant::now();
    assert!(!c.accept(j.run()));
    assert!(start.elapsed() < Duration::from_millis(300));
}

#[test]
fn schema_changes_preserve_independent_fields() {
    let home = tempdir().unwrap();
    let dir = home.path();
    Connection::open(dir.join("goals_1.sqlite")).unwrap().execute_batch("CREATE TABLE thread_goals(thread_id,status);INSERT INTO thread_goals VALUES('A','paused')").unwrap();
    Connection::open(dir.join("thread_history_1.sqlite"))
        .unwrap()
        .execute_batch("CREATE TABLE thread_turns(thread_id);INSERT INTO thread_turns VALUES('A')")
        .unwrap();
    let mut settings = Settings::default();
    settings.git_status.enabled = false;
    let mut collector = Collector::new(settings, dir.into());
    collector.update(state("A", dir), 0);
    for job in collector.take_jobs(0) {
        assert!(collector.accept(job.run()));
    }
    let h = collector.latest().unwrap().metrics.history.unwrap();
    assert_eq!(h.goal_status.as_deref(), Some("paused"));
    assert_eq!(h.goal_tokens, None);
    assert_eq!(h.turns, Some(1));
    assert_eq!(h.elapsed_ms, None);
}

#[test]
fn missing_history_is_unknown_while_known_empty_counts_are_zero() {
    let home = tempdir().unwrap();
    let dir = home.path();
    Connection::open(dir.join("thread_history_1.sqlite")).unwrap().execute_batch(
        "CREATE TABLE thread_turns(thread_id); INSERT INTO thread_turns VALUES('A');
         CREATE TABLE thread_items(thread_id,item_type); INSERT INTO thread_items VALUES('B','commandExecution');"
    ).unwrap();
    Connection::open(dir.join("state_5.sqlite")).unwrap().execute_batch(
        "CREATE TABLE threads(id,created_at); INSERT INTO threads VALUES('A',1);
         CREATE TABLE thread_spawn_edges(parent_thread_id); INSERT INTO thread_spawn_edges VALUES('B');"
    ).unwrap();
    let mut settings = Settings::default();
    settings.git_status.enabled = false;
    let mut c = Collector::new(settings, dir.into());
    for (thread, count) in [("A", Some(0)), ("C", None)] {
        c.update(state(thread, dir), 0);
        for j in c.take_jobs(0) {
            assert!(c.accept(j.run()));
        }
        let h = c.latest().unwrap().metrics.history.unwrap();
        assert_eq!(h.shell, count);
        assert_eq!(h.agents, count);
        assert_eq!(h.turns, count.map(|_| 1));
    }
}

#[test]
fn preserves_extended_palette_and_git_settings() {
    let home = tempdir().unwrap();
    let path = home.path().join("local.json");
    fs::write(&path, r##"{"colors":{"git":11,"usageCaution":"#ff2299","custom":"dim","barFilled":"=","barEmpty":"-"},
        "gitStatus":{"showWorktree":true,"protectedBranches":[" main ","main","release"],"pushWarningThreshold":3,"pushCriticalThreshold":7}}"##).unwrap();
    let settings = Settings::load(&path).unwrap();
    assert!(settings.git_status.show_worktree);
    assert_eq!(settings.git_status.protected_branches, ["main", "release"]);
    assert_eq!(settings.git_status.push_warning_threshold, 3);
    assert_eq!(settings.git_status.push_critical_threshold, 7);
    assert_eq!(settings.colors.get("git").map(String::as_str), Some("11"));
    assert_eq!(settings.colors["usageCaution"], "#ff2299");
    assert_eq!(settings.colors["custom"], "dim");
    assert_eq!(settings.colors["barFilled"], "=");
    assert_eq!(settings.colors["barEmpty"], "-");
}

#[test]
fn diagnostics_and_retained_exit_are_private() {
    let dir = tempfile::tempdir_in("/private/tmp").unwrap();
    let store = codex_hud::store::Store::create(&dir.path().join("run")).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "metrics_survive_partial_data", "--nocapture"])
        .env("HOME", dir.path())
        .env("CODEX_HOME", dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(!String::from_utf8_lossy(&out.stdout).contains("SECRET_CANARY"));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET_CANARY"));
    let owner = store.claim().unwrap();
    owner
        .save(&codex_hud::store::Record {
            id: store.id().into(),
            tmux: store.tmux(),
            session: "$1".into(),
            window: "@1".into(),
            upper: "%1".into(),
            upper_pid: std::process::id(),
            panel: None,
            state: codex_hud::store::State::Exited,
        })
        .unwrap();
    owner.save_result(out.status.code().unwrap()).unwrap();
    let exit = fs::read_to_string(store.dir().join("exit.json")).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&exit).unwrap(),
        json!({"code":0,"id":store.id()})
    );
}

#[test]
fn activity_only_exports_selected_metadata_for_this_thread() {
    let home = tempdir().unwrap();
    let dir = home.path();
    Connection::open(dir.join("state_5.sqlite")).unwrap().execute_batch(
        r#"CREATE TABLE threads(id,created_at,cli_version,approval_mode,sandbox_policy);
           INSERT INTO threads VALUES('A',10,'0.179.0','on-request','{"type":"workspace-write","roots":["SECRET_CANARY"]}');"#
    ).unwrap();
    Connection::open(dir.join("thread_history_1.sqlite"))
        .unwrap()
        .execute_batch(
            r#"CREATE TABLE thread_turns(thread_id);
           INSERT INTO thread_turns VALUES('A');
           CREATE TABLE thread_items(thread_id,item_type,item_json);
           INSERT INTO thread_items VALUES
           ('A','commandExecution','{"status":"completed","command":"SECRET_CANARY"}'),
           ('A','commandExecution','{"status":"success","aggregatedOutput":"SECRET_CANARY"}'),
           ('A','commandExecution','{"status":"error"}'),
           ('A','fileChange','{"status":"inProgress"}'),
           ('A','skillInvocation','{"name":"review"}'),
           ('A','mcpToolCall','{"server":"codegraph","arguments":"SECRET_CANARY"}'),
           ('A','mcpToolCall','{"server":"codegraph","result":"SECRET_CANARY"}'),
           ('B','skillInvocation','{"name":"SECRET_CANARY"}'),
           ('A','userMessage','not a tool');"#,
        )
        .unwrap();
    for enabled in [true, false] {
        let mut cfg = Settings::default();
        cfg.git_status.enabled = false;
        cfg.display.show_mcp = enabled;
        cfg.display.show_tools = enabled;
        let mut collector = Collector::new(cfg, dir.into());
        collector.update(state("A", dir), 0);
        for job in collector.take_jobs(0) {
            assert!(collector.accept(job.run()));
        }
        let snapshot = collector.latest().unwrap();
        let h = snapshot.metrics.history.as_deref().unwrap();
        assert_eq!(h.cli_version.as_deref(), Some("0.179.0"));
        assert_eq!(h.approval.as_deref(), Some("on-request"));
        assert_eq!(h.sandbox.as_deref(), Some("workspace-write"));
        assert_eq!(h.skill_names, ["review"]);
        if enabled {
            assert_eq!(h.mcp_names, ["codegraph"]);
            assert_eq!(h.tool_results.len(), 3);
            assert_eq!(h.tool_results[0].count, 2);
            assert_eq!(h.tool_results[0].status, "completed");
            assert!(h.tool_results.iter().any(|r| r.status == "failed"));
            assert!(
                h.tool_results
                    .iter()
                    .any(|r| r.tool == "edit_file" && r.status == "inProgress")
            );
        } else {
            assert!(h.mcp_names.is_empty() && h.tool_results.is_empty());
        }
        let frame = Frame::Snapshot(snapshot);
        let data = frame.encode().unwrap();
        assert_eq!(Decoder::default().push(&data).unwrap(), [frame]);
        assert!(!String::from_utf8(data).unwrap().contains("SECRET_CANARY"));
    }
}
