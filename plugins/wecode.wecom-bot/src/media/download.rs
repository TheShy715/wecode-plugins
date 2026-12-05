use super::{Attachment, Error, MAX_BYTES, MediaRef};
use crate::reply::MessageScope;
use aes::Aes256;
use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::NoPadding};
use reqwest::{Client, ClientBuilder, Response, StatusCode, redirect::Policy};
use std::{
    collections::BTreeSet,
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use url::Url;

const DEADLINE: Duration = Duration::from_secs(10);
const URL_AGE: Duration = Duration::from_secs(300);
const MAX_ENCRYPTED: usize = MAX_BYTES + 32;

pub(super) fn is_https_dns_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.domain().is_some_and(|domain| {
            domain.contains('.')
                && domain.len() <= 253
                && domain.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                })
        })
        && !url.authority().contains('@')
        && url.fragment().is_none()
        && url.port_or_known_default() == Some(443)
}

/// Exact trusted media origins provided by the local operator, not by a
/// callback or model. No CDN hostname is guessed from an example URL.
#[derive(Clone, Default)]
pub struct Origins {
    allowed: BTreeSet<String>,
    #[cfg(feature = "fixture")]
    fixture: Option<FixtureTls>,
}

#[cfg(feature = "fixture")]
#[derive(Clone)]
struct FixtureTls {
    peer: SocketAddr,
    ca: reqwest::Certificate,
}

impl Origins {
    pub fn approved(values: &[String]) -> Result<Self, Error> {
        if values.len() > 16 {
            return Err(Error::Limit);
        }
        let mut allowed = BTreeSet::new();
        for value in values {
            if value.len() > 512 || value.chars().any(char::is_control) {
                return Err(Error::Origin);
            }
            let u = Url::parse(value).map_err(|_| Error::Origin)?;
            if !is_https_dns_url(&u) || u.path() != "/" || u.query().is_some() {
                return Err(Error::Origin);
            }
            allowed.insert(u.origin().ascii_serialization());
        }
        Ok(Self {
            allowed,
            #[cfg(feature = "fixture")]
            fixture: None,
        })
    }

    /// Canonical ASCII HTTPS origins only, suitable for the private settings
    /// screen (never display a pasted URL, query, or visually ambiguous host).
    pub(crate) fn into_values(self) -> Vec<String> {
        self.allowed.into_iter().collect()
    }

    #[cfg(feature = "fixture")]
    pub const FIXTURE_ORIGIN: &str = "https://media.wecode.test";

    /// Connect only to the private harness via its ephemeral test CA. This
    /// transport is compiled out in the distribution candidate. TLS still
    /// verifies the exact URL hostname; no certificate bypass or DNS fallback.
    #[cfg(feature = "fixture")]
    pub fn with_fixture_tls(mut self, peer: SocketAddr, ca_pem: &str) -> Result<Self, Error> {
        if self.allowed.len() != 1
            || !self.allowed.contains(Self::FIXTURE_ORIGIN)
            || !peer.ip().is_loopback()
            || peer.port() == 0
            || ca_pem.is_empty()
            || ca_pem.len() > 16 * 1024
        {
            return Err(Error::Origin);
        }
        let mut cas =
            reqwest::Certificate::from_pem_bundle(ca_pem.as_bytes()).map_err(|_| Error::Origin)?;
        if cas.len() != 1 {
            return Err(Error::Origin);
        }
        let ca = cas.pop().ok_or(Error::Origin)?;
        self.fixture = Some(FixtureTls { peer, ca });
        Ok(self)
    }

    pub(crate) fn includes(&self, origin: &str) -> bool {
        self.allowed.contains(origin)
    }

    fn check(&self, url: &Url) -> Result<(), Error> {
        if is_https_dns_url(url) && self.allowed.contains(&url.origin().ascii_serialization()) {
            Ok(())
        } else {
            Err(Error::Origin)
        }
    }
}

// A public commercial CDN must not become a loopback/private endpoint via DNS.
// Bind the vetted addresses to this request; the client never resolves again.
fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            !matches!(a, 0 | 10 | 127 | 224..=255)
                && !(a == 100 && (64..128).contains(&b))
                && !(a == 169 && b == 254)
                && !(a == 172 && (16..32).contains(&b))
                && !(a == 192
                    && (b == 168 || (b == 0 && matches!(c, 0 | 2)) || (b == 88 && c == 99)))
                && !(a == 198 && (matches!(b, 18 | 19) || (b == 51 && c == 100)))
                && !(a == 203 && b == 0 && c == 113)
        }
        IpAddr::V6(v) => {
            let [a, b, ..] = v.segments();
            // Global unicast only; reject special-purpose, documentation,
            // 6to4 and transition blocks (including IPv4 mapped/NAT64).
            (0x2000..0x4000).contains(&a)
                && a != 0x2002
                && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
                && !(a == 0x3fff && b < 0x1000)
        }
    }
}

