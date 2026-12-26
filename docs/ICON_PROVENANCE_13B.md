# 13B: Origin of the icons

Tool: `python -I tools/icon_provenance.py check` (machine output: `docs/sbom/icon-provenance.json`).
This document states what the files can show. "No trace found" is not proof that a drawing is original; an originality statement in a design document is also a declaration.

## 0. Update of 13C: the package was verified

Sections 1 to 5 are the state of 13B and are kept as written. This section replaces their open points.

- `LeanDicom-Design.zip` was supplied. Its SHA-256 digest is the expected one (`f85824147315d2d95f6682f1269b49556c73822049891d11b9771719639b57b5`) and the archive is intact.
- Only the SVG sources that the generator needs were imported into `tools/10a/design` (34 files). The rest of the design archive is not in the repository or in the release tree.
- The generator draws all 62 icons again from the repository alone, and all 62 match `crates/lean-viewer/src/icons/data.rs` number for number (`regenerated_and_equal: 62`, `source not in the tree: 0`, `repeatable_from_repository: true`). No drawing was changed.
- The design documents (`DESIGN_STATE.md`, `documentation/EGUI_HANDOVER.md`, `documentation/FINAL_REPORT.md`) describe the set as 58 original SVG icons on a 24×24 grid with a 1.7 stroke. This is **the owner's declaration**, quoted here; it is not something a file comparison can prove.
- A match shows that the program's icons come from these sources. It does not confirm who holds the rights in the drawings. That confirmation stays a decision of the owner (project findings P06 and P07).
- The trace search finds one XML comment in one source (`folder-open`); no name of an icon library was found in the sources.

## 0a. Update of 13G: how the two sets were made

**Application icon.** The owner states that the drawing was written as SVG code in a ChatGPT session, and supplied the script that turns it into the shipped files (Python, librsvg, GdkPixbuf, Pillow). The script was read and then run in an empty folder (librsvg 2.61.3 under Linux for the drawing, Pillow 13.0.0 for the ICO).

| File | Result |
|---|---|
| `LeanDicom.svg` | Byte for byte the same (`eb162ade…`) |
| `LeanDicom-64.rgba` | Byte for byte the same (`bfe22b09…`) |
| `LeanDicom.ico` (`f1584986…`) | All 10 sizes have the same pixels. The file differs, because the 256 px entry is a PNG and another version compresses it differently |
| Icon resources of the EXE | 10 of 10 sizes have the same pixels as the ICO |

These tools are not a dependency of the product or its build.

**Toolbar icons from the design package.** `DESIGN_STATE.md` of the package names an AI orchestrator and AI sub-agents (`deepseek/deepseek-v4-pro`, `deepseek/deepseek-flash`) for its phases; phase D03 is the icon set. `documentation/ICON_GUIDE.md`, section 6.1, sets the rule that no icon is copied or traced from an icon library. This is what the package says about itself.

Knowing how a drawing was made does not settle who holds rights in it. On 2026-12-25 the owner approved publishing both sets under the project license (P06, P07). That is a declaration of the owner, not a check of the rights of others.

## 1. Status summary

| | Count | Status |
|---|---:|---|
| Toolbar icons in the program (`crates/lean-viewer/src/icons/data.rs`) | 62 | |
| Source in the repository, drawn in this project (`tools/10a/own/*.svg`) | 27 | Redrawn by the generator; all 27 match the data file number for number |
| Source in the design package | 34 | **Not verified: the package was not on disk** |
| Mirror of a design icon (`rotate-left` = horizontal mirror of `rotate`) | 1 | Base in the design package; not verified |
| Application icon (`crates/lean-viewer/assets/`) | 1 | Section 4 |

**`LeanDicom-Design.zip` was not found in the project folder during 13B.** The whole project tree (except `target` and `.git`) was searched, and it was checked twice, at the start and at the end of the stage. The `C:\LeanDicom-Design` folder read earlier also no longer exists. For this reason, the verifications that depend on the package could not be performed: the ZIP digest and integrity, the design documents (`documentation/EGUI_HANDOVER.md`, `documentation/FINAL_REPORT.md`, `DESIGN_STATE.md`, `README.md`), the metadata and comments of the 58 SVGs, and the matching of source SVG to the Rust data. The result of the earlier independent review (60 icons, from the 12F source) could not be repeated at this stage.

