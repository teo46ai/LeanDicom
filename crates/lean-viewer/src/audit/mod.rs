//! `--compat-audit`: a local DICOM compatibility scan without starting a window, the GPU, the
//! shell, the clipboard, real preferences or the demo. The source is used read-only; the output is
//! written to a new folder with fixed names. Console, report and panic output contain only fixed
//! text and numbers (no paths, names, UIDs or tags).
//!
//! Exit codes: 0 the requested mode ran completely (there may be technical rejections) · 1 run or
//! write error · 2 usage / parameter error · 3 partial coverage (limit, unreadable subtree, time,
//! timeout) · 4 controlled cancellation (a `DUR` file in the output folder).

mod classify;
mod collect;
mod decode;
mod fsguard;
mod output;
mod verify;

use std::cell::Cell;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Inventory,
    Sample,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopKind {
    /// The user created the `DUR` (stop) file.
    User,
    /// `--max-seconds` reached.
    Deadline,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Args {
    pub input: PathBuf,
    pub output: PathBuf,
    pub mode: Mode,
    pub recursive: bool,
    pub memory_mib: Option<u32>,
    pub max_files: Option<u64>,
    pub max_frames: Option<u64>,
    pub max_seconds: Option<u64>,
    pub vendor: bool,
    /// Only with `--mode full`: builds and checks real volumes.
    pub verify: bool,
}

pub const USAGE: &str = "Usage (opens no window; the source is read-only):
  lean-viewer.exe \
                         --compat-audit \"INPUT_FOLDER\" \"NEW_OUTPUT_FOLDER\" [--mode \
                         inventory|sample|full] [--recursive]
        [--memory-mib N] \
                         [--max-files N] [--max-frames N] [--max-seconds N] [--vendor-summary]
   \
                              [--verify-volumes]   (only with --mode full: builds and checks real \
                         volumes from eligible stacks)
Examples:
  lean-viewer.exe --compat-audit \
                         \"D:\\Anonymised\\Copy\" \"D:\\Reports\\scan-1\" --recursive
  \
                         lean-viewer.exe --compat-audit \"D:\\Anonymised\\Copy\" \
                         \"D:\\Reports\\scan-2\" --mode sample --recursive
  lean-viewer.exe \
                         --compat-audit \"D:\\Anonymised\\Copy\" \"D:\\Reports\\scan-3\" --mode \
                         full --recursive --max-seconds 600
  lean-viewer.exe --compat-audit \
                         \"D:\\Anonymised\\Copy\" \"D:\\Reports\\scan-4\" --mode full --recursive \
                         --verify-volumes
The output folder must be NEW (a new subfolder of an \
                         existing parent folder); it cannot be inside the input.
To cancel, \
                         create an empty file named DUR in the output folder. Exit codes: 0 done, \
                         1 error, 2 usage, 3 partial, 4 cancelled.";

fn number(v: Option<OsString>, min: u64, max: u64) -> Result<u64, &'static str> {
    let v = v.ok_or("the option needs a value")?;
    let n: u64 = v
        .to_str()
        .and_then(|s| s.parse().ok())
        .ok_or("a number was expected")?;
    if (min..=max).contains(&n) {
        Ok(n)
    } else {
        Err("the value is outside the allowed range")
    }
}

/// Parses without touching the input; an unknown, conflicting or repeated flag is rejected.
pub fn parse(args: &[OsString]) -> Result<Args, &'static str> {
    let mut it = args.iter().cloned();
    let input = it.next().ok_or("the input folder is missing")?;
    let output = it.next().ok_or("the output folder is missing")?;
    for p in [&input, &output] {
        if p.to_string_lossy().starts_with("--") {
            return Err("the input and output folders must come before the flags");
        }
    }
    let mut a = Args {
        input: input.into(),
        output: output.into(),
        mode: Mode::Inventory,
        recursive: false,
        memory_mib: None,
        max_files: None,
        max_frames: None,
        max_seconds: None,
        vendor: false,
        verify: false,
    };
    let mut seen: Vec<String> = Vec::new();
    while let Some(flag) = it.next() {
        let flag = flag.to_str().ok_or("unknown option")?.to_string();
        if seen.contains(&flag) {
            return Err("the same option was given twice");
        }
        seen.push(flag.clone());
        match flag.as_str() {
            "--mode" => {
                a.mode = match it.next().as_ref().and_then(|v| v.to_str()) {
                    Some("inventory") => Mode::Inventory,
                    Some("sample") => Mode::Sample,
                    Some("full") => Mode::Full,
                    _ => return Err("--mode must be inventory, sample or full"),
                }
            }
            "--recursive" => a.recursive = true,
            "--vendor-summary" => a.vendor = true,
            "--verify-volumes" => a.verify = true,
            "--memory-mib" => a.memory_mib = Some(number(it.next(), 64, 1 << 20)? as u32),
            "--max-files" => a.max_files = Some(number(it.next(), 1, u64::MAX)?),
            "--max-frames" => a.max_frames = Some(number(it.next(), 1, u64::MAX)?),
            "--max-seconds" => a.max_seconds = Some(number(it.next(), 1, 7 * 24 * 3600)?),
            _ => return Err("unknown option, or one that cannot be used with this mode"),
        }
    }
    if a.verify && a.mode != Mode::Full {
        return Err("--verify-volumes can only be used with --mode full");
    }
    Ok(a)
}

