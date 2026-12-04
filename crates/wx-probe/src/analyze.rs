//! Post-scan analysis: tell our own SimConnect echo from engine copies, and
//! look for a repeating array of cells (the weather grid) around a seed cell.

use crate::scan::Cluster;

/// A field within one record, relative to the record base.
#[derive(Clone)]
pub struct Field {
    pub rel: usize,
    pub var: usize,
    pub is_f64: bool,
    pub label: String,
}

pub struct Template {
    pub record_len: usize,
    pub fields: Vec<Field>,
}

/// Build a per-record field template from a cluster, collapsing its repeats.
pub fn template(c: &Cluster) -> Template {
    let mut fields: Vec<Field> = c
        .members
        .iter()
        .map(|m| Field {
            rel: m.addr - c.base,
            var: m.var,
            is_f64: m.is_f64,
            label: m.label.clone(),
        })
        .collect();
    fields.sort_by_key(|f| (f.rel, f.var));

    // Record length = smallest offset at which the first var repeats.
    let first_var = fields.first().map(|f| f.var);
    let record_len = fields
        .iter()
        .skip(1)
        .find(|f| Some(f.var) == first_var && f.rel > 0)
        .map(|f| f.rel)
        .unwrap_or_else(|| fields.last().map(|f| f.rel + 8).unwrap_or(8));

    let mut seen = std::collections::HashSet::new();
    let fields = fields
        .into_iter()
        .filter(|f| f.rel < record_len && seen.insert((f.rel, f.var)))
        .collect();
    Template { record_len, fields }
}

/// The SimConnect receive buffer echoes our request: fields in definition order
/// (wind X at +0, speed at +0x18, dir +0x20, temp +0x28, pressure(hPa) +0x30 ...)
/// in the units we asked for. Flag that layout so engine copies stand out.
pub fn is_echo(t: &Template) -> bool {
    let at = |rel: usize, var: usize, label: &str| {
        t.fields
            .iter()
            .any(|f| f.rel == rel && f.var == var && f.label == label)
    };
    at(0x00, 0, "m/s")
        && at(0x18, 3, "knots")
        && at(0x20, 4, "deg")
        && at(0x28, 5, "C")
        && at(0x30, 6, "hPa")
}

pub struct GridCandidate {
    pub base: usize,
    pub stride: usize,
    pub count: usize,
    pub lat: (f64, f64),
    pub lon: (f64, f64),
    pub temp: (f64, f64),
}

/// Scan a region for records matching the template at a regular stride. A real
/// spatial grid shows many records whose lat/lon vary across the array.
pub fn detect_grid(t: &Template, region_base: usize, bytes: &[u8]) -> Option<GridCandidate> {
    if t.record_len < 16 || t.fields.len() < 4 || bytes.len() < t.record_len * 3 {
        return None;
    }
    let need = (t.fields.len() as f64 * 0.7).ceil() as usize;
    let mut starts = Vec::new();
    let mut off = 0usize;
    while off + t.record_len <= bytes.len() {
        let mut ok = 0;
        for f in &t.fields {
            if let Some(v) = read_at(bytes, off + f.rel, f.is_f64) {
                if plausible(f.var, &f.label, v) {
                    ok += 1;
                }
            }
        }
        if ok >= need {
            starts.push(off);
            off += t.record_len;
        } else {
            off += 8;
        }
    }
    if starts.len() < 3 {
        return None;
    }

    let stride = dominant_delta(&starts)?;
    let aligned: Vec<usize> = starts
        .iter()
        .copied()
        .filter(|s| (s - starts[0]) % stride == 0)
        .collect();
    if aligned.len() < 3 {
        return None;
    }

    let (mut lat, mut lon, mut temp) = (range_init(), range_init(), range_init());
    for &s in &aligned {
        for f in &t.fields {
            if let Some(v) = read_at(bytes, s + f.rel, f.is_f64) {
                if !plausible(f.var, &f.label, v) {
                    continue;
                }
                match f.var {
                    11 => widen(&mut lat, v),
                    12 => widen(&mut lon, v),
                    5 => widen(&mut temp, v),
                    _ => {}
                }
            }
        }
    }
    Some(GridCandidate {
        base: region_base + aligned[0],
        stride,
        count: aligned.len(),
        lat,
        lon,
        temp,
    })
}

