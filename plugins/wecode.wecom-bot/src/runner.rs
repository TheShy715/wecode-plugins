//! Explicitly started channel worker. No trigger listens without local configuration.

use crate::{
    bridge::{Action, Bridge, GroupGrant, Inbound, Policy, Prepared, Reply, State, WorkPhase},
    config::{Phase, StateDir},
    media::{Attachment, Delivery, IncomingPng, Kind, MediaRef, Origins, ReceivedFile},
    notifications::{FileNotice, Notifications, Pending},
    reply::{ReplyTarget, STREAM_BYTES},
    wire::{self, Endpoint, Event, Status, Wire},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::HashSet,
    future::Future,
    io,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    task::JoinSet,
    time::{Instant, interval, sleep},
};

const MAX_CALLBACKS: usize = 8;
// Our local watch budget, not a claim about an enterprise tenant's reply window.
// Beyond it, close the passive message honestly and keep the existing opt-in notice path.
const REPLY_WAIT: Duration = Duration::from_secs(120);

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

pub async fn run(
    state: StateDir,
    endpoint: Endpoint,
    host_port: Option<u16>,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()> {
    let lease = state.acquire_runner()?;
    run_locked(state, lease, endpoint, host_port, None, shutdown).await
}

pub(crate) async fn run_locked(
    state: StateDir,
    _runner_lock: std::fs::File,
    endpoint: Endpoint,
    host_port: Option<u16>,
    mut operator: Option<crate::operator::Worker>,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()> {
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
    let binding = state.channel_binding(&settings)?;
    if binding.is_none() {
        // Restricted/A2A workers have no native owner scope to advertise.
        operator = None;
    }
    let allowed = Scope {
        bot: settings.bot_id.clone(),
        user: settings.private_user.clone(),
        group: settings.allowed_group.clone(),
        binding: binding.clone(),
    };
    let group = allowed.group.as_ref().map(|chat_id| GroupGrant {
        chat_id: chat_id.to_owned(),
        senders: vec![allowed.user.clone()],
        shared: false,
    });
    let owner_channel = binding
        .map(|binding| {
            // Only the elected background worker receives this from the host.
            // Never recover it from shared configuration or accept it from WeCom.
            let token = std::env::var("WECODE_CHANNEL_SESSION_TOKEN")
                .map(zeroize::Zeroizing::new)
                .map_err(|_| io::Error::other("ordinary conversation host is unavailable"))?;
            let source = crate::bridge::hash(
                "scope",
                &[
                    "local",
                    &settings.bot_id,
                    "direct",
                    "",
                    &settings.private_user,
                ],
            );
            Ok::<_, io::Error>((token, source, binding))
        })
        .transpose()?;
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
        .and_then(|bridge| match owner_channel {
            Some((token, source, binding)) => bridge.with_owner_channel(token, source, binding),
            None => Ok(bridge),
        })
        .map_err(|_| io::Error::other("invalid task bridge configuration"))?,
    );
    // Holding the per-bot runner lease proves no old send is still owned here.
    // A second local handle or a mere status read must not perform this transition.
    bridge
        .recover_interrupted_sends()
        .map_err(io::Error::other)?;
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
    let active_replies = Arc::new(Mutex::new(HashSet::new()));
    let mut refusals = JoinSet::new();
    let mut deliveries = JoinSet::new();
    let mut generation = 0;
    let mut operator_tick = interval(Duration::from_secs(1));
    let mut check_stop = interval(Duration::from_millis(150));
    tokio::pin!(shutdown);
    let result = loop {
        tokio::select! {
            biased;
            _ = &mut shutdown => break Ok(()),
            _ = operator_tick.tick(), if operator.is_some() && generation != 0 => {
                if let Some(worker) = &mut operator {
                    let name = state.read::<String>("name.json").ok().flatten()
                        .unwrap_or_else(|| "未命名机器人".into());
                    worker.refresh(&bridge, &format!("{name} · 已绑定本人私聊"), generation, &wire.0).await;
                }
            }
            call = async { operator.as_mut().expect("operator branch is guarded").next().await }, if operator.is_some() => {
                if let (Some(call), Some(worker)) = (call, &operator) {
                    worker.dispatch(call, bridge.clone(), wire.0.clone(), allowed.user.clone(), &mut deliveries);
                } else {
                    operator = None;
                }
            }
            _ = deliveries.join_next(), if !deliveries.is_empty() => {},
            _ = check_stop.tick() => {
                notifications.reap();
                match state.stop_requested(&id) {
                    Ok(true) => break Ok(()),
                    Err(error) => break Err(error),
                    Ok(false) => {}
                }
            }
            job = jobs.join_next(), if !jobs.is_empty() => {
                if let Some(Ok(Some(pending))) = job {
                    notifications.track(bridge.clone(), pending);
                }
            },
            _ = control.join_next(), if !control.is_empty() => {},
            _ = refusals.join_next(), if !refusals.is_empty() => {},
            event = events.recv() => {
                match event {
                    Some(Event::Status(status)) => {
                        generation = match status {
                            Status::Online(connection) => connection,
                            _ => 0,
                        };
                        if let Some(worker) = &mut operator {
                            worker.invalidate();
                        }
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
                            // The supervising catalogue settles only this bot's start
                            // revision. Never remove the package-level host lease here.
                            return Ok(());
                        }
                    }
                    Some(Event::Callback { generation, frame }) => {
                        if let Some(callback) = allowed.parse(&wire.0, generation, &frame) {
                            let Callback { target, input, kind } = callback;
                            // A redelivery can carry a different req_id while the original
                            // is still opening/closing its bubble. One local writer per Bot
                            // event; the durable delivery ledger handles later/cold callbacks.
                            let Some(writer) = CallbackWriter::claim(&active_replies, &input.msgid) else { continue };
                            match kind {
                                CallbackKind::Text => {
                                    let received = (SystemTime::now(), Instant::now());
                                    let action = Action::parse(&input.text);
                                    let is_control = action != Action::Submit;
                                    let worker = if is_control && control.len() < 4 {
                                        Some(&mut control)
                                    } else if !is_control && jobs.len() < MAX_CALLBACKS {
                                        Some(&mut jobs)
                                    } else {
                                        None
                                    };
                                    if let Some(worker) = worker {
                                        // Reserve in wire order before spawning async work.
                                        if target.is_current() && let Ok(ticket) = bridge.prepare(&input) {
                                            let export = (action == Action::Export && input.group.is_none()
                                                && allowed.group.is_none() && allowed.binding.is_some())
                                                .then(|| (state.clone(), allowed.clone()));
                                            let job = handle(bridge.clone(), input, target, ticket, export, received);
                                            worker.spawn(async move { let _writer = writer; job.await });
                                        }
                                    } else if refusals.len() < 4 {
                                        queue_refusal(&mut refusals, &bridge, input, target, true, BUSY);
                                    }
                                }
                                CallbackKind::Png(media) if jobs.len() < MAX_CALLBACKS => {
                                    if !target.is_current() { continue }
                                    // The local owner can allow or revoke an exact origin while
                                    // online. Consult only after authenticating the callback and
                                    // before any DNS resolution, download or model dispatch.
                                    let origins = match allowed.origins(&state,Kind::Image) {
                                        Ok(Some(sources)) => sources.origins,
                                        _ => {
                                            if refusals.len() < 4 {
                                                let reason = if allowed.binding.is_some() && input.group.is_none() {
                                                    "图片未下载。请在本机 /plugins 的企微机器人设置中允许图片来源，再重新发送。"
                                                } else { "本机未允许图片来源，图片未下载。" };
                                                queue_refusal(&mut refusals, &bridge, input, target, false, reason);
                                            }
                                            continue;
                                        }
                                    };
                                    if let Ok(ticket) = bridge.prepare_png(&input) {
                                        let job = handle_png(bridge.clone(), input, target, ticket, *media, origins);
                                        jobs.spawn(async move { let _writer = writer; job.await });
                                    }
                                }
                                CallbackKind::File(file) if jobs.len()<MAX_CALLBACKS => {
                                    if !target.is_current(){continue;}
                                    let Ok(Some(sources))=allowed.origins(&state,Kind::File) else {
                                        if refusals.len()<4{queue_refusal(&mut refusals,&bridge,input,target,false,"文件来源未获允许，未下载或提交。请在本机 /plugins 的机器人设置中允许文件来源，再重新发送。");}
                                        continue;
                                    };
                                    if let Ok(ticket)=bridge.prepare_media(&input) {
                                        let job=handle_file(bridge.clone(),input,target,ticket,*file,FileAccess{state:state.clone(),scope:allowed.clone(),origins:sources.origins,png_allowed:sources.png_allowed});
                                        jobs.spawn(async move {let _writer=writer;job.await});
                                    }
                                }
                                CallbackKind::File(_) | CallbackKind::Png(_) if refusals.len() < 4 => {
                                    queue_refusal(&mut refusals, &bridge, input, target, false, BUSY);
                                }
                                CallbackKind::Unsupported(reason) if refusals.len() < 4 => {
                                    queue_refusal(&mut refusals, &bridge, input, target, false, reason);
                                }
                                _ => {}
                            }
                        }
                    }
                    None => break Ok(()),
                }
            }
        }
    };
    if let Some(worker) = &mut operator {
        worker.invalidate();
    }
    jobs.shutdown().await;
    control.shutdown().await;
    refusals.shutdown().await;
    deliveries.shutdown().await;
    drop(operator);
    drop(notifications);
    drop(wire);
    result.and_then(|()| state.report(&id, Phase::Offline))
}

