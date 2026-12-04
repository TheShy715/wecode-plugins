//! One authenticated socket generation. Data delivery commitments live in callers;
//! in particular, reconnect is not an application retry.
use super::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use tokio::{
    net::TcpStream,
    time::{Instant, sleep_until, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
pub(super) enum End {
    Lost,
    Terminal(Status),
}

impl End {
    fn overloaded() -> Self {
        Self::Terminal(Status::Offline("consumer overloaded"))
    }
}

fn is_takeover(frame: &Value) -> bool {
    frame.get("cmd").and_then(Value::as_str) == Some("aibot_event_callback")
        && frame
            .pointer("/body/event/eventtype")
            .and_then(Value::as_str)
            == Some("disconnected_event")
}

fn ack(frame: &Value) -> Option<(&str, i64)> {
    // A callback/unknown command bearing our req_id is not an acknowledgement.
    if !matches!(frame.get("cmd"), None | Some(Value::Null)) && frame["cmd"].as_str() != Some("") {
        return None;
    }
    Some((
        frame.pointer("/headers/req_id")?.as_str()?,
        frame.get("errcode")?.as_i64()?,
    ))
}

/// No peer-controlled values (and no raw socket error, frame or upstream errmsg)
/// leave this module on error. TLS uses WebPKI roots and the approved hostname.
pub(super) async fn serve(
    endpoint: &Endpoint,
    credentials: (&str, &str),
    generation: u64,
    commands: &mut mpsc::Receiver<Command>,
    events: &mpsc::Sender<Event>,
    current: &AtomicU64,
    timing: Timing,
) -> End {
    let cfg = WebSocketConfig {
        write_buffer_size: 0,
        max_write_buffer_size: FRAME_LIMIT + 1024,
        max_message_size: Some(FRAME_LIMIT),
        max_frame_size: Some(FRAME_LIMIT),
        ..Default::default()
    };
    let Ok(Ok((mut socket, _))) = timeout(
        timing.connect,
        connect_async_with_config(endpoint.0.as_str(), Some(cfg), true),
    )
    .await
    else {
        return End::Lost;
    };

    let auth_id = format!("aibot_subscribe-{generation:016x}");
    #[derive(serde::Serialize)]
    struct Auth<'a> {
        bot_id: &'a str,
        secret: &'a str,
    }
    let Some(subscribe) = encode(
        "aibot_subscribe",
        &auth_id,
        Auth {
            bot_id: credentials.0,
            secret: credentials.1,
        },
    ) else {
        return End::Terminal(Status::Offline("invalid credentials"));
    };
    if let Err(reason) = timeout(
        timing.connect,
        authenticate(&mut socket, &auth_id, subscribe),
    )
    .await
    .unwrap_or(Err(End::Lost))
    {
        return reason;
    }

    current.store(generation, Ordering::Release);
    if !emit(events, Event::Status(Status::Online(generation))) {
        return End::overloaded();
    }

    let mut pending: HashMap<String, (Receipt, Instant)> = HashMap::new();
    let mut ping_acks = VecDeque::<String>::with_capacity(2);
    let mut next_beat = Instant::now() + timing.heartbeat;
    let mut ping_no = 0u64;
    loop {
        let first_expiry = pending.values().map(|(_, until)| *until).min();
        let timer = first_expiry.map_or(next_beat, |d| d.min(next_beat));
        // Check expiry even under continuously readable input. A missed business
        // ACK invalidates this socket; a late ACK must not settle the next update
        // that reuses a passive callback's original req_id.
        if first_expiry.is_some_and(|d| d <= Instant::now()) {
            return End::Lost;
        }
        if next_beat <= Instant::now() {
            if ping_acks.len() == 2 {
                return End::Lost;
            }
            ping_no += 1;
            let id = format!("ping-{generation:016x}-{ping_no:x}");
            let frame = json!({"cmd":"ping","headers":{"req_id":id}}).to_string();
            if write(&mut socket, frame, timing.ack).await.is_err() {
                return End::Lost;
            }
            ping_acks.push_back(id);
            next_beat = Instant::now() + timing.heartbeat;
        }
        tokio::select! {
            _ = sleep_until(timer) => continue,
            input = socket.next() => {
                match message(&mut socket, input, timing.ack).await {
                    Err(reason) => return reason, Ok(None) => continue,
                    Ok(Some(mut frame)) => {
                        if is_takeover(&frame) { return End::Terminal(Status::Displaced); }
                        if let Some((id,code)) = ack(&frame) {
                            if let Some(pos) = ping_acks.iter().position(|s| s == id) {
                                if code == 0 { ping_acks.drain(..=pos); }
                            } else if let Some((receipt, _)) = pending.remove(id) {
                                receipt.finish(if code == 0 { Ok(frame["body"].take()) } else { Err(SendError::Rejected(code)) });
                            }
                            continue;
                        }
                        if matches!(frame["cmd"].as_str(), Some("aibot_msg_callback" | "aibot_event_callback"))
                            && frame.pointer("/headers/req_id").and_then(Value::as_str).is_some_and(valid_id)
                            && frame["body"].is_object()
                            && !emit(events, Event::Callback {generation,frame}) { return End::overloaded(); }
                    }
                }
            }
            command = commands.recv() => {
                let Some(mut command) = command else { return End::Terminal(Status::Offline("stopped")); };
                if current.load(Ordering::Acquire) != generation || command.generation != generation { command.receipt.finish(Err(SendError::Stale)); continue; }
                if command.id == auth_id || command.id.starts_with(&format!("ping-{generation:016x}-")) {
                    command.receipt.finish(Err(SendError::Invalid)); continue;
                }
                if pending.len() >= PENDING || pending.contains_key(&command.id) {
                    command.receipt.finish(Err(SendError::Busy)); continue;
                }
                if command.receipt.tx.as_ref().is_some_and(|t| t.is_closed()) { continue; }
                command.receipt.attempted = true; // starts being uncertain *before* the first write.
                if write(&mut socket, command.text, timing.ack).await.is_err() { return End::Lost; }
                pending.insert(command.id, (command.receipt, Instant::now()+timing.ack));
            }
        }
    }
}

async fn write(socket: &mut Socket, text: String, deadline: Duration) -> Result<(), End> {
    timeout(deadline, socket.send(Message::Text(text)))
        .await
        .map_err(|_| End::Lost)?
        .map_err(|_| End::Lost)
}

async fn authenticate(socket: &mut Socket, id: &str, subscribe: String) -> Result<(), End> {
    // This entire exchange has a single deadline, not a reset for each incoming frame.
    socket
        .send(Message::Text(subscribe))
        .await
        .map_err(|_| End::Lost)?;
    loop {
        let input = socket.next().await;
        // Enclosing auth timeout bounds Pong flush as well.
        let Some(frame) = message(socket, input, Duration::from_secs(5)).await? else {
            continue;
        };
        if is_takeover(&frame) {
            return Err(End::Terminal(Status::Displaced));
        }
        if let Some((req, code)) = ack(&frame)
            && req == id
        {
            return if code == 0 {
                Ok(())
            } else {
                Err(End::Terminal(Status::Unauthorized(code)))
            };
        }
        // Do not buffer or expose callbacks before authentication.
    }
}

async fn message(
    socket: &mut Socket,
    input: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>,
    deadline: Duration,
) -> Result<Option<Value>, End> {
    match input {
        Some(Ok(Message::Text(s))) => Ok(serde_json::from_str::<Value>(&s)
            .ok()
            .filter(Value::is_object)),
        Some(Ok(Message::Ping(_))) => {
            // Tungstenite queued exactly one same-payload pong when reading Ping.
            timeout(deadline, socket.flush())
                .await
                .map_err(|_| End::Lost)?
                .map_err(|_| End::Lost)?;
            Ok(None)
        }
        Some(Ok(Message::Pong(_))) => Ok(None), // not an application JSON heartbeat ACK
        // This SDK contract sends JSON text, not binary business messages.
        Some(Ok(Message::Binary(_) | Message::Frame(_))) => Ok(None),
        _ => Err(End::Lost),
    }
}
