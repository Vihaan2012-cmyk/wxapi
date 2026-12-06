//! wxapi discovery probe: injected into the sim, it uses SimConnect as ground
//! truth for the ambient weather at the aircraft, hunts those values in memory,
//! clusters co-located hits into candidate weather cells, and writes a report.
#![cfg(windows)]

mod analyze;
mod feed;
mod graph;
mod modules;
mod weather;
mod report;
mod scan;
mod simconnect;

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use scan::Target;
use simconnect::Sim;
use windows_sys::Win32::Foundation::HMODULE;

#[no_mangle]
#[allow(non_snake_case)]
pub extern "system" fn DllMain(_hinst: HMODULE, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == 1 {
        std::thread::spawn(|| {
            let _ = std::panic::catch_unwind(run);
        });
    }
    1
}

fn run() {
    log("probe start");
    let mods = modules::list();
    log(&format!("modules loaded: {}", mods.len()));

    // Patient: exe.xml injects us during startup, long before SimConnect is up.
    let mut sim = match Sim::connect(600) {
        Ok(s) => {
            log("SimConnect connected");
            s
        }
        Err(e) => {
            log(&format!("SimConnect failed: {e}; aborting"));
            return;
        }
    };

    // Self-trigger: wait until the user is actually in a flight with real
    // weather streamed in (the weather engine doesn't run at the menu).
    let truth1 = match wait_for_flight(&mut sim) {
        Some(v) => v,
        None => {
            log("gave up waiting for a valid flight; aborting");
            return;
        }
    };
    log(&format!("flight detected; truth1: {truth1:?}"));

    let targets = build_targets(&truth1);
    log(&format!("targets: {}", targets.len()));

    let regions = scan::committed_regions();
    let total: usize = regions.iter().map(|r| r.size).sum();
    log(&format!(
        "regions: {} ({:.0} MB)",
        regions.len(),
        total as f64 / 1e6
    ));

    let t0 = std::time::Instant::now();
    let hits = scan::scan(&regions, &targets, 2e-3);
    log(&format!(
        "hits: {} (scan {:.1}s)",
        hits.len(),
        t0.elapsed().as_secs_f64()
    ));

    let clusters = scan::cluster(hits, 256, 3);
    log(&format!("clusters: {}", clusters.len()));

    // Verification pass: re-read the top clusters' addresses after a delay and
    // keep those that still match the (possibly drifted) truth.
    let mut addr_info: HashMap<usize, (bool, usize, String)> = HashMap::new();
    for c in clusters.iter().take(60) {
        for m in &c.members {
            addr_info
                .entry(m.addr)
                .or_insert((m.is_f64, m.var, m.label.clone()));
        }
    }

    std::thread::sleep(std::time::Duration::from_millis(4000));
    let tracking = match sim.snapshot(8000) {
        Ok(truth2) => {
            log(&format!("truth2: {truth2:?}"));
            verify(&addr_info, &truth2)
        }
        Err(e) => {
            log(&format!("second snapshot failed: {e}; skipping verification"));
            HashSet::new()
        }
    };
    log(&format!("tracking addresses: {}", tracking.len()));

    // Classify echo vs engine copies, and hunt for grid arrays near engine cells.
    let mut echo_idx = HashSet::new();
    for (i, c) in clusters.iter().enumerate() {
        if analyze::is_echo(&analyze::template(c)) {
            echo_idx.insert(i);
        }
    }
    let region_sizes: HashMap<usize, usize> = scan::committed_regions()
        .into_iter()
        .map(|r| (r.base, r.size))
        .collect();

    let mut analysis = format!(
        "SimConnect-echo clusters (our own query buffer, not engine): {}\n",
        echo_idx.len()
    );
    let mut grids = Vec::new();
    let mut analyzed = HashSet::new();
    let mut dumps = 0;
    for (i, c) in clusters.iter().enumerate() {
        if c.distinct_vars < 5 {
            break;
        }
        if echo_idx.contains(&i) || !analyzed.insert(c.region_base) {
            continue;
        }
        let Some(&size) = region_sizes.get(&c.region_base) else {
            continue;
        };
        let bytes = scan::read_region(c.region_base, size.min(32 << 20));
        let t = analyze::template(c);
        if let Some(g) = analyze::detect_grid(&t, c.region_base, &bytes) {
            grids.push((i, g));
        }
        if dumps < 3 {
            let start = c.base.saturating_sub(0x200);
            let p = report_dir().join(format!("dump_{:x}.bin", c.base));
            let _ = fs::write(&p, scan::read_region(start, 0x4000));
            dumps += 1;
        }
    }

    analysis.push_str(&format!("Grid-array candidates: {}\n", grids.len()));
    for (i, g) in grids.iter().take(20) {
        let spatial = (g.lat.1 - g.lat.0).abs() > 1e-4 || (g.lon.1 - g.lon.0).abs() > 1e-4;
        analysis.push_str(&format!(
            "  cluster #{i}: base=0x{:x} stride=0x{:x}({}) count={} lat[{:.4},{:.4}] lon[{:.4},{:.4}] temp[{:.2},{:.2}] {}\n",
            g.base, g.stride, g.stride, g.count, g.lat.0, g.lat.1, g.lon.0, g.lon.1, g.temp.0, g.temp.1,
            if spatial { "<= SPATIAL GRID" } else { "(uniform - buffer/history?)" },
        ));
    }
    log(&format!("echo={} grids={}", echo_idx.len(), grids.len()));

    // Pointer-follow from engine weather nodes to find the node pool / grid.
    let mut seeds = Vec::new();
    for (i, c) in clusters.iter().enumerate() {
        if echo_idx.contains(&i) {
            continue;
        }
        for m in &c.members {
            seeds.push(m.addr);
        }
        if seeds.len() > 60 {
            break;
        }
    }
    seeds.sort_unstable();
    seeds.dedup();
    let t_g = std::time::Instant::now();
    let (graph_text, runs) = graph::analyze(&seeds, &truth1);
    log(&format!(
        "pointer-follow: {} arrays ({:.1}s)",
        runs.len(),
        t_g.elapsed().as_secs_f64()
    ));
    analysis.push_str("\n-- pointer-follow (node graph) --\n");
    analysis.push_str(&graph_text);
    if let Some(r) = runs.first() {
        let bytes = (r.count * graph::NODE).min(2 << 20);
        let p = report_dir().join(format!("grid_{:x}.bin", r.base));
        let _ = fs::write(&p, scan::read_region(r.base, bytes));
    }

    // Static-offset reader: find the runtime weather struct by its exact field
    // signature (from static RE) and read every field by name; detect the grid
    // as an array of these structs at a fixed stride.
    let t_w = std::time::Instant::now();
    let bases = weather::find(&regions);
    let arrays = weather::detect_arrays(&bases);
    log(&format!(
        "static weather: {} structs, {} arrays ({:.1}s)",
        bases.len(),
        arrays.len(),
        t_w.elapsed().as_secs_f64()
    ));
    analysis.push_str("\n-- static-offset weather structs --\n");
    analysis.push_str(&format!(
        "found {} weather structs (exact field signature)\n",
        bases.len()
    ));
    // The aircraft struct: its position matches the SimConnect truth lat/lon.
    let (tlat, tlon) = (truth1[11], truth1[12]);
    let aircraft = bases.iter().copied().find(|&b| {
        let p: Vec<f64> = [0xa70, 0xa78, 0xa80]
            .iter()
            .map(|&o| scan::read_value(b + o, true).unwrap_or(f64::NAN))
            .collect();
        p.iter().any(|v| (v - tlat).abs() < 0.5) && p.iter().any(|v| (v - tlon).abs() < 0.5)
    });
    if let Some(b) = aircraft {
        analysis.push_str(&format!("aircraft struct @0x{b:x} (matches SimConnect position):\n"));
        for (name, v) in weather::read_struct(b) {
            analysis.push_str(&format!("    {name:<20} = {v:.4}\n"));
        }
    } else {
        analysis.push_str("no struct matched the aircraft position\n");
    }
    analysis.push_str(&format!("grid arrays (struct stride): {}\n", arrays.len()));
    for a in arrays.iter().take(10) {
        let (mut la, mut lo) = ((f64::MAX, f64::MIN), (f64::MAX, f64::MIN));
        for i in 0..a.count {
            let base = a.base + i * a.stride;
            for &o in &[0xa70usize, 0xa78, 0xa80] {
                if let Some(v) = scan::read_value(base + o, true) {
                    if (v - tlat).abs() < 2.0 {
                        la.0 = la.0.min(v);
                        la.1 = la.1.max(v);
                    }
                    if (v - tlon).abs() < 2.0 {
                        lo.0 = lo.0.min(v);
                        lo.1 = lo.1.max(v);
                    }
                }
            }
        }
        let latsp = if la.1 >= la.0 { la.1 - la.0 } else { 0.0 };
        let lonsp = if lo.1 >= lo.0 { lo.1 - lo.0 } else { 0.0 };
        analysis.push_str(&format!(
            "  array base=0x{:x} stride=0x{:x}({}) count={} latspread={:.4} lonspread={:.4}{}\n",
            a.base, a.stride, a.stride, a.count, latsp, lonsp,
            if latsp > 1e-4 || lonsp > 1e-4 { "  <= SPATIAL GRID" } else { "" },
        ));
    }
    if let Some(a) = arrays.first() {
        let bytes = (a.count * a.stride).min(2 << 20);
        let p = report_dir().join(format!("wxgrid_{:x}.bin", a.base));
        let _ = fs::write(&p, scan::read_region(a.base, bytes));
    }

    let stats = format!(
        "modules={}  regions={}  scanned={:.0}MB  raw_clusters={}  tracking_addrs={}",
        mods.len(),
        regions.len(),
        total as f64 / 1e6,
        clusters.len(),
        tracking.len(),
    );
    let text = report::render(
        &clusters, &mods, &truth1, &tracking, &echo_idx, &analysis, &stats,
    );

    let path = report_path();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    match fs::write(&path, &text) {
        Ok(()) => log(&format!("report written: {}", path.display())),
        Err(e) => log(&format!("report write failed: {e}")),
    }

    // Live feed: expose the static reader's output on localhost for as long as
    // the sim runs. Grid arrays are published once; the aircraft struct is
    // re-read every second so clients see current weather.
    let state = feed::shared();
    {
        let mut snap = state.lock().unwrap_or_else(|e| e.into_inner());
        snap.arrays = arrays.iter().map(|a| (a.base, a.stride, a.count)).collect();
        snap.aircraft_base = aircraft;
        if let Some(b) = aircraft {
            snap.fields = weather::read_struct(b);
        }
    }
    let server = state.clone();
    std::thread::spawn(move || feed::serve(server, feed::PORT));
    log(&format!(
        "feed serving on http://127.0.0.1:{} (/weather /grid /health)",
        feed::PORT
    ));
    log("probe done");
    feed::refresh(&state, aircraft, tlat, tlon);
}