struct CallbackWriter {
    active: Arc<Mutex<HashSet<String>>>,
    event: String,
}
impl CallbackWriter {
    fn claim(active: &Arc<Mutex<HashSet<String>>>, event: &str) -> Option<Self> {
        active.lock().ok()?.insert(event.into()).then(|| Self {
            active: active.clone(),
            event: event.into(),
        })
    }
}
impl Drop for CallbackWriter {
    fn drop(&mut self) {
        if let Ok(mut active) = self.active.lock() {
            active.remove(&self.event);
        }
    }
}

struct StopOnDrop(Wire);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

const BUSY: &str = "机器人当前队列已满，本条没有提交，请稍后再试。";

#[derive(Clone)]
struct Scope {
    bot: String,
    user: String,
    group: Option<String>,
    binding: Option<String>,
}

enum CallbackKind {
    Text,
    Png(Box<IncomingPng>),
    File(Box<MediaRef>),
    Unsupported(&'static str),
}

struct Callback {
    input: Inbound,
    kind: CallbackKind,
    target: ReplyTarget,
}

struct MediaSources {
    origins: Origins,
    png_allowed: bool,
    notify_completion: bool,
}

impl Scope {
    fn same_private_owner(&self, state: &StateDir) -> bool {
        state.settings().is_ok_and(|settings| {
            settings.bot_id == self.bot
                && settings.private_user == self.user
                && settings.allowed_group.is_none()
                && self.binding.is_some()
                && state
                    .channel_binding(&settings)
                    .is_ok_and(|b| b == self.binding)
        })
    }

