//! Non-disruptive capture via a vectored exception handler + hardware
//! watchpoints. We set DATA (write) breakpoints on weather memory and catch the
//! engine's own write, recording the writing instruction, all GP registers and a
//! slice of the stack — enough to identify the per-frame writer and the live
//! grid object. Observe-only: no code patching, no aircraft movement.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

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
const CONTINUE_EXECUTION: i32 = -1;
const CONTINUE_SEARCH: i32 = 0;
const RESUME_FLAG: u32 = 0x1_0000;

// Dr7: all four slots as 4-byte WRITE watchpoints (RW=01, LEN=11), local-enabled.
const DR7_DATA_W4: u64 = 0xDDDD_0055;

static WP: [AtomicU64; 4] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
static DONE: AtomicBool = AtomicBool::new(false);
static HITS: AtomicUsize = AtomicUsize::new(0);

// Captured state: rip, dr6, then 16 GP regs, then 0x80 bytes of stack as u64[16].
static CAP_RIP: AtomicU64 = AtomicU64::new(0);
static CAP_DR6: AtomicU64 = AtomicU64::new(0);
static CAP_REGS: [AtomicU64; 16] = [
    AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0),
    AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0),
    AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0),
    AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0),
];

unsafe extern "system" fn handler(p: *mut EXCEPTION_POINTERS) -> i32 {
    let rec = (*p).ExceptionRecord;
    if ((*rec).ExceptionCode as u32) != (EXCEPTION_SINGLE_STEP as u32) {
        return CONTINUE_SEARCH;
    }
    let ctx = &mut *(*p).ContextRecord;
    if DONE.load(Ordering::Relaxed) {
        ctx.Dr7 = 0;
        ctx.EFlags |= RESUME_FLAG;
        return CONTINUE_EXECUTION;
    }
    CAP_RIP.store(ctx.Rip, Ordering::Relaxed);
    CAP_DR6.store(ctx.Dr6, Ordering::Relaxed);
    let regs = [
        ctx.Rax, ctx.Rcx, ctx.Rdx, ctx.Rbx, ctx.Rsp, ctx.Rbp, ctx.Rsi, ctx.Rdi,
        ctx.R8, ctx.R9, ctx.R10, ctx.R11, ctx.R12, ctx.R13, ctx.R14, ctx.R15,
    ];
    for (i, v) in regs.iter().enumerate() {
        CAP_REGS[i].store(*v, Ordering::Relaxed);
    }
    HITS.fetch_add(1, Ordering::Relaxed);
    DONE.store(true, Ordering::Relaxed);
    // Disarm on this thread and step past without re-triggering.
    ctx.Dr7 = 0;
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

fn arm_all(addrs: [usize; 4], on: bool) {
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
                    ctx.Dr3 = addrs[3] as u64;
                    ctx.Dr7 = DR7_DATA_W4;
                } else {
                    ctx.Dr0 = 0;
                    ctx.Dr1 = 0;
                    ctx.Dr2 = 0;
                    ctx.Dr3 = 0;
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

pub struct DataHit {
    pub hits: usize,
    pub rip: u64,
    pub dr6: u64,
    /// rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi, r8..r15
    pub regs: [u64; 16],
}

/// Watch up to four 4-byte addresses for writes; return the first write caught.
pub fn watch_writes(addrs: [usize; 4], timeout_ms: u64) -> DataHit {
    for (i, a) in addrs.iter().enumerate() {
        WP[i].store(*a as u64, Ordering::Relaxed);
    }
    DONE.store(false, Ordering::Relaxed);

    unsafe {
        let veh = AddVectoredExceptionHandler(1, Some(handler));
        arm_all(addrs, true);

        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        while std::time::Instant::now() < deadline {
            if DONE.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }

        arm_all(addrs, false);
        if !veh.is_null() {
            RemoveVectoredExceptionHandler(veh);
        }
    }

    let mut regs = [0u64; 16];
    for (i, r) in regs.iter_mut().enumerate() {
        *r = CAP_REGS[i].load(Ordering::Relaxed);
    }
    DataHit {
        hits: HITS.load(Ordering::Relaxed),
        rip: CAP_RIP.load(Ordering::Relaxed),
        dr6: CAP_DR6.load(Ordering::Relaxed),
        regs,
    }
}
