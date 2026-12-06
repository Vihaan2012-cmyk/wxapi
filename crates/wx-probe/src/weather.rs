//! Static reader for the engine WeatherGrid: a 128x128 array of 256-byte cells
//! (+1 header). Each cell is a weather record whose field offsets were recovered
//! by static RE and confirmed live (docs/re/weather-struct.md). We locate the
//! array by the cell signature and read every field by name.

use crate::scan::{read_region, read_value, Region};

pub const CELL: usize = 0x100;

pub struct Field {
    pub off: usize,
    pub name: &'static str,
}

/// Named scalar fields of a grid cell (all f32).
pub const FIELDS: &[Field] = &[
    Field { off: 0x000, name: "msl_pressure_pa" },
    Field { off: 0x004, name: "surface_temp_k" },
    Field { off: 0x00c, name: "ground_pressure_pa" },
    Field { off: 0x010, name: "msl_temp_k" },
    Field { off: 0x014, name: "wind_speed_ms" },
    Field { off: 0x0cc, name: "level_pressure_pa" },
    Field { off: 0x0d0, name: "level_temp_k" },
    Field { off: 0x0d8, name: "density_kgm3" },
    Field { off: 0x0e4, name: "dewpoint_k" },
    Field { off: 0x0e8, name: "visibility_m" },
    Field { off: 0x0fc, name: "wind_dir_rad" },
];

const MSLP: usize = 0x000;
const SURF_T: usize = 0x004;
const MSL_T: usize = 0x010;
const WIND: usize = 0x014;
const VIS: usize = 0x0e8;
const LADDER: usize = 0x088;
const LADDER_N: usize = 14;

/// A cell signature: the fixed surface fields in physical range plus a strictly
/// increasing altitude ladder. Very specific — few false positives.
pub fn is_cell(base: usize) -> bool {
    let f = |off: usize| read_value(base + off, false);
    let ok = |v: Option<f64>, lo: f64, hi: f64| v.map(|x| x >= lo && x <= hi) == Some(true);
    if !(ok(f(MSLP), 85_000.0, 110_000.0)
        && ok(f(SURF_T), 180.0, 340.0)
        && ok(f(MSL_T), 180.0, 340.0)
        && ok(f(WIND), 0.0, 150.0)
        && ok(f(VIS), 0.0, 300_000.0))
    {
        return false;
    }
    ladder_increasing(base)
}

fn ladder_increasing(base: usize) -> bool {
    let mut prev = f64::NEG_INFINITY;
    let mut steps = 0;
    for i in 0..LADDER_N {
        let Some(v) = read_value(base + LADDER + i * 4, false) else {
            return false;
        };
        if !v.is_finite() || v < -2_000.0 || v > 60_000.0 {
            return false;
        }
        if v > prev {
            steps += 1;
        } else {
            return false;
        }
        prev = v;
    }
    steps >= LADDER_N
}

/// Scan committed heap for cell bases, keyed off a plausible MSL pressure.
pub fn find_cells(regions: &[Region]) -> Vec<usize> {
    let mut out = Vec::new();
    for region in regions {
        let bytes = read_region(region.base, region.size);
        let mut off = 0usize;
        while off + 4 <= bytes.len() {
            let v = f32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]);
            if v >= 85_000.0 && v <= 110_000.0 {
                let base = region.base + off;
                if is_cell(base) {
                    out.push(base);
                }
            }
            off += 4;
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

pub fn read_cell(base: usize) -> Vec<(&'static str, f64)> {
    FIELDS
        .iter()
        .map(|fd| (fd.name, read_value(base + fd.off, false).unwrap_or(f64::NAN)))
        .collect()
}

/// The 14 vertical level altitudes (m) of a cell.
pub fn levels(base: usize) -> Vec<f64> {
    (0..LADDER_N)
        .map(|i| read_value(base + LADDER + i * 4, false).unwrap_or(f64::NAN))
        .collect()
}

const CLOUD: usize = 0x050;
const CLOUD_N: usize = 12;

/// The 12 per-layer cloud coverage/density values (0..1) of a cell.
pub fn clouds(base: usize) -> Vec<f64> {
    (0..CLOUD_N)
        .map(|i| read_value(base + CLOUD + i * 4, false).unwrap_or(f64::NAN))
        .collect()
}

pub struct Grid {
    pub base: usize,
    pub count: usize,
}

/// A run of cells contiguous at stride 0x100 is a grid. Returns runs, largest
/// first (the engine grid is 128*128 + 1 header = 16385).
pub fn detect_grids(bases: &[usize]) -> Vec<Grid> {
    let set: std::collections::HashSet<usize> = bases.iter().copied().collect();
    let mut used = std::collections::HashSet::new();
    let mut grids = Vec::new();
    for &b in bases {
        if used.contains(&b) || set.contains(&(b.wrapping_sub(CELL))) {
            continue;
        }
        let mut count = 0;
        let mut cur = b;
        while set.contains(&cur) {
            used.insert(cur);
            cur += CELL;
            count += 1;
        }
        if count >= 8 {
            grids.push(Grid { base: b, count });
        }
    }
    grids.sort_by(|a, b| b.count.cmp(&a.count));
    grids
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synth_cell() -> Vec<u8> {
        let mut b = vec![0u8; CELL];
        let put = |b: &mut [u8], off: usize, v: f32| {
            b[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };
        put(&mut b, MSLP, 101_325.0);
        put(&mut b, SURF_T, 289.4);
        put(&mut b, MSL_T, 288.15);
        put(&mut b, WIND, 15.43);
        put(&mut b, VIS, 130_200.0);
        for i in 0..LADDER_N {
            put(&mut b, LADDER + i * 4, -100.0 + i as f32 * 1000.0);
        }
        b
    }

    #[test]
    fn accepts_a_real_cell_signature() {
        let cell = synth_cell();
        let base = cell.as_ptr() as usize;
        assert!(is_cell(base));
        let fields = read_cell(base);
        let temp = fields.iter().find(|(k, _)| *k == "msl_temp_k").unwrap().1;
        assert!((temp - 288.15).abs() < 0.01);
    }

    #[test]
    fn rejects_non_monotonic_ladder() {
        let mut cell = synth_cell();
        cell[LADDER + 4..LADDER + 8].copy_from_slice(&(-200.0f32).to_le_bytes());
        let base = cell.as_ptr() as usize;
        assert!(!is_cell(base));
    }
}