/// Cancellation and time limit. The `DUR` file is checked at most once every 250 ms.
pub struct Stop {
    flag: PathBuf,
    deadline: Option<Instant>,
    checked: Cell<Instant>,
    hit: Cell<Option<StopKind>>,
}

impl Stop {
    fn new(flag: PathBuf, seconds: Option<u64>) -> Self {
        Self {
            flag,
            deadline: seconds.map(|s| Instant::now() + Duration::from_secs(s)),
            checked: Cell::new(Instant::now() - Duration::from_secs(1)),
            hit: Cell::new(None),
        }
    }

    /// A stop detected earlier (does no new check; a late `DUR` does not turn finished work into a
    /// cancellation).
    pub fn hit(&self) -> Option<StopKind> {
        self.hit.get()
    }

    /// Test hook: marks the run as if a stop had arrived.
    #[cfg(test)]
    pub fn trip(&self, k: StopKind) {
        self.hit.set(Some(k));
    }

    pub fn poll(&self) -> Option<StopKind> {
        if self.hit.get().is_some() {
            return self.hit.get();
        }
        if self.deadline.is_some_and(|d| Instant::now() >= d) {
            self.hit.set(Some(StopKind::Deadline));
        } else if self.checked.get().elapsed() >= Duration::from_millis(250) {
            self.checked.set(Instant::now());
            if std::fs::symlink_metadata(&self.flag).is_ok() {
                self.hit.set(Some(StopKind::User));
            }
        }
        self.hit.get()
    }
}

/// The run information that is reported.
pub struct Run {
    pub mode: Mode,
    pub recursive: bool,
    pub vendor: bool,
    pub verify: bool,
    pub status: &'static str,
    pub exit: u8,
    pub partial: Vec<&'static str>,
}

/// Entry point of `--compat-audit`: panic and error output is fixed text.
pub fn main(args: &[OsString]) -> ExitCode {
    std::panic::set_hook(Box::new(|_| {
        eprintln!("internal error: no details were written");
    }));
    match std::panic::catch_unwind(|| run(args)) {
        Ok(code) => ExitCode::from(code),
        Err(_) => ExitCode::from(1),
    }
}

