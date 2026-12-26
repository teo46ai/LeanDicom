//! `--scan-report folder report.txt`: without opening a window, writes the cards of a folder and
//! the stored-pixel digest of every displayable slice, using the same scan (`open::scan`) and the
//! same decode engine as the interface. It serves to compare local trial copies with the same
//! synthetic sample. No file path, UID or personal information is written to the report: only the
//! card number, state, slice index, digest and error class. The folder is used read-only. It is
//! more than a catalog: every displayable slice is really decoded by the engine, and the digest of
//! the stored pixels is compared with the first displayable card. The report is written only to a
//! new file (`save`). It has a `jpeg-baseline` build line and a ` lossy` mark on lossy (`.50`)
//! slices. File and frame counts are separate per study; a clip card has `files=1 frames=N` and
//! rows `frame k`; in a clip every frame is decoded separately and success is counted only over the
//! frames that were tried (`decoded frames: a/N`); clips are not compared with the first card. A
//! frame with (0028,2110)=01 has ` lossy-history`. A color frame has ` color=<layout>`; the digest
//! covers all RGB channels and the frame index.

use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use lean_decode::{DecodeConfig, Engine, FrameRequest, SeriesTag, ViewportId};
use lean_dicom::PixelBuffer;
use lean_index::CancellationToken;
use lean_resources::{ByteCount, ResourceLimits, ResourceManager, ResourcePriority};

/// FNV-1a over the sample type and the values (little-endian). For a color frame the type tag 5,
/// the frame index (LE) and all RGB channels are digested together (the gray digest contract does
/// not change).
fn digest(p: &PixelBuffer, frame: u32) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut eat = |tag: u8, bytes: &mut dyn Iterator<Item = u8>| {
        for b in std::iter::once(tag).chain(bytes) {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01B3);
        }
    };
    match p {
        PixelBuffer::U8(v) => eat(1, &mut v.iter().copied()),
        PixelBuffer::I8(v) => eat(2, &mut v.iter().map(|&x| x as u8)),
        PixelBuffer::U16(v) => eat(3, &mut v.iter().flat_map(|x| x.to_le_bytes())),
        PixelBuffer::I16(v) => eat(4, &mut v.iter().flat_map(|x| x.to_le_bytes())),
        PixelBuffer::Rgb8(v) => eat(
            5,
            &mut frame.to_le_bytes().into_iter().chain(v.iter().copied()),
        ),
    }
    h
}

