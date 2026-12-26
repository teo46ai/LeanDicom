use std::fmt::Write;

use crate::model::StudyIndex;

use super::AnalysisResult;

/// Logical summary independent of path, worker count or write order.
pub(super) fn canonical(r: &AnalysisResult, idx: &StudyIndex) -> String {
    let mut o = String::new();
    let sop = |i: super::InstanceRef| -> String {
        r.instance(idx, i)
            .and_then(|x| x.sop_uid.as_deref().map(str::to_owned))
            .unwrap_or_else(|| format!("c{}#{}", i.candidate.0, i.index))
    };
    for g in &r.groups {
        let _ = writeln!(
            o,
            "group {:?} {:?} ev={:?} elig={:?} vol={}",
            g.kind,
            g.level,
            g.evidence,
            g.eligibility,
            g.volume.as_ref().map_or(0, |v| v.order.len())
        );
        for m in &g.members {
            let _ = writeln!(
                o,
                "  member {} {:?} c{} vol={} n={}",
                m.ordinal,
                m.key,
                m.candidate.0,
                m.volume_eligible,
                m.subset
                    .as_ref()
                    .map_or(r.locators[m.candidate.0 as usize].len, |s| s.len() as u32)
            );
        }
        let seq: Vec<String> = g.sequence.iter().map(|&i| sop(i)).collect();
        let _ = writeln!(o, "  seq {}", seq.join(","));
        if let Some(gr) = &g.grid {
            let _ = writeln!(o, "  grid complete={}", gr.complete);
            for s in &gr.slots {
                let row: Vec<String> = s.iter().map(|x| x.map_or("-".into(), &sop)).collect();
                let _ = writeln!(o, "   {}", row.join("|"));
            }
        }
        let _ = writeln!(
            o,
            "  angles {:?}",
            g.angles_deg
                .iter()
                .map(|a| (a * 1000.0).round() / 1000.0)
                .collect::<Vec<_>>()
        );
    }
    for rel in &r.relationships {
        let _ = writeln!(
            o,
            "rel {:?} c{} c{} {:?} {:?}",
            rel.kind, rel.a.0, rel.b.0, rel.level, rel.evidence
        );
    }
    for c in &r.candidates {
        let _ = writeln!(
            o,
            "cand c{} {:?} tech={} {:?} {:?} g={:?}",
            c.id.0, c.class, c.technical, c.volume, c.evidence, c.groups
        );
    }
    let _ = writeln!(o, "warnings {:?}", r.warnings);
    o
}
