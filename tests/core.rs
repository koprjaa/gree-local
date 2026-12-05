// Project: gree-local
// File: tests/core.rs
// Description: Port of the original Python tests plus tests for the bugs fixed in the rewrite.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

mod common;

use common::{Cmd, Mock, KEY, MAC};
use gree_local::cli::parse;
use gree_local::device::{enum_name, Device, Info, State, MODES};
use gree_local::discovery;
use gree_local::wire::{Cipher, Kind};
use gree_local::{coerce, matches, CoerceError, Coerced};
use serde_json::{json, Map, Value};
use std::net::{Ipv4Addr, UdpSocket};
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

fn argv(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

#[test]
fn matches_filters_by_name_or_mac_substring_case_insensitive() {
    let info = Info::new("1.2.3.4", 7000, "aabbcc112233", "Loznice");
    assert!(matches(&info, "")); // no filter lets everything through
    assert!(matches(&info, "LOZ"));
    assert!(matches(&info, "112233"));
    assert!(!matches(&info, "kuchyn"));
}

#[test]
fn coerce_bool_enum_and_int_values() {
    assert_eq!(coerce("light", "on"), Ok(Coerced::Bool(true)));
    assert_eq!(coerce("light", "0"), Ok(Coerced::Bool(false)));
    assert_eq!(coerce("mode", "heat"), Ok(Coerced::Enum("Mode", 4)));
    assert_eq!(coerce("fan_speed", "5"), Ok(Coerced::Enum("FanSpeed", 5)));
    assert_eq!(coerce("target_temperature", "22"), Ok(Coerced::Int(22)));
}

#[test]
fn coerce_rejects_unknown_property() {
    assert!(matches!(
        coerce("neexistuje", "1"),
        Err(CoerceError::Exit(_))
    ));
}

#[test]
fn parse_cli_arguments() {
    let args = parse(&argv(&[
        "--temp", "22", "--set", "light=on", "--set", "quiet=1",
    ]))
    .unwrap();
    assert_eq!(args.temp, Some(22));
    assert_eq!(args.set, ["light=on", "quiet=1"]);
    assert!(!args.on);
    assert!(!args.off);
}

#[test]
fn enum_name_falls_back_to_raw_value_when_unknown() {
    assert_eq!(enum_name(MODES, Some(&json!(4))), "Heat");
    assert_eq!(enum_name(MODES, Some(&json!(999))), "999");
}

#[test]
fn device_json_with_the_key_is_not_in_git() {
    // device.json carries the key of the paired unit and belongs only on the machine that paired.
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let git = |args: &[&str]| Command::new("git").args(args).current_dir(root).output();
    let Ok(listed) = git(&["ls-files", "device.json"]) else {
        return; // no git on this machine, e.g. a source tarball build
    };
    if !listed.status.success() {
        return; // not a git checkout
    }
    assert!(listed.stdout.is_empty());
    assert!(git(&["check-ignore", "-q", "device.json"])
        .unwrap()
        .status
        .success());
}

#[test]
fn selftest_prints_ok() {
    let out = Command::new(env!("CARGO_BIN_EXE_gree-ac"))
        .arg("--selftest")
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ok\n");
}

fn status_against(kind: Kind, cache: Value) -> Output {
    let state: Map<String, Value> = serde_json::from_value(
        json!({"Pow": 1, "Mod": 1, "SetTem": 24, "TemSen": 64, "TemUn": 0, "TemRec": 0}),
    )
    .unwrap();
    let mock = Mock::start(Cipher::with_key(kind, KEY), state, "unused");
    let dir = tempfile::tempdir().unwrap();
    let mut cache = cache;
    cache["port"] = json!(mock.port);
    std::fs::write(dir.path().join("device.json"), cache.to_string()).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_gree-ac"))
        .arg("--status")
        .env("GREE_DIR", dir.path())
        .output()
        .unwrap();
    mock.finish();
    out
}

// The Python tool always read device.json as a GCM unit, so an ECB unit worked
// right after pairing but failed from the cache. The rewrite records the cipher.
#[test]
fn ecb_unit_works_from_the_cache() {
    let cache =
        json!({"ip": "127.0.0.1", "mac": MAC, "name": "Loznice", "key": KEY, "cipher": "ecb"});
    let out = status_against(Kind::Ecb, cache);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.starts_with("127.0.0.1  power=True  mode=Cool  set=24  temp=24"),
        "{text}"
    );
}

#[test]
fn cache_without_cipher_field_is_gcm_as_before() {
    let cache = json!({"ip": "127.0.0.1", "mac": MAC, "name": "Loznice", "key": KEY});
    let out = status_against(Kind::Gcm, cache);
    assert!(String::from_utf8_lossy(&out.stdout).contains("power=True"));
}

