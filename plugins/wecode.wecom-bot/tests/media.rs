//! Real WebSocket commands and ACKs on an independent loopback peer. Never
//! connects to the commercial service and never uses a real account.
#![cfg(feature = "fixture")]
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{net::TcpListener, time::timeout};
use tokio_tungstenite::{WebSocketStream, tungstenite::Message};
use wecode_wecom_bot::{
    media::{Attachment, Delivery, Error, Kind},
    reply::ReplyTarget,
    wire::{self, Endpoint, Event},
};

type Socket = WebSocketStream<tokio::net::TcpStream>;

async fn read(ws: &mut Socket) -> Value {
    let msg = timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(msg.to_text().unwrap()).unwrap()
}
async fn write(ws: &mut Socket, value: Value) {
    ws.send(Message::Text(value.to_string())).await.unwrap();
}
async fn ack(ws: &mut Socket, incoming: &Value, body: Value) {
    write(
        ws,
        json!({"headers":{"req_id":incoming["headers"]["req_id"]},"errcode":0,"body":body}),
    )
    .await;
}
fn callback(id: &str, room: &str) -> Value {
    json!({"cmd":"aibot_msg_callback","headers":{"req_id":format!("req-{id}")},"body":{"aibotid":"b","chattype":"group","chatid":room,"from":{"userid":"member"},"msgid":id,"msgtype":"text","text":{"content":"not a recipient or path"}}})
}
async fn target(wire: &wire::Wire, rx: &mut tokio::sync::mpsc::Receiver<Event>) -> ReplyTarget {
    timeout(Duration::from_secs(3), async {
        loop {
            if let Event::Callback { generation, frame } = rx.recv().await.unwrap() {
                return ReplyTarget::from_callback(
                    wire,
                    "b",
                    &frame["body"],
                    frame["headers"]["req_id"].as_str().unwrap(),
                    generation,
                )
                .unwrap();
            }
        }
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn scoped_media_and_proactive_receipts_over_real_websocket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (wire, mut rx) = wire::spawn(
        Endpoint::loopback(listener.local_addr().unwrap()).unwrap(),
        "b".into(),
        "local-fake".into(),
    );
    let (stream, _) = listener.accept().await.unwrap();
    let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
    let sub = read(&mut ws).await;
    assert_eq!(sub["cmd"], "aibot_subscribe");
    ack(&mut ws, &sub, Value::Null).await;
    write(&mut ws, callback("export-1", "alpha")).await;
    write(&mut ws, callback("other", "beta")).await;
    let right = target(&wire, &mut rx).await;
    let other = target(&wire, &mut rx).await;
    let original = "一行\n另一行 ✓\n".as_bytes();
    let prep =
        || Attachment::from_host_bytes(right.scope(), Kind::File, original.to_vec()).unwrap();
    assert!(matches!(
        prep().deliver(&other, Delivery::Passive).await,
        Err(Error::Scope)
    ));
    // One real accepted upload. Cross-event rejection sent *nothing*.
    let payload = prep();
    let rt = right.clone();
    let sending = tokio::spawn(async move { payload.deliver(&rt, Delivery::Passive).await });
    let init = read(&mut ws).await;
    assert_eq!(init["cmd"], "aibot_upload_media_init");
    assert_ne!(init["headers"]["req_id"], "req-export-1");
    assert_eq!(init["body"]["filename"], "attachment.txt");
    assert_eq!(init["body"]["total_size"], original.len());
    ack(&mut ws, &init, json!({"upload_id":"up"})).await;
    let chunk = read(&mut ws).await;
    assert_eq!(chunk["cmd"], "aibot_upload_media_chunk");
    assert_eq!(chunk["body"]["chunk_index"], 0);
    assert_eq!(
        STANDARD
            .decode(chunk["body"]["base64_data"].as_str().unwrap())
            .unwrap(),
        original
    );
    ack(&mut ws, &chunk, Value::Null).await;
    let finish = read(&mut ws).await;
    assert_eq!(finish["cmd"], "aibot_upload_media_finish");
    assert_eq!(finish["body"]["upload_id"], "up");
    ack(
        &mut ws,
        &finish,
        json!({"type":"file","media_id":"media-42","created_at":"0"}),
    )
    .await;
    let sent = read(&mut ws).await;
    assert_eq!(sent["cmd"], "aibot_respond_msg");
    assert_eq!(sent["headers"]["req_id"], "req-export-1");
    assert_eq!(
        sent["body"],
        json!({"msgtype":"file","file":{"media_id":"media-42"}})
    );
    ack(&mut ws, &sent, Value::Null).await;
    sending.await.unwrap().unwrap();
    // Proactive delivery targets the original GROUP, not its sender or an id
    // parsed from task text. Disconnect after write must remain unknown.
    let pending = tokio::spawn(async move { right.notify("实际任务已完成。").await });
    let notice = read(&mut ws).await;
    assert_eq!(notice["cmd"], "aibot_send_msg");
    assert_eq!(notice["body"]["chatid"], "alpha");
    assert_eq!(notice["body"]["markdown"]["content"], "实际任务已完成。");
    drop(ws);
    assert!(matches!(
        pending.await.unwrap(),
        Err(wire::SendError::Unknown)
    ));
    wire.stop();
}
