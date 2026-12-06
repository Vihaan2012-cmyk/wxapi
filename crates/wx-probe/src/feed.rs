//! Localhost JSON feed: serves the weather the static-offset reader finds, and
//! keeps re-reading the aircraft struct so clients see live values. No async
//! runtime, no deps — a tiny blocking HTTP server on 127.0.0.1.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::weather;

pub const PORT: u16 = 8787;

#[derive(Default, Clone)]
pub struct Snapshot {
    pub updated_unix: u64,
    pub aircraft_base: Option<usize>,
    pub fields: Vec<(&'static str, f64)>,
    pub arrays: Vec<(usize, usize, usize)>,
}

pub type Shared = Arc<Mutex<Snapshot>>;

pub fn shared() -> Shared {
    Arc::new(Mutex::new(Snapshot::default()))
}

pub fn serve(state: Shared, port: u16) {
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(_) => return,
    };
    for stream in listener.incoming() {
        let Ok(mut s) = stream else { continue };
        let mut buf = [0u8; 1024];
        let n = s.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]);
        let path = req.split_whitespace().nth(1).unwrap_or("/");
        let body = {
            let snap = state.lock().unwrap_or_else(|e| e.into_inner());
            render(path, &snap)
        };
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = s.write_all(resp.as_bytes());
    }
}

/// Continuously re-read the aircraft struct and publish it. If the base stops
/// validating (heap moved), re-locate by the last known position.
pub fn refresh(state: &Shared, mut base: Option<usize>, mut tlat: f64, mut tlon: f64) {
    loop {
        std::thread::sleep(Duration::from_millis(1000));
        if base.map(|b| !weather::is_struct(b)).unwrap_or(true) {
            let regions = crate::scan::committed_regions();
            base = relocate(&weather::find(&regions), tlat, tlon);
        }
        if let Some(b) = base {
            let fields = weather::read_struct(b);
            let ps: Vec<f64> = fields
                .iter()
                .filter(|(k, _)| k.starts_with("pos"))
                .map(|&(_, v)| v)
                .filter(|v| v.is_finite())
                .collect();
            tlat = nearest(&ps, tlat).unwrap_or(tlat);
            tlon = nearest(&ps, tlon).unwrap_or(tlon);
            let mut snap = state.lock().unwrap_or_else(|e| e.into_inner());
            snap.aircraft_base = Some(b);
            snap.fields = fields;
            snap.updated_unix = now();
        }
    }
}

fn relocate(bases: &[usize], tlat: f64, tlon: f64) -> Option<usize> {
    bases.iter().copied().find(|&b| {
        let p: Vec<f64> = [0xa70usize, 0xa78, 0xa80]
            .iter()
            .map(|&o| crate::scan::read_value(b + o, true).unwrap_or(f64::NAN))
            .collect();
        p.iter().any(|v| (v - tlat).abs() < 0.5) && p.iter().any(|v| (v - tlon).abs() < 0.5)
    })
}

fn nearest(vals: &[f64], to: f64) -> Option<f64> {
    vals.iter()
        .copied()
        .filter(|v| (v - to).abs() < 1.0)
        .min_by(|a, b| (a - to).abs().total_cmp(&(b - to).abs()))
}

fn render(path: &str, snap: &Snapshot) -> String {
    match path.split('?').next().unwrap_or("/") {
        "/" | "/weather" => weather_json(snap),
        "/grid" => grid_json(snap),
        "/health" => format!(
            "{{\"ok\":true,\"updated_unix\":{},\"located\":{}}}",
            snap.updated_unix,
            snap.aircraft_base.is_some()
        ),
        _ => "{\"error\":\"unknown path; try /weather /grid /health\"}".to_string(),
    }
}

fn weather_json(snap: &Snapshot) -> String {
    let mut s = String::from("{");
    s.push_str(&format!("\"updated_unix\":{},", snap.updated_unix));
    match snap.aircraft_base {
        Some(b) => s.push_str(&format!("\"base\":\"0x{b:x}\",")),
        None => s.push_str("\"base\":null,"),
    }
    s.push_str("\"fields\":{");
    for (i, (k, v)) in snap.fields.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let val = if v.is_finite() { format!("{v}") } else { "null".into() };
        s.push_str(&format!("\"{k}\":{val}"));
    }
    s.push_str("}}");
    s
}

fn grid_json(snap: &Snapshot) -> String {
    let mut s = String::from("{\"arrays\":[");
    for (i, (base, stride, count)) in snap.arrays.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!(
            "{{\"base\":\"0x{base:x}\",\"stride\":{stride},\"count\":{count}}}"
        ));
    }
    s.push_str("]}");
    s
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
