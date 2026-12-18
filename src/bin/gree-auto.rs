// Project: gree-local
// File: src/bin/gree-auto.rs
// Description: One run of the automation (from cron, every minute): read inputs, decide, send only what changed.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

//! Usage: gree-auto [--config config.toml] [--dry-run]
//!
//! `--dry-run` reads everything and prints the decision, but writes nothing:
//! no command to the unit, no state file, no log.

use chrono::{Local, NaiveDateTime};
use gree_local::auto::rules::{self, *};
use gree_local::auto::{self, State};
use gree_local::config::Config;
use serde_json::{json, Value};
use std::process::ExitCode;

const COLS: [&str; 10] = [
    "Pow",
    "Mod",
    "SetTem",
    "SvSt",
    "Tur",
    "TemSen",
    "Lig",
    "WdSpd",
    "SwUpDn",
    "SwingLfRig",
];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dry = args.iter().any(|a| a == "--dry-run");
    let cfg = match Config::from_args(&args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("config: {e}");
            return ExitCode::FAILURE;
        }
    };
    let Some(auto_cfg) = cfg.auto.clone() else {
        eprintln!("config: missing [auto] section");
        return ExitCode::FAILURE;
    };
    let now = Local::now().naive_local();
    let log = |msg: &str| {
        if dry {
            println!("DRY-RUN {}  {msg}", now.format("%Y-%m-%d %H:%M:%S"));
        } else {
            auto::log(&auto_cfg.log, now, msg);
        }
    };
    let mut st = auto::load(&auto_cfg.state);
    let code = run(&cfg, &auto_cfg, &mut st, now, dry, &log);
    if !dry {
        if let Err(e) = auto::save(&auto_cfg.state, &mut st, now) {
            log(&format!("ERROR saving state: {e}"));
            return ExitCode::FAILURE;
        }
    }
    code
}

