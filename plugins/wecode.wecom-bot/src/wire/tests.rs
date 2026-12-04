use super::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio::{
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};
use tokio_tungstenite::{WebSocketStream, accept_async, tungstenite::Message};

type Peer = WebSocketStream<TcpStream>;
const WAIT: Duration = Duration::from_secs(3);

async fn setup(timing: Timing) -> (TcpListener, Wire, mpsc::Receiver<Event>) {
    let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (wire, rx) = launch(
        Endpoint::loopback(peer.local_addr().unwrap()).unwrap(),
        "synthetic-bot".into(),
        "NOT-A-SECRET-fixture".into(),
        timing,
    );
    (peer, wire, rx)
}
fn quick() -> Timing {
    Timing {
        connect: WAIT,
        heartbeat: Duration::from_secs(30),
        ack: Duration::from_millis(500),
        backoff: Duration::from_millis(12),
        retries: 2,
    }
}

async fn event(rx: &mut mpsc::Receiver<Event>) -> Event {
    timeout(WAIT, rx.recv())
        .await
        .expect("event deadline")
        .expect("transport finished early")
}
async fn status(rx: &mut mpsc::Receiver<Event>) -> Status {
    match event(rx).await {
        Event::Status(s) => s,
        _ => panic!("unexpected callback"),
    }
}
async fn online(rx: &mut mpsc::Receiver<Event>) -> u64 {
    match status(rx).await {
        Status::Online(generation) => generation,
        other => panic!("expected online, got {other:?}"),
    }
}
async fn connect(server: &TcpListener) -> Peer {
    let (sock, _) = timeout(WAIT, server.accept()).await.unwrap().unwrap();
    timeout(WAIT, accept_async(sock)).await.unwrap().unwrap()
}
async fn read(ws: &mut Peer) -> Value {
    let msg = timeout(WAIT, ws.next()).await.unwrap().unwrap().unwrap();
    serde_json::from_str(msg.to_text().unwrap()).unwrap()
}
async fn peer_send(ws: &mut Peer, frame: Value) {
    ws.send(Message::Text(frame.to_string())).await.unwrap();
}
async fn subscribe(server: &TcpListener) -> (Peer, String) {
    let mut ws = connect(server).await;
    let sub = read(&mut ws).await;
    assert_eq!(sub["cmd"], "aibot_subscribe");
    assert_eq!(sub["body"]["bot_id"], "synthetic-bot");
    assert_eq!(sub["body"]["secret"], "NOT-A-SECRET-fixture");
    let id = sub["headers"]["req_id"].as_str().unwrap().to_owned();
    assert!(!id.is_empty());
    (ws, id)
}
async fn allow(server: &TcpListener) -> Peer {
    let (mut ws, id) = subscribe(server).await;
    peer_send(&mut ws, json!({"headers":{"req_id":id},"errcode":0})).await;
    ws
}
fn callback(req: &str, msg: &str) -> Value {
    json!({"cmd":"aibot_msg_callback","headers":{"req_id":req},"body":{"msgid":msg,"aibotid":"synthetic-bot","chattype":"single","from":{"userid":"Alice"},"msgtype":"text","text":{"content":"fixture"}}})
}

#[test]
fn endpoint_is_pinned_or_literal_loopback_and_diagnostics_are_not_frames() {
    assert_eq!(Endpoint::official().0, "wss://openws.work.weixin.qq.com");
    assert!(Endpoint::loopback("192.0.2.1:443".parse().unwrap()).is_err());
    assert!(Endpoint::loopback("127.0.0.1:0".parse().unwrap()).is_err());
    assert_eq!(
        Endpoint::loopback("[::1]:1234".parse().unwrap()).unwrap().0,
        "ws://[::1]:1234"
    );
    assert_eq!(
        SendError::Rejected(40001).to_string(),
        "upstream rejected delivery, code 40001"
    );
}

