use crate::slab::state::{
    ActivePreset, AnatomicalAxis, CtPreset, EngineDepth, EntryResolution, ExternalCommand,
    FallbackReason, GestureKind, InputModifiers, OrientationChange, PointerButton,
    ProjectionDemand, ProjectionTarget, ReferenceEntryTarget, SeriesKind, SlabConfig, SlabError,
    SlabEvent, SlabKey, SlabMode, SlabState, SlabThickness, SliceMotion, TransformChange,
    UserNotice, WindowLevel, WindowPreset,
};

#[test]
fn k01_verified_ct_entry_and_fallback() {
    // When 3D capability is available: reference target is 3D, resolution requests external 3D.
    let mut with_3d = SlabState::new(
        SlabConfig::new(SeriesKind::VerifiedHuCt, 40.0, 400.0, 1.0, 120.0)
            .with_three_d_available(true),
    )
    .expect("valid verified CT config with 3D");

    assert_eq!(
        with_3d.entry_decision().reference_target,
        ReferenceEntryTarget::ThreeD
    );
    assert_eq!(
        with_3d.entry_decision().resolution,
        EntryResolution::OpenThreeD
    );

    let req_3d = with_3d
        .apply(SlabEvent::RequestThreeD)
        .expect("3D request succeeds");
    assert_eq!(req_3d.external, Some(ExternalCommand::OpenThreeD));
    assert_eq!(req_3d.notice, None);

    // When 3D capability is absent: reference target is still 3D, resolution explicitly falls back to slab MIP.
    let mut without_3d = SlabState::new(
        SlabConfig::new(SeriesKind::VerifiedHuCt, 40.0, 400.0, 1.0, 120.0)
            .with_three_d_available(false),
    )
    .expect("valid verified CT config without 3D");

    assert_eq!(
        without_3d.entry_decision().reference_target,
        ReferenceEntryTarget::ThreeD
    );
    assert_eq!(
        without_3d.entry_decision().resolution,
        EntryResolution::FallbackToSlabMip(FallbackReason::ThreeDUnavailable)
    );
    assert_eq!(without_3d.snapshot().active_mode, SlabMode::Mip);

    // Requesting 3D from MinIP when 3D is absent notifies user and falls back to slab MIP.
    without_3d
        .apply(SlabEvent::SetMode(SlabMode::MinIp))
        .expect("switch to MinIP");
    let fallback_fx = without_3d
        .apply(SlabEvent::RequestThreeD)
        .expect("3D fallback");
    assert_eq!(
        fallback_fx.notice,
        Some(UserNotice::ThreeDUnavailableFallbackToMip)
    );
    assert_eq!(fallback_fx.external, None);
    assert_eq!(without_3d.snapshot().active_mode, SlabMode::Mip);
}

#[test]
fn k02_unverified_ct_defaults_and_no_ct_presets() {
    let mut state = SlabState::new(
        SlabConfig::new(SeriesKind::UnverifiedCt, 60.0, 300.0, 1.0, 100.0)
            .with_three_d_available(true),
    )
    .expect("valid unverified CT config");

    // Unverified CT directly prefers slab MIP even when 3D capability exists (S28b / MIP-CAL-01).
    assert_eq!(
        state.entry_decision().reference_target,
        ReferenceEntryTarget::SlabMip
    );
    assert_eq!(
        state.entry_decision().resolution,
        EntryResolution::OpenSlabMip
    );

    let snap = state.snapshot();
    assert_eq!(snap.active_mode, SlabMode::Mip);
    assert_eq!(snap.mip.window.level(), 60.0);
    assert_eq!(snap.mip.window.width(), 300.0);
    // MinIP also starts at series L60 W300 (does NOT apply -600/1500).
    assert_eq!(snap.min_ip.window.level(), 60.0);
    assert_eq!(snap.min_ip.window.width(), 300.0);
    assert_eq!(
        snap.available_presets(),
        &[WindowPreset::SeriesWindow, WindowPreset::Custom]
    );

    let before = state.clone();
    let err = state.apply(SlabEvent::SelectPreset(WindowPreset::Ct(CtPreset::Angio)));
    assert_eq!(err, Err(SlabError::PresetNotAllowedForSeries));
    assert_eq!(state, before);
}

