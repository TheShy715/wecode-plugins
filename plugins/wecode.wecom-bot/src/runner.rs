//! Explicitly started channel worker. No trigger listens without local configuration.

use crate::{
    bridge::{Bridge, GroupGrant, Inbound, Policy, Prepared, Reply, State},
    config::{Phase, StateDir},
    media::{Attachment, Delivery, Kind},
    notifications::Notifications,
    reply::{ReplyTarget, STREAM_BYTES},
    wire::{self, Endpoint, Event, Status, Wire},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{future::Future, io, sync::Arc, time::Duration};
use tokio::{
    task::JoinSet,
    time::{Instant, interval, sleep},
};

const MAX_CALLBACKS: usize = 8;
const REPLY_WAIT: Duration = Duration::from_secs(15);

#[cfg(feature = "fixture")]
pub fn serve(state: StateDir, endpoint: Endpoint) -> Result<(), &'static str> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "failed to initialize channel runtime")?;
    rt.block_on(run(state, endpoint, None, async {
        let _ = tokio::signal::ctrl_c().await;
    }))
    .map_err(|_| "channel stopped because local state or its approved host is unavailable")
}

pub fn serve_managed(
    state: StateDir,
    port: u16,
    eof: tokio::sync::oneshot::Receiver<()>,
) -> Result<(), &'static str> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "failed to initialize channel runtime")?;
    rt.block_on(run(state, Endpoint::official(), Some(port), async {
        let _ = eof.await;
    }))
    .map_err(|_| "managed channel stopped because private state or its host is unavailable")
}