/// Produces the report. `Err`: the scan could not be made (the text contains no path).
pub fn run(dir: &Path) -> Result<String, String> {
    let token = CancellationToken::new();
    let catalog = super::open::scan(dir, false, false, &token, None, |_, _| {})?
        .ok_or_else(|| "the scan was cancelled".to_string())?;
    let manager = ResourceManager::new(ResourceLimits::new(ByteCount::gib(1)));
    let engine =
        Engine::new(DecodeConfig::default(), manager).map_err(|e| format!("engine: {e}"))?;
    let view = engine.viewport(ViewportId(0));
    let mut out = String::new();
    let _ = writeln!(
        out,
        "jpeg-lossless build: {}",
        if cfg!(feature = "jpeg-lossless") {
            "on"
        } else {
            "off"
        }
    );
    let _ = writeln!(
        out,
        "jpeg-baseline build: {}",
        if cfg!(feature = "jpeg-baseline") {
            "on"
        } else {
            "off"
        }
    );
    let _ = writeln!(
        out,
        "jpeg-color build: {}",
        if cfg!(feature = "jpeg-color") {
            "on"
        } else {
            "off"
        }
    );
    for (name, on) in [
        ("jpeg-ls", cfg!(feature = "jpeg-ls")),
        ("jpeg-2000", cfg!(feature = "jpeg-2000")),
    ] {
        let _ = writeln!(out, "{name} build: {}", if on { "on" } else { "off" });
    }
    let _ = writeln!(out, "studies: {}", catalog.studies.len());
    for (s, study) in catalog.studies.iter().enumerate() {
        let mut first: Option<Vec<Option<u64>>> = None;
        let mut files: Vec<&Path> = study
            .stacks
            .iter()
            .flat_map(|st| st.slices.iter().map(|x| &*x.key.path))
            .collect();
        files.sort_unstable();
        files.dedup();
        let frames: usize = study.stacks.iter().map(|st| st.slices.len()).sum();
        let _ = writeln!(out, "study {s}: files={} frames={frames}", files.len());
        for (i, stack) in study.stacks.iter().enumerate() {
            let notes = stack.notes.join(", ");
            let count = if stack.clip {
                format!("files=1\tframes={}", stack.slices.len())
            } else {
                format!("slices={}", stack.slices.len())
            };
            // A card title can be free text (SeriesDescription); only the series number goes into
            // the report.
            let neutral = stack.number.map_or_else(
                || "Series (unnumbered)".to_string(),
                |n| format!("Series {n}"),
            );
            let _ = writeln!(
                out,
                "card {s}.{i}\t{neutral}\tdisplayable={}\t{count}\tnotes={notes}",
                stack.displayable,
            );
            if !stack.displayable {
                continue;
            }
            let mut sums = Vec::new();
            for (k, slice) in stack.slices.iter().enumerate() {
                let outcome = view
                    .request(
                        FrameRequest::new(slice.key.clone(), SeriesTag(i as u64 + 1)),
                        ResourcePriority::Interactive,
                    )
                    .wait(Duration::from_secs(30));
                let line = match outcome.map(|o| o.result) {
                    Some(Ok(frame)) => {
                        let d = digest(&frame.pixels().to_pixel_buffer(), frame.key().frame);
                        sums.push(Some(d));
                        // A frame decoded from a lossy source is marked separately.
                        let lossy = if frame.lossy() { " lossy" } else { "" };
                        let recorded = if frame.lossy_recorded() {
                            " lossy-history"
                        } else {
                            ""
                        };
                        // Source layout of a color frame (the RGB after conversion is digested).
                        let color = frame
                            .format()
                            .color_layout()
                            .map(|l| format!(" color={}", l.label().replace(' ', "-")))
                            .unwrap_or_default();
                        format!("ok {d:016x}{lossy}{recorded}{color}")
                    }
                    Some(Err(e)) => {
                        sums.push(None);
                        format!("error {e}")
                    }
                    None => {
                        sums.push(None);
                        "error timeout".into()
                    }
                };
                let unit = if stack.clip { "frame" } else { "slice" };
                let _ = writeln!(out, "  {unit} {k}\t{line}");
            }
            if stack.clip {
                let ok = sums.iter().filter(|d| d.is_some()).count();
                let _ = writeln!(out, "  decoded frames: {ok}/{}", sums.len());
                continue;
            }
            match &first {
                None => first = Some(sums),
                Some(base) => {
                    let same = base
                        .iter()
                        .zip(&sums)
                        .filter(|(a, b)| a.is_some() && a == b)
                        .count();
                    let _ = writeln!(
                        out,
                        "  same as the first displayable card: {same}/{} slices",
                        base.len().max(sums.len())
                    );
                }
            }
        }
    }
    engine.shutdown();
    Ok(out)
}

/// The report is written only to a NEW file. The target is opened atomically with `create_new` (an
/// existing file, a hard / symbolic link to the same file, or a dangling link is rejected); there
/// is no check-then-truncate. If writing fails, only the file created by this call is deleted. The
/// file is created after the scan has finished, so it does not get mixed into the input. The error
/// text contains no path.
fn save(report: &Path, text: &str) -> Result<(), String> {
    use std::io::Write as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(report)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                "the report target already exists; it is not overwritten, give a new file name"
                    .to_string()
            } else {
                format!("the report could not be created: {}", e.kind())
            }
        })?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    written.map_err(|e| {
        let _ = std::fs::remove_file(report);
        format!("the report could not be written: {}", e.kind())
    })
}