#[test]
fn k03_non_ct_auto_contrast_external_request() {
    let mut state = SlabState::new(SlabConfig::new(SeriesKind::NonCt, 500.0, 1000.0, 1.5, 90.0))
        .expect("valid non-CT config");

    assert_eq!(
        state.entry_decision().reference_target,
        ReferenceEntryTarget::ThreeD
    );
    assert_eq!(
        state.snapshot().available_presets(),
        &[
            WindowPreset::SeriesWindow,
            WindowPreset::AutoContrast,
            WindowPreset::Custom
        ]
    );

    // CT presets are rejected on NonCt.
    assert_eq!(
        state.apply(SlabEvent::SelectPreset(WindowPreset::Ct(
            CtPreset::LungNodule
        ))),
        Err(SlabError::PresetNotAllowedForSeries)
    );

    // Selecting AutoContrast delegates pixel calculation to host without mutating window or projecting.
    let fx = state
        .apply(SlabEvent::SelectPreset(WindowPreset::AutoContrast))
        .expect("auto contrast request");
    let Some(ExternalCommand::RequestAutoContrast(request_id)) = fx.external else {
        panic!("expected RequestAutoContrast with request_id");
    };
    assert_eq!(request_id.mode(), SlabMode::Mip);
    assert_eq!(request_id.sequence(), 1);
    assert_eq!(fx.window, None);
    assert!(!fx.needs_projection());
    assert_eq!(state.snapshot().mip.preset, ActivePreset::AutoContrast);
    assert!(state.snapshot().mip.preset_selected);
    assert_eq!(state.snapshot().mip.window.level(), 500.0);
    assert_eq!(state.snapshot().mip.window.width(), 1000.0);

    // Host resolves computed auto-contrast window without turning preset into Custom.
    let resolved = state
        .apply(SlabEvent::ResolveAutoContrast {
            request_id,
            level: 420.0,
            width: 840.0,
        })
        .expect("resolve auto contrast");
    assert_eq!(
        resolved.window,
        Some(WindowLevel::new(420.0, 840.0).expect("valid window"))
    );
    assert!(!resolved.needs_projection());
    assert_eq!(state.snapshot().mip.preset, ActivePreset::AutoContrast);
}

#[test]
fn k04_verified_ct_minip_initial_window_and_thickness() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        350.0,
        1.0,
        150.0,
    ))
    .expect("valid verified CT");

    let fx = state
        .apply(SlabEvent::SetMode(SlabMode::MinIp))
        .expect("switch to MinIP");

    let snap = state.snapshot();
    assert_eq!(snap.active_mode, SlabMode::MinIp);
    assert_eq!(snap.min_ip.window.level(), -600.0);
    assert_eq!(snap.min_ip.window.width(), 1500.0);
    assert_eq!(snap.min_ip.thickness, SlabThickness::Millimeters(20.0));

    assert_eq!(
        fx.window,
        Some(WindowLevel::new(-600.0, 1500.0).expect("valid window"))
    );
    assert_eq!(
        fx.projection,
        ProjectionDemand::Required(ProjectionTarget::Slab {
            mode: SlabMode::MinIp,
            depth: EngineDepth::Millimeters(20.0),
        })
    );
}

