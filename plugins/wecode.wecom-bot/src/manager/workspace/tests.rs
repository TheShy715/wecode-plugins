use super::*;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;

const ONE: &str = "11111111-1111-4111-8111-111111111111";
const TWO: &str = "22222222-2222-4222-8222-222222222222";
fn settings(bot: &str, owner: &str) -> Settings {
    serde_json::from_value(json!({"version":1,"bot_id":bot,"private_user":owner,"secret":"synthetic","notify_completion":true})).unwrap()
}
fn offer(path: &Path, name: &str, id: &str) -> Offer {
    let project = path.join(name);
    fs::create_dir_all(&project).unwrap();
    let receipt = path.join(format!("receipt-{name}"));
    fs::write(&receipt, b"").unwrap();
    Offer {
        project: project.canonicalize().unwrap(),
        ticket: id.to_owned(),
        receipt,
    }
}

#[test]
fn pairing_freezes_actual_window_with_distinct_bots_no_path_or_ticket_outside_setup() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("state");
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let manager = Manager::new(StateDir::open(&root).unwrap());
    let first = offer(temp.path(), "window-a", ONE);
    let second = offer(temp.path(), "window-b", TWO);
    let a = manager
        .add_local(settings("a", "self"), Permission::Paired(&first))
        .unwrap();
    let b = manager
        .add_local(settings("b", "self"), Permission::Paired(&second))
        .unwrap();
    assert_eq!(
        a.state
            .channel_binding(&settings("a", "self"))
            .unwrap()
            .as_deref(),
        Some(ONE)
    );
    assert_eq!(
        b.state
            .channel_binding(&settings("b", "self"))
            .unwrap()
            .as_deref(),
        Some(TWO)
    );
    assert_eq!(
        a.state.channel_binding(&settings("a", "other")).unwrap(),
        None
    );
    let receipt: Value = serde_json::from_slice(&fs::read(&first.receipt).unwrap()).unwrap();
    assert_eq!(
        receipt,
        json!({"source":source(&settings("a","self")),"existing":null})
    );
    let cold = Manager::new(StateDir::open(&root).unwrap());
    cold.call("start", Some(&a.key), None).unwrap();
    cold.call("stop", Some(&a.key), None).unwrap();
    assert!(
        second
            .bind(&a.state, &settings("a", "self"), false)
            .is_err()
    );
    assert_eq!(
        a.state
            .channel_binding(&settings("a", "self"))
            .unwrap()
            .as_deref(),
        Some(ONE)
    );
    // An interrupted host registration retries the original ticket, even though the host
    // has issued a different fresh setup token on this launch.
    let retry = offer(temp.path(), "window-a", TWO);
    retry.bind(&a.state, &settings("a", "self"), false).unwrap();
    let receipt: Value = serde_json::from_slice(&fs::read(&retry.receipt).unwrap()).unwrap();
    assert_eq!(receipt["existing"], ONE);
    for projection in [
        cold.list().unwrap(),
        cold.panel().unwrap(),
        cold.call("status", Some(&a.key), None).unwrap().unwrap(),
    ] {
        let json = projection.to_string();
        assert!(!json.contains(ONE) && !json.contains(TWO) && !json.contains("window-a"));
    }
}

#[test]
fn legacy_add_start_and_advanced_empty_allowlist_do_not_acquire_native_authority() {
    let temp = tempfile::tempdir().unwrap();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let manager = Manager::new(StateDir::open(temp.path()).unwrap());
    let constrained = manager
        .add_local(settings("a", "self"), Permission::Restricted)
        .unwrap();
    let legacy = manager
        .add_local(settings("b", "self"), Permission::Legacy)
        .unwrap();
    let mut named = settings("c", "self");
    named.allowed_tools = vec!["read".into()];
    manager.add_local(named, Permission::Legacy).unwrap();
    let eligible = manager.workspace_candidates().unwrap();
    assert_eq!(eligible.len(), 1);
    assert_eq!(eligible[0].bot.key, legacy.key);
    let window = offer(temp.path(), "launch", ONE);
    assert!(
        window
            .bind(&constrained.state, &settings("a", "self"), false)
            .is_err()
    );
    manager.call("start", Some(&legacy.key), None).unwrap();
    assert!(
        legacy
            .state
            .channel_binding(&settings("b", "self"))
            .unwrap()
            .is_none()
    );
}

#[test]
fn unbind_and_private_repair_can_restore_the_same_project_without_widening_an_active_restricted_bot()
 {
    let temp = tempfile::tempdir().unwrap();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let manager = Manager::new(StateDir::open(temp.path()).unwrap());
    let a = offer(temp.path(), "launch", ONE);
    let bot = manager
        .add_local(settings("same", "self"), Permission::Paired(&a))
        .unwrap();
    manager.call("unbind", Some(&bot.key), None).unwrap();
    let bot = manager
        .add_local(settings("same", "self"), Permission::Restricted)
        .unwrap();
    assert!(manager.workspace_candidates().unwrap().is_empty());
    assert!(
        bot.state
            .channel_binding(&settings("same", "self"))
            .unwrap()
            .is_none()
    );
    manager.call("unbind", Some(&bot.key), None).unwrap();
    let again = offer(temp.path(), "launch", TWO);
    let bot = manager
        .add_local(settings("same", "self"), Permission::Paired(&again))
        .unwrap();
    assert_eq!(
        bot.state
            .channel_binding(&settings("same", "self"))
            .unwrap()
            .as_deref(),
        Some(ONE)
    );
    let receipt: Value = serde_json::from_slice(&fs::read(&again.receipt).unwrap()).unwrap();
    assert_eq!(receipt["existing"], ONE);
}
