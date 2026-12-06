//! External process memory access: the bridge never runs code inside the sim,
//! it only reads/writes the sim's memory from outside via the Win32 API.

use std::ffi::c_void;

use windows_sys::Win32::Foundation::{CloseHandle, FALSE, HANDLE};
use windows_sys::Win32::System::Diagnostics::Debug::{ReadProcessMemory, WriteProcessMemory};
use windows_sys::Win32::System::Memory::{
    VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_PRIVATE, PAGE_READWRITE,
    PAGE_WRITECOPY,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_READ,
    PROCESS_VM_WRITE,
};

pub struct Proc {
    pub pid: u32,
    handle: HANDLE,
}

impl Proc {
    pub fn open(pid: u32) -> Result<Proc, String> {
        unsafe {
            let handle = OpenProcess(
                PROCESS_VM_READ | PROCESS_VM_WRITE | PROCESS_VM_OPERATION | PROCESS_QUERY_INFORMATION,
                FALSE,
                pid,
            );
            if handle.is_null() {
                return Err(format!("OpenProcess({pid}): {}", last_error()));
            }
            Ok(Proc { pid, handle })
        }
    }

    /// Read `len` bytes at `addr`; returns what was readable (may be short).
    pub fn read(&self, addr: usize, len: usize) -> Vec<u8> {
        let mut buf = vec![0u8; len];
        let mut done = 0usize;
        let chunk = 1 << 20;
        unsafe {
            while done < len {
                let want = chunk.min(len - done);
                let mut got = 0usize;
                let ok = ReadProcessMemory(
                    self.handle,
                    (addr + done) as *const c_void,
                    buf[done..].as_mut_ptr() as *mut c_void,
                    want,
                    &mut got,
                );
                if ok == 0 || got == 0 {
                    buf.truncate(done);
                    break;
                }
                done += got;
            }
        }
        buf
    }

    pub fn read_f32(&self, addr: usize) -> Option<f32> {
        let b = self.read(addr, 4);
        (b.len() == 4).then(|| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn read_u64(&self, addr: usize) -> Option<u64> {
        let b = self.read(addr, 8);
        (b.len() == 8).then(|| u64::from_le_bytes(b.try_into().unwrap()))
    }

    pub fn write(&self, addr: usize, bytes: &[u8]) -> Result<(), String> {
        unsafe {
            let mut done = 0usize;
            let ok = WriteProcessMemory(
                self.handle,
                addr as *const c_void,
                bytes.as_ptr() as *const c_void,
                bytes.len(),
                &mut done,
            );
            if ok == 0 || done != bytes.len() {
                return Err(format!("WriteProcessMemory @0x{addr:x}: {}", last_error()));
            }
        }
        Ok(())
    }

    /// Committed, writable, private regions (where heap weather data lives).
    pub fn committed_regions(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut addr: usize = 0;
        unsafe {
            loop {
                let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
                let n = VirtualQueryEx(
                    self.handle,
                    addr as *const c_void,
                    &mut mbi,
                    std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
                );
                if n == 0 {
                    break;
                }
                let base = mbi.BaseAddress as usize;
                let size = mbi.RegionSize;
                if mbi.State == MEM_COMMIT
                    && mbi.Type == MEM_PRIVATE
                    && (mbi.Protect == PAGE_READWRITE || mbi.Protect == PAGE_WRITECOPY)
                {
                    out.push((base, size));
                }
                let next = base.wrapping_add(size);
                if next <= addr {
                    break;
                }
                addr = next;
            }
        }
        out
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        unsafe {
            if !self.handle.is_null() {
                CloseHandle(self.handle);
            }
        }
    }
}

fn last_error() -> String {
    std::io::Error::last_os_error().to_string()
}