#[test]
fn k05_independent_mip_and_minip_presets() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        120.0,
    ))
    .expect("valid verified CT");

    state
        .apply(SlabEvent::SelectPreset(WindowPreset::Ct(CtPreset::Angio)))
        .expect("select MIP Angio");

    state
        .apply(SlabEvent::SetMode(SlabMode::MinIp))
        .expect("switch to MinIP");
    state
        .apply(SlabEvent::SelectPreset(WindowPreset::Ct(
            CtPreset::Emphysema,
        )))
        .expect("select MinIP Emphysema");

    let back_fx = state
        .apply(SlabEvent::SetMode(SlabMode::Mip))
        .expect("return to MIP");

    let snap = state.snapshot();
    assert_eq!(snap.active_mode, SlabMode::Mip);
    assert_eq!(snap.mip.window.level(), 200.0);
    assert_eq!(snap.mip.window.width(), 700.0);
    assert_eq!(snap.mip.preset, ActivePreset::Ct(CtPreset::Angio));
    assert_eq!(snap.mip.suggested_thickness_mm, Some(15.0));

    // MinIP retains its own Emphysema settings independently.
    assert_eq!(snap.min_ip.window.level(), -850.0);
    assert_eq!(snap.min_ip.window.width(), 700.0);
    assert_eq!(snap.min_ip.preset, ActivePreset::Ct(CtPreset::Emphysema));
    assert_eq!(snap.min_ip.suggested_thickness_mm, Some(5.0));

    assert_eq!(
        back_fx.window,
        Some(WindowLevel::new(200.0, 700.0).expect("valid window"))
    );
    assert!(back_fx.needs_projection());
}

#[test]
fn k06_preset_suggestion_deferred_until_apply() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid verified CT");

    assert!(!state.snapshot().mip.preset_selected);
    assert_eq!(
        state.snapshot().mip.thickness,
        SlabThickness::Millimeters(20.0)
    );

    // Selecting Angio updates W/L and exposes suggestion 15 mm, but thickness stays 20 mm (S43).
    let select_fx = state
        .apply(SlabEvent::SelectPreset(WindowPreset::Ct(CtPreset::Angio)))
        .expect("select Angio");
    assert!(!select_fx.needs_projection());
    assert_eq!(
        select_fx.window,
        Some(WindowLevel::new(200.0, 700.0).expect("valid window"))
    );
    assert!(state.snapshot().mip.preset_selected);
    assert_eq!(
        state.snapshot().mip.thickness,
        SlabThickness::Millimeters(20.0)
    );
    assert_eq!(state.snapshot().mip.suggested_thickness_mm, Some(15.0));

    // Explicitly clicking ApplySuggestedThickness applies 15 mm and requests projection.
    let apply_fx = state
        .apply(SlabEvent::ApplySuggestedThickness)
        .expect("apply suggested thickness");
    assert_eq!(
        state.snapshot().mip.thickness,
        SlabThickness::Millimeters(15.0)
    );
    assert_eq!(apply_fx.window, None);
    assert_eq!(
        apply_fx.projection,
        ProjectionDemand::Required(ProjectionTarget::Slab {
            mode: SlabMode::Mip,
            depth: EngineDepth::Millimeters(15.0),
        })
    );
}

#[test]
fn k07_all_eight_ct_presets_table_verification() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        30.0,
        300.0,
        1.0,
        100.0,
    ))
    .expect("valid verified CT");

    let mip_expected = [
        (CtPreset::LungNodule, -600.0, 1500.0, 20.0), // user decision
        (CtPreset::Angio, 200.0, 700.0, 15.0),
        (CtPreset::Mediastinum, 40.0, 400.0, 5.0),
        (CtPreset::Bone, 500.0, 2000.0, 10.0),
    ];

    for (preset, exp_l, exp_w, exp_mm) in mip_expected {
        state
            .apply(SlabEvent::SelectPreset(WindowPreset::Ct(preset)))
            .expect("select MIP CT preset");
        let mip = state.snapshot().mip;
        assert_eq!(mip.window.level(), exp_l);
        assert_eq!(mip.window.width(), exp_w);
        assert_eq!(mip.suggested_thickness_mm, Some(exp_mm));
    }

    // Cross-mode preset selection is rejected without mutating state.
    assert_eq!(
        state.apply(SlabEvent::SelectPreset(WindowPreset::Ct(CtPreset::Airways))),
        Err(SlabError::PresetModeMismatch)
    );

    state
        .apply(SlabEvent::SetMode(SlabMode::MinIp))
        .expect("switch to MinIP");

    let minip_expected = [
        (CtPreset::Airways, -700.0, 1000.0, 10.0),
        (CtPreset::Emphysema, -850.0, 700.0, 5.0),
        (CtPreset::Thorax, -600.0, 1500.0, 5.0),
        (CtPreset::BilePancreas, 50.0, 300.0, 10.0),
    ];

    for (preset, exp_l, exp_w, exp_mm) in minip_expected {
        state
            .apply(SlabEvent::SelectPreset(WindowPreset::Ct(preset)))
            .expect("select MinIP CT preset");
        let min_ip = state.snapshot().min_ip;
        assert_eq!(min_ip.window.level(), exp_l);
        assert_eq!(min_ip.window.width(), exp_w);
        assert_eq!(min_ip.suggested_thickness_mm, Some(exp_mm));
    }

    assert_eq!(
        state.apply(SlabEvent::SelectPreset(WindowPreset::Ct(CtPreset::Bone))),
        Err(SlabError::PresetModeMismatch)
    );
}