fn read_at(bytes: &[u8], off: usize, is_f64: bool) -> Option<f64> {
    if is_f64 {
        let b = bytes.get(off..off + 8)?;
        Some(f64::from_le_bytes(b.try_into().ok()?))
    } else {
        let b = bytes.get(off..off + 4)?;
        Some(f32::from_le_bytes(b.try_into().ok()?) as f64)
    }
}

fn plausible(var: usize, label: &str, v: f64) -> bool {
    if !v.is_finite() {
        return false;
    }
    match var {
        0 | 1 | 2 => v.abs() <= 200.0,
        3 => (0.0..=400.0).contains(&v),
        4 => (-1.0..=361.0).contains(&v),
        5 => {
            if label == "K" {
                (150.0..=340.0).contains(&v)
            } else {
                (-100.0..=60.0).contains(&v)
            }
        }
        6 | 9 => {
            if label == "Pa" {
                (5_000.0..=110_000.0).contains(&v)
            } else {
                (50.0..=1100.0).contains(&v)
            }
        }
        7 => v > 0.0 && v < 2.0,
        8 => (0.0..=300_000.0).contains(&v),
        10 => {
            if label == "ft" {
                (-2_000.0..=120_000.0).contains(&v)
            } else {
                (-600.0..=25_000.0).contains(&v)
            }
        }
        11 => v.abs() <= 90.0,
        12 => v.abs() <= 180.0,
        _ => false,
    }
}

fn dominant_delta(starts: &[usize]) -> Option<usize> {
    let mut counts: std::collections::HashMap<usize, u32> = std::collections::HashMap::new();
    for w in starts.windows(2) {
        *counts.entry(w[1] - w[0]).or_insert(0) += 1;
    }
    counts.into_iter().max_by_key(|(_, n)| *n).map(|(d, _)| d)
}

fn range_init() -> (f64, f64) {
    (f64::MAX, f64::MIN)
}
fn widen(r: &mut (f64, f64), v: f64) {
    r.0 = r.0.min(v);
    r.1 = r.1.max(v);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(rel: usize, var: usize, label: &str) -> Field {
        Field { rel, var, is_f64: true, label: label.into() }
    }

    #[test]
    fn detects_a_spatial_grid() {
        // Record: temp@+0, pressure@+8, lat@+0x10, lon@+0x18; stride 0x40.
        let t = Template {
            record_len: 0x40,
            fields: vec![
                field(0x00, 5, "C"),
                field(0x08, 6, "hPa"),
                field(0x10, 11, "deg"),
                field(0x18, 12, "deg"),
            ],
        };
        let n = 12usize;
        let mut bytes = vec![0u8; n * 0x40];
        for i in 0..n {
            let base = i * 0x40;
            let put = |b: &mut [u8], off: usize, v: f64| {
                b[off..off + 8].copy_from_slice(&v.to_le_bytes());
            };
            put(&mut bytes, base + 0x00, -44.0 + i as f64 * 0.1); // temp
            put(&mut bytes, base + 0x08, 300.0 + i as f64 * 0.5); // pressure
            put(&mut bytes, base + 0x10, 42.0 + i as f64 * 0.01); // lat varies
            put(&mut bytes, base + 0x18, -76.0 - i as f64 * 0.01); // lon varies
        }
        let g = detect_grid(&t, 0x1000, &bytes).expect("grid found");
        assert_eq!(g.stride, 0x40);
        assert!(g.count >= n - 1, "count={}", g.count);
        assert!((g.lat.1 - g.lat.0).abs() > 0.05, "lat should vary");
    }

    #[test]
    fn echo_layout_is_flagged() {
        let t = Template {
            record_len: 0x90,
            fields: vec![
                field(0x00, 0, "m/s"),
                field(0x18, 3, "knots"),
                field(0x20, 4, "deg"),
                field(0x28, 5, "C"),
                field(0x30, 6, "hPa"),
            ],
        };
        assert!(is_echo(&t));
    }
}
