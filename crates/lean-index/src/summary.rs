//! Canonical text summary, for comparing the logical index independent of runtime identities,
//! timings and event order. Source order sorted by path is used.

use std::fmt::Write;

use crate::model::{StackCandidate, StudyIndex, UidKey};
use crate::scanner::ScanReport;

fn key(k: &UidKey, idx: &StudyIndex) -> String {
    match k {
        UidKey::Uid(u) => format!("uid:{u}"),
        UidKey::Unresolved(s) => format!("unresolved:{}", path(idx, s.0)),
    }
}

fn path(idx: &StudyIndex, s: u32) -> String {
    idx.sources
        .get(s as usize)
        .map_or_else(|| "?".into(), |e| e.path.to_string_lossy().into_owned())
}

fn candidate(c: &StackCandidate, idx: &StudyIndex, out: &mut String) {
    let s = &c.signature;
    let _ = writeln!(
        out,
        "    cand class={:?} role={:?} {}x{} bits={}/{}/{} rep={} spacing={:?} type={} echo={:?} temporal={:?} b={:?} decodable={} acq={}",
        c.class,
        c.role,
        s.rows,
        s.columns,
        s.bits_allocated,
        s.bits_stored,
        s.high_bit,
        s.pixel_representation,
        s.pixel_spacing,
        s.image_type,
        s.echo_number,
        s.temporal_position,
        s.diffusion_b_value,
        s.decodable_pixels,
        c.distinct_acquisition_numbers
    );
    if let Some(v) = &c.volume {
        let _ = writeln!(
            out,
            "      volume nz={} order={:?}",
            v.geometry.nz(),
            v.order
        );
    }
    for i in &c.instances {
        let _ = writeln!(
            out,
            "      inst {} sop={:?} n={:?} dup={:?} plane={}",
            path(idx, i.source.0),
            i.sop_uid,
            i.instance_number,
            i.duplicate,
            i.plane.is_some()
        );
    }
    for i in &c.excluded_duplicates {
        let _ = writeln!(
            out,
            "      excl {} sop={:?} dup={:?}",
            path(idx, i.source.0),
            i.sop_uid,
            i.duplicate
        );
    }
}

pub fn canonical_index(idx: &StudyIndex) -> String {
    let mut out = String::new();
    for st in &idx.studies {
        let _ = writeln!(out, "study {}", key(&st.key, idx));
        for se in &st.series {
            let _ = writeln!(
                out,
                "  series {} number={:?}",
                key(&se.key, idx),
                se.series_number
            );
            for c in &se.candidates {
                candidate(c, idx, &mut out);
            }
        }
    }
    out
}

/// Index + problem list + final counters (excluding duration and events).
pub fn canonical_report(r: &ScanReport) -> String {
    let mut out = canonical_index(&r.index);
    for i in &r.issues {
        let _ = writeln!(out, "issue {} {:?}", i.path.to_string_lossy(), i.kind);
    }
    let _ = writeln!(out, "outcome {:?} progress {:?}", r.outcome, r.progress);
    out
}

/// Logical summary WITHOUT file paths: samples are identified by SOP UID. This verifies that
/// renaming a file does not change grouping. Which copy counts as the primary for duplicate SOP
/// UIDs may depend on the path, so only the state type is written.
pub fn canonical_logical(idx: &StudyIndex) -> String {
    let kind = |d: &crate::model::DuplicateState| {
        use crate::model::DuplicateState as D;
        match d {
            D::Unique => "unique",
            D::Original | D::DuplicateSource { .. } | D::ProbableDuplicate { .. } => "dupgroup",
            D::UnresolvedDuplicate => "unresolved",
            D::IdentityConflict => "conflict",
        }
    };
    let mut out = String::new();
    for st in &idx.studies {
        let _ = writeln!(out, "study {:?}", st.key.uid());
        for se in &st.series {
            let _ = writeln!(
                out,
                "  series {:?} number={:?}",
                se.key.uid(),
                se.series_number
            );
            for c in &se.candidates {
                let s = &c.signature;
                let _ = writeln!(
                    out,
                    "    cand {:?} {:?} {}x{} type={} echo={:?} t={:?} b={:?} acq={}",
                    c.class,
                    c.role,
                    s.rows,
                    s.columns,
                    s.image_type,
                    s.echo_number,
                    s.temporal_position,
                    s.diffusion_b_value,
                    c.distinct_acquisition_numbers
                );
                for i in c.instances.iter().chain(&c.excluded_duplicates) {
                    let _ = writeln!(
                        out,
                        "      {:?} n={:?} {}",
                        i.sop_uid,
                        i.instance_number,
                        kind(&i.duplicate)
                    );
                }
            }
        }
    }
    out
}
