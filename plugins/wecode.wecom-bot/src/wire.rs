//! WeCom API-mode WebSocket transport. The authenticated socket owns one generation;
//! a callback's req_id addresses a reply on that socket, never a durable task.
//! The SDK contract is pinned in the plugin documentation. Do not log raw frames.

use serde_json::Value;
use std::{
    fmt, io,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::{mpsc, oneshot, watch};
use zeroize::Zeroizing;

mod session;
#[cfg(test)]
mod tests;

const FRAME_LIMIT: usize = 1024 * 1024; // includes an official 512 KiB media part in Base64
const QUEUE: usize = 16;
const PENDING: usize = 16;

/// No open URL input, redirects, proxy configuration or TLS bypass. A literal
/// loopback peer is a different, explicitly selected test connection.
#[derive(Clone)]
pub struct Endpoint(String);

impl Endpoint {
    pub fn official() -> Self {
        Self("wss://openws.work.weixin.qq.com".into())
    }
    #[cfg(any(test, feature = "fixture"))]
    pub fn loopback(peer: std::net::SocketAddr) -> Result<Self, &'static str> {
        if !peer.ip().is_loopback() || peer.port() == 0 {
            return Err("expected a literal loopback peer");
        }
        Ok(Self(format!("ws://{peer}")))
    }
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Status {
    Connecting,
    Online(u64),
    Reconnecting { attempt: u8 },
    Displaced,
    Unauthorized(i64),
    Offline(&'static str),
}

// Deliberately no Debug: an authenticated callback can contain temporary media keys.
pub enum Event {
    Status(Status),
    Callback { generation: u64, frame: Value },
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum SendError {
    Invalid,
    Busy,
    Offline,
    Stale,
    Rejected(i64),
    Unknown,
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Invalid => "invalid outbound frame (not sent)",
            Self::Busy => "transport busy (not sent)",
            Self::Offline => "not connected (not sent)",
            Self::Stale => "connection changed (not sent)",
            Self::Rejected(code) => return write!(f, "upstream rejected delivery, code {code}"),
            Self::Unknown => "delivery unconfirmed; do not resend automatically",
        };
        f.write_str(s)
    }
}
impl std::error::Error for SendError {}

// Drop covers Stop even while a socket write is suspended: before the first
// write it is safe to say 'not sent', from that point only an ACK is definitive.
struct Receipt {
    tx: Option<oneshot::Sender<Result<Value, SendError>>>,
    attempted: bool,
}
impl Receipt {
    fn finish(mut self, result: Result<Value, SendError>) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(result);
        }
    }
}
impl Drop for Receipt {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Err(if self.attempted {
                SendError::Unknown
            } else {
                SendError::Offline
            }));
        }
    }
}

struct Command {
    generation: u64,
    id: String,
    text: String,
    receipt: Receipt,
}

#[derive(Clone)]
pub struct Wire {
    tx: mpsc::Sender<Command>,
    stop: watch::Sender<bool>,
    current: Arc<AtomicU64>,
    serial: Arc<AtomicU64>,
}
impl Wire {
    pub fn stop(&self) {
        self.stop.send_replace(true);
        self.current.store(0, Ordering::Release);
    }
    pub fn is_current(&self, generation: u64) -> bool {
        generation != 0
            && !*self.stop.borrow()
            && self.current.load(Ordering::Acquire) == generation
    }
    pub async fn send(
        &self,
        generation: u64,
        cmd: &str,
        req_id: Option<&str>,
        body: Value,
    ) -> Result<Value, SendError> {
        let current = self.current.load(Ordering::Acquire);
        if current == 0 || *self.stop.borrow() {
            return Err(SendError::Offline);
        }
        if generation != current {
            return Err(SendError::Stale);
        }
        // Passive replies must carry the *original* callback id. Commands not in
        // our contract (including a second subscribe) are never forwarded.
        let id = match (cmd, req_id) {
            (
                "aibot_respond_msg" | "aibot_respond_welcome_msg" | "aibot_respond_update_msg",
                Some(id),
            ) if valid_id(id) => id.to_owned(),
            (
                "aibot_send_msg"
                | "aibot_upload_media_init"
                | "aibot_upload_media_chunk"
                | "aibot_upload_media_finish",
                None,
            ) => format!(
                "{cmd}-{generation:016x}-{:x}",
                self.serial.fetch_add(1, Ordering::Relaxed)
            ),
            _ => return Err(SendError::Invalid),
        };
        if !body.is_object() {
            return Err(SendError::Invalid);
        }
        let permit = self.tx.try_reserve().map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => SendError::Busy,
            mpsc::error::TrySendError::Closed(_) => SendError::Offline,
        })?;
        let text = encode(cmd, &id, &body).ok_or(SendError::Invalid)?;
        let (tx, rx) = oneshot::channel();
        permit.send(Command {
            generation,
            id,
            text,
            receipt: Receipt {
                tx: Some(tx),
                attempted: false,
            },
        });
        rx.await.unwrap_or(Err(SendError::Unknown))
    }
}

