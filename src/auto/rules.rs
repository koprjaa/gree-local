// Project: gree-local
// File: src/auto/rules.rs
// Description: The decision rules of the automation, as pure functions.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

//! Targets follow EN 16798-1 category II (heating 20-24 °C, cooling 23-26 °C).
//!
//! Heat or cool is decided by the room: below the heating target by `SWITCH_MARGIN`
//! it heats, above the cooling target by `SWITCH_MARGIN` it cools, in between it keeps
//! the last mode. The season (daily mean outdoor temperature) only forbids cooling in
//! winter and heating in summer and picks the default mode.

use chrono::{Datelike, NaiveDateTime, NaiveTime, Timelike};

pub const MODE_AUTO: i64 = 0;
pub const MODE_COOL: i64 = 1;
pub const MODE_DRY: i64 = 2;
pub const MODE_HEAT: i64 = 4;

// cooling targets
pub const TEMP_HOME_DAY: f64 = 24.0;
pub const TEMP_HOME_NIGHT: f64 = 23.0;
pub const TEMP_AWAY: f64 = 26.0;
// heating targets; the night value is also the "nobody home" floor
pub const TEMP_HEAT_DAY: f64 = 23.0;
pub const TEMP_HEAT_NIGHT: f64 = 20.0;
pub const TEMP_HEAT_EVENING: f64 = 21.0;
/// Away setback by outdoor mean: (outdoor at least X °C, target). Below all of them: `TEMP_HEAT_NIGHT`.
/// Mild in frost: catching up at full power in frost has the worst COP.
pub const HEAT_AWAY_BY_OUT: [(f64, f64); 2] = [(5.0, 18.0), (0.0, 19.0)];
pub const TEMP_DRY: f64 = 22.0;

pub const EVENING_FROM: (u32, u32) = (20, 0);
pub const EVENING_TO: (u32, u32) = (7, 0);
pub const LIGHT_ON: (u32, u32) = (8, 0);
pub const LIGHT_OFF: (u32, u32) = (21, 0);
/// Minutes without any phone before the flat counts as empty (iPhones sleep their WiFi).
pub const AWAY_AFTER_MIN: f64 = 20.0;

/// The unit's sensor sits under the ceiling and is warmed or cooled by its own outlet,
/// so switching between heating and cooling waits for 2 °C past the target.
pub const SWITCH_MARGIN: f64 = 2.0;
/// Without a room sensor: SetTem = target + this offset while heating.
pub const HEAT_SET_OFFSET: f64 = 2.0;
/// Highest SetTem the unit accepts in heat mode.
pub const SET_MAX: i64 = 30;
/// Lowest heating SetTem; with the ceiling sensor well above it, the unit idles.
pub const HEAT_IDLE_SET: i64 = 16;
/// Heating SetTem in the evening and at night. SET_MAX starts the compressor flat out and the
/// outdoor unit is loud (heard 2026-12-09); at 26 the unit throttles against its ceiling sensor.
pub const HEAT_NIGHT_SET: i64 = 26;
pub const HEAT_NIGHT_FLOOR: f64 = 20.0;
/// Room-sensor thermostat hysteresis around the target.
pub const EYE_ON_BELOW: f64 = 0.3;
pub const EYE_OFF_ABOVE: f64 = 0.2;
pub const EYE_MAX_AGE_MIN: u32 = 10;
/// Dry only above this relative humidity; a running Dry continues down to `DRY_RH_OFF`.
pub const DRY_RH_ON: f64 = 60.0;
pub const DRY_RH_OFF: f64 = 55.0;
pub const DRY_MONTHS: [u32; 6] = [10, 11, 12, 1, 2, 3];
/// Time windows in which Dry runs even with someone home. Empty: only when nobody is home.
pub const DRY_SLOTS: [((u32, u32), (u32, u32)); 0] = [];
pub const SUMMER_FROM: f64 = 18.0;
pub const WINTER_BELOW: f64 = 10.0;

/// Heating: louvres one step above the lowest (SwUpDn 5 = FixedLowerMiddle), full horizontal swing.
/// In a 30 min test it warmed the desk about 0.2 °C more than FixedLower (6).
pub const HEAT_SWING: i64 = 5;
pub const HEAT_SWING_LR: i64 = 1;
pub const HEAT_FAN_HOME: i64 = 4;
pub const HEAT_FAN_AWAY: i64 = 0;
pub const HEAT_FAN_HOLD: i64 = 4;
pub const HEAT_FAN_BOOST: i64 = 5;
/// Evening and night (`is_evening`): Low. At MediumHigh the indoor fan rumbles (heard 2026-12-09).
pub const HEAT_FAN_NIGHT: i64 = 1;
/// Turbo after the room has been at least this far behind the target ...
pub const TURBO_ON_DELTA: f64 = 0.5;
/// ... for this many minutes, held until the target is reached.
pub const TURBO_AFTER_MIN: f64 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Season {
    Summer,
    Transition,
    Winter,
}

