// Project: gree-local
// File: tests/differential.rs
// Description: Replay observations recorded from the original Python tool against the Rust one.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

mod common;

use common::{Mock, KEY, MAC};
use gree_local::cli;
use gree_local::device::{enum_name, temp_record, State};
use gree_local::wire::{Cipher, Kind};
use gree_local::{coerce, CoerceError, Coerced};
use serde_json::{json, Map, Value};
use std::process::Command;

fn rows(text: &str) -> Vec<Value> {
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// Replaces "2026-10-21T10:11:12" style stamps, which differ between runs.
fn normalize(text: &str) -> String {
    let b = text.as_bytes();
    let shape = b"dddd-dd-ddXdd:dd:dd";
    let fits = |i: usize| {
        i + shape.len() <= b.len()
            && shape.iter().enumerate().all(|(k, s)| match s {
                b'd' => b[i + k].is_ascii_digit(),
                b'X' => b[i + k] == b'T' || b[i + k] == b' ',
                c => b[i + k] == *c,
            })
    };
    let mut out = String::new();
    let mut i = 0;
    while i < text.len() {
        if fits(i) {
            out.push_str("<TS>");
            i += shape.len();
        } else {
            let c = text[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

#[test]
fn ciphers_match_greeclimate() {
    for row in rows(include_str!("fixtures/cipher.jsonl")) {
        let kind = if row["kind"] == "ecb" {
            Kind::Ecb
        } else {
            Kind::Gcm
        };
        let cipher = Cipher::with_key(kind, row["key"].as_str().unwrap());
        let enc = row["enc"].as_str().unwrap();
        if row.get("decrypt_only").is_none() {
            let plain: Value = serde_json::from_str(row["plain"].as_str().unwrap()).unwrap();
            let (got, tag) = cipher.encrypt(&plain).unwrap();
            assert_eq!(got, enc, "{row}");
            assert_eq!(
                tag.map(Value::String).unwrap_or(Value::Null),
                row["tag"],
                "{row}"
            );
        }
        let dec = cipher.decrypt(enc).unwrap();
        assert_eq!(
            gree_local::py::dumps(&dec),
            row["dec"].as_str().unwrap(),
            "{row}"
        );
    }
}

#[test]
fn temperature_conversion_matches_greeclimate() {
    let num = |v: &Value| v.as_i64();
    for row in rows(include_str!("fixtures/temps.jsonl")) {
        let row = row.as_array().unwrap();
        if row[0] == "rec" {
            assert_eq!(
                temp_record(num(&row[1]).unwrap()),
                (num(&row[2]).unwrap(), num(&row[3]).unwrap())
            );
            continue;
        }
        let mut st = State::new();
        for (key, v) in [
            ("TemUn", &row[1]),
            ("SetTem", &row[3]),
            ("TemRec", &row[4]),
            ("TemSen", &row[5]),
        ] {
            if !v.is_null() {
                st.props.insert(key.into(), v.clone());
            }
        }
        st.version = row[2].as_str().map(Into::into);
        let show = |r: Result<Option<i64>, String>| match r {
            Ok(t) => json!(t),
            Err(_) => json!("ERR"),
        };
        assert_eq!(show(st.target_temperature()), row[6], "{row:?}");
        assert_eq!(show(st.current_temperature()), row[7], "{row:?}");
    }
}

#[test]
fn coerce_matches_python() {
    for row in rows(include_str!("fixtures/coerce.jsonl")) {
        let (prop, raw) = (row[0].as_str().unwrap(), row[1].as_str().unwrap());
        let expected = &row[2];
        let got = match coerce(prop, raw) {
            Ok(Coerced::Bool(b)) => json!(["ok", "bool", b]),
            Ok(Coerced::Int(n)) => json!(["ok", "int", n]),
            Ok(Coerced::Enum(class, n)) => json!(["ok", class, n]),
            Err(CoerceError::Exit(msg)) => json!(["exit", msg]),
            Err(CoerceError::Value) => json!(["err"]),
        };
        assert_eq!(&got, expected, "{prop}={raw:?}");
    }
}

#[test]
fn cli_matches_argparse() {
    for row in rows(include_str!("fixtures/cli.jsonl")) {
        let argv: Vec<String> = row["argv"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap().into())
            .collect();
        match cli::parse(&argv) {
            Ok(a) => {
                let got = json!({"temp": a.temp, "mode": a.mode, "fan": a.fan, "off": a.off, "on": a.on, "set": a.set,
                    "name": a.name, "ip": a.ip, "list": a.list, "status": a.status, "log": a.log,
                    "settime": a.settime, "rebind": a.rebind});
                assert_eq!(got, row["ns"], "{argv:?}");
                assert_eq!(row["code"], 0);
            }
            Err(e) => {
                assert_eq!(json!(e.code), row["code"], "{argv:?}");
                assert_eq!(json!(e.stdout), row["stdout"], "{argv:?}");
                assert_eq!(json!(e.stderr), row["stderr"], "{argv:?}");
            }
        }
    }
}

#[test]
fn enum_name_falls_back_to_raw_value() {
    assert_eq!(
        enum_name(gree_local::device::MODES, Some(&json!(4))),
        "Heat"
    );
    assert_eq!(
        enum_name(gree_local::device::MODES, Some(&json!(999))),
        "999"
    );
    assert_eq!(enum_name(gree_local::device::MODES, None), "None");
}

#[test]
fn commands_match_python_packet_for_packet() {
    for row in rows(include_str!("fixtures/run.jsonl")) {
        let name = row["name"].as_str().unwrap();
        let state: Map<String, Value> = row["state"].as_object().unwrap().clone();
        let dir = tempfile::tempdir().unwrap();
        let mock = Mock::start(Cipher::with_key(Kind::Gcm, KEY), state, "unused");
        std::fs::write(
            dir.path().join("device.json"),
            gree_local::py::dumps(&json!({"ip": "127.0.0.1", "port": mock.port, "mac": MAC, "name": "Loznice", "key": KEY})),
        )
        .unwrap();
        if let Some(pre) = row["log_pre"].as_str() {
            std::fs::write(dir.path().join("temperatures.csv"), pre).unwrap();
        }
        let out = Command::new(env!("CARGO_BIN_EXE_gree-ac"))
            .args(
                row["argv"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|a| a.as_str().unwrap()),
            )
            .env("GREE_DIR", dir.path())
            .output()
            .unwrap();
        let received = mock.finish();

        assert_eq!(
            normalize(&String::from_utf8_lossy(&out.stdout)),
            row["stdout"],
            "{name}: stdout"
        );
        assert_eq!(
            i64::from(out.status.code().unwrap()),
            row["code"].as_i64().unwrap(),
            "{name}: exit code"
        );
        if let Some(expected) = row["stderr"].as_str() {
            assert_eq!(
                String::from_utf8_lossy(&out.stderr),
                expected,
                "{name}: stderr"
            );
        }
        let log = std::fs::read_to_string(dir.path().join("temperatures.csv")).ok();
        assert_eq!(
            log.as_deref()
                .map(normalize)
                .map(Value::String)
                .unwrap_or(Value::Null),
            row["log"],
            "{name}: log"
        );

        let expected = row["packets"].as_array().unwrap();
        assert_eq!(received.len(), expected.len(), "{name}: packet count");
        for (got, want) in received.iter().zip(expected) {
            let plain = got.plaintext.as_deref().unwrap();
            assert_eq!(
                normalize(plain),
                want["plaintext"].as_str().unwrap(),
                "{name}: plaintext"
            );
            if !plain.contains("\"time\"") {
                assert_eq!(
                    got.datagram,
                    want["datagram"].as_str().unwrap(),
                    "{name}: datagram"
                );
            }
        }
    }
}

#[test]
fn pairing_matches_python_and_keeps_the_key_out_of_the_logs() {
    for row in rows(include_str!("fixtures/discovery.jsonl")) {
        let kind = if row["kind"] == "ecb" {
            Kind::Ecb
        } else {
            Kind::Gcm
        };
        let devkey = row["devkey"].as_str().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mock = Mock::start(Cipher::generic(kind), Map::new(), devkey);
        let out = Command::new(env!("CARGO_BIN_EXE_gree-ac"))
            .args(["--ip", "127.0.0.1", "--list"])
            .env("GREE_DIR", dir.path())
            .env("GREE_PORT", mock.port.to_string())
            .output()
            .unwrap();
        let received = mock.finish();

        assert_eq!(out.status.code(), Some(0));
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            row["stdout"].as_str().unwrap()
        );
        // The Python tool printed the new device key to stderr (see "stderr_leaks_key").
        assert_eq!(row["stderr_leaks_key"], true);
        assert!(!String::from_utf8_lossy(&out.stderr).contains(devkey));
        assert!(!String::from_utf8_lossy(&out.stdout).contains(devkey));

        let cache: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.path().join("device.json")).unwrap())
                .unwrap();
        let mut want: Value = serde_json::from_str(row["cache"].as_str().unwrap()).unwrap();
        want["port"] = json!(received_port(&cache));
        let mut got = cache.clone();
        if kind == Kind::Ecb {
            // Intentional: the cache records the cipher so ECB units work from the cache.
            assert_eq!(
                got.as_object_mut().unwrap().remove("cipher"),
                Some(json!("ecb"))
            );
        }
        assert_eq!(got, want);

        // Intentional: greeclimate fires a state request ("i": 0) right after the bind; its answer is
        // never used, so the Rust tool does not send it.
        let want_packets: Vec<&Value> = row["packets"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| !p["datagram"].as_str().unwrap().contains("\"i\": 0"))
            .collect();
        assert_eq!(received.len(), want_packets.len());
        for (got, want) in received.iter().zip(want_packets) {
            assert_eq!(got.datagram, want["datagram"].as_str().unwrap());
            assert_eq!(got.plaintext.as_deref(), want["plaintext"].as_str());
        }
    }
}

fn received_port(cache: &Value) -> u64 {
    cache["port"].as_u64().unwrap()
}
