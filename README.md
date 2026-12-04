# wxapi

Read the core weather state of Microsoft Flight Simulator 2020 and 2024, not just the single-point values SimConnect exposes, as a local data feed.

Define a 4D grid (x, y, z, time) in any coordinate system or projection and receive every weather variable at every point, live or from history, over a localhost WebSocket.

> **Status:** design phase. See the [design spec](docs/superpowers/specs/2026-12-04-wxapi-design.md).

## Planned

- Core weather and cloud fields at any resolution and in any projection
- History and live refresh
- Weather write-back and a cloud-engine API

## Disclaimer

Not affiliated with or endorsed by Microsoft or Asobo Studio. wxapi works by injecting into and reverse engineering the simulator, which the simulator's EULA may prohibit. Use at your own risk.

## License

[MIT](LICENSE)
