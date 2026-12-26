//! Lossy JPEG Baseline (`.50`) series is not taken into a volume (MPR/MIP/3D); an explicit reason
//! is given. The native series of the same pixels is accepted (the rejection comes only from the
//! transfer syntax). In the default build `.50` is already undecodable and is rejected for the old
//! "transfer syntax" reason.
mod common;

use common::*;
use lean_series_volume::{Rejection, assess};

fn spec(lossy: bool) -> Spec {
    let mut s = Spec::ct(6);
    s.alloc = 8;
    s.stored = 8;
    s.signed = false;
    s.padding = None;
    s.rescale = false;
    s.tag = if lossy { "lossy" } else { "plain" };
    if lossy {
        s.tweak = Some(|_, synth: &mut Synth| {
            synth.jpeg_baseline_native(2, false);
        });
    }
    s
}

#[test]
fn baseline_series_is_rejected_for_volumes_with_an_explicit_reason() {
    let dir = TempDir::new("lossy-volume");
    let plain = spec(false);
    plain.write(dir.path());
    let mut lossy = spec(true);
    lossy.series = 2;
    lossy.write(dir.path());
    let index = scan(dir.path());
    assert!(
        assess(&index, &only_key(&index, 1, 1)).is_ok(),
        "native kabul"
    );
    let err = assess(&index, &only_key(&index, 1, 2)).unwrap_err();
    if cfg!(feature = "jpeg-baseline") {
        assert!(
            matches!(err, Rejection::UnsupportedPixels(w) if w.contains("lossy JPEG (.50)")),
            "{err}"
        );
    } else {
        assert!(
            matches!(
                err,
                Rejection::UnsupportedPixels("codec or format" | "transfer syntax")
            ),
            "{err}"
        );
    }
}
