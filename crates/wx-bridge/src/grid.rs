//! WeatherGrid cell reader, external edition: same signature + field map as the
//! probe (docs/re/weather-struct.md), but reading the sim from outside.

use crate::mem::Proc;

pub const CELL: usize = 0x100;

pub const FIELDS: &[(usize, &str)] = &[
    (0x000, "msl_pressure_pa"),
    (0x004, "surface_temp_k"),
    (0x00c, "ground_pressure_pa"),
    (0x010, "msl_temp_k"),
    (0x014, "wind_speed_ms"),
    (0x0cc, "level_pressure_pa"),
    (0x0d0, "level_temp_k"),
    (0x0d8, "density_kgm3"),
    (0x0e4, "dewpoint_k"),
    (0x0e8, "visibility_m"),
    (0x0fc, "wind_dir_rad"),
];

const MSLP: usize = 0x000;
const SURF_T: usize = 0x004;
const MSL_T: usize = 0x010;
const WIND: usize = 0x014;
const VIS: usize = 0x0e8;
const LADDER: usize = 0x088;
const LADDER_N: usize = 14;

pub fn is_cell(p: &Proc, base: usize) -> bool {
    let f = |off: usize| p.read_f32(base + off).map(|v| v as f64);
    let ok = |v: Option<f64>, lo: f64, hi: f64| v.map(|x| x >= lo && x <= hi) == Some(true);
    if !(ok(f(MSLP), 85_000.0, 110_000.0)
        && ok(f(SURF_T), 180.0, 340.0)
        && ok(f(MSL_T), 180.0, 340.0)
        && ok(f(WIND), 0.0, 150.0)
        && ok(f(VIS), 0.0, 300_000.0))
    {
        return false;
    }
    ladder_increasing(p, base)
}

fn ladder_increasing(p: &Proc, base: usize) -> bool {
    let bytes = p.read(base + LADDER, LADDER_N * 4);
    if bytes.len() < LADDER_N * 4 {
        return false;
    }
    let mut prev = f64::NEG_INFINITY;
    for i in 0..LADDER_N {
        let v = f32::from_le_bytes([
            bytes[i * 4],
            bytes[i * 4 + 1],
            bytes[i * 4 + 2],
            bytes[i * 4 + 3],
        ]) as f64;
        if !v.is_finite() || v < -2_000.0 || v > 60_000.0 || v <= prev {
            return false;
        }
        prev = v;
    }
    true
}

pub fn find_cells(p: &Proc, regions: &[(usize, usize)]) -> Vec<usize> {
    let mut out = Vec::new();
    for &(base, size) in regions {
        let bytes = p.read(base, size);
        let mut off = 0usize;
        while off + 4 <= bytes.len() {
            let v = f32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]);
            if v >= 85_000.0 && v <= 110_000.0 && is_cell(p, base + off) {
                out.push(base + off);
            }
            off += 4;
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

pub struct Grid {
    pub base: usize,
    pub count: usize,
}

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

pub fn read_cell(p: &Proc, base: usize) -> Vec<(&'static str, f64)> {
    FIELDS
        .iter()
        .map(|(off, name)| (*name, p.read_f32(base + off).map(|v| v as f64).unwrap_or(f64::NAN)))
        .collect()
}

pub fn levels(p: &Proc, base: usize) -> Vec<f64> {
    (0..LADDER_N)
        .map(|i| p.read_f32(base + LADDER + i * 4).map(|v| v as f64).unwrap_or(f64::NAN))
        .collect()
}
