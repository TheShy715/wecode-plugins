//! Local pairing only. Store the host-issued ticket separately so older plugin
//! versions still read their original settings. No management/chat command writes it.
use super::{Bot, Manager};
use crate::{
    bridge,
    config::{Settings, StateDir},
    setup,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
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
        state.write(
            RECORD,
            &Saved::Owner(Project {
                source: source.clone(),
                binding: existing.clone().unwrap_or_else(|| self.ticket.clone()),
                project: self.project.clone(),
            }),
        )?;
        // Host publishes only after a successful exit and exact selection readmission.
        // A failed setup can be finished with the same stored ticket from this folder.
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
    source: String,
    project: Option<PathBuf>,
    pub(super) binding: Option<String>,
}

impl Manager {
    pub(super) fn workspace_candidates(&self) -> io::Result<Vec<Existing>> {
        let mut eligible = Vec::new();
        for bot in self.slots()? {
            if !bot.state.configured()? {
                continue;
            }
            let s = bot.state.settings()?;
            // Legacy advanced configurations with an explicit tool list/group or
            // other non-basic policy are not migrated. Ambiguous historical empty
            // lists get an explicit choice; never widen them on upgrade or start.
            if s.allowed_tools.is_empty() && s.allowed_group.is_none() {
                let source = source(&s);
                let (project, binding) = match bot.state.read::<Saved>(RECORD)? {
                    Some(Saved::Owner(p)) if p.source == source && canonical_ticket(&p.binding) => {
                        (Some(p.project), Some(p.binding))
                    }
                    // An unbound older configuration with media/other policy is not an
                    // ordinary owner. Adding an origin must never promote it.
                    None if s.media_origins.is_empty() && s.notify_completion => (None, None),
                    _ => continue,
                };
                eligible.push(Existing {
                    bot,
                    source,
                    project,
                    binding,
                });
            }
        }
        Ok(eligible)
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
        let _catalogue = self.lock()?;
        let latest = self
            .workspace_candidates()?
            .into_iter()
            .find(|row| row.bot.key == chosen.bot.key && row.source == chosen.source)
            .ok_or_else(|| setup::error("机器人配置已变更，未绑定工作区。"))?;
        if let Some(path) = &latest.project
            && path != &offer.project
        {
            eprintln!("已保留这个机器人的工作区：{}", safe_display(path));
            return Ok(());
        }
        let settings = latest.bot.state.settings()?;
        offer.bind(&latest.bot.state, &settings, false)
    }
}

#[cfg(all(test, unix))]
mod tests;
