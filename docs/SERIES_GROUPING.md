# Study / Series grouping rules (04A)

Code: `crates/lean-index/src/{identity,grouping,ordering}.rs`. The geometry math is in `lean-geometry`; this document only defines when each one is called.

## Identity
| Level | Key | Notes |
|---|---|---|
| Study | `StudyInstanceUID` | if missing, the record gets its own `Unresolved(SourceId)` key and is never merged with another record |
| Series | (`StudyInstanceUID`, `SeriesInstanceUID`) | the same SeriesUID under a different Study is a DIFFERENT series; if the Study is missing, the series is also specific to the record; if only the Series is missing, each record gets a separate unresolved series |
| Instance | `SOPInstanceUID` | if missing, duplicate checking is not possible, but the record is still indexed |

NOT identity: SeriesDescription, SeriesNumber, InstanceNumber, AcquisitionNumber, file name, folder name, StudyDate, Modality. SeriesNumber/Description are taken for display only, from the first instance in canonical order. UID equality is NOT patient identity verification; patient name, ID and institution data are not in the model, and no decision relies on them.

## Duplicate SOP UIDs
Records with the same SOPInstanceUID are sorted by path; the first one is the original. The others are compared with the original:
| Status | Condition |
|---|---|
| `DuplicateSource` | the same path was seen twice (normally does not occur after input normalization) |
| `ProbableDuplicate` | primary identity (Study, Series, FoR, SOP class, size, pixel format, range, plane) matches AND file size, InstanceNumber and calibration are equal. Binary content equality is NOT PROVEN (PixelData is not read) |
| `UnresolvedDuplicate` | primary identity matches but secondary metadata differs |
| `IdentityConflict` | a difference in primary identity (different Study/Series/FoR/SOP class/size/pixel format/geometry) |

If a group contains a conflict, ALL members of the group are marked `IdentityConflict`; if it cannot be resolved, ALL members are marked `UnresolvedDuplicate` (no side is chosen, and none is written or deleted). `ProbableDuplicate`/`DuplicateSource` records are excluded from stack calculation but kept in `StackCandidate::excluded_duplicates`. Records at the same physical position with DIFFERENT SOP UIDs are not counted as duplicates (they may be different echo, phase or diffusion images); `AmbiguousStack` and the technical signature separation decide.

## Candidate separation (within the same series)
`StackCandidate` = records with the same technical signature: SOP class, Modality, FrameOfReference (absent ≠ present), Rows, Columns, SamplesPerPixel, Photometric, BitsAllocated/Stored/HighBit/PixelRepresentation, PixelSpacing, ImageType, EchoNumbers, TemporalPositionIdentifier, DiffusionBValue, local pixel support.
- Approximate equality (PixelSpacing: `PIXEL_SPACING_TOLERANCE`; b-value: 1e-3) is NOT TRANSITIVE. For that reason, records are sorted in total order (`total_cmp`, string keys), and each cluster is compared with its first member (the anchor). The result depends only on the set of records. Raw float HashMap keys are not used.
- AcquisitionNumber, SeriesNumber and SeriesDescription are NOT separators (the number of distinct AcquisitionNumbers per candidate is reported as `distinct_acquisition_numbers`).
- Orientation (IOP) is NOT a separator: a series with mixed orientations stays one candidate and gets the `MixedOrientation` class (repair/separation is in 04B).
- The same EchoTime or b-value alone does NOT guarantee the same volume; it contributes only to classification and geometry analysis.

## Classes (in priority order)
1. `IdentityConflict`: one of the members is in conflict.
2. `AmbiguousStack`: an unresolved copy, or `analyze_stack` → same-position slice (`DuplicateSlice`), size/range mismatch.
3. `UnsupportedPixels`: no local decoding according to the metadata (compressed, multi-frame, RGB, ...). Metadata readability is separate. Enhanced CT/MR objects are grouped by `enhanced.rs`, see `ENHANCED.md`.
4. `SingleImage`: one instance.
5. `DisplayableStack`: more than one instance, but NONE has valid geometry; can be displayed by InstanceNumber. NOT a physically verified volume.
6. `IncompleteGeometry`: geometry is missing or invalid in some instances (not BIPED, parallel IOP, missing IPP, ...), or other broken cases.
7. `MixedOrientation`: `OrientationMismatch`.
8. `IrregularStack`: geometry is valid but the spacing is irregular (for example a missing intermediate slice).
9. `RegularVolumeCandidate`: `analyze_stack` succeeded. **Pixel decoding/verification was NOT done;** this is a "volume candidate", not a volume. Gantry tilt and oblique stacks may fall into this class.
A `volume` field of a candidate with class `IdentityConflict` is always `None`.

