use super::*;
use crate::{
    media::{Attachment, Kind, MAX_BYTES},
    reply::{MessageScope, STREAM_BYTES, stream_body},
};
use std::future::ready;

fn source() -> MessageScope {
    MessageScope::from_callback(
        "b",
        &json!({"aibotid":"b","from":{"userid":"u"},"chattype":"single","msgid":"e"}),
        9,
    )
    .unwrap()
}
#[tokio::test]
async fn official_two_chunks_exact_bytes_order_and_confirmed_receipt() {
    let mut data = vec![b'x'; CHUNK];
    data.extend_from_slice("✓".as_bytes());
    let count = data.len();
    let digest = format!("{:x}", Md5::digest(&data));
    let mut seen = Vec::new();
    let mut assembled = Vec::new();
    let item = Attachment::from_host_bytes(&source(), Kind::File, data.clone()).unwrap();
    let body=item.upload_with(|cmd,v|{
        seen.push(cmd);
        ready(Ok(match cmd {
            INIT=>{assert_eq!(v,json!({"type":"file","filename":"attachment.txt","total_size":count,"total_chunks":2,"md5":digest}));json!({"upload_id":"u"})},
            PIECE=>{assert_eq!(v["upload_id"],"u");assert_eq!(v["chunk_index"],seen.len()-2);assembled.extend(STANDARD.decode(v["base64_data"].as_str().unwrap()).unwrap());Value::Null},
            FINISH=>{assert_eq!(v,json!({"upload_id":"u"}));json!({"media_id":"m","type":"file"})},
            _=>panic!()
        }))
    }).await.unwrap();
    assert_eq!(body, json!({"msgtype":"file","file":{"media_id":"m"}}));
    assert_eq!(seen, [INIT, PIECE, PIECE, FINISH]);
    assert_eq!(assembled, data);
}
#[tokio::test]
async fn dispatch_or_ack_uncertainty_ends_sequence_without_replay() {
    for failed in [INIT, PIECE, FINISH] {
        let item = Attachment::from_host_bytes(&source(), Kind::File, b"approved result".to_vec())
            .unwrap();
        let mut sent = Vec::new();
        let result = item
            .upload_with(|cmd, _| {
                sent.push(cmd);
                ready(if cmd == failed {
                    Err(SendError::Unknown)
                } else {
                    Ok(json!({"upload_id":"u","media_id":"m"}))
                })
            })
            .await;
        assert_eq!(result, Err(Error::Wire(SendError::Unknown)));
        assert_eq!(sent.iter().filter(|c| **c == failed).count(), 1);
        assert_eq!(sent.last(), Some(&failed));
    }
    for ack in [json!({}), json!({"type":"image","media_id":"m"})] {
        let item = Attachment::from_host_bytes(&source(), Kind::File, b"approved result".to_vec())
            .unwrap();
        let result = item
            .upload_with(|cmd, _| {
                ready(Ok(if cmd == INIT {
                    json!({"upload_id":"u"})
                } else {
                    ack.clone()
                }))
            })
            .await;
        assert_eq!(result, Err(Error::InvalidAck));
    }
}
#[test]
fn types_limits_real_png_zero_count_unsupported_archives_and_utf8_stream_size() {
    let s = source();
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(1, 1)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let png = png.into_inner();
    let attachment = Attachment::from_host_bytes(&s, Kind::Image, png.clone()).unwrap();
    assert_eq!(attachment.mime(), "image/png");
    assert_eq!(attachment.bytes_for(&s).unwrap(), png);
    for (k, v, error) in [
        (Kind::Image, b"not an image".to_vec(), Error::Unsupported),
        (Kind::Image, png[..20].to_vec(), Error::Invalid),
        (Kind::File, b"PK\x03\x04\0zip".to_vec(), Error::Unsupported),
        (Kind::File, vec![], Error::Invalid),
        (Kind::File, vec![b'x'; MAX_BYTES + 1], Error::Limit),
    ] {
        assert_eq!(Attachment::from_host_bytes(&s, k, v).err(), Some(error));
    }
    let good = "界".repeat(STREAM_BYTES / 3);
    assert_eq!(
        stream_body("s", &good, false).unwrap()["stream"]["content"],
        good
    );
    assert!(matches!(
        stream_body("s", &(good + "界"), true),
        Err(SendError::Invalid)
    ));
    assert!(stream_body("s", "", false).is_err());
    assert!(stream_body("s", "", true).is_ok());
}
