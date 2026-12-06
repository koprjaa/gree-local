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

    let st: Value = std::fs::read(&w.state)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({"fails": 0}));
    let (st, msg) = step(st, host_alive(&w.host), || {
        unit.set(&[("Mod", 0), ("Tur", 0), ("SvSt", 0)])
            .map(|applied| Value::Object(applied).to_string())
    });
    if let Some(msg) = msg {
        notify(&msg);
    }
    if let Err(e) = std::fs::write(&w.state, st.to_string()) {
        eprintln!("{}: {e}", w.state.display());
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// One check: the new state and the notification to send, if any.
/// `switch` puts the unit into Auto and returns what the unit applied.
fn step(
    mut st: Value,
    alive: bool,
    switch: impl FnOnce() -> Result<String, String>,
) -> (Value, Option<String>) {
    if alive {
        // after a failed switch too: that one was reported
        let reported =
            st["tripped"].as_bool() == Some(true) || st["fails"].as_i64() >= Some(FAIL_LIMIT);
        let msg = reported.then(|| {
            "The automation host is back, it takes over the AC mode by itself.".to_string()
        });
        return (json!({"fails": 0}), msg);
    }
    let fails = st["fails"].as_i64().unwrap_or(0) + 1;
    st["fails"] = json!(fails);
    let mut msg = None;
    if fails >= FAIL_LIMIT && st["tripped"].as_bool() != Some(true) {
        // Only a switch that worked counts: after a Wi-Fi dropout it is tried again
        // every check, the failure is reported only the first time.
        match switch() {
            Ok(applied) => {
                msg = Some(format!(
                    "The automation host has not answered for {} min, unit switched to Auto ({applied}).",
                    fails * 5
                ));
                st["tripped"] = json!(true);
            }
            Err(e) if fails == FAIL_LIMIT => {
                msg = Some(format!(
                    "The automation host has not answered for 15 min, switching the unit FAILED: {e}. Trying again every 5 min."
                ));
            }
            Err(_) => {}
        }
    }
    (st, msg)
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
        .args(["-s", "error", msg])
        .status();
    let _ = Command::new("notifier").status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_switch_is_tried_again_on_the_next_check() {
        let mut st = json!({"fails": 0});
        for _ in 0..FAIL_LIMIT {
            st = step(st, false, || Err("timed out".into())).0;
        }
        let mut called = false;
        let (st, _) = step(st, false, || {
            called = true;
            Ok("{}".into())
        });
        assert!(called, "the unit must be switched once the Wi-Fi is back");
        assert_eq!(st["tripped"], json!(true));
    }

    #[test]
    fn a_failed_switch_is_reported_only_once() {
        let mut st = json!({"fails": 0});
        let mut msgs = 0;
        for _ in 0..FAIL_LIMIT + 3 {
            let (next, msg) = step(st, false, || Err("timed out".into()));
            st = next;
            msgs += usize::from(msg.is_some());
        }
        assert_eq!(msgs, 1);
        assert_ne!(st["tripped"], json!(true));
    }

    #[test]
    fn a_switch_that_worked_is_not_repeated_and_the_return_is_reported() {
        let mut st = json!({"fails": 0});
        let mut calls = 0;
        for _ in 0..FAIL_LIMIT + 2 {
            st = step(st, false, || {
                calls += 1;
                Ok("{}".into())
            })
            .0;
        }
        assert_eq!(calls, 1);
        let (st, msg) = step(st, true, || unreachable!());
        assert!(msg.is_some());
        assert_eq!(st, json!({"fails": 0}));
    }
}
