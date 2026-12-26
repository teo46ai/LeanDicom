//! DicomFirst selects the first VALID pair; an explicitly requested invalid pair is not skipped;
//! the description text is masked.
mod common;
use common::*;
use lean_pixel::Curve;

fn frame(rig: &Rig, name: &str, w: Vec<(f64, f64)>, ex: Vec<&'static str>) -> FrameHandle {
    let mut s = Spec::new(2, 2, 16, 16, false);
    s.slope = Some(1.0);
    s.intercept = Some(0.0);
    s.windows = w;
    s.explanations = ex;
    rig.decode(name, &s.build(&[0, 1, 2, 3]))
}

fn plan(
    rig: &Rig,
    f: &FrameHandle,
    src: WindowSource,
    curve: Curve,
) -> Result<(f64, f64), RenderError> {
    let o = RenderOptions {
        window: src,
        curve: Some(curve),
        ..Default::default()
    };
    rig.renderer
        .plan(f, &o, &RenderCancellation::new())
        .map(|(p, _)| (p.window().center, p.window().width))
}

#[test]
fn dicom_first_skips_invalid_leading_pairs() {
    let rig = Rig::new("pre-first");
    // However, for LINEAR, w=0.5 and w=0 are invalid (w ≥ 1 is required).
    let f = frame(
        &rig,
        "a.dcm",
        vec![(10.0, 0.0), (20.0, 0.5), (40.0, 400.0), (50.0, 100.0)],
        vec![],
    );
    assert_eq!(
        plan(&rig, &f, WindowSource::DicomFirst, Curve::Linear),
        Ok((40.0, 400.0))
    );
    // For LINEAR_EXACT, w=0.5 is valid: the second pair is the first valid one.
    assert_eq!(
        plan(&rig, &f, WindowSource::DicomFirst, Curve::LinearExact),
        Ok((20.0, 0.5))
    );
    // An explicitly requested invalid pair is not skipped.
    assert!(matches!(
        plan(&rig, &f, WindowSource::DicomPreset(0), Curve::Linear),
        Err(RenderError::InvalidWindow(_))
    ));
    assert!(matches!(
        plan(&rig, &f, WindowSource::DicomPreset(1), Curve::Linear),
        Err(RenderError::InvalidWindow(_))
    ));
    assert_eq!(
        plan(&rig, &f, WindowSource::DicomPreset(2), Curve::Linear),
        Ok((40.0, 400.0))
    );
    assert_eq!(
        plan(&rig, &f, WindowSource::DicomPreset(9), Curve::Linear),
        Err(RenderError::InvalidPreset { index: 9, count: 4 })
    );
    // All invalid: error (no silent correction).
    let bad = frame(&rig, "b.dcm", vec![(1.0, 0.0), (2.0, -5.0)], vec![]);
    assert!(matches!(
        plan(&rig, &bad, WindowSource::DicomFirst, Curve::LinearExact),
        Err(RenderError::InvalidWindow(_))
    ));
}

#[test]
fn explanation_keeps_free_text_type_with_masked_debug() {
    let rig = Rig::new("pre-expl");
    let f = frame(
        &rig,
        "e.dcm",
        vec![(40.0, 400.0), (100.0, 200.0)],
        vec!["Soft Tissue", "Bone window"],
    );
    let presets = dicom_presets(f.display()).unwrap();
    assert_eq!(presets.len(), 2);
    let text = presets[0].explanation.as_ref().expect("description");
    // Text is decoded only with explicit access.
    assert!(text.as_str().contains("Soft"));
    let dbg = format!("{presets:?}");
    assert!(
        !dbg.contains("Soft") && !dbg.contains("Bone"),
        "Debug leaked: {dbg}"
    );
}
