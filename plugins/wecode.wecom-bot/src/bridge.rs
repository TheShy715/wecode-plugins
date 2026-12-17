//! Authorized WeCom event -> ordinary, durable local A2A task. No model/agent implementation here.
mod admission;
mod host;
#[cfg(test)]
mod recovery_tests;

pub(crate) fn ordinary_task_reference(id: &str) -> Option<(&str, &str)> {
    host::NativeReference::parse(id).map(|reference| (reference.thread, reference.run))
}
mod png;
#[derive(Clone, Copy)]
pub(crate) enum InputMedia<'a> {
    Png(&'a [u8]),
    FilePng(&'a [u8]),
    TextFile(&'a [u8]),
}
impl InputMedia<'_> {
    pub(crate) fn domain(self) -> &'static str {
        match self {
            Self::Png(_) => "png",
            Self::FilePng(_) => "file:image/png",
            Self::TextFile(_) => "file:text/plain",
        }
    }
}

use crate::ledger::{Admission, InitialTextReceipt, Ledger, Row};
pub use admission::Prepared;
use host::{Fault, Host, Task};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Semaphore;

pub(crate) const PROCESSING: &str = "WeCode 正在处理…";

/// Only coarse, source-bound host phases. Never derive a public update from
/// assistant drafts, tool names/arguments, reasoning or local UI activity.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum WorkPhase {
    Working,
    Model,
    Tools,
    LocalQuestion,
}
impl WorkPhase {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Working => PROCESSING,
            Self::Model => "WeCode 正在等待模型回复…",
            Self::Tools => "WeCode 正在使用工具…",
            Self::LocalQuestion => "需要你在本机 WeCode 的原会话回答问题，或发 /stop 停止任务。",
        }
    }
}
pub(crate) const MAX_TEXT: usize = 16 * 1024;

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub instance: String,
    pub bot: String,
    #[serde(default)]
    pub allowed_users: Vec<String>,
    #[serde(default)]
    pub groups: Vec<GroupGrant>,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GroupGrant {
    pub chat_id: String,
    pub senders: Vec<String>,
    #[serde(default)]
    pub shared: bool,
}
/// Sender, conversation kind, bot and msgid must come from the authenticated callback, not message text.
#[derive(Clone)]
pub struct Inbound {
    pub bot: String,
    pub sender: String,
    pub group: Option<String>,
    pub msgid: String,
    pub generation: String,
    pub text: String,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Working,
    Completed,
    Canceled,
    Failed,
    Unknown,
    Idle,
    New,
    Busy,
}
#[derive(Clone, Serialize)]
pub struct Reply {
    pub event: String,
    pub task: Option<String>,
    pub state: State,
    pub text: String,
    pub replay: bool,
    #[serde(skip)]
    kind: Action,
    #[serde(skip)]
    exportable: bool,
    #[serde(skip)]
    pub(crate) work_phase: Option<WorkPhase>,
}
impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reply")
            .field("state", &self.state)
            .field("replay", &self.replay)
            .finish_non_exhaustive()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeError {
    Denied,
    Invalid,
    Conflict,
    Storage,
    Host,
    UnsupportedHost,
    QueueFull,
    UnsupportedImage,
}
impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnsupportedImage => "当前宿主或选定模型无法接收此图片，未提交任务。",
            Self::Denied => "未授权此机器人、会话或发送人。",
            Self::Invalid => "无效的标识、正文或本机配置。",
            Self::Conflict => "消息身份与原来的会话或内容不一致。",
            Self::Storage => "本机原始回执不可用。",
            Self::Host => "无法核实原宿主的任务状态。",
            Self::UnsupportedHost => "当前宿主不支持限制渠道任务的工具权限，未提交任务。",
            Self::QueueFull => "队列已满，未接受新的任务。",
        })
    }
}
impl std::error::Error for BridgeError {}
pub(crate) fn valid_id(v: &str) -> bool {
    !v.is_empty() && v.len() <= 128 && !v.chars().any(|c| c.is_control() || c.is_whitespace())
}
fn unique(v: &[String], max: usize) -> bool {
    v.len() <= max && {
        let mut x = HashSet::new();
        v.iter().all(|s| valid_id(s) && x.insert(s))
    }
}
pub(crate) fn hash(domain: &str, parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for s in std::iter::once(domain).chain(parts.iter().copied()) {
        h.update((s.len() as u64).to_be_bytes());
        h.update(s.as_bytes());
    }
    format!("wb-{domain}-{:x}", h.finalize())
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Submit,
    Status,
    Export,
    Stop,
    New,
    NewAfterUnconfirmed,
}
impl Action {
    pub(crate) fn parse(s: &str) -> Self {
        match s.trim() {
            "/status" => Self::Status,
            "/file" => Self::Export,
            "/stop" => Self::Stop,
            "/new" => Self::New,
            "/new confirm" => Self::NewAfterUnconfirmed,
            _ => Self::Submit,
        }
    }
    fn stored(s: &str) -> Result<Self, BridgeError> {
        match s {
            "submit" => Ok(Self::Submit),
            "status" => Ok(Self::Status),
            "file" => Ok(Self::Export),
            "stop" => Ok(Self::Stop),
            "new" => Ok(Self::New),
            "new_confirm" => Ok(Self::NewAfterUnconfirmed),
            _ => Err(BridgeError::Storage),
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Submit => "submit",
            Self::Status => "status",
            Self::Export => "file",
            Self::Stop => "stop",
            Self::New => "new",
            Self::NewAfterUnconfirmed => "new_confirm",
        }
    }
}
/// An explicit continuation supplies a new input, not permission to retry the old one.
fn resume_input(text: &str) -> Option<&str> {
    let rest = text.trim_start().strip_prefix("/resume")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim_start())
}

