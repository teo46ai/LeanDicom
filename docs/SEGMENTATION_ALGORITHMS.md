# Segmentation Algorithms

What the tools of [Volumetry](VOLUMETRY.md) compute. The code is in `crates/lean-volumetry`: no window, no files, no
network, no library for images or machine learning. No model was trained, and no source code of another program was
used. The papers named here describe the methods.

## Ground rules

- All geometry comes from the slice positions and the pixel spacing. Leaning slices and uneven distances are
  part of the grid type (`grid.rs`), so a radius or a margin is the same in every direction of the patient.
- Values are source values after the rescale of their slice. Padding has no value and is never taken by a tool that
  looks at values.
- Heavy work runs outside of the interface thread. A new request ends the old one, and a result that arrives late is
  dropped when the segment has changed meanwhile.

## Masks

A mask is a set of bits in tiles of 64 × 64 × 8 voxels. Copies share tiles until one of them changes. Every
document is such a value, so an undo step is the document as it was.

## Smart Brush

For every touch (`brush.rs`):

1. The voxels under the brush and a rim around it are read and lightly smoothed.
2. The tissue is learned from the middle of the brush: its value, its spread and the noise. A mean shift climbs
   from the pointer to the nearest heap of like values, because close to a border the middle holds two tissues.
   Within a stroke the tissue may drift slowly, but not jump.
3. The neighbouring tissues, darker and brighter, are looked for in the histogram around it. The border belongs half
   way between two tissues, not at a fixed distance from the first one. This model helped more than the choice of
   the solver.
4. A minimum cut (Boykov and Jolly 2001; solver after Boykov and Kolmogorov 2004) finds the cheapest border. Voxels
   that can only be reached by a detour, behind a film of fat or a gap, count against it.
5. Only what hangs together with the middle stays, and only under the brush.

With more than 60 000 voxels around the brush the cut runs between merged voxels, and the voxels along the border
that it finds are then decided one by one. On a ball in voxels of 0.35 mm (941 000 around the brush) that takes 32 ms
instead of 150 ms, with a Dice of 0.995 instead of 0.996.

**Edge-aware** (a geodesic distance) and **Region Grow** (connected voxels of like value) are the simpler ways that can be
chosen instead. The random walker (Grady 2006) was compared and not used: slower and worse here.

## Region growing

Connected voxels of like value from the points you click. The range comes from the neighbourhood of the points in the
same way as in the Smart Brush, or from you. Points marked as background, borders and a greatest distance stop the
growth; when it reaches that distance, the preview says so, because then it has probably leaked.

## Grow from seeds

Every voxel goes to the mark that reaches it most cheaply, where a step costs its length and the jump of the value.
This is the shortest-path form of GrowCut (Zhu et al. 2014). Another mark changes only what it reaches.

## Contours and the slices between them

Outlines are closed lines in the patient, filled by the rule that a voxel belongs to the inside when its center does.
The live wire (Mortensen and Barrett 1998) follows the edges of the picture between two clicks.

Slices between drawn ones are blended as signed distance fields (Raya and Udupa 1990) at the real heights of the
slices. Parts that belong together are laid over each other by their centers first. When there is a third drawn slice,
the square of the width is what is blended, which is exact for spheres and ellipsoids. Drawn slices are never changed,
and nothing is made outside of the first and the last one.

## Changes of shape

Margins, opening, closing and smoothing use exact Euclidean distances in millimeters (Felzenszwalb and Huttenlocher
2012; for leaning grids, neighbour to neighbour after Danielsson 1980). Smoothing can keep the volume: the level of the
blurred mask is chosen so that the number of voxels stays. The end of the volume is not treated as a border of the
structure.

## Surfaces

One vertex for every cube of eight voxel centers that the border passes (surface nets, Gibson 1998), on a slightly
blurred mask that keeps every voxel center on its side. Pieces are computed on their own and meet without a gap, so
an edit renews only what it touched. Smoothing takes a little off round bodies; a surface that goes into a file is
therefore moved outwards until it holds the volume of the voxels. No measurement is taken from a surface.

## Surface area

Crossings of the border with lines in 13 directions (Crofton's formula with the weights of Lehmann and Legland 2012).
Counting voxel faces would give 50 % too much for a ball.
