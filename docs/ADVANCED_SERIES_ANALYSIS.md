# Advanced series analysis (04B)

Code: `crates/lean-index/src/series/`. Input: `StudyIndex` (immutable). Output: `AnalysisResult`
(a derived model). Metadata only; pixels are not decoded, no images are produced, no interpolation.
No separate crate was created: `lean-index` already depends on `lean-dicom` and `lean-geometry`, so there is
no new dependency and no cycle.

```rust
let analysis = SeriesAnalyzer::new(AnalysisOptions::default()).analyze_report(&report);
```

`analyze_report` marks the result `provisional` if the scan is not `Completed`. If the analysis is
cancelled (`AnalysisOptions::cancel`), the partial result is returned as `provisional`. When a new image
arrives, the analysis is run again; the result is not incremental, it is derived again from the index.

## Three concepts

| Concept | Type | Does it mean volume? |
|---|---|---|
| Source series | `SeriesRecord` / `StackCandidate` (raw, 04A) | Only if it is a `RegularVolumeCandidate` |
| Presentation group | `PresentationGroup` | **No.** For navigation and matching |
| Physical volume candidate | `Eligibility::PhysicalVolumeCandidate` | Yes: it passed the strict `analyze_stack` validation. Pixels are not verified |

`physical_volume_candidates()` lists the independent volume candidates: a merged fragment group
(`VolumeRef::Group`), a single suitable candidate (`Candidate`), and the suitable member of a candidate
split by inference (`Member`). An instance is never found in two volume candidates. Source candidates
that belong to a merged group are not listed separately (they are kept as sources and appear as `members`
within the group).

## Group types

| Type | Source | Level | Volume blocker |
|---|---|---|---|
| `FragmentedStack` | Same study+series+FoR, same technical key, separate fragments | `GeometryValidated` (passed) / `Rejected` | Volume only if `analyze_stack` passes |
| `TemporalGroup` | Explicit TemporalPositionIdentifier candidates, or inference inside a candidate | `Explicit` / `Inferred` | `MultipleTemporalPhases` |
| `EchoGroup` | Explicit EchoNumbers candidates, or inference by EchoTime | `Explicit` / `Inferred` | `MultipleEchoes` |
| `DiffusionGroup` | Candidates with different b-values (ADC excluded) | `Explicit` | `MultipleBValues` |
| `AngulatedBlocks` | Short axial blocks at different angles in the same series | `Inferred` | `MixedAngulatedBlocks` |
| `RadialFan` | Perpendicular planes rotating around a common center | `Inferred` | `RadialFan` |

Each source candidate also carries a `CandidateAnalysis`: `technical` (Localizer/Scanogram/Reference
ImageType token; `Derived` is NOT technical), the individual `volume` decision, the evidence, and the groups it belongs to.

## Evidence level and rationale

No percentage confidence. `EvidenceLevel`: `Explicit` (explicit label), `GeometryValidated`, `Inferred`,
`Ambiguous`, `Rejected`. Rationales are given by the `Evidence` enum (for example `ExplicitTemporalIdentifier`,
`MatchingSpatialGrid`, `IncompletePhase`, `GradientDirectionNotAvailable`,
`FrameOfReferenceMismatch`). Each group has a small `Vec<Evidence>`; there is no text per instance.
Errors and warnings contain no UID, path or patient information; only candidate/group indices.

## Algorithms

**Fragment merging (`fragments.rs`).** Key: study, series, SOP class, modality, FoR, dimensions,
bit fields, the first three values of Image Type, native, echo/time/b. Without a FoR, no merging is done.
The merged plane list is passed to `analyze_stack`: if it passes, it is a volume candidate; if not, the group
stays for presentation with `NotPhysicalVolume(Geometry(error))`. Gaps are not filled. Complexity O(n log n).

**Time/echo/b grid (`axis.rs`, `grid.rs`).** Candidates with the same series/FoR/technical key that differ
on only one axis. `match_grids`: direction/spacing/size agreement; position uniqueness in each member
(>0.001 mm); all positions are sorted along the normal and clustered within 0.02 mm, and the start
point difference in **3D** must also be within 0.02 mm. `Grid.slots[position][member]`; a missing slice is `None`
and is not invented. An incomplete phase: `complete=false`, `IncompletePhase`. O(n log n).

**Inferred partition (`axis.rs`).** Only candidates that are `AmbiguousStack` in 04A (repeated position), with all planes
valid, FoR present, and NO b-value. Interpretations: EchoTime, AcquisitionNumber, TriggerTime,
AcquisitionTime gap (5 s), InstanceNumber in consecutive equal parts (2..32). An interpretation is valid
only if the parts have ≥2 slices and give a **complete** matching grid. If all valid interpretations give
the same partition, the group is `Inferred`; if there are different valid partitions, an `AmbiguousPartition` warning is issued and no group is created.
If a b-value is present, a repeated position may be a gradient direction: it is not interpreted as time.