#[test]
fn pairing_an_ecb_unit_records_the_cipher_in_the_cache() {
    let dir = tempfile::tempdir().unwrap();
    let mock = Mock::start(Cipher::generic(Kind::Ecb), Map::new(), "devkey0123456789");
    let out = Command::new(env!("CARGO_BIN_EXE_gree-ac"))
        .args(["--ip", "127.0.0.1", "--list"])
        .env("GREE_DIR", dir.path())
        .env("GREE_PORT", mock.port.to_string())
        .output()
        .unwrap();
    mock.finish();
    assert!(out.status.success());
    let cache: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("device.json")).unwrap())
            .unwrap();
    assert_eq!(cache["cipher"], "ecb");
    assert_eq!(cache["key"], "devkey0123456789");
}

#[cfg(unix)]
#[test]
fn cache_with_the_key_is_private_to_the_user() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mock = Mock::start(Cipher::generic(Kind::Ecb), Map::new(), "devkey0123456789");
    Command::new(env!("CARGO_BIN_EXE_gree-ac"))
        .args(["--ip", "127.0.0.1", "--list"])
        .env("GREE_DIR", dir.path())
        .env("GREE_PORT", mock.port.to_string())
        .output()
        .unwrap();
    mock.finish();
    let mode = std::fs::metadata(dir.path().join("device.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o077, 0);
}

// Findings of the audit against greeclimate's behaviour.

fn answer_scan_once(kind: Kind) -> (u16, std::thread::JoinHandle<()>) {
    let unit = UdpSocket::bind("127.0.0.1:0").unwrap();
    unit.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let port = unit.local_addr().unwrap().port();
    let thread = std::thread::spawn(move || {
        let mut buf = [0u8; 1024];
        let (_, from) = unit.recv_from(&mut buf).unwrap();
        let pack = json!({"t": "dev", "cid": MAC, "mac": MAC, "name": "Loznice"});
        let (enc, _) = Cipher::generic(kind).encrypt(&pack).unwrap();
        let reply = json!({"t": "pack", "i": 1, "uid": 0, "cid": "", "tcid": "", "pack": enc});
        unit.send_to(gree_local::py::dumps(&reply).as_bytes(), from)
            .unwrap();
    });
    (port, thread)
}

fn scan_answered_with(kind: Kind) -> usize {
    let (port, thread) = answer_scan_once(kind);
    let found = discovery::scan(Some(Ipv4Addr::LOCALHOST), port, Duration::from_millis(800));
    thread.join().unwrap();
    found.map_err(|_| ()).unwrap().len()
}

// greeclimate reads scan answers with the ECB key only; a GCM answer was never accepted.
#[test]
fn scan_answer_is_read_with_the_ecb_key_only() {
    assert_eq!(scan_answered_with(Kind::Ecb), 1);
    assert_eq!(scan_answered_with(Kind::Gcm), 0);
}

// greeclimate decrypts every non-empty "pack"; a plain object makes it raise and the datagram is dropped.
#[test]
fn unencrypted_pack_object_is_dropped() {
    let unit = UdpSocket::bind("127.0.0.1:0").unwrap();
    unit.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let info = Info::new("127.0.0.1", unit.local_addr().unwrap().port(), MAC, "x");
    let mut dev = Device::open(info, Cipher::with_key(Kind::Gcm, KEY))
        .map_err(|_| ())
        .unwrap();
    dev.request_state().map_err(|_| ()).unwrap();
    let mut buf = [0u8; 4096];
    let (_, from) = unit.recv_from(&mut buf).unwrap();
    let fake = br#"{"t": "pack", "pack": {"t": "dat", "cols": ["Pow"], "dat": [1]}}"#;
    unit.send_to(fake, from).unwrap();
    let valid = dev
        .pump(Duration::from_millis(500), |d| d.st.is_valid())
        .map_err(|_| ())
        .unwrap();
    assert!(!valid);
}

// Values come off the network; arithmetic on them must not panic (debug) or wrap (release).
#[test]
fn extreme_numbers_from_the_unit_do_not_overflow() {
    let mut st = State::new();
    st.update(vec![
        ("TemSen".into(), json!(i64::MIN)),
        ("TemUn".into(), json!(0)),
    ]);
    assert!(st.current_temperature().is_ok());
    st.set_property("target_humidity", i64::MIN).unwrap();

    let state: Map<String, Value> = serde_json::from_value(
        json!({"Pow": 1, "SetTem": 24, "TemRec": 0, "TemSen": i64::MIN, "OutEnvTem": i64::MIN}),
    )
    .unwrap();
    let mock = Mock::start(Cipher::with_key(Kind::Gcm, KEY), state, "unused");
    let dir = tempfile::tempdir().unwrap();
    let cache =
        json!({"ip": "127.0.0.1", "port": mock.port, "mac": MAC, "name": "Loznice", "key": KEY});
    std::fs::write(dir.path().join("device.json"), cache.to_string()).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_gree-ac"))
        .arg("--status")
        .env("GREE_DIR", dir.path())
        .output()
        .unwrap();
    mock.finish();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

// Python ints do not overflow: a huge --temp is a valid int that fails the range check later (exit 1, not 2).
#[test]
fn huge_integer_arguments_parse() {
    assert_eq!(
        parse(&argv(&["--temp", "99999999999999999999"]))
            .unwrap()
            .temp,
        Some(i64::MAX)
    );
    assert_eq!(
        parse(&argv(&["--temp=-99999999999999999999"]))
            .unwrap()
            .temp,
        Some(i64::MIN)
    );
}

// An existing device.json (the Python tool made it world-readable) must not keep its mode when the key is rewritten.
#[cfg(unix)]
#[test]
fn rewriting_an_existing_cache_makes_it_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("device.json");
    std::fs::write(&path, "{}").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let mock = Mock::start(Cipher::generic(Kind::Ecb), Map::new(), "devkey0123456789");
    let out = Command::new(env!("CARGO_BIN_EXE_gree-ac"))
        .args(["--ip", "127.0.0.1", "--list", "--rebind"])
        .env("GREE_DIR", dir.path())
        .env("GREE_PORT", mock.port.to_string())
        .output()
        .unwrap();
    mock.finish();
    assert!(out.status.success());
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("devkey0123456789"));
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o077,
        0
    );
}

