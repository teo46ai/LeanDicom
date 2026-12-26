//! Audit report generation. The output is built from an allow list from the start: the JSON writer
//! accepts ONLY `&'static str` as a string value (fixed codes); everything else is a number or a
//! boolean. No text from the source (paths, names, UIDs, tags, error messages) is written to the
//! reports.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;

use super::classify::{self, Group, Reason};
use super::collect::{Audit, Counter};
use super::decode::DecodeTally;
use super::verify::{self, VerifyTally};
use super::{Mode, Run};

/// V2: missing catalog frames, disjoint file / series states, reconciliation flags.
/// V3: volume rejection diagnosis, unique series, breakdowns, product stage.
/// V4: neighbor step pattern, rejection × modality, optional real volume build.
pub const SCHEMA: &str = "LEAN_COMPAT_AUDIT_11C_V4";
/// Fixed product stage and report revision. The package version (V0.1.0) does not distinguish
/// iterations; git, machine and time information is not read at run time.
pub const STAGE: &str = "11C";
pub const REPORT_REVISION: u64 = 4;

/// Minimum total and small-group threshold for detailed groups in the shareable summary.
const SHARE_MIN_TOTAL: u64 = 20;
const SHARE_SMALL: u64 = 5;

/// A small JSON writer that accepts only fixed strings.
pub struct Json {
    out: String,
    first: Vec<bool>,
}

impl Json {
    pub fn new() -> Self {
        Self {
            out: String::new(),
            first: vec![true],
        }
    }
    fn sep(&mut self) {
        let f = self.first.last_mut().expect("stack");
        if !*f {
            self.out.push(',');
        }
        *f = false;
    }
    fn key(&mut self, k: &'static str) {
        self.sep();
        self.out.push('"');
        self.out.push_str(k);
        self.out.push_str("\":");
    }
    pub fn open(&mut self, k: &'static str) {
        self.key(k);
        self.out.push('{');
        self.first.push(true);
    }
    pub fn open_list(&mut self, k: &'static str) {
        self.key(k);
        self.out.push('[');
        self.first.push(true);
    }
    pub fn item_open(&mut self) {
        self.sep();
        self.out.push('{');
        self.first.push(true);
    }
    pub fn close(&mut self) {
        self.first.pop();
        self.out.push('}');
    }
    pub fn close_list(&mut self) {
        self.first.pop();
        self.out.push(']');
    }
    pub fn num(&mut self, k: &'static str, v: u64) {
        self.key(k);
        let _ = write!(self.out, "{v}");
    }
    pub fn real(&mut self, k: &'static str, v: f64) {
        self.key(k);
        let v = if v.is_finite() { v } else { 0.0 };
        let _ = write!(self.out, "{v:.3}");
    }
    pub fn flag(&mut self, k: &'static str, v: bool) {
        self.key(k);
        self.out.push_str(if v { "true" } else { "false" });
    }
    /// String value: a fixed code only; an allow list enforced at compile time.
    pub fn code(&mut self, k: &'static str, v: &'static str) {
        debug_assert!(
            v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
        );
        self.key(k);
        self.out.push('"');
        self.out.push_str(v);
        self.out.push('"');
    }
    pub fn counter(&mut self, k: &'static str, c: &BTreeMap<&'static str, u64>) {
        self.open_list(k);
        for (code, n) in c {
            self.item_open();
            self.code("code", code);
            self.num("count", *n);
            self.close();
        }
        self.close_list();
    }
    pub fn finish(mut self) -> String {
        self.out.insert(0, '{');
        self.out.push_str("}\n");
        self.out
    }
}

pub fn mode_code(m: Mode) -> &'static str {
    match m {
        Mode::Inventory => "INVENTORY",
        Mode::Sample => "SAMPLE",
        Mode::Full => "FULL",
    }
}

/// Series state distribution; the states are disjoint and add up to `total`.
#[derive(Default)]
pub struct SeriesSummary {
    pub total: u64,
    pub unresolved: u64,
    pub blocked: u64,
    /// No target frame and no missing frame (only blocked / colliding cards).
    pub no_target: u64,
    /// At least one frame failed.
    pub with_failures: u64,
    /// There are frames in the index that could not enter the catalog (lost source / clip limit).
    pub incomplete_catalog: u64,
    /// No decoding was done (inventory).
    pub decode_not_run: u64,
    /// Has targets, none attempted.
    pub untried: u64,
    /// Some targets were not attempted or were cancelled because of a limit, cancellation or the
    /// time limit.
    pub scope_partial: u64,
    /// Sample: the attempted ones succeeded and some frames were not selected.
    pub sample_subset_ok: u64,
    /// All target frames were decoded, but the series also has a blocked / colliding card.
    pub blocked_partial: u64,
    /// All frames of the series in the catalog were decoded; no missing frame and no blocked
    /// card.
    pub all_frames_ok: u64,
}

impl SeriesSummary {
    pub fn reconciles(&self) -> bool {
        self.no_target
            + self.with_failures
            + self.incomplete_catalog
            + self.decode_not_run
            + self.untried
            + self.scope_partial
            + self.sample_subset_ok
            + self.blocked_partial
            + self.all_frames_ok
            == self.total
    }
}

pub fn series_summary(a: &Audit, mode: Mode, ran: bool) -> SeriesSummary {
    let mut s = SeriesSummary::default();
    for st in &a.series {
        s.total += 1;
        s.unresolved += u64::from(st.unresolved);
        s.blocked += u64::from(st.blocked);
        if st.failed > 0 {
            s.with_failures += 1;
        } else if st.missing > 0 {
            s.incomplete_catalog += 1;
        } else if st.in_profile == 0 {
            s.no_target += 1;
        } else if !ran {
            s.decode_not_run += 1;
        } else if st.attempted == 0 {
            s.untried += 1;
        } else if st.targeted > st.attempted || st.attempted > st.ok {
            s.scope_partial += 1;
        } else if mode == Mode::Sample && st.ok < st.in_profile {
            s.sample_subset_ok += 1;
        } else if st.blocked || st.ok < st.in_profile {
            s.blocked_partial += 1;
        } else {
            s.all_frames_ok += 1;
        }
    }
    s
}

