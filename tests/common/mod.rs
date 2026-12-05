// Project: gree-local
// File: tests/common/mod.rs
// Description: A fake unit on localhost that answers like the real one and records what it receives.
// Author: Jan Alexandr Kopřiva
// License: AGPL-3.0-or-later

#![allow(dead_code)]

use gree_local::py::dumps;
use gree_local::wire::{Cipher, Kind};
use serde_json::{json, Map, Value};
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

pub const KEY: &str = "fakekey0123456ab";
pub const MAC: &str = "aabbcc112233";

#[derive(Debug)]
pub struct Received {
    pub datagram: String,
    /// Decrypted `pack` as Python would have dumped it; None if it did not decrypt.
    pub plaintext: Option<String>,
}

/// What the fake unit does with a `cmd` packet.
#[derive(Clone, Copy)]
pub enum Cmd {
    /// Answer with the values it was sent, as the real unit does.
    Echo,
    /// Say nothing, as if the datagram (or the answer) was lost.
    Drop,
    /// Answer with other values than those sent.
    Reject,
}

pub struct Mock {
    pub port: u16,
    received: Arc<Mutex<Vec<Received>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Mock {
    /// `cipher` decrypts what the client sends. A bare scan gets a device
    /// description; status and cmd get answers built from `state`; bind gets `devkey`.
    pub fn start(cipher: Cipher, state: Map<String, Value>, devkey: &str) -> Mock {
        Mock::start_with(cipher, state, devkey, Cmd::Echo)
    }

    pub fn start_with(cipher: Cipher, state: Map<String, Value>, devkey: &str, cmd: Cmd) -> Mock {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let port = sock.local_addr().unwrap().port();
        let received = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (rec, halt, devkey) = (received.clone(), stop.clone(), devkey.to_string());
        let thread = std::thread::spawn(move || {
            let mut buf = vec![0u8; 65535];
            while !halt.load(Ordering::Relaxed) {
                let Ok((n, from)) = sock.recv_from(&mut buf) else {
                    continue;
                };
                let datagram = String::from_utf8_lossy(&buf[..n]).into_owned();
                let obj: Value = serde_json::from_str(&datagram).unwrap();
                let reply = match obj.get("pack").and_then(Value::as_str) {
                    None => {
                        rec.lock().unwrap().push(Received {
                            datagram,
                            plaintext: None,
                        });
                        let pack = json!({"t": "dev", "cid": MAC, "bc": "gree", "brand": "gree", "catalog": "gree",
                            "mac": MAC, "mid": "10001", "model": "gree", "name": "Loznice", "series": "gree",
                            "vender": "1", "ver": "V1.1.13", "lock": 0});
                        let (enc, _) = Cipher::generic(Kind::Ecb).encrypt(&pack).unwrap();
                        json!({"t": "pack", "i": 1, "uid": 0, "cid": "", "tcid": "", "pack": enc})
                    }
                    Some(enc) => {
                        let Ok(pack) = cipher.decrypt(enc) else {
                            rec.lock().unwrap().push(Received {
                                datagram,
                                plaintext: None,
                            });
                            continue;
                        };
                        rec.lock().unwrap().push(Received {
                            datagram,
                            plaintext: Some(dumps(&pack)),
                        });
                        let (answer, i) = match pack["t"].as_str().unwrap() {
                            "status" => {
                                let cols: Vec<&Value> = pack["cols"]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .filter(|c| state.contains_key(c.as_str().unwrap()))
                                    .collect();
                                let dat: Vec<&Value> =
                                    cols.iter().map(|c| &state[c.as_str().unwrap()]).collect();
                                (
                                    json!({"t": "dat", "mac": MAC, "r": 200, "cols": cols, "dat": dat}),
                                    0,
                                )
                            }
                            "cmd" => match cmd {
                                Cmd::Drop => continue,
                                Cmd::Echo => (
                                    json!({"t": "res", "mac": MAC, "r": 200, "opt": pack["opt"], "p": pack["p"], "val": pack["p"]}),
                                    0,
                                ),
                                Cmd::Reject => {
                                    let other: Vec<i64> =
                                        vec![99; pack["p"].as_array().unwrap().len()];
                                    (
                                        json!({"t": "res", "mac": MAC, "r": 200, "opt": pack["opt"], "p": other, "val": other}),
                                        0,
                                    )
                                }
                            },
                            _ => (
                                json!({"t": "bindok", "mac": MAC, "key": devkey, "r": 200}),
                                1,
                            ),
                        };
                        let (enc, tag) = cipher.encrypt(&answer).unwrap();
                        let mut out = json!({"t": "pack", "i": i, "uid": 0, "cid": MAC, "tcid": "", "pack": enc});
                        if let Some(tag) = tag {
                            out["tag"] = Value::String(tag);
                        }
                        out
                    }
                };
                sock.send_to(dumps(&reply).as_bytes(), from).unwrap();
            }
        });
        Mock {
            port,
            received,
            stop,
            thread: Some(thread),
        }
    }

    pub fn finish(mut self) -> Vec<Received> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
        std::mem::take(&mut *self.received.lock().unwrap())
    }
}
