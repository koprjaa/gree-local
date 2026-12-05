// Project: gree-local
// File: src/unit.rs
// Description: One request, one reply: read and write columns of a paired unit (GCM firmware).
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

use crate::wire::{Cipher, Kind};
use serde_json::{json, Map, Value};
use std::net::UdpSocket;
use std::time::Duration;

/// A unit that is already paired: its address, MAC and device key.
#[derive(Clone, Debug)]
pub struct Unit {
    pub ip: String,
    pub port: u16,
    pub mac: String,
    cipher: Cipher,
}

impl Unit {
    pub fn new(ip: &str, mac: &str, key: &str) -> Self {
        Unit {
            ip: ip.to_string(),
            port: 7000,
            mac: mac.to_string(),
            cipher: Cipher::with_key(Kind::Gcm, key),
        }
    }

    /// Sends one encrypted payload and returns the decrypted reply. The tag is verified.
    pub fn send(&self, payload: &Value, timeout: Duration) -> Result<Value, String> {
        let (pack, tag) = self.cipher.encrypt(payload)?;
        let msg = json!({"cid": "app", "i": 0, "t": "pack", "uid": 0, "tcid": self.mac,
                         "pack": pack, "tag": tag});
        let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
        sock.set_read_timeout(Some(timeout))
            .map_err(|e| e.to_string())?;
        sock.send_to(
            crate::py::dumps(&msg).as_bytes(),
            (self.ip.as_str(), self.port),
        )
        .map_err(|e| e.to_string())?;
        let mut buf = [0u8; 8192];
        let n = sock.recv(&mut buf).map_err(|e| e.to_string())?;
        let reply: Value = serde_json::from_slice(&buf[..n]).map_err(|e| e.to_string())?;
        let pack = reply["pack"].as_str().ok_or("reply without pack")?;
        let tag = reply["tag"].as_str().ok_or("reply without tag")?;
        self.cipher.decrypt_verified(pack, tag)
    }

    /// Reads the given columns.
    pub fn get(&self, cols: &[&str]) -> Result<Map<String, Value>, String> {
        let r = self.send(
            &json!({"t": "status", "mac": self.mac, "cols": cols}),
            Duration::from_secs(15),
        )?;
        let names = r["cols"].as_array().ok_or("status reply without cols")?;
        let vals = r["dat"].as_array().ok_or("status reply without dat")?;
        Ok(names
            .iter()
            .zip(vals)
            .filter_map(|(k, v)| Some((k.as_str()?.to_string(), v.clone())))
            .collect())
    }

    /// Writes columns and returns what the unit says it applied.
    /// `Buzzer_ON_OFF: 1` rides along with every command: the unit does not keep it and beeps otherwise.
    pub fn set(&self, vals: &[(&str, i64)]) -> Result<Map<String, Value>, String> {
        let mut opt: Vec<&str> = vals.iter().map(|(k, _)| *k).collect();
        let mut p: Vec<i64> = vals.iter().map(|(_, v)| *v).collect();
        if !opt.contains(&"Buzzer_ON_OFF") {
            opt.push("Buzzer_ON_OFF");
            p.push(1);
        }
        let r = self.send(
            &json!({"t": "cmd", "mac": self.mac, "opt": opt, "p": p}),
            Duration::from_secs(15),
        )?;
        // firmware V3.4.M answers in "p", other versions in "val"
        let applied = match r.get("val") {
            Some(Value::Array(a)) => a.clone(),
            _ => r["p"].as_array().cloned().unwrap_or_default(),
        };
        let names = r["opt"].as_array().cloned().unwrap_or_default();
        Ok(names
            .iter()
            .zip(applied)
            .filter_map(|(k, v)| Some((k.as_str()?.to_string(), v)))
            .collect())
    }
}