#[test]
fn k08_independent_mip_and_minip_thickness() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid verified CT");

    state
        .apply(SlabEvent::SetThickness(SlabThickness::Millimeters(30.0)))
        .expect("set MIP 30 mm");
    state
        .apply(SlabEvent::SetMode(SlabMode::MinIp))
        .expect("switch to MinIP");
    state
        .apply(SlabEvent::SetThickness(SlabThickness::Millimeters(5.0)))
        .expect("set MinIP 5 mm");

    state
        .apply(SlabEvent::SetMode(SlabMode::Mip))
        .expect("switch back to MIP");

    assert_eq!(
        state.snapshot().active_mode_state().thickness,
        SlabThickness::Millimeters(30.0)
    );
    assert_eq!(
        state.snapshot().min_ip.thickness,
        SlabThickness::Millimeters(5.0)
    );
}

#[test]
fn k09_one_slice_and_full_distinct_intents() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        3.75,
        150.0,
    ))
    .expect("valid verified CT with 3.75 mm step");

    let one_fx = state
        .apply(SlabEvent::SetThickness(SlabThickness::OneSlice))
        .expect("set OneSlice");
    assert_eq!(state.snapshot().mip.thickness, SlabThickness::OneSlice);
    assert_eq!(state.snapshot().approx_source_slices(), 1);
    assert_eq!(
        one_fx.projection,
        ProjectionDemand::Required(ProjectionTarget::SingleSlice {
            mode: SlabMode::Mip
        })
    );

    let full_fx = state
        .apply(SlabEvent::SetThickness(SlabThickness::Full))
        .expect("set Full");
    assert_eq!(state.snapshot().mip.thickness, SlabThickness::Full);
    assert_eq!(
        full_fx.projection,
        ProjectionDemand::Required(ProjectionTarget::Slab {
            mode: SlabMode::Mip,
            depth: EngineDepth::Full,
        })
    );
}

#[test]
fn k10_default_thickness_clamped_to_small_max() {
    let state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        9.0,
    ))
    .expect("valid thin volume");

    assert_eq!(
        state.snapshot().mip.thickness,
        SlabThickness::Millimeters(9.0)
    );
    assert_eq!(
        state.snapshot().min_ip.thickness,
        SlabThickness::Millimeters(9.0)
    );
}

#[test]
fn k11_orientation_change_reclamps_without_focus_reset() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        30.0,
    ))
    .expect("valid 30 mm volume");

    state
        .apply(SlabEvent::SetThickness(SlabThickness::Millimeters(30.0)))
        .expect("set 30 mm");

    let fx = state
        .apply(SlabEvent::SetOrientation {
            axis: AnatomicalAxis::Coronal,
            step_mm: 1.0,
            max_mm: 6.0,
        })
        .expect("change orientation to Coronal with max 6 mm");

    assert_eq!(state.snapshot().orientation, AnatomicalAxis::Coronal);
    assert_eq!(
        state.snapshot().mip.thickness,
        SlabThickness::Millimeters(6.0)
    );
    assert_eq!(
        state.snapshot().min_ip.thickness,
        SlabThickness::Millimeters(6.0)
    );
    // Physical focus is preserved externally; no slice jump/reset is emitted.
    assert_eq!(fx.slice_motion, None);
    assert_eq!(
        fx.orientation_change,
        Some(OrientationChange::AlignAxis(AnatomicalAxis::Coronal))
    );
    assert_eq!(
        fx.projection,
        ProjectionDemand::Required(ProjectionTarget::Slab {
            mode: SlabMode::Mip,
            depth: EngineDepth::Millimeters(6.0),
        })
    );
}

