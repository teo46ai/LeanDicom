//! A color image does not enter the volume; if a color object is in the same series, the gray stack
//! does not build a volume either (no incomplete volume from silently dropped color slices). A gray
//! stack in a separate series is not affected.
mod common;

use common::*;
use lean_series_volume::{Rejection, assess};

fn plain(series: u32, tag: &'static str) -> Spec {
    let mut s = Spec::ct(6);
    s.series = series;
    s.alloc = 8;
    s.stored = 8;
    s.signed = false;
    s.padding = None;
    s.rescale = false;
    s.tag = tag;
    s
}

fn color(series: u32) -> Spec {
    let mut c = Spec::ct(1);
    c.series = series;
    c.tag = "color";
    c.tweak = Some(|_, s: &mut Synth| {
        s.ui(0x0008, 0x0016, "1.2.840.10008.5.1.4.1.1.7")
            .shape(4, 3, 8, 8, 0)
            .cs(0x0028, 0x0004, "RGB")
            .us(0x0028, 0x0002, 3)
            .us(0x0028, 0x0006, 0)
            .remove(0x0028, 0x1052)
            .remove(0x0028, 0x1053)
            .remove(0x0028, 0x0120)
            .remove(0x0028, 0x0121)
            .pixel_ob((0..36u8).collect());
    });
    c
}

#[test]
fn color_never_enters_a_volume_and_mixed_series_are_not_silently_reduced() {
    let dir = TempDir::new("color-volume");
    plain(1, "gray").write(dir.path());
    color(1).write(dir.path());
    plain(2, "other").write(dir.path());
    let index = scan(dir.path());
    // Separate gray series: volume candidate.
    assert!(assess(&index, &only_key(&index, 1, 2)).is_ok());
    // Series 1: gray stack and color stack; both are rejected, reasons kept separate.
    let keys = keys_of(&index, 1, 1);
    assert_eq!(keys.len(), 2, "gray and color separate candidates");
    let reasons: Vec<String> = keys
        .iter()
        .map(|k| match assess(&index, k).unwrap_err() {
            Rejection::UnsupportedPixels(w) => w.to_string(),
            other => panic!("unexpected refusal: {other}"),
        })
        .collect();
    assert!(
        reasons.iter().any(|r| r.contains("color image: volume")),
        "{reasons:?}"
    );
    assert!(
        reasons
            .iter()
            .any(|r| r.contains("color image present in series")),
        "{reasons:?}"
    );
}

#[test]
fn unsupported_pixel_rejections_have_stable_detail_codes() {
    use lean_series_volume::{PIXELS_CLIP, PIXELS_COLOR};
    assert_eq!(
        Rejection::UnsupportedPixels(PIXELS_COLOR).detail(),
        "pixels_color"
    );
    assert_eq!(
        Rejection::UnsupportedPixels(PIXELS_CLIP).detail(),
        "pixels_multiframe_clip"
    );
    assert_eq!(Rejection::UnsupportedPixels("x").detail(), "pixels_other");
    assert_eq!(Rejection::IdentityConflict.detail(), "identity_conflict");
}
