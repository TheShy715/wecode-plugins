//! Local pairing only. Store the host-issued ticket separately so older plugin
//! versions still read their original settings. No management/chat command writes it.
use super::{Bot, Manager, pairing};
use crate::{
    bridge,
    config::{Settings, StateDir},
    setup,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::OpenOptions,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub(super) const RECORD: &str = "owner-project.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Project {
    source: String,
    binding: String,
    // A local display/retry hint only. The host never admits a directory from this file.
    project: PathBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "policy", rename_all = "snake_case", deny_unknown_fields)]
enum Saved {
    Owner(Project),
    Restricted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        previous: Option<Project>,
    },
}

impl Saved {
    fn project(self) -> Option<Project> {
        match self {
            Self::Owner(p) => Some(p),
            Self::Restricted { previous } => previous,
        }
    }
}

pub(super) struct Offer {
    project: PathBuf,
    ticket: String,
    receipt: PathBuf,
}

fn source(s: &Settings) -> String {
    bridge::hash(
        "scope",
        &["local", &s.bot_id, "direct", "", &s.private_user],
    )
}

fn canonical_ticket(s: &str) -> bool {
    s.len() == 36
        && s.as_bytes().iter().enumerate().all(|(i, &c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            14 => c == b'4',
            19 => matches!(c, b'8' | b'9' | b'a' | b'b'),
            _ => c.is_ascii_digit() || (b'a'..=b'f').contains(&c),
        })
}

fn safe_display(p: &Path) -> String {
    p.to_string_lossy()
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}') {
                '�'
            } else {
                c
            }
        })
        .collect()
}

impl Offer {
    pub(super) fn from_local_setup() -> io::Result<Self> {
        use std::env::var_os;
        match (
            var_os("WECODE_CHANNEL_SETUP_PROJECT"),
            var_os("WECODE_CHANNEL_SETUP_BINDING"),
            var_os("WECODE_CHANNEL_SETUP_RECEIPT"),
        ) {
            (Some(p), Some(b), Some(r)) => {
                let project = PathBuf::from(p);
                let receipt = PathBuf::from(r);
                let ticket = b
                    .into_string()
                    .ok()
                    .filter(|s| canonical_ticket(s))
                    .ok_or_else(|| setup::error("本机项目绑定无效。"))?;
                if !receipt.is_absolute() || !project.is_dir() || project.canonicalize()? != project
                {
                    return Err(setup::error("本机项目不可用，未绑定机器人。"));
                }
                eprintln!("当前窗口的工作区：{}", safe_display(&project));
                Ok(Self {
                    project,
                    receipt,
                    ticket,
                })
            }
            _ => Err(setup::error("本机项目绑定不完整。")),
        }
    }

    fn bind(&self, state: &StateDir, settings: &Settings, freshly_paired: bool) -> io::Result<()> {
        let source = source(settings);
        let old = state.read::<Saved>(RECORD)?;
        if matches!(old, Some(Saved::Restricted { .. })) && !freshly_paired {
            return Err(setup::error(
                "保留此机器人明确设置的工具范围，未切换为本机对话。",
            ));
        }
        let previous = old.and_then(Saved::project).filter(|p| p.source == source);
        let existing = if let Some(p) = previous {
            if !canonical_ticket(&p.binding) {
                return Err(setup::error("已有项目绑定无效。"));
            }
            if p.project != self.project {
                return Err(setup::error(format!(
                    "这个机器人已选择 {}；当前窗口不会改动其工作区。",
                    safe_display(&p.project)
                )));
            }
            Some(p.binding)
        } else {
            None
        };
        if freshly_paired || existing.is_none() {
            state.write(
                RECORD,
                &Saved::Owner(Project {
                    source: source.clone(),
                    binding: existing.clone().unwrap_or_else(|| self.ticket.clone()),
                    project: self.project.clone(),
                }),
            )?;
        }
        // A same-pairing reoffer must leave the owner record (and the media
        // witness pinned to it) intact. The host still rechecks the original
        // ticket and canonical project, including after an interrupted setup.
        let mut file = OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&self.receipt)?;
        serde_json::to_writer(&mut file, &json!({"source":source,"existing":existing}))?;
        file.sync_all()
    }
}

pub(super) enum Permission<'a> {
    Paired(&'a Offer),
    #[cfg(test)]
    Legacy,
    Restricted,
}
impl Permission<'_> {
    pub(super) fn record(&self, state: &StateDir, settings: &Settings) -> io::Result<()> {
        match self {
            Self::Paired(offer) => offer.bind(state, settings, true),
            #[cfg(test)]
            Self::Legacy => Ok(()),
            Self::Restricted => state.write(
                RECORD,
                &Saved::Restricted {
                    previous: state.read::<Saved>(RECORD)?.and_then(Saved::project),
                },
            ),
        }
    }
}

impl StateDir {
    /// A display label, never a source of tool authorization. Do not include
    /// the path, owner identity, grant ticket or any previous/restricted binding.
    pub(super) fn workspace_label(&self, settings: &Settings) -> io::Result<Option<String>> {
        let Some(Saved::Owner(p)) = self.read::<Saved>(RECORD)? else {
            return Ok(None);
        };
        if p.source != source(settings)
            || !canonical_ticket(&p.binding)
            || !settings.allowed_tools.is_empty()
        {
            return Ok(None);
        }
        let leaf = p
            .project
            .file_name()
            .map(Path::new)
            .map(safe_display)
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "根目录".into());
        // Bounded on Unicode scalar boundaries; never leak an absolute path as fallback.
        Ok(Some(leaf.chars().take(64).collect()))
    }

    /// For a *direct, already verified* owner only. Keep this out of status,
    /// tool results and public projections. The authenticated host, not this
    /// file or a peer-supplied path, is the authority on the project.
    pub fn channel_binding(&self, settings: &Settings) -> io::Result<Option<String>> {
        Ok(match self.read::<Saved>(RECORD)? {
            Some(Saved::Owner(p))
                if p.source == source(settings)
                    && canonical_ticket(&p.binding)
                    && settings.allowed_tools.is_empty() =>
            {
                Some(p.binding)
            }
            _ => None,
        })
    }
}

