use std::mem::{size_of, size_of_val};

use crate::slab::state::{
    ActivePreset, AnatomicalAxis, CtPreset, EngineDepth, InputModifiers, PointerButton,
    ProjectionDemand, ProjectionTarget, SeriesKind, SlabConfig, SlabError, SlabEvent, SlabKey,
    SlabMode, SlabState, SlabThickness, SliceMotion, WindowLevel, WindowPreset,
};

#[test]
fn k25_invalid_nan_inf_and_overflow_inputs_preserve_state() {
    // 1. Invalid constructors
    for bad_cfg in [
        SlabConfig::new(SeriesKind::VerifiedHuCt, f64::NAN, 400.0, 1.0, 100.0),
        SlabConfig::new(SeriesKind::VerifiedHuCt, f64::INFINITY, 400.0, 1.0, 100.0),
        SlabConfig::new(SeriesKind::VerifiedHuCt, 40.0, 0.0, 1.0, 100.0),
        SlabConfig::new(SeriesKind::VerifiedHuCt, 40.0, -10.0, 1.0, 100.0),
        SlabConfig::new(SeriesKind::VerifiedHuCt, 40.0, f64::NAN, 1.0, 100.0),
        SlabConfig::new(SeriesKind::VerifiedHuCt, 40.0, 400.0, 0.0, 100.0),
        SlabConfig::new(SeriesKind::VerifiedHuCt, 40.0, 400.0, -1.0, 100.0),
        SlabConfig::new(SeriesKind::VerifiedHuCt, 40.0, 400.0, f64::INFINITY, 100.0),
        SlabConfig::new(SeriesKind::VerifiedHuCt, 40.0, 400.0, 1.0, 0.0),
        SlabConfig::new(
            SeriesKind::VerifiedHuCt,
            40.0,
            400.0,
            1.0,
            f64::NEG_INFINITY,
        ),
        SlabConfig::new(SeriesKind::VerifiedHuCt, 40.0, 400.0, 1.0, 100.0).with_wl_sensitivity(0.0),
        SlabConfig::new(SeriesKind::VerifiedHuCt, 40.0, 400.0, 1.0, 100.0)
            .with_wl_sensitivity(f64::NAN),
    ] {
        assert!(SlabState::new(bad_cfg).is_err());
    }

    // 2. Build non-trivial valid state with partial wheel remainder and active right-drag
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");
    state
        .apply(SlabEvent::SelectPreset(WindowPreset::Ct(CtPreset::Angio)))
        .expect("select Angio");
    state
        .apply(SlabEvent::Wheel { units: 45.0 })
        .expect("partial wheel");
    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Right,
        })
        .expect("start right drag");

    let baseline = state.clone();

    let bad_events = [
        SlabEvent::SetCustomWindow {
            level: f64::NAN,
            width: 300.0,
        },
        SlabEvent::SetCustomWindow {
            level: 40.0,
            width: 0.0,
        },
        SlabEvent::SetCustomWindow {
            level: 40.0,
            width: -50.0,
        },
        SlabEvent::SetCustomWindow {
            level: 40.0,
            width: f64::INFINITY,
        },
        SlabEvent::SetThickness(SlabThickness::Millimeters(0.0)),
        SlabEvent::SetThickness(SlabThickness::Millimeters(-5.0)),
        SlabEvent::SetThickness(SlabThickness::Millimeters(f64::NAN)),
        SlabEvent::SetThickness(SlabThickness::Millimeters(f64::INFINITY)),
        SlabEvent::SetThickness(SlabThickness::Millimeters(1e308)),
        SlabEvent::SetOrientation {
            axis: AnatomicalAxis::Sagittal,
            step_mm: 0.0,
            max_mm: 50.0,
        },
        SlabEvent::SetOrientation {
            axis: AnatomicalAxis::Sagittal,
            step_mm: 1.0,
            max_mm: f64::NAN,
        },
        SlabEvent::Wheel { units: f64::NAN },
        SlabEvent::Wheel {
            units: f64::INFINITY,
        },
        SlabEvent::Wheel { units: 1e30 },
        SlabEvent::Wheel { units: -1e30 },
        SlabEvent::PointerMove {
            dx_px: f64::NAN,
            dy_px: 0.0,
        },
        SlabEvent::PointerMove {
            dx_px: 0.0,
            dy_px: f64::NEG_INFINITY,
        },
        SlabEvent::PointerMove {
            dx_px: 1e308,
            dy_px: -1e308,
        },
    ];

    for ev in bad_events {
        assert!(state.apply(ev).is_err(), "expected Err for {ev:?}");
        assert_eq!(state, baseline, "state mutated on failed event {ev:?}");
    }

    // 3. Overflowing and underflowing-to-zero Ctrl+wheel zoom multipliers must also be rejected
    state
        .apply(SlabEvent::ModifiersChanged(InputModifiers {
            ctrl: true,
            ..InputModifiers::default()
        }))
        .expect("set Ctrl");
    let ctrl_baseline = state.clone();

    // exp(0.18 * 1_000_000 / 120) = exp(1500) -> +inf (overflow)
    assert_eq!(
        state.apply(SlabEvent::Wheel { units: 1_000_000.0 }),
        Err(SlabError::InvalidZoomFactor)
    );
    assert_eq!(state, ctrl_baseline);

    // exp(0.18 * -1_000_000 / 120) = exp(-1500) -> 0.0 (underflow to zero)
    assert_eq!(
        state.apply(SlabEvent::Wheel {
            units: -1_000_000.0
        }),
        Err(SlabError::InvalidZoomFactor)
    );
    assert_eq!(state, ctrl_baseline);
}

