//! Bounded, read-only user-facing projection. Do not expose connection IDs or credentials.
use super::Bot;
use serde_json::{Value, json};
use std::io;

pub(super) fn unavailable(key: &str, name: &str) -> Value {
    json!({"key":key,"label":name,"status":"状态暂不可用",
        "detail":"无法读取这个机器人的本机状态。请稍后再试。","actions":[],"sessions":[]})
}

impl Bot {
    pub(super) fn panel_row(&self, workspace: bool, selected: bool) -> io::Result<Value> {
        self.pairing_view(|reference| self.panel_row_for(reference, workspace, selected))
    }

    fn panel_row_for(&self, reference: &str, workspace: bool, selected: bool) -> io::Result<Value> {
        let status = self.status()?;
        let configured = status["configured"] == true;
        let running = status["running"] == true;
        let wanted = status["start_requested"] == true;
        let phase = match (status["phase"].as_str(), running, wanted) {
            (Some("authorization_required"), _, _) => "已解绑",
            (_, true, false) => "正在停止",
            (Some("online"), true, true) => "在线",
            (Some("reconnecting"), true, true) => "正在重连",
            (Some("displaced"), false, _) => "连接被替换",
            (Some("unauthorized"), false, _) => "认证失败",
            (_, _, true) => "正在连接",
            _ => "已停止",
        };
        let confirmed = super::pairing::key(reference, false).is_some();
        let actions: &[&str] = if !configured {
            &[]
        } else if !confirmed {
            &["confirm_current"]
        } else if running && !wanted {
            &[]
        } else if wanted {
            &["stop", "rename"]
        } else {
            &["start", "rename", "unbind"]
        };
        let mut actions = actions.to_vec();
        if selected && confirmed && configured && !running && !wanted {
            actions.push("replace_credentials");
        }
        let sessions: Vec<_> = status["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|s| {
                let mut view =
                    json!({"label":s["name"],"context_id":s["threadId"],"task_id":s["runId"]});
                if s["mode"] == "tools" {
                    view["mode"] = json!("tools")
                }
                view
            })
            .collect();
        let offer = if workspace && confirmed {
            self.workspace_offer(reference)?
        } else {
            None
        };
        let detail = if !configured {
            "历史保留在会话目录。可在「本机设置」中重新扫码或手填绑定。".into()
        } else {
            let workspace = self.state.workspace_label(&self.state.settings()?)?;
            let project = workspace.map_or_else(
                || "未绑定工作区".into(),
                |p| {
                    if offer.is_some() {
                        format!("初始工作区：{p}")
                    } else {
                        format!("工作区：{p}")
                    }
                },
            );
            let next = match (phase, sessions.is_empty()) {
                _ if !confirmed => "确认现有连接后可管理，无需重新配对。",
                ("认证失败", _) => "请停止并重新绑定凭据。",
                ("连接被替换", _) => "请先关闭其他使用同一机器人的连接。",
                _ if status["sessions_unavailable"] == true => {
                    "会话列表暂时无法完整读取，请稍后再试。"
                }
                (_, true) => "等待首次消息",
                _ => "选择下方会话即可继续对话。",
            };
            format!("{project} · {next}")
        };
        let mut row = json!({
            "key":reference,"label":status["name"],"status":phase,"online":phase=="在线",
            "detail":detail,"actions":actions,"sessions":sessions
        });
        if let Some(offer) = offer {
            row["workspace"] = offer;
        }
        Ok(row)
    }
}
