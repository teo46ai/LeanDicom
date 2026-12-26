use crate::slab::state::*;
use SlabEvent::*;
fn setup() -> (SlabState, AutoContrastRequestId) {
    let mut s =
        SlabState::new(SlabConfig::new(SeriesKind::NonCt, 40., 400., 1., 100.).with_session_id(87))
            .unwrap();
    let Some(ExternalCommand::RequestAutoContrast(id)) = s
        .apply(SelectPreset(WindowPreset::AutoContrast))
        .unwrap()
        .external
    else {
        panic!()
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
#[test]
fn no_motion_escape_cannot_erase_an_accepted_result() {
    let (mut s, id) = setup();
    s.apply(PointerDown {
        button: PointerButton::Right,
    })
    .unwrap();
    let acknowledged = s.apply(reply(id)).is_ok();
    let visible = s.snapshot().mip.window;
    s.apply(KeyPress(SlabKey::Escape)).unwrap();
    if acknowledged {
        assert_eq!(s.snapshot().mip.window, visible);
    } else {
        assert_eq!(visible, WindowLevel::new(40., 400.).unwrap());
    }
}
#[test]
fn drag_after_delayed_reply_must_start_at_visible_window() {
    let (mut s, id) = setup();
    s.apply(PointerDown {
        button: PointerButton::Right,
    })
    .unwrap();
    let _ = s.apply(reply(id));
    let visible = s.snapshot().mip.window;
    s.apply(PointerMove {
        dx_px: 1.,
        dy_px: 0.,
    })
    .unwrap();
    assert_eq!(s.snapshot().mip.window.level(), visible.level());
}
#[test]
fn external_geometry_invalidation_keeps_new_request_alive() {
    let (mut s, old) = setup();
    s.apply(ExternalProjectionChanged).unwrap();
    let Some(ExternalCommand::RequestAutoContrast(new)) = s
        .apply(SelectPreset(WindowPreset::AutoContrast))
        .unwrap()
        .external
    else {
        panic!()
    };
    let before = s.snapshot();
    assert!(s.apply(reply(old)).is_err());
    assert_eq!(before, s.snapshot());
    assert!(s.apply(reply(new)).is_ok());
}