/// Priority: reason group → (distinct series, events). Out-of-scope and cancelled items are not
/// listed.
pub fn priorities(a: &Audit) -> Vec<(Group, u64, u64)> {
    let mut by: BTreeMap<Group, (HashSet<usize>, u64)> = BTreeMap::new();
    for (r, (series, events)) in &a.reasons {
        let g = r.group();
        if matches!(g, Group::OutOfScope | Group::Cancel) {
            continue;
        }
        let e = by.entry(g).or_default();
        e.0.extend(series.iter().copied());
        e.1 += events;
    }
    let mut v: Vec<_> = by
        .into_iter()
        .map(|(g, (s, e))| (g, s.len() as u64, e))
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)).then(a.0.cmp(&b.0)));
    v
}

/// Reasons: by number of distinct series (one series with many events does not distort the order).
pub fn ranked_reasons(a: &Audit) -> Vec<(Reason, u64, u64)> {
    let mut v: Vec<_> = a
        .reasons
        .iter()
        .map(|(r, (s, e))| (*r, s.len() as u64, *e))
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)).then(a.0.cmp(&b.0)));
    v
}

fn ratio(n: u64, d: u64) -> String {
    if d == 0 {
        format!("{n}/{d} (denominator 0; no ratio)")
    } else {
        format!("{n}/{d} ({:.1}%)", n as f64 * 100.0 / d as f64)
    }
}

fn mib(b: u64) -> String {
    format!("{:.1} MiB", b as f64 / (1024.0 * 1024.0))
}

