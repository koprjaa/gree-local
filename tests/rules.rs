// Project: gree-local
// File: tests/rules.rs
// Description: Replays outputs recorded from the original Python automation and checks the Rust rules match.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

use chrono::{Duration, NaiveDate, NaiveDateTime};
use gree_local::auto::rules::*;
use gree_local::eye;
use serde_json::Value;

fn opt_f(v: &Value) -> Option<f64> {
    v.as_f64()
}
fn opt_i(v: &Value) -> Option<i64> {
    v.as_i64()
}
fn sez(v: &Value) -> Season {
    match v.as_str().unwrap() {
        "leto" => Season::Summer,
        "prechod" => Season::Transition,
        "zima" => Season::Winter,
        s => panic!("unknown season {s}"),
    }
}
fn sez_name(s: Season) -> &'static str {
    match s {
        Season::Summer => "leto",
        Season::Transition => "prechod",
        Season::Winter => "zima",
    }
}
fn dt(v: &Value) -> NaiveDateTime {
    NaiveDateTime::parse_from_str(v.as_str().unwrap(), "%Y-%m-%dT%H:%M:%S").unwrap()
}
fn num_eq(a: f64, b: &Value) -> bool {
    b.as_f64().is_some_and(|b| a == b)
}

#[test]
fn matches_python_fixtures() {
    let text = include_str!("fixtures/rules.jsonl");
    let now = NaiveDate::from_ymd_opt(2026, 12, 5)
        .unwrap()
        .and_hms_opt(12, 0, 0)
        .unwrap();
    let mut seen = std::collections::BTreeMap::<String, usize>::new();
    let mut bad = Vec::new();
    for line in text.lines() {
        let rec: Value = serde_json::from_str(line).unwrap();
        let f = rec["fn"].as_str().unwrap().to_string();
        let a = rec["args"].as_array().unwrap();
        let out = &rec["out"];
        let ok = match f.as_str() {
            "season" => sez_name(season(opt_f(&a[0]))) == out.as_str().unwrap(),
            "heat_away" => num_eq(heat_away(opt_f(&a[0])), out),
            "plan" => {
                let (m, t, e) = plan(
                    sez(&a[0]),
                    a[1].as_bool().unwrap(),
                    a[2].as_bool().unwrap(),
                    opt_f(&a[3]),
                    opt_i(&a[4]),
                    a[5].as_bool().unwrap(),
                    a[6].as_bool().unwrap(),
                    opt_f(&a[7]),
                );
                m == out[0].as_i64().unwrap() && num_eq(t, &out[1]) && e == out[2].as_i64().unwrap()
            }
            "is_evening" => is_evening(dt(&a[0])) == out.as_bool().unwrap(),
            "is_dry_slot" => {
                is_dry_slot(dt(&a[0]), a[1].as_bool().unwrap()) == out.as_bool().unwrap()
            }
            "dew_point" => num_eq(
                dew_point(a[0].as_f64().unwrap(), a[1].as_f64().unwrap()),
                out,
            ),
            "dry_by_rh" => dry_by_rh(opt_f(&a[0]), opt_i(&a[1])) == out.as_bool().unwrap(),
            "heat_setpoint" => {
                let before = a[0].as_bool();
                let (set, on) = heat_setpoint(
                    before,
                    a[1].as_f64().unwrap(),
                    a[2].as_f64().unwrap(),
                    false,
                );
                set == out[0].as_i64().unwrap() && on == out[1].as_bool().unwrap()
            }
            "turbo_wanted" => {
                let mut since = a[0]
                    .as_i64()
                    .map(|m| (now - Duration::minutes(m)).format(TIME_FMT).to_string());
                let r = turbo_wanted(
                    &mut since,
                    now,
                    a[1].as_bool().unwrap(),
                    a[2].as_f64().unwrap(),
                    opt_i(&a[3]),
                );
                r == out[0].as_i64().unwrap() && since.as_deref() == out[1].as_str()
            }
            "heat_fan" => {
                heat_fan(
                    a[0].as_i64().unwrap(),
                    a[1].as_bool().unwrap(),
                    a[2].as_i64().unwrap(),
                    false,
                ) == out.as_i64().unwrap()
            }
            "eye_parse" => {
                let hex = a[0].as_str().unwrap();
                let bytes: Vec<u8> = (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                    .collect();
                match (eye::parse(&bytes), out) {
                    (Err(_), Value::String(s)) => s == "ValueError",
                    (Ok(None), Value::Null) => true,
                    (Ok(Some(r)), Value::Object(o)) => {
                        let want = |k: &str| o.get(k).cloned().unwrap_or(Value::Null);
                        let got = |v: Option<f64>| v.map_or(Value::Null, |x| serde_json::json!(x));
                        got(r.temp_c)
                            == want("teplota_c")
                                .as_f64()
                                .map_or(Value::Null, |x| serde_json::json!(x))
                            && r.rh_pct.map(i64::from) == want("vlhkost_pct").as_i64()
                            && r.magnet == want("magnet").as_bool()
                            && r.moving == want("pohyb").as_bool()
                            && r.movement_count.map(i64::from) == want("pohyb_pocet").as_i64()
                            && r.pitch.map(i64::from) == want("pitch").as_i64()
                            && r.roll.map(i64::from) == want("roll").as_i64()
                            && Some(r.low_battery) == want("slaba_baterie").as_bool()
                            && r.battery_mv.map(i64::from) == want("baterie_mv").as_i64()
                    }
                    _ => false,
                }
            }
            other => panic!("unknown fixture fn {other}"),
        };
        *seen.entry(f).or_default() += 1;
        if !ok && bad.len() < 20 {
            bad.push(line.to_string());
        }
    }
    assert!(bad.is_empty(), "mismatches:\n{}", bad.join("\n"));
    assert_eq!(seen.values().sum::<usize>(), 39142, "{seen:?}");
}
