// 12F Cinematic Render: from accumulated light to the picture. `spread` prepares the filter's
// colour, variance and guides; `smooth_out` is one à-trous step (B3 kernel, donor denoiser.rs) whose
// colour tolerance follows the estimated error of the mean, so it fades as the samples converge;
// `develop` applies exposure, the tone curve and the one conversion to sRGB.

struct Film {
    size: vec4<u32>,   // width, height, samples, step of this filter pass
    tone: vec4<f32>,   // exposure factor, contrast, saturation, filter strength
    view: vec4<f32>,   // millimetres per pixel
};

@group(0) @binding(0) var<uniform> f: Film;
@group(0) @binding(1) var<storage, read> light: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> guide: array<vec4<u32>>;
@group(0) @binding(3) var source: texture_2d<f32>;
@group(0) @binding(4) var marks: texture_2d<f32>;
@group(0) @binding(5) var to: texture_storage_2d<rgba16float, write>;
@group(0) @binding(6) var marks_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(7) var picture: texture_storage_2d<rgba8unorm, write>;

fn luminance(c: vec3<f32>) -> f32 {
    return dot(c, vec3(0.2126, 0.7152, 0.0722));
}

@compute @workgroup_size(8, 8)
fn spread(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<i32>(f.size.xy);
    let at = vec2<i32>(id.xy);
    if (any(at >= size)) {
        return;
    }
    let n = f32(f.size.z);
    let c = light[at.y * size.x + at.x];
    // Few samples: the error is judged from the neighbourhood too.
    var mean = 0.0;
    var square = 0.0;
    var normal = vec3(0.0);
    var depth = 0.0;
    var cover = 0.0;
    var weight = 0.0;
    let reach = select(0, 1, n < 24.0);
    for (var y = -reach; y <= reach; y++) {
        for (var x = -reach; x <= reach; x++) {
            let q = clamp(at + vec2(x, y), vec2(0), size - 1);
            let slot = q.y * size.x + q.x;
            let g = guide[slot];
            let l = light[slot];
            let w = select(1.0, 2.0, x == 0 && y == 0);
            mean += luminance(l.xyz) * w;
            square += unpack2x16float(g.w).y * w;
            normal += vec3(unpack2x16float(g.x), unpack2x16float(g.y).x) * w;
            depth += unpack2x16float(g.y).y * w;
            cover += l.w * w;
            weight += w;
        }
    }
    mean /= weight;
    square /= weight;
    let variance = max(square - mean * mean, 0.0) / max(n, 1.0);
    textureStore(to, at, vec4(c.xyz, min(variance, 6e4)));
    let k = max(cover, 1e-4);
    textureStore(marks_out, at, vec4(normal / k, select(-30000.0, depth / k, cover > 1e-3)));
}

@compute @workgroup_size(8, 8)
fn smooth_out(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = vec2<i32>(f.size.xy);
    let at = vec2<i32>(id.xy);
    if (any(at >= size)) {
        return;
    }
    let step = i32(f.size.w);
    let c = textureLoad(source, at, 0);
    let g = textureLoad(marks, at, 0);
    let l = luminance(c.xyz);
    let tolerance = f.tone.w * sqrt(c.w) + 1e-4;
    let reach = f.view.x * f32(step);
    var sum = c * vec4(vec3(1.0), 1.0) * 0.140625;
    var weight = 0.140625;
    var squares = 0.140625 * 0.140625;
    for (var y = -2; y <= 2; y++) {
        for (var x = -2; x <= 2; x++) {
            let q = at + vec2(x, y) * step;
            if ((x == 0 && y == 0) || any(q < vec2(0)) || any(q >= size)) {
                continue;
            }
            let o = textureLoad(source, q, 0);
            let m = textureLoad(marks, q, 0);
            let k = vec3(0.375, 0.25, 0.0625);
            let along = 1.0 + 2.0 * length(vec2(f32(x), f32(y))) * reach;
            let w = k[abs(x)] * k[abs(y)]
                * exp(-abs(luminance(o.xyz) - l) / tolerance
                    - abs(m.w - g.w) / along
                    - 4.0 * dot(m.xyz - g.xyz, m.xyz - g.xyz));
            sum += vec4(o.xyz * w, 0.0);
            squares += w * w * o.w / max(c.w, 1e-9);
            weight += w;
        }
    }
    let error = c.w * squares / (weight * weight);
    textureStore(to, at, vec4(sum.xyz / weight, error));
}

// A film-like curve (Narkowicz's ACES fit) on luminance and on channels, half each: highlights roll
// off without turning white or changing hue.
fn curve(x: vec3<f32>) -> vec3<f32> {
    return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), vec3(0.0), vec3(1.0));
}

fn encoded(c: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(max(c, vec3(1e-6)), vec3(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3(0.0031308));
}

@compute @workgroup_size(8, 8)
fn develop(@builtin(global_invocation_id) id: vec3<u32>) {
    let at = vec2<i32>(id.xy);
    if (any(at >= vec2<i32>(f.size.xy))) {
        return;
    }
    let c = max(textureLoad(source, at, 0).xyz, vec3(0.0)) * f.tone.x;
    let l = max(luminance(c), 1e-6);
    let whole = c * (curve(vec3(l)).x / l);
    var out = mix(curve(c), min(whole, vec3(1.0)), 0.5);
    out = mix(vec3(luminance(out)), out, f.tone.z);
    let shown = encoded(clamp(out, vec3(0.0), vec3(1.0)));
    // Contrast turns around middle grey and leaves black black.
    let k = pow(clamp(shown / 0.46, vec3(0.0), vec3(4.0)), vec3(f.tone.y)) * 0.46;
    textureStore(picture, at, vec4(clamp(k, vec3(0.0), vec3(1.0)), 1.0));
}
