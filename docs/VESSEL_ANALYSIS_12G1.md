# Vessel Analysis 12G.1 — fast navigation, ratios, drawing aids

Development prototype. For education, research, and software development. Not for clinical use. All numbers in this document come from synthetic vessels with known formulas. Real CT and a physical mouse have not been tested. For the structure and method of 12G, see `docs/VESSEL_ANALYSIS_12G.md`; this document describes only what changed in 12G.1.

## 1. What changed

| Topic | 12G | 12G.1 |
|---|---|---|
| Navigation | wheel, arrows, graph click | + Shift + wheel (2×/5×/10×), Shift + left-drag scan, first/last, previous/next problem |
| Comparison | two cross-sections selected and approved separately (7 steps) | single action "Approve Contour and Set as Reference", live preview, single action "Approve Contour and Compare" (4 steps) |
| Ratio calculation | `doc::change` | `compare::ratio` — single source; panel, on-image text and PNG all come from here |
| Drawing | line was closed as drawn | resampling, small gap closing, partial redraw; on an invalid drawing the previous contour is kept |
| Unmeasurable cross-section | manual drawing only | + "Suggest Boundary": estimated contour from neighbors and the image (gives no measurement) |
| Calcification | lumen part between calcification and wall was cut | counted as lumen; calcification is not counted |
| Pages | Path / Cross-section / Measurements, 4 steps | Path / Compare / View, 3 steps: Select Vessel, Check Path, Compare |

Source: `lean-viewer/src/vessel/{nav,compare,draw}.rs` new; `state, mod, panel, overlay, graph, doc, check` changed. Core: `lean-volume/src/vessel/section.rs` (`find` rules, `suggest`), `phantom.rs` (`Scene::lumen`).

## 2. Fast navigation

- **Shift + wheel:** step × speed. Speed is set in the panel as "Shift speed 2× 5× 10×" (default 5×). Step and speed are shown next to the cursor for 1.4 s ("Fast ×5 · step 5.0 mm"). When Shift is pressed and released, and when speed changes, the wheel's fractional accumulation is reset. While a path is being prepared, cross-section, CPR and graph move to the same arc position; in the planning phase, cross-sections on the source plane are skipped by the speed amount. Shift + arrow keys use the same multiplier.
- **Shift + left-drag:** scan without selecting a tool. Horizontal on CPR and graph, vertical on the cross-section. `nav::Scan` computes the position from the cursor's distance from the press point: near it, 10 px ≈ 0.5 mm; one view width ≈ the whole vessel. The position depends on the cursor, not on accumulation: a change of direction takes effect on the first pixel; a cursor that overshoots the end by 200 px moves back immediately when it returns (the anchor point is moved to the end). Logical pixels are used; DPI and zoom do not change the result.
- **Ownership:** the movement is set at press time (`Drag::Scan`). If Shift is released before the mouse, scanning continues; Shift pressed during drawing does not turn the drawing into a scan. Shift + click creates no point, contour or marker (if there is nothing to scan, `Drag::Idle`). Esc stops the scan and returns to the cross-section where it started; loss of focus ends the movement.
- The source view title reads "slice-linked" or "independent".
- The Shift + click length marker from 12G was removed. The interval is now selected on the graph by **right-dragging**, or via Advanced › "Mark Here".
- Valid only in the Vessel Analysis window; the main 2D, 3D and MPR shortcuts are unchanged.

Not done: touchpad inertia handling as a separate step; a status text for a pending frame (images are computed synchronously at drawing time, so the number on screen and the contour always come from the same version).

## 3. Reference and ratios

Flow: go to a healthy cross-section → **Approve Contour and Set as Reference** → navigate (preview) → **Find Narrowest Candidate** (optional) → **Approve Contour and Compare**.