#[test]
fn k26_idempotent_repeats_avoid_redundant_projection_and_window_work() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        9.0,
    ))
    .expect("valid state with max 9 mm");

    // Repeating active mode
    let same_mode = state
        .apply(SlabEvent::SetMode(SlabMode::Mip))
        .expect("repeat MIP");
    assert!(same_mode.is_noop());
    assert!(!same_mode.needs_projection());

    // Initial thickness is already clamped to 9.0 mm; requesting 20.0 mm or 9.0 mm yields same effective 9.0 mm.
    let same_clamped_thickness = state
        .apply(SlabEvent::SetThickness(SlabThickness::Millimeters(20.0)))
        .expect("request 20 mm clamped to 9 mm");
    assert!(same_clamped_thickness.is_noop());
    assert!(!same_clamped_thickness.needs_projection());

    // Selecting Angio once updates W/L; selecting Angio a second time does zero work.
    let first_preset = state
        .apply(SlabEvent::SelectPreset(WindowPreset::Ct(CtPreset::Angio)))
        .expect("first Angio");
    assert!(first_preset.needs_window_update());
    assert!(!first_preset.needs_projection());

    let second_preset = state
        .apply(SlabEvent::SelectPreset(WindowPreset::Ct(CtPreset::Angio)))
        .expect("second Angio");
    assert!(second_preset.is_noop());
    assert!(!second_preset.needs_window_update());
    assert!(!second_preset.needs_projection());

    // Custom W/L with identical numbers changes only preset badge once, then becomes pure no-op.
    let to_custom_same_wl = state
        .apply(SlabEvent::SetCustomWindow {
            level: 200.0,
            width: 700.0,
        })
        .expect("custom with same L200 W700");
    assert!(to_custom_same_wl.is_panel_only());
    assert!(!to_custom_same_wl.needs_window_update());
    assert!(!to_custom_same_wl.needs_projection());

    let repeat_custom = state
        .apply(SlabEvent::SetCustomWindow {
            level: 200.0,
            width: 700.0,
        })
        .expect("repeat identical custom W/L");
    assert!(repeat_custom.is_noop());
}

#[test]
fn k27_custom_window_invalidates_previous_thickness_suggestion() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");

    // Select Angio (suggests 15 mm), keep/select 20 mm thickness.
    state
        .apply(SlabEvent::SelectPreset(WindowPreset::Ct(CtPreset::Angio)))
        .expect("select Angio");
    state
        .apply(SlabEvent::SetThickness(SlabThickness::Millimeters(20.0)))
        .expect("select 20 mm");
    assert_eq!(state.snapshot().mip.suggested_thickness_mm, Some(15.0));

    // Enter custom W/L -> preset becomes Custom and old 15 mm suggestion is removed & invalidated.
    state
        .apply(SlabEvent::SetCustomWindow {
            level: 80.0,
            width: 350.0,
        })
        .expect("set custom W/L");
    assert_eq!(state.snapshot().mip.preset, ActivePreset::Custom);
    assert_eq!(state.snapshot().mip.suggested_thickness_mm, None);

    let err = state.apply(SlabEvent::ApplySuggestedThickness);
    assert_eq!(err, Err(SlabError::NoSuggestedThickness));
    assert_eq!(
        state.snapshot().mip.thickness,
        SlabThickness::Millimeters(20.0)
    );
}

