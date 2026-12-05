//! Media belongs to one authenticated event; never treat chat text, quote
//! content, filenames, or an LLM-generated path as authority to fetch/send.
use crate::{config::StateDir, reply::MessageScope, wire::SendError};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use image::{ImageFormat, ImageReader, Limits};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fmt,
    io::{Cursor, Write},
    path::Path,
    time::Instant,
};
use tempfile::{Builder, NamedTempFile};
use url::Url;
use zeroize::Zeroizing;

mod download;
mod input;
mod upload;
pub use download::Origins;
pub use input::{IncomingPng, PngInput, PngParts};
pub use upload::Delivery;

/// Local admission limits (smaller than the upstream upload ceiling).
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_ITEMS: usize = 4;
const MAX_PIXELS: u64 = 12_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Invalid,
    Scope,
    Unsupported,
    Limit,
    Expired,
    Origin,
    Download,
    Decrypt,
    Storage,
    Wire(SendError),
    InvalidAck,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never propagate upstream URL (often signed), HTTP bodies, secret,
        // local path, or original filenames.
        f.write_str(match self {
            Self::Invalid => "invalid attachment",
            Self::Scope => "attachment belongs to another event",
            Self::Unsupported => "attachment format is not supported",
            Self::Limit => "attachment exceeds local limits",
            Self::Expired => "original download window expired",
            Self::Origin => "attachment download origin is not approved",
            Self::Download => "attachment download failed",
            Self::Decrypt => "attachment could not be decrypted",
            Self::Storage => "private attachment staging failed",
            Self::Wire(e) => return e.fmt(f),
            Self::InvalidAck => "upload result unconfirmed; do not retry automatically",
        })
    }
}
impl std::error::Error for Error {}
impl From<SendError> for Error {
    fn from(value: SendError) -> Self {
        Self::Wire(value)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Image,
    File,
}
impl Kind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::File => "file",
        }
    }
}

/// Volatile, nonserializable encrypted download locator. Neither key nor URL
/// is ever part of the public message presented to the agent.
pub struct MediaRef {
    scope: MessageScope,
    kind: Kind,
    url: Url,
    key: Zeroizing<[u8; 32]>,
    received: Instant,
}
impl MediaRef {
    pub(crate) fn origin(&self) -> String {
        self.url.origin().ascii_serialization()
    }

    /// File input for the ordinary conversation. The existing type check and
    /// decryptor preserve the original bytes, and the download has a tighter cap.
    pub(crate) async fn fetch_text(
        self,
        scope: &MessageScope,
        origins: &Origins,
    ) -> Result<Attachment, Error> {
        const MAX_TEXT: usize = 64 * 1024;
        if self.kind != Kind::File {
            return Err(Error::Unsupported);
        }
        let fetched = self.download(scope, origins, MAX_TEXT).await?;
        let bytes = download::decrypt(fetched, &self.key)?;
        if bytes.len() > MAX_TEXT {
            return Err(Error::Limit);
        }
        Attachment::from_host_bytes(scope, Kind::File, bytes)
    }
    /// Only call on the original body of an authenticated, ACL-admitted
    /// aibot_msg_callback. Ignore URL-shaped text, quote, and response_url.
    pub fn from_message(
        scope: &MessageScope,
        body: &Value,
        received: Instant,
    ) -> Result<Vec<Self>, Error> {
        check_message_scope(scope, body)?;
        let mut refs = Vec::new();
        match body["msgtype"].as_str() {
            Some("image") => refs.push(Self::parse(scope, Kind::Image, &body["image"], received)?),
            Some("file") => refs.push(Self::parse(scope, Kind::File, &body["file"], received)?),
            Some("text") => {}
            Some("mixed") => {
                let items = body["mixed"]["msg_item"].as_array().ok_or(Error::Invalid)?;
                if items.len() > 32 {
                    return Err(Error::Limit);
                }
                for item in items {
                    match item["msgtype"].as_str() {
                        Some("text") => {}
                        Some("image") if refs.len() < MAX_ITEMS => {
                            refs.push(Self::parse(scope, Kind::Image, &item["image"], received)?);
                        }
                        Some("image") => return Err(Error::Limit),
                        _ => return Err(Error::Unsupported),
                    }
                }
            }
            _ => return Err(Error::Unsupported),
        }
        Ok(refs)
    }
    fn parse(
        scope: &MessageScope,
        kind: Kind,
        v: &Value,
        received: Instant,
    ) -> Result<Self, Error> {
        let raw = v["url"]
            .as_str()
            .filter(|u| u.len() <= 8192 && !u.chars().any(char::is_control))
            .ok_or(Error::Invalid)?;
        let url = Url::parse(raw).map_err(|_| Error::Origin)?;
        if !download::is_https_dns_url(&url) {
            return Err(Error::Origin);
        }
        let encoded = v["aeskey"]
            .as_str()
            .filter(|s| matches!(s.len(), 43 | 44))
            .ok_or(Error::Decrypt)?;
        let mut key = Zeroizing::new([0; 32]);
        let n = if encoded.len() == 44 {
            STANDARD
        } else {
            STANDARD_NO_PAD
        }
        .decode_slice(encoded, key.as_mut_slice())
        .map_err(|_| Error::Decrypt)?;
        if n != 32 {
            return Err(Error::Decrypt);
        }
        Ok(Self {
            scope: scope.clone(),
            kind,
            url,
            key,
            received,
        })
    }
}

