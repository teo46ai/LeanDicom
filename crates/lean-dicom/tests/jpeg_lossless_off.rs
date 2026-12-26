//! In the default build (feature off), `.70` is ONLY recognized: pixels are not decoded and it is
//! not displayable. The error values for `.70` and `.57` are the same as before the change
//! (`UnsupportedTransferSyntax`).
#![cfg(not(feature = "jpeg-lossless"))]
mod support;

use lean_dicom::*;
use support::jpeg::{self, flat};
use support::*;

#[test]
fn sv1_is_detected_but_never_decoded_without_the_feature() {
    let codes: Vec<u16> = (0..12).map(|i| i * 300).collect();
    for (uid, ts) in [
        ("1.2.840.10008.1.2.4.70", TransferSyntax::JpegLosslessSv1),
        ("1.2.840.10008.1.2.4.57", TransferSyntax::JpegLossless),
    ] {
        let mut s = Synth::ct();
        s.shape(3, 4, 16, 12, 0);
        let data = jpeg::even(jpeg::stream(&codes, 3, 4, 12, &flat()));
        s.pixel_items(jpeg::items(&[data])).transfer_syntax(uid);
        let bytes = s.build();
        let meta = read(&bytes).unwrap();
        assert_eq!(meta.file.transfer_syntax, ts);
        assert!(ts.pixel_codec().is_none());
        assert!(!meta.capabilities(&ReadLimits::default()).pixel_displayable);
        assert_eq!(
            decode(&bytes).unwrap_err(),
            DicomError::UnsupportedTransferSyntax(ts)
        );
    }
}
