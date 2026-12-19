//! Metal drawing (the feature `gpu-draw`): a recorded paint (`gpu_draw::DrawList`) drawn into a
//! window's texture in a render pass of the frame's command buffer.
//!
//! - The shaders are `gpu_draw::SHADING`, the same math as HLSL's and GLSL's, made Metal Shading
//!   Language by `source` and compiled by the device when Metal is opened, fast math off.
//! - Metal has no textures a function can reach but through its arguments: `source` gives every
//!   function of the shading the two textures as its first arguments, and every call passes them.
//! - The quads go up in a buffer the vertex function reads by instance; glyphs into a kept cache
//!   texture, patches, pictures, stops and edges into a texture of this part's. Both hold
//!   `0xAARRGGBB` words as BGRA, so a texel reads red first.
//! - No GDI runs here: blending is "one, one minus source alpha".
use crate::gpu_draw::{DrawList, MAX_LAYERS, Op, Quad, SHADING, SIDE};
use crate::gpu_metal::{BGRA8, COPY_IN, PRIVATE, RENDER_TARGET, Three};
use crate::macos_sys::{Bool, Obj, class, made, ns_string, rust_string, send};
use std::ffi::{CStr, c_void};

/// Blend factors one and one minus source alpha.
const ONE: usize = 1;
const ONE_MINUS_SOURCE_ALPHA: usize = 5;
/// `MTLPrimitiveTypeTriangleStrip`.
const TRIANGLE_STRIP: usize = 4;
/// Texture usage: read by shaders.
const SHADER_READ: usize = 1;
/// `MTLViewport` (left, top, width, height, near, far), `MTLScissorRect` (left, top, width,
/// height), and `MTLClearColor` (red, green, blue, alpha).
#[repr(C)]
#[derive(Clone, Copy)]
struct Viewport([f64; 6]);
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Scissor([usize; 4]);
#[repr(C)]
#[derive(Clone, Copy)]
struct ClearColor {
    red: f64,
    green: f64,
    blue: f64,
    alpha: f64,
}
/// `MTLLoadActionLoad`, `MTLLoadActionClear`, `MTLStoreActionStore`.
const LOAD: usize = 1;
const CLEAR: usize = 2;
const STORE: usize = 1;
/// Maximum texture dimension safe across all Apple GPUs (matches `gpu_metal::MOST`).
const MAX_TEX: i32 = 16_384;
/// The blit that copies a rectangle between two textures.
const COPY_TEX: &CStr = c"copyFromTexture:sourceSlice:sourceLevel:sourceOrigin:sourceSize:toTexture:destinationSlice:destinationLevel:destinationOrigin:";

/// Uniforms passed via `setVertexBytes` / `setFragmentBytes` (96 bytes, `[[buffer(0)]]`) to the
/// post-process Dual-Kawase blur and offscreen layer composite shaders.
#[repr(C)]
#[derive(Clone, Copy)]
struct PostUniforms {
    p0: [f32; 4],
    p1: [f32; 4],
    p2: [f32; 4],
    p3: [f32; 4],
    p4: [f32; 4],
    p5: [f32; 4],
}

/// Self-contained MSL shaders for Dual-Kawase backdrop blur and offscreen opacity layer compositing.
const POST_MSL: &str = r#"
#include <metal_stdlib>
using namespace metal;
struct PostUniforms {
    float4 p0; // dst_l, dst_t, dst_r, dst_b
    float4 p1; // dst_w, dst_h, src_w, src_h
    float4 p2; // uv_min_x, uv_min_y, uv_max_x, uv_max_y
    float4 p3; // map_ox, map_oy, map_sx, map_sy
    float4 p4; // dx, dy, opacity_or_radius, mode
    float4 p5; // rect_l, rect_t, rect_r, rect_b
};
struct PostOut {
    float4 pos [[position]];
    float2 px;
};
constexpr sampler post_samp(coord::normalized, address::clamp_to_edge, filter::linear);
vertex PostOut post_vs(uint id [[vertex_id]], constant PostUniforms& u [[buffer(0)]]) {
    float2 px = float2((id & 1u) != 0u ? u.p0.z : u.p0.x, (id & 2u) != 0u ? u.p0.w : u.p0.y);
    PostOut o;
    o.pos = float4(px.x / u.p1.x * 2.0 - 1.0, 1.0 - px.y / u.p1.y * 2.0, 0.0, 1.0);
    o.px = px;
    return o;
}
fragment float4 kawase_down_fs(PostOut in [[stage_in]], texture2d<float> src [[texture(0)]], constant PostUniforms& u [[buffer(0)]]) {
    float2 uv = (in.px - u.p3.xy) * u.p3.zw;
    float2 lo = u.p2.xy;
    float2 hi = u.p2.zw;
    float2 d = u.p4.xy;
    float4 s = src.sample(post_samp, clamp(uv, lo, hi)) * 4.0;
    s += src.sample(post_samp, clamp(uv + float2(-d.x, -d.y), lo, hi));
    s += src.sample(post_samp, clamp(uv + float2( d.x, -d.y), lo, hi));
    s += src.sample(post_samp, clamp(uv + float2(-d.x,  d.y), lo, hi));
    s += src.sample(post_samp, clamp(uv + float2( d.x,  d.y), lo, hi));
    return s * 0.125;
}
fragment float4 kawase_up_fs(PostOut in [[stage_in]], texture2d<float> src [[texture(0)]], constant PostUniforms& u [[buffer(0)]]) {
    float2 uv = (in.px - u.p3.xy) * u.p3.zw;
    float2 lo = u.p2.xy;
    float2 hi = u.p2.zw;
    float2 d = u.p4.xy;
    float4 s = src.sample(post_samp, clamp(uv + float2(-2.0 * d.x, 0.0), lo, hi));
    s += src.sample(post_samp, clamp(uv + float2( 2.0 * d.x, 0.0), lo, hi));
    s += src.sample(post_samp, clamp(uv + float2(0.0, -2.0 * d.y), lo, hi));
    s += src.sample(post_samp, clamp(uv + float2(0.0,  2.0 * d.y), lo, hi));
    s += src.sample(post_samp, clamp(uv + float2(-d.x, -d.y), lo, hi)) * 2.0;
    s += src.sample(post_samp, clamp(uv + float2( d.x, -d.y), lo, hi)) * 2.0;
    s += src.sample(post_samp, clamp(uv + float2(-d.x,  d.y), lo, hi)) * 2.0;
    s += src.sample(post_samp, clamp(uv + float2( d.x,  d.y), lo, hi)) * 2.0;
    float4 col = s * (1.0 / 12.0);
    if (u.p4.w > 0.5) {
        float2 half_ext = (u.p5.zw - u.p5.xy) * 0.5;
        float2 center = (u.p5.xy + u.p5.zw) * 0.5;
        float rad = min(u.p4.z, min(half_ext.x, half_ext.y));
        float2 q = abs(in.px - center) - (half_ext - rad);
        float dist = length(max(q, float2(0.0))) + min(max(q.x, q.y), 0.0) - rad;
        col *= clamp(0.5 - dist, 0.0, 1.0);
    }
    return col;
}
fragment float4 composite_fs(PostOut in [[stage_in]], texture2d<float> src [[texture(0)]], constant PostUniforms& u [[buffer(0)]]) {
    float2 uv = clamp((in.px - u.p3.xy) * u.p3.zw, u.p2.xy, u.p2.zw);
    return src.sample(post_samp, uv) * u.p4.z;
}
"#;

