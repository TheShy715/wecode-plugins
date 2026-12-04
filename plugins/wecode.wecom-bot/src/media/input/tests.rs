use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::json;
use std::cell::Cell;

// Valid 2x1 red/blue PNG from Python zlib, encrypted with OpenSSL's
// aes-256-cbc -nopad after 32-byte padding. These are public fixture data.
const RAW: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAIAAAB7QOjdAAAADUlEQVR4nGP4zwAE/wEHAAH/4iOeWQAAAABJRU5ErkJggg==";
const CIPHER: &str = concat!(
    "vvnZzQwwP9hfNIvc8y0ib+opZWWCWbvH2U2hcO1Lvzq31JTU+IyVANB4CTfs5DYN",
    "dknnsIMbuIi3hXvvNrFpCvK/EoczzQM2UZVDUqT4g/5OtMhIe2O3ya1hPhyM6P+a"
);
const SHA: &str = "6c54d5b23a761aa92da26a45323650a806dee032e1670974e7d48bb0d3c2832a";
const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const URL: &str = "https://media.test/exact/object?ephemeral=fixture";

fn original() -> Value {
    json!({
        "aibotid":"fixture-bot",
        "from":{"userid":"許可された人"},
        "chattype":"group",
        "chatid":"fixture-group",
        "msgid":"fixture-message",
        "msgtype":"image",
        "image":{"url":URL,"aeskey":KEY},
    })
}

fn scope(body: &Value, generation: u64) -> MessageScope {
    MessageScope::from_callback("fixture-bot", body, generation).unwrap()
}

fn ciphertext() -> Vec<u8> {
    STANDARD.decode(CIPHER).unwrap()
}

#[tokio::test]
async fn actual_image_and_caption_scope_unchanged_cross_generation_without_network() {
    let mut body = original();
    let s = scope(&body, 7);
    let part = body["image"].clone();
    body["msgtype"] = "mixed".into();
    body["response_url"] = "https://do-not-use.test/response".into();
    body["quote"] = json!({
        "msgtype":"image",
        "image":{"url":"https://do-not-use.test/quote","aeskey": KEY},
    });
    body["mixed"] = json!({"msg_item":[
        {"msgtype":"text","text":{"content":" 原文： https://do-not-use.test/user-typed "}},
        {"msgtype":"image","image":part},
        {"msgtype":"text","text":{"content":"第二段\t✅"}},
    ]});
    let caption = " 原文： https://do-not-use.test/user-typed \n第二段\t✅";
    let incoming = IncomingPng::from_message(&s, &body, Instant::now()).unwrap();
    assert_eq!(incoming.caption(), Some(caption));

    let calls = Cell::new(0);
    let allowed = Origins::approved(&["https://media.test".to_owned()]).unwrap();
    let got = incoming
        .reference
        .download_with(&s, &allowed, PNG_BYTES, async |url, max| {
            calls.set(calls.get() + 1);
            assert_eq!(url.as_str(), URL);
            assert_eq!(max, 512 * 1024 + 32);
            Ok(ciphertext())
        })
        .await
        .unwrap();
    let admitted = incoming.decode(got).unwrap();
    let (actual_caption, bytes, sha) = admitted.parts_for(&s).unwrap();
    assert_eq!(actual_caption, Some(caption));
    assert_eq!(bytes, STANDARD.decode(RAW).unwrap());
    assert_eq!(format!("{:x}", Sha256::digest(bytes)), SHA);
    assert_eq!(sha.as_slice(), Sha256::digest(bytes).as_slice());
    // A new signed URL, AES key and socket don't change the original digest.
    // The first in-memory object is still not transferable across sockets.
    let mut refreshed = body.clone();
    refreshed["mixed"]["msg_item"][1]["image"] = json!({
        "url": "https://media.test/new?ephemeral=refreshed",
        "aeskey": "Hx4dHBsaGRgXFhUUExIREA8ODQwLCgkIBwYFBAMCAQA=",
    });
    let new_cipher = STANDARD
        .decode(concat!(
            "2vDJOOeDe1wIlU57Z3efyU9g2O2xnuhntLET32BIbXe+Ke1pJrG/t2g7xPUuA+y+i",
            "NmWhis9y1hO5+ERhgfwpmuYzvqPs1+wkzzwwSWRXekfdKZVky0KyhtkSjpKjet7"
        ))
        .unwrap();
    let next = scope(&refreshed, 8);
    let again = IncomingPng::from_message(&next, &refreshed, Instant::now())
        .unwrap()
        .decode(new_cipher)
        .unwrap();
    assert_eq!(
        again.parts_for(&next).unwrap(),
        (actual_caption, bytes, sha)
    );
    assert_eq!(admitted.parts_for(&next), Err(Error::Scope));
    for field in ["chatid", "msgid"] {
        let mut wrong = body.clone();
        wrong[field] = "another".into();
        assert_eq!(admitted.parts_for(&scope(&wrong, 7)), Err(Error::Scope));
    }
    assert_eq!(calls.get(), 1);
}