/// Poll until SimConnect reports a plausible in-flight snapshot twice in a row
/// (one transient placeholder during loading shouldn't trigger the scan).
fn wait_for_flight(sim: &mut Sim) -> Option<Vec<f64>> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45 * 60);
    let mut waited = 0u64;
    let mut prev_ok = false;
    while std::time::Instant::now() < deadline {
        if let Ok(v) = sim.snapshot(8000) {
            if plausible(&v) {
                if prev_ok {
                    return Some(v);
                }
                prev_ok = true;
            } else {
                prev_ok = false;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(5000));
        waited += 5;
        if waited % 30 == 0 {
            log(&format!("waiting for a real flight... {waited}s"));
        }
    }
    None
}

/// Values that look like a real atmosphere at a real location, not the
/// null-island placeholder MSFS shows during loading.
fn plausible(v: &[f64]) -> bool {
    let temp_c = v.get(5).copied().unwrap_or(f64::NAN);
    let pres_hpa = v.get(6).copied().unwrap_or(f64::NAN);
    let lat = v.get(11).copied().unwrap_or(f64::NAN);
    let lon = v.get(12).copied().unwrap_or(f64::NAN);
    temp_c > -90.0
        && temp_c < 60.0
        && pres_hpa > 150.0
        && pres_hpa < 1100.0
        && lat.abs() <= 90.0
        && lon.abs() <= 180.0
        && (lat.abs() > 0.5 || lon.abs() > 0.5)
}

