//! Private enrollment belongs to the selected author and its local operator.
//! Neither WeCode's Web server nor a model handles bot credentials or QR responses.
mod transport;
use super::{error, pair_display, qr};
use crate::{
    config::{Settings, StateDir},
    wire::Endpoint,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    future::{Future, pending},
    io,
    pin::Pin,
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::{Instant, sleep_until},
};
use zeroize::Zeroizing;

type Pair = (String, Zeroizing<String>, String);
type Response = oneshot::Sender<Value>;
type Scan = Pin<Box<dyn Future<Output = io::Result<(String, Zeroizing<String>)>>>>;
type Operation<'a> = Pin<Box<dyn Future<Output = io::Result<Pair>> + 'a>>;

/// The owner is checked here, never put into a page response.
#[derive(Clone, Copy)]
pub(crate) struct Selected<'a> {
    pub(crate) label: &'a str,
    pub(crate) owner: &'a str,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Input {
    State,
    Scan,
    Manual {
        id: String,
        secret: Zeroizing<String>,
    },
    Finish,
    Cancel,
}

pub(crate) async fn enroll<Reservation: Send + 'static>(
    _state: &StateDir,
    selected: Option<Selected<'_>>,
    check: impl Fn(&str) -> io::Result<Reservation>,
    save: impl FnOnce(String, Zeroizing<String>, String) -> io::Result<()>,
) -> io::Result<()> {
    #[cfg(feature = "fixture")]
    let (peer, scan_origin) = {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Peers {
            qr: std::net::SocketAddr,
            bot: std::net::SocketAddr,
        }
        let p = _state
            .read::<Peers>("fixture-browser.json")?
            .ok_or_else(|| error("fixture endpoints absent"))?;
        if !p.qr.ip().is_loopback() || p.qr.port() == 0 {
            return Err(error("fixture loopback required"));
        }
        (
            Endpoint::loopback(p.bot).map_err(error)?,
            reqwest::Url::parse(&format!("http://{}/", p.qr))
                .map_err(|_| error("fixture loopback required"))?,
        )
    };
    #[cfg(not(feature = "fixture"))]
    let peer = Endpoint::official();
    let (input, rx) = mpsc::channel(8);
    #[cfg(not(feature = "fixture"))]
    let page = transport::Page::open(input, selected.is_some(), transport::open_browser).await?;
    // The installed fixture uses an isolated Chromium; the harness opens the exact same
    // private bootstrap file. Never launch a personal browser or a commercial connection.
    #[cfg(feature = "fixture")]
    let page = transport::Page::open(input, selected.is_some(), |_| Ok(())).await?;
    let result = drive(
        rx,
        selected,
        check,
        save,
        peer,
        Duration::from_secs(8 * 60),
        |publish| {
            let display = move |url: &reqwest::Url| {
                let code =
                    qrcode::QrCode::new(url.as_str()).map_err(|_| error("无法生成二维码。"))?;
                let mut png = Vec::new();
                qr::write_png(&code, &mut png).map_err(|_| error("无法生成二维码。"))?;
                publish.send_replace(json!({"phase":"scan","image":STANDARD.encode(png)}));
                Ok(())
            };
            #[cfg(not(feature = "fixture"))]
            let job = qr::acquire_display(display);
            #[cfg(feature = "fixture")]
            let job = qr::acquire_fixture(scan_origin.clone(), display);
            Box::pin(job)
        },
    )
    .await;
    page.close().await;
    result
}

// Only the still-open private tab commits after the verified owner proof. A late upstream
// answer, background poll or closing tab alone can never install a connection.
async fn drive<Reservation: Send + 'static>(
    mut input: mpsc::Receiver<(Input, Response)>,
    selected: Option<Selected<'_>>,
    check: impl Fn(&str) -> io::Result<Reservation>,
    save: impl FnOnce(String, Zeroizing<String>, String) -> io::Result<()>,
    endpoint: Endpoint,
    lifetime: Duration,
    scan: impl Fn(watch::Sender<Value>) -> Scan,
) -> io::Result<()> {
    let (progress, _) = watch::channel(json!({"phase":"choose"}));
    let mut job: Option<Operation<'_>> = None;
    let mut paired = None;
    let deadline = Instant::now() + lifetime;
    loop {
        tokio::select! {biased;
            _=sleep_until(deadline)=>return Err(error("设置已过期。")),
            request=input.recv()=>{
                let Some((op,response))=request else{return Err(error("设置已关闭。"));};
                match op {
                    Input::State=>{
                        let mut view = progress.borrow().clone();
                        if let Some(row)=selected { view["selectedConnection"]=json!(row.label); }
                        let _=response.send(view);
                    }
                    Input::Cancel=>{let _=response.send(json!({"phase":"cancelled"}));return Err(error("已取消设置。"));}
                    Input::Finish if paired.is_some()=>{
                        let (id,secret,owner)=paired.take().unwrap();
                        let result=save(id,secret,owner);
                        let phase=if result.is_ok(){"done"}else{"failed"};
                        let _=response.send(json!({"phase":phase}));
                        return result;
                    }
                    Input::Scan|Input::Manual{..} if job.is_none()&&paired.is_none()=>{
                        let p=progress.clone();
                        let ep=endpoint.clone();let check=&check;let scan=&scan;
                        job=Some(Box::pin(async move{
                            let (id,secret)=if let Input::Manual{id,secret}=op{ (id,secret) }else{scan(p.clone()).await?};
                            if !Settings::valid_id(&id)||!crate::bridge::valid_id(&id)||!Settings::valid_secret(&secret){return Err(error("凭据格式无效。"));}
                            let reservation = check(&id)?;
                            let owner=pair_display(ep,&id,&secret,reservation,|code| {p.send_replace(json!({"phase":"pair","code":code}));}).await?;
                            if selected.is_some_and(|row| row.owner != owner.as_str()) {
                                return Err(error("必须由原授权本人确认。旧设置不变。"));
                            }
                            Ok((id,secret,owner))
                        }));
                        progress.send_replace(json!({"phase":"waiting"}));
                        let _=response.send(progress.borrow().clone());
                    }
                    _=>{let _=response.send(progress.borrow().clone());}
                }
            }
            result=async { match job.as_mut(){Some(f)=>f.await,None=>pending().await} }=>{
                job=None;
                match result {
                    Ok(value)=>{paired=Some(value);progress.send_replace(json!({"phase":"ready"}));}
                    Err(_)=>{progress.send_replace(json!({"phase":"retry"}));}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
