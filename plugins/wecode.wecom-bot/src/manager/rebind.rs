//! A credentials change for one stopped, confirmed pairing, never enrollment or migration.
use super::{Bot, Manager, pairing, setup};
use crate::config::{Settings, StateDir};
use fs2::FileExt;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    path::PathBuf,
};
use zeroize::{Zeroize, Zeroizing};

const PROBING: &str = "selected-pairing.lock";

pub(super) struct Rebind {
    slot: String,
    reference: String,
    bot_id: String,
    pub(super) owner: String,
    pub(super) label: String,
    #[cfg(all(unix, feature = "fixture"))]
    peer: Option<std::net::SocketAddr>,
}

fn must_stop() -> io::Error {
    setup::error("请先停止这个机器人，等原连接关闭后再重绑。")
}

fn target(bot: &Bot) -> io::Result<File> {
    if bot.desired()?.is_some() {
        return Err(must_stop());
    }
    bot.state.acquire_runner().map_err(|error| {
        if error.kind() == io::ErrorKind::WouldBlock {
            must_stop()
        } else {
            error
        }
    })
}

// Check only while the caller has the short catalogue lock. Merely reading
// another bot or starting it does not create a selected-pairing record.
pub(super) fn no_temporary_pairing(bot: &Bot) -> io::Result<()> {
    let file = match StateDir::open_regular(&bot.state.path().join(PROBING)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    FileExt::try_lock_exclusive(&file).map_err(|_| setup::error("这个机器人的凭据正在本机验证。"))
}

impl Manager {
    pub(super) fn selected_rebind(&self, reference: &str) -> io::Result<Rebind> {
        let slot = pairing::key(reference, false).ok_or_else(pairing::changed)?;
        let _catalogue = self.lock()?;
        let bots = self.slots_for_target(Some(slot))?;
        let bot = pairing::selected(&bots, slot, reference)?;
        let _stopped = target(bot)?;
        let settings = bot.state.settings()?;
        Ok(Rebind {
            slot: slot.into(),
            reference: reference.into(),
            bot_id: settings.bot_id.clone(),
            owner: settings.private_user.clone(),
            label: bot.label()?,
            #[cfg(all(unix, feature = "fixture"))]
            peer: settings.fixture_peer,
        })
    }

    #[cfg(unix)]
    pub(crate) fn setup_selected_terminal(&self, action: &str, row: &str) -> io::Result<()> {
        if action != "replace_credentials"
            || std::env::var_os("WECODE_SELECTED_SETUP_READY").is_none()
        {
            return Err(pairing::changed());
        }
        let picked = self.selected_rebind(row)?;
        #[cfg(feature = "fixture")]
        let endpoint = crate::wire::Endpoint::loopback(
            picked
                .peer
                .ok_or_else(|| setup::error("fixture loopback required"))?,
        )
        .map_err(setup::error)?;
        #[cfg(not(feature = "fixture"))]
        let endpoint = crate::wire::Endpoint::official();
        let (secret, owner) =
            setup::terminal::replace_secret(endpoint, &picked.bot_id, &picked.owner, || {
                self.reserve_rebind(&picked, &picked.bot_id)
            })?;
        self.commit_rebind(&picked, &picked.bot_id, &owner, secret, await_host_commit)
    }

    /// A long-lived subscriber to the same Bot can replace the existing socket.
    /// Reserve only this slot while the short-lived verification socket exists.
    /// No catalogue, runner or configuration lease is held while pairing.
    pub(super) fn reserve_rebind(&self, picked: &Rebind, bot_id: &str) -> io::Result<File> {
        if bot_id != picked.bot_id {
            return Err(setup::error("只能重绑所选的同一个机器人。旧设置未更改。"));
        }
        let _catalogue = self.lock()?;
        let bots = self.slots_for_target(Some(&picked.slot))?;
        let bot = pairing::selected(&bots, &picked.slot, &picked.reference)?;
        let _stopped = target(bot)?;
        bot.state.acquire_lock(PROBING)
    }

    pub(super) fn commit_rebind(
        &self,
        picked: &Rebind,
        bot_id: &str,
        owner: &str,
        mut secret: Zeroizing<String>,
        admit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<()> {
        if bot_id != picked.bot_id || owner != picked.owner || !Settings::valid_secret(&secret) {
            return Err(setup::error(
                "必须使用原机器人并由原授权本人确认。旧设置未更改。",
            ));
        }
        // No author lock while waiting for the host. This proof has no secret.
        // The host holds its exact selection lease through the process exit.
        admit()?;
        let _catalogue = self.lock()?;
        let bots = self.slots_for_target(Some(&picked.slot))?;
        let bot = pairing::selected(&bots, &picked.slot, &picked.reference)?;
        let _stopped = target(bot)?;
        no_temporary_pairing(bot)?;
        let mut latest = bot.state.settings()?;
        if latest.bot_id != picked.bot_id || latest.private_user != picked.owner {
            return Err(pairing::changed());
        }
        if latest.secret == *secret {
            return Ok(());
        }
        latest.secret.zeroize();
        latest.secret = std::mem::take(&mut *secret);
        let prepared = pairing::prepare(&bot.state, &latest)?;
        // One atomic settings/metadata replacement. Never unbind, change the
        // other bot, regrant the workspace, or touch task/runtime records.
        pairing::publish(&bot.state, prepared)
    }
}

/// The selected private page requests authority only after its explicit Save.
/// The inherited stream carries only an already verified host grant, not credentials.
pub(super) fn await_host_commit() -> io::Result<()> {
    let fail = || setup::error("WeCode 未确认原选择，未采用新凭据。");
    let ready = std::env::var_os("WECODE_SELECTED_SETUP_READY")
        .map(PathBuf::from)
        .ok_or_else(fail)?;
    let staging = std::env::current_dir()?;
    if !ready.is_absolute() || ready.parent() != Some(staging.as_path()) {
        return Err(fail());
    }
    let mut file = OpenOptions::new().write(true).open(ready)?;
    file.write_all(b"R")?;
    file.sync_all()?;
    let mut reply = [0];
    if io::stdin().read_exact(&mut reply).is_err() || reply != *b"G" {
        return Err(fail());
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests;
