//! Static-offset weather reader: find the runtime ambient-weather struct by its
//! known field signature (from static RE, docs/re/weather-struct.md) and read
//! every field by name. An array of these structs at a fixed stride is the grid.

use crate::scan::{read_value, Region};

pub struct Field {
    pub off: usize,
    pub name: &'static str,
    pub is_f64: bool,
}

/// Field layout of the runtime ambient-weather struct (build 1.39.12.0).
pub const FIELDS: &[Field] = &[
    Field { off: 0x9c4, name: "pressure_pa", is_f64: false },
    Field { off: 0x9c8, name: "wind_speed_ms", is_f64: false },
    Field { off: 0x9cc, name: "temperature_k", is_f64: false },
    Field { off: 0x9d0, name: "humidity", is_f64: false },
    Field { off: 0x9d4, name: "wind_x", is_f64: false },
    Field { off: 0x9d8, name: "wind_y", is_f64: false },
    Field { off: 0x9dc, name: "density_kgm3", is_f64: false },
    Field { off: 0x9e0, name: "dewpoint_k", is_f64: false },
    Field { off: 0x9f8, name: "visibility_m", is_f64: false },
    Field { off: 0x9fc, name: "msl_pressure_pa", is_f64: false },
    Field { off: 0xa00, name: "ground_alt_m", is_f64: false },
    Field { off: 0xa04, name: "msl_temp_k", is_f64: false },
    Field { off: 0xa08, name: "ground_pressure_pa", is_f64: false },
    Field { off: 0xa0c, name: "ground_temp_k", is_f64: false },
    Field { off: 0xa14, name: "ground_wind_ms", is_f64: false },
    Field { off: 0xa18, name: "snow_m", is_f64: false },
    Field { off: 0xa1c, name: "precip_mms", is_f64: false },
    Field { off: 0xa70, name: "pos0", is_f64: true },
    Field { off: 0xa78, name: "pos1", is_f64: true },
    Field { off: 0xa80, name: "pos2", is_f64: true },
];

const TEMP: usize = 0x9cc;
const DEWPOINT: usize = 0x9e0;
const PRESSURE: usize = 0x9c4;
const MSLP: usize = 0x9fc;
const DENSITY: usize = 0x9dc;
const VISIBILITY: usize = 0x9f8;
const STRUCT_SPAN: usize = 0xa90; // through the position f64s + slack

/// Does `base` look like a weather struct? Require several independent fields in
/// physical range — a precise multi-field signature, few false positives.
pub fn is_struct(base: usize) -> bool {
    let f = |off: usize| read_value(base + off, false);
    let in_range = |v: Option<f64>, lo: f64, hi: f64| v.map(|x| x >= lo && x <= hi) == Some(true);
    in_range(f(TEMP), 150.0, 340.0)
        && in_range(f(DEWPOINT), 150.0, 340.0)
        && in_range(f(PRESSURE), 1_000.0, 120_000.0)
        && in_range(f(MSLP), 85_000.0, 120_000.0)
        && in_range(f(DENSITY), 0.02, 2.0)
        && in_range(f(VISIBILITY), 0.0, 300_000.0)
}

/// Scan committed heap for weather-struct bases, keyed off a plausible
/// temperature (K) at the temperature offset.
pub fn find(regions: &[Region]) -> Vec<usize> {
    let mut out = Vec::new();
    for region in regions {
        let bytes = crate::scan::read_region(region.base, region.size);
        let mut off = 0usize;
        while off + 4 <= bytes.len() {
            let v = f32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]);
            if v >= 150.0 && v <= 340.0 {
                let addr = region.base + off;
                if addr >= TEMP {
                    let base = addr - TEMP;
                    if is_struct(base) {
                        out.push(base);
                    }
                }
            }
            off += 4;
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

pub fn read_struct(base: usize) -> Vec<(&'static str, f64)> {
    FIELDS
        .iter()
        .map(|fd| (fd.name, read_value(base + fd.off, fd.is_f64).unwrap_or(f64::NAN)))
        .collect()
}

pub struct Array {
    pub base: usize,
    pub stride: usize,
    pub count: usize,
}

/// Group struct bases into arrays at a regular stride (the grid).
pub fn detect_arrays(bases: &[usize]) -> Vec<Array> {
    if bases.len() < 2 {
        return Vec::new();
    }
    // Candidate strides: common small deltas between consecutive bases.
    let mut deltas: std::collections::HashMap<usize, u32> = std::collections::HashMap::new();
    for w in bases.windows(2) {
        let d = w[1] - w[0];
        if d >= STRUCT_SPAN && d < 1 << 16 {
            *deltas.entry(d).or_insert(0) += 1;
        }
    }
    let mut strides: Vec<(usize, u32)> = deltas.into_iter().filter(|(_, n)| *n >= 2).collect();
    strides.sort_by(|a, b| b.1.cmp(&a.1));

    let set: std::collections::HashSet<usize> = bases.iter().copied().collect();
    let mut arrays = Vec::new();
    let mut used = std::collections::HashSet::new();
    for (stride, _) in strides.into_iter().take(4) {
        for &b in bases {
            if used.contains(&b) {
                continue;
            }
            // extend a run at this stride
            if set.contains(&(b + stride)) && !set.contains(&(b.wrapping_sub(stride))) {
                let mut count = 1;
                let mut cur = b;
                while set.contains(&(cur + stride)) {
                    used.insert(cur);
                    cur += stride;
                    count += 1;
                }
                used.insert(cur);
                if count >= 3 {
                    arrays.push(Array { base: b, stride, count });
                }
            }
        }
    }
    arrays.sort_by(|a, b| b.count.cmp(&a.count));
    arrays
}
