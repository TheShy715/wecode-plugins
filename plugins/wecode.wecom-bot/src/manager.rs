//! One supervised package, independent bot slots. The old ledger stays in
//! place: only the old settings name is retired so an old binary fails closed
//! instead of mistaking another bot's aggregate lease for an old start.
mod browser_setup;
mod lifecycle;
mod media;
mod pairing;
mod panel;
mod rebind;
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
            v["configured"] = json!(false);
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
            let prepared = pairing::prepare(&slot.state, &settings)?;
            slot.state.clear_file_policy()?;
            permission.record(&slot.state, &settings)?;
            pairing::publish(&slot.state, prepared)?;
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
        let prepared = pairing::prepare(&state, &settings)?;
        permission.record(&state, &settings)?;
        pairing::publish(&state, prepared)?;
        state.write("name.json", &label)?;
        let target = directory.path().join(key);
        fs::rename(staging.path(), &target)?;
        pairing::settle_publication(directory.sync_directory())?;
        pairing::settle_publication(
            StateDir::open(&target).and_then(|state| Bot::from_state(state, false)),
        )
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
            let status = bot.pairing_view(|reference| {
                let mut status = bot.status()?;
                if status["configured"] == true {
                    if pairing::key(reference, false).is_some() {
                        status["connection_ref"] = json!(reference);
                    } else {
                        status["management_confirmation_required"] = json!(true);
                    }
                }
                Ok(status)
            });
            entries.push(status.unwrap_or_else(|_| unavailable(&bot.key)));
        }
        entries.sort_by(|a, b| a["bot_key"].as_str().cmp(&b["bot_key"].as_str()));
        entries.dedup_by(|a, b| a["bot_key"] == b["bot_key"]);
        Ok(json!({"bots":entries}))
    }

    pub fn panel(&self) -> io::Result<Value> {
        self.panel_mode(false, false)
    }

    pub(crate) fn panel_mode(&self, workspace: bool, selected: bool) -> io::Result<Value> {
        let mut rows = Vec::new();
        let bots = self.slots_for(|key, _| {
            rows.push(panel::unavailable(key, "状态暂不可用"));
            Ok(())
        })?;
        for bot in bots {
            rows.push(bot.panel_row(workspace, selected).unwrap_or_else(|_| {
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
        if op == "status" {
            let bots = self.slots_for_target(target)?;
            let bot = match (target, bots.as_slice()) {
                (Some(key), _) => bots.iter().find(|bot| bot.key == key),
                (None, [one]) => Some(one),
                (None, []) => {
                    return Ok(Some(
                        json!({"configured":false,"running":false,"phase":"offline","start_requested":false}),
                    ));
                }
                (None, _) => None,
            };
            return bot.map(Bot::status).transpose();
        }
        if !matches!(
            op,
            "start" | "stop" | "rename" | "unbind" | "confirm_current"
        ) {
            return Ok(None);
        }
        let reference =
            target.ok_or_else(|| setup::error("请先从机器人列表选择要操作的连接。未执行操作。"))?;
        let confirm = op == "confirm_current";
        let key = pairing::key(reference, confirm).ok_or_else(pairing::changed)?;
        let label = if op == "rename" {
            let label = label.unwrap_or_default().trim();
            if label.is_empty() || label.len() > 120 || label.chars().any(char::is_control) {
                return Err(setup::error("名称必须为 1–120 字节，不能含控制字符。"));
            }
            label
        } else {
            ""
        };
        let _write = self.lock()?;
        let mut bots = self.slots_for_target(Some(key))?;
        let mut bot = pairing::selected(&bots, key, reference)?;
        if confirm {
            pairing::confirm(bot, reference)?;
            return bot.status().map(Some);
        }
        if matches!(op, "start" | "unbind") {
            rebind::no_temporary_pairing(bot)?;
        }
        if bot.legacy_unmigrated {
            self.migrate()?;
            bots = self.slots_for_target(Some(key))?;
            bot = pairing::selected(&bots, key, reference)?;
        }
        let value = match op {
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
            "unbind" => {
                if bot.desired()?.is_some() {
                    return Err(setup::error("请先停止该机器人再解绑。"));
                }
                let worker = bot.state.acquire_runner()?;
                bot.state.clear_file_policy()?;
                fs::remove_file(bot.state.path().join(bot.state.settings_name()))?;
                File::open(bot.state.path())?.sync_all()?;
                drop(worker);
                bot.status()?
            }
            "rename" => {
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
        assert!(before["bots"][0]["connection_ref"].is_null());
        assert_eq!(before["bots"][0]["management_confirmation_required"], true);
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
        let old = manager
            .slots_for_target(Some(key))
            .unwrap()
            .into_iter()
            .find(|bot| bot.key == key)
            .unwrap();
        let confirm = old.connection_ref().unwrap();
        assert!(confirm.contains(".confirm-"));
        let previous = fs::read(old.state.path().join(old.state.settings_name())).unwrap();
        manager
            .call("confirm_current", Some(&confirm), None)
            .unwrap();
        assert_eq!(
            fs::read(old.state.path().join(old.state.settings_name())).unwrap(),
            previous
        );
        let legacy_reference = old.connection_ref().unwrap();
        assert_eq!(
            manager
                .call("rename", Some(&legacy_reference), Some("原连接"))
                .unwrap()
                .unwrap()["name"],
            "原连接"
        );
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
        let a_ref = a.connection_ref().unwrap();
        let b_ref = b.connection_ref().unwrap();
        assert_eq!(a.label().unwrap(), "机器人 1");
        assert_eq!(b.label().unwrap(), "机器人 2");
        fs::write(a.state.path().join("run.json"), b"invalid").unwrap();
        let panel = m.panel().unwrap();
        let rows = panel["rows"].as_array().unwrap();
        let bad = rows.iter().find(|r| r["key"] == a.key).unwrap();
        let good = rows.iter().find(|r| r["key"] == b_ref).unwrap();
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
        assert!(m.call("start", Some(&a_ref), None).is_err());
        assert!(m.call("start", None, None).is_err());
        assert_eq!(
            m.call("start", Some(&b_ref), None).unwrap().unwrap()["start_requested"],
            true
        );
        assert_eq!(
            m.call("stop", Some(&b_ref), None).unwrap().unwrap()["start_requested"],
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
        let healthy_ref = healthy.connection_ref().unwrap();
        let key = bridge::hash("bot", &["legacy-user"]);
        let legacy = m
            .slots_for_target(Some(&key))
            .unwrap()
            .into_iter()
            .find(|bot| bot.key == key)
            .unwrap();
        m.call(
            "confirm_current",
            Some(&legacy.connection_ref().unwrap()),
            None,
        )
        .unwrap();
        let legacy_ref = legacy.connection_ref().unwrap();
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
                    .any(|r| r["key"] == healthy_ref && r["status"] == "已停止")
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
            assert!(m.call("start", Some(&legacy_ref), None).is_err());
            assert!(m.call("start", None, None).is_err());
            assert!(m.add(settings("replacement")).is_err());
            assert_eq!(
                m.call("start", Some(&healthy_ref), None).unwrap().unwrap()["start_requested"],
                true
            );
            m.call("stop", Some(&healthy_ref), None).unwrap();
            assert_eq!(fs::read(&path).unwrap(), bad_bytes);
        }
        // Without a trustworthy catalogue key there is no safe way to isolate the slot.
        m.0.write("legacy-key.json", &"invalid-key").unwrap();
        assert!(m.panel().is_err());
        assert!(m.call("start", Some(&healthy_ref), None).is_err());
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
        let damaged_ref = damaged.connection_ref().unwrap();
        let empty_ref = empty.connection_ref().unwrap();
        let bad = rows.iter().find(|row| row["key"] == damaged_ref).unwrap();
        let other = rows.iter().find(|row| row["key"] == empty_ref).unwrap();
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
        let a_ref = a.connection_ref().unwrap();
        let b_ref = b.connection_ref().unwrap();
        assert!(manager.call("start", None, None).is_err());
        assert!(manager.call("start", Some("../bots"), None).is_err());
        manager.call("start", Some(&a_ref), None).unwrap();
        manager.call("start", Some(&b_ref), None).unwrap();
        let b_revision = b.desired().unwrap();
        assert!(manager.0.background_enabled().unwrap());
        manager.call("stop", Some(&a_ref), None).unwrap();
        assert!(manager.0.background_enabled().unwrap());
        assert!(a.desired().unwrap().is_none());
        assert_eq!(b.desired().unwrap(), b_revision);
        manager
            .call("rename", Some(&b_ref), Some("工作机器人"))
            .unwrap();
        assert_eq!(b.label().unwrap(), "工作机器人");
        manager.call("stop", Some(&b_ref), None).unwrap();
        assert!(!manager.0.background_enabled().unwrap());
        fs::write(b.state.path().join("events.sqlite"), "ledger survives").unwrap();
        let result = manager.call("unbind", Some(&b_ref), None).unwrap().unwrap();
        assert_eq!(result["configured"], false);
        assert_eq!(result["phase"], "authorization_required");
        assert!(manager.call("start", Some(&b_ref), None).is_err());
        let rebound = manager.add(settings("fixture-b")).unwrap();
        assert_eq!(rebound.key, b.key);
        assert_ne!(rebound.connection_ref().unwrap(), b_ref);
        assert_eq!(rebound.state.path(), b.state.path());
        assert_eq!(
            fs::read(b.state.path().join("events.sqlite")).unwrap(),
            b"ledger survives"
        );
        assert!(rebound.desired().unwrap().is_none());
    }

    fn files_at(path: &std::path::Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
        let mut files = std::collections::BTreeMap::new();
        for item in fs::read_dir(path).unwrap() {
            let item = item.unwrap();
            if item.file_type().unwrap().is_dir() {
                files.extend(files_at(&item.path()));
            } else {
                files.insert(item.path(), fs::read(item.path()).unwrap());
            }
        }
        files
    }

    #[test]
    fn retired_pairing_and_plain_slot_never_act_on_replacement_or_peer() {
        let (_root, m) = fixture();
        let a = m.add(settings("fixture-a")).unwrap();
        let b = m.add(settings("fixture-b")).unwrap();
        let a_ref = a.connection_ref().unwrap();
        let b_ref = b.connection_ref().unwrap();
        m.call("start", Some(&b_ref), None).unwrap();
        let wanted = b.desired().unwrap();
        let old = a.pairing_view(|reference| {
            m.call("unbind", Some(reference), None)?;
            m.add(settings("fixture-a"))?;
            Ok(reference.to_owned())
        });
        assert!(
            old.is_err(),
            "views spliced across pairings must not be published"
        );
        let a_new = a.connection_ref().unwrap();
        assert_ne!(a_ref, a_new);
        assert_eq!(b.connection_ref().unwrap(), b_ref);
        assert_eq!(b.desired().unwrap(), wanted);
        assert!(a.desired().unwrap().is_none());

        let before = files_at(m.0.path());
        for operation in ["start", "stop", "rename", "unbind"] {
            for target in [None, Some(a.key.as_str()), Some(a_ref.as_str())] {
                assert!(m.call(operation, target, Some("仍不得改动")).is_err());
            }
        }
        assert_eq!(files_at(m.0.path()), before);
        let cold = Manager::new(StateDir::open(m.0.path()).unwrap());
        assert_eq!(
            cold.call("status", Some(&a.key), None).unwrap().unwrap()["bot_key"],
            a.key
        );
        cold.call("rename", Some(&a_new), Some("当前连接")).unwrap();
        assert_eq!(a.label().unwrap(), "当前连接");
        assert_eq!(b.desired().unwrap(), wanted);
        assert_eq!(b.label().unwrap(), "机器人 2");
    }

    #[test]
    fn legacy_writer_loses_same_byte_pairing_without_changing_work_or_minting_implicitly() {
        let (_root, m) = fixture();
        let a = m.add(settings("fixture-a")).unwrap();
        let b = m.add(settings("fixture-b")).unwrap();
        let old = a.connection_ref().unwrap();
        let peer = files_at(b.state.path());
        m.call("start", Some(&old), None).unwrap();
        let intent = a.desired().unwrap();
        let settings_path = a.state.path().join(a.state.settings_name());
        let original = fs::read(&settings_path).unwrap();
        // Use just the old v1 writer shape on a synthetic slot; never run the old actions.
        a.state
            .write(a.state.settings_name(), &settings("fixture-a"))
            .unwrap();
        assert_eq!(fs::read(&settings_path).unwrap(), original);
        assert_eq!(a.desired().unwrap(), intent);
        assert_eq!(
            m.call("status", Some(&a.key), None).unwrap().unwrap()["start_requested"],
            true
        );
        let awaiting = a.connection_ref().unwrap();
        assert!(awaiting.contains(".confirm-"));
        let panel = m.panel().unwrap();
        let row = panel["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["key"] == awaiting)
            .unwrap();
        assert_eq!(row["actions"], json!(["confirm_current"]));
        for stale in [&old, &awaiting] {
            assert!(m.call("stop", Some(stale), None).is_err());
            assert!(m.call("unbind", Some(stale), None).is_err());
        }
        m.call("confirm_current", Some(&awaiting), None).unwrap();
        let current = a.connection_ref().unwrap();
        assert_ne!(old, current);
        assert!(m.call("confirm_current", Some(&awaiting), None).is_err());
        assert_eq!(a.connection_ref().unwrap(), current);
        assert!(m.call("stop", Some(&old), None).is_err());
        assert_eq!(a.desired().unwrap(), intent);
        assert_eq!(fs::read(&settings_path).unwrap(), original);
        assert_eq!(files_at(b.state.path()), peer);
        m.call("stop", Some(&current), None).unwrap();
        assert!(a.desired().unwrap().is_none());
    }

    #[test]
    fn failed_settings_publication_cannot_appear_bound_or_change_other_slot() {
        let (_root, m) = fixture();
        let a = m.add(settings("fixture-a")).unwrap();
        let b = m.add(settings("fixture-b")).unwrap();
        let old = a.connection_ref().unwrap();
        m.call("unbind", Some(&old), None).unwrap();
        let old_history = a.state.path().join("events.sqlite");
        fs::write(&old_history, b"original synthetic archive bytes").unwrap();
        let peer = files_at(b.state.path());
        let _catalogue = m.lock().unwrap();
        let prepared = pairing::prepare(&a.state, &settings("fixture-a")).unwrap();
        assert!(!a.state.configured().unwrap());
        assert!(a.connection_ref().unwrap().ends_with(".unbound"));
        // Definite failure before publication: dropping that prepared object
        // cannot leave a nonce or credentials on the actual settings name.
        drop(prepared);
        drop(_catalogue);

        let listed = m.list().unwrap();
        let row = listed["bots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["bot_key"] == a.key)
            .unwrap();
        assert!(row.get("connection_ref").is_none());
        let panel = m.panel().unwrap();
        let row = panel["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["key"] == a.connection_ref().unwrap())
            .unwrap();
        assert_eq!(row["status"], "已解绑");
        assert_eq!(row["actions"], json!([]));
        assert!(m.call("start", Some(&old), None).is_err());
        assert_eq!(files_at(b.state.path()), peer);
        assert_eq!(
            fs::read(&old_history).unwrap(),
            b"original synthetic archive bytes"
        );

        // Different boundary: rename really happened but its durability sync
        // did not report success. Keep the visible original and report unknown.
        let _catalogue = m.lock().unwrap();
        let prepared = pairing::prepare(&a.state, &settings("fixture-a")).unwrap();
        let err = pairing::publish_then(&a.state, prepared, || {
            assert!(a.state.configured()?);
            Err(io::Error::other(
                "synthetic directory sync refusal after rename",
            ))
        })
        .unwrap_err();
        assert!(err.to_string().contains("尚未确认"));
        assert!(a.state.configured().unwrap());
        assert_ne!(a.connection_ref().unwrap(), old);
        assert_eq!(
            fs::read(&old_history).unwrap(),
            b"original synthetic archive bytes"
        );
        assert_eq!(files_at(b.state.path()), peer);
    }
}
