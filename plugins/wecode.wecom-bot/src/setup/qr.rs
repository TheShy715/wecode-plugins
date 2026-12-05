//! Wire shape from WeCom's public wecom-cli 078e7e10, auth/qrcode.rs.
//! Session codes and result bodies are deliberately never included in errors.

use super::error;
use reqwest::{Client, Url};
use serde::Deserialize;
use std::{io, time::Duration};
use zeroize::Zeroizing;

const AUTH_ORIGIN: &str = "https://work.weixin.qq.com/";
const BODY_LIMIT: usize = 16 * 1024;

#[derive(Deserialize)]
struct Response<T> {
    data: Option<T>,
}

#[derive(Deserialize)]
struct Session {
    scode: String,
    auth_url: String,
}

#[derive(Deserialize)]
struct ResultData {
    status: Option<String>,
    bot_info: Option<BotInfo>,
}

#[derive(Deserialize)]
struct BotInfo {
    botid: String,
    secret: Zeroizing<String>,
}

fn auth_url(raw: &str) -> io::Result<Url> {
    let url = Url::parse(raw).map_err(|_| error("企微授权链接格式异常。"))?;
    if url.scheme() != "https"
        || url.host_str() != Some("work.weixin.qq.com")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || raw.len() > 2048
    {
        return Err(error("企微授权链接来源异常。"));
    }
    Ok(url)
}

fn platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "1"
    } else if cfg!(target_os = "windows") {
        "2"
    } else if cfg!(target_os = "linux") {
        "3"
    } else {
        "0"
    }
}

async fn read<T: serde::de::DeserializeOwned>(client: &Client, url: Url) -> io::Result<T> {
    let mut res = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| error("无法访问企微扫码服务，可重试或选择手填。"))?;
    let mut body = Zeroizing::new(Vec::new());
    while let Some(bytes) = res.chunk().await.map_err(|_| error("读取企微响应失败。"))? {
        if bytes.len() > BODY_LIMIT - body.len() {
            return Err(error("企微响应超出限制。"));
        }
        body.extend_from_slice(&bytes);
    }
    serde_json::from_slice(&body).map_err(|_| error("企微扫码服务响应格式异常。"))
}

fn poll_url(origin: &Url, scode: &str) -> io::Result<Url> {
    if scode.is_empty() || scode.len() > 512 || scode.chars().any(char::is_control) {
        return Err(error("企微扫码会话格式异常。"));
    }
    let mut url = origin.join("ai/qc/query_result").expect("fixed route");
    url.query_pairs_mut().append_pair("scode", scode);
    Ok(url)
}

async fn fetch(
    client: &Client,
    origin: &Url,
    interval: Duration,
    display: impl FnOnce(&Url) -> io::Result<()>,
) -> io::Result<(String, Zeroizing<String>)> {
    let mut create = origin.join("ai/qc/generate").expect("fixed route");
    create
        .query_pairs_mut()
        .append_pair("source", "wecom_cli_external")
        .append_pair("plat", platform());
    let session = read::<Response<Session>>(client, create)
        .await?
        .data
        .ok_or_else(|| error("企微未签发扫码会话，可重试或选择手填。"))?;
    let poll = poll_url(origin, &session.scode)?;
    display(&auth_url(&session.auth_url)?)?;
    loop {
        let response = read::<Response<ResultData>>(client, poll.clone()).await?;
        match response.data {
            Some(data) if data.status.as_deref() == Some("success") => {
                let info = data
                    .bot_info
                    .ok_or_else(|| error("扫码已确认，但企微未返回机器人凭据。"))?;
                return Ok((info.botid, info.secret));
            }
            Some(data)
                if matches!(
                    data.status.as_deref(),
                    Some("expired" | "cancel" | "canceled" | "cancelled")
                ) =>
            {
                return Err(error("企微扫码已过期或取消，请重新设置。"));
            }
            _ => tokio::time::sleep(interval).await,
        }
    }
}

fn client() -> io::Result<Client> {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| error("无法初始化企微扫码连接。"))
}

pub(super) fn write_png(
    qr: &qrcode::QrCode,
    output: impl io::Write,
) -> Result<(), png::EncodingError> {
    const QUIET: usize = 4;
    const SCALE: usize = 8;
    let modules = qr.width();
    let side = (modules + 2 * QUIET) * SCALE;
    let mut pixels = vec![255; side * side];
    for y in 0..modules {
        for x in 0..modules {
            if qr[(x, y)] == qrcode::Color::Dark {
                let start = (x + QUIET) * SCALE;
                for row in (y + QUIET) * SCALE..(y + QUIET + 1) * SCALE {
                    pixels[row * side + start..row * side + start + SCALE].fill(0);
                }
            }
        }
    }
    let mut encoder = png::Encoder::new(output, side as u32, side as u32);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.write_header()?.write_image_data(&pixels)
}

fn private_png(qr: &qrcode::QrCode) -> Option<tempfile::NamedTempFile> {
    let mut file = tempfile::Builder::new()
        .prefix("wecode-wecom-qr-")
        .suffix(".png")
        .tempfile()
        .ok()?;
    write_png(qr, file.as_file_mut()).ok()?;
    Some(file)
}