**Diffusion.** `GradientDirectionNotAvailable` on every group: the gradient direction is not read (the standard tag
(0018,9089) exists only in Enhanced MR sequences; in classic files it is vendor-specific). ADC (the `ADC`
token in ImageType) does not enter a b group; it is linked by `DiffusionRelationship`. b=0 and ADC are not mixed.
No ADC calculation is done.

**Angled blocks (`blocks.rs`).** A port of C++ `sameUidDiskOrder`: groups by orientation, sorts along the
normal, splits at a gap (`max(2.7·typical, typical+5)`), and sorts the blocks from top to bottom by center height
(`center_height`, NOT IPP.z). Blocks are only numbered; no anatomical name is given. O(n log n).

**Radial fan (`radial.rs`).** A port of C++ `compatibleFan`. The center reference is the center of mass of all
centers rather than the first plane (order independence). Angle: the horizontal projection of the normal, mod π
(a reversed normal is the same plane); it starts after the largest circular gap; coverage = π − gap ≥ 0.12 rad.
O(n log n) (the C++ pairwise comparison is O(n²)).

**Cross-series (`cross.rs`).** Clusters (study, modality, size, SOP class), at most 512 candidates per cluster,
and a total check of at most 2,000,000 pairs. If the FoR differs and the grid is the same:
`ConflictingRelationship` (no matching is done); if the FoR is missing, there is no relationship. If the FoR is equal: same grid →
`MatchingGeometry` (with the relevant type if there is an echo/b/time difference); disjoint position ranges and merged planes
that pass `analyze_stack` → `PossibleSpatialContinuation`; overlapping ranges →
`PresentationCompatibility`. None of them merges the sources. Worst case O(k²) pairs (k ≤ 512).

## Tolerances: presentation or physical

| Value | Source | Use |
|---|---|---|
| Volume: direction 1e-4, spacing 1e-5, duplicate 0.001, regularity max(0.02, 1%) | `lean-geometry` | **Physical** (never relaxed) |
| Grid start 0.02 mm, direction/spacing 1e-3 | C++ `matchingGrids` | Presentation matching |
| Block: cos ≥0.65 (= angle between normals ≤ acos(0.65) ≈ 49.46°; for ±θ blocks θ ≤ 24.7°) / 0.9985, gap ≥0.2, ≤16, ≤450, 5 / 115 mm | C++ `sameUidDiskOrder` | Presentation. The reference orientation is now independent of input order: the plane closest to the average normal (a fix made before 05A) |
| Radial: \|n.z\| ≤0.45, perpendicular axis ≥0.85, center max(18, 20% FOV), height max(12, 7.5% FOV), ≥0.12 rad | C++ `compatibleFan` | Presentation |
| AcquisitionTime gap 5 s | C++ `timeClusters` | Inference only, `AnalysisOptions` |

C++ `SeriesStack::continuous` (loose spacing 0.1·step, 0.2 mm shift) was reviewed only for candidate
discovery; the volume decision is always `analyze_stack`.

## Intentional differences from C++

- Different SeriesInstanceUIDs are never merged. C++ did merge across UIDs using the "relaxed visible MR merge"
  (SeriesNumber + description text) and `repairKeys`; Rust only creates a relationship.
- Description/SeriesNumber is not an input to any decision.
- The C++ chain `compatibleAxialSlabs`/`safeSameUidAxialBlocks`/`sameUidPresentationBlocks`/
  `sameUidSpatialGapOrder` (each one a looser fallback of the previous) was not carried over; only the
  `sameUidDiskOrder` behavior exists. Looser fallbacks increase the risk of producing wrong blocks.
  Result: some irregular series that C++ grouped into presentation blocks are not grouped here (see limitations).
- A general echo group replaces C++ `DualEchoPresentation`; there is no in-phase/opposed-phase label.
- C++ sorted phases by contrast time into arterial/venous names (`mpr_blocks.h`); Rust gives no clinical phase name.
- When there was no single resolvable interpretation, C++ chose the smallest number of phases; Rust leaves it ambiguous.
- Radial: the center is based on the center of mass; coverage uses the circular gap.

## Known limitations

- The gradient direction, contrast/bolus label, TemporalPositionIndex and the Enhanced MR frame sequence are not read.
  Different directions with the same b-value remain ambiguous; contrast matching is limited to `ImageType`,
  technical signature and FoR.
- Inference is attempted only on `AmbiguousStack` candidates and only on a complete grid; an inferred phase with
  missing slices is not grouped.
- If a candidate spreads across both the phase and echo axes (for example 2 echoes × 4 phases), the explicit-label groups
  are built separately for each axis; there is no multi-axis inference.
- Blocks/radial are attempted only on `MixedOrientation`/`IrregularStack` candidates.
- If the cluster limit (512) is exceeded, the cross-series relationship is skipped for that cluster (`BucketTooLarge`).
- There is no pixel verification; a "volume candidate" is based on metadata and geometry only.
- Cancellation, limits and gaps: not verified with real vendor files (synthetic only).
