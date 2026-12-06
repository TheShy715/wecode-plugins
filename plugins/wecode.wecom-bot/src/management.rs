use crate::{
    config::StateDir,
    manager::{self, Manager},
};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Read, Write},
    path::Path,
};

const PACKAGE: &str = "wecode.wecom-bot";
const SERVICE: &str = "wecom.bot.management";
const MAX_FRAME: u64 = 1024 * 1024;

pub fn run() -> Result<(), String> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args
        .iter()
        .map(|s| s.to_str())
        .collect::<Option<Vec<_>>>()
        .ok_or("invalid command arguments")?
        .as_slice()
    {
        [] => {
            let path = std::env::var_os("WECODE_PLUGIN_DATA_DIR")
                .ok_or("managed state directory was not granted")?;
            let state = StateDir::open(Path::new(&path)).map_err(|e| e.to_string())?;
            serve(&state, io::stdin().lock(), io::stdout().lock())
                .map_err(|_| "invalid management protocol or closed host pipe".into())
        }
        [
            op @ ("--wecode-local-setup"
            | "--wecode-local-web-setup"
            | "--wecode-local-terminal-setup"),
        ] => {
            let path = std::env::var_os("WECODE_PLUGIN_DATA_DIR")
                .ok_or("managed state directory was not granted")?;
            let state = StateDir::open(Path::new(&path)).map_err(|_| "本机私有配置目录不可用。")?;
            let manager = Manager::new(state);
            (if *op == "--wecode-local-terminal-setup" {
                #[cfg(unix)]
                {
                    match (
                        std::env::var("WECODE_SELECTED_SETUP_ACTION"),
                        std::env::var("WECODE_SELECTED_SETUP_ROW"),
                    ) {
                        (Ok(action), Ok(row)) => manager.setup_selected_terminal(&action, &row),
                        _ => Err(crate::setup::error("本机选中对象不完整，未打开私密设置。")),
                    }
                }
                #[cfg(not(unix))]
                {
                    Err(crate::setup::error("本机终端不支持这项私密设置。"))
                }
            } else if *op == "--wecode-local-setup"
                && let Some(target) = std::env::var_os("WECODE_CHANNEL_SETUP_TARGET")
            {
                target
                    .to_str()
                    .ok_or_else(|| io::Error::other("invalid workspace selection"))
                    .and_then(|target| manager.write_workspace_selection(target))
            } else if *op == "--wecode-local-web-setup" {
                match (
                    std::env::var("WECODE_SELECTED_SETUP_ACTION"),
                    std::env::var("WECODE_SELECTED_SETUP_ROW"),
                    std::env::var_os("WECODE_SELECTED_SETUP_READY"),
                ) {
                    (Ok(action), Ok(row), Some(_)) => manager.setup_selected_browser(&action, &row),
                    (
                        Err(std::env::VarError::NotPresent),
                        Err(std::env::VarError::NotPresent),
                        None,
                    ) => manager.setup_browser(),
                    _ => Err(crate::setup::error("本机选中对象不完整，未打开私密设置。")),
                }
            } else {
                manager.setup()
            })
            .map_err(|e| {
                e.get_ref()
                    .and_then(|cause| cause.downcast_ref::<crate::setup::Message>())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "无法读取终端、配置无效或连接正在使用，未保存设置。".into())
            })
        }
        ["--wecode-background", endpoint] => {
            let port = endpoint
                .strip_prefix("http://127.0.0.1:")
                .and_then(|port| port.parse::<u16>().ok())
                .filter(|port| *port > 0)
                .ok_or("invalid supervised host address")?;
            let path = std::env::var_os("WECODE_PLUGIN_DATA_DIR")
                .ok_or("managed state directory was not granted")?;
            let state =
                StateDir::open(Path::new(&path)).map_err(|_| "managed state unavailable")?;
            run_background(state, port)
        }
        #[cfg(feature = "fixture")]
        ["serve-fixture", "--state", state, "--peer", peer] => {
            let state = StateDir::open(Path::new(state)).map_err(|e| e.to_string())?;
            let peer = peer.parse().map_err(|_| "invalid fixture loopback peer")?;
            let endpoint = crate::wire::Endpoint::loopback(peer).map_err(str::to_owned)?;
            crate::runner::serve(state, endpoint).map_err(str::to_owned)
        }
        _ => Err(
            "use the installed wecode plugins setup command or the plugin management panel".into(),
        ),
    }
}