pub fn json(run: &Run, a: &Audit, d: &DecodeTally, vt: &VerifyTally) -> String {
    let mut j = Json::new();
    j.code("schema", SCHEMA);
    j.code("product_stage", STAGE);
    j.num("report_revision", REPORT_REVISION);
    j.code("mode", mode_code(run.mode));
    j.flag("recursive", run.recursive);
    j.open("build");
    j.flag("jpeg_lossless", classify::JPEG_LOSSLESS);
    j.flag("jpeg_baseline", classify::JPEG_BASELINE);
    j.flag("jpeg_color", classify::JPEG_COLOR);
    j.code("version", concat!("V", env!("CARGO_PKG_VERSION")));
    j.close();
    j.open("run");
    j.code("status", run.status);
    j.num("exit_code", u64::from(run.exit));
    j.open_list("partial_reasons");
    for r in &run.partial {
        j.item_open();
        j.code("code", r);
        j.close();
    }
    j.close_list();
    j.flag("vendor_summary_requested", run.vendor);
    j.code("vendor", "NOT_EVALUATED");
    j.code("cpp_comparison", "NO_INDEPENDENT_EVIDENCE");
    j.close();
    let s = &a.scan;
    let p = &s.progress;
    j.open("discovery");
    j.code("outcome", s.outcome);
    j.flag("discovery_complete", p.discovery_complete);
    for (k, v) in [
        ("discovered_files", p.discovered),
        ("queued", p.queued),
        ("processed", p.processed),
        ("indexed", p.indexed),
        ("unsupported", p.unsupported),
        ("invalid", p.invalid),
        ("skipped", p.skipped),
        ("failed", p.failed),
        ("duplicate", p.duplicate),
        ("abandoned", s.abandoned),
        ("issues_stored", s.stored_issues as u64),
        ("issues_truncated", s.issues.truncated),
        ("events_dropped", s.events_dropped),
    ] {
        j.num(k, v);
    }
    j.flag("counter_relation_ok", relation_ok(a));
    j.open_list("issue_buckets");
    for b in lean_index::IssueBucket::ALL {
        let n = s.issues.bucket(b);
        if n > 0 {
            j.item_open();
            j.code("code", classify::bucket_code(b));
            j.num("count", n);
            j.close();
        }
    }
    j.close_list();
    j.close();
    let inv = &a.inventory;
    j.open("inventory");
    j.flag("catalog_built", a.catalog_built);
    j.flag("interrupted", inv.interrupted);
    for (k, v) in [
        ("studies", inv.studies),
        ("studies_unresolved", inv.studies_unresolved),
        ("series", inv.series),
        ("series_unresolved", inv.series_unresolved),
        ("stack_candidates", inv.candidates),
        ("image_objects", inv.instances),
        ("excluded_duplicates", inv.excluded_duplicates),
        ("frames_indexed", inv.frames_indexed),
        ("cards", inv.cards),
        ("clips", inv.clips),
        ("cards_displayable", inv.cards_displayable),
        ("cards_conflict", inv.cards_conflict),
        ("cards_incomplete", inv.cards_incomplete),
        ("clips_frame_limited", inv.clips_frame_limited),
        ("frames_expected", inv.frames_expected),
        ("frames_catalog", inv.frames_catalog),
        ("frames_missing_from_catalog", inv.frames_missing),
        ("frames_in_profile", inv.frames_in_profile),
        ("lost_after_index", inv.lost),
    ] {
        j.num(k, v);
    }
    j.open("dimensions");
    for (dim, c) in &inv.dims {
        j.counter(dim, c);
    }
    j.close();
    let blocked: BTreeMap<&'static str, u64> = inv
        .cards_blocked
        .iter()
        .map(|(r, n)| (r.code(), *n))
        .collect();
    j.counter("cards_blocked", &blocked);
    j.close();
    j.open("decode");
    j.flag("ran", d.ran);
    j.flag("frames_reconcile", !d.ran || d.frames_reconcile());
    j.flag("files_reconcile", !d.ran || d.files_reconcile());
    for (k, v) in [
        ("frames_targeted", d.targeted),
        ("frames_deduplicated", d.deduplicated),
        ("frames_attempted", d.attempted),
        ("frames_decoded", d.ok),
        ("frames_decoded_color", d.ok_color),
        ("frames_failed", d.failed),
        ("frames_cancelled", d.cancelled),
        ("frames_skipped_limit", d.skipped_limit),
        ("frames_skipped_stop", d.skipped_stop),
        ("frames_lossy_recorded", d.lossy_recorded),
        ("frames_lossy_source", d.lossy_source),
        ("files_catalog", d.files_catalog),
        ("files_attempted", d.files_attempted),
        ("files_all_frames_ok", d.files_full),
        ("files_partial_failed", d.files_partial_failed),
        ("files_failed", d.files_failed),
        ("files_sample_subset_ok", d.files_sample_subset_ok),
        ("files_scope_partial", d.files_scope_partial),
        ("files_blocked_partial", d.files_blocked_partial),
        ("files_not_target", d.files_not_target),
        ("files_not_sampled", d.files_not_sampled),
        ("files_untried", d.files_untried),
    ] {
        j.num(k, v);
    }
    let failures: BTreeMap<&'static str, u64> =
        d.failures.iter().map(|(r, n)| (r.code(), *n)).collect();
    j.counter("failures", &failures);
    j.close();
    let ss = series_summary(a, run.mode, d.ran);
    j.open("series_status");
    j.flag("series_reconcile", ss.reconciles());
    for (k, v) in [
        ("total", ss.total),
        ("identity_unresolved", ss.unresolved),
        ("has_blocked_card", ss.blocked),
        ("no_target_frame", ss.no_target),
        ("with_failures", ss.with_failures),
        ("incomplete_catalog", ss.incomplete_catalog),
        ("decode_not_run", ss.decode_not_run),
        ("untried", ss.untried),
        ("scope_partial", ss.scope_partial),
        ("sample_subset_ok", ss.sample_subset_ok),
        ("blocked_partial", ss.blocked_partial),
        ("all_frames_ok", ss.all_frames_ok),
    ] {
        j.num(k, v);
    }
    j.close();
    let v = &inv.volume;
    j.open("volume");
    j.flag("decode_evaluated", v.decode_evaluated);
    for (k, n) in [
        ("candidates", v.candidates),
        ("static_eligible", v.eligible),
        ("static_gpu_ready", v.gpu_ready),
        ("static_shear", v.shear),
        ("eligible_all_frames_decoded", v.decoded_all),
        (
            "eligible_decode_incomplete_or_untried",
            v.decoded_incomplete,
        ),
    ] {
        j.num(k, n);
    }
    j.counter("rejected", &v.rejected);
    j.flag("volume_reconcile", v.reconciles());
    j.flag("volume_build_run", vt.attempted > 0);
    for (k, n) in [
        ("rejected_stacks", v.candidates - v.eligible),
        ("series_with_candidates", v.series_with_candidates),
        ("series_any_eligible", v.series_any_eligible),
        ("series_any_rejected", v.series_any_rejected),
        ("multi_field_stacks", v.multi_field_stacks),
    ] {
        j.num(k, n);
    }
    j.counter("rejected_series", &v.rejected_series);
    j.counter("groups", &v.groups);
    j.counter("inconsistent_sub", &v.inconsistent_sub);
    j.counter("inconsistent_fields", &v.inconsistent_fields);
    j.counter("spacing_pattern", &v.spacing_pattern);
    j.counter("spacing_band", &v.spacing_band);
    j.counter("gap_pattern", &v.gap_pattern);
    j.counter("step_pattern", &v.step_pattern);
    j.counter("step_deviation", &v.step_deviation);
    j.counter("step_outliers", &v.step_outliers);
    j.num("step_multiple_gap", v.step_multiple_gap);
    j.num("step_denominator", v.spacing_rejections());
    j.open_list("rejected_by_modality");
    for ((code, modality), n) in &v.rejected_by_modality {
        j.item_open();
        j.code("code", code);
        j.code("modality", modality);
        j.num("count", *n);
        j.close();
    }
    j.close_list();
    for (k, m) in [("by_modality", &v.by_modality), ("by_slices", &v.by_slices)] {
        j.open_list(k);
        for (code, [ok, rej]) in m {
            j.item_open();
            j.code("code", code);
            j.num("static_eligible", *ok);
            j.num("rejected", *rej);
            j.close();
        }
        j.close_list();
    }
    j.close();
    j.open("volume_verify");
    j.flag("requested", vt.requested);
    j.flag("ran", vt.ran);
    j.flag("verify_reconcile", vt.reconciles());
    for (k, n) in [
        ("static_eligible", vt.eligible),
        ("attempted", vt.attempted),
        ("passed", vt.passed),
        ("built_check_failed", vt.built_check_failed),
        ("failed", vt.failed),
        ("interrupted", vt.interrupted),
        ("passed_structure_only", vt.passed_structure_only),
        ("sample_points_compared", vt.sample_points_compared),
        ("sample_points_padding", vt.sample_points_padding),
        ("shear_eligible", vt.shear_eligible),
        ("shear_passed", vt.shear_passed),
        ("build_slices_decoded", vt.build_slices_decoded),
        ("reference_reads", vt.reference_reads),
        ("managed_reserved_peak_bytes", vt.reserved_peak),
    ] {
        j.num(k, n);
    }
    j.real("seconds", vt.seconds);
    j.counter("failure", &vt.failure);
    j.counter("check_failure", &vt.check_failure);
    j.counter("interrupt", &vt.interrupt);
    j.counter("not_started", &vt.not_started);
    j.close();
    j.open_list("reasons_by_series");
    for (r, series, events) in ranked_reasons(a) {
        j.item_open();
        j.code("code", r.code());
        j.code("group", r.group().code());
        j.num("distinct_series", series);
        j.num("events", events);
        j.close();
    }
    j.close_list();
    j.open_list("priorities_11b");
    for (g, series, events) in priorities(a) {
        j.item_open();
        j.code("group", g.code());
        j.num("distinct_series", series);
        j.num("events", events);
        j.close();
    }
    j.close_list();
    j.open("performance");
    j.real("scan_seconds", s.total.as_secs_f64());
    j.real("discovery_seconds", s.discovery.as_secs_f64());
    j.num("scan_workers", s.workers as u64);
    j.num("metadata_bytes_read", s.metadata_bytes);
    j.real("decode_seconds", d.wall.as_secs_f64());
    j.num("decode_requests", d.requests);
    j.num("physical_decodes", d.physical);
    j.num("pixel_bytes_read", d.bytes_read);
    let fps = if d.wall.as_secs_f64() > 0.0 {
        d.attempted as f64 / d.wall.as_secs_f64()
    } else {
        0.0
    };
    j.real("frames_per_second", fps);
    j.real("decode_p50_ms", d.p50_ms);
    j.real("decode_p95_ms", d.p95_ms);
    j.num("managed_reserved_peak_bytes", a.peak_reserved);
    j.num("managed_reserved_after_bytes", d.reserved_after);
    j.num("process_private_peak_bytes", a.peak_private);
    j.close();
    j.finish()
}

