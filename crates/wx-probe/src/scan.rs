//! In-process memory scanner: find float values and cluster co-located hits.

use std::ffi::c_void;

use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_PRIVATE, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_READONLY, PAGE_READWRITE,
    PAGE_WRITECOPY,
};
use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// One numeric value we are hunting for, tied back to the SimVar that produced it.
#[derive(Clone)]
pub struct Target {
    pub var: usize,
    pub label: String,
    pub value: f64,
}

#[derive(Clone)]
pub struct Hit {
    pub addr: usize,
    pub var: usize,
    pub label: String,
    pub is_f64: bool,
    pub stored: f64,
    pub region_base: usize,
}

pub struct Region {
    pub base: usize,
    pub size: usize,
}

pub fn committed_regions() -> Vec<Region> {
    let mut regions = Vec::new();
    let (min, max) = address_range();
    let mut addr = min;
    unsafe {
        while addr < max {
            let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            let n = VirtualQuery(
                addr as *const c_void,
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            );
            if n == 0 {
                break;
            }
            let region_size = mbi.RegionSize;
            let base = mbi.Protect & 0xFF;
            let read_ok = base == PAGE_READONLY
                || base == PAGE_READWRITE
                || base == PAGE_WRITECOPY
                || base == PAGE_EXECUTE_READ
                || base == PAGE_EXECUTE_READWRITE
                || base == PAGE_EXECUTE_WRITECOPY;
            // Weather lives in private heap; skip mapped asset files and images.
            let readable = mbi.State == MEM_COMMIT
                && read_ok
                && (mbi.Protect & PAGE_GUARD) == 0
                && mbi.Type == MEM_PRIVATE;
            if readable && region_size > 0 {
                regions.push(Region {
                    base: mbi.BaseAddress as usize,
                    size: region_size,
                });
            }
            let next = (mbi.BaseAddress as usize).saturating_add(region_size.max(1));
            if next <= addr {
                break;
            }
            addr = next;
        }
    }
    regions
}

/// Scan every committed region for any target value (f32 and f64), 4-byte aligned.
/// `progress` is called after each region with (bytes_done, bytes_total).
pub fn scan(
    regions: &[Region],
    targets: &[Target],
    rel_tol: f64,
    mut progress: impl FnMut(usize, usize),
) -> Vec<Hit> {
    let total: usize = regions.iter().map(|r| r.size).sum();
    let mut done = 0usize;
    let mut f32_lo = f64::MAX;
    let mut f32_hi = f64::MIN;
    for t in targets {
        let band = (t.value.abs() * rel_tol).max(1e-3);
        f32_lo = f32_lo.min(t.value - band);
        f32_hi = f32_hi.max(t.value + band);
    }

    // Copy memory through ReadProcessMemory (self): unmapped/freed pages return
    // an error instead of faulting, so a live-mutating heap can't crash us.
    const CHUNK: usize = 256 << 10;
    let hproc = unsafe { GetCurrentProcess() };
    let mut buf = vec![0u8; CHUNK];

    let mut hits = Vec::new();
    for region in regions {
        let mut pos = 0usize;
        while pos < region.size {
            let want = CHUNK.min(region.size - pos);
            let mut read = 0usize;
            let ok = unsafe {
                ReadProcessMemory(
                    hproc,
                    (region.base + pos) as *const _,
                    buf.as_mut_ptr() as *mut _,
                    want,
                    &mut read,
                )
            };
            if ok != 0 && read >= 8 {
                scan_slice(&buf[..read], region.base + pos, targets, rel_tol, f32_lo, f32_hi, &mut hits);
            }
            pos += want;
        }
        done += region.size;
        progress(done, total);
    }
    hits
}

fn scan_slice(
    bytes: &[u8],
    base: usize,
    targets: &[Target],
    rel_tol: f64,
    f32_lo: f64,
    f32_hi: f64,
    hits: &mut Vec<Hit>,
) {
    let mut off = 0usize;
    while off + 4 <= bytes.len() {
        let v32 = f32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
            as f64;
        if v32.is_finite() && v32 >= f32_lo && v32 <= f32_hi {
            match_targets(hits, targets, rel_tol, base, off, v32, false);
        }
        if off + 8 <= bytes.len() {
            let v64 = f64::from_le_bytes([
                bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3],
                bytes[off + 4], bytes[off + 5], bytes[off + 6], bytes[off + 7],
            ]);
            if v64.is_finite() {
                match_targets(hits, targets, rel_tol, base, off, v64, true);
            }
        }
        off += 4;
    }
}

fn match_targets(
    hits: &mut Vec<Hit>,
    targets: &[Target],
    rel_tol: f64,
    region_base: usize,
    off: usize,
    stored: f64,
    is_f64: bool,
) {
    for t in targets {
        let band = (t.value.abs() * rel_tol).max(1e-3);
        if (stored - t.value).abs() <= band {
            hits.push(Hit {
                addr: region_base + off,
                var: t.var,
                label: t.label.clone(),
                is_f64,
                stored,
                region_base,
            });
        }
    }
}

/// A run of hits for distinct SimVars within a small byte window: a candidate cell.
pub struct Cluster {
    pub base: usize,
    pub region_base: usize,
    pub members: Vec<Hit>,
    pub distinct_vars: usize,
}

pub fn cluster(mut hits: Vec<Hit>, window: usize, min_vars: usize) -> Vec<Cluster> {
    hits.sort_by_key(|h| h.addr);
    let mut clusters = Vec::new();
    let mut i = 0;
    while i < hits.len() {
        let start = hits[i].addr;
        let mut j = i;
        while j < hits.len() && hits[j].addr - start <= window {
            j += 1;
        }
        let slice = &hits[i..j];
        let mut vars: Vec<usize> = slice.iter().map(|h| h.var).collect();
        vars.sort_unstable();
        vars.dedup();
        if vars.len() >= min_vars {
            clusters.push(Cluster {
                base: start,
                region_base: slice[0].region_base,
                members: slice.to_vec(),
                distinct_vars: vars.len(),
            });
            i = j;
        } else {
            i += 1;
        }
    }
    clusters.sort_by(|a, b| b.distinct_vars.cmp(&a.distinct_vars));
    clusters
}

/// Safely read one float at an address (returns None if unmapped).
pub fn read_value(addr: usize, is_f64: bool) -> Option<f64> {
    let len = if is_f64 { 8 } else { 4 };
    let mut buf = [0u8; 8];
    let mut read = 0usize;
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            addr as *const _,
            buf.as_mut_ptr() as *mut _,
            len,
            &mut read,
        )
    };
    if ok == 0 || read < len {
        return None;
    }
    Some(if is_f64 {
        f64::from_le_bytes(buf)
    } else {
        f32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as f64
    })
}

fn address_range() -> (usize, usize) {
    unsafe {
        let mut si: SYSTEM_INFO = std::mem::zeroed();
        GetSystemInfo(&mut si);
        (
            si.lpMinimumApplicationAddress as usize,
            si.lpMaximumApplicationAddress as usize,
        )
    }
}
