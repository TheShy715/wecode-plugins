//! Magpie's public catalog leaf. The approved host still owns inference.
#![deny(unsafe_op_in_unsafe_fn)]

#[path = "../../src/catalog.rs"]
mod catalog;

use serde_json::json;
use std::time::Duration;
use wecode_native_invoke_contract as abi;

const SERVICE: &[u8] = b"model.provider.wecode.magpie";

#[unsafe(no_mangle)]
pub static wecode_native_invoke_abi_v1: u64 = abi::ABI;

/// Invoke the selected resource-free catalog on the calling thread.
///
/// # Safety
/// The invocation, its spans and callbacks must have the validity and lifetime
/// guaranteed by the public native invocation contract.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wecode_native_invoke_v1(
    invocation: *const abi::Invocation,
    output: abi::Output,
) -> i32 {
    let Some(call) = (unsafe { invocation.as_ref() }) else {
        return abi::REFUSED;
    };
    let Some(host) = (unsafe { call.host.as_ref() }) else {
        return abi::REFUSED;
    };
    let Some(write) = output.write else {
        return abi::REFUSED;
    };
    if call.abi != abi::ABI
        || host.abi != abi::ABI
        || host.requires_len != 0
        || !call.file.is_null()
        || call.service.api_major != 1
        || unsafe {
            call.service
                .name
                .with_bytes(SERVICE.len(), |bytes| bytes == SERVICE)
        } != Some(true)
        || unsafe { call.operation.with_bytes(7, |bytes| bytes == b"catalog") } != Some(true)
    {
        return abi::REFUSED;
    }
    let cancelled = || unsafe { (host.cancelled)(host.opaque) != 0 };
    if cancelled() {
        return abi::STOPPED;
    }

    let Some(request) = (unsafe {
        call.arguments
            .with_bytes(abi::MAX_REPRESENTATION_BYTES, |bytes| {
                serde_json::from_slice::<catalog::Request>(bytes).ok()
            })
    })
    .flatten() else {
        return abi::REFUSED;
    };

    // This driver owns only the author's network future. It uses the existing
    // synchronous host worker, never moves a callback to another thread, and
    // drops the connection/read on Stop or deadline. No daemon or shared state.
    let Ok(driver) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return abi::REFUSED;
    };
    let Ok(client) = catalog::client() else {
        return abi::REFUSED;
    };
    let result = driver.block_on(async {
        let cycle = catalog::discover(request, &client);
        tokio::pin!(cycle);
        loop {
            if cancelled() {
                return None;
            }
            tokio::select! {
                result = &mut cycle => return (!cancelled()).then_some(result),
                () = tokio::time::sleep(Duration::from_millis(25)) => {}
            }
        }
    });
    let Some(result) = result else {
        return abi::STOPPED;
    };
    let output_body = match result {
        Ok(value) => json!({"status":"succeeded","value":value}),
        Err(message) => json!({"status":"failed","code":"invalid_argument","message":message}),
    };
    let Ok(bytes) = serde_json::to_vec(&output_body) else {
        return abi::REFUSED;
    };
    if bytes.len() > abi::MAX_REPRESENTATION_BYTES {
        return abi::REFUSED;
    }
    if cancelled() {
        return abi::STOPPED;
    }
    unsafe { write(output.opaque, abi::Span::of(&bytes)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::ErrorKind, net::TcpListener};

    #[tokio::test]
    async fn remote_waits_for_the_hosts_verified_ids_without_contacting_the_endpoint() {
        let peer = TcpListener::bind("127.0.0.1:0").unwrap();
        peer.set_nonblocking(true).unwrap();
        let endpoint = format!("https://{}/v1", peer.local_addr().unwrap());
        let request = |ids| {
            serde_json::from_value(json!({"provider_id":"remote",
                "connection":{"base_url":endpoint,"protocol":"openai-chat"},
                "discovered_models":ids}))
            .unwrap()
        };
        let client = catalog::client().unwrap();
        let missing = catalog::discover(request(None), &client).await.unwrap();
        assert_eq!(
            serde_json::to_value(missing).unwrap(),
            json!({"status":"unavailable"})
        );

        let permitted = catalog::discover(request(Some(["m-a", "m-b"])), &client)
            .await
            .unwrap();
        let ready = serde_json::to_value(permitted).unwrap();
        assert_eq!(ready["status"], "ready");
        let ids: Vec<_> = ready["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| {
                assert!(m["context_window"].is_null());
                assert!(m["max_output_tokens"].is_null());
                assert!(
                    m["tools"].is_null() && m["image_input"].is_null() && m["stream"].is_null()
                );
                m["id"].as_str().unwrap()
            })
            .collect();
        assert_eq!(ids, ["m-a", "m-b"]);
        assert_eq!(peer.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    }
}
