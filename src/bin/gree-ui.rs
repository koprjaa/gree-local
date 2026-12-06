// Project: gree-local
// File: src/bin/gree-ui.rs
// Description: Web control for the unit on the LAN: status, manual changes, pause and resume of the automation.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

//! Usage: gree-ui [--config config.toml]
//!
//! A manual change pauses the automation for `HOLD_HOURS` (it writes `manual_until`
//! into the state file that gree-auto reads). There is no authentication: bind it
//! to a trusted network only.

use chrono::{Duration, Local, NaiveDateTime};
use gree_local::auto::rules::{self, Season, TIME_FMT};
use gree_local::auto::{self, State};
use gree_local::config::{AutoCfg, Config};
use serde_json::{json, Map, Value};
use std::io::Read;
use tiny_http::{Header, Method, Request, Response, Server};

const PAGE: &str = include_str!("gree-ui.html");
const ICON_SVG: &str = include_str!("gree-ui-icon.svg");
const ICON_64: &[u8] = include_bytes!("gree-ui-icon-64.png");
const ICON_180: &[u8] = include_bytes!("gree-ui-icon-180.png");
const HOLD_HOURS: i64 = 2;
const COLS: [&str; 7] = ["Pow", "Mod", "SetTem", "SvSt", "Tur", "TemSen", "Lig"];
const TEMP_MIN: i64 = 16;
const TEMP_MAX: i64 = 30;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = Config::from_args(&args).unwrap_or_else(|e| {
        eprintln!("config: {e}");
        std::process::exit(1)
    });
    let Some(ac) = cfg.auto.clone() else {
        eprintln!("config: missing [auto] section (state and log paths)");
        std::process::exit(1)
    };
    let ui = cfg
        .ui
        .clone()
        .unwrap_or_else(|| toml::from_str("").expect("empty table gives defaults"));
    let page = PAGE.replace("{{TITLE}}", &escape(&ui.title));
    let server = Server::http(&ui.listen).unwrap_or_else(|e| {
        eprintln!("cannot listen on {}: {e}", ui.listen);
        std::process::exit(1)
    });
    // One request at a time: the unit is a single UDP endpoint, parallel queries would mix up replies.
    for req in server.incoming_requests() {
        handle(req, &cfg, &ac, &page);
    }
}

fn handle(mut req: Request, cfg: &Config, ac: &AutoCfg, page: &str) {
    let path = req.url().to_string();
    let method = req.method().clone();
    // CSRF: a foreign page can POST text/plain without a preflight, but not application/json
    let json_body = req.headers().iter().any(|h| {
        h.field.equiv("Content-Type")
            && h.value
                .as_str()
                .to_ascii_lowercase()
                .starts_with("application/json")
    });
    let (code, ctype, body) = match (method, path.as_str()) {
        (Method::Post, _) if !json_body => (
            415,
            "text/plain; charset=utf-8",
            "Content-Type must be application/json".into(),
        ),
        (Method::Get, p) if p == "/" || p.starts_with("/?") => {
            (200, "text/html; charset=utf-8", page.to_string())
        }
        (Method::Get, "/icon.svg") => {
            return respond(req, 200, "image/svg+xml", ICON_SVG.as_bytes().to_vec());
        }
        (Method::Get, "/icon-64.png" | "/favicon.ico") => {
            return respond(req, 200, "image/png", ICON_64.to_vec());
        }
        (Method::Get, "/apple-touch-icon.png" | "/apple-touch-icon-precomposed.png") => {
            return respond(req, 200, "image/png", ICON_180.to_vec());
        }
        (Method::Get, "/api/state") => json_reply(snapshot(cfg, ac)),
        (Method::Post, "/api/auto") => {
            set_hold(ac, 0);
            json_reply(snapshot(cfg, ac))
        }
        (Method::Post, "/api/set") => {
            let mut raw = String::new();
            let _ = req.as_reader().take(64 * 1024).read_to_string(&mut raw);
            json_reply(set(cfg, ac, &raw))
        }
        _ => (404, "text/plain; charset=utf-8", "not found".into()),
    };
    let resp = Response::from_string(body)
        .with_status_code(code)
        .with_header(header("Content-Type", ctype))
        .with_header(header("Cache-Control", "no-store"));
    let _ = req.respond(resp);
}

/// Static assets; they change only with a new build, so the browser may cache them for a day.
fn respond(req: Request, code: u16, ctype: &str, body: Vec<u8>) {
    let resp = Response::from_data(body)
        .with_status_code(code)
        .with_header(header("Content-Type", ctype))
        .with_header(header("Cache-Control", "public, max-age=86400"));
    let _ = req.respond(resp);
}

fn header(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("static header")
}

