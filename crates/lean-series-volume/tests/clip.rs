//! A classic multi-frame clip is a time series; it is not taken into a volume (MPR/MIP/3D), and an
//! explicit reason is given. Single-frame native slices in the same series are not affected (the
//! clip is a separate candidate).
mod common;

use common::*;
use lean_series_volume::{Rejection, assess};

#[test]
fn a_multiframe_clip_is_rejected_for_volumes_with_an_explicit_reason() {
    let dir = TempDir::new("clip-volume");
    let mut plain = Spec::ct(6);
    plain.alloc = 8;
    plain.stored = 8;
    plain.signed = false;
    plain.padding = None;
    plain.rescale = false;
    plain.tag = "plain";
    plain.write(dir.path());
    let mut clip = Spec::ct(1);
    clip.series = 2;
    clip.tag = "clip";
    clip.tweak = Some(|_, s: &mut Synth| {
        s.ui(0x0008, 0x0016, "1.2.840.10008.5.1.4.1.1.7.2")
            .is(0x0028, 0x0008, "5")
            .raw(0x0028, 0x0009, "AT", vec![0x18, 0x00, 0x63, 0x10])
            .ds(0x0018, 0x1063, "50")
            .shape(4, 3, 8, 8, 0)
            .remove(0x0028, 0x1052)
            .remove(0x0028, 0x1053)
            .remove(0x0028, 0x0120)
            .remove(0x0028, 0x0121)
            .pixel_ob((0..60u8).collect());
    });
    clip.write(dir.path());
    let index = scan(dir.path());
    assert!(
        assess(&index, &only_key(&index, 1, 1)).is_ok(),
        "native kabul"
    );
    let err = assess(&index, &only_key(&index, 1, 2)).unwrap_err();
    assert!(
        matches!(err, Rejection::UnsupportedPixels(w) if w.contains("multi-frame clip")),
        "{err}"
    );
}
