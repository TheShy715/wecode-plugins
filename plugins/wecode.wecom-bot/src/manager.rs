//! One supervised package, independent bot slots. The old ledger stays in
//! place: only the old settings name is retired so an old binary fails closed
//! instead of mistaking another bot's aggregate lease for an old start.
mod browser_setup;
mod lifecycle;
mod media;
mod panel;
mod workspace;

use crate::{
    bridge,
    config::{Settings, StateDir},
    setup,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io,
    path::PathBuf,
};

const SLOTS: &str = "bots";
const DESIRED: &str = "desired.json";
const MAX_BOTS: usize = 16;

fn valid_key(key: &str) -> bool {
    key.strip_prefix("wb-bot-").is_some_and(|body| {
        body.len() == 64
            && body
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

#[derive(Clone)]
pub(crate) struct Bot {
    pub key: String,
    pub state: StateDir,
    legacy_unmigrated: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Desired {
    revision: String,
}

impl Bot {
    fn from_state(state: StateDir, legacy_unmigrated: bool) -> io::Result<Self> {
        let key = bridge::hash("bot", &[&state.settings()?.bot_id]);
        Ok(Self {
            key,
            state,
            legacy_unmigrated,
        })
    }

    fn desired(&self) -> io::Result<Option<String>> {
        if self.legacy_unmigrated {
            return Ok(self.state.background_enabled()?.then(|| "legacy".into()));
        }
        Ok(self
            .state
            .read::<Desired>(DESIRED)?
            .map(|item| item.revision))
    }

    fn start(&self) -> io::Result<()> {
        if self.desired()?.is_none() {
            self.state.write(
                DESIRED,
                &Desired {
                    revision: format!("{:032x}", fastrand::u128(..)),
                },
            )?;
        }
        Ok(())
    }

    fn stop(&self) -> io::Result<()> {
        match fs::remove_file(self.state.path().join(DESIRED)) {
            Ok(()) => File::open(self.state.path())?.sync_all(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn label(&self) -> io::Result<String> {
        Ok(self
            .state
            .read::<String>("name.json")?
            .unwrap_or_else(|| "未命名机器人".into()))
    }

    fn status(&self) -> io::Result<Value> {
        let mut v = self.state.status()?;
        v["bot_key"] = json!(self.key);
        v["name"] = json!(self.label()?);
        v["start_requested"] = json!(self.desired()?.is_some());
        if !self.state.configured()? {
            v["phase"] = json!("authorization_required");
            v["sessions"] = json!([]);
            return Ok(v);
        }
        let settings = self.state.settings()?;
        let mut sessions = Vec::new();
        for (name, mode, room) in std::iter::once(("私聊", "direct", "")).chain(
            settings
                .allowed_group
                .as_deref()
                .map(|room| ("已授权群聊", "group-member", room)),
        ) {
            let scope = bridge::hash(
                "scope",
                &[
                    "local",
                    &settings.bot_id,
                    mode,
                    room,
                    &settings.private_user,
                ],
            );
            let reference = match crate::ledger::Ledger::current_reference(
                &self.state.path().join("events.sqlite"),
                &scope,
            ) {
                Ok(reference) => reference,
                Err(_) => {
                    v["sessions_unavailable"] = json!(true);
                    continue;
                }
            };
            if let Some((context, task)) = reference {
                if let Some((thread, run)) = bridge::ordinary_task_reference(&task) {
                    sessions
                        .push(json!({"name":name,"mode":"tools","threadId":thread,"runId":run}));
                } else {
                    sessions
                        .push(json!({"name":name,"mode":"a2a","threadId":context,"runId":task}));
                }
            }
        }
        v["sessions"] = json!(sessions);
        Ok(v)
    }
}

pub(crate) struct Manager(StateDir);

impl Manager {
    pub fn new(root: StateDir) -> Self {
        Self(root)
    }
    fn directory(&self) -> PathBuf {
        self.0.path().join(SLOTS)
    }
    fn slots(&self) -> io::Result<Vec<Bot>> {
        self.slots_for(|_, error| Err(error))
    }

    // Adding/rebinding or implicitly selecting a bot requires the entire catalogue.
    // An explicit target remains independently verifiable when a sibling is unreadable.
    fn slots_for_target(&self, target: Option<&str>) -> io::Result<Vec<Bot>> {
        self.slots_for(|key, e| {
            if target.is_none() || target == Some(key) {
                Err(e)
            } else {
                Ok(())
            }
        })
    }

    fn slots_for(
        &self,
        mut invalid: impl FnMut(&str, io::Error) -> io::Result<()>,
    ) -> io::Result<Vec<Bot>> {
        let mut roots = Vec::new();
        // Once migrated, the pinned key identifies the legacy record even when its
        // settings cannot be read. Never infer an identity from another slot.
        let legacy_key = self.0.read::<String>("legacy-key.json")?;
        if legacy_key.as_ref().is_some_and(|key| !valid_key(key)) {
            return Err(io::Error::other("invalid legacy catalogue identity"));
        }
        let legacy = || -> io::Result<Option<Bot>> {
            if self.0.legacy().configured()? {
                Bot::from_state(self.0.legacy(), false).map(Some)
            } else if self.0.configured()? {
                Bot::from_state(self.0.clone(), true).map(Some)
            } else {
                Ok(legacy_key.as_ref().map(|key| Bot {
                    key: key.clone(),
                    state: self.0.legacy(),
                    legacy_unmigrated: false,
                }))
            }
        };
        match (legacy_key.as_deref(), legacy()) {
            (Some(key), Ok(Some(bot))) if key != bot.key => {
                invalid(key, io::Error::other("invalid legacy catalogue identity"))?;
            }
            (Some(key), Err(error)) => invalid(key, error)?,
            (None, Err(error)) => return Err(error),
            (_, Ok(Some(bot))) => roots.push(bot),
            (_, Ok(None)) => {}
        }
        let dir = match StateDir::open(&self.directory()) {
            Ok(dir) => dir,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(roots),
            Err(e) => return Err(e),
        };
        let mut seen = usize::from(legacy_key.is_some() || !roots.is_empty());
        for row in fs::read_dir(dir.path())? {
            let row = row?;
            let Some(name) = row.file_name().into_string().ok() else {
                continue;
            };
            if !valid_key(&name) {
                continue;
            }
            if seen >= MAX_BOTS {
                return Err(io::Error::other("invalid bot catalogue size"));
            }
            seen += 1;
            let probe = || {
                let state = StateDir::open(&row.path())?;
                let bot = if state.configured()? {
                    Bot::from_state(state, false)?
                } else {
                    Bot {
                        key: name.clone(),
                        state,
                        legacy_unmigrated: false,
                    }
                };
                if bot.key != name
                    || legacy_key.as_deref() == Some(&name)
                    || roots.iter().any(|r| r.key == name)
                {
                    return Err(io::Error::other("invalid bot catalogue identity"));
                }
                Ok(bot)
            };
            match probe() {
                Ok(bot) => roots.push(bot),
                Err(e) => {
                    // If an old slot and a named slot claim the same identity, neither is usable.
                    roots.retain(|b| b.key != name);
                    invalid(&name, e)?;
                }
            }
        }
        roots.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(roots)
    }

    fn lock(&self) -> io::Result<File> {
        self.0.acquire_lock("catalogue.lock")
    }

    fn migrate(&self) -> io::Result<()> {
        if !self.0.configured()? || self.0.legacy().configured()? {
            return Ok(());
        }
        let _old_exclusive = self.0.acquire_runner()?;
        let desired = self.0.background_enabled()?;
        // Prepare the desired state before the atomic settings rename. Before
        // rename, the old-format marker is still the sole source of truth.
        let old = Bot::from_state(self.0.clone(), true)?;
        old.stop()?;
        self.0.write("legacy-key.json", &old.key)?;
        if desired {
            self.0.write(
                DESIRED,
                &Desired {
                    revision: format!("{:032x}", fastrand::u128(..)),
                },
            )?;
        }
        fs::rename(
            self.0.path().join("settings.json"),
            self.0.path().join("legacy-settings.json"),
        )?;
        File::open(self.0.path())?.sync_all()
    }

    fn reconcile_lease(&self, bots: &[Bot]) -> io::Result<()> {
        for bot in bots {
            // A malformed local intent grants no authority to start or retain a worker.
            if matches!(bot.desired(), Ok(Some(_))) {
                if !self.0.background_enabled()? {
                    self.0.mark_background()?;
                }
                return Ok(());
            }
        }
        self.0.disable_background()
    }

    fn validate_add(&self, id: &str) -> io::Result<()> {
        let key = bridge::hash("bot", &[id]);
        let bots = self.slots()?;
        if let Some(existing) = bots.iter().find(|bot| bot.key == key) {
            return if existing.state.configured()? {
                Err(setup::error("这个机器人已添加。更换凭据前请先停止并解绑。"))
            } else {
                Ok(())
            };
        }
        if bots.len() >= MAX_BOTS {
            return Err(setup::error(
                "本机最多保留 16 个机器人（含已解绑记录）。已有机器人可以重新绑定。",
            ));
        }
        Ok(())
    }

    pub fn setup(&self) -> io::Result<()> {
        // Do not hold the catalogue or runner lock while a user scans. One
        // process may nevertheless perform private setup at a time.
        let _setup = self.0.acquire_lock("setup.lock")?;
        let offer = workspace::Offer::from_local_setup()?;
        let existing = self.workspace_candidates()?;
        let mode = setup::select(
            !existing.is_empty(),
            existing.iter().any(|r| r.binding.is_some()),
        )?;
        if matches!(mode, setup::Mode::OwnerMedia | setup::Mode::OwnerFiles) {
            return self.choose_owner_media(&existing, mode == setup::Mode::OwnerFiles);
        }
        if mode == setup::Mode::ExistingProject {
            return self.choose_existing_project(&existing, &offer);
        }
        let settings = StateDir::configure(mode, None, |id| self.validate_add(id))?;
        let permission = if mode == setup::Mode::Advanced {
            workspace::Permission::Restricted
        } else {
            workspace::Permission::Paired(&offer)
        };
        self.add_local(settings, permission)?;
        eprintln!("已添加机器人。请在插件管理中启动；普通配对只授权你本人。");
        Ok(())
    }

    #[cfg(test)]
    fn add(&self, settings: Settings) -> io::Result<Bot> {
        self.add_local(settings, workspace::Permission::Legacy)
    }

    fn add_local(
        &self,
        settings: Settings,
        permission: workspace::Permission<'_>,
    ) -> io::Result<Bot> {
        let _catalogue = self.lock()?;
        self.validate_add(&settings.bot_id)?;
        self.migrate()?;
        let key = bridge::hash("bot", &[&settings.bot_id]);
        let slots = self.slots()?;
        if let Some(slot) = slots.iter().find(|bot| bot.key == key) {
            let _worker = slot.state.acquire_runner()?;
            slot.state.clear_file_policy()?;
            permission.record(&slot.state, &settings)?;
            slot.state.write(slot.state.settings_name(), &settings)?;
            return Ok(slot.clone());
        }
        // Assign a stable human label on creation, not on refresh (or from the secret/ID).
        // Never rename another slot when insertion order changes or a bot is rebound.
        let used = slots
            .iter()
            .map(Bot::label)
            .collect::<io::Result<std::collections::BTreeSet<_>>>()?;
        let label = (1..)
            .map(|n| format!("机器人 {n}"))
            .find(|label| !used.contains(label))
            .expect("finite catalogue");
        let path = self.directory();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => File::open(self.0.path())?.sync_all()?,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        let directory = StateDir::open(&path)?;
        let staging = tempfile::Builder::new()
            .prefix(".new-")
            .tempdir_in(directory.path())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(staging.path(), fs::Permissions::from_mode(0o700))?;
        }
        let state = StateDir::open(staging.path())?;
        permission.record(&state, &settings)?;
        state.write("settings.json", &settings)?;
        state.write("name.json", &label)?;
        let target = directory.path().join(key);
        fs::rename(staging.path(), &target)?;
        File::open(directory.path())?.sync_all()?;
        Bot::from_state(StateDir::open(&target)?, false)
    }

    pub fn list(&self) -> io::Result<Value> {
        let unavailable =
            |key: &str| json!({"bot_key":key,"phase":"state_unavailable","sessions":[]});
        let mut entries = Vec::new();
        let bots = self.slots_for(|key, _| {
            entries.push(unavailable(key));
            Ok(())
        })?;
        for bot in bots {
            entries.push(bot.status().unwrap_or_else(|_| unavailable(&bot.key)));
        }
        entries.sort_by(|a, b| a["bot_key"].as_str().cmp(&b["bot_key"].as_str()));
        entries.dedup_by(|a, b| a["bot_key"] == b["bot_key"]);
        Ok(json!({"bots":entries}))
    }

    pub fn panel(&self) -> io::Result<Value> {
        let mut rows = Vec::new();
        let bots = self.slots_for(|key, _| {
            rows.push(panel::unavailable(key, "状态暂不可用"));
            Ok(())
        })?;
        for bot in bots {
            rows.push(bot.panel_row().unwrap_or_else(|_| {
                panel::unavailable(
                    &bot.key,
                    &bot.label().unwrap_or_else(|_| "未命名机器人".into()),
                )
            }));
        }
        rows.sort_by(|a, b| a["key"].as_str().cmp(&b["key"].as_str()));
        rows.dedup_by(|a, b| a["key"] == b["key"]);
        Ok(json!({"rows":rows}))
    }

    pub fn call(
        &self,
        op: &str,
        target: Option<&str>,
        label: Option<&str>,
    ) -> io::Result<Option<Value>> {
        if op == "list" {
            return self.list().map(Some);
        }
        let _write = if op == "status" {
            None
        } else {
            Some(self.lock()?)
        };
        let mut bots = self.slots_for_target(target)?;
        let Some(key) = target
            .or_else(|| {
                if bots.len() == 1 {
                    Some(bots[0].key.as_str())
                } else {
                    None
                }
            })
            .map(str::to_owned)
        else {
            if bots.is_empty() && op == "status" {
                return Ok(Some(
                    json!({"configured":false,"running":false,"phase":"offline","start_requested":false}),
                ));
            }
            return Ok(None);
        };
        if op != "status" && bots.iter().any(|bot| bot.key == key) {
            self.migrate()?;
            bots = self.slots_for_target(target)?;
        }
        let Some(bot) = bots.iter().find(|bot| bot.key == key) else {
            return Ok(None);
        };
        let value = match op {
            "status" => bot.status()?,
            "start" => {
                // A missing/invalid credential is never a keepalive.
                drop(bot.state.settings()?);
                // A crash before desired persistence may leave only a
                // harmless lease marker. The supervisor reconciles it.
                self.0.mark_background()?;
                bot.start()?;
                bot.status()?
            }
            "stop" => {
                bot.stop()?;
                self.reconcile_lease(&bots)?;
                let mut status = bot.status()?;
                status["stop_requested"] = status["running"].clone();
                status["background_disabled"] = json!(true);
                status
            }
            "unbind" if target.is_some() => {
                if bot.desired()?.is_some() {
                    return Err(setup::error("请先停止该机器人再解绑。"));
                }
                let worker = bot.state.acquire_runner()?;
                bot.state.clear_file_policy()?;
                if bot.state.configured()? {
                    fs::remove_file(bot.state.path().join(bot.state.settings_name()))?;
                    File::open(bot.state.path())?.sync_all()?;
                }
                drop(worker);
                bot.status()?
            }
            "rename" => {
                let label = label.unwrap_or_default().trim();
                if label.is_empty() || label.len() > 120 || label.chars().any(char::is_control) {
                    return Err(setup::error("名称必须为 1–120 字节，不能含控制字符。"));
                }
                bot.state.write("name.json", &label)?;
                bot.status()?
            }
            _ => return Ok(None),
        };
        Ok(Some(value))
    }
}
pub(crate) use lifecycle::serve;

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Manager) {
        let directory = tempfile::tempdir().unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let state = StateDir::open(directory.path()).unwrap();
        (directory, Manager::new(state))
    }

    fn settings(bot: &str) -> Settings {
        serde_json::from_value(json!({"version":1,"bot_id":bot,"secret":"synthetic-test-secret","private_user":"tester"})).unwrap()
    }

    #[test]
    fn legacy_preserves_original_ledger_and_enabled_intent_without_rollback_ambiguity() {
        let (_root, manager) = fixture();
        manager
            .0
            .write("settings.json", &settings("fixture-legacy"))
            .unwrap();
        manager.0.mark_background().unwrap();
        fs::write(
            manager.0.path().join("events.sqlite"),
            "original ledger bytes",
        )
        .unwrap();
        let before = manager.list().unwrap();
        let key = before["bots"][0]["bot_key"].as_str().unwrap();
        assert_eq!(before["bots"][0]["start_requested"], true);
        // A refresh alone never migrates or starts the author.
        assert!(manager.0.configured().unwrap());
        let active = manager.0.acquire_runner().unwrap();
        assert!(manager.add(settings("fixture-new")).is_err());
        assert!(manager.0.configured().unwrap());
        drop(active);
        let added = manager.add(settings("fixture-new")).unwrap();
        assert!(!manager.0.configured().unwrap()); // previous executable now refuses start
        assert_eq!(
            fs::read(manager.0.path().join("events.sqlite")).unwrap(),
            b"original ledger bytes"
        );
        assert_ne!(added.key, key);
        assert_eq!(
            manager.call("status", Some(key), None).unwrap().unwrap()["start_requested"],
            true
        );
        assert!(manager.add(settings("fixture-legacy")).is_err());
        assert!(
            !manager
                .list()
                .unwrap()
                .to_string()
                .contains("synthetic-test-secret")
        );
    }

    #[test]
    fn broken_slot_does_not_hide_other_records_or_offer_unverified_actions() {
        let (_root, m) = fixture();
        let a = m.add(settings("fixture-a")).unwrap();
        let b = m.add(settings("fixture-b")).unwrap();
        assert_eq!(a.label().unwrap(), "机器人 1");
        assert_eq!(b.label().unwrap(), "机器人 2");
        fs::write(a.state.path().join("run.json"), b"invalid").unwrap();
        let panel = m.panel().unwrap();
        let rows = panel["rows"].as_array().unwrap();
        let bad = rows.iter().find(|r| r["key"] == a.key).unwrap();
        let good = rows.iter().find(|r| r["key"] == b.key).unwrap();
        assert_eq!(bad["online"], Value::Null);
        assert_eq!(bad["status"], "状态暂不可用");
        assert_eq!(bad["actions"], json!([]));
        assert_eq!(good["label"], "机器人 2");
        assert_eq!(good["status"], "已停止");
        assert!(good["detail"].as_str().unwrap().contains("等待首次消息"));
        let old = fs::read(b.state.path().join("settings.json")).unwrap();
        // Even a damaged identity is never used to dispatch a catalogue command.
        a.state
            .write("settings.json", &settings("different-id"))
            .unwrap();
        let mixed = m.panel().unwrap();
        assert_eq!(mixed["rows"].as_array().unwrap().len(), 2);
        assert!(m.call("start", Some(&a.key), None).is_err());
        assert!(m.call("start", None, None).is_err());
        assert_eq!(
            m.call("start", Some(&b.key), None).unwrap().unwrap()["start_requested"],
            true
        );
        assert_eq!(
            m.call("stop", Some(&b.key), None).unwrap().unwrap()["start_requested"],
            false
        );
        assert!(!m.0.background_enabled().unwrap());
        assert!(a.desired().unwrap().is_none());
        assert_eq!(fs::read(b.state.path().join("settings.json")).unwrap(), old);
    }

    #[test]
    fn damaged_migrated_legacy_slot_uses_only_its_pinned_identity() {
        let (_root, m) = fixture();
        m.0.write("settings.json", &settings("legacy-user"))
            .unwrap();
        let healthy = m.add(settings("named-user")).unwrap();
        let key = bridge::hash("bot", &["legacy-user"]);
        assert_eq!(
            m.0.read::<String>("legacy-key.json").unwrap().as_deref(),
            Some(key.as_str())
        );
        let path = m.0.path().join("legacy-settings.json");
        for bad_bytes in [
            b"incomplete".to_vec(),
            serde_json::to_vec(&settings("wrong-id")).unwrap(),
        ] {
            fs::write(&path, &bad_bytes).unwrap();
            let rows = m.panel().unwrap()["rows"].as_array().unwrap().clone();
            assert_eq!(rows.len(), 2);
            assert_eq!(
                rows.iter().find(|r| r["key"] == key).unwrap()["actions"],
                json!([])
            );
            assert!(
                rows.iter()
                    .any(|r| r["key"] == healthy.key && r["status"] == "已停止")
            );
            let statuses = m.list().unwrap();
            let bad = statuses["bots"]
                .as_array()
                .unwrap()
                .iter()
                .find(|b| b["bot_key"] == key)
                .unwrap();
            assert_eq!(bad["phase"], "state_unavailable");
            assert!(bad.get("running").is_none());
            assert!(m.call("start", Some(&key), None).is_err());
            assert!(m.call("start", None, None).is_err());
            assert!(m.add(settings("replacement")).is_err());
            assert_eq!(
                m.call("start", Some(&healthy.key), None).unwrap().unwrap()["start_requested"],
                true
            );
            m.call("stop", Some(&healthy.key), None).unwrap();
            assert_eq!(fs::read(&path).unwrap(), bad_bytes);
        }
        // Without a trustworthy catalogue key there is no safe way to isolate the slot.
        m.0.write("legacy-key.json", &"invalid-key").unwrap();
        assert!(m.panel().is_err());
        assert!(m.call("start", Some(&healthy.key), None).is_err());
        assert!(healthy.desired().unwrap().is_none());
    }

    #[test]
    fn unreadable_sessions_are_not_reported_as_waiting_for_first_message() {
        let (_root, m) = fixture();
        let damaged = m.add(settings("fixture-damaged-history")).unwrap();
        let empty = m.add(settings("fixture-no-messages")).unwrap();
        fs::write(
            damaged.state.path().join("events.sqlite"),
            b"invalid ledger",
        )
        .unwrap();

        let panel = m.panel().unwrap();
        let rows = panel["rows"].as_array().unwrap();
        let bad = rows.iter().find(|row| row["key"] == damaged.key).unwrap();
        let other = rows.iter().find(|row| row["key"] == empty.key).unwrap();
        assert!(
            bad["detail"]
                .as_str()
                .unwrap()
                .contains("会话列表暂时无法完整读取")
        );
        assert!(!bad["detail"].as_str().unwrap().contains("等待首次消息"));
        assert_eq!(bad["status"], "已停止");
        assert_eq!(bad["actions"], other["actions"]);
        assert!(other["detail"].as_str().unwrap().contains("等待首次消息"));
        assert!(!empty.state.path().join("events.sqlite").exists());
        assert_eq!(
            fs::read(damaged.state.path().join("events.sqlite")).unwrap(),
            b"invalid ledger"
        );
    }

    #[test]
    fn targets_and_aggregate_lease_are_independent() {
        let (_root, manager) = fixture();
        let a = manager.add(settings("fixture-a")).unwrap();
        let b = manager.add(settings("fixture-b")).unwrap();
        assert!(manager.call("start", None, None).unwrap().is_none());
        assert!(
            manager
                .call("start", Some("../bots"), None)
                .unwrap()
                .is_none()
        );
        manager.call("start", Some(&a.key), None).unwrap();
        manager.call("start", Some(&b.key), None).unwrap();
        let b_revision = b.desired().unwrap();
        assert!(manager.0.background_enabled().unwrap());
        manager.call("stop", Some(&a.key), None).unwrap();
        assert!(manager.0.background_enabled().unwrap());
        assert!(a.desired().unwrap().is_none());
        assert_eq!(b.desired().unwrap(), b_revision);
        manager
            .call("rename", Some(&b.key), Some("工作机器人"))
            .unwrap();
        assert_eq!(b.label().unwrap(), "工作机器人");
        manager.call("stop", Some(&b.key), None).unwrap();
        assert!(!manager.0.background_enabled().unwrap());
        fs::write(b.state.path().join("events.sqlite"), "ledger survives").unwrap();
        let result = manager.call("unbind", Some(&b.key), None).unwrap().unwrap();
        assert_eq!(result["configured"], false);
        assert_eq!(result["phase"], "authorization_required");
        assert!(manager.call("start", Some(&b.key), None).is_err());
        let rebound = manager.add(settings("fixture-b")).unwrap();
        assert_eq!(rebound.key, b.key);
        assert_eq!(rebound.state.path(), b.state.path());
        assert_eq!(
            fs::read(b.state.path().join("events.sqlite")).unwrap(),
            b"ledger survives"
        );
        assert!(rebound.desired().unwrap().is_none());
    }
}
