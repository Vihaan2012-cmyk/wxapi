//! Pointer-follower: from weather nodes, chase the 64-byte-node pointers to
//! find the contiguous node pool/array (the grid) and the cell<->coordinate links.

use std::collections::{HashSet, VecDeque};

use crate::scan::{read_u64, read_value};

pub const NODE: usize = 0x40;
const MIN_PTR: u64 = 0x10000;
const MAX_PTR: u64 = 0x7FFF_FFFF_FFFF;

#[derive(Clone, Copy, PartialEq)]
enum Slot {
    Zero,
    Float(f64),
    Ptr(usize),
    Int(u64),
}

fn classify(x: u64) -> Slot {
    if x == 0 {
        return Slot::Zero;
    }
    if (MIN_PTR..=MAX_PTR).contains(&x) && read_u64(x as usize).is_some() {
        return Slot::Ptr(x as usize);
    }
    let f = f64::from_bits(x);
    if f.is_finite() && f.abs() > 1e-6 && f.abs() < 1e9 {
        return Slot::Float(f);
    }
    Slot::Int(x)
}

fn node_slots(addr: usize) -> Option<[Slot; 8]> {
    let mut out = [Slot::Zero; 8];
    for i in 0..8 {
        out[i] = classify(read_u64(addr + i * 8)?);
    }
    Some(out)
}

fn is_weather_value(v: f64) -> bool {
    v.is_finite() && v.abs() > 1e-4 && v.abs() < 2e5
}

/// Length of the contiguous run of 0x40-stride nodes with a weather value at +0,
/// extending both ways from `addr`; returns (run_start, count).
fn run_extent(addr: usize) -> (usize, usize) {
    const CAP: usize = 16384;
    let mut start = addr;
    let mut steps = 0;
    while start >= NODE && steps < CAP {
        match read_value(start - NODE, true) {
            Some(v) if is_weather_value(v) => start -= NODE,
            _ => break,
        }
        steps += 1;
    }
    let mut end = addr;
    steps = 0;
    while steps < CAP {
        match read_value(end + NODE, true) {
            Some(v) if is_weather_value(v) => end += NODE,
            _ => break,
        }
        steps += 1;
    }
    (start, (end - start) / NODE + 1)
}

pub struct ArrayRun {
    pub base: usize,
    pub count: usize,
}

/// Walk the graph from seeds, follow pointers, and find the big node arrays.
pub fn analyze(seeds: &[usize], truth: &[f64]) -> (String, Vec<ArrayRun>) {
    let mut visited = HashSet::new();
    let mut queue: VecDeque<(usize, u32)> = VecDeque::new();
    let mut candidates: HashSet<usize> = HashSet::new();
    for &s in seeds {
        queue.push_back((s, 0));
        candidates.insert(s);
    }

    // BFS up to depth 3 / 2000 nodes; collect every pointer target as an
    // array-start candidate.
    while let Some((addr, depth)) = queue.pop_front() {
        if visited.len() > 2000 || !visited.insert(addr) {
            continue;
        }
        let Some(slots) = node_slots(addr) else {
            continue;
        };
        if depth < 3 {
            for s in slots {
                if let Slot::Ptr(p) = s {
                    candidates.insert(p);
                    queue.push_back((p, depth + 1));
                }
            }
        }
    }

    // Measure contiguous node runs at each candidate; dedupe by run start.
    let mut runs: Vec<ArrayRun> = Vec::new();
    let mut seen_start = HashSet::new();
    for &c in &candidates {
        if read_value(c, true).map(is_weather_value) != Some(true) {
            continue;
        }
        let (start, count) = run_extent(c);
        if count >= 8 && seen_start.insert(start) {
            runs.push(ArrayRun { base: start, count });
        }
    }
    runs.sort_by(|a, b| b.count.cmp(&a.count));

    let mut s = String::new();
    s.push_str(&format!(
        "pointer-follow: seeds={} visited={} candidates={} node-arrays>=8={}\n",
        seeds.len(),
        visited.len(),
        candidates.len(),
        runs.len()
    ));

    let lat = truth.get(11).copied().unwrap_or(f64::NAN);
    let lon = truth.get(12).copied().unwrap_or(f64::NAN);
    for (i, r) in runs.iter().take(12).enumerate() {
        let (coords, latsp, lonsp) = coord_stats(r.base, r.count, lat, lon);
        s.push_str(&format!(
            "  array #{i}: base=0x{:x} nodes={} bytes=0x{:x} coord_hits={} latspread={:.4} lonspread={:.4}{}\n",
            r.base,
            r.count,
            r.count * NODE,
            coords,
            latsp,
            lonsp,
            if latsp > 1e-4 || lonsp > 1e-4 { "  <= GRID (coords vary)" } else { "" },
        ));
        s.push_str(&format!("    sample: {}\n", sample_values(r.base, r.count)));
    }
    (s, runs)
}

/// Count values near the aircraft lat/lon in a run, and their spread.
fn coord_stats(base: usize, count: usize, lat: f64, lon: f64) -> (usize, f64, f64) {
    let (mut hits, mut la, mut lo) = (0usize, (f64::MAX, f64::MIN), (f64::MAX, f64::MIN));
    for i in 0..count {
        if let Some(v) = read_value(base + i * NODE, true) {
            if (v - lat).abs() < 1.0 {
                hits += 1;
                la.0 = la.0.min(v);
                la.1 = la.1.max(v);
            }
            if (v - lon).abs() < 1.0 {
                hits += 1;
                lo.0 = lo.0.min(v);
                lo.1 = lo.1.max(v);
            }
        }
    }
    let latsp = if la.1 >= la.0 { la.1 - la.0 } else { 0.0 };
    let lonsp = if lo.1 >= lo.0 { lo.1 - lo.0 } else { 0.0 };
    (hits, latsp, lonsp)
}

fn sample_values(base: usize, count: usize) -> String {
    let n = count.min(16);
    let mut parts = Vec::new();
    for i in 0..n {
        match read_value(base + i * NODE, true) {
            Some(v) => parts.push(format!("{v:.3}")),
            None => parts.push("?".into()),
        }
    }
    parts.join(" ")
}
