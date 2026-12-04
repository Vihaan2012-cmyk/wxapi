//! Classic LoadLibrary injection via CreateRemoteThread.

use std::ffi::c_void;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, FALSE};
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};
use windows_sys::Win32::System::Threading::{
    CreateRemoteThread, GetExitCodeThread, OpenProcess, WaitForSingleObject, INFINITE,
    PROCESS_CREATE_THREAD, PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_READ,
    PROCESS_VM_WRITE,
};

pub fn inject(pid: u32, dll: &Path) -> Result<u32, String> {
    if !dll.exists() {
        return Err(format!("stub not found: {}", dll.display()));
    }
    let dll_w = wide(dll);
    let bytes = dll_w.len() * std::mem::size_of::<u16>();

    unsafe {
        let proc = OpenProcess(
            PROCESS_CREATE_THREAD
                | PROCESS_QUERY_INFORMATION
                | PROCESS_VM_OPERATION
                | PROCESS_VM_WRITE
                | PROCESS_VM_READ,
            FALSE,
            pid,
        );
        if proc.is_null() {
            return Err(format!("OpenProcess({pid}) failed: {}", last_error()));
        }
        let guard = Handle(proc);

        let remote = VirtualAllocEx(
            proc,
            std::ptr::null(),
            bytes,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        );
        if remote.is_null() {
            return Err(format!("VirtualAllocEx failed: {}", last_error()));
        }

        let mut written = 0usize;
        if WriteProcessMemory(
            proc,
            remote,
            dll_w.as_ptr() as *const c_void,
            bytes,
            &mut written,
        ) == 0
        {
            VirtualFreeEx(proc, remote, 0, MEM_RELEASE);
            return Err(format!("WriteProcessMemory failed: {}", last_error()));
        }

        let k32 = GetModuleHandleW(wide_str("kernel32.dll").as_ptr());
        let load = GetProcAddress(k32, b"LoadLibraryW\0".as_ptr());
        let start: windows_sys::Win32::System::Threading::LPTHREAD_START_ROUTINE =
            std::mem::transmute(load);

        let thread = CreateRemoteThread(
            proc,
            std::ptr::null(),
            0,
            start,
            remote,
            0,
            std::ptr::null_mut(),
        );
        if thread.is_null() {
            VirtualFreeEx(proc, remote, 0, MEM_RELEASE);
            return Err(format!("CreateRemoteThread failed: {}", last_error()));
        }
        let _tguard = Handle(thread);

        WaitForSingleObject(thread, INFINITE);
        let mut code = 0u32;
        GetExitCodeThread(thread, &mut code);
        VirtualFreeEx(proc, remote, 0, MEM_RELEASE);
        drop(guard);

        // code is the low 32 bits of the returned HMODULE; 0 means LoadLibrary failed.
        if code == 0 {
            return Err("LoadLibraryW returned null inside the target".into());
        }
        Ok(code)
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

fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

fn wide_str(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_error() -> String {
    std::io::Error::last_os_error().to_string()
}
