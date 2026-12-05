//! A real loopback RPC peer with controllable loss. This tests channel mechanisms, not model intelligence.
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Notify,
};
use wecode_wecom_bot::bridge::{Bridge, BridgeError, GroupGrant, Inbound, Policy, State};
const EXT: &str = "urn:wecode:a2a:tool-scope:v1";

#[derive(Default)]
struct Trace {
    sends: Vec<Value>,
    gets: usize,
    cancels: usize,
    tasks: HashMap<String, Value>,
    legacy: bool,
    vision: bool,
    working: bool,
    lose_next: bool,
    hold_next: bool,
    fault_ctx: bool,
    strip_scope: bool,
    send_error: Option<(i64, &'static str)>,
}
struct Peer {
    base: String,
    log: Arc<Mutex<Trace>>,
    go: Arc<Notify>,
}
impl Peer {
    async fn new() -> Self {
        let sock = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", sock.local_addr().unwrap());
        let log = Arc::new(Mutex::new(Trace::default()));
        let go = Arc::new(Notify::new());
        let (b, l, g) = (base.clone(), log.clone(), go.clone());
        tokio::spawn(async move {
            while let Ok((s, _)) = sock.accept().await {
                tokio::spawn(serve(s, b.clone(), l.clone(), g.clone()));
            }
        });
        Self { base, log, go }
    }
}
async fn serve(mut s: TcpStream, base: String, log: Arc<Mutex<Trace>>, go: Arc<Notify>) {
    let mut bytes = Vec::new();
    let (head, end) = loop {
        let mut buf = [0; 2048];
        let n = s.read(&mut buf).await.unwrap();
        if n == 0 {
            return;
        }
        bytes.extend_from_slice(&buf[..n]);
        if let Some(i) = bytes.windows(4).position(|a| a == b"\r\n\r\n") {
            break (String::from_utf8(bytes[..i].to_owned()).unwrap(), i + 4);
        }
    };
    let mut hold = false;
    let mut echo = "";
    let mut fault = None;
    let body = if head.starts_with("GET /.well-known/agent-card.json ") {
        let ext = if log.lock().unwrap().legacy {
            json!([])
        } else {
            json!([{"uri":EXT}])
        };
        let skills = if log.lock().unwrap().vision {
            json!([{"id":"scoped-inline-png","inputModes":["image/png"]}])
        } else {
            json!([])
        };
        json!({"skills":skills,"supportedInterfaces":[{"protocolBinding":"JSONRPC","protocolVersion":"1.0","url":format!("{base}/a2a/rpc")}],"capabilities":{"extensions":ext}})
    } else {
        assert!(head.starts_with("POST /a2a/rpc "));
        let len: usize = head
            .lines()
            .find_map(|l| {
                l.split_once(':')
                    .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                    .map(|(_, v)| v.trim().parse().unwrap())
            })
            .unwrap();
        while bytes.len() < end + len {
            let mut buf = [0; 2048];
            let n = s.read(&mut buf).await.unwrap();
            if n == 0 {
                return;
            }
            bytes.extend_from_slice(&buf[..n]);
        }
        let rpc: Value = serde_json::from_slice(&bytes[end..end + len]).unwrap();
        let p = &rpc["params"];
        let mut t = log.lock().unwrap();
        let result = match rpc["method"].as_str().unwrap() {
            "SendMessage" => {
                assert!(
                    head.to_lowercase()
                        .contains(&format!("a2a-extensions: {EXT}"))
                );
                assert!(p["metadata"][EXT]["allowedTools"].is_array());
                if !t.strip_scope {
                    echo = "A2A-Extensions: urn:wecode:a2a:tool-scope:v1\r\n";
                }
                fault = t.send_error.take();
                let ctx = p["message"]["contextId"].as_str().unwrap();
                let id = format!("actual-assigned-{}", t.sends.len() + 1);
                let text = format!("original output {}", t.sends.len() + 1);
                let task = json!({"id":id,"contextId":if t.fault_ctx{"foreign"}else{ctx},"status":{"state":if t.working{"TASK_STATE_WORKING"}else{"TASK_STATE_COMPLETED"}},"artifacts":[{"parts":[{"mediaType":"text/plain","text":text}]}]});
                if fault.is_none() {
                    t.tasks.insert(id, task.clone());
                }
                t.sends.push(p.clone());
                hold = std::mem::take(&mut t.hold_next);
                if std::mem::take(&mut t.lose_next) {
                    return;
                }
                json!({"task":task})
            }
            "GetTask" => {
                t.gets += 1;
                t.tasks.get(p["id"].as_str().unwrap()).unwrap().clone()
            }
            "CancelTask" => {
                t.cancels += 1;
                let task = t.tasks.get_mut(p["id"].as_str().unwrap()).unwrap();
                task["status"]["state"] = "TASK_STATE_CANCELED".into();
                task.clone()
            }
            x => panic!("unexpected {x}"),
        };
        if let Some((code, message)) = fault {
            json!({"id":rpc["id"],"jsonrpc":"2.0","error":{"code":code,"message":message}})
        } else {
            json!({"id":rpc["id"],"jsonrpc":"2.0","result":result})
        }
    };
    if hold {
        go.notified().await
    }
    let b = serde_json::to_vec(&body).unwrap();
    let h = format!(
        "HTTP/1.1 200 OK\r\n{echo}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        b.len()
    );
    s.write_all(h.as_bytes()).await.unwrap();
    s.write_all(&b).await.unwrap();
}
fn policy() -> Policy {
    Policy {
        instance: "slot.one".into(),
        bot: "bot".into(),
        allowed_users: vec!["alice".into(), "bob".into()],
        groups: vec![
            GroupGrant {
                chat_id: "g".into(),
                senders: vec!["alice".into(), "bob".into()],
                shared: false,
            },
            GroupGrant {
                chat_id: "shared".into(),
                senders: vec!["alice".into(), "bob".into()],
                shared: true,
            },
        ],
    }
}
fn inbound(id: &str, text: &str) -> Inbound {
    Inbound {
        bot: "bot".into(),
        sender: "alice".into(),
        group: None,
        msgid: id.into(),
        generation: "first".into(),
        text: text.into(),
    }
}
#[tokio::test]
async fn real_references_across_turns_status_replay_and_lost_ack() {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let db = dir.path().join("bot.db");
    let peer = Peer::new().await;
    let b = Bridge::open(&db, &peer.base, policy()).unwrap();
    let m1 = inbound("one", "prepare batch");
    let r1 = b.handle(&m1).await.unwrap();
    assert_eq!(
        (r1.state, r1.text.as_str(), r1.task.as_deref()),
        (
            State::Completed,
            "original output 1",
            Some("actual-assigned-1")
        )
    );
    assert!(b.begin_delivery(&r1).unwrap());
    // Crash after write, before ACK: the unconfirmed delivery remains permanently ineligible for automatic repost.
    drop(b);
    let b = Bridge::open(&db, &peer.base, policy()).unwrap();
    let mut dup = m1.clone();
    dup.generation = "second-socket".into();
    let r = b.handle(&dup).await.unwrap();
    assert!(r.replay);
    assert_eq!(r.event, r1.event);
    assert!(!b.begin_delivery(&r).unwrap());
    let status = inbound("status", "/status");
    let status_reply = b.handle(&status).await.unwrap();
    assert_eq!(status_reply.task, r1.task);
    assert_eq!(status_reply.text, "已完成。\noriginal output 1");
    assert!(!status_reply.text.contains(r1.task.as_deref().unwrap()));
    let second = b.handle(&inbound("two", "correction")).await.unwrap();
    assert_ne!(second.task, r1.task);
    assert_eq!(
        b.handle(&status).await.unwrap().task,
        r1.task,
        "old control cannot silently switch to a later turn"
    );
    assert!(b.begin_delivery(&second).unwrap());
    b.finish_delivery(&second, false).unwrap();
    assert!(!b.begin_delivery(&second).unwrap());
    let next = inbound("three", "/new");
    assert_eq!(b.handle(&next).await.unwrap().state, State::New);
    b.handle(&next).await.unwrap();
    b.handle(&inbound("four", "fresh task")).await.unwrap();
    let tr = peer.log.lock().unwrap();
    assert_eq!(tr.sends.len(), 3);
    assert_eq!(
        tr.sends[0]["message"]["contextId"],
        tr.sends[1]["message"]["contextId"]
    );
    assert_ne!(
        tr.sends[1]["message"]["contextId"],
        tr.sends[2]["message"]["contextId"]
    );
    assert_eq!(tr.sends[0]["metadata"][EXT]["allowedTools"], json!([]));
    assert!(!tr.sends[0].to_string().contains("alice"));
    // No plaintext message/body is stored by the channel.
    let bytes = std::fs::read(db).unwrap();
    assert!(
        !bytes
            .windows(b"prepare batch".len())
            .any(|s| s == b"prepare batch")
    );
}
#[tokio::test]
async fn identities_allowlists_group_scope_and_explicit_sharing() {
    let d = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let p = Peer::new().await;
    let b = Bridge::open(&d.path().join("j"), &p.base, policy())
        .unwrap()
        .with_allowed_tools(vec!["batch_count".into()])
        .unwrap();
    for (i, (sender, g)) in [
        ("alice", None),
        ("bob", None),
        ("alice", Some("g")),
        ("bob", Some("g")),
        ("alice", Some("shared")),
        ("bob", Some("shared")),
    ]
    .into_iter()
    .enumerate()
    {
        let mut m = inbound(&format!("evt-{i}"), "a");
        m.sender = sender.into();
        m.group = g.map(str::to_string);
        b.handle(&m).await.unwrap();
    }
    let m = inbound("evt-0", "ALTERED");
    assert_eq!(b.handle(&m).await.unwrap_err(), BridgeError::Conflict);
    let mut m = inbound("evt-0", "a");
    m.sender = "bob".into();
    assert_eq!(b.handle(&m).await.unwrap_err(), BridgeError::Conflict);
    for (bot, sender, group) in [
        ("wrong", "alice", None),
        ("bot", "stranger", None),
        ("bot", "stranger", Some("g")),
        ("bot", "alice", Some("not-approved")),
    ] {
        let mut m = inbound("stranger", "/stop");
        m.bot = bot.into();
        m.sender = sender.into();
        m.group = group.map(str::to_string);
        assert_eq!(b.handle(&m).await.unwrap_err(), BridgeError::Denied);
    }
    let t = p.log.lock().unwrap();
    let ctx: Vec<_> = t
        .sends
        .iter()
        .map(|v| v["message"]["contextId"].as_str().unwrap())
        .collect();
    assert_eq!(
        ctx[..5]
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        5
    );
    assert_eq!(ctx[4], ctx[5]);
    assert_eq!(t.sends.len(), 6);
    assert_eq!(t.cancels, 0);
    assert!(
        t.sends
            .iter()
            .all(|v| v["metadata"][EXT]["allowedTools"] == json!(["batch_count"]))
    );
}
#[tokio::test]
async fn lost_submission_and_mismatched_identity_never_redispatch_or_guess() {
    for fault in 0..3 {
        let d = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let p = Peer::new().await;
        {
            let mut t = p.log.lock().unwrap();
            t.lose_next = fault == 0;
            t.fault_ctx = fault == 1;
            t.strip_scope = fault == 2
        }
        let b = Bridge::open(&d.path().join("j"), &p.base, policy())
            .unwrap()
            .with_allowed_tools(vec!["batch_count".into()])
            .unwrap();
        let m = inbound("m", "first");
        let r = b.handle(&m).await.unwrap();
        assert_eq!(r.state, State::Unknown);
        assert!(r.task.is_none());
        assert_eq!(b.handle(&m).await.unwrap().state, State::Unknown);
        assert_eq!(b.observe(&m).await.unwrap().state, State::Unknown);
        assert_eq!(
            b.handle(&inbound("s", "/stop")).await.unwrap().state,
            State::Unknown
        );
        let same = b.handle(&inbound("m2", "first")).await.unwrap();
        assert_eq!(same.state, State::Busy);
        assert!(same.text.contains("可以直接发不同的新请求"));
        {
            let mut t = p.log.lock().unwrap();
            assert_eq!((t.sends.len(), t.gets, t.cancels), (1, 0, 0));
            t.fault_ctx = false;
            t.strip_scope = false;
        }
        assert_eq!(
            b.handle(&inbound("m3", "different new request"))
                .await
                .unwrap()
                .state,
            State::Completed
        );
        assert_eq!(b.handle(&m).await.unwrap().state, State::Unknown);
        let t = p.log.lock().unwrap();
        assert_eq!(t.sends.len(), 2);
        assert_ne!(
            t.sends[0]["message"]["contextId"],
            t.sends[1]["message"]["contextId"]
        );
    }
}
#[tokio::test]
async fn missing_model_is_a_definite_rejection_and_does_not_block_the_context() {
    let d = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let p = Peer::new().await;
    let db = d.path().join("j");
    let b = Bridge::open(&db, &p.base, policy()).unwrap();
    let first = inbound("no-model-first", "hello");
    p.log.lock().unwrap().send_error = Some((-32603, "model not configured"));
    let r = b.handle(&first).await.unwrap();
    assert_eq!(r.state, State::Failed);
    assert!(r.task.is_none() && r.text.contains("默认模型"));
    drop(b);
    let b = Bridge::open(&db, &p.base, policy()).unwrap();
    assert_eq!(b.handle(&first).await.unwrap().state, State::Failed);
    assert_eq!(p.log.lock().unwrap().sends.len(), 1);
    assert_eq!(
        b.handle(&inbound("new-message", "test"))
            .await
            .unwrap()
            .state,
        State::Completed
    );
    p.log.lock().unwrap().send_error = Some((-32603, "model not configured"));
    assert_eq!(
        b.handle(&inbound("no-model-mid", "second failure"))
            .await
            .unwrap()
            .state,
        State::Failed
    );
    assert_eq!(
        b.handle(&inbound("after-fix", "continue healthy history"))
            .await
            .unwrap()
            .state,
        State::Completed
    );
    let t = p.log.lock().unwrap();
    assert_eq!(t.sends.len(), 4);
    assert_eq!(t.tasks.len(), 2);
    assert!(
        t.sends
            .windows(2)
            .all(|v| v[0]["message"]["contextId"] == v[1]["message"]["contextId"])
    );
}

#[tokio::test]
async fn a_new_text_message_needs_no_recovery_command_and_new_still_resets() {
    let d = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let p = Peer::new().await;
    let b = Bridge::open(&d.path().join("j"), &p.base, policy()).unwrap();
    let original = inbound("unknown-first", "effect possibly committed");
    p.log.lock().unwrap().send_error = Some((-32603, "model result unknown"));
    assert_eq!(b.handle(&original).await.unwrap().state, State::Unknown);
    assert_eq!(b.handle(&original).await.unwrap().state, State::Unknown);
    assert_eq!(p.log.lock().unwrap().sends.len(), 1);
    assert_eq!(
        b.handle(&inbound("new-msg", "effect possibly committed"))
            .await
            .unwrap()
            .state,
        State::Completed
    );
    assert_eq!(b.handle(&original).await.unwrap().state, State::Unknown);
    assert_eq!(
        b.handle(&inbound("explicit", "/new")).await.unwrap().state,
        State::New
    );
    assert_eq!(p.log.lock().unwrap().sends.len(), 2);
    assert_eq!(
        b.handle(&inbound("after-new", "another independent task"))
            .await
            .unwrap()
            .state,
        State::Completed
    );
    let t = p.log.lock().unwrap();
    assert_eq!(t.sends.len(), 3);
    assert_ne!(
        t.sends[0]["message"]["contextId"],
        t.sends[1]["message"]["contextId"]
    );
    assert_ne!(
        t.sends[1]["message"]["contextId"],
        t.sends[2]["message"]["contextId"]
    );
}

#[tokio::test]
async fn late_reference_stops_once_and_duplicate_ctrl_cannot_cancel_new_turn() {
    let d = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let p = Peer::new().await;
    {
        let mut t = p.log.lock().unwrap();
        t.hold_next = true;
        t.working = true;
    }
    let b = Arc::new(Bridge::open(&d.path().join("j"), &p.base, policy()).unwrap());
    let first = inbound("m1", "run");
    let join = {
        let (b, m) = (b.clone(), first.clone());
        tokio::spawn(async move { b.handle(&m).await.unwrap() })
    };
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while p.log.lock().unwrap().sends.is_empty() {
            tokio::task::yield_now().await
        }
    })
    .await
    .unwrap();
    let stop = inbound("stop", "/stop");
    assert_eq!(b.handle(&stop).await.unwrap().state, State::Unknown);
    p.go.notify_one();
    assert_eq!(join.await.unwrap().state, State::Canceled);
    assert_eq!(b.handle(&stop).await.unwrap().state, State::Canceled);
    let current = b.handle(&inbound("m2", "new task")).await.unwrap();
    assert_eq!(current.state, State::Working);
    let old = b.handle(&stop).await.unwrap();
    assert_ne!(current.task, old.task);
    let t = p.log.lock().unwrap();
    assert_eq!(t.cancels, 1);
    assert_eq!(t.sends.len(), 2);
}
#[tokio::test]
async fn legacy_host_is_not_contacted_with_message_and_non_loopback_is_invalid() {
    let d = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let p = Peer::new().await;
    let path = d.path().join("db");
    for base in [
        "https://example.test",
        "http://localhost:1234",
        "http://127.0.0.1:1234/?port=x",
        "http://a@127.0.0.1:1234",
    ] {
        assert!(Bridge::open(&path, base, policy()).is_err())
    }
    p.log.lock().unwrap().legacy = true;
    let b = Bridge::open(&path, &p.base, policy()).unwrap();
    assert_eq!(
        b.handle(&inbound("m", "secret text")).await.unwrap_err(),
        BridgeError::UnsupportedHost
    );
    let t = p.log.lock().unwrap();
    assert!(t.sends.is_empty())
}