## Ordering
Three separate concepts: source order (by path, `SourceId`; meaningless but deterministic), presentation order (the `instances` array), and physical volume order (`VolumeInfo::order`, indices into `instances`).
- Presentation, when all planes are valid: axial → `display_order_superior_to_inferior`; not axial (coronal, sagittal, oblique) → `volume_order` (along its own normal; NOT by z alone).
- Fallback (geometry missing or broken): InstanceNumber (missing ones go last), SOP UID, source order.
- Physical volume order comes from `analyze_stack` only, and only for `RegularVolumeCandidate`.
- 11B: the catalog calls `analyze_stack` with the planes in **presentation order** (the same array used by `assess` and the volume builder). `analyze_stack` takes the direction, pixel spacing and size reference from the first input. Because the catalog previously used the member (InstanceNumber) order, a stack with differences within tolerance could produce two different bit-level `VolumeGeometry` results across the two stages and be rejected as `inconsistent` (reproduced with synthetic DICOM → real index → `assess`: `crates/lean-series-volume/tests/geometry_order.rs`). Tolerances and the full equality check did not change. `GeometryError` indices are presentation positions.

## Technical and localizer images
The role comes only from `ImageType` tokens: `LOCALIZER`/`SCOUT` (and `LOC` in MR) → Localizer; `SCANOGRAM` → Scanogram; `REFERENCE` → Reference; first token `DERIVED` → Derived; otherwise Unspecified. Because ImageType is part of the signature, localizer and diagnostic images in the same series are separate candidates. No image is hidden or deleted; DERIVED is NOT automatically treated as "not diagnostic". The SeriesDescription/ProtocolName text does NOT determine the role (test: a misleading description does not change the role). Grouping for presentation (showing different SeriesUIDs in one row) is not done; the source series IDs are always kept.

## Splitting the C++ behaviors into three groups
(Source: `dicom_scanner.cpp`, `series_presentation.h`, `study_identity.h`; only the relevant sections were read.)

**A. Implemented in 04A:** streamed file discovery and cancellation; study/series identity based on UIDs, with SeriesNumber/Description not used as identity; the "hard signature" idea (separation by technical fields) and AcquisitionNumber not being a separator; the lossless, conflict-marking counterpart of C++ `acceptedSops` for duplicate SOPs; localizer/reference/scanogram marking by ImageType; frame/file/metadata limits; progress and first-candidate streaming.

**B. Deferred to 04B:** partial stack repair (`fragment` logic), dynamic phase/temporal series inference (`phaseNumber`, `dynamicSignature`), radial/dual-echo/diffusion presentation groups, automatic merging across different series, presentation groups (`presentation:` keys, `groupingSignature`), phase inference from AcquisitionNumber, Abdomen series ordering (`abdomenSeriesOrder`), multi-frame/Enhanced objects, pixel verification for volumes.

**C. Not carried over (institution-specific):** patient name normalization and `StudyIdentity::key` (based on patient name), RBYS preview and cache (`scanRbysPreview`, `Cache::StudyIndex`, `cachePins`), SeriesDescription text patterns (PDT/ROI/SmartPrep/vendorTechnical) — per the user rule, no hiding or classification by text; Qt/UI types.

## Known limitations
- Automatic separation or merging of different orientations is not available (04B).
- The `UnresolvedDuplicate` decision relies on metadata only; there is no PixelData comparison.
- The 3D volume decision relies on stack metadata; the pixel data is not verified.

## 04B: advanced analysis on top of grouping

The raw grouping of 04A (`StackCandidate`) did not change. 04B builds a separate derived model on top of it (`docs/ADVANCED_SERIES_ANALYSIS.md`, `docs/PRESENTATION_MODEL.md`). Status of the behaviors deferred from 04A:

| C++ behavior | 04B |
|---|---|
| Partial stack repair (`continuous`) | Done; the volume decision is `analyze_stack` (stricter than C++) |
| Dynamic phase (`TemporalSeries::infer`, `matchingGrids`) | Done; explicit label + single-interpretation inference |
| Angled disk blocks with the same UID (`sameUidDiskOrder`) | Done; only this path, no loose fallbacks |
| Radial fan (`compatibleFan`) | Done (general `RadialFan`) |
| Dual-echo presentation | General `EchoGroup` |
| Merging across UIDs (relaxed visible MR merge, `repairKeys`) | **Not carried over**; only `Relationship` |
| Presentation group naming / clinical names of phases | Not carried over |

The only grouping fix between 04A and 04B (`4c79784`): display fields (series number/description) and the order within a candidate are now chosen by DICOM keys (InstanceNumber, SOP UID) instead of the file path. The path remains only as the final tie-breaker for choosing the "primary" in a duplicate group. `summary::canonical_logical` contains no path.
