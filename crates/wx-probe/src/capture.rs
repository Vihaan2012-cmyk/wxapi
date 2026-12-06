//! Non-disruptive register capture at the weather sampler, via a vectored
//! exception handler + hardware (DR) breakpoints. We do NOT patch code; we set
//! execution breakpoints and catch the game's own calls to learn the live
//! manager instances and the grid interpolation method address, then remove the
//! breakpoints. Observe-only.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use windows_sys::Win32::Foundation::{CloseHandle, EXCEPTION_SINGLE_STEP};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, GetThreadContext, RemoveVectoredExceptionHandler,
    SetThreadContext, CONTEXT, EXCEPTION_POINTERS,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread,
    THREAD_GET_CONTEXT, THREAD_SET_CONTEXT, THREAD_SUSPEND_RESUME,
};

const CONTEXT_AMD64: u32 = 0x0010_0000;
const CTX_FLAGS: u32 = CONTEXT_AMD64 | 0x1 | 0x2 | 0x10; // CONTROL | INTEGER | DEBUG
const CONTINUE_EXECUTION: i32 = -1; // EXCEPTION_CONTINUE_EXECUTION
const CONTINUE_SEARCH: i32 = 0; // EXCEPTION_CONTINUE_SEARCH
const RESUME_FLAG: u32 = 0x1_0000; // EFlags RF

// Breakpoint addresses (absolute) and captured registers.
static BP_ENTRY: AtomicUsize = AtomicUsize::new(0);
static BP_CALL1: AtomicUsize = AtomicUsize::new(0);
static BP_CALL2: AtomicUsize = AtomicUsize::new(0);

static CAP_SYS: AtomicU64 = AtomicU64::new(0); // rcx at entry (weatherSystem)
static CAP_OBJ: AtomicU64 = AtomicU64::new(0); // rdx at entry (weatherObject)
static CAP_R8: AtomicU64 = AtomicU64::new(0);
static CAP_R9: AtomicU64 = AtomicU64::new(0);
static CAP_GRIDOBJ: AtomicU64 = AtomicU64::new(0); // rcx at the call (grid object)
static CAP_METHOD: AtomicU64 = AtomicU64::new(0); // rax at the call (interp method)
static CAP_RDX: AtomicU64 = AtomicU64::new(0); // rdx at the call (packed input)
static CAP_R8C: AtomicU64 = AtomicU64::new(0); // r8 at the call (output buffer)
static HITS: AtomicUsize = AtomicUsize::new(0);

unsafe extern "system" fn handler(p: *mut EXCEPTION_POINTERS) -> i32 {
    let rec = (*p).ExceptionRecord;
    if ((*rec).ExceptionCode as u32) != (EXCEPTION_SINGLE_STEP as u32) {
        return CONTINUE_SEARCH;
    }
    let ctx = &mut *(*p).ContextRecord;
    let rip = ctx.Rip as usize;
    let entry = BP_ENTRY.load(Ordering::Relaxed);
    let c1 = BP_CALL1.load(Ordering::Relaxed);
    let c2 = BP_CALL2.load(Ordering::Relaxed);
    if rip == entry {
        CAP_SYS.store(ctx.Rcx, Ordering::Relaxed);
        CAP_OBJ.store(ctx.Rdx, Ordering::Relaxed);
        CAP_R8.store(ctx.R8, Ordering::Relaxed);
        CAP_R9.store(ctx.R9, Ordering::Relaxed);
        HITS.fetch_add(1, Ordering::Relaxed);
    } else if rip == c1 || rip == c2 {
        CAP_GRIDOBJ.store(ctx.Rcx, Ordering::Relaxed);
        CAP_METHOD.store(ctx.Rax, Ordering::Relaxed);
        CAP_RDX.store(ctx.Rdx, Ordering::Relaxed);
        CAP_R8C.store(ctx.R8, Ordering::Relaxed);
        HITS.fetch_add(1, Ordering::Relaxed);
    } else {
        return CONTINUE_SEARCH;
    }
    // Step over this breakpoint without re-triggering, and keep the DRs armed
    // for the other breakpoints by leaving Dr7 in place + setting the resume flag.
    ctx.EFlags |= RESUME_FLAG;
    CONTINUE_EXECUTION
}

