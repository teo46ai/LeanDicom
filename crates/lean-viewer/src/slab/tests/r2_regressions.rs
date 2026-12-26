use crate::slab::state::{
    ActivePreset, AnatomicalAxis, AutoContrastRequestId, EngineDepth, ExternalCommand,
    InputModifiers, PointerButton, ProjectionDemand, ProjectionTarget, SeriesKind, SlabConfig,
    SlabError, SlabEvent, SlabKey, SlabMode, SlabState, SlabThickness, TransformChange,
    WindowLevel, WindowPreset,
};

fn request_auto_contrast(state: &mut SlabState) -> AutoContrastRequestId {
    let fx = state
        .apply(SlabEvent::SelectPreset(WindowPreset::AutoContrast))
        .expect("select AutoContrast on NonCt");
    let Some(ExternalCommand::RequestAutoContrast(id)) = fx.external else {
        panic!("expected ExternalCommand::RequestAutoContrast");
    };
    id
}

#[test]
fn r2_escape_free_rotate_restores_flag_and_preserves_other_gestures() {
    let mut state = SlabState::new(SlabConfig::new(SeriesKind::NonCt, 50.0, 400.0, 1.0, 100.0))
        .expect("valid state");

    state
        .apply(SlabEvent::SetFreeRotation(true))
        .expect("enable free rotation");
    assert!(!state.snapshot().has_free_rotation_offset);

    // 1. Escape after rotating from clean axial alignment restores false and emits RollbackTransform.
    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Left,
        })
        .expect("left down");
    state
        .apply(SlabEvent::PointerMove {
            dx_px: 8.0,
            dy_px: -4.0,
        })
        .expect("rotate");
    assert!(state.snapshot().has_free_rotation_offset);

    let esc_fx = state
        .apply(SlabEvent::KeyPress(SlabKey::Escape))
        .expect("escape free rotate");
    assert_eq!(esc_fx.external, Some(ExternalCommand::RollbackTransform));
    assert!(!state.snapshot().has_free_rotation_offset);

    // 2. Commit a rotation, then verify pan Escape, FocusLost, DoubleClickLeft, and right-drag Escape do not corrupt it.
    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Left,
        })
        .expect("left down");
    state
        .apply(SlabEvent::PointerMove {
            dx_px: 6.0,
            dy_px: 3.0,
        })
        .expect("commit rotate");
    state
        .apply(SlabEvent::PointerUp {
            button: PointerButton::Left,
        })
        .expect("left up");
    assert!(state.snapshot().has_free_rotation_offset);

    // Middle pan + Escape leaves preexisting oblique flag intact.
    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Middle,
        })
        .expect("middle down");
    state
        .apply(SlabEvent::PointerMove {
            dx_px: 10.0,
            dy_px: 5.0,
        })
        .expect("pan");
    let pan_esc = state
        .apply(SlabEvent::KeyPress(SlabKey::Escape))
        .expect("escape pan");
    assert_eq!(pan_esc.external, Some(ExternalCommand::RollbackTransform));
    assert!(state.snapshot().has_free_rotation_offset);

    // DoubleClickLeft fits viewport without clearing oblique offset.
    let fit = state
        .apply(SlabEvent::DoubleClickLeft)
        .expect("double click fit");
    assert_eq!(fit.transform, Some(TransformChange::FitToView));
    assert!(state.snapshot().has_free_rotation_offset);

    // FocusLost during a second rotation keeps committed live offset rather than rolling back.
    state
        .apply(SlabEvent::SetOrientation {
            axis: AnatomicalAxis::Axial,
            step_mm: 1.0,
            max_mm: 100.0,
        })
        .expect("re-align axial");
    assert!(!state.snapshot().has_free_rotation_offset);
    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Left,
        })
        .expect("left down");
    state
        .apply(SlabEvent::PointerMove {
            dx_px: 5.0,
            dy_px: 2.0,
        })
        .expect("rotate before focus lost");
    state.apply(SlabEvent::FocusLost).expect("focus lost");
    assert!(state.snapshot().has_free_rotation_offset);

    // Right-drag W/L + Escape still restores window/preset cleanly.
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
        .expect("wl drag");
    state
        .apply(SlabEvent::KeyPress(SlabKey::Escape))
        .expect("escape wl");
    assert_eq!(state.snapshot().mip.window.level(), 50.0);
    assert_eq!(state.snapshot().mip.window.width(), 400.0);
    assert_eq!(state.snapshot().mip.preset, ActivePreset::SeriesWindow);
}

