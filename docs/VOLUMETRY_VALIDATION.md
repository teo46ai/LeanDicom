# Volumetry: Validation

**This is not clinical validation.** The program was compared with bodies whose volume follows from a formula and with
a few cases of a public dataset. What that shows is stated with every table, and so are the failures.

Repeat it:

```
cargo test --release --locked -p lean-volumetry --test validation --test brush -- --nocapture --test-threads=1
cargo test --release --locked -p lean-volumetry --test brush -- --ignored never_tuned --nocapture
python tools/14d/mutate.py
```

Measures: Dice (0 to 1, 1 is identical), HD95 (95 % of the border lies nearer than this), volume error. The volume
error alone says little: too much here and too little there can cancel out.

## How exact is the calculation itself?

Balls at 12 places between the voxels, drawn exactly by voxel centers. This error comes from the size of the voxels
and nobody can segment it away.

| Radius | Voxel | Volume error, mean ± SD | Worst |
|---|---|---|---|
| 3 mm | 0.5 × 0.5 × 0.5 mm | 0.0 ± 1.0 % | 1.9 % |
| 3 mm | 1 × 1 × 1 mm | −0.2 ± 2.8 % | 4.5 % |
| 3 mm | 0.7 × 0.7 × 2 mm | −2.6 ± 4.2 % | 6.6 % |
| 3 mm | 0.8 × 0.8 × 5 mm | −0.3 ± 19.8 % | **29.3 %** |
| 6 mm | 1 × 1 × 1 mm | +0.3 ± 0.9 % | 1.9 % |
| 6 mm | 0.8 × 0.8 × 5 mm | +0.1 ± 1.7 % | 4.7 % |
| 12 mm | 0.8 × 0.8 × 5 mm | −0.6 ± 1.6 % | 2.4 % |
| 20 mm | 1 × 1 × 1 mm | 0.0 ± 0.1 % | 0.1 % |

**A nodule of 6 mm in slices of 5 mm cannot be measured to better than about 30 %.** A change smaller than that is no
change.

Overlapping balls, a shell around a core, separate parts, branching rods and a thin plate: within 1.1 %.

**Surfaces.** The surface on the screen is smoothed and holds less than the voxels: 3 % less for a ball of 12 mm radius in
voxels of 1 mm, 10 % less at 6 mm. A surface in a file is fitted to the volume of the voxels; that worked in 15 of 16
cases, not for the ball of 3 mm in slices of 5 mm (42 % too small).

## Slices between drawn ones

| Body | Every 4th slice drawn | Every 8th | Every 12th |
|---|---|---|---|
| Ball, 20 mm | Dice 0.991, volume −0.2 % | 0.988, −0.2 % | 0.983, −1.9 % |
| Leaning ellipsoid | 0.989, +0.4 % | 0.987, −0.3 % | 0.985, −0.7 % |
| Lumpy body | 0.985, 0.0 % | 0.945, +1.4 % | **0.914, +15.6 %** |

Slices of 1 mm. What changes between two drawn slices cannot be known: draw more slices where the shape changes.

## Tools on synthetic scenes

Fifteen scenes with noise and soft borders. Six were used while the tools were tuned, nine only to judge them.
"Clicks" are what a user would do; the strokes for the seeds were placed by a program that knows the truth, in every
sixth slice, so a hurried user will do worse.

| Scene | Region growing, 1 click | Grow from seeds, about 20 strokes |
|---|---|---|
| Cyst in the liver | 0.974 | 0.977 |
| Thick slices | 0.970 | 0.982 |
| Contrast-filled vessel beside bone | 0.961 | 0.996 |
| Fluid between lung and chest wall (t) | 0.961 | 0.952 |
| Thin branching vessel | 0.958 | 0.977 |
| Two muscles with a film of fat (t) | 0.947 | 0.993 |
| Lesion with little contrast | 0.897 | 0.940 |
| Leaning slices | 0.889 | 0.990 |
| Nodule with a vessel (t) | 0.847 | 0.979 |
| Organs that touch, 15 HU apart (t) | 0.845 | 0.997 |
| MR with uneven brightness | 0.632 | 0.996 |
| Kidney, cortex and medulla | **0.433** | 0.997 |
| Mass with a dark core and a bright rim (t) | **0.332** | 0.978 |
| Nodule on the pleura | **0.141** | 0.986 |
| Noise as large as the contrast (t) | **0.074** | 0.933 |
| **Mean** | **0.724** | **0.978** |

