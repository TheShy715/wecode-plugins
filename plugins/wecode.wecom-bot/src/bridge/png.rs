//! The media boundary fully decodes the original under its source/scope policy. At A2A
//! admission recheck identity, digest and the host's stricter encoded/dimension budget.
use super::{BridgeError, Key, hash};
use sha2::{Digest, Sha256};

pub(super) fn validate(png: &[u8], approved: &[u8; 32]) -> Result<(), BridgeError> {
    if !(33..=512 * 1024).contains(&png.len())
        || &png[..8] != b"\x89PNG\r\n\x1a\n"
        || png[8..16] != *b"\0\0\0\rIHDR"
    {
        return Err(BridgeError::Invalid);
    }
    let w = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let h = u32::from_be_bytes(png[20..24].try_into().unwrap());
    if w == 0
        || h == 0
        || w > 2048
        || h > 2048
        || w * h > 1_048_576
        || <[u8; 32]>::from(Sha256::digest(png)) != *approved
    {
        return Err(BridgeError::Invalid);
    }
    Ok(())
}
pub(super) fn bind(domain: &str, k: &mut Key, approved: &[u8; 32]) {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for b in approved {
        write!(hex, "{b:02x}").expect("string write")
    }
    k.digest = hash(domain, &[&k.digest, &hex]);
}
