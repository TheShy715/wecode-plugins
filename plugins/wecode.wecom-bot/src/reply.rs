//! Replies may only use the authenticated callback's connection and recipient.
//! SDK: WecomTeam/aibot-node-sdk 80615b98, src/{client,types/api}.ts.
use crate::wire::{SendError, Wire};
use serde_json::{Value, json};

/// Official UTF-8 byte limit for a stream update. For proactive Markdown the
/// same bound is our local upper limit, not a claim about tenant quotas.
pub const STREAM_BYTES: usize = 20_480;

pub(crate) fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && !s.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn id<'a>(value: &'a Value, name: &str) -> Result<&'a str, SendError> {
    value
        .get(name)
        .and_then(Value::as_str)
        .filter(|s| valid_id(s))
        .ok_or(SendError::Invalid)
}

/// Raw remote identity, never a path or a model-selected recipient.
/// The distinction between a DM and a group with the same ID is significant.
#[derive(Clone, Eq, PartialEq)]
pub struct MessageScope {
    bot: String,
    sender: String,
    chat: String,
    group: bool,
    event: String,
    generation: u64,
}

impl MessageScope {
    /// Call only for an authenticated message callback *after* local ACL
    /// admission. This checks framing/identity, not authorization.
    pub(crate) fn from_callback(
        expected_bot: &str,
        body: &Value,
        generation: u64,
    ) -> Result<Self, SendError> {
        let bot = id(body, "aibotid")?;
        if generation == 0 || bot != expected_bot {
            return Err(SendError::Invalid);
        }
        let sender = id(&body["from"], "userid")?;
        let (group, chat) = match body["chattype"].as_str() {
            // The SDK defines chatid only for groups. Never route a DM using
            // an optional chatid or a recipient embedded in its text.
            Some("single") => (false, sender),
            Some("group") => (true, id(body, "chatid")?),
            _ => return Err(SendError::Invalid),
        };
        Ok(Self {
            bot: bot.to_owned(),
            sender: sender.to_owned(),
            chat: chat.to_owned(),
            group,
            generation,
            event: id(body, "msgid")?.to_owned(),
        })
    }
    pub fn bot(&self) -> &str {
        &self.bot
    }
    pub fn sender(&self) -> &str {
        &self.sender
    }
    pub fn chat(&self) -> &str {
        &self.chat
    }
    pub fn is_group(&self) -> bool {
        self.group
    }
    pub fn event(&self) -> &str {
        &self.event
    }
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }
}

/// Does not serialize, reconnect, own a task ledger or retry. The caller
/// records intent before sending, classifies Unknown, and enforces Stop and
/// proactive permission before asking for a notification.
#[derive(Clone)]
pub struct ReplyTarget {
    wire: Wire,
    generation: u64,
    request_id: String,
    scope: MessageScope,
}

impl ReplyTarget {
    pub fn from_callback(
        wire: &Wire,
        expected_bot: &str,
        body: &Value,
        req_id: &str,
        generation: u64,
    ) -> Result<Self, SendError> {
        if !valid_id(req_id) || req_id.len() > 256 {
            return Err(SendError::Invalid);
        }
        if !wire.is_current(generation) {
            return Err(SendError::Stale);
        }
        Ok(Self {
            wire: wire.clone(),
            generation,
            request_id: req_id.to_owned(),
            scope: MessageScope::from_callback(expected_bot, body, generation)?,
        })
    }
    pub fn is_current(&self) -> bool {
        self.wire.is_current(self.generation)
    }
    pub fn scope(&self) -> &MessageScope {
        &self.scope
    }
    pub async fn stream(
        &self,
        stream_id: &str,
        content: &str,
        finish: bool,
    ) -> Result<(), SendError> {
        self.passive(stream_body(stream_id, content, finish)?).await
    }
    /// Only for explicitly permitted delivery to the original callback's chat.
    pub async fn notify(&self, content: &str) -> Result<(), SendError> {
        if content.is_empty() || content.len() > STREAM_BYTES {
            return Err(SendError::Invalid);
        }
        self.proactive(json!({"msgtype":"markdown","markdown":{"content":content}}))
            .await
    }
    pub(crate) async fn passive(&self, body: Value) -> Result<(), SendError> {
        self.wire
            .send(
                self.generation,
                "aibot_respond_msg",
                Some(&self.request_id),
                body,
            )
            .await
            .map(|_| ())
    }
    pub(crate) async fn proactive(&self, mut body: Value) -> Result<(), SendError> {
        // Private caller constructs the media/Markdown body; enforce the
        // original address here instead of accepting a destination argument.
        let fields = body.as_object_mut().ok_or(SendError::Invalid)?;
        fields.insert("chatid".into(), Value::String(self.scope.chat.clone()));
        self.wire
            .send(self.generation, "aibot_send_msg", None, body)
            .await
            .map(|_| ())
    }
    pub(crate) async fn upload_command(
        &self,
        cmd: &'static str,
        body: Value,
    ) -> Result<Value, SendError> {
        self.wire.send(self.generation, cmd, None, body).await
    }
}

/// Supply the actual cumulative text (or a truthful progress message), not
/// sliced copies of a completed response masquerading as model streaming.
pub fn stream_body(stream_id: &str, content: &str, finish: bool) -> Result<Value, SendError> {
    if !valid_id(stream_id) || content.len() > STREAM_BYTES || (content.is_empty() && !finish) {
        return Err(SendError::Invalid);
    }
    Ok(json!({"msgtype":"stream","stream":{"id":stream_id,"content":content,"finish":finish}}))
}
