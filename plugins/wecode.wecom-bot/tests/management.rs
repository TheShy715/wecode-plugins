#![cfg(unix)]
use serde_json::json;
use std::io::Cursor;
use wecode_wecom_bot::{
    config::{Phase, StateDir},
    management,
};

fn fixture() -> (tempfile::TempDir, StateDir) {
    let dir = tempfile::tempdir().unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let state = StateDir::open(dir.path()).unwrap();
    (dir, state)
}

#[test]
fn status_on_empty_managed_install_is_read_only_and_never_accepts_secret_input() {
    let (dir, state) = fixture();
    let provider = json!({"package":"wecode.wecom-bot","artifact":"test","service":"wecom.bot.management","api_major":1,"process_generation":"one"});
    let init = json!({"version":1,"message":{"kind":"initialize","provider":provider,"package_version":env!("CARGO_PKG_VERSION")}});
    let address = json!({"provider":provider,"call":{"task":{"instance":"local","task":"one"},"epoch":0,"invocation":"read"}});
    let calls: Vec<_> = [json!({}),json!({"secret":"forbidden-log-marker"})].into_iter().map(|input|
        json!({"version":1,"message":{"kind":"call","request":{"address":address,"method":"command.run","arguments":{"package":"wecode.wecom-bot","command":"wecom-bot.status","input":input}}}})
    ).collect();
    let input = format!("{init}\n{}\n{}\n", calls[0], calls[1]);
    let mut bytes = Vec::new();
    management::serve(&state, Cursor::new(input.into_bytes()), &mut bytes).unwrap();
    let output = String::from_utf8(bytes).unwrap();
    assert!(!output.contains("forbidden-log-marker"));
    let events: Vec<serde_json::Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events[0]["message"]["kind"], "ready");
    assert_eq!(events[1]["message"]["address"], address);
    assert_eq!(
        events[1]["message"]["outcome"]["value"],
        json!({"configured":false,"running":false,"phase":"offline","start_requested":false})
    );
    assert_eq!(events[2]["message"]["outcome"]["code"], "invalid_argument");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn stop_request_is_scoped_to_one_running_generation() {
    let (_dir, state) = fixture();
    assert!(!state.request_stop().unwrap());
    let active = state.acquire_runner().unwrap();
    state.report("old", Phase::Online).unwrap();
    assert!(state.acquire_runner().is_err());
    assert_eq!(state.status().unwrap()["phase"], "online");
    assert!(state.request_stop().unwrap());
    assert!(state.stop_requested("old").unwrap());
    drop(active);
    let _new = state.acquire_runner().unwrap();
    state.report("new", Phase::Connecting).unwrap();
    assert!(!state.stop_requested("new").unwrap());
}

#[test]
fn natural_language_tool_uses_same_secret_free_status_and_cannot_start_unconfigured() {
    let (dir, state) = fixture();
    let provider = json!({"package":"wecode.wecom-bot","artifact":"test","service":"wecom.bot.management","api_major":1,"process_generation":"one"});
    let init = json!({"version":1,"message":{"kind":"initialize","provider":provider,"package_version":env!("CARGO_PKG_VERSION")}});
    let call = |name, args| json!({"version":1,"message":{"kind":"call","request":{"address":{"provider":provider,"call":{"invocation":name}},"method":"wecom_bot_manage","arguments":args}}});
    let status = call("status", json!({"operation":"status"}));
    let start = call("start", json!({"operation":"start"}));
    let secret = call(
        "extra",
        json!({"operation":"start","secret":"forbidden-model-input"}),
    );
    let mut output = Vec::new();
    management::serve(&state, Cursor::new(format!("{start}\n")), &mut output).unwrap();
    assert!(String::from_utf8_lossy(&output).contains("setup_required"));
    output.clear();
    management::serve(
        &state,
        Cursor::new(format!("{init}\n{status}\n{start}\n{secret}\n")),
        &mut output,
    )
    .unwrap();
    let output = String::from_utf8(output).unwrap();
    let events: Vec<serde_json::Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events[1]["message"]["outcome"]["value"]["phase"], "offline");
    assert_eq!(events[2]["message"]["outcome"]["code"], "setup_required");
    assert_eq!(events[3]["message"]["outcome"]["code"], "invalid_argument");
    assert!(!output.contains("forbidden-model-input"));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn management_list_is_read_only_and_rejects_all_arguments() {
    let (dir, state) = fixture();
    let provider = json!({"package":"wecode.wecom-bot","artifact":"test",
        "service":"wecom.bot.management","api_major":1,"process_generation":"one"});
    let call = |arguments| {
        json!({"version":1,"message":{"kind":"call","request":{
        "address":{"provider":provider,"call":{"task":{"instance":"local","task":"management-read"},"epoch":0,"invocation":"list"}},
        "method":"management.list","arguments":arguments}}})
    };
    let frames = format!(
        "{}\n{}\n",
        call(json!({})),
        call(json!({"secret":"never-print-it"}))
    );
    let mut output = Vec::new();
    management::serve(&state, Cursor::new(frames), &mut output).unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(!output.contains("never-print-it"));
    let replies: Vec<serde_json::Value> = output
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        replies[0]["message"]["outcome"]["value"],
        json!({"rows":[]})
    );
    assert_eq!(replies[1]["message"]["outcome"]["code"], "invalid_argument");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
