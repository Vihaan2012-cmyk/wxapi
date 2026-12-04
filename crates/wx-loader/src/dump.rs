//! Dump a running module's decrypted image from memory and fix up its PE
//! headers so Ghidra/IDA can load it (Store exes are encrypted on disk).

use std::ffi::c_void;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, FALSE};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
};

use crate::proc;

pub fn dump(pid: u32, exe: &str, out: &Path) -> Result<String, String> {
    let (base, size) = proc::module_of(pid, exe)
        .ok_or_else(|| format!("module {exe} not found in pid {pid}"))?;

    let handle = unsafe { OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, FALSE, pid) };
    if handle.is_null() {
        return Err(format!("OpenProcess failed: {}", std::io::Error::last_os_error()));
    }

    let mut buf = vec![0u8; size];
    let chunk = 64 * 1024;
    let mut ok_bytes = 0usize;
    let mut pos = 0usize;
    while pos < size {
        let want = chunk.min(size - pos);
        let mut read = 0usize;
        let ok = unsafe {
            ReadProcessMemory(
                handle,
                (base + pos) as *const c_void,
                buf.as_mut_ptr().add(pos) as *mut c_void,
                want,
                &mut read,
            )
        };
        if ok != 0 {
            ok_bytes += read;
        }
        pos += want;
    }
    unsafe { CloseHandle(handle) };

    fixup_pe(&mut buf)?;
    if let Some(dir) = out.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(out, &buf).map_err(|e| format!("write {}: {e}", out.display()))?;
    Ok(format!(
        "dumped {exe}: base=0x{base:x} size={size} read={ok_bytes} -> {}",
        out.display()
    ))
}

/// Rewrite each section's raw pointer/size to its virtual address/size so the
/// on-disk file mirrors the in-memory layout.
fn fixup_pe(buf: &mut [u8]) -> Result<(), String> {
    let rd32 = |b: &[u8], o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    let rd16 = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]);

    if buf.len() < 0x40 || &buf[0..2] != b"MZ" {
        return Err("not an MZ image".into());
    }
    let e_lfanew = rd32(buf, 0x3C) as usize;
    if e_lfanew + 0x18 > buf.len() || &buf[e_lfanew..e_lfanew + 4] != b"PE\0\0" {
        return Err("bad PE signature".into());
    }
    let file_hdr = e_lfanew + 4;
    let num_sections = rd16(buf, file_hdr + 2) as usize;
    let opt_size = rd16(buf, file_hdr + 16) as usize;
    let opt = file_hdr + 20;
    let sect = opt + opt_size;

    for i in 0..num_sections {
        let s = sect + i * 40;
        if s + 40 > buf.len() {
            break;
        }
        let vsize = rd32(buf, s + 0x08);
        let vaddr = rd32(buf, s + 0x0C);
        buf[s + 0x10..s + 0x14].copy_from_slice(&vsize.to_le_bytes()); // SizeOfRawData
        buf[s + 0x14..s + 0x18].copy_from_slice(&vaddr.to_le_bytes()); // PointerToRawData
    }
    Ok(())
}
