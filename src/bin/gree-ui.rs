// Project: gree-local
// File: src/bin/gree-ui.rs
// Description: Web control for the unit on the LAN: status, manual changes, pause and resume of the automation.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

//! Usage: gree-ui [--config config.toml]
//!
//! A manual change pauses the automation for `HOLD_HOURS` (it writes `manual_until`
//! into the state file that gree-auto reads). The daily on and off timers live in
//! `timers.json` next to the state file and are run by this server, not by the unit:
//! the Gree app keeps its timers in the vendor cloud, which this setup does not use.
//! There is no authentication: bind it to a trusted network only.

use chrono::{Duration, Local, NaiveDateTime, NaiveTime};
use gree_local::auto::rules::{self, Season, TIME_FMT};
use gree_local::auto::{self, State};
use gree_local::config::{AutoCfg, Config};
use serde_json::{json, Map, Value};
use std::io::Read;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;
use tiny_http::{Header, Method, Request, Response, Server};

const PAGE: &str = include_str!("gree-ui.html");
const ICON_SVG: &str = include_str!("gree-ui-icon.svg");
const ICON_64: &[u8] = include_bytes!("gree-ui-icon-64.png");
const ICON_180: &[u8] = include_bytes!("gree-ui-icon-180.png");
const HOLD_HOURS: i64 = 2;
const COLS: [&str; 18] = [
    "Pow",
    "Mod",
    "SetTem",
    "SvSt",
    "Tur",
    "TemSen",
    "Lig",
    "WdSpd",
    "Quiet",
    "SwUpDn",
    "SwingLfRig",
    "SwhSlp",
    "SlpMod",
    "Blo",
    "Health",
    "StHt",
    "OutEnvTem",
    "AllErr",
];
/// Columns the page may write, with their allowed range (`SetTem` is clamped instead).
/// Indices follow device.rs: fan speeds `FANS`, louvres `VSWING` and `HSWING`; `Quiet` on is 2.
const WRITE: [(&str, i64, i64); 15] = [
    ("Pow", 0, 1),
    ("Mod", 0, 4),
    ("SetTem", 16, 30),
    ("WdSpd", 0, 5),
    ("Tur", 0, 1),
    ("Quiet", 0, 2),
    ("SvSt", 0, 1),
    ("Lig", 0, 1),
    ("SwUpDn", 0, 11),
    ("SwingLfRig", 0, 6),
    ("SwhSlp", 0, 1),
    ("SlpMod", 0, 1),
    ("Blo", 0, 1),
    ("Health", 0, 1),
    ("StHt", 0, 1),
];
/// How often the timers are checked while no request comes in.
const TICK: std::time::Duration = std::time::Duration::from_secs(15);
/// Open-Meteo updates current weather every 15 minutes; the icon next to the outdoor temperature follows.
const WX_EVERY: std::time::Duration = std::time::Duration::from_secs(15 * 60);
/// Current weather `{"code": WMO code, "day": bool}` or null, and when it was last fetched.
static WX: Mutex<(Value, Option<Instant>)> = Mutex::new((Value::Null, None));
/// A timer missed by more than this (server down) is skipped, not run late: an "off at 23:00" must not fire at 8:00.
const GRACE_MIN: i64 = 10;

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
    // The same loop runs the timers between requests.
    refresh_weather(&ac);
    loop {
        match server.recv_timeout(TICK) {
            Ok(Some(req)) => handle(req, &cfg, &ac, &page),
            Ok(None) => {}
            Err(e) => eprintln!("http: {e}"),
        }
        run_timers(&cfg, &ac);
        refresh_weather(&ac);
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
        (Method::Post, "/api/timer") => {
            let mut raw = String::new();
            let _ = req.as_reader().take(64 * 1024).read_to_string(&mut raw);
            json_reply(set_timer(cfg, ac, &raw))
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
    let vals = parse_set(&body).map_err(|e| (400, e))?;
    cfg.unit().set(&vals).map_err(|e| (502, e))?;
    set_hold(ac, HOLD_HOURS);
    snapshot(cfg, ac)
}

/// Validates a set request: known columns only, values in range. Unknown keys are ignored.
fn parse_set(body: &Map<String, Value>) -> Result<Vec<(&'static str, i64)>, String> {
    let mut vals = Vec::new();
    for (k, lo, hi) in WRITE {
        let Some(v) = body.get(k) else { continue };
        let n = v
            .as_i64()
            .or_else(|| v.as_f64().map(|f| f as i64))
            .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
            .ok_or_else(|| format!("{k} must be a number"))?;
        let n = if k == "SetTem" {
            n.clamp(lo, hi)
        } else if (lo..=hi).contains(&n) {
            n
        } else {
            return Err(format!("{k} must be {lo} to {hi}"));
        };
        vals.push((k, n));
    }
    if vals.is_empty() {
        return Err("nothing to set".into());
    }
    Ok(vals)
}

fn timers_path(ac: &AutoCfg) -> PathBuf {
    ac.state.with_file_name("timers.json")
}

/// Next time the clock shows `hhmm`: today if still ahead, otherwise tomorrow.
fn next_at(now: NaiveDateTime, hhmm: &str) -> Result<NaiveDateTime, String> {
    let t = NaiveTime::parse_from_str(hhmm.trim(), "%H:%M")
        .map_err(|_| format!("time must be HH:MM, got {hhmm:?}"))?;
    let today = now.date().and_time(t);
    Ok(if today > now {
        today
    } else {
        today + Duration::days(1)
    })
}

/// `{"on": "07:30"}` sets the daily on timer, `{"off": null}` cancels the off timer.
/// Stored as `{"on": {"at": "07:30", "next": "<datetime>"}}`.
fn set_timer(cfg: &Config, ac: &AutoCfg, raw: &str) -> Result<Value, (u16, String)> {
    let body: Map<String, Value> =
        serde_json::from_str(raw).map_err(|_| (400, "invalid JSON".to_string()))?;
    let path = timers_path(ac);
    let mut timers = auto::load(&path);
    let mut touched = false;
    for key in ["on", "off"] {
        match body.get(key) {
            None => continue,
            Some(Value::Null) => {
                timers.remove(key);
            }
            Some(Value::String(s)) if s.trim().is_empty() => {
                timers.remove(key);
            }
            Some(Value::String(s)) => {
                let next = next_at(now(), s).map_err(|e| (400, e))?;
                let at = next.format("%H:%M").to_string();
                timers.insert(
                    key.into(),
                    json!({"at": at, "next": next.format(TIME_FMT).to_string()}),
                );
            }
            Some(_) => return Err((400, format!("{key} must be HH:MM or null"))),
        }
        touched = true;
    }
    if !touched {
        return Err((400, "nothing to set".into()));
    }
    auto::write_atomic(&path, &timers).map_err(|e| (500, format!("cannot save timers: {e}")))?;
    snapshot(cfg, ac)
}

/// What to do with a timer now.
#[derive(Debug, PartialEq)]
enum Due {
    Run,
    Skip,
}

/// Timers whose time has come: (key, power value, run or skip when missed by more than `GRACE_MIN`).
fn due_timers(timers: &State, now: NaiveDateTime) -> Vec<(&'static str, i64, Due)> {
    [("on", 1), ("off", 0)]
        .into_iter()
        .filter_map(|(k, pow)| {
            let next = timers
                .get(k)
                .and_then(|t| t.get("next"))
                .and_then(Value::as_str)
                .and_then(|s| NaiveDateTime::parse_from_str(s, TIME_FMT).ok())?;
            if next > now {
                None
            } else if now - next <= Duration::minutes(GRACE_MIN) {
                Some((k, pow, Due::Run))
            } else {
                Some((k, pow, Due::Skip))
            }
        })
        .collect()
}

/// Switches the unit on or off when a daily timer is due, then moves it to the next day.
/// A failed command keeps the timer and is retried next tick, within the grace period.
fn run_timers(cfg: &Config, ac: &AutoCfg) {
    let path = timers_path(ac);
    let mut timers = auto::load(&path);
    let now = now();
    let due = due_timers(&timers, now);
    if due.is_empty() {
        return;
    }
    for (key, pow, what) in due {
        if what == Due::Run {
            if let Err(e) = cfg.unit().set(&[("Pow", pow)]) {
                eprintln!("timer {key}: {e}, retrying");
                continue;
            }
            eprintln!(
                "timer {key}: unit switched {}",
                if pow == 1 { "on" } else { "off" }
            );
        } else {
            eprintln!("timer {key}: missed by more than {GRACE_MIN} min, skipped");
        }
        let at = timers[key]["at"].as_str().unwrap_or_default().to_string();
        match next_at(now, &at) {
            Ok(next) => timers[key]["next"] = json!(next.format(TIME_FMT).to_string()),
            Err(_) => {
                timers.remove(key);
            }
        }
    }
    if let Err(e) = auto::write_atomic(&path, &timers) {
        eprintln!("timers: cannot save: {e}");
    }
}

/// The daily timers for the page: time of day or null.
fn timer_view(ac: &AutoCfg) -> Value {
    let timers = auto::load(&timers_path(ac));
    let at = |k: &str| {
        timers
            .get(k)
            .and_then(|t| t.get("at"))
            .cloned()
            .unwrap_or(Value::Null)
    };
    json!({"on": at("on"), "off": at("off")})
}

/// `{"code": 61, "day": true}` from an Open-Meteo `current=weather_code,is_day` reply.
fn parse_weather(v: &Value) -> Option<Value> {
    let cur = v.get("current")?;
    let code = cur.get("weather_code")?.as_i64()?;
    let day = cur.get("is_day").and_then(Value::as_i64) == Some(1);
    Some(json!({"code": code, "day": day}))
}

/// Fetches the current weather at most every `WX_EVERY`. A failure keeps the last value
/// and waits for the next slot; the 5 s timeout bounds how long a request can be delayed.
fn refresh_weather(ac: &AutoCfg) {
    let mut wx = WX.lock().unwrap_or_else(|e| e.into_inner());
    if wx.1.is_some_and(|t| t.elapsed() < WX_EVERY) {
        return;
    }
    wx.1 = Some(Instant::now());
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}\
         &current=weather_code,is_day&timezone=Europe%2FPrague",
        ac.latitude, ac.longitude
    );
    let got = ureq::get(&url)
        .config()
        .timeout_global(Some(std::time::Duration::from_secs(5)))
        .build()
        .call()
        .map_err(|e| e.to_string())
        .and_then(|mut r| r.body_mut().read_to_string().map_err(|e| e.to_string()))
        .and_then(|s| serde_json::from_str::<Value>(&s).map_err(|e| e.to_string()))
        .and_then(|v| parse_weather(&v).ok_or_else(|| "no current weather in reply".into()));
    match got {
        Ok(v) => wx.0 = v,
        Err(e) => eprintln!("weather: {e}"),
    }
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
            "who": st.get("seen").cloned().unwrap_or_else(|| json!([])),
            "why": why,
            "target": target,
        },
        "timer": timer_view(ac),
        "wx": WX.lock().map(|w| w.0.clone()).unwrap_or(Value::Null),
        "ts": now().format("%H:%M:%S").to_string(),
    }))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, TIME_FMT).unwrap()
    }

    #[test]
    fn set_checks_ranges() {
        let body = |v: Value| v.as_object().unwrap().clone();
        assert_eq!(
            parse_set(&body(json!({"WdSpd": 3, "SetTem": 40, "TemSen": 70}))).unwrap(),
            vec![("SetTem", 30), ("WdSpd", 3)]
        );
        assert!(parse_set(&body(json!({"SwUpDn": 12}))).is_err());
        assert!(parse_set(&body(json!({"Pow": "x"}))).is_err());
        assert!(parse_set(&body(json!({"AllErr": 0}))).is_err());
    }

    #[test]
    fn weather_from_open_meteo() {
        let v = json!({"current": {"time": "2026-12-18T13:00", "weather_code": 61, "is_day": 1}});
        assert_eq!(parse_weather(&v), Some(json!({"code": 61, "day": true})));
        assert_eq!(parse_weather(&json!({"current": {"is_day": 0}})), None);
        assert_eq!(parse_weather(&json!({"error": true})), None);
    }

    #[test]
    fn timer_rolls_to_tomorrow() {
        let now = at("2026-12-18T21:00:00");
        assert_eq!(next_at(now, "22:30").unwrap(), at("2026-12-18T22:30:00"));
        assert_eq!(next_at(now, "07:00").unwrap(), at("2026-12-19T07:00:00"));
        assert_eq!(next_at(now, "21:00").unwrap(), at("2026-12-19T21:00:00"));
        assert!(next_at(now, "25:00").is_err());
    }

    #[test]
    fn due_timers_run_or_skip() {
        let mut t = State::new();
        t.insert(
            "on".into(),
            json!({"at": "07:00", "next": "2026-12-19T07:00:00"}),
        );
        t.insert(
            "off".into(),
            json!({"at": "22:30", "next": "2026-12-18T22:30:00"}),
        );
        assert_eq!(due_timers(&t, at("2026-12-18T22:29:59")), vec![]);
        assert_eq!(
            due_timers(&t, at("2026-12-18T22:40:00")),
            vec![("off", 0, Due::Run)]
        );
        assert_eq!(
            due_timers(&t, at("2026-12-19T07:05:00")),
            vec![("on", 1, Due::Run), ("off", 0, Due::Skip)]
        );
    }
}
