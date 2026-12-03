//! Only catalog calls enter the author; inference and real authentication stay in WeCode.
use reqwest::{Client, StatusCode, Url, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, time::Duration};

const MAX_MODELS: usize = 128;
const MAX_BODY: usize = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    provider_id: String,
    connection: Connection,
    discovered_models: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connection {
    base_url: String,
    protocol: Protocol,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum Protocol {
    OpenaiChat,
    OpenaiResponses,
    AnthropicMessages,
    GeminiNative,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Catalog {
    Ready { models: Vec<Model> },
    AuthorizationRequired,
    Unavailable,
}

#[derive(Serialize)]
pub struct Model {
    id: String,
    context_window: Option<u32>,
    max_output_tokens: Option<u32>,
    stream: Option<bool>,
    image_input: Option<bool>,
    tools: Option<bool>,
}

pub fn client() -> Result<Client, reqwest::Error> {
    Client::builder()
        .no_proxy() // The approved literal loopback connection must remain local.
        .redirect(Policy::none())
        .timeout(Duration::from_secs(3))
        .user_agent(concat!("WeCode-Magpie/", env!("CARGO_PKG_VERSION")))
        .build()
}

enum Endpoint {
    Local(Url),
    Remote,
}

impl Connection {
    fn endpoint(&self) -> Option<Endpoint> {
        let base = &self.base_url;
        let url = Url::parse(base).ok()?;
        let rest = base.strip_prefix(url.scheme())?.strip_prefix("://")?;
        let (authority, raw_path) = rest.split_once('/').unwrap_or((rest, ""));
        if authority.is_empty()
            || base.chars().any(|c| c.is_control() || c.is_whitespace())
            || base.contains(['@', '?', '#', '\\'])
            || url.host_str().is_none()
        {
            return None;
        }
        if url.scheme() == "https" {
            // Remote catalogs belong to the host. Never send a local client identity or
            // read a secret to contact this address, even after a failed host lookup.
            return Some(Endpoint::Remote);
        }
        let host = url.host_str()?;
        if url.scheme() != "http" || !matches!(host, "127.0.0.1" | "[::1]") {
            return None;
        }
        let port = authority.strip_prefix(host)?;
        if !port.is_empty()
            && !port
                .strip_prefix(':')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        // Never replace an approved path prefix, decode a path, or follow a redirect.
        let documented_path = matches!(raw_path, "" | "v1" | "v1/")
            || self.protocol == Protocol::GeminiNative && matches!(raw_path, "v1beta" | "v1beta/");
        if !documented_path {
            return None;
        }
        Some(Endpoint::Local(url))
    }
}

fn valid_ids<'a>(ids: impl ExactSizeIterator<Item = &'a str>, protocol: Protocol) -> bool {
    let mut seen = HashSet::new();
    ids.len() <= MAX_MODELS
        && ids.into_iter().all(|id| {
            !id.is_empty()
                && id.len() <= 128
                && !id.chars().any(|c| c.is_control() || c.is_whitespace())
                && (protocol != Protocol::GeminiNative || {
                    let segment = id.strip_prefix("models/").unwrap_or(id);
                    segment
                        .as_bytes()
                        .first()
                        .is_some_and(u8::is_ascii_alphanumeric)
                        && segment
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
                })
                && seen.insert(id)
        })
}

fn has_next_header(r: &reqwest::Response) -> bool {
    r.headers().contains_key("content-range")
        || ["x-next-page", "x-next-cursor", "next-page-token"]
            .iter()
            .any(|h| {
                r.headers()
                    .get(*h)
                    .is_some_and(|v| !v.as_bytes().is_empty())
            })
        || r.headers().get_all("link").iter().any(|v| {
            v.to_str().map_or(true, |s| {
                s.to_ascii_lowercase().split(';').any(|p| {
                    p.trim_start().starts_with("rel=") && p.to_ascii_lowercase().contains("next")
                })
            })
        })
}

async fn get(client: &Client, base: &Url, path: &str) -> Result<Value, Catalog> {
    let mut url = base.clone();
    url.set_path(path);
    let mut res = client
        .get(url)
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|_| Catalog::Unavailable)?;
    match res.status() {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            return Err(Catalog::AuthorizationRequired);
        }
        StatusCode::OK if !has_next_header(&res) => {}
        _ => return Err(Catalog::Unavailable),
    }
    if res.content_length().is_some_and(|n| n > MAX_BODY as u64) {
        return Err(Catalog::Unavailable);
    }
    let mut body = Vec::new();
    while let Some(part) = res.chunk().await.map_err(|_| Catalog::Unavailable)? {
        if part.len() > MAX_BODY - body.len() {
            return Err(Catalog::Unavailable);
        }
        body.extend_from_slice(&part);
    }
    serde_json::from_slice(&body).map_err(|_| Catalog::Unavailable)
}