fn check_message_scope(scope: &MessageScope, body: &Value) -> Result<(), Error> {
    if MessageScope::from_callback(scope.bot(), body, scope.generation())
        .map_err(|_| Error::Scope)?
        != *scope
    {
        return Err(Error::Scope);
    }
    Ok(())
}

/// Unexecutable, bounded original bytes; the caller must produce these bytes
/// from an authorized host artifact, not by opening model-selected paths.
pub struct Attachment {
    scope: MessageScope,
    kind: Kind,
    data: Vec<u8>,
    mime: &'static str,
    ext: &'static str,
    sha256: [u8; 32],
}
impl Attachment {
    pub fn from_host_bytes(scope: &MessageScope, kind: Kind, data: Vec<u8>) -> Result<Self, Error> {
        let (mime, ext) = classify(kind, &data)?;
        let sha256 = Sha256::digest(&data).into();
        Ok(Self {
            scope: scope.clone(),
            kind,
            data,
            mime,
            ext,
            sha256,
        })
    }
    pub fn bytes_for(&self, scope: &MessageScope) -> Result<&[u8], Error> {
        if self.scope != *scope {
            return Err(Error::Scope);
        }
        Ok(&self.data)
    }
    pub fn mime(&self) -> &'static str {
        self.mime
    }
    pub fn sha256(&self) -> &[u8; 32] {
        &self.sha256
    }
    /// A random file directly under the operator-approved private state dir.
    /// The handle owns it until the consumer adopts the original or finishes.
    /// No permanent copy is left if attachment admission fails.
    pub fn stage(&self, scope: &MessageScope, state: &StateDir) -> Result<StagedOriginal, Error> {
        let bytes = self.bytes_for(scope)?;
        let mut file = Builder::new()
            .prefix("attachment-")
            .suffix(self.ext)
            .tempfile_in(state.path())
            .map_err(|_| Error::Storage)?;
        file.as_file_mut()
            .write_all(bytes)
            .and_then(|()| file.as_file_mut().flush())
            .map_err(|_| Error::Storage)?;
        Ok(StagedOriginal {
            scope: scope.clone(),
            file,
        })
    }
}
pub struct StagedOriginal {
    scope: MessageScope,
    file: NamedTempFile,
}
impl StagedOriginal {
    pub fn path_for(&self, scope: &MessageScope) -> Result<&Path, Error> {
        if self.scope != *scope {
            return Err(Error::Scope);
        }
        Ok(self.file.path())
    }
}

fn classify(kind: Kind, data: &[u8]) -> Result<(&'static str, &'static str), Error> {
    if data.is_empty() {
        return Err(Error::Invalid);
    }
    if data.len() > MAX_BYTES {
        return Err(Error::Limit);
    }
    match kind {
        Kind::File => {
            // Explicit first profile: UTF-8 text, no archives, executables or
            // active office documents. The original bytes are never rewritten.
            let text = std::str::from_utf8(data).map_err(|_| Error::Unsupported)?;
            if text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
            {
                return Err(Error::Unsupported);
            }
            Ok(("text/plain", ".txt"))
        }
        Kind::Image => {
            let (format, mime, extension) = match image::guess_format(data).ok() {
                Some(ImageFormat::Png) => (ImageFormat::Png, "image/png", ".png"),
                Some(ImageFormat::Jpeg) => (ImageFormat::Jpeg, "image/jpeg", ".jpg"),
                _ => return Err(Error::Unsupported),
            };
            let reader = || ImageReader::with_format(Cursor::new(data), format);
            let (w, h) = reader().into_dimensions().map_err(|_| Error::Invalid)?;
            if w == 0 || h == 0 || w > 8192 || h > 8192 || u64::from(w) * u64::from(h) > MAX_PIXELS
            {
                return Err(Error::Limit);
            }
            let mut limits = Limits::default();
            limits.max_image_width = Some(8192);
            limits.max_image_height = Some(8192);
            limits.max_alloc = Some(64 * 1024 * 1024);
            let mut decoded = reader();
            decoded.limits(limits);
            // Validate the actual first frame, not just a MIME header. No
            // animation playback, embedded program, or filesystem access.
            decoded.decode().map_err(|_| Error::Invalid)?;
            Ok((mime, extension))
        }
    }
}