#[test]
fn k28_ten_thousand_deterministic_mixed_events_across_two_sessions() {
    let cfg = SlabConfig::new(SeriesKind::VerifiedHuCt, 45.0, 380.0, 0.8, 160.0)
        .with_wl_sensitivity(1.25)
        .with_three_d_available(false);

    let mut session_a = SlabState::new(cfg).expect("session A");
    let mut session_b = SlabState::new(cfg).expect("session B");
    let fixed_bytes = size_of::<SlabState>();

    // Deterministic xorshift64 stream (no clock, no external RNG).
    let mut seed: u64 = 0x0948_534C_4142_2026;
    let mut next_u64 = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    for step in 0..10_000_usize {
        let r = next_u64();
        let event = match r % 19 {
            0 => SlabEvent::SetMode(if (r >> 8) & 1 == 0 {
                SlabMode::Mip
            } else {
                SlabMode::MinIp
            }),
            1 => {
                let presets = [
                    WindowPreset::SeriesWindow,
                    WindowPreset::Custom,
                    WindowPreset::AutoContrast,
                    WindowPreset::Ct(CtPreset::LungNodule),
                    WindowPreset::Ct(CtPreset::Angio),
                    WindowPreset::Ct(CtPreset::Mediastinum),
                    WindowPreset::Ct(CtPreset::Bone),
                    WindowPreset::Ct(CtPreset::Airways),
                    WindowPreset::Ct(CtPreset::Emphysema),
                    WindowPreset::Ct(CtPreset::Thorax),
                    WindowPreset::Ct(CtPreset::BilePancreas),
                ];
                SlabEvent::SelectPreset(presets[((r >> 8) as usize) % presets.len()])
            }
            2 => {
                let l = ((r >> 10) % 2000) as f64 - 1000.0;
                let w = ((r >> 22) % 3000) as f64 - 200.0; // includes occasional <= 0 invalid width
                SlabEvent::SetCustomWindow { level: l, width: w }
            }
            3 => SlabEvent::ApplySuggestedThickness,
            4 => match (r >> 8) % 4 {
                0 => SlabEvent::SetThickness(SlabThickness::OneSlice),
                1 => SlabEvent::SetThickness(SlabThickness::Full),
                _ => {
                    let mm = ((r >> 12) % 500) as f64 * 0.13 - 2.0; // includes occasional <= 0
                    SlabEvent::SetThickness(SlabThickness::Millimeters(mm))
                }
            },
            5 => {
                let axis = match (r >> 8) % 3 {
                    0 => AnatomicalAxis::Axial,
                    1 => AnatomicalAxis::Coronal,
                    _ => AnatomicalAxis::Sagittal,
                };
                let step_mm = 0.5 + ((r >> 12) % 40) as f64 * 0.1;
                let max_mm = 4.0 + ((r >> 20) % 180) as f64;
                SlabEvent::SetOrientation {
                    axis,
                    step_mm,
                    max_mm,
                }
            }
            6 => SlabEvent::SetFreeRotation(((r >> 9) & 1) == 1),
            7 => SlabEvent::ModifiersChanged(InputModifiers {
                ctrl: ((r >> 8) & 1) == 1,
                shift: ((r >> 9) & 1) == 1,
                alt: ((r >> 10) & 1) == 1,
                space: ((r >> 11) & 1) == 1,
            }),
            8 | 9 => {
                let units = ((r >> 12) % 601) as f64 - 300.0;
                SlabEvent::Wheel { units }
            }
            10 => {
                let btn = match (r >> 8) % 3 {
                    0 => PointerButton::Left,
                    1 => PointerButton::Middle,
                    _ => PointerButton::Right,
                };
                SlabEvent::PointerDown { button: btn }
            }
            11..=13 => {
                let dx = ((r >> 10) % 81) as f64 - 40.0;
                let dy = ((r >> 18) % 81) as f64 - 40.0;
                SlabEvent::PointerMove {
                    dx_px: dx,
                    dy_px: dy,
                }
            }
            14 => {
                let btn = match (r >> 8) % 3 {
                    0 => PointerButton::Left,
                    1 => PointerButton::Middle,
                    _ => PointerButton::Right,
                };
                SlabEvent::PointerUp { button: btn }
            }
            15 => SlabEvent::DoubleClickLeft,
            16 => {
                let keys = [
                    SlabKey::ArrowUp,
                    SlabKey::ArrowDown,
                    SlabKey::PageUp,
                    SlabKey::PageDown,
                    SlabKey::Home,
                    SlabKey::End,
                    SlabKey::Plus,
                    SlabKey::Minus,
                    SlabKey::Escape,
                    SlabKey::W,
                    SlabKey::F,
                    SlabKey::I,
                ];
                SlabEvent::KeyPress(keys[((r >> 8) as usize) % keys.len()])
            }
            17 => SlabEvent::FocusLost,
            _ => SlabEvent::RequestThreeD,
        };

        let res_a = session_a.apply(event);
        let res_b = session_b.apply(event);
        assert_eq!(res_a, res_b, "divergence at step {step}");

        let snap_a = session_a.snapshot();
        let snap_b = session_b.snapshot();
        assert_eq!(snap_a, snap_b, "snapshot divergence at step {step}");
        assert_eq!(size_of_val(&session_a), fixed_bytes);

        // Verify finiteness and invariants after every single event.
        assert!(snap_a.wheel_remainder.is_finite());
        assert!(snap_a.wheel_remainder.abs() < 120.0);
        assert!(snap_a.bounds.step_mm().is_finite() && snap_a.bounds.step_mm() > 0.0);
        assert!(snap_a.bounds.min_mm().is_finite() && snap_a.bounds.min_mm() > 0.0);
        assert!(snap_a.bounds.max_mm().is_finite());
        assert!(snap_a.bounds.min_mm() <= snap_a.bounds.max_mm());

        for mode_snap in [snap_a.mip, snap_a.min_ip] {
            assert!(mode_snap.window.level().is_finite());
            assert!(mode_snap.window.width().is_finite() && mode_snap.window.width() > 0.0);
            if let SlabThickness::Millimeters(mm) = mode_snap.thickness {
                assert!(mm.is_finite());
                assert!(
                    mm >= snap_a.bounds.min_mm() && mm <= snap_a.bounds.max_mm(),
                    "mm={mm} out of [{}, {}] at step {step}",
                    snap_a.bounds.min_mm(),
                    snap_a.bounds.max_mm()
                );
            }
        }
    }
}

