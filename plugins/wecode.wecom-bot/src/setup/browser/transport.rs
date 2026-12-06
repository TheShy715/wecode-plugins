//! The only bootstrap is an owner-only local file opened by the OS. Its ticket is spent
//! once in a POST body. No secret is in a URL, cookie, argv, Referer, or server log.
use super::{Input, Response as Reply, error};
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use std::{
    convert::Infallible,
    io::{self, Write},
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
    task::{JoinHandle, JoinSet},
};
use zeroize::Zeroizing;

fn nonce() -> io::Result<Zeroizing<String>> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| error("无法创建本机设置页。"))?;
    Ok(Zeroizing::new(
        bytes.iter().map(|b| format!("{b:02x}")).collect(),
    ))
}
#[cfg(not(feature = "fixture"))]
pub(super) fn open_browser(path: &Path) -> io::Result<()> {
    use std::process::{Command, Stdio};
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("/usr/bin/open");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = Command::new("xdg-open");
    #[cfg(windows)]
    let mut cmd = Command::new("explorer.exe");
    // Local HTML file only. The setup is independent of the active chat/browser session.
    if cmd
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?
        .success()
    {
        Ok(())
    } else {
        Err(error("无法打开本机浏览器。"))
    }
}
struct Local {
    addr: String,
    boot: Mutex<Option<(Zeroizing<String>, tempfile::NamedTempFile)>>,
    tab: Zeroizing<String>,
    input: mpsc::Sender<(Input, Reply)>,
    selected: bool,
}
pub(super) struct Page {
    stop: oneshot::Sender<()>,
    server: JoinHandle<()>,
}
impl Page {
    pub(super) async fn open(
        input: mpsc::Sender<(Input, Reply)>,
        selected: bool,
        open: impl FnOnce(&Path) -> io::Result<()>,
    ) -> io::Result<Self> {
        let socket = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = socket.local_addr()?.to_string();
        let boot = nonce()?;
        // Private cwd is the host's verified staging directory, removed even if the host stops the process.
        let mut file = tempfile::Builder::new()
            .prefix(".setup-")
            .suffix(".html")
            .tempfile_in(std::env::current_dir()?)?;
        writeln!(
            file,
            "<!doctype html><html lang=zh><meta charset=utf-8><meta name=referrer content=no-referrer><title>打开本机设置</title><form autocomplete=off method=post action='http://{addr}/open'><input type=hidden name=t value='{}'><button>打开本机设置</button></form><script>history.replaceState(null,'');document.forms[0].submit()</script></html>",
            boot.as_str()
        )?;
        file.flush()?;
        let path = file.path().to_path_buf();
        let shared = Arc::new(Local {
            addr,
            boot: Mutex::new(Some((boot, file))),
            tab: nonce()?,
            input,
            selected,
        });
        let (stop, mut quit) = oneshot::channel();
        let server = tokio::spawn(async move {
            let mut jobs = JoinSet::new();
            loop {
                tokio::select! {biased;
                    _=&mut quit=>break,
                    Some(_)=jobs.join_next(),if !jobs.is_empty()=>{},
                    Ok((s,_))=socket.accept()=>{
                        if jobs.len()>=8 {drop(s);continue;}
                        let state=shared.clone();jobs.spawn(async move{
                            let serve=service_fn(move |r|handle(r,state.clone()));
                            let _=tokio::time::timeout(Duration::from_secs(5),http1::Builder::new().keep_alive(false).max_buf_size(8192).serve_connection(TokioIo::new(s),serve)).await;
                        });
                    }
                }
            }
            drop(socket);
            // Finish delivering the final reply that caused shutdown.
            let _ = tokio::time::timeout(Duration::from_millis(500), async {
                while jobs.join_next().await.is_some() {}
            })
            .await;
        });
        open(&path)?;
        Ok(Self { stop, server })
    }
    pub(super) async fn close(self) {
        let _ = self.stop.send(());
        let _ = self.server.await;
    }
}
async fn handle(
    req: Request<Incoming>,
    local: Arc<Local>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let reply = |code: StatusCode, kind: &str, data: String| {
        Response::builder().status(code)
        .header("content-type",kind).header("cache-control","no-store").header("referrer-policy","no-referrer")
        .header("x-content-type-options","nosniff").header("content-security-policy",
            "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; img-src data:; frame-ancestors 'none'; form-action 'none'; base-uri 'none'")
        .body(Full::new(Bytes::from(data))).expect("fixed response headers")
    };
    let deny = || {
        reply(
            StatusCode::FORBIDDEN,
            "text/plain; charset=utf-8",
            "本机设置页已失效，请从 WeCode 重新打开。".into(),
        )
    };
    if req.method() != Method::POST
        || req.uri().query().is_some()
        || req.headers().get("host").and_then(|v| v.to_str().ok()) != Some(&local.addr)
    {
        return Ok(deny());
    }
    let open = req.uri().path() == "/open";
    if open {
        if !req.headers().get("origin").is_some_and(|v| v == "null")
            || !req
                .headers()
                .get("content-type")
                .is_some_and(|v| v == "application/x-www-form-urlencoded")
        {
            return Ok(deny());
        }
    } else if req.uri().path() != "/step"
        || req.headers().get("origin").and_then(|s| s.to_str().ok())
            != Some(&format!("http://{}", local.addr))
        || !req
            .headers()
            .get("content-type")
            .is_some_and(|v| v == "application/json")
        || !req
            .headers()
            .get("x-wecode-setup")
            .is_some_and(|v| bool::from(local.tab.as_bytes().ct_eq(v.as_bytes())))
    {
        return Ok(deny());
    }
    let Ok(b) = Limited::new(req.into_body(), 8192).collect().await else {
        return Ok(deny());
    };
    let raw = Zeroizing::new(b.to_bytes().to_vec());
    if open {
        let mut guard = local.boot.lock().expect("bootstrap lock");
        if !raw.strip_prefix(b"t=").is_some_and(|v| {
            guard
                .as_ref()
                .is_some_and(|(t, _)| bool::from(t.as_bytes().ct_eq(v)))
        }) {
            return Ok(deny());
        }
        guard.take();
        return Ok(reply(
            StatusCode::OK,
            "text/html; charset=utf-8",
            include_str!("private.html")
                .replace("__TOKEN__", local.tab.as_str())
                .replace(
                    "__SELECTED__",
                    if local.selected { "true" } else { "false" },
                ),
        ));
    }
    let Ok(op) = serde_json::from_slice::<Input>(&raw) else {
        return Ok(deny());
    };
    let (tx, rx) = oneshot::channel();
    if local.input.try_send((op, tx)).is_err() {
        return Ok(deny());
    }
    Ok(match rx.await {
        Ok(value) => reply(StatusCode::OK, "application/json", value.to_string()),
        Err(_) => deny(),
    })
}
