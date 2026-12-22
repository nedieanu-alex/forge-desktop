
// Forge patch: appended to egui.wgsl (after `enable dual_source_blending;`) when the device can
// blend each colour channel with its own factor. Used with sRGB targets only.

struct SubpixelOutput {
    @location(0) @blend_src(0) color: vec4<f32>,
    @location(0) @blend_src(1) cover: vec4<f32>,
};

// Edge strength for light and for dark ink, fitted to the pixels Chromium draws for the same text.
const LIGHT_INK_EDGE: f32 = 1.0;
const DARK_INK_EDGE: f32 = 2.3;

@fragment
fn fs_main_subpixel(in: VertexOutput) -> SubpixelOutput {
    let tex_gamma = sample_texture(in);
    var out: SubpixelOutput;
    if tex_gamma.a == 0.0 {
        // A glyph from epaint's sub-pixel rasteriser: one coverage per colour channel, no alpha.
        let alpha = in.color.a;
        let ink_gamma = clamp(in.color.rgb / max(alpha, 1.0 / 255.0), vec3<f32>(0.0), vec3<f32>(1.0));
        let ink = linear_from_gamma_rgb(ink_gamma);
        let light = dot(ink_gamma, vec3<f32>(0.299, 0.587, 0.114));
        // Light ink is taken to sit on a dark ground and dark ink on a light one.
        let on_dark = pow(tex_gamma.rgb, vec3<f32>(LIGHT_INK_EDGE));
        let on_light = vec3<f32>(1.0) - pow(vec3<f32>(1.0) - tex_gamma.rgb, vec3<f32>(DARK_INK_EDGE));
        let cover = mix(on_light, on_dark, light) * alpha;
        out.color = vec4<f32>(ink * cover, cover.g);
        out.cover = vec4<f32>(cover, cover.g);
        return out;
    }
    var out_color_gamma = in.color * tex_gamma;
    if r_locals.dithering == 1 {
        let out_color_gamma_rgb = dither_interleaved(out_color_gamma.rgb, 256.0, in.position);
        out_color_gamma = vec4<f32>(out_color_gamma_rgb, out_color_gamma.a);
    }
    out.color = vec4<f32>(linear_from_gamma_rgb(out_color_gamma.rgb), out_color_gamma.a);
    out.cover = vec4<f32>(out_color_gamma.a);
    return out;
}
