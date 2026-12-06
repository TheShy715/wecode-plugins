use super::*;
use std::{fs, os::unix::fs::PermissionsExt};

fn fixture() -> (tempfile::TempDir, Manager, Bot, Bot) {
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let manager = Manager::new(StateDir::open(&dir.path().canonicalize().unwrap()).unwrap());
    let add = |id: &str, owner: &str| {
        let mut settings = StateDir::paired(
            id.into(),
            Zeroizing::new("fixture-before".into()),
            owner.into(),
            None,
        )
        .unwrap();
        settings.notify_completion = false;
        settings.allowed_tools = vec!["read".into()];
        manager.add(settings).unwrap()
    };
    let a = add("fixture.a", "fixture.owner");
    let b = add("fixture.b", "fixture.sibling");
    (dir, manager, a, b)
}

fn original(bot: &Bot) -> (Vec<u8>, String) {
    (
        fs::read(bot.state.path().join(bot.state.settings_name())).unwrap(),
        bot.connection_ref().unwrap(),
    )
}

#[test]
fn pending_probe_never_displaces_active_a_or_stalls_b() {
    let (_dir, manager, a, b) = fixture();
    let early_a = original(&a);
    let early_b = original(&b);
    let picked = manager.selected_rebind(&early_a.1).unwrap();
    assert!(manager.reserve_rebind(&picked, "fixture.b").is_err());
    manager.call("start", Some(&early_a.1), None).unwrap();
    assert!(manager.reserve_rebind(&picked, "fixture.a").is_err());
    manager.call("stop", Some(&early_a.1), None).unwrap();
    let probe = manager.reserve_rebind(&picked, "fixture.a").unwrap();
    assert!(manager.call("start", Some(&early_a.1), None).is_err());
    assert!(manager.call("unbind", Some(&early_a.1), None).is_err());
    manager.call("start", Some(&early_b.1), None).unwrap();
    assert!(b.desired().unwrap().is_some());
    assert_eq!(original(&a), early_a);
    // Drop the verification socket/lease as the cancelled private page would.
    drop(probe);
    assert_eq!(original(&a), early_a);
    assert_eq!(original(&b), early_b);
    manager.call("start", Some(&early_a.1), None).unwrap();
}

#[test]
fn wrong_owner_denied_host_and_stale_row_cannot_replace_credentials() {
    let (_dir, manager, a, b) = fixture();
    let initial_a = original(&a);
    let initial_b = original(&b);
    let picked = manager.selected_rebind(&initial_a.1).unwrap();
    let next = || Zeroizing::new("fixture-after".into());
    assert!(
        manager
            .commit_rebind(&picked, "fixture.a", "fixture.other", next(), || {
                panic!("wrong owner asked for a host commit")
            })
            .is_err()
    );
    assert!(
        manager
            .commit_rebind(&picked, "fixture.a", "fixture.owner", next(), || {
                Err(pairing::changed())
            })
            .is_err()
    );
    assert_eq!(original(&a), initial_a);
    assert_eq!(original(&b), initial_b);

    // An explicit Start after the probe but before the final confirm wins.
    manager.call("start", Some(&initial_a.1), None).unwrap();
    assert!(
        manager
            .commit_rebind(&picked, "fixture.a", "fixture.owner", next(), || Ok(()))
            .is_err()
    );
    assert_eq!(original(&a), initial_a);
    manager.call("stop", Some(&initial_a.1), None).unwrap();

    manager
        .commit_rebind(&picked, "fixture.a", "fixture.owner", next(), || Ok(()))
        .unwrap();
    let refreshed = original(&a);
    assert_ne!(refreshed.1, initial_a.1);
    let mut previous: serde_json::Value = serde_json::from_slice(&initial_a.0).unwrap();
    let mut current: serde_json::Value = serde_json::from_slice(&refreshed.0).unwrap();
    let _ = previous.as_object_mut().unwrap().remove("secret");
    assert_eq!(
        current.as_object_mut().unwrap().remove("secret").unwrap(),
        "fixture-after"
    );
    assert_eq!(current, previous);
    assert!(
        manager
            .commit_rebind(&picked, "fixture.a", "fixture.owner", next(), || Ok(()))
            .is_err()
    );
    assert_eq!(original(&a), refreshed);
    let still_current = manager.selected_rebind(&refreshed.1).unwrap();
    manager
        .commit_rebind(&still_current, "fixture.a", "fixture.owner", next(), || {
            Ok(())
        })
        .unwrap();
    assert_eq!(
        original(&a),
        refreshed,
        "same verified credential must not rotate the pairing"
    );
    assert_eq!(original(&b), initial_b);
}
