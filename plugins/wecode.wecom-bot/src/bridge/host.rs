//! Public, owner-selected local A2A. No ambient tools, proxies, redirects or name-based discovery.
use super::{BridgeError, State, valid_id};
use crate::ledger::{Ledger, Row};
use reqwest::{Client, Response, Url, redirect};
use serde_json::{Value, json};
use std::{net::IpAddr, time::Duration};

mod native;
pub(super) use native::{NativeReference, OwnerChannel};

pub(super) const TOOL_SCOPE: &str = "urn:wecode:a2a:tool-scope:v1";
pub(super) struct Host {
    client: Client,
    slot: String,
    pub base: String,
    pub peer: Option<String>,
    pub allowed: Vec<String>,
    pub native: Option<OwnerChannel>,
}
pub(super) enum Route<'a> {
    Ordinary(&'a OwnerChannel),
    A2a(Interface),
}
pub(super) struct Interface {
    pub(super) png: bool,
    url: String,
    peer: Option<(String, String)>,
}
pub(super) struct Task {
    pub id: String,
    pub state: State,
    pub text: String,
    pub exportable: bool,
    pub work_phase: Option<super::WorkPhase>,
}
pub(super) enum Fault {
    Rejected,
    ModelUnavailable,
    ConversationBusy,
    ModelRefusesImages,
    InvalidImage,
    ImageUpgradeNeeded,
    FileUpgradeNeeded,
    InvalidFile,
    FileQuota,
    ResumeNotReady,
    ResumeSettling,
    ResumeUnknownWork,
    ResumeUpgradeNeeded,
    ResumeInputRejected,
    ResumeInputUnconfirmed,
    Uncertain,
}
async fn json_body(mut r: Response, max: usize) -> Result<Value, BridgeError> {
    if !r.status().is_success() || r.content_length().is_some_and(|v| v > max as u64) {
        return Err(BridgeError::Host);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = r.chunk().await.map_err(|_| BridgeError::Host)? {
        if chunk.len() > max.saturating_sub(bytes.len()) {
            return Err(BridgeError::Host);
        }
        bytes.extend_from_slice(&chunk)
    }
    serde_json::from_slice(&bytes).map_err(|_| BridgeError::Host)
}
impl Host {
    pub fn new(base: &str, slot: String) -> Result<Self, BridgeError> {
        let u = Url::parse(base).map_err(|_| BridgeError::Invalid)?;
        let loopback = match u.host() {
            Some(url::Host::Ipv4(a)) => IpAddr::from(a).is_loopback(),
            Some(url::Host::Ipv6(a)) => a.is_loopback(),
            _ => false,
        };
        if u.scheme() != "http"
            || !loopback
            || u.path() != "/"
            || u.query().is_some()
            || u.fragment().is_some()
            || !u.username().is_empty()
            || u.password().is_some()
        {
            return Err(BridgeError::Invalid);
        }
        Ok(Self {
            client: Client::builder()
                .timeout(Duration::from_secs(12))
                .connect_timeout(Duration::from_secs(3))
                .no_proxy()
                .redirect(redirect::Policy::none())
                .build()
                .map_err(|_| BridgeError::Host)?,
            base: u.origin().ascii_serialization(),
            slot,
            peer: None,
            allowed: vec![],
            native: None,
        })
    }
    /// An advertised extension and strict SendMessage metadata independently fail closed at upgrade races.
    pub async fn interface(
        &self,
        db: &Ledger,
        require_tools: bool,
    ) -> Result<Interface, BridgeError> {
        let res = self
            .client
            .get(format!("{}/.well-known/agent-card.json", self.base))
            .send()
            .await
            .map_err(|_| BridgeError::Host)?;
        let field = |name: &str| -> Result<Option<String>, BridgeError> {
            res.headers()
                .get(name)
                .map(|h| {
                    let s = h.to_str().map_err(|_| BridgeError::Host)?;
                    if !valid_id(s) {
                        return Err(BridgeError::Host);
                    }
                    Ok(s.to_owned())
                })
                .transpose()
        };
        let p = field("x-wecode-a2a-peer-id")?;
        let g = field("x-wecode-a2a-generation")?;
        let peer = match (p, g) {
            (None, None) => None,
            (Some(p), Some(g)) => Some((p, g)),
            _ => return Err(BridgeError::Host),
        };
        if self
            .peer
            .as_ref()
            .is_some_and(|wanted| peer.as_ref().map(|v| &v.0) != Some(wanted))
        {
            return Err(BridgeError::Host);
        }
        let card = json_body(res, 96 * 1024).await?;
        let url = format!("{}/a2a/rpc", self.base);
        if !card["supportedInterfaces"].as_array().is_some_and(|a| {
            a.iter().any(|i| {
                i["url"] == url
                    && i["protocolBinding"] == "JSONRPC"
                    && i["protocolVersion"] == "1.0"
                    && i.get("tenant").is_none()
            })
        }) || !card
            .get("securityRequirements")
            .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
            || card["capabilities"]["extensions"]
                .as_array()
                .is_some_and(|a| {
                    a.iter()
                        .any(|e| e["required"] == true && e["uri"] != TOOL_SCOPE)
                })
        {
            return Err(BridgeError::Host);
        }
        if require_tools
            && !card["capabilities"]["extensions"]
                .as_array()
                .is_some_and(|a| a.iter().any(|e| e["uri"] == TOOL_SCOPE))
        {
            return Err(BridgeError::UnsupportedHost);
        }
        db.pin_peer(
            &self.slot,
            &self.base,
            peer.as_ref().map(|p| p.0.as_str()),
            self.peer.is_some(),
        )?;
        let png = card["skills"].as_array().is_some_and(|s| {
            s.iter().any(|v| {
                v["id"] == "scoped-inline-png"
                    && v["inputModes"]
                        .as_array()
                        .is_some_and(|m| m.iter().any(|m| m == "image/png"))
            })
        });
        Ok(Interface { url, peer, png })
    }
    async fn rpc(
        &self,
        api: &Interface,
        method: &str,
        params: Value,
        scope: bool,
    ) -> Result<Value, Fault> {
        let mut request = self.client.post(&api.url).header("A2A-Version", "1.0");
        if scope {
            request = request.header("A2A-Extensions", TOOL_SCOPE);
        }
        if let Some((p, g)) = &api.peer {
            request = request
                .header("x-wecode-a2a-peer-id", p)
                .header("x-wecode-a2a-generation", g);
        }
        let res = request
            .json(&json!({"id":1,"jsonrpc":"2.0","method":method,"params":params}))
            .send()
            .await
            .map_err(|_| Fault::Uncertain)?;
        let scoped_receipt = !scope || {
            let mut extensions = res.headers().get_all("a2a-extensions").iter();
            matches!((extensions.next(),extensions.next()),(Some(v), None) if v==TOOL_SCOPE)
        };
        let body = json_body(res, 1024 * 1024)
            .await
            .map_err(|_| Fault::Uncertain)?;
        if body["id"] != 1 || body["jsonrpc"] != "2.0" {
            return Err(Fault::Uncertain);
        }
        if let Some(error) = body.get("error") {
            // Only a documented pre-admission invalid-request/unsupported-input fault is a known rejection.
            return Err(match (error["code"].as_i64(), error["message"].as_str()) {
                (Some(-32603), Some("model not configured")) if method == "SendMessage" => {
                    Fault::ModelUnavailable
                }
                (Some(-32600 | -32601 | -32602 | -32005 | -32008), _) => Fault::Rejected,
                _ => Fault::Uncertain,
            });
        }
        if !scoped_receipt {
            return Err(Fault::Uncertain);
        }
        body.get("result").cloned().ok_or(Fault::Uncertain)
    }
    /// Only an owner-bound private chat may select the ordinary tool conversation.
    /// Images are not sent by a different runtime in the middle of that conversation.
    pub async fn route(
        &self,
        db: &Ledger,
        direct: bool,
        image: bool,
    ) -> Result<Route<'_>, BridgeError> {
        if direct && let Some(channel) = &self.native {
            return Ok(Route::Ordinary(channel));
        }
        let api = self.interface(db, true).await?;
        if image && !api.png {
            return Err(BridgeError::UnsupportedImage);
        }
        Ok(Route::A2a(api))
    }

    pub async fn send(
        &self,
        route: &Route<'_>,
        event: &str,
        context: &str,
        text: &str,
        media: Option<super::InputMedia<'_>>,
        previous: Option<&Row>,
    ) -> Result<Task, Fault> {
        match route {
            Route::Ordinary(channel) => {
                let original = previous
                    .map(|row| {
                        row.task
                            .as_deref()
                            .and_then(NativeReference::parse)
                            .ok_or(Fault::ResumeNotReady)
                    })
                    .transpose()?;
                let task = channel
                    .send(
                        self,
                        context,
                        event,
                        text,
                        media,
                        previous.map(|p| p.event.as_str()),
                    )
                    .await?;
                if original.is_some_and(|p| task.thread_id != p.thread || task.receipt.id == p.run)
                {
                    return Err(Fault::Uncertain);
                }
                Ok(task.stored())
            }
            Route::A2a(_) if previous.is_some() => Err(Fault::ResumeNotReady),
            Route::A2a(api) => {
                let png = match media {
                    None => None,
                    Some(super::InputMedia::Png(bytes)) => Some(bytes),
                    Some(super::InputMedia::TextFile(_) | super::InputMedia::FilePng(_)) => {
                        return Err(Fault::Rejected);
                    }
                };
                self.send_a2a(api, event, context, text, png).await
            }
        }
    }

    pub async fn observe_resume(&self, row: &Row, previous: &Row) -> Result<Task, Fault> {
        let channel = self.native.as_ref().ok_or(Fault::ResumeNotReady)?;
        let original = previous
            .task
            .as_deref()
            .and_then(NativeReference::parse)
            .ok_or(Fault::ResumeNotReady)?;
        let task = channel
            .observe_resume(self, &row.context, &row.event, &previous.event)
            .await?;
        if task.thread_id != original.thread || task.receipt.id == original.run {
            return Err(Fault::Uncertain);
        }
        Ok(task.stored())
    }

    async fn send_a2a(
        &self,
        api: &Interface,
        event: &str,
        context: &str,
        text: &str,
        png: Option<&[u8]>,
    ) -> Result<Task, Fault> {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let mut parts = vec![];
        if !text.is_empty() {
            parts.push(json!({"text":text,"mediaType":"text/plain"}))
        }
        if let Some(png) = png {
            parts.push(json!({"mediaType":"image/png","raw":STANDARD.encode(png)}))
        }
        let v=self.rpc(api,"SendMessage", json!({"message":{"role":"ROLE_USER","messageId":event,"contextId":context,"parts":parts},
                "configuration":{"returnImmediately":true},"metadata":{(TOOL_SCOPE):{"allowedTools":&self.allowed}}}),true).await?;
        task(&v["task"], context, None)
    }
    pub async fn inspect(
        &self,
        db: &Ledger,
        id: &str,
        ctx: &str,
        event: &str,
        cancel: bool,
    ) -> Result<Task, BridgeError> {
        if id.starts_with(NativeReference::PREFIX) {
            let reference = NativeReference::parse(id).ok_or(BridgeError::Conflict)?;
            let channel = self.native.as_ref().ok_or(BridgeError::UnsupportedHost)?;
            return channel
                .inspect(
                    self,
                    ctx,
                    event,
                    Some((reference.thread, reference.run)),
                    cancel,
                )
                .await
                .map(native::NativeTask::stored)
                .map_err(|_| BridgeError::Host);
        }
        let api = self.interface(db, false).await?;
        let v = self
            .rpc(
                &api,
                if cancel { "CancelTask" } else { "GetTask" },
                json!({"id":id}),
                false,
            )
            .await
            .map_err(|_| BridgeError::Host)?;
        task(&v, ctx, Some(id)).map_err(|_| BridgeError::Host)
    }
}
fn task(v: &Value, ctx: &str, wanted: Option<&str>) -> Result<Task, Fault> {
    let id = v["id"]
        .as_str()
        .filter(|s| valid_id(s))
        .ok_or(Fault::Uncertain)?;
    if v["contextId"] != ctx || wanted.is_some_and(|w| w != id) {
        return Err(Fault::Uncertain);
    }
    let mut exportable = false;
    let (state, text) = match v["status"]["state"].as_str() {
        Some("TASK_STATE_COMPLETED") => {
            // Read only text explicitly reported as an artifact, never task history or caller-controlled metadata.
            let mut parts = Vec::new();
            for part in v["artifacts"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|a| a["parts"].as_array().into_iter().flatten())
            {
                if part.get("mediaType").is_none_or(|t| t == "text/plain")
                    && let Some(s) = part["text"].as_str()
                    && !s.is_empty()
                {
                    parts.push(s)
                }
            }
            let result = parts.join("\n");
            exportable = !result.is_empty();
            (
                State::Completed,
                if result.is_empty() {
                    "已完成，可在 WeCode 中查看结果。".into()
                } else {
                    result
                },
            )
        }
        Some("TASK_STATE_WORKING" | "TASK_STATE_SUBMITTED") => {
            (State::Working, super::PROCESSING.into())
        }
        Some("TASK_STATE_INPUT_REQUIRED" | "TASK_STATE_AUTH_REQUIRED") => {
            (State::Working, "任务等待输入或授权，请在本机处理。".into())
        }
        Some("TASK_STATE_CANCELED") => (
            State::Canceled,
            "任务已停止；已发生的外部操作不保证回滚。".into(),
        ),
        Some("TASK_STATE_FAILED" | "TASK_STATE_REJECTED") => (
            State::Failed,
            "任务未能完成，请在 WeCode 中查看详情。".into(),
        ),
        _ => return Err(Fault::Uncertain),
    };
    Ok(Task {
        id: id.to_owned(),
        state,
        text,
        exportable,
        work_phase: None,
    })
}
