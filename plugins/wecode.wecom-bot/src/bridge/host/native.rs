//! UI transport for an owner-bound ordinary WeCode conversation. This is not
//! negotiated through the public A2A card and never falls back to A2A.
use super::{Fault, Host, Task};
use crate::bridge::InputMedia;
use crate::bridge::{BridgeError, PROCESSING, State, WorkPhase, valid_id};
use base64::{Engine as _, engine::general_purpose::STANDARD};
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

    pub(in crate::bridge) fn owner_source(&self) -> &str {
        &self.source
    }

    pub(in crate::bridge) async fn operator_destination(
        &self,
        host: &Host,
        head: &crate::ledger::OperatorHead,
        target: &str,
        label: &str,
    ) -> bool {
        host.client
            .post(format!(
                "{}/api/channels/v1/operator-destination",
                host.base
            ))
            .bearer_auth(self.token.as_str())
            .timeout(std::time::Duration::from_millis(550))
            .json(
                &serde_json::json!({"source":self.source,"context":head.context,
                "message":head.event,"workspaceBinding":self.workspace_binding,"target":target,
                "label":label}),
            )
            .send()
            .await
            .is_ok_and(|response| response.status() == reqwest::StatusCode::NO_CONTENT)
    }

    pub(super) async fn send(
        &self,
        host: &Host,
        context: &str,
        message: &str,
        text: &str,
        media: Option<InputMedia<'_>>,
        resume_from: Option<&str>,
    ) -> Result<NativeTask, Fault> {
        self.call(
            host,
            context,
            message,
            Operation::Send {
                text,
                media,
                resume_from,
            },
            None,
        )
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
                Operation::Get { resume_from: None }
            },
            expected,
        )
        .await
    }

    pub(super) async fn observe_resume(
        &self,
        host: &Host,
        context: &str,
        message: &str,
        previous: &str,
    ) -> Result<NativeTask, Fault> {
        self.call(
            host,
            context,
            message,
            Operation::Get {
                resume_from: Some(previous),
            },
            None,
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
            text: match op {
                Operation::Send { text, .. } => Some(text),
                _ => None,
            },
            image_png: match op {
                Operation::Send {
                    media: Some(InputMedia::Png(bytes) | InputMedia::FilePng(bytes)),
                    ..
                } => Some(STANDARD.encode(bytes)),
                _ => None,
            },
            resume_from: match op {
                Operation::Send { resume_from, .. } | Operation::Get { resume_from } => resume_from,
                _ => None,
            },
            file: match op {
                Operation::Send {
                    media: Some(InputMedia::TextFile(bytes)),
                    ..
                } => Some(File {
                    media_type: "text/plain",
                    data: STANDARD.encode(bytes),
                }),
                _ => None,
            },
        };
        let response = host
            .client
            .post(format!("{}/api/channels/v1/{}", host.base, op.segment()))
            .header("x-wecode-channel-questions", "local-v1")
            .bearer_auth(self.token.as_str())
            .json(&request)
            .send()
            .await
            .map_err(|_| Fault::Uncertain)?;
        let status = response.status();
        let bytes = read_bytes(response).await?;
        let sends_image = matches!(
            op,
            Operation::Send {
                media: Some(InputMedia::Png(_) | InputMedia::FilePng(_)),
                ..
            }
        );
        let sends_file = matches!(
            op,
            Operation::Send {
                media: Some(InputMedia::TextFile(_)),
                ..
            }
        );
        // A previous host rejects unknown JSON fields in the extractor, before
        // admission. Don't turn an arbitrary 422 or transport error into that
        // conclusion and don't retry on A2A (the owner conversation is private).
        let resumes = request.resume_from.is_some();
        if (sends_image || sends_file || resumes)
            && status == reqwest::StatusCode::UNPROCESSABLE_ENTITY
            && std::str::from_utf8(&bytes).is_ok_and(|msg| {
                msg.starts_with("Failed to deserialize the JSON body into the target type:")
                    && msg.contains(if resumes {
                        "unknown field `resumeFrom`"
                    } else if sends_file {
                        "unknown field `file`"
                    } else {
                        "unknown field `imagePng`"
                    })
            })
        {
            return Err(if resumes {
                Fault::ResumeUpgradeNeeded
            } else if sends_file {
                Fault::FileUpgradeNeeded
            } else {
                Fault::ImageUpgradeNeeded
            });
        }
        let body: Value = serde_json::from_slice(&bytes).map_err(|_| Fault::Uncertain)?;
        if !status.is_success() {
            // No retries or implicit fallback on transport errors, arbitrary
            // status codes, or a mere absence of a receipt from a read.
            let rejected = matches!(op, Operation::Send { .. })
                && body.get("admitted") == Some(&Value::Bool(false));
            let missing_model = status == reqwest::StatusCode::SERVICE_UNAVAILABLE
                && body["code"] == "model_not_configured";
            return Err(
                if resumes && body.get("resumeApplied") == Some(&Value::Bool(true)) {
                    if rejected {
                        Fault::ResumeInputRejected
                    } else {
                        Fault::ResumeInputUnconfirmed
                    }
                } else if resumes && rejected && status == reqwest::StatusCode::CONFLICT {
                    match body["code"].as_str() {
                        Some("resume_not_ready") => Fault::ResumeNotReady,
                        Some("resume_settling") => Fault::ResumeSettling,
                        Some("resume_unknown_work") => Fault::ResumeUnknownWork,
                        _ => Fault::Uncertain,
                    }
                } else if rejected && missing_model {
                    Fault::ModelUnavailable
                } else if rejected
                    && status == reqwest::StatusCode::CONFLICT
                    && body["code"] == "conversation_busy"
                {
                    Fault::ConversationBusy
                } else if rejected && sends_file && status.is_client_error() {
                    match body["code"].as_str() {
                        Some("invalid_file") => Fault::InvalidFile,
                        Some("file_quota") => Fault::FileQuota,
                        _ => Fault::Rejected,
                    }
                } else if rejected && sends_image && status.is_client_error() {
                    match body["code"].as_str() {
                        Some("image_not_supported") => Fault::ModelRefusesImages,
                        Some("invalid_image") => Fault::InvalidImage,
                        _ => Fault::Rejected,
                    }
                } else if rejected && status.is_client_error() {
                    Fault::Rejected
                } else {
                    Fault::Uncertain
                },
            );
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
    Send {
        text: &'a str,
        media: Option<InputMedia<'a>>,
        resume_from: Option<&'a str>,
    },
    Get {
        resume_from: Option<&'a str>,
    },
    Stop,
}
impl<'a> Operation<'a> {
    fn segment(self) -> &'static str {
        match self {
            Self::Send { .. } => "send",
            Self::Get { .. } => "get",
            Self::Stop => "stop",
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
    #[serde(skip_serializing_if = "Option::is_none")]
    resume_from: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    image_png: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<File>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct File {
    media_type: &'static str,
    data: String,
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
    // Unrecognized optional extensions from a newer host do not suppress the
    // final answer. Only names from this closed vocabulary can reach WeCom.
    phase: Option<Value>,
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
    let work_phase = if matches!(r.status, Status::Running) {
        match r.phase.as_ref().and_then(Value::as_str) {
            Some("working") => Some(WorkPhase::Working),
            Some("model") => Some(WorkPhase::Model),
            Some("tools") => Some(WorkPhase::Tools),
            Some("local_question") => Some(WorkPhase::LocalQuestion),
            _ => None,
        }
    } else {
        None
    };
    let (state, text, exportable) = match r.status {
        Status::Running => (
            State::Working,
            if work_phase == Some(WorkPhase::LocalQuestion) {
                WorkPhase::LocalQuestion.label()
            } else {
                PROCESSING
            }
            .into(),
            false,
        ),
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
            work_phase,
        },
    })
}

async fn read_bytes(mut response: Response) -> Result<Vec<u8>, Fault> {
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
    Ok(bytes)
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
            for (index, (operation, http, response)) in [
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
                ("send","200 OK",json!({"source":"owner","context":"conversation","message":"delivery","threadId":"thread","runId":"image-run","status":"running","phase":"model"})),
                ("send","400 Bad Request",json!({"admitted":false,"code":"image_not_supported"})),
                ("send","400 Bad Request",json!({"admitted":false,"code":"invalid_image"})),
                ("send","422 Unprocessable Entity",json!("Failed to deserialize the JSON body into the target type: unknown field `imagePng`, expected …")),
                ("send","422 Unprocessable Entity",json!("unclassified error")),
                ("send","409 Conflict",json!({"admitted":false,"code":"conversation_busy"})),
                ("send","409 Conflict",json!({"code":"conversation_busy"})),
                ("send","409 Conflict",json!({"admitted":false,"code":"resume_settling"})),
                ("send","409 Conflict",json!({"admitted":false,"code":"resume_unknown_work"})),
                ("send","503 Service Unavailable",json!({"resumeApplied":true,"admitted":false,"code":"model_not_configured"})),
                ("send","503 Service Unavailable",json!({"resumeApplied":true,"code":"resume_input_unconfirmed"})),
                ("send","422 Unprocessable Entity",json!("Failed to deserialize the JSON body into the target type: unknown field `resumeFrom`, expected …")),
                ("send","502 Bad Gateway",json!("unclassified transport response")),
                ("get","409 Conflict",json!({"resumeApplied":true,"code":"resume_input_unconfirmed"})),
                ("get","200 OK",json!({"source":"owner","context":"conversation","message":"delivery","threadId":"thread","runId":"new-run","status":"completed","text":"remaining effect finished"})),
            ].into_iter().enumerate() {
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
                assert_eq!(headers["x-wecode-channel-questions"], "local-v1");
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
                    (operation == "send").then_some(match index {
                        0..5=> "Open my project",
                        5..12=> "",
                        _=> "finish the confirmed work",
                    })
                );
                assert_eq!(body.get("imagePng").and_then(Value::as_str), (5..12).contains(&index).then_some("UE5H"));
                assert_eq!(body.get("resumeFrom").and_then(Value::as_str), (index >= 12).then_some("previous-event"));
                let bytes = response.as_str().map(String::from).unwrap_or_else(|| response.to_string());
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
        let send = || {
            channel.send(
                &host,
                "conversation",
                "delivery",
                "Open my project",
                None,
                None,
            )
        };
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
        let image = || {
            channel.send(
                &host,
                "conversation",
                "delivery",
                "",
                Some(InputMedia::Png(b"PNG")),
                None,
            )
        };
        assert_eq!(
            image().await.ok().unwrap().receipt.work_phase,
            Some(WorkPhase::Model)
        );
        assert!(matches!(image().await, Err(Fault::ModelRefusesImages)));
        assert!(matches!(image().await, Err(Fault::InvalidImage)));
        assert!(matches!(image().await, Err(Fault::ImageUpgradeNeeded)));
        assert!(matches!(image().await, Err(Fault::Uncertain)));
        assert!(matches!(image().await, Err(Fault::ConversationBusy)));
        assert!(matches!(image().await, Err(Fault::Uncertain)));
        let resume = || {
            channel.send(
                &host,
                "conversation",
                "delivery",
                "finish the confirmed work",
                None,
                Some("previous-event"),
            )
        };
        assert!(matches!(resume().await, Err(Fault::ResumeSettling)));
        assert!(matches!(resume().await, Err(Fault::ResumeUnknownWork)));
        assert!(matches!(resume().await, Err(Fault::ResumeInputRejected)));
        assert!(matches!(resume().await, Err(Fault::ResumeInputUnconfirmed)));
        assert!(matches!(resume().await, Err(Fault::ResumeUpgradeNeeded)));
        assert!(matches!(resume().await, Err(Fault::Uncertain)));
        let observe =
            || channel.observe_resume(&host, "conversation", "delivery", "previous-event");
        assert!(matches!(
            observe().await,
            Err(Fault::ResumeInputUnconfirmed)
        ));
        assert_eq!(
            observe().await.ok().unwrap().receipt.text,
            "remaining effect finished"
        );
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
            resume_from: None,
            image_png: None,
            file: None,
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
        for (phase, expected) in [
            (json!("tools"), Some(WorkPhase::Tools)),
            (json!("model"), Some(WorkPhase::Model)),
            (json!("local_question"), Some(WorkPhase::LocalQuestion)),
            (json!("working"), Some(WorkPhase::Working)),
            (json!("private unexpected detail"), None),
            (json!({"operation":"read private file"}), None),
        ] {
            pending["phase"] = phase;
            let result = receipt(pending.clone(), &request, None).ok().unwrap();
            assert_eq!(
                result.receipt.text,
                if expected == Some(WorkPhase::LocalQuestion) {
                    WorkPhase::LocalQuestion.label()
                } else {
                    PROCESSING
                }
            );
            assert_eq!(result.receipt.work_phase, expected);
            assert!(!result.receipt.exportable);
        }
    }
}
