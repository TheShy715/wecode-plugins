//! A private local setting for an already-bound owner. A callback cannot
//! authorize its own download destination, change tools or bind a workspace.
use super::{Manager, setup, workspace::Existing};
use crate::media::Origins;
mod grant;
use std::io::{self, Write};
impl Manager {
    pub(super) fn choose_owner_media(&self, rows: &[Existing], files: bool) -> io::Result<()> {
        let what = if files { "文件" } else { "图片" };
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
        let (values, png) = if files {
            let policy = selected.bot.state.input_file_policy(
                selected
                    .binding
                    .as_deref()
                    .ok_or_else(|| setup::error("请先绑定机器人。"))?,
            )?;
            (policy.origins, policy.png)
        } else {
            (selected.bot.state.settings()?.media_origins.clone(), false)
        };
        let current = Origins::approved(&values)
            .map_err(|_| setup::error("现有来源无效。"))?
            .into_values();
        let shown = if current.is_empty() {
            "未允许".into()
        } else {
            if files {
                format!(
                    "{}（{}）",
                    current.join("、"),
                    if png { "文本、PNG" } else { "仅文本" }
                )
            } else {
                current.join("、")
            }
        };
        eprintln!("{} · 当前{what}来源：{shown}", selected.bot.label()?);
        eprintln!(
            "仅填写你已核实的企微 HTTPS 下载来源，例如 https://cdn.example.com。不要粘贴带路径或密钥的下载链接。"
        );
        if files {
            eprintln!(
                "保存后允许接收这个来源的 UTF-8 文本（64 KiB 内）和静态 PNG 文件（512 KiB 内）；以前只允许文本的设置不会自动扩大。"
            );
        }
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
            return selected
                .bot
                .state
                .save_file_policy(&current.unwrap(), &origins);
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
