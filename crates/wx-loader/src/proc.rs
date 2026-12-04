//! Process enumeration helpers (Toolhelp snapshot).

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};

#[derive(Clone, Debug)]
pub struct ProcInfo {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
}

/// Snapshot every process currently running.
pub fn list() -> Vec<ProcInfo> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                out.push(ProcInfo {
                    pid: entry.th32ProcessID,
                    parent_pid: entry.th32ParentProcessID,
                    name: wide_to_string(&entry.szExeFile),
                });
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    out
}

/// PIDs of every process whose exe name equals `name` (case-insensitive).
pub fn find_by_name(name: &str) -> Vec<u32> {
    list()
        .into_iter()
        .filter(|p| p.name.eq_ignore_ascii_case(name))
        .map(|p| p.pid)
        .collect()
}

/// Parent PID of `pid`, if the process is in the snapshot.
pub fn parent_of(pid: u32) -> Option<u32> {
    list().into_iter().find(|p| p.pid == pid).map(|p| p.parent_pid)
}

/// Exe name of `pid`, if found.
pub fn name_of(pid: u32) -> Option<String> {
    list().into_iter().find(|p| p.pid == pid).map(|p| p.name)
}

fn wide_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Base and in-memory size of a named module in `pid`.
pub fn module_of(pid: u32, name: &str) -> Option<(usize, usize)> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        Module32FirstW, Module32NextW, MODULEENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
    };
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid);
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut e: MODULEENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
        let mut found = None;
        if Module32FirstW(snap, &mut e) != 0 {
            loop {
                if wide_to_string(&e.szModule).eq_ignore_ascii_case(name) {
                    found = Some((e.modBaseAddr as usize, e.modBaseSize as usize));
                    break;
                }
                if Module32NextW(snap, &mut e) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        found
    }
}