#[test]
fn k12_plain_wheel_fractional_accumulation() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");

    for _ in 0..3 {
        let fx = state
            .apply(SlabEvent::Wheel { units: 30.0 })
            .expect("wheel +30");
        assert!(fx.is_noop());
        assert_eq!(fx.slice_motion, None);
    }

    let fourth = state
        .apply(SlabEvent::Wheel { units: 30.0 })
        .expect("fourth wheel +30");
    assert_eq!(fourth.slice_motion, Some(SliceMotion::Step(-1)));
    assert_eq!(state.snapshot().wheel_remainder, 0.0);
}

#[test]
fn k13_plain_wheel_algebraic_cancellation() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");

    let fx1 = state.apply(SlabEvent::Wheel { units: 90.0 }).expect("+90");
    assert!(fx1.is_noop());

    let fx2 = state.apply(SlabEvent::Wheel { units: -90.0 }).expect("-90");
    assert!(fx2.is_noop());
    assert_eq!(state.snapshot().wheel_remainder, 0.0);

    let fx3 = state
        .apply(SlabEvent::Wheel { units: -120.0 })
        .expect("-120");
    assert_eq!(fx3.slice_motion, Some(SliceMotion::Step(1)));
}

#[test]
fn k14_shift_wheel_has_no_multiplier() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");

    state
        .apply(SlabEvent::ModifiersChanged(InputModifiers {
            shift: true,
            ..InputModifiers::default()
        }))
        .expect("set Shift");

    let fx = state
        .apply(SlabEvent::Wheel { units: 240.0 })
        .expect("Shift +240");
    assert_eq!(fx.slice_motion, Some(SliceMotion::Step(-2)));
    assert_eq!(fx.transform, None);
}

#[test]
fn k15_ctrl_wheel_exponential_zoom() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");

    state
        .apply(SlabEvent::ModifiersChanged(InputModifiers {
            ctrl: true,
            ..InputModifiers::default()
        }))
        .expect("set Ctrl");

    let fx = state
        .apply(SlabEvent::Wheel { units: 120.0 })
        .expect("Ctrl +120");
    assert!(fx.is_transform_only());
    assert_eq!(fx.slice_motion, None);
    assert!(!fx.needs_projection());

    let Some(TransformChange::Zoom { factor }) = fx.transform else {
        panic!("expected Zoom transform");
    };
    let expected = 0.18_f64.exp();
    assert!(
        (factor - expected).abs() <= 1e-12,
        "factor={factor}, expected={expected}"
    );
}

#[test]
fn k16_mode_switch_clears_wheel_remainder() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");

    let fx_mip = state
        .apply(SlabEvent::Wheel { units: 60.0 })
        .expect("MIP +60");
    assert_eq!(fx_mip.slice_motion, None);
    assert_eq!(state.snapshot().wheel_remainder, 60.0);

    state
        .apply(SlabEvent::SetMode(SlabMode::MinIp))
        .expect("switch to MinIP");
    assert_eq!(state.snapshot().wheel_remainder, 0.0);

    let fx_minip = state
        .apply(SlabEvent::Wheel { units: 60.0 })
        .expect("MinIP +60");
    assert_eq!(fx_minip.slice_motion, None);
    assert_eq!(state.snapshot().wheel_remainder, 60.0);
}

