// Project: gree-local
// File: src/lib.rs
// Description: Runs the CLI against the units: connect, read state, write changes.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

pub mod auto;
pub mod cli;
pub mod config;
pub mod device;
pub mod discovery;
pub mod eye;
pub mod hci;
pub mod py;
pub mod unit;
pub mod wire;

use chrono::Local;
use cli::Args;
use device::{enum_name, Device, Info, FANS, HSWING, MODES, UNITS, VSWING};
use serde_json::{json, Value};
use std::fs;
use std::io::{self, Write};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::Duration;
use wire::{Cipher, Kind};

#[derive(Debug)]
pub enum Error {
    /// Network trouble worth another attempt (Python: OSError, TimeoutError).
    Retry(String),
    /// Message printed as is, exit code 1 (Python: `sys.exit("...")`).
    Exit(String),
    /// Anything else (Python: an unhandled exception), exit code 1.
    Fatal(String),
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Retry(e.to_string())
    }
}

const SETTABLE: &[&str] = &[
    "power",
    "mode",
    "target_temperature",
    "temperature_units",
    "fan_speed",
    "horizontal_swing",
    "vertical_swing",
    "xfan",
    "sleep",
    "light",
    "quiet",
    "turbo",
    "anion",
    "fresh_air",
    "steady_heat",
    "power_save",
    "buzzer",
    "target_humidity",
];

/// Where device.json and temperatures.csv live: `GREE_DIR`, else next to the
/// executable (or the project root when run from `target/release`).
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("GREE_DIR") {
        return dir.into();
    }
    let exe = std::env::current_exe().ok();
    let dir = exe
        .as_deref()
        .and_then(Path::parent)
        .unwrap_or(Path::new("."));
    let name = dir.file_name().and_then(|n| n.to_str());
    let cargo_layout = matches!(name, Some("release" | "debug"))
        && dir
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|n| n == "target");
    match dir.parent().and_then(Path::parent) {
        Some(root) if cargo_layout => root.to_path_buf(),
        _ => dir.to_path_buf(),
    }
}

/// Case-insensitive substring filter on name and MAC; empty matches everything.
pub fn matches(info: &Info, name: &str) -> bool {
    name.is_empty()
        || format!("{} {}", info.name, info.mac)
            .to_lowercase()
            .contains(&name.to_lowercase())
}

