//! The emulated Broadband Adapter's cable: a small virtual LAN on the host.
//!
//! On it are the console and a gateway, 10.0.2.2, that answers ARP, gives the console
//! 10.0.2.15 by DHCP, and relays UDP between the console and host programs. The relay
//! listens on a host address (127.0.0.2 by default) on dcload-ip's two ports, 31313 and
//! 53535: a datagram from a host program to one of them reaches the console from the
//! gateway, with the program's own port, and the console's answer to that port goes back
//! to the program. So `dc-tool-ip -t 127.0.0.2 -x prog.elf` talks to the emulated console
//! as it would to a real one.
//!
//! The host side runs on its own threads; the console takes frames from it at its own pace
//! ([`accucast_core::bba`]), so nothing here touches emulated state.
//!
//! The LAN on an address lasts as long as the process: a console booted again (from the
//! window's menu) is given a new cable to the same LAN, whose sockets stay bound.
//!
//! Only one program can listen on an address's ports. Where another has them (another
//! accucast running, most likely), the LAN starts without the relay ([`Cable::relayed`]):
//! the gateway still answers the console, so the console runs as it does with no host
//! program talking to it, and two accucasts run side by side.

use anyhow::{Context, Result};
use accucast_core::bba::Wire;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};

pub const GATEWAY_IP: [u8; 4] = [10, 0, 2, 2];
pub const CONSOLE_IP: [u8; 4] = [10, 0, 2, 15];
const GATEWAY_MAC: [u8; 6] = [0x02, 0xDC, 0x00, 0x00, 0x00, 0x02];
/// dcload-ip's ports: the legacy one and the one dc-tool 2.0 uses by default.
pub const PORTS: [u16; 2] = [31313, 53535];
/// Frames waiting for the console beyond this many are dropped (it is not taking them).
const BACKLOG: usize = 4096;

/// The console's end of the cable.
pub struct Cable {
    out: Sender<Vec<u8>>,
    inbox: Receiver<Vec<u8>>,
    log: bool,
    /// Host programs reach the console at the LAN's host address. Not so where another
    /// program had its ports when the LAN started.
    pub relayed: bool,
}

impl Wire for Cable {
    fn send(&mut self, frame: &[u8]) {
        let _ = self.out.send(frame.to_vec());
    }
    fn recv(&mut self) -> Option<Vec<u8>> {
        self.inbox.try_recv().ok()
    }
    fn note(&mut self, what: &str, f: &[u8]) {
        if self.log {
            eprintln!("net: console {what}: {}", describe(f));
        }
    }
}

/// A frame in one line: its kind, addresses and ports, and the first bytes of a UDP payload.
fn describe(f: &[u8]) -> String {
    if f.len() >= 42 && f[12..14] == [8, 0] && f[23] == 17 {
        let ip = |o: usize| format!("{}.{}.{}.{}", f[o], f[o + 1], f[o + 2], f[o + 3]);
        let port = |o: usize| u16::from_be_bytes([f[o], f[o + 1]]);
        let data = &f[42..];
        let text: String = data.iter().take(12).map(|&b| if b.is_ascii_graphic() { b as char } else { '.' }).collect();
        format!("{} bytes UDP {}:{} -> {}:{} [{}]", f.len(), ip(26), port(34), ip(30), port(36), text)
    } else if f.len() >= 14 {
        format!("{} bytes type {:02x}{:02x}", f.len(), f[12], f[13])
    } else {
        format!("{} bytes", f.len())
    }
}

struct Shared {
    /// The console's MAC address, once it has spoken.
    console: Option<[u8; 6]>,
    /// The host program last heard from on each relayed port.
    peers: HashMap<u16, IpAddr>,
}

/// Where frames for the console go: the inbox of the cable plugged in last.
type ToConsole = Arc<Mutex<SyncSender<Vec<u8>>>>;

/// A LAN running on a host address: the way to plug a new cable into it.
struct Lan {
    to_console: ToConsole,
    from_console: Sender<Vec<u8>>,
    relayed: bool,
}

/// The LANs started, by host address.
static LANS: Mutex<Vec<(Ipv4Addr, Lan)>> = Mutex::new(Vec::new());

