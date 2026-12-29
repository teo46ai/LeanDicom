# Volumetry

Marking structures in a CT or MR series and measuring them. **Experimental. For education, research, and
software development. Not for clinical use.** The results are as good as the segmentation, and the program
cannot know whether a segmentation is right: look at every slice before you use a number.

How the tools work: [SEGMENTATION_ALGORITHMS.md](SEGMENTATION_ALGORITHMS.md). How well they work, and where they
fail: [VOLUMETRY_VALIDATION.md](VOLUMETRY_VALIDATION.md). How fast:
[VOLUMETRY_PERFORMANCE.md](VOLUMETRY_PERFORMANCE.md).

## Opening

**Volumetry** in the toolbar opens the active series in its own window. It uses the volume that MPR and 3D use
and copies nothing. The series has to qualify for MPR ([DICOM_SUPPORT.md](DICOM_SUPPORT.md#what-each-tool-needs)):
monochrome slices of one stack at regular positions, leaning stacks included. For an Enhanced object it is the
phase, echo or direction that is shown.

Four numbers at the top left tell what usually comes next: open the images, add a segment, review the
segmentation, measure or export.

![The window with five segments of a generated abdomen](images/volumetry.png)

## Views

Axial, coronal and sagittal slices share one crosshair; the 3D view shows the segments as surfaces, inside the
faint volume if you like. Ten arrangements are in the menu at the top left, every pane has a menu for its
direction, and a double click or the button in its corner enlarges it. The side panels can be hidden and made
wider at their edge.

| Mouse | |
|---|---|
| Wheel | slices; with Shift five at a time |
| Ctrl + wheel | zoom at the pointer |
| Ctrl + Shift + wheel | size of the brush |
| Right drag | window and level |
| Middle drag | move |
| Left drag | the chosen tool; in 3D it turns the view |

| Key | | Key | |
|---|---|---|---|
| N | navigate | Ctrl + Z, Ctrl + Y | undo, redo |
| B, E, S | brush, eraser, Smart Brush | Ctrl + S | save the project |
| C, F | contour, fill | Ctrl + O | open a project or a segmentation |
| T, R, G | threshold, region growing, seeds | Ctrl + Shift + S | save a picture |
| X | cut | Ctrl + 0 | fit the views |
| [ and ] | smaller, larger brush | Ctrl + Page Up / Down | copy the outline to the next slice |
| H | hide the segments | Arrows, Page Up / Down | slices |
| P, M | left, right panel | Enter, Esc | apply, cancel |

Esc takes back one thing at a time: a stroke, a line, a preview, the tool, an enlarged view. Only then it asks
to close the window. Mouse sensitivity and the direction of the wheel follow **Settings**; the keys of this
window cannot be changed.

## Segments

Every segment has a name, a color, an opacity, a group and a lock. Voxels may belong to one segment only (**Keep
other segments** or **Take from others**) or to several (**Allow overlap**); **Segments Compared** counts
what two segments share.

Automatic tools show a preview first. It becomes part of the segment with **Apply**, and **Cancel** leaves
everything as it was. The program remembers what was calculated and what was drawn, brushed or accepted by
you: a volume stays marked as *Estimated* until every calculated slice was accepted. Voxels you erased or drew
by hand are not taken back by a later automatic step of the same segment.

| Tool | What it does |
|---|---|
| Brush, Eraser | A disk on the slice or a ball in the volume, sized in millimeters |
| Smart Brush | Takes only the tissue under the pointer and stops at its border |
| Contour | Freehand, polygon, spline, live wire, circle, ellipse, rectangle; points can be moved, added and deleted |
| Interpolate Between Slices | Fills in the slices between those you drew |
| Fill | An empty region the segment goes around, or connected voxels of like value |
| Threshold | All voxels within a range, with presets for CT with verified HU |
| Region Growing | Connected voxels of like value from one or more points |
| Grow from Seeds | You mark the structure and the background with a few strokes; the border is found between them |
| Cut | Removes, keeps or splits off what lies inside a line, through one slice or the whole volume |
| Edit Segment | Expand, shrink, smooth, opening, closing, fill holes, remove islands, keep the largest part |
| Combine | Union, difference and intersection of two segments |

Commands can be limited to the slice, a range of slices or the volume. Distances are millimeters in the
patient, also in series with thick or leaning slices.

## Measurements

| | |
|---|---|
| Volume | Number of voxels times the volume of a voxel, from the slice positions and the pixel spacing. The slice thickness written in the file is never used. |
| Surface | Estimated by counting how often lines in 13 directions cross the border |
| Box, longest diameter | Between voxel centers, in the patient |
| Sphere of this Volume | Diameter of the sphere with the same volume |
| Center | In patient coordinates (LPS) |
| Statistics | Mean, deviation, median, percentiles and histogram of the source values. HU only where they are verified; otherwise the numbers have no unit. |
| Area by Slice | Along the active view |

A segment whose volume cannot be computed says why; it never shows zero instead.

## Change over time

**Compare over Time…** puts the volumes of two or more examinations side by side: absolute and relative change, a
chart, and a CSV file. You choose which segment belongs to which; the program does not guess. It compares numbers
only. The images are **not** registered to each other, and nothing of one examination is drawn over another.
Examinations of the patient that is open can be added from their saved projects. Notes point at what makes a
comparison doubtful: other slice spacing, another modality, another way of segmenting, calculated slices that
nobody accepted. A volume of zero gives no percentage.

![Compare over Time: two dates, two volumes, the change in milliliters and percent, a chart and both outlines side by side](images/volumetry-compare.png)

## Saving and exporting

| Format | Contents | Segments come back |
|---|---|---|
| Project (`.ldseg`) | Everything, except the undo steps. Holds the DICOM identifiers and the date of the examination, no name and no patient number | yes, for the same images only |
| DICOM Segmentation | Binary, every frame with its place and the image it was drawn on | yes |
| NIfTI (`.nii`, `.nii.gz`) | One label for each segment; overlapping segments cannot be stored | yes, with a warning, because the file does not say whose images it belongs to |
| STL, OBJ, PLY | Smoothed surfaces in millimeters, in patient coordinates | no |
| CSV, JSON | The measurements | no |

A DICOM Segmentation holds the identifiers of the images it belongs to. With **Include patient and study details** it
also holds the name, the number and the birth date; without them an archive may refuse it. Leaving them out is not
anonymization. See [PRIVACY.md](PRIVACY.md).

A file that is already there is replaced only after you agree, and only when the new one is complete. Damaged
files, files of other images and segmentations that do not fit the voxels of the open series are refused with the
reason.

## Memory

The images are there once, for all windows. Segments are stored as bits in small tiles, so an empty part of the
volume takes nothing. Undo keeps only the tiles that changed. When the memory budget is not enough, the window
says so and stays closed; the other windows go on.
