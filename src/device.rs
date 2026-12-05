// Project: gree-local
// File: src/device.rs
// Description: Device state, property setters, packet building and UDP exchange.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

use crate::py;
use crate::wire::{Cipher, Kind};
use crate::Error;
use serde_json::{json, Map, Value};
use std::io;
use std::net::{ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

pub const MODES: &[&str] = &["Auto", "Cool", "Dry", "Fan", "Heat"];
pub const FANS: &[&str] = &["Auto", "Low", "MediumLow", "Medium", "MediumHigh", "High"];
pub const HSWING: &[&str] = &[
    "Default",
    "FullSwing",
    "Left",
    "LeftCenter",
    "Center",
    "RightCenter",
    "Right",
];
pub const VSWING: &[&str] = &[
    "Default",
    "FullSwing",
    "FixedUpper",
    "FixedUpperMiddle",
    "FixedMiddle",
    "FixedLowerMiddle",
    "FixedLower",
    "SwingUpper",
    "SwingUpperMiddle",
    "SwingMiddle",
    "SwingLowerMiddle",
    "SwingLower",
];
pub const UNITS: &[&str] = &["C", "F"];

/// Columns requested by a state update, in greeclimate's order.
const PROPS: &[&str] = &[
    "Pow",
    "Mod",
    "Dwet",
    "DwatSen",
    "Dfltr",
    "DwatFul",
    "Dmod",
    "SetTem",
    "TemSen",
    "TemUn",
    "TemRec",
    "WdSpd",
    "Air",
    "Blo",
    "Health",
    "SwhSlp",
    "SlpMod",
    "Lig",
    "SwingLfRig",
    "SwUpDn",
    "Quiet",
    "Tur",
    "StHt",
    "SvSt",
    "HeatCoolType",
];

const TEMP_MIN: i64 = 8;
const TEMP_MAX: i64 = 30;
const TEMP_OFFSET: i64 = 40;

/// Name of an enum member, or the raw value when the library does not know it.
pub fn enum_name(names: &[&str], value: Option<&Value>) -> String {
    match value.and_then(Value::as_i64) {
        Some(n) if n >= 0 && (n as usize) < names.len() => names[n as usize].to_string(),
        _ => py::show(value),
    }
}

/// Fahrenheit to (Celsius setting, half-degree bit), as greeclimate computes it.
pub fn temp_record(f: i64) -> (i64, i64) {
    let c = (f as f64 - 32.0) * 5.0 / 9.0;
    let set = c.round_ties_even();
    (set as i64, i64::from(c - set > 0.0))
}

fn convert_to_units(units: Option<i64>, value: i64, bit: i64) -> Result<i64, String> {
    if units != Some(1) {
        return Ok(value);
    }
    if !(-60..=60).contains(&value) {
        return Err(format!("Specified temperature {value} is out of range."));
    }
    let matching: Vec<(i64, i64)> = (-76..=140)
        .map(|f| (f, temp_record(f)))
        .filter(|(_, (set, _))| *set == value)
        .map(|(f, (_, rec))| (f, rec))
        .collect();
    matching
        .iter()
        .find(|(_, rec)| *rec == bit)
        .or(matching.first())
        .map(|(f, _)| *f)
        .ok_or_else(|| "list index out of range".to_string())
}

fn version_from_hid(hid: &str) -> Option<String> {
    let body = hid.strip_suffix(".bin")?;
    let run = body.len()
        - body
            .trim_end_matches(|c: char| c.is_ascii_digit() || c == '.')
            .len();
    let (head, digits) = body.split_at(body.len() - run);
    (head.ends_with('V') && !digits.is_empty()).then(|| digits.to_string())
}

/// Everything greeclimate keeps about a unit, without the socket.
#[derive(Default)]
pub struct State {
    pub props: Map<String, Value>,
    dirty: Vec<String>,
    pub buzzer: bool,
    hid: Option<String>,
    pub version: Option<String>,
    check_version: bool,
    valid: bool,
    updates: u64,
}

impl State {
    pub fn new() -> Self {
        State {
            buzzer: true,
            check_version: true,
            ..Default::default()
        }
    }

    pub fn is_valid(&self) -> bool {
        self.valid
    }

    /// How many packets with state have been merged; lets a caller wait for a fresh one.
    pub fn updates(&self) -> u64 {
        self.updates
    }

    pub fn has_dirty(&self) -> bool {
        !self.dirty.is_empty()
    }

    /// Merges a status or command-result packet, like `handle_state_update`.
    pub fn update(&mut self, kv: Vec<(String, Value)>) {
        let mut has_sensor = false;
        for (k, v) in kv {
            if k == "hid" {
                if let Value::String(h) = v {
                    self.version = version_from_hid(&h);
                    self.hid = Some(h);
                }
            } else {
                has_sensor |= k == "TemSen";
                self.props.insert(k, v);
            }
        }
        if self.check_version && has_sensor {
            self.check_version = false;
            if let Some(t) = self.int("TemSen") {
                if t != 0 && t < TEMP_OFFSET {
                    self.version = Some("4.0".into());
                }
            }
        }
        self.valid = true;
        self.updates += 1;
    }

    /// Columns for a full state request.
    pub fn status_cols(&self) -> Vec<&'static str> {
        let mut cols = PROPS.to_vec();
        if self.hid.as_deref().is_none_or(str::is_empty) {
            cols.push("hid");
        }
        cols
    }

    pub fn raw(&self, key: &str) -> Option<&Value> {
        self.props.get(key)
    }

    pub fn int(&self, key: &str) -> Option<i64> {
        self.props.get(key).and_then(Value::as_i64)
    }

    pub fn flag(&self, key: &str) -> Option<bool> {
        match self.props.get(key)? {
            Value::Bool(b) => Some(*b),
            Value::Number(n) => Some(n.as_f64() != Some(0.0)),
            Value::Null => Some(false),
            _ => Some(true),
        }
    }

    pub fn power(&self) -> Option<bool> {
        self.flag("Pow")
    }

    pub fn units(&self) -> Option<i64> {
        self.int("TemUn")
    }

    pub fn target_temperature(&self) -> Result<Option<i64>, String> {
        match (self.int("SetTem"), self.int("TemRec")) {
            (Some(set), Some(rec)) => convert_to_units(self.units(), set, rec).map(Some),
            _ => Ok(None),
        }
    }

    pub fn current_temperature(&self) -> Result<Option<i64>, String> {
        if let Some(prop) = self.int("TemSen") {
            let bit = self.int("TemRec").unwrap_or(0);
            let major = self
                .version
                .as_deref()
                .and_then(|v| v.split('.').next())
                .and_then(py::int);
            let converted = if major == Some(4) {
                Some(convert_to_units(self.units(), prop, bit))
            } else if prop != 0 {
                Some(convert_to_units(
                    self.units(),
                    prop.saturating_sub(TEMP_OFFSET),
                    bit,
                ))
            } else {
                None
            };
            match converted {
                Some(Ok(t)) => return Ok(Some(t)),
                Some(Err(_)) => {
                    eprintln!("root - WARNING - Converting unexpected set temperature value {prop}")
                }
                None => {}
            }
        }
        self.target_temperature()
    }

    /// Records a change; nothing is marked dirty when the value already matches.
    pub fn set(&mut self, key: &str, value: i64) {
        let value = Value::from(value);
        if self.props.get(key) == Some(&value) {
            return;
        }
        self.props.insert(key.to_string(), value);
        if !self.dirty.iter().any(|d| d == key) {
            self.dirty.push(key.to_string());
        }
    }

    pub fn set_target_temperature(&mut self, value: i64) -> Result<(), String> {
        let check = |v: i64| {
            if (TEMP_MIN..=TEMP_MAX).contains(&v) {
                Ok(())
            } else {
                Err(format!("Specified temperature {v} is out of range."))
            }
        };
        if self.units() == Some(1) {
            let (set, rec) = temp_record(value);
            check(set)?;
            self.set("SetTem", set);
            self.set("TemRec", rec);
        } else {
            check(value)?;
            self.set("SetTem", value);
        }
        Ok(())
    }

    /// Applies `dev.<prop> = value` for every property `--set` allows.
    pub fn set_property(&mut self, prop: &str, value: i64) -> Result<(), String> {
        match prop {
            "target_temperature" => return self.set_target_temperature(value),
            "sleep" => {
                self.set("SwhSlp", value);
                self.set("SlpMod", value);
            }
            "quiet" => self.set("Quiet", if value != 0 { 2 } else { 0 }),
            "buzzer" => self.buzzer = value != 0,
            "target_humidity" => self.set("Dwet", value.saturating_sub(15).div_euclid(5)),
            _ => {
                let key = match prop {
                    "power" => "Pow",
                    "mode" => "Mod",
                    "temperature_units" => "TemUn",
                    "fan_speed" => "WdSpd",
                    "horizontal_swing" => "SwingLfRig",
                    "vertical_swing" => "SwUpDn",
                    "xfan" => "Blo",
                    "light" => "Lig",
                    "turbo" => "Tur",
                    "anion" => "Health",
                    "fresh_air" => "Air",
                    "steady_heat" => "StHt",
                    "power_save" => "SvSt",
                    _ => return Err(format!("unknown property {prop}")),
                };
                self.set(key, value);
            }
        }
        Ok(())
    }

    /// Columns and values of the pending command, like `push_state_update`.
    pub fn pending(&self) -> (Vec<String>, Vec<Value>) {
        let mut props: Map<String, Value> = Map::new();
        for name in &self.dirty {
            props.insert(
                name.clone(),
                self.props.get(name).cloned().unwrap_or(Value::Null),
            );
            if name == "SetTem" {
                for k in ["TemRec", "TemUn"] {
                    props.insert(k.into(), self.props.get(k).cloned().unwrap_or(Value::Null));
                }
            }
        }
        if !self.buzzer {
            props.insert("Buzzer_ON_OFF".into(), Value::from(1));
        }
        props.into_iter().unzip()
    }

    pub fn clear_dirty(&mut self) {
        self.dirty.clear();
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub ip: String,
    pub port: u16,
    pub mac: String,
    pub name: String,
    pub brand: Option<String>,
    pub model: Option<String>,
    pub version: Option<String>,
}

impl Info {
    pub fn new(ip: &str, port: u16, mac: &str, name: &str) -> Self {
        Info {
            ip: ip.into(),
            port,
            mac: mac.into(),
            name: if name.is_empty() {
                mac.replace(':', "")
            } else {
                name.into()
            },
            brand: None,
            model: None,
            version: None,
        }
    }
}

fn envelope(mac: &str, i: u8, pack: Value) -> Value {
    json!({"cid": "app", "i": i, "t": "pack", "uid": 0, "tcid": mac, "pack": pack})
}

pub struct Device {
    pub info: Info,
    pub cipher: Cipher,
    pub st: State,
    sock: UdpSocket,
    bound: bool,
}

impl Device {
    pub fn open(info: Info, cipher: Cipher) -> Result<Self, Error> {
        let addr = (info.ip.as_str(), info.port)
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| Error::Retry(format!("cannot resolve {}", info.ip)))?;
        let sock = UdpSocket::bind(if addr.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        })?;
        sock.connect(addr)?;
        Ok(Device {
            info,
            cipher,
            st: State::new(),
            sock,
            bound: false,
        })
    }

    pub fn status_message(&self, cols: &[&str]) -> Value {
        envelope(
            &self.info.mac,
            0,
            json!({"t": "status", "mac": self.info.mac, "cols": cols}),
        )
    }

    pub fn command_message(&self, opt: &[String], p: &[Value]) -> Value {
        envelope(
            &self.info.mac,
            0,
            json!({"t": "cmd", "mac": self.info.mac, "opt": opt, "p": p}),
        )
    }

    pub fn bind_message(&self) -> Value {
        envelope(
            &self.info.mac,
            1,
            json!({"t": "bind", "mac": self.info.mac, "uid": 0}),
        )
    }

    /// Encrypts the `pack` member with `cipher` and sends the datagram.
    pub fn send_with(&mut self, mut obj: Value, cipher: &Cipher) -> Result<(), Error> {
        let (enc, tag) = cipher.encrypt(&obj["pack"]).map_err(Error::Fatal)?;
        obj["pack"] = Value::String(enc);
        if let Some(tag) = tag {
            obj["tag"] = Value::String(tag);
        }
        self.sock.send(crate::py::dumps(&obj).as_bytes())?;
        Ok(())
    }

    pub fn send(&mut self, obj: Value) -> Result<(), Error> {
        let cipher = self.cipher.clone();
        self.send_with(obj, &cipher)
    }

    /// Pairs with the unit: ECB first, then GCM, `wait` each. The new key
    /// replaces the generic one in `self.cipher`.
    pub fn bind(&mut self, wait: Duration) -> Result<(), Error> {
        for kind in [Kind::Ecb, Kind::Gcm] {
            let generic = Cipher::generic(kind);
            self.cipher = generic.clone();
            let msg = self.bind_message();
            self.send_with(msg, &generic)?;
            if self.pump(wait, |d| d.bound)? {
                return Ok(());
            }
        }
        Err(Error::Fatal("DeviceTimeoutError".into()))
    }

    /// Asks for the full state; the answer is picked up by `pump`.
    pub fn request_state(&mut self) -> Result<(), Error> {
        let cols = self.st.status_cols();
        let msg = self.status_message(&cols);
        self.send(msg)
    }

    /// Reads datagrams until `done` holds or `wait` runs out; true if `done` held.
    pub fn pump(&mut self, wait: Duration, done: impl Fn(&Device) -> bool) -> Result<bool, Error> {
        let end = Instant::now() + wait;
        let mut buf = vec![0u8; 65535];
        loop {
            if done(self) {
                return Ok(true);
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(false);
            }
            self.sock.set_read_timeout(Some(left))?;
            match self.sock.recv(&mut buf) {
                Ok(n) => self.receive(&buf[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(done(self));
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionReset
                    ) =>
                {
                    eprintln!(
                        "greeclimate.network - ERROR - Connection reported an exception: {e}"
                    );
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// Decodes one datagram; anything malformed is dropped, as greeclimate does.
    fn receive(&mut self, data: &[u8]) {
        let Ok(mut obj) = serde_json::from_slice::<Value>(data) else {
            return;
        };
        match obj.get("pack") {
            Some(Value::String(enc)) if !enc.is_empty() => match self.cipher.decrypt(enc) {
                Ok(pack) => obj["pack"] = pack,
                Err(_) => return,
            },
            // greeclimate decrypts anything else that is set and fails on it.
            Some(_) => return,
            None => {}
        }
        let pack = &obj["pack"];
        let zip = |keys: &Value, vals: &Value| -> Option<Vec<(String, Value)>> {
            let keys = keys.as_array()?;
            let vals = vals.as_array()?;
            Some(
                keys.iter()
                    .zip(vals)
                    .filter_map(|(k, v)| Some((k.as_str()?.to_string(), v.clone())))
                    .collect(),
            )
        };
        match pack["t"].as_str() {
            Some("bindok") => {
                if let Some(key) = pack["key"].as_str() {
                    self.cipher.key = key.as_bytes().to_vec();
                    self.bound = true;
                }
            }
            Some("dat") => {
                if let Some(kv) = zip(&pack["cols"], &pack["dat"]) {
                    self.st.update(kv);
                }
            }
            Some("res") => {
                let vals = match pack.get("val") {
                    Some(Value::Array(a)) if !a.is_empty() => &pack["val"],
                    _ => &pack["p"],
                };
                if let Some(kv) = zip(&pack["opt"], vals) {
                    self.st.update(kv);
                }
            }
            _ => {}
        }
    }
}
