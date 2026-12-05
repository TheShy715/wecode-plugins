//! The channel admits one native PNG at the public A2A image boundary;
//! broader transport capabilities do not grant the agent access to files.
use super::{Attachment, Error, Kind, MediaRef, Origins, check_message_scope, download};
use crate::reply::MessageScope;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{io::Cursor, time::Instant};

const TEXT_BYTES: usize = 64 * 1024;
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
const PNG_BYTES: usize = 512 * 1024;
const PNG_DIMENSION: u32 = 2048;
const PNG_PIXELS: u32 = 1024 * 1024;
const PNG_DECODED_BYTES: usize = PNG_PIXELS as usize * 8;
const CAPTION_BYTES: usize = 16 * 1024;
const MIXED_PARTS: usize = 32;

/// One reference from a checked message. It is volatile: the signed URL and
/// short-lived AES key are never serialized into the host input or journal.
pub struct IncomingPng {
    reference: MediaRef,
    caption: Option<String>,
}

impl IncomingPng {
    /// Invoke on the original body after subscription and local ACL checks.
    /// Mixed text becomes the caption in source order. Quotes, response_url,
    /// unrelated fields and URL-looking caption text are not download sources.
    pub fn from_message(
        scope: &MessageScope,
        body: &Value,
        received: Instant,
    ) -> Result<Self, Error> {
        check_message_scope(scope, body)?;
        let (part, caption) = match body["msgtype"].as_str() {
            Some("image") => (&body["image"], None),
            Some("mixed") => mixed(&body["mixed"]["msg_item"])?,
            _ => return Err(Error::Unsupported),
        };
        let reference = MediaRef::parse(scope, Kind::Image, part, received)?;
        Ok(Self { reference, caption })
    }

    /// Caption for reserving the already-authorized callback's place in its
    /// queue, before async download. It is not a standalone chat command.
    pub fn caption(&self) -> Option<&str> {
        self.caption.as_deref()
    }

    pub async fn fetch(self, scope: &MessageScope, origins: &Origins) -> Result<PngInput, Error> {
        let ciphertext = self.reference.download(scope, origins, PNG_BYTES).await?;
        tokio::task::spawn_blocking(move || self.decode(ciphertext))
            .await
            .map_err(|_| Error::Invalid)?
    }

    fn decode(self, ciphertext: Vec<u8>) -> Result<PngInput, Error> {
        let bytes = download::decrypt(ciphertext, &self.reference.key)?;
        PngInput::checked(self.reference.scope, self.caption, bytes)
    }
}

/// Content-verified originals; neither a filename nor a MIME claim grants a type.
/// Legacy file grants still download at their original text-only limit.
pub(crate) enum ReceivedFile {
    Text(Attachment),
    Png(PngInput),
}
impl MediaRef {
    pub(crate) async fn fetch_file(
        self,
        scope: &MessageScope,
        origins: &Origins,
        png_allowed: bool,
    ) -> Result<ReceivedFile, Error> {
        if self.kind != Kind::File {
            return Err(Error::Unsupported);
        }
        let wire = self
            .download(
                scope,
                origins,
                if png_allowed { PNG_BYTES } else { TEXT_BYTES },
            )
            .await?;
        tokio::task::spawn_blocking(move || {
            let bytes = download::decrypt(wire, &self.key)?;
            if png_allowed && bytes.starts_with(PNG_MAGIC) {
                return PngInput::checked(self.scope, None, bytes).map(ReceivedFile::Png);
            }
            if bytes.len() > TEXT_BYTES {
                return Err(Error::Limit);
            }
            Attachment::from_host_bytes(&self.scope, Kind::File, bytes).map(ReceivedFile::Text)
        })
        .await
        .map_err(|_| Error::Invalid)?
    }
}

fn mixed(parts: &Value) -> Result<(&Value, Option<String>), Error> {
    let parts = parts.as_array().ok_or(Error::Invalid)?;
    if parts.len() > MIXED_PARTS {
        return Err(Error::Limit);
    }
    let mut image = None;
    let mut text = Vec::new();
    let mut size = 0;
    for part in parts {
        match part["msgtype"].as_str() {
            Some("image") if image.is_none() => image = Some(&part["image"]),
            Some("image") => return Err(Error::Limit),
            Some("text") => {
                let content = part["text"]["content"].as_str().ok_or(Error::Invalid)?;
                size += content.len() + usize::from(!text.is_empty());
                if size > CAPTION_BYTES {
                    return Err(Error::Limit);
                }
                if content
                    .chars()
                    .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\n' | '\r'))
                {
                    return Err(Error::Invalid);
                }
                text.push(content);
            }
            _ => return Err(Error::Unsupported),
        }
    }
    let image = image.ok_or(Error::Unsupported)?;
    let caption = text.join("\n");
    Ok((image, (!caption.trim().is_empty()).then_some(caption)))
}

/// The one checked original, not an OCR string, derived image or path. No
/// conversion, resizing or fallback is done here. Keep it bound to the source
/// until the host has admitted the actual image.
pub struct PngInput {
    scope: MessageScope,
    caption: Option<String>,
    bytes: Vec<u8>,
    sha256: [u8; 32],
}

/// Actual caption (if present), original PNG bytes and SHA-256 of those bytes.
pub type PngParts<'a> = (Option<&'a str>, &'a [u8], &'a [u8; 32]);

impl PngInput {
    fn checked(
        scope: MessageScope,
        caption: Option<String>,
        bytes: Vec<u8>,
    ) -> Result<Self, Error> {
        check_png(&bytes)?;
        Ok(Self {
            scope,
            sha256: Sha256::digest(&bytes).into(),
            bytes,
            caption,
        })
    }

    pub fn parts_for(&self, scope: &MessageScope) -> Result<PngParts<'_>, Error> {
        if &self.scope != scope {
            return Err(Error::Scope);
        }
        Ok((self.caption.as_deref(), &self.bytes, &self.sha256))
    }
}

fn check_png(bytes: &[u8]) -> Result<(), Error> {
    if bytes.len() > PNG_BYTES {
        return Err(Error::Limit);
    }
    if !bytes.starts_with(PNG_MAGIC) {
        return Err(Error::Unsupported);
    }
    let mut cursor = Cursor::new(bytes);
    let mut options = png::DecodeOptions::default();
    options.set_ignore_checksums(false);
    options.set_skip_ancillary_crc_failures(false);
    let mut decoder = png::Decoder::new_with_options(&mut cursor, options);
    decoder.set_limits(png::Limits {
        bytes: PNG_DECODED_BYTES,
    });
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    let (width, height) = decoder
        .read_header_info()
        .map_err(|_| Error::Invalid)?
        .size();
    if width == 0
        || height == 0
        || width > PNG_DIMENSION
        || height > PNG_DIMENSION
        || width
            .checked_mul(height)
            .is_none_or(|pixels| pixels > PNG_PIXELS)
    {
        return Err(Error::Limit);
    }
    let mut reader = decoder.read_info().map_err(|_| Error::Invalid)?;
    if reader.info().animation_control.is_some() {
        return Err(Error::Unsupported);
    }
    let size = reader
        .output_buffer_size()
        .filter(|size| *size <= PNG_DECODED_BYTES)
        .ok_or(Error::Limit)?;
    reader
        .next_frame(&mut vec![0; size])
        .map_err(|_| Error::Invalid)?;
    reader.finish().map_err(|_| Error::Invalid)?;
    if reader.info().animation_control.is_some() {
        return Err(Error::Unsupported);
    }
    drop(reader);
    if cursor.position() != bytes.len() as u64 {
        return Err(Error::Invalid);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
