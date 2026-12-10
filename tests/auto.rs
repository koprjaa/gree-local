// Project: gree-local
// File: tests/auto.rs
// Description: Readable scenarios for the automation rules and the state file, ported from the Python test suite.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

use chrono::{Duration, NaiveDate, NaiveDateTime};
use gree_local::auto::rules::{Season::*, *};
use gree_local::auto::{self, State};
use serde_json::json;

const H: i64 = MODE_HEAT;
const C: i64 = MODE_COOL;
const D: i64 = MODE_DRY;

fn p(s: Season, home: bool, evening: bool, room: Option<f64>, cur: Option<i64>) -> (i64, f64, i64) {
    plan(s, home, evening, room, cur, false, true, None)
}

fn at(y: i32, m: u32, d: u32, h: u32, mi: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(y, m, d)
        .unwrap()
        .and_hms_opt(h, mi, 0)
        .unwrap()
}

#[test]
fn seasons() {
    assert_eq!(season(None), Summer);
    assert_eq!(season(Some(18.0)), Summer);
    assert_eq!(season(Some(13.6)), Transition);
    assert_eq!(season(Some(9.9)), Winter);
}

#[test]
fn defaults_by_season_and_presence() {
    assert_eq!(p(Summer, true, false, None, None), (C, 24.0, 0));
    assert_eq!(p(Summer, false, false, None, None), (C, 26.0, 1));
    assert_eq!(
        p(Transition, true, false, None, None),
        (H, TEMP_HEAT_DAY, 0)
    );
    assert_eq!(p(Transition, false, false, None, None), (H, 20.0, 0));
    assert_eq!(p(Winter, false, false, Some(18.0), Some(D)), (H, 20.0, 0));
    assert_eq!(p(Winter, true, true, None, None), (H, TEMP_HEAT_EVENING, 0));
}

#[test]
fn heating_exhaust_must_not_switch_to_cooling() {
    // the ceiling sensor reads 3-4 °C high while heating
    assert_eq!(
        p(Transition, true, false, Some(28.0), Some(H)),
        (C, 24.0, 0)
    );
    assert_eq!(
        p(Transition, true, true, Some(27.0), Some(H)),
        (H, TEMP_HEAT_EVENING, 0)
    );
    assert_eq!(
        p(Transition, true, false, Some(25.0), Some(H)),
        (H, TEMP_HEAT_DAY, 0)
    );
    assert_eq!(
        p(Transition, true, false, Some(24.0), Some(C)),
        (C, 24.0, 0)
    );
    assert_eq!(
        p(Transition, true, true, Some(23.0), Some(C)),
        (H, TEMP_HEAT_EVENING, 0)
    );
    assert_eq!(
        p(Transition, true, false, Some(20.0), Some(C)),
        (H, TEMP_HEAT_DAY, 0)
    );
    assert_eq!(p(Summer, true, true, Some(15.0), Some(C)), (C, 23.0, 0));
    assert_eq!(
        p(Winter, true, false, Some(30.0), Some(H)),
        (H, TEMP_HEAT_DAY, 0)
    );
    assert_eq!(p(Winter, true, true, Some(26.0), Some(H)), (H, 21.0, 0));
}

#[test]
fn dry_only_with_nobody_home() {
    for (h, m) in [(0, 0), (3, 0), (8, 0), (14, 0), (21, 25), (23, 0)] {
        assert!(!is_dry_slot(at(2026, 10, 15, h, m), true));
    }
    assert!(is_dry_slot(at(2026, 10, 15, 14, 0), false));
    assert!(!is_dry_slot(at(2027, 6, 1, 14, 0), false));
    let pd = |s, home, room, cur, slot, ok, out| {
        plan(s, home, false, Some(room), Some(cur), slot, ok, out)
    };
    assert_eq!(
        pd(Transition, false, 23.0, H, true, true, None),
        (D, 22.0, 0)
    );
    assert_eq!(
        pd(Transition, false, 20.0, H, true, true, None),
        (H, 20.0, 0)
    );
    assert_eq!(
        pd(Winter, true, 21.0, H, true, false, None),
        (H, TEMP_HEAT_DAY, 0)
    );
    // away setback by outdoor temperature; winter with nobody home only heats
    assert_eq!(
        pd(Winter, false, 18.0, H, true, true, Some(7.0)),
        (H, 18.0, 0)
    );
    assert_eq!(
        pd(Winter, false, 21.0, D, true, true, Some(1.9)),
        (H, 19.0, 0)
    );
    assert_eq!(
        pd(Transition, false, 21.0, H, true, true, Some(12.0)),
        (H, 18.0, 0)
    );
    assert_eq!(
        pd(Transition, false, 19.0, D, true, true, Some(12.0)),
        (D, 22.0, 0)
    );
}

