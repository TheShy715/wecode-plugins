//! A local operator may send one explicit text, never an inferred model reply.
//! This pipe exists only in the elected background process, and routes only to
//! its exact current authenticated private conversation.
use crate::{
    bridge::Bridge,
    ledger::OperatorHead,
    reply::STREAM_BYTES,
    wire::{SendError, Wire},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Read, Write},
    sync::Arc,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
};

const METHOD: &str = "channel.operator-deliver";
const MAX_FRAME: u64 = 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Payload {
    offer: String,
    target: String,
    thread_id: String,
    run_id: String,
    text: String,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Delivery {
    NotSent,
    Confirmed,
    Rejected,
    Unknown,
}

pub(crate) struct Call {
    address: Value,
    input: Payload,
}

impl Call {
    fn read(message: &Value, provider: &Value) -> Option<Self> {
        let request = &message["request"];
        let address = &request["address"];
        if message["kind"] != "call"
            || request["method"] != METHOD
            || &address["provider"] != provider
            || address.pointer("/call/task/instance")?.as_str()? != "channel-operator-receipts"
            || address["call"]["epoch"].as_u64()? != 0
            || !uuid(address["call"]["invocation"].as_str()?)
        {
            return None;
        }
        let input: Payload = serde_json::from_value(request["arguments"].clone()).ok()?;
        if address["call"]["task"]["task"].as_str()? != input.thread_id
            || !uuid(&input.offer)
            || !uuid(&input.target)
            || input.text.trim().is_empty()
            || input.text.len() > STREAM_BYTES
            || input.text.contains('\0')
        {
            return None;
        }
        Some(Self {
            address: address.clone(),
            input,
        })
    }

    pub(crate) fn matches(&self, visible: &Visible) -> bool {
        self.input.target == visible.target && self.input.thread_id == visible.thread
    }

    pub(crate) fn respond(self, delivery: Delivery) {
        let mut out = io::stdout().lock();
        let value = json!({"version":1,"message":{"kind":"result","address":self.address,
                           "outcome":{"status":"succeeded","value":{"delivery":delivery}}}});
        // The result is bounded and contains no recipient or sent body.
        let _ = writeln!(out, "{value}").and_then(|()| out.flush());
    }
}

// If the original Bot is stopped during its socket wait, return the uncertainty
// to its own caller. Do not leave the host waiting until it retires unrelated Bots.
struct Pending(Option<Call>);

impl Pending {
    fn finish(mut self, delivery: Delivery) {
        if let Some(call) = self.0.take() {
            call.respond(delivery);
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(call) = self.0.take() {
            call.respond(Delivery::Unknown);
        }
    }
}

fn uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(n, b)| {
            if matches!(n, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit() && !b.is_ascii_uppercase()
            }
        })
}

fn fresh_target() -> Option<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).ok()?;
    b[6] = (b[6] & 15) | 64;
    b[8] = (b[8] & 63) | 128;
    let hex: String = b.iter().map(|byte| format!("{byte:02x}")).collect();
    Some(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// Caller has already verified Initialize and returned this exact provider's Ready.
pub(crate) fn listen(provider: Value) -> (mpsc::Receiver<Call>, oneshot::Receiver<()>) {
    let (calls, receiver) = mpsc::channel(1);
    let (closed, eof) = oneshot::channel();
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        let mut line = Vec::new();
        loop {
            line.clear();
            if !input
                .by_ref()
                .take(MAX_FRAME + 2)
                .read_until(b'\n', &mut line)
                .is_ok_and(|n| n > 0 && n as u64 <= MAX_FRAME + 1)
                || line.last() != Some(&b'\n')
            {
                break;
            }
            let Ok(frame) = serde_json::from_slice::<Value>(&line) else {
                break;
            };
            if frame["version"] != 1 {
                break;
            }
            let message = &frame["message"];
            if message["kind"] == "cancel" && message["address"]["provider"] == provider {
                // A cancel observation does not undo an attempted socket write.
                // The bounded original send still reports its own terminal outcome.
                continue;
            }
            let Some(call) = Call::read(message, &provider) else {
                break;
            };
            if let Err(error) = calls.try_send(call) {
                error.into_inner().respond(Delivery::NotSent);
            }
        }
        let _ = closed.send(());
    });
    (receiver, eof)
}