/// The console's end of a cable into the LAN relaying on `host`, started now if it is not
/// running yet. A new cable unplugs the last one.
pub fn start(host: Ipv4Addr) -> Result<Cable> {
    let log = std::env::var_os("DCEMU_NET_LOG").is_some();
    let (tx, inbox) = sync_channel::<Vec<u8>>(BACKLOG);
    let mut lans = LANS.lock().unwrap();
    if let Some((_, lan)) = lans.iter().find(|(h, _)| *h == host) {
        *lan.to_console.lock().unwrap() = tx;
        return Ok(Cable { out: lan.from_console.clone(), inbox, log, relayed: lan.relayed });
    }
    let to_console: ToConsole = Arc::new(Mutex::new(tx));
    let (out, from_console) = channel::<Vec<u8>>();
    let shared = Arc::new(Mutex::new(Shared { console: None, peers: HashMap::new() }));
    let mut sockets = HashMap::new();
    for port in PORTS {
        match UdpSocket::bind((host, port)) {
            Ok(s) => sockets.insert(port, s),
            // Another program has the address: no relay at all, not half of one.
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                sockets.clear();
                break;
            }
            Err(e) => return Err(e).with_context(|| format!("binding UDP {host}:{port} for the console's network")),
        };
    }
    let relayed = !sockets.is_empty();
    // Host programs to the console.
    for (&port, s) in &sockets {
        let (s, shared, to_console) = (s.try_clone()?, shared.clone(), to_console.clone());
        std::thread::Builder::new().name(format!("lan-udp-{port}")).spawn(move || {
            let mut buf = vec![0u8; 65536];
            while let Ok((n, from)) = s.recv_from(&mut buf) {
                let mac = {
                    let mut sh = shared.lock().unwrap();
                    sh.peers.insert(port, from.ip());
                    sh.console
                };
                // Until the console has spoken it has no address to send to; a datagram
                // too big for one frame would need IP fragments, which dcload-ip ignores.
                let Some(mac) = mac else { continue };
                if n <= 1472 {
                    let frame = udp_frame(mac, GATEWAY_MAC, GATEWAY_IP, CONSOLE_IP, from.port(), port, &buf[..n]);
                    if log {
                        eprintln!("net: host sent {}", describe(&frame));
                    }
                    if to_console.lock().unwrap().try_send(frame).is_err() && log {
                        eprintln!("net: backlog full, frame dropped");
                    }
                }
            }
        })?;
    }
    // The console to the gateway and the host.
    let to = to_console.clone();
    std::thread::Builder::new().name("lan-gateway".into()).spawn(move || {
        let to_console = to;
        while let Ok(f) = from_console.recv() {
            if log {
                eprintln!("net: console sent {}", describe(&f));
            }
            let reply = gateway(&f, &shared, &sockets);
            if let Some(r) = reply {
                let _ = to_console.lock().unwrap().try_send(r);
            }
        }
    })?;
    lans.push((host, Lan { to_console, from_console: out.clone(), relayed }));
    Ok(Cable { out, inbox, log, relayed })
}

/// What the gateway does with a frame from the console: maybe a frame back.
fn gateway(f: &[u8], shared: &Mutex<Shared>, sockets: &HashMap<u16, UdpSocket>) -> Option<Vec<u8>> {
    if f.len() < 14 {
        return None;
    }
    let src: [u8; 6] = f[6..12].try_into().unwrap();
    shared.lock().unwrap().console = Some(src);
    let ty = u16::from_be_bytes([f[12], f[13]]);
    let p = &f[14..];
    match ty {
        0x0806 if p.len() >= 28 && p[6..8] == [0, 1] => {
            // ARP request: the gateway answers for any address but the console's.
            let target: [u8; 4] = p[24..28].try_into().unwrap();
            if target == CONSOLE_IP {
                return None;
            }
            let mut r = eth(src, GATEWAY_MAC, 0x0806);
            r.extend_from_slice(&[0, 1, 8, 0, 6, 4, 0, 2]);
            r.extend_from_slice(&GATEWAY_MAC);
            r.extend_from_slice(&target);
            r.extend_from_slice(&p[8..14]);
            r.extend_from_slice(&p[14..18]);
            Some(r)
        }
        0x0800 if p.len() >= 28 && p[0] >> 4 == 4 && p[9] == 17 => {
            let ihl = (p[0] & 15) as usize * 4;
            let total = (u16::from_be_bytes([p[2], p[3]]) as usize).min(p.len());
            if total < ihl + 8 {
                return None;
            }
            let dst: [u8; 4] = p[16..20].try_into().unwrap();
            let u = &p[ihl..total];
            let (sport, dport) = (u16::from_be_bytes([u[0], u[1]]), u16::from_be_bytes([u[2], u[3]]));
            let data = &u[8..(u16::from_be_bytes([u[4], u[5]]) as usize).clamp(8, u.len())];
            if dport == 67 {
                return dhcp(data);
            }
            if dst == GATEWAY_IP
                && let Some(s) = sockets.get(&sport)
                && let Some(&ip) = shared.lock().unwrap().peers.get(&sport)
            {
                let _ = s.send_to(data, SocketAddr::new(ip, dport));
            }
            None
        }
        _ => None,
    }
}

