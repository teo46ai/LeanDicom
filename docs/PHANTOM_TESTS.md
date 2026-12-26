# Synthetic phantoms (06A)

512×512 technical phantoms (no clinical anatomy). `tests/common/phantoms.rs` produces the stored values. `Spec::build` writes real binary DICOM (`lean-dicom/tests/support`). The pipeline is: DICOM bytes → `lean-dicom` reader → `lean-decode` engine (strict request) → `lean-render` → PNG. There is no shortcut from the generator to PNG.
The example also verifies that the decoded stored values are exactly the same as the generated values.

| Phantom | Content |
|---|---|
| A ct_calibration | 11 vertical bands: -1000, -800, -100, 0, 40, 80, 150, 300, 700, 1000, 1500 HU (slope 1, intercept -1024) |
| B smooth_gradient | smooth 16-bit gradient |
| C full_range_ramp | 0..65535, full range |
| D signed_pixels | signed ramp + -32768/32767 edge stripes |
| E fractional_rescale | 12-bit, slope 0.25, intercept -100.5 |
| F padding | padding=0 background, disk, real dark square (stored 1) in the center |
| G monochrome1 | same content as H, MONOCHROME1 |
| H geometric | top-left square, top-right circle, bottom-left triangle, bottom-right rectangle, center rings, thin line pairs (asymmetric: orientation errors are visible) |

## Outputs
`cargo run -p lean-render --release --example render_phantoms` → `artifacts\06A` (outside git, `.gitignore: /artifacts/`):
`01_CT_SoftTissue_W400_L40.png`, `02_CT_Lung_W1500_L-600.png`, `03_CT_Bone_W2000_L500.png`, `04_CT_Narrow_W80_L40.png`, `05_CT_Inverted.png`,
`06_Linear_Gradient.png`, `07_LinearExact_Gradient.png`, `08_Sigmoid_Gradient.png`, `09_Signed_Pixels.png`, `10_Fractional_Rescale.png`, `11_Padding.png`,
`12_Monochrome1.png`, `13_Geometric_Phantom.png`, `14_Gray16.png` (+ `manifest.txt`, `dicom/*.dcm`). The PNG writer (uncompressed deflate, CRC32/Adler32, no external dependency) is only in test and example code.
Verification: width, height, bit depth, grayscale mode, pixels, orientation, FNV checksum. Independent Python reader: `tools/verify_pydicom.py` (see `RENDER_PARITY.md`).
Note: 01–05 and 13 contain bands with the same gray mapping. 06 and 07 give the same 8-bit output over the full range (same checksum). With LINEAR and LINEAR_EXACT under automatic window, they fall to the same codes in this way; the difference is in the internal half-unit calculation.

## Tests (`tests/phantoms.rs`)
CT bands with hand-computed gray levels. The geometric phantom differs from its horizontally or vertically flipped version (an orientation error is caught). The padding background is black, and the real dark pixel stays separate. PNG writer round trip, and 16-bit big-endian.

## 06A.1
- `15_Sigmoid_Span.png`: 12-bit 0..4095 ramp, SIGMOID c=2048 w=1024 (below the center, the center, above the center). Tests: monotonicity, saturation at the ends, center ≈ 127–128, symmetry of x and N-1-x (sum ≈ 255 ± 3), independent samples.
- LINEAR and LINEAR_EXACT were separated by a numeric test in the same narrow window (c=100, w=4): at x=100, 2/3 and 0.5; at x=101, 1.0 and 0.75. (06 and 07 give identical output under the automatic window, so on their own they do not show the difference.)
- The existing 14 outputs were kept under `artifacts/06A_baseline` for comparison. New outputs are in `artifacts/06A`.
