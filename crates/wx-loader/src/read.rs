//! Read a span of a target process's memory to a file (external RE capture).

use std::ffi::c_void;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, FALSE};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ};

pub fn read_to_file(pid: u32, addr: usize, len: usize, out: &Path) -> Result<String, String> {
    unsafe {
        let proc = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, FALSE, pid);
        if proc.is_null() {
            return Err(format!("OpenProcess({pid}) failed: {}", last_error()));
        }
        let _guard = Handle(proc);

        let mut buf = vec![0u8; len];
        let mut done = 0usize;
        let chunk = 64 * 1024;
        while done < len {
            let want = chunk.min(len - done);
            let mut got = 0usize;
            let ok = ReadProcessMemory(
                proc,
                (addr + done) as *const c_void,
                buf[done..].as_mut_ptr() as *mut c_void,
                want,
                &mut got,
            );
            if ok == 0 || got == 0 {
                // Stop at the first unreadable page; keep what we have.
                buf.truncate(done);
                break;
            }
            done += got;
        }
        if buf.is_empty() {
            return Err(format!("no bytes readable at 0x{addr:x}: {}", last_error()));
        }
        if let Some(dir) = out.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(out, &buf).map_err(|e| format!("write {}: {e}", out.display()))?;
        Ok(format!("read {} bytes from 0x{addr:x} -> {}", buf.len(), out.display()))
    }
}

struct Handle(windows_sys::Win32::Foundation::HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() {
                CloseHandle(self.0);
            }
        }
    }
}

fn last_error() -> String {
    std::io::Error::last_os_error().to_string()
}