    fn origins(&self, state: &StateDir, kind: Kind) -> io::Result<Option<MediaSources>> {
        let s = state.settings()?;
        if s.bot_id != self.bot
            || s.private_user != self.user
            || s.allowed_group != self.group
            || state.channel_binding(&s)? != self.binding
        {
            return Ok(None);
        }
        let (values, png) = match kind {
            Kind::Image => (s.media_origins.clone(), false),
            Kind::File => match self.binding.as_deref() {
                Some(binding) if self.group.is_none() => {
                    let p = state.input_file_policy(binding)?;
                    (p.origins, p.png)
                }
                _ => return Ok(None),
            },
        };
        if values.is_empty() {
            return Ok(None);
        }
        let origins = Origins::approved(&values)
            .map_err(|_| io::Error::other("invalid local media origins"))?;
        #[cfg(feature = "fixture")]
        let origins = match (s.fixture_media_peer, s.fixture_media_ca.as_deref()) {
            (None, None) => origins,
            (Some(peer), Some(ca)) if s.fixture_peer.is_some() => origins
                .with_fixture_tls(peer, ca)
                .map_err(|_| io::Error::other("invalid local HTTPS fixture trust"))?,
            _ => return Err(io::Error::other("incomplete local HTTPS fixture trust")),
        };
        Ok(Some(MediaSources {
            origins,
            png_allowed: png,
            notify_completion: s.notify_completion,
        }))
    }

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
        let (kind, text) = match body["msgtype"].as_str()? {
            "text" => {
                let value = body["text"]["content"].as_str()?;
                if value.trim().is_empty() {
                    (
                        CallbackKind::Unsupported("没有收到正文。请发一条文字消息。"),
                        String::new(),
                    )
                } else if value.len() > crate::bridge::MAX_TEXT {
                    (
                        CallbackKind::Unsupported("消息太长，本条未提交。请分成几条发送。"),
                        String::new(),
                    )
                } else {
                    (CallbackKind::Text, value.to_owned())
                }
            }
            "image" | "mixed" => {
                match IncomingPng::from_message(target.scope(), body, std::time::Instant::now()) {
                    Ok(media) => {
                        let caption = media.caption().unwrap_or_default().to_owned();
                        (CallbackKind::Png(Box::new(media)), caption)
                    }
                    Err(_) => (
                        CallbackKind::Unsupported("只支持单张合规 PNG，未下载或提交附件。"),
                        String::new(),
                    ),
                }
            }
            "file" if self.binding.is_some() && group.is_none() && self.group.is_none() => {
                let f = MediaRef::from_message(target.scope(), body, std::time::Instant::now())
                    .ok()
                    .and_then(|mut refs| refs.pop());
                (
                    f.map_or(
                        CallbackKind::Unsupported("文件信息不完整，没有下载或提交。"),
                        |f| CallbackKind::File(Box::new(f)),
                    ),
                    String::new(),
                )
            }
            "file" => (
                CallbackKind::Unsupported(
                    "目前不能从企微接收这个文件，未下载或提交。可直接发送需要处理的文字。",
                ),
                String::new(),
            ),
            _ => (
                CallbackKind::Unsupported("目前不能处理这类消息，未下载或提交。可改发文字。"),
                String::new(),
            ),
        };
        Some(Callback {
            target,
            kind,
            input: Inbound {
                bot: bot.to_owned(),
                sender: sender.to_owned(),
                group,
                msgid: body["msgid"].as_str()?.to_owned(),
                generation: generation.to_string(),
                text,
            },
        })
    }
}

