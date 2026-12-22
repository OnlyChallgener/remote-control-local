// Fullscreen triangle. Window coordinates grow downwards.
struct Vertex {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
}
@vertex fn vs(@builtin(vertex_index) i: u32) -> Vertex {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return Vertex(vec4<f32>(uv * vec2<f32>(2., -2.) + vec2<f32>(-1., 1.), 0., 1.), uv);
}
@group(0) @binding(0) var luma: texture_2d<f32>;
@group(0) @binding(1) var cb: texture_2d<f32>;
@group(0) @binding(2) var cr: texture_2d<f32>;
@group(0) @binding(3) var bilinear: sampler;

@fragment fn fs(in: Vertex) -> @location(0) vec4<f32> {
    let y0 = textureSample(luma, bilinear, in.uv).r;
    let y = select((y0 * 255. - 16.) / 219., y0, FULL_RANGE);
    let cs = select(255. / 224., 1., FULL_RANGE);
    let u = (textureSample(cb, bilinear, in.uv).r - 128. / 255.) * cs;
    let v = (textureSample(cr, bilinear, in.uv).r - 128. / 255.) * cs;
    var rgb = clamp(vec3<f32>(y + 1.5748 * v, y - 0.187324 * u - 0.468124 * v, y + 1.8556 * u), vec3<f32>(0.), vec3<f32>(1.));
    if SRGB_TARGET {
        rgb = select(pow((rgb + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4)), rgb / 12.92, rgb <= vec3<f32>(0.04045));
    }
    return vec4<f32>(rgb, 1.);
}