#[test]
fn turbo_only_after_a_sustained_lag() {
    let t0 = at(2026, 11, 29, 18, 0);
    let mins = |m: i64| t0 + Duration::minutes(m);
    let mut since = None;
    assert_eq!(turbo_wanted(&mut since, t0, true, 2.0, Some(0)), 0);
    assert_eq!(turbo_wanted(&mut since, mins(9), true, 2.0, Some(0)), 0);
    assert_eq!(turbo_wanted(&mut since, mins(10), true, 2.0, Some(0)), 1);
    assert_eq!(turbo_wanted(&mut since, mins(11), true, 0.5, Some(1)), 1);
    assert_eq!(turbo_wanted(&mut since, mins(12), true, 0.0, Some(1)), 0);
    assert!(since.is_none());
    assert_eq!(turbo_wanted(&mut None, t0, false, 5.0, Some(0)), 0);
    let mut since = None;
    turbo_wanted(&mut since, t0, true, 2.0, Some(0));
    turbo_wanted(&mut since, mins(5), true, 0.0, Some(0));
    assert_eq!(turbo_wanted(&mut since, mins(11), true, 2.0, Some(0)), 0);
}

#[test]
fn room_sensor_thermostat_hysteresis() {
    let mut on = None;
    let mut step = |room, target| {
        let (set, now_on) = heat_setpoint(on, room, target, false);
        on = Some(now_on);
        set
    };
    assert_eq!(step(22.8, 23.0), SET_MAX);
    assert_eq!(step(23.1, 23.0), SET_MAX);
    assert_eq!(step(23.2, 23.0), HEAT_IDLE_SET);
    assert_eq!(step(22.8, 23.0), HEAT_IDLE_SET);
    assert_eq!(step(22.7, 23.0), SET_MAX);
    assert_eq!(step(22.9, 21.0), HEAT_IDLE_SET);
    assert_eq!(
        heat_setpoint(None, 20.5, 21.0, true),
        (HEAT_NIGHT_SET, true)
    );
    assert_eq!(
        heat_setpoint(Some(true), 21.3, 21.0, true),
        (HEAT_IDLE_SET, false)
    );
}

#[test]
fn quiet_only_at_night_and_above_the_floor() {
    assert!(quiet_night(at(2026, 12, 9, 23, 0), 20.5));
    assert!(quiet_night(at(2026, 12, 10, 6, 59), 20.0));
    assert!(!quiet_night(at(2026, 12, 9, 23, 0), 19.9));
    assert!(!quiet_night(at(2026, 12, 10, 7, 0), 21.0));
    assert!(!quiet_night(at(2026, 12, 9, 19, 59), 21.0));
}

#[test]
fn humidity_and_dew_point() {
    assert!(dry_by_rh(None, Some(H)) && dry_by_rh(Some(61.0), Some(H)));
    assert!(!dry_by_rh(Some(58.0), Some(H)));
    assert!(dry_by_rh(Some(58.0), Some(D)) && !dry_by_rh(Some(55.0), Some(D)));
    assert_eq!(dew_point(21.0, 56.0), 11.9);
    assert_eq!(dew_point(20.0, 100.0), 20.0);
}

#[test]
fn heating_fan() {
    assert_eq!(heat_fan(1, true, 30, false), 5);
    assert_eq!(heat_fan(0, false, 30, false), 0);
    assert_eq!(heat_fan(0, true, SET_MAX, false), HEAT_FAN_HOLD);
    assert_eq!(heat_fan(0, true, SET_MAX - 2, false), HEAT_FAN_HOME);
    assert_eq!(heat_fan(0, true, SET_MAX, true), HEAT_FAN_NIGHT);
    assert_eq!(heat_fan(0, false, SET_MAX, true), HEAT_FAN_AWAY);
}

#[test]
fn save_keeps_a_pause_set_by_the_ui_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    let now = at(2026, 12, 5, 12, 0);
    let fut = (now + Duration::hours(1)).format(TIME_FMT).to_string();
    let past = (now - Duration::hours(1)).format(TIME_FMT).to_string();

    let mut st = auto::load(&path);
    std::fs::write(&path, json!({"manual_until": fut}).to_string()).unwrap();
    auto::save(&path, &mut st, now).unwrap();
    assert_eq!(auto::load(&path)["manual_until"], json!(fut));

    std::fs::write(&path, json!({"manual_until": past}).to_string()).unwrap();
    auto::save(&path, &mut State::new(), now).unwrap();
    assert!(!auto::load(&path).contains_key("manual_until"));
    assert!(!path.with_extension("json.tmp").exists());
}

#[test]
fn presence_and_room_sensor_parsing() {
    let phones = [("192.168.1.10", "phone-a"), ("192.168.1.11", "phone-b")]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
    let neigh = "192.168.1.10 dev eth0 lladdr aa:bb:cc:dd:ee:ff REACHABLE\n\
                 192.168.1.11 dev eth0 FAILED\n192.168.1.1 dev eth0 lladdr 11:22:33:44:55:66 STALE\n";
    assert_eq!(auto::present_from_neigh(neigh, &phones), vec!["phone-a"]);

    let journal = "{\"mac\":\"AA:BB\",\"rssi\":-60,\"teplota_c\":20.5,\"vlhkost_pct\":50}\n\
                   {\"mac\":\"CC:DD\",\"rssi\":-70,\"temp_c\":30.0}\n\
                   {\"mac\":\"AA:BB\",\"rssi\":-61,\"temp_c\":21.25,\"rh_pct\":52}\nnot json\n";
    assert_eq!(
        auto::eye_from_journal(journal, "AA:BB"),
        Some((21.25, Some(52.0)))
    );
    assert_eq!(auto::eye_from_journal(journal, "EE:FF"), None);
}
