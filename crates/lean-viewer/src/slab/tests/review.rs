use crate::slab::state::*;
use SlabEvent::*;
fn fresh() -> SlabState {
    SlabState::new(SlabConfig::new(SeriesKind::NonCt, 40., 400., 1., 100.)).unwrap()
}
#[test]
fn escape_rotation_should_restore_initial_flag() {
    let mut s = fresh();
    s.apply(SetFreeRotation(true)).unwrap();
    let start = s.snapshot();
    s.apply(PointerDown {
        button: PointerButton::Left,
    })
    .unwrap();
    s.apply(PointerMove {
        dx_px: 3.,
        dy_px: 2.,
    })
    .unwrap();
    s.apply(KeyPress(SlabKey::Escape)).unwrap();
    assert_eq!(
        s.snapshot().has_free_rotation_offset,
        start.has_free_rotation_offset
    );
}
#[test]
fn escape_rotation_should_preserve_preexisting_offset() {
    let mut s = fresh();
    s.apply(SetFreeRotation(true)).unwrap();
    s.apply(PointerDown {
        button: PointerButton::Left,
    })
    .unwrap();
    s.apply(PointerMove {
        dx_px: 4.,
        dy_px: 2.,
    })
    .unwrap();
    s.apply(PointerUp {
        button: PointerButton::Left,
    })
    .unwrap();
    s.apply(PointerDown {
        button: PointerButton::Left,
    })
    .unwrap();
    s.apply(PointerMove {
        dx_px: 3.,
        dy_px: 2.,
    })
    .unwrap();
    s.apply(KeyPress(SlabKey::Escape)).unwrap();
    assert!(s.snapshot().has_free_rotation_offset);
}
// Integration probe. A real host must correlate replies BEFORE dispatch,
// or the candidate API must accept a request token.
#[test]
fn late_mip_reply_should_not_change_minip() {
    let mut s = fresh();
    let Some(ExternalCommand::RequestAutoContrast(mip_request_id)) = s
        .apply(SelectPreset(WindowPreset::AutoContrast))
        .unwrap()
        .external
    else {
        panic!("expected MIP request token");
    };
    s.apply(SetMode(SlabMode::MinIp)).unwrap();
    let Some(ExternalCommand::RequestAutoContrast(minip_request_id)) = s
        .apply(SelectPreset(WindowPreset::AutoContrast))
        .unwrap()
        .external
    else {
        panic!("expected MinIP request token");
    };
    let current = s.snapshot().min_ip.window;
    let late = s.apply(ResolveAutoContrast {
        request_id: mip_request_id,
        level: 711.,
        width: 123.,
    });
    assert_eq!(late, Err(SlabError::InactiveAutoContrast));
    assert_eq!(s.snapshot().min_ip.window, current);

    let valid = s
        .apply(ResolveAutoContrast {
            request_id: minip_request_id,
            level: 310.,
            width: 620.,
        })
        .unwrap();
    let expected = WindowLevel::new(310., 620.).unwrap();
    assert_eq!(valid.window, Some(expected));
    assert_eq!(s.snapshot().min_ip.window, expected);
}
#[test]
fn inactive_preference_survives_temporary_thin_axis() {
    let mut s = fresh();
    s.apply(SetThickness(SlabThickness::Millimeters(30.)))
        .unwrap();
    s.apply(SetMode(SlabMode::MinIp)).unwrap();
    s.apply(SetOrientation {
        axis: AnatomicalAxis::Coronal,
        step_mm: 1.,
        max_mm: 6.,
    })
    .unwrap();
    s.apply(SetOrientation {
        axis: AnatomicalAxis::Axial,
        step_mm: 1.,
        max_mm: 100.,
    })
    .unwrap();
    s.apply(SetMode(SlabMode::Mip)).unwrap();
    assert_eq!(s.snapshot().mip.thickness, SlabThickness::Millimeters(30.));
}
