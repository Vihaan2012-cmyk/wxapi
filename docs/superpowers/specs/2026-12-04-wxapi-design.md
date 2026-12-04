# wxapi — Design Spec

**Date:** 2026-12-04
**Status:** Draft, awaiting review
**Targets:** Microsoft Flight Simulator 2020 and 2024, MS Store / Game Pass builds

## 1. Goal

**wxapi** is the project name (workspace, repo, binaries).

Expose MSFS's **internal** weather state, not the point values SimConnect/WASM see, as an accessible local data feed:

- Any client defines a **4D grid** (x · y · z · time) in its own coordinate system/projection and receives **every weather variable at every grid point**, evaluated by the engine's own logic.
- Time axis = **history + live refresh**.
- Later: **write-back** (overrides the flight model feels) and an **API to read and modify the cloud engine's decisions**.

### Subsystems and order

| # | Subsystem | Status in this spec |
|---|---|---|
| 1 | Foundation: loader, stub, payload, memory/hook layer, API server | Fully designed |
| 2 | Read feed: 4D fields, history | Fully designed |
| 3 | Write-back (weather overrides) | API surface designed; implementation designed after #2 works |
| 4 | Cloud-engine API (read/modify cloud decisions) | API surface designed; implementation designed after #2 works |

### Non-goals (this version)