- Going to a place is not approval. Once the reference is fixed, every cross-section you browse is labeled "Preview · contour not approved"; preview is only for contours that carry a measurement (it does not exist for estimated, unmeasurable or unapproved paths).
- A fixed result does not change by navigating. "Live Follow" opens a preview next to the fixed result. Also available: "Go to Reference", "Go to Target", "Reselect" (drops the target), "Clear" (drops both).
- On the comparison page, two small cross-section views, one for the reference and one for the target (or the displayed cross-section), show their contours at the same physical scale.
- Formula: `100 × (1 − D / Dref)` and `100 × (1 − A / Aref)`, from unrounded measurements (`compare::ratio`). Area is always the area of the contour. A diameter metric is chosen and named in the text: **Equivalent Diameter** (2·√(A/π)) or **Min. Feret**; the same metric is applied to both.
- If the target is larger, "widening" is written and the ratio is not clamped (4 → 8 mm: diameter widening 100%, area 300%).
- Zero, infinite or undefined measurement: no result. An empty state shows neither 0% nor 100%.
- A fixed result is cleared immediately when: the reference or target contour changes, the path changes, another path is selected, or the contour becomes estimated. Undo restores it exactly. An approved contour is stored in the document, so a late background calculation cannot change it.
- Only a fixed, valid ratio is written to PNG; the preview is not.
- **Find Narrowest Candidate:** within the marked range (or the whole path if none is marked), it goes to the *measured* cross-section where the selected metric is smallest on the graph. Unmeasured or estimated cross-sections cannot be candidates, and their count is written ("N cross-sections unmeasured or estimated: the candidate does not include them"). If cross-sections are still being computed, no candidate is given. Calcification, a lumen narrower than four voxels, nearby branching, the image edge and low contrast are written as "Caution". A candidate is not a diagnosis; the user always chooses the reference.
- On the graph: reference triangle, target frame, candidate ring, current-position line and point. Advanced › "Percent Graph" draws the curve as a percentage of the reference; the raw profile returns with the same button. There is no smoothing.
- There is no clinical grade, no NASCET name and no standalone "stenosis %" text.

## 4. Drawing aids

- A freehand line is resampled at equal steps (`draw::tidy`); the first point is exactly where the press occurred; coordinates that are not numbers are not accepted.
- A single click, a short straight line, a back-and-forth line, a self-intersecting line, and a line that does not enclose the centerline do not become a contour. The previous valid contour remains, and the reason is written.
- **Small gap:** if the gap between the endpoints is shorter than a quarter of the line, the line is closed with a curve that follows the direction of the endpoints. A dashed preview is shown while drawing; releasing accepts it, Esc cancels. Wide gaps are not closed.
- **Partial redraw:** if the line starts and ends on the old contour, only the short arc between them changes. A line much longer than the arc it changes is rejected.
- The capture radius is logical (10 px); the measurement is physical. When the cursor is near the contour, the line thickens and handles appear. On a corrected cross-section, the automatic suggestion stays below as a faint line.
- **Suggest Boundary:** works only on a cross-section that is unmeasurable because "bright area does not close", and only when measured cross-sections exist within 6 mm on both sides. Each ray starts from the radius between the neighbors and takes the nearby real image edge (`section::suggest`); if the image shows no edge, the interpolated value stays. No suggestion is given for loss of contrast, a data edge, a very small lumen, or distant neighbors.
- States are also distinguished by line style, not only color: suggested = dashed; **estimated = dotted and notched (purple)**; manually corrected; approved = solid. An estimated contour has no measurement: it does not enter the ratio, the narrowest candidate, the graph curve or any numeric output, and "Approve" and "Set as Reference" do not accept it. When the user shapes it by hand it becomes "Manually corrected", is measured, and can then be approved. There is no bulk approval.
- "Previous Problem / Next Problem" moves between unmeasured and estimated sections; the graph shows their marks.

Not done: magnifier, use of the image edge in the closing curve, dragging individual handles (a drag affects the whole neighborhood).

## 5. Accuracy: paired comparison with 12G

Same scenes, same clicks (`tests/vessel.rs`, `hard_sections_against_the_true_lumen`). The criterion differs from 12G: area is judged against the **true lumen in that cross-section plane** (calcification is not lumen). 12G's 27.5% counted calcification as lumen; with the same old criterion, 12G.1 gives 20.1%, but that criterion is wrong for calcified cross-sections. Columns: area error median / p95 / max (%), measured cross-sections, rejections (justified), and accepted with error greater than 15%.

| Scene | 12G | 12G.1 |
|---|---|---|
| vein, 1.2 mm spacing | 1.7 / 3.3 / 4.8 · 161 · 0 · 0 | same |
| vein, adjacent | 4.7 / 6.7 / 7.8 · 147 · 14 (14) · 0 | same |
| bone, 1 mm spacing | 3.6 / 5.5 / 6.6 · 161 · 0 · 0 | same |
| bone, adjacent | 0.7 / 2.0 / 3.0 · 161 · 0 · 0 | same |
| **calcification** | 1.1 / **13.5** / 16.2 · 161 · 1 (0) · **3** | 1.0 / **4.0** / 6.4 · 162 · 0 · **0** |
| bifurcation, main branch | 1.2 / 2.6 / 21.1 · 159 · 3 (3) · 1 | 1.2 / 2.6 / 15.1 · 157 · 5 (5) · 1 |
| validation: calcification | 5.6 / 10.7 / 18.7 · 160 · 2 (0) · **6** | 5.4 / 8.1 / 13.8 · 160 · 2 (0) · **0** |
| validation: soft plaque | 5.6 / 7.7 / 11.9 · 157 · 5 (0) · 0 | 5.7 / 7.7 / 9.9 · 155 · 7 (0) · 0 |

