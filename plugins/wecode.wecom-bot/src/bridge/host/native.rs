//! UI transport for an owner-bound ordinary WeCode conversation. This is not
//! negotiated through the public A2A card and never falls back to A2A.
use super::{Fault, Host, Task};
use crate::bridge::{BridgeError, PROCESSING, State, valid_id};
use reqwest::Response;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zeroize::Zeroizing;

const MAX_RECEIPT_BYTES: usize = 1024 * 1024;

pub(in crate::bridge) struct NativeReference<'a> {
    pub thread: &'a str,
    pub run: &'a str,
}
impl<'a> NativeReference<'a> {
    pub const PREFIX: &str = "ordinary-v1:";
    pub fn parse(id: &'a str) -> Option<Self> {
        let (thread, run) = id.strip_prefix(Self::PREFIX)?.split_once(':')?;
        (path_id(thread) && path_id(run)).then_some(Self { thread, run })
    }
}
fn path_id(id: &str) -> bool {
    valid_id(id)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

pub(super) struct NativeTask {
    pub(super) thread_id: String,
    pub(super) receipt: Task,
}

impl NativeTask {
    pub(super) fn stored(self) -> Task {
        let mut receipt = self.receipt;
        receipt.id = format!(
            "{}{}:{}",
            NativeReference::PREFIX,
            self.thread_id,
            receipt.id
        );
        receipt
    }
}

pub(in crate::bridge) struct OwnerChannel {
    token: Zeroizing<String>,
    source: String,
    workspace_binding: String,
}

impl OwnerChannel {
    pub(in crate::bridge) fn new(
        token: Zeroizing<String>,
        source: String,
        workspace_binding: String,
    ) -> Result<Self, BridgeError> {
        if token.len() != 64
            || !token
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || !valid_id(&source)
            || !canonical_uuid(&workspace_binding)
        {
            return Err(BridgeError::Invalid);
        }
        Ok(Self {
            token,
            source,
            workspace_binding,
        })
    }

    pub(super) async fn send(
        &self,
        host: &Host,
        context: &str,
        message: &str,
        text: &str,
    ) -> Result<NativeTask, Fault> {
        self.call(host, context, message, Operation::Send(text), None)
            .await
    }

    pub(super) async fn inspect(
        &self,
        host: &Host,
        context: &str,
        message: &str,
        expected: Option<(&str, &str)>,
        cancel: bool,
    ) -> Result<NativeTask, Fault> {
        self.call(
            host,
            context,
            message,
            if cancel {
                Operation::Stop
            } else {
                Operation::Get
            },
            expected,
        )
        .await
    }

    async fn call(
        &self,
        host: &Host,
        context: &str,
        message: &str,
        op: Operation<'_>,
        expected: Option<(&str, &str)>,
    ) -> Result<NativeTask, Fault> {
        if !valid_id(context) || !valid_id(message) {
            return Err(Fault::Rejected);
        }
        let request = Envelope {
            source: &self.source,
            context,
            message,
            workspace_binding: &self.workspace_binding,
            text: op.text(),
        };
        let response = host
            .client
            .post(format!("{}/api/channels/v1/{}", host.base, op.segment()))
            .bearer_auth(self.token.as_str())
            .json(&request)
            .send()
            .await
            .map_err(|_| Fault::Uncertain)?;
        let status = response.status();
        let body = read_json(response).await?;
        if !status.is_success() {
            // No retries or implicit fallback on transport errors, arbitrary
            // status codes, or a mere absence of a receipt from a read.
            let rejected = matches!(op, Operation::Send(_))
                && body.get("admitted") == Some(&Value::Bool(false));
            let missing_model = status == reqwest::StatusCode::SERVICE_UNAVAILABLE
                && body["code"] == "model_not_configured";
            return Err(if rejected && missing_model {
                Fault::ModelUnavailable
            } else if rejected && status.is_client_error() {
                Fault::Rejected
            } else {
                Fault::Uncertain
            });
        }
        receipt(body, &request, expected)
    }
}

fn canonical_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(n, b)| {
            if matches!(n, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit() && !b.is_ascii_uppercase()
            }
        })
}

#[derive(Clone, Copy)]
enum Operation<'a> {
    Send(&'a str),
    Get,
    Stop,
}
impl<'a> Operation<'a> {
    fn segment(self) -> &'static str {
        match self {
            Self::Send(_) => "send",
            Self::Get => "get",
            Self::Stop => "stop",
        }
    }
    fn text(self) -> Option<&'a str> {
        match self {
            Self::Send(text) => Some(text),
            _ => None,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Envelope<'a> {
    source: &'a str,
    context: &'a str,
    message: &'a str,
    workspace_binding: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    source: String,
    context: String,
    message: String,
    thread_id: String,
    run_id: String,
    status: Status,
    text: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Running,
    Completed,
    Stopped,
    Unknown,
}

fn receipt(
    value: Value,
    request: &Envelope<'_>,
    expected: Option<(&str, &str)>,
) -> Result<NativeTask, Fault> {
    let r: Receipt = serde_json::from_value(value).map_err(|_| Fault::Uncertain)?;
    if (r.source.as_str(), r.context.as_str(), r.message.as_str())
        != (request.source, request.context, request.message)
        || !path_id(&r.thread_id)
        || !path_id(&r.run_id)
        || expected.is_some_and(|(thread, run)| thread != r.thread_id || run != r.run_id)
    {
        return Err(Fault::Uncertain);
    }
    let (state, text, exportable) = match r.status {
        Status::Running => (State::Working, PROCESSING.into(), false),
        Status::Completed => match r.text.filter(|text| !text.trim().is_empty()) {
            Some(text) => (State::Completed, text, true),
            None => (
                State::Completed,
                "已完成，可在 WeCode 中查看结果。".into(),
                false,
            ),
        },
        Status::Stopped => (State::Canceled, "任务已停止。".into(), false),
        Status::Unknown => (
            State::Unknown,
            "任务结果暂未确认，可在 WeCode 中查看。".into(),
            false,
        ),
    };
    Ok(NativeTask {
        thread_id: r.thread_id,
        receipt: Task {
            id: r.run_id,
            state,
            text,
            exportable,
        },
    })
}