/// `queued = processed + abandoned`, `queued ≤ discovered`, `duplicate ≤ indexed`.
pub fn relation_ok(a: &Audit) -> bool {
    let p = &a.scan.progress;
    p.queued == p.processed + a.scan.abandoned
        && p.queued <= p.discovered
        && p.duplicate <= p.indexed
}

fn yes(b: bool) -> &'static str {
    if b { "reconciled" } else { "NOT RECONCILED" }
}

pub fn report(run: &Run, a: &Audit, d: &DecodeTally, vt: &VerifyTally) -> String {
    let mut o = String::new();
    let p = &a.scan.progress;
    let inv = &a.inventory;
    let ss = series_summary(a, run.mode, d.ran);
    let w = &mut o;
    let _ = writeln!(
        w,
        "LeanDicom LOCAL COMPATIBILITY REPORT (development prototype; not for clinical use)"
    );
    let _ = writeln!(
        w,
        "Product stage {STAGE} · report revision {REPORT_REVISION}"
    );
    let _ = writeln!(
        w,
        "Schema {SCHEMA} · mode {} · subfolders {} · status {} · exit {}",
        mode_code(run.mode),
        if run.recursive { "yes" } else { "no" },
        run.status,
        run.exit
    );
    let _ = writeln!(
        w,
        "Build: jpeg-lossless {}, jpeg-baseline {}, jpeg-color {}",
        if classify::JPEG_LOSSLESS { "on" } else { "off" },
        if classify::JPEG_BASELINE { "on" } else { "off" },
        if classify::JPEG_COLOR { "on" } else { "off" }
    );
    if !run.partial.is_empty() {
        let _ = writeln!(
            w,
            "PARTIAL COVERAGE: {} — the results cannot be generalized to the whole folder.",
            run.partial.join(", ")
        );
    }
    let _ = writeln!(w);
    let _ = writeln!(w, "RESULT (plain)");
    let _ = writeln!(
        w,
        "- Files found: {} (discovery {})",
        p.discovered,
        if p.discovery_complete {
            "complete"
        } else {
            "not complete; the total is not exact"
        }
    );
    let _ = writeln!(
        w,
        "- Indexed image objects: {} (studies {}, series {}). Separately: duplicate objects left \
         out of stacks {} · cards with an identity collision {} · files lost after indexing {}",
        inv.instances,
        inv.studies,
        inv.series,
        inv.excluded_duplicates,
        inv.cards_conflict,
        inv.lost
    );
    let _ = writeln!(
        w,
        "- Frames: expected by the index {} · in the catalog {} · missing from the catalog {} \
         · with a suitable profile (can be targeted) {}",
        inv.frames_expected, inv.frames_catalog, inv.frames_missing, inv.frames_in_profile
    );
    if d.ran {
        let _ = writeln!(
            w,
            "- Frame decoding: targets {} · attempted {} · decoded frames / attempted frames {}",
            d.targeted,
            d.attempted,
            ratio(d.ok, d.attempted)
        );
        let _ = writeln!(
            w,
            "- Files, among the catalog files, with all frames verified: {}",
            ratio(d.files_full, d.files_catalog)
        );
        let _ = writeln!(
            w,
            "- Files, among the files with an attempted frame, with all frames verified: {}",
            ratio(d.files_full, d.files_attempted)
        );
        let _ = writeln!(
            w,
            "- Series ({}): complete {} · with errors {} · missing from the catalog {} · \
             partial coverage {} · only the sample subset succeeded {} · targets complete but \
             also has a blocked card {} · not attempted {} · without targets {} (identity \
             unresolved {})",
            ss.total,
            ss.all_frames_ok,
            ss.with_failures,
            ss.incomplete_catalog,
            ss.scope_partial,
            ss.sample_subset_ok,
            ss.blocked_partial,
            ss.untried,
            ss.no_target,
            ss.unresolved
        );
    } else {
        let _ = writeln!(
            w,
            "- No decoding was done (inventory: 0 pixel decode requests); no decode success rate \
             is produced."
        );
        let _ = writeln!(
            w,
            "- Series ({}): not decoded {} · missing from the catalog {} · without targets {} \
             (identity unresolved {})",
            ss.total, ss.decode_not_run, ss.incomplete_catalog, ss.no_target, ss.unresolved
        );
    }
    let _ = writeln!(
        w,
        "- Static geometric candidate stacks for a volume: {}",
        ratio(inv.volume.eligible, inv.volume.candidates)
    );
    if inv.volume.decode_evaluated {
        let _ = writeln!(
            w,
            "- Statically eligible stacks with all frames decoded (a missing frame is not a \
             success): {}",
            ratio(inv.volume.decoded_all, inv.volume.eligible)
        );
    }
    let _ = writeln!(w, "- Physical volume build: {}", verify_line(vt));
    if vt.ran {
        let _ = writeln!(
            w,
            "- Sample check in the built volume (first / middle / last slice, 5 positions; same \
             decoder family, not display / GPU / clinical): points compared {} · padding points \
             {} · structural check only {}",
            vt.sample_points_compared, vt.sample_points_padding, vt.passed_structure_only
        );
    }
    if inv.instances > 0 && inv.frames_in_profile == 0 {
        let _ = writeln!(
            w,
            "- NOTE: none of the image objects found is a decode target in this build (all \
             unsupported or blocked)."
        );
    }
    if p.discovered == 0 {
        let _ = writeln!(
            w,
            "- No files were found in the folder; no ratio was produced."
        );
    }
    let top: Vec<_> = ranked_reasons(a)
        .into_iter()
        .filter(|(r, ..)| !matches!(r.group(), Group::OutOfScope | Group::Cancel))
        .take(3)
        .collect();
    let _ = writeln!(
        w,
        "- The three technical obstacles that affect the most distinct series:"
    );
    if top.is_empty() {
        let _ = writeln!(w, "    (none)");
    }
    for (r, series, events) in &top {
        let _ = writeln!(w, "    {} — {} series, {} events", r.text(), series, events);
    }
    next_decision(w, &inv.volume, vt);
    let _ = writeln!(w);
    let _ = writeln!(
        w,
        "DEFINITIONS: 'eligible in the catalog' ≠ 'decoded successfully' ≠ 'verified on \
         screen'. This tool gives no result about display, image correctness or clinical \
         suitability."
    );
    let _ = writeln!(
        w,
        "'Sample subset succeeded' does not mean the whole file or series was verified. The \
         'duplicate' counter is a subset of the indexed objects; it is not subtracted from them. \
         Comparison with the C++ program: NO INDEPENDENT EVIDENCE. Manufacturer: not evaluated."
    );
    let _ = writeln!(w);
    let _ = writeln!(w, "DISCOVERY (denominator: files)");
    let _ = writeln!(
        w,
        "  found {} · queued {} · processed {} · indexed {} · unsupported {} · corrupt {} · \
         skipped {} · unreadable {} · incomplete {} · duplicate (subset of indexed) {}",
        p.discovered,
        p.queued,
        p.processed,
        p.indexed,
        p.unsupported,
        p.invalid,
        p.skipped,
        p.failed,
        a.scan.abandoned,
        p.duplicate
    );
    let _ = writeln!(
        w,
        "  counter relation {} · stored problem samples {} (truncated {}; full distribution \
         below) · lost events {}",
        if relation_ok(a) {
            "reconciled"
        } else {
            "NOT RECONCILED (partial scan)"
        },
        a.scan.stored_issues,
        a.scan.issues.truncated,
        a.scan.events_dropped
    );
    let _ = writeln!(
        w,
        "  Discovery policy: nothing is skipped by extension; links and junctions are not \
         followed; folder problems are not part of the file denominator."
    );
    for b in lean_index::IssueBucket::ALL {
        let n = a.scan.issues.bucket(b);
        if n > 0 {
            let _ = writeln!(w, "  {:<28} {n}", classify::bucket_code(b));
        }
    }
    let _ = writeln!(w);
    let _ = writeln!(
        w,
        "INVENTORY (denominator: objects; {} image objects; UNKNOWN when there is no metadata)",
        inv.instances
    );
    for (dim, c) in &inv.dims {
        let row: Vec<String> = c.iter().map(|(k, n)| format!("{k} {n}")).collect();
        let _ = writeln!(w, "  {dim:<16} {}", row.join(" · "));
    }
    let _ = writeln!(
        w,
        "  cards {} (clips {}) · displayable cards {} · colliding {} · cards with missing frames \
         {} (clips that hit the frame limit {})",
        inv.cards,
        inv.clips,
        inv.cards_displayable,
        inv.cards_conflict,
        inv.cards_incomplete,
        inv.clips_frame_limited
    );
    for (r, n) in &inv.cards_blocked {
        let _ = writeln!(w, "  blocked cards: {} {n}", r.text());
    }
    let _ = writeln!(
        w,
        "  frames: in the index (duplicates included) {} · expected by candidates {} · in the \
         catalog {} · missing {} · with a suitable profile {}",
        inv.frames_indexed,
        inv.frames_expected,
        inv.frames_catalog,
        inv.frames_missing,
        inv.frames_in_profile
    );
    if inv.interrupted {
        let _ = writeln!(
            w,
            "  THE INVENTORY WAS INTERRUPTED (stop); the numbers are incomplete."
        );
    }
    let _ = writeln!(w);
    let _ = writeln!(
        w,
        "DECODING (denominator: frames; mode {})",
        mode_code(run.mode)
    );
    if d.ran {
        let _ = writeln!(
            w,
            "  targets {} (not requested again {}) · attempted {} · decoded {} (color {}, gray \
             {}) · failed {} · cancelled {} · not attempted because of a limit {} · not attempted \
             because of a stop {}",
            d.targeted,
            d.deduplicated,
            d.attempted,
            d.ok,
            d.ok_color,
            d.ok - d.ok_color,
            d.failed,
            d.cancelled,
            d.skipped_limit,
            d.skipped_stop
        );
        let _ = writeln!(
            w,
            "  frame reconciliation {} (targets = attempted + not attempted; attempted = decoded \
             + failed + cancelled)",
            yes(d.frames_reconcile())
        );
        for (r, n) in &d.failures {
            let _ = writeln!(w, "  failed: {} {n}", r.text());
        }
        let _ = writeln!(
            w,
            "  decoded frames flagged with a lossy history {} · frames decoded from a lossy \
             source {}",
            d.lossy_recorded, d.lossy_source
        );
        let _ = writeln!(
            w,
            "  files ({} in the catalog, {} attempted): all frames complete {} · partly failed \
             {} · failed {} · sample subset succeeded {} · partial coverage {} · targets complete \
             but also has frames on a blocked card {} · not a target {} · not in the sample \
             selection {} · not attempted {}",
            d.files_catalog,
            d.files_attempted,
            d.files_full,
            d.files_partial_failed,
            d.files_failed,
            d.files_sample_subset_ok,
            d.files_scope_partial,
            d.files_blocked_partial,
            d.files_not_target,
            d.files_not_sampled,
            d.files_untried
        );
        let _ = writeln!(
            w,
            "  file reconciliation {} · series reconciliation {}",
            yes(d.files_reconcile()),
            yes(ss.reconciles())
        );
        let _ = writeln!(
            w,
            "  Lost files are not in the catalog and therefore not in the file denominator; \
             they appear as 'missing from the catalog' in the series and frame counts."
        );
    } else {
        let _ = writeln!(
            w,
            "  0 decode requests (reading metadata does a limited amount of I/O; this does not \
             mean 'no pixel byte was read')."
        );
    }
    let _ = writeln!(w);
    let v = &inv.volume;
    let _ = writeln!(
        w,
        "VOLUME (static plan; no full volume was built, and this does not mean MPR / MIP / 3D \
         opened)"
    );
    let _ = writeln!(
        w,
        "  stack candidates {} · statically eligible {} · suitable for the GPU pattern {} · \
         sheared (CPU) {}",
        v.candidates, v.eligible, v.gpu_ready, v.shear
    );
    if v.decode_evaluated {
        let _ = writeln!(
            w,
            "  statically eligible with all frames decoded {} · decode incomplete / not attempted \
             / missing from the catalog {}",
            v.decoded_all, v.decoded_incomplete
        );
    } else {
        let _ = writeln!(w, "  decode column: not evaluated (inventory)");
    }
    let _ = writeln!(
        w,
        "  PRIMARY REASON (each stack has one primary reason; stacks · unique affected series, \
         not added up)"
    );
    for (code, n) in &v.rejected {
        let series = v.rejected_series.get(code).copied().unwrap_or(0);
        let _ = writeln!(
            w,
            "    rejected {code:<30} stacks {n:>5} · series {series:>5}"
        );
    }
    let _ = writeln!(
        w,
        "  eligible {} + rejected {} = candidates {} · reconciliation {} · series: with a \
         candidate {} · with at least one eligible stack {} · with at least one rejected stack {}",
        v.eligible,
        v.candidates - v.eligible,
        v.candidates,
        yes(v.reconciles()),
        v.series_with_candidates,
        v.series_any_eligible,
        v.series_any_rejected
    );
    let _ = writeln!(w, "  BROAD GROUP (stacks)");
    for (code, n) in &v.groups {
        let _ = writeln!(w, "    {code:<32} {n:>5}");
    }
    let _ = writeln!(
        w,
        "  SUB-REASON (observation only; not added to the primary reason a second time, no \
         automatic reclassification)"
    );
    let subs: [(&str, &Counter); 5] = [
        ("inconsistent sub-code", &v.inconsistent_sub),
        (
            "inconsistent_geometry varying field",
            &v.inconsistent_fields,
        ),
        ("irregular_spacing component", &v.spacing_pattern),
        (
            "irregular_spacing largest deviation / tolerance",
            &v.spacing_band,
        ),
        ("missing_slices spacing pattern", &v.gap_pattern),
    ];
    if subs.iter().all(|(_, c)| c.is_empty()) {
        let _ = writeln!(w, "    (none)");
    }
    for (title, c) in subs {
        if c.is_empty() {
            continue;
        }
        let _ = writeln!(w, "    {title}:");
        for (code, n) in c {
            let _ = writeln!(w, "      {code:<34} {n:>5}");
        }
    }
    if v.multi_field_stacks > 0 {
        let _ = writeln!(
            w,
            "    stacks in which more than one field varies {} (the field table total may exceed \
             the number of stacks)",
            v.multi_field_stacks
        );
    }
    if v.spacing_rejections() > 0 {
        let _ = writeln!(
            w,
            "  NEIGHBOR STEP PATTERN (irregular_spacing + missing_slices = {} stacks; each stack \
             in one pattern, uncertain ones included)",
            v.spacing_rejections()
        );
        for (title, c) in [
            ("pattern", &v.step_pattern),
            ("largest relative step deviation", &v.step_deviation),
            ("outlier step ratio", &v.step_outliers),
        ] {
            let _ = writeln!(w, "    {title}:");
            for (code, n) in c {
                let _ = writeln!(w, "      {code:<34} {n:>5}");
            }
        }
        let _ = writeln!(
            w,
            "    outlier steps that are an exact multiple of the median (observation only, \
             separate from the pattern) {}",
            v.step_multiple_gap
        );
        let _ = writeln!(
            w,
            "    A pattern proves neither the acquisition scheme nor a lost file; no class is \
             given for fewer than 4 steps."
        );
    }
    if !v.rejected_by_modality.is_empty() {
        let _ = writeln!(w, "  PRIMARY REJECTION × MODALITY (stacks; local only)");
        for ((code, m), n) in &v.rejected_by_modality {
            let _ = writeln!(w, "    {code:<30} {m:<6} {n:>5}");
        }
    }
    let _ = writeln!(w, "  PHYSICAL VOLUME BUILD: {}", verify_line(vt));
    if vt.ran {
        let _ = writeln!(
            w,
            "    could not be built: {} · built but failed the check: {} · interrupted: {} · not \
             started: {}",
            verify::list(&vt.failure),
            verify::list(&vt.check_failure),
            verify::list(&vt.interrupt),
            verify::list(&vt.not_started)
        );
        let _ = writeln!(
            w,
            "    sheared: statically eligible {} · built and passed {} · reconciliation {}",
            vt.shear_eligible,
            vt.shear_passed,
            yes(vt.reconciles())
        );
        let _ = writeln!(
            w,
            "    time {:.2} s · slices decoded by the builder {} · slices read separately for the \
             sample check {} (neither is added to the 2D counts) · managed reservation peak {} \
             (not process RAM)",
            vt.seconds,
            vt.build_slices_decoded,
            vt.reference_reads,
            mib(vt.reserved_peak)
        );
    }
    let _ = writeln!(
        w,
        "  NOTE: missing_slices = 'the spacing pattern is consistent with a possible gap'; it is \
         not a claim that a file was lost (LOST_AFTER_INDEX is separate). irregular_spacing is \
         not a linear shear: a single linear shear is accepted."
    );
    let _ = writeln!(
        w,
        "  LOCAL BREAKDOWN (statically eligible / rejected, stacks)"
    );
    for (title, m) in [("modality", &v.by_modality), ("slice count", &v.by_slices)] {
        for (code, [ok, rej]) in m {
            let _ = writeln!(w, "    {title:<13} {code:<16} {ok:>5} / {rej:>5}");
        }
    }
    let _ = writeln!(
        w,
        "  {} The GPU was not started; static eligibility and a successful build are not evidence \
         of visual equivalence or clinical validation.",
        if vt.attempted > 0 {
            "Physical volumes were built only because of --verify-volumes, one at a time, and \
             released;"
        } else {
            "No physical volume was built;"
        }
    );
    let _ = writeln!(w);
    let _ = writeln!(
        w,
        "REASONS (by number of distinct series; objects outside a series only in the event count)"
    );
    for (r, series, events) in ranked_reasons(a) {
        let _ = writeln!(
            w,
            "  {:<34} series {series:>5} · events {events:>7} · {}",
            r.code(),
            r.group().code()
        );
    }
    let _ = writeln!(w);
    let _ = writeln!(
        w,
        "PRIORITY SUGGESTION (by distinct affected series; out of scope and cancelled excluded)"
    );
    for (g, series, events) in priorities(a) {
        let _ = writeln!(w, "  {} — {series} series, {events} events", g.text());
    }
    let _ = writeln!(w);
    let _ = writeln!(w, "PERFORMANCE");
    let _ = writeln!(
        w,
        "  discovery + index {:.2} s (discovery {:.2} s, {} workers, metadata read {})",
        a.scan.total.as_secs_f64(),
        a.scan.discovery.as_secs_f64(),
        a.scan.workers,
        mib(a.scan.metadata_bytes)
    );
    if d.ran {
        let _ = writeln!(
            w,
            "  decoding {:.2} s · requests {} · physical decodes {} · pixel reads {} · p50 {:.2} \
             ms · p95 {:.2} ms",
            d.wall.as_secs_f64(),
            d.requests,
            d.physical,
            mib(d.bytes_read),
            d.p50_ms,
            d.p95_ms
        );
    }
    let _ = writeln!(
        w,
        "  managed reservation peak {} · remaining after decoding {} · process private memory \
         peak {} (a separate measure)",
        mib(a.peak_reserved),
        mib(d.reserved_after),
        mib(a.peak_private)
    );
    o
}

