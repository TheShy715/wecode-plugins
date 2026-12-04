use super::{Attachment, Error, MAX_BYTES, MediaRef};
use crate::reply::MessageScope;
use aes::Aes256;
use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::NoPadding};
use reqwest::{Client, Response, StatusCode, redirect::Policy};
use std::{
    collections::BTreeSet,
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use url::{Host, Url};

const DEADLINE: Duration = Duration::from_secs(10);
const URL_AGE: Duration = Duration::from_secs(300);
const MAX_ENCRYPTED: usize = MAX_BYTES + 32;

pub(super) fn is_https_dns_url(url: &Url) -> bool {
    url.scheme() == "https"
        && matches!(url.host(), Some(Host::Domain(_)))
        && !url.authority().contains('@')
        && url.fragment().is_none()
        && url.port_or_known_default() == Some(443)
}

/// Exact trusted media origins provided by the local operator, not by a
/// callback or model. No CDN hostname is guessed from an example URL.
#[derive(Clone, Default)]
pub struct Origins(BTreeSet<String>);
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
        Ok(Self(allowed))
    }
    fn check(&self, url: &Url) -> Result<(), Error> {
        if is_https_dns_url(url) && self.0.contains(&url.origin().ascii_serialization()) {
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
        if self.scope != *scope {
            return Err(Error::Scope);
        }
        let remaining = URL_AGE
            .checked_sub(self.received.elapsed())
            .filter(|d| !d.is_zero())
            .ok_or(Error::Expired)?;
        origins.check(&self.url)?;
        let fetched = tokio::time::timeout(DEADLINE.min(remaining), async {
            let host = self.url.domain().ok_or(Error::Origin)?;
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, 443))
                .await
                .map_err(|_| Error::Download)?
                .take(33)
                .collect();
            if addrs.is_empty() || addrs.len() > 32 || !addrs.iter().all(|s| public_ip(s.ip())) {
                return Err(Error::Origin);
            }
            let client = Client::builder()
                .no_proxy()
                .https_only(true)
                .redirect(Policy::none())
                .timeout(DEADLINE)
                .resolve_to_addrs(host, &addrs)
                .build()
                .map_err(|_| Error::Download)?;
            let response = client
                .get(self.url.clone())
                .send()
                .await
                .map_err(|_| Error::Download)?;
            read_encrypted(response).await
        })
        .await
        .map_err(|_| Error::Download)??;
        // Image validation may inflate and CPU-bound decode a large PNG; never
        // stall the single-thread runtime's heartbeat, Stop or other replies.
        tokio::task::spawn_blocking(move || {
            let bytes = decrypt(fetched, &self.key)?;
            Attachment::from_host_bytes(&self.scope, self.kind, bytes)
        })
        .await
        .map_err(|_| Error::Invalid)?
    }
}
async fn read_encrypted(mut response: Response) -> Result<Vec<u8>, Error> {
    if response.status() != StatusCode::OK {
        return Err(Error::Download);
    }
    if response
        .content_length()
        .is_some_and(|n| n > MAX_ENCRYPTED as u64)
    {
        return Err(Error::Limit);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Download)? {
        if chunk.len() > MAX_ENCRYPTED - bytes.len() {
            return Err(Error::Limit);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
fn decrypt(mut bytes: Vec<u8>, key: &[u8; 32]) -> Result<Vec<u8>, Error> {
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
