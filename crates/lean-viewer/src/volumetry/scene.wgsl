// The marked structures as shaded surfaces. The camera is parallel and follows
// lean_volume::dvr::Camera; the lamp is at the viewer.

struct Frame {
    right: vec4<f32>,   // screen right; w = 2 / (mm per pixel * width)
    up: vec4<f32>,      // screen up; w = 2 / (mm per pixel * height)
    forward: vec4<f32>, // into the screen; w = 1 / (2 * depth half range)
    pan: vec4<f32>,     // right, up; depth half range
    center: vec4<f32>,  // middle of the volume from its first voxel
    clip: array<vec4<f32>, 3>, // a place stays when dot(xyz, place) <= w
};
struct Part {
    color: vec4<f32>,   // w = opacity
    look: vec4<f32>,    // x: borders drawn darker, y: only the rim is seen
};
@group(0) @binding(0) var<uniform> f: Frame;
@group(1) @binding(0) var<uniform> p: Part;

struct Shaded {
    @builtin(position) at: vec4<f32>,
    @location(0) place: vec3<f32>,
    @location(1) normal: vec3<f32>,
};

@vertex
fn vs(@location(0) place: vec3<f32>, @location(1) normal: vec4<f32>) -> Shaded {
    let q = place - f.center.xyz;
    var out: Shaded;
    out.at = vec4(
        (dot(q, f.right.xyz) + f.pan.x) * f.right.w,
        (dot(q, f.up.xyz) + f.pan.y) * f.up.w,
        (dot(q, f.forward.xyz) + f.pan.z) * f.forward.w,
        1.0,
    );
    out.place = place;
    out.normal = normal.xyz;
    return out;
}

fn cut(place: vec3<f32>) -> bool {
    return dot(f.clip[0].xyz, place) > f.clip[0].w
        || dot(f.clip[1].xyz, place) > f.clip[1].w
        || dot(f.clip[2].xyz, place) > f.clip[2].w;
}

@fragment
fn fs(s: Shaded, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    if (cut(s.place)) { discard; }
    let toward = -dot(normalize(s.normal), f.forward.xyz);
    // The inside of a cut structure is one flat tone, so it looks solid.
    if (toward < 0.0) {
        return vec4(p.color.rgb * 0.55 * p.color.a, p.color.a);
    }
    let shine = pow(toward, 32.0) * 0.18;
    var c = p.color.rgb * (0.22 + 0.74 * toward) + vec3(shine);
    if (p.look.x > 0.5) {
        c *= smoothstep(0.12, 0.42, toward);
    }
    var a = p.color.a;
    if (p.look.y > 0.5) {
        a *= 0.25 + 1.6 * pow(1.0 - toward, 2.0);
    }
    a = clamp(a, 0.0, 1.0);
    return vec4(c * a, a);
}

@fragment
fn fs_wire(s: Shaded) -> @location(0) vec4<f32> {
    if (cut(s.place)) { discard; }
    let toward = abs(dot(normalize(s.normal), f.forward.xyz));
    return vec4(mix(p.color.rgb, vec3(1.0), 0.25) * (0.35 + 0.65 * toward), 1.0);
}