/// Never allocate an entire oversized envelope before refusing it; serialize
/// borrowed fields so even authorized authentication does not duplicate the
/// secret in an additional JSON tree.
fn encode<T: serde::Serialize>(cmd: &str, req_id: &str, body: T) -> Option<String> {
    #[derive(serde::Serialize)]
    struct Headers<'a> {
        req_id: &'a str,
    }
    #[derive(serde::Serialize)]
    struct Envelope<'a, T> {
        cmd: &'a str,
        headers: Headers<'a>,
        body: T,
    }
    struct Bounded(Vec<u8>);
    impl io::Write for Bounded {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > FRAME_LIMIT - self.0.len() {
                return Err(io::Error::other("oversized wire frame"));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut buf = Bounded(Vec::new());
    serde_json::to_writer(
        &mut buf,
        &Envelope {
            cmd,
            headers: Headers { req_id },
            body,
        },
    )
    .ok()?;
    String::from_utf8(buf.0).ok()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control)
}

#[derive(Clone, Copy)]
struct Timing {
    connect: Duration,
    heartbeat: Duration,
    ack: Duration,
    backoff: Duration,
    retries: u8,
}
impl Default for Timing {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            heartbeat: Duration::from_secs(30),
            ack: Duration::from_secs(5),
            backoff: Duration::from_secs(1),
            retries: 10,
        }
    }
}

pub fn spawn(endpoint: Endpoint, bot_id: String, secret: String) -> (Wire, mpsc::Receiver<Event>) {
    launch(endpoint, bot_id, secret, Timing::default())
}

fn launch(
    endpoint: Endpoint,
    bot_id: String,
    secret: String,
    timing: Timing,
) -> (Wire, mpsc::Receiver<Event>) {
    launch_with_reservation(endpoint, bot_id, secret, timing, ())
}

/// Keep an author-side reservation until its actual wire is gone, even if
/// the caller closes a setup page while its temporary connection is live.
pub(crate) fn spawn_guarded(
    endpoint: Endpoint,
    bot_id: String,
    secret: String,
    reservation: impl Send + 'static,
) -> (Wire, mpsc::Receiver<Event>) {
    launch_with_reservation(endpoint, bot_id, secret, Timing::default(), reservation)
}

fn launch_with_reservation(
    endpoint: Endpoint,
    bot_id: String,
    secret: String,
    timing: Timing,
    reservation: impl Send + 'static,
) -> (Wire, mpsc::Receiver<Event>) {
    let (tx, mut commands) = mpsc::channel(QUEUE);
    let (stop, mut cancelled) = watch::channel(false);
    let (events, rx) = mpsc::channel(QUEUE + 1);
    let current = Arc::new(AtomicU64::new(0));
    let wire = Wire {
        tx,
        stop,
        current: current.clone(),
        serial: Arc::new(AtomicU64::new(1)),
    };
    let secret = Zeroizing::new(secret);
    tokio::spawn(async move {
        // Terminal status has a reserved slot even if the consumer stalled.
        let state = tokio::select! {
            biased;
            _ = cancelled.changed() => Status::Offline("stopped"),
            _ = events.closed() => Status::Offline("consumer closed"),
            state = run(endpoint, &bot_id, &secret, &mut commands, &events, &current, timing) => state,
        };
        current.store(0, Ordering::Release);
        drop(reservation); // the connection future has dropped its socket
        drop(commands); // queued, not yet written intents are not unknown
        let _ = events.try_send(Event::Status(state));
    });
    (wire, rx)
}

// Do not block the heartbeat/ACK loop on the receiver. Fail visibly on overload;
// do not admit a callback that was never handed to the application.
fn emit(events: &mpsc::Sender<Event>, event: Event) -> bool {
    events.capacity() > 1 && events.try_send(event).is_ok()
}

async fn run(
    endpoint: Endpoint,
    bot_id: &str,
    secret: &str,
    commands: &mut mpsc::Receiver<Command>,
    events: &mpsc::Sender<Event>,
    current: &AtomicU64,
    timing: Timing,
) -> Status {
    use session::End;
    let mut failures = 0u8;
    let mut gen_id = fastrand::u64(1..i64::MAX as u64 - 256);
    loop {
        if failures == 0 && !emit(events, Event::Status(Status::Connecting)) {
            return Status::Offline("consumer overloaded");
        }
        let started = tokio::time::Instant::now();
        let result = session::serve(
            &endpoint,
            (bot_id, secret),
            gen_id,
            commands,
            events,
            current,
            timing,
        )
        .await;
        // Reject old-generation queued sends right now, not after the next handshake.
        let was_online = current.swap(0, Ordering::AcqRel) != 0;
        while let Ok(command) = commands.try_recv() {
            command.receipt.finish(Err(SendError::Stale));
        }
        match result {
            End::Terminal(state) => return state,
            End::Lost => {}
        }
        // A TCP accept or auth ACK alone does not reset an endlessly flapping link.
        if was_online && started.elapsed() >= timing.heartbeat * 2 {
            failures = 0;
        }
        if failures >= timing.retries {
            return Status::Offline("reconnect budget exhausted");
        }
        failures += 1;
        if !emit(
            events,
            Event::Status(Status::Reconnecting { attempt: failures }),
        ) {
            return Status::Offline("consumer overloaded");
        }
        let cap = (timing.backoff * (1 << (failures - 1).min(8))).min(Duration::from_secs(30));
        // Bounded half-to-full jitter avoids synchronized reconnects, including
        // at the cap. No outbound business command is retained for replay.
        let cap_ms = cap.as_millis() as u64;
        tokio::time::sleep(Duration::from_millis(fastrand::u64(cap_ms / 2..=cap_ms))).await;
        gen_id = gen_id.wrapping_add(1).max(1);
    }
}
