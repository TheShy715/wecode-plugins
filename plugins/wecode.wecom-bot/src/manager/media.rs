//! A private local setting for an already-bound owner. A callback cannot
//! authorize its own download destination, change tools or bind a workspace.
use super::{Manager, setup, workspace::Existing};
use crate::{config::StateDir, media::Origins};
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
const FILE_GRANT: &str = "input-file-origins-v1.json";
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileGrant {
    binding: String,
    origins: Vec<String>,
}
impl StateDir {
    pub(crate) fn input_file_origins(&self, binding: &str) -> io::Result<Vec<String>> {
        let grant: Option<FileGrant> = self.read(FILE_GRANT)?;
        Ok(grant
            .filter(|g| g.binding == binding)
            .map_or_else(Vec::new, |g| g.origins))
    }
}

impl Manager {
    pub(super) fn choose_owner_media(&self, rows: &[Existing], files: bool) -> io::Result<()> {
        let what = if files { "文本文件" } else { "图片" };
        let owners: Vec<_> = rows.iter().filter(|r| r.binding.is_some()).collect();
        let selected = if let [one] = owners.as_slice() {
            *one
        } else {
            eprintln!("选择要设置{what}来源的机器人：");
            for (i, row) in owners.iter().enumerate() {
                eprintln!("{}  {}", i + 1, row.bot.label()?);
            }
            let raw = read("序号（回车取消）：")?;
            if raw.is_empty() {
                return Ok(());
            }
            let i = raw.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
            i.and_then(|n| owners.get(n))
                .copied()
                .ok_or_else(|| setup::error("未找到这个机器人。"))?
        };
        let values = if files {
            selected.bot.state.input_file_origins(
                selected
                    .binding
                    .as_deref()
                    .ok_or_else(|| setup::error("请先绑定机器人。"))?,
            )?
        } else {
            selected.bot.state.settings()?.media_origins.clone()
        };
        let current = Origins::approved(&values)
            .map_err(|_| setup::error("现有来源无效。"))?
            .into_values();
        let shown = if current.is_empty() {
            "未允许".into()
        } else {
            current.join("、")
        };
        eprintln!("{} · 当前{what}来源：{shown}", selected.bot.label()?);
        eprintln!(
            "仅填写你已核实的企微 HTTPS 下载来源，例如 https://cdn.example.com。不要粘贴带路径或密钥的下载链接。"
        );
        let input = read("输入新的来源替换原设置，- 清除，直接回车不改：")?;
        if input.is_empty() {
            return Ok(());
        }
        let origins = if input == "-" { vec![] } else { vec![input] };
        if files {
            self.save_origins(selected, origins, true)?;
        } else {
            self.save_owner_media(selected, origins)?;
        }
        eprintln!("已保存。下一条{what}消息起生效，不用重启机器人。");
        Ok(())
    }

    pub(super) fn save_owner_media(
        &self,
        selected: &Existing,
        origins: Vec<String>,
    ) -> io::Result<()> {
        self.save_origins(selected, origins, false)
    }
    pub(super) fn save_origins(
        &self,
        selected: &Existing,
        origins: Vec<String>,
        files: bool,
    ) -> io::Result<()> {
        // Neither browsing the menu nor a stale/advanced selection grants ownership.
        // Validate and reread under the same catalogue lock used by unbind/rebind.
        let origins = Origins::approved(&origins)
            .map_err(|_| {
                setup::error("请输入完整的 HTTPS 来源，不含路径、参数或账号。未更改设置。")
            })?
            .into_values();
        let _catalogue = self.lock()?;
        let mut settings = selected.bot.state.settings()?;
        let current = selected.bot.state.channel_binding(&settings)?;
        if current.is_none() || current != selected.binding || settings.allowed_group.is_some() {
            return Err(setup::error("机器人绑定已变化，未更改来源。"));
        }
        if files {
            return selected.bot.state.write(
                FILE_GRANT,
                &FileGrant {
                    binding: current.unwrap(),
                    origins,
                },
            );
        }
        settings.media_origins = origins;
        selected
            .bot
            .state
            .write(selected.bot.state.settings_name(), &settings)
    }
}

fn read(prompt: &str) -> io::Result<String> {
    eprint!("{prompt}");
    io::stderr().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_owned())
}
