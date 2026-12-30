# Where the code comes from

This page keeps two things apart: what the author states, and what can be checked in the files. A
search for notices and markers does not prove that no unmarked copy exists.

## The author's statement

- LeanDicom was written by its author with the help of AI coding assistants. The commits name the
  assistant as co-author.
- The Rust version follows the behavior of the author's own earlier C++ viewer. That program's
  source is not part of this repository.
- Cinematic Render grew out of the author's own earlier Rust project, developed from scratch
  together with another AI assistant. No source code of a commercial imaging product was used.

## What is in the files

| Part | Origin |
|---|---|
| Rust code and all WGSL shaders | Written for this project; no third-party source file is included |
| Cinematic Render | [CINEMATIC_RENDER_12F.md](CINEMATIC_RENDER_12F.md) lists what was adapted, rewritten or left out of the earlier project |
| Icons | [ICON_PROVENANCE_13B.md](ICON_PROVENANCE_13B.md) |
| Dependencies | [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md), [sbom](sbom) and [licenses](licenses); used unmodified |
| DICOM attribute names and UIDs | The source holds only those it uses. The full tables come with the package `dicom-dictionary-std` when you build |
| Pictures | Made with the program from generated data |

## Published methods and constants

| Where | What | Source |
|---|---|---|
| `cinematic.wgsl`, `random` | Permutation and constants of the PCG random number generator (RXS-M-XS, 32 bit) | M. E. O'Neill, [PCG](https://www.pcg-random.org), Apache-2.0 OR MIT |
| `cinematic_film.wgsl`, `curve` | Fitted film curve | K. Narkowicz, [ACES filmic tone mapping curve](https://knarkowicz.wordpress.com/2016/01/06/aces-filmic-tone-mapping-curve/), CC0 or MIT |
| `cinematic.wgsl` | Free-flight sampling with a majorant (Woodcock tracking), ratio tracking, Henyey-Greenstein phase function, GGX highlights, turning a direction to a normal with two reflections | Methods from the literature; own code |
| `cinematic_film.wgsl` | Edge-avoiding à-trous filter | Method from the literature; own code |
| `lean-volumetry` | Minimum cut, GrowCut, live wire, blending of distance fields, surface nets, Crofton's formula | Methods from the literature, named in [SEGMENTATION_ALGORITHMS.md](SEGMENTATION_ALGORITHMS.md); own code |

## Checking it yourself

```
python tools/provenance_scan.py report   # links, notices and markers in the tree
python tools/license_audit.py check      # packages, license texts and review records
```

The license check does not pass today: many packages, most of them for other platforms, have no
review record yet.
