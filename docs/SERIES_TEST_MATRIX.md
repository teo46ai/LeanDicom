# 04B test matrix

File: `crates/lean-index/tests/series.rs` (34 tests, synthetic DICOM, end to end through the engine).
Every test runs `invariants()`: the raw index does not change; every reference resolves; within a group, the same image does not appear twice; it can be traced back from source to group; a technical image is not in a group; a grid cell belongs to its own member; no instance is moved between members; no instance is in two independent volume candidates.

| Code | Test | Expected | Result |
|---|---|---|---|
| A | `a_regular_ct_500_...` | 500 slices, 1 volume candidate, no group | passed |
| B | `b_fragmented_ct_merges_...` | 200+150+150 → 1 merged 500; source blocks preserved | passed |
| B2 | `b_gap_between_fragments_...` | gap not filled, no volume | passed |
| B3 | `b_overlapping_fragments_...` | overlapping fragments rejected | passed |
| C | `c_two_ct_phases_...` | 2 candidates, 1 time group, 100 positions, no 200 volume | passed |
| D | `d_dynamic_mr_6x40_...` | 6 candidates, 40 positions, 240 images | passed |
| E | `e_incomplete_phase_...` | incomplete phase marked, no slices produced, 239 | passed |
| E2 | `inferred_phases_from_acquisition_number_only` | inference without labels (`Inferred`) | passed |
| E3 | `inferred_phases_from_instance_chunks_with_shuffled_files` | shuffled file order | passed |
| E4 | `conflicting_interpretations_stay_ambiguous` | two valid, different splits → no group | passed |
| F | `f_dual_echo_...` | 2 echoes, 30 counterparts, no 60 volume, not a phase | passed |
| F2 | `echo_without_echo_numbers_...` | inference by EchoTime | passed |
| G | `g_diffusion_groups_...` | b=0/500/1000 group; ADC separate + relation | passed |
| H | `h_same_b_value_...` | same b, repeated position: ambiguous, no duplicate decision | passed |
| I | `i_five_angulated_lumbar_blocks_...` | 5 blocks × 4, no volume, block order top → bottom | passed |
| I2 | `blocks_are_ordered_by_image_center_...` | center height order | passed |
| I3 | `irregular_single_orientation_...` | a single missing slice is not counted as a block | passed |
| J | `j_radial_fan_of_12_planes` | 1 radial group, 12 images, no volume, angle 15° | passed |
| J2 | `radial_reverse_normals_and_angle_wraparound` | reversed normals, 180° → 0° wraparound | passed |
| J3 | `radial_repeated_plane_is_rejected` | repeated plane rejected | passed |
| K | `k_false_radial_...` | scattered centers rejected (`CenterTooFar`) | passed |
| K2 | `radial_with_too_little_coverage_...` | insufficient coverage rejected | passed |
| L | `l_cross_series_...` | `PossibleSpatialContinuation`, no merged volume | passed |
| L2 | `cross_series_matching_geometry_echo_...` | echo and matching-geometry relation | passed |
| L3 | `different_studies_never_relate` | different studies: no relation | passed |
| L4 | `same_description_or_number_is_not_evidence` | description or number is not evidence | passed |
| M | `m_different_frame_of_reference_...` | `ConflictingRelationship`, no match | passed |
| M2 | `missing_frame_of_reference_is_safe` | no FoR: no relation, warning | passed |
| N | `n_conflicting_sop_...` | conflict kept, no volume, 11 records | passed |
| O | `o_technical_images_...` | 3 technical images kept; derived is not technical | passed |
| — | `analysis_is_independent_of_workers_order_and_names` | 1/2/4/8 workers × 4 write/name orders × 3 rounds, same summary | passed |
| — | `analysis_cancellation_...`, `analysis_of_partial_index_...` | provisional result marker | passed |
| — | `bucket_limit_is_enforced_with_warning` | bucket limit + warning | passed |

Added to 04A: `grouping.rs` +2 (rename and layout independence, chain clustering), `concurrency.rs` +1 (`cancel_detached`), lean-dicom `metadata_bytes.rs` +1 (header read once).

Not tested or not done: real vendor files; multi-axis (phase × echo) inference; gradient direction separation (the label is not read); relations in clusters larger than 512.
