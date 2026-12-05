// Project: gree-local
// File: src/eye.rs
// Description: Decoder for Teltonika EYE Sensor (BTSMP1) BLE manufacturer data.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

//! Format: <https://wiki.teltonika-gps.com/view/EYE_SENSOR_/_BTSMP1>.
//! Input is the payload after company ID 0x089A: version (0x01), flags,
//! then optional fields in flag order, all big-endian.

use serde::Serialize;

pub const COMPANY_ID: u16 = 0x089A;

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct Reading {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp_c: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rh_pct: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub magnet: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moving: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub movement_count: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pitch: Option<i8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roll: Option<i16>,
    pub low_battery: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub battery_mv: Option<u32>,
}

/// `Ok(None)` for another protocol version, `Err` when the payload is shorter than its flags promise.
pub fn parse(data: &[u8]) -> Result<Option<Reading>, String> {
    if data.len() < 2 || data[0] != 0x01 {
        return Ok(None);
    }
    let flags = data[1];
    let mut p = 2;
    let mut take = |n: usize| -> Result<&[u8], String> {
        if p + n > data.len() {
            return Err("payload shorter than its flags say".into());
        }
        p += n;
        Ok(&data[p - n..p])
    };
    let mut r = Reading::default();
    if flags & 0x01 != 0 {
        let b = take(2)?;
        r.temp_c = Some(i16::from_be_bytes([b[0], b[1]]) as f64 / 100.0);
    }
    if flags & 0x02 != 0 {
        r.rh_pct = Some(take(1)?[0]);
    }
    if flags & 0x04 != 0 {
        r.magnet = Some(flags & 0x08 != 0);
    }
    if flags & 0x10 != 0 {
        let b = take(2)?;
        let v = u16::from_be_bytes([b[0], b[1]]);
        r.moving = Some(v >> 15 == 1);
        r.movement_count = Some(v & 0x7FFF);
    }
    if flags & 0x20 != 0 {
        let b = take(3)?;
        r.pitch = Some(b[0] as i8);
        r.roll = Some(i16::from_be_bytes([b[1], b[2]]));
    }
    r.low_battery = flags & 0x40 != 0;
    if flags & 0x80 != 0 {
        r.battery_mv = Some(2000 + take(1)?[0] as u32 * 10);
    }
    Ok(Some(r))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn teltonika_wiki_example() {
        let r = parse(&hex("01B708B4120CCB0BFFC767")).unwrap().unwrap();
        assert_eq!(r.temp_c, Some(22.28));
        assert_eq!(r.rh_pct, Some(18));
        assert_eq!(r.magnet, Some(false));
        assert_eq!((r.moving, r.movement_count), (Some(false), Some(3275)));
        assert_eq!((r.pitch, r.roll), (Some(11), Some(-57)));
        assert!(!r.low_battery);
        assert_eq!(r.battery_mv, Some(3030));
    }

    #[test]
    fn frost_is_signed_other_version_and_truncation() {
        assert_eq!(
            parse(&hex("0181FF3864")).unwrap().unwrap().temp_c,
            Some(-2.0)
        );
        assert_eq!(parse(&hex("02B7")).unwrap(), None);
        assert!(parse(&hex("0101AA")).is_err());
    }
}
