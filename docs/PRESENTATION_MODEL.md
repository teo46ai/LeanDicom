# Presentation model

## Identity and back-reference

```
StudyIndex (raw, immutable)
 └ studies[s].series[r].candidates[c].instances[i]     InstanceRecord  (SourceId → path)
AnalysisResult (derived)
 ├ locators[CandidateId] → (s, r, c, len)
 ├ candidates[CandidateId] → CandidateAnalysis { class, technical, volume, evidence, groups }
 ├ groups[GroupId] → PresentationGroup { members, sequence, grid, volume, ... }
 └ relationships → Relationship { kind, a, b, level, evidence }
```

- `CandidateId`: `StudyIndex` traversal order (study, series, candidate). It is the same for the same raw index.
- `InstanceRef { candidate, index }`: `candidate.instances[index]`; 8 bytes.
- From presentation order to source: `result.instance(&idx, r)`; from source to groups: `result.groups_of(r)`.
- The raw `InstanceRecord` is not copied. The source SOP/Series/Study/FoR UIDs stay in the raw index.
- Excluded duplicates (`excluded_duplicates`) do not enter groups; they are kept in the raw index.

One instance can be in more than one group (for example, a phase member and the side of a relationship). This is not data duplication; it is only a reference.

## Members and order

- `Member { ordinal, key, candidate, subset, volume_eligible }`: `subset=None` means the whole candidate.
  `ordinal` is a 1-based number (Phase 1, Echo 2, Block 3, Part 4). There are no clinical or anatomical names.
- `PresentationGroup.sequence`: navigation order. Time/echo/b: member-major. Blocks: top to bottom, and top to bottom within each block. Radial: by angle. Part: axial top→bottom, otherwise physical.
- `Grid.slots[position][member]`: matched positions; `None` is a missing slice. A lossless mapping for navigation.
- `FragmentedStack.volume.order`: `sequence` indices, ascending by physical position.

## Eligibility (volume) decision

`Eligibility::PhysicalVolumeCandidate` only when `analyze_stack` passes. `NotPhysicalVolume(reason)` reasons:
`MultipleTemporalPhases`, `MultipleEchoes`, `MultipleBValues`, `RadialFan`, `MixedAngulatedBlocks`, `TechnicalImage`, `IdentityConflict`, `RepeatedPositions`, `UnresolvedDuplicate`, `FrameOfReferenceMissing`, `MixedOrientation`, `IrregularSpacing`, `SingleImage`, `NoGeometry`, `IncompleteGeometry`, `UnsupportedPixels`, `Geometry(error)`.

NOT volumes: multiple phases, echoes, b-values, radial fans, mixed angled blocks, localizers, different FoR, different contrast phase, identity conflict, unresolved repeated positions.

## Usage example (GUI side)

- Volume loading: `physical_volume_candidates()`; the pixels of each reference are read and verified later with `lean-dicom` (not done at this stage).
- Navigation: the group `sequence`; for time/echo/b, use `grid.slots` to get "the next phase at the same position".
- Re-analysis: when new files arrive, merge the scan and call `analyze` again.
- Warnings: `AnalysisWarning` (when `provisional` is set, results are not final).
