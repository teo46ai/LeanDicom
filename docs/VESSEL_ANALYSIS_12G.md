# 12G — Vessel Analysis (experimental)

Centerline of a vessel between two points in contrast-enhanced CT, its straightened view (CPR), cross-sections, and lumen measurements that can be corrected by hand. Development prototype. For education, research, and software development. Not for clinical use. **Tested only with synthetic vessels; it says nothing about performance on real patients or about clinical accuracy.**

## 1. Structure

| Location | Job |
|---|---|
| `lean-volume/src/vessel/sampler.rs` | Calibrated trilinear sampling; outside the volume and padding are `NaN` |
| `.../search.rs` | Point recognition (`probe`), path search (`chain`), averaging and smoothing (`refine`), warnings |
| `.../curve.rs` | Arc-length curve, minimal-rotation frame |
| `.../section.rs`, `measure.rs` | Lumen edge (72 rays); area, equivalent diameter, Feret |
| `.../phantom.rs` | Synthetic vessels with known formulas (testing and demonstration) |
| `lean-viewer/src/vessel/doc.rs` | Points, paths, contour corrections, undo / redo |
| `.../work.rs` | One worker thread per window: path first, then cross-sections; the newest request is valid |
| `.../views.rs`, `state.rs`, `overlay.rs`, `graph.rs`, `panel.rs`, `mod.rs` | Views, state, drawing, graph, panel, window |

The volume is the same `Arc<Volume>` as in the other windows; there is no second copy. No new dependency, `unsafe` or GPU code. Images are computed on the CPU at drawing time, for the number of pixels on screen; the numbers and the image always come from the same state.

## 2. Coordinates

The single system is the DICOM patient coordinate system (mm, LPS). The position on the path `s` is the distance in mm along the centerline from A. Cross-sections are kept at stations spaced 0.5 mm apart. The horizontal axis of the CPR is `s`, and both axes have the same scale. Straightening distorts the shape of the surrounding structures: on the CPR, only the length along the vessel can be read.

## 3. Algorithm

1. The lumen and floor brightness are found around the clicked point. If they are not separated enough, the point is rejected and the reason is written.
2. Adjacent voxels within A's brightness range are collected until they reach B; the cheapest path by distance from the edge is chosen. If the brightness is interrupted, no bridge is built: "Path could not be verified" is shown, along with the range.
3. The path is pulled to the middle of the cross-sections and smoothed. The centerline cannot turn more tightly than the lumen radius; loops formed at a fork are opened by this rule.
4. Suspicious places are listed: weak contrast, sudden narrowing, diameter or brightness jumps, very sharp turns. No confidence percentage is given.
5. In a cross-section, each ray stops at the half-value between the lumen and the immediately outside tissue. No circle or ellipse is assumed.

An intermediate point re-runs the search only within its own range. In a series other than verified HU-calibrated CT (for example MR), the path and contour are drawn by hand only, and this is marked. In XA/RF and irregular volumes, the button is disabled together with them.

## 4. Measurement definitions

- **Area:** inside of the contour, mm². **Equivalent diameter:** diameter of the circle with the same area, 2·√(A/π).
- **Min. Feret:** smallest width between two parallel lines. **Max. Feret:** the two farthest points on the contour.
- **Manual diameter:** two points drawn by the user; listed separately from the others.
- **Reduction:** 100×(1 − D/D_ref) and 100×(1 − A/A_ref). Each is computed separately and not clamped (it can be negative); it is shown only when both contours are approved. It is not a diagnosis or a degree of stenosis.
- States: Suggested, Manually corrected, Approved, Not measurable (with reason). If the path changes, that path's contours, markers and comparisons are removed; "Undo" restores them.

## 5. Error table (synthetic, against formula)

Center and diameter: median / p95 / max, mm. Area: p95 relative error.

| Scene | Center | Length | Diameter | Area | Unmeasurable |
|---|---|---|---|---|---|
| Straight oblique 8 mm | 0.01 / 0.02 / 0.03 | 0.00% | 0.06 / 0.09 / 0.14 | 2.3% | 0/135 |
| Arc 7 mm | 0.01 / 0.02 / 0.03 | −0.01% | 0.06 / 0.09 / 0.11 | 2.6% | 0/113 |
| U 6 mm | 0.01 / 0.03 / 0.03 | −0.02% | 0.08 / 0.12 / 0.17 | 4.1% | 0/218 |
| S elliptical 7×4.4 | 0.02 / 0.03 / 0.04 | −0.03% | 0.11 / 0.18 / 0.24 | 6.3% | 0/124 |
| S 50% narrowing 8 mm | 0.02 / 0.03 / 0.04 | −0.04% | 0.08 / 0.12 / 0.14 | 3.8% | 0/123 |
| Thick slice 2.5 mm, vessel 6 mm | 0.02 / 0.04 / 0.05 | +0.08% | 0.12 / 0.22 / 0.28 | 7.1% | 0/137 |
| Thin 2.6 mm | 0.01 / 0.02 / 0.03 | −0.04% | 0.08 / 0.12 / 0.15 | 9.4% | 0/84 |
| Bifurcation, main branch | 0.01 / 0.30 / 0.98 | +0.44% | 0.05 / 0.11 / 0.84 | 2.7% | 3/162 |
| Vein, adjacent | 0.10 / 0.12 / 0.13 | +0.01% | 0.14 / 0.21 / 0.24 | 6.8% | 14/161 |
| Bone, adjacent | 0.04 / 0.06 / 0.07 | +0.01% | 0.02 / 0.06 / 0.09 | 2.0% | 0/161 |
| Calcified wall | 0.01 / 0.66 / 0.81 | +0.58% | 0.04 / 0.89 / 1.10 | **27.5%** | 1/162 |

In the product, at 8 mm / 4 mm narrowing: diameter reduction 50.4%, area reduction 75.4% (expected 50 and 75).

## 6. Known failure cases

- **Adjacent bend:** if two legs touch each other, the path takes a shortcut (about 42–48 mm instead of 105). A sharp-turn warning appears; an intermediate point placed at the bend corrects it (error 0.1%).
- **Transition to a side branch:** the line stays inside the vessel but turns sharply at the split and warns; cross-sections there may be unmeasurable.
- **Calcification:** bright plaque is confused with the lumen; the area error grows. The contour must be corrected by hand.
- **Complete occlusion, very weak contrast (+50 HU):** no path is suggested.
- Stent, motion, metal artifact and real CT noise were not tested.

## 7. Performance (RTX 5070 Ti, DX12, 512×512×1000 synthetic volume, 387 mm vessel)

The path target is about 1 s; the navigation target is p95 16.7 ms. The figures are in `artifacts/12G/perf/OLCUM.txt`. Search memory is taken temporarily from the managed budget and returned when the job finishes; nothing is drawn while idle.

## 8. Testing

`--vessel-show` (demonstration), `--vessel-smoke r.json --volume-shots DIR`, `--vessel-bench r.json --volume-size 512x1000`. The check runs the product itself: synthetic DICOM folder, index, volume, button, two clicks, suggestion, intermediate point, CPR, graph, cross-section, manual correction, undo, PNG, Esc. Input is given to the window's event handler; **physical mouse input and OS messages were not tested.** Algorithm tests: `cargo test -p lean-volume --test vessel`.

## 9. Deliberately not done

Saving the measurement table as CSV (it was optional in the request), automatic stenosis search, saving paths to disk. Paths are kept in memory while the study stays open (at most four series).
