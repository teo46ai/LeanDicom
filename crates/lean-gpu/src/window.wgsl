// Integer table access only: output = lut[stored - stored_lo]. Calibration, sigmoid, quantization,
// and inversion are in the CPU's unified LUT; there is NO second formula here. Precondition (decode
// invariant): the stored value is within the BitsStored range; this path takes only `DecodedFrame`.
// `RAW_SAMPLE` becomes `u32` or `i32` at compile time.
struct Params {
    stored_lo: i32,
}

@group(0) @binding(0) var raw: texture_2d<RAW_SAMPLE>;
@group(0) @binding(1) var lut: texture_2d<u32>;
@group(0) @binding(2) var<uniform> params: Params;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    // The single triangle covering the screen.
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) position: vec4<f32>) -> @location(0) u32 {
    // position = pixel center (x + 0.5, y + 0.5), top-left origin: same direction as the texture
    // rows.
    let xy = vec2<u32>(position.xy);
    // The index is computed in i32; a negative stored value is not converted to u32 early.
    let index = u32(i32(textureLoad(raw, xy, 0).r) - params.stored_lo);
    return textureLoad(lut, vec2<u32>(index & 255u, index >> 8u), 0).r;
}
