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
    cold.call("start", Some(&a.connection_ref().unwrap()), None)
        .unwrap();
    cold.call("stop", Some(&a.connection_ref().unwrap()), None)
        .unwrap();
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
        cold.call("status", Some(&a.key), None).unwrap().unwrap(),
    ] {
        let json = projection.to_string();
        assert!(
            !json.contains(ONE)
                && !json.contains(TWO)
                && !json.contains("window-a")
                && !json.contains("window-b")
        );
    }
    // Only the local management page gets the non-secret project name. Tabs
    // for different bots must not leak the other's name, any ticket or full path.
    let panel = cold.panel().unwrap();
    let wire = panel.to_string();
    assert!(!wire.contains(ONE) && !wire.contains(TWO));
    assert!(!wire.contains(temp.path().to_str().unwrap()));
    for (key, own, other) in [
        (a.connection_ref().unwrap(), "window-a", "window-b"),
        (b.connection_ref().unwrap(), "window-b", "window-a"),
    ] {
        let row = panel["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["key"] == key.as_str())
            .unwrap();
        let detail = row["detail"].as_str().unwrap();
        assert!(detail.contains(own) && !detail.contains(other));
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
    manager
        .call("start", Some(&legacy.connection_ref().unwrap()), None)
        .unwrap();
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
    manager
        .call("unbind", Some(&bot.connection_ref().unwrap()), None)
        .unwrap();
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
    manager
        .call("unbind", Some(&bot.connection_ref().unwrap()), None)
        .unwrap();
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

#[test]
fn media_setting_is_a_private_existing_owner_edit_not_a_grant() {
    let temp = tempfile::tempdir().unwrap();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let manager = Manager::new(StateDir::open(temp.path()).unwrap());
    let bot = manager
        .add_local(
            settings("a", "self"),
            Permission::Paired(&offer(temp.path(), "proj", ONE)),
        )
        .unwrap();
    let _restricted = manager
        .add_local(settings("b", "self"), Permission::Restricted)
        .unwrap();
    let legacy = manager
        .add_local(settings("c", "self"), Permission::Legacy)
        .unwrap();
    let candidates = manager.workspace_candidates().unwrap();
    let row = candidates.iter().find(|r| r.bot.key == bot.key).unwrap();
    let unbound = candidates.iter().find(|r| r.bot.key == legacy.key).unwrap();
    let origin = vec!["https://media.example.test".to_string()];
    assert!(manager.save_owner_media(unbound, origin.clone()).is_err());
    assert!(
        manager
            .save_owner_media(
                row,
                vec!["https://media.example.test/private?token=x".into()]
            )
            .is_err()
    );
    assert!(bot.state.settings().unwrap().media_origins.is_empty());
    let existing = bot.connection_ref().unwrap();
    manager.save_owner_media(row, origin.clone()).unwrap();
    assert_eq!(bot.connection_ref().unwrap(), existing);
    assert!(
        bot.state.input_file_policy(ONE).unwrap().origins.is_empty(),
        "old image grant does not authorize files"
    );
    let name = "input-file-origins-v1.json";
    let old = serde_json::json!({"binding":ONE,"origins":origin});
    bot.state.write(name, &old).unwrap();
    let policy = || bot.state.input_file_policy(ONE).unwrap();
    assert_eq!(policy().origins, origin);
    assert!(!policy().png);
    manager.save_origins(row, origin.clone(), true).unwrap();
    assert_eq!(policy().origins, origin);
    assert!(policy().png);
    assert!(
        bot.state
            .input_file_policy("another-binding")
            .unwrap()
            .origins
            .is_empty()
    );
    assert!(!legacy.state.input_file_policy(ONE).unwrap().png);
    // The old writer replaces the exact same permission values with its object. The
    // existing pairing witness alone never resurrects PNG authority.
    bot.state.write(name, &old).unwrap();
    assert!(!policy().png);
    manager.save_origins(row, origin.clone(), true).unwrap();
    let project = bot
        .state
        .read::<serde_json::Value>(RECORD)
        .unwrap()
        .unwrap();
    bot.state.write(RECORD, &project).unwrap();
    assert!(!policy().png);
    assert_eq!(policy().origins, origin);
    manager.save_origins(row, origin.clone(), true).unwrap();
    let anchor = bot.state.path().join("file-png-pairing.link");
    let pair = bot.state.path().join(RECORD);
    std::fs::remove_file(&anchor).unwrap();
    std::os::unix::fs::symlink(&pair, &anchor).unwrap();
    assert!(!policy().png);
    std::fs::remove_file(&anchor).unwrap();
    assert!(!policy().png);
    bot.state
        .write(
            name,
            &serde_json::json!({"binding":ONE,"origins":origin,"png":true}),
        )
        .unwrap();
    assert!(bot.state.input_file_policy(ONE).is_err());
    manager.save_origins(row, origin.clone(), true).unwrap();
    assert!(manager.save_origins(unbound, origin.clone(), true).is_err());
    manager.save_origins(row, vec![], true).unwrap();
    assert!(policy().origins.is_empty() && !policy().png && !anchor.exists());
    let s = bot.state.settings().unwrap();
    assert_eq!(s.media_origins, origin);
    assert_eq!(bot.state.channel_binding(&s).unwrap().as_deref(), Some(ONE));
    assert!(s.allowed_group.is_none() && s.allowed_tools.is_empty());
    assert!(
        manager
            .workspace_candidates()
            .unwrap()
            .iter()
            .any(|r| r.bot.key == bot.key && r.binding.is_some())
    );
    assert!(
        !manager
            .list()
            .unwrap()
            .to_string()
            .contains("media.example.test")
    );
    manager.save_owner_media(row, vec![]).unwrap();
    // Simulate a new explicit restricted policy while the old menu is open.
    Permission::Restricted.record(&bot.state, &s).unwrap();
    assert!(manager.save_owner_media(row, origin).is_err());
    assert!(bot.state.settings().unwrap().media_origins.is_empty());
}

#[test]
fn exact_workspace_retry_preserves_the_grant_but_old_or_restricted_selection_cannot_write() {
    use std::os::unix::fs::MetadataExt;
    let temp = tempfile::tempdir().unwrap();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let manager = Manager::new(StateDir::open(temp.path()).unwrap());
    let a_settings = || settings("a", "owner-a");
    let first = offer(temp.path(), "project-a", ONE);
    let second = offer(temp.path(), "project-b", TWO);
    let a = manager
        .add_local(a_settings(), Permission::Paired(&first))
        .unwrap();
    let b = manager
        .add_local(settings("b", "owner-b"), Permission::Paired(&second))
        .unwrap();
    let selection = |bot: &Bot| {
        manager
            .workspace_candidates()
            .unwrap()
            .into_iter()
            .find(|row| row.bot.key == bot.key)
            .unwrap()
    };
    let row = selection(&a);
    let origins = vec!["https://media.example.test".to_owned()];
    manager.save_origins(&row, origins.clone(), true).unwrap();
    let owner_a = a.state.path().join(RECORD);
    let owner_b = b.state.path().join(RECORD);
    let png_witness = a.state.path().join("file-png-pairing.link");
    let snapshot = |path: &Path| {
        let info = fs::metadata(path).unwrap();
        (info.dev(), info.ino(), fs::read(path).unwrap())
    };
    let a_original = snapshot(&owner_a);
    let b_original = snapshot(&owner_b);
    let witness = snapshot(&png_witness);
    assert_eq!(a_original, witness);
    let retry = offer(temp.path(), "project-a", TWO);
    manager.apply_existing_project(&row, &retry).unwrap();
    let receipt: Value = serde_json::from_slice(&fs::read(&retry.receipt).unwrap()).unwrap();
    assert_eq!(
        receipt,
        json!({"source":source(&a_settings()),"existing":ONE})
    );
    assert_eq!(snapshot(&owner_a), a_original);
    assert_eq!(snapshot(&png_witness), witness);
    assert_eq!(snapshot(&owner_b), b_original);
    let file_policy = a.state.input_file_policy(ONE).unwrap();
    assert_eq!(file_policy.origins, origins);
    assert!(file_policy.png);

    let other = offer(temp.path(), "another-window", TWO);
    manager.apply_existing_project(&row, &other).unwrap();
    assert!(fs::read(&other.receipt).unwrap().is_empty());
    assert_eq!(snapshot(&owner_a), a_original);

    // Removing and adding the exact same verified owner can reuse the saved
    // project and ticket, never the previously selected pairing.
    manager
        .call("unbind", Some(&row.connection_ref), None)
        .unwrap();
    let readded = manager
        .add_local(a_settings(), Permission::Paired(&first))
        .unwrap();
    let new_row = selection(&readded);
    assert_eq!(new_row.source, row.source);
    assert_eq!(new_row.binding, row.binding);
    assert_eq!(new_row.project, row.project);
    assert_ne!(new_row.connection_ref, row.connection_ref);
    let untouched = snapshot(&owner_a);
    let refused = offer(temp.path(), "project-a", ONE);
    assert!(manager.apply_existing_project(&row, &refused).is_err());
    assert!(fs::read(&refused.receipt).unwrap().is_empty());
    assert_eq!(snapshot(&owner_a), untouched);
    assert_eq!(snapshot(&owner_b), b_original);
    assert!(!a.state.input_file_policy(ONE).unwrap().png);

    // An explicit policy change also invalidates a visible choice, even
    // though the pairing itself and remembered project didn't change.
    Permission::Restricted
        .record(&a.state, &a_settings())
        .unwrap();
    assert_eq!(a.connection_ref().unwrap(), new_row.connection_ref);
    let restricted = snapshot(&owner_a);
    assert!(manager.apply_existing_project(&new_row, &refused).is_err());
    assert!(fs::read(&refused.receipt).unwrap().is_empty());
    assert_eq!(snapshot(&owner_a), restricted);
    assert_eq!(snapshot(&owner_b), b_original);
}

#[test]
fn legacy_workspace_is_readable_but_first_grant_needs_confirming_the_connection() {
    let temp = tempfile::tempdir().unwrap();
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let state = StateDir::open(temp.path()).unwrap();
    state
        .write("settings.json", &settings("legacy", "self"))
        .unwrap();
    let manager = Manager::new(state.clone());
    let project = offer(temp.path(), "legacy-project", ONE);
    let pending = manager.workspace_candidates().unwrap().pop().unwrap();
    assert!(pending.binding.is_none());
    assert!(
        manager
            .apply_existing_project(&pending, &project)
            .unwrap_err()
            .to_string()
            .contains("确认现有连接")
    );
    assert!(fs::read(&project.receipt).unwrap().is_empty());
    assert!(!state.path().join(RECORD).exists());
    manager
        .call("confirm_current", Some(&pending.connection_ref), None)
        .unwrap();
    assert!(manager.apply_existing_project(&pending, &project).is_err());
    let current = manager.workspace_candidates().unwrap().pop().unwrap();
    manager.apply_existing_project(&current, &project).unwrap();
    assert_eq!(
        state
            .channel_binding(&state.settings().unwrap())
            .unwrap()
            .as_deref(),
        Some(ONE)
    );
}
