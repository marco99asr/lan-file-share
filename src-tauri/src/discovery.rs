//! UDP discovery on port 48910.
//!
//! Why the original version never found peers on Windows:
//! * a datagram to `255.255.255.255` leaves only through the interface of the
//!   best route (often a Hyper-V / VPN / WSL virtual adapter);
//! * it was sent once, on button press, with no heartbeat.
//!
//! Here every beacon is sent from a socket *bound to each local IPv4*, which
//! forces Windows to emit the broadcast on that interface, plus multicast and
//! unicast to known/manual peers. Beacons repeat every 3 s and immediately on
//! any local change.
//!
//! Local networks first: interfaces are classified (LAN = physical Wi-Fi /
//! Ethernet, VPN, virtual). Broadcast and multicast go out only on LAN
//! interfaces (corporate VPNs drop them and their metric 1 would capture the
//! limited broadcast), a subnet-directed broadcast follows the on-link route,
//! and a peer seen on a LAN address is reached there even if it was first
//! seen through the VPN. If UDP never gets through (Wi-Fi client isolation,
//! VPN filters) a slow TCP sweep of the local /24 finds the peers anyway.

use crate::core::Core;
use crate::model::{Beacon, MCAST_GROUP, PORT};
use socket2::{Domain, Protocol, Socket, Type};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::net::UdpSocket;

const BEACON_EVERY: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IfKind {
    /// Physical Wi-Fi / Ethernet: where peers are looked for first.
    Lan,
    Vpn,
    /// Hyper-V, WSL, Wi-Fi Direct, Bluetooth...
    Virtual,
}

#[derive(Clone, Debug)]
pub struct Iface {
    pub name: String,
    pub desc: String,
    pub ip: Ipv4Addr,
    pub prefix: u8,
    pub kind: IfKind,
}

impl Iface {
    fn mask(&self) -> u32 {
        if self.prefix == 0 { 0 } else { u32::MAX << (32 - self.prefix.min(32) as u32) }
    }

    pub fn contains(&self, ip: Ipv4Addr) -> bool {
        (u32::from(ip) & self.mask()) == (u32::from(self.ip) & self.mask())
    }

    /// Subnet-directed broadcast (`192.168.1.255`), routed on-link through
    /// this interface whatever the metrics of the others.
    pub fn broadcast(&self) -> Option<Ipv4Addr> {
        (self.prefix > 0 && self.prefix < 31).then(|| Ipv4Addr::from(u32::from(self.ip) | !self.mask()))
    }

    pub fn label(&self) -> String {
        let kind = match self.kind {
            IfKind::Lan => "LAN",
            IfKind::Vpn => "VPN, non usata per la ricerca",
            IfKind::Virtual => "virtuale, non usata per la ricerca",
        };
        if self.desc.is_empty() {
            format!("{}/{} {} ({kind})", self.ip, self.prefix, self.name)
        } else {
            format!("{}/{} {} - {} ({kind})", self.ip, self.prefix, self.name, self.desc)
        }
    }
}

/// Pure classification (unit-tested). `if_type`: IANA ifType (6 Ethernet,
/// 71 Wi-Fi, 23 PPP, 131 tunnel).
pub fn classify(name: &str, desc: &str, if_type: u32, ip: Ipv4Addr, prefix: u8) -> IfKind {
    const VPN: &[&str] = &[
        "anyconnect", "check point", "checkpoint", "cisco", "forticlient", "fortinet", "globalprotect", "hamachi", "ivanti", "juniper",
        "netextender", "nordlynx", "openconnect", "openvpn", "pangp", "pulse secure", "sonicwall", "tailscale", "tap-windows", "vpn", "wintun",
        "wireguard", "zerotier", "zscaler",
    ];
    const VIRTUAL: &[&str] = &["hyper-v", "vethernet", "virtualbox", "vmware", "wsl", "docker", "loopback", "bluetooth", "wi-fi direct", "npcap", "kernel debug"];
    let text = format!("{} {}", name, desc).to_ascii_lowercase();
    if VPN.iter().any(|m| text.contains(m)) || matches!(if_type, 23 | 131) {
        return IfKind::Vpn;
    }
    if VIRTUAL.iter().any(|m| text.contains(m)) || !matches!(if_type, 6 | 71) {
        return IfKind::Virtual;
    }
    // Point-to-point /31 and /32 are tunnels, not a LAN.
    if prefix >= 31 || ip.is_loopback() {
        return IfKind::Vpn;
    }
    IfKind::Lan
}