pub(crate) struct Key {
    pub scope: String,
    pub event: String,
    pub digest: String,
    pub generation: String,
}
pub struct Bridge {
    db: Ledger,
    host: Host,
    policy: Policy,
    // Mutex entries are bounded by the owner's finite direct and group grants. No remote-created scope.
    scopes: Mutex<admission::Queues>,
    queue: Arc<Semaphore>,
}
impl Bridge {
    pub fn open(db: &Path, base: &str, policy: Policy) -> Result<Self, BridgeError> {
        if !valid_id(&policy.instance)
            || !valid_id(&policy.bot)
            || !unique(&policy.allowed_users, 256)
            || policy.groups.len() > 128
        {
            return Err(BridgeError::Invalid);
        }
        let mut seen = HashSet::new();
        for g in &policy.groups {
            if !valid_id(&g.chat_id)
                || !seen.insert(&g.chat_id)
                || g.senders.is_empty()
                || !unique(&g.senders, 128)
            {
                return Err(BridgeError::Invalid);
            }
        }
        Ok(Self {
            host: Host::new(base, hash("slot", &[&policy.instance, &policy.bot]))?,
            db: Ledger::open(db)?,
            policy,
            scopes: Mutex::new(HashMap::new()),
            queue: Arc::new(Semaphore::new(32)),
        })
    }
    pub(crate) fn recover_interrupted_sends(&self) -> Result<(), BridgeError> {
        self.db.recover_interrupted_sends()
    }

    /// Owner-only, bounded subset of tools already authorized by the host. Empty means no tools.
    pub fn with_allowed_tools(mut self, v: Vec<String>) -> Result<Self, BridgeError> {
        if !unique(&v, 32)
            || !v.iter().all(|s| {
                s.len() <= 64
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            })
        {
            return Err(BridgeError::Invalid);
        }
        self.host.allowed = v;
        Ok(self)
    }
    pub(crate) fn with_owner_channel(
        mut self,
        token: zeroize::Zeroizing<String>,
        source: String,
        binding: String,
    ) -> Result<Self, BridgeError> {
        self.host.native = Some(host::OwnerChannel::new(token, source, binding)?);
        Ok(self)
    }
    pub(crate) fn operator_head(&self) -> Option<crate::ledger::OperatorHead> {
        let scope = self.host.native.as_ref()?.owner_source();
        self.db.operator_head(scope).ok().flatten()
    }

    pub(crate) async fn offer_operator_delivery(
        &self,
        head: &crate::ledger::OperatorHead,
        target: &str,
        label: &str,
    ) -> bool {
        let Some(native) = &self.host.native else {
            return false;
        };
        native
            .operator_destination(&self.host, head, target, label)
            .await
    }

    fn no_tools(&self, input: &Inbound) -> bool {
        self.host.allowed.is_empty() && !(input.group.is_none() && self.host.native.is_some())
    }
    pub fn with_peer_id(mut self, id: String) -> Result<Self, BridgeError> {
        if !valid_id(&id) {
            return Err(BridgeError::Invalid);
        }
        self.host.peer = Some(id);
        Ok(self)
    }
    fn key(&self, v: &Inbound) -> Result<Key, BridgeError> {
        self.key_for(v, false)
    }

