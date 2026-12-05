# How the unit behaves

Observations from one wall unit, a Syen Bora Plus 12 (3.2 kW cooling, R32, inverter). Its published figures match the Gree Bora A4 GWH12AAB-K6DNA4A; that it is the same unit is a likely guess, not confirmed.

## Auto mode ignores the set temperature

In Auto (`Mod=0`) the unit accepts a new `SetTem`, echoes it back, and a few seconds later restores its own value. The temperature holds only in Cool, Heat or Dry. The automation therefore never uses Auto and picks the mode itself. Auto is used only as a safe fallback by `gree-watch` when the automation host is down.

## The indoor sensor sits under the ceiling

While heating it reads its own warm air: the reading rises from 20 to 24 °C within 15 minutes while the room at desk height stays around 21 °C. While cooling it reads too low. Consequences:

- A fixed correction does not work. A +3 °C correction in heat mode (on the theory that the sensor reads low) made the unit stop heating for two days.
- Switching between heating and cooling must wait for a wide margin. With a small one, the heated ceiling air looks like a reason to cool, and the unit flipped from heating to cooling one evening at 11 °C outside. `plan()` cools only from the heating target + 5 °C when heating is allowed.
- Lowering the maximum `SetTem` below 30 while heating stops the airflow altogether, because the ceiling sensor is already at 28 °C.

## Air distribution while heating

With low fan speed and the louvre free to swing, warm air stays under the ceiling. Fixing the louvre in its lowest position (`SwUpDn=6`), full horizontal swing and fan speed 3 to 4 bring it down. In one test, turbo for 15 minutes at fan speed 2 moved the room temperature by 0.1 °C; at speed 3 with `SetTem` at its maximum the room held its target within ±0.1 °C at −1 °C outside.

## Dry mode

Following the service manuals (Gree Lomo/CHANGE series, not this exact model): above the target + 2 °C the compressor runs; within ±2 °C it cycles 6 minutes on and 4 off; below the target − 2 °C only the fan runs. With the room under the Dry target the fan can blow condensate from the evaporator back into the room, so drying then does little. Dry does not heat, and below about 20 °C it risks condensation on cold surfaces. The automation dries only when nobody is home, only above 60 % relative humidity (a running Dry continues down to 55 %), and only when it is colder outside than inside.

## Energy saving

`SvSt` is the "energy saving" flag. In cooling it raises the target and is used when nobody is home. On some Gree units the same button in heating is an 8 °C frost-protection mode (`StHt`). That was not verified on this unit, so the automation never sets `SvSt` while heating.

## Away setback by outdoor temperature

A split unit's efficiency is roughly halved at maximum compressor speed compared with minimum around 2 °C outside (figures from NREL work on mini-splits), so catching up after a deep setback in frost costs the most. With nobody home the automation therefore sets back less when it is cold: 18 °C at 5 °C outside or more, 19 °C from 0 to 5 °C, 20 °C below that.

## Presence detection without root

`arping` needs `CAP_NET_RAW`. Sending an empty UDP packet to port 9 makes the kernel ARP the address. Six seconds later `ip neigh` shows `REACHABLE`, `DELAY` or `PROBE` for a phone that is there and `FAILED` for one that is not. Sleeping iPhones can drop off ARP for up to two hours, so the flat counts as empty only after 20 minutes without any phone.