/// Last interface list, shared with `Core::observe` for address preference.
static IFACES: RwLock<Vec<Iface>> = RwLock::new(Vec::new());

/// 0 = on one of our LAN subnets (or this machine), 1 = other private /
/// link-local address, 2 = anything else (VPN subnets included).
pub fn rank_in(ip: IpAddr, ifaces: &[Iface]) -> u8 {
    let IpAddr::V4(v4) = ip else { return 2 };
    if v4.is_loopback() || ifaces.iter().any(|i| i.kind == IfKind::Lan && i.contains(v4)) {
        return 0;
    }
    if ifaces.iter().any(|i| i.kind != IfKind::Lan && i.contains(v4)) {
        return 2;
    }
    if v4.is_private() || v4.is_link_local() { 1 } else { 2 }
}

pub fn addr_rank(ip: IpAddr) -> u8 {
    rank_in(ip, &IFACES.read().unwrap_or_else(|p| p.into_inner()))
}

/// Up IPv4 interfaces (no loopback), LAN first. Also refreshes `IFACES`.
pub fn local_ipv4s() -> Vec<Iface> {
    let mut out = list_ifaces();
    out.retain(|i| !i.ip.is_loopback() && !i.ip.is_unspecified());
    out.sort_by_key(|i| (i.kind, i.ip));
    out.dedup_by_key(|i| i.ip);
    *IFACES.write().unwrap_or_else(|p| p.into_inner()) = out.clone();
    out
}

#[cfg(windows)]
fn list_ifaces() -> Vec<Iface> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};

    unsafe fn wide(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }

    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    let mut buf: Vec<u64> = Vec::new();
    let mut ret = 0;
    for _ in 0..3 {
        buf = vec![0u64; (size as usize).div_ceil(8)];
        ret = unsafe { GetAdaptersAddresses(AF_INET as u32, flags, std::ptr::null(), buf.as_mut_ptr().cast(), &mut size) };
        if ret != 111 {
            // 111 = ERROR_BUFFER_OVERFLOW: retry with the size it asked for.
            break;
        }
    }
    if ret != 0 {
        log::warn!("GetAdaptersAddresses: errore {ret}, uso l'elenco semplice");
        return fallback_ifaces();
    }
    let mut out = Vec::new();
    let mut a = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    // SAFETY: the list lives in `buf`, filled by GetAdaptersAddresses.
    unsafe {
        while !a.is_null() {
            let ad = &*a;
            if ad.OperStatus == IfOperStatusUp {
                let name = wide(ad.FriendlyName);
                let desc = wide(ad.Description);
                let mut u = ad.FirstUnicastAddress;
                while !u.is_null() {
                    let ua = &*u;
                    let sa = ua.Address.lpSockaddr;
                    if !sa.is_null() && (*sa).sa_family == AF_INET {
                        let sin = &*(sa as *const SOCKADDR_IN);
                        let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.S_un.S_addr));
                        let prefix = ua.OnLinkPrefixLength;
                        out.push(Iface { kind: classify(&name, &desc, ad.IfType, ip, prefix), name: name.clone(), desc: desc.clone(), ip, prefix });
                    }
                    u = ua.Next;
                }
            }
            a = ad.Next;
        }
    }
    out
}

#[cfg(not(windows))]
fn list_ifaces() -> Vec<Iface> {
    fallback_ifaces()
}

/// Names only (no type / prefix): private addresses are taken as LAN /24.
fn fallback_ifaces() -> Vec<Iface> {
    local_ip_address::list_afinet_netifas()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(name, ip)| match ip {
            IpAddr::V4(v4) => {
                let kind = if v4.is_private() || v4.is_link_local() { classify(&name, "", 6, v4, 24) } else { IfKind::Virtual };
                Some(Iface { name, desc: String::new(), ip: v4, prefix: 24, kind })
            }
            _ => None,
        })
        .collect()
}