    fn media_key(
        &self,
        v: &Inbound,
        domain: &'static str,
        digest: &[u8; 32],
    ) -> Result<Key, BridgeError> {
        let mut key = self.key_for(v, true)?;
        png::bind(domain, &mut key, digest);
        Ok(key)
    }
    fn key_for(&self, v: &Inbound, media: bool) -> Result<Key, BridgeError> {
        if v.text.len() > MAX_TEXT || (!media && v.text.trim().is_empty()) {
            return Err(BridgeError::Invalid);
        }
        self.bound_key(v, Some(&v.text))
    }
    fn bound_key(&self, v: &Inbound, content: Option<&str>) -> Result<Key, BridgeError> {
        if v.bot != self.policy.bot {
            return Err(BridgeError::Denied);
        }
        if !valid_id(&v.sender) || !valid_id(&v.msgid) || !valid_id(&v.generation) {
            return Err(BridgeError::Invalid);
        }
        let (mode, room, owner) = if let Some(g) = v.group.as_deref() {
            if !valid_id(g) {
                return Err(BridgeError::Invalid);
            }
            let grant = self
                .policy
                .groups
                .iter()
                .find(|p| p.chat_id == g && p.senders.contains(&v.sender))
                .ok_or(BridgeError::Denied)?;
            if grant.shared {
                ("group-shared", g, "")
            } else {
                ("group-member", g, v.sender.as_str())
            }
        } else if self.policy.allowed_users.contains(&v.sender) {
            ("direct", "", v.sender.as_str())
        } else {
            return Err(BridgeError::Denied);
        };
        let scope = hash("scope", &[&self.policy.instance, &v.bot, mode, room, owner]);
        // Same event ID cannot be repurposed across scopes/senders or on reconnect. Never hash req_id or socket epoch into event.
        let event = hash("event", &[&self.policy.instance, &v.bot, &v.msgid]);
        let digest = match content {
            Some(text) => hash("body", &[&scope, &v.sender, text]),
            None => hash("refusal", &[&scope, &v.sender]),
        };
        Ok(Key {
            scope,
            event,
            digest,
            generation: hash("gen", &[&v.generation]),
        })
    }
    /// Call synchronously at trusted dequeue. Control intents and queued-turn order cannot
    /// be reversed by worker scheduling. Drop a ticket to withdraw only that queued turn.
    pub fn prepare(&self, v: &Inbound) -> Result<Prepared, BridgeError> {
        self.prepare_body(v, false)
    }
    /// Pin ordering and original authorized scope *before* bounded authenticated media download.
    pub(crate) fn prepare_media(&self, v: &Inbound) -> Result<Prepared, BridgeError> {
        self.prepare_body(v, true)
    }
    pub fn prepare_png(&self, v: &Inbound) -> Result<Prepared, BridgeError> {
        self.prepare_media(v)
    }
    fn prepare_body(&self, v: &Inbound, media: bool) -> Result<Prepared, BridgeError> {
        let k = self.key_for(v, media)?;
        let act = if media {
            Action::Submit
        } else {
            Action::parse(&v.text)
        };
        let fence = self.db.fence(&k.scope)?;
        let mut ready = if media {
            None
        } else {
            self.db.original(&k)?.map(Admission::Original)
        };
        let mut turn = None;
        let mut capacity = None;
        if ready.is_none() {
            if act == Action::Submit {
                capacity = Some(
                    self.queue
                        .clone()
                        .try_acquire_owned()
                        .map_err(|_| BridgeError::QueueFull)?,
                );
                let mut scopes = self.scopes.lock().map_err(|_| BridgeError::Storage)?;
                turn = Some(admission::Turn::reserve(
                    scopes.entry(k.scope.clone()).or_default(),
                )?);
            } else {
                // Snapshot original target immediately. Never let Stop name a later task.
                ready = Some(self.db.admit(&k, act, fence, self.no_tools(v), false)?);
            }
        }
        Ok(Prepared {
            media,
            key: k,
            fence,
            ready,
            turn,
            _capacity: capacity,
        })
    }
    pub async fn handle(&self, v: &Inbound) -> Result<Reply, BridgeError> {
        self.handle_prepared(v, self.prepare(v)?).await
    }
    pub async fn handle_prepared(
        &self,
        v: &Inbound,
        ticket: Prepared,
    ) -> Result<Reply, BridgeError> {
        self.handle_prepared_live(v, ticket, || true).await
    }
    /// Admission time is after the ordered turn, local card and any preceding task read.
    /// A disconnected socket is never a new authority. Already recorded Stop remains valid.
    pub async fn handle_prepared_live(
        &self,
        v: &Inbound,
        ticket: Prepared,
        still_current: impl Fn() -> bool,
    ) -> Result<Reply, BridgeError> {
        self.execute(v, ticket, None, still_current).await
    }
    pub async fn handle_png_prepared_live(
        &self,
        v: &Inbound,
        ticket: Prepared,
        bytes: &[u8],
        digest: &[u8; 32],
        still_current: impl Fn() -> bool,
    ) -> Result<Reply, BridgeError> {
        if !still_current() {
            return Err(BridgeError::Denied);
        }
        png::validate(bytes, digest)?;
        self.execute(
            v,
            ticket,
            Some((InputMedia::Png(bytes), digest)),
            still_current,
        )
        .await
    }
    pub(crate) async fn handle_file_prepared_live(
        &self,
        v: &Inbound,
        ticket: Prepared,
        media: InputMedia<'_>,
        digest: &[u8; 32],
        still_current: impl Fn() -> bool,
    ) -> Result<Reply, BridgeError> {
        if v.group.is_some() || self.host.native.is_none() || !still_current() {
            return Err(BridgeError::Denied);
        }
        match media {
            InputMedia::FilePng(bytes) => png::validate(bytes, digest)?,
            InputMedia::TextFile(bytes)
                if !bytes.is_empty()
                    && bytes.len() <= 64 * 1024
                    && std::str::from_utf8(bytes).is_ok()
                    && <[u8; 32]>::from(Sha256::digest(bytes)) == *digest => {}
            _ => return Err(BridgeError::Invalid),
        }
        self.execute(v, ticket, Some((media, digest)), still_current)
            .await
    }
    async fn execute(
        &self,
        v: &Inbound,
        mut ticket: Prepared,
        image: Option<(InputMedia<'_>, &[u8; 32])>,
        still_current: impl Fn() -> bool,
    ) -> Result<Reply, BridgeError> {
        let mut k = self.key_for(v, image.is_some())?;
        let act = if image.is_some() {
            Action::Submit
        } else {
            Action::parse(&v.text)
        };
        if image.is_some() != ticket.media {
            return Err(BridgeError::Conflict);
        }
        if k.scope != ticket.key.scope
            || k.event != ticket.key.event
            || k.digest != ticket.key.digest
            || k.generation != ticket.key.generation
        {
            return Err(BridgeError::Conflict);
        }
        if let Some((media, digest)) = image {
            png::bind(media.domain(), &mut k, digest)
        }
        let fence = ticket.fence;
        if let Some(ready) = ticket.ready.take() {
            let (row, replay) = match ready {
                Admission::Original(r) => (r, true),
                Admission::New(r) => (r, false),
                _ => return Err(BridgeError::Storage),
            };
            if act == Action::Stop
                && let Some(target) = row.target.as_deref()
            {
                if !still_current() {
                    return Err(BridgeError::Denied);
                }
                let original = self.resolve_resume(self.db.get(target)?).await?;
                if !still_current() {
                    return Err(BridgeError::Denied);
                }
                // Only the authorized Stop path (including an exact redelivery)
                // can take this persisted intent after its original run appears.
                // Status and receipt reads never consume it.
                let result = if self.cancel_once(&original).await? {
                    self.db.get(&original.event)?
                } else {
                    original
                };
                return self.render(row, result, replay).await;
            }
            return self.read(row, replay).await;
        }
        ticket
            .turn
            .as_ref()
            .ok_or(BridgeError::Storage)?
            .wait()
            .await;
        if !still_current() {
            return Err(BridgeError::Denied);
        }
        // Fail closed on pre-scope hosts before recording a Send that never left this process.
        // Check for a concurrent duplicate before any writes that might affect another task.
        if let Some(row) = self.db.original(&k)? {
            return self.read(row, true).await;
        }
        let resume_text = if image.is_none() {
            resume_input(&v.text)
        } else {
            None
        };
        if resume_text.is_some_and(str::is_empty) {
            let row = self.db.refuse(&k, self.no_tools(v), Some("resume_usage"))?;
            return self.read(row, false).await;
        }
        if resume_text.is_some() && (v.group.is_some() || self.host.native.is_none()) {
            // Never route a continuation through A2A or through a group grant.
            let row = self
                .db
                .refuse(&k, self.no_tools(v), Some("resume_not_ready"))?;
            return self.read(row, false).await;
        }
        let api = self
            .host
            .route(&self.db, v.group.is_none(), image.is_some())
            .await?;
        let until = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            if !still_current() {
                return Err(BridgeError::Denied);
            }
            match self
                .db
                .admit(&k, act, fence, self.no_tools(v), resume_text.is_some())?
            {
                Admission::Original(row) => return self.read(row, true).await,
                Admission::New(row) => {
                    let previous = row
                        .resume_from
                        .as_deref()
                        .map(|event| self.db.get(event))
                        .transpose()?;
                    return match self
                        .host
                        .send(
                            &api,
                            &row.event,
                            &row.context,
                            resume_text.unwrap_or(&v.text),
                            image.map(|i| i.0),
                            previous.as_ref(),
                        )
                        .await
                    {
                        Ok(t) => {
                            self.db.save_task(&row.event, &t.id, t.state)?;
                            if self.cancel_once(&self.db.get(&row.event)?).await? {
                                return self.read(self.db.get(&row.event)?, false).await;
                            }
                            let latest = self.db.get(&row.event)?;
                            if t.state == State::Working && !latest.live() {
                                return self.read(latest, false).await;
                            }
                            let mut reply = Self::reply(&row, &latest, false, t.state, t.text);
                            reply.work_phase = t.work_phase;
                            Ok(reply)
                        }
                        Err(err) => {
                            let known_refusal = match err {
                                Fault::ConversationBusy => Some("conversation_busy"),
                                Fault::ModelUnavailable => Some("model_unavailable"),
                                Fault::ModelRefusesImages => Some("image_not_supported"),
                                Fault::InvalidImage => Some("invalid_image"),
                                Fault::ImageUpgradeNeeded => Some("image_upgrade_needed"),
                                Fault::InvalidFile => Some("invalid_file"),
                                Fault::FileQuota => Some("file_quota"),
                                Fault::FileUpgradeNeeded => Some("file_upgrade_needed"),
                                Fault::ResumeNotReady => Some("resume_not_ready"),
                                Fault::ResumeSettling => Some("resume_settling"),
                                Fault::ResumeUnknownWork => Some("resume_unknown_work"),
                                Fault::ResumeUpgradeNeeded => Some("resume_upgrade_needed"),
                                Fault::ResumeInputRejected => Some("resume_input_rejected"),
                                Fault::Rejected
                                | Fault::Uncertain
                                | Fault::ResumeInputUnconfirmed => None,
                            };
                            if let Some(reason) = known_refusal {
                                self.db.rejected_before_admission(&row.event, reason)?;
                            } else {
                                self.db.lost_send(
                                    &row.event,
                                    matches!(err, Fault::Rejected),
                                    matches!(err, Fault::ResumeInputUnconfirmed),
                                )?;
                            }
                            if row.resume_from.is_some() {
                                let resolved =
                                    self.resolve_resume(self.db.get(&row.event)?).await?;
                                self.cancel_once(&resolved).await?;
                                self.render(resolved.clone(), resolved, false).await
                            } else {
                                self.read(self.db.get(&row.event)?, false).await
                            }
                        }
                    };
                }
                Admission::Wait(prev) => {
                    if prev.task.is_some()
                        && let Some(r) = self.refresh(&prev).await?
                        && r.state != State::Working
                        && (resume_text.is_none() || r.state != State::Unknown)
                    {
                        continue;
                    }
                    if prev.task.is_none() || tokio::time::Instant::now() >= until {
                        return self.refuse(&k, v, resume_text.is_some()).await;
                    }
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                Admission::Refused => return self.refuse(&k, v, resume_text.is_some()).await,
            }
        }
    }
    async fn refuse(&self, k: &Key, input: &Inbound, resume: bool) -> Result<Reply, BridgeError> {
        let row = self.db.refuse(
            k,
            self.no_tools(input),
            resume.then_some("resume_not_ready"),
        )?;
        self.read(row, false).await
    }
    /// Read the task **bound to this incoming event**, not a caller-selected task or a newer turn.
    pub async fn observe(&self, v: &Inbound) -> Result<Reply, BridgeError> {
        let k = self.key(v)?;
        let row = self.db.original(&k)?.ok_or(BridgeError::Denied)?;
        self.read(row, true).await
    }
    pub async fn observe_png(&self, v: &Inbound, digest: &[u8; 32]) -> Result<Reply, BridgeError> {
        self.observe_media(v, "png", digest).await
    }
    pub(crate) async fn observe_media(
        &self,
        v: &Inbound,
        domain: &'static str,
        digest: &[u8; 32],
    ) -> Result<Reply, BridgeError> {
        let k = self.media_key(v, domain, digest)?;
        let row = self.db.original(&k)?.ok_or(BridgeError::Denied)?;
        self.read(row, true).await
    }
    async fn refresh(&self, r: &Row) -> Result<Option<Task>, BridgeError> {
        let Some(id) = r.task.as_deref() else {
            return Ok(None);
        };
        let Ok(t) = self
            .host
            .inspect(&self.db, id, &r.context, &r.event, false)
            .await
        else {
            return Ok(None);
        };
        self.db.save_task(&r.event, id, t.state)?;
        // A stale working response must not override a concurrent settled/canceled receipt even on screen.
        if t.state == State::Working && !self.db.get(&r.event)?.live() {
            return Ok(None);
        }
        Ok(Some(t))
    }
    async fn cancel_once(&self, r: &Row) -> Result<bool, BridgeError> {
        let Some(id) = r.task.as_deref() else {
            return Ok(false);
        };
        if !self.db.take_stop(&r.event)? {
            return Ok(false);
        }
        // Intent is durable before the call. Lost CancelTask response is not retried; next operation is GetTask.
        if let Ok(t) = self
            .host
            .inspect(&self.db, id, &r.context, &r.event, true)
            .await
        {
            self.db.save_task(&r.event, id, t.state)?
        }
        Ok(true)
    }
    async fn resolve_resume(&self, row: Row) -> Result<Row, BridgeError> {
        if row.state != "unknown" || row.task.is_some() {
            return Ok(row);
        }
        let Some(previous) = row.resume_from.as_deref() else {
            return Ok(row);
        };
        let previous = self.db.get(previous)?;
        if previous.context != row.context {
            return Err(BridgeError::Storage);
        }
        match self.host.observe_resume(&row, &previous).await {
            Ok(t) => {
                self.db.save_task(&row.event, &t.id, t.state)?;
                self.db.get(&row.event)
            }
            Err(Fault::ResumeInputUnconfirmed) => {
                self.db.confirm_resumed(&row.event)?;
                self.db.get(&row.event)
            }
            Err(_) => Ok(row),
        }
    }

    async fn read(&self, row: Row, replay: bool) -> Result<Reply, BridgeError> {
        let original = match row.target.as_deref() {
            Some(e) => self.db.get(e)?,
            None => row.clone(),
        };
        let original = self.resolve_resume(original).await?;
        self.render(row, original, replay).await
    }

    async fn render(&self, row: Row, original: Row, replay: bool) -> Result<Reply, BridgeError> {
        let canned = match original.state.as_str() {
            "new" => Some((State::New, "已开始新会话。")),
            "new_after_unconfirmed" => {
                Some((State::New, "已开始独立的新会话。上一条仍未确认，没有重发。"))
            }
            "idle" => Some((State::Idle, "此会话还没有任务。")),
            "busy" => Some((
                State::Busy,
                "还不能接纳这条消息。请稍后再发，或用 /status 查看当前任务。",
            )),
            "blocked_unconfirmed" => Some((
                State::Busy,
                "为避免重复执行，未提交和上一条相同的操作。旧记录已保留；可以直接发不同的新请求。",
            )),
            "sending" | "unknown" if original.task.is_none() => Some((
                State::Unknown,
                if row.action == "stop" {
                    "已收到停止要求，但还不能确认任务是否已停止。可以再次发 /stop。"
                } else if original.resume_applied {
                    "原会话的恢复已确认，但未能确认这条新要求是否提交。请先在本机查看，不会自动重发。"
                } else if original.resume_from.is_some() {
                    "这条继续请求的结果暂未确认。请先在本机查看，不会自动重发。"
                } else {
                    "这条消息的结果暂未确认，不会自动重发。可以直接发新消息继续。"
                },
            )),
            "resume_usage" => Some((
                State::Busy,
                "要在已停止的原会话继续，请发 /resume 加上下一步要求。",
            )),
            "resume_not_ready" => Some((
                State::Busy,
                "当前没有可继续的原会话。这条没有提交。请在本人私聊中等待停止结算，或在 WeCode 查看原任务。",
            )),
            "resume_settling" => Some((
                State::Busy,
                "上一轮正在停止，这条没有提交。等停止结算后，请发 /resume 加上下一步要求。",
            )),
            "resume_unknown_work" => Some((
                State::Busy,
                "上一轮仍有未确认的操作，不能继续原会话。这条没有提交，也不会重跑旧操作。请先在 WeCode 核对。",
            )),
            "resume_upgrade_needed" => Some((
                State::Failed,
                "当前 WeCode 版本不支持从企微继续原会话，这条没有提交。请更新后再试。",
            )),
            "resume_input_rejected" => Some((
                State::Busy,
                "原会话的恢复已确认，但这条新要求没有提交。请在 WeCode 核对状态后，再发 /resume 加上下一步要求。",
            )),
            "model_unavailable" => Some((
                State::Failed,
                "WeCode 没有可用的默认模型，这条消息没有开始执行。请在本机连接并选择模型，然后发一条新消息。",
            )),
            "conversation_busy" => Some((
                State::Busy,
                "这段会话正在处理上一条消息，本条未提交。请等当前回复结束后再发。",
            )),
            "image_not_supported" => Some((
                State::Failed,
                "当前模型不能看图。请在 WeCode 中选择支持图片的模型，再重新发送图片。",
            )),
            "invalid_image" => Some((
                State::Failed,
                "这张图片无法读取，未交给模型。请重新发送一张 PNG 图片。",
            )),
            "invalid_file" => Some((
                State::Failed,
                "文件未提交。请发送 64 KiB 以内的 UTF-8 文本文件。",
            )),
            "file_quota" => Some((
                State::Failed,
                "本会话的文本附件已满，文件没有提交。可以在新会话中发送。",
            )),
            "file_upgrade_needed" => Some((
                State::Failed,
                "当前 WeCode 版本不支持接收文本文件，请升级后重新发送。",
            )),
            "image_upgrade_needed" => Some((
                State::Failed,
                "当前 WeCode 版本还不能从企微接收图片。请先更新 WeCode，再重新发送图片。",
            )),
            "failed" if original.task.is_none() => Some((
                State::Failed,
                "WeCode 没有开始处理这条消息。请在本机查看当前会话后再试。",
            )),
            _ => None,
        };
        if let Some((s, t)) = canned {
            return Ok(Self::reply(&row, &original, replay, s, t.into()));
        }
        if let Some(t) = self.refresh(&original).await? {
            let text = match (row.action.as_str(), t.state) {
                ("status", State::Working) if let Some(phase) = t.work_phase => {
                    phase.label().into()
                }
                ("status", State::Completed) => {
                    let receipt = self
                        .host
                        .native
                        .as_ref()
                        .filter(|_| ordinary_task_reference(&t.id).is_some())
                        .and_then(|owner| {
                            self.db
                                .initial_text_receipt(&row.event, &t.id, owner.owner_source())
                                .ok()
                                .flatten()
                        });
                    completed_status(t.text, t.exportable, receipt)
                }
                // A stop response is a control receipt, not a second copy of the
                // answer that the user just asked us not to send.
                ("stop", State::Completed) => "任务已结束；已完成的操作不会回滚。".into(),
                ("stop", State::Working) => "已请求停止，WeCode 尚未确认。".into(),
                ("stop", State::Canceled) if ordinary_task_reference(&t.id).is_some() => {
                    "已请求停止。等原会话结算后，可发 /resume 加上下一步要求继续。".into()
                }
                _ => t.text,
            };
            let mut reply = Self::reply(&row, &original, replay, t.state, text);
            reply.exportable = t.exportable && reply.kind == Action::Export;
            reply.work_phase = t.work_phase;
            return Ok(reply);
        }
        Ok(Self::reply(
            &row,
            &original,
            replay,
            State::Unknown,
            "暂时查不到任务状态，不会重复执行。稍后可发 /status 再查。".into(),
        ))
    }
    fn reply(row: &Row, orig: &Row, replay: bool, state: State, text: String) -> Reply {
        Reply {
            event: row.event.clone(),
            task: orig.task.clone(),
            state,
            text,
            replay,
            kind: Action::stored(&row.action).expect("private action"),
            exportable: false,
            work_phase: None,
        }
    }
    /// Freeze an unadmitted callback before sending its terminal refusal. A retry of a
    /// busy control must still reach the original task; no refusal is sent or saved for it.
    pub fn begin_channel_refusal(
        &self,
        input: &Inbound,
        is_text: bool,
    ) -> Result<bool, BridgeError> {
        let k = self.bound_key(input, None)?;
        if is_text && Action::parse(&input.text) != Action::Submit {
            return Ok(false);
        }
        self.db.reserve_refusal(&k)
    }
    pub fn finish_channel_refusal(
        &self,
        input: &Inbound,
        confirmed: bool,
    ) -> Result<(), BridgeError> {
        let k = self.bound_key(input, None)?;
        if self.db.original(&k)?.is_none() {
            return Err(BridgeError::Conflict);
        }
        self.db.finish_delivery(&k.event, "refusal", confirmed)
    }
    pub(crate) fn begin_running_indicator(&self, r: &Reply) -> Result<bool, BridgeError> {
        if !r.is_running_submission() {
            return Ok(false);
        }
        self.db
            .begin_running_indicator(&r.event, r.task.as_deref().ok_or(BridgeError::Invalid)?)
    }
    pub(crate) fn begin_phase_update(
        &self,
        r: &Reply,
        previous: &str,
        step: &str,
    ) -> Result<bool, BridgeError> {
        if !r.is_running_submission() {
            return Ok(false);
        }
        self.db.begin_phase_update(
            &r.event,
            r.task.as_deref().ok_or(BridgeError::Invalid)?,
            previous,
            step,
        )
    }
    pub(crate) fn finish_wire_delivery(
        &self,
        r: &Reply,
        step: &str,
        delivery: Result<(), crate::wire::SendError>,
    ) -> Result<(), BridgeError> {
        self.finish_timed_wire_delivery(r, step, delivery, None)
    }
    pub(crate) fn finish_timed_wire_delivery(
        &self,
        r: &Reply,
        step: &str,
        delivery: Result<(), crate::wire::SendError>,
        timing: Option<&str>,
    ) -> Result<(), BridgeError> {
        use crate::wire::SendError::*;
        let status = match delivery {
            Ok(()) => "confirmed",
            Err(Rejected(_)) => "rejected",
            Err(Unknown) => "unknown",
            Err(Invalid | Busy | Offline | Stale) => "not_sent",
        };
        self.db
            .set_timed_delivery_status(&r.event, step, status, timing)
    }
    pub(crate) fn has_running_indicator(&self, r: &Reply) -> Result<bool, BridgeError> {
        self.db.has_running_indicator(&r.event)
    }
    pub(crate) fn begin_stopped_close(&self, r: &Reply) -> Result<bool, BridgeError> {
        Ok(r.kind == Action::Submit
            && r.state == State::Completed
            && self.db.begin_stopped_close(&r.event)?)
    }
    pub(crate) fn finish_stopped_close(
        &self,
        r: &Reply,
        confirmed: bool,
    ) -> Result<(), BridgeError> {
        self.db.finish_delivery(&r.event, "stop_close", confirmed)
    }
    /// Claim the wire intent *before* sending. A lost ACK remains claimed after cold restart.
    pub fn begin_delivery(&self, r: &Reply) -> Result<bool, BridgeError> {
        self.db.begin_delivery(&r.event, r.phase())
    }
    pub(crate) fn begin_initial_text_delivery(&self, r: &Reply) -> Result<bool, BridgeError> {
        match &self.host.native {
            Some(owner) => self
                .db
                .begin_initial_text_final(&r.event, owner.owner_source()),
            None => self.begin_delivery(r),
        }
    }

    pub(crate) fn record_unsent_export(&self, r: &Reply) -> Result<(), BridgeError> {
        self.db.set_delivery_status(&r.event, r.phase(), "not_sent")
    }

    pub(crate) fn begin_export_notice(&self, r: &Reply) -> Result<bool, BridgeError> {
        self.db.begin_export_notice(&r.event)
    }

    /// Same durable final intent as passive completion, but only for the scope's current, unstopped original.
    pub fn begin_notification(&self, input: &Inbound, reply: &Reply) -> Result<bool, BridgeError> {
        self.claim_notification(self.key(input)?, reply, false)
    }

    pub(crate) fn begin_media_notification(
        &self,
        input: &Inbound,
        domain: &'static str,
        digest: &[u8; 32],
        reply: &Reply,
    ) -> Result<bool, BridgeError> {
        self.claim_notification(self.media_key(input, domain, digest)?, reply, true)
    }

    fn claim_notification(
        &self,
        k: Key,
        reply: &Reply,
        require_passive_ack: bool,
    ) -> Result<bool, BridgeError> {
        if k.event != reply.event || reply.kind != Action::Submit || reply.state != State::Completed
        {
            return Ok(false);
        }
        let Some(id) = reply.task.as_deref() else {
            return Ok(false);
        };
        self.db.begin_notification(&k, id, require_passive_ack)
    }

    pub(crate) fn finish_unsent_notification(&self, r: &Reply) -> Result<(), BridgeError> {
        self.db.set_delivery_status(&r.event, r.phase(), "not_sent")
    }

    pub fn finish_delivery(&self, r: &Reply, confirmed: bool) -> Result<(), BridgeError> {
        self.db.finish_delivery(&r.event, r.phase(), confirmed)
    }
}
fn completed_status(text: String, exportable: bool, receipt: Option<InitialTextReceipt>) -> String {
    const DONE: &str = "已完成。\n";
    let note = receipt.map(|receipt| match receipt {
        InitialTextReceipt::Confirmed => "原回复投递：企微已确认接收（不代表已读）。",
        InitialTextReceipt::Rejected => "原回复投递：企微明确拒绝接收。",
        InitialTextReceipt::Unknown => "原回复投递：企微是否接收尚未确认。",
    });
    let note = note.filter(|note| {
        // Do not let optional delivery metadata displace any original answer bytes.
        let overhead = note.len() + if exportable { DONE.len() + 2 } else { 1 };
        text.len() <= crate::reply::STREAM_BYTES.saturating_sub(overhead)
    });
    match (exportable, note) {
        (true, Some(note)) => format!("{DONE}{note}\n\n{text}"),
        (false, Some(note)) => format!("{text}\n{note}"),
        (true, None) => format!("{DONE}{text}"),
        (false, None) => text,
    }
}

impl Reply {
    pub(crate) fn is_running_submission(&self) -> bool {
        self.kind == Action::Submit && self.state == State::Working && self.task.is_some()
    }
    pub(crate) fn is_ordinary_submission(&self) -> bool {
        self.kind == Action::Submit
            && self
                .task
                .as_deref()
                .and_then(ordinary_task_reference)
                .is_some()
    }