#[test]
fn k17_locked_left_drag_normal_and_ctrl_slice_steps() {
    // Normal locked left drag: +12 px -> +3 slices (4 px/step).
    let mut normal = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");
    normal
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Left,
        })
        .expect("left down");
    let step_a = normal
        .apply(SlabEvent::PointerMove {
            dx_px: 0.0,
            dy_px: 5.0,
        })
        .expect("move +5 px");
    let step_b = normal
        .apply(SlabEvent::PointerMove {
            dx_px: 0.0,
            dy_px: 7.0,
        })
        .expect("move +7 px");
    assert_eq!(step_a.slice_motion, Some(SliceMotion::Step(1)));
    assert_eq!(step_b.slice_motion, Some(SliceMotion::Step(2)));

    // Separate Ctrl locked left drag experiment: +12 px -> +1 slice (12 px/step).
    let mut fine = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");
    fine.apply(SlabEvent::ModifiersChanged(InputModifiers {
        ctrl: true,
        ..InputModifiers::default()
    }))
    .expect("hold Ctrl");
    fine.apply(SlabEvent::PointerDown {
        button: PointerButton::Left,
    })
    .expect("left down");
    let fine_a = fine
        .apply(SlabEvent::PointerMove {
            dx_px: 0.0,
            dy_px: 5.0,
        })
        .expect("move +5 px");
    let fine_b = fine
        .apply(SlabEvent::PointerMove {
            dx_px: 0.0,
            dy_px: 7.0,
        })
        .expect("move +7 px");
    assert_eq!(fine_a.slice_motion, None);
    assert_eq!(fine_b.slice_motion, Some(SliceMotion::Step(1)));
}

#[test]
fn k18_free_rotation_left_drag_ctrl_quarter_scale() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");
    state
        .apply(SlabEvent::SetFreeRotation(true))
        .expect("enable free rotation");
    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Left,
        })
        .expect("left down");

    let unscaled = state
        .apply(SlabEvent::PointerMove {
            dx_px: 16.0,
            dy_px: -8.0,
        })
        .expect("normal free rotate");
    assert_eq!(
        unscaled.orientation_change,
        Some(OrientationChange::FreeRotateDelta {
            dx_px: 16.0,
            dy_px: -8.0,
        })
    );

    state
        .apply(SlabEvent::ModifiersChanged(InputModifiers {
            ctrl: true,
            ..InputModifiers::default()
        }))
        .expect("hold Ctrl");
    let fine = state
        .apply(SlabEvent::PointerMove {
            dx_px: 16.0,
            dy_px: -8.0,
        })
        .expect("Ctrl free rotate");
    assert_eq!(
        fine.orientation_change,
        Some(OrientationChange::FreeRotateDelta {
            dx_px: 4.0,
            dy_px: -2.0,
        })
    );
}

#[test]
fn k19_right_drag_wl_constant_gain_and_custom_preset() {
    let mut state = SlabState::new(
        SlabConfig::new(SeriesKind::VerifiedHuCt, 40.0, 400.0, 1.0, 100.0).with_wl_sensitivity(1.0),
    )
    .expect("valid state");

    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Right,
        })
        .expect("right down");

    // gain = max(1e-9, 400 * 0.005) * 1.0 = 2.0
    // dx = +10 -> W = 400 + 10 * 2 = 420
    // dy = -5 (upward) -> L = 40 - (-5) * 2 = 50
    let fx = state
        .apply(SlabEvent::PointerMove {
            dx_px: 10.0,
            dy_px: -5.0,
        })
        .expect("right drag move");

    assert_eq!(
        fx.window,
        Some(WindowLevel::new(50.0, 420.0).expect("valid window"))
    );
    assert!(!fx.needs_projection());
    assert_eq!(state.snapshot().mip.preset, ActivePreset::Custom);
    assert_eq!(state.snapshot().mip.suggested_thickness_mm, None);
}