/// A local-only snapshot of the identity the operator actually saw.
pub(super) struct Existing {
    pub(super) bot: Bot,
    connection_ref: String,
    source: String,
    project: Option<PathBuf>,
    pub(super) binding: Option<String>,
}

impl Existing {
    fn read(bot: &Bot) -> io::Result<Option<Self>> {
        bot.pairing_view(|reference| {
            if !bot.state.configured()? {
                return Ok(None);
            }
            let s = bot.state.settings()?;
            // Never promote an explicitly limited setup to a normal local owner.
            if !s.allowed_tools.is_empty() || s.allowed_group.is_some() {
                return Ok(None);
            }
            let source = source(&s);
            let (project, binding) = match bot.state.read::<Saved>(RECORD)? {
                Some(Saved::Owner(p)) if p.source == source && canonical_ticket(&p.binding) => {
                    (Some(p.project), Some(p.binding))
                }
                // Historical records without a project still need an explicit
                // choice; an older advanced configuration must not be promoted.
                None if s.media_origins.is_empty() && s.notify_completion => (None, None),
                _ => return Ok(None),
            };
            Ok(Some(Self {
                bot: bot.clone(),
                connection_ref: reference.to_owned(),
                source,
                project,
                binding,
            }))
        })
    }

    fn matches(&self, current: &Self) -> bool {
        self.connection_ref == current.connection_ref
            && self.source == current.source
            && self.project == current.project
            && self.binding == current.binding
    }
}

impl Bot {
    /// Only returned to a host-negotiated private list projection.
    pub(super) fn workspace_offer(&self, reference: &str) -> io::Result<Option<Value>> {
        let Some(existing) =
            Existing::read(self)?.filter(|selected| selected.connection_ref == reference)
        else {
            return Ok(None);
        };
        Ok(existing
            .binding
            .map(|binding| json!({"source":existing.source,"existing":binding})))
    }
}

impl Manager {
    /// The selected local setup owns the sealed, existing catalogue lock on
    /// the host side through the subsequent Core commit. Only prove the
    /// original grant; this branch does not take the lock again or write state.
    pub(crate) fn write_workspace_selection(&self, reference: &str) -> io::Result<()> {
        let slot = pairing::key(reference, false).ok_or_else(pairing::changed)?;
        let bots = self.slots_for_target(Some(slot))?;
        let bot = pairing::selected(&bots, slot, reference)?;
        let receipt = bot
            .workspace_offer(reference)?
            .ok_or_else(pairing::changed)?;
        let path = std::env::var_os("WECODE_CHANNEL_SETUP_RECEIPT")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| setup::error("当前宿主未提供本机工作区确认。"))?;
        let mut file = OpenOptions::new().write(true).truncate(true).open(path)?;
        serde_json::to_writer(&mut file, &receipt)?;
        file.sync_all()
    }

    pub(super) fn workspace_candidates(&self) -> io::Result<Vec<Existing>> {
        self.slots()?
            .iter()
            .map(Existing::read)
            .filter_map(Result::transpose)
            .collect()
    }

    pub(super) fn choose_existing_project(
        &self,
        bots: &[Existing],
        offer: &Offer,
    ) -> io::Result<()> {
        eprintln!(
            "为尚未绑定的机器人选择当前目录后，你的私聊可使用本机 WeCode 已获准的工具。已有工作区不变；直接回车保留原设置。"
        );
        for (i, row) in bots.iter().enumerate() {
            let status = row
                .project
                .as_ref()
                .map(|p| safe_display(p))
                .unwrap_or_else(|| "尚未绑定工作区".into());
            eprintln!("{}  {} · {status}", i + 1, row.bot.label()?);
        }
        eprint!("选择机器人（直接回车取消）：");
        io::stderr().flush()?;
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        if line.trim().is_empty() {
            return Ok(());
        }
        let chosen = line
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| bots.get(i))
            .ok_or_else(|| setup::error("请选择列表中的机器人。"))?;
        self.apply_existing_project(chosen, offer)
    }

    fn apply_existing_project(&self, chosen: &Existing, offer: &Offer) -> io::Result<()> {
        let _catalogue = self.lock()?;
        let latest = self
            .slots_for_target(Some(&chosen.bot.key))?
            .iter()
            .find(|bot| bot.key == chosen.bot.key)
            .map(Existing::read)
            .transpose()?
            .flatten()
            .filter(|latest| chosen.matches(latest))
            .ok_or_else(|| setup::error("机器人配置已变化，请重新选择。未更改工作区。"))?;
        if let Some(path) = &latest.project
            && path != &offer.project
        {
            eprintln!("已保留这个机器人的工作区：{}", safe_display(path));
            return Ok(());
        }
        if pairing::key(&latest.connection_ref, false).is_none() {
            return Err(setup::error(
                "请先在这个机器人的详情中选择「确认现有连接」，再设置工作区。无需重新扫码。",
            ));
        }
        let settings = latest.bot.state.settings()?;
        offer.bind(&latest.bot.state, &settings, false)
    }
}

#[cfg(all(test, unix))]
mod tests;
