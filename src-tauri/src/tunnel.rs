//! Reverse connections ("tunnels").
//!
//! Restricted endpoints (strict firewalls, VPN clients, or group policies)
//! often drop *every* inbound connection from the LAN while
//! outbound ones work. A TCP connection is bidirectional once open, so every
//! node keeps a couple of idle outbound connections to each online peer and,
//! after an upgrade handshake (`GET /api/v1/tunnel`), serves HTTP *on them*.
//! The peer's client puts these sockets in its pool and uses them exactly like
//! connections it dialed itself: same routes, same throughput.

use crate::core::Core;
use crate::http;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

/// Spare connections kept waiting at each peer.
const TARGET_IDLE: usize = 2;
/// An unused tunnel is closed (and replaced) after this; must exceed
/// `http::TUNNEL_POOL_IDLE` so the peer stops using it first.
pub const TUNNEL_IDLE: Duration = Duration::from_secs(75);

struct Slot {
    base: SocketAddr,
    idle: Arc<AtomicUsize>,
    opening: Arc<AtomicUsize>,
    fails: Arc<AtomicU32>,
}

pub async fn run(core: Arc<Core>) {
    let kick = Arc::new(Notify::new());
    let mut slots: HashMap<String, Slot> = HashMap::new();
    loop {
        let _ = tokio::time::timeout(Duration::from_secs(1), kick.notified()).await;
        let online = core.online_peer_bases();
        // Tunnels of peers that went away close on their own (idle timeout / EOF).
        slots.retain(|id, _| online.iter().any(|(i, _)| i == id));
        for (id, base) in online {
            let slot = slots.entry(id).or_insert_with(|| Slot {
                base,
                idle: Arc::default(),
                opening: Arc::default(),
                fails: Arc::default(),
            });
            if slot.base != base {
                // Address changed: start over (old tunnels expire).
                slot.base = base;
                slot.idle = Arc::default();
            }
            let have = slot.idle.load(Ordering::Acquire) + slot.opening.load(Ordering::Acquire);
            for _ in have..TARGET_IDLE {
                slot.opening.fetch_add(1, Ordering::AcqRel);
                let task = open(
                    core.clone(),
                    slot.base,
                    slot.idle.clone(),
                    slot.opening.clone(),
                    slot.fails.clone(),
                    kick.clone(),
                );
                tokio::spawn(task);
            }
        }
    }
}

async fn open(
    core: Arc<Core>,
    base: SocketAddr,
    idle: Arc<AtomicUsize>,
    opening: Arc<AtomicUsize>,
    fails: Arc<AtomicU32>,
    kick: Arc<Notify>,
) {
    let target = format!("/api/v1/tunnel?id={}&port={}", crate::util::pct_encode(&core.node.id), core.node.port);
    match http::open_tunnel(base, &target).await {
        Ok(raw) => {
            fails.store(0, Ordering::Release);
            opening.fetch_sub(1, Ordering::AcqRel);
            let hooks = http::TunnelHooks { idle, kick: kick.clone() };
            let c = core.clone();
            let handler = move |req| {
                let c = c.clone();
                async move { crate::server::route(c, req).await }
            };
            if let Err(e) = http::serve_tunnel(raw, base, handler, hooks, TUNNEL_IDLE).await {
                log::debug!("tunnel {base}: {e}");
            }
            kick.notify_one();
        }
        Err(e) => {
            // Peer unreachable or older version without tunnels: back off
            // (still counted as "opening" so no other attempt starts meanwhile).
            let n = fails.fetch_add(1, Ordering::AcqRel) + 1;
            log::debug!("tunnel to {base} failed ({n}): {e}");
            tokio::time::sleep(Duration::from_secs((1u64 << n.min(6)).min(60))).await;
            opening.fetch_sub(1, Ordering::AcqRel);
        }
    }
}