#[derive(Deserialize)]
struct Row {
    id: String,
    context_window: Option<u32>,
    max_output_tokens: Option<u32>,
    modalities: Option<Modalities>,
    tool_call: Option<bool>,
}
#[derive(Deserialize)]
struct Modalities {
    input: Option<Vec<String>>,
}

fn snapshot(
    body: Value,
    scope: Option<&[String]>,
    protocol: Protocol,
) -> Result<Vec<Model>, Catalog> {
    let reject = || Catalog::Unavailable;
    if body.get("object").and_then(Value::as_str) != Some("list")
        || body
            .get("has_more")
            .is_some_and(|v| v.as_bool() != Some(false))
        || ["next", "next_page", "next_cursor", "next_page_token"]
            .iter()
            .any(|k| {
                body.get(*k)
                    .is_some_and(|v| !(v.is_null() || v.as_str() == Some("")))
            })
    {
        return Err(reject());
    }
    let data = body
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(reject)?;
    let mut scope = scope.map(|ids| ids.iter().map(String::as_str).collect::<HashSet<_>>());
    let mut seen = HashSet::new();
    let mut out = vec![];
    for row in data {
        let id = row.get("id").and_then(Value::as_str).ok_or_else(reject)?;
        if !seen.insert(id) {
            return Err(reject());
        }
        // The local unrestricted catalog can only enrich, never widen, an
        // already credential-scoped directory returned by the host.
        if scope.as_mut().is_some_and(|s| !s.remove(id)) {
            continue;
        }
        let m: Row = serde_json::from_value(row.clone()).map_err(|_| reject())?;
        if out.len() == MAX_MODELS
            || !valid_ids(std::iter::once(id), protocol)
            || m.context_window.is_some_and(|n| n < 1024)
            || m.max_output_tokens == Some(0)
            || m.max_output_tokens
                .zip(m.context_window)
                .is_some_and(|(out, ctx)| out >= ctx)
            || (protocol != Protocol::OpenaiChat && m.max_output_tokens.is_none())
        {
            return Err(reject());
        }
        out.push(Model {
            id: m.id,
            context_window: m.context_window,
            max_output_tokens: m.max_output_tokens,
            // The gateway offers SSE, but does not advertise stream support per model.
            stream: None,
            image_input: m
                .modalities
                .and_then(|v| v.input)
                .filter(|v| !v.is_empty())
                .map(|v| v.iter().any(|m| m == "image")),
            tools: m.tool_call,
        });
    }
    if scope.is_some_and(|s| !s.is_empty()) {
        return Err(reject());
    }
    Ok(out)
}

pub async fn discover(request: Request, client: &Client) -> Result<Catalog, &'static str> {
    let protocol = request.connection.protocol;
    if request.provider_id.is_empty()
        || request.provider_id.len() > 48
        || !request
            .provider_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        || request
            .discovered_models
            .as_ref()
            .is_some_and(|ids| !valid_ids(ids.iter().map(String::as_str), protocol))
    {
        return Err("invalid provider identity or discovered model IDs");
    }
    let endpoint = request
        .connection
        .endpoint()
        .ok_or("invalid Magpie connection")?;
    match endpoint {
        Endpoint::Remote => {
            let Some(ids) = request.discovered_models else {
                // The host knows the remote credential. Missing evidence is not
                // proof of revocation and must not erase the last good snapshot.
                return Ok(Catalog::Unavailable);
            };
            if !ids.is_empty() && protocol != Protocol::OpenaiChat {
                // API 1 supplies only remote IDs. Never invent the explicit output budget
                // required by the other native adapters.
                return Ok(Catalog::Unavailable);
            }
            Ok(Catalog::Ready {
                models: ids
                    .into_iter()
                    .map(|id| Model {
                        id,
                        context_window: None,
                        max_output_tokens: None,
                        stream: None,
                        image_input: None,
                        tools: None,
                    })
                    .collect(),
            })
        }
        Endpoint::Local(base) => {
            let hello = match get(client, &base, "/api/hello").await {
                Ok(value) => value,
                Err(status) => return Ok(status),
            };
            if hello.get("name").and_then(Value::as_str) != Some("magpie") {
                return Ok(Catalog::Unavailable);
            }
            let value = match get(client, &base, "/v1/models").await {
                Ok(value) => value,
                Err(status) => return Ok(status),
            };
            Ok(
                match snapshot(value, request.discovered_models.as_deref(), protocol) {
                    Ok(models) => Catalog::Ready { models },
                    Err(status) => status,
                },
            )
        }
    }
}