    /// UTF-8 reading copy of verified A2A text artifacts only; never claim a generated local file.
    pub fn export_bytes(&self) -> Option<&[u8]> {
        self.exportable.then_some(self.text.as_bytes())
    }
    pub(super) fn is_ordinary_final_submission(&self) -> bool {
        self.phase() == "final" && self.is_ordinary_submission()
    }

    fn phase(&self) -> &'static str {
        if self.kind != Action::Submit {
            "control"
        } else if matches!(self.state, State::Working | State::Unknown) {
            "progress"
        } else {
            "final"
        }
    }
}

#[cfg(test)]
mod notification_keys {
    use super::*;

    #[test]
    fn deferred_file_requires_confirmed_progress_for_the_exact_original() {
        let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let bridge = Bridge::open(
            &root.path().join("events.sqlite"),
            "http://127.0.0.1:8001",
            Policy {
                instance: "local".into(),
                bot: "original-bot".into(),
                allowed_users: vec!["original-owner".into()],
                ..Policy::default()
            },
        )
        .unwrap();
        let (domain, digest) = ("file:text/plain", [4; 32]);
        // Keep an earlier event's confirmed close in the same database. It
        // must not satisfy the durable gate for another event with no ACK.
        for progress in ["confirmed", "missing", "sending", "unknown"] {
            let input = Inbound {
                bot: "original-bot".into(),
                sender: "original-owner".into(),
                group: None,
                msgid: format!("file-{progress}"),
                generation: "1".into(),
                text: "synthetic caption".into(),
            };
            let key = bridge.media_key(&input, domain, &digest).unwrap();
            assert!(matches!(
                bridge.db.admit(&key, Action::Submit, 0, false, false),
                Ok(Admission::New(_))
            ));
            let task = format!("task-{progress}");
            bridge
                .db
                .save_task(&key.event, &task, State::Working)
                .unwrap();
            let row = bridge.db.get(&key.event).unwrap();
            let working = Bridge::reply(&row, &row, false, State::Working, "working".into());
            if progress != "missing" {
                assert!(bridge.begin_delivery(&working).unwrap());
            }
            if matches!(progress, "unknown" | "confirmed") {
                bridge
                    .finish_delivery(&working, progress == "confirmed")
                    .unwrap();
            }
            bridge
                .db
                .save_task(&key.event, &task, State::Completed)
                .unwrap();
            let row = bridge.db.get(&key.event).unwrap();
            let reply = Bridge::reply(&row, &row, false, State::Completed, "result".into());
            let claim = |input: &Inbound, domain: &'static str, digest: &[u8; 32]| {
                bridge
                    .begin_media_notification(input, domain, digest, &reply)
                    .unwrap()
            };
            if progress != "confirmed" {
                assert!(!claim(&input, domain, &digest), "progress: {progress}");
                continue;
            }

            assert!(!bridge.begin_notification(&input, &reply).unwrap());
            assert!(!claim(&input, "file:image/png", &digest));
            assert!(!claim(&input, domain, &[8; 32]));
            let reconnected = Inbound {
                generation: "2".into(),
                ..input.clone()
            };
            assert!(!claim(&reconnected, domain, &digest));
            assert!(claim(&input, domain, &digest));
            assert!(!claim(&input, domain, &digest));
        }
    }
}