fn share_count(n: u64, detailed: bool) -> String {
    if !detailed {
        "-".into()
    } else if n > 0 && n < SHARE_SMALL {
        format!("<{SHARE_SMALL}")
    } else {
        n.to_string()
    }
}

/// The totals of the shareable summary: `parts` add up to `whole`. A value of 1 to 4 is masked, and
/// when one part is masked every other part is hidden, so that no subtraction gives it back.
/// Returns the whole and the parts as they are printed.
fn share_totals(whole: u64, parts: &[u64]) -> (String, Vec<String>) {
    let masked = |n: u64| n > 0 && n < SHARE_SMALL;
    let hide = parts.iter().any(|n| masked(*n));
    (
        share_count(whole, true),
        parts
            .iter()
            .map(|n| match hide && !masked(*n) {
                true => "hidden".to_string(),
                false => share_count(*n, true),
            })
            .collect(),
    )
}

/// The narrow summary for sharing: only global counts and broad reason groups.
pub fn share(run: &Run, a: &Audit, d: &DecodeTally, vt: &VerifyTally) -> String {
    let p = &a.scan.progress;
    let detailed = p.discovered >= SHARE_MIN_TOTAL;
    let mut o = String::new();
    let w = &mut o;
    let _ = writeln!(
        w,
        "LeanDicom {STAGE} SHAREABLE SUMMARY ({SCHEMA}; mode {}, status {})",
        mode_code(run.mode),
        run.status
    );
    let _ = writeln!(
        w,
        "This summary is not automatic anonymization and does not guarantee protection against \
         re-identification. Review it yourself before sharing. Nothing is sent automatically."
    );
    let _ = writeln!(
        w,
        "Build: jpeg-lossless {}, jpeg-baseline {}, jpeg-color {}",
        u8::from(classify::JPEG_LOSSLESS),
        u8::from(classify::JPEG_BASELINE),
        u8::from(classify::JPEG_COLOR)
    );
    let instances = a.inventory.instances;
    let (files, objects) = share_totals(
        p.discovered,
        &[instances, p.discovered.saturating_sub(instances)],
    );
    let suitable = a.inventory.frames_in_profile;
    let _ = writeln!(
        w,
        "Files {files} · image objects {} · series {} · frames with a suitable profile {}",
        objects[0],
        share_count(a.inventory.series, true),
        share_count(suitable, true)
    );
    if d.ran {
        // Suitable frames that were not attempted are a part as well; it is not printed itself.
        let rest = suitable.saturating_sub(d.ok + d.failed);
        let (_, frames) = share_totals(suitable, &[d.ok, d.failed, rest]);
        let attempted = match frames.iter().any(|f| f == "hidden") {
            true => "hidden".to_string(),
            false => share_count(d.attempted, true),
        };
        let _ = writeln!(
            w,
            "Frames attempted {attempted} · decoded {} · failed {}",
            frames[0], frames[1]
        );
    }
    if !detailed {
        let _ = writeln!(
            w,
            "Small data set (<{SHARE_MIN_TOTAL} files): the detailed breakdown was left out."
        );
        return o;
    }
    let _ = writeln!(
        w,
        "Broad reason groups (distinct series; values from 1 to {} are written as '<{}'):",
        SHARE_SMALL - 1,
        SHARE_SMALL
    );
    for (g, series, _) in priorities(a) {
        let _ = writeln!(w, "  {} {}", g.code(), share_count(series, true));
    }
    // For volumes: broad classes only, one dimension, no cross breakdown. If any cell of a block is
    // masked (1–4) or hidden, the total of that block is hidden too, so that a masked cell cannot
    // be derived as total − visible parts. A number shared between blocks (statically eligible)
    // follows the same rule.
    let v = &a.inventory.volume;
    let masked = |n: u64| n > 0 && n < SHARE_SMALL;
    const GEO: [&str; 4] = [
        "geometry_spacing",
        "geometry_orientation_or_shape",
        "geometry_missing",
        "consistency",
    ];
    let group = |g: &str| v.groups.get(g).copied().unwrap_or(0);
    let other: u64 = v
        .groups
        .iter()
        .filter(|(g, _)| !GEO.contains(*g))
        .map(|(_, n)| n)
        .sum();
    let steps: Vec<(&str, u64)> = [
        ("step_regular_or_inplane", &["step_normal_regular"][..]),
        (
            "step_local",
            &["step_single_outlier", "step_displaced_slice_pair"][..],
        ),
        (
            "step_regions",
            &["step_two_plateaus", "step_alternating"][..],
        ),
        (
            "step_drift_or_widespread",
            &["step_accumulated_drift", "step_widespread"][..],
        ),
        (
            "step_undetermined",
            &["step_ambiguous", "step_insufficient", "step_invalid"][..],
        ),
    ]
    .iter()
    .map(|(k, codes)| {
        (
            *k,
            codes
                .iter()
                .map(|c| v.step_pattern.get(c).copied().unwrap_or(0))
                .sum(),
        )
    })
    .collect();
    let passed = vt.passed;
    let not_passed = vt.eligible - vt.passed;
    let steps_masked = steps.iter().any(|(_, n)| masked(*n));
    let verify_masked = vt.ran && (masked(passed) || masked(not_passed));
    // The step total can be derived from geometry_spacing, so it is hidden as well when the step
    // block is masked.
    let hide_spacing = masked(group("geometry_spacing")) || steps_masked;
    let hide_eligible = masked(v.eligible) || verify_masked;
    let vol_parts_masked =
        hide_eligible || hide_spacing || GEO.iter().any(|g| masked(group(g))) || masked(other);
    let cell = |n: u64, hide: bool| {
        if hide && !masked(n) {
            "hidden".to_string()
        } else {
            share_count(n, true)
        }
    };
    let _ = writeln!(
        w,
        "Volume static plan (stacks; values from 1 to {} are written as '<{}'; if a block has a \
         masked cell its total is 'hidden'):",
        SHARE_SMALL - 1,
        SHARE_SMALL
    );
    let _ = writeln!(
        w,
        "  candidate {} · statically suitable {}",
        cell(v.candidates, vol_parts_masked),
        cell(v.eligible, hide_eligible)
    );
    for g in GEO {
        let hide = g == "geometry_spacing" && hide_spacing;
        let _ = writeln!(w, "  {g} {}", cell(group(g), hide));
    }
    let _ = writeln!(w, "  non_geometric {}", share_count(other, true));
    if v.spacing_rejections() > 0 {
        let _ = writeln!(
            w,
            "Spacing pattern (broad class, stacks; no total is given):"
        );
        for (k, n) in &steps {
            let _ = writeln!(w, "  {k} {}", share_count(*n, true));
        }
    }
    if vt.ran {
        let _ = writeln!(
            w,
            "Physical volume build (among statically eligible): passed the check {} · failed or \
             not started {}",
            share_count(passed, true),
            share_count(not_passed, true)
        );
    } else {
        let _ = writeln!(w, "Physical volume build: not done");
    }
    o
}