impl Season {
    pub fn as_str(self) -> &'static str {
        match self {
            Season::Summer => "summer",
            Season::Transition => "transition",
            Season::Winter => "winter",
        }
    }
}

/// Season from the daily mean outdoor temperature. Without data it behaves like summer.
pub fn season(t: Option<f64>) -> Season {
    match t {
        None => Season::Summer,
        Some(t) if t >= SUMMER_FROM => Season::Summer,
        Some(t) if t < WINTER_BELOW => Season::Winter,
        _ => Season::Transition,
    }
}

pub fn heat_away(out: Option<f64>) -> f64 {
    HEAT_AWAY_BY_OUT
        .iter()
        .find(|(lim, _)| out.is_some_and(|o| o >= *lim))
        .map_or(TEMP_HEAT_NIGHT, |(_, t)| *t)
}

fn hm(t: (u32, u32)) -> NaiveTime {
    NaiveTime::from_hms_opt(t.0, t.1, 0).expect("valid constant time")
}

fn time_of(now: NaiveDateTime) -> NaiveTime {
    NaiveTime::from_hms_nano_opt(now.hour(), now.minute(), now.second(), now.nanosecond())
        .expect("valid time")
}

/// 20:00 to 07:00, across midnight.
pub fn is_evening(now: NaiveDateTime) -> bool {
    let t = time_of(now);
    t >= hm(EVENING_FROM) || t < hm(EVENING_TO)
}

/// Quiet heating (HEAT_NIGHT_SET, HEAT_FAN_NIGHT, no turbo) in the evening and at night,
/// but never below `HEAT_NIGHT_FLOOR` in the room (user: the flat must not drop under 20 °C).
pub fn quiet_night(now: NaiveDateTime, room: f64) -> bool {
    is_evening(now) && room >= HEAT_NIGHT_FLOOR
}

pub fn light_on(now: NaiveDateTime) -> bool {
    let t = time_of(now);
    hm(LIGHT_ON) <= t && t < hm(LIGHT_OFF)
}

/// Dry allowed: October to March, and nobody home (or inside a `DRY_SLOTS` window).
pub fn is_dry_slot(now: NaiveDateTime, home: bool) -> bool {
    let t = time_of(now);
    DRY_MONTHS.contains(&now.month())
        && (!home || DRY_SLOTS.iter().any(|(a, b)| hm(*a) <= t && t < hm(*b)))
}

/// Rounds like Python's `round(x, 1)` (on the exact binary value, ties to even).
pub fn round1(x: f64) -> f64 {
    format!("{x:.1}").parse().expect("formatted float parses")
}

/// Dew point (Magnus, Sonntag 1990: 17.62 / 243.12).
pub fn dew_point(t: f64, rh: f64) -> f64 {
    let g = (rh / 100.0).ln() + 17.62 * t / (243.12 + t);
    round1(243.12 * g / (17.62 - g))
}

/// Dry only on real humidity: start above `DRY_RH_ON`, keep a running Dry down to `DRY_RH_OFF`.
/// Without a reading it does not block.
pub fn dry_by_rh(rh: Option<f64>, cur_mode: Option<i64>) -> bool {
    match rh {
        None => true,
        Some(rh) => {
            rh > if cur_mode == Some(MODE_DRY) {
                DRY_RH_OFF
            } else {
                DRY_RH_ON
            }
        }
    }
}

/// Room-sensor thermostat: heat (SET_MAX) from target - EYE_ON_BELOW, idle (HEAT_IDLE_SET)
/// from target + EYE_OFF_ABOVE, keep the previous state in between (default: heating).
/// Returns the SetTem to send and the new state.
/// At night heating sends `HEAT_NIGHT_SET` instead of `SET_MAX`.
pub fn heat_setpoint(on: Option<bool>, room: f64, target: f64, night: bool) -> (i64, bool) {
    let mut on = on.unwrap_or(true);
    if room <= target - EYE_ON_BELOW {
        on = true;
    } else if room >= target + EYE_OFF_ABOVE {
        on = false;
    }
    let heat = if night { HEAT_NIGHT_SET } else { SET_MAX };
    (if on { heat } else { HEAT_IDLE_SET }, on)
}