pub fn write(args: &[std::ffi::OsString]) -> std::process::ExitCode {
    use std::process::ExitCode;
    let [dir, report] = args else {
        eprintln!("--scan-report folder new_report.txt");
        return ExitCode::from(2);
    };
    let report = Path::new(report);
    // An early warning (before a long scan); the real protection is the `create_new` inside `save`.
    if report.symlink_metadata().is_ok() {
        eprintln!("the report target already exists; it is not overwritten, give a new file name");
        return ExitCode::FAILURE;
    }
    match run(Path::new(dir)).and_then(|text| save(report, &text)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn p57_report_matches_the_build_and_carries_no_path() {
        let dir = crate::fixture::p57().expect("fixture");
        let text = run(dir.path()).expect("rapor");
        let on = cfg!(feature = "jpeg-lossless");
        let shown = text.matches("displayable=true").count();
        assert_eq!(shown, if on { 3 } else { 1 }, "{text}");
        let same = format!(
            "same as the first displayable card: {0}/{0} slices",
            crate::fixture::RLE_SLICES
        );
        assert_eq!(
            text.matches(&same).count(),
            if on { 2 } else { 0 },
            "{text}"
        );
        let folder = dir.path().to_string_lossy();
        assert!(!text.contains(folder.as_ref()) && !text.contains(".dcm"));
        assert!(!text.contains("1.2.826"), "no UID");
    }

    /// `.50` cards are displayable only in the `jpeg-baseline` build; decoded slices carry the "
    /// lossy" mark, native twins have no mark, and their digests equal the twin on the first card.
    #[test]
    fn p50_report_marks_lossy_slices_and_matches_the_build() {
        let dir = crate::fixture::p50().expect("fixture");
        let text = run(dir.path()).expect("rapor");
        let on = cfg!(feature = "jpeg-baseline");
        assert!(text.contains(if on {
            "jpeg-baseline build: on"
        } else {
            "jpeg-baseline build: off"
        }));
        let shown = text.matches("displayable=true").count();
        assert_eq!(shown, if on { 5 } else { 2 }, "{text}");
        let lossy = text.matches(" lossy\n").count();
        // Series 2 (8), series 4 (4), the two intact slices of series 5.
        assert_eq!(lossy, if on { 8 + 4 + 2 } else { 0 }, "{text}");
        let same = format!(
            "same as the first displayable card: {0}/{0} slices",
            crate::fixture::P50_SLICES
        );
        assert_eq!(text.matches(&same).count(), usize::from(on), "{text}");
        assert!(!text.contains("1.2.826"), "no UID");
    }

    /// File and frame counts are separate; in a clip every frame is decoded, and success is counted
    /// over the frames that were tried.
    #[test]
    fn mf_report_counts_files_and_frames_separately() {
        let dir = crate::fixture::mf().expect("fixture");
        let text = run(dir.path()).expect("rapor");
        // 3 single + 2 clips + the 16-bit clip + the clip outside the profile + 6 slices = 13
        // files; 3+9+8+6+4+6 = 36 frames.
        assert!(text.contains("study 0: files=13 frames=36"), "{text}");
        // The report has only the series number instead of the card name (no free text is written).
        assert!(
            text.contains("\tSeries 1\tdisplayable=true\tfiles=1\tframes=9"),
            "{text}"
        );
        assert!(text.contains("  decoded frames: 9/9"));
        assert!(text.contains("  decoded frames: 8/8"));
        assert!(text.contains("  decoded frames: 6/6"));
        assert_eq!(text.matches(" lossy-history\n").count(), 8, "{text}");
        assert!(
            !text.contains(" lossy\n"),
            "a native clip is not marked as JPEG"
        );
        // A clip outside the profile is not displayed; a corrupt slice stays an error and is not
        // generalized.
        assert!(text.contains("\tSeries 3\tdisplayable=false\tfiles=1\tframes=4"));
        assert_eq!(text.matches("  slice 3\terror").count(), 1, "{text}");
        assert!(!text.contains("1.2.826"), "no UID");
    }

    #[test]
    fn color_report_marks_layouts_and_digests_all_channels() {
        let dir = crate::fixture::color().expect("fixture");
        let text = run(dir.path()).expect("rapor");
        // 6 gray slices + 4 cards + 2 clips + 2 out of scope = 14 files; 6+4+8+6+2 = 26 frames.
        assert!(text.contains("study 0: files=14 frames=26"), "{text}");
        let digest_of = |layout: &str| -> Vec<&str> {
            text.lines()
                .filter(|l| l.ends_with(&format!(" color={layout}")))
                .map(|l| l.split_whitespace().nth(3).unwrap_or(""))
                .collect()
        };
        let rgb = digest_of("RGB");
        let planar = digest_of("RGB-planar");
        // RGB card (1) + 7.4 clip (8 frames).
        assert_eq!(rgb.len(), 9, "{text}");
        // The planar and the interleaved RGB card give the same pixels: the digest covers all
        // channels.
        assert_eq!(planar, [rgb[0]]);
        assert_eq!(digest_of("YBR_FULL-planar").len(), 1);
        // 422: card (1) + US clip (6 frames).
        assert_eq!(digest_of("YBR_FULL_422").len(), 7);
        // In a clip the frame identity goes into the digest: the frames differ from each other.
        let frames: std::collections::BTreeSet<_> = rgb[1..].iter().collect();
        assert_eq!(frames.len(), 8);
        assert!(text.contains("  decoded frames: 8/8"));
        assert!(text.contains("  decoded frames: 6/6"));
        assert_eq!(text.matches("displayable=false").count(), 2, "{text}");
        // The gray contract does not change: gray slices have no color tag.
        assert_eq!(text.matches(" color=").count(), 1 + 8 + 1 + 1 + 7);
        assert!(!text.contains("1.2.826"), "no UID");
    }

    /// A new target is written; an existing user file, the scanned source DICOM and a hard link to
    /// it are not overwritten, the exit code is non-zero, and the source bytes do not change.
    #[test]
    fn report_goes_only_to_a_new_file_and_never_overwrites() {
        use std::ffi::OsString;
        let dir = crate::fixture::p57().expect("fixture");
        struct Out(std::path::PathBuf);
        impl Out {
            fn path(&self) -> &Path {
                &self.0
            }
        }
        impl Drop for Out {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let out =
            Out(std::env::temp_dir().join(format!("ld-10d1-rapor-{}-{nanos}", std::process::id())));
        std::fs::create_dir(out.path()).expect("temporary");
        let args = |report: &Path| [OsString::from(dir.path()), report.as_os_str().to_owned()];

        let fresh = out.path().join("yeni.txt");
        assert_eq!(write(&args(&fresh)), std::process::ExitCode::SUCCESS);
        assert!(
            std::fs::read_to_string(&fresh)
                .unwrap()
                .starts_with("jpeg-lossless")
        );
        // The same path a second time: the first report is kept.
        let first = std::fs::read(&fresh).unwrap();
        assert_eq!(write(&args(&fresh)), std::process::ExitCode::FAILURE);
        assert_eq!(std::fs::read(&fresh).unwrap(), first);

        let user = out.path().join("kullanici.txt");
        std::fs::write(&user, b"kullanici verisi").unwrap();
        assert_eq!(write(&args(&user)), std::process::ExitCode::FAILURE);
        assert_eq!(std::fs::read(&user).unwrap(), b"kullanici verisi");

        let source = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|x| x == "dcm"))
            .expect("kaynak");
        let before = std::fs::read(&source).unwrap();
        assert_eq!(write(&args(&source)), std::process::ExitCode::FAILURE);
        let alias = out.path().join("baska-ad.txt");
        std::fs::hard_link(&source, &alias).expect("hard link");
        assert_eq!(write(&args(&alias)), std::process::ExitCode::FAILURE);
        // Even if the early check is skipped (a race), the real protection gives the same result.
        assert!(save(&alias, "x").is_err() && save(&source, "x").is_err());
        assert_eq!(std::fs::read(&source).unwrap(), before);

        // A target that cannot be created: no file is left behind.
        let missing = out.path().join("yok").join("r.txt");
        assert_eq!(write(&args(&missing)), std::process::ExitCode::FAILURE);
        assert!(!missing.exists());
    }
}
