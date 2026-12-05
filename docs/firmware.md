# Why a room sensor cannot be fed to the unit over WiFi

The goal was to have the unit regulate on a thermometer in the room instead of its own sensor under the ceiling, which reads 5 to 7 °C above the room while heating. Infrared remotes can do this ("I Feel"). This page records why the WiFi module cannot, so nobody has to repeat the work.

## Material

Firmware images U-WB05RT13 1.26 and 1.53 from [maxim-smirnov/gree-wifimodule-firmware](https://github.com/maxim-smirnov/gree-wifimodule-firmware), analysed statically. Protocol version reported by the module: V3.0.0. The images are ELF files linked at an execute-in-place base address.

## What the module sends to the indoor unit

The module talks to the indoor unit over UART. The control frame starts `7E 7E 2F 01` and is 47 bytes long. It is built by one hardcoded routine (in 1.53 at `0x9b7a2b3c`), which fills only bytes 0 to 3, 8 to 15, 20 to 27, 39, 40, 47 and 48.

The only temperature in that frame is `SetTem`, in byte 9.

The columns the module accepts in a `cmd` map onto a structure at `0x10016328`; the offset of a column is `(column index - 3) * 2`. Mapping every column that reaches the frame gives only the action block:

`Pow, Mod, SetTem, WdSpd`, swing, `Tur, Lig, Health, Blo, TemUn, Quiet`, sleep settings, `Emod, StHt/AssHt, DsplySt`, the `EnvArea*` settings and `RoomLen/Wid/High`.

There is no bit for choosing the sensor, for I Feel, or for a compensation value.

## Why writing `CpsTem` seems to work

`cmd` with `CpsTem`, `EnvTem` or `TemSen` returns success and echoes the new value. Those columns are stored in the module's RAM only and never sent over UART. Reading them back a few seconds later shows the indoor unit's own values again. On the tested unit `CpsTem=6` was accepted and then read back as 3, with `AllErr` 0.

The old 44-byte protocol had an I Feel byte at offset 28 (documented by other projects). The 47-byte frame does not use it.

## Message types

`dev`, `dis`, `bind`, `status`, `cmd`, `scan`, `upgrade`, `hb`, `devLogin`. There is no passthrough type that would let an arbitrary UART frame through.

## What is left

- **Infrared.** I Feel works from the IR remote: the remote sends its temperature about every 10 minutes and the unit falls back to its own sensor after about 11 minutes without one. An IR blaster sending the same frame (ESPHome has a `gree` climate with I Feel support) should work. Not tested here.
- **Custom firmware over OTA.** The update path checks SHA-256 and a manifest; whether secure boot is enforced is unknown, and the I Feel byte for this frame is unknown without sniffing the UART. Rejected as too risky for a unit that heats a home.

## What this repository does instead

`gree-auto` uses the room sensor as an on/off thermostat around the unit's own control: below the target it sends `SetTem` 30 (the unit heats), above it sends 16 (the unit idles, because its ceiling sensor is far above 16). Hysteresis of 0.3 °C below and 0.2 °C above the target keeps the compressor from cycling. See `heat_setpoint` in `src/auto/rules.rs`.
