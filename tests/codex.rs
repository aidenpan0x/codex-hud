mod support;

use codex_hud_rs::codex::{decode_status, hud_args};
use support::probe_codex;

#[test]
#[ignore = "requires the local Codex CLI, python3, and a PTY"]
fn unique_provider_roundtrip() {
    let temp = tempfile::tempdir_in("/tmp").unwrap();
    let c = probe_codex(temp.path()).unwrap();
    assert!(c.hud_instances_per_session >= 1);
    assert_eq!(c.active_senders_per_session, 1);
    assert!(c.register_ms <= 5000 && c.summary_cycle == [true, false, true]);
    assert!(c.hints_visible && c.config_unchanged && c.sockets_isolated);
}

#[test]
fn scoped_command_and_status() {
    let args = hud_args(std::path::Path::new("/tmp/a b.sock"));
    let command = format!(
        "mcp_servers.codex-hud.command={}",
        serde_json::to_string(&std::env::current_exe().unwrap()).unwrap()
    );
    assert!(args.iter().any(|arg| arg == command.as_str()));
    let line = br#"{"jsonrpc":"2.0","id":1,"method":"resources/read","params":{"uri":"ui://codex-hud/footer","_meta":{"com.openai/codex-statusline-state":{"thread":{"id":"a","workspace":{"cwd":"/tmp"},"usage":{"context":{"used_percentage":0}}},"private":"skip"}}}}"#;
    let status = decode_status(line).unwrap();
    let thread = status.thread.unwrap();
    assert_eq!(thread.id.as_deref(), Some("a"));
    assert_eq!(thread.workspace.unwrap().cwd.as_deref(), Some("/tmp"));
    assert_eq!(
        thread.usage.unwrap().context.unwrap().used_percentage,
        Some(0.0)
    );
    assert!(decode_status(br#"{"v":1,"type":"snapshot"}"#).is_err());
    let wrong_uri = std::str::from_utf8(line)
        .unwrap()
        .replace(codex_hud_rs::codex::URI, "bad");
    assert!(decode_status(wrong_uri.as_bytes()).is_err());
}
