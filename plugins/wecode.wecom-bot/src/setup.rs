//! Local-only onboarding. The QR response proves control of a bot, not the
//! identity of the person who will message it. Bind that identity separately.
pub(crate) mod browser;
mod qr;
#[cfg(unix)]
pub(crate) mod terminal;

use crate::{
    config::Settings,
    reply::MessageScope,
    wire::{self, Endpoint, Event, Status},
};
use serde_json::Value;
use std::{io, time::Duration};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

#[derive(Debug)]
pub(crate) struct Message(String);

impl std::fmt::Display for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Message {}

pub(crate) fn error(message: impl Into<String>) -> io::Error {
    io::Error::other(Message(message.into()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Scan,
    Manual,
    Advanced,
    ExistingProject,
    OwnerMedia,
    OwnerFiles,
}

pub(crate) fn select(has_existing: bool, has_owner: bool) -> io::Result<Mode> {
    choose(
        io::stdin().lock(),
        io::stderr().lock(),
        has_existing,
        has_owner,
    )
}

fn choose(
    mut input: impl io::BufRead,
    mut output: impl io::Write,
    has_existing: bool,
    has_owner: bool,
) -> io::Result<Mode> {
    writeln!(
        output,
        "1  企业微信扫码（默认）\n2  手填 Bot ID 和 Secret\n3  高级手填（自定义范围）"
    )?;
    if has_existing {
        writeln!(output, "4  已配对机器人：查看或启用工作区（不用重新扫码）")?;
    }
    if has_owner {
        writeln!(
            output,
            "5  已配对机器人：管理图片来源\n6  已配对机器人：管理文件来源（文本、PNG）"
        )?;
    }
    let choices = if has_owner {
        "1/2/3/4/5/6"
    } else if has_existing {
        "1/2/3/4"
    } else {
        "1/2/3"
    };
    let mut choice = String::new();
    loop {
        write!(output, "输入一个数字后按 Enter [{choices}，默认 1]：")?;
        output.flush()?;
        choice.clear();
        if input.read_line(&mut choice)? == 0 {
            return Err(error("已取消设置。"));
        }
        match choice.trim() {
            "" | "1" | "１" => return Ok(Mode::Scan),
            "2" | "２" => return Ok(Mode::Manual),
            "3" | "３" => return Ok(Mode::Advanced),
            "4" | "４" if has_existing => return Ok(Mode::ExistingProject),
            "5" | "５" if has_owner => return Ok(Mode::OwnerMedia),
            "6" | "６" if has_owner => return Ok(Mode::OwnerFiles),
            _ => writeln!(output, "只输入一个数字：{choices}。")?,
        }
    }
}

pub(crate) fn manual() -> io::Result<(String, Zeroizing<String>)> {
    let id = rpassword::prompt_password("Bot ID（不回显）：")?;
    let secret = Zeroizing::new(rpassword::prompt_password("Bot Secret（不回显）：")?);
    if !Settings::valid_id(&id) || !crate::bridge::valid_id(&id) {
        return Err(error("Bot ID 格式无效，请检查是否复制完整。"));
    }
    if !Settings::valid_secret(&secret) {
        return Err(error("Bot Secret 为空或格式无效。"));
    }
    Ok((id, secret))
}

pub(crate) fn basic(
    mode: Mode,
    can_add: impl Fn(&str) -> io::Result<()>,
) -> io::Result<(String, Zeroizing<String>, String)> {
    // The manual password prompt is synchronous. Leave its original terminal
    // interrupt behavior intact, then handle Ctrl+C across both async phases.
    let supplied = match mode {
        Mode::Scan => None,
        Mode::Manual => Some(manual()?),
        Mode::Advanced | Mode::ExistingProject | Mode::OwnerMedia | Mode::OwnerFiles => {
            return Err(error("无效的基本配置模式。"));
        }
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(until_cancel(
            async {
                let (id, secret) = match supplied {
                    Some(value) => value,
                    None => qr::acquire().await?,
                };
                if (!Settings::valid_id(&id) || !crate::bridge::valid_id(&id))
                    || !Settings::valid_secret(&secret)
                {
                    return Err(error("企微返回的机器人凭据格式无效。"));
                }
                can_add(&id)?;
                let owner = pair(Endpoint::official(), &id, &secret).await?;
                Ok((id, secret, owner))
            },
            tokio::signal::ctrl_c(),
        ))
}

async fn until_cancel<T>(
    operation: impl Future<Output = io::Result<T>>,
    cancel: impl Future<Output = io::Result<()>>,
) -> io::Result<T> {
    tokio::select! {
        biased;
        interrupted = cancel => {
            interrupted?;
            Err(error("已取消设置，未保存新配置。"))
        }
        result = operation => result,
    }
}

fn owner(frame: &Value, bot: &str, generation: u64, command: &str) -> Option<String> {
    let body = &frame["body"];
    if frame["cmd"] != "aibot_msg_callback"
        || body["msgtype"] != "text"
        || !bool::from(
            body["text"]["content"]
                .as_str()?
                .as_bytes()
                .ct_eq(command.as_bytes()),
        )
    {
        return None;
    }
    let scope = MessageScope::from_callback(bot, body, generation).ok()?;
    if scope.is_group()
        || !Settings::valid_id(scope.sender())
        || !crate::bridge::valid_id(scope.sender())
    {
        return None;
    }
    Some(scope.sender().to_owned())
}

async fn pair(endpoint: Endpoint, id: &str, secret: &str) -> io::Result<String> {
    pair_display(endpoint, id, secret, (), |code| {
        eprintln!("正在等待本人配对。请用你自己的企业微信账号私聊机器人，发送下面的一次性命令；收到后会自动返回。Ctrl+C 取消。不要发送到群里或分享截图。\n{code}");
    }).await
}

async fn pair_display(
    endpoint: Endpoint,
    id: &str,
    secret: &str,
    reservation: impl Send + 'static,
    ready: impl FnMut(&str),
) -> io::Result<String> {
    let mut nonce = Zeroizing::new([0_u8; 16]);
    getrandom::fill(&mut *nonce).map_err(|_| error("无法生成安全的配对码。"))?;
    let command = Zeroizing::new(format!("/pair {:032x}", u128::from_be_bytes(*nonce)));
    pair_with(
        endpoint,
        id,
        secret,
        &command,
        Duration::from_secs(180),
        reservation,
        ready,
    )
    .await
}

async fn pair_with(
    endpoint: Endpoint,
    id: &str,
    secret: &str,
    command: &str,
    deadline: Duration,
    reservation: impl Send + 'static,
    mut ready: impl FnMut(&str),
) -> io::Result<String> {
    let (wire, mut events) = wire::spawn_guarded(endpoint, id.into(), secret.into(), reservation);
    let result = tokio::time::timeout(deadline, async {
        let mut prompted = false;
        while let Some(event) = events.recv().await {
            match event {
                Event::Status(Status::Online(_)) if !prompted => {
                    ready(command);
                    prompted = true;
                }
                Event::Callback { generation, frame }
                    if prompted && wire.is_current(generation) =>
                {
                    if let Some(sender) = owner(&frame, id, generation, command) {
                        return Ok(sender);
                    }
                }
                Event::Status(Status::Unauthorized(code)) => {
                    return Err(error(format!(
                        "企微拒绝机器人连接（错误码 {code}），请确认是 API 长连接机器人。"
                    )));
                }
                Event::Status(Status::Displaced) => {
                    return Err(error("企微连接已被其他连接替换，未完成配对。"));
                }
                Event::Status(Status::Offline(_)) => break,
                _ => {}
            }
        }
        Err(error("企微连接已断开，未完成配对。"))
    })
    .await;
    wire.stop();
    // Wait for this temporary subscriber to release the socket; the
    // supervised service must not compete with it for the same bot.
    while events.recv().await.is_some() {}
    result.map_err(|_| error("本人配对超时，未保存新配置。"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::json;
    use tokio::net::TcpListener;
    use tokio_tungstenite::{accept_async, tungstenite::Message};

    #[tokio::test]
    async fn cancellation_drops_the_pending_setup_and_success_returns_normally() {
        let (started, waiting) = tokio::sync::oneshot::channel();
        let (released, dropped) = tokio::sync::oneshot::channel::<()>();
        let setup = async {
            let kept_alive = released;
            started.send(()).unwrap();
            std::future::pending::<()>().await;
            drop(kept_alive);
            Ok(())
        };
        let interrupt = async {
            waiting.await.unwrap();
            Ok(())
        };
        let err = until_cancel(setup, interrupt).await.unwrap_err();
        assert_eq!(err.to_string(), "已取消设置，未保存新配置。");
        assert!(dropped.await.is_err());
        assert_eq!(
            until_cancel(async { Ok(7) }, std::future::pending())
                .await
                .unwrap(),
            7
        );
    }

    #[test]
    fn menu_accepts_fullwidth_and_reprompts_after_multiple_digits() {
        let mut output = Vec::new();
        assert_eq!(
            choose("123\n２\n".as_bytes(), &mut output, false, false).unwrap(),
            Mode::Manual
        );
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("只输入一个数字"));
        assert_eq!(output.matches("输入一个数字后按 Enter").count(), 2);
        assert_eq!(
            choose(b"\n".as_slice(), io::sink(), false, false).unwrap(),
            Mode::Scan
        );
        assert_eq!(
            choose("３\n".as_bytes(), io::sink(), false, false).unwrap(),
            Mode::Advanced
        );
        assert!(choose(b"".as_slice(), io::sink(), false, false).is_err());
    }

    #[tokio::test]
    async fn pairing_ignores_first_sender_wrong_bot_and_groups() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = Endpoint::loopback(listener.local_addr().unwrap()).unwrap();
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let initial: Value =
                serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap())
                    .unwrap();
            assert_eq!(initial["cmd"], "aibot_subscribe");
            socket
                .send(Message::Text(
                    json!({"headers": initial["headers"],"errcode":0}).to_string(),
                ))
                .await
                .unwrap();
            for (n, bot, user, chat, text) in [
                (1, "fixture.bot", "unknown", "single", "hello"),
                (2, "fixture.bot", "unknown", "group", "/pair fixture"),
                (3, "another.bot", "unknown", "single", "/pair fixture"),
                (4, "fixture.bot", "owner", "single", "/pair fixture"),
            ] {
                let frame = json!({"cmd":"aibot_msg_callback","headers":{"req_id":format!("r{n}")},"body":{
                    "aibotid":bot,"from":{"userid":user},"chattype":chat,"chatid":"group.fixture",
                    "msgid":format!("m{n}"),"msgtype":"text","text":{"content":text}}});
                socket.send(Message::Text(frame.to_string())).await.unwrap();
            }
            assert!(
                !matches!(socket.next().await, Some(Ok(Message::Text(_)))),
                "pairing sent application traffic"
            );
        });
        let owner = pair_with(
            endpoint,
            "fixture.bot",
            "secret",
            "/pair fixture",
            Duration::from_secs(2),
            (),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(owner, "owner");
        peer.await.unwrap();
    }
}
