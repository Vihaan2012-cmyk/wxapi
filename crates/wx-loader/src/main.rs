#![cfg(windows)]

mod dump;
mod exexml;
mod inject;
mod proc;
mod read;

use std::path::{Path, PathBuf};

const SIM_EXES: &[&str] = &["FlightSimulator.exe", "FlightSimulator2024.exe"];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => auto(),
        Some("install") => cmd_install(),
        Some("uninstall") => cmd_uninstall(),
        Some("status") => cmd_status(),
        Some("list") => cmd_list(),
        Some("inject") => cmd_inject(&args[1..]),
        Some("map") => cmd_map(&args[1..]),
        Some("read") => cmd_read(&args[1..]),
        Some("dump") => cmd_dump(&args[1..]),
        Some(other) => {
            eprintln!("unknown command: {other}");
            print_usage();
            std::process::exit(2);
        }
    }
}

fn print_usage() {
    eprintln!(
        "wx-loader\n\
         (no args)            auto: inject into parent sim (used by exe.xml)\n\
         install              add the wxapi entry to both sims' exe.xml\n\
         uninstall            remove the wxapi entry from both sims' exe.xml\n\
         status               show exe.xml paths and whether wxapi is installed\n\
         list                 list running sim processes\n\
         inject --pid N       inject the stub into PID N\n\
         inject --name X.exe  inject the stub into every process named X.exe\n\
         map                  inject the discovery probe into the running sim\n\
         read --addr H --len N [--out P]  copy a memory span from the running sim\n\
         dump [--out PATH]    dump the running sim's decrypted exe for static RE"
    );
}

fn cmd_dump(args: &[String]) {
    let Some((pid, name)) = find_sim() else {
        eprintln!("no sim process running");
        std::process::exit(1);
    };
    let out = match args {
        [flag, path] if flag == "--out" => PathBuf::from(path),
        [] => std::env::current_dir()
            .unwrap_or_default()
            .join("dumps")
            .join(format!("{name}.dmp")),
        _ => {
            print_usage();
            std::process::exit(2);
        }
    };
    match dump::dump(pid, &name, &out) {
        Ok(msg) => println!("{msg}"),
        Err(e) => {
            eprintln!("dump failed: {e}");
            std::process::exit(1);
        }
    }
}

fn cmd_read(args: &[String]) {
    let Some((pid, name)) = find_sim() else {
        eprintln!("no sim process running");
        std::process::exit(1);
    };
    let mut addr: Option<usize> = None;
    let mut rva: Option<usize> = None;
    let mut len: Option<usize> = None;
    let mut out: Option<PathBuf> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--addr" => {
                addr = it.next().and_then(|s| parse_usize(s));
            }
            "--rva" => {
                rva = it.next().and_then(|s| parse_usize(s));
            }
            "--len" => {
                len = it.next().and_then(|s| parse_usize(s));
            }
            "--out" => {
                out = it.next().map(PathBuf::from);
            }
            _ => {}
        }
    }
    if let Some(rva) = rva {
        match proc::module_of(pid, &name) {
            Some((base, _)) => {
                println!("{name} base=0x{base:x} rva=0x{rva:x} -> 0x{:x}", base + rva);
                addr = Some(base + rva);
            }
            None => {
                eprintln!("could not find module {name}");
                std::process::exit(1);
            }
        }
    }
    let (Some(addr), Some(len)) = (addr, len) else {
        eprintln!("read needs --addr H --len N (or --rva H --len N)");
        print_usage();
        std::process::exit(2);
    };
    let out = out.unwrap_or_else(|| {
        std::env::current_dir()
            .unwrap_or_default()
            .join("dumps")
            .join(format!("{name}_0x{addr:x}_{len}.bin"))
    });
    match read::read_to_file(pid, addr, len, &out) {
        Ok(msg) => println!("{msg}"),
        Err(e) => {
            eprintln!("read failed: {e}");
            std::process::exit(1);
        }
    }
}

fn parse_usize(s: &str) -> Option<usize> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        usize::from_str_radix(hex, 16).ok()
    } else {
        s.parse::<usize>().ok()
    }
}

fn cmd_map(args: &[String]) {
    let Some((pid, name)) = find_sim() else {
        eprintln!("no sim process running");
        std::process::exit(1);
    };
    let dll = args.first().map(PathBuf::from).unwrap_or_else(probe_path);
    match inject::inject(pid, &dll) {
        Ok(code) => println!("probe injected into {name} ({pid}); module=0x{code:x}"),
        Err(e) => {
            eprintln!("probe injection failed: {e}");
            std::process::exit(1);
        }
    }
}

