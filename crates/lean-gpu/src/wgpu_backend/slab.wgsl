// Integer extrema before calibration. 65536 means all padding.
struct Params {
    width:u32, height:u32, col_step:u32, row_step:u32,
    base:u32, stride:u32, count:u32, maximum:u32,
    pad_lo:u32, pad_hi:u32, flip:u32, reserved:u32,
}
@group(0) @binding(0) var<storage,read> src:array<u32>;
@group(0) @binding(1) var<storage,read_write> dst:array<u32>;
@group(0) @binding(2) var<uniform> p:Params;

@compute @workgroup_size(8,8)
fn main(@builtin(global_invocation_id) id:vec3<u32>) {
    if (id.x >= p.width || id.y >= p.height) { return; }
    let row = select(id.y,p.height-1u-id.y,p.flip!=0u);
    var pos = p.base + id.x*p.col_step + row*p.row_step;
    var best = 65536u;
    for(var k=0u;k<p.count;k++){
        let x = (src[pos>>1u] >> ((pos&1u)*16u)) & 65535u;
        if(x<p.pad_lo || x>p.pad_hi){
            if(best==65536u || select((x < best), (x > best), p.maximum != 0u)){ best=x; }
        }
        pos+=p.stride;
    }
    dst[id.y*p.width+id.x]=best;
}