#[test]
fn k29_series_session_isolation_prevents_cross_series_leakage() {
    let mut series_a = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        120.0,
    ))
    .expect("series A");

    series_a
        .apply(SlabEvent::SetMode(SlabMode::MinIp))
        .expect("A MinIP");
    series_a
        .apply(SlabEvent::SetCustomWindow {
            level: -250.0,
            width: 900.0,
        })
        .expect("A custom W/L");
    series_a
        .apply(SlabEvent::SetThickness(SlabThickness::Full))
        .expect("A Full");
    series_a
        .apply(SlabEvent::SetFreeRotation(true))
        .expect("A free rot");
    series_a
        .apply(SlabEvent::ModifiersChanged(InputModifiers {
            ctrl: true,
            shift: true,
            alt: false,
            space: true,
        }))
        .expect("A modifiers");
    series_a
        .apply(SlabEvent::ModifiersChanged(InputModifiers::default()))
        .expect("clear ctrl for partial wheel");
    series_a
        .apply(SlabEvent::Wheel { units: 90.0 })
        .expect("A +90 remainder");
    series_a
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Left,
        })
        .expect("A active drag");

    // Construct Series B while Series A is still alive and heavily mutated.
    let mut series_b = SlabState::new(SlabConfig::new(
        SeriesKind::UnverifiedCt,
        55.0,
        280.0,
        2.0,
        80.0,
    ))
    .expect("series B");

    let snap_b = series_b.snapshot();
    assert_eq!(snap_b.active_mode, SlabMode::Mip);
    assert_eq!(snap_b.orientation, AnatomicalAxis::Axial);
    assert!(!snap_b.free_rotation);
    assert_eq!(snap_b.modifiers, InputModifiers::default());
    assert_eq!(snap_b.wheel_remainder, 0.0);
    assert_eq!(snap_b.active_gesture, None);
    assert_eq!(snap_b.mip.window, WindowLevel::new(55.0, 280.0).expect("w"));
    assert_eq!(
        snap_b.min_ip.window,
        WindowLevel::new(55.0, 280.0).expect("w")
    );
    assert_eq!(snap_b.mip.thickness, SlabThickness::Millimeters(20.0));

    // A +30 wheel on B must NOT combine with Series A's +90 remainder.
    let wheel_b = series_b
        .apply(SlabEvent::Wheel { units: 30.0 })
        .expect("B +30");
    assert!(wheel_b.is_noop());
}