/// Only enough identity to route this one call among this author's existing Bot workers.
#[derive(Clone)]
pub(crate) struct Visible {
    thread: String,
    target: String,
}

struct Offered {
    visible: Visible,
    current: OperatorHead,
    generation: u64,
    label: String,
}

pub(crate) struct Worker {
    queue: mpsc::Receiver<Call>,
    target: watch::Sender<Option<Visible>>,
    desired: Arc<dyn Fn() -> bool + Send + Sync>,
    offered: Option<Offered>,
    published: bool,
    registration: Option<JoinHandle<(String, bool)>>,
}

impl Worker {
    pub(crate) fn new(
        queue: mpsc::Receiver<Call>,
        target: watch::Sender<Option<Visible>>,
        desired: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Self {
        Self {
            queue,
            target,
            desired,
            offered: None,
            published: false,
            registration: None,
        }
    }

    pub(crate) async fn next(&mut self) -> Option<Call> {
        self.queue.recv().await
    }

    pub(crate) fn invalidate(&mut self) {
        self.target.send_replace(None);
        self.offered = None;
        self.published = false;
    }

    pub(crate) async fn refresh(
        &mut self,
        bridge: &Arc<Bridge>,
        label: &str,
        generation: u64,
        wire: &Wire,
    ) {
        if self
            .registration
            .as_ref()
            .is_some_and(JoinHandle::is_finished)
            && let Some(registration) = self.registration.take()
            && let Ok((id, ok)) = registration.await
            && self
                .offered
                .as_ref()
                .is_some_and(|offer| offer.visible.target == id)
        {
            self.published = ok;
        }
        let Some(head) = bridge
            .operator_head()
            .filter(|_| (self.desired)() && wire.is_current(generation))
        else {
            self.invalidate();
            return;
        };
        if self.offered.as_ref().is_none_or(|offer| {
            offer.current != head || offer.generation != generation || offer.label != label
        }) {
            let Some(target) = fresh_target() else {
                self.invalidate();
                return;
            };
            let visible = Visible {
                thread: head.thread.clone(),
                target,
            };
            // Only the proved host may issue a call. The writer can be addressed by
            // that host immediately after it commits the advertised destination.
            self.target.send_replace(Some(visible.clone()));
            self.offered = Some(Offered {
                visible,
                current: head,
                generation,
                label: label.into(),
            });
            self.published = false;
        }
        if !self.published
            && self.registration.is_none()
            && let Some(offer) = &self.offered
        {
            let (head, target, label) = (
                offer.current.clone(),
                offer.visible.target.clone(),
                offer.label.clone(),
            );
            let bridge = bridge.clone();
            self.registration = Some(tokio::spawn(async move {
                let ok = bridge.offer_operator_delivery(&head, &target, &label).await;
                (target, ok)
            }));
        }
    }

    pub(crate) fn dispatch(
        &self,
        call: Call,
        bridge: Arc<Bridge>,
        wire: Wire,
        recipient: String,
        sends: &mut tokio::task::JoinSet<()>,
    ) {
        let Some(offer) = self.offered.as_ref().filter(|offer| {
            sends.is_empty()
                && call.matches(&offer.visible)
                && call.input.run_id == offer.current.run
        }) else {
            call.respond(Delivery::NotSent);
            return;
        };
        let (expected, generation) = (offer.current.clone(), offer.generation);
        let desired = self.desired.clone();
        let pending = Pending(Some(call));
        sends.spawn(async move {
            let delivery = if !desired() || !wire.is_current(generation) || bridge.operator_head().as_ref() != Some(&expected) {
                Delivery::NotSent
            } else {
                // Receiver can only be the private owner of this running Bot. The
                // request contains neither a person, group, URL or transport address.
                let original = pending.0.as_ref().expect("pending original call");
                let body = json!({"chatid":recipient,"msgtype":"markdown","markdown":{"content":original.input.text}});
                match wire.send(generation, "aibot_send_msg", None, body).await {
                    Ok(_) => Delivery::Confirmed,
                    Err(SendError::Rejected(_)) => Delivery::Rejected,
                    Err(SendError::Unknown) => Delivery::Unknown,
                    Err(SendError::Offline | SendError::Stale | SendError::Busy | SendError::Invalid) => Delivery::NotSent,
                }
            };
            pending.finish(delivery);
        });
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.invalidate();
        if let Some(task) = self.registration.take() {
            task.abort();
        }
    }
}