fn run(args: &[OsString]) -> u8 {
    let a = match parse(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("usage error: {e}\n{USAGE}");
            return 2;
        }
    };
    let (dir, canon) = match fsguard::input(&a.input) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("input rejected: {e}");
            return 2;
        }
    };
    let out = match fsguard::output(&a.output, &canon) {
        Ok(o) => o,
        Err(fsguard::OutError::Usage(e)) => {
            eprintln!("output rejected: {e}");
            return 2;
        }
        Err(fsguard::OutError::Io(e)) => {
            eprintln!("output error: {e}");
            return 1;
        }
    };
    eprintln!("islem: uyumluluk taramasi basladi");
    let stop = Stop::new(out.join(fsguard::STOP), a.max_seconds);
    let manager = crate::memory::manager(
        a.memory_mib,
        std::sync::Arc::new(lean_platform_windows::WindowsMemoryProvider::new()),
    );
    let (mut audit, catalog) = match collect::scan(&dir, a.recursive, a.max_files, &manager, &stop)
    {
        Ok(v) => v,
        Err(e) => {
            eprintln!("scan error: {e}");
            return 1;
        }
    };
    // If the inventory was interrupted by a stop, no decoding is done (nothing is counted with an
    // incomplete mapping).
    let skip_decode = stop.hit().is_some() || audit.inventory.interrupted;
    let tally = match &catalog {
        Some(c) if !skip_decode => {
            match decode::run(&mut audit, c, a.mode, &manager, &stop, a.max_frames) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("decode error: {e}");
                    return 1;
                }
            }
        }
        _ => decode::DecodeTally {
            ran: a.mode != Mode::Inventory,
            ..Default::default()
        },
    };
    // Real volumes are built only on request and only if scanning and decoding were not stopped.
    let vt = match &catalog {
        Some(c) if a.verify && stop.hit().is_none() && !audit.inventory.interrupted => verify::run(
            &mut audit,
            &c.index,
            &manager,
            &stop,
            &lean_series_volume::BuildOptions::default(),
        ),
        _ => verify::VerifyTally {
            requested: a.verify,
            ..Default::default()
        },
    };
    let catalog_missing = catalog.is_none();
    drop(catalog);
    let (status, exit, mut partial) = outcome(&audit, &tally, stop.hit(), catalog_missing);
    if vt.requested && !vt.ran {
        partial.push("VOLUME_VERIFY_NOT_RUN");
    }
    if vt.interrupted > 0 || vt.not_started.contains_key("stopped_before_start") {
        partial.push("VOLUME_VERIFY_INTERRUPTED");
    }
    let (status, exit) = if status == "COMPLETED" && !partial.is_empty() {
        ("PARTIAL", 3)
    } else {
        (status, exit)
    };
    let run = Run {
        mode: a.mode,
        recursive: a.recursive,
        vendor: a.vendor,
        verify: a.verify,
        status,
        exit,
        partial,
    };
    let json = output::json(&run, &audit, &tally, &vt);
    let report = output::report(&run, &audit, &tally, &vt);
    let share = output::share(&run, &audit, &tally, &vt);
    for (name, text) in [
        (fsguard::JSON, &json),
        (fsguard::REPORT, &report),
        (fsguard::SHARE, &share),
    ] {
        if let Err(e) = fsguard::create_new(&out, name, text.as_bytes()) {
            eprintln!("output error: {e}; the completion marker was not written");
            return 1;
        }
    }
    // Last of all: the completion marker; it carries the byte counts of the mandatory outputs and
    // ends with `SON`.
    let marker = output::status(&run, json.len(), report.len(), share.len());
    if let Err(e) = fsguard::publish_status(&out, marker.as_bytes()) {
        eprintln!("output error: {e}; the completion marker is not valid");
        return 1;
    }
    eprintln!(
        "islem: bitti durum={status} cikis={exit} dosya={} kare_denenen={} kare_cozulen={}",
        audit.scan.progress.discovered, tally.attempted, tally.ok
    );
    exit
}

