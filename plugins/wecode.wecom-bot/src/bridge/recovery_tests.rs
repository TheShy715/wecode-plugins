use super::*;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
        mpsc,
    },
};

#[tokio::test]
async fn authorized_stop_is_claimed_once_after_lost_resume_reply_becomes_readable() {
    let scratch = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let bridge = Bridge::open(
        &scratch.path().join("events.sqlite"),
        &base,
        Policy {
            instance: "local".into(),
            bot: "bot".into(),
            allowed_users: vec!["owner".into()],
            groups: vec![],
        },
    )
    .unwrap()
    .with_owner_channel(
        zeroize::Zeroizing::new("17".repeat(32)),
        "fixture-source".into(),
        "d1918aba-215a-456b-9c7b-acfe2ba6ebe6".into(),
    )
    .unwrap();
    let input = |id: &str, text: &str| Inbound {
        bot: "bot".into(),
        sender: "owner".into(),
        group: None,
        msgid: id.into(),
        generation: "first-connection".into(),
        text: text.into(),
    };
    let previous = bridge
        .key(&input("original", "prepare a stock label"))
        .unwrap();
    let Admission::New(prior) = bridge
        .db
        .admit(&previous, Action::Submit, 0, false, false)
        .unwrap()
    else {
        panic!("expected isolated original inbox claim");
    };
    bridge
        .db
        .save_task(&prior.event, "ordinary-v1:thread:old-run", State::Canceled)
        .unwrap();

    let continuation = input("resume", "/resume finish using the known label");
    let event = bridge.key(&continuation).unwrap().event;
    let wanted = event.clone();
    let old = prior.event.clone();
    let sends = Arc::new(AtomicUsize::new(0));
    let cancels = Arc::new(AtomicUsize::new(0));
    let available = Arc::new(AtomicBool::new(false));
    let (send_count, cancel_count, is_available) =
        (sends.clone(), cancels.clone(), available.clone());
    let (shutdown, end) = mpsc::channel::<()>();
    let peer = std::thread::spawn(move || {
        while matches!(end.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            let (mut stream, _) = match listener.accept() {
                Ok(peer) => peer,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                }
                Err(error) => panic!("{error}"),
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let action = line
                .split_whitespace()
                .nth(1)
                .unwrap()
                .rsplit('/')
                .next()
                .unwrap()
                .to_owned();
            let mut size = None;
            loop {
                line.clear();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                let (key, value) = line.split_once(':').unwrap();
                if key.eq_ignore_ascii_case("content-length") {
                    size = Some(value.trim().parse().unwrap());
                }
            }
            let mut bytes = vec![0; size.unwrap()];
            reader.read_exact(&mut bytes).unwrap();
            let request: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(request["context"], prior.context);
            assert_eq!(
                request["message"], wanted,
                "all recovery reads and stops belong to the new request"
            );
            assert_eq!(request["source"], "fixture-source");
            let body = match action.as_str() {
                "send" => {
                    assert_eq!(request["resumeFrom"], old);
                    assert_eq!(send_count.fetch_add(1, SeqCst), 0);
                    // The host received the request but the acknowledgement never reached the author.
                    continue;
                }
                "get" if !is_available.load(SeqCst) => {
                    assert_eq!(request["resumeFrom"], old);
                    write!(stream,"HTTP/1.1 404 Not Found\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}").unwrap();
                    continue;
                }
                "get" => task_receipt(
                    &request,
                    if cancel_count.load(SeqCst) == 0 {
                        "running"
                    } else {
                        "stopped"
                    },
                ),
                "stop" => {
                    assert!(is_available.load(SeqCst));
                    assert_eq!(cancel_count.fetch_add(1, SeqCst), 0);
                    task_receipt(&request, "stopped")
                }
                unexpected => panic!("unexpected host operation {unexpected}"),
            };
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        }
    });

    let unconfirmed = bridge.handle(&continuation).await.unwrap();
    assert_eq!(unconfirmed.state, State::Unknown);
    let mut stop = input("same-stop", "/stop");
    let early = bridge.handle(&stop).await.unwrap();
    assert_eq!(early.state, State::Unknown);
    assert!(early.text.contains("不能确认"));
    assert_eq!(cancels.load(SeqCst), 0);
    available.store(true, SeqCst);
    let phase = bridge.handle(&input("status", "/status")).await.unwrap();
    assert_eq!(phase.state, State::Working);
    assert_eq!(phase.task.as_deref(), Some("ordinary-v1:thread:new-run"));
    assert_eq!(
        cancels.load(SeqCst),
        0,
        "status cannot issue the authorized but still unclaimed Stop"
    );

    let mut unauthorized = stop.clone();
    unauthorized.sender = "not-owner".into();
    assert!(matches!(
        bridge.handle(&unauthorized).await,
        Err(BridgeError::Denied)
    ));
    stop.generation = "connected-again".into();
    let _stale = bridge
        .handle_prepared_live(&stop, bridge.prepare(&stop).unwrap(), || false)
        .await;
    assert_eq!(
        cancels.load(SeqCst),
        0,
        "a displaced delivery has no current Stop authority"
    );
    let settled = bridge.handle(&stop).await.unwrap();
    assert_eq!(settled.state, State::Canceled);
    assert_eq!(settled.task.as_deref(), Some("ordinary-v1:thread:new-run"));
    assert!(settled.replay);
    assert_eq!(bridge.handle(&stop).await.unwrap().state, State::Canceled);
    assert_eq!(
        bridge.observe(&continuation).await.unwrap().state,
        State::Canceled
    );
    assert_eq!((sends.load(SeqCst), cancels.load(SeqCst)), (1, 1));
    assert_eq!(bridge.db.get(&previous.event).unwrap().state, "canceled");
    drop(shutdown);
    peer.join().unwrap();
}

fn task_receipt(address: &Value, status: &str) -> String {
    json!({"source":address["source"],"context":address["context"],"message":address["message"],
        "threadId":"thread","runId":"new-run","status":status})
    .to_string()
}
