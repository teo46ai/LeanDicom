# Geometry engine (`lean-geometry`)

Standalone crate: no external dependencies, no UI, DICOM reader, GPU, file system or network. `#![forbid(unsafe_code)]`.

## Coordinate system
- Patient space is DICOM LPS, unit mm: **+X left, +Y posterior, +Z superior**.
- Three coordinate types cannot be mixed: `PatientPoint` (mm), `PixelPoint { col, row }` (single image) and `VoxelCoord { i, j, k }` (volume). Direction and difference vectors are `Vec3`.
- `PixelPoint.col` increases along x. `.row` increases along y.

## DICOM fields
- **Image Position Patient** = the **center** of pixel (0,0).
- **Image Orientation Patient**: the first three values give the direction of increasing **column** index (x). The last three give the direction of increasing **row** index (y).
- **PixelSpacing**: `[0]` = row spacing (the step in y), `[1]` = column spacing (the step in x). `PixelSpacing::from_dicom([f64; 2])` applies this order.

```text
P(i, j) = Origin + i * ColumnSpacing * X + j * RowSpacing * Y     (i = column, j = row)
```

## Pixel center rule
Pixel indices are centers. The outer image boundary is `-0.5 ..= size-0.5`; the pixel-center range is `0 ..= size-1`. These are two separate functions: `contains_pixel_center` / `contains_image_area` (plane) and `contains_voxel` / `contains_volume_extent` (volume). `corners()` returns the corner pixel centers. `outer_corners()` returns the physical edge corners.
(C++ `cross_plane_math.h` canvas coordinates are pixel **edges**; the conversion is a `-0.5` shift. This was not carried into this crate.)

## Transformations
- `ImagePlane::pixel_to_patient`: no bounds check; NaN propagates.
- `ImagePlane::patient_to_pixel` / `project`: **perpendicular projection** onto the plane. The out-of-plane distance is returned separately as `signed_distance_mm`; `patient_to_pixel` discards it. No boundary clipping. Non-finite input or result → `None`. Because it is solved with a Gram matrix, it is the exact inverse of `pixel_to_patient` even when the directions are not exactly unit or perpendicular.
- `VolumeGeometry::voxel_to_patient`: `origin + x*(sx*i) + y*(sy*j) + step*k`.
- `VolumeGeometry::patient_to_voxel`: `k = dot(d, normal)/normal_spacing`; `local = d - step*k`; `i = dot(local, x)/sx`; `j = dot(local, y)/sy`. It is also the exact inverse in a sheared volume. Points outside the boundary work too.

## Gantry tilt and shear
`step = (last_origin - first_origin) / (n-1)` is stored as a full vector; it is not rebuilt as `normal * spacing`. `normal_spacing = dot(step, normal)`. In-plane shear is given by `in_plane_shear_per_slice()`, and the angle by `tilt_degrees()`. Slice thickness (SliceThickness) is not used anywhere.

## Validation tolerances (product tolerances; not the DICOM standard)
| Constant | Value | Rule |
|---|---|---|
| `DIRECTION_NORM_TOLERANCE` | 1e-4 | `|norm-1| < tol` |
| `ORTHOGONALITY_TOLERANCE` | 1e-4 | `|dot(x,y)| < tol` |
| `ORIENTATION_TOLERANCE` | 1e-4 | `norm(x-x0) > tol`, or the same for y → mismatch |
| `PIXEL_SPACING_TOLERANCE` | 1e-5 | `|a-b| > tol` → mismatch |
| `DUPLICATE_SLICE_THRESHOLD_MM` | 0.001 | neighbor normal distance `<=` → duplicate |
| `regular_stack_tolerance_mm` | `max(0.02, spacing*0.01)` | deviation `>` tol → irregular |
| `PARALLEL_COSINE_THRESHOLD` | 0.99985 | `|cos| >` → parallel (~1°) |
| `AXIAL_NORMAL_Z_THRESHOLD` | 0.70710678 | `|n.z| >` → axial |

`ImagePlane::new` rejects NaN/Infinity, zero or negative spacing, zero size, and non-unit or non-perpendicular directions. An invalid plane cannot be created.

## Display order and volume order
- `display_order_superior_to_inferior`: sorted by descending z height of the slice **center**. Blocks at different angles can be nested.
- `volume_order` / `analyze_stack`: ascending `dot(normal, origin)` along the common normal. Blocks at different angles → `OrientationMismatch`; they are not counted as one volume.
- Neither uses the file name or InstanceNumber. Neither modifies the input. Both are stable (ties keep input order) and run in O(n log n).

Supported: regular CT/MR stacks, common orientation and pixel spacing, tilt/shear, reversed or shuffled input order.
Unsupported (error or out of scope): a single slice (`TooFewSlices`), irregular or missing slices, duplicate positions, mixed orientation/dimension/spacing, special SOP Class exceptions such as a single row or column, multi-frame, 4B/phase, and curved reformatting.

## Differences from C++
1. There is no `Plane.valid` flag; validity is enforced at the type level (`ImagePlane::new`).
2. No sentinels: angle `-1`, distance `infinity`, and empty results → `Option` / `Result`.
3. `normal()` is a unit vector (the C++ raw `cross(x,y)` can have a norm of 1±2e-4). So `parallel` and `intersect` agree up to a ~1e-4 relative difference.
4. `DimensionMismatch` and `PixelSpacingMismatch` are separated. Errors carry the slice index and count.
5. C++ checks the average step `<= .001` before the neighbor check. Rust checks only the neighbor check. The result is the same: if the average is ≤ the threshold, one neighbor interval is ≤ the threshold.
6. Sorting is stable, and keys are computed once (`total_cmp`). C++ `std::sort` is unstable and recomputes `dot` at each comparison.
7. Overflow at extreme coordinates → `DegenerateGeometry` / `InvalidPlane`. Volume size → `SizeOverflow` (C++ `int`).
8. `Mpr::window` (lround) is not in this crate; `lean-pixel` uses clipping. The difference is a topic for Stage 3+.
9. C++ constants tied to the sentinel threshold were kept (1e-7 / 1e-9 for intersection, 1e-12 for angle).

## Known limits
- `intersect_planes` treats planes within ~1° as parallel. It returns `None` even if they really intersect.
- A degenerate normal (`PlaneError::DegenerateNormal`) is unreachable after the unit and orthogonality check. It is a defensive measure.
- Very large but finite coordinates (above ~1e154 for squared values) cannot be normalized → `None` or error.

## Future MPR / MIP connection points
- MPR: `VolumeGeometry::patient_to_voxel` gives the sampling point. Trilinear sampling (`Mpr::interpolate`) and `fittedPlane` are in Stage 5, outside this crate.
- Cross-plane reference line: the `intersect_planes` result is at the target pixel-center coordinate.
- MIP: for a slab in mm, use `normal_spacing` and `step`. In an oblique volume, the step per ray is derived from `step`.
- Volume corners (`volume_corners`) and `extent_mm` for view fitting.
