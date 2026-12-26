//! Without their features JPEG-LS and JPEG 2000 are recognized, not decoded.
#![cfg(not(any(feature = "jpeg-ls", feature = "jpeg-2000")))]

mod support;

use lean_dicom::DicomError;
use support::streams::{J2K, J2K_LOSSLESS, JLS, JLS_NEAR};

#[test]
fn the_syntaxes_are_named_and_refused() {
    for uid in [JLS, JLS_NEAR, J2K_LOSSLESS, J2K] {
        let mut s = support::Synth::ct();
        s.ts = uid.into();
        s.pixel_encapsulated(vec![0; 8]);
        let bytes = s.build();
        let meta = support::read(&bytes).unwrap();
        assert!(!meta.capabilities(&Default::default()).pixel_displayable);
        assert!(matches!(
            support::decode(&bytes).map(|_| ()),
            Err(DicomError::UnsupportedTransferSyntax(_))
        ));
    }
}
