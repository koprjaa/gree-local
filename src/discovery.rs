// Project: gree-local
// File: src/discovery.rs
// Description: Finds units on the local network with the UDP scan broadcast.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

use crate::device::Info;
use crate::wire::{Cipher, Kind};
use crate::{py, Error};
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

const PORT: u16 = 7000;

/// UDP port the units listen on; `GREE_PORT` exists so tests can use a local fake unit.
pub fn port() -> u16 {
    std::env::var("GREE_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(PORT)
}

/// Broadcast addresses of the non-loopback IPv4 interfaces that have one.
fn broadcast_addresses() -> Vec<Ipv4Addr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(a) if !a.ip.is_loopback() => a.broadcast,
            _ => None,
        })
        .collect()
}

/// Sends the scan packet and collects answers for `wait`. With a target the
/// packet is unicast, otherwise it goes to every interface's broadcast address.
pub fn scan(target: Option<Ipv4Addr>, port: u16, wait: Duration) -> Result<Vec<Info>, Error> {
    let sock = UdpSocket::bind("0.0.0.0:0")?;
    sock.set_broadcast(true)?;
    let targets = target.map_or_else(broadcast_addresses, |t| vec![t]);
    let msg = py::dumps(&json!({"t": "scan"}));
    for t in targets {
        // An unreachable interface must not stop the others.
        let _ = sock.send_to(msg.as_bytes(), (t, port));
    }
    let end = Instant::now() + wait;
    let mut found: Vec<Info> = Vec::new();
    let mut buf = vec![0u8; 65535];
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(found);
        }
        sock.set_read_timeout(Some(left))?;
        let (n, from) = match sock.recv_from(&mut buf) {
            Ok(r) => r,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return Ok(found)
            }
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => continue,
            Err(e) => return Err(e.into()),
        };
        if let Some(info) = parse_answer(&buf[..n], from) {
            remember(&mut found, info);
        }
    }
}

fn parse_answer(data: &[u8], from: SocketAddr) -> Option<Info> {
    let obj: Value = serde_json::from_slice(data).ok()?;
    let enc = obj.get("pack")?.as_str().filter(|s| !s.is_empty())?;
    // greeclimate reads scan answers with the ECB key only.
    let pack = Cipher::generic(Kind::Ecb).decrypt(enc).ok()?;
    let text = |k: &str| {
        pack.get(k)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let mac = text("mac").or(text("cid"))?;
    let IpAddr::V4(ip) = from.ip() else {
        return None;
    };
    let mut info = Info::new(
        &ip.to_string(),
        from.port(),
        mac,
        text("name").unwrap_or(""),
    );
    info.brand = text("brand").map(Into::into);
    info.model = text("model").map(Into::into);
    info.version = text("ver").map(Into::into);
    Some(info)
}

/// Same unit answering twice (equal apart from its address) is listed once,
/// with the newest address.
fn remember(found: &mut Vec<Info>, info: Info) {
    let same = |a: &Info| {
        a.mac == info.mac
            && a.name == info.name
            && a.brand == info.brand
            && a.model == info.model
            && a.version == info.version
    };
    match found.iter_mut().find(|a| same(a)) {
        Some(old) => {
            old.ip = info.ip;
            old.port = info.port;
        }
        None => found.push(info),
    }
}
