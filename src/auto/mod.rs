// Project: gree-local
// File: src/auto/mod.rs
// Description: Inputs and state of the automation: presence, room sensor, weather, state file.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

pub mod rules;

use chrono::NaiveDateTime;
use rules::TIME_FMT;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::net::UdpSocket;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

pub type State = Map<String, Value>;

/// Missing or unreadable state starts empty.
pub fn load(path: &Path) -> State {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// A run takes 6-15 s, and the web UI may set a manual pause meanwhile.
/// A still-valid `manual_until` on disk is therefore kept; the write is atomic.
pub fn save(path: &Path, st: &mut State, now: NaiveDateTime) -> std::io::Result<()> {
    if let Some(Value::String(mu)) = load(path).get("manual_until") {
        if NaiveDateTime::parse_from_str(mu, TIME_FMT).is_ok_and(|t| t > now) {
            st.insert("manual_until".into(), Value::String(mu.clone()));
        }
    }
    write_atomic(path, st)
}

/// Writes the state without merging (the UI needs to be able to delete the pause).
pub fn write_atomic(path: &Path, st: &State) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(serde_json::to_string(st)?.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

/// `manual_until` if it lies in the future.
pub fn manual_until(st: &State, now: NaiveDateTime) -> Option<String> {
    let mu = st.get("manual_until")?.as_str()?;
    let t = NaiveDateTime::parse_from_str(mu, TIME_FMT).ok()?;
    (t > now).then(|| mu.to_string())
}

/// Which phones are on the LAN. `arping` would need CAP_NET_RAW; a UDP poke to port 9
/// makes the kernel ARP the address, and the neighbour state tells the truth afterwards.
pub fn presence(phones: &BTreeMap<String, String>) -> Vec<String> {
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        for ip in phones.keys() {
            let _ = sock.send_to(&[0], (ip.as_str(), 9));
        }
    }
    std::thread::sleep(Duration::from_secs(6));
    let out = Command::new("ip")
        .arg("neigh")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    present_from_neigh(&out, phones)
}

pub fn present_from_neigh(out: &str, phones: &BTreeMap<String, String>) -> Vec<String> {
    let mut state: BTreeMap<&str, &str> = BTreeMap::new();
    for line in out.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if let (Some(ip), Some(st)) = (parts.first(), parts.last()) {
            if phones.contains_key(*ip) {
                state.insert(ip, st);
            }
        }
    }
    phones
        .iter()
        .filter(|(ip, _)| {
            matches!(
                state.get(ip.as_str()),
                Some(&"REACHABLE" | &"DELAY" | &"PROBE")
            )
        })
        .map(|(_, name)| name.clone())
        .collect()
}

/// Latest room reading from the eye-scan journal: (temperature, humidity).
pub fn eye_room(unit: &str, mac: &str) -> Option<(f64, Option<f64>)> {
    let out = Command::new("journalctl")
        .args(["-u", unit, "-o", "cat", "--no-pager", "-q", "--since"])
        .arg(format!("-{}min", rules::EYE_MAX_AGE_MIN))
        .output()
        .ok()?;
    eye_from_journal(&String::from_utf8_lossy(&out.stdout), mac)
}

/// Accepts both the current keys and those of the old Python scanner.
pub fn eye_from_journal(text: &str, mac: &str) -> Option<(f64, Option<f64>)> {
    text.lines().rev().find_map(|line| {
        let r: Value = serde_json::from_str(line).ok()?;
        if r.get("mac")?.as_str()? != mac {
            return None;
        }
        let t = r.get("temp_c").or_else(|| r.get("teplota_c"))?.as_f64()?;
        let rh = r
            .get("rh_pct")
            .or_else(|| r.get("vlhkost_pct"))
            .and_then(Value::as_f64);
        Some((t, rh))
    })
}

/// Daily mean outdoor temperature from Open-Meteo, fetched once a day and cached in the state.
/// On failure the last known value is used, however old. Returns (value, error).
pub fn outdoor_mean(
    st: &mut State,
    now: NaiveDateTime,
    lat: f64,
    lon: f64,
) -> (Option<f64>, Option<String>) {
    let today = now.date().to_string();
    let cached = st.get("wx").cloned().unwrap_or(Value::Null);
    if cached.get("date").and_then(Value::as_str) == Some(today.as_str()) {
        return (cached.get("t").and_then(Value::as_f64), None);
    }
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat}&longitude={lon}\
         &daily=temperature_2m_mean&timezone=Europe%2FPrague&forecast_days=1"
    );
    let fetched = ureq::get(&url)
        .config()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .call()
        .map_err(|e| e.to_string())
        .and_then(|mut r| {
            r.body_mut()
                .read_to_string()
                .map_err(|e| e.to_string())
                .and_then(|s| serde_json::from_str::<Value>(&s).map_err(|e| e.to_string()))
        })
        .and_then(|v| {
            v["daily"]["temperature_2m_mean"][0]
                .as_f64()
                .ok_or_else(|| "no temperature_2m_mean in reply".to_string())
        });
    match fetched {
        Ok(t) => {
            st.insert("wx".into(), serde_json::json!({"date": today, "t": t}));
            (Some(t), None)
        }
        Err(e) => (
            cached.get("t").and_then(Value::as_f64),
            Some(format!(
                "weather: {e}, using {} from {}",
                cached.get("t").unwrap_or(&Value::Null),
                cached.get("date").unwrap_or(&Value::Null)
            )),
        ),
    }
}

/// Appends a timestamped line and keeps the file under 2 MB (last 5000 lines).
pub fn log(path: &Path, now: NaiveDateTime, msg: &str) {
    let line = format!("{}  {msg}", now.format("%Y-%m-%d %H:%M:%S"));
    println!("{line}");
    let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let _ = writeln!(f, "{line}");
    if fs::metadata(path).is_ok_and(|m| m.len() > 2_000_000) {
        if let Ok(text) = fs::read_to_string(path) {
            let lines: Vec<&str> = text.lines().collect();
            let keep = lines[lines.len().saturating_sub(5000)..].join("\n") + "\n";
            let _ = fs::write(path, keep);
        }
    }
}
