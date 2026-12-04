use super::*;
use crate::{
    media::{Attachment, Kind},
    reply::MessageScope,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
const TEXT: &str = "首轮\n附件\t核对✅\n";
const ENCRYPTED: &str = "zBwfuXorUSKQZ5eGoZWK80+xYEUlqehmtEhDzuTbHW4=";
fn body() -> Value {
    json!({"aibotid":"bot","chattype":"single","from":{"userid":"u"},"msgid":"e","msgtype":"file",
        "file":{"url":"https://cdn.test/object?ticket=sensitive","aeskey":KEY, "filename":"../../elsewhere"}})
}
fn scope(b: &Value) -> MessageScope {
    MessageScope::from_callback("bot", b, 1).unwrap()
}

#[test]
fn extracts_only_typed_message_fields_not_user_urls_or_quoted_media() {
    let mut b = body();
    let src = scope(&b);
    let encoded = b["file"].clone();
    b["msgtype"] = "text".into();
    b["text"] = json!({"content":"https://cdn.test/user-text"});
    b["quote"] = json!({"msgtype":"file","file":encoded});
    b["response_url"] = b["file"]["url"].clone();
    assert!(
        MediaRef::from_message(&src, &b, Instant::now())
            .unwrap()
            .is_empty()
    );
    b["msgtype"] = "mixed".into();
    b["mixed"] = json!({"msg_item":[{"msgtype":"text","text":{"content":"https://elsewhere.test/ignored"}},{"msgtype":"image","image":encoded}]});
    let mut refs = MediaRef::from_message(&src, &b, Instant::now()).unwrap();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs.pop().unwrap().kind, Kind::Image);
    b["mixed"]["msg_item"] = Value::Array(vec![json!({"msgtype":"image","image":encoded}); 5]);
    assert!(matches!(
        MediaRef::from_message(&src, &b, Instant::now()),
        Err(Error::Limit)
    ));
    b["from"]["userid"] = "other".into();
    assert!(matches!(
        MediaRef::from_message(&src, &b, Instant::now()),
        Err(Error::Scope)
    ));
}
#[test]
fn dm_uses_authenticated_sender_never_incidental_group_or_wrong_subscription() {
    let mut b = body();
    b["chatid"] = "wrong-room".into();
    assert_eq!(
        MessageScope::from_callback("bot", &b, 1).unwrap().chat(),
        "u"
    );
    b["chatid"] = Value::Null;
    assert!(MessageScope::from_callback("unrelated-bot", &b, 1).is_err());
    assert!(MessageScope::from_callback("bot", &b, 0).is_err());
}

#[test]
fn encrypted_vectors_from_independent_openssl_and_invalid_pad() {
    let key: [u8; 32] = std::array::from_fn(|i| i as u8);
    assert_eq!(
        decrypt(STANDARD.decode(ENCRYPTED).unwrap(), &key).unwrap(),
        TEXT.as_bytes()
    );
    let full =
        "4j/AuRx71kQlxVlzbpsMWOQz81ZEvcogSSfMzsheSTsxpcB6k5O9xXTZh4Jyb7G6UMkcaqTgFg4CE6Xh5SfDOg==";
    assert_eq!(
        decrypt(STANDARD.decode(full).unwrap(), &key).unwrap(),
        b"0123456789abcdef0123456789abcdef"
    );
    let bad = "G4euVK+D+lczPeHwjUzEda9b2gYbgWvkL+bEMdrAGG8=";
    assert_eq!(
        decrypt(STANDARD.decode(bad).unwrap(), &key),
        Err(Error::Decrypt)
    );
    assert_eq!(decrypt(vec![0; 16], &key), Err(Error::Decrypt));
}
#[test]
fn unapproved_scheme_redirect_destination_credentials_and_nonpublic_addresses_denied() {
    let allowed = Origins::approved(&["https://cdn.test".into()]).unwrap();
    for u in [
        "http://cdn.test",
        "https://cdn.test/selected-path",
        "https://cdn.test:8443",
        "https://127.0.0.1",
        "https://localhost",
        "https://*.cdn.test",
        "https://user@cdn.test",
        "https://@cdn.test/#x",
        "https://cdn.test?query=x",
    ] {
        assert!(
            matches!(Origins::approved(&[u.into()]), Err(Error::Origin)),
            "{u}"
        );
    }
    for u in [
        "https://cdn.test.evil.test/x",
        "http://cdn.test/x",
        "https://user@cdn.test/x",
        "https://cdn.test/x#fragment",
    ] {
        assert_eq!(allowed.check(&Url::parse(u).unwrap()), Err(Error::Origin));
    }
    assert!(
        allowed
            .check(&Url::parse("https://cdn.test/x?ticket=secret").unwrap())
            .is_ok()
    );
    for ip in [
        "127.0.0.1",
        "10.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "::1",
        "::ffff:127.0.0.1",
        "fe80::1",
        "2002:7f00:1::",
        "64:ff9b::7f00:1",
    ] {
        assert!(!public_ip(ip.parse().unwrap()), "{ip}");
    }
    assert!(public_ip("8.8.8.8".parse().unwrap()));
    assert!(public_ip("2606:4700::1111".parse().unwrap()));
}
#[tokio::test]
async fn stale_denied_wrong_event_or_generation_fails_before_any_network() {
    let b = body();
    let s = scope(&b);
    let get = |when| MediaRef::from_message(&s, &b, when).unwrap().pop().unwrap();
    let denied = Origins::default();
    assert!(matches!(
        get(Instant::now() - URL_AGE).fetch(&s, &denied).await,
        Err(Error::Expired)
    ));
    let mut other = b.clone();
    other["msgid"] = "different".into();
    assert!(matches!(
        get(Instant::now()).fetch(&scope(&other), &denied).await,
        Err(Error::Scope)
    ));
    let old = MessageScope::from_callback("bot", &b, 2).unwrap();
    assert!(matches!(
        get(Instant::now()).fetch(&old, &denied).await,
        Err(Error::Scope)
    ));
    let refused = get(Instant::now()).fetch(&s, &denied).await.err().unwrap();
    assert_eq!(refused, Error::Origin);
    assert!(!refused.to_string().contains("ticket"));
    let mut no_key = b.clone();
    no_key["file"]["aeskey"] = Value::Null;
    assert!(matches!(
        MediaRef::from_message(&s, &no_key, Instant::now()),
        Err(Error::Decrypt)
    ));
}