#[cfg(test)]
mod status_view {
    use super::{InitialTextReceipt, completed_status};
    use crate::reply::STREAM_BYTES;

    #[test]
    fn original_delivery_note_does_not_displace_utf8_answer_bytes() {
        const DONE: &str = "已完成。\n";
        const NOTE: &str = "原回复投递：企微已确认接收（不代表已读）。";
        let answer = |n: usize| {
            let chars = "🪶中";
            format!(
                "{}{}",
                chars.repeat(n / chars.len()),
                "x".repeat(n % chars.len())
            )
        };
        let receipt = Some(InitialTextReceipt::Confirmed);
        for exportable in [true, false] {
            let unlabelled_overhead = if exportable { DONE.len() } else { 0 };
            let labelled_overhead =
                unlabelled_overhead + NOTE.len() + if exportable { 2 } else { 1 };
            let last_fit = STREAM_BYTES - labelled_overhead;
            let raw = answer(last_fit);
            let expected = if exportable {
                format!("{DONE}{NOTE}\n\n{raw}")
            } else {
                format!("{raw}\n{NOTE}")
            };
            assert_eq!(expected.len(), STREAM_BYTES);
            assert_eq!(completed_status(raw, exportable, receipt), expected);

            for bytes in [
                last_fit + 1,
                STREAM_BYTES - unlabelled_overhead,
                STREAM_BYTES + 7,
            ] {
                let raw = answer(bytes);
                let expected = if exportable {
                    format!("{DONE}{raw}")
                } else {
                    raw.clone()
                };
                assert_eq!(completed_status(raw, exportable, receipt), expected);
            }
        }
    }
}