fn run(
    cfg: &Config,
    ac: &gree_local::config::AutoCfg,
    st: &mut State,
    now: NaiveDateTime,
    dry: bool,
    log: &dyn Fn(&str),
) -> ExitCode {
    let seen = auto::presence(&ac.phones);
    if !seen.is_empty() || !st.contains_key("last_seen") {
        st.insert("last_seen".into(), json!(now.format(TIME_FMT).to_string()));
    }
    let last_seen = st["last_seen"]
        .as_str()
        .and_then(|s| NaiveDateTime::parse_from_str(s, TIME_FMT).ok())
        .unwrap_or(now);
    let gone = (now - last_seen).num_milliseconds() as f64 / 60_000.0;
    let home = !seen.is_empty() || gone < AWAY_AFTER_MIN;
    let mut who = if seen.is_empty() {
        format!("nobody ({gone:.0}/{AWAY_AFTER_MIN} min)")
    } else {
        seen.join(", ")
    };
    st.insert("home".into(), json!(home));
    // names from [auto.phones] for the web UI; empty while only the away grace period keeps `home`
    st.insert("seen".into(), json!(seen));

    // A manual change from the web UI pauses the automation until `manual_until`.
    // Presence is still tracked, so the web UI shows it and the away timer stays right.
    if let Some(mu) = auto::manual_until(st, now) {
        log(&format!(
            "manual mode until {mu}, not touching the unit | home={home} [{who}]"
        ));
        return ExitCode::SUCCESS;
    }
    st.remove("manual_until");

    let (out, wx_err) = auto::outdoor_mean(st, now, ac.latitude, ac.longitude);
    if let Some(e) = wx_err {
        log(&format!("ERROR {e}"));
    }
    let sez = rules::season(out);
    st.insert("season".into(), json!(sez.as_str()));
    who += &format!(" | {} {}C outside", sez.as_str(), fmt_opt(out));

    let unit = cfg.unit();
    let cur = match unit.get(&COLS) {
        Ok(c) => c,
        Err(e) => {
            log(&format!("ERROR reading unit: {e}"));
            return ExitCode::FAILURE;
        }
    };
    let int = |k: &str| cur.get(k).and_then(Value::as_i64);
    let cur_mode = int("Mod");
    let unit_room = (int("TemSen").unwrap_or(40) - 40) as f64;
    let eye = ac
        .eye_mac
        .as_deref()
        .and_then(|mac| auto::eye_room(&ac.eye_unit, mac));
    let (room, rh) = match eye {
        Some((t, rh)) => (t, rh),
        None => (unit_room, None),
    };
    who += &format!(" | ceiling {unit_room}C");
    match (eye, rh) {
        (Some((t, _)), Some(rh)) if rh != 0.0 => {
            who += &format!(" | humidity {rh}% dew point {}C", rules::dew_point(t, rh))
        }
        (Some(_), _) => {}
        (None, _) => who += " (no room sensor, using the ceiling sensor)",
    }
    st.insert("rh".into(), json!(rh));
    let dry_ok = out.is_some_and(|o| o < room) && rules::dry_by_rh(rh, cur_mode);
    st.insert("dry_ok".into(), json!(dry_ok));
    let (mode, target, eco) = rules::plan(
        sez,
        home,
        rules::is_evening(now),
        Some(room),
        cur_mode,
        rules::is_dry_slot(now, home),
        dry_ok,
        out,
    );
    st.insert("room".into(), json!(room));
    st.insert("mode".into(), json!(cur_mode));
    if int("Pow") == Some(0) {
        log(&format!(
            "home={home} [{who}] | unit is off, not touching it"
        ));
        return ExitCode::SUCCESS;
    }

    // Mode is set by plan(). Auto (Mod=0) is never used: the unit ignores SetTem in it.
    let mut ch: Vec<(&str, i64)> = Vec::new();
    let mut want = |k: &'static str, v: i64| {
        if int(k) != Some(v) {
            ch.push((k, v));
        }
    };
    want("Mod", mode);
    // Evening and night: quiet. Lower SetTem (outdoor compressor), Low fan, no turbo (High fan).
    let night = rules::quiet_night(now, room);
    let send = if mode != MODE_HEAT {
        target as i64
    } else if eye.is_some() {
        let on = st.get("eye_heat_on").and_then(Value::as_bool);
        let (set, on) = rules::heat_setpoint(on, room, target, night);
        st.insert("eye_heat_on".into(), json!(on));
        set
    } else {
        let off = st
            .get("heat_offset")
            .and_then(Value::as_f64)
            .unwrap_or(HEAT_SET_OFFSET);
        ((target + off) as i64).min(SET_MAX)
    };
    want("SetTem", send);
    want("SvSt", eco);
    want("Lig", i64::from(rules::light_on(now)));

    // Heating with the room sensor: gap to the target; without it: to SetTem. No turbo in Dry.
    let gap = match mode {
        MODE_COOL => room - target,
        MODE_HEAT => (if eye.is_some() { target } else { send as f64 }) - room,
        _ => 0.0,
    };
    let mut behind = st
        .get("behind_since")
        .and_then(Value::as_str)
        .map(str::to_string);
    let turbo = rules::turbo_wanted(&mut behind, now, home && !night, gap, int("Tur"));
    match behind {
        Some(b) => st.insert("behind_since".into(), json!(b)),
        None => st.remove("behind_since"),
    };
    want("Tur", turbo);
    if mode == MODE_HEAT {
        want("SwUpDn", HEAT_SWING);
        want("SwingLfRig", HEAT_SWING_LR);
        want("WdSpd", rules::heat_fan(turbo, home, send, night));
    }

    let head = format!("home={home} [{who}] | room {room}C target {target}C SetTem {send}");
    if ch.is_empty() {
        log(&format!(
            "{head} turbo {} | no change",
            int("Tur").map_or("None".into(), |t| t.to_string())
        ));
        return ExitCode::SUCCESS;
    }
    let changes = ch
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(", ");
    if dry {
        log(&format!("{head} | {{{changes}}} (not sent)"));
        return ExitCode::SUCCESS;
    }
    match unit.set(&ch) {
        Ok(applied) => {
            let applied = applied
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(", ");
            log(&format!("{head} | {{{changes}}} -> {{{applied}}}"));
            ExitCode::SUCCESS
        }
        Err(e) => {
            log(&format!("ERROR writing {{{changes}}}: {e}"));
            ExitCode::FAILURE
        }
    }
}

fn fmt_opt(v: Option<f64>) -> String {
    v.map_or("None".into(), |v| v.to_string())
}
