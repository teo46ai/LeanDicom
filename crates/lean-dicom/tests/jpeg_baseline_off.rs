//! In the default build (`jpeg-baseline` off), `.50` is ONLY recognized: pixels are not decoded and
//! it is not displayable; the error value is the same as before (`UnsupportedTransferSyntax`). It
//! is also the same with `jpeg-lossless` on (the features are independent).
#![cfg(not(feature = "jpeg-baseline"))]
mod support;

use lean_dicom::*;
use support::jpeg50;
use support::*;

#[test]
fn baseline_is_detected_but_never_decoded_without_the_feature() {
    let g: Vec<u8> = (0..13 * 11).map(|i| (i * 7) as u8).collect();
    let data = jpeg50::encode(&g, 13, 11, &jpeg50::quant());
    let mut s = Synth::ct();
    s.shape(11, 13, 8, 8, 0).jpeg_baseline(&data, 2);
    let bytes = s.build();
    let meta = read(&bytes).unwrap();
    let ts = TransferSyntax::JpegBaseline;
    assert_eq!(meta.file.transfer_syntax, ts);
    assert!(ts.pixel_codec().is_none());
    assert!(!meta.capabilities(&ReadLimits::default()).pixel_displayable);
    assert_eq!(
        decode(&bytes).unwrap_err(),
        DicomError::UnsupportedTransferSyntax(ts)
    );
}