#[tokio::test]
async fn disallowed_origin_scope_or_expiry_never_reaches_fetch_function() {
    let mut body = original();
    let s = scope(&body, 7);
    body["text"]["content"] = "not a caption for a pure image".into();
    let incoming = IncomingPng::from_message(&s, &body, Instant::now()).unwrap();
    assert_eq!(incoming.caption(), None);
    let good = Origins::approved(&["https://media.test".to_owned()]).unwrap();
    let now = Instant::now();
    let cases = [
        (&s, Origins::default(), now, Error::Origin),
        (&scope(&body, 8), good.clone(), now, Error::Scope),
        (
            &s,
            good,
            now - std::time::Duration::from_secs(301),
            Error::Expired,
        ),
    ];
    for (to, origins, at, error) in cases {
        let item = IncomingPng::from_message(&s, &body, at).unwrap();
        let result = item
            .reference
            .download_with(to, &origins, PNG_BYTES, async |_, _| {
                panic!("not authorized for a network request")
            })
            .await;
        assert_eq!(result, Err(error));
    }
    assert!(matches!(
        incoming.fetch(&s, &Origins::default()).await,
        Err(Error::Origin)
    ));
}

#[test]
fn no_download_fallback_to_quotes_text_file_or_selected_subset() {
    let image = original();
    let s = scope(&image, 1);
    let media = json!({"msgtype":"image","image":image["image"]});
    let with = |parts| {
        let mut b = image.clone();
        b["msgtype"] = "mixed".into();
        b["mixed"]["msg_item"] = parts;
        b
    };
    let bad = [
        (with(json!([media, media])), Error::Limit),
        (
            with(json!([{"msgtype":"text","text":{"content":URL}}])),
            Error::Unsupported,
        ),
        (with(json!([media, {"msgtype":"file"}])), Error::Unsupported),
        (
            with(json!([media, {"msgtype":"text","text":{"content":0}}])),
            Error::Invalid,
        ),
        (
            with(json!([media, {"msgtype":"text","text":{"content":"a\0b"}}])),
            Error::Invalid,
        ),
        (
            with(json!([media, {"msgtype":"text","text":{"content":"x".repeat(CAPTION_BYTES+1)}}])),
            Error::Limit,
        ),
    ];
    for (body, err) in bad {
        assert_eq!(
            IncomingPng::from_message(&s, &body, Instant::now()).err(),
            Some(err)
        );
    }
    let mut file = image.clone();
    file["msgtype"] = "file".into();
    file["file"] = image["image"].clone();
    assert!(matches!(
        IncomingPng::from_message(&s, &file, Instant::now()),
        Err(Error::Unsupported)
    ));
    let mut wrong = image;
    wrong["from"]["userid"] = "別の人".into();
    assert!(matches!(
        IncomingPng::from_message(&s, &wrong, Instant::now()),
        Err(Error::Scope)
    ));
}

fn raster(width: u32, height: u32, frames: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    if frames > 1 {
        encoder.set_animated(frames, 0).unwrap();
    }
    let mut writer = encoder.write_header().unwrap();
    let pixels = vec![0; (width * height) as usize];
    for _ in 0..frames {
        writer.write_image_data(&pixels).unwrap();
    }
    writer.finish().unwrap();
    bytes
}

#[test]
fn image_contract_rejects_non_png_animation_trailing_bad_crc_and_over_limits() {
    let raw = STANDARD.decode(RAW).unwrap();
    assert_eq!(check_png(&raw), Ok(()));
    assert_eq!(check_png(&raw[..raw.len() - 1]), Err(Error::Invalid));
    let mut trailing = raw.clone();
    trailing.extend_from_slice(b"not part of the original image");
    assert_eq!(check_png(&trailing), Err(Error::Invalid));
    let mut bad_crc = raw;
    bad_crc[32] ^= 1;
    assert_eq!(check_png(&bad_crc), Err(Error::Invalid));
    assert_eq!(
        check_png(&[0xff, 0xd8, 0xff, 0xd9]),
        Err(Error::Unsupported)
    );
    assert_eq!(check_png(&raster(1, 1, 2)), Err(Error::Unsupported));
    assert_eq!(
        check_png(&raster(PNG_DIMENSION, PNG_PIXELS / PNG_DIMENSION, 1)),
        Ok(())
    );
    assert_eq!(
        check_png(&raster(PNG_DIMENSION + 1, 1, 1)),
        Err(Error::Limit)
    );
    assert_eq!(
        check_png(&raster(PNG_DIMENSION, PNG_PIXELS / PNG_DIMENSION + 1, 1)),
        Err(Error::Limit)
    );
    assert_eq!(check_png(&vec![0; PNG_BYTES + 1]), Err(Error::Limit));
}