fn auto() {
    let pid = std::process::id();
    let parent = proc::parent_of(pid);
    let parent_name = parent.and_then(proc::name_of).unwrap_or_default();
    log(&format!(
        "auto start: loader pid={pid} parent={parent:?} parent_name={parent_name}"
    ));

    let parent_is_sim =
        SIM_EXES.iter().any(|e| e.eq_ignore_ascii_case(&parent_name));
    let (target_pid, target_name) = if parent_is_sim {
        (parent.unwrap(), parent_name)
    } else {
        log(&format!("parent {parent_name} is not a sim; scanning for a sim process"));
        match find_sim() {
            Some((pid, name)) => (pid, name),
            None => {
                log("no sim process found; exiting");
                return;
            }
        }
    };
    match inject::inject(target_pid, &probe_path()) {
        Ok(code) => log(&format!("probe injected into {target_name} ({target_pid}); module=0x{code:x}")),
        Err(e) => log(&format!("probe injection into {target_name} ({target_pid}) failed: {e}")),
    }
}

fn find_sim() -> Option<(u32, String)> {
    proc::list()
        .into_iter()
        .find(|p| SIM_EXES.iter().any(|e| e.eq_ignore_ascii_case(&p.name)))
        .map(|p| (p.pid, p.name))
}

fn cmd_install() {
    let exe = loader_exe();
    for sim in exexml::SIMS {
        let Some(path) = exexml::exe_xml_path(sim.package) else {
            println!("{}: LOCALAPPDATA unset", sim.label);
            continue;
        };
        match exexml::install(&path, &exe) {
            Ok(status) => println!("{}: {status} ({})", sim.label, path.display()),
            Err(e) => println!("{}: ERROR {e}", sim.label),
        }
    }
}

fn cmd_uninstall() {
    for sim in exexml::SIMS {
        let Some(path) = exexml::exe_xml_path(sim.package) else {
            continue;
        };
        match exexml::uninstall(&path) {
            Ok(status) => println!("{}: {status}", sim.label),
            Err(e) => println!("{}: ERROR {e}", sim.label),
        }
    }
}

fn cmd_status() {
    println!("loader: {}", loader_exe().display());
    println!("stub:   {}", stub_path().display());
    for sim in exexml::SIMS {
        match exexml::exe_xml_path(sim.package) {
            Some(path) if path.exists() => {
                let installed = std::fs::read_to_string(&path)
                    .map(|t| t.contains("<Name>wxapi</Name>"))
                    .unwrap_or(false);
                println!(
                    "{}: {} [{}]",
                    sim.label,
                    path.display(),
                    if installed { "installed" } else { "not installed" }
                );
            }
            Some(path) => println!("{}: {} [missing]", sim.label, path.display()),
            None => println!("{}: LOCALAPPDATA unset", sim.label),
        }
    }
}

fn cmd_list() {
    let mut found = false;
    for p in proc::list() {
        if SIM_EXES.iter().any(|e| e.eq_ignore_ascii_case(&p.name)) {
            println!("{:>8}  {}", p.pid, p.name);
            found = true;
        }
    }
    if !found {
        println!("no sim processes running");
    }
}

fn cmd_inject(args: &[String]) {
    let pids = match args {
        [flag, pid] if flag == "--pid" => match pid.parse::<u32>() {
            Ok(n) => vec![n],
            Err(_) => {
                eprintln!("invalid pid: {pid}");
                std::process::exit(2);
            }
        },
        [flag, name] if flag == "--name" => {
            let v = proc::find_by_name(name);
            if v.is_empty() {
                eprintln!("no process named {name}");
                std::process::exit(1);
            }
            v
        }
        _ => {
            print_usage();
            std::process::exit(2);
        }
    };
    let stub = stub_path();
    for pid in pids {
        match inject::inject(pid, &stub) {
            Ok(code) => println!("injected into {pid}; module=0x{code:x}"),
            Err(e) => println!("inject {pid} failed: {e}"),
        }
    }
}

fn loader_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("wx-loader.exe"))
}

fn stub_path() -> PathBuf {
    sibling("wx_stub.dll")
}

fn probe_path() -> PathBuf {
    sibling("wx_probe.dll")
}

fn sibling(name: &str) -> PathBuf {
    loader_exe()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default()
        .join(name)
}

fn log(msg: &str) {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!("[{ts}] {msg}\n");
    print!("{line}");
    for path in log_paths() {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            use std::io::Write;
            let _ = f.write_all(line.as_bytes());
        }
    }
}

fn log_paths() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        v.push(Path::new(&local).join("wxapi").join("logs").join("loader.log"));
    }
    v
}