- Forecast (future) values on the time axis.
- Manual-map / reflective injection (possible later loader mode).
- WASM-gauge bridge (WASM can't open sockets; build only if needed).
- Delta-encoded frames.
- Steam builds: likely work via `watch`/inject, but untested and not a target.
- Using RenderDoc/PIX or any full-frame capture tool.

## 2. Weather layers in the sim

| Layer | Contents | Role in this project |
|---|---|---|
| L1 Graphics API | Textures, constant buffers, shaders, dispatches | RE entry point only (built-in GPU tracer) |
| L2 Render prep (CPU) | Code building the cloud weather map + cloud shader params per frame | Cloud-engine API (subsystem 4) |
| L3 Weather sim (CPU) | Cell grid, per-column vertical profiles, point sampler used by the flight model | Source of truth for reads (subsystem 2) and write-back (subsystem 3) |
| L4 Data source | Decoded live-weather provider payload | Optional, later |

Working hypothesis (to be confirmed by RE): L3 is **2.5D**, a horizontal grid whose cells carry vertical profiles/layers. Clouds are a **2D weather map + per-type height profiles + 3D noise**, turned into 3D only in the cloud shader. The "flat projection" seen through ReShade is that 2D map.

Write-back must happen at L3; changing only L2 gives visuals that disagree with the flight model.

## 3. Architecture

Language: **Rust**. One Cargo workspace.

| Crate | Kind | Responsibility |
|---|---|---|
| `wx-loader` | exe | `install` / `uninstall`: merge/remove an entry in both sims' `exe.xml`. When launched by the sim: inject `wx-stub.dll` into the parent sim process (`CreateRemoteThread` + `LoadLibraryW`), then exit. `watch`: fallback that waits for the sim process and injects. `IPackageDebugSettings` suspended-launch reserved for hooks that must exist before game init. |
| `wx-stub` | cdylib | Stays loaded. Copies the payload to a temp path, loads it, and unloads/reloads it on command (hot reload). Waits for in-flight hooks to drain before unloading. |
| `wx-core` | cdylib | Payload. Start-up: detect sim version/build → pick adapter → resolve signatures → validate → install hooks → start API. Hosts the field scheduler, history store, override engine, and the dev-mode GPU tracer. |
| `wx-mem` | lib | SEH-guarded reads/writes (`microseh` or VEH shim), IDA-style pattern scanner, PE/module view, pointer-chain helpers, string-xref and RTTI lookups. |
| `wx-adapters` | lib | `SimAdapter` trait + `msfs2020`, `msfs2024`, and `synthetic` (analytic test weather) implementations. Signatures are data files (`adapters/<ver>/signatures.toml`). |
| `wx-schema` | lib | Version-neutral types: variables, units, CRS, field definitions, frame header. Shared with Rust clients. |
| `wx-api` | lib | tokio + tokio-tungstenite WebSocket server on `127.0.0.1`. |
| `wx-crs` | lib | Coordinate systems/projections → WGS84 lat/lon/alt, z-reference conversion. Pure Rust (`proj4rs` for PROJ strings). |
| `tools/dumper` | exe | Dumps the decrypted Store exe from memory; fixes section headers; emits IAT → export name map for IDA/Ghidra. |
| `tools/sigtool` | exe | Offline: scans a dumped exe with an adapter's signatures and reports unique / multiple / missing matches. |
| `clients/python` | — | Reference client (numpy). |

### `SimAdapter` trait (shape)

```rust
trait SimAdapter {
    fn id(&self) -> AdapterId;                          // e.g. msfs2024 build X
    fn resolve(&mut self, img: &ModuleImage) -> Resolution;  // per-capability ok/failed
    fn capabilities(&self) -> CapabilitySet;
    fn threading(&self) -> ThreadingModel;              // see §5
    fn variables(&self) -> &[VarDesc];
    fn snapshot(&self, out: &mut RawSnapshot) -> Result<()>;  // copy raw engine state
    fn sample(&self, snap: &RawSnapshot, pts: &[GeoPoint], vars: &[VarId], out: &mut SampleBuf) -> Result<()>;
    // Later: fn apply_overrides(&self, rules: &[OverrideRule]) -> Result<()>;
}
```

Nothing above `wx-adapters` knows offsets, signatures, or which sim is running.

### Version detection

From the process exe name (`FlightSimulator.exe` / `FlightSimulator2024.exe`), file version, and PE timestamp. Unknown build → **passive mode**: no hooks, API serves `hello` only and reports why.

## 4. Data model: client-defined 4D fields

```
define_field {
  crs:    <CRS>,
  anchor: "fixed" | "aircraft" | "camera",
  x: Axis, y: Axis,
  z: Axis, z_ref: "msl" | "agl" | "pressure_alt" | "flight_level" | "hpa" | "elevation_deg",
  a: { rate_hz: f32, history?: { span_s: f32, step_s: f32 } },
  vars: ["*"] | [VarName...],
  cloud_detail?: "base" | "full"
}
Axis = { start, step, count } | { values: [...] }
→ { field_id, effective_rate_hz }
```

### Coordinate systems

| CRS | x, y, z |
|---|---|
| `geographic` | lon°, lat°, alt |
| `local_enu` | east m, north m, up m about a reference point |
| `aircraft_heading_up` | across m, along m, alt; rotates with heading |
| `aircraft_polar` | range m, bearing°, beam elevation° (weather-radar use) |
| `azimuthal_equidistant`, `lambert_conformal`, `mercator`, `polar_stereographic` | projected m |
| `proj` | any PROJ string via `proj4rs` |
| `points` | explicit lat/lon/alt list (client does its own projection) |

`anchor: "aircraft"` re-evaluates the grid's world position every slice. Z conversions (pressure altitude, FL, hPa, AGL) use the engine's own pressure field and terrain height.

### Variables

Whatever the adapter actually finds, listed by `list_vars` with units and ranges. Expected set: `wind_u`, `wind_v`, `wind_w`, `temp_k`, `pressure_pa`, `humidity`, `cloud_density`, `cloud_coverage`, `cloud_type`, `precip_rate`, `precip_type`, `turbulence`, `thermal`, plus anything else the engine holds.

### Where values come from

- **Weather variables:** the engine's own L3 point sampler (the function behind SimConnect `AMBIENT *`), or our Rust reimplementation once it matches the engine (§9).
- **Clouds, `base`:** a CPU-side cloud query if one exists (in-cloud icing/visibility/turbulence need one).
- **Clouds, `full`:** a GPU compute pass we dispatch, binding the engine's live weather map, cloud constant buffers, and noise textures, evaluating the density function ported from the engine's cloud shader. Guarded by the shader's hash; disabled if the hash changes.

Points outside the engine's loaded weather region return `valid = 0`. Nothing is invented.

### Time axis, refresh, history

- On subscribe: history backfill (if requested) as the leading `a` slices, then one live slice every `1/effective_rate_hz` seconds; the client holds a rolling 4D block.
- `a` is **sim time**; each slice also carries real time. Paused sim → no slices. Sim-rate changes respected.
- Preset change, time jump, slew/teleport → `discontinuity` flag on the slice.
- The server lowers a field's rate if its cost exceeds the budget and emits `field_throttled`. Fields share the budget fairly.

**History recording (from day one):**
1. **Field slices** → in-memory ring buffer (configurable cap, default 512 MB, evict oldest), optional zstd spill to disk, one file per flight session.
2. **Raw engine state** (L3 grid, cloud weather map, cloud params) archived on every change. Not queryable until the reimplemented sampler exists; then any new field can be backfilled from the archive.

## 5. Threading model

All samplers and the API read a **stable, double-buffered snapshot** off the game thread. How the snapshot is obtained is chosen **per adapter** from RE findings:

| Engine behaviour (found via x64dbg HW write breakpoints) | Snapshot strategy |
|---|---|
| Engine locks the grid (critical section / SRWLock) | Take the same lock from our thread; copy |
| Engine double-buffers (build new grid, swap pointer) | Read the published pointer; use the engine's buffer directly |
| Engine has an update counter or timestamp | Read counter → copy → re-read counter; retry if changed |
| None of the above | Copy inside our post-update hook on the writer thread (microseconds), then publish to our own double buffer |

Calling **engine functions** (e.g. its sampler) from our threads is only allowed if RE shows they are safe (no caches, thread-local allocators, or locks held by the writer). Otherwise such calls run time-sliced inside a game-thread hook under a per-frame budget (default 1.5 ms), or are replaced by the reimplemented sampler working on our snapshot.

## 6. Wire protocol

**Transport:** WebSocket, `127.0.0.1:<port>` (configurable).

**Auth:** `Origin` header checked. A token from a local file is required for every connection by default; read-only access can be opened without the token in config. Write/override methods always require the token.

### Control (JSON text frames)

```
→ { "id": 7, "method": "define_field", "params": {...} }
← { "id": 7, "result": {...} }
← { "id": 8, "error": { "code": "UNSUPPORTED_CRS", "message": "..." } }
← { "event": "field_throttled", "field_id": 3, "rate_hz": 1 }
```

| Method | Purpose |
|---|---|
| `hello` | Protocol version, sim version/build, adapter, capabilities, passive-mode reason if any |
| `list_vars` | Variables with units and ranges |
| `define_field` / `update_field` / `drop_field` | 4D field lifecycle |
| `sample` | One-off point query |
| `override.set` / `override.clear` / `override.list` / `override.clear_all` | Write-back and cloud control (subsystems 3–4) |
| `gpu.*` | Dev-mode GPU tracer (§7) |
| `shutdown` | Kill switch (§8) |

**Capabilities:** `read.weather`, `read.cloud.base`, `read.cloud.full`, `write.weather`, `write.cloud`, `dev.gputrace`. Each is enabled per adapter only after its targets resolve and pass validation.

### Binary slice frame (one slice of one field)

```
magic "WXSL" | ver u16 | flags u16 (discontinuity, zstd, partial)
field_id u32 | seq u64 | sim_time f64 | real_time i64
nx u32 | ny u32 | nz u32 | var_count u16
per var: var_id u16 | dtype u8 (f32|f16|u8) | data, 16-byte aligned
valid mask (bitset, nx·ny·nz)
```

Little-endian. Arrays are 16-byte aligned so JS typed arrays and numpy can read them without copying. Optional zstd for the whole payload.

**Backpressure:** for a slow client, the server drops older *live* slices (never history) and reports a `dropped` count. Buffering inside the sim process is never unbounded.

### Overrides (surface for subsystems 3–4)

```
override.set { target: "weather" | "cloud", crs, region, z_range, vars,
               op: "set" | "add" | "scale" | "from_field", values,
               until?, priority } → override_id
```

Overrides are **persistent rules**, applied inside the post-update hook after every engine refresh (weather at L3, clouds at L2), so the engine's provider can't overwrite them. `from_field` pushes a client-supplied 4D grid back in. Values are range-checked; rules expire at `until`; the number of rules is capped.

**Versioning:** protocol version in `hello`; changes additive only.

## 7. Reverse-engineering workflow

Tools: **IDA, Ghidra, x64dbg, ReClass.NET, Diaphora/BinDiff, `dxc`**. No Cheat Engine, no RenderDoc/PIX.

1. **Dump** each build at the main menu with `tools/dumper`. Dumps stay local and are never committed.
2. **Static leads (independent):**
   - RTTI class recovery (Class Informer / Ghidra RTTI analyser) → weather/cloud manager classes and vtables.
   - `.WPR` preset parser strings (`CloudLayer`, `WindLayer`, …) → the parser writes each value into a struct field at a known offset, revealing layer struct layouts.
   - SimConnect `AMBIENT *` variable table → handlers → the **L3 point sampler**.
   - Built-in GPU tracer (below) → caller addresses → L2 builder → L3 grid.
   - Optional: live-weather payload decoder (L4).
3. **Dynamic:** x64dbg is driven **headless** (`headless.exe`, commands over stdin) by scripts in `tools/dbg/`, so attach, breakpoint and log sessions are repeatable and their output lands in files. x64dbg hardware write breakpoints on the grid show its writers, threads and locks (decides §5). ReClass.NET maps structs live while weather is changed in the sim; exported to Rust `#[repr(C)]` mirrors (game-side C++ strings/vectors get wrapper types).
4. **Cross-version:** reverse 2020 first, then port names and types to 2024, and between sim updates, with Diaphora/BinDiff.

### Built-in GPU tracer (dev mode, in `wx-core`)

Hooks D3D11 and D3D12 creation/update entry points (vtables taken from a throwaway device, detoured with `retour`). Records **metadata only**: resource dims/format/flags, debug names (`SetName`/`WKPDID_D3DDebugObjectNameW`), creation and update call sites (return addresses → IDA), shader hashes, and per-dispatch resource bindings.

```
gpu.list_resources { filter }   gpu.watch_uploads { resource }
gpu.dump_resource  { resource } gpu.dump_shader   { hash }
gpu.dump_cbuffers  { shader }
```

Heuristics: weather map = 2D texture, updated on weather change or as it scrolls with the aircraft. Noise = 3D textures created once and never updated. Cloud shader = the compute dispatch binding both. Shader bytecode is disassembled with `dxc` to port the density function.

### Signature rules

- Stored per adapter in `signatures.toml`; can be fixed without recompiling (hot reload picks them up).
- Each target lists **multiple strategies, tried in order:** byte pattern with wildcards, unique-string xref, RTTI vtable slot, call-chain position ("Nth call in function X").
- **Offsets are read from the matched instruction operands**, not hardcoded.
- Every resolved target has a **validation check** (e.g. temp 150–350 K, plausible pressure, finite wind). Failure disables the dependent capability and is reported in `hello`.
- `tools/sigtool` runs against every new dump before launching the sim.

## 8. Safety

- **Hook guards:** every detour body runs inside `catch_unwind` plus an SEH guard. On panic or access fault: call the original, disable that hook's capability, log it. A panic never crosses into game code.
- **Guarded memory access:** all reads and writes of game memory go through `wx-mem`; a bad address returns `Err`.
- **Unknown build → passive mode** (no hooks).
- **Kill switch:** `shutdown` method and a configurable hotkey. Clears all overrides, disables all hooks, stops the server, and lets the stub unload the payload.
- **`override.clear_all`** is always available and has the highest priority.
- **Unload safety:** each hook holds a refcount; the stub waits for it to drain before freeing the payload.
- **Budgets:** game-thread time per frame, history memory cap, bounded client queues, bounded worker thread count.
- **Logging:** rotating file log in a location writable from the sim's package context (to verify in the spike: `LocalCache\wx\logs`).

## 9. Testing

| Level | What |
|---|---|
| Unit | Schema/frame encode-decode round trip; CRS transforms vs reference values; z-ref conversions; pattern scanner on synthetic buffers; history ring buffer and eviction; override rule matching. |
| Synthetic adapter | `SyntheticAdapter` produces analytic fields (known wind/temperature/cloud functions). The whole pipeline (fields, anchoring, history, throttling, protocol, Python client) is tested in a standalone host exe **without the sim**. |
| Offline signatures | `sigtool` over a local corpus of dumps per build: every target must match exactly once. |
| In-sim parity | A test client also reads SimConnect `AMBIENT *` at the aircraft; our `sample` at the same point must match within tolerance. |
| Sampler parity | Reimplemented Rust sampler vs engine sampler at random points; must match within tolerance before it can replace engine calls or backfill history. |
| Cloud `full` parity | Raymarch our GPU-evaluated density with the engine's live params from the current camera, and image-diff it against the engine's own cloud render target (from the GPU tracer) for the same frame. |
| Write-back | Override wind in a region, then SimConnect `AMBIENT WIND` at the aircraft reflects it and the flight model responds. |

## 10. Milestones

- **M0, spike:** verify on both Store builds:
  - `exe.xml` launch path and timing (2024 path `Microsoft.Limitless_8wekyb3d8bbwe\LocalCache\exe.xml`);
  - injection into the packaged process (and whether any ACL step is needed);
  - headless x64dbg attach/detach to each sim without crashing it;
  - a writable log location;
  - whether in-sim JS gauges can open a localhost WebSocket.
- **M1, foundation:** workspace, loader, stub, `wx-mem`, `wx-schema`, `wx-crs`, `wx-api`, fields and history on the synthetic adapter, Python client.
- **M2, RE 2020:** dumper, sigtool, GPU tracer; locate grid, sampler and threading model; `msfs2020` adapter with `read.weather`.
- **M3, 2020 clouds:** `read.cloud.base`, then `read.cloud.full`.
- **M4, 2024 port:** Diaphora transfer; `msfs2024` adapter to parity with M2–M3.
- **M5, subsystem 3:** write-back design detail and implementation.
- **M6, subsystem 4:** cloud-engine API design detail and implementation.
- **Later:** reimplemented sampler, raw-archive backfill, manual-map loader mode, WASM bridge (only if needed).

## 11. Risks

- **EULA:** reverse engineering is prohibited by the sim's EULA; that risk is the user's. Dumps are never redistributed.
- **Updates:** every sim update can break signatures; the multi-strategy signatures, operand-derived offsets, validation, and `sigtool` keep breakage visible and cheap to fix.
- **Missing hypotheses:** a CPU cloud query may not exist; the engine may not hold a usable point sampler; the L3 grid layout may differ from the 2.5D hypothesis. `RawSnapshot` is adapter-private, so any native layout (regular, sparse, per-column) is absorbed inside the adapter; clients always receive their own requested grid, and capability flags report what is actually available.
- **Store packaging:** injection or debugger attach may need extra steps (M0 settles this before M1 starts).