#[test]
fn k30_slider_tenth_mm_rounding_and_duplicate_dedup() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        50.0,
    ))
    .expect("valid state");

    let first = state
        .apply(SlabEvent::SetThickness(SlabThickness::Millimeters(10.26)))
        .expect("slider 10.26 mm");
    assert_eq!(
        state.snapshot().mip.thickness,
        SlabThickness::Millimeters(10.3)
    );
    assert_eq!(
        first.projection,
        ProjectionDemand::Required(ProjectionTarget::Slab {
            mode: SlabMode::Mip,
            depth: EngineDepth::Millimeters(10.3),
        })
    );

    // Repeating 10.26 mm (or 10.3 mm) produces no redundant projection or panel work.
    let second = state
        .apply(SlabEvent::SetThickness(SlabThickness::Millimeters(10.26)))
        .expect("repeat slider 10.26 mm");
    assert!(second.is_noop());

    let third = state
        .apply(SlabEvent::SetThickness(SlabThickness::Millimeters(10.3)))
        .expect("repeat slider 10.3 mm");
    assert!(third.is_noop());
}

#[test]
fn lower_bound_formula_handles_sub_tenth_and_thin_volumes() {
    // When max_mm (0.05) < 0.1 and < 0.999 * step_mm, min(max_mm, max(0.1, 0.999 * step_mm)) == 0.05.
    let state = SlabState::new(SlabConfig::new(SeriesKind::NonCt, 100.0, 200.0, 0.2, 0.05))
        .expect("ultra-thin volume");
    let bounds = state.snapshot().bounds;
    assert_eq!(bounds.min_mm(), 0.05);
    assert_eq!(bounds.max_mm(), 0.05);
    assert_eq!(
        state.snapshot().mip.thickness,
        SlabThickness::Millimeters(0.05)
    );
}

#[test]
fn right_drag_width_stays_strictly_positive_and_recovers_smoothly() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        100.0,
        1.0,
        50.0,
    ))
    .expect("valid state");

    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Right,
        })
        .expect("right down");

    // gain = 100 * 0.005 * 1.0 = 0.5; dx = -500 -> raw = 100 - 250 = -150 -> clamped to 1e-3.
    let clamped = state
        .apply(SlabEvent::PointerMove {
            dx_px: -500.0,
            dy_px: 0.0,
        })
        .expect("drag far left");
    assert_eq!(
        clamped.window,
        Some(WindowLevel::new(40.0, 1e-3).expect("min positive width"))
    );

    // Dragging back right +460 px -> total_dx = -40 -> raw = 100 - 20 = 80.0.
    let recovered = state
        .apply(SlabEvent::PointerMove {
            dx_px: 460.0,
            dy_px: 0.0,
        })
        .expect("drag back right");
    assert_eq!(
        recovered.window,
        Some(WindowLevel::new(40.0, 80.0).expect("recovered width"))
    );
}

#[test]
fn ctrl_toggle_mid_slice_drag_resets_fractional_pixel_remainder() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");

    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Left,
        })
        .expect("left down");
    // +3 px (< 4 px normal step)
    let fx1 = state
        .apply(SlabEvent::PointerMove {
            dx_px: 0.0,
            dy_px: 3.0,
        })
        .expect("+3 px");
    assert_eq!(fx1.slice_motion, None);

    // Toggling Ctrl mid-drag resets remainder to 0.0 and switches to 12 px/step.
    state
        .apply(SlabEvent::ModifiersChanged(InputModifiers {
            ctrl: true,
            ..InputModifiers::default()
        }))
        .expect("press Ctrl mid-drag");
    let fx2 = state
        .apply(SlabEvent::PointerMove {
            dx_px: 0.0,
            dy_px: 10.0,
        })
        .expect("+10 px (< 12 px)");
    assert_eq!(fx2.slice_motion, None);
    let fx3 = state
        .apply(SlabEvent::PointerMove {
            dx_px: 0.0,
            dy_px: 2.0,
        })
        .expect("+2 px (= 12 px)");
    assert_eq!(fx3.slice_motion, Some(SliceMotion::Step(1)));
}