async fn read_json(mut response: Response) -> Result<Value, Fault> {
    if response
        .content_length()
        .is_some_and(|n| n > MAX_RECEIPT_BYTES as u64)
    {
        return Err(Fault::Uncertain);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Fault::Uncertain)? {
        if chunk.len() > MAX_RECEIPT_BYTES.saturating_sub(bytes.len()) {
            return Err(Fault::Uncertain);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| Fault::Uncertain)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn owner_transport_is_local_correlated_and_never_replays_on_error() {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            net::TcpListener,
        };
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let local = format!("http://{}", server.local_addr().unwrap());
        let fixture_token = "70".repeat(32);
        let wanted_token = fixture_token.clone();
        let capture = std::thread::spawn(move || {
            for (operation, http, response) in [
                (
                    "send",
                    "200 OK",
                    json!({"source":"owner","context":"conversation","message":"delivery","threadId":"thread","runId":"run","status":"running"}),
                ),
                (
                    "get",
                    "200 OK",
                    json!({"source":"owner","context":"conversation","message":"delivery","threadId":"thread","runId":"run","status":"completed","text":"verified"}),
                ),
                ("stop", "404 Not Found", json!({"admitted":false})),
                (
                    "send",
                    "503 Service Unavailable",
                    json!({"admitted":false,"code":"model_not_configured"}),
                ),
                ("send", "502 Bad Gateway", json!({"admitted":false})),
            ] {
                let (mut socket, _) = server.accept().unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert_eq!(
                    line,
                    format!("POST /api/channels/v1/{operation} HTTP/1.1\r\n")
                );
                let mut headers = std::collections::HashMap::new();
                loop {
                    line.clear();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    let (k, v) = line.trim_end().split_once(':').unwrap();
                    headers.insert(k.to_ascii_lowercase(), v.trim().to_owned());
                }
                assert_eq!(headers["authorization"], format!("Bearer {wanted_token}"));
                let mut body = vec![0; headers["content-length"].parse::<usize>().unwrap()];
                reader.read_exact(&mut body).unwrap();
                let body: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(body["source"], "owner");
                assert_eq!(
                    body["workspaceBinding"],
                    "a9ceae84-b7c9-49ab-9d37-cf17ceb90932"
                );
                assert!(body.get("tools").is_none() && body.get("workingDirectory").is_none());
                assert_eq!(
                    body.get("text").and_then(Value::as_str),
                    (operation == "send").then_some("Open my project")
                );
                let bytes = response.to_string();
                write!(socket,"HTTP/1.1 {http}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bytes}",bytes.len()).unwrap();
            }
        });
        let host = Host::new(&local, "test-origin".into()).unwrap();
        let channel = OwnerChannel::new(
            Zeroizing::new(fixture_token),
            "owner".into(),
            "a9ceae84-b7c9-49ab-9d37-cf17ceb90932".into(),
        )
        .unwrap();
        let send = || channel.send(&host, "conversation", "delivery", "Open my project");
        let started = send().await.ok().unwrap();
        assert_eq!(started.receipt.state, State::Working);
        let found = channel
            .inspect(
                &host,
                "conversation",
                "delivery",
                Some(("thread", "run")),
                false,
            )
            .await
            .ok()
            .unwrap();
        assert_eq!(found.receipt.text, "verified");
        assert!(matches!(
            channel
                .inspect(
                    &host,
                    "conversation",
                    "delivery",
                    Some(("thread", "run")),
                    true
                )
                .await,
            Err(Fault::Uncertain)
        ));
        assert!(matches!(send().await, Err(Fault::ModelUnavailable)));
        assert!(matches!(send().await, Err(Fault::Uncertain)));
        capture.join().unwrap();
    }
    #[test]
    fn receipts_must_match_source_conversation_delivery_and_existing_run() {
        let request = Envelope {
            source: "bot-a",
            context: "chat-a",
            message: "delivery-a",
            workspace_binding: "a9ceae84-b7c9-49ab-9d37-cf17ceb90932",
            text: Some("current directory"),
        };
        let complete = json!({"source":"bot-a","context":"chat-a","message":"delivery-a",
            "threadId":"ordinary-thread","runId":"ordinary-run","status":"completed","text":"result"});
        let result = receipt(
            complete.clone(),
            &request,
            Some(("ordinary-thread", "ordinary-run")),
        )
        .ok()
        .unwrap();
        assert_eq!(result.thread_id, "ordinary-thread");
        assert_eq!(result.receipt.text, "result");
        assert!(result.receipt.exportable);
        for key in ["source", "context", "message", "threadId", "runId"] {
            let mut other = complete.clone();
            other[key] = json!("wrong");
            assert!(
                receipt(other, &request, Some(("ordinary-thread", "ordinary-run"))).is_err(),
                "{key}"
            );
        }
        let mut pending = complete;
        pending["status"] = json!("running");
        pending["text"] = json!("unexpected internal text");
        let result = receipt(pending, &request, None).ok().unwrap();
        assert_eq!(result.receipt.text, PROCESSING);
        assert!(!result.receipt.exportable);
    }
}
