//! wx-bridge: a single external tool that reads (and later writes) MSFS weather
//! from outside the process. No injection, no in-sim code, no exe.xml.

#![cfg(windows)]

mod grid;
mod mem;
mod proc;

use mem::Proc;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("attach") => cmd_attach(),
        Some("grid") => cmd_grid(),
        Some("cell") => cmd_cell(&args[1..]),
        Some("read") => cmd_read(&args[1..]),
        _ => {
            eprintln!(
                "wx-bridge (external, no injection)\n\
                 attach                 find the sim and report pid + module base\n\
                 grid                   locate the WeatherGrid and show cell[1]\n\
                 cell --i N             decode grid cell N\n\
                 read --rva H --len N   read a span of the sim module"
            );
        }
    }
}

fn sim_proc() -> Option<(Proc, u32, String, usize)> {
    let (pid, name) = proc::find_sim()?;
    let base = proc::module_of(pid, &name).map(|(b, _)| b).unwrap_or(0);
    let p = Proc::open(pid).ok()?;
    Some((p, pid, name, base))
}

fn cmd_attach() {
    match sim_proc() {
        Some((_p, pid, name, base)) => {
            println!("attached: {name} pid={pid} base=0x{base:x}");
        }
        None => eprintln!("no sim process running"),
    }
}

fn cmd_grid() {
    let Some((p, pid, name, _base)) = sim_proc() else {
        eprintln!("no sim process running");
        return;
    };
    println!("scanning {name} ({pid}) for the WeatherGrid...");
    let regions = p.committed_regions();
    let total: usize = regions.iter().map(|(_, s)| s).sum();
    println!("regions: {} ({:.0} MB)", regions.len(), total as f64 / 1e6);
    let t0 = std::time::Instant::now();
    let cells = grid::find_cells(&p, &regions);
    let grids = grid::detect_grids(&cells);
    println!(
        "found {} cell signatures, {} grids ({:.1}s)",
        cells.len(),
        grids.len(),
        t0.elapsed().as_secs_f64()
    );
    if let Some(g) = grids.first() {
        println!("grid: base=0x{:x} stride=0x{:x} count={}", g.base, grid::CELL, g.count);
        let cb = g.base + grid::CELL;
        println!("cell[1] @0x{cb:x}:");
        for (name, v) in grid::read_cell(&p, cb) {
            println!("    {name:<20} = {v:.4}");
        }
        let lv: Vec<String> = grid::levels(&p, cb).iter().map(|v| format!("{v:.0}")).collect();
        println!("    levels_m            = [{}]", lv.join(", "));
    }
}

fn cmd_cell(args: &[String]) {
    let i = flag(args, "--i").and_then(|s| s.parse::<usize>().ok()).unwrap_or(1);
    let Some((p, _pid, _name, _base)) = sim_proc() else {
        eprintln!("no sim process running");
        return;
    };
    let regions = p.committed_regions();
    let cells = grid::find_cells(&p, &regions);
    let Some(g) = grid::detect_grids(&cells).into_iter().next() else {
        eprintln!("grid not located");
        return;
    };
    if i >= g.count {
        eprintln!("index {i} out of range (count {})", g.count);
        return;
    }
    let cb = g.base + i * grid::CELL;
    println!("cell[{i}] @0x{cb:x}:");
    for (name, v) in grid::read_cell(&p, cb) {
        println!("    {name:<20} = {v:.4}");
    }
}

fn cmd_read(args: &[String]) {
    let Some((p, _pid, name, base)) = sim_proc() else {
        eprintln!("no sim process running");
        return;
    };
    let rva = flag(args, "--rva").and_then(parse_usize);
    let addr = flag(args, "--addr").and_then(parse_usize);
    let len = flag(args, "--len").and_then(parse_usize).unwrap_or(0x100);
    let abs = match (addr, rva) {
        (Some(a), _) => a,
        (None, Some(r)) => base + r,
        _ => {
            eprintln!("read needs --addr H or --rva H");
            return;
        }
    };
    let bytes = p.read(abs, len);
    let out = std::env::current_dir()
        .unwrap_or_default()
        .join("dumps")
        .join(format!("{name}_0x{abs:x}_{len}.bin"));
    if let Some(d) = out.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    match std::fs::write(&out, &bytes) {
        Ok(()) => println!("read {} bytes from 0x{abs:x} -> {}", bytes.len(), out.display()),
        Err(e) => eprintln!("write failed: {e}"),
    }
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn parse_usize(s: &str) -> Option<usize> {
    let s = s.trim();
    s.strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .map(|h| usize::from_str_radix(h, 16))
        .unwrap_or_else(|| s.parse())
        .ok()
}