// Loopback response tests exercise the actual HTTP body reader, including a
// missing Content-Length and interrupted transfer; production still requires
// an approved HTTPS DNS origin and TLS validation.
async fn local_response(status: &str, headers: &str, bytes: Vec<u8>) -> reqwest::Response {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let head = format!("HTTP/1.1 {status}\r\n{headers}Connection: close\r\n\r\n");
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        let mut req = [0; 1024];
        let _ = s.read(&mut req).await;
        s.write_all(head.as_bytes()).await.unwrap();
        let _ = s.write_all(&bytes).await;
    });
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .get(format!("http://{addr}"))
        .send()
        .await
        .unwrap()
}
#[tokio::test]
async fn network_body_empty_redirect_length_overrun_disconnect_and_success() {
    let payload = STANDARD.decode(ENCRYPTED).unwrap();
    let got = read_encrypted(
        local_response("200 OK", "", payload.clone()).await,
        MAX_ENCRYPTED,
    )
    .await
    .unwrap();
    assert_eq!(got, payload);
    assert_eq!(
        read_encrypted(
            local_response(
                "302 Found",
                "Location: https://unapproved.test/next\r\n",
                vec![]
            )
            .await,
            MAX_ENCRYPTED,
        )
        .await,
        Err(Error::Download)
    );
    assert_eq!(
        read_encrypted(
            local_response("200 OK", "Content-Length: 99999999\r\n", vec![]).await,
            MAX_ENCRYPTED,
        )
        .await,
        Err(Error::Limit)
    );
    assert_eq!(
        read_encrypted(
            local_response("200 OK", "Content-Length: 100\r\n", vec![1; 16]).await,
            MAX_ENCRYPTED,
        )
        .await,
        Err(Error::Download)
    );
    assert_eq!(
        read_encrypted(
            local_response("200 OK", "", vec![0; MAX_ENCRYPTED + 1]).await,
            MAX_ENCRYPTED,
        )
        .await,
        Err(Error::Limit)
    );
}

#[tokio::test]
async fn png_transport_uses_smaller_ciphertext_bound_for_both_body_shapes() {
    let limit = 512 * 1024 + 32;
    let at_limit = local_response("200 OK", "", vec![1; limit]).await;
    assert_eq!(read_encrypted(at_limit, limit).await.unwrap().len(), limit);
    let streaming = local_response("200 OK", "", vec![1; limit + 1]).await;
    assert_eq!(read_encrypted(streaming, limit).await, Err(Error::Limit));
    let headers = format!("Content-Length: {}\r\n", limit + 1);
    let advertised = local_response("200 OK", &headers, vec![]).await;
    assert_eq!(read_encrypted(advertised, limit).await, Err(Error::Limit));
}
#[cfg(unix)]
#[test]
fn scoped_private_staging_ignores_supplied_filename_is_exact_and_removed() {
    use std::os::unix::fs::PermissionsExt;
    let b = body();
    let s = scope(&b);
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let state = crate::config::StateDir::open(dir.path()).unwrap();
    let original = Attachment::from_host_bytes(&s, Kind::File, TEXT.as_bytes().to_vec()).unwrap();
    let stage = original.stage(&s, &state).unwrap();
    let path = stage.path_for(&s).unwrap().to_path_buf();
    assert_eq!(path.parent(), Some(state.path()));
    assert!(
        path.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("attachment-")
    );
    assert_eq!(std::fs::read(&path).unwrap(), TEXT.as_bytes());
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
    let mut b2 = b.clone();
    b2["chattype"] = "group".into();
    b2["chatid"] = "u".into();
    let wrong = scope(&b2);
    assert!(matches!(original.stage(&wrong, &state), Err(Error::Scope)));
    assert!(matches!(stage.path_for(&wrong), Err(Error::Scope)));
    drop(stage);
    assert!(!path.exists());
}