pub const TIME_FMT: &str = "%Y-%m-%dT%H:%M:%S";

/// Turbo once the room has been at least `TURBO_ON_DELTA` behind for `TURBO_AFTER_MIN`,
/// held until the target is reached, never with nobody home.
/// `behind_since` is the stored start of the lag, updated in place.
pub fn turbo_wanted(
    behind_since: &mut Option<String>,
    now: NaiveDateTime,
    home: bool,
    gap: f64,
    tur: Option<i64>,
) -> i64 {
    if !home || gap <= 0.0 {
        *behind_since = None;
        return 0;
    }
    if tur == Some(1) {
        return 1;
    }
    if gap < TURBO_ON_DELTA {
        *behind_since = None;
        return 0;
    }
    let since = behind_since.get_or_insert_with(|| now.format(TIME_FMT).to_string());
    let since = NaiveDateTime::parse_from_str(since, TIME_FMT).unwrap_or(now);
    let minutes = (now - since).num_milliseconds() as f64 / 60_000.0;
    i64::from(minutes >= TURBO_AFTER_MIN)
}

/// Fan speed while heating. Not driven by the gap: around the target it would
/// flip 2 <-> 3 every minute and the unit beeps on each change.
pub fn heat_fan(turbo: i64, home: bool, send: i64, night: bool) -> i64 {
    if turbo != 0 {
        HEAT_FAN_BOOST
    } else if !home {
        HEAT_FAN_AWAY
    } else if night {
        HEAT_FAN_NIGHT
    } else if send >= SET_MAX {
        HEAT_FAN_HOLD
    } else {
        HEAT_FAN_HOME
    }
}

/// What the unit should do: (mode, target in room temperature, eco/SvSt).
#[allow(clippy::too_many_arguments)]
pub fn plan(
    sez: Season,
    home: bool,
    evening: bool,
    room: Option<f64>,
    cur_mode: Option<i64>,
    dry_slot: bool,
    dry_ok: bool,
    out: Option<f64>,
) -> (i64, f64, i64) {
    let away_heat = heat_away(out);
    // From heating, Dry only above TEMP_DRY: the ceiling sensor over-reads while heating,
    // otherwise heat and Dry would swap every few minutes.
    let dry_from = if cur_mode == Some(MODE_HEAT) {
        TEMP_DRY.max(away_heat)
    } else {
        away_heat
    };
    if dry_slot && dry_ok && (home || (sez != Season::Winter && room.is_none_or(|r| r > dry_from)))
    {
        return (MODE_DRY, TEMP_DRY, 0);
    }
    // SvSt is never used for heating: on some Gree units it is an 8 °C frost guard.
    let heat = (
        MODE_HEAT,
        if home {
            if evening {
                TEMP_HEAT_EVENING
            } else {
                TEMP_HEAT_DAY
            }
        } else {
            away_heat
        },
        0,
    );
    let cool = if !home {
        (MODE_COOL, TEMP_AWAY, 1)
    } else if evening {
        (MODE_COOL, TEMP_HOME_NIGHT, 0)
    } else {
        (MODE_COOL, TEMP_HOME_DAY, 0)
    };
    let can_cool = sez != Season::Winter;
    let can_heat = sez != Season::Summer;
    if let Some(room) = room {
        // When heating is allowed, cool only from the heating target + 5: the ceiling
        // sensor reads 3-4 °C high while heating. The evening target must not lower this.
        let cool_at = if can_heat {
            (cool.1 + SWITCH_MARGIN).max(TEMP_HEAT_DAY + 5.0)
        } else {
            cool.1 + SWITCH_MARGIN
        };
        if can_cool && room >= cool_at {
            return cool;
        }
        if can_heat && room <= heat.1 - SWITCH_MARGIN {
            return heat;
        }
    }
    // Keep cooling only above the heating target; in transition go back to heating.
    let back_to_heat = can_heat && room.is_some_and(|r| r <= heat.1.max(TEMP_HEAT_DAY));
    if cur_mode == Some(MODE_COOL) && can_cool && !back_to_heat {
        return cool;
    }
    if cur_mode == Some(MODE_HEAT) && can_heat {
        return heat;
    }
    if sez == Season::Summer {
        cool
    } else {
        heat
    }
}