fn json_reply(r: Result<Value, (u16, String)>) -> (u16, &'static str, String) {
    let (code, v) = match r {
        Ok(v) => (200, v),
        Err((code, err)) => (code, json!({"ok": false, "err": err})),
    };
    (code, "application/json; charset=utf-8", v.to_string())
}

fn set(cfg: &Config, ac: &AutoCfg, raw: &str) -> Result<Value, (u16, String)> {
    let body: Map<String, Value> = if raw.trim().is_empty() {
        Map::new()
    } else {
        serde_json::from_str(raw).map_err(|_| (400, "invalid JSON".to_string()))?
    };
    let mut vals: Vec<(&str, i64)> = COLS
        .iter()
        .filter_map(|k| {
            let v = body.get(*k)?;
            v.as_i64()
                .or_else(|| v.as_f64().map(|f| f as i64))
                .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
                .map(|v| (*k, v))
        })
        .collect();
    if vals.is_empty() {
        return Err((400, "nothing to set".into()));
    }
    for (k, v) in vals.iter_mut() {
        if *k == "SetTem" {
            *v = (*v).clamp(TEMP_MIN, TEMP_MAX);
        }
    }
    cfg.unit().set(&vals).map_err(|e| (502, e))?;
    set_hold(ac, HOLD_HOURS);
    snapshot(cfg, ac)
}

fn now() -> NaiveDateTime {
    Local::now().naive_local()
}

/// Pauses the automation for `hours`, or resumes it with 0. Written without merging, so a pause can be deleted.
fn set_hold(ac: &AutoCfg, hours: i64) {
    let mut st = auto::load(&ac.state);
    if hours > 0 {
        let until = now() + Duration::hours(hours);
        st.insert(
            "manual_until".into(),
            json!(until.format(TIME_FMT).to_string()),
        );
    } else {
        st.remove("manual_until");
    }
    let _ = auto::write_atomic(&ac.state, &st);
}

fn season_of(st: &State) -> Season {
    match st.get("season").and_then(Value::as_str) {
        Some("winter" | "zima") => Season::Winter,
        Some("transition" | "prechod") => Season::Transition,
        _ => Season::Summer,
    }
}

/// What the automation would do right now, with the same rules as gree-auto.
fn auto_target(st: &State) -> (f64, bool, String) {
    let now = now();
    let home = st.get("home").and_then(Value::as_bool).unwrap_or(true);
    let evening = rules::is_evening(now);
    let sez = season_of(st);
    let (mode, target, _) = rules::plan(
        sez,
        home,
        evening,
        st.get("room").and_then(Value::as_f64),
        st.get("mode").and_then(Value::as_i64),
        rules::is_dry_slot(now, home),
        st.get("dry_ok").and_then(Value::as_bool).unwrap_or(true),
        st.get("wx")
            .and_then(|w| w.get("t"))
            .and_then(Value::as_f64),
    );
    let mode_name = match mode {
        rules::MODE_COOL => "cooling",
        rules::MODE_DRY => "drying",
        rules::MODE_HEAT => "heating",
        _ => "auto",
    };
    let why_tail = if mode == rules::MODE_DRY || !home {
        "nobody home"
    } else if evening {
        "home, evening"
    } else {
        "home, day"
    };
    let season = match sez {
        Season::Summer => "Summer",
        Season::Transition => "Spring or autumn",
        Season::Winter => "Winter",
    };
    (target, home, format!("{season}, {mode_name}, {why_tail}"))
}

fn last_log_line(ac: &AutoCfg) -> String {
    std::fs::read_to_string(&ac.log)
        .ok()
        .and_then(|t| {
            t.lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .map(|l| l.trim().to_string())
        })
        .unwrap_or_default()
}

fn snapshot(cfg: &Config, ac: &AutoCfg) -> Result<Value, (u16, String)> {
    let cur = cfg.unit().get(&COLS).map_err(|e| (502, e))?;
    let st = auto::load(&ac.state);
    let until = auto::manual_until(&st, now())
        .and_then(|u| NaiveDateTime::parse_from_str(&u, TIME_FMT).ok());
    let (target, home, why) = auto_target(&st);
    let room = st
        .get("room")
        .cloned()
        .unwrap_or_else(|| json!(cur.get("TemSen").and_then(Value::as_i64).unwrap_or(40) - 40));
    Ok(json!({
        "ok": true,
        "ac": cur,
        "room": room,
        "auto": {
            "paused": until.is_some(),
            "until": until.map(|u| u.format("%H:%M").to_string()),
            "home": home,
            "why": why,
            "target": target,
            "last": last_log_line(ac),
        },
        "ts": now().format("%H:%M:%S").to_string(),
    }))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
