//! External debug-API capture: attach as a debugger, set hardware WRITE
//! watchpoints on sim threads from outside, and catch the engine's own write.
//! The OS delivers the breakpoint; our code never executes on a sim thread, so
//! this can't corrupt the sim the way an in-process handler can. We also set
//! kill-on-exit off, so if the bridge dies the sim keeps running.

use windows_sys::Win32::Foundation::{CloseHandle, FALSE};
use windows_sys::Win32::System::Diagnostics::Debug::{
    ContinueDebugEvent, DebugActiveProcess, DebugActiveProcessStop, DebugSetProcessKillOnExit,
    GetThreadContext, SetThreadContext, WaitForDebugEvent, CONTEXT, DEBUG_EVENT,
};
use windows_sys::Win32::System::Threading::{
    OpenThread, THREAD_GET_CONTEXT, THREAD_SET_CONTEXT,
};

const CONTEXT_AMD64: u32 = 0x0010_0000;
const CTX_FLAGS: u32 = CONTEXT_AMD64 | 0x1 | 0x2 | 0x10; // CONTROL | INTEGER | DEBUG
const DR7_DATA_W4: u64 = 0xDDDD_0055; // 4x 4-byte write watchpoints

const CREATE_PROCESS_DEBUG_EVENT: u32 = 3;
const CREATE_THREAD_DEBUG_EVENT: u32 = 2;
const EXCEPTION_DEBUG_EVENT: u32 = 1;
const EXIT_PROCESS_DEBUG_EVENT: u32 = 5;
const DBG_CONTINUE: i32 = 0x0001_0002;
const DBG_EXCEPTION_NOT_HANDLED: i32 = 0x8001_0001u32 as i32;

pub struct Hit {
    pub rip: u64,
    pub dr6: u64,
    pub tid: u32,
    /// rax, rcx, rdx, rbx, rsp, rbp, rsi, rdi, r8..r15
    pub regs: [u64; 16],
}

fn set_dr(tid: u32, addrs: [usize; 4], on: bool) {
    unsafe {
        let h = OpenThread(THREAD_GET_CONTEXT | THREAD_SET_CONTEXT, FALSE, tid);
        if h.is_null() {
            return;
        }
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
        CloseHandle(h);
    }
}

fn read_regs(tid: u32) -> Option<(u64, u64, [u64; 16])> {
    unsafe {
        let h = OpenThread(THREAD_GET_CONTEXT, FALSE, tid);
        if h.is_null() {
            return None;
        }
        let mut ctx: CONTEXT = std::mem::zeroed();
        ctx.ContextFlags = CTX_FLAGS;
        let ok = GetThreadContext(h, &mut ctx) != 0;
        CloseHandle(h);
        if !ok {
            return None;
        }
        let regs = [
            ctx.Rax, ctx.Rcx, ctx.Rdx, ctx.Rbx, ctx.Rsp, ctx.Rbp, ctx.Rsi, ctx.Rdi,
            ctx.R8, ctx.R9, ctx.R10, ctx.R11, ctx.R12, ctx.R13, ctx.R14, ctx.R15,
        ];
        Some((ctx.Rip, ctx.Dr6, regs))
    }
}

/// Attach to `pid`, arm 4-byte write watchpoints on `addrs`, and return the
/// first write the engine makes to any of them.
pub fn watch_writes(pid: u32, addrs: [usize; 4], timeout_ms: u64) -> Result<Option<Hit>, String> {
    unsafe {
        if DebugActiveProcess(pid) == 0 {
            return Err(format!("DebugActiveProcess({pid}): {}", last_error()));
        }
        DebugSetProcessKillOnExit(FALSE);

        let mut armed: Vec<u32> = Vec::new();
        let mut hit: Option<Hit> = None;
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);

        loop {
            if std::time::Instant::now() >= deadline || hit.is_some() {
                break;
            }
            let mut ev: DEBUG_EVENT = std::mem::zeroed();
            if WaitForDebugEvent(&mut ev, 100) == 0 {
                continue; // timed out waiting; loop checks the overall deadline
            }
            let tid = ev.dwThreadId;
            let mut status: i32 = DBG_CONTINUE;
            match ev.dwDebugEventCode {
                CREATE_PROCESS_DEBUG_EVENT | CREATE_THREAD_DEBUG_EVENT => {
                    set_dr(tid, addrs, true);
                    armed.push(tid);
                }
                EXCEPTION_DEBUG_EVENT => {
                    if let Some((rip, dr6, regs)) = read_regs(tid) {
                        if dr6 & 0xF != 0 {
                            // One of our watchpoints fired.
                            set_dr(tid, addrs, false);
                            hit = Some(Hit { rip, dr6, tid, regs });
                        } else {
                            // The sim's own exception: let the sim handle it.
                            status = DBG_EXCEPTION_NOT_HANDLED;
                        }
                    } else {
                        status = DBG_EXCEPTION_NOT_HANDLED;
                    }
                }
                EXIT_PROCESS_DEBUG_EVENT => {
                    ContinueDebugEvent(ev.dwProcessId, tid, DBG_CONTINUE);
                    break;
                }
                _ => {}
            }
            ContinueDebugEvent(ev.dwProcessId, tid, status);
        }

        for tid in armed {
            set_dr(tid, addrs, false);
        }
        DebugActiveProcessStop(pid);
        Ok(hit)
    }
}

fn last_error() -> String {
    std::io::Error::last_os_error().to_string()
}
