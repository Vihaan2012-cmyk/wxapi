//! wx-bridge: a single external tool that reads (and later writes) MSFS weather
//! from outside the process. No injection, no in-sim code, no exe.xml.

#![cfg(windows)]

mod dbg;
mod feed;
mod grid;
mod mem;
mod proc;
mod simconnect;

use mem::Proc;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("attach") => cmd_attach(),
        Some("grid") => cmd_grid(),
        Some("cell") => cmd_cell(&args[1..]),
        Some("read") => cmd_read(&args[1..]),
        Some("set") => cmd_set(&args[1..]),
        Some("serve") => cmd_serve(),
        Some("truth") => cmd_truth(),
        Some("watch") => cmd_watch(&args[1..]),
        _ => {
            eprintln!(
                "wx-bridge (external, no injection)\n\
                 attach                       find the sim, report pid + module base\n\
                 grid                         locate the WeatherGrid, show cell[1]\n\
                 cell --i N                   decode grid cell N\n\
                 read --rva H --len N         read a span of the sim module\n\
                 set --i N --field F --value V  write-back: set a cell field (f32)\n\
                 serve                        host the localhost JSON feed\n\
                 truth                        one SimConnect ambient snapshot\n\
                 watch                        catch the per-frame grid writer (debug API)"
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

fn locate_grid(p: &Proc) -> Option<grid::Grid> {
    let regions = p.committed_regions();
    let cells = grid::find_cells(p, &regions);
    grid::detect_grids(&cells).into_iter().next()
}

fn cmd_set(args: &[String]) {
    let i = flag(args, "--i").and_then(|s| s.parse::<usize>().ok()).unwrap_or(1);
    let field = flag(args, "--field");
    let value = flag(args, "--value").and_then(|s| s.parse::<f32>().ok());
    let (Some(field), Some(value)) = (field, value) else {
        eprintln!("set needs --i N --field NAME --value V");
        return;
    };
    let Some(&(off, _)) = grid::FIELDS.iter().find(|(_, n)| *n == field) else {
        eprintln!("unknown field '{field}'. known: {}", grid::FIELDS.iter().map(|(_, n)| *n).collect::<Vec<_>>().join(", "));
        return;
    };
    let Some((p, _pid, _name, _base)) = sim_proc() else {
        eprintln!("no sim process running");
        return;
    };
    let Some(g) = locate_grid(&p) else {
        eprintln!("grid not located");
        return;
    };
    if i >= g.count {
        eprintln!("index {i} out of range (count {})", g.count);
        return;
    }
    let addr = g.base + i * grid::CELL + off;
    let before = p.read_f32(addr).unwrap_or(f32::NAN);
    match p.write(addr, &value.to_le_bytes()) {
        Ok(()) => {
            let after = p.read_f32(addr).unwrap_or(f32::NAN);
            println!("cell[{i}].{field} @0x{addr:x}: {before} -> {after} (wrote {value})");
            println!("note: the engine may overwrite this on its next update; a persistent write needs an update hook.");
        }
        Err(e) => eprintln!("write failed: {e}"),
    }
}

fn cmd_serve() {
    let Some((p, pid, name, _base)) = sim_proc() else {
        eprintln!("no sim process running");
        return;
    };
    println!("scanning {name} ({pid}) for the WeatherGrid...");
    let Some(g) = locate_grid(&p) else {
        eprintln!("grid not located (are you in a flight with weather?)");
        return;
    };
    println!("grid @0x{:x} count={}", g.base, g.count);
    feed::serve(p, g.base, g.count);
}

fn cmd_truth() {
    let mut sim = match simconnect::Sim::connect(20) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("SimConnect: {e}");
            return;
        }
    };
    match sim.snapshot(8000) {
        Ok(v) => {
            let names = ["wind_x_ms", "wind_y_ms", "wind_z_ms", "wind_kt", "wind_dir_deg", "temp_c", "pres_hpa", "density", "vis_m", "slp_hpa", "alt_m", "lat", "lon"];
            println!("SimConnect ambient at aircraft:");
            for (n, v) in names.iter().zip(v.iter()) {
                println!("    {n:<14} = {v:.4}");
            }
        }
        Err(e) => eprintln!("snapshot: {e}"),
    }
}

fn cmd_watch(args: &[String]) {
    // MSFS has anti-debug: attaching a debugger (DebugActiveProcess) makes the
    // sim exit. This command is retained for other targets but gated off.
    if !args.iter().any(|a| a == "--force-debugger") {
        eprintln!("REFUSING: `watch` attaches a debugger, and MSFS anti-debug kills the sim.");
        eprintln!("The writer chain is already captured; finish geolocation with safe `read` (RPM) instead.");
        eprintln!("Pass --force-debugger only on a target without anti-debug.");
        return;
    }
    let Some((p, pid, _name, base)) = sim_proc() else {
        eprintln!("no sim process running");
        return;
    };
    let Some(g) = locate_grid(&p) else {
        eprintln!("grid not located");
        return;
    };
    let watch = [
        g.base + grid::CELL + 0x04,
        g.base + 4000 * grid::CELL + 0x04,
        g.base + 9000 * grid::CELL + 0x04,
        g.base + g.count.saturating_sub(8) * grid::CELL + 0x04,
    ];
    println!("grid @0x{:x}; attaching debugger, watching cell writes (20s)...", g.base);
    match dbg::watch_writes(pid, watch, 20000) {
        Ok(Some(hit)) => {
            let names = ["rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"];
            println!("HIT on tid {} rip=0x{:x} (rva 0x{:x}) dr6=0x{:x}", hit.tid, hit.rip, hit.rip.wrapping_sub(base as u64), hit.dr6);
            for (n, v) in names.iter().zip(hit.regs.iter()) {
                let into = if (*v as usize) >= g.base.saturating_sub(0x4000) && (*v as usize) <= g.base + g.count * grid::CELL {
                    format!("  <= into grid (+0x{:x})", (*v as usize).wrapping_sub(g.base))
                } else {
                    String::new()
                };
                println!("    {n}=0x{v:x}{into}");
            }
            // Dump the writer code and the stack for the caller chain.
            let _ = std::fs::create_dir_all("dumps");
            let _ = std::fs::write("dumps/bridge_writer.bin", p.read(hit.rip.saturating_sub(0x60) as usize, 0x100));
            let _ = std::fs::write("dumps/bridge_stack.bin", p.read(hit.regs[4] as usize, 0x200));
            println!("wrote dumps/bridge_writer.bin and dumps/bridge_stack.bin");
        }
        Ok(None) => println!("no cell write caught in 20s (weather static? try while flying through changing weather)"),
        Err(e) => eprintln!("watch failed: {e}"),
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
