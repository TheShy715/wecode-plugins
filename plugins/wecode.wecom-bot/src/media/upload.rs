use super::{Attachment, Error};
use crate::{
    reply::{ReplyTarget, valid_id},
    wire::SendError,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use md5::{Digest, Md5};
use serde_json::{Value, json};
use std::future::Future;

const CHUNK: usize = 512 * 1024;
const INIT: &str = "aibot_upload_media_init";
const PIECE: &str = "aibot_upload_media_chunk";
const FINISH: &str = "aibot_upload_media_finish";

pub enum Delivery {
    Passive,
    Proactive,
}

/// Upload responses and the original chat's file acknowledgement are distinct.
pub(crate) enum DeliveryFailure {
    BeforeMessage(Error),
    Message(SendError),
}

impl Attachment {
    /// Send only after the original host task's public artifact and participant
    /// have been authorized and a durable delivery intent reserved. Once
    /// started, no automatic chunk, finish, or message retry (even on timeout).
    pub async fn deliver(self, target: &ReplyTarget, delivery: Delivery) -> Result<(), Error> {
        self.deliver_tracked(target, delivery, || true)
            .await
            .map_err(|error| match error {
                DeliveryFailure::BeforeMessage(error) => error,
                DeliveryFailure::Message(error) => error.into(),
            })
    }

    pub(crate) async fn deliver_tracked(
        self,
        target: &ReplyTarget,
        delivery: Delivery,
        still_authorized: impl FnOnce() -> bool,
    ) -> Result<(), DeliveryFailure> {
        self.bytes_for(target.scope())
            .map_err(DeliveryFailure::BeforeMessage)?;
        if !target.is_current() {
            return Err(DeliveryFailure::BeforeMessage(SendError::Stale.into()));
        }
        let body = self
            .upload_with(|cmd, body| target.upload_command(cmd, body))
            .await
            .map_err(DeliveryFailure::BeforeMessage)?;
        if !still_authorized() {
            return Err(DeliveryFailure::BeforeMessage(Error::Scope));
        }
        match delivery {
            Delivery::Passive => target.passive(body).await,
            Delivery::Proactive => target.proactive(body).await,
        }
        .map_err(DeliveryFailure::Message)
    }
    async fn upload_with<F, Fut>(&self, mut send: F) -> Result<Value, Error>
    where
        F: FnMut(&'static str, Value) -> Fut,
        Fut: Future<Output = Result<Value, SendError>>,
    {
        let kind = self.kind.name();
        let total = self.data.len().div_ceil(CHUNK);
        if total == 0 || total > 100 {
            return Err(Error::Limit);
        }
        let init=send(INIT,json!({"type":kind,"filename":format!("attachment{}",self.ext),
            "total_size":self.data.len(),"total_chunks":total,"md5":format!("{:x}",Md5::digest(&self.data))})).await?;
        let upload_id = ack_id(&init, "upload_id")?;
        // The SDK type comment says 1-based, but both its actual dispatch loop
        // and uploadChunk(0) send zero-based indices. Follow observable wire.
        for (index, part) in self.data.chunks(CHUNK).enumerate() {
            send(PIECE,json!({"upload_id":upload_id,"chunk_index":index,"base64_data":STANDARD.encode(part)})).await?;
        }
        let final_ack = send(FINISH, json!({"upload_id":upload_id})).await?;
        if final_ack
            .get("type")
            .is_some_and(|t| t.as_str() != Some(kind))
        {
            return Err(Error::InvalidAck);
        }
        let media_id = ack_id(&final_ack, "media_id")?;
        // Use immediately on the same generation, without fabricating TTL or
        // refreshing an expired temporary media_id.
        Ok(json!({"msgtype":kind, (kind):{"media_id":media_id}}))
    }
}
fn ack_id<'a>(ack: &'a Value, name: &str) -> Result<&'a str, Error> {
    ack.get(name)
        .and_then(Value::as_str)
        .filter(|s| valid_id(s))
        .ok_or(Error::InvalidAck)
}

#[cfg(test)]
mod tests;
