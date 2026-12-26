// 12F Cinematic Render: the empty-space bound. `measure` finds the value range of every 4³ cell of
// the resident volume once; `limit` turns it into the highest extinction of the current material.
// Neither touches the volume or the host.

struct Cells {
    count: vec4<u32>,   // cells on each axis
    size: vec4<u32>,    // texels on each axis
    lut: vec4<f32>,     // lowest value, table texels per value, last texel
};

struct Axis {
    way: vec4<i32>,
};

@group(0) @binding(0) var<uniform> c: Cells;
@group(0) @binding(1) var data: texture_3d<u32>;
@group(0) @binding(2) var<storage, read> maps: array<vec4<f32>>;
@group(0) @binding(3) var ranges_out: texture_storage_3d<rg32float, write>;
@group(0) @binding(4) var ranges: texture_3d<f32>;
// Row n: the highest extinction of 2ⁿ neighbouring table texels from this one on.
@group(0) @binding(5) var peaks: texture_2d<f32>;
@group(0) @binding(6) var bounds_out: texture_storage_3d<r32float, write>;

@group(0) @binding(7) var<uniform> axis: Axis;

const EDGE: i32 = 4;
// Longest jump written into an empty cell.
const FAR: i32 = 15;

@compute @workgroup_size(4, 4, 4)
fn measure(@builtin(global_invocation_id) id: vec3<u32>) {
    if (any(id >= c.count.xyz)) {
        return;
    }
    let first = vec3<i32>(id) * EDGE;
    let top = vec3<i32>(c.size.xyz) - 1;
    var lo = 3.0e38;
    var hi = -3.0e38;
    // The next cell's first texel too: an interpolated sample in this cell reads it.
    for (var z = 0; z <= EDGE; z++) {
        if (first.z + z > top.z) {
            break;
        }
        let m = maps[first.z + z];
        for (var y = 0; y <= EDGE; y++) {
            for (var x = 0; x <= EDGE; x++) {
                let at = first + vec3(x, y, z);
                if (at.x > top.x || at.y > top.y) {
                    continue;
                }
                let code = f32(textureLoad(data, at, 0).r);
                if (code >= m.z && code <= m.w) {
                    continue;
                }
                let v = code * m.x + m.y;
                lo = min(lo, v);
                hi = max(hi, v);
            }
        }
    }
    textureStore(ranges_out, id, vec4(lo, hi, 0.0, 0.0));
}

@compute @workgroup_size(4, 4, 4)
fn limit(@builtin(global_invocation_id) id: vec3<u32>) {
    if (any(id >= c.count.xyz)) {
        return;
    }
    let r = textureLoad(ranges, id, 0);
    var bound = 0.0;
    if (r.x <= r.y) {
        // One texel more on each side: rounding must never lose material.
        let place = clamp((r.xy - c.lut.x) * c.lut.y, vec2(0.0), vec2(c.lut.z));
        let a = max(i32(place.x) - 1, 0);
        let b = min(i32(place.y) + 2, i32(c.lut.z));
        let row = i32(firstLeadingBit(u32(b - a + 1)));
        bound = max(
            textureLoad(peaks, vec2(a, row), 0).r,
            textureLoad(peaks, vec2(b + 1 - (1 << u32(row)), row), 0).r,
        );
    }
    textureStore(bounds_out, id, vec4(bound * 1.0001, 0.0, 0.0, 0.0));
}

// One axis of the distance (in cells, largest axis) from an empty cell to the nearest cell that
// holds something, written as a negative bound. Three passes make the whole distance: every cell
// nearer than that is empty.
@compute @workgroup_size(4, 4, 4)
fn distances(@builtin(global_invocation_id) id: vec3<u32>) {
    if (any(id >= c.count.xyz)) {
        return;
    }
    let at = vec3<i32>(id);
    let own = textureLoad(ranges, at, 0).r;
    var best = own;
    if (own <= 0.0) {
        // Untouched empty cells are 0 in the first pass and at most FAR later.
        var nearest = select(-i32(own), FAR, own == 0.0);
        for (var i = 1; i < nearest; i++) {
            for (var side = -1; side <= 1; side += 2) {
                let q = at + axis.way.xyz * i * side;
                if (any(q < vec3(0)) || any(q >= vec3<i32>(c.count.xyz))) {
                    continue;
                }
                let v = textureLoad(ranges, q, 0).r;
                if (v > 0.0) {
                    nearest = min(nearest, i);
                } else if (v < 0.0) {
                    nearest = min(nearest, max(i, -i32(v)));
                }
            }
        }
        best = -f32(nearest);
    }
    textureStore(bounds_out, id, vec4(best, 0.0, 0.0, 0.0));
}