/// Re-read each candidate address and keep those matching the fresh truth.
fn verify(addr_info: &HashMap<usize, (bool, usize, String)>, truth2: &[f64]) -> HashSet<usize> {
    let targets2 = build_targets(truth2);
    let lookup: HashMap<(usize, &str), f64> = targets2
        .iter()
        .map(|t| ((t.var, t.label.as_str()), t.value))
        .collect();

    let mut tracking = HashSet::new();
    for (&addr, (is_f64, var, label)) in addr_info {
        let Some(&expected) = lookup.get(&(*var, label.as_str())) else {
            continue;
        };
        let Some(stored) = scan::read_value(addr, *is_f64) else {
            continue;
        };
        if !stored.is_finite() {
            continue;
        }
        let band = (expected.abs() * 2e-3).max(1e-3);
        if (stored - expected).abs() <= band {
            tracking.insert(addr);
        }
    }
    tracking
}

/// Build the numeric targets (value + unit variants) for each SimVar truth value.
fn build_targets(truth: &[f64]) -> Vec<Target> {
    let mut out = Vec::new();
    let push = |var: usize, label: &str, value: f64, out: &mut Vec<Target>| {
        if value.is_finite() && value.abs() >= 1.0 {
            out.push(Target {
                var,
                label: label.to_string(),
                value,
            });
        }
    };
    let g = |i: usize| truth.get(i).copied().unwrap_or(f64::NAN);

    for i in 0..3 {
        push(i, "m/s", g(i), &mut out);
        push(i, "ft/s", g(i) * 3.280_84, &mut out);
    }
    push(3, "knots", g(3), &mut out);
    push(3, "m/s", g(3) * 0.514_444, &mut out);
    push(4, "deg", g(4), &mut out);
    push(4, "rad", g(4) * std::f64::consts::PI / 180.0, &mut out);
    push(4, "deg180", (g(4) + 180.0) % 360.0, &mut out);
    push(5, "C", g(5), &mut out);
    push(5, "K", g(5) + 273.15, &mut out);
    push(6, "hPa", g(6), &mut out);
    push(6, "Pa", g(6) * 100.0, &mut out);
    push(6, "inHg", g(6) * 0.029_529_983, &mut out);
    push(7, "kg/m3", g(7), &mut out);
    push(8, "m", g(8), &mut out);
    push(8, "km", g(8) / 1000.0, &mut out);
    push(9, "hPa", g(9), &mut out);
    push(9, "Pa", g(9) * 100.0, &mut out);
    push(10, "m", g(10), &mut out);
    push(10, "ft", g(10) * 3.280_84, &mut out);
    push(11, "deg", g(11), &mut out);
    push(12, "deg", g(12), &mut out);
    out
}

fn report_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("wxapi").join("map")
}

fn report_path() -> PathBuf {
    report_dir().join("report.txt")
}

fn log(msg: &str) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!("[{ts}] {msg}\n");
    if let Ok(base) = std::env::var("LOCALAPPDATA") {
        let dir = PathBuf::from(base).join("wxapi").join("logs");
        let _ = fs::create_dir_all(&dir);
        if let Ok(mut f) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("probe.log"))
        {
            let _ = f.write_all(line.as_bytes());
        }
    }
}