/// What comes before the shading: GLSL's names.
const PRELUDE: &str = r#"
#include <metal_stdlib>
using namespace metal;
#define vec2 float2
#define vec3 float3
#define vec4 float4
#define ivec2 int2
#define as_float(bits) as_type<float>(bits)
"#;

/// The textures every function of the shading takes first (`TAKEN`) and every call passes
/// (`PASSED`); how a texel is read; the pixel function's textures. With `video` also the
/// frames (`gpu_draw::FRAME`): texture 2 + n is frame n, opaque.
#[cfg(not(feature = "video"))]
const TAKEN: &str = "texture2d<float> cache, texture2d<float> patches, ";
#[cfg(not(feature = "video"))]
const PASSED: &str = "cache, patches, ";
#[cfg(not(feature = "video"))]
const TEXEL: &str = r#"
float4 texel(texture2d<float> cache, texture2d<float> patches, int which, int x, int y) {
    if (which == 0) {
        return cache.read(uint2(x, y));
    }
    return patches.read(uint2(x, y));
}
"#;
#[cfg(not(feature = "video"))]
const BOUND: &str = "texture2d<float> cache [[texture(0)]], texture2d<float> patches [[texture(1)]]";
#[cfg(feature = "video")]
const TAKEN: &str = "texture2d<float> cache, texture2d<float> patches, array<texture2d<float>, 4> frames, ";
#[cfg(feature = "video")]
const PASSED: &str = "cache, patches, frames, ";
#[cfg(feature = "video")]
const TEXEL: &str = r#"
#define FRAMES
float4 texel(texture2d<float> cache, texture2d<float> patches, array<texture2d<float>, 4> frames, int which, int x, int y) {
    if (which == 0) {
        return cache.read(uint2(x, y));
    } else if (which == 1) {
        return patches.read(uint2(x, y));
    }
    return float4(frames[which - 2].read(uint2(x, y)).rgb, 1.0);
}
"#;
#[cfg(feature = "video")]
const BOUND: &str = "texture2d<float> cache [[texture(0)]], texture2d<float> patches [[texture(1)]], array<texture2d<float>, 4> frames [[texture(2)]]";

/// Each quad's corner from the vertex and instance numbers; each pixel what `shade` gives
/// (`pixels`, made with the textures bound).
const ENTRIES: &str = r#"
struct Quad { float4 place; float4 shape; float4 more; float4 source; float4 color; float4 kind; };
struct Corner {
    float4 position [[position]];
    float4 shape [[flat]];
    float4 more [[flat]];
    float4 source [[flat]];
    float4 color [[flat]];
    float kind [[flat]];
};
vertex Corner corners(uint nth [[vertex_id]], uint quad [[instance_id]], const device Quad* quads [[buffer(0)]]) {
    Quad q = quads[quad];
    float2 p = float2((nth & 1) != 0 ? q.place.z : q.place.x, (nth & 2) != 0 ? q.place.w : q.place.y);
    Corner corner;
    corner.position = float4(p.x / q.kind.z * 2.0 - 1.0, 1.0 - p.y / q.kind.w * 2.0, 0.0, 1.0);
    corner.shape = q.shape;
    corner.more = q.more;
    corner.source = q.source;
    corner.color = q.color;
    corner.kind = q.kind.x;
    return corner;
}
"#;

/// The pixel function, of the textures `BOUND`.
fn pixels() -> String {
    format!(
        "fragment float4 pixels(Corner in [[stage_in]], {BOUND}) {{\n    float4 covers = float4(0.0, 0.0, 0.0, 0.0);\n    return shade({PASSED}in.position.xy, in.shape, in.more, in.source, in.color, in.kind, covers);\n}}\n"
    )
}

/// The shading as Metal Shading Language: each function (a line starting a definition) takes
/// the textures first, each call of one passes them, and the colour coverage comes back
/// through a reference.
pub(crate) fn source() -> String {
    let defined: Vec<&str> = SHADING.lines().filter(|line| !line.starts_with(' ') && line.ends_with('{')).filter_map(|line| line.split('(').next()?.split(' ').next_back()).collect();
    let mut called = defined.clone();
    called.push("texel");
    let mut out = format!("{PRELUDE}{TEXEL}");
    for line in SHADING.lines() {
        let line = line.replace("out vec4 covers", "thread vec4 &covers");
        let opens = !line.starts_with(' ') && line.ends_with('{');
        out.push_str(&if opens { line.replacen('(', &format!("({TAKEN}"), 1) } else { passed(&line, &called) });
        out.push('\n');
    }
    out.push_str(ENTRIES);
    out.push_str(&pixels());
    out
}

