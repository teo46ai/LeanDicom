// Axial sliding window: `src` is a pool of slice slots, `slots[k]` names the slot that holds the k-th slice
// of this chunk. Integer extrema before calibration. 65536 means all padding (or nothing seen yet).
// `accumulate != 0` continues from the extremum already in `dst`, so chunks combine on the GPU.
struct Params {
    width:u32, height:u32, slot_codes:u32, count:u32,
    maximum:u32, pad_lo:u32, pad_hi:u32, accumulate:u32,
}
@group(0) @binding(0) var<storage,read> src:array<u32>;
@group(0) @binding(1) var<storage,read> slots:array<u32>;
@group(0) @binding(2) var<storage,read_write> dst:array<u32>;
@group(0) @binding(3) var<uniform> p:Params;

@compute @workgroup_size(8,8)
fn main(@builtin(global_invocation_id) id:vec3<u32>) {
    if (id.x >= p.width || id.y >= p.height) { return; }
    let off = id.y*p.width + id.x;
    var best = select(65536u, dst[off], p.accumulate != 0u);
    for(var k=0u;k<p.count;k++){
        let pos = slots[k]*p.slot_codes + off;
        let x = (src[pos>>1u] >> ((pos&1u)*16u)) & 65535u;
        if(x<p.pad_lo || x>p.pad_hi){
            if(best==65536u || select((x < best), (x > best), p.maximum != 0u)){ best=x; }
        }
    }
    dst[off]=best;
}
