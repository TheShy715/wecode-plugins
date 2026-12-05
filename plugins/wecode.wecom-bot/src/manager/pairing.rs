//! Match an action to the settings object that authorized that pairing.
//! The label and history slot can outlive any number of pairings.
use super::{Bot, valid_key};
use crate::{
    config::{Settings, StateDir},
    setup,
};
use std::{fs::File, io};

mod attribute;
use attribute::{read, write};

const CONFIRM: &str = "confirm-";
type Generation = [u8; 16];

fn generated(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn key(reference: &str, confirmation: bool) -> Option<&str> {
    let (key, generation) = reference.split_once('.')?;
    let valid_generation = if confirmation {
        generation.strip_prefix(CONFIRM).is_some_and(generated)
    } else {
        generated(generation)
    };
    (valid_key(key) && valid_generation).then_some(key)
}

pub(super) fn changed() -> io::Error {
    setup::error("连接已变化或还未确认，请从机器人列表重新选择。未执行操作。")
}

pub(super) fn settle_publication<T>(sync: io::Result<T>) -> io::Result<T> {
    sync.map_err(|_| setup::error("尚未确认设置是否已保存。请返回机器人列表检查，再决定是否重试。"))
}

fn fresh() -> io::Result<Generation> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("pairing generation unavailable"))?;
    Ok(bytes)
}

fn mark(file: &File, generation: &Generation) -> io::Result<()> {
    write(file, generation).map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => changed(),
        io::ErrorKind::Unsupported => setup::error(
            "当前插件库不能确认连接。请将受管插件库移到支持扩展属性的本机文件系统；已有连接和历史不变。",
        ),
        _ => error,
    })
}

/// Prepare the original v1 settings and non-secret marker on *one* private
/// file. The older author understands the JSON but its fresh replacement
/// cannot inherit this file's marker, even when its JSON bytes are identical.
pub(super) fn prepare(
    state: &StateDir,
    settings: &Settings,
) -> io::Result<tempfile::NamedTempFile> {
    let next = fresh()?;
    state.prepare_json(settings, |file| mark(file, &next))
}

pub(super) fn publish(state: &StateDir, prepared: tempfile::NamedTempFile) -> io::Result<()> {
    publish_then(state, prepared, || state.sync_directory())
}

pub(super) fn publish_then(
    state: &StateDir,
    prepared: tempfile::NamedTempFile,
    sync: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    state.publish_json(state.settings_name(), prepared)?;
    settle_publication(sync())
}

// Existing settings (including the result of an old writer) are still usable.
// This explicit, local management action only marks the currently visible
// record. It cannot start, stop, rename, unbind or change any permissions.
pub(super) fn confirm(bot: &Bot, reference: &str) -> io::Result<()> {
    let current = observe(&bot.state)?;
    if bot.pairing_label(&current)? != reference {
        return Err(changed());
    }
    let Some((file, None)) = current else {
        return Err(changed());
    };
    if !same_file(&file, &bot.state.open_settings_file()?) {
        return Err(changed());
    }
    mark(&file, &fresh()?)?;
    settle_publication(file.sync_all())
}

/// A same-pairing media setting changes JSON but must not rotate its identity.
/// The caller already holds the catalogue lock; unconfirmed remains unconfirmed.
pub(super) fn update_settings(state: &StateDir, settings: &Settings) -> io::Result<()> {
    let old = read(&state.open_settings_file()?)?;
    let prepared = state.prepare_json(settings, |file| match old {
        Some(ref marker) => mark(file, marker),
        None => Ok(()),
    })?;
    publish(state, prepared)
}

type Observed = Option<(File, Option<Generation>)>;

fn observe(state: &StateDir) -> io::Result<Observed> {
    match state.open_settings_file() {
        Ok(file) => {
            let generation = read(&file)?;
            Ok(Some((file, generation)))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

impl Bot {
    fn pairing_label(&self, current: &Observed) -> io::Result<String> {
        Ok(match current {
            Some((_, Some(stamp))) => format!("{}.{:032x}", self.key, u128::from_be_bytes(*stamp)),
            Some((file, None)) => format!("{}.{CONFIRM}{}", self.key, confirmation_hint(file)?),
            None => format!("{}.unbound", self.key),
        })
    }

    pub(super) fn connection_ref(&self) -> io::Result<String> {
        self.pairing_label(&observe(&self.state)?)
    }

    /// Snapshot without writing or acquiring the catalogue. The open handles
    /// prove a single settings object even if it has no marker yet: an inode
    /// can't be reused while its former file is still open in this read.
    pub(super) fn pairing_view<T>(
        &self,
        view: impl FnOnce(&str) -> io::Result<T>,
    ) -> io::Result<T> {
        let before = observe(&self.state)?;
        let result = view(&self.pairing_label(&before)?)?;
        let after = observe(&self.state)?;
        match (before, after) {
            (None, None) => Ok(result),
            (Some((a, first)), Some((b, last))) if first == last && same_file(&a, &b) => Ok(result),
            _ => Err(changed()),
        }
    }
}

// A display selection for the metadata-only confirmation, never accepted for
// an action affecting the connection. No secret/configuration bytes enter it.
#[cfg(unix)]
fn confirmation_hint(file: &File) -> io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata()?;
    let hint = format!("{}:{}:{}:{}", m.dev(), m.ino(), m.ctime(), m.ctime_nsec());
    let hash = Sha256::digest(hint.as_bytes());
    Ok(format!(
        "{:032x}",
        u128::from_be_bytes(hash[..16].try_into().unwrap())
    ))
}

#[cfg(not(unix))]
fn confirmation_hint(_: &File) -> io::Result<String> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

#[cfg(unix)]
fn same_file(a: &File, b: &File) -> bool {
    use std::os::unix::fs::MetadataExt;
    matches!((StateDir::private_settings_metadata(a), StateDir::private_settings_metadata(b)),
        (Ok(a), Ok(b)) if a.dev() == b.dev() && a.ino() == b.ino())
}

#[cfg(not(unix))]
fn same_file(_: &File, _: &File) -> bool {
    false
}

pub(super) fn selected<'a>(bots: &'a [Bot], slot: &str, reference: &str) -> io::Result<&'a Bot> {
    let bot = bots
        .iter()
        .find(|bot| bot.key == slot)
        .ok_or_else(changed)?;
    if !bot.state.configured()? || bot.connection_ref()? != reference {
        return Err(changed());
    }
    Ok(bot)
}
