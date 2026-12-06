//! Localhost JSON feed hosted by the bridge. Reads the sim's grid cells live via
//! ReadProcessMemory on each request. Dependency-free blocking HTTP server.

use std::io::{Read, Write};
use std::net::TcpListener;

use crate::grid;
use crate::mem::Proc;

pub const PORTS: &[u16] = &[8799, 8800, 8801, 8787];

pub fn serve(p: Proc, base: usize, count: usize) {
    let mut bound = None;
    for &port in PORTS {
        if let Ok(l) = TcpListener::bind(("127.0.0.1", port)) {
            bound = Some((l, port));
            break;
        }
    }
    let Some((listener, port)) = bound else {
        eprintln!("feed: no localhost port free");
        return;
    };
    println!("feed serving on http://127.0.0.1:{port}  (/grid /cell?i=N /health)");
    for stream in listener.incoming() {
        let Ok(mut s) = stream else { continue };
        let mut buf = [0u8; 1024];
        let n = s.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]);
        let target = req.split_whitespace().nth(1).unwrap_or("/");
        let body = handle(&p, base, count, target);
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = s.write_all(resp.as_bytes());
    }
}

fn handle(p: &Proc, base: usize, count: usize, target: &str) -> String {
    let mut parts = target.splitn(2, '?');
    let path = parts.next().unwrap_or("/");
    let query = parts.next().unwrap_or("");
    match path {
        "/health" => format!("{{\"ok\":true,\"grid_base\":\"0x{base:x}\",\"count\":{count},\"cell_bytes\":{}}}", grid::CELL),
        "/grid" => format!(
            "{{\"base\":\"0x{base:x}\",\"stride\":{},\"count\":{count},\"note\":\"cell index is a world-anchored grid position; index<->lat/lon mapping pending\"}}",
            grid::CELL
        ),
        "/" | "/cell" | "/weather" => cell_json(p, base, count, query),
        _ => "{\"error\":\"try /grid /cell?i=N /health\"}".into(),
    }
}

fn cell_json(p: &Proc, base: usize, count: usize, query: &str) -> String {
    let i = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("i="))
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1);
    if i >= count {
        return format!("{{\"error\":\"index {i} out of range (count {count})\"}}");
    }
    let cb = base + i * grid::CELL;
    let mut s = format!("{{\"index\":{i},\"addr\":\"0x{cb:x}\",\"fields\":{{");
    for (n, (k, v)) in grid::read_cell(p, cb).iter().enumerate() {
        if n > 0 {
            s.push(',');
        }
        s.push_str(&format!("\"{k}\":{}", num(*v)));
    }
    s.push_str("},\"levels_m\":[");
    for (n, v) in grid::levels(p, cb).iter().enumerate() {
        if n > 0 {
            s.push(',');
        }
        s.push_str(&num(*v));
    }
    s.push_str("]}");
    s
}

fn num(v: f64) -> String {
    if v.is_finite() {
        format!("{v}")
    } else {
        "null".into()
    }
}