- The "validation" scenes were not used when the rules were tuned: 4.4 mm vessel, 0.5 × 0.5 × 1.0 mm voxels, different contrast, different size and location of calcification, one-sided soft plaque.
- **Source of the error (calcification):** the same contour algorithm on the plane of the true centerline gave p95 13.2 → 5.1; so the error came from the lumen boundary, not from the centerline or the plane angle. The effect of the plane difference on area was p95 1.9%.
- Worse: soft plaque rejections 5 → 7 (both are unnecessary rejections, not wrong measurements). Bifurcation rejections 3 → 5 (all justified). One bifurcation cross-section accepted with error above 15% remains.
- Easy scenes (12G table) unchanged: center at most 0.05 mm, length ≤ 0.08%, area p95 2.3–9.4%, 0 unmeasured.
- In a small vessel (4.4 mm, 0.5 mm voxels), area is measured systematically about 5% small; not corrected.
- Adjacent U shortcut (3.3): behavior same as 12G. The shortcut (48 mm; true length 105) is not given as a result; it is marked with a "Bend" warning. **One manual intermediate point** corrects the path (length −0.10%, 0/211 unmeasured). Automatic correction, showing branch options and a dotted estimated centerline guide were **not done**.
- A real interruption, two separate vessels and +50 HU contrast: rejected, as in 12G.

In the product (latest EXE, `--vessel-smoke`): on the narrowed vessel, diameter narrowing 51.3%, area narrowing 76.3% (expected 50 / 75); on the calcified series, area p95 3.3% against the true lumen, 0 false acceptances, and 7 unmeasured cross-sections at the branch mouth.

## 6. Testing

| Type | What | Result |
|---|---|---|
| Calculation (unit) | `compare`: 8→4 = 50% / 75%, same cross-section 0%, widening, elliptical metrics, zero/NaN/∞ | passed |
| Calculation (unit) | `nav`: no jump on press, immediate reversal, no accumulation at the end | passed |
| Calculation (unit) | `draw`: fast line, non-contours, gap closing, partial redraw | passed |
| Algorithm | `section::suggest`: branch mouth, short narrowing, no lumen | passed |
| Algorithm | `tests/vessel.rs`, 7 tests, §5 table | passed |
| App event handler | `--vessel-smoke` DX12, latest EXE: synthetic events to the window's real handler | passed |
| Real system event | physical mouse, trackpad | **not tested** |

12G.1 checks in the smoke test: with the same 4 events, wheel 4 mm / Shift 20 mm; Shift scan without a jump, immediate reversal, 200 px overflow at the end, Shift released first, no conflict with drawing, Esc and loss of focus; after 100 fast events, the correct cross-section (40.0 mm) and the last frame version shown on screen; reference → preview → candidate → fixed ratio; invalidation when the contour changes, undo, another path; **a forcibly estimated contour cannot enter the ratio, the preview or the narrowest candidate (if it does, the test fails)**; an estimated contour cannot be approved, and is measured after manual correction.

For one simple comparison, presses after path approval: 12G 7, 12G.1 4.

Performance (512 × 512 × 1000, DX12, latest EXE, single run): on a ready path, navigation input → presentation p50 7.7 ms, p95 10.3 ms (target 16.7); while cross-sections are being measured, p95 10.2 ms; CPR rotation p95 6.1 ms; idle presentation 0; extra allocation after path 0. Fast steps and scanning use the same `go()` path: work per event is one cross-section, and no queue builds up.

## 7. Open issues

1. Real CT and physical mouse/trackpad have not been tested.
2. The adjacent U shortcut still needs one manual intermediate point (§5).
3. On soft plaque, 7/162 cross-sections are rejected unnecessarily; manual drawing or "Suggest Boundary" is needed.
4. One bifurcation cross-section is accepted with a 15% error.
5. The estimated boundary may slightly overshoot toward the branch mouth; that is why it is not counted as a measurement.
6. Magnifier, branch options, dotted estimated centerline, and separation of "exact measurement / estimate" for calcification were not done.
