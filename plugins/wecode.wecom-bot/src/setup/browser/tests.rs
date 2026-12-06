use super::*;
use reqwest::Client;
use tempfile::tempdir;

#[tokio::test]
async fn quit_or_expiry_cannot_commit_or_reuse_a_private_session() {
    for cancel in [false, true] {
        let (tx, rx) = mpsc::channel(4);
        let (_, result) = tokio::join!(
            async {
                if cancel {
                    let (done, ans) = oneshot::channel::<Value>();
                    tx.send((Input::Cancel, done)).await.unwrap();
                    assert_eq!(ans.await.unwrap()["phase"], "cancelled");
                }
            },
            drive(
                rx,
                None,
                |_| -> io::Result<()> { unreachable!() },
                |_, _, _| panic!("no owner proof"),
                Endpoint::official(),
                Duration::from_millis(10),
                |_| unreachable!()
            )
        );
        assert!(result.is_err());
        let (s, _) = oneshot::channel();
        assert!(tx.send((Input::Finish, s)).await.is_err());
    }
}

#[tokio::test]
async fn bootstrap_redeems_once_and_only_the_private_tab_can_read_state() {
    let (tx, mut rx) = mpsc::channel(4);
    let dir = tempdir().unwrap();
    let slab = dir.path().join("copy"); // solely this test's synthetic file, not logs or browser history
    let page = transport::Page::open(tx, false, |path| {
        std::fs::copy(path, &slab)?;
        Ok(())
    })
    .await
    .unwrap();
    let html = std::fs::read_to_string(&slab).unwrap();
    std::fs::remove_file(slab).unwrap();
    let url = html
        .split("action='")
        .nth(1)
        .unwrap()
        .split('\'')
        .next()
        .unwrap();
    let origin = url.strip_suffix("/open").unwrap();
    let token = html
        .split("name=t value='")
        .nth(1)
        .unwrap()
        .split('\'')
        .next()
        .unwrap();
    let client = Client::builder().no_proxy().build().unwrap();
    let redeem = || {
        client
            .post(url)
            .header("origin", "null")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(format!("t={token}"))
    };
    assert_eq!(client.get(url).send().await.unwrap().status(), 403);
    assert_eq!(
        client
            .post(url)
            .header("origin", "null")
            .header("content-type", "application/x-www-form-urlencoded")
            .body("t=wrong")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let window = redeem().send().await.unwrap();
    assert_eq!(window.status(), 200);
    assert_eq!(window.headers()["cache-control"], "no-store");
    let rendered = window.text().await.unwrap();
    assert!(!rendered.contains(token));
    assert_eq!(redeem().send().await.unwrap().status(), 403);
    let tab = rendered
        .split("let token='")
        .nth(1)
        .unwrap()
        .split('\'')
        .next()
        .unwrap();
    let step = |source: &str, key: &str| {
        client
            .post(format!("{origin}/step"))
            .header("origin", source)
            .header("x-wecode-setup", key)
            .json(&json!({"op":"state"}))
    };
    assert_eq!(step("null", tab).send().await.unwrap().status(), 403);
    assert_eq!(step(origin, "wrong").send().await.unwrap().status(), 403);
    let (read, _) = tokio::join!(step(origin, tab).send(), async {
        let (op, reply) = rx.recv().await.unwrap();
        assert!(matches!(op, Input::State));
        reply.send(json!({"phase":"choose"})).unwrap();
    });
    assert_eq!(
        read.unwrap().json::<Value>().await.unwrap(),
        json!({"phase":"choose"})
    );
    page.close().await;
    assert!(step(origin, tab).send().await.is_err());
}