fn run_background(state: StateDir, port: u16) -> Result<(), String> {
    if !state
        .background_enabled()
        .map_err(|_| "managed state unavailable")?
    {
        return Err("background service is not locally enabled".into());
    }
    let mut input = io::stdin().lock();
    let mut line = Vec::new();
    input
        .by_ref()
        .take(MAX_FRAME + 2)
        .read_until(b'\n', &mut line)
        .map_err(|_| "background handshake failed")?;
    if line.last() != Some(&b'\n') || line.len() as u64 > MAX_FRAME + 1 {
        return Err("background handshake failed".into());
    }
    let frame: Value = serde_json::from_slice(&line).map_err(|_| "background handshake failed")?;
    let message = &frame["message"];
    let provider = &message["provider"];
    if frame["version"] != 1
        || message["kind"] != "initialize"
        || message["package_version"] != env!("CARGO_PKG_VERSION")
        || !compatible(provider, "wecode.wecom-bot.background")
    {
        return Err("background handshake mismatch".into());
    }
    let mut output = io::stdout().lock();
    writeln!(
        output,
        "{}",
        json!({"version":1,"message":{"kind":"ready",
        "provider":provider,"package_version":env!("CARGO_PKG_VERSION")}})
    )
    .and_then(|()| output.flush())
    .map_err(|_| "background handshake failed")?;
    drop(output);
    drop(input);
    let (texts, eof) = crate::operator::listen(provider.clone());
    manager::serve(state, port, eof, texts).map_err(str::to_owned)
}

