//! In-process memory scanner: find float values and cluster co-located hits.

use std::ffi::c_void;

use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_PRIVATE, PAGE_GUARD, PAGE_READWRITE,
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
            // Weather cells are writable private heap: only plain read/write data.
            let read_ok = base == PAGE_READWRITE || base == PAGE_WRITECOPY;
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

/// Scan every writable private region for any target value (f32 and f64),
/// 4-byte aligned, across all CPU cores. Reads go through ReadProcessMemory so
/// pages freed mid-scan can't fault us.
pub fn scan(regions: &[Region], targets: &[Target], rel_tol: f64) -> Vec<Hit> {
    let (lo, hi) = band(targets, rel_tol);
    let nthreads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 16);

    // Bin-pack region indices into balanced groups by byte size.
    let mut order: Vec<usize> = (0..regions.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(regions[i].size));
    let mut groups: Vec<Vec<usize>> = vec![Vec::new(); nthreads];
    let mut load = vec![0usize; nthreads];
    for i in order {
        let t = (0..nthreads).min_by_key(|&k| load[k]).unwrap();
        groups[t].push(i);
        load[t] += regions[i].size;
    }

    let mut all = Vec::new();
    std::thread::scope(|s| {
        let handles: Vec<_> = groups
            .iter()
            .map(|group| {
                s.spawn(move || {
                    let mut hits = Vec::new();
                    let mut buf = vec![0u8; 256 << 10];
                    for &i in group {
                        scan_region(&regions[i], targets, rel_tol, lo, hi, &mut buf, &mut hits);
                    }
                    hits
                })
            })
            .collect();
        for h in handles {
            all.extend(h.join().unwrap_or_default());
        }
    });
    all
}

fn band(targets: &[Target], rel_tol: f64) -> (f64, f64) {
    let mut lo = f64::MAX;
    let mut hi = f64::MIN;
    for t in targets {
        let b = (t.value.abs() * rel_tol).max(1e-3);
        lo = lo.min(t.value - b);
        hi = hi.max(t.value + b);
    }
    (lo, hi)
}

fn scan_region(
    region: &Region,
    targets: &[Target],
    rel_tol: f64,
    lo: f64,
    hi: f64,
    buf: &mut [u8],
    hits: &mut Vec<Hit>,
) {
    let hproc = unsafe { GetCurrentProcess() };
    let mut pos = 0usize;
    while pos < region.size {
        let want = buf.len().min(region.size - pos);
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
            scan_slice(&buf[..read], region.base + pos, targets, rel_tol, lo, hi, hits);
        }
        pos += want;
    }
}

fn scan_slice(
    bytes: &[u8],
    base: usize,
    targets: &[Target],
    rel_tol: f64,
    lo: f64,
    hi: f64,
    hits: &mut Vec<Hit>,
) {
    let mut off = 0usize;
    while off + 4 <= bytes.len() {
        let v32 = f32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
            as f64;
        if v32 >= lo && v32 <= hi && v32.is_finite() {
            match_targets(hits, targets, rel_tol, base, off, v32, false);
        }
        if off + 8 <= bytes.len() {
            let v64 = f64::from_le_bytes([
                bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3],
                bytes[off + 4], bytes[off + 5], bytes[off + 6], bytes[off + 7],
            ]);
            if v64 >= lo && v64 <= hi && v64.is_finite() {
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

/// Copy a region's bytes via ReadProcessMemory (unmapped chunks become zeros).
pub fn read_region(base: usize, size: usize) -> Vec<u8> {
    let mut out = vec![0u8; size];
    let hproc = unsafe { GetCurrentProcess() };
    let chunk = 256usize << 10;
    let mut pos = 0usize;
    while pos < size {
        let want = chunk.min(size - pos);
        let mut read = 0usize;
        unsafe {
            ReadProcessMemory(
                hproc,
                (base + pos) as *const _,
                out.as_mut_ptr().add(pos) as *mut _,
                want,
                &mut read,
            );
        }
        pos += want;
    }
    out
}

/// Safely read a u64 (returns None if unmapped). Also our pointer-readable test.
pub fn read_u64(addr: usize) -> Option<u64> {
    let mut buf = [0u8; 8];
    let mut read = 0usize;
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            addr as *const _,
            buf.as_mut_ptr() as *mut _,
            8,
            &mut read,
        )
    };
    if ok == 0 || read < 8 {
        None
    } else {
        Some(u64::from_le_bytes(buf))
    }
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