#[test]
fn r2_auto_contrast_mode_roundtrip_a_to_b_to_a_drops_prior_token() {
    let mut state = SlabState::new(
        SlabConfig::new(SeriesKind::NonCt, 80.0, 400.0, 1.0, 100.0).with_session_id(11),
    )
    .expect("valid NonCt");

    let first_mip_id = request_auto_contrast(&mut state);
    assert_eq!(first_mip_id.session_id(), 11);
    assert_eq!(first_mip_id.mode(), SlabMode::Mip);
    assert_eq!(first_mip_id.sequence(), 1);

    // A -> B -> A mode switch invalidates first_mip_id even though MIP returns to active.
    state
        .apply(SlabEvent::SetMode(SlabMode::MinIp))
        .expect("switch to MinIP");
    state
        .apply(SlabEvent::SetMode(SlabMode::Mip))
        .expect("return to MIP");
    assert_eq!(state.snapshot().pending_auto_contrast, None);

    let before = state.clone();
    let stale = state.apply(SlabEvent::ResolveAutoContrast {
        request_id: first_mip_id,
        level: 250.0,
        width: 500.0,
    });
    assert_eq!(stale, Err(SlabError::InactiveAutoContrast));
    assert_eq!(state, before);

    // A newly issued request in MIP gets sequence 2 and resolves cleanly.
    let second_mip_id = request_auto_contrast(&mut state);
    assert_eq!(second_mip_id.sequence(), 2);
    let ok = state
        .apply(SlabEvent::ResolveAutoContrast {
            request_id: second_mip_id,
            level: 260.0,
            width: 520.0,
        })
        .expect("resolve fresh MIP auto-contrast");
    assert_eq!(
        ok.window,
        Some(WindowLevel::new(260.0, 520.0).expect("window"))
    );
}

#[test]
fn r2_auto_contrast_two_consecutive_requests_same_mode_and_single_use() {
    let mut state = SlabState::new(
        SlabConfig::new(SeriesKind::NonCt, 100.0, 500.0, 1.0, 120.0).with_session_id(42),
    )
    .expect("valid NonCt");

    let req1 = request_auto_contrast(&mut state);
    let req2 = request_auto_contrast(&mut state);
    assert_eq!(req1.sequence(), 1);
    assert_eq!(req2.sequence(), 2);
    assert_eq!(state.snapshot().pending_auto_contrast, Some(req2));

    // Superseded req1 is rejected and MUST NOT cancel pending req2.
    let before = state.clone();
    assert_eq!(
        state.apply(SlabEvent::ResolveAutoContrast {
            request_id: req1,
            level: 200.0,
            width: 400.0,
        }),
        Err(SlabError::InactiveAutoContrast)
    );
    assert_eq!(state, before);

    // Invalid window payload on req2 fails atomically without consuming req2.
    assert_eq!(
        state.apply(SlabEvent::ResolveAutoContrast {
            request_id: req2,
            level: 200.0,
            width: -10.0,
        }),
        Err(SlabError::InvalidWindow)
    );
    assert_eq!(state.snapshot().pending_auto_contrast, Some(req2));

    // Valid req2 succeeds once.
    state
        .apply(SlabEvent::ResolveAutoContrast {
            request_id: req2,
            level: 330.0,
            width: 660.0,
        })
        .expect("first delivery of req2");
    assert_eq!(state.snapshot().pending_auto_contrast, None);
    assert_eq!(state.snapshot().mip.window.level(), 330.0);

    // Replaying req2 a second time is rejected without altering state.
    let after_accept = state.clone();
    assert_eq!(
        state.apply(SlabEvent::ResolveAutoContrast {
            request_id: req2,
            level: 999.0,
            width: 999.0,
        }),
        Err(SlabError::InactiveAutoContrast)
    );
    assert_eq!(state, after_accept);
}

#[test]
fn r2_auto_contrast_two_series_sessions_reject_cross_session_token() {
    let mut series_a = SlabState::new(
        SlabConfig::new(SeriesKind::NonCt, 60.0, 300.0, 1.0, 100.0).with_session_id(1001),
    )
    .expect("series A");
    let mut series_b = SlabState::new(
        SlabConfig::new(SeriesKind::NonCt, 90.0, 450.0, 1.0, 100.0).with_session_id(1002),
    )
    .expect("series B");

    let token_a = request_auto_contrast(&mut series_a);
    let token_b = request_auto_contrast(&mut series_b);

    // Both have mode == Mip and sequence == 1, differing only in external session_id.
    assert_eq!(token_a.mode(), token_b.mode());
    assert_eq!(token_a.sequence(), token_b.sequence());
    assert_ne!(token_a.session_id(), token_b.session_id());

    let b_before = series_b.clone();
    assert_eq!(
        series_b.apply(SlabEvent::ResolveAutoContrast {
            request_id: token_a,
            level: 777.0,
            width: 888.0,
        }),
        Err(SlabError::InactiveAutoContrast)
    );
    assert_eq!(series_b, b_before);

    // Series B's own pending token remains valid and succeeds.
    series_b
        .apply(SlabEvent::ResolveAutoContrast {
            request_id: token_b,
            level: 150.0,
            width: 350.0,
        })
        .expect("series B accepts its own token");
    assert_eq!(series_b.snapshot().mip.window.level(), 150.0);
}