/// Interfaces used for broadcast / multicast: the LANs, or all of them if
/// there is no LAN at all (better a VPN than nothing).
fn beacon_ifaces(ifaces: &[Iface]) -> Vec<&Iface> {
    let lan: Vec<&Iface> = ifaces.iter().filter(|i| i.kind == IfKind::Lan).collect();
    if lan.is_empty() { ifaces.iter().collect() } else { lan }
}

fn diag_ifaces(core: &Core, ifaces: &[Iface]) {
    let mut d = core.diag.lock().unwrap_or_else(|p| p.into_inner());
    d.interfaces = ifaces.iter().map(Iface::label).collect();
}

fn bind_listener() -> std::io::Result<std::net::UdpSocket> {
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    s.set_broadcast(true)?;
    s.set_recv_buffer_size(256 * 1024).ok();
    s.bind(&SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT)).into())?;
    s.set_nonblocking(true)?;
    Ok(s.into())
}

fn join_multicast(sock: &std::net::UdpSocket, ifaces: &[Iface]) {
    let group = Ipv4Addr::from(MCAST_GROUP);
    for i in ifaces {
        let _ = sock.join_multicast_v4(&group, &i.ip);
    }
}

pub fn spawn(core: Arc<Core>) {
    let ifaces = local_ipv4s();
    diag_ifaces(&core, &ifaces);
    log::info!("interfacce: {}", ifaces.iter().map(Iface::label).collect::<Vec<_>>().join("; "));
    match bind_listener() {
        Ok(std_sock) => {
            join_multicast(&std_sock, &ifaces);
            match UdpSocket::from_std(std_sock) {
                Ok(sock) => {
                    {
                        let mut d = core.diag.lock().unwrap_or_else(|p| p.into_inner());
                        d.udp_listening = true;
                    }
                    crate::util::spawn(recv_loop(core.clone(), sock));
                }
                Err(e) => set_udp_err(&core, e.to_string()),
            }
        }
        Err(e) => set_udp_err(&core, format!("bind UDP {PORT} fallito: {e}")),
    }
    crate::util::spawn(send_loop(core.clone()));
    crate::util::spawn(sweep_loop(core));
}

fn set_udp_err(core: &Core, e: String) {
    log::error!("{e}");
    let mut d = core.diag.lock().unwrap_or_else(|p| p.into_inner());
    d.udp_listening = false;
    d.udp_error = Some(e);
}

