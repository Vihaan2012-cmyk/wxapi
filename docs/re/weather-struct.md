# MSFS 2020 runtime weather struct (static RE)

Build: `FlightSimulator.exe` 1.39.12.0 (MS Store). Offsets are build-specific;
the **method** below is build-independent.

## Runtime ambient-weather struct

Recovered from the weather debug-draw function (rva 0x1217740), which loads each
field right before its format string. Base pointer = `rsi` in that function.

| Offset | Type | Field |
|--------|------|-------|
| +0x9c4 | f32 | Pressure (Pa) |
| +0x9c8 | f32 | Wind speed (m/s) |
| +0x9cc | f32 | Temperature (K) |
| +0x9d0 | f32 | Humidity |
| +0x9d4 | f32 | wind component (X?) |
| +0x9d8 | f32 | wind component (Y?) |
| +0x9dc | f32 | Air density (kg/m³) |
| +0x9e0 | f32 | Dewpoint (K) |
| +0x9f8 | f32 | Visibility (m) |
| +0x9fc | f32 | MSL pressure (Pa) |
| +0xa00 | f32 | Ground/mean altitude (m) |
| +0xa04 | f32 | MSL temperature (K) |
| +0xa08 | f32 | Ground pressure (Pa) |
| +0xa0c | f32 | Ground temperature (K) |
| +0xa10 | f32 | (ground temp aux) |
| +0xa14 | f32 | Ground wind speed (m/s) |
| +0xa18 | f32 | Snow cover (m) |
| +0xa1c | f32 | Precipitation (mm/s) |
| +0xa70 | f64 | position[0] |
| +0xa78 | f64 | position[1] |
| +0xa80 | f64 | position[2] |

Confirmed against live values: +0x9c4 ≈ 30088 Pa (= 300.88 hPa), +0x9cc ≈ 228.7 K
(= −44.4 °C) — both match the SimConnect ground truth from the probe runs.

Each struct carries its own position, so an **array of these structs is the
spatial grid**. Open: locate the array/pointer that holds them (the sampler that
fills one per lat/lon), and whether the preset-side 0x200-strided fields are the
gridded source.

## WeatherGrid cell (the real spatial grid) — confirmed live 2026-12-06

The ambient struct above is the per-aircraft debug/observation struct. The
**spatial grid** the engine samples is a separate array, located live by the
probe and captured with `wx-loader read`:

- **Array:** 16385 cells of **256 bytes** (`stride 0x100`), i.e. a **128×128**
  grid + 1 header cell (cell[0], junk values). Found at a `0x297…` heap region.
