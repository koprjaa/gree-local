// Project: gree-local
// File: src/bin/eye-scan.rs
// Description: Prints Teltonika EYE Sensor readings as JSON lines (for the systemd journal).
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

//! Usage: eye-scan [interval_s=60] [hci=0]

#[cfg(target_os = "linux")]
fn main() {
    use gree_local::{eye, hci};
    use std::collections::HashMap;
    use std::io::Write;
    use std::time::{Duration, Instant};

    let mut args = std::env::args().skip(1);
    let interval =
        Duration::from_secs_f64(args.next().and_then(|a| a.parse().ok()).unwrap_or(60.0));
    let dev: u16 = args.next().and_then(|a| a.parse().ok()).unwrap_or(0);
    let scanner = match hci::Scanner::open(dev) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot open hci{dev}: {e}");
            std::process::exit(1);
        }
    };
    let mut last: HashMap<String, Instant> = HashMap::new();
    let mut buf = [0u8; 300];
    loop {
        let n = match scanner.recv(&mut buf) {
            Ok(n) => n,
            Err(e) => {
                eprintln!("read error: {e}");
                std::process::exit(1);
            }
        };
        let pkt = &buf[..n];
        if pkt.len() < 5 || pkt[1] != hci::LE_META || pkt[3] != hci::LE_ADV_REPORT {
            continue;
        }
        let reports = match hci::reports(pkt) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("bad packet {}: {e}", hex(pkt));
                continue;
            }
        };
        for r in reports {
            for (typ, val) in hci::ad_structures(r.data) {
                if typ != 0xFF
                    || val.len() < 2
                    || u16::from_le_bytes([val[0], val[1]]) != eye::COMPANY_ID
                {
                    continue;
                }
                let reading = match eye::parse(&val[2..]) {
                    Ok(Some(x)) => x,
                    Ok(None) => continue,
                    Err(e) => {
                        eprintln!("bad packet {}: {e}", hex(pkt));
                        continue;
                    }
                };
                if last.get(&r.addr).is_some_and(|t| t.elapsed() < interval) {
                    continue;
                }
                last.insert(r.addr.clone(), Instant::now());
                let mut line = serde_json::json!({"mac": r.addr, "rssi": r.rssi});
                if let (Some(obj), Ok(serde_json::Value::Object(rest))) =
                    (line.as_object_mut(), serde_json::to_value(&reading))
                {
                    obj.extend(rest);
                }
                let mut out = std::io::stdout().lock();
                let _ = writeln!(out, "{line}");
                let _ = out.flush();
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("eye-scan needs Linux (raw HCI sockets)");
    std::process::exit(1);
}