#[test]
fn stale_auto_contrast_rejected_after_user_switches_to_custom() {
    let mut state = SlabState::new(SlabConfig::new(SeriesKind::NonCt, 300.0, 600.0, 1.0, 100.0))
        .expect("valid NonCt");

    let req_fx = state
        .apply(SlabEvent::SelectPreset(WindowPreset::AutoContrast))
        .expect("request auto contrast");
    let Some(crate::slab::state::ExternalCommand::RequestAutoContrast(request_id)) =
        req_fx.external
    else {
        panic!("expected RequestAutoContrast with request_id");
    };
    state
        .apply(SlabEvent::SetCustomWindow {
            level: 250.0,
            width: 500.0,
        })
        .expect("user overrides with custom window");

    let before = state.clone();
    let res = state.apply(SlabEvent::ResolveAutoContrast {
        request_id,
        level: 100.0,
        width: 900.0,
    });
    assert_eq!(res, Err(SlabError::InactiveAutoContrast));
    assert_eq!(state, before);
}

#[test]
fn three_d_round_trip_preserves_both_slab_modes() {
    let mut state = SlabState::new(
        SlabConfig::new(SeriesKind::VerifiedHuCt, 40.0, 400.0, 1.0, 120.0)
            .with_three_d_available(true),
    )
    .expect("valid verified CT with 3D");

    // Customize MIP
    state
        .apply(SlabEvent::SelectPreset(WindowPreset::Ct(CtPreset::Angio)))
        .expect("MIP Angio");
    state
        .apply(SlabEvent::SetThickness(SlabThickness::Millimeters(15.0)))
        .expect("MIP 15 mm");

    // Customize MinIP and start a partial drag + wheel remainder
    state
        .apply(SlabEvent::SetMode(SlabMode::MinIp))
        .expect("switch MinIP");
    state
        .apply(SlabEvent::SelectPreset(WindowPreset::Ct(CtPreset::Airways)))
        .expect("MinIP Airways");
    state
        .apply(SlabEvent::SetThickness(SlabThickness::OneSlice))
        .expect("MinIP OneSlice");
    state
        .apply(SlabEvent::Wheel { units: 50.0 })
        .expect("partial wheel");
    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Left,
        })
        .expect("partial drag");

    // Navigate to 3D and return: transient gestures are cleaned, both MIP and MinIP configs remain intact.
    let fx = state.apply(SlabEvent::RequestThreeD).expect("request 3D");
    assert_eq!(
        fx.external,
        Some(crate::slab::state::ExternalCommand::OpenThreeD)
    );

    let snap = state.snapshot();
    assert_eq!(snap.active_gesture, None);
    assert_eq!(snap.wheel_remainder, 0.0);
    assert_eq!(snap.mip.preset, ActivePreset::Ct(CtPreset::Angio));
    assert_eq!(snap.mip.thickness, SlabThickness::Millimeters(15.0));
    assert_eq!(snap.min_ip.preset, ActivePreset::Ct(CtPreset::Airways));
    assert_eq!(snap.min_ip.thickness, SlabThickness::OneSlice);
}

#[test]
fn subnormal_ctrl_wheel_and_mid_drag_preset_override() {
    let mut state = SlabState::new(SlabConfig::new(
        SeriesKind::VerifiedHuCt,
        40.0,
        400.0,
        1.0,
        100.0,
    ))
    .expect("valid state");

    // Tiny non-zero Ctrl+wheel whose exp() rounds to 1.0 emits no redundant zoom transform.
    state
        .apply(SlabEvent::ModifiersChanged(InputModifiers {
            ctrl: true,
            ..InputModifiers::default()
        }))
        .expect("hold Ctrl");
    let tiny_zoom = state
        .apply(SlabEvent::Wheel { units: 1e-300 })
        .expect("sub-epsilon wheel");
    assert!(tiny_zoom.is_noop());

    // Selecting an explicit preset during an active right-drag terminates the stale W/L drag anchor.
    state
        .apply(SlabEvent::ModifiersChanged(InputModifiers::default()))
        .expect("release Ctrl");
    state
        .apply(SlabEvent::PointerDown {
            button: PointerButton::Right,
        })
        .expect("start right drag");
    state
        .apply(SlabEvent::SelectPreset(WindowPreset::Ct(CtPreset::Bone)))
        .expect("override with Bone preset");
    assert_eq!(state.snapshot().active_gesture, None);
    let move_after = state
        .apply(SlabEvent::PointerMove {
            dx_px: 10.0,
            dy_px: 10.0,
        })
        .expect("move after override");
    assert!(move_after.is_noop());
    assert_eq!(state.snapshot().mip.window.level(), 500.0);
    assert_eq!(state.snapshot().mip.window.width(), 2000.0);
}