/// The gateway's DHCP server: an offer for a discover, an acknowledgement for a request,
/// always 10.0.2.15.
fn dhcp(req: &[u8]) -> Option<Vec<u8>> {
    if req.len() < 240 || req[0] != 1 || req[236..240] != [0x63, 0x82, 0x53, 0x63] {
        return None;
    }
    let mut kind = 0;
    let mut i = 240;
    while i + 1 < req.len() && req[i] != 255 {
        if req[i] == 0 {
            i += 1;
            continue;
        }
        let len = req[i + 1] as usize;
        if req[i] == 53 && len >= 1 && i + 2 < req.len() {
            kind = req[i + 2];
        }
        i += 2 + len;
    }
    let answer = match kind {
        1 => 2, // DISCOVER -> OFFER
        3 => 5, // REQUEST -> ACK
        _ => return None,
    };
    let mut b = vec![0u8; 240];
    b[0] = 2;
    b[1] = 1;
    b[2] = 6;
    b[4..8].copy_from_slice(&req[4..8]); // transaction
    b[10..12].copy_from_slice(&req[10..12]); // flags
    b[16..20].copy_from_slice(&CONSOLE_IP);
    b[20..24].copy_from_slice(&GATEWAY_IP);
    b[28..44].copy_from_slice(&req[28..44]); // client hardware address
    b[236..240].copy_from_slice(&[0x63, 0x82, 0x53, 0x63]);
    b.extend_from_slice(&[53, 1, answer]);
    b.extend_from_slice(&[54, 4]);
    b.extend_from_slice(&GATEWAY_IP);
    b.extend_from_slice(&[51, 4]);
    b.extend_from_slice(&86400u32.to_be_bytes());
    b.extend_from_slice(&[1, 4, 255, 255, 255, 0]);
    b.extend_from_slice(&[3, 4]);
    b.extend_from_slice(&GATEWAY_IP);
    b.push(255);
    b.resize(300, 0);
    // To everyone: the console has no address yet.
    Some(udp_frame([0xFF; 6], GATEWAY_MAC, GATEWAY_IP, [255; 4], 67, 68, &b))
}

fn eth(dst: [u8; 6], src: [u8; 6], ty: u16) -> Vec<u8> {
    let mut f = Vec::with_capacity(1514);
    f.extend_from_slice(&dst);
    f.extend_from_slice(&src);
    f.extend_from_slice(&ty.to_be_bytes());
    f
}

fn sum16(data: &[u8], mut acc: u32) -> u32 {
    let (words, rest) = data.as_chunks::<2>();
    for w in words {
        acc += u16::from_be_bytes(*w) as u32;
    }
    if let [b] = rest {
        acc += (*b as u32) << 8;
    }
    acc
}

fn fold(mut acc: u32) -> u16 {
    while acc >> 16 != 0 {
        acc = (acc & 0xFFFF) + (acc >> 16);
    }
    !(acc as u16)
}

