//! Loaded-module table, so hit addresses can be reported as module+RVA.

use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W,
    TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;

pub struct Module {
    pub name: String,
    pub base: usize,
    pub size: usize,
}

pub fn list() -> Vec<Module> {
    let mut out = Vec::new();
    unsafe {
        let pid = GetCurrentProcessId();
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
        if snap as isize == -1 {
            return out;
        }
        let mut e: MODULEENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
        if Module32FirstW(snap, &mut e) != 0 {
            loop {
                out.push(Module {
                    name: wide_to_string(&e.szModule),
                    base: e.modBaseAddr as usize,
                    size: e.modBaseSize as usize,
                });
                if Module32NextW(snap, &mut e) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    out
}

/// [base, base+size) of the main sim executable (for "is this a module/vtable
/// pointer?" checks). Falls back to the first module.
pub fn main_module_range() -> (usize, usize) {
    let mods = list();
    for m in &mods {
        if m.name.to_lowercase().starts_with("flightsimulator") {
            return (m.base, m.base + m.size);
        }
    }
    mods.first().map(|m| (m.base, m.base + m.size)).unwrap_or((0, 0))
}

/// "module.dll+0xRVA" if the address is inside a module, else "heap".
pub fn describe(modules: &[Module], addr: usize) -> String {
    for m in modules {
        if addr >= m.base && addr < m.base + m.size {
            return format!("{}+0x{:x}", m.name, addr - m.base);
        }
    }
    "heap".to_string()
}

fn wide_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}
