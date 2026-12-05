# The Gree LAN protocol, as the unit actually behaves

Everything here was checked against one unit (a Syen Bora Plus, which is a rebadged Gree) with a U-WB05RT13 WiFi module. Where a point comes from documentation or other projects instead of the unit, it says so.

## Transport

JSON over UDP port 7000. Every request is wrapped like this:

```json
{"cid": "app", "i": 0, "t": "pack", "uid": 0, "tcid": "<unit MAC>", "pack": "<base64 ciphertext>", "tag": "<base64 GCM tag>"}
```

The unit answers with the same envelope. `scan` is the only request that goes out unencrypted.

## Encryption

Older modules use AES-128-ECB with PKCS#7 padding. Firmware above 1.23 uses AES-128-GCM with a fixed nonce and fixed associated data:

| | Value |
|---|---|
| ECB key for scan and the first bind | `a3K8Bx%2r8Y7#xDh` |
| GCM key for scan and the first bind | `{yxAHAY_Lm6pbC/<` |
| GCM nonce | `54 40 78 44 49 67 5a 51 6c 5e 63 13` |
| GCM associated data | `qualcomm-test` |

These are public protocol constants, not secrets. `bind` returns a per-unit key, and every later request uses that key instead.

Some units send base64 with non-zero trailing bits. A strict decoder rejects those replies, so `wire.rs` decodes them leniently. `decrypt_verified` checks the GCM tag. The greeclimate-compatible `decrypt` skips the check so its output stays byte-identical to that library.

## Reading and writing

Read state with `{"t": "status", "mac": "...", "cols": ["Pow", "Mod", ...]}`. The reply carries `cols` and `dat` in the same order. A column the unit does not know is left out of the reply rather than reported as an error.

Write with `{"t": "cmd", "mac": "...", "opt": ["SetTem"], "p": [23]}`. Firmware V3.4.M reports the applied values in `p`. Other versions use `val`, so read both.

| Column | Meaning |
|---|---|
| `Pow` | power |
| `Mod` | 0 Auto, 1 Cool, 2 Dry, 3 Fan, 4 Heat |
| `SetTem` | target temperature |
| `TemSen` | indoor sensor reading + 40 |
| `OutEnvTem` | outdoor temperature + 40 |
| `WdSpd` | fan: 0 Auto, 1 Low ... 5 High |
| `SwUpDn` | vertical louvre; 6 = fixed lowest position |
| `SwingLfRig` | horizontal swing |
| `Tur` | turbo |
| `SvSt` | "energy saving" (see the caution in [unit.md](unit.md)) |
| `Lig` | display light |
| `AllErr` | error code |
| `time` | the unit's clock, writable as `YYYY-MM-DD HH:MM:SS` |
| `EnvTem`, `CpsTem` | raw sensor and its compensation; `TemSen = EnvTem - CpsTem` |
| `Buzzer_ON_OFF` | beep suppression, see below |

`model` and `series` both answer `"gree"`. `ModelType` returns a number nobody has mapped publicly. `hid` identifies only the WiFi module. The real model is on the label and nowhere in the protocol.

## Traps

1. **Write temperatures with read-modify-write.** greeclimate always attaches `TemUn` and `TemRec` from its cache when it sends `SetTem`. Write before the first read and it sends `null`, and the unit switches to Fahrenheit.
2. **`Buzzer_ON_OFF` does not stick.** The unit reads it back as 0 and beeps on every command unless `Buzzer_ON_OFF: 1` is part of that command. `unit.rs` adds it to every write.
3. **The clock drifts by an hour** around daylight saving changes. Set it with `time`.
4. greeclimate's `bind(key=...)` returns before it creates the socket, and `update_state()` does not wait for the reply. Neither applies to this crate. They are noted here for anyone comparing with Python.

## Cloud dependency of firmware 1.31

Module firmware U-WB05RT13 V1.31 does not enable the local API (bind, status, cmd) until it has completed a TLS session with the vendor cloud on port 1813. Until then it answers only `scan`. If the unit is cut off from the internet, it loses local control after every reboot.

What restores it is a local server that answers the module's `dis` request over TLS, such as [SilentLeader/greeaclocalserver](https://github.com/SilentLeader/greeaclocalserver), with the cloud hostname resolved to that server. The shape of the `dis` answer does not matter; two different reply shapes were tested and behaved the same. What matters is that the session completes. That server is not part of this repository.

Two failure modes when blocking the unit from the internet:

- **Block with DROP, not REJECT.** An instant TCP RST, or a DNS answer of `0.0.0.0`, makes the module reboot every 6 seconds. A slow failure (DROP, unresolvable name) does not.
- A RST arriving 0.1 ms after the SYN, when the real round trip to the cloud is about 15 ms, comes from your own router. Comparing RST latency with RTT is a quick way to find a local blocker.
