use crate::config::StateDir;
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
        ["--wecode-local-setup"] => {
            let path = std::env::var_os("WECODE_PLUGIN_DATA_DIR")
                .ok_or("managed state directory was not granted")?;
            let state = StateDir::open(Path::new(&path)).map_err(|_| "本机私有配置目录不可用。")?;
            state.configure(None).map_err(|e| {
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
    let (closed, eof) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        // Background protocol has no further frames. Unexpected bytes, a
        // broken pipe or EOF all close the operator-authorized connection.
        let mut unexpected = [0u8];
        let _ = input.read(&mut unexpected);
        let _ = closed.send(());
    });
    crate::runner::serve_managed(state, port, eof).map_err(str::to_owned)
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
    if request["method"] == "wecom_bot_manage" {
        return run_action(state, operation(arguments));
    }
    let input = &arguments["input"];
    let empty = input.is_null() || input.as_object().is_some_and(|v| v.is_empty());
    let command = match arguments["command"].as_str() {
        Some("wecom-bot.manage") => operation(input),
        direct if empty => direct,
        _ => None,
    };
    if request["method"] != "command.run" || arguments["package"] != PACKAGE {
        return invalid_action();
    }
    run_action(state, command)
}

fn operation(input: &Value) -> Option<&'static str> {
    if input.as_object()?.len() != 1 {
        return None;
    }
    match input["operation"].as_str()? {
        "status" => Some("wecom-bot.status"),
        "start" => Some("wecom-bot.start"),
        "stop" => Some("wecom-bot.stop"),
        _ => None,
    }
}

fn invalid_action() -> Value {
    json!({"status":"failed","code":"invalid_argument","message":"Unsupported management request. Do not enter credentials here."})
}

fn run_action(state: &StateDir, command: Option<&str>) -> Value {
    if command == Some("wecom-bot.start") && matches!(state.configured(), Ok(false)) {
        return json!({"status":"failed","code":"setup_required","message":"首次连接需先在本机终端运行 wecode plugins setup wecode.wecom-bot。不要把 Bot Secret 发送到聊天。"});
    }
    let result = match command {
        Some("wecom-bot.status") => state.status(),
        Some("wecom-bot.start") => state
            .enable_background()
            .map(|()| json!({"start_requested":true})),
        Some("wecom-bot.stop") => state
            .disable_background()
            .and_then(|()| state.request_stop())
            .map(|requested| json!({"background_disabled":true,"stop_requested":requested})),
        _ => return invalid_action(),
    };
    match result {
        Ok(value) => json!({"status":"succeeded","value":value}),
        Err(_) => {
            json!({"status":"failed","code":"state_unavailable","message":"Private connection state could not be read or updated."})
        }
    }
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