pub async fn run(
    state: StateDir,
    endpoint: Endpoint,
    host_port: Option<u16>,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()> {
    let _runner_lock = state.acquire_runner()?;
    let mut settings = state.settings()?;
    #[cfg(feature = "fixture")]
    let endpoint = match settings.fixture_peer {
        Some(address) => Endpoint::loopback(address).map_err(io::Error::other)?,
        None => endpoint,
    };
    let port = host_port
        .or(settings.host_port)
        .filter(|port| *port != 0)
        .ok_or_else(|| io::Error::other("expected an approved local task host"))?;
    let allowed = Arc::new(Scope {
        bot: settings.bot_id.clone(),
        user: settings.private_user.clone(),
        group: settings.allowed_group.clone(),
    });
    let group = allowed.group.as_ref().map(|chat_id| GroupGrant {
        chat_id: chat_id.to_owned(),
        senders: vec![allowed.user.clone()],
        shared: false,
    });
    let bridge = Arc::new(
        Bridge::open(
            &state.path().join("events.sqlite"),
            &format!("http://127.0.0.1:{port}"),
            Policy {
                instance: "local".into(),
                bot: allowed.bot.clone(),
                allowed_users: vec![allowed.user.clone()],
                groups: group.into_iter().collect(),
            },
        )
        .and_then(|bridge| bridge.with_allowed_tools(std::mem::take(&mut settings.allowed_tools)))
        .map_err(|_| io::Error::other("invalid task bridge configuration"))?,
    );
    let id = format!("{:032x}", fastrand::u128(..));
    state.report(&id, Phase::Connecting)?;
    let (wire, mut events) = wire::spawn(
        endpoint,
        std::mem::take(&mut settings.bot_id),
        std::mem::take(&mut settings.secret),
    );
    let wire = StopOnDrop(wire);
    let mut notifications = Notifications::new(settings.notify_completion);
    let mut jobs = JoinSet::new();
    let mut control = JoinSet::new();
    let mut refusals = JoinSet::new();
    let mut check_stop = interval(Duration::from_millis(150));
    tokio::pin!(shutdown);
    let result = loop {
        tokio::select! {
            biased;
            _ = &mut shutdown => break Ok(()),
            _ = check_stop.tick() => {
                notifications.reap();
                match state.stop_requested(&id) {
                    Ok(true) => break Ok(()),
                    Err(error) => break Err(error),
                    Ok(false) => {}
                }
            }
            job = jobs.join_next(), if !jobs.is_empty() => {
                if let Some(Ok(Some((input, target, admitted)))) = job {
                    notifications.track(bridge.clone(), input, target, &admitted);
                }
            },
            _ = control.join_next(), if !control.is_empty() => {},
            _ = refusals.join_next(), if !refusals.is_empty() => {},
            event = events.recv() => {
                match event {
                    Some(Event::Status(status)) => {
                        let (phase, ended) = match status {
                            Status::Connecting => (Phase::Connecting, false),
                            Status::Online(_) => (Phase::Online, false),
                            Status::Reconnecting { .. } => (Phase::Reconnecting, false),
                            Status::Displaced => (Phase::Displaced, true),
                            Status::Unauthorized(_) => (Phase::Unauthorized, true),
                            Status::Offline(_) => (Phase::Offline, true),
                        };
                        if let Err(error) = state.report(&id, phase) {
                            break Err(error);
                        }
                        if ended {
                            // Stop is sticky after replacement, auth rejection or
                            // exhausted transport retries. A new explicit start is required.
                            if host_port.is_some() {
                                state.disable_background()?;
                            }
                            return Ok(());
                        }
                    }
                    Some(Event::Callback { generation, frame }) => {
                        if let Some(callback) = allowed.parse(&wire.0, generation, &frame) {
                            let Callback { input, target } = callback;
                            if let Some(input) = input {
                                let is_control = matches!(input.text.trim(), "/status" | "/stop" | "/new" | "/file");
                                let worker = if is_control && control.len() < 4 {
                                    Some(&mut control)
                                } else if !is_control && jobs.len() < MAX_CALLBACKS {
                                    Some(&mut jobs)
                                } else {
                                    None
                                };
                                if let Some(worker) = worker {
                                    // Take the admission ticket in wire order, not when the
                                    // asynchronously spawned future eventually gets polled.
                                    if target.is_current() && let Ok(ticket) = bridge.prepare(&input) {
                                        worker.spawn(handle(bridge.clone(), input, target, ticket));
                                    }
                                } else if refusals.len() < 4 {
                                    refusals.spawn(refuse(target, "机器人当前队列已满，本条没有提交，请稍后再试。"));
                                }
                            } else if refusals.len() < 4 {
                                refusals.spawn(refuse(target, "当前任务入口仅能使用文本，附件没有交给模型。"));
                            }
                        }
                    }
                    None => break Ok(()),
                }
            }
        }
    };
    jobs.shutdown().await;
    control.shutdown().await;
    refusals.shutdown().await;
    drop(notifications);
    drop(wire);
    result.and_then(|()| state.report(&id, Phase::Offline))
}

struct StopOnDrop(Wire);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

struct Scope {
    bot: String,
    user: String,
    group: Option<String>,
}

struct Callback {
    input: Option<Inbound>,
    target: ReplyTarget,
}

impl Scope {
    fn parse(&self, wire: &Wire, generation: u64, frame: &Value) -> Option<Callback> {
        if frame["cmd"] != "aibot_msg_callback" {
            return None;
        }
        let req = frame["headers"]["req_id"].as_str()?;
        let body = &frame["body"];
        let bot = body["aibotid"].as_str()?;
        let sender = body["from"]["userid"].as_str()?;
        if bot != self.bot || sender != self.user {
            return None;
        }
        let group = match body["chattype"].as_str()? {
            "single" => None,
            "group" => {
                let chat = body["chatid"].as_str()?;
                if self.group.as_deref() != Some(chat) {
                    return None;
                }
                Some(chat.to_owned())
            }
            _ => return None,
        };
        let target = ReplyTarget::from_callback(wire, &self.bot, body, req, generation).ok()?;
        let input = if body["msgtype"] == "text" {
            Some(Inbound {
                bot: bot.to_owned(),
                sender: sender.to_owned(),
                group,
                msgid: body["msgid"].as_str()?.to_owned(),
                generation: generation.to_string(),
                text: body["text"]["content"].as_str()?.to_owned(),
            })
        } else {
            None
        };
        Some(Callback { target, input })
    }
}

async fn refuse(target: ReplyTarget, reason: &'static str) {
    let key = format!("refusal:{}", target.scope().event());
    let id = format!("{:x}", Sha256::digest(key.as_bytes()));
    let _ = target.stream(&id, reason, true).await;
}

async fn handle(
    bridge: Arc<Bridge>,
    inbound: Inbound,
    target: ReplyTarget,
    ticket: Prepared,
) -> Option<(Inbound, ReplyTarget, Reply)> {
    let mut reply = bridge
        .handle_prepared_live(&inbound, ticket, || target.is_current())
        .await
        .ok()?;
    let admitted = reply.clone();
    let original_event = reply.event.clone();
    let until = Instant::now() + REPLY_WAIT;
    while target.is_current()
        && reply.state == State::Working
        && reply.task.is_some()
        && Instant::now() < until
    {
        sleep(Duration::from_millis(750)).await;
        if let Ok(observed) = bridge.observe(&inbound).await {
            if observed.task != reply.task || observed.event != original_event {
                break;
            }
            reply = observed;
        } else {
            break;
        }
    }
    if !target.is_current() || bridge.begin_delivery(&reply).ok() != Some(true) {
        return None;
    }
    let id = format!("{:x}", Sha256::digest(original_event.as_bytes()));
    if let Some(bytes) = reply.export_bytes() {
        let confirmed =
            match Attachment::from_host_bytes(target.scope(), Kind::File, bytes.to_vec()) {
                Ok(attachment) => attachment.deliver(&target, Delivery::Passive).await.is_ok(),
                Err(_) => target
                    .stream(&id, "该文本不能导出为受支持的文件，未上传。", true)
                    .await
                    .is_ok(),
            };
        let _ = bridge.finish_delivery(&reply, confirmed);
        return None;
    }
    let text = if reply.text.len() <= STREAM_BYTES {
        reply.text.as_str()
    } else {
        "回复超过企微单条限额，请在 WeCode 中按原任务查看完整内容。"
    };
    let confirmed = target.stream(&id, text, true).await.is_ok();
    let _ = bridge.finish_delivery(&reply, confirmed);
    (confirmed && reply.state == State::Working).then_some((inbound, target, admitted))
}
