//! Cards, names and exported files of Enhanced objects, through the real scan.

use std::sync::Arc;

use super::*;
use crate::demo::DemoDir;

#[path = "../../../lean-dicom/tests/support/enhanced.rs"]
mod enh;
use enh::{DYNAMIC_DIMENSIONS, Object, dynamic};

fn scan(files: &[Vec<u8>]) -> (DemoDir, Vec<Arc<Stack>>) {
    let (dir, c) = catalog(files);
    let stacks = c.studies.iter().flat_map(|s| s.stacks.clone()).collect();
    (dir, stacks)
}

fn catalog(files: &[Vec<u8>]) -> (DemoDir, Catalog) {
    let mut dir = DemoDir::empty("lean-viewer-enhanced").expect("folder");
    for (k, bytes) in files.iter().enumerate() {
        dir.add(&format!("f{k}.dcm"), bytes).expect("file");
    }
    let token = CancellationToken::new();
    let c = crate::open::scan(dir.path(), true, true, &token, None, |_, _| {})
        .expect("scan")
        .expect("not cancelled");
    (dir, c)
}

/// Uncompressed RGB, five slices; the frame groups say `marked`.
fn color_map(series: u32, marked: &str) -> Object {
    let mut o = Object::mr(series, dynamic(16, 5, 1, 0), 16)
        .set((8, 0x16), enh::text("UI", "1.2.840.10008.5.1.4.1.1.4.3"))
        .set((8, 0x9205), enh::text("CS", "TRUE_COLOR"))
        .set(
            (0x20, 0xE),
            enh::text("UI", format!("{}.91{series:02}", enh::ROOT)),
        )
        .set((0x28, 2), enh::us(3))
        .set((0x28, 4), enh::text("CS", "RGB"))
        .set((0x28, 6), enh::us(0))
        .set((0x28, 0x100), enh::us(8))
        .set((0x28, 0x101), enh::us(8))
        .set((0x28, 0x102), enh::us(7));
    o.shared[0].remove(&enh::TRANSFORM);
    let kind = enh::one([((8, 0x9205), enh::text("CS", marked))]);
    o.shared[0].insert((0x18, 0x9226), kind);
    for (k, f) in o.frames.iter_mut().enumerate() {
        f.groups.remove(&enh::TRANSFORM);
        f.pixels = vec![0x4020 + k as u16; 16 * 16 * 3 / 2];
    }
    o
}

/// A color map is a verified stack of slices beside the gray series of its study: no clip, no
/// volume, one file to export. The wrong Pixel Presentation of its frames is said, once.
#[test]
fn a_color_map_is_a_stack_of_slices_and_gives_no_volume() {
    let gray = Object::mr(1, dynamic(16, 5, 1, 0), 16);
    let marked = lean_index::model::COLOR_MARKED_GRAY;
    for (kind, noted) in [("MONOCHROME", true), ("TRUE_COLOR", false)] {
        let (_dir, c) = catalog(&[gray.build(), color_map(2, kind).build()]);
        let all: Vec<_> = c.index.candidates().collect();
        assert!((all.iter()).all(|c| c.class == lean_index::StackClass::RegularVolumeCandidate));
        let stacks = &c.studies[0].stacks;
        assert_eq!(stacks.len(), 2);
        let s = &stacks[1];
        assert!(s.displayable && !s.clip && s.slices.len() == 5);
        assert!(s.slices.iter().all(|s| s.plane.is_some()));
        assert_eq!(s.warnings().contains(&marked), noted);
        assert_eq!(
            s.notes.iter().filter(|n| **n == marked).count(),
            usize::from(noted)
        );
        assert_eq!(crate::app::sources_of(stacks, Some(1)).len(), 1);
        let refused = |k: usize| {
            let key = stacks[k].volume.as_ref().expect("key");
            lean_series_volume::assess(&c.index, key).err()
        };
        assert_eq!(refused(0), None);
        assert!(matches!(
            refused(1),
            Some(lean_series_volume::Rejection::UnsupportedPixels(_))
        ));
        assert_eq!(refusals(&c.index, None), None);
    }
}