#[test]
fn k20_escape_reverts_active_wl_drag_state() {
    let mut state = SlabState::new(
        SlabConfig::new(SeriesKind::VerifiedHuCt, 10.0, 200.0, 1.0, 100.0).with_wl_sensitivity(1.0),
    )
    .expect("valid state");

    // Start from Mediastinum preset (L=40, W=400, suggested=5 mm).
    state
        .apply(SlabEvent::SelectPreset(WindowPreset::Ct(
            CtPreset::Mediastinum,
        )))
        .expect("select Mediastinum");

    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Right,
        })
        .expect("right down");
    state
        .apply(SlabEvent::PointerMove {
            dx_px: 10.0,
            dy_px: -5.0,
        })
        .expect("drag to L50 W420");
    assert_eq!(state.snapshot().mip.window.level(), 50.0);
    assert_eq!(state.snapshot().mip.window.width(), 420.0);
    assert_eq!(state.snapshot().mip.preset, ActivePreset::Custom);
    assert_eq!(state.snapshot().mip.suggested_thickness_mm, None);

    // Pressing Escape mid-drag restores pre-drag W/L, preset, and suggestion.
    let esc_fx = state
        .apply(SlabEvent::KeyPress(SlabKey::Escape))
        .expect("press Escape");
    assert_eq!(
        esc_fx.window,
        Some(WindowLevel::new(40.0, 400.0).expect("valid window"))
    );
    assert!(!esc_fx.needs_projection());
    assert_eq!(state.snapshot().active_gesture, None);
    assert_eq!(
        state.snapshot().mip.preset,
        ActivePreset::Ct(CtPreset::Mediastinum)
    );
    assert_eq!(state.snapshot().mip.suggested_thickness_mm, Some(5.0));

    // Escape on active slice or transform drag delegates rollback intent to host.
    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Left,
        })
        .expect("left down");
    let slice_rb = state
        .apply(SlabEvent::KeyPress(SlabKey::Escape))
        .expect("Escape slice drag");
    assert_eq!(slice_rb.external, Some(ExternalCommand::RollbackSlice));

    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Middle,
        })
        .expect("middle down");
    let pan_rb = state
        .apply(SlabEvent::KeyPress(SlabKey::Escape))
        .expect("Escape pan drag");
    assert_eq!(pan_rb.external, Some(ExternalCommand::RollbackTransform));
}

#[test]
fn k21_middle_drag_space_left_pan_and_double_click_fit() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");

    // Middle drag pan
    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Middle,
        })
        .expect("middle down");
    let mid_fx = state
        .apply(SlabEvent::PointerMove {
            dx_px: 12.0,
            dy_px: -6.0,
        })
        .expect("middle move");
    assert!(mid_fx.is_transform_only());
    assert_eq!(
        mid_fx.transform,
        Some(TransformChange::Pan {
            dx_px: 12.0,
            dy_px: -6.0,
        })
    );
    state
        .apply(SlabEvent::PointerUp {
            button: PointerButton::Middle,
        })
        .expect("middle up");

    // Space + Left drag pan
    state
        .apply(SlabEvent::ModifiersChanged(InputModifiers {
            space: true,
            ..InputModifiers::default()
        }))
        .expect("hold Space");
    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Left,
        })
        .expect("Space + left down");
    let space_fx = state
        .apply(SlabEvent::PointerMove {
            dx_px: -9.0,
            dy_px: 14.0,
        })
        .expect("Space + left move");
    assert!(space_fx.is_transform_only());
    assert_eq!(
        space_fx.transform,
        Some(TransformChange::Pan {
            dx_px: -9.0,
            dy_px: 14.0,
        })
    );
    state
        .apply(SlabEvent::PointerUp {
            button: PointerButton::Left,
        })
        .expect("left up");

    // Double left click fit
    let fit_fx = state
        .apply(SlabEvent::DoubleClickLeft)
        .expect("double click left");
    assert!(fit_fx.is_transform_only());
    assert_eq!(fit_fx.transform, Some(TransformChange::FitToView));
}