/// Status, exit code and reasons for partial coverage (fixed codes).
fn outcome(
    audit: &collect::Audit,
    tally: &decode::DecodeTally,
    stop: Option<StopKind>,
    catalog_missing: bool,
) -> (&'static str, u8, Vec<&'static str>) {
    use lean_index::IssueBucket as B;
    let issues = &audit.scan.issues;
    let inv = &audit.inventory;
    let mut partial = Vec::new();
    for (cond, code) in [
        (
            audit.scan.outcome == "LIMIT_DISCOVERED_FILES",
            "SCAN_LIMIT_FILES",
        ),
        (
            audit.scan.outcome == "LIMIT_INDEXED_INSTANCES",
            "SCAN_LIMIT_INSTANCES",
        ),
        (audit.scan.outcome == "FAILED", "SCAN_FAILED"),
        (
            issues.bucket(B::DirectoryUnreadable) > 0,
            "DIRECTORY_UNREADABLE",
        ),
        (
            issues.bucket(B::DirectoryDepthLimit) > 0,
            "DIRECTORY_DEPTH_LIMIT",
        ),
        (issues.bucket(B::InstanceLimitSkipped) > 0, "INSTANCE_LIMIT"),
        (audit.scan.abandoned > 0, "ABANDONED_JOBS"),
        (catalog_missing, "CATALOG_NOT_BUILT"),
        (inv.interrupted, "INVENTORY_INTERRUPTED"),
        (inv.lost > 0, "CATALOG_SOURCE_LOST"),
        (inv.clips_frame_limited > 0, "CATALOG_CLIP_LIMIT"),
        (tally.skipped_limit > 0, "MAX_FRAMES"),
        (
            tally.failures.contains_key(&classify::Reason::Timeout),
            "DECODE_TIMEOUT",
        ),
        (stop == Some(StopKind::Deadline), "MAX_SECONDS"),
        (stop == Some(StopKind::User), "USER_CANCEL"),
    ] {
        if cond {
            partial.push(code);
        }
    }
    let (status, exit) = if stop == Some(StopKind::User) {
        ("CANCELLED", 4)
    } else if audit.scan.outcome == "FAILED" {
        ("FAILED", 1)
    } else if partial.is_empty() {
        ("COMPLETED", 0)
    } else {
        ("PARTIAL", 3)
    };
    (status, exit, partial)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(v: &[&str]) -> Result<Args, &'static str> {
        parse(&v.iter().map(OsString::from).collect::<Vec<_>>())
    }

    #[test]
    fn arguments_are_validated_without_touching_inputs() {
        let a = p(&["C:\\g", "C:\\c"]).expect("default");
        assert_eq!((a.mode, a.recursive), (Mode::Inventory, false));
        let a = p(&[
            "C:\\g",
            "C:\\c",
            "--mode",
            "full",
            "--recursive",
            "--max-frames",
            "5",
        ])
        .unwrap();
        assert_eq!(
            (a.mode, a.recursive, a.max_frames),
            (Mode::Full, true, Some(5))
        );
        for bad in [
            &["C:\\g"][..],
            &["C:\\g", "--recursive"],
            &["C:\\g", "C:\\c", "--mode", "hepsi"],
            &["C:\\g", "C:\\c", "--mode"],
            &["C:\\g", "C:\\c", "--recursive", "--recursive"],
            &["C:\\g", "C:\\c", "--open", "x"],
            &["C:\\g", "C:\\c", "--scan-report"],
            &["C:\\g", "C:\\c", "--compat-audit"],
            &["C:\\g", "C:\\c", "--smoke", "r.json"],
            &["C:\\g", "C:\\c", "--max-files", "0"],
            &["C:\\g", "C:\\c", "--max-files", "-1"],
            &["C:\\g", "C:\\c", "--memory-mib", "8"],
            &["C:\\g", "C:\\c", "--max-seconds", "x"],
        ] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
    }

    /// The fake identity tokens that occur in the text (case-insensitive; includes the "SAHTE"
    /// prefix).
    fn leaks(text: &str) -> Vec<&'static str> {
        let up = text.to_uppercase();
        let mut found: Vec<&'static str> = crate::fixture::AUDIT_TOKENS
            .into_iter()
            .filter(|t| up.contains(t))
            .collect();
        if up.contains("SAHTE") {
            found.push("SAHTE");
        }
        found
    }

    fn tree(root: &std::path::Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    out.push((p.clone(), Vec::new()));
                    stack.push(p);
                } else {
                    let bytes = std::fs::read(&p).unwrap();
                    out.push((p, bytes));
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn leak_check_catches_an_injected_forbidden_field() {
        let clean = output::Json::new().finish();
        assert!(leaks(&clean).is_empty());
        // A deliberately forbidden field: the checker must catch it.
        let dirty = clean.replace('}', ",\"patient\":\"SAHTEHASTA^AHMET\"}");
        assert_eq!(leaks(&dirty), ["SAHTEHASTA", "SAHTE"]);
        assert!(!leaks("uid 1.2.826.0.1.3680043.10.999.8.4.42424242.1").is_empty());
    }

    #[test]
    fn audit_of_mixed_fixture_is_read_only_and_leaks_nothing() {
        let src = crate::fixture::audit().expect("fixture");
        let outs = crate::demo::DemoDir::empty("lean-audit-out").expect("temporary");
        let before = tree(src.path());
        for (i, mode) in ["inventory", "sample", "full"].into_iter().enumerate() {
            let out = outs.path().join(format!("r{i}"));
            let args: Vec<OsString> = vec![
                src.path().into(),
                out.clone().into(),
                "--mode".into(),
                mode.into(),
                "--recursive".into(),
            ];
            assert_eq!(run(&args), 0, "{mode}");
            for name in [
                fsguard::JSON,
                fsguard::REPORT,
                fsguard::SHARE,
                fsguard::STATUS,
            ] {
                let text = std::fs::read_to_string(out.join(name)).expect(name);
                assert!(leaks(&text).is_empty(), "{mode} {name}: {:?}", leaks(&text));
            }
            let json = std::fs::read_to_string(out.join(fsguard::JSON)).unwrap();
            assert!(json.contains("\"status\":\"COMPLETED\""), "{json}");
            // A second call cannot write to the same target, and the first report does not change.
            assert_eq!(run(&args), 2);
            assert_eq!(
                std::fs::read_to_string(out.join(fsguard::JSON)).unwrap(),
                json
            );
        }
        assert_eq!(tree(src.path()), before, "the source tree changed");
    }

    fn audit_json(src: &std::path::Path, extra: &[&str]) -> (u8, String) {
        let outs = crate::demo::DemoDir::empty("lean-audit-out").expect("temporary");
        let out = outs.path().join("r");
        let mut args: Vec<OsString> = vec![src.into(), out.clone().into()];
        args.extend(extra.iter().map(OsString::from));
        let code = run(&args);
        let json = std::fs::read_to_string(out.join(fsguard::JSON)).unwrap_or_default();
        (code, json)
    }

    fn num(json: &str, key: &str) -> u64 {
        let at = json
            .find(&format!("\"{key}\":"))
            .unwrap_or_else(|| panic!("{key}"));
        json[at + key.len() + 3..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .unwrap()
    }

    /// Two series: 1 (5 slices) is intact; the middle source of 2 (5 slices) becomes inaccessible
    /// before the catalog is built.
    fn lost_middle_fixture() -> crate::demo::DemoDir {
        let mut dir = crate::demo::DemoDir::empty("lean-audit-lost").unwrap();
        let a = crate::fixture::SeriesSpec::axial(1, 1, 5, 32);
        a.write(&mut dir, "", 1).unwrap();
        crate::fixture::SeriesSpec { number: 2, ..a }
            .write(&mut dir, "", 1)
            .unwrap();
        dir
    }

    fn hide_sources(pred: fn(&str) -> bool) {
        collect::BEFORE_CATALOG.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |index: &mut lean_index::StudyIndex| {
                for s in &mut index.sources {
                    let name = s.path.file_name().unwrap().to_string_lossy().into_owned();
                    if pred(&name) {
                        s.path = s.path.with_file_name("erisilemez-test.dcm");
                    }
                }
            }));
        });
    }

    fn clear_hooks() {
        collect::BEFORE_CATALOG.with(|h| *h.borrow_mut() = None);
    }

    #[test]
    fn source_lost_before_catalog_is_partial_and_never_full() {
        let src = lost_middle_fixture();
        // The middle slice of series 2 (file name `s1-2-1-00002.dcm`).
        hide_sources(|n| n == "s1-2-1-00002.dcm");
        let (code, json) = audit_json(src.path(), &["--mode", "full"]);
        clear_hooks();
        assert_eq!(code, 3, "{json}");
        assert!(json.contains("\"code\":\"CATALOG_SOURCE_LOST\""), "{json}");
        assert_eq!(num(&json, "lost_after_index"), 1);
        assert_eq!(num(&json, "frames_missing_from_catalog"), 1);
        // The intact slices are attempted.
        assert_eq!(num(&json, "frames_attempted"), 9);
        assert_eq!(num(&json, "frames_decoded"), 9);
        // Only a series that is really complete counts as complete; the incomplete series is
        // separate.
        assert_eq!(num(&json, "all_frames_ok"), 1);
        assert_eq!(num(&json, "incomplete_catalog"), 1);
        // Volume: the incomplete series does not count as having all frames decoded.
        assert_eq!(num(&json, "eligible_all_frames_decoded"), 1);
        // A lost source is attributed to the right (single) series even in a stack that does not
        // become empty.
        let at = json.find("\"code\":\"LOST_AFTER_INDEX\"").expect("neden");
        assert_eq!(num(&json[at..], "distinct_series"), 1);
        assert!(flag(&json, "series_reconcile") && flag(&json, "files_reconcile"));
    }

    #[test]
    fn all_sources_lost_is_partial_with_empty_card() {
        let src = lost_middle_fixture();
        hide_sources(|n| n.starts_with("s1-2-"));
        let (code, json) = audit_json(src.path(), &["--mode", "full"]);
        clear_hooks();
        assert_eq!(code, 3, "{json}");
        assert_eq!(num(&json, "lost_after_index"), 5);
        assert_eq!(num(&json, "frames_missing_from_catalog"), 5);
        assert_eq!(num(&json, "frames_attempted"), 5);
        assert_eq!(num(&json, "all_frames_ok"), 1);
        assert_eq!(num(&json, "eligible_all_frames_decoded"), 1);
    }

    fn flag(json: &str, key: &str) -> bool {
        json.contains(&format!("\"{key}\":true"))
    }

    #[test]
    fn clip_over_catalog_frame_limit_is_partial_and_series_not_full() {
        // The real limits do not change: a read limit of 10 000 frames per file and a total of 50
        // 000 clip frames in the catalog. 2×2 clips of 6 × 10 000 frames (≈240 KB synthetic): the
        // first five fit, the sixth hits the limit.
        let per = 10_000u32;
        let count = (crate::catalog::MAX_CATALOG_CLIP_FRAMES / u64::from(per)) as u32 + 1;
        let src = crate::fixture::mf_many(count, 2, per).unwrap();
        let (code, json) = audit_json(src.path(), &["--mode", "full"]);
        assert_eq!(code, 3, "{json}");
        assert!(json.contains("\"code\":\"CATALOG_CLIP_LIMIT\""), "{json}");
        assert!(!json.contains("\"code\":\"CATALOG_SOURCE_LOST\""), "{json}");
        assert_eq!(num(&json, "clips_frame_limited"), 1);
        assert_eq!(num(&json, "frames_missing_from_catalog"), 10_000);
        assert_eq!(num(&json, "lost_after_index"), 0);
        // The clips that fit are decoded; the series is incomplete and therefore not counted as
        // complete.
        assert_eq!(num(&json, "frames_attempted"), 50_000);
        assert_eq!(num(&json, "all_frames_ok"), 0);
        assert_eq!(num(&json, "incomplete_catalog"), 1);
    }

    #[test]
    fn every_mode_reconciles_files_frames_and_series() {
        let src = crate::fixture::audit().unwrap();
        for extra in [
            &["--mode", "inventory", "--recursive"][..],
            &["--mode", "sample", "--recursive"],
            &["--mode", "full", "--recursive"],
            &["--mode", "full"],
            &["--mode", "full", "--max-frames", "4"],
            &["--mode", "sample", "--max-frames", "2"],
        ] {
            let (code, json) = audit_json(src.path(), extra);
            assert!(code == 0 || code == 3, "{extra:?} {code}");
            for k in [
                "frames_reconcile",
                "files_reconcile",
                "series_reconcile",
                "counter_relation_ok",
            ] {
                assert!(flag(&json, k), "{extra:?} {k}");
            }
        }
        // Full, root: 15 catalog files, not 19; attempted files are a separate denominator.
        let (_, json) = audit_json(src.path(), &["--mode", "full", "--recursive"]);
        assert_eq!(num(&json, "files_catalog"), 19);
        assert_eq!(num(&json, "files_attempted"), 11);
        assert_eq!(num(&json, "files_all_frames_ok"), 10);
        assert_eq!(num(&json, "files_failed"), 1);
        assert_eq!(num(&json, "files_not_target"), 8);
        assert_eq!(num(&json, "sample_subset_ok"), 0);
        // Inventory: no decoding, and the success column is not evaluated.
        let (_, json) = audit_json(src.path(), &["--recursive"]);
        assert!(!flag(&json, "ran"));
        assert!(!flag(&json, "decode_evaluated"));
        assert_eq!(num(&json, "all_frames_ok"), 0);
        assert_eq!(num(&json, "decode_not_run"), 3);
        // Full + limit: partial coverage; the sample is NOT a success.
        let (code, json) = audit_json(src.path(), &["--mode", "full", "--max-frames", "4"]);
        assert_eq!(code, 3);
        assert_eq!(num(&json, "sample_subset_ok"), 0);
        assert_eq!(num(&json, "files_sample_subset_ok"), 0);
        assert!(num(&json, "scope_partial") + num(&json, "untried") > 0);
    }

    fn status_text(dir: &std::path::Path) -> Option<String> {
        std::fs::read_to_string(dir.join(fsguard::STATUS)).ok()
    }

    #[test]
    fn write_failure_exits_1_without_valid_completion_marker() {
        let src = lost_middle_fixture();
        for failing in [fsguard::REPORT, fsguard::STATUS_TMP] {
            let outs = crate::demo::DemoDir::empty("lean-audit-out").unwrap();
            let out = outs.path().join("r");
            fsguard::FAIL_WRITE.with(|c| c.set(Some(failing)));
            let code = run(&[src.path().into(), out.clone().into()]);
            fsguard::FAIL_WRITE.with(|c| c.set(None));
            assert_eq!(code, 1, "{failing}");
            assert!(
                status_text(&out).is_none(),
                "{failing}: DURUM.txt must not be published"
            );
        }
        // Normal path: the marker is complete, the lengths are right, and no temporary file
        // remains.
        let outs = crate::demo::DemoDir::empty("lean-audit-out").unwrap();
        let out = outs.path().join("r");
        assert_eq!(run(&[src.path().into(), out.clone().into()]), 0);
        let st = status_text(&out).unwrap();
        assert!(
            st.starts_with("DURUM COMPLETED\nCIKIS 0\n") && st.ends_with("\nSON\n"),
            "{st}"
        );
        let json_len = std::fs::metadata(out.join(fsguard::JSON)).unwrap().len();
        assert!(st.contains(&format!("audit.json {json_len}\n")), "{st}");
        assert!(!out.join(fsguard::STATUS_TMP).exists());
    }

    /// Geometry rejections are diagnosed in inventory mode too; inventory does no pixel decoding
    /// and builds no volumes. The expectations were computed by hand in the fixture document
    /// (production code is not consulted).
    #[test]
    fn geometry_rejections_are_diagnosed_in_every_mode_without_coordinates() {
        let src = crate::fixture::geometry().unwrap();
        for mode in ["inventory", "sample", "full"] {
            let (code, j) = audit_json(src.path(), &["--mode", mode]);
            assert_eq!(code, 0, "{mode}");
            for (c, n) in [
                ("irregular_spacing", 2),
                ("missing_slices", 1),
                ("mixed_orientation", 1),
                ("non_volumetric", 1),
                ("pixels_color", 1),
                ("spacing_normal_varies", 1),
                ("spacing_inplane_nonlinear", 1),
                ("deviation_tol_over_20x", 1),
                ("deviation_tol_5_20x", 1),
                ("gap_majority_regular", 1),
                ("geometry_spacing", 3),
                ("geometry_orientation_or_shape", 1),
                ("role_or_single", 1),
                ("pixel_support", 1),
            ] {
                assert!(
                    j.contains(&format!("{{\"code\":\"{c}\",\"count\":{n}}}")),
                    "{mode} {c}"
                );
            }
            assert!(!j.contains("\"code\":\"inconsistent"), "{mode}");
            assert_eq!(num(&j, "candidates"), 10, "{mode}");
            assert_eq!(num(&j, "static_eligible"), 4, "{mode}");
            assert_eq!(num(&j, "rejected_stacks"), 6, "{mode}");
            assert_eq!(num(&j, "series_any_rejected"), 6, "{mode}");
            assert!(flag(&j, "volume_reconcile"), "{mode}");
            assert!(j.contains("\"volume_build_run\":false"), "{mode}");
            assert!(j.contains("\"product_stage\":\"11C\""), "{mode}");
            if mode == "inventory" {
                assert_eq!(num(&j, "frames_attempted"), 0);
                assert!(j.contains("\"decode_evaluated\":false"));
            }
            // No coordinates, UIDs or deviation values are carried.
            for bad in ["-100", "0.000001", "-5.1", "1.2.826", "0.984808"] {
                assert!(!j.contains(bad), "{mode} {bad}");
            }
        }
    }

    #[test]
    fn verify_volumes_needs_full_mode() {
        for m in ["inventory", "sample"] {
            assert!(
                p(&["a", "b", "--mode", m, "--verify-volumes"]).is_err(),
                "{m}"
            );
        }
        assert!(p(&["a", "b", "--verify-volumes"]).is_err());
        assert!(
            p(&["a", "b", "--mode", "full", "--verify-volumes"])
                .unwrap()
                .verify
        );
    }

    fn vv(json: &str, key: &str) -> u64 {
        let at = json.find("\"volume_verify\":").expect("volume_verify");
        num(&json[at..], key)
    }

    /// Geometry fixture (expectations by hand in the fixture document): 4 statically eligible, 1
    /// sheared; all of them are built.
    #[test]
    fn verify_builds_every_eligible_stack_and_old_commands_build_none() {
        let src = crate::fixture::geometry().unwrap();
        let (code, j) = audit_json(src.path(), &["--mode", "full", "--verify-volumes"]);
        assert_eq!(code, 0);
        for (k, n) in [
            ("static_eligible", 4),
            ("attempted", 4),
            ("passed", 4),
            ("failed", 0),
            ("interrupted", 0),
            ("shear_eligible", 1),
            ("shear_passed", 1),
            ("build_slices_decoded", 24),
            ("reference_reads", 12),
            ("sample_points_compared", 60),
        ] {
            assert_eq!(vv(&j, k), n, "{k}");
        }
        assert!(flag(&j, "verify_reconcile") && flag(&j, "volume_build_run"));
        // The 2D counts are not affected by the build: 6+6+6+6+6+6+7+6+3 gray slices + 1 color =
        // 53 frames.
        assert_eq!(num(&j, "frames_attempted"), 53);
        for bad in ["-100", "0.000001", "1.2.826", "0.984808"] {
            assert!(!j.contains(bad), "{bad}");
        }
        for mode in ["inventory", "sample", "full"] {
            let (_, j) = audit_json(src.path(), &["--mode", mode]);
            assert_eq!(vv(&j, "attempted"), 0, "{mode}");
            assert!(j.contains("\"volume_build_run\":false"), "{mode}");
            assert!(j.contains("\"requested\":false"), "{mode}");
        }
    }

    #[test]
    fn verify_cancel_mid_build_stops_and_starts_nothing_new() {
        let src = crate::fixture::geometry().unwrap();
        verify::TRIP_AFTER.with(|c| c.set(Some(2)));
        let (code, j) = audit_json(src.path(), &["--mode", "full", "--verify-volumes"]);
        verify::TRIP_AFTER.with(|c| c.set(None));
        assert_eq!(code, 4);
        assert!(j.contains("\"status\":\"CANCELLED\""));
        assert_eq!(vv(&j, "attempted"), 1);
        assert_eq!(vv(&j, "interrupted"), 1);
        assert_eq!(vv(&j, "passed"), 0);
        assert!(j.contains("{\"code\":\"stopped_before_start\",\"count\":3}"));
        assert!(j.contains("{\"code\":\"user_cancel\",\"count\":1}"));
        assert!(flag(&j, "verify_reconcile"));
    }

    #[test]
    fn verify_budget_rejection_is_a_finding_not_a_run_error() {
        let src = crate::fixture::geometry().unwrap();
        // Every volume is 64*64*6*2 = 49 152 bytes; a 32 KiB limit accepts none of them.
        verify::TEST_BUDGET.with(|c| c.set(Some(32 * 1024)));
        let (code, j) = audit_json(src.path(), &["--mode", "full", "--verify-volumes"]);
        verify::TEST_BUDGET.with(|c| c.set(None));
        assert_eq!(code, 0);
        assert_eq!(vv(&j, "attempted"), 4);
        assert_eq!(vv(&j, "failed"), 4);
        assert_eq!(vv(&j, "passed"), 0);
        assert!(j.contains("{\"code\":\"budget\",\"count\":4}"));
        assert!(flag(&j, "verify_reconcile"));
    }

    /// Audit fixture: the RLE series has a slice that is really corrupt; that stack never starts.
    #[test]
    fn verify_never_starts_a_stack_with_incomplete_decode() {
        let src = crate::fixture::audit().unwrap();
        let (code, j) = audit_json(src.path(), &["--mode", "full", "--verify-volumes"]);
        assert_eq!(code, 0);
        assert!(j.contains("{\"code\":\"decode_incomplete\",\"count\":1}"));
        assert_eq!(vv(&j, "attempted") + 1, vv(&j, "static_eligible"));
        assert!(flag(&j, "verify_reconcile"));
    }

    /// A masked cell of the shareable summary must not be recoverable by subtracting from the total
    /// (an earlier version showed "candidates 7 · eligible <5" next to unmasked parts).
    #[test]
    fn share_hides_totals_when_a_part_is_masked() {
        let src = crate::fixture::geometry().unwrap();
        let outs = crate::demo::DemoDir::empty("lean-audit-out").unwrap();
        let out = outs.path().join("r");
        let args: Vec<OsString> = vec![
            src.path().into(),
            out.clone().into(),
            "--mode".into(),
            "full".into(),
            "--verify-volumes".into(),
        ];
        assert_eq!(run(&args), 0);
        let share = std::fs::read_to_string(out.join(fsguard::SHARE)).unwrap();
        assert!(
            share.contains("candidate hidden · statically suitable <5"),
            "{share}"
        );
        assert!(!share.contains("candidate 10"), "{share}");
        for bad in ["-100", "1.2.826", "SAHTE", "0.984808"] {
            assert!(!share.contains(bad), "{bad}");
        }
    }
}
