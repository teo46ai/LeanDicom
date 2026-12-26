//! An auto-contrast reply against a right button that is down (09H).

use crate::slab::state::SlabEvent::*;
use crate::slab::state::*;

fn pending() -> (SlabState, AutoContrastRequestId) {
    let config = SlabConfig::new(SeriesKind::NonCt, 40., 400., 1., 100.).with_session_id(5);
    let mut s = SlabState::new(config).unwrap();
    let effects = s.apply(SelectPreset(WindowPreset::AutoContrast)).unwrap();
    let Some(ExternalCommand::RequestAutoContrast(id)) = effects.external else {
        panic!("no request")
    };
    (s, id)
}

fn reply(request_id: AutoContrastRequestId) -> SlabEvent {
    ResolveAutoContrast {
        request_id,
        level: 711.,
        width: 123.,
    }
}

const DOWN: SlabEvent = PointerDown {
    button: PointerButton::Right,
};
const UP: SlabEvent = PointerUp {
    button: PointerButton::Right,
};

fn drag(s: &mut SlabState, dx: f64, dy: f64) -> WindowLevel {
    s.apply(PointerMove {
        dx_px: dx,
        dy_px: dy,
    })
    .unwrap();
    s.snapshot().mip.window
}

fn assert_window(w: WindowLevel, level: f64, width: f64) {
    assert!(
        (w.level() - level).abs() < 1e-9 && (w.width() - width).abs() < 1e-9,
        "{w:?}"
    );
}

#[test]
fn reply_before_or_after_the_press_gives_the_same_drag() {
    let (mut before, id) = pending();
    before.apply(reply(id)).unwrap();
    before.apply(DOWN).unwrap();
    let (mut after, id) = pending();
    after.apply(DOWN).unwrap();
    after.apply(reply(id)).unwrap();
    // Gain and width come from the accepted window: 123 * 0.005 per pixel.
    assert_window(drag(&mut before, 10., -2.), 711. + 1.23, 123. + 6.15);
    assert_window(drag(&mut after, 10., -2.), 711. + 1.23, 123. + 6.15);
}

#[test]
fn zero_motion_neither_cancels_the_request_nor_moves_the_baseline() {
    let (mut s, id) = pending();
    s.apply(DOWN).unwrap();
    assert_window(drag(&mut s, 0., 0.), 40., 400.);
    s.apply(reply(id)).unwrap();
    assert_window(drag(&mut s, 0., 0.), 711., 123.);
}

#[test]
fn a_plain_right_click_keeps_the_request() {
    let (mut s, id) = pending();
    s.apply(DOWN).unwrap();
    s.apply(UP).unwrap();
    s.apply(reply(id)).unwrap();
    assert_window(s.snapshot().mip.window, 711., 123.);
    assert_eq!(s.snapshot().mip.preset, ActivePreset::AutoContrast);
}

#[test]
fn a_reply_after_the_first_real_motion_is_refused_and_escape_restores() {
    let (mut s, id) = pending();
    s.apply(DOWN).unwrap();
    let moved = drag(&mut s, 3., 0.);
    assert!(s.apply(reply(id)).is_err());
    assert_eq!(s.snapshot().mip.window, moved);
    s.apply(KeyPress(SlabKey::Escape)).unwrap();
    assert_window(s.snapshot().mip.window, 40., 400.);
}

#[test]
fn moving_out_and_back_is_still_a_real_edit() {
    let (mut s, id) = pending();
    s.apply(DOWN).unwrap();
    drag(&mut s, 4., 0.);
    drag(&mut s, -4., 0.);
    assert!(s.apply(reply(id)).is_err());
    assert_window(s.snapshot().mip.window, 40., 400.);
}

#[test]
fn escape_after_a_reply_and_a_drag_returns_to_the_reply() {
    let (mut s, id) = pending();
    s.apply(DOWN).unwrap();
    s.apply(reply(id)).unwrap();
    drag(&mut s, 50., 50.);
    s.apply(KeyPress(SlabKey::Escape)).unwrap();
    assert_window(s.snapshot().mip.window, 711., 123.);
    assert_eq!(s.snapshot().mip.preset, ActivePreset::AutoContrast);
}
