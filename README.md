# wxapi

Read the core weather state of Microsoft Flight Simulator 2020 and 2024, not just the single-point values SimConnect exposes, as a local data feed.

Define a 4D grid (x, y, z, time) in any coordinate system or projection and receive every weather variable at every point, live or from history, over localhost.

> **Status:** static reverse engineering complete; live read path built, pending one verification flight. See the [design spec](docs/superpowers/specs/2026-12-04-wxapi-design.md) and the [recovered struct map](docs/re/weather-struct.md).

## Feed

The injected probe serves JSON on `http://127.0.0.1:8787` once a flight is active:

- `GET /weather` — the aircraft's ambient weather struct, every field by name (pressure, temperature, humidity, density, dewpoint, visibility, wind, precip, snow, position), refreshed each second.
- `GET /grid` — detected weather-struct arrays (base, stride, count): the spatial grid.
- `GET /health` — whether the struct has been located and when it last updated.

## Planned

- Core weather and cloud fields at any resolution and in any projection
- History and live refresh
- Weather write-back and a cloud-engine API

## Disclaimer

Not affiliated with or endorsed by Microsoft or Asobo Studio. wxapi works by injecting into and reverse engineering the simulator, which the simulator's EULA may prohibit. Use at your own risk.

## License

[MIT](LICENSE)
