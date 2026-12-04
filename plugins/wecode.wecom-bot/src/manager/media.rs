//! A private local setting for an already-bound owner. A callback cannot
//! authorize its own download destination, change tools or bind a workspace.
use super::{Manager, setup, workspace::Existing};
use crate::media::Origins;
use std::io::{self, Write};

impl Manager {
    pub(super) fn choose_owner_media(&self, rows: &[Existing]) -> io::Result<()> {
        let owners: Vec<_> = rows.iter().filter(|r| r.binding.is_some()).collect();
        let selected = if let [one] = owners.as_slice() {
            *one
        } else {
            eprintln!("选择要设置图片来源的机器人：");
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
        let current = Origins::approved(&selected.bot.state.settings()?.media_origins)
            .map_err(|_| setup::error("现有图片来源无效。"))?
            .into_values();
        let shown = if current.is_empty() {
            "未允许".into()
        } else {
            current.join("、")
        };
        eprintln!("{} · 当前图片来源：{shown}", selected.bot.label()?);
        eprintln!(
            "仅填写你已核实的企微 HTTPS 下载来源，例如 https://cdn.example.com。不要粘贴带路径或密钥的下载链接。"
        );
        let input = read("输入新的来源替换原设置，- 清除，直接回车不改：")?;
        if input.is_empty() {
            return Ok(());
        }
        let origins = if input == "-" { vec![] } else { vec![input] };
        self.save_owner_media(selected, origins)?;
        eprintln!("已保存。下一张图片起生效，不用重启机器人。");
        Ok(())
    }

    pub(super) fn save_owner_media(
        &self,
        selected: &Existing,
        origins: Vec<String>,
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
            return Err(setup::error("机器人绑定已变化，未更改图片来源。"));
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