fn queue_refusal(
    refusals: &mut JoinSet<()>,
    bridge: &Arc<Bridge>,
    input: Inbound,
    target: ReplyTarget,
    is_text: bool,
    reason: &'static str,
) {
    if target.is_current() && bridge.begin_channel_refusal(&input, is_text).ok() == Some(true) {
        refusals.spawn(send_refusal(bridge.clone(), input, target, reason));
    }
}

async fn send_refusal(
    bridge: Arc<Bridge>,
    input: Inbound,
    target: ReplyTarget,
    reason: &'static str,
) {
    let key = format!("refusal:{}", target.scope().event());
    let id = format!("{:x}", Sha256::digest(key.as_bytes()));
    let confirmed = target.stream(&id, reason, true).await.is_ok();
    let _ = bridge.finish_channel_refusal(&input, confirmed);
}

async fn refuse_png(
    bridge: Arc<Bridge>,
    input: Inbound,
    target: ReplyTarget,
    reason: &'static str,
) {
    if target.is_current() && bridge.begin_channel_refusal(&input, false).ok() == Some(true) {
        send_refusal(bridge, input, target, reason).await;
    }
}

async fn handle(
    bridge: Arc<Bridge>,
    inbound: Inbound,
    target: ReplyTarget,
    ticket: Prepared,
    export: Option<(StateDir, Scope)>,
    received: (SystemTime, Instant),
) -> Option<Pending> {
    let reply = bridge
        .handle_prepared_live(&inbound, ticket, || target.is_current())
        .await
        .ok()?;
    if let Some((state, scope)) = export
        && let Some(bytes) = reply.export_bytes()
        && reply
            .task
            .as_deref()
            .and_then(crate::bridge::ordinary_task_reference)
            .is_some()
    {
        let authorized = || target.is_current() && scope.same_private_owner(&state);
        ordinary_file_export(&bridge, &target, &reply, bytes, authorized).await;
        return None;
    }
    let timing = (!reply.replay && reply.is_ordinary_submission()).then(|| Timing {
        received,
        host_observed: Instant::now(),
        polls: 0,
    });
    settle(bridge, inbound, target, reply, None, None, timing).await
}

