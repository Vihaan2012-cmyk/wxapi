//! Render the discovery report.

use std::collections::HashSet;

use crate::modules::{describe, Module};
use crate::scan::Cluster;
use crate::simconnect::DATUMS;

pub fn render(
    clusters: &[Cluster],
    modules: &[Module],
    truth: &[f64],
    tracking: &HashSet<usize>,
    echo_idx: &HashSet<usize>,
    analysis: &str,
    stats: &str,
) -> String {
    let mut s = String::new();
    s.push_str("wxapi memory map report\n");
    s.push_str("=======================\n\n");
    s.push_str(stats);
    s.push_str("\n\nSimConnect ground truth (aircraft point):\n");
    for (i, (name, unit)) in DATUMS.iter().enumerate() {
        let v = truth.get(i).copied().unwrap_or(f64::NAN);
        s.push_str(&format!("  [{i:2}] {name:<24} = {v:>14.4} {unit}\n"));
    }

    s.push_str("\n=== ANALYSIS ===\n");
    s.push_str(analysis);

    s.push_str(&format!("\nCandidate weather cells: {}\n", clusters.len()));
    s.push_str("(ranked by distinct SimVars co-located within the window)\n\n");

    for (ci, c) in clusters.iter().take(40).enumerate() {
        let track_n = c.members.iter().filter(|m| tracking.contains(&m.addr)).count();
        let tag = if echo_idx.contains(&ci) { "  [SIMCONNECT-ECHO]" } else { "" };
        s.push_str(&format!(
            "--- cluster #{ci}{tag}  base=0x{:x}  {}  distinct_vars={}  members={}  tracking={}\n",
            c.base,
            describe(modules, c.base),
            c.distinct_vars,
            c.members.len(),
            track_n,
        ));
        s.push_str(&format!("    region_base=0x{:x}\n", c.region_base));
        let mut members = c.members.clone();
        members.sort_by_key(|m| m.addr);
        for m in &members {
            let name = DATUMS.get(m.var).map(|d| d.0).unwrap_or("?");
            let t = if tracking.contains(&m.addr) { " [tracking]" } else { "" };
            s.push_str(&format!(
                "    +0x{:04x}  {:<22} {:<7} {} = {:.4}{}\n",
                m.addr - c.base,
                name,
                m.label,
                if m.is_f64 { "f64" } else { "f32" },
                m.stored,
                t,
            ));
        }
        s.push('\n');
    }

    s.push_str(&candidate_strides(clusters));
    s
}

/// Repeated address deltas between cluster bases hint at the grid stride.
fn candidate_strides(clusters: &[Cluster]) -> String {
    let mut bases: Vec<usize> = clusters.iter().map(|c| c.base).collect();
    bases.sort_unstable();
    bases.dedup();
    let mut deltas: std::collections::HashMap<usize, u32> = std::collections::HashMap::new();
    for w in bases.windows(2) {
        let d = w[1] - w[0];
        if d > 0 && d < 1 << 20 {
            *deltas.entry(d).or_insert(0) += 1;
        }
    }
    let mut v: Vec<(usize, u32)> = deltas.into_iter().filter(|(_, n)| *n >= 2).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    if v.is_empty() {
        return "Candidate grid strides: none detected (need more cells)\n".to_string();
    }
    let mut s = String::from("Candidate grid strides (delta bytes : times seen):\n");
    for (d, n) in v.into_iter().take(10) {
        s.push_str(&format!("  0x{d:x} ({d}) : {n}\n"));
    }
    s
}