async fn recv_loop(core: Arc<Core>, sock: UdpSocket) {
    let mut buf = vec![0u8; 4096];
    loop {
        match sock.recv_from(&mut buf).await {
            Ok((len, src)) => {
                let Ok(b) = serde_json::from_slice::<Beacon>(&buf[..len]) else {
                    continue;
                };
                if b.node.id == core.node.id {
                    continue;
                }
                {
                    let mut d = core.diag.lock().unwrap_or_else(|p| p.into_inner());
                    d.beacons_received += 1;
                    d.last_beacon_from = Some(format!("{} ({})", b.node.name, src.ip()));
                }
                core.observe(&b, src.ip(), false);
            }
            Err(e) => {
                // WSAECONNRESET (10054) is reported for ICMP port-unreachable
                // after a unicast send: harmless, keep listening.
                log::debug!("UDP recv: {e}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }
}

async fn send_loop(core: Arc<Core>) {
    let mut refresh_ifaces = 0u32;
    let mut ifaces = local_ipv4s();
    loop {
        send_all(&core, &ifaces, false);
        tokio::select! {
            _ = tokio::time::sleep(BEACON_EVERY) => {}
            _ = core.beacon_kick.notified() => {}
        }
        // Interfaces come and go (VPN, Wi-Fi roaming, docking).
        refresh_ifaces += 1;
        if refresh_ifaces % 10 == 0 {
            let new = local_ipv4s();
            let key = |v: &[Iface]| v.iter().map(Iface::label).collect::<Vec<_>>();
            if key(&new) != key(&ifaces) {
                log::info!("interfacce cambiate: {}", key(&new).join("; "));
            }
            ifaces = new;
            diag_ifaces(&core, &ifaces);
        }
    }
}

/// Sends one beacon on every LAN interface (broadcast + subnet broadcast +
/// multicast) and unicast to known peers.
pub fn send_all(core: &Core, ifaces: &[Iface], bye: bool) {
    let Ok(payload) = serde_json::to_vec(&core.beacon(bye)) else {
        return;
    };
    let bcast = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, PORT));
    let mcast = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::from(MCAST_GROUP), PORT));
    let mut sent = 0u64;
    for i in beacon_ifaces(ifaces) {
        let Ok(s) = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)) else {
            continue;
        };
        let _ = s.set_broadcast(true);
        let _ = s.set_multicast_if_v4(&i.ip);
        let _ = s.set_multicast_ttl_v4(1);
        if s.bind(&SocketAddr::V4(SocketAddrV4::new(i.ip, 0)).into()).is_err() {
            continue;
        }
        if s.send_to(&payload, &bcast.into()).is_ok() {
            sent += 1;
        }
        if let Some(b) = i.broadcast() {
            let _ = s.send_to(&payload, &SocketAddr::V4(SocketAddrV4::new(b, PORT)).into());
        }
        let _ = s.send_to(&payload, &mcast.into());
    }
    if let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0") {
        for target in core.unicast_targets() {
            if s.send_to(&payload, target).is_ok() {
                sent += 1;
            }
        }
    }
    let mut d = core.diag.lock().unwrap_or_else(|p| p.into_inner());
    d.beacons_sent += sent;
}

