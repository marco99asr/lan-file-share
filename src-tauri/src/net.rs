//! JSON-over-HTTP helpers on top of [`crate::http::Client`] and gzip codecs.

use crate::http::Client;
use bytes::Bytes;
use flate2::{read::GzDecoder, write::GzEncoder, Compression};
use serde::de::DeserializeOwned;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::time::Duration;

pub type HttpClient = Client;

/// Upper bound for JSON payloads (directory trees can be large).
const MAX_JSON: usize = 256 * 1024 * 1024;

pub fn client() -> HttpClient {
    Client::default()
}

pub fn gzip(data: &[u8]) -> Vec<u8> {
    let mut enc = GzEncoder::new(Vec::with_capacity(data.len() / 4 + 64), Compression::new(6));
    let _ = enc.write_all(data);
    enc.finish().unwrap_or_default()
}

pub fn gunzip(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(data.len() * 4);
    GzDecoder::new(data)
        .read_to_end(&mut out)
        .map_err(|e| format!("gzip non valido: {e}"))?;
    Ok(out)
}

/// GET + JSON decode, transparently handling gzip.
pub async fn get_json<T: DeserializeOwned + Send + 'static>(
    c: &HttpClient,
    addr: SocketAddr,
    path: &str,
    timeout: Duration,
) -> Result<T, String> {
    let fut = async {
        let resp = c
            .request(addr, "GET", path, &[("Accept-Encoding", "gzip")], None, timeout)
            .await?;
        let status = resp.status;
        let gz = resp
            .header("content-encoding")
            .map(|v| v.eq_ignore_ascii_case("gzip"))
            .unwrap_or(false);
        let body = resp.bytes(MAX_JSON).await.map_err(crate::http::describe_io)?;
        if status != 200 {
            return Err(format!("HTTP {status}"));
        }
        Ok::<_, String>((gz, body))
    };
    let (gz, body) = tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| "timeout".to_string())??;
    let small = body.len() < 64 * 1024;
    let decode = move || {
        let raw = if gz { gunzip(&body)? } else { body };
        serde_json::from_slice::<T>(&raw).map_err(|e| format!("JSON non valido: {e}"))
    };
    // Large payloads (directory trees) are decoded off the async workers.
    if small {
        decode()
    } else {
        tokio::task::spawn_blocking(decode).await.map_err(|e| e.to_string())?
    }
}

/// POST of a pre-serialized JSON body.
pub async fn post_json(
    c: &HttpClient,
    addr: SocketAddr,
    path: &str,
    body: Bytes,
    timeout: Duration,
) -> Result<(), String> {
    let fut = async {
        let resp = c
            .request(addr, "POST", path, &[("Content-Type", "application/json")], Some(&body), timeout)
            .await?;
        let status = resp.status;
        let _ = resp.bytes(1 << 20).await;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(format!("HTTP {status}"))
        }
    };
    tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| "timeout".to_string())?
}