impl MediaRef {
    /// Fetch once within the SDK's five-minute URL lifetime, do not follow
    /// redirects/response_url, and validate/decrypt original ciphertext only.
    pub async fn fetch(self, scope: &MessageScope, origins: &Origins) -> Result<Attachment, Error> {
        let fetched = self.download(scope, origins, MAX_BYTES).await?;
        // Image validation may inflate and CPU-bound decode a large PNG; never
        // stall the single-thread runtime's heartbeat, Stop or other replies.
        tokio::task::spawn_blocking(move || {
            let bytes = decrypt(fetched, &self.key)?;
            Attachment::from_host_bytes(&self.scope, self.kind, bytes)
        })
        .await
        .map_err(|_| Error::Invalid)?
    }

    pub(super) async fn download(
        &self,
        scope: &MessageScope,
        origins: &Origins,
        clear_limit: usize,
    ) -> Result<Vec<u8>, Error> {
        self.download_with(scope, origins, clear_limit, async |url, wire_limit| {
            https_download(url, wire_limit, origins).await
        })
        .await
    }

    pub(super) async fn download_with(
        &self,
        scope: &MessageScope,
        origins: &Origins,
        clear_limit: usize,
        fetch: impl AsyncFnOnce(Url, usize) -> Result<Vec<u8>, Error>,
    ) -> Result<Vec<u8>, Error> {
        if self.scope != *scope {
            return Err(Error::Scope);
        }
        let remaining = URL_AGE
            .checked_sub(self.received.elapsed())
            .filter(|d| !d.is_zero())
            .ok_or(Error::Expired)?;
        origins.check(&self.url)?;
        let wire_limit = clear_limit + 32;
        let fetched =
            tokio::time::timeout(DEADLINE.min(remaining), fetch(self.url.clone(), wire_limit))
                .await
                .map_err(|_| Error::Download)??;
        if fetched.len() > wire_limit {
            return Err(Error::Limit);
        }
        Ok(fetched)
    }
}

async fn https_download(url: Url, wire_limit: usize, _origins: &Origins) -> Result<Vec<u8>, Error> {
    let host = url.domain().ok_or(Error::Origin)?;
    let builder = Client::builder()
        .no_proxy()
        .https_only(true)
        .redirect(Policy::none())
        .timeout(DEADLINE);
    #[cfg(feature = "fixture")]
    if let Some(fixture) = &_origins.fixture {
        if url.origin().ascii_serialization() != Origins::FIXTURE_ORIGIN {
            return Err(Error::Origin);
        }
        let builder = builder
            .tls_built_in_root_certs(false)
            .add_root_certificate(fixture.ca.clone())
            .resolve(host, fixture.peer);
        return request_encrypted(builder, url, wire_limit).await;
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, 443))
        .await
        .map_err(|_| Error::Download)?
        .take(33)
        .collect();
    if addrs.is_empty() || addrs.len() > 32 || !addrs.iter().all(|s| public_ip(s.ip())) {
        return Err(Error::Origin);
    }
    let builder = builder.resolve_to_addrs(host, &addrs);
    request_encrypted(builder, url, wire_limit).await
}

async fn request_encrypted(
    builder: ClientBuilder,
    url: Url,
    wire_limit: usize,
) -> Result<Vec<u8>, Error> {
    let client = builder.build().map_err(|_| Error::Download)?;
    let response = client.get(url).send().await.map_err(|_| Error::Download)?;
    read_encrypted(response, wire_limit).await
}

async fn read_encrypted(mut response: Response, wire_limit: usize) -> Result<Vec<u8>, Error> {
    if response.status() != StatusCode::OK {
        return Err(Error::Download);
    }
    if response
        .content_length()
        .is_some_and(|n| n > wire_limit as u64)
    {
        return Err(Error::Limit);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Download)? {
        if chunk.len() > wire_limit - bytes.len() {
            return Err(Error::Limit);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
pub(super) fn decrypt(mut bytes: Vec<u8>, key: &[u8; 32]) -> Result<Vec<u8>, Error> {
    // Official codec: AES-256-CBC, key[0..16] IV; PKCS#7 with **32**-byte
    // padding, unlike a generic PKCS#7 AES helper's 16-byte limit.
    if bytes.is_empty() || !bytes.len().is_multiple_of(32) || bytes.len() > MAX_ENCRYPTED {
        return Err(Error::Decrypt);
    }
    cbc::Decryptor::<Aes256>::new_from_slices(key, &key[..16])
        .map_err(|_| Error::Decrypt)?
        .decrypt_padded_mut::<NoPadding>(&mut bytes)
        .map_err(|_| Error::Decrypt)?;
    let padding = *bytes.last().ok_or(Error::Decrypt)? as usize;
    if !(1..=32).contains(&padding)
        || padding > bytes.len()
        || !bytes[bytes.len() - padding..]
            .iter()
            .all(|b| *b as usize == padding)
    {
        return Err(Error::Decrypt);
    }
    bytes.truncate(bytes.len() - padding);
    Ok(bytes)
}

#[cfg(test)]
mod tests;