#[tokio::test]
async fn exact_auth_ack_required_and_rejected_credentials_never_takeover() {
    let (server, _wire, mut rx) = setup(quick()).await;
    let (mut ws, id) = subscribe(&server).await;
    assert_eq!(status(&mut rx).await, Status::Connecting);
    peer_send(
        &mut ws,
        json!({"headers":{"req_id":format!("{id}-wrong")},"errcode":0}),
    )
    .await;
    peer_send(&mut ws, callback("preauth", "not-admitted")).await;
    peer_send(
        &mut ws,
        json!({"headers":{"req_id":id},"errcode":40001,"errmsg":"this must never be logged"}),
    )
    .await;
    assert_eq!(status(&mut rx).await, Status::Unauthorized(40001));
    assert!(rx.recv().await.is_none());
    assert!(
        timeout(Duration::from_millis(40), server.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn serial_passive_route_and_only_matching_well_formed_ack_can_settle() {
    let (server, wire, mut rx) = setup(quick()).await;
    let mut ws = allow(&server).await;
    assert_eq!(status(&mut rx).await, Status::Connecting);
    let gen_id = online(&mut rx).await;
    assert!(wire.is_current(gen_id));
    let original = callback("original-callback", "stable-msg");
    peer_send(&mut ws, original.clone()).await;
    match event(&mut rx).await {
        Event::Callback { generation, frame } => {
            assert_eq!(gen_id, generation);
            assert_eq!(frame, original);
        }
        _ => panic!("missing callback"),
    }
    let first = wire.clone();
    let write = tokio::spawn(async move {
        first
            .send(
                gen_id,
                "aibot_respond_msg",
                Some("original-callback"),
                json!({"msgtype":"stream"}),
            )
            .await
    });
    let first = read(&mut ws).await;
    assert_eq!(first["headers"]["req_id"], "original-callback");
    assert_eq!(first["cmd"], "aibot_respond_msg");
    assert_eq!(
        wire.send(
            gen_id,
            "aibot_respond_msg",
            Some("original-callback"),
            json!({})
        )
        .await,
        Err(SendError::Busy)
    );
    peer_send(&mut ws, json!({"headers":{"req_id":"wrong"},"errcode":0})).await;
    peer_send(
        &mut ws,
        json!({"headers":{"req_id":"original-callback"},"body":{"untrusted":"not an ack"}}),
    )
    .await;
    peer_send(
        &mut ws,
        json!({"cmd":"unknown","headers":{"req_id":"original-callback"},"errcode":0}),
    )
    .await;
    peer_send(&mut ws,json!({"headers":{"req_id":"original-callback"},"errcode":0,"body":{"media_id":"synthetic"}})).await;
    assert_eq!(write.await.unwrap(), Ok(json!({"media_id":"synthetic"})));
    let second = wire.clone();
    let write = tokio::spawn(async move {
        second
            .send(
                gen_id,
                "aibot_respond_msg",
                Some("original-callback"),
                json!({"finish":true}),
            )
            .await
    });
    let second = read(&mut ws).await;
    assert_eq!(second["headers"]["req_id"], first["headers"]["req_id"]);
    peer_send(&mut ws,json!({"headers":{"req_id":"original-callback"},"errcode":45009,"errmsg":"fixture not surfaced"})).await;
    assert_eq!(write.await.unwrap(), Err(SendError::Rejected(45009)));
    for (cmd, id) in [
        ("aibot_subscribe", None),
        ("aibot_respond_msg", None),
        ("aibot_send_msg", Some("other")),
    ] {
        assert_eq!(
            wire.send(gen_id, cmd, id, json!({})).await,
            Err(SendError::Invalid)
        );
    }
    assert_eq!(
        wire.send(
            gen_id,
            "aibot_send_msg",
            None,
            json!({"blob":"x".repeat(FRAME_LIMIT)})
        )
        .await,
        Err(SendError::Invalid)
    );
    wire.stop();
    assert!(!wire.is_current(gen_id));
    assert_eq!(status(&mut rx).await, Status::Offline("stopped"));
}

#[tokio::test]
async fn lossy_ack_not_replayed_new_generation_same_msgid_and_takeover_is_final() {
    let mut timing = quick();
    timing.ack = Duration::from_millis(100);
    let (server, wire, mut rx) = setup(timing).await;
    let mut first = allow(&server).await;
    assert_eq!(status(&mut rx).await, Status::Connecting);
    let gen_a = online(&mut rx).await;
    peer_send(&mut first, callback("a", "event-1")).await;
    match event(&mut rx).await {
        Event::Callback { generation, frame } => {
            assert_eq!(generation, gen_a);
            assert_eq!(frame["body"]["msgid"], "event-1");
        }
        _ => panic!(),
    };
    let sender = wire.clone();
    let result = tokio::spawn(async move {
        sender
            .send(gen_a, "aibot_send_msg", None, json!({"chatid":"Alice"}))
            .await
    });
    let sent = read(&mut first).await;
    assert_eq!(sent["cmd"], "aibot_send_msg");
    // Peer read the send (it may already have applied it) but does not ACK.
    assert_eq!(
        timeout(WAIT, result).await.unwrap().unwrap(),
        Err(SendError::Unknown)
    );
    assert_eq!(status(&mut rx).await, Status::Reconnecting { attempt: 1 });
    let mut second = allow(&server).await;
    let gen_b = online(&mut rx).await;
    assert_ne!(gen_a, gen_b);
    assert!(!wire.is_current(gen_a));
    assert_eq!(
        wire.send(gen_a, "aibot_send_msg", None, json!({})).await,
        Err(SendError::Stale)
    );
    // A fresh callback req_id/generation is not a new business msgid.
    peer_send(&mut second, callback("b", "event-1")).await;
    match event(&mut rx).await {
        Event::Callback { generation, frame } => {
            assert_eq!(generation, gen_b);
            assert_eq!(frame["body"]["msgid"], "event-1");
        }
        _ => panic!(),
    };
    assert!(
        timeout(Duration::from_millis(35), second.next())
            .await
            .is_err(),
        "ambiguous send was replayed"
    );
    // An identical field in a *message* callback is not the server's takeover command.
    let mut not_takeover = callback("still", "test");
    not_takeover["body"]["event"] = json!({"eventtype":"disconnected_event"});
    peer_send(&mut second, not_takeover).await;
    assert!(matches!(event(&mut rx).await, Event::Callback { .. }));
    peer_send(&mut second,json!({"cmd":"aibot_event_callback","headers":{"req_id":"replace"},"body":{"event":{"eventtype":"disconnected_event"}}})).await;
    assert_eq!(status(&mut rx).await, Status::Displaced);
    assert!(rx.recv().await.is_none());
    assert!(
        timeout(Duration::from_millis(45), server.accept())
            .await
            .is_err(),
        "old client reclaimed the bot"
    );
}

#[tokio::test]
async fn heartbeat_is_authenticated_json_and_unrelated_pong_does_not_recover_connection() {
    let mut timing = quick();
    timing.heartbeat = Duration::from_millis(60);
    let (server, wire, mut rx) = setup(timing).await;
    let mut ws = allow(&server).await;
    assert_eq!(status(&mut rx).await, Status::Connecting);
    let gen_id = online(&mut rx).await;
    ws.send(Message::Ping(vec![1, 2, 3])).await.unwrap();
    assert_eq!(
        timeout(WAIT, ws.next()).await.unwrap().unwrap().unwrap(),
        Message::Pong(vec![1, 2, 3])
    );
    for _ in 0..3 {
        let hb = read(&mut ws).await;
        assert_eq!(hb["cmd"], "ping");
        assert!(hb.get("body").is_none());
        peer_send(&mut ws, json!({"headers":hb["headers"],"errcode":0})).await;
    }
    for _ in 0..2 {
        let hb = read(&mut ws).await;
        assert_eq!(hb["cmd"], "ping");
        peer_send(
            &mut ws,
            json!({"headers":{"req_id":"ping-from-another-generation"},"errcode":0}),
        )
        .await;
    }
    assert_eq!(status(&mut rx).await, Status::Reconnecting { attempt: 1 });
    assert!(!wire.is_current(gen_id));
    wire.stop();
    assert_eq!(status(&mut rx).await, Status::Offline("stopped"));
}

#[tokio::test]
async fn reconnect_budget_bounds_auth_timeout_and_cancels_pending_sends_on_stop() {
    let mut timing = quick();
    timing.connect = Duration::from_millis(80);
    timing.retries = 1;
    let (server, _wire, mut rx) = setup(timing).await;
    let (_no_ack_a, _) = subscribe(&server).await;
    assert_eq!(status(&mut rx).await, Status::Connecting);
    assert_eq!(status(&mut rx).await, Status::Reconnecting { attempt: 1 });
    let (_no_ack_b, _) = subscribe(&server).await;
    assert_eq!(
        status(&mut rx).await,
        Status::Offline("reconnect budget exhausted")
    );
    assert!(rx.recv().await.is_none());
    let (server, wire, mut rx) = setup(quick()).await;
    let mut ws = allow(&server).await;
    assert_eq!(status(&mut rx).await, Status::Connecting);
    let gen_id = online(&mut rx).await;
    let sender = wire.clone();
    let result =
        tokio::spawn(async move { sender.send(gen_id, "aibot_send_msg", None, json!({})).await });
    assert_eq!(read(&mut ws).await["cmd"], "aibot_send_msg");
    wire.stop();
    assert_eq!(result.await.unwrap(), Err(SendError::Unknown));
    assert_eq!(status(&mut rx).await, Status::Offline("stopped"));
}

#[tokio::test]
async fn receiving_after_bounds_never_silently_admits_unsupported_data() {
    let mut timing = quick();
    timing.retries = 0;
    let (server, _wire, mut rx) = setup(timing).await;
    let mut ws = allow(&server).await;
    assert_eq!(status(&mut rx).await, Status::Connecting);
    let _ = online(&mut rx).await;
    let mut oversized = callback("big", "oversized");
    oversized["body"]["text"] = json!({"content":"z".repeat(FRAME_LIMIT)});
    let _ = ws.send(Message::Text(oversized.to_string())).await;
    assert_eq!(
        status(&mut rx).await,
        Status::Offline("reconnect budget exhausted")
    );
    let (server, _wire, mut rx) = setup(quick()).await;
    let mut ws = allow(&server).await;
    assert_eq!(status(&mut rx).await, Status::Connecting);
    let _ = online(&mut rx).await;
    for i in 0..=QUEUE {
        peer_send(&mut ws, callback("r", &format!("msg-{i}"))).await;
    }
    // Wait for the actor to observe the full mailbox *before* consuming it.
    timeout(WAIT, async {
        while !_wire.tx.is_closed() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let mut count = 0;
    while let Some(ev) = rx.recv().await {
        match ev {
            Event::Callback { .. } => count += 1,
            Event::Status(s) => assert_eq!(s, Status::Offline("consumer overloaded")),
        }
    }
    assert_eq!(count, QUEUE);
}

#[tokio::test]
async fn tls_endpoint_does_not_downgrade_or_emit_subscription_on_plaintext() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut timing = quick();
    timing.retries = 0;
    let (_wire, mut rx) = launch(
        // Only this private module can construct an arbitrary TLS test origin.
        Endpoint(format!("wss://{}", peer.local_addr().unwrap())),
        "NO-PLAINTEXT-ID".into(),
        "NO-PLAINTEXT-SECRET".into(),
        timing,
    );
    let (mut sock, _) = timeout(WAIT, peer.accept()).await.unwrap().unwrap();
    let mut input = [0u8; 4096];
    let n = timeout(WAIT, sock.read(&mut input)).await.unwrap().unwrap();
    assert_eq!(input[0], 0x16); // TLS handshake, not HTTP Upgrade or JSON
    assert!(!input[..n].windows(7).any(|w| w == b"aibot_s"));
    assert!(!input[..n].windows(12).any(|w| w == b"NO-PLAINTEXT"));
    // A non-TLS listener fails before authentication; there is no ws:// retry.
    let _ = sock
        .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
        .await;
    drop(sock);
    assert_eq!(status(&mut rx).await, Status::Connecting);
    assert_eq!(
        status(&mut rx).await,
        Status::Offline("reconnect budget exhausted")
    );
    assert!(rx.recv().await.is_none());
    assert!(
        timeout(Duration::from_millis(25), peer.accept())
            .await
            .is_err()
    );
}