/// Hosts of our LAN subnets to try over TCP: the whole subnet up to /24,
/// only our own /24 on bigger networks (an office LAN is not swept).
pub fn sweep_targets(ifaces: &[Iface]) -> Vec<Ipv4Addr> {
    let mut out = Vec::new();
    for i in ifaces.iter().filter(|i| i.kind == IfKind::Lan) {
        let prefix = i.prefix.clamp(24, 30);
        let mask = u32::MAX << (32 - prefix as u32);
        let net = u32::from(i.ip) & mask;
        for h in 1..(!mask) {
            let ip = Ipv4Addr::from(net | h);
            if ip != i.ip {
                out.push(ip);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// TCP fallback when no peer is visible on the LAN: GET /api/v1/hello on
/// every host of our /24. Backs off (30 s, then up to 5 min) while nothing
/// answers; idle while a LAN peer is online.
async fn sweep_loop(core: Arc<Core>) {
    use futures_util::StreamExt;
    let mut wait = Duration::from_secs(8);
    loop {
        tokio::time::sleep(wait).await;
        if core.online_peer_bases().iter().any(|(_, a)| addr_rank(a.ip()) == 0 && !a.ip().is_loopback()) {
            wait = Duration::from_secs(60);
            continue;
        }
        let targets = sweep_targets(&IFACES.read().unwrap_or_else(|p| p.into_inner()));
        if targets.is_empty() {
            wait = Duration::from_secs(60);
            continue;
        }
        let n = targets.len();
        let found: Vec<(IpAddr, Beacon)> = futures_util::stream::iter(targets)
            .map(|ip| {
                let core = core.clone();
                async move {
                    let addr = SocketAddr::new(IpAddr::V4(ip), PORT);
                    crate::net::get_json::<Beacon>(&core.http, addr, "/api/v1/hello", Duration::from_millis(1200))
                        .await
                        .ok()
                        .map(|b| (IpAddr::V4(ip), b))
                }
            })
            .buffer_unordered(64)
            .filter_map(|x| async move { x })
            .collect()
            .await;
        if found.is_empty() {
            log::debug!("ricerca TCP sulla LAN: {n} indirizzi, nessuna risposta");
            wait = (wait * 2).clamp(Duration::from_secs(30), Duration::from_secs(300));
        } else {
            for (ip, b) in &found {
                log::info!("ricerca TCP sulla LAN: trovato {} su {ip}", b.node.name);
                core.observe(b, *ip, false);
            }
            wait = Duration::from_secs(60);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iface(ip: [u8; 4], prefix: u8, kind: IfKind) -> Iface {
        Iface { name: "x".into(), desc: String::new(), ip: Ipv4Addr::from(ip), prefix, kind }
    }

    /// Real interfaces of this machine (no assertions on their kind).
    #[test]
    fn lists_real_interfaces() {
        for i in local_ipv4s() {
            println!("iface: {}", i.label());
        }
    }

    #[test]
    fn classifies_interfaces() {
        let ip = Ipv4Addr::new(192, 168, 1, 12);
        assert_eq!(classify("Wi-Fi", "Generic Wi-Fi 6 Adapter", 71, ip, 24), IfKind::Lan);
        assert_eq!(classify("Ethernet", "Realtek PCIe GbE Family Controller", 6, ip, 24), IfKind::Lan);
        assert_eq!(classify("Ethernet 2", "Virtual VPN Ethernet Adapter", 6, Ipv4Addr::new(10, 200, 0, 2), 32), IfKind::Vpn);
        assert_eq!(classify("wg0", "WireGuard Tunnel", 53, ip, 24), IfKind::Vpn);
        assert_eq!(classify("OpenVPN TAP", "TAP-Windows Adapter V9", 6, ip, 24), IfKind::Vpn);
        assert_eq!(classify("tun0", "Generic Tunnel #1", 131, ip, 24), IfKind::Vpn);
        assert_eq!(classify("Ethernet 3", "Generic adapter", 6, Ipv4Addr::new(10, 1, 2, 3), 32), IfKind::Vpn);
        assert_eq!(classify("vEthernet (WSL)", "Hyper-V Virtual Ethernet Adapter", 6, Ipv4Addr::new(172, 20, 0, 1), 20), IfKind::Virtual);
        assert_eq!(classify("Local Area Connection* 1", "Microsoft Wi-Fi Direct Virtual Adapter", 71, ip, 24), IfKind::Virtual);
    }

    #[test]
    fn subnet_math_and_rank() {
        let wifi = iface([192, 168, 1, 12], 24, IfKind::Lan);
        assert_eq!(wifi.broadcast(), Some(Ipv4Addr::new(192, 168, 1, 255)));
        assert!(wifi.contains(Ipv4Addr::new(192, 168, 1, 200)));
        assert!(!wifi.contains(Ipv4Addr::new(192, 168, 2, 1)));
        assert_eq!(iface([10, 200, 0, 2], 32, IfKind::Vpn).broadcast(), None);
        let all = [wifi, iface([10, 200, 0, 2], 8, IfKind::Vpn)];
        let r = |s: &str| rank_in(s.parse().unwrap(), &all);
        assert_eq!(r("192.168.1.30"), 0);
        assert_eq!(r("127.0.0.1"), 0);
        assert_eq!(r("192.168.5.4"), 1);
        assert_eq!(r("169.254.10.1"), 1);
        assert_eq!(r("10.200.0.40"), 2, "VPN subnet");
        assert_eq!(r("8.8.8.8"), 2);
    }

    #[test]
    fn sweep_stays_on_the_own_slash_24() {
        let t = sweep_targets(&[iface([192, 168, 1, 12], 24, IfKind::Lan), iface([10, 200, 0, 2], 32, IfKind::Vpn)]);
        assert_eq!(t.len(), 253);
        assert!(!t.contains(&Ipv4Addr::new(192, 168, 1, 12)) && t.contains(&Ipv4Addr::new(192, 168, 1, 254)));
        // A /16 office network: only our own /24.
        let t = sweep_targets(&[iface([172, 16, 5, 9], 16, IfKind::Lan)]);
        assert_eq!((t.len(), t[0], t[t.len() - 1]), (253, Ipv4Addr::new(172, 16, 5, 1), Ipv4Addr::new(172, 16, 5, 254)));
        // Direct cable without DHCP (169.254/16): the own /24 as well.
        assert_eq!(sweep_targets(&[iface([169, 254, 7, 1], 16, IfKind::Lan)]).len(), 253);
    }
}