## 2. One command once the package arrives

```
python -I tools/icon_provenance.py zip LeanDicom-Design.zip <an empty folder> --import
```

What it does:

1. Compares the SHA-256 digest with the expected value (`f85824147315d2d95f6682f1269b49556c73822049891d11b9771719639b57b5`) and checks the archive's integrity.
2. Counts the content by type. It extracts only SVG and Markdown files, and only into the given empty folder. No other file is extracted or run.
3. Reports the presence of the four design documents. Reading them and documenting the originality statement is human work.
4. Searches all SVG files for traces: comments, `metadata` / `title` / `desc` elements, foreign namespaces (Inkscape, Sodipodi, RDF, Creative Commons), `class` / `id` / `data-` attributes, names of known icon libraries (Font Awesome, Material, Feather, Lucide, Heroicons, Tabler, Bootstrap, Phosphor, Remix and others), names of drawing tools, copyright and license words, and addresses.
5. Redraws the 62 icons with the generator and compares them with `data.rs` number for number. Names any icon that does not match.
6. With `--import`, copies the SVG sources the generator needs (the 34 design icons and the base of the mirror) into `tools/10a/design`. The rest of the design archive does not enter the repository or the release tree.

From then on, the icons can be generated only from the repository:
`python -I tools/10a/icons.py tools/10a/design crates/lean-viewer/src/icons/data.rs`, followed by `cargo fmt`.

## 3. The 27 drawings in the repository

- All follow the same pattern: `viewBox="0 0 24 24"`, stroke width 1.7, round caps and joins; only `path`, `rect`, `circle`, `line` and `ellipse` elements.
- None has a comment, metadata, a foreign namespace, a `class` / `id` attribute, a library or tool name, a copyright or license word, or an address.
- 25 were drawn in this project for commands that have no counterpart in the design (10A and later). Two (`slice-scroll`, `window-level`) are the redrawn versions, made in 12B, of same-named design icons, and the generator uses these in place of the design ones.
- Order of addition (Git record): 14 drawings from 2026-12-19 to 2026-12-20 (10A–12B); on 2026-12-22, `cinematic`, `vessel`, `copy`, `sheet-grid` and eight playback buttons (`media-*`); on 2026-12-23, `endo`. The earlier independent review had counted 60 icons. The two added after it are both under `own/`, and the result above covers them.
- Modified or mirrored icon: only `rotate-left` (`MIRRORED` in the generator). It has no drawing of its own; it is the x → 24 − x transform of `rotate`.

Shape similarity with external icon libraries was **not compared** (the libraries were not downloaded); only a trace search was done. Common symbols such as folder, magnifier, gear and trash look alike in every set. This alone is neither a warning sign nor an assurance.

## 4. Application icon

| File | Status |
|---|---|
| `crates/lean-viewer/assets/LeanDicom.svg` | 1174 bytes; `viewBox="0 0 256 256"`; elements `rect`, `circle`, `path`, and a gradient definition. Trace: only the gradient's `id` attribute. No comment, metadata, or tool or library name |
| `crates/lean-viewer/assets/LeanDicom.ico` | 10 sizes (16, 20, 24, 32, 40, 48, 64, 96, 128, 256 pixels) |
| `crates/lean-viewer/assets/LeanDicom-64.rgba` | 64×64 raw pixels (window icon) |

All three are byte-for-byte identical to the project owner's root files (received ready from the owner in 12H.1). The EXE's resource section has one icon group and 10 icons; this matches the number of sizes in the `.ico` file. Who drew it, and with which tool, depends on the owner's declaration (P07). The SVG file carries no trace of a drawing program.

## 5. Decision and recommendation

- No problem was found, but "verified" cannot be claimed for the 35 icons. Redrawing is not recommended for now: once the package is found, verification takes a few seconds.
- If the package is permanently lost: the 35 icons are redrawn independently in the visual language of the `own/` set (24×24 grid, 1.7 stroke, round caps). Function and visual language are kept, and the generator and test are used as they are.
- When the package is verified, P06 and P07 are updated. The originality statement in the design documents is quoted in this document and marked as "the owner's declaration".
