// Project: gree-local
// File: src/bin/gree-watch.rs
// Description: Watchdog for the machine running the automation; puts the unit into Auto when that machine is down.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

//! Runs from cron on a second device (a Turris router here) every 5 minutes.
//! When the automation host fails 3 checks in a row (15 min), the unit goes to Auto
//! so it does not stay stuck in, say, Dry, and a notification is sent through the
//! router's notifier. When the host answers again, another notification goes out
//! and the automation takes the mode back by itself within a minute.
//!
//! Usage: gree-watch [--config config.toml] [--test]
//! `--test` reads the unit and sends a test notification, switching nothing.

use gree_local::config::Config;
use serde_json::{json, Value};
use std::process::{Command, ExitCode};

const FAIL_LIMIT: i64 = 3;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = match Config::from_args(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("config: {e}");
            return ExitCode::FAILURE;
        }
    };
    let Some(w) = cfg.watch.clone() else {
        eprintln!("config: missing [watch] section");
        return ExitCode::FAILURE;
    };
    let unit = cfg.unit();

    if args.iter().any(|a| a == "--test") {
        println!(
            "host alive: {}, unit: {:?}",
            host_alive(&w.host),
            unit.get(&["Pow", "Mod", "SetTem"])
        );
        notify("AC watchdog test: notifications work.");
        return ExitCode::SUCCESS;
    }

    let mut st: Value = std::fs::read(&w.state)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({"fails": 0}));
    if host_alive(&w.host) {
        if st["tripped"].as_bool() == Some(true) {
            notify("The automation host is back, it takes over the AC mode by itself.");
        }
        st = json!({"fails": 0});
    } else {
        let fails = st["fails"].as_i64().unwrap_or(0) + 1;
        st["fails"] = json!(fails);
        if fails >= FAIL_LIMIT && st["tripped"].as_bool() != Some(true) {
            let res = match unit.set(&[("Mod", 0), ("Tur", 0), ("SvSt", 0)]) {
                Ok(applied) => format!("unit switched to Auto ({})", Value::Object(applied)),
                Err(e) => format!("switching the unit FAILED: {e}"),
            };
            notify(&format!(
                "The automation host has not answered for 15 min, {res}."
            ));
            st["tripped"] = json!(true);
        }
    }
    if let Err(e) = std::fs::write(&w.state, st.to_string()) {
        eprintln!("{}: {e}", w.state.display());
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// The automation host runs a DNS resolver (Pi-hole); its firewall blocks everything else from here.
fn host_alive(host: &str) -> bool {
    Command::new("nslookup")
        .args(["example.com", host])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Turris OS notification (e-mail per the router's settings).
fn notify(msg: &str) {
    let _ = Command::new("create_notification")
        .args(["-s", "error", msg, msg]) // message in Czech and English slots
        .status();
    let _ = Command::new("notifier").status();
}