#[test]
fn r2_auto_contrast_invalidated_by_wl_preset_3d_and_projection_changes() {
    let mut state = SlabState::new(
        SlabConfig::new(SeriesKind::NonCt, 100.0, 400.0, 1.0, 100.0)
            .with_session_id(55)
            .with_three_d_available(true),
    )
    .expect("valid NonCt");

    // 1. Right-drag W/L invalidates token (and Escape does not resurrect invalidated token).
    let t_wl = request_auto_contrast(&mut state);
    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Right,
        })
        .expect("right down");
    state
        .apply(SlabEvent::PointerMove {
            dx_px: 5.0,
            dy_px: -5.0,
        })
        .expect("right drag");
    state
        .apply(SlabEvent::KeyPress(SlabKey::Escape))
        .expect("escape right drag");
    assert_eq!(
        state.apply(SlabEvent::ResolveAutoContrast {
            request_id: t_wl,
            level: 200.0,
            width: 400.0,
        }),
        Err(SlabError::InactiveAutoContrast)
    );

    // 2. Different preset invalidates token.
    let t_preset = request_auto_contrast(&mut state);
    state
        .apply(SlabEvent::SelectPreset(WindowPreset::SeriesWindow))
        .expect("select series window");
    assert_eq!(
        state.apply(SlabEvent::ResolveAutoContrast {
            request_id: t_preset,
            level: 200.0,
            width: 400.0,
        }),
        Err(SlabError::InactiveAutoContrast)
    );

    // 3. Leaving for 3D invalidates token.
    let t_3d = request_auto_contrast(&mut state);
    state.apply(SlabEvent::RequestThreeD).expect("request 3D");
    assert_eq!(
        state.apply(SlabEvent::ResolveAutoContrast {
            request_id: t_3d,
            level: 200.0,
            width: 400.0,
        }),
        Err(SlabError::InactiveAutoContrast)
    );

    // 4. Internal thickness / slice / orientation change invalidates token, while 2D zoom/pan does NOT.
    let t_pan_ok = request_auto_contrast(&mut state);
    state
        .apply(SlabEvent::ModifiersChanged(InputModifiers {
            ctrl: true,
            ..InputModifiers::default()
        }))
        .expect("hold Ctrl");
    state
        .apply(SlabEvent::Wheel { units: 120.0 })
        .expect("2D zoom does not alter projection");
    state
        .apply(SlabEvent::ModifiersChanged(InputModifiers::default()))
        .expect("release Ctrl");
    assert_eq!(state.snapshot().pending_auto_contrast, Some(t_pan_ok));

    // Wheel slice step alters projection demand -> invalidates t_pan_ok.
    state
        .apply(SlabEvent::Wheel { units: 120.0 })
        .expect("wheel slice step");
    assert_eq!(
        state.apply(SlabEvent::ResolveAutoContrast {
            request_id: t_pan_ok,
            level: 200.0,
            width: 400.0,
        }),
        Err(SlabError::InactiveAutoContrast)
    );

    // 5. Effective thickness change invalidates token.
    let t_thick = request_auto_contrast(&mut state);
    state
        .apply(SlabEvent::SetThickness(SlabThickness::Millimeters(10.0)))
        .expect("change thickness");
    assert_eq!(
        state.apply(SlabEvent::ResolveAutoContrast {
            request_id: t_thick,
            level: 200.0,
            width: 400.0,
        }),
        Err(SlabError::InactiveAutoContrast)
    );

    // 6. External slice/pose invalidation event drops pending token.
    let t_ext = request_auto_contrast(&mut state);
    let ext_fx = state
        .apply(SlabEvent::ExternalProjectionChanged)
        .expect("external slice/pose change");
    assert!(ext_fx.is_noop());
    assert_eq!(state.snapshot().pending_auto_contrast, None);
    assert_eq!(
        state.apply(SlabEvent::ResolveAutoContrast {
            request_id: t_ext,
            level: 200.0,
            width: 400.0,
        }),
        Err(SlabError::InactiveAutoContrast)
    );
}