/// An Ethernet frame carrying a UDP datagram, checksums filled in.
fn udp_frame(dmac: [u8; 6], smac: [u8; 6], sip: [u8; 4], dip: [u8; 4], sport: u16, dport: u16, data: &[u8]) -> Vec<u8> {
    let ulen = 8 + data.len();
    let mut f = eth(dmac, smac, 0x0800);
    let mut ip = [0u8; 20];
    ip[0] = 0x45;
    ip[2..4].copy_from_slice(&((20 + ulen) as u16).to_be_bytes());
    ip[8] = 64;
    ip[9] = 17;
    ip[12..16].copy_from_slice(&sip);
    ip[16..20].copy_from_slice(&dip);
    let c = fold(sum16(&ip, 0));
    ip[10..12].copy_from_slice(&c.to_be_bytes());
    f.extend_from_slice(&ip);
    let mut u = Vec::with_capacity(ulen);
    u.extend_from_slice(&sport.to_be_bytes());
    u.extend_from_slice(&dport.to_be_bytes());
    u.extend_from_slice(&(ulen as u16).to_be_bytes());
    u.extend_from_slice(&[0, 0]);
    u.extend_from_slice(data);
    let mut pseudo = Vec::with_capacity(12);
    pseudo.extend_from_slice(&sip);
    pseudo.extend_from_slice(&dip);
    pseudo.extend_from_slice(&[0, 17]);
    pseudo.extend_from_slice(&(ulen as u16).to_be_bytes());
    let mut c = fold(sum16(&u, sum16(&pseudo, 0)));
    if c == 0 {
        c = 0xFFFF;
    }
    u[6..8].copy_from_slice(&c.to_be_bytes());
    f.extend_from_slice(&u);
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_verify() {
        let f = udp_frame([1; 6], [2; 6], GATEWAY_IP, CONSOLE_IP, 1234, 31313, b"hello");
        let ip = &f[14..34];
        assert_eq!(fold(sum16(ip, 0)), 0);
        let u = &f[34..];
        let mut pseudo = Vec::new();
        pseudo.extend_from_slice(&GATEWAY_IP);
        pseudo.extend_from_slice(&CONSOLE_IP);
        pseudo.extend_from_slice(&[0, 17, 0, u.len() as u8]);
        assert_eq!(fold(sum16(u, sum16(&pseudo, 0))), 0);
    }

    /// A second accucast on an address: the first has its ports, and the second still runs.
    #[test]
    fn a_lan_starts_where_its_ports_are_taken() {
        let host = Ipv4Addr::new(127, 0, 77, 1);
        // Another program's socket (a host with only 127.0.0.1 cannot run this).
        let Ok(_other) = UdpSocket::bind((host, PORTS[1])) else { return };
        let mut cable = start(host).unwrap();
        assert!(!cable.relayed);
        // The gateway answers all the same: an ARP request for it.
        let mut arp = vec![0xFF; 6];
        arp.extend_from_slice(&[0, 0xD0, 0xF1, 0, 0, 1]);
        arp.extend_from_slice(&[0x08, 0x06, 0, 1, 8, 0, 6, 4, 0, 1]);
        arp.extend_from_slice(&[0, 0xD0, 0xF1, 0, 0, 1]);
        arp.extend_from_slice(&CONSOLE_IP);
        arp.extend_from_slice(&[0; 6]);
        arp.extend_from_slice(&GATEWAY_IP);
        cable.send(&arp);
        let t0 = std::time::Instant::now();
        let reply = loop {
            if let Some(f) = cable.recv() {
                break f;
            }
            assert!(t0.elapsed().as_secs() < 10, "no answer from the gateway");
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_eq!(reply[12..14], [0x08, 0x06]);
        assert_eq!(reply[6..12], GATEWAY_MAC);
        // And a LAN with the address free relays.
        assert!(start(Ipv4Addr::new(127, 0, 77, 2)).unwrap().relayed);
    }

    #[test]
    fn offers_then_acknowledges() {
        let mut req = vec![0u8; 240];
        req[0] = 1;
        req[4..8].copy_from_slice(&[1, 2, 3, 4]);
        req[28..34].copy_from_slice(&[0, 0xD0, 0xF1, 0, 0, 1]);
        req[236..240].copy_from_slice(&[0x63, 0x82, 0x53, 0x63]);
        req.extend_from_slice(&[53, 1, 1, 255]);
        let f = dhcp(&req).unwrap();
        let b = &f[42..];
        assert_eq!((b[0], &b[4..8], &b[16..20]), (2, &[1u8, 2, 3, 4][..], &CONSOLE_IP[..]));
        assert_eq!(&b[240..243], &[53, 1, 2]);
        let n = req.len();
        req[n - 2] = 3;
        let f = dhcp(&req).unwrap();
        assert_eq!(&f[42 + 240..42 + 243], &[53, 1, 5]);
    }
}