/// What is not shown says why: a fixed sentence, for one file or counted over the folder.
#[test]
fn the_reason_of_a_refused_file_reaches_the_user() {
    let icc = |n| color_map(n, "TRUE_COLOR").set((0x28, 0x2000), enh::Val::Bytes("OB", vec![1, 2]));
    let legacy = Object::mr(3, dynamic(16, 2, 1, 0), 16)
        .set((8, 0x16), enh::text("UI", "1.2.840.10008.5.1.4.1.1.4.4"));
    let (dir, c) = catalog(&[icc(1).build(), icc(2).build(), legacy.build()]);
    assert!(
        c.studies
            .iter()
            .flat_map(|s| &s.stacks)
            .all(|s| !s.displayable)
    );
    assert_eq!(
        refusals(&c.index, None).as_deref(),
        Some(
            "color with an ICC profile is not supported (2 files); Legacy Converted Enhanced MR is \
             not supported (1 file)"
        )
    );
    let one = crate::open::canonical(&dir.path().join("f1.dcm"));
    assert_eq!(
        refusals(&c.index, Some(&one)).as_deref(),
        Some("color with an ICC profile is not supported")
    );
}

/// The card does not depend on the series number, on the preference or on a trusted patient.
#[test]
fn an_object_with_phases_is_one_card_that_is_never_one_list() {
    let o = Object::ct(1, dynamic(16, 30, 4, 7), 16).dimensions(&DYNAMIC_DIMENSIONS);
    let (_dir, stacks) = scan(&[o.build()]);
    assert_eq!(stacks.len(), 4);
    for (trusted, on) in [(true, true), (true, false), (false, false)] {
        let cards = cards(&stacks, trusted, on);
        assert_eq!(cards.list.len(), 1);
        let card = &cards.list[0];
        let groups = card.enhanced.as_ref().expect("groups");
        assert_eq!(groups.count, "30 slices × 4 phases");
        assert_eq!(groups.part, ("phase", "phases"));
        let names: Vec<String> = card.plans.iter().map(Plan::shown).collect();
        assert_eq!(names, ["Phase 1", "Phase 2", "Phase 3", "Phase 4"]);
        assert!((0..4).all(|k| cards.of(k) == Some(card)));
    }
    // A window opened from a phase has the phase in its title.
    assert!(
        stacks[1].label.ends_with(" · Phase 2"),
        "{}",
        stacks[1].label
    );
    // Every frame of the file exactly once, and every key has its own frame.
    let mut frames: Vec<u32> = (stacks.iter())
        .flat_map(|s| s.slices.iter().map(|s| s.key.frame))
        .collect();
    frames.sort_unstable();
    assert_eq!(frames, (0..120).collect::<Vec<_>>());
    assert_eq!(stacks[2].object.frames, 120);
}

/// One phase is chosen: the file is listed once, also when the study is exported.
#[test]
fn a_phase_is_exported_as_the_whole_file_and_only_once() {
    let o = |n| Object::ct(n, dynamic(16, 5, 3, 0), 16).dimensions(&DYNAMIC_DIMENSIONS);
    let (_dir, stacks) = scan(&[o(1).build(), o(2).build()]);
    assert_eq!(stacks.len(), 6);
    assert_eq!(crate::app::sources_of(&stacks, Some(1)).len(), 1);
    assert_eq!(crate::app::sources_of(&stacks, None).len(), 2);
}

/// The other parts of a divided object go with the chosen one.
#[test]
fn parts_of_one_object_are_exported_together() {
    let all = dynamic(16, 3, 2, 0);
    // Part 1 has phase 1 only, part 2 phase 2 only.
    let (one, two): (Vec<_>, Vec<_>) = (all.into_iter().enumerate()).partition(|(i, _)| i % 2 == 0);
    let part = |n: u32, f: Vec<(usize, enh::Frame)>| {
        Object::ct(n, f.into_iter().map(|f| f.1).collect(), 16)
            .dimensions(&DYNAMIC_DIMENSIONS)
            .concatenation(1, n as u16, 2, (n - 1) * 3, 6)
            .build()
    };
    let (_dir, stacks) = scan(&[part(1, one), part(2, two)]);
    assert_eq!(stacks.len(), 2);
    assert_eq!(crate::app::sources_of(&stacks, Some(0)).len(), 2);
}