/// A line with the textures passed to each call of the functions `called`.
fn passed(line: &str, called: &[&str]) -> String {
    let mut out = String::with_capacity(line.len() + 32);
    let mut rest = line;
    while let Some(at) = rest.find('(') {
        let (before, after) = rest.split_at(at + 1);
        let name = before[..at].rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_').next().unwrap_or("");
        out.push_str(before);
        if called.contains(&name) {
            out.push_str(PASSED);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// A pooled offscreen BGRA8 texture (`SHADER_READ | RENDER_TARGET`, private), allocated in
/// multiples of 256 pixels.
struct Offscreen {
    tex: Obj,
    size: [i32; 2],
}

impl Drop for Offscreen {
    fn drop(&mut self) {
        // SAFETY: owned texture retained at creation, released once (nil answers nothing).
        unsafe { send::<()>(self.tex, c"release", ()) };
    }
}

/// Rounds a dimension up to a multiple of 256 (at least 256).
#[inline]
fn round_tex(n: i32) -> i32 {
    ((n + 255) & !255).max(256)
}

/// Intersects `rect` with `area` (both `[l, t, r, b]`), then clamps to `bounds` (`[w, h]`).
/// Returns `None` if the clamped scissor is empty.
#[inline]
fn clip_scissor(rect: [i32; 4], area: [usize; 4], bounds: [usize; 2]) -> Option<Scissor> {
    let left = (rect[0].max(0) as usize).max(area[0]);
    let top = (rect[1].max(0) as usize).max(area[1]);
    let right = (rect[2].max(0) as usize).min(area[2]).min(bounds[0]);
    let bottom = (rect[3].max(0) as usize).min(area[3]).min(bounds[1]);
    (left < right && top < bottom).then_some(Scissor([left, top, right - left, bottom - top]))
}

/// Ensures `slot` holds a private BGRA8 render-target + shader-read texture at least `need`
/// pixels wide and tall (rounded up to multiples of 256). Returns `(tex, size)` or `None`.
fn ensure_offscreen(device: Obj, slot: &mut Option<Offscreen>, need: [i32; 2]) -> Option<(Obj, [i32; 2])> {
    if let Some(off) = slot.as_ref()
        && off.size[0] >= need[0]
        && off.size[1] >= need[1]
    {
        return Some((off.tex, off.size));
    }
    let size = [round_tex(need[0]), round_tex(need[1])];
    if size[0] > MAX_TEX || size[1] > MAX_TEX {
        return None;
    }
    // SAFETY: a descriptor of a private 2D BGRA8 texture for shader reads and render target use.
    let tex: Obj = unsafe {
        let described: Obj = send(class(c"MTLTextureDescriptor"), c"texture2DDescriptorWithPixelFormat:width:height:mipmapped:", (BGRA8, size[0] as usize, size[1] as usize, 0 as Bool));
        send::<()>(described, c"setUsage:", (SHADER_READ | RENDER_TARGET,));
        send::<()>(described, c"setStorageMode:", (PRIVATE,));
        send(device, c"newTextureWithDescriptor:", (described,))
    };
    if tex.is_null() {
        return None;
    }
    *slot = Some(Offscreen { tex, size });
    Some((tex, size))
}

/// Ends `enc` if non-null and resets it to null.
fn end_enc(enc: &mut Obj) {
    if !enc.is_null() {
        // SAFETY: an active render command encoder on the current command buffer.
        unsafe { send::<()>(*enc, c"endEncoding", ()) };
        *enc = std::ptr::null_mut();
    }
}

/// Opens a render command encoder on `tex`, clearing to transparent black or loading existing
/// contents, and storing the result. Returns null on failure.
fn begin_enc(commands: Obj, tex: Obj, clear: bool) -> Obj {
    // SAFETY: an autoreleased render pass descriptor for one BGRA8 attachment on `tex`.
    unsafe {
        let pass: Obj = send(class(c"MTLRenderPassDescriptor"), c"renderPassDescriptor", ());
        let attachment: Obj = send(send::<Obj>(pass, c"colorAttachments", ()), c"objectAtIndexedSubscript:", (0usize,));
        send::<()>(attachment, c"setTexture:", (tex,));
        send::<()>(attachment, c"setLoadAction:", (if clear { CLEAR } else { LOAD },));
        send::<()>(attachment, c"setStoreAction:", (STORE,));
        if clear {
            send::<()>(attachment, c"setClearColor:", (ClearColor { red: 0.0, green: 0.0, blue: 0.0, alpha: 0.0 },));
        }
        send(commands, c"renderCommandEncoderWithDescriptor:", (pass,))
    }
}

/// Encodes a single 4-vertex post-process quad into an open render command encoder `enc`.
fn encode_post(enc: Obj, pso: Obj, src: Obj, u: &PostUniforms, vp: Viewport, sc: Scissor) {
    let ptr = (u as *const PostUniforms).cast::<c_void>();
    let len = size_of::<PostUniforms>();
    // SAFETY: `enc` is an open render encoder, `pso` and `src` belong to the same device, `u` is
    // 96 bytes (well under Metal's 4 KB inline-bytes limit), and `sc` lies within attachment bounds.
    unsafe {
        send::<()>(enc, c"setRenderPipelineState:", (pso,));
        send::<()>(enc, c"setViewport:", (vp,));
        send::<()>(enc, c"setScissorRect:", (sc,));
        send::<()>(enc, c"setVertexBytes:length:atIndex:", (ptr, len, 0usize));
        send::<()>(enc, c"setFragmentBytes:length:atIndex:", (ptr, len, 0usize));
        send::<()>(enc, c"setFragmentTexture:atIndex:", (src, 0usize));
        send::<()>(enc, c"drawPrimitives:vertexStart:vertexCount:", (TRIANGLE_STRIP, 0usize, 4usize));
    }
}

/// Runs one offscreen Dual-Kawase blur pass from `src` (`(tex, valid, alloc)`) into `dst`
/// (`(tex, valid)`) using `pso` and tap spacing `delta` (in source texels), ending the encoder.
fn blur_pass(commands: Obj, pso: Obj, (src_tex, src_valid, src_alloc): (Obj, [i32; 2], [i32; 2]), (dst_tex, dst_valid): (Obj, [i32; 2]), delta: f32) -> bool {
    let [svw, svh] = [src_valid[0] as f32, src_valid[1] as f32];
    let [saw, sah] = [src_alloc[0] as f32, src_alloc[1] as f32];
    let [dvw, dvh] = [dst_valid[0] as f32, dst_valid[1] as f32];
    let u = PostUniforms {
        p0: [0.0, 0.0, dvw, dvh],
        p1: [dvw, dvh, saw, sah],
        p2: [0.5 / saw, 0.5 / sah, (svw - 0.5).max(0.5) / saw, (svh - 0.5).max(0.5) / sah],
        p3: [0.0, 0.0, (svw / dvw) / saw, (svh / dvh) / sah],
        p4: [delta / saw, delta / sah, 0.0, 0.0],
        p5: [0.0; 4],
    };
    let mut enc = begin_enc(commands, dst_tex, true);
    if enc.is_null() {
        return false;
    }
    let vp = Viewport([0.0, 0.0, dst_valid[0] as f64, dst_valid[1] as f64, 0.0, 1.0]);
    let sc = Scissor([0, 0, dst_valid[0] as usize, dst_valid[1] as usize]);
    encode_post(enc, pso, src_tex, &u, vp, sc);
    end_enc(&mut enc);
    true
}

/// Mutable state threaded through `DrawList::for_each_op` during a multi-pass Metal draw.
struct PassCtx {
    device: Obj,
    commands: Obj,
    target: Obj,
    size: [usize; 2],
    area: [usize; 4],
    quads: Obj,
    active_enc: Obj,
    active_depth: Option<u8>,
    blur_offset: f32,
    blur_ready: bool,
    failed: bool,
    #[cfg(feature = "video")]
    frames: Vec<Obj>,
}

/// What draws: the quad and post-process pipelines, the cache and patch textures (`SIDE` square,
/// kept), pooled offscreen layer/blur textures and, with `video`, what draws videos' frames.
pub(crate) struct Pipeline {
    state: Obj,
    textures: [Obj; 2],
    post_down: Obj,
    post_up: Obj,
    post_blur_comp: Obj,
    post_comp: Obj,
    layers: [Option<Offscreen>; MAX_LAYERS],
    blur_a: Option<Offscreen>,
    blur_b: Option<Offscreen>,
    #[cfg(feature = "video")]
    frames: Option<Frames>,
}

/// Videos' frames drawn from their pixel buffers: CoreVideo's cache of Metal textures of them
/// (`video_apple::metal_texture_cache`), and those of each frame's commands not yet done.
#[cfg(feature = "video")]
struct Frames {
    cache: *mut c_void,
    held: Vec<Held>,
}

/// What a frame's commands read of videos' frames, held until the GPU is done with it: the
/// command buffer (+1), the CoreVideo textures (+1 each), and the frames (so their pixel buffers
/// go back to the decoder only then).
#[cfg(feature = "video")]
struct Held {
    commands: Obj,
    textures: Vec<*mut c_void>,
    _frames: Vec<std::sync::Arc<crate::video::FrameTexture>>,
}

/// `MTLCommandBufferStatusCommitted` and `…Completed`: from the first to before the second,
/// the GPU is yet to be done with a command buffer.
#[cfg(feature = "video")]
const COMMITTED: usize = 2;
#[cfg(feature = "video")]
const COMPLETED: usize = 4;

#[cfg(feature = "video")]
impl Held {
    /// The command buffer's status.
    fn status(&self) -> usize {
        // SAFETY: a live command buffer answers its status.
        unsafe { send::<usize>(self.commands, c"status", ()) }
    }
    /// Whether the GPU is done with it.
    fn done(&self) -> bool {
        self.status() >= COMPLETED
    }
}

#[cfg(feature = "video")]
impl Drop for Held {
    /// Lets go of it once the GPU is done: waits for a command buffer committed, not yet done.
    /// (One never committed is never read.)
    fn drop(&mut self) {
        // SAFETY: what this holds, released once.
        unsafe {
            if (COMMITTED..COMPLETED).contains(&self.status()) {
                send::<()>(self.commands, c"waitUntilCompleted", ());
            }
            self.textures.iter().for_each(|texture| crate::macos_sys::CFRelease(*texture));
            send::<()>(self.commands, c"release", ());
        }
    }
}

#[cfg(feature = "video")]
impl Drop for Frames {
    fn drop(&mut self) {
        self.held.clear();
        // SAFETY: the cache this made, released once, after the textures it made.
        unsafe { crate::macos_sys::CFRelease(self.cache) };
    }
}

impl std::fmt::Debug for Pipeline {
    #[inline]
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pipeline").finish_non_exhaustive()
    }
}

impl Pipeline {
    /// What `device` draws with: the shading and post-process shaders compiled (fast math off),
    /// pipelines drawing into BGRA, and the two textures. Nothing where any part can't be made
    /// (the compiler's words go to standard error).
    pub(crate) fn new(device: Obj) -> Option<Pipeline> {
        let library = Pipeline::compile(device, &source(), "drawing")?;
        let Some(post_lib) = Pipeline::compile(device, POST_MSL, "post-process") else {
            // SAFETY: `library` was retained by `compile` and is unused on failure.
            unsafe { send::<()>(library, c"release", ()) };
            return None;
        };
        // SAFETY: functions and pipelines made from the compiled libraries; temporary functions
        // and libraries are released here, while pipelines and textures are owned by `Pipeline`
        // and released in `Drop` (including if `ok` is false).
        unsafe {
            let (corners, pixels): (Obj, Obj) = (send(library, c"newFunctionWithName:", (ns_string("corners"),)), send(library, c"newFunctionWithName:", (ns_string("pixels"),)));
            let state = Pipeline::make_pso(device, corners, pixels, true);
            [corners, pixels, library].into_iter().for_each(|made| send::<()>(made, c"release", ()));
            let post_vs: Obj = send(post_lib, c"newFunctionWithName:", (ns_string("post_vs"),));
            let down_fs: Obj = send(post_lib, c"newFunctionWithName:", (ns_string("kawase_down_fs"),));
            let up_fs: Obj = send(post_lib, c"newFunctionWithName:", (ns_string("kawase_up_fs"),));
            let comp_fs: Obj = send(post_lib, c"newFunctionWithName:", (ns_string("composite_fs"),));
            let post_down = Pipeline::make_pso(device, post_vs, down_fs, false);
            let post_up = Pipeline::make_pso(device, post_vs, up_fs, false);
            let post_blur_comp = Pipeline::make_pso(device, post_vs, up_fs, true);
            let post_comp = Pipeline::make_pso(device, post_vs, comp_fs, true);
            [post_vs, down_fs, up_fs, comp_fs, post_lib].into_iter().for_each(|made| send::<()>(made, c"release", ()));
            let textures = [0, 1].map(|_| Pipeline::texture(device));
            let ok = ![state, post_down, post_up, post_blur_comp, post_comp, textures[0], textures[1]].contains(&std::ptr::null_mut());
            let made = Pipeline {
                state,
                textures,
                post_down,
                post_up,
                post_blur_comp,
                post_comp,
                layers: [const { None }; MAX_LAYERS],
                blur_a: None,
                blur_b: None,
                #[cfg(feature = "video")]
                frames: crate::video_apple::metal_texture_cache(device).map(|cache| Frames { cache, held: Vec::new() }),
            };
            ok.then_some(made)
        }
    }

    /// Compiles MSL `src` on `device` (+1), fast math off; nothing where it fails.
    fn compile(device: Obj, src: &str, what: &str) -> Option<Obj> {
        let mut error: Obj = std::ptr::null_mut();
        // SAFETY: options made and released here; the source is copied by the device.
        unsafe {
            let options = made(c"MTLCompileOptions");
            send::<()>(options, c"setFastMathEnabled:", (0 as Bool,));
            let library: Obj = send(device, c"newLibraryWithSource:options:error:", (ns_string(src), options, &mut error));
            send::<()>(options, c"release", ());
            if library.is_null() {
                let said = rust_string(send(error, c"localizedDescription", ())).unwrap_or_default();
                eprintln!("taut: Metal did not compile the {what} shaders: {said}");
            }
            (!library.is_null()).then_some(library)
        }
    }

    /// Creates a BGRA8 render pipeline state (+1) from `vertex` and `fragment` functions, with
    /// premultiplied alpha blending when `blend` is true; nil on failure.
    fn make_pso(device: Obj, vertex: Obj, fragment: Obj, blend: bool) -> Obj {
        if vertex.is_null() || fragment.is_null() {
            return std::ptr::null_mut();
        }
        // SAFETY: autoreleased descriptor configured for one BGRA8 attachment and passed to device.
        unsafe {
            let described: Obj = send(made(c"MTLRenderPipelineDescriptor"), c"autorelease", ());
            send::<()>(described, c"setVertexFunction:", (vertex,));
            send::<()>(described, c"setFragmentFunction:", (fragment,));
            let attachment: Obj = send(send::<Obj>(described, c"colorAttachments", ()), c"objectAtIndexedSubscript:", (0usize,));
            send::<()>(attachment, c"setPixelFormat:", (BGRA8,));
            if blend {
                send::<()>(attachment, c"setBlendingEnabled:", (1 as Bool,));
                [c"setSourceRGBBlendFactor:", c"setSourceAlphaBlendFactor:"].into_iter().for_each(|name| send::<()>(attachment, name, (ONE,)));
                [c"setDestinationRGBBlendFactor:", c"setDestinationAlphaBlendFactor:"].into_iter().for_each(|name| send::<()>(attachment, name, (ONE_MINUS_SOURCE_ALPHA,)));
            }
            let mut error: Obj = std::ptr::null_mut();
            send(device, c"newRenderPipelineStateWithDescriptor:error:", (described, &mut error))
        }
    }

    /// A `SIDE` square texture the shaders read (+1).
    fn texture(device: Obj) -> Obj {
        // SAFETY: a descriptor of a plain 2D texture, handed to the device.
        unsafe {
            let described: Obj = send(class(c"MTLTextureDescriptor"), c"texture2DDescriptorWithPixelFormat:width:height:mipmapped:", (BGRA8, SIDE as usize, SIDE as usize, 0 as Bool));
            send::<()>(described, c"setUsage:", (SHADER_READ,));
            send::<()>(described, c"setStorageMode:", (PRIVATE,));
            send(device, c"newTextureWithDescriptor:", (described,))
        }
    }

    /// Encodes `list` into `commands`: its texels put in, then its quads (or multi-pass layers
    /// and Kawase blurs when `list.has_passes`) drawn into `target` (a window's texture and its
    /// size) inside `area` (left, top, right, bottom), blended over what is there. Says whether it
    /// was all encoded.
    pub(crate) fn draw(&mut self, device: Obj, commands: Obj, (target, size): (Obj, [usize; 2]), list: &DrawList, area: [i32; 4]) -> bool {
        let [left, top] = [area[0].max(0) as usize, area[1].max(0) as usize];
        let [right, bottom] = [(area[2].max(0) as usize).min(size[0]), (area[3].max(0) as usize).min(size[1])];
        if !self.put_up(device, commands, list) {
            return false;
        }
        if left >= right || top >= bottom || (!list.has_passes && list.quads.is_empty()) {
            return true;
        }
        #[cfg(feature = "video")]
        let Some(frames) = self.frame_textures(commands, &list.frames) else { return false };
        if list.has_passes {
            return self.draw_passes(
                device,
                commands,
                (target, size),
                list,
                [left, top, right, bottom],
                #[cfg(feature = "video")]
                frames,
            );
        }
        // SAFETY: the quads in a buffer of their own (+1, released once encoded: the command
        // buffer keeps it); a pass loading and storing the window's texture; the viewport all of
        // it, the scissor inside it.
        unsafe {
            let quads: Obj = send(device, c"newBufferWithBytes:length:options:", (list.quads.as_ptr().cast::<c_void>(), list.quads.len() * size_of::<Quad>(), 0usize));
            let pass: Obj = send(class(c"MTLRenderPassDescriptor"), c"renderPassDescriptor", ());
            let attachment: Obj = send(send::<Obj>(pass, c"colorAttachments", ()), c"objectAtIndexedSubscript:", (0usize,));
            send::<()>(attachment, c"setTexture:", (target,));
            send::<()>(attachment, c"setLoadAction:", (LOAD,));
            send::<()>(attachment, c"setStoreAction:", (STORE,));
            let encoder: Obj = send(commands, c"renderCommandEncoderWithDescriptor:", (pass,));
            if quads.is_null() || encoder.is_null() {
                send::<()>(encoder, c"endEncoding", ());
                send::<()>(quads, c"release", ());
                return false;
            }
            send::<()>(encoder, c"setRenderPipelineState:", (self.state,));
            send::<()>(encoder, c"setViewport:", (Viewport([0.0, 0.0, size[0] as f64, size[1] as f64, 0.0, 1.0]),));
            send::<()>(encoder, c"setScissorRect:", (Scissor([left, top, right - left, bottom - top]),));
            send::<()>(encoder, c"setVertexBuffer:offset:atIndex:", (quads, 0usize, 0usize));
            send::<()>(encoder, c"setFragmentTexture:atIndex:", (self.textures[0], 0usize));
            send::<()>(encoder, c"setFragmentTexture:atIndex:", (self.textures[1], 1usize));
            // (Each frame's slot holds a texture: the patches where there is no frame.)
            #[cfg(feature = "video")]
            for nth in 0..crate::gpu_draw::MOST_FRAMES {
                send::<()>(encoder, c"setFragmentTexture:atIndex:", (frames.get(nth).copied().unwrap_or(self.textures[1]), 2 + nth));
            }
            send::<()>(encoder, c"drawPrimitives:vertexStart:vertexCount:instanceCount:", (TRIANGLE_STRIP, 0usize, 4usize, list.quads.len()));
            send::<()>(encoder, c"endEncoding", ());
            send::<()>(quads, c"release", ());
        }
        true
    }

    /// Encodes a multi-pass `DrawList` (offscreen opacity layers and/or Dual-Kawase backdrop blurs).
    fn draw_passes(&mut self, device: Obj, commands: Obj, (target, size): (Obj, [usize; 2]), list: &DrawList, area: [usize; 4], #[cfg(feature = "video")] frames: Vec<Obj>) -> bool {
        let quads = if list.quads.is_empty() {
            std::ptr::null_mut()
        } else {
            // SAFETY: shared buffer holding `list.quads` (+1, released once all ops are encoded).
            let buf: Obj = unsafe { send(device, c"newBufferWithBytes:length:options:", (list.quads.as_ptr().cast::<c_void>(), list.quads.len() * size_of::<Quad>(), 0usize)) };
            if buf.is_null() {
                return false;
            }
            buf
        };
        let mut ctx = PassCtx {
            device,
            commands,
            target,
            size,
            area,
            quads,
            active_enc: std::ptr::null_mut(),
            active_depth: None,
            blur_offset: 0.0,
            blur_ready: false,
            failed: false,
            #[cfg(feature = "video")]
            frames,
        };
        list.for_each_op(|op| self.run_op(&mut ctx, op));
        end_enc(&mut ctx.active_enc);
        // SAFETY: `quads` was created above (+1, or nil which answers nothing); command buffer retains it.
        unsafe { send::<()>(ctx.quads, c"release", ()) };
        !ctx.failed
    }

    /// Dispatches one recorded `Op` in a multi-pass draw.
    fn run_op(&mut self, ctx: &mut PassCtx, op: Op) {
        if ctx.failed {
            return;
        }
        match op {
            Op::Quads { start, end } => self.op_quads(ctx, start, end),
            Op::PushLayer { depth, .. } => self.op_push_layer(ctx, depth),
            Op::PopLayer { depth, part, opacity } => self.op_pop_layer(ctx, depth, part, opacity),
            Op::BlurBackdrop { capture, r_px } => self.op_blur_backdrop(ctx, capture, r_px),
            Op::CompositeBlur { capture, rect, radius, clip } => self.op_composite_blur(ctx, capture, rect, radius, clip),
        }
    }

    /// Current active render target texture and its attachment dimensions.
    fn active_target(&self, ctx: &PassCtx) -> Option<(Obj, [usize; 2])> {
        match ctx.active_depth {
            None => Some((ctx.target, ctx.size)),
            Some(d) => self.layers.get(d as usize).and_then(Option::as_ref).map(|off| (off.tex, [off.size[0] as usize, off.size[1] as usize])),
        }
    }

    /// Executes `Op::Quads { start, end }` on the active target.
    fn op_quads(&self, ctx: &mut PassCtx, start: u32, end: u32) {
        if end <= start || ctx.quads.is_null() {
            return;
        }
        let Some((tex, bounds)) = self.active_target(ctx) else {
            ctx.failed = true;
            return;
        };
        let (right, bottom) = (ctx.area[2].min(bounds[0]), ctx.area[3].min(bounds[1]));
        if ctx.area[0] >= right || ctx.area[1] >= bottom {
            return;
        }
        if ctx.active_enc.is_null() {
            ctx.active_enc = begin_enc(ctx.commands, tex, false);
            if ctx.active_enc.is_null() {
                ctx.failed = true;
                return;
            }
        }
        let (offset, count) = (start as usize * size_of::<Quad>(), (end - start) as usize);
        let vp = Viewport([0.0, 0.0, ctx.size[0] as f64, ctx.size[1] as f64, 0.0, 1.0]);
        let sc = Scissor([ctx.area[0], ctx.area[1], right - ctx.area[0], bottom - ctx.area[1]]);
        // SAFETY: `ctx.active_enc` is an open render encoder on `tex`, `ctx.quads` holds at least
        // `end` quads, `self.textures` are alive, and `sc` is clamped within `bounds`.
        unsafe {
            send::<()>(ctx.active_enc, c"setRenderPipelineState:", (self.state,));
            send::<()>(ctx.active_enc, c"setViewport:", (vp,));
            send::<()>(ctx.active_enc, c"setScissorRect:", (sc,));
            send::<()>(ctx.active_enc, c"setVertexBuffer:offset:atIndex:", (ctx.quads, offset, 0usize));
            send::<()>(ctx.active_enc, c"setFragmentTexture:atIndex:", (self.textures[0], 0usize));
            send::<()>(ctx.active_enc, c"setFragmentTexture:atIndex:", (self.textures[1], 1usize));
            // (Each frame's slot holds a texture: the patches where there is no frame.)
            #[cfg(feature = "video")]
            for nth in 0..crate::gpu_draw::MOST_FRAMES {
                send::<()>(ctx.active_enc, c"setFragmentTexture:atIndex:", (ctx.frames.get(nth).copied().unwrap_or(self.textures[1]), 2 + nth));
            }
            send::<()>(ctx.active_enc, c"drawPrimitives:vertexStart:vertexCount:instanceCount:", (TRIANGLE_STRIP, 0usize, 4usize, count));
        }
    }

    /// Executes `Op::PushLayer`: ends the open encoder, ensures `layers[depth]` fits the window,
    /// and opens a clearing render encoder on it.
    fn op_push_layer(&mut self, ctx: &mut PassCtx, depth: u8) {
        if depth as usize >= MAX_LAYERS {
            ctx.failed = true;
            return;
        }
        end_enc(&mut ctx.active_enc);
        let need = [ctx.size[0] as i32, ctx.size[1] as i32];
        let Some((tex, _)) = ensure_offscreen(ctx.device, &mut self.layers[depth as usize], need) else {
            ctx.failed = true;
            return;
        };
        ctx.active_enc = begin_enc(ctx.commands, tex, true);
        if ctx.active_enc.is_null() {
            ctx.failed = true;
            return;
        }
        ctx.active_depth = Some(depth);
    }

    /// Executes `Op::PopLayer`: closes the layer encoder, reopens the parent target (LOAD), and
    /// composites `layers[depth]` over `part` multiplied by `opacity`.
    fn op_pop_layer(&self, ctx: &mut PassCtx, depth: u8, part: [i32; 4], opacity: f32) {
        end_enc(&mut ctx.active_enc);
        ctx.active_depth = depth.checked_sub(1);
        let Some(src) = self.layers.get(depth as usize).and_then(Option::as_ref) else {
            ctx.failed = true;
            return;
        };
        let Some((parent_tex, parent_bounds)) = self.active_target(ctx) else {
            ctx.failed = true;
            return;
        };
        let Some(sc) = clip_scissor(part, ctx.area, parent_bounds) else { return };
        ctx.active_enc = begin_enc(ctx.commands, parent_tex, false);
        if ctx.active_enc.is_null() {
            ctx.failed = true;
            return;
        }
        let (ww, wh) = (ctx.size[0] as f32, ctx.size[1] as f32);
        let (sw, sh) = (src.size[0] as f32, src.size[1] as f32);
        let u = PostUniforms {
            p0: [part[0] as f32, part[1] as f32, part[2] as f32, part[3] as f32],
            p1: [ww, wh, sw, sh],
            p2: [0.5 / sw, 0.5 / sh, (ww - 0.5).max(0.5) / sw, (wh - 0.5).max(0.5) / sh],
            p3: [0.0, 0.0, 1.0 / sw, 1.0 / sh],
            p4: [0.0, 0.0, opacity.clamp(0.0, 1.0), 0.0],
            p5: [0.0; 4],
        };
        let vp = Viewport([0.0, 0.0, ctx.size[0] as f64, ctx.size[1] as f64, 0.0, 1.0]);
        encode_post(ctx.active_enc, self.post_comp, src.tex, &u, vp, sc);
    }

    /// Executes `Op::BlurBackdrop`: blits `capture` into `blur_a` and runs Dual-Kawase blur
    /// (2-pass for `r_px <= 12`, 4-pass for `r_px > 12`), leaving the half-res result in `blur_b`.
    fn op_blur_backdrop(&mut self, ctx: &mut PassCtx, capture: [i32; 4], r_px: u16) {
        end_enc(&mut ctx.active_enc);
        ctx.blur_ready = false;
        let [win_w, win_h] = [ctx.size[0] as i32, ctx.size[1] as i32];
        let (cl, ct, cr, cb) = (capture[0].clamp(0, win_w), capture[1].clamp(0, win_h), capture[2].clamp(0, win_w), capture[3].clamp(0, win_h));
        let (cw, ch) = (cr - cl, cb - ct);
        if cw <= 0 || ch <= 0 {
            return;
        }
        let Some((src_target, _)) = self.active_target(ctx) else {
            ctx.failed = true;
            return;
        };
        let (hw, hh) = (((cw + 1) / 2).max(1), ((ch + 1) / 2).max(1));
        let Some((tex_a, size_a)) = ensure_offscreen(ctx.device, &mut self.blur_a, [cw, ch]) else {
            ctx.failed = true;
            return;
        };
        let Some((tex_b, size_b)) = ensure_offscreen(ctx.device, &mut self.blur_b, [hw, hh]) else {
            ctx.failed = true;
            return;
        };
        // SAFETY: both textures belong to the device and share BGRA8; `[cl..cr, ct..cb]` lies
        // inside `src_target` and `[0..cw, 0..ch]` lies inside `tex_a`.
        unsafe {
            let blit: Obj = send(ctx.commands, c"blitCommandEncoder", ());
            if blit.is_null() {
                ctx.failed = true;
                return;
            }
            let (origin, extent) = (Three([cl as usize, ct as usize, 0]), Three([cw as usize, ch as usize, 1]));
            send::<()>(blit, COPY_TEX, (src_target, 0usize, 0usize, origin, extent, tex_a, 0usize, 0usize, Three([0, 0, 0])));
            send::<()>(blit, c"endEncoding", ());
        }
        let four_pass = r_px > 12;
        let offset = if four_pass { (f32::from(r_px) * 0.125).clamp(1.0, 4.0) } else { (f32::from(r_px) * 0.25).clamp(0.5, 3.0) };
        if !blur_pass(ctx.commands, self.post_down, (tex_a, [cw, ch], size_a), (tex_b, [hw, hh]), offset) {
            ctx.failed = true;
            return;
        }
        if four_pass {
            let (qw, qh) = (((hw + 1) / 2).max(1), ((hh + 1) / 2).max(1));
            let down_ok = blur_pass(ctx.commands, self.post_down, (tex_b, [hw, hh], size_b), (tex_a, [qw, qh]), offset);
            let up_ok = down_ok && blur_pass(ctx.commands, self.post_up, (tex_a, [qw, qh], size_a), (tex_b, [hw, hh]), 0.5 * offset);
            if !up_ok {
                ctx.failed = true;
                return;
            }
        }
        (ctx.blur_offset, ctx.blur_ready) = (offset, true);
    }

    /// Executes `Op::CompositeBlur`: final Dual-Kawase upsample + rounded-rectangle SDF AA
    /// composite from `blur_b` onto the active target over `rect` clipped to `clip`.
    fn op_composite_blur(&self, ctx: &mut PassCtx, capture: [i32; 4], rect: [f32; 4], radius: f32, clip: [i32; 4]) {
        if !ctx.blur_ready || rect[0] >= rect[2] || rect[1] >= rect[3] {
            return;
        }
        let Some(blur_b) = self.blur_b.as_ref() else {
            ctx.failed = true;
            return;
        };
        let [win_w, win_h] = [ctx.size[0] as i32, ctx.size[1] as i32];
        let (cl, ct, cr, cb) = (capture[0].clamp(0, win_w), capture[1].clamp(0, win_h), capture[2].clamp(0, win_w), capture[3].clamp(0, win_h));
        let (cw, ch) = (cr - cl, cb - ct);
        if cw <= 0 || ch <= 0 {
            return;
        }
        let Some((target_tex, target_bounds)) = self.active_target(ctx) else {
            ctx.failed = true;
            return;
        };
        let Some(sc) = clip_scissor(clip, ctx.area, target_bounds) else { return };
        if ctx.active_enc.is_null() {
            ctx.active_enc = begin_enc(ctx.commands, target_tex, false);
            if ctx.active_enc.is_null() {
                ctx.failed = true;
                return;
            }
        }
        let (hw, hh) = (((cw + 1) / 2).max(1), ((ch + 1) / 2).max(1));
        let (ww, wh) = (ctx.size[0] as f32, ctx.size[1] as f32);
        let (bw, bh) = (blur_b.size[0] as f32, blur_b.size[1] as f32);
        let delta = 0.5 * ctx.blur_offset;
        let u = PostUniforms {
            p0: rect,
            p1: [ww, wh, bw, bh],
            p2: [0.5 / bw, 0.5 / bh, (hw as f32 - 0.5).max(0.5) / bw, (hh as f32 - 0.5).max(0.5) / bh],
            p3: [cl as f32, ct as f32, (hw as f32 / cw as f32) / bw, (hh as f32 / ch as f32) / bh],
            p4: [delta / bw, delta / bh, radius, 1.0],
            p5: rect,
        };
        let vp = Viewport([0.0, 0.0, ctx.size[0] as f64, ctx.size[1] as f64, 0.0, 1.0]);
        encode_post(ctx.active_enc, self.post_blur_comp, blur_b.tex, &u, vp, sc);
    }

    /// Encodes each of `list`'s uploads into its texture, from one buffer of its staging.
    fn put_up(&self, device: Obj, commands: Obj, list: &DrawList) -> bool {
        if list.uploads.is_empty() {
            return true;
        }
        // SAFETY: a shared buffer of the staging (+1, released once encoded); each upload's rows
        // lie in it from where it says, as wide as it is, and inside its texture.
        unsafe {
            let staged: Obj = send(device, c"newBufferWithBytes:length:options:", (list.staging.as_ptr().cast::<c_void>(), list.staging.len() * 4, 0usize));
            if staged.is_null() {
                return false;
            }
            let blit: Obj = send(commands, c"blitCommandEncoder", ());
            for upload in &list.uploads {
                let [x, y, wide, high] = upload.at.map(|side| side as usize);
                let texture = self.textures[upload.texture as usize];
                send::<()>(blit, COPY_IN, (staged, upload.from * 4, wide * 4, wide * high * 4, Three([wide, high, 1]), texture, 0usize, 0usize, Three([x, y, 0])));
            }
            send::<()>(blit, c"endEncoding", ());
            send::<()>(staged, c"release", ());
        }
        true
    }

    /// Whether it draws videos' frames from their pixel buffers.
    #[cfg(feature = "video")]
    pub(crate) fn takes_frames(&self) -> bool {
        self.frames.is_some()
    }

    /// Lets go of the frames `commands` held: a window's commands it let go of uncommitted, which
    /// the GPU never reads.
    #[cfg(feature = "video")]
    pub(crate) fn let_go_of_frames_of(&mut self, commands: Obj) {
        if let Some(frames) = self.frames.as_mut() {
            frames.held.retain(|held| held.commands != commands);
        }
    }

    /// Metal textures of `frames` (as the shaders read them, frame n at texture 2 + n), held
    /// with `commands` until the GPU is done with them; nothing where one can't be made. What
    /// earlier commands held is let go of where they are done.
    #[cfg(feature = "video")]
    fn frame_textures(&mut self, commands: Obj, frames: &[std::sync::Arc<crate::video::FrameTexture>]) -> Option<Vec<Obj>> {
        if frames.is_empty() {
            return Some(Vec::new());
        }
        let held = self.frames.as_mut()?;
        held.held.retain(|commands| !commands.done());
        crate::video_apple::flush_metal_textures(held.cache);
        let (mut textures, mut drawn): (Vec<*mut c_void>, Vec<Obj>) = (Vec::with_capacity(frames.len()), Vec::with_capacity(frames.len()));
        for frame in frames {
            let Some((texture, seen)) = frame.metal_texture(held.cache) else {
                // SAFETY: made just now, used by nothing.
                textures.iter().for_each(|texture| unsafe { crate::macos_sys::CFRelease(*texture) });
                return None;
            };
            textures.push(texture);
            drawn.push(seen);
        }
        // SAFETY: the frame's command buffer, retained while held.
        let commands = unsafe { send(commands, c"retain", ()) };
        held.held.push(Held { commands, textures, _frames: frames.to_vec() });
        Some(drawn)
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        #[cfg(feature = "video")]
        drop(self.frames.take());
        // SAFETY: what this made, released once (nil answers nothing); `layers`, `blur_a`, and
        // `blur_b` release their own textures in `Offscreen::drop`.
        unsafe {
            [self.state, self.textures[0], self.textures[1], self.post_down, self.post_up, self.post_blur_comp, self.post_comp].into_iter().for_each(|held| send::<()>(held, c"release", ()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu_draw::tests::{Scene, compare};
    use crate::gpu_metal::tests::{gpu, read, shown};
    use crate::macos_sys::Pool;

    #[test]
    fn every_function_takes_the_textures_and_every_call_passes_them() {
        let source = source();
        assert!(source.contains(&format!("float inside_of({TAKEN}vec2 p, vec4 r, float radius) {{")));
        assert!(source.contains(&format!("vec4 shade({TAKEN}vec2 at, vec4 shape, vec4 more, vec4 source, vec4 color, float kind, thread vec4 &covers) {{")));
        assert!(source.contains(&format!("return floor(texel({PASSED}which, int(x), int(y)) * 255.0 + 0.5);")));
        assert!(source.contains(&format!("float outer = inside_of({PASSED}p, r, radius);")));
        assert!(source.contains(&format!("mixed({PASSED}bytes({PASSED}which, source.x + left")), "calls within calls");
        assert!(source.contains("vec4 top = mixed("), "a variable named like nothing called is left");
        assert!(source.contains(&format!("return shade({PASSED}in.position.xy")), "the pixel function passes what it is bound");
        assert!(!source.contains("out vec4"));
        assert_eq!(passed("x = floor(y) + max(a, b);", &["floor"]), format!("x = floor({PASSED}y) + max(a, b);"));
        assert_eq!(passed("subcell(e, pixel);", &["cell"]), "subcell(e, pixel);", "a name ending another is not it");
    }

    #[test]
    fn post_helpers_and_uniform_layout() {
        assert_eq!(size_of::<PostUniforms>(), 96);
        assert_eq!(round_tex(1), 256);
        assert_eq!(round_tex(256), 256);
        assert_eq!(round_tex(257), 512);
        assert_eq!(clip_scissor([-10, 5, 300, 120], [0, 0, 200, 100], [200, 100]), Some(Scissor([0, 5, 200, 95])));
        assert_eq!(clip_scissor([100, 0, 100, 50], [0, 0, 200, 100], [200, 100]), None);
    }

    /// `list` drawn by `gpu` into a window `size` pixels whose texture first held `under`, and
    /// read back.
    fn drawn(gpu: &mut crate::gpu_metal::Gpu, list: crate::gpu_draw::DrawList, size: [i32; 2], under: &[u32]) -> Vec<u32> {
        let (_layer, mut shows) = shown(gpu, size.map(|side| side as usize));
        let under = crate::Surface { width: size[0] as usize, height: size[1] as usize, pixels: under.to_vec() };
        gpu.put(&mut shows, &under, [0, 0, under.width, under.height]);
        assert!(gpu.draw(&mut shows, list, [0, 0, size[0], size[1]]), "Metal drew it");
        gpu.show(&mut shows, false);
        let texture = shows.texture();
        let pixels = read(gpu, &mut shows, texture);
        gpu.forget(shows);
        pixels
    }

    #[test]
    fn metal_draws_offscreen_layers_and_kawase_blur() {
        let _pool = Pool::new();
        let _one = crate::gpu_metal::tests::one();
        let Some(mut gpu) = gpu() else { return eprintln!("no Metal device here: not tested") };
        let (size, clip) = ([128, 128], [0, 0, 128, 128]);
        let black = vec![0xff00_0000u32; 128 * 128];

        // Single and nested offscreen opacity layers.
        let mut list = DrawList::default();
        list.begin(size);
        assert!(list.push_layer([16, 16, 112, 112]));
        list.rect(crate::geom::rect(16.0, 16.0, 96.0, 96.0), crate::Color::WHITE, 1.0, [16, 16, 112, 112]);
        assert!(list.push_layer([32, 32, 96, 96]));
        list.rect(crate::geom::rect(32.0, 32.0, 64.0, 64.0), crate::Color::BLACK, 1.0, [32, 32, 96, 96]);
        list.pop_layer([32, 32, 96, 96], 0.5);
        list.pop_layer([16, 16, 112, 112], 0.5);
        let pixels = drawn(&mut gpu, list, size, &black);
        assert_eq!(pixels[4 * 128 + 4], 0xff00_0000, "outside layer stays black");
        let outer = (pixels[24 * 128 + 24] >> 16) & 255;
        let inner = (pixels[64 * 128 + 64] >> 16) & 255;
        assert!((120..=136).contains(&outer), "outer layer expected ~128, got {outer}");
        assert!((58..=70).contains(&inner), "nested layer expected ~64, got {inner}");

        // 2-pass (r_px = 8) and 4-pass (r_px = 20) Dual-Kawase backdrop blur over a sharp split.
        let split: Vec<u32> = (0..128 * 128).map(|i| if i % 128 >= 64 { 0xffff_ffff } else { 0xff00_0000 }).collect();
        for r_px in [8u16, 20u16] {
            let mut list = DrawList::default();
            list.begin(size);
            list.blur_backdrop([0, 0, 128, 128], r_px);
            list.composite_blur([0, 0, 128, 128], [20.0, 20.0, 108.0, 108.0], 12.0, clip);
            let pixels = drawn(&mut gpu, list, size, &split);
            let seam = (pixels[64 * 128 + 63] >> 16) & 255;
            assert!((30..=225).contains(&seam), "r_px={r_px}: seam pixel must be blurred, got {seam}");
            assert_eq!(pixels[4 * 128 + 63], 0xff00_0000, "r_px={r_px}: outside blur left stays black");
            assert_eq!(pixels[4 * 128 + 64], 0xffff_ffff, "r_px={r_px}: outside blur right stays white");
            assert_eq!(pixels[20 * 128 + 20], 0xff00_0000, "r_px={r_px}: outside rounded corner stays untouched");
        }
    }

    #[cfg(feature = "video")]
    #[test]
    fn metal_draws_a_frame_from_its_pixel_buffer_as_its_pixels_read_back() {
        use crate::gpu_draw::tests::{FRAME_PLACES, frame_part};
        let _pool = Pool::new();
        let _one = crate::gpu_metal::tests::one();
        let Some(mut gpu) = gpu() else { return eprintln!("no Metal device here: not tested") };
        let pixels: Vec<u32> = (0..64u32 * 48).map(|at| 0xff00_0000 | at.wrapping_mul(2_654_435_761) >> 8).collect();
        let frame = crate::video_apple::tests::frame_of(64, &pixels).expect("a frame");
        let (size, under) = ([220, 170], vec![0xff20_2830; 220 * 170]);
        for r in FRAME_PLACES {
            let from_buffer = drawn(&mut gpu, frame_part(&frame, size, r, true), size, &under);
            let read_back = drawn(&mut gpu, frame_part(&frame, size, r, false), size, &under);
            let differ = from_buffer.iter().zip(&read_back).filter(|(a, b)| a != b).count();
            assert_eq!(differ, 0, "at {r:?}: {differ} pixels differ from the frame read back and drawn as a picture");
        }
    }

    #[test]
    fn metal_draws_every_kind_as_the_cpu_does() {
        let _pool = Pool::new();
        let _one = crate::gpu_metal::tests::one();
        let Some(mut gpu) = gpu() else { return eprintln!("no Metal device here: not tested") };
        assert!(gpu.drawing([0, 0, 4096, 4096]).is_some(), "the shaders compiled");
        for scale in [1.0, 1.5, 2.0] {
            let mut scene = Scene::new(scale);
            let (_under, mut shows) = shown(&mut gpu, scene.size.map(|side| side as usize));
            let under = crate::Surface { width: scene.size[0] as usize, height: scene.size[1] as usize, pixels: scene.under.clone() };
            gpu.put(&mut shows, &under, [0, 0, under.width, under.height]);
            let mut list = std::mem::take(&mut *gpu.list);
            scene.record(&mut list);
            assert!(!list.failed);
            assert!(gpu.draw(&mut shows, list, [0, 0, scene.size[0], scene.size[1]]), "Metal drew it");
            gpu.show(&mut shows, false);
            let texture = shows.texture();
            let drawn = read(&gpu, &mut shows, texture);
            compare(&scene, &drawn, &format!("Metal at {scale}"));
            // Again: the glyphs are kept, and only a part is drawn.
            let mut list = std::mem::take(&mut *gpu.list);
            scene.record(&mut list);
            assert!(list.uploads.iter().all(|upload| upload.texture == 1), "kept glyphs are not put in again");
            assert!(gpu.draw(&mut shows, list, [0, 0, scene.size[0], scene.size[1] / 2]));
            gpu.show(&mut shows, false);
            compare(&scene, &read(&gpu, &mut shows, texture), &format!("Metal at {scale}, again"));
            gpu.forget(shows);
        }
        assert!(gpu.has_drawn());
    }
}