- Cells carry **weather only, no lat/lon** — position is implicit in the grid
  index (matches the sampler, which turns lat/lon into integer tile indices).
  Mapping cell index ↔ geographic position is the next RE target (grid origin +
  spacing live in the sampler's scale constants).

Cell layout (all f32, offsets from cell base), confirmed against a storm-preset
flight at FL300 near KPWM (surface ~15 °C/1013 hPa, cruise ~−44 °C/295 hPa, wind
30 kt/270°, vis 130 km):

| Offset | Field |
|--------|-------|
| +0x000 | MSL pressure (Pa) |
| +0x004 | Surface temperature (K) |
| +0x00c | Ground/station pressure (Pa) |
| +0x010 | MSL temperature (K) |
| +0x014 | Wind speed (m/s) |
| +0x050..+0x07c | 12 × cloud coverage/density per layer (0..1) |
| +0x088..+0x0bc | 14 × vertical level altitude (m), monotonic increasing |
| +0x0cc | Pressure at sampled level (Pa) |
| +0x0d0 | Temperature at sampled level (K) |
| +0x0d8 | Air density (kg/m³) |
| +0x0dc | Wind speed (m/s) |
| +0x0e4 | Dewpoint (K) |
| +0x0e8 | Visibility (m) |
| +0x0fc | Wind direction (rad) |

The signature used to locate a cell: MSL pressure in [85k,110k] Pa, surface and
MSL temperature in [180,340] K, wind in [0,150] m/s, visibility in [0,300k] m,
and the +0x88 altitude ladder strictly increasing. An array of these at stride
0x100 is the grid.

## Cell → geographic index (sampler transform) — confirmed live 2026-12-06

Disassembled the lat/lon path of RequestObservation (rva 0x144c148) live and read
its scale constants from the running module:

```
packed_lat = round(lat * 7283052088.889) << 16     ; const @ rva 0x502f310
packed_lon = round(lon * 781874935307.378) << 16    ; const @ rva 0x502f320
packed_alt = round(alt * 19975.373) << 16           ; const @ rva 0x518d7b0
```

(`cvtsd2si` = round-to-nearest; `shl 0x10` = Q16 fixed point. A second path at
0x144c252 uses π/180 const @ 0x4f7c670 + a shared factor @ 0x4fa99b0.)

This proves the grid is addressed in a **global, world-anchored fixed-point
coordinate** — not plane-relative. Confirmed empirically: consecutive array
cells are geographically smooth (ground pressure differs ~97 Pa, terrain ~8 m
between neighbours) and the 128-wide window recenters on the aircraft in
**discrete jumps** (a 6-min straight leg at M0.9 showed a shift in one 90 s
interval and none in others).

**Open (route-2 wall, precisely characterized):** turning a cell's array index
into lat/lon needs the grid's interpolation method, which both sampler paths
reach through a **CFG-guarded indirect call** — every `call qword ptr [rip+…]`
in the sampler goes through one slot (RVA 0x4e9c590) whose target is a bare
`jmp rax` (`_guard_dispatch_icall`). The real method address is loaded into rax
at runtime from the grid object's vtable (`mov rax,[obj+0x148]` → dispatch), so
it is **not statically resolvable** — a live grid-object instance is required to
read its vtable → method, then disassemble that for the origin + step + 128/256
indexing. Empirical teleport is confounded: the grid is world-anchored and does
not translate (freezing lat/lon also pauses streaming). Remaining routes: a live
breakpoint at the sampler call (x64dbg) to grab rax + the grid object, or an
in-process hook from the probe.

Second sampler path (0x144c252) multiplies lat/lon/alt by π/180 (const @
0x4f7c670) and passes **radian f64** coords to the grid method, confirming the
method does the tile indexing internally.

## Cloud profile in the cell

The `+0x50..+0x7c` block is a **12-element vertical cloud-coverage profile**
(f32, 0..1), one value per altitude layer aligned with the +0x88 level ladder:
slot 0 = surface (0, no ground cloud), slots 1..11 aloft. Under a globally
uniform preset (storm) every cell reads ~0.58 (overcast/broken). Per-cell density
and scattering are not in the cell — those are preset-global (CloudLayerData).

## Weather preset schema (reflection / DataDictionary)

MSFS registers types in a reflection system ("DataDictionary"); RTTI is stripped
but field names are present and bound to offsets via per-field getter/setter
accessor thunks.

- **WeatherPresetData**: sPresetName, bIsValid, bIsRemovable, tCloudLayers,
  tWindLayers, oSettings, oConfig
- **WeatherPresetSettingData**: dvPrecipitation, dvMSLPressure,
  dvMSLGLTemperature, dvPollution, dvSnowCover, dvHumidityMultiplier,
  dvThunderstormRatio, bIsAltitudeAMGL
- **CloudLayerData**: dvDensityMultiplier (+0x000), dvCoverageRatio (+0x200),
  dvCloudScatteringRatio (+0x400), dvAltitudeBot (+0x600), dvAltitudeTop
- **WindLayerData**: dvAltitude, dvAngleRad, dvSpeed
- Node/value types: DataValue, TreeDataValue, RangeDataValue, TableDataValue,
  DataDictionaryEntry (uid, unit) — these are the live 64-byte "boxed node"
  objects the probe found; the node's +0x20 pointer is its DataDictionaryEntry.

`dv` = double (f64), `f` = float, `t` = table/array, `o` = object, `b` = bool.
The 0x200 stride between CloudLayerData scalar fields suggests each field is a
512-byte block (array of up to 64 f64), i.e. the preset stores gridded/multi
values, not scalars.

## Method (repeatable across builds)

1. `wx-loader dump` — dump the decrypted exe from a running sim (Store exe is
   encrypted on disk); section headers fixed so file offset == RVA.
2. Find a string's RVA; scan `.text` for RIP-relative `lea` (48/4c 8d /r,
   mod=00 rm=101) whose target == that RVA → the referencing function.