/// Completion marker: carries the byte counts of the mandatory outputs; the last line is `SON`. A
/// reader must not treat the run as complete without verifying every line and the file lengths.
pub fn status(run: &Run, json: usize, report: usize, share: usize) -> String {
    format!(
        "DURUM {}\nCIKIS {}\nSEMA {SCHEMA}\nASAMA {STAGE}\nMOD {}\nALT_KLASOR {}\nHACIM_DOGRULAMA {}\nJPEG_LOSSLESS {}\nJPEG_BASELINE {}\n{} {json}\n{} {report}\n{} {share}\nSON\n",
        run.status,
        run.exit,
        mode_code(run.mode),
        u8::from(run.recursive),
        u8::from(run.verify),
        u8::from(classify::JPEG_LOSSLESS),
        u8::from(classify::JPEG_BASELINE),
        super::fsguard::JSON,
        super::fsguard::REPORT,
        super::fsguard::SHARE,
    )
}

fn verify_line(vt: &VerifyTally) -> String {
    if !vt.requested {
        return "not requested (no --verify-volumes; no volume was built)".into();
    }
    if !vt.ran {
        return "requested but did not run (scanning or decoding was stopped)".into();
    }
    format!(
        "statically eligible {} · attempted {} · built and passed the check {} · built but failed \
         the check {} · could not be built {} · interrupted {} · not started {} · passed / \
         attempted {}",
        vt.eligible,
        vt.attempted,
        vt.passed,
        vt.built_check_failed,
        vt.failed,
        vt.interrupted,
        vt.not_started.values().sum::<u64>(),
        ratio(vt.passed, vt.attempted)
    )
}