// A datagram can be lost; the command is checked against what the unit says.

fn unit_with(cmd: Cmd, state: Value) -> (Mock, Device) {
    let state: Map<String, Value> = serde_json::from_value(state).unwrap();
    let mock = Mock::start_with(Cipher::with_key(Kind::Gcm, KEY), state, "unused", cmd);
    let info = Info::new("127.0.0.1", mock.port, MAC, "Loznice");
    let dev = Device::open(info, Cipher::with_key(Kind::Gcm, KEY)).unwrap();
    (mock, dev)
}

#[test]
fn a_confirmed_command_is_applied() {
    let (mock, mut dev) = unit_with(Cmd::Echo, json!({"Pow": 0}));
    dev.st.set("Pow", 1);
    gree_local::apply_changes(&mut dev).unwrap();
    assert!(!dev.st.has_dirty());
    mock.finish();
}

#[test]
fn a_lost_command_is_an_error_not_ok() {
    let (mock, mut dev) = unit_with(Cmd::Drop, json!({"Pow": 0}));
    dev.st.set("Pow", 1);
    let error = gree_local::apply_changes(&mut dev).unwrap_err();
    assert!(matches!(error, gree_local::Error::Retry(_)));
    mock.finish();
}

#[test]
fn a_lost_answer_is_accepted_when_the_state_shows_the_change() {
    let (mock, mut dev) = unit_with(Cmd::Drop, json!({"Pow": 1}));
    dev.st.set("Pow", 1);
    gree_local::apply_changes(&mut dev).unwrap();
    mock.finish();
}

#[test]
fn a_command_the_unit_answers_with_other_values_is_an_error() {
    let (mock, mut dev) = unit_with(Cmd::Reject, json!({"Pow": 0}));
    dev.st.set("Pow", 1);
    let error = gree_local::apply_changes(&mut dev).unwrap_err();
    match error {
        gree_local::Error::Retry(msg) => assert!(msg.contains("Pow"), "{msg}"),
        _ => panic!("expected a retry"),
    }
    mock.finish();
}

#[test]
fn a_failed_cache_write_keeps_the_old_cache() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("device.json");
    std::fs::write(&path, "{\"old\": true}").unwrap();
    // The file the new cache is built in cannot be created.
    std::fs::create_dir(dir.path().join("device.json.tmp")).unwrap();
    let mock = Mock::start(Cipher::generic(Kind::Ecb), Map::new(), "devkey0123456789");
    let out = Command::new(env!("CARGO_BIN_EXE_gree-ac"))
        .args(["--ip", "127.0.0.1", "--list", "--rebind"])
        .env("GREE_DIR", dir.path())
        .env("GREE_PORT", mock.port.to_string())
        .output()
        .unwrap();
    mock.finish();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"old\": true}");
}