/// The control receipt tracks the original media message, never the text
/// explaining its absence. All sends still use the caller's exact callback.
async fn ordinary_file_export(
    bridge: &Bridge,
    target: &ReplyTarget,
    reply: &Reply,
    bytes: &[u8],
    authorized: impl Fn() -> bool,
) {
    use crate::media::{DeliveryFailure, Error};
    use crate::wire::SendError;
    if !authorized() || bridge.begin_delivery(reply).ok() != Some(true) {
        return;
    }
    let delivery = match Attachment::from_host_bytes(target.scope(), Kind::File, bytes.to_vec()) {
        Ok(item) => {
            item.deliver_tracked(target, Delivery::Passive, &authorized)
                .await
        }
        Err(error) => Err(DeliveryFailure::BeforeMessage(error)),
    };
    match delivery {
        Ok(()) => {
            let _ = bridge.finish_wire_delivery(reply, "control", Ok(()));
        }
        Err(DeliveryFailure::Message(error)) => {
            // An unacknowledged actual file is unknown. Never follow it with a
            // misleading definite result or automatically send another file.
            let _ = bridge.finish_wire_delivery(reply, "control", Err(error));
        }
        Err(DeliveryFailure::BeforeMessage(error)) => {
            // Even if remote staging was unconfirmed, no file message was sent.
            if bridge.record_unsent_export(reply).is_err()
                || matches!(
                    error,
                    Error::Scope
                        | Error::Wire(SendError::Unknown | SendError::Offline | SendError::Stale)
                )
                || !authorized()
                || bridge.begin_export_notice(reply).ok() != Some(true)
            {
                return;
            }
            let id = format!("{:x}", Sha256::digest(reply.event.as_bytes()));
            let result = if authorized() {
                target
                    .stream(&id, "文件未发送。原内容仍可在 WeCode 会话中查看。", true)
                    .await
            } else {
                Err(SendError::Stale)
            };
            let _ = bridge.finish_wire_delivery(reply, "export_notice", result);
        }
    }
}