#[test]
fn k22_focus_lost_clears_gesture_and_modifiers() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");

    state
        .apply(SlabEvent::ModifiersChanged(InputModifiers {
            ctrl: true,
            space: false,
            ..InputModifiers::default()
        }))
        .expect("hold Ctrl");
    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Left,
        })
        .expect("start Ctrl slice drag");
    let partial = state
        .apply(SlabEvent::PointerMove {
            dx_px: 0.0,
            dy_px: 6.0,
        })
        .expect("move +6 px (< 12 px fine threshold)");
    assert_eq!(partial.slice_motion, None);
    assert_eq!(
        state.snapshot().active_gesture,
        Some(GestureKind::SliceScroll)
    );

    // Focus lost clears active drag, partial drag pixels, wheel remainder, and held modifiers.
    state.apply(SlabEvent::FocusLost).expect("focus lost");
    assert_eq!(state.snapshot().active_gesture, None);
    assert_eq!(state.snapshot().modifiers, InputModifiers::default());

    // Loose pointer move after focus loss produces nothing.
    let loose = state
        .apply(SlabEvent::PointerMove {
            dx_px: 0.0,
            dy_px: 10.0,
        })
        .expect("unbuttoned move");
    assert!(loose.is_noop());

    // Fresh left drag uses normal 4 px/step (no stuck Ctrl and no leftover 6 px remainder).
    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Left,
        })
        .expect("new left down");
    let fresh = state
        .apply(SlabEvent::PointerMove {
            dx_px: 0.0,
            dy_px: 4.0,
        })
        .expect("move +4 px");
    assert_eq!(fresh.slice_motion, Some(SliceMotion::Step(1)));
}

#[test]
fn k23_keyboard_navigation_arrows_pages_home_end() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");

    let cases = [
        (SlabKey::ArrowUp, SliceMotion::Step(-1)),
        (SlabKey::ArrowLeft, SliceMotion::Step(-1)),
        (SlabKey::ArrowDown, SliceMotion::Step(1)),
        (SlabKey::ArrowRight, SliceMotion::Step(1)),
        (SlabKey::PageUp, SliceMotion::Step(-10)),
        (SlabKey::PageDown, SliceMotion::Step(10)),
        (SlabKey::Home, SliceMotion::First),
        (SlabKey::End, SliceMotion::Last),
    ];

    for (key, expected_motion) in cases {
        let fx = state.apply(SlabEvent::KeyPress(key)).expect("nav key");
        assert_eq!(fx.slice_motion, Some(expected_motion));
        assert!(matches!(fx.projection, ProjectionDemand::IfSliceChanged(_)));
    }
}

#[test]
fn k24_keyboard_zoom_close_and_disabled_shortcuts() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");

    let plus = state
        .apply(SlabEvent::KeyPress(SlabKey::Plus))
        .expect("plus");
    assert!(plus.is_transform_only());
    assert_eq!(plus.transform, Some(TransformChange::Zoom { factor: 1.2 }));

    let equals = state
        .apply(SlabEvent::KeyPress(SlabKey::Equals))
        .expect("equals");
    assert!(equals.is_transform_only());
    assert_eq!(
        equals.transform,
        Some(TransformChange::Zoom { factor: 1.2 })
    );

    let minus = state
        .apply(SlabEvent::KeyPress(SlabKey::Minus))
        .expect("minus");
    assert!(minus.is_transform_only());
    assert_eq!(
        minus.transform,
        Some(TransformChange::Zoom { factor: 1.0 / 1.2 })
    );

    // Disabled keys on slab page: F, R, I, numeric presets, PNG export, plain W.
    for key in [
        SlabKey::F,
        SlabKey::R,
        SlabKey::I,
        SlabKey::NumericPreset(1),
        SlabKey::PngExport,
        SlabKey::W,
    ] {
        let fx = state
            .apply(SlabEvent::KeyPress(key))
            .expect("disabled shortcut");
        assert!(fx.is_noop());
    }

    // Ctrl+W emits CloseSlab external command.
    state
        .apply(SlabEvent::ModifiersChanged(InputModifiers {
            ctrl: true,
            ..InputModifiers::default()
        }))
        .expect("hold Ctrl");
    let close_fx = state
        .apply(SlabEvent::KeyPress(SlabKey::W))
        .expect("Ctrl+W");
    assert_eq!(close_fx.external, Some(ExternalCommand::CloseSlab));
}