3. Reflection field offset: in a type's registration function each field does
   `lea rdx,<name>` then `lea rdx,<getter thunk>`; disassemble the thunk
   (`lea rax,[rcx+OFF]; ret`) to read the offset.
4. Runtime struct offsets: disassemble a debug-draw function; each field is
   loaded (`movss/movsd [base+OFF]`) just before its format string.

Tools: `wx-loader dump`, Python + `pefile` + `capstone`. Ghidra 12 is available
for heavier work but not needed for the above.

## Architecture (from symbol strings + sampler disasm)

Weather is a **tiled spatial grid** sampled by interpolation — not a flat array
we index directly, and not purely on-demand:

- Types/files: `WeatherGrid`, `WeatherGrid_G.cpp`, `WeatherTileGrid`, tiles
  (`GetWeatherTileDistance`, `GetCloudTileDistance`, `UpdateWeatherGridDistance`,
  `/weather/tiles/CurrentCloudLastUpdate`). Managers: `CWeatherEffectsManager_G`,
  `WeatherStatsNetUpdater_G`. Events: `WEATHERMAP_UPDATED`, `WEATHERLOCATION_UPDATED`.
- **Sampler** (~rva 0x144e0e8), logs `WeatherRequestInterpolatedObservation:RequestID=%d, lat=%f, ...`.
  Input struct at `rdi`: `lat` @+0x00, `lon` @+0x08, `alt` @+0x18 (all f64).
  It scales lat/lon by constants and `cvtsd2si` → integer **grid tile indices**,
  then looks up the WeatherGrid and interpolates into a weather struct (the one
  mapped above). SimConnect exposes a legacy wrapper
  `SimConnect_WeatherRequestInterpolatedObservation`.

**Implication for wxapi:** the cleanest way to get "weather at every point we
provide" is to drive this sampler (or read the WeatherGrid tiles) at our grid
points. Two routes:
1. **Call the sampler** at chosen lat/lon/alt on the game thread, read the filled
   struct via the offsets above. Needs the sampler's calling convention + the
   manager instance.
2. **Read the WeatherGrid tiles** directly once their struct is mapped (next RE
   target: `WeatherGrid`/`WeatherTileGrid` layout and the tile array base).

## Sampler internals (RequestObservation, rva 0x144c093)

Dispatcher for weather observation requests (by-ident and by-lat/lon).
- Args: `rcx` = weather system, `rdx` = weather object, `r8` = request descriptor
  (`[r8]` = mode: 0 = lat/lon, 1 = by-ident; `[r8+0x28]` = id), `r9` = ident string.
- Lat/lon path (0x144c148): gets the grid object via two virtual calls on the
  weather object — vtable `[+0x120]` (is-live-weather check), then `[+0x148]`
  returns the **grid object** (`r8`). Reads the input struct and packs indices:
  - input struct `rdi`: `lat` @+0x00, `lon` @+0x08, `alt` @+0x10 (f64), plus more
    f64 at +0x18/+0x20/+0x28 and int flags at +0x30/+0x34.
  - scales each by constants, `cvtsd2si`, `shl 0x10` (Q16 fixed point), writes a
    packed index request to a local struct, then calls the grid's **virtual
    interpolation method** (`mov rcx,r8; call <vtable thunk>`).
- Constants: `0x4f7c670 = π/180` (deg→rad); lat/lon/alt scale factors at
  0x502f310 / 0x502f320 / 0x518d7b0 (large — fine fixed-point global coords).

**Wall for route 2:** the tile lookup is behind the grid object's **virtual
interpolation method** and opaque tile storage — mapping it to read tiles
directly is a deeper (Ghidra-interactive) effort. **Route 1 is now the more
tractable path:** we have the sampler entry and its input-struct layout; calling
it (on the game thread, with the weather-system/manager instances) fills the
mapped ambient struct at any lat/lon/alt we pass.
