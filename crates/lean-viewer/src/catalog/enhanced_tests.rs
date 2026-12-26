//! Cards, names and exported files of Enhanced objects, through the real scan.

use std::sync::Arc;

use super::*;
use crate::demo::DemoDir;

#[path = "../../../lean-dicom/tests/support/enhanced.rs"]
mod enh;
use enh::{DYNAMIC_DIMENSIONS, Object, dynamic};

fn scan(files: &[Vec<u8>]) -> (DemoDir, Vec<Arc<Stack>>) {
    let mut dir = DemoDir::empty("lean-viewer-enhanced").expect("folder");
    for (k, bytes) in files.iter().enumerate() {
        dir.add(&format!("f{k}.dcm"), bytes).expect("file");
    }
    let token = CancellationToken::new();
    let c = crate::open::scan(dir.path(), true, true, &token, None, |_, _| {})
        .expect("scan")
        .expect("not cancelled");
    let stacks = c.studies.iter().flat_map(|s| s.stacks.clone()).collect();
    (dir, stacks)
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