#[tokio::test]
async fn dequeue_order_stop_fence_and_authority_pin() {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let db = dir.path().join("j");
    let p = Peer::new().await;
    let b = Arc::new(Bridge::open(&db, &p.base, policy()).unwrap());
    let m1 = inbound("one", "run one");
    let m2 = inbound("two", "run two");
    let t1 = b.prepare(&m1).unwrap();
    let t2 = b.prepare(&m2).unwrap();
    let pending = {
        let b = b.clone();
        tokio::spawn(async move { b.handle_prepared(&m2, t2).await.unwrap() })
    };
    tokio::task::yield_now().await;
    assert!(p.log.lock().unwrap().sends.is_empty());
    b.handle_prepared(&m1, t1).await.unwrap();
    pending.await.unwrap();
    let queued = inbound("q", "queued");
    let qt = b.prepare(&queued).unwrap();
    let stop = inbound("s", "/stop");
    let st = b.prepare(&stop).unwrap();
    let after = inbound("after", "new work");
    let a = b.prepare(&after).unwrap();
    assert_eq!(
        b.handle_prepared(&queued, qt).await.unwrap().state,
        State::Busy
    );
    let _ = b.handle_prepared(&stop, st).await.unwrap();
    assert_eq!(
        b.handle_prepared(&after, a).await.unwrap().state,
        State::Completed
    );
    let export = b.handle(&inbound("f", "/file")).await.unwrap();
    assert_eq!(export.export_bytes(), Some("original output 3".as_bytes()));
    let mut empty = inbound("no-artifact", "/file");
    empty.sender = "bob".to_owned();
    assert!(b.handle(&empty).await.unwrap().export_bytes().is_none());
    let other = Peer::new().await;
    let moved = Bridge::open(&db, &other.base, policy()).unwrap();
    assert_eq!(
        moved.handle(&inbound("port", "new")).await.unwrap_err(),
        BridgeError::Host
    );
    assert!(other.log.lock().unwrap().sends.is_empty());
    let t = p.log.lock().unwrap();
    assert_eq!(
        t.sends
            .iter()
            .map(|v| v["message"]["parts"][0]["text"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["run one", "run two", "new work"]
    );
}

#[tokio::test]
async fn retire_queued_generation_before_dispatch_but_preserve_durable_stop() {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let p = Peer::new().await;
    let b = Bridge::open(&dir.path().join("db"), &p.base, policy()).unwrap();
    let v = inbound("real", "new");
    let ticket = b.prepare(&v).unwrap();
    let checks = std::sync::atomic::AtomicUsize::new(0);
    assert_eq!(
        b.handle_prepared_live(&v, ticket, || checks
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            == 0)
            .await
            .unwrap_err(),
        BridgeError::Denied
    );
    assert!(p.log.lock().unwrap().sends.is_empty());
    let retry = b.handle(&v).await.unwrap();
    assert!(b.begin_notification(&v, &retry).unwrap());
    assert!(!b.begin_delivery(&retry).unwrap());
    let second = inbound("second", "next");
    let r2 = b.handle(&second).await.unwrap();
    b.handle(&inbound("new", "/new")).await.unwrap();
    assert!(!b.begin_notification(&second, &r2).unwrap());
    p.log.lock().unwrap().working = true;
    let original = b.handle(&inbound("slow", "slow")).await.unwrap();
    let stop = inbound("stop", "/stop");
    let ticket = b.prepare(&stop).unwrap();
    assert_eq!(
        b.handle_prepared_live(&stop, ticket, || false)
            .await
            .unwrap_err(),
        BridgeError::Denied
    );
    assert_eq!(p.log.lock().unwrap().cancels, 0);
    b.handle(&inbound("status", "/status")).await.unwrap();
    assert_eq!(p.log.lock().unwrap().cancels, 0);
    let current = Inbound {
        generation: "next-generation".into(),
        ..stop
    };
    let retried = b.handle(&current).await.unwrap();
    assert_eq!(retried.task, original.task);
    assert_eq!(retried.state, State::Canceled);
    assert_eq!(b.handle(&current).await.unwrap().state, State::Canceled);
    assert_eq!(p.log.lock().unwrap().cancels, 1);
}

#[tokio::test]
async fn png_admission_uses_real_bytes_and_caption_without_authorizing_text_commands() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use image::{DynamicImage, ImageFormat};
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let db = dir.path().join("db");
    let peer = Peer::new().await;
    let b = Bridge::open(&db, &peer.base, policy()).unwrap();
    let blob = |w| {
        let mut c = std::io::Cursor::new(Vec::new());
        DynamicImage::new_rgb8(w, 1)
            .write_to(&mut c, ImageFormat::Png)
            .unwrap();
        let raw = c.into_inner();
        let digest: [u8; 32] = Sha256::digest(&raw).into();
        (raw, digest)
    };
    let (png, sha) = blob(1);
    let (changed, sha2) = blob(2);
    let mut m = inbound("picture", "");
    let t = b.prepare_png(&m).unwrap();
    assert_eq!(
        b.handle_png_prepared_live(&m, t, &png, &sha, || true)
            .await
            .unwrap_err(),
        BridgeError::UnsupportedImage
    );
    assert!(peer.log.lock().unwrap().sends.is_empty());
    peer.log.lock().unwrap().vision = true;
    let t = b.prepare_png(&m).unwrap();
    assert_eq!(
        b.handle_png_prepared_live(&m, t, &png, &sha2, || true)
            .await
            .unwrap_err(),
        BridgeError::Invalid
    );
    let t = b.prepare_png(&m).unwrap();
    assert_eq!(
        b.handle_png_prepared_live(&m, t, &png, &sha, || false)
            .await
            .unwrap_err(),
        BridgeError::Denied
    );
    let t = b.prepare_png(&m).unwrap();
    let first = b
        .handle_png_prepared_live(&m, t, &png, &sha, || true)
        .await
        .unwrap();
    assert_eq!(first.state, State::Completed);
    assert_eq!(b.observe_png(&m, &sha).await.unwrap().task, first.task);
    drop(b);
    let b = Bridge::open(&db, &peer.base, policy()).unwrap();
    m.generation = "later".into();
    let t = b.prepare_png(&m).unwrap();
    assert!(
        b.handle_png_prepared_live(&m, t, &png, &sha, || true)
            .await
            .unwrap()
            .replay
    );
    let t = b.prepare_png(&m).unwrap();
    assert_eq!(
        b.handle_png_prepared_live(&m, t, &changed, &sha2, || true)
            .await
            .unwrap_err(),
        BridgeError::Conflict
    );
    m.text = "/stop".into();
    let t = b.prepare_png(&m).unwrap();
    assert_eq!(
        b.handle_png_prepared_live(&m, t, &png, &sha, || true)
            .await
            .unwrap_err(),
        BridgeError::Conflict
    );
    m.msgid = "next-image".into();
    let t = b.prepare_png(&m).unwrap();
    assert!(
        b.handle_png_prepared_live(&m, t, &png, &sha, || true)
            .await
            .is_ok()
    );
    let trace = peer.log.lock().unwrap();
    assert_eq!(trace.cancels, 0);
    assert_eq!(trace.sends.len(), 2);
    let parts = &trace.sends[0]["message"]["parts"];
    assert_eq!(parts.as_array().unwrap().len(), 1);
    assert_eq!(parts[0]["mediaType"], "image/png");
    assert_eq!(
        STANDARD.decode(parts[0]["raw"].as_str().unwrap()).unwrap(),
        png
    );
    let parts = &trace.sends[1]["message"]["parts"];
    assert_eq!(parts.as_array().unwrap().len(), 2);
    assert_eq!(parts[0]["text"], "/stop");
}

#[tokio::test]
async fn terminal_wire_refusal_is_once_even_after_cold_replay_never_claiming_soft_busy_controls() {
    let dir = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let db = dir.path().join("j");
    let p = Peer::new().await;
    let b = Bridge::open(&db, &p.base, policy()).unwrap();
    let remote = inbound("busy", "work");
    assert!(b.begin_channel_refusal(&remote, true).unwrap());
    let mut other = inbound("busy", "altered");
    other.group = Some("g".into());
    assert!(b.finish_channel_refusal(&other, true).is_err());
    b.finish_channel_refusal(&remote, false).unwrap(); // peer may have received it; ACK lost
    drop(b);
    let b = Bridge::open(&db, &p.base, policy()).unwrap();
    assert!(!b.begin_channel_refusal(&remote, true).unwrap());
    assert_eq!(b.handle(&remote).await.unwrap_err(), BridgeError::Conflict);
    let stop = inbound("stop", "/stop");
    assert!(!b.begin_channel_refusal(&stop, true).unwrap());
    p.log.lock().unwrap().working = true;
    let task = inbound("task", "do work");
    assert_eq!(b.handle(&task).await.unwrap().state, State::Working);
    assert!(!b.begin_channel_refusal(&task, true).unwrap()); // cannot replace already admitted work
    assert_eq!(b.handle(&stop).await.unwrap().state, State::Canceled);
    let caption = inbound("image", "/stop");
    assert!(b.begin_channel_refusal(&caption, false).unwrap()); // actual image is never control
    assert_eq!(p.log.lock().unwrap().sends.len(), 1);
}

#[cfg(all(unix, feature = "fixture"))]
#[tokio::test]
async fn interrupted_send_after_owner_restart_does_not_wedge_or_replay() {
    use std::os::unix::fs::PermissionsExt;
    use wecode_wecom_bot::{config::StateDir, runner, wire::Endpoint};

    let d = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    std::fs::set_permissions(d.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let settings = d.path().join("settings.json");
    std::fs::write(
        &settings,
        br#"{"version":1,"bot_id":"bot","private_user":"alice","secret":"synthetic"}"#,
    )
    .unwrap();
    std::fs::set_permissions(settings, std::fs::Permissions::from_mode(0o600)).unwrap();
    let root = StateDir::open(d.path()).unwrap();
    let p = Peer::new().await;
    let db = d.path().join("events.sqlite");
    let open = || {
        Bridge::open(&db, &p.base, policy())
            .unwrap()
            .with_allowed_tools(vec!["batch_count".into()])
            .unwrap()
    };
    let first = inbound("interrupted", "one possibly effectful request");
    let active_lock = root.acquire_runner().unwrap();
    p.log.lock().unwrap().hold_next = true;
    let sending = {
        let original = first.clone();
        let b = open();
        tokio::spawn(async move { b.handle(&original).await })
    };
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while p.log.lock().unwrap().sends.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let b = open();
    let restart = || {
        runner::run(
            root.clone(),
            Endpoint::loopback("127.0.0.1:9".parse().unwrap()).unwrap(),
            Some(9),
            std::future::ready(()),
        )
    };
    assert!(restart().await.is_err()); // Not the owner; the active call must stay active.
    assert_eq!(
        b.handle(&inbound("premature-reset", "/new"))
            .await
            .unwrap()
            .state,
        State::Busy
    );
    sending.abort();
    assert!(sending.await.unwrap_err().is_cancelled());
    drop(active_lock);

    restart().await.unwrap(); // Real worker startup, with a loopback-only fixture; no redispatch.
    let old = b.handle(&first).await.unwrap();
    assert!(old.replay && old.state == State::Unknown && old.task.is_none());
    let same = b
        .handle(&inbound("duplicate-action", &first.text))
        .await
        .unwrap();
    assert_eq!(same.state, State::Busy);
    let new = b
        .handle(&inbound("independent", "a different request"))
        .await
        .unwrap();
    assert_eq!(new.state, State::Completed);
    assert!(same.text.contains("重复执行"));
    assert_eq!(b.handle(&first).await.unwrap().state, State::Unknown);
    let tr = p.log.lock().unwrap();
    assert_eq!(tr.sends.len(), 2);
    assert_ne!(
        tr.sends[0]["message"]["contextId"],
        tr.sends[1]["message"]["contextId"]
    );
}

#[tokio::test]
async fn old_unconfirmed_results_are_not_live_capacity_forever() {
    let d = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let p = Peer::new().await;
    let b = Bridge::open(&d.path().join("j"), &p.base, policy())
        .unwrap()
        .with_allowed_tools(vec!["batch_count".into()])
        .unwrap();
    for n in 0..17 {
        p.log.lock().unwrap().lose_next = true;
        let turn = n.to_string();
        let r = b
            .handle(&inbound(&turn, &format!("different operation {n}")))
            .await
            .unwrap();
        assert_eq!(r.state, State::Unknown, "independent request {n}");
    }
    assert_eq!(
        b.handle(&inbound("0", "different operation 0"))
            .await
            .unwrap()
            .state,
        State::Unknown
    );
    let reply = b
        .handle(&inbound("another", "different operation 16"))
        .await
        .unwrap();
    assert!(reply.state == State::Busy && reply.text.contains("重复执行"));
    assert_eq!(
        b.handle(&inbound("fresh", "next independent operation"))
            .await
            .unwrap()
            .state,
        State::Completed
    );
    assert_eq!(p.log.lock().unwrap().sends.len(), 18);
}

#[tokio::test]
async fn unresolved_history_in_other_scopes_is_not_running_work_but_sixteen_active_tasks_are() {
    let d = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let p = Peer::new().await;
    let mut policy = policy();
    policy.allowed_users = (0..34).map(|n| format!("user-{n}")).collect();
    let b = Bridge::open(&d.path().join("j"), &p.base, policy).unwrap();
    for n in 0..33 {
        let mut note = inbound(&format!("request-{n}"), "independent request");
        note.sender = format!("user-{n}");
        {
            let mut peer = p.log.lock().unwrap();
            peer.lose_next = n < 16;
            peer.working = n >= 16;
        }
        let expected = match n {
            0..16 => State::Unknown,
            16..32 => State::Working,
            _ => State::Busy,
        };
        assert_eq!(b.handle(&note).await.unwrap().state, expected, "scope {n}");
    }
    assert_eq!(p.log.lock().unwrap().sends.len(), 32);
}