fn other_threads() -> Vec<u32> {
    let mut out = Vec::new();
    unsafe {
        let pid = GetCurrentProcessId();
        let me = GetCurrentThreadId();
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snap as isize == -1 {
            return out;
        }
        let mut e: THREADENTRY32 = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        if Thread32First(snap, &mut e) != 0 {
            loop {
                if e.th32OwnerProcessID == pid && e.th32ThreadID != me {
                    out.push(e.th32ThreadID);
                }
                if Thread32Next(snap, &mut e) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    out
}

/// Set or clear execution breakpoints (Dr0..2) on every other thread.
fn arm_all(addrs: [usize; 3], on: bool) {
    unsafe {
        for tid in other_threads() {
            let h = OpenThread(
                THREAD_GET_CONTEXT | THREAD_SET_CONTEXT | THREAD_SUSPEND_RESUME,
                0,
                tid,
            );
            if h.is_null() {
                continue;
            }
            SuspendThread(h);
            let mut ctx: CONTEXT = std::mem::zeroed();
            ctx.ContextFlags = CTX_FLAGS;
            if GetThreadContext(h, &mut ctx) != 0 {
                if on {
                    ctx.Dr0 = addrs[0] as u64;
                    ctx.Dr1 = addrs[1] as u64;
                    ctx.Dr2 = addrs[2] as u64;
                    // Enable L0,L1,L2 (bits 0,2,4); condition/len fields 0 = execute.
                    ctx.Dr7 = 0b0001_0101;
                } else {
                    ctx.Dr0 = 0;
                    ctx.Dr1 = 0;
                    ctx.Dr2 = 0;
                    ctx.Dr7 = 0;
                }
                ctx.ContextFlags = CTX_FLAGS;
                SetThreadContext(h, &ctx);
            }
            ResumeThread(h);
            CloseHandle(h);
        }
    }
}

pub struct Capture {
    pub weather_system: u64,
    pub weather_object: u64,
    pub entry_r8: u64,
    pub entry_r9: u64,
    pub grid_object: u64,
    pub method: u64,
    pub call_rdx: u64,
    pub call_r8: u64,
    pub hits: usize,
}

/// Arm breakpoints at the sampler entry and both grid-method call sites, wait
/// for the game to call it, capture, then disarm. `base` is the main module base.
pub fn run(base: usize, timeout_ms: u64) -> Capture {
    let entry = base + 0x144c093;
    let call1 = base + 0x144c247;
    let call2 = base + 0x144c2d5;
    BP_ENTRY.store(entry, Ordering::Relaxed);
    BP_CALL1.store(call1, Ordering::Relaxed);
    BP_CALL2.store(call2, Ordering::Relaxed);

    unsafe {
        let veh = AddVectoredExceptionHandler(1, Some(handler));
        arm_all([entry, call1, call2], true);

        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        while std::time::Instant::now() < deadline {
            if CAP_SYS.load(Ordering::Relaxed) != 0 && CAP_METHOD.load(Ordering::Relaxed) != 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }

        arm_all([entry, call1, call2], false);
        if !veh.is_null() {
            RemoveVectoredExceptionHandler(veh);
        }
    }

    Capture {
        weather_system: CAP_SYS.load(Ordering::Relaxed),
        weather_object: CAP_OBJ.load(Ordering::Relaxed),
        entry_r8: CAP_R8.load(Ordering::Relaxed),
        entry_r9: CAP_R9.load(Ordering::Relaxed),
        grid_object: CAP_GRIDOBJ.load(Ordering::Relaxed),
        method: CAP_METHOD.load(Ordering::Relaxed),
        call_rdx: CAP_RDX.load(Ordering::Relaxed),
        call_r8: CAP_R8C.load(Ordering::Relaxed),
        hits: HITS.load(Ordering::Relaxed),
    }
}
