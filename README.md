# wxapi

Read the core weather state of Microsoft Flight Simulator 2020 and 2024, not just the single-point values SimConnect exposes, as a local data feed.

Define a 4D grid (x, y, z, time) in any coordinate system or projection and receive every weather variable at every point, live or from history, over localhost.

> **Status:** read path verified live. The probe locates the engine's internal 128×128 WeatherGrid and serves every cell's weather over localhost. See the [design spec](docs/superpowers/specs/2026-12-04-wxapi-design.md) and the [recovered struct map](docs/re/weather-struct.md).

## Feed

The injected probe serves JSON on `http://127.0.0.1:8799` once a flight is active:

- `GET /grid` — the located WeatherGrid: base, cell stride (256 B), and cell count (16384 = 128×128 + header).
- `GET /cell?i=N` — cell N decoded: MSL/ground pressure (Pa), surface/MSL/level temperature (K), wind speed (m/s) and direction (rad), air density (kg/m³), dewpoint (K), visibility (m), the 14 vertical level altitudes (m), and 12 per-layer cloud-cover values.
- `GET /health` — whether the grid has been located, its cell count, and when it last updated.

Cells carry weather only; their geographic position is the implicit grid index (the engine indexes the grid by a CFG-dispatched, world-anchored transform — see the [RE notes](docs/re/weather-struct.md)).

## wx-bridge (external, no injection)

`wx-bridge` is a single standalone tool that works entirely from **outside** the sim — no DLL injection, no `exe.xml`, nothing running inside MSFS — so it cannot destabilize the sim. It reads (and writes) the sim via `ReadProcessMemory`/`WriteProcessMemory`, sets breakpoints via the Windows debug API, and talks SimConnect as an ordinary external client.

```
wx-bridge attach                         find the sim, report pid + module base
wx-bridge grid                           locate the WeatherGrid, decode cell[1]
wx-bridge cell --i N                     decode grid cell N
wx-bridge read --rva H --len N           dump a span of the sim module
wx-bridge set --i N --field F --value V  write-back: set a cell field (f32)
wx-bridge serve                          host the localhost JSON feed
wx-bridge truth                          one SimConnect ambient snapshot
wx-bridge watch                          catch the per-frame grid writer (debug API)
```

`truth` (and the SimConnect sampler path) need `SimConnect.dll` next to `wx-bridge.exe` — copy it from the MSFS SDK (`SimConnect SDK/lib/SimConnect.dll`) or the sim's `Content` folder. The memory commands (`grid`, `cell`, `read`, `set`, `serve`, `watch`) do not.

## Point sampling (coordinates you choose)

Because the grid's internal cell→lat/lon mapping is locked behind a runtime vtable call, wxapi instead samples **at coordinates it provides**: it places the sample point at each requested (lat, lon, alt) and reads the engine-interpolated ambient weather there, recording the actual read-back position. A vertical sweep reproduces the standard atmospheric lapse rate (−6.5 °C/km) with monotonic pressure — i.e. correct, altitude-resolved weather at an arbitrary point. This is how a client's 4D (x, y, z, time) grid is answered: one geolocated sample per point, no cell-index guesswork.

## Planned

- Core weather and cloud fields at any resolution and in any projection
- History and live refresh
- Weather write-back and a cloud-engine API

## Disclaimer

Not affiliated with or endorsed by Microsoft or Asobo Studio. wxapi works by injecting into and reverse engineering the simulator, which the simulator's EULA may prohibit. Use at your own risk.

## License

[MIT](LICENSE)
