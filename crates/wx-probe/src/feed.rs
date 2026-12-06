//! Localhost JSON feed over the engine WeatherGrid the static reader locates.
//! No async runtime, no deps — a tiny blocking HTTP server on 127.0.0.1 that
//! reads cells live on request. Grid cells carry no lat/lon (position is the
//! grid index); mapping index->lat/lon is a pending RE step.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::weather::{self, CELL};

pub const PORTS: &[u16] = &[8799, 8800, 8801, 8787];

#[derive(Default, Clone)]
pub struct Snapshot {
    pub updated_unix: u64,
    pub grid_base: Option<usize>,
    pub grid_count: usize,
}

pub type Shared = Arc<Mutex<Snapshot>>;

pub fn shared() -> Shared {
    Arc::new(Mutex::new(Snapshot::default()))
}

fn lock(state: &Shared) -> std::sync::MutexGuard<'_, Snapshot> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Bind the first free port, spawn the accept loop, and return the bound port
/// (0 if none were free).
pub fn serve(state: Shared) -> u16 {
    let mut bound = None;
    for &p in PORTS {
        if let Ok(l) = TcpListener::bind(("127.0.0.1", p)) {
            bound = Some((l, p));
            break;
        }
    }
    let Some((listener, port)) = bound else {
        return 0;
    };
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 1024];
            let n = s.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let target = req.split_whitespace().nth(1).unwrap_or("/");
            let body = handle(target, &state);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = s.write_all(resp.as_bytes());
        }
    });
    port
}

/// Re-validate the grid base; re-locate if the heap moved.
pub fn refresh(state: &Shared) {
    loop {
        std::thread::sleep(Duration::from_millis(2000));
        let base = lock(state).grid_base;
        let ok = base.map(|b| weather::is_cell(b + CELL)).unwrap_or(false);
        if !ok {
            let regions = crate::scan::committed_regions();
            let cells = weather::find_cells(&regions);
            if let Some(g) = weather::detect_grids(&cells).into_iter().next() {
                let mut s = lock(state);
                s.grid_base = Some(g.base);
                s.grid_count = g.count;
            }
        }
        lock(state).updated_unix = now();
    }
}

fn handle(target: &str, state: &Shared) -> String {
    let mut parts = target.splitn(2, '?');
    let path = parts.next().unwrap_or("/");
    let query = parts.next().unwrap_or("");
    match path {
        "/health" => {
            let s = lock(state);
            format!(
                "{{\"ok\":true,\"updated_unix\":{},\"grid_located\":{},\"grid_count\":{},\"cell_bytes\":{}}}",
                s.updated_unix,
                s.grid_base.is_some(),
                s.grid_count,
                CELL
            )
        }
        "/grid" => {
            let s = lock(state);
            match s.grid_base {
                Some(b) => format!(
                    "{{\"base\":\"0x{b:x}\",\"stride\":{CELL},\"count\":{},\"note\":\"cell index is implicit grid position; index<->lat/lon mapping pending RE\"}}",
                    s.grid_count
                ),
                None => "{\"base\":null,\"count\":0}".into(),
            }
        }
        "/" | "/cell" | "/weather" => cell_json(state, query),
        _ => "{\"error\":\"try /grid /cell?i=N /health\"}".into(),
    }
}

fn cell_json(state: &Shared, query: &str) -> String {
    let i = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("i="))
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1);
    let (base, count) = {
        let s = lock(state);
        (s.grid_base, s.grid_count)
    };
    let Some(gb) = base else {
        return "{\"error\":\"grid not located yet\"}".into();
    };
    if i >= count {
        return format!("{{\"error\":\"index {i} out of range (count {count})\"}}");
    }
    let cb = gb + i * CELL;
    let mut s = format!("{{\"index\":{i},\"addr\":\"0x{cb:x}\",\"fields\":{{");
    for (n, (k, v)) in weather::read_cell(cb).iter().enumerate() {
        if n > 0 {
            s.push(',');
        }
        s.push_str(&format!("\"{k}\":{}", num(*v)));
    }
    s.push_str("},\"levels_m\":");
    s.push_str(&arr(&weather::levels(cb)));
    s.push_str(",\"cloud_cover\":");
    s.push_str(&arr(&weather::clouds(cb)));
    s.push('}');
    s
}

fn arr(vals: &[f64]) -> String {
    let mut s = String::from("[");
    for (i, v) in vals.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&num(*v));
    }
    s.push(']');
    s
}

fn num(v: f64) -> String {
    if v.is_finite() {
        format!("{v}")
    } else {
        "null".into()
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
