# gree-local

Local control of a Gree air conditioner, plus what reverse engineering its WiFi module showed.

[![CI](https://github.com/koprjaa/gree-local/actions/workflows/ci.yml/badge.svg)](https://github.com/koprjaa/gree-local/actions/workflows/ci.yml)
[![License: AGPL-3.0-or-later](https://img.shields.io/badge/license-AGPL--3.0--or--later-blue.svg)](LICENSE)

## What it does

It runs one Gree wall unit (a Syen Bora Plus) in a flat without the vendor cloud or app. Five programs share one library:

| Program | Runs on | Job |
|---|---|---|
| `gree-ac` | anywhere | command line: pair, read state, set mode, temperature, fan, swing |
| `gree-auto` | Raspberry Pi, cron every minute | decides mode and temperature from who is home, the room sensor, the season and the outdoor temperature |
| `gree-ui` | Raspberry Pi, systemd | web page for the phone: who is home, mode, temperature, fan speed, louvres, Turbo, Quiet, Eco, Sleep, X-Fan, Health, 8 °C heat, light and daily on and off timers. A manual change pauses the automation for 2 hours |
| `eye-scan` | Raspberry Pi, systemd | reads a Teltonika EYE temperature and humidity sensor over raw Bluetooth HCI, without bluetoothd |
| `gree-watch` | router, cron every 5 minutes | puts the unit into Auto if the Pi stops answering |

| Phone, light | Phone, dark |
|---|---|
| <img src="docs/img/ui-phone-light.png" width="300" alt="Web control on a phone, light"> | <img src="docs/img/ui-phone-dark.png" width="300" alt="Web control on a phone, dark"> |

What the unit does and does not do, learned on the way:

- [docs/protocol.md](docs/protocol.md): the LAN protocol, its encryption, the columns, and the traps (Fahrenheit after a blind write, the beep that comes back, the cloud check in firmware 1.31)
- [docs/firmware.md](docs/firmware.md): why a room thermometer cannot be fed to the unit over WiFi, from the firmware's UART frame
- [docs/unit.md](docs/unit.md): Auto ignores the set temperature, the sensor sits under the ceiling, how Dry really works

## Install

Build for the machine you run on:

```bash
cargo build --release
```

For a Raspberry Pi and an ARM router, build static binaries from any machine with [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild):

```bash
cargo zigbuild --release --target aarch64-unknown-linux-musl
cargo zigbuild --release --target armv7-unknown-linux-musleabihf
```

Pair once with `gree-ac --list`. It finds the unit and writes `device.json` with its IP, MAC and key. Copy those into `config.toml` (see [deploy/config.example.toml](deploy/config.example.toml)) and keep both files out of git.

## Use

```bash
gree-ac --status
gree-ac --on --mode heat --temp 22
gree-auto --config config.toml --dry-run     # show the decision, send nothing
```

[deploy/](deploy/) has the systemd units and cron lines. `gree-ui` listens on localhost and has no login, so publish it only to a trusted network, for example with `tailscale serve --bg --https=8088 http://127.0.0.1:8089`.

The Gree app keeps its timers in the vendor cloud, so `gree-ui` runs them itself and stores them in `timers.json` next to the state file. A timer missed by more than 10 minutes, for example while the Pi was down, is skipped rather than run late. Every 15 minutes `gree-ui` also asks Open-Meteo for the current weather at the configured coordinates, for the icon next to the outdoor temperature. The icons are [Framework7 Icons](https://github.com/framework7io/framework7-icons) (MIT).

The rules in `src/auto/rules.rs` encode one household's preferences (heating to 23 °C by day and 21 °C in the evening, for example). Change the constants there for yours.

## License

AGPL-3.0-or-later.