(t): used for tuning.

**Region growing from one click is a tool for structures that stand alone.** It runs out along the chest wall, stops at
the medulla of a kidney and drowns in noise. A threshold alone reaches a mean of 0.619.

### Smart Brush

Painted over the whole structure with a brush that everywhere reaches over the border. Judged on the nine scenes that
were never used for tuning, with strokes and with single touches.

| Plain brush | Random walker | Minimum cut alone | Geodesic | Connected tolerance | **Smart Brush** |
|---|---|---|---|---|---|
| 0.600 | 0.715 | 0.859 | 0.874 | 0.899 | **0.935** |

Weakest: cyst with single strokes 0.81, lesion with little contrast 0.81, nodule on the pleura 0.85; among the tuning
scenes the dark core with a bright rim 0.83.

Touches a simulated user needs until Dice 0.90, erasing included: 235 for all 15 scenes together. It got there in 14
of 15; fluid between lung and chest wall ended at 0.893. A plain ball that stays inside of the structure never got there
within 40 touches. A person would draw outlines instead, so this does not say how much time the Smart Brush saves.

## Images of people

Cases of the [Medical Segmentation Decathlon](https://medicaldecathlon.com) (CC BY-SA 4.0, Antonelli et al. 2022) with
the borders that experts drew: the four smallest files of the spleen task, the three smallest of the lung tumor task.
Seven cases are a trial, not a study. The data are not part of this repository; `tools/14d/open_data.py` fetches them.
Nothing was tuned on them.

| Case | Volume | Region growing, 1 click | Grow from seeds | Smart Brush, best within 40 touches | Plain ball |
|---|---|---|---|---|---|
| Spleen 3 | 158 mL | 0.463 | 0.959 | 0.899 | 0.724 |
| Spleen 8 | 502 mL | 0.671 | 0.949 | 0.904 | 0.701 |
| Spleen 9 | 269 mL | **0.015** | 0.951 | 0.900 | 0.733 |
| Spleen 56 | 78 mL | 0.330 | 0.949 | 0.897 | 0.813 |
| Lung tumor 42 | 6.0 mL | **0.002** | 0.750 | 0.724 | 0.723 |
| Lung tumor 43 | 2.8 mL | 0.361 | 0.746 | 0.759 | **0.825** |
| Lung tumor 57 | 4.8 mL | **0.003** | 0.782 | 0.863 | 0.814 |

What this says:

- **Region growing with one click is not usable for these organs and tumors** (tolerance as preset, reach 120 mm). It
  runs into the neighbours or stops in the first few voxels.
- Seeds give a good first result for the spleen, 4 to 9 % too large. That took 22 to 50 strokes, placed with the
  expert's border known; a real user will place them less well.
- For small lung tumors no tool reaches 0.90 without corrections, and in one of three the Smart Brush did worse than a
  plain ball. Expect to correct by hand.

On local series of the developer (54 volumes; read only, nothing of them recorded but totals) every tool ran without a
contradiction in its numbers. That checks the software, not its accuracy.

## Files, read by other programs

`tools/14d/check_files.py` and `tools/14d/check_slicer.py`. Two segments without symmetry, on upright, turned, mirrored,
leaning and unevenly spaced volumes.

| | pydicom, highdicom | nibabel | ITK | 3D Slicer 5.12.3 |
|---|---|---|---|---|
| DICOM Segmentation | every voxel at its place | | | names, voxels and volume agree |
| the same, uneven slices | every voxel at its place | | | opens, **but takes the slices as evenly spaced: wrong volume** |
| NIfTI | | every voxel at its place | the same | voxels and volume agree |
| NIfTI, leaning slices | | every voxel at its place | **refuses** | **refuses** |
| STL, PLY, OBJ | | | | open, closed, in patient coordinates |

For leaning slices use DICOM Segmentation. Slicer turns LPS into its own RAS coordinates.

## Would a mistake be noticed?

Seven wrong results, compared with the truth: wrong slice spacing (−65 % volume, Dice still 1.000), one voxel to the
side (volume unchanged, Dice 0.966), mirrored (volume unchanged, 0.721), slices reversed (volume unchanged, 0.979), one
layer too much (+8.6 %), a leak (HD95 15 mm), every fourth slice empty (−24 %). No single number shows all of them,
therefore the tests use several.

`tools/14d/mutate.py` puts 15 deliberate mistakes into a copy of the source, one at a time. The tests notice all 15. Three
were missed at first and led to new tests.