#[test]
fn r2_preferred_vs_effective_thickness_both_modes_and_explicit_thin_override() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid verified CT");

    // Set MIP = 30 mm; MinIP stays at default 20 mm.
    state
        .apply(SlabEvent::SetThickness(SlabThickness::Millimeters(30.0)))
        .expect("set MIP 30 mm");
    assert_eq!(
        state.snapshot().mip.preferred_thickness,
        SlabThickness::Millimeters(30.0)
    );
    assert_eq!(
        state.snapshot().min_ip.preferred_thickness,
        SlabThickness::Millimeters(20.0)
    );

    // Switch to 6 mm-limited Coronal: both modes clamp effective thickness to 6 mm.
    let thin_fx = state
        .apply(SlabEvent::SetOrientation {
            axis: AnatomicalAxis::Coronal,
            step_mm: 1.0,
            max_mm: 6.0,
        })
        .expect("switch to 6 mm Coronal");
    assert_eq!(
        thin_fx.projection,
        ProjectionDemand::Required(ProjectionTarget::Slab {
            mode: SlabMode::Mip,
            depth: EngineDepth::Millimeters(6.0),
        })
    );
    assert_eq!(
        state.snapshot().mip.thickness,
        SlabThickness::Millimeters(6.0)
    );
    assert_eq!(
        state.snapshot().min_ip.thickness,
        SlabThickness::Millimeters(6.0)
    );
    assert_eq!(
        state.snapshot().mip.preferred_thickness,
        SlabThickness::Millimeters(30.0)
    );
    assert_eq!(
        state.snapshot().min_ip.preferred_thickness,
        SlabThickness::Millimeters(20.0)
    );

    // Return to wide Axial (max = 100 mm): MIP restores 30 mm and MinIP restores 20 mm independently.
    state
        .apply(SlabEvent::SetOrientation {
            axis: AnatomicalAxis::Axial,
            step_mm: 1.0,
            max_mm: 100.0,
        })
        .expect("return to wide Axial");
    assert_eq!(
        state.snapshot().mip.thickness,
        SlabThickness::Millimeters(30.0)
    );
    assert_eq!(
        state.snapshot().min_ip.thickness,
        SlabThickness::Millimeters(20.0)
    );

    // Switch back to 6 mm Coronal and explicitly select 6 mm in MIP:
    // updates MIP preference to 6 mm WITHOUT emitting redundant projection at same 6 mm effective depth.
    state
        .apply(SlabEvent::SetOrientation {
            axis: AnatomicalAxis::Coronal,
            step_mm: 1.0,
            max_mm: 6.0,
        })
        .expect("switch to 6 mm Coronal again");
    let explicit_six_fx = state
        .apply(SlabEvent::SetThickness(SlabThickness::Millimeters(6.0)))
        .expect("explicitly select 6 mm");
    assert!(!explicit_six_fx.needs_projection());
    assert_eq!(explicit_six_fx.projection, ProjectionDemand::None);
    assert_eq!(
        state.snapshot().mip.preferred_thickness,
        SlabThickness::Millimeters(6.0)
    );

    // Returning to wide Axial now keeps MIP at 6 mm (does NOT revert to 30 mm), while MinIP restores 20 mm.
    state
        .apply(SlabEvent::SetOrientation {
            axis: AnatomicalAxis::Axial,
            step_mm: 1.0,
            max_mm: 100.0,
        })
        .expect("return to wide Axial after explicit 6 mm");
    assert_eq!(
        state.snapshot().mip.thickness,
        SlabThickness::Millimeters(6.0)
    );
    assert_eq!(
        state.snapshot().min_ip.thickness,
        SlabThickness::Millimeters(20.0)
    );
}

#[test]
fn r2_preferred_thickness_preserves_one_slice_and_full_across_thin_axes() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");

    state
        .apply(SlabEvent::SetThickness(SlabThickness::OneSlice))
        .expect("MIP OneSlice");
    state
        .apply(SlabEvent::SetMode(SlabMode::MinIp))
        .expect("switch MinIP");
    state
        .apply(SlabEvent::SetThickness(SlabThickness::Full))
        .expect("MinIP Full");

    state
        .apply(SlabEvent::SetOrientation {
            axis: AnatomicalAxis::Sagittal,
            step_mm: 1.0,
            max_mm: 6.0,
        })
        .expect("thin Sagittal");
    assert_eq!(state.snapshot().mip.thickness, SlabThickness::OneSlice);
    assert_eq!(state.snapshot().min_ip.thickness, SlabThickness::Full);

    state
        .apply(SlabEvent::SetOrientation {
            axis: AnatomicalAxis::Axial,
            step_mm: 1.0,
            max_mm: 120.0,
        })
        .expect("wide Axial");
    assert_eq!(state.snapshot().mip.thickness, SlabThickness::OneSlice);
    assert_eq!(state.snapshot().min_ip.thickness, SlabThickness::Full);
}
