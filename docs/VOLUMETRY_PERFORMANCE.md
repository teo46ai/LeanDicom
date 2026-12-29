# Volumetry: Performance

Measured on one computer (Windows 11, AMD Ryzen 7 9800X3D, NVIDIA GeForce RTX 5070 Ti, display at 160 Hz) with a generated CT and this
command; other computers will differ:

```
lean-viewer.exe --volumetry-bench report.json --volume-size 512x1000 --present dx12
```

"p95": 95 of 100 were faster. "On screen" is the time from the movement of the mouse until the picture with the new
stroke has been handed to the display. The display takes a picture every 6.25 ms, so two pictures are 12.5 ms and no program can
be faster than one.

| | Aim | 512² × 300 | 512² × 1000 | 512² × 2000 | 1024² × 500 | 512² × 300 Vulkan | 512² × 1000 Vulkan |
|---|---|---|---|---|---|---|---|
| Scrolling, picture to picture, p95 | 16.7 ms | 6.6 | 6.5 | 6.5 | 6.5 | 6.5 | 6.5 |
| … of which work on the processor | | 1.5 | 2.0 | 3.4 | 3.7 | 1.3 | 2.0 |
| Brush 8 mm on screen, p95 | 16.7 ms | 12.7 | 12.7 | 12.7 | 12.8 | 12.8 | 12.8 |
| Brush 12 mm in 3D on screen, p95 | 16.7 ms | 12.8 | 13.0 | 12.7 | 12.7 | 12.8 | 12.7 |
| Smart Brush 15 mm on a slice, p95 | 50 ms | 12.6 | 12.6 | 12.7 | 12.5 | 12.6 | 12.6 |
| Smart Brush 10 mm in 3D, p95 | 50 ms | 15.2 | 16.4 | 20.7 | 22.7 | 14.0 | 16.0 |
| 3D surface after a stroke | 100 ms | 6.3 | 6.5 | 7.2 | 6.3 | 6.5 | 6.2 |
| Turning the 3D view, p95 | 16.7 ms | 6.4 | 6.5 | 6.4 | 6.4 | 6.3 | 6.3 |
| Surfaces sent again while turning | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| Pictures drawn in 3 s without input | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| Memory kept after closing | 0 | 0 | 0 | 0 | 0 | 0 | 0 |

Commands on the whole volume, in milliseconds. They run beside the interface and can be ended with Esc.

| | 512² × 300 | 512² × 1000 | 512² × 2000 | 1024² × 500 |
|---|---|---|---|---|
| Building the volume from decoded slices | 66 | 213 | 470 | 392 |
| Threshold | 19 | 54 | 108 | 101 |
| All numbers of that segment, statistics included | 86 | 607 | **2078** | 1036 |
| Keep the largest part | 81 | 265 | 561 | 521 |
| Region growing in a large organ | 105 | 357 | 699 | 723 |
| Smooth 2 mm | 10 | 34 | 72 | 67 |
| Expand 3 mm | 7 | 20 | 39 | 35 |

| Memory | 512² × 300 | 512² × 1000 | 512² × 2000 | 1024² × 500 |
|---|---|---|---|---|
| Volume in the budget of the program, MiB | 168 | 520 | 1024 | 1026 |
| … with eight segments, surfaces and 19 undo steps | 220 | 583 | 1097 | 1104 |
| Undo steps | 2.3 | 7.3 | 14.7 | 8.8 |
| Largest working set of the process | 620 | 1554 | 2942 | 2933 |

The largest working set holds the decoded slices and the generated files as well. The memory of the graphics adapter was not measured.

## What made it fast

- Masks are bits in tiles that copies share. Cutting a mask to a region, joining two masks and taking the rest work
  on whole tiles; before that, filling holes in 1024² × 500 took 1.7 s, now 26 ms.
- A stroke renews only the part of the picture and the pieces of the surface it touched.
- The Smart Brush looks for the border between merged voxels when there are very many. Before, a touch in 3D took up to
  116 ms (p95) in 512² × 2000. An earlier version of this benchmark hid that: the strokes before had taken the
  voxels already, so the Smart Brush had nothing to paint. The benchmark now checks that every stroke paints.
- Nothing is drawn when nothing changes.

## What is slow

- The numbers of a segment with many million voxels: two seconds in the largest volume. The volume itself is there at
  once; statistics and the longest diameter follow.
- A Smart Brush with a very large radius in 3D: the work grows with the third power of the radius.

Not measured: other graphics adapters, WARP, computers with little memory. A volume that does not fit in the
memory budget is refused with the reason; the window check covers that.