async fn handle_png(
    bridge: Arc<Bridge>,
    inbound: Inbound,
    target: ReplyTarget,
    ticket: Prepared,
    media: IncomingPng,
    origins: Origins,
) -> Option<Pending> {
    if !target.is_current() {
        return None;
    }
    let Ok(media) = media.fetch(target.scope(), &origins).await else {
        drop(ticket);
        refuse_png(
            bridge,
            inbound,
            target,
            "无法安全取得合规的原始 PNG，图片没有交给模型。",
        )
        .await;
        return None;
    };
    let (caption, bytes, digest) = media.parts_for(target.scope()).ok()?;
    if caption.unwrap_or_default() != inbound.text {
        return None;
    }
    let reply = match bridge
        .handle_png_prepared_live(&inbound, ticket, bytes, digest, || target.is_current())
        .await
    {
        Ok(reply) => reply,
        Err(
            crate::bridge::BridgeError::UnsupportedHost
            | crate::bridge::BridgeError::UnsupportedImage,
        ) => {
            refuse_png(
                bridge,
                inbound,
                target,
                "当前 WeCode 没有可用的图片任务入口，图片未交给模型。",
            )
            .await;
            return None;
        }
        Err(_) => return None,
    };
    settle(
        bridge,
        inbound,
        target,
        reply,
        Some(("png", *digest)),
        None,
        None,
    )
    .await
}

struct FileAccess {
    scope: Scope,
    state: StateDir,
    origins: Origins,
    png_allowed: bool,
}
async fn handle_file(
    bridge: Arc<Bridge>,
    inbound: Inbound,
    target: ReplyTarget,
    ticket: Prepared,
    file: MediaRef,
    access: FileAccess,
) -> Option<Pending> {
    let origin = file.origin();
    if !target.is_current() {
        return None;
    }
    let Ok(original) = file
        .fetch_file(target.scope(), &access.origins, access.png_allowed)
        .await
    else {
        drop(ticket);
        refuse_png(
            bridge,
            inbound,
            target,
            if access.png_allowed {"未读取这个文件。只接收 64 KiB 内的 UTF-8 文本或 512 KiB 内的静态 PNG 文件。"} else {"未读取这个文件。当前来源只允许 64 KiB 内的 UTF-8 文本。如要发送 PNG 文件，请在本机机器人设置中重新保存文件来源。"},
        )
        .await;
        return None;
    };
    use crate::bridge::InputMedia;
    let (media, digest) = match &original {
        ReceivedFile::Text(file) => (
            InputMedia::TextFile(file.bytes_for(target.scope()).ok()?),
            file.sha256(),
        ),
        ReceivedFile::Png(file) => {
            let (_, bytes, digest) = file.parts_for(target.scope()).ok()?;
            (InputMedia::FilePng(bytes), digest)
        }
    };
    let needs_png = matches!(media, InputMedia::FilePng(_));
    let FileAccess { scope, state, .. } = access;
    // Only the approved canonical origin survives the download. No URL, query,
    // key, bytes or downloader is retained by a deferred result observer.
    let approved = move |require_notify: bool| {
        scope.origins(&state, Kind::File).is_ok_and(|sources| {
            sources.is_some_and(|s| {
                s.origins.includes(&origin)
                    && (!needs_png || s.png_allowed)
                    && (!require_notify || s.notify_completion)
            })
        })
    };
    let reply = match bridge
        .handle_file_prepared_live(&inbound, ticket, media, digest, || {
            target.is_current() && approved(false)
        })
        .await
    {
        Ok(r) => r,
        Err(crate::bridge::BridgeError::Denied) if target.is_current() => {
            refuse_png(
                bridge,
                inbound,
                target,
                "此文件已不在当前允许的来源范围，没有提交。",
            )
            .await;
            return None;
        }
        Err(_) => return None,
    };
    let original = (media.domain(), *digest);
    let notice = FileNotice {
        domain: original.0,
        digest: original.1,
        still_approved: Box::new(move || approved(true)),
    };
    settle(
        bridge,
        inbound,
        target,
        reply,
        Some(original),
        Some(notice),
        None,
    )
    .await
}

struct Timing {
    received: (SystemTime, Instant),
    host_observed: Instant,
    polls: u32,
}