/// Only aggregate, fixed guidance for the next decision; no automatic remedy and no clinical
/// interpretation.
fn next_decision(w: &mut String, v: &super::collect::VolumeTally, vt: &VerifyTally) {
    let _ = writeln!(w, "- Highlights for the next decision (aggregate only):");
    let top = v
        .step_pattern
        .iter()
        .filter(|(c, _)| !matches!(**c, "step_insufficient" | "step_invalid" | "step_ambiguous"))
        .max_by_key(|(c, n)| (**n, std::cmp::Reverse(**c)));
    match top {
        Some((code, n)) => {
            let hint = match *code {
                "step_accumulated_drift" | "step_widespread" => {
                    "support for irregularly spaced volumes (resampling) needs a separate decision"
                }
                "step_two_plateaus" | "step_alternating" => {
                    "review the grouping first (it may be a merged or interleaved acquisition; \
                     this is not evidence), then irregular spacing support"
                }
                "step_single_outlier" | "step_displaced_slice_pair" => {
                    "a single spacing / slice problem: reviewing the source slice and the \
                     grouping comes first"
                }
                _ => {
                    "the normal axis is regular; an in-plane problem is not solved by spacing \
                      support"
                }
            };
            let _ = writeln!(
                w,
                "    most frequent spacing pattern {code} ({n} stacks): {hint}"
            );
        }
        None => {
            let _ = writeln!(w, "    no classified spacing pattern");
        }
    }
    if vt.ran && vt.attempted > 0 && vt.passed < vt.attempted {
        let _ = writeln!(
            w,
            "    the build has negative findings ({} / {} did not pass): details are in the \
             VOLUME section; this is not a run error",
            vt.attempted - vt.passed,
            vt.attempted
        );
    }
}

#[cfg(test)]
mod tests {
    use super::share_totals;

    #[test]
    fn small_totals_are_masked_and_cannot_be_subtracted_back() {
        // 100 suitable frames, 2 failed: neither the failures nor the 98 that would give them away.
        let (whole, parts) = share_totals(100, &[98, 2, 0]);
        assert_eq!(whole, "100");
        assert_eq!(parts, ["hidden", "<5", "hidden"]);
        // A small rest that is not printed hides the printed parts too.
        let (_, parts) = share_totals(100, &[90, 7, 3]);
        assert_eq!(parts[..2], ["hidden", "hidden"]);
        // Nothing small: the numbers are given as they are.
        let (_, parts) = share_totals(100, &[90, 10, 0]);
        assert_eq!(parts, ["90", "10", "0"]);
    }
}