#[cfg(target_os = "macos")]
fn open_preview(file: &tempfile::NamedTempFile) -> bool {
    // Do not send the authorization URL to a browser, command line or log.
    std::process::Command::new("/usr/bin/open")
        .args(["-a", "Preview", "--"])
        .arg(file.path())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn show_qr(url: &Url) -> io::Result<Option<tempfile::NamedTempFile>> {
    use qrcode::render::unicode::Dense1x2;
    let qr = qrcode::QrCode::new(url.as_str()).map_err(|_| error("无法生成二维码。"))?;
    let file = private_png(&qr);
    #[cfg(target_os = "macos")]
    let opened =
        io::IsTerminal::is_terminal(&io::stderr()) && file.as_ref().is_some_and(open_preview);
    #[cfg(not(target_os = "macos"))]
    let opened = false;
    if opened {
        eprintln!("二维码已在「预览」中打开，请在手机企业微信中扫一扫。");
    } else {
        eprintln!("请在手机企业微信中扫一扫，创建或绑定机器人：");
        for line in qr.render::<Dense1x2>().build().lines() {
            eprintln!("\x1b[30;107m{line}\x1b[0m");
        }
    }
    if let Some(file) = file.as_ref() {
        eprintln!("二维码图片：{}", file.path().display());
        eprintln!(
            "远端终端可在本机另开终端，通过 scp 下载此图片；不要分享。请保持当前窗口打开，Ctrl+C 取消。"
        );
    }
    Ok(file)
}

pub(super) async fn acquire() -> io::Result<(String, Zeroizing<String>)> {
    let mut picture = None;
    acquire_display(|url| {
        picture = show_qr(url)?;
        Ok(())
    })
    .await
}

#[cfg(feature = "fixture")]
pub(super) async fn acquire_fixture(
    origin: Url,
    display: impl FnOnce(&Url) -> io::Result<()>,
) -> io::Result<(String, Zeroizing<String>)> {
    fetch(&client()?, &origin, Duration::from_millis(100), display).await
}

pub(super) async fn acquire_display(
    display: impl FnOnce(&Url) -> io::Result<()>,
) -> io::Result<(String, Zeroizing<String>)> {
    let client = client()?;
    let origin = Url::parse(AUTH_ORIGIN).expect("fixed origin");
    let result = fetch(&client, &origin, Duration::from_secs(3), display);
    tokio::time::timeout(Duration::from_secs(300), result)
        .await
        .map_err(|_| error("等待扫码超时，请重新设置或选择手填。"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    #[test]
    fn preview_png_preserves_square_modules_and_four_module_border() {
        let qr = qrcode::QrCode::new("https://work.weixin.qq.com/ai/qc/fixture").unwrap();
        let mut png = Vec::new();
        write_png(&qr, &mut png).unwrap();
        let picture = image::load_from_memory(&png).unwrap().into_luma8();
        let side = (qr.width() + 8) * 8;
        assert_eq!(picture.dimensions(), (side as u32, side as u32));
        for (x, y, pixel) in picture.enumerate_pixels() {
            let (x, y) = (x as usize / 8, y as usize / 8);
            let dark = (4..4 + qr.width()).contains(&x)
                && (4..4 + qr.width()).contains(&y)
                && qr[(x - 4, y - 4)] == qrcode::Color::Dark;
            assert_eq!(pixel.0, [if dark { 0 } else { 255 }]);
        }
    }

    #[test]
    fn copyable_png_is_private_and_removed_when_the_wait_ends() {
        let qr = qrcode::QrCode::new("https://work.weixin.qq.com/ai/qc/fixture").unwrap();
        let file = private_png(&qr).unwrap();
        let path = file.path().to_owned();
        assert_eq!(path.extension().unwrap(), "png");
        assert!(image::load_from_memory(&std::fs::read(&path).unwrap()).is_ok());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                file.as_file().metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        drop(file);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn generated_qr_polls_and_returns_credentials_without_claiming_an_owner() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = Url::parse(&format!("http://{}/", server.local_addr().unwrap())).unwrap();
        let peer = tokio::spawn(async move {
            for (path, response) in [
                (
                    "/ai/qc/generate?source=wecom_cli_external&plat=",
                    r#"{"data":{"scode":"a&b","auth_url":"https://work.weixin.qq.com/wework_admin/fixture"}}"#,
                ),
                (
                    "/ai/qc/query_result?scode=a%26b ",
                    r#"{"data":{"status":"waiting"}}"#,
                ),
                (
                    "/ai/qc/query_result?scode=a%26b ",
                    r#"{"data":{"status":"success","bot_info":{"botid":"fixture.bot","secret":"fixture-secret"}}}"#,
                ),
            ] {
                let (mut socket, _) = server.accept().await.unwrap();
                let mut req = Vec::new();
                while !req.ends_with(b"\r\n\r\n") {
                    req.push(socket.read_u8().await.unwrap());
                }
                assert!(
                    String::from_utf8(req)
                        .unwrap()
                        .starts_with(&format!("GET {path}"))
                );
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",response.len()).as_bytes()).await.unwrap();
            }
        });
        let client = client().unwrap();
        let result = fetch(&client, &origin, Duration::from_millis(1), |url| {
            assert_eq!(url.path(), "/wework_admin/fixture");
            Ok(())
        });
        let (id, secret) = tokio::time::timeout(Duration::from_secs(2), result)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(id, "fixture.bot");
        assert_eq!(&**secret, "fixture-secret");
        peer.await.unwrap();
    }

    #[test]
    fn refuses_non_wecom_or_ambiguous_qr_links() {
        for bad in [
            "http://work.weixin.qq.com/",
            "https://work.weixin.qq.com.attacker.invalid/",
            "https://someone@work.weixin.qq.com/",
            "https://work.weixin.qq.com:8443/",
        ] {
            assert!(auth_url(bad).is_err());
        }
        assert!(auth_url("https://work.weixin.qq.com/ai/login").is_ok());
        assert!(poll_url(&Url::parse(AUTH_ORIGIN).unwrap(), "").is_err());
    }
}