impl Timing {
    fn receipt(&self, started: Instant) -> String {
        let (wall, origin) = self.received;
        let ended = Instant::now();
        serde_json::json!({
            "received_unix_ms": wall.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis() as u64),
            "host_observed_ms": (self.host_observed - origin).as_millis() as u64,
            "wire_started_ms": (started - origin).as_millis() as u64,
            "wire_elapsed_ms": (ended - started).as_millis() as u64,
            "polls": self.polls,
        })
        .to_string()
    }
}

async fn settle(
    bridge: Arc<Bridge>,
    inbound: Inbound,
    target: ReplyTarget,
    mut reply: Reply,
    media_sha: Option<(&'static str, [u8; 32])>,
    file_notice: Option<FileNotice>,
    mut timing: Option<Timing>,
) -> Option<Pending> {
    // A redelivery is a read of the original task, not a second reply target.
    // In particular it must not close an active stream on a different req_id.
    if !target.is_current() || (reply.replay && bridge.has_running_indicator(&reply).ok()?) {
        return None;
    }
    let admitted = reply.clone();
    let id = format!("{:x}", Sha256::digest(admitted.event.as_bytes()));
    let until = Instant::now() + REPLY_WAIT;
    let watch = admitted.is_running_submission();
    let observe = || async {
        if let Some((domain, sha)) = &media_sha {
            bridge.observe_media(&inbound, domain, sha).await
        } else {
            bridge.observe(&inbound).await
        }
    };
    let mut phases = None;
    if watch {
        // Don't flash a working indicator for an answer that's already available.
        // A slow read-only status check must not withhold the first visible update.
        sleep(Duration::from_millis(180)).await;
        if !target.is_current() {
            return None;
        }
        if let Some(t) = &mut timing {
            t.polls += 1;
        }
        if let Ok(Ok(current)) = tokio::time::timeout(Duration::from_millis(120), observe()).await
            && current.task == admitted.task
            && current.event == admitted.event
        {
            reply = current;
            if let Some(t) = &mut timing {
                t.host_observed = Instant::now();
            }
        }
        if reply.state == State::Working && bridge.begin_running_indicator(&admitted).ok()? {
            // Serial ACKs on the callback req_id. A rejected indicator cannot consume
            // the final result or cause a retry; an uncertain socket cannot be reused.
            let started = Instant::now();
            let delivery = target.stream(&id, crate::bridge::PROCESSING, false).await;
            if delivery.is_ok() {
                phases = Some((0, WorkPhase::Working));
            }
            bridge
                .finish_timed_wire_delivery(
                    &admitted,
                    "stream_open",
                    delivery,
                    timing.as_ref().map(|t| t.receipt(started)).as_deref(),
                )
                .ok()?;
        }
    }
    let mut delay = Duration::from_millis(500);
    while watch && target.is_current() && reply.state == State::Working && Instant::now() < until {
        sleep(delay.min(until.saturating_duration_since(Instant::now()))).await;
        if !target.is_current() {
            return None;
        }
        delay = (delay * 2).min(Duration::from_secs(2));
        if let Some(t) = &mut timing {
            t.polls += 1;
        }
        if let Ok(observed) = observe().await {
            if observed.task != admitted.task || observed.event != admitted.event {
                break;
            }
            reply = observed;
            if let Some(t) = &mut timing {
                t.host_observed = Instant::now();
            }
            // Real stage transitions only, on the original bubble. Budgeted
            // independently of polls: repeated reads and ACK loss never retry.
            // Reserve one transition for a genuine human wait even if ordinary
            // model/tool phases already used their bounded progress allowance.
            const STEPS: [&str; 5] = [
                "stream_open",
                "stream_1",
                "stream_2",
                "stream_3",
                "stream_question",
            ];
            if let (Some((index, shown)), Some(next)) = (phases, reply.work_phase)
                && shown != next
                && index + 1 < STEPS.len()
                && (index + 2 < STEPS.len() || next == WorkPhase::LocalQuestion)
                && bridge
                    .begin_phase_update(&reply, STEPS[index], STEPS[index + 1])
                    .ok()?
            {
                let started = Instant::now();
                let delivery = target.stream(&id, next.label(), false).await;
                phases = delivery.is_ok().then_some((index + 1, next));
                bridge
                    .finish_timed_wire_delivery(
                        &reply,
                        STEPS[index + 1],
                        delivery,
                        timing.as_ref().map(|t| t.receipt(started)).as_deref(),
                    )
                    .ok()?;
            }
        } else {
            break;
        }
    }
    if !target.is_current() {
        return None;
    }
    let ordinary_text_final = media_sha.is_none() && reply.is_ordinary_final_submission();
    let claim = if ordinary_text_final && inbound.group.is_none() && reply.state == State::Completed
    {
        bridge.begin_initial_text_delivery(&reply)
    } else {
        bridge.begin_delivery(&reply)
    };
    if !claim.ok()? {
        // A durable Stop can beat the host's success. Close the *original*
        // visible bubble without publishing that suppressed result or claiming
        // that any completed external operation was undone.
        if bridge.begin_stopped_close(&reply).ok()? {
            let confirmed = target
                .stream(&id, "已收到停止请求，不再发送本条任务的结果。", true)
                .await
                .is_ok();
            let _ = bridge.finish_stopped_close(&reply, confirmed);
        }
        return None;
    }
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
    let text = if watch && reply.state == State::Working && reply.text == crate::bridge::PROCESSING
    {
        Cow::Borrowed("任务仍在 WeCode 中处理，可在原会话发 /status 查看进度。")
    } else {
        visible_answer(&reply.text)
    };
    let started = Instant::now();
    let delivery = target.stream(&id, &text, true).await;
    let confirmed = delivery.is_ok();
    if ordinary_text_final {
        // Keep a matching explicit refusal distinct from an unconfirmed write.
        let _ = bridge.finish_timed_wire_delivery(
            &reply,
            "final",
            delivery,
            timing.as_ref().map(|t| t.receipt(started)).as_deref(),
        );
    } else {
        let _ = bridge.finish_delivery(&reply, confirmed);
    }
    // Native file results use the original media identity and a fresh local
    // grant after an ACKed deadline close. Direct image intake is unchanged.
    (watch
        && confirmed
        && reply.state == State::Working
        && (media_sha.is_none() || (file_notice.is_some() && Instant::now() >= until)))
        .then_some(Pending {
            input: inbound,
            target,
            admitted,
            file: file_notice,
        })
}

// WeCom limits the entire cumulative text by bytes, not displayed characters.
// Keep a useful part of a long answer; its original in WeCode is unchanged.
fn visible_answer(text: &str) -> Cow<'_, str> {
    if text.len() <= STREAM_BYTES {
        return Cow::Borrowed(text);
    }
    let suffix = "\n\n… 此处显示了部分回复，完整内容可在 WeCode 的这段会话中查看。";
    let end = text.floor_char_boundary(STREAM_BYTES - suffix.len());
    Cow::Owned(format!("{}{suffix}", &text[..end]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_answer_keeps_its_visible_prefix_within_the_wire_budget() {
        let fits = "A".repeat(STREAM_BYTES);
        assert!(matches!(visible_answer(&fits), Cow::Borrowed(_)));
        let original = format!("观察结果：{}", "🦩中".repeat(STREAM_BYTES / 4));
        let reply = visible_answer(&original);
        let (prefix, notice) = reply.split_once("\n\n").unwrap();
        assert!(reply.len() <= STREAM_BYTES && reply.len() >= STREAM_BYTES - 3);
        assert!(original.starts_with(prefix) && prefix.starts_with("观察结果："));
        assert!(notice.contains("部分回复"));
    }
}