#[derive(Debug, PartialEq)]
pub enum Coerced {
    Bool(bool),
    Int(i64),
    /// Class name and value of an enum member.
    Enum(&'static str, i64),
}

impl Coerced {
    pub fn int(&self) -> i64 {
        match self {
            Coerced::Bool(b) => i64::from(*b),
            Coerced::Int(n) | Coerced::Enum(_, n) => *n,
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum CoerceError {
    /// Python `SystemExit` with this message.
    Exit(String),
    /// Python `ValueError`.
    Value,
}

/// 'light=on' -> true, 'mode=heat' -> Mode.Heat, 'target_temperature=22' -> 22.
pub fn coerce(prop: &str, raw: &str) -> Result<Coerced, CoerceError> {
    if !SETTABLE.contains(&prop) {
        return Err(CoerceError::Exit(format!(
            "unknown property '{prop}', known: {}",
            SETTABLE.join(", ")
        )));
    }
    let lower = raw.to_lowercase();
    let enum_type = match prop {
        "mode" => Some(("Mode", MODES)),
        "temperature_units" => Some(("TemperatureUnits", UNITS)),
        "fan_speed" => Some(("FanSpeed", FANS)),
        "horizontal_swing" => Some(("HorizontalSwing", HSWING)),
        "vertical_swing" => Some(("VerticalSwing", VSWING)),
        _ => None,
    };
    if let Some((class, names)) = enum_type {
        if let Some(i) = names.iter().position(|n| n.to_lowercase() == lower) {
            return Ok(Coerced::Enum(class, i as i64));
        }
        let n = py::int(raw).ok_or(CoerceError::Value)?;
        return if (0..names.len() as i64).contains(&n) {
            Ok(Coerced::Enum(class, n))
        } else {
            Err(CoerceError::Value)
        };
    }
    match lower.as_str() {
        "on" | "1" | "true" => Ok(Coerced::Bool(true)),
        "off" | "0" | "false" => Ok(Coerced::Bool(false)),
        _ => py::int(raw).map(Coerced::Int).ok_or(CoerceError::Value),
    }
}

fn index_of(names: &[&str], lower: &str) -> i64 {
    names
        .iter()
        .position(|n| n.to_lowercase() == lower)
        .unwrap_or(0) as i64
}

fn read_cache(path: &Path) -> Result<Device, Error> {
    let text = fs::read_to_string(path)?;
    let c: Value = serde_json::from_str(&text)
        .map_err(|e| Error::Fatal(format!("{}: {e}", path.display())))?;
    let field = |k: &str| {
        c.get(k)
            .ok_or_else(|| Error::Fatal(format!("{}: missing \"{k}\"", path.display())))
    };
    let text_of = |k: &str| field(k).map(|v| v.as_str().unwrap_or_default().to_string());
    let port = field("port")?
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .ok_or_else(|| Error::Fatal(format!("{}: bad \"port\"", path.display())))?;
    let info = Info::new(&text_of("ip")?, port, &text_of("mac")?, &text_of("name")?);
    // Files written by the Python tool have no "cipher" and always meant GCM.
    let kind = if c.get("cipher").and_then(Value::as_str) == Some("ecb") {
        Kind::Ecb
    } else {
        Kind::Gcm
    };
    Device::open(info, Cipher::with_key(kind, &text_of("key")?))
}

fn write_cache(path: &Path, dev: &Device) -> io::Result<()> {
    let mut v = json!({
        "ip": dev.info.ip,
        "port": dev.info.port,
        "mac": dev.info.mac,
        "name": dev.info.name,
        "key": String::from_utf8_lossy(&dev.cipher.key),
    });
    if dev.cipher.kind == Kind::Ecb {
        v["cipher"] = json!("ecb");
    }
    // Built beside the target and renamed: a crash must not leave an empty cache that
    // is read as the only truth. The new file is private, whatever the old one was.
    let mut partial = path.as_os_str().to_owned();
    partial.push(".tmp");
    let partial = PathBuf::from(partial);
    // create_new after removing leftovers: mode 0600 only applies to a newly created file, and an old .tmp (other permissions,
    // a symlink) would take over the unit key; fsync before rename, or a power cut on the Pi leaves an empty
    // device.json
    let _ = fs::remove_file(&partial);
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut file = opts.open(&partial)?;
    let zapis = file
        .write_all(py::dumps(&v).as_bytes())
        .and_then(|_| file.sync_all());
    drop(file);
    if let Err(e) = zapis {
        let _ = fs::remove_file(&partial); // never leave a half-written key file on disk
        return Err(e);
    }
    fs::rename(&partial, path)?;
    if let Some(dir) = path.parent() {
        let _ = fs::File::open(dir).and_then(|d| d.sync_all());
    }
    Ok(())
}

/// Whether the cached unit is the one --ip / --name ask for (no option asks for it).
pub fn wants_cached(args: &Args, info: &Info) -> bool {
    args.ip
        .as_deref()
        .is_none_or(|ip| ip.is_empty() || ip == info.ip)
        && matches(info, &args.name)
}

/// Connected devices: from the cache without a scan, else scan, bind, save the key.
fn connect(args: &Args, dir: &Path) -> Result<Vec<Device>, Error> {
    let cache = dir.join("device.json");
    if cache.exists() && !args.rebind && !args.list {
        return Ok(vec![read_cache(&cache)?]);
    }
    let target = match args.ip.as_deref().filter(|s| !s.is_empty()) {
        Some(ip) => Some(
            ip.parse::<Ipv4Addr>()
                .map_err(|_| Error::Fatal(format!("Expected 4 octets in '{ip}'")))?,
        ),
        None => None,
    };
    let found: Vec<Info> = discovery::scan(target, discovery::port(), Duration::from_secs(5))?
        .into_iter()
        .filter(|i| matches(i, &args.name))
        .collect();
    let single = found.len() == 1;
    let mut devices = Vec::new();
    for info in found {
        let mut dev = Device::open(info, Cipher::generic(Kind::Ecb))?;
        // Bind must follow the scan immediately, otherwise the unit stays silent.
        dev.bind(Duration::from_secs(10))?;
        if single {
            write_cache(&cache, &dev)
                .map_err(|e| Error::Fatal(format!("{}: {e}", cache.display())))?;
        }
        devices.push(dev);
    }
    Ok(devices)
}

/// Error code and outdoor temperature, which the library does not request.
fn extras(dev: &mut Device) -> Result<(String, Option<i64>), Error> {
    let msg = dev.status_message(&["AllErr", "OutEnvTem"]);
    dev.send(msg)?;
    dev.pump(Duration::from_secs(3), |d| d.st.raw("OutEnvTem").is_some())?;
    let outdoor = dev.st.int("OutEnvTem").map(|t| t.saturating_sub(40));
    Ok((py::show(dev.st.raw("AllErr")), outdoor))
}

fn fatal(e: String) -> Error {
    Error::Fatal(e)
}

fn log_line(dev: &Device, fault: &str, outside: Option<i64>) -> Result<String, Error> {
    let st = &dev.st;
    let now = Local::now().format("%Y-%m-%dT%H:%M:%S");
    let current = py::show_int(st.current_temperature().map_err(fatal)?);
    let target = py::show_int(st.target_temperature().map_err(fatal)?);
    Ok(format!(
        "{now},{current},{},{target},{},{},{},{},{},{fault}\n",
        py::show_int(outside),
        py::show_bool(st.power()),
        enum_name(MODES, st.raw("Mod")),
        enum_name(FANS, st.raw("WdSpd")),
        py::show(st.raw("Quiet")),
        py::show_bool(st.flag("Tur")),
    ))
}

fn status_line(dev: &Device, fault: &str, outside: Option<i64>) -> Result<String, Error> {
    let st = &dev.st;
    Ok(format!(
        "{}  power={}  mode={}  set={}  temp={}  outside={}  error={}  fan={}  light={}  sleep={}  quiet={}  turbo={}  xfan={}",
        dev.info.ip,
        py::show_bool(st.power()),
        enum_name(MODES, st.raw("Mod")),
        py::show_int(st.target_temperature().map_err(fatal)?),
        py::show_int(st.current_temperature().map_err(fatal)?),
        py::show_int(outside),
        fault,
        enum_name(FANS, st.raw("WdSpd")),
        py::show_bool(st.flag("Lig")),
        py::show_bool(st.flag("SwhSlp")),
        py::show(st.raw("Quiet")),
        py::show_bool(st.flag("Tur")),
        py::show_bool(st.flag("Blo")),
    ))
}

fn write_log(path: &Path, line_for: impl FnOnce() -> Result<String, Error>) -> Result<(), Error> {
    if !path.exists() {
        fs::write(
            path,
            "time,temp,outside,target,power,mode,fan,quiet,turbo,error\n",
        )?;
    }
    let line = line_for()?;
    fs::OpenOptions::new()
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())?;
    Ok(())
}

fn run(args: &Args) -> Result<(), Error> {
    let dir = data_dir();
    let mut devices = connect(args, &dir)?;
    if devices.is_empty() {
        let suffix = if args.name.is_empty() {
            String::new()
        } else {
            format!(" pro '{}'", args.name)
        };
        return Err(Error::Exit(format!("no unit found{suffix}")));
    }
    for dev in &mut devices {
        if args.list {
            println!("{}\t{}\t{}", dev.info.name, dev.info.ip, dev.info.mac);
            continue;
        }

        // Always read first, even before a write: the temperature command
        // carries TemUn and TemRec from the local copy, and an empty copy
        // would switch the unit to Fahrenheit. Read-modify-write, not blind write.
        dev.request_state()?;
        if !dev.pump(Duration::from_secs(10), |d| d.st.is_valid())? {
            return Err(Error::Retry(String::new()));
        }

        let (fault, outside) = if args.status || args.log {
            extras(dev)?
        } else {
            (String::new(), None)
        };

        if args.log {
            write_log(&dir.join("temperatures.csv"), || {
                log_line(dev, &fault, outside)
            })?;
        }

        if args.status {
            println!("{}", status_line(dev, &fault, outside)?);
            continue;
        }

        if args.settime {
            // 'time' is not a state column, so it goes out as its own command.
            let now = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
            let msg = dev.command_message(&["time".to_string()], &[Value::String(now.clone())]);
            send_confirmed(dev, msg)?;
            println!("hodiny nastaveny na {now}");
        }

        // Power is touched only on request, else --set light=1 would switch the unit on too.
        if args.off {
            dev.st.set("Pow", 0);
        }
        if args.on {
            dev.st.set("Pow", 1);
        }
        if let Some(t) = args.temp {
            dev.st.set_target_temperature(t).map_err(fatal)?;
        }
        if let Some(m) = &args.mode {
            dev.st.set("Mod", index_of(MODES, m));
        }
        if let Some(f) = &args.fan {
            dev.st.set("WdSpd", index_of(FANS, f));
        }
        for pair in &args.set {
            let Some((prop, raw)) = pair.split_once('=') else {
                return Err(Error::Exit(format!(
                    "--set expects property=value, got '{pair}'"
                )));
            };
            let value = match coerce(prop, raw) {
                Ok(v) => v,
                Err(CoerceError::Exit(msg)) => return Err(Error::Exit(msg)),
                Err(CoerceError::Value) => {
                    return Err(Error::Fatal(format!("invalid value '{raw}' for {prop}")))
                }
            };
            dev.st.set_property(prop, value.int()).map_err(fatal)?;
        }

        apply_changes(dev)?;
        println!("ok: {} {}", dev.info.name, dev.info.ip);
    }
    Ok(())
}

/// Sends a command and waits for the unit to answer it (or, failing that, a state request).
fn send_confirmed(dev: &mut Device, msg: Value) -> Result<(), Error> {
    let before = dev.st.updates();
    dev.send(msg)?;
    let fresh = |d: &Device| d.st.updates() > before;
    let mut heard = dev.pump(Duration::from_secs(3), fresh)?;
    if !heard {
        dev.request_state()?;
        heard = dev.pump(Duration::from_secs(3), fresh)?;
    }
    if heard {
        Ok(())
    } else {
        Err(Error::Retry("the unit did not confirm the change".into()))
    }
}

/// Sends the pending command and checks that the unit took it: a UDP datagram can
/// be lost, and the unit answers a command with its new values (or, failing that,
/// with a fresh state). No answer or a different value is a `Retry`, which reruns
/// the whole job; it reads the state first, so only what is still wrong is sent again.
pub fn apply_changes(dev: &mut Device) -> Result<(), Error> {
    if !dev.st.has_dirty() {
        return Ok(());
    }
    let (opt, p) = dev.st.pending();
    let msg = dev.command_message(&opt, &p);
    send_confirmed(dev, msg)?;
    for (key, want) in opt.iter().zip(&p) {
        // The buzzer flag is an instruction, not a value the unit reports back.
        if key != "Buzzer_ON_OFF" && dev.st.raw(key) != Some(want) {
            return Err(Error::Retry(format!(
                "the unit reports {key}={}, not {}",
                py::show(dev.st.raw(key)),
                py::show(Some(want))
            )));
        }
    }
    dev.st.clear_dirty();
    Ok(())
}

/// A Wi-Fi dropout must not fail the night job, hence three attempts.
pub fn run_with_retry(args: &Args) -> Result<(), Error> {
    for attempt in 1..=3 {
        match run(args) {
            Err(Error::Retry(e)) if attempt < 3 => {
                eprintln!("attempt {attempt} failed ({e}), retrying");
                std::thread::sleep(Duration::from_secs(10));
            }
            other => return other,
        }
    }
    unreachable!("the last attempt returns")
}

/// Mirrors the old `--selftest`: quick sanity checks, prints "ok".
pub fn selftest() {
    let info = Info::new("1.2.3.4", 7000, "aabbcc112233", "Loznice");
    assert!(matches(&info, "") && matches(&info, "LOZ") && matches(&info, "112233"));
    assert!(!matches(&info, "kuchyn"));
    let to_vec = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        cli::parse(&to_vec(&["--temp", "22"])).map(|a| a.temp),
        Ok(Some(22))
    );
    assert_eq!(coerce("light", "on"), Ok(Coerced::Bool(true)));
    assert_eq!(coerce("light", "0"), Ok(Coerced::Bool(false)));
    assert_eq!(coerce("mode", "heat"), Ok(Coerced::Enum("Mode", 4)));
    assert_eq!(coerce("fan_speed", "5"), Ok(Coerced::Enum("FanSpeed", 5)));
    assert_eq!(coerce("target_temperature", "22"), Ok(Coerced::Int(22)));
    println!("ok");
}