fn compatible(provider: &Value, service: &str) -> bool {
    provider["package"] == PACKAGE
        && provider["service"] == service
        && provider["api_major"] == 1
        && provider["artifact"].as_str().is_some_and(|s| !s.is_empty())
        && provider["process_generation"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid management frame")
}

fn outcome(state: &StateDir, request: &Value) -> Value {
    let arguments = &request["arguments"];
    if request["method"] == "management.list" {
        if !arguments
            .as_object()
            .is_some_and(|fields| fields.is_empty())
        {
            return invalid_action();
        }
        let manager = Manager::new(state.clone());
        let workspace = std::env::var("WECODE_CHANNEL_WORKSPACE_VIEW").as_deref() == Ok("1");
        let selected = std::env::var("WECODE_SELECTED_SETUP_VIEW").as_deref() == Ok("1");
        let view = if workspace || selected {
            manager.panel_mode(workspace, selected)
        } else {
            manager.panel()
        };
        return match view {
            Ok(value) => json!({"status":"succeeded","value":value}),
            Err(_) => {
                json!({"status":"failed","code":"state_unavailable","message":"无法读取机器人管理列表。"})
            }
        };
    }
    let (op, input) = if request["method"] == "wecom_bot_manage" {
        (arguments["operation"].as_str(), arguments)
    } else if request["method"] == "command.run" && arguments["package"] == PACKAGE {
        let input = &arguments["input"];
        let op = match arguments["command"].as_str() {
            Some("wecom-bot.manage") => input["operation"].as_str(),
            Some("wecom-bot.list") => Some("list"),
            Some("wecom-bot.status") => Some("status"),
            Some("wecom-bot.start") => Some("start"),
            Some("wecom-bot.stop") => Some("stop"),
            _ => None,
        };
        (op, input)
    } else {
        return invalid_action();
    };
    let Some(op @ ("list" | "status" | "start" | "stop" | "rename" | "unbind" | "confirm_current")) =
        op
    else {
        return invalid_action();
    };
    if op == "confirm_current" && request["method"] != "command.run" {
        return invalid_action();
    }
    if !input.is_null()
        && !input.as_object().is_some_and(|fields| {
            fields.iter().all(|(name, value)| match name.as_str() {
                "operation" => value.as_str() == Some(op),
                "bot_key" => op == "status" && value.as_str().is_some_and(|s| s.len() <= 71),
                "connection_ref" => {
                    matches!(
                        op,
                        "start" | "stop" | "rename" | "unbind" | "confirm_current"
                    ) && value.as_str().is_some_and(|s| s.len() <= 128)
                }
                "name" => op == "rename" && value.as_str().is_some(),
                _ => false,
            })
        })
    {
        return invalid_action();
    }
    let manager = Manager::new(state.clone());
    let target = if op == "status" {
        input["bot_key"].as_str()
    } else {
        input["connection_ref"].as_str()
    };
    if op == "start"
        && target.is_none()
        && manager
            .list()
            .ok()
            .and_then(|v| v["bots"].as_array().map(Vec::len))
            == Some(0)
    {
        return json!({"status":"failed","code":"setup_required","message":"请先在本机添加机器人。不要把 Bot Secret 发送到聊天。"});
    }
    match manager.call(op, target, input["name"].as_str()) {
        Ok(Some(value)) => json!({"status":"succeeded","value":value}),
        Ok(None) => {
            json!({"status":"failed","code":"bot_required","message":"请先在机器人列表中选择要操作的机器人。"})
        }
        Err(error) => {
            // Only allow intentionally authored local messages, not raw filesystem/HTTP errors.
            if let Some(reason) = error
                .get_ref()
                .and_then(|e| e.downcast_ref::<crate::setup::Message>())
            {
                json!({"status":"failed","code":"invalid_action","message":reason.to_string()})
            } else {
                json!({"status":"failed","code":"state_unavailable","message":"暂时无法读取或更新机器人状态，请刷新列表后再试。"})
            }
        }
    }
}

fn invalid_action() -> Value {
    json!({"status":"failed","code":"invalid_argument","message":"这个操作或输入不受支持。请从机器人列表操作，不要在此输入密钥。"})
}

pub fn serve(state: &StateDir, mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    let mut bound = None;
    loop {
        let mut line = Vec::new();
        if input
            .by_ref()
            .take(MAX_FRAME + 2)
            .read_until(b'\n', &mut line)?
            == 0
        {
            return Ok(());
        }
        if line.last() != Some(&b'\n') || line.len() as u64 > MAX_FRAME + 1 {
            return Err(invalid());
        }
        let frame: Value = serde_json::from_slice(&line).map_err(|_| invalid())?;
        let message = &frame["message"];
        if frame["version"] != 1 {
            return Err(invalid());
        }
        let reply = match message["kind"].as_str() {
            Some("initialize")
                if bound.is_none()
                    && compatible(&message["provider"], SERVICE)
                    && message["package_version"] == env!("CARGO_PKG_VERSION") =>
            {
                let provider = message["provider"].clone();
                bound = Some(provider.clone());
                json!({"kind":"ready","provider":provider,"package_version":env!("CARGO_PKG_VERSION")})
            }
            Some("call") => {
                let request = &message["request"];
                let address = &request["address"];
                if !address["call"].is_object()
                    || !compatible(&address["provider"], SERVICE)
                    || bound
                        .as_ref()
                        .is_some_and(|provider| provider != &address["provider"])
                {
                    return Err(invalid());
                }
                // A normal one-shot managed command starts with Call. A grouped
                // service may send Initialize first; both bind this exact provider.
                bound.get_or_insert_with(|| address["provider"].clone());
                json!({"kind":"result","address":address,"outcome":outcome(state, request)})
            }
            _ => return Err(invalid()),
        };
        serde_json::to_writer(&mut output, &json!({"version":1,"message":reply}))?;
        output.write_all(b"\n")?;
        output.flush()?;
    }
}
