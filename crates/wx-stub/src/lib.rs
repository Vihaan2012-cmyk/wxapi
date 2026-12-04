//! wxapi M0 stub: proves we can run code inside the sim process.
//!
//! On DLL_PROCESS_ATTACH it spawns a thread that records the host process,
//! this module's path, the PID and the resolved LOCALAPPDATA to a log file.
//! The set of log paths that succeed tells us where an injected DLL may write
//! from inside a packaged (MS Store) sim.
#![cfg(windows)]

use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows_sys::Win32::System::Threading::GetCurrentProcessId;

static SELF_MODULE: AtomicUsize = AtomicUsize::new(0);

#[no_mangle]
#[allow(non_snake_case)]
pub extern "system" fn DllMain(hinst: HMODULE, reason: u32, _reserved: *mut c_void) -> i32 {
    const DLL_PROCESS_ATTACH: u32 = 1;
    if reason == DLL_PROCESS_ATTACH {
        SELF_MODULE.store(hinst as usize, Ordering::SeqCst);
        std::thread::spawn(|| {
            let _ = std::panic::catch_unwind(|| {
                let _ = run();
            });
        });
    }
    1
}

fn run() -> std::io::Result<()> {
    let host = module_path(std::ptr::null_mut());
    let stub = module_path(SELF_MODULE.load(Ordering::SeqCst) as HMODULE);
    let pid = unsafe { GetCurrentProcessId() };
    let localappdata = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| "<unset>".into());
    let temp = std::env::var("TEMP").unwrap_or_else(|_| "<unset>".into());
    let cwd = std::env::current_dir()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "<err>".into());

    let candidates = log_candidates(&localappdata, &stub);
    let mut writable = Vec::new();
    let mut tried = Vec::new();

    let line = format!(
        "[{ts}] stub attached | pid={pid} | host={host} | stub={stub} | LOCALAPPDATA={localappdata} | TEMP={temp} | cwd={cwd}\n",
        ts = timestamp(),
    );

    for cand in &candidates {
        match append_line(cand, &line) {
            Ok(()) => writable.push(cand.display().to_string()),
            Err(e) => tried.push(format!("{} ({e})", cand.display())),
        }
    }

    // Record, into whatever succeeded, which paths were writable.
    let summary = format!(
        "[{ts}] writable_log_paths={writable:?} | failed={tried:?}\n",
        ts = timestamp(),
    );
    for cand in &candidates {
        if writable.iter().any(|w| Path::new(w) == cand.as_path()) {
            let _ = append_line(cand, &summary);
        }
    }

    Ok(())
}

/// Candidate log locations, in order of preference.
fn log_candidates(localappdata: &str, stub: &str) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if localappdata != "<unset>" {
        v.push(Path::new(localappdata).join("wxapi").join("logs").join("stub.log"));
    }
    // Next to the injected DLL.
    if let Some(dir) = Path::new(stub).parent() {
        v.push(dir.join("wxapi-stub.log"));
    }
    // Temp as a last resort.
    if let Ok(temp) = std::env::var("TEMP") {
        v.push(Path::new(&temp).join("wxapi-stub.log"));
    }
    v
}

fn append_line(path: &Path, line: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut f = fs::OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(line.as_bytes())?;
    f.flush()
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Resolve a module's full path. Pass null for the host process .exe.
fn module_path(module: HMODULE) -> String {
    let mut buf = [0u16; 1024];
    let len = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 {
        return "<unknown>".into();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}
