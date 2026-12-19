//! Windows' GPU drawing (the feature `gpu-draw`): a recorded paint (`gpu_draw::DrawList`) drawn
//! by Direct3D 11 into a window's texture, and GDI's text recorded as runs.
//!
//! - The shaders are compiled when the device is made, by `d3dcompiler_47.dll` (part of Windows
//!   10 and later): `vs_4_0` and `ps_4_0`, so any device of feature level 10 or more draws.
//! - The quads go up into a buffer read by vertex id and instance (no input layout); glyphs and
//!   runs into a kept cache texture, patches and pictures into a texture of this part's.
//! - GDI's runs (ClearType too) blend per channel: dual-source blending, the second colour
//!   being how much of each channel is covered. Everything else blends as premultiplied
//!   colour over what is there.
use crate::color::Color;
use crate::gpu_draw::{AsciiFont, DrawList, Fast, MAX_LAYERS, Op, SHADING, SIDE};
#[cfg(feature = "video")]
use crate::gpu_frames::ImportedFrames;
#[cfg(feature = "video")]
use crate::gpu_frames_windows::{give_back, opened_on_direct3d_11, take_all};
use crate::layer_d3d11::{B8G8R8A8_UNORM, Box3, Com, Pixels, TextureDescription, function, release};
use crate::text::Font;
#[cfg(feature = "video")]
use crate::video::FrameTexture;
use crate::windows::sys::{ExtTextOutW, GdiFlush, HANDLE, IntersectClipRect, RestoreDC, SaveDC, SelectObject, SetBkMode, SetTextColor, SetViewportOrgEx};
use crate::windows::{function_in, system_library};
use std::ffi::{CStr, c_char, c_void};
use std::hash::{Hash, Hasher};
use std::ptr::{null, null_mut};
#[cfg(feature = "video")]
use std::sync::Arc;

/// Win32 `ABC` glyph width structure filled by `GetCharABCWidthsW`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Abc {
    a: i32,
    b: u32,
    c: i32,
}

/// Horizontal and vertical padding (in pixels) around a rasterized ASCII glyph box for
/// ClearType subpixel fringes and vertical hinting.
const FRINGE_X: i32 = 3;
const FRINGE_Y: i32 = 2;

#[link(name = "gdi32")]
unsafe extern "system" {
    fn GetTextExtentPoint32W(dc: HANDLE, text: *const u16, length: i32, size: *mut [i32; 2]) -> i32;
    fn GetTextExtentPointI(dc: HANDLE, glyphs: *const u16, length: i32, size: *mut [i32; 2]) -> i32;
    fn GetCharABCWidthsW(dc: HANDLE, first: u32, last: u32, abc: *mut Abc) -> i32;
}

/// `D3DCompile`, as d3dcompiler.h declares it.
type Compile = unsafe extern "system" fn(*const c_void, usize, *const c_char, *const c_void, *const c_void, *const c_char, *const c_char, u32, u32, *mut Com, *mut Com) -> i32;
type Make<T> = unsafe extern "system" fn(Com, *const T, *mut Com) -> i32;
type MakeShader = unsafe extern "system" fn(Com, *const u32, usize, Com, *mut Com) -> i32;
type MakeView = unsafe extern "system" fn(Com, Com, *const [u32; 6], *mut Com) -> i32;
type Put = unsafe extern "system" fn(Com, Com, u32, *const Box3, *const c_void, u32, u32);
type CopyRegion = unsafe extern "system" fn(Com, Com, u32, u32, u32, u32, Com, u32, *const Box3);
type SetShader = unsafe extern "system" fn(Com, Com, *const Com, u32);
type Views = unsafe extern "system" fn(Com, u32, u32, *const Com);

/// `D3D11_BUFFER_DESC`: size, usage, binding, CPU access, misc, stride.
type BufferDescription = [u32; 6];
/// `D3D11_BLEND_DESC`: alpha to coverage, independent blending, then eight targets of seven
/// numbers and a byte of channels each.
type BlendDescription = [u32; 66];
/// `D3D11_RASTERIZER_DESC`: ten numbers.
type RasterizerDescription = [u32; 10];

/// `D3D11_SAMPLER_DESC` for linear clamped sampling in post-process passes.
#[repr(C)]
struct SamplerDescription {
    filter: u32,
    address_u: u32,
    address_v: u32,
    address_w: u32,
    mip_lod_bias: f32,
    max_anisotropy: u32,
    comparison_func: u32,
    border_color: [f32; 4],
    min_lod: f32,
    max_lod: f32,
}

/// Pooled offscreen `B8G8R8A8_UNORM` render target and shader resource texture.
struct Offscreen {
    tex: Com,
    rtv: Com,
    srv: Com,
    size: [i32; 2],
}

impl Drop for Offscreen {
    fn drop(&mut self) {
        // SAFETY: each COM pointer is owned solely by this `Offscreen` (or null).
        unsafe { [self.srv, self.rtv, self.tex].into_iter().for_each(|object| release(object)) };
    }
}

/// The quads' instances in HLSL, the pixel shader blending what `SHADING` gives.
const MAIN: &str = r#"
struct Between {
    float4 at : SV_Position;
    nointerpolation float4 shape : SHAPE;
    nointerpolation float4 more : MORE;
    nointerpolation float4 source : SOURCE;
    nointerpolation float4 color : COLOR;
    nointerpolation float kind : KIND;
};
Between corner(uint vertex : SV_VertexID, uint quad : SV_InstanceID) {
    Between o;
    uint at = quad * 6;
    float4 place = quads.Load(at);
    o.shape = quads.Load(at + 1);
    o.more = quads.Load(at + 2);
    o.source = quads.Load(at + 3);
    o.color = quads.Load(at + 4);
    float4 kind = quads.Load(at + 5);
    o.kind = kind.x;
    float2 p = float2((vertex & 1) != 0 ? place.z : place.x, (vertex & 2) != 0 ? place.w : place.y);
    o.at = float4(p.x / kind.z * 2.0 - 1.0, 1.0 - p.y / kind.w * 2.0, 0.0, 1.0);
    return o;
}
struct Drawn {
    float4 color : SV_Target0;
    float4 covers : SV_Target1;
};
Drawn pixel(Between i) {
    Drawn o;
    o.color = shade(i.at.xy, i.shape, i.more, i.source, i.color, i.kind, o.covers);
    return o;
}
"#;

/// HLSL's names for what `SHADING` uses, and the textures it reads.
const PRELUDE: &str = r#"
#define vec2 float2
#define vec3 float3
#define vec4 float4
#define fract frac
#define as_float asfloat
Buffer<float4> quads : register(t0);
Texture2D<float4> cache : register(t1);
Texture2D<float4> patches : register(t2);
"#;

/// How `SHADING` reads a texel: the cache's or the patches'.
#[cfg(not(feature = "video"))]
const TEXEL: &str = r#"
float4 texel(int which, int x, int y) {
    if (which == 0) {
        return cache.Load(int3(x, y, 0));
    }
    return patches.Load(int3(x, y, 0));
}
"#;

/// The same, and videos' frames (`gpu_draw::FRAME`): texture 2 + n is frame n (`t3` to `t6`),
/// opaque.
#[cfg(feature = "video")]
const TEXEL_OR_FRAME: &str = r#"
#define FRAMES
Texture2D<float4> frame0 : register(t3);
Texture2D<float4> frame1 : register(t4);
Texture2D<float4> frame2 : register(t5);
Texture2D<float4> frame3 : register(t6);
float4 texel(int which, int x, int y) {
    int3 at = int3(x, y, 0);
    if (which == 0) {
        return cache.Load(at);
    } else if (which == 1) {
        return patches.Load(at);
    } else if (which == 2) {
        return float4(frame0.Load(at).rgb, 1.0);
    } else if (which == 3) {
        return float4(frame1.Load(at).rgb, 1.0);
    } else if (which == 4) {
        return float4(frame2.Load(at).rgb, 1.0);
    }
    return float4(frame3.Load(at).rgb, 1.0);
}
"#;

/// The quads' HLSL, Direct3D 11's and 12's: with `video`, videos' frames read too.
pub(crate) fn source() -> String {
    #[cfg(not(feature = "video"))]
    return format!("{PRELUDE}{TEXEL}{SHADING}{MAIN}");
    #[cfg(feature = "video")]
    format!("{PRELUDE}{TEXEL_OR_FRAME}{SHADING}{MAIN}")
}

/// D3D11-only vertex shader for multi-pass `Op::Quads { start, end }`: adds `quad_base.x` to
/// `SV_InstanceID` because D3D11 does not add `StartInstanceLocation` to `SV_InstanceID`.
const QUAD_OFFSET_HLSL: &str = r#"
Buffer<float4> quads : register(t0);
cbuffer QuadBase : register(b0) {
    uint4 quad_base;
};
struct Between {
    float4 at : SV_Position;
    nointerpolation float4 shape : SHAPE;
    nointerpolation float4 more : MORE;
    nointerpolation float4 source : SOURCE;
    nointerpolation float4 color : COLOR;
    nointerpolation float kind : KIND;
};
Between corner_at(uint vertex : SV_VertexID, uint quad : SV_InstanceID) {
    Between o;
    uint at = (quad + quad_base.x) * 6;
    float4 place = quads.Load(at);
    o.shape = quads.Load(at + 1);
    o.more = quads.Load(at + 2);
    o.source = quads.Load(at + 3);
    o.color = quads.Load(at + 4);
    float4 kind = quads.Load(at + 5);
    o.kind = kind.x;
    float2 p = float2((vertex & 1) != 0 ? place.z : place.x, (vertex & 2) != 0 ? place.w : place.y);
    o.at = float4(p.x / kind.z * 2.0 - 1.0, 1.0 - p.y / kind.w * 2.0, 0.0, 1.0);
    return o;
}
"#;

/// Post-process shaders for pooled offscreen opacity layers and Dual Kawase backdrop blur.
const POST_HLSL: &str = r#"
Texture2D<float4> src : register(t0);
SamplerState samp : register(s0);
cbuffer Post : register(b0) {
    float4 p0;
    float4 p1;
    float4 p2;
    float4 p3;
    float4 p4;
    float4 p5;
};
struct PostV {
    float4 at : SV_Position;
};
PostV post_vs(uint v : SV_VertexID) {
    PostV o;
    float2 p = float2((v & 1) != 0 ? p0.z : p0.x, (v & 2) != 0 ? p0.w : p0.y);
    o.at = float4(p.x / p1.x * 2.0 - 1.0, 1.0 - p.y / p1.y * 2.0, 0.0, 1.0);
    return o;
}
float4 kawase_down_ps(PostV i) : SV_Target {
    float2 uv = (i.at.xy - p3.xy) * p3.zw;
    float2 d = p4.xy;
    float4 s = src.Sample(samp, clamp(uv, p2.xy, p2.zw)) * 4.0;
    s += src.Sample(samp, clamp(uv + float2(-d.x, -d.y), p2.xy, p2.zw));
    s += src.Sample(samp, clamp(uv + float2( d.x, -d.y), p2.xy, p2.zw));
    s += src.Sample(samp, clamp(uv + float2(-d.x,  d.y), p2.xy, p2.zw));
    s += src.Sample(samp, clamp(uv + float2( d.x,  d.y), p2.xy, p2.zw));
    return s / 8.0;
}
float4 kawase_up_ps(PostV i) : SV_Target {
    float2 uv = (i.at.xy - p3.xy) * p3.zw;
    float2 d = p4.xy;
    float4 s = src.Sample(samp, clamp(uv + float2(-d.x * 2.0, 0.0), p2.xy, p2.zw));
    s += src.Sample(samp, clamp(uv + float2( d.x * 2.0, 0.0), p2.xy, p2.zw));
    s += src.Sample(samp, clamp(uv + float2(0.0, -d.y * 2.0), p2.xy, p2.zw));
    s += src.Sample(samp, clamp(uv + float2(0.0,  d.y * 2.0), p2.xy, p2.zw));
    s += src.Sample(samp, clamp(uv + float2(-d.x, -d.y), p2.xy, p2.zw)) * 2.0;
    s += src.Sample(samp, clamp(uv + float2( d.x, -d.y), p2.xy, p2.zw)) * 2.0;
    s += src.Sample(samp, clamp(uv + float2(-d.x,  d.y), p2.xy, p2.zw)) * 2.0;
    s += src.Sample(samp, clamp(uv + float2( d.x,  d.y), p2.xy, p2.zw)) * 2.0;
    float4 col = s / 12.0;
    if (p4.w > 0.5) {
        float2 half_size = (p5.zw - p5.xy) * 0.5;
        float2 center = (p5.xy + p5.zw) * 0.5;
        float rad = min(p4.z, min(half_size.x, half_size.y));
        float2 q = abs(i.at.xy - center) - (half_size - rad);
        float dist = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - rad;
        float cov = clamp(0.5 - dist, 0.0, 1.0);
        return float4(col.rgb * cov, col.a * cov);
    }
    return col;
}
float4 composite_ps(PostV i) : SV_Target {
    return src.Load(int3(int(i.at.x), int(i.at.y), 0)) * p4.z;
}
"#;

/// Post-process shaders, blend/sampler states, constant buffer, and pooled offscreen targets
/// for GPU opacity layers and Dual Kawase backdrop blurs (boxed on `Pipeline` to keep `Pipeline`
/// compact in `gpu_windows::Made`).
struct PostPass {
    quad_offset_vs: Com,
    post_vs: Com,
    kawase_down_ps: Com,
    kawase_up_ps: Com,
    composite_ps: Com,
    blend_none: Com,
    blend_premul: Com,
    sampler_linear: Com,
    post_cb: Com,
    layers: [Option<Offscreen>; MAX_LAYERS],
    blur_a: Option<Offscreen>,
    blur_b: Option<Offscreen>,
}

impl Drop for PostPass {
    fn drop(&mut self) {
        let all = [self.quad_offset_vs, self.post_vs, self.kawase_down_ps, self.kawase_up_ps, self.composite_ps, self.blend_none, self.blend_premul, self.sampler_linear, self.post_cb];
        // SAFETY: each COM pointer is owned solely by this `PostPass` (or null).
        unsafe { all.into_iter().for_each(|object| release(object)) };
    }
}

/// What a device draws with: its shaders, blending and rasterizer states, the quads' buffer
/// (room for `room` quads) and its view, the cache and patch textures and their views, and boxed
/// post-process state for GPU opacity layers and Dual Kawase backdrop blurs.
pub(crate) struct Pipeline {
    shaders: [Com; 2],
    blend: Com,
    rasterizer: Com,
    quads: Com,
    quads_view: Com,
    room: usize,
    textures: [Com; 2],
    views: [Com; 2],
    post: Box<PostPass>,
    /// Videos' frames opened on this device, as they were drawn.
    #[cfg(feature = "video")]
    opened: ImportedFrames<OpenedFrame>,
}

// SAFETY: as its device: made on the device's thread, then used by the windows' alone.
unsafe impl Send for Pipeline {}

impl std::fmt::Debug for Pipeline {
    #[inline]
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pipeline").field("room", &self.room).finish_non_exhaustive()
    }
}

/// HLSL compiled for `target` (as `vs_4_0`), from function `entry`: its words; nothing where
/// d3dcompiler_47.dll is missing or the source doesn't compile.
pub(crate) fn compiled(source: &str, entry: &CStr, target: &CStr) -> Option<Vec<u32>> {
    let found = function_in(system_library("d3dcompiler_47.dll"), c"D3DCompile");
    let (mut code, mut said) = (null_mut(), null_mut());
    // SAFETY: `D3DCompile` as declared; the names end in zeros, the source is as long as said.
    // 1 << 13 is `D3DCOMPILE_IEEE_STRICTNESS`: floats as written. The blobs' GetBufferPointer
    // (3) and GetBufferSize (4); both blobs are released.
    unsafe {
        if found == 0 {
            return None;
        }
        let made = std::mem::transmute::<usize, Compile>(found)(source.as_ptr().cast(), source.len(), null(), null(), null(), entry.as_ptr(), target.as_ptr(), 1 << 13, 0, &mut code, &mut said);
        release(said);
        if made < 0 || code.is_null() {
            return None;
        }
        let (first, size) = (function::<unsafe extern "system" fn(Com) -> *const u32>(code, 3)(code), function::<unsafe extern "system" fn(Com) -> usize>(code, 4)(code));
        let words = std::slice::from_raw_parts(first, size / 4).to_vec();
        release(code);
        Some(words)
    }
}

/// A texture `SIDE` pixels square that shaders read, and its view; nulls where none is made.
fn texture(device: Com) -> [Com; 2] {
    let described = TextureDescription {
        width: SIDE as u32,
        height: SIDE as u32,
        mip_levels: 1,
        array_size: 1,
        format: B8G8R8A8_UNORM,
        sample_count: 1,
        sample_quality: 0,
        usage: 0,
        bind_flags: 0x8,
        cpu_access_flags: 0,
        misc_flags: 0,
    };
    let (mut texture, mut view) = (null_mut(), null_mut());
    type MakeTexture = unsafe extern "system" fn(Com, *const TextureDescription, *const c_void, *mut Com) -> i32;
    // SAFETY: the device's CreateTexture2D (5) and CreateShaderResourceView (7) with no
    // description: the whole texture.
    unsafe {
        if function::<MakeTexture>(device, 5)(device, &described, null(), &mut texture) >= 0 {
            function::<unsafe extern "system" fn(Com, Com, *const c_void, *mut Com) -> i32>(device, 7)(device, texture, null(), &mut view);
        }
    }
    [texture, view]
}

/// Rounds a dimension up to a multiple of 256 (minimum 256) to avoid reallocating pooled targets.
#[inline]
fn align_256(n: i32) -> i32 {
    ((n.max(1) + 255) & !255).max(256)
}

/// Ensures `slot` holds a pooled offscreen target at least `(min_w, min_h)` pixels large.
fn ensure_offscreen(device: Com, slot: &mut Option<Offscreen>, min_w: i32, min_h: i32) -> bool {
    if min_w <= 0 || min_h <= 0 {
        return false;
    }
    if let Some(existing) = slot.as_ref()
        && existing.size[0] >= min_w
        && existing.size[1] >= min_h
    {
        return true;
    }
    let (w, h) = (align_256(min_w), align_256(min_h));
    let described = TextureDescription {
        width: w as u32,
        height: h as u32,
        mip_levels: 1,
        array_size: 1,
        format: B8G8R8A8_UNORM,
        sample_count: 1,
        sample_quality: 0,
        usage: 0,
        bind_flags: 0x28,
        cpu_access_flags: 0,
        misc_flags: 0,
    };
    let (mut tex, mut rtv, mut srv) = (null_mut(), null_mut(), null_mut());
    type MakeTex = unsafe extern "system" fn(Com, *const TextureDescription, *const c_void, *mut Com) -> i32;
    type MakeViewAny = unsafe extern "system" fn(Com, Com, *const c_void, *mut Com) -> i32;
    // SAFETY: `device` is a live `ID3D11Device`; CreateTexture2D (5), CreateRenderTargetView (9),
    // and CreateShaderResourceView (7) with null descriptions cover the full 2D texture.
    unsafe {
        if function::<MakeTex>(device, 5)(device, &described, null(), &mut tex) >= 0 {
            function::<MakeViewAny>(device, 9)(device, tex, null(), &mut rtv);
            function::<MakeViewAny>(device, 7)(device, tex, null(), &mut srv);
        }
    }
    if tex.is_null() || rtv.is_null() || srv.is_null() {
        // SAFETY: release any partially created COM objects without leaking.
        unsafe { [srv, rtv, tex].into_iter().for_each(|object| release(object)) };
        return false;
    }
    *slot = Some(Offscreen { tex, rtv, srv, size: [w, h] });
    true
}

/// Unbinds the current render target and PS shader resource slot 0 to avoid D3D11 RTV/SRV hazards.
#[inline]
fn unbind_rtv_and_srv0(context: Com) {
    let empty: Com = null_mut();
    // SAFETY: `context` is a live `ID3D11DeviceContext`; OMSetRenderTargets (33) and
    // PSSetShaderResources (8) accept null views to unbind slots.
    unsafe {
        function::<unsafe extern "system" fn(Com, u32, *const Com, Com)>(context, 33)(context, 0, null(), null_mut());
        function::<Views>(context, 8)(context, 0, 1, &empty);
    }
}

/// Active pixel bounds and upsample offset for the most recent `Op::BlurBackdrop`.
#[derive(Clone, Copy)]
struct BlurState {
    hw: i32,
    hh: i32,
    offset: f32,
}

/// Mutable state threaded across `DrawList::for_each_op` during a multi-pass D3D11 draw.
struct PassState {
    device: Com,
    context: Com,
    target: Com,
    area: [i32; 4],
    size: [i32; 2],
    depth: Option<u8>,
    blur: Option<BlurState>,
    win_tex: Com,
}

impl Pipeline {
    /// What `device` (an `ID3D11Device`) draws with; nothing where any part can't be made.
    pub(crate) fn new(device: Com) -> Option<Pipeline> {
        let source = source();
        let (corner, pixel) = (compiled(&source, c"corner", c"vs_4_0")?, compiled(&source, c"pixel", c"ps_4_0")?);
        let quad_offset = compiled(QUAD_OFFSET_HLSL, c"corner_at", c"vs_4_0")?;
        let post_vs = compiled(POST_HLSL, c"post_vs", c"vs_4_0")?;
        let kawase_down = compiled(POST_HLSL, c"kawase_down_ps", c"ps_4_0")?;
        let kawase_up = compiled(POST_HLSL, c"kawase_up_ps", c"ps_4_0")?;
        let composite = compiled(POST_HLSL, c"composite_ps", c"ps_4_0")?;
        let mut made = Pipeline {
            shaders: [null_mut(); 2],
            blend: null_mut(),
            rasterizer: null_mut(),
            quads: null_mut(),
            quads_view: null_mut(),
            room: 0,
            textures: [null_mut(); 2],
            views: [null_mut(); 2],
            post: Box::new(PostPass {
                quad_offset_vs: null_mut(),
                post_vs: null_mut(),
                kawase_down_ps: null_mut(),
                kawase_up_ps: null_mut(),
                composite_ps: null_mut(),
                blend_none: null_mut(),
                blend_premul: null_mut(),
                sampler_linear: null_mut(),
                post_cb: null_mut(),
                layers: [const { None }; MAX_LAYERS],
                blur_a: None,
                blur_b: None,
            }),
            #[cfg(feature = "video")]
            opened: ImportedFrames::default(),
        };
        // Dual-source ClearType + premultiplied alpha; opaque copy; premultiplied layer composite.
        let (mut blend, mut blend_none, mut blend_premul) = ([0u32; 66], [0u32; 66], [0u32; 66]);
        blend[2..10].copy_from_slice(&[1, 2, 17, 1, 2, 19, 1, 0xf]);
        blend_none[2..10].copy_from_slice(&[0, 2, 1, 1, 2, 1, 1, 0xf]);
        blend_premul[2..10].copy_from_slice(&[1, 2, 6, 1, 2, 6, 1, 0xf]);
        // Solid (3), not culled (1), clipped to depth and to the scissor rectangle.
        let rasterizer: RasterizerDescription = [3, 1, 0, 0, 0, 0, 1, 1, 0, 0];
        let sampler = SamplerDescription {
            filter: 0x15,
            address_u: 3,
            address_v: 3,
            address_w: 3,
            mip_lod_bias: 0.0,
            max_anisotropy: 1,
            comparison_func: 1,
            border_color: [0.0; 4],
            min_lod: 0.0,
            max_lod: f32::MAX,
        };
        // 96 bytes (6 × float4), D3D11_USAGE_DYNAMIC (2), CONSTANT_BUFFER (0x4), CPU_WRITE (0x10000).
        let cb_desc: BufferDescription = [96, 2, 0x4, 0x10000, 0, 0];
        type MakeBuffer = unsafe extern "system" fn(Com, *const BufferDescription, *const c_void, *mut Com) -> i32;
        // SAFETY: `device` is a live `ID3D11Device`; CreateBuffer (3), CreateVertexShader (12),
        // CreatePixelShader (15), CreateBlendState (20), CreateRasterizerState (22),
        // CreateSamplerState (23) from complete descriptions and compiled bytecode.
        unsafe {
            function::<MakeShader>(device, 12)(device, corner.as_ptr(), corner.len() * 4, null_mut(), &mut made.shaders[0]);
            function::<MakeShader>(device, 15)(device, pixel.as_ptr(), pixel.len() * 4, null_mut(), &mut made.shaders[1]);
            function::<MakeShader>(device, 12)(device, quad_offset.as_ptr(), quad_offset.len() * 4, null_mut(), &mut made.post.quad_offset_vs);
            function::<MakeShader>(device, 12)(device, post_vs.as_ptr(), post_vs.len() * 4, null_mut(), &mut made.post.post_vs);
            function::<MakeShader>(device, 15)(device, kawase_down.as_ptr(), kawase_down.len() * 4, null_mut(), &mut made.post.kawase_down_ps);
            function::<MakeShader>(device, 15)(device, kawase_up.as_ptr(), kawase_up.len() * 4, null_mut(), &mut made.post.kawase_up_ps);
            function::<MakeShader>(device, 15)(device, composite.as_ptr(), composite.len() * 4, null_mut(), &mut made.post.composite_ps);
            function::<Make<BlendDescription>>(device, 20)(device, &blend, &mut made.blend);
            function::<Make<BlendDescription>>(device, 20)(device, &blend_none, &mut made.post.blend_none);
            function::<Make<BlendDescription>>(device, 20)(device, &blend_premul, &mut made.post.blend_premul);
            function::<Make<RasterizerDescription>>(device, 22)(device, &rasterizer, &mut made.rasterizer);
            function::<Make<SamplerDescription>>(device, 23)(device, &sampler, &mut made.post.sampler_linear);
            function::<MakeBuffer>(device, 3)(device, &cb_desc, null(), &mut made.post.post_cb);
        }
        let [cache, cache_view] = texture(device);
        let [patches, patches_view] = texture(device);
        (made.textures, made.views) = ([cache, patches], [cache_view, patches_view]);
        let all = [
            made.shaders[0],
            made.shaders[1],
            made.post.quad_offset_vs,
            made.post.post_vs,
            made.post.kawase_down_ps,
            made.post.kawase_up_ps,
            made.post.composite_ps,
            made.blend,
            made.post.blend_none,
            made.post.blend_premul,
            made.post.sampler_linear,
            made.post.post_cb,
            made.rasterizer,
            cache_view,
            patches_view,
        ];
        all.iter().all(|object| !object.is_null()).then_some(made)
    }

    /// A view to draw into `texture` (the window's) with; null where none is made.
    pub(crate) fn target(device: Com, texture: Com) -> Com {
        let mut view = null_mut();
        // SAFETY: the device's CreateRenderTargetView (9), with no description: the whole
        // texture, made to be drawn into.
        unsafe { function::<unsafe extern "system" fn(Com, Com, *const c_void, *mut Com) -> i32>(device, 9)(device, texture, null(), &mut view) };
        view
    }

    /// Makes the quads' buffer hold at least `count`, where it doesn't. Says whether it does.
    fn hold(&mut self, device: Com, count: usize) -> bool {
        if count <= self.room {
            return true;
        }
        let room = count.next_power_of_two().max(1024);
        let described: BufferDescription = [(room * size_of::<crate::gpu_draw::Quad>()) as u32, 0, 0x8, 0, 0, 0];
        // Four floats an element (`DXGI_FORMAT_R32G32B32A32_FLOAT`, 2), a buffer (1).
        let view: [u32; 6] = [2, 1, 0, (room * 6) as u32, 0, 0];
        // SAFETY: the old buffer and view are held here alone; the device's CreateBuffer (3) and
        // CreateShaderResourceView (7).
        unsafe {
            [std::mem::replace(&mut self.quads_view, null_mut()), std::mem::replace(&mut self.quads, null_mut())].into_iter().for_each(|object| release(object));
            self.room = 0;
            if function::<unsafe extern "system" fn(Com, *const BufferDescription, *const c_void, *mut Com) -> i32>(device, 3)(device, &described, null(), &mut self.quads) < 0 {
                return false;
            }
            if function::<MakeView>(device, 7)(device, self.quads, &view, &mut self.quads_view) < 0 {
                return false;
            }
        }
        self.room = room;
        true
    }

    /// Draws `list` into the texture `target` views, `size` pixels, inside `area` (left, top,
    /// right, bottom): its texels put in first. Says whether it could.
    pub(crate) fn draw(&mut self, device: Com, context: Com, target: Com, list: &DrawList, area: [i32; 4], size: [i32; 2]) -> bool {
        if list.quads.is_empty() && !list.has_passes {
            return !target.is_null();
        }
        if target.is_null() || (!list.quads.is_empty() && !self.hold(device, list.quads.len())) {
            return false;
        }
        #[cfg(feature = "video")]
        let Some((frames, mutexes)) = self.take_frames(device, &list.frames) else { return false };
        for upload in &list.uploads {
            let [left, top, width, height] = upload.at.map(|side| side as u32);
            let place = Box3 { left, top, front: 0, right: left + width, bottom: top + height, back: 1 };
            // SAFETY: the box lies in the texture (`Shelves` keeps it there); the staging holds
            // `height` rows of `width` from `from`. (The context's UpdateSubresource, 48.)
            unsafe { function::<Put>(context, 48)(context, self.textures[upload.texture as usize], 0, &place, list.staging[upload.from..].as_ptr().cast(), width * 4, 0) };
        }
        if !list.quads.is_empty() {
            let bytes = (list.quads.len() * size_of::<crate::gpu_draw::Quad>()) as u32;
            let whole = Box3 { left: 0, top: 0, front: 0, right: bytes, bottom: 1, back: 1 };
            // SAFETY: `self.quads` holds at least `list.quads.len()` quads (UpdateSubresource, 48).
            unsafe { function::<Put>(context, 48)(context, self.quads, 0, &whole, list.quads.as_ptr().cast(), 0, 0) };
        }
        #[cfg(feature = "video")]
        let ok = match list.has_passes {
            false => self.draw_single(context, target, list.quads.len() as u32, area, size, &frames),
            true => self.draw_passes(device, context, target, list, area, size, &frames),
        };
        #[cfg(not(feature = "video"))]
        let ok = match list.has_passes {
            false => self.draw_single(context, target, list.quads.len() as u32, area, size),
            true => self.draw_passes(device, context, target, list, area, size),
        };
        #[cfg(feature = "video")]
        give_back(&mutexes);
        ok
    }

    /// Single-pass fast path (`!list.has_passes`): one instanced draw directly into `target`.
    fn draw_single(&self, context: Com, target: Com, count: u32, area: [i32; 4], size: [i32; 2], #[cfg(feature = "video")] frames: &[Com]) -> bool {
        let (viewport, scissor) = ([0.0, 0.0, size[0] as f32, size[1] as f32, 0.0, 1.0], area);
        // SAFETY: `context` and all bound COM states are live; vtable indices match `d3d11.h`:
        // 17 IASetInputLayout, 24 IASetPrimitiveTopology (5 = strip), 11/60/64/23/9 shaders,
        // 25 VSSetShaderResources, 8 PSSetShaderResources, 35 OMSetBlendState, 43 RSSetState,
        // 44 RSSetViewports, 45 RSSetScissorRects, 33 OMSetRenderTargets, 21 DrawInstanced.
        unsafe {
            function::<unsafe extern "system" fn(Com, Com)>(context, 17)(context, null_mut());
            function::<unsafe extern "system" fn(Com, u32)>(context, 24)(context, 5);
            function::<SetShader>(context, 11)(context, self.shaders[0], null(), 0);
            [60, 64, 23].into_iter().for_each(|at| function::<SetShader>(context, at)(context, null_mut(), null(), 0));
            function::<SetShader>(context, 9)(context, self.shaders[1], null(), 0);
            function::<Views>(context, 25)(context, 0, 1, &self.quads_view);
            function::<Views>(context, 8)(context, 1, 2, self.views.as_ptr());
            function::<unsafe extern "system" fn(Com, Com, *const f32, u32)>(context, 35)(context, self.blend, null(), u32::MAX);
            function::<unsafe extern "system" fn(Com, Com)>(context, 43)(context, self.rasterizer);
            function::<unsafe extern "system" fn(Com, u32, *const [f32; 6])>(context, 44)(context, 1, &viewport);
            function::<unsafe extern "system" fn(Com, u32, *const [i32; 4])>(context, 45)(context, 1, &scissor);
            function::<unsafe extern "system" fn(Com, u32, *const Com, Com)>(context, 33)(context, 1, &target, null_mut());
            #[cfg(feature = "video")]
            if !frames.is_empty() {
                function::<Views>(context, 8)(context, 3, frames.len() as u32, frames.as_ptr());
            }
            function::<unsafe extern "system" fn(Com, u32, u32, u32, u32)>(context, 21)(context, 4, count, 0, 0);
            function::<unsafe extern "system" fn(Com, u32, *const Com, Com)>(context, 33)(context, 0, null(), null_mut());
            #[cfg(feature = "video")]
            if !frames.is_empty() {
                function::<Views>(context, 8)(context, 3, frames.len() as u32, [null_mut(); crate::gpu_draw::MOST_FRAMES].as_ptr());
            }
        }
        true
    }

    /// Multi-pass execution for `Op::PushLayer`, `Op::PopLayer`, `Op::BlurBackdrop`, and
    /// `Op::CompositeBlur`.
    #[allow(clippy::too_many_arguments)]
    fn draw_passes(&mut self, device: Com, context: Com, target: Com, list: &DrawList, area: [i32; 4], size: [i32; 2], #[cfg(feature = "video")] frames: &[Com]) -> bool {
        // SAFETY: `context` and `self.rasterizer` are live; 17 IASetInputLayout, 24
        // IASetPrimitiveTopology (5 = strip), 60/64/23 clear HS/DS/GS, 43 RSSetState.
        unsafe {
            function::<unsafe extern "system" fn(Com, Com)>(context, 17)(context, null_mut());
            function::<unsafe extern "system" fn(Com, u32)>(context, 24)(context, 5);
            [60, 64, 23].into_iter().for_each(|at| function::<SetShader>(context, at)(context, null_mut(), null(), 0));
            function::<unsafe extern "system" fn(Com, Com)>(context, 43)(context, self.rasterizer);
        }
        let mut state = PassState { device, context, target, area, size, depth: None, blur: None, win_tex: null_mut() };
        let mut ok = true;
        #[cfg(feature = "video")]
        list.for_each_op(|op| ok = ok && self.exec_op(&mut state, op, frames));
        #[cfg(not(feature = "video"))]
        list.for_each_op(|op| ok = ok && self.exec_op(&mut state, op));
        unbind_rtv_and_srv0(context);
        // SAFETY: `win_tex` was obtained via `GetResource` (if non-null) and is released here;
        // video frame SRVs are unbound before releasing their keyed mutexes.
        unsafe {
            release(state.win_tex);
            #[cfg(feature = "video")]
            if !frames.is_empty() {
                function::<Views>(context, 8)(context, 3, frames.len() as u32, [null_mut(); crate::gpu_draw::MOST_FRAMES].as_ptr());
            }
        }
        ok
    }

    /// Dispatches one multi-pass `Op` against `state`.
    fn exec_op(&mut self, state: &mut PassState, op: Op, #[cfg(feature = "video")] frames: &[Com]) -> bool {
        match op {
            #[cfg(feature = "video")]
            Op::Quads { start, end } => self.exec_quads(state, start, end, frames),
            #[cfg(not(feature = "video"))]
            Op::Quads { start, end } => self.exec_quads(state, start, end),
            Op::PushLayer { depth, .. } => self.exec_push_layer(state, depth),
            Op::PopLayer { depth, part, opacity } => self.exec_pop_layer(state, depth, part, opacity),
            Op::BlurBackdrop { capture, r_px } => self.exec_blur_backdrop(state, capture, r_px),
            Op::CompositeBlur { capture, rect, radius, clip } => self.exec_composite_blur(state, capture, rect, radius, clip),
        }
    }

    /// Returns the `ID3D11RenderTargetView` for `depth` (`None` = window `target`).
    #[inline]
    fn active_rtv(&self, target: Com, depth: Option<u8>) -> Com {
        match depth {
            None => target,
            Some(d) => self.post.layers[d as usize].as_ref().map_or(null_mut(), |l| l.rtv),
        }
    }

    /// Uploads 96 bytes (`6 × float4`) into `self.post.post_cb` via `D3D11_MAP_WRITE_DISCARD`.
    fn update_post_cb(&self, context: Com, data: &[[f32; 4]; 6]) -> bool {
        let mut mapped = Pixels { first: null(), row_pitch: 0, slice_pitch: 0 };
        type MapFn = unsafe extern "system" fn(Com, Com, u32, u32, u32, *mut Pixels) -> i32;
        // SAFETY: `self.post.post_cb` is a 96-byte dynamic constant buffer; Map (14) with
        // `D3D11_MAP_WRITE_DISCARD` (4) and Unmap (15).
        unsafe {
            if function::<MapFn>(context, 14)(context, self.post.post_cb, 0, 4, 0, &mut mapped) < 0 || mapped.first.is_null() {
                return false;
            }
            std::ptr::copy_nonoverlapping(data.as_ptr().cast::<u8>(), mapped.first.cast_mut().cast::<u8>(), 96);
            function::<unsafe extern "system" fn(Com, Com, u32)>(context, 15)(context, self.post.post_cb, 0);
        }
        true
    }

    /// Executes one full-quad post-process pass and unbinds its RTV and SRV slot 0 afterwards.
    #[allow(clippy::too_many_arguments)]
    fn run_post_pass(&self, context: Com, ps: Com, blend: Com, dst_rtv: Com, src_srv: Com, viewport: [f32; 6], scissor: [i32; 4], cb: &[[f32; 4]; 6]) -> bool {
        unbind_rtv_and_srv0(context);
        if dst_rtv.is_null() || src_srv.is_null() || !self.update_post_cb(context, cb) {
            return false;
        }
        // SAFETY: `context` and all bound COM objects are live; vtable indices match `d3d11.h`:
        // 11 VSSetShader, 7 VSSetConstantBuffers, 9 PSSetShader, 16 PSSetConstantBuffers,
        // 8 PSSetShaderResources, 10 PSSetSamplers, 35 OMSetBlendState, 44 RSSetViewports,
        // 45 RSSetScissorRects, 33 OMSetRenderTargets, 13 Draw.
        unsafe {
            function::<SetShader>(context, 11)(context, self.post.post_vs, null(), 0);
            function::<Views>(context, 7)(context, 0, 1, &self.post.post_cb);
            function::<SetShader>(context, 9)(context, ps, null(), 0);
            function::<Views>(context, 16)(context, 0, 1, &self.post.post_cb);
            function::<Views>(context, 8)(context, 0, 1, &src_srv);
            function::<Views>(context, 10)(context, 0, 1, &self.post.sampler_linear);
            function::<unsafe extern "system" fn(Com, Com, *const f32, u32)>(context, 35)(context, blend, null(), u32::MAX);
            function::<unsafe extern "system" fn(Com, u32, *const [f32; 6])>(context, 44)(context, 1, &viewport);
            function::<unsafe extern "system" fn(Com, u32, *const [i32; 4])>(context, 45)(context, 1, &scissor);
            function::<unsafe extern "system" fn(Com, u32, *const Com, Com)>(context, 33)(context, 1, &dst_rtv, null_mut());
            function::<unsafe extern "system" fn(Com, u32, u32)>(context, 13)(context, 4, 0);
        }
        unbind_rtv_and_srv0(context);
        true
    }

    /// Executes `Op::Quads { start, end }` into the currently active target (window or layer).
    fn exec_quads(&self, state: &PassState, start: u32, end: u32, #[cfg(feature = "video")] frames: &[Com]) -> bool {
        if end <= start {
            return true;
        }
        let dst_rtv = self.active_rtv(state.target, state.depth);
        let mut cb = [[0.0f32; 4]; 6];
        cb[0][0] = f32::from_bits(start);
        if dst_rtv.is_null() || !self.update_post_cb(state.context, &cb) {
            return false;
        }
        let (context, viewport) = (state.context, [0.0, 0.0, state.size[0] as f32, state.size[1] as f32, 0.0, 1.0]);
        unbind_rtv_and_srv0(context);
        // SAFETY: `context` and all bound COM objects are live; vtable indices match `d3d11.h`.
        unsafe {
            function::<SetShader>(context, 11)(context, self.post.quad_offset_vs, null(), 0);
            function::<Views>(context, 7)(context, 0, 1, &self.post.post_cb);
            function::<Views>(context, 25)(context, 0, 1, &self.quads_view);
            function::<SetShader>(context, 9)(context, self.shaders[1], null(), 0);
            function::<Views>(context, 8)(context, 1, 2, self.views.as_ptr());
            #[cfg(feature = "video")]
            if !frames.is_empty() {
                function::<Views>(context, 8)(context, 3, frames.len() as u32, frames.as_ptr());
            }
            function::<unsafe extern "system" fn(Com, Com, *const f32, u32)>(context, 35)(context, self.blend, null(), u32::MAX);
            function::<unsafe extern "system" fn(Com, u32, *const [f32; 6])>(context, 44)(context, 1, &viewport);
            function::<unsafe extern "system" fn(Com, u32, *const [i32; 4])>(context, 45)(context, 1, &state.area);
            function::<unsafe extern "system" fn(Com, u32, *const Com, Com)>(context, 33)(context, 1, &dst_rtv, null_mut());
            function::<unsafe extern "system" fn(Com, u32, u32, u32, u32)>(context, 21)(context, 4, end - start, 0, 0);
            function::<unsafe extern "system" fn(Com, u32, *const Com, Com)>(context, 33)(context, 0, null(), null_mut());
        }
        true
    }

    /// Executes `Op::PushLayer`: ensures pooled layer `depth` and clears it to transparent black.
    fn exec_push_layer(&mut self, state: &mut PassState, depth: u8) -> bool {
        let idx = depth as usize;
        if idx >= MAX_LAYERS || !ensure_offscreen(state.device, &mut self.post.layers[idx], state.size[0], state.size[1]) {
            return false;
        }
        let Some(layer) = self.post.layers[idx].as_ref() else { return false };
        unbind_rtv_and_srv0(state.context);
        let clear = [0.0f32; 4];
        // SAFETY: `layer.rtv` is a live `ID3D11RenderTargetView`; ClearRenderTargetView is slot 50.
        unsafe { function::<unsafe extern "system" fn(Com, Com, *const [f32; 4])>(state.context, 50)(state.context, layer.rtv, &clear) };
        state.depth = Some(depth);
        true
    }

    /// Executes `Op::PopLayer`: composites `layers[depth]` over `part` onto its parent target.
    fn exec_pop_layer(&self, state: &mut PassState, depth: u8, part: [i32; 4], opacity: f32) -> bool {
        let parent_depth = depth.checked_sub(1);
        state.depth = parent_depth;
        let dst = [part[0].max(state.area[0]), part[1].max(state.area[1]), part[2].min(state.area[2]), part[3].min(state.area[3])];
        if dst[0] >= dst[2] || dst[1] >= dst[3] {
            return true;
        }
        let Some(layer) = self.post.layers.get(depth as usize).and_then(Option::as_ref) else { return false };
        let dst_rtv = self.active_rtv(state.target, parent_depth);
        let viewport = [0.0, 0.0, state.size[0] as f32, state.size[1] as f32, 0.0, 1.0];
        let cb = [dst.map(|s| s as f32), [state.size[0] as f32, state.size[1] as f32, layer.size[0] as f32, layer.size[1] as f32], [0.0; 4], [0.0; 4], [0.0, 0.0, opacity, 0.0], [0.0; 4]];
        self.run_post_pass(state.context, self.post.composite_ps, self.post.blend_premul, dst_rtv, layer.srv, viewport, dst, &cb)
    }

    /// Builds constant buffer data for one Dual Kawase downsample or intermediate upsample pass.
    #[inline]
    fn kawase_cb(src_dim: [i32; 2], src_alloc: [i32; 2], dst_dim: [i32; 2], offset: f32) -> [[f32; 4]; 6] {
        let ([sw, sh], [aw, ah], [dw, dh]) = (src_dim.map(|s| s as f32), src_alloc.map(|s| s as f32), dst_dim.map(|s| s as f32));
        [[0.0, 0.0, dw, dh], [dw, dh, aw, ah], [0.5 / aw, 0.5 / ah, (sw - 0.5) / aw, (sh - 0.5) / ah], [0.0, 0.0, sw / (dw * aw), sh / (dh * ah)], [offset / aw, offset / ah, 0.0, 0.0], [0.0; 4]]
    }

    /// Executes `Op::BlurBackdrop`: copies `capture` from `target`'s resource into `blur_a` and
    /// runs 2-pass (`r_px <= 12`) or 4-pass (`r_px > 12`) Dual Kawase into `blur_b`.
    fn exec_blur_backdrop(&mut self, state: &mut PassState, capture: [i32; 4], r_px: u16) -> bool {
        let (cw, ch) = (capture[2] - capture[0], capture[3] - capture[1]);
        if cw <= 0 || ch <= 0 {
            state.blur = None;
            return true;
        }
        let (hw, hh) = (((cw + 1) / 2).max(1), ((ch + 1) / 2).max(1));
        if !ensure_offscreen(state.device, &mut self.post.blur_a, cw, ch) || !ensure_offscreen(state.device, &mut self.post.blur_b, hw, hh) {
            return false;
        }
        if state.win_tex.is_null() {
            // SAFETY: `target` is a live `ID3D11RenderTargetView` (`ID3D11View::GetResource` = 7).
            unsafe { function::<unsafe extern "system" fn(Com, *mut Com)>(state.target, 7)(state.target, &mut state.win_tex) };
        }
        if state.win_tex.is_null() {
            return false;
        }
        let (Some(blur_a), Some(blur_b)) = (self.post.blur_a.as_ref(), self.post.blur_b.as_ref()) else { return false };
        unbind_rtv_and_srv0(state.context);
        let src_box = Box3 { left: capture[0] as u32, top: capture[1] as u32, front: 0, right: capture[2] as u32, bottom: capture[3] as u32, back: 1 };
        // SAFETY: CopySubresourceRegion (46); `capture` lies in `win_tex` and `blur_a >= (cw, ch)`.
        unsafe { function::<CopyRegion>(state.context, 46)(state.context, blur_a.tex, 0, 0, 0, 0, state.win_tex, 0, &src_box) };
        let vp_half = [0.0, 0.0, hw as f32, hh as f32, 0.0, 1.0];
        let sc_half = [0, 0, hw, hh];
        if r_px <= 12 {
            let offset = (r_px as f32 * 0.25).clamp(0.5, 3.0);
            let cb = Self::kawase_cb([cw, ch], blur_a.size, [hw, hh], offset);
            state.blur = Some(BlurState { hw, hh, offset });
            return self.run_post_pass(state.context, self.post.kawase_down_ps, self.post.blend_none, blur_b.rtv, blur_a.srv, vp_half, sc_half, &cb);
        }
        let (qw, qh) = (((hw + 1) / 2).max(1), ((hh + 1) / 2).max(1));
        let offset = (r_px as f32 * 0.125).clamp(1.0, 4.0);
        let cb1 = Self::kawase_cb([cw, ch], blur_a.size, [hw, hh], offset);
        let cb2 = Self::kawase_cb([hw, hh], blur_b.size, [qw, qh], offset);
        let cb3 = Self::kawase_cb([qw, qh], blur_a.size, [hw, hh], offset);
        let (vp_q, sc_q) = ([0.0, 0.0, qw as f32, qh as f32, 0.0, 1.0], [0, 0, qw, qh]);
        state.blur = Some(BlurState { hw, hh, offset });
        self.run_post_pass(state.context, self.post.kawase_down_ps, self.post.blend_none, blur_b.rtv, blur_a.srv, vp_half, sc_half, &cb1)
            && self.run_post_pass(state.context, self.post.kawase_down_ps, self.post.blend_none, blur_a.rtv, blur_b.srv, vp_q, sc_q, &cb2)
            && self.run_post_pass(state.context, self.post.kawase_up_ps, self.post.blend_none, blur_b.rtv, blur_a.srv, vp_half, sc_half, &cb3)
    }

    /// Executes `Op::CompositeBlur`: final Dual Kawase upsample + rounded-rect SDF AA composite.
    fn exec_composite_blur(&self, state: &PassState, capture: [i32; 4], rect: [f32; 4], radius: f32, clip: [i32; 4]) -> bool {
        let (Some(blur), Some(blur_b)) = (state.blur, self.post.blur_b.as_ref()) else { return true };
        let (cw, ch) = (capture[2] - capture[0], capture[3] - capture[1]);
        let dst = [
            clip[0].max(state.area[0]).max(rect[0].floor() as i32),
            clip[1].max(state.area[1]).max(rect[1].floor() as i32),
            clip[2].min(state.area[2]).min(rect[2].ceil() as i32),
            clip[3].min(state.area[3]).min(rect[3].ceil() as i32),
        ];
        if cw <= 0 || ch <= 0 || dst[0] >= dst[2] || dst[1] >= dst[3] {
            return true;
        }
        let dst_rtv = self.active_rtv(state.target, state.depth);
        let ([bw, bh], hw, hh) = (blur_b.size.map(|s| s as f32), blur.hw as f32, blur.hh as f32);
        let viewport = [0.0, 0.0, state.size[0] as f32, state.size[1] as f32, 0.0, 1.0];
        let cb = [
            dst.map(|s| s as f32),
            [state.size[0] as f32, state.size[1] as f32, bw, bh],
            [0.5 / bw, 0.5 / bh, (hw - 0.5) / bw, (hh - 0.5) / bh],
            [capture[0] as f32, capture[1] as f32, hw / (cw as f32 * bw), hh / (ch as f32 * bh)],
            [blur.offset / bw, blur.offset / bh, radius, 1.0],
            rect,
        ];
        self.run_post_pass(state.context, self.post.kawase_up_ps, self.post.blend_premul, dst_rtv, blur_b.srv, viewport, dst, &cb)
    }

    /// The views of `frames` on this device (opened as `gpu_frames` says), and their keyed
    /// mutexes, taken: none where one can't be opened or taken.
    #[cfg(feature = "video")]
    fn take_frames(&mut self, device: Com, frames: &[Arc<FrameTexture>]) -> Option<(Vec<Com>, Vec<Com>)> {
        if !self.opened.ready(frames, |frame| OpenedFrame::new(device, frame), drop) {
            return None;
        }
        let (views, mutexes): (Vec<Com>, Vec<Com>) = self.opened.drawn().map(|opened| (opened.view, opened.mutex)).unzip();
        take_all(&mutexes).then_some((views, mutexes))
    }

    /// Whether a video's frame could not be opened on this device.
    #[cfg(feature = "video")]
    pub(crate) fn refuses_frames(&self) -> bool {
        self.opened.refused()
    }
}

/// A video's frame opened on a device: its texture there, the texture's view and its keyed
/// mutex.
#[cfg(feature = "video")]
struct OpenedFrame {
    texture: Com,
    view: Com,
    mutex: Com,
}

#[cfg(feature = "video")]
impl OpenedFrame {
    /// `frame` opened on `device` (and the device's CreateShaderResourceView, 7); nothing where
    /// it can't be.
    fn new(device: Com, frame: &FrameTexture) -> Option<OpenedFrame> {
        let [texture, mutex] = opened_on_direct3d_11(device, frame)?;
        let mut opened = OpenedFrame { texture, view: null_mut(), mutex };
        // SAFETY: the texture is alive; its view is held by what is given (all is released
        // where there is none).
        unsafe { function::<unsafe extern "system" fn(Com, Com, *const c_void, *mut Com) -> i32>(device, 7)(device, texture, null(), &mut opened.view) };
        (!opened.view.is_null()).then_some(opened)
    }
}

#[cfg(feature = "video")]
impl Drop for OpenedFrame {
    fn drop(&mut self) {
        // SAFETY: each is held once by this, or null.
        unsafe { [self.mutex, self.view, self.texture].into_iter().for_each(|object| release(object)) };
    }
}

impl Drop for Pipeline {
    #[inline]
    fn drop(&mut self) {
        let [vertex, pixel] = self.shaders;
        let all = [vertex, pixel, self.blend, self.rasterizer, self.quads_view, self.quads, self.views[0], self.views[1], self.textures[0], self.textures[1]];
        // SAFETY: each is held once, by this pipeline.
        unsafe { all.into_iter().for_each(|object| release(object)) };
    }
}

/// The strip GDI draws a window's text into: its DC, and its pixels, `width` a row, `rows`
/// rows.
pub(crate) struct Strip {
    pub(crate) dc: HANDLE,
    pub(crate) pixels: *mut u32,
    pub(crate) width: i32,
    pub(crate) rows: i32,
}

/// A line of text in GDI's `handle` (`font` at `px` pixels), as UTF-16 units or (`true`)
/// glyphs, its top left at `at` in window pixels, recorded as a run, drawn by GDI into the strip once and kept. Printable ASCII runs use a per-glyph ClearType atlas fast path when dual-source
/// blending is available (`!list.no_runs`), avoiding whole-line GDI thrashing. On a solid colour
/// (`DrawList::run_on`) non-ASCII/shaped runs are drawn on that colour: the pixels GDI gives the
/// CPU. On anything else (`DrawList::run`), black on white for dark ink, white on black for light,
/// each channel's distance from the background being how much it covers.
#[allow(clippy::too_many_arguments)] // (What GDI's own drawing takes, and the list.)
pub(crate) fn run(list: &mut DrawList, strip: &Strip, handle: HANDLE, font: Font, px: i32, (units, glyphs): (&[u16], bool), at: [i32; 2], ink: Color, clip: [i32; 4]) {
    if !glyphs && !units.is_empty() && !list.no_runs && units.iter().all(|&u| (0x20..=0x7e).contains(&u)) && run_ascii(list, strip, handle, font, px, units, at, ink, clip) {
        return;
    }
    let mut size = [0i32; 2];
    // SAFETY: the strip's DC is alive; the font is a live GDI font; the text is as long as said.
    unsafe {
        SelectObject(strip.dc, handle);
        match glyphs {
            true => GetTextExtentPointI(strip.dc, units.as_ptr(), units.len() as i32, &mut size),
            false => GetTextExtentPoint32W(strip.dc, units.as_ptr(), units.len() as i32, &mut size),
        };
    }
    // Room for what overhangs the advance: italics, ClearType's fringes.
    let pad = [size[1] / 4 + 2, 2];
    let (corner, whole) = ([at[0] - pad[0], at[1] - pad[1]], [size[0] + 2 * pad[0], size[1] + 2 * pad[1]]);
    let shown = [corner[0].max(clip[0]), corner[1].max(clip[1]), (corner[0] + whole[0]).min(clip[2]), (corner[1] + whole[1]).min(clip[3])];
    if shown[0] >= shown[2] || shown[1] >= shown[3] || units.is_empty() {
        return;
    }
    if strip.pixels.is_null() || strip.width <= 0 || strip.rows <= 0 {
        return list.failed = true;
    }
    // GDI's colour: red in the low byte; and GDI ignores alpha.
    let ink = Color(ink.0 | 0xff00_0000);
    let text = (ink.0 >> 16 & 0xff) | (ink.0 & 0xff00) | (ink.0 & 0xff) << 16;
    // On the colour under the middle of its letters, where all it draws lies on that.
    let middle = [at[0] + size[0] / 2, at[1] + size[1] / 2];
    if let Some(under) = list.solid_under([middle[0], middle[1], middle[0] + 1, middle[1] + 1]) {
        let mut hash = Fast(0x6f6e_7275);
        (font.face, px, units, glyphs, under.0, text).hash(&mut hash);
        let how = [under.0, text, 0, 0];
        if list.run_on(hash.finish(), corner, whole, under, clip, |texels| drawn(strip, handle, (units, glyphs), pad, whole, how, texels)) {
            return;
        }
    }
    // Else as coverage. The background, the text's colour, what each pixel is xor-ed with.
    let dark = (ink.0 >> 16 & 255) * 299 + (ink.0 >> 8 & 255) * 587 + (ink.0 & 255) * 114 < 128_000;
    let how = if dark { [0x00ff_ffff, 0, 0x00ff_ffff, 0] } else { [0, 0x00ff_ffff, 0, 0] };
    let mut hash = Fast(0x7275_6e73);
    (font.face, px, units, glyphs, dark).hash(&mut hash);
    list.run(hash.finish(), corner, whole, ink, clip, |texels| drawn(strip, handle, (units, glyphs), pad, whole, how, texels));
}

/// Queries GDI cell height and `ABC` widths for printable ASCII (`0x20..=0x7e`) of `handle`.
/// Returns `None` for non-TrueType fonts or fonts taller than the cache texture.
fn load_ascii_font(dc: HANDLE, handle: HANDLE, font: Font, px: i32) -> Option<AsciiFont> {
    let (mut size, mut abcs, space) = ([0i32; 2], [Abc::default(); 95], [0x20u16]);
    // SAFETY: `dc` and `handle` are live GDI objects; `abcs` holds all 95 entries (`0x20..=0x7e`).
    let ok = unsafe {
        SelectObject(dc, handle);
        GetTextExtentPoint32W(dc, space.as_ptr(), 1, &mut size) != 0 && GetCharABCWidthsW(dc, 0x20, 0x7e, abcs.as_mut_ptr()) != 0
    };
    if !ok || size[1] <= 0 || size[1] + 2 * FRINGE_Y > SIDE {
        return None;
    }
    let (mut glyphs, mut max_left, mut max_right) = ([[0i32; 3]; 95], FRINGE_X, FRINGE_X);
    for (slot, abc) in glyphs.iter_mut().zip(abcs) {
        let (a, b, adv) = (abc.a, abc.b as i32, abc.a + abc.b as i32 + abc.c);
        *slot = [a, b, adv];
        max_left = max_left.max(FRINGE_X - a);
        max_right = max_right.max(a + b + FRINGE_X - adv);
    }
    Some(AsciiFont { key: (handle, font.face, px), height: size[1], max_left, max_right, glyphs })
}

/// Per-glyph ClearType GPU atlas fast path for printable ASCII (`0x20..=0x7e`). Each unique glyph
/// is rasterized by GDI once into the persistent cache texture and blended per channel via `RUN`;
/// spaces advance the pen without emitting a quad. Returns `false` if the font has no TrueType ABC
/// widths so the caller falls back to the whole-run path.
#[allow(clippy::too_many_arguments)]
fn run_ascii(list: &mut DrawList, strip: &Strip, handle: HANDLE, font: Font, px: i32, units: &[u16], at: [i32; 2], ink: Color, clip: [i32; 4]) -> bool {
    let Some(font_idx) = list.ascii_font((handle, font.face, px), || load_ascii_font(strip.dc, handle, font, px)) else {
        return false;
    };
    let (height, max_left, max_right, line_w) = {
        let metrics = list.ascii_metrics(font_idx);
        let line_w = units.iter().map(|&u| metrics.glyphs[(u - 0x20) as usize][2]).sum::<i32>();
        (metrics.height, metrics.max_left, metrics.max_right, line_w)
    };
    if at[1] - FRINGE_Y >= clip[3] || at[1] + height + FRINGE_Y <= clip[1] || at[0] - max_left >= clip[2] || at[0] + line_w + max_right <= clip[0] {
        return true;
    }
    if strip.pixels.is_null() || strip.width <= 0 || strip.rows <= 0 {
        list.failed = true;
        return true;
    }
    let ink = Color(ink.0 | 0xff00_0000);
    let line_shown = [at[0].max(clip[0]), at[1].max(clip[1]), (at[0] + line_w).min(clip[2]), (at[1] + height).min(clip[3])];
    let mid_y = (at[1] + height / 2).clamp(clip[1], clip[3]);
    let probe = [line_shown[0], mid_y, line_shown[2], (mid_y + 1).min(clip[3])];
    let solid = (probe[0] < probe[2] && probe[1] < probe[3]).then(|| list.solid_under(probe)).flatten();
    let under = list.solid_glyph_under(font.face, px, ink, solid);
    let (base, bg, fg) = glyph_style(font, px, ink, under);
    let (mut i, mut pen, mut drew) = (0, at[0], false);
    while i < units.len() {
        let [_, b, adv] = list.ascii_metrics(font_idx).glyphs[(units[i] - 0x20) as usize];
        if units[i] == 0x20 || b <= 0 {
            (i, pen) = (i + 1, pen + adv);
            continue;
        }
        let pen_start = pen;
        let (end, next_pen, left, right) = ascii_cluster(list.ascii_metrics(font_idx), units, i, pen);
        let (x, w, cluster) = (left - FRINGE_X, right - left + 2 * FRINGE_X, &units[i..end]);
        (i, pen) = (end, next_pen);
        if x + w <= clip[0] || x >= clip[2] {
            continue;
        }
        let (pad, size) = ([pen_start - x, FRINGE_Y], [w, height + 2 * FRINGE_Y]);
        list.glyph_run(cluster_key(base, cluster), [x, at[1] - FRINGE_Y], size, ink, clip, |texels| drawn_glyph(strip, handle, cluster, pad, size, bg, fg, texels));
        drew = true;
        if list.failed {
            return true;
        }
    }
    if drew {
        list.cover_box(line_shown);
    }
    true
}

/// Extends an ASCII glyph cluster starting at `units[start]` (at `pen`) across any following
/// non-space glyphs whose black box overlaps (`next_left < right`) or touches with an overhanging
/// glyph (`next_left == right` with any negative ABC sidebearing on either glyph), so ClearType
/// subpixel filtering on overhanging pairs (e.g. `"fl"`, `"AR"`, `"xt"`, italics) matches GDI
/// `TextOutW` without creating clusters in non-overhanging monospace fonts.
#[inline]
fn ascii_cluster(metrics: &AsciiFont, units: &[u16], start: usize, mut pen: i32) -> (usize, i32, i32, i32) {
    let [a, b, adv] = metrics.glyphs[(units[start] - 0x20) as usize];
    let (mut left, mut right, mut prev_a, mut prev_c, mut end) = (pen + a, pen + a + b, a, adv - a - b, start + 1);
    pen += adv;
    while end < units.len() && units[end] != 0x20 {
        let [na, nb, nadv] = metrics.glyphs[(units[end] - 0x20) as usize];
        let (nl, nr, nc) = (pen + na, pen + na + nb, nadv - na - nb);
        if nb <= 0 || nl > right || (nl == right && prev_c >= 0 && na >= 0 && prev_a >= 0 && nc >= 0) || nr.max(right) - nl.min(left) + 2 * FRINGE_X > SIDE {
            break;
        }
        (left, right, prev_a, prev_c, pen, end) = (left.min(nl), right.max(nr), na, nc, pen + nadv, end + 1);
    }
    (end, pen, left, right)
}

/// Cache key for a single ASCII glyph or an overlapping glyph cluster, extending `base`.
#[inline]
fn cluster_key(mut hash: Fast, cluster: &[u16]) -> u64 {
    if cluster.len() == 1 {
        hash.write_u64(cluster[0] as u64);
        return hash.finish();
    }
    hash.write_u64(0x8000_0000 | cluster.len() as u64);
    cluster.iter().for_each(|&u| hash.write_u64(u as u64));
    hash.finish()
}

/// Base hash and GDI `(bg, fg)` rasterization colours for one ASCII glyph line: exact ClearType
/// contrast on solid `under`, or black-on-white / white-on-black coverage otherwise.
#[inline]
fn glyph_style(font: Font, px: i32, ink: Color, under: Option<Color>) -> (Fast, Color, Color) {
    if let Some(under) = under {
        let text = (ink.0 >> 16 & 0xff) | (ink.0 & 0xff00) | (ink.0 & 0xff) << 16;
        let mut base = Fast(0x676c_6f6e);
        (font.face, px, under.0, text).hash(&mut base);
        return (base, under, ink);
    }
    let dark = (ink.0 >> 16 & 255) * 299 + (ink.0 >> 8 & 255) * 587 + (ink.0 & 255) * 114 < 128_000;
    let mut base = Fast(0x676c_7970);
    (font.face, px, dark).hash(&mut base);
    let (bg, fg) = if dark { (Color(0xffff_ffff), Color(0xff00_0000)) } else { (Color(0xff00_0000), Color(0xffff_ffff)) };
    (base, bg, fg)
}

/// Per-channel effective coverage (`0..=255`) so dual-source blending `fg` over `bg` reproduces
/// GDI's ClearType gamma-corrected `out`.
#[inline]
fn channel_cover(out: u32, bg: u32, fg: u32) -> u32 {
    if fg == bg || out == bg {
        return 0;
    }
    let (num, den) = if fg > bg { (out as i32 - bg as i32, (fg - bg) as i32) } else { (bg as i32 - out as i32, (bg - fg) as i32) };
    if num <= 0 {
        return 0;
    }
    ((num * 255 + den / 2) / den).min(255) as u32
}

/// Rasterizes one ASCII glyph or overlapping glyph cluster by GDI in `fg` on `bg` and extracts its
/// per-channel effective ClearType coverage into `texels`.
#[allow(clippy::too_many_arguments)]
fn drawn_glyph(strip: &Strip, handle: HANDLE, cluster: &[u16], pad: [i32; 2], whole: [i32; 2], bg: Color, fg: Color, texels: &mut [u32]) {
    let text = (fg.0 >> 16 & 0xff) | (fg.0 & 0xff00) | (fg.0 & 0xff) << 16;
    let (bg_rgb, bg_r, bg_g, bg_b) = (bg.0 & 0x00ff_ffff, bg.0 >> 16 & 255, bg.0 >> 8 & 255, bg.0 & 255);
    let (fg_r, fg_g, fg_b) = (fg.0 >> 16 & 255, fg.0 >> 8 & 255, fg.0 & 255);
    drawn_with(strip, handle, (cluster, false), pad, whole, bg.0, text, texels, |pixel| {
        if pixel & 0x00ff_ffff == bg_rgb {
            return 0;
        }
        let r = channel_cover(pixel >> 16 & 255, bg_r, fg_r);
        let g = channel_cover(pixel >> 8 & 255, bg_g, fg_g);
        let b = channel_cover(pixel & 255, bg_b, fg_b);
        r << 16 | g << 8 | b
    });
}

/// Has GDI draw `units` (glyphs, where so marked) in `handle`, `pad` in from the top left, on a
/// background `whole` big; and reads the pixels back into `texels`. `how` is the background,
/// the text's colour, and what each pixel is xor-ed and or-ed with. A run larger than the strip
/// is drawn a strip-sized tile at a time.
fn drawn(strip: &Strip, handle: HANDLE, (units, glyphs): (&[u16], bool), pad: [i32; 2], whole: [i32; 2], how: [u32; 4], texels: &mut [u32]) {
    let [background, text, flip, set] = how;
    drawn_with(strip, handle, (units, glyphs), pad, whole, background, text, texels, |pixel| ((pixel ^ flip) & 0x00ff_ffff) | set);
}

/// Shared tiled GDI rasterizer into `strip`, converting each pixel with `convert` into `texels`.
#[allow(clippy::too_many_arguments)]
fn drawn_with(strip: &Strip, handle: HANDLE, (units, glyphs): (&[u16], bool), pad: [i32; 2], whole: [i32; 2], background: u32, text: u32, texels: &mut [u32], convert: impl Fn(u32) -> u32) {
    let [wide, high] = whole.map(|side| side as usize);
    let [tile_wide, tile_high] = [strip.width as usize, strip.rows as usize];
    // SAFETY: the strip holds `rows` rows of `width` pixels; nothing else uses them now.
    let pixels = unsafe { std::slice::from_raw_parts_mut(strip.pixels, tile_wide * tile_high) };
    let across = wide.div_ceil(tile_wide);
    for tile in 0..across * high.div_ceil(tile_high) {
        let (left, top) = (tile % across * tile_wide, tile / across * tile_high);
        let (w, h) = (tile_wide.min(wide - left), tile_high.min(high - top));
        pixels.chunks_exact_mut(tile_wide).take(h).for_each(|row| row[..w].fill(background));
        // SAFETY: the strip's DC draws into those pixels; its state is restored after; the
        // text is as long as said.
        unsafe {
            let saved = SaveDC(strip.dc);
            SetViewportOrgEx(strip.dc, 0, 0, null_mut());
            IntersectClipRect(strip.dc, 0, 0, w as i32, h as i32);
            SelectObject(strip.dc, handle);
            SetBkMode(strip.dc, 1);
            SetTextColor(strip.dc, text);
            let options = if glyphs { 0x10 } else { 0 };
            ExtTextOutW(strip.dc, pad[0] - left as i32, pad[1] - top as i32, options, null(), units.as_ptr(), units.len() as u32, null());
            RestoreDC(strip.dc, saved);
            GdiFlush();
        }
        let rows = pixels.chunks_exact(tile_wide).zip(texels[top * wide..].chunks_exact_mut(wide)).take(h);
        rows.for_each(|(row, texels)| texels[left..left + w].iter_mut().zip(row).for_each(|(texel, pixel)| *texel = convert(*pixel)));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::gpu_draw::tests::{Scene, compare};

    /// `D3D11CreateDevice`, as d3d11.h declares it.
    type MakeDevice = unsafe extern "system" fn(Com, u32, isize, u32, *const u32, u32, u32, *mut Com, *mut u32, *mut Com) -> i32;

    /// A WARP device and its context: Direct3D 11 on the CPU, the same everywhere.
    fn warp() -> (Com, Com) {
        let (mut device, mut context, mut level) = (null_mut(), null_mut(), 0);
        let found = function_in(system_library("d3d11.dll"), c"D3D11CreateDevice");
        // SAFETY: as d3d11.h declares it; WARP (5), single-threaded with BGRA (0x21).
        let made = unsafe { std::mem::transmute::<usize, MakeDevice>(found)(null_mut(), 5, 0, 0x21, null(), 0, 7, &mut device, &mut level, &mut context) };
        assert!(made >= 0, "WARP: {made:#x}");
        (device, context)
    }

    /// Draws `list` on `device` into a new texture `size` pixels, first filled with `under`,
    /// and reads it back, row after row.
    fn drawn(device: Com, context: Com, pipeline: &mut Pipeline, list: &DrawList, size: [i32; 2], under: &[u32]) -> Vec<u32> {
        let [width, height] = size.map(|side| side as u32);
        let described = |usage, bind_flags, cpu_access_flags| TextureDescription {
            width,
            height,
            mip_levels: 1,
            array_size: 1,
            format: B8G8R8A8_UNORM,
            sample_count: 1,
            sample_quality: 0,
            usage,
            bind_flags,
            cpu_access_flags,
            misc_flags: 0,
        };
        let (mut texture, mut staging, mut mapped) = (null_mut(), null_mut(), crate::layer_d3d11::Pixels { first: null(), row_pitch: 0, slice_pitch: 0 });
        type MakeTexture = unsafe extern "system" fn(Com, *const TextureDescription, *const c_void, *mut Com) -> i32;
        unsafe {
            assert!(function::<MakeTexture>(device, 5)(device, &described(0, 0x20, 0), null(), &mut texture) >= 0);
            let all = Box3 { left: 0, top: 0, front: 0, right: width, bottom: height, back: 1 };
            function::<Put>(context, 48)(context, texture, 0, &all, under.as_ptr().cast(), width * 4, 0);
            let target = Pipeline::target(device, texture);
            assert!(pipeline.draw(device, context, target, list, [0, 0, size[0], size[1]], size));
            release(target);
            assert!(function::<MakeTexture>(device, 5)(device, &described(3, 0, 0x20000), null(), &mut staging) >= 0);
            function::<unsafe extern "system" fn(Com, Com, Com)>(context, 47)(context, staging, texture);
            assert!(function::<unsafe extern "system" fn(Com, Com, u32, u32, u32, *mut crate::layer_d3d11::Pixels) -> i32>(context, 14)(context, staging, 0, 1, 0, &mut mapped) >= 0);
            let rows = (0..height as usize).map(|row| std::slice::from_raw_parts(mapped.first.cast::<u8>().add(row * mapped.row_pitch as usize).cast::<u32>(), width as usize));
            let pixels = rows.flatten().copied().collect();
            function::<unsafe extern "system" fn(Com, Com, u32)>(context, 15)(context, staging, 0);
            [staging, texture].into_iter().for_each(|object| release(object));
            pixels
        }
    }

    #[test]
    fn direct3d_11_draws_every_kind_of_thing_as_the_cpu_does() {
        let (device, context) = warp();
        let mut pipeline = Pipeline::new(device).expect("the shaders compile and the states are made");
        for scale in [1.0, 1.5, 2.0] {
            let (mut scene, mut list) = (Scene::new(scale), DrawList::default());
            scene.record(&mut list);
            assert!(!list.failed, "all of it on the GPU");
            let gpu = drawn(device, context, &mut pipeline, &list, scene.size, &scene.under);
            compare(&scene, &gpu, &format!("Direct3D 11 (WARP) at {scale}"));
        }
        unsafe { [context, device].into_iter().for_each(|object| release(object)) };
    }

    #[test]
    fn direct3d_11_lays_a_see_through_boxs_kept_layer_as_the_cpu_blends_it() {
        let (device, context) = warp();
        let mut pipeline = Pipeline::new(device).expect("the shaders compile and the states are made");
        for scale in [1.0, 1.5] {
            let (mut scene, mut list) = (Scene::faded(scale), DrawList::default());
            scene.record(&mut list);
            assert!(!list.failed && list.has_passes && !list.quads.iter().any(|quad| quad.rows[5][0] == crate::gpu_draw::PATCH), "the opacity layer is drawn natively by the GPU");
            let gpu = drawn(device, context, &mut pipeline, &list, scene.size, &scene.under);
            compare(&scene, &gpu, &format!("Direct3D 11 (WARP), native opacity layer, at {scale}"));
        }
        unsafe { [context, device].into_iter().for_each(|object| release(object)) };
    }

    /// Helper to build a CPU-rendered `Scene` from any `Ui` description closure.
    fn custom_scene(w: f32, h: f32, scale: f32, mut build: impl FnMut(&mut crate::Ui)) -> Scene {
        let mut ui = crate::Ui::new(Box::new(crate::text::BuiltInFont), Box::new(crate::LocalClipboard::default()));
        ui.resize(crate::geom::Size { w, h }, scale);
        ui.run(&mut build);
        let cpu = crate::Surface::draw(&mut ui, 64);
        let size = [cpu.width as i32, cpu.height as i32];
        Scene { ui, size, under: vec![0xff12_3456; cpu.pixels.len()], cpu: cpu.pixels }
    }

    #[test]
    fn opacity_layer_single_and_nested_match_cpu_within_tolerance() {
        let (device, context) = warp();
        let mut pipeline = Pipeline::new(device).expect("pipeline");
        for scale in [1.0, 1.5] {
            let mut scene = custom_scene(320.0, 200.0, scale, |ui| {
                ui.el().flow(crate::Flow::Stack).grow().fill(Color::rgb(0x203048)).open();
                // High-contrast backdrop stripes.
                ui.row().grow().open();
                ui.el().grow().fill(Color::rgb(0xd94632)).show();
                ui.el().grow().fill(Color::rgb(0x228855)).show();
                ui.el().grow().fill(Color::rgb(0x2b59c3)).show();
                ui.close();
                // Single opacity layer with overlapping children.
                ui.row().gap(12.0).pad(16.0).grow().open();
                ui.column().size(120.0, 140.0).pad(10.0).gap(6.0).fill(Color::rgb(0xf4f1ea)).radius(10.0).border(Color::rgb(0x18181b), 2.0).opacity(0.65).open();
                ui.label("Single 0.65");
                ui.el().size(80.0, 32.0).fill(Color::rgb(0x2050a0)).radius(6.0).show();
                ui.close();
                // Nested opacity layers (0.75 outer -> 0.5 inner).
                ui.column().size(140.0, 140.0).pad(10.0).gap(6.0).fill(Color::rgb(0xffffff)).radius(10.0).opacity(0.75).open();
                ui.label("Outer 0.75");
                ui.column().size(110.0, 76.0).pad(8.0).fill(Color::rgb(0xea580c)).radius(8.0).opacity(0.5).open();
                ui.label("Inner 0.50");
                ui.close();
                ui.close();
                ui.close();
                ui.close();
            });
            let mut list = DrawList::default();
            scene.record(&mut list);
            assert!(!list.failed && list.has_passes, "opacity layers must use GPU multi-pass ops");
            assert!(!list.quads.iter().any(|q| q.rows[5][0] == crate::gpu_draw::PATCH), "0 CPU PATCH quads expected");
            let gpu = drawn(device, context, &mut pipeline, &list, scene.size, &scene.under);
            compare(&scene, &gpu, &format!("Direct3D 11 (WARP) single+nested opacity at {scale}"));
        }
        unsafe { [context, device].into_iter().for_each(|object| release(object)) };
    }

    #[test]
    fn backdrop_blur_gpu_kawase_matches_cpu_and_preserves_rounded_corners_and_shadow() {
        let (device, context) = warp();
        let mut pipeline = Pipeline::new(device).expect("pipeline");
        // First prime the pooled blur targets with bright magenta across a larger area so any
        // UV clamping bug in the next smaller blur would visibly bleed magenta into its borders.
        let mut prime = custom_scene(360.0, 220.0, 1.0, |ui| {
            ui.el().flow(crate::Flow::Stack).grow().fill(Color::rgb(0xff00ff)).open();
            ui.el().place(crate::Align::Center).size(300.0, 180.0).backdrop_blur(16.0).fill(Color::rgba(255, 0, 255, 16)).show();
            ui.close();
        });
        let mut prime_list = DrawList::default();
        prime.record(&mut prime_list);
        assert!(!prime_list.failed && prime_list.has_passes);
        let _ = drawn(device, context, &mut pipeline, &prime_list, prime.size, &prime.under);

        // Test both 2-pass (`r_px <= 12`, blur = 8) and 4-pass (`r_px > 12`, blur = 20).
        for blur in [8.0f32, 20.0f32] {
            let mut scene = custom_scene(280.0, 180.0, 1.0, |ui| {
                ui.el().flow(crate::Flow::Stack).grow().open();
                // High-contrast vertical stripes in warm/cool hues (zero magenta!).
                ui.row().grow().open();
                for i in 0..14 {
                    let c = match i % 4 {
                        0 => Color::rgb(0x1d4ed8),
                        1 => Color::rgb(0xf59e0b),
                        2 => Color::rgb(0x15803d),
                        _ => Color::rgb(0x0f172a),
                    };
                    ui.el().grow().fill(c).show();
                }
                ui.close();
                // Centered rounded frosted-glass card with outer shadow and subtle white tint.
                ui.el()
                    .place(crate::Align::Center)
                    .size(160.0, 100.0)
                    .radius(16.0)
                    .backdrop_blur(blur)
                    .shadow(10.0)
                    .fill(Color::rgba(255, 255, 255, 36))
                    .border(Color::rgba(255, 255, 255, 120), 1.0)
                    .show();
                ui.close();
            });
            let mut list = DrawList::default();
            scene.record(&mut list);
            assert!(!list.failed && list.has_passes, "blur={blur}: must use GPU multi-pass ops");
            assert!(!list.quads.iter().any(|q| q.rows[5][0] == crate::gpu_draw::PATCH), "blur={blur}: 0 CPU PATCH quads expected");
            let gpu = drawn(device, context, &mut pipeline, &list, scene.size, &scene.under);
            let (w, h) = (scene.size[0] as usize, scene.size[1] as usize);
            let ch_diff = |a: u32, b: u32| [16, 8, 0].map(|s| (a >> s & 255).abs_diff(b >> s & 255)).into_iter().max().unwrap_or(0);

            // 1. Pixels far outside the card & shadow (top 20 rows) must match CPU within TOLERANCE.
            for y in 0..20 {
                for x in 0..w {
                    let i = y * w + x;
                    let d = ch_diff(scene.cpu[i], gpu[i]);
                    assert!(d <= crate::gpu_draw::tests::TOLERANCE, "blur={blur}: backdrop mismatch {d} at ({x},{y}) cpu={:08x} gpu={:08x}", scene.cpu[i], gpu[i]);
                }
            }

            // 2. Outer shadow below the card (card spans x=60..220, y=40..140; shadow reaches ~y=146).
            let shadow_y = 143;
            let raw_y = 10;
            let mut darkened = 0usize;
            for x in 80..200 {
                let raw = gpu[raw_y * w + x];
                let sh = gpu[shadow_y * w + x];
                let lum = |c: u32| (c >> 16 & 255) + (c >> 8 & 255) + (c & 255);
                if lum(sh) + 10 < lum(raw) {
                    darkened += 1;
                }
            }
            assert!(darkened > 60, "blur={blur}: outer drop shadow must be preserved below card (darkened={darkened})");

            // 3. Rounded top-left corner pixel (60, 40) lies outside the radius-16 arc and must NOT
            //    receive the card's interior white tint; it must match CPU closely.
            let corner_i = 40 * w + 60;
            assert!(
                ch_diff(scene.cpu[corner_i], gpu[corner_i]) <= crate::gpu_draw::tests::TOLERANCE + 2,
                "blur={blur}: rounded corner (60,40) leaked blur/tint: cpu={:08x} gpu={:08x}",
                scene.cpu[corner_i],
                gpu[corner_i]
            );

            // 4. Card interior must be smooth (dramatically lower max adjacent jump and squared
            //    gradient than the raw sharp stripes), close to the CPU blur's average color, and
            //    free of any stale magenta bleed.
            let (mut raw_sq, mut blur_sq, mut raw_max, mut blur_max, mut cpu_sum_diff, mut count) = (0u64, 0u64, 0u32, 0u32, 0u64, 0u64);
            for y in 52..128 {
                for x in 72..208 {
                    let g = gpu[y * w + x];
                    let g_next = gpu[y * w + x + 1];
                    let r0 = gpu[raw_y * w + x];
                    let r1 = gpu[raw_y * w + x + 1];
                    let c = scene.cpu[y * w + x];
                    // Verify no stale magenta (`r > 220 && g < 50 && b > 220`) leaked from the prime pass.
                    let (gr, gg, gb) = (g >> 16 & 255, g >> 8 & 255, g & 255);
                    assert!(!(gr > 220 && gg < 50 && gb > 220), "blur={blur}: stale magenta bleed at ({x},{y}): {g:08x}");
                    let dg = ch_diff(g, g_next);
                    let dr = ch_diff(r0, r1);
                    raw_max = raw_max.max(dr);
                    blur_max = blur_max.max(dg);
                    raw_sq += (dr as u64) * (dr as u64);
                    blur_sq += (dg as u64) * (dg as u64);
                    cpu_sum_diff += ch_diff(c, g) as u64;
                    count += 1;
                }
            }
            assert!(
                blur_max * 3 < raw_max && blur_sq * 6 < raw_sq,
                "blur={blur}: interior must be smoothed vs raw stripes (blur_max={blur_max}, raw_max={raw_max}, blur_sq={blur_sq}, raw_sq={raw_sq})"
            );
            let mean_diff = cpu_sum_diff as f64 / count as f64;
            assert!(mean_diff < 28.0, "blur={blur}: GPU Dual Kawase should stay close to CPU blur (mean channel diff={mean_diff:.2})");
            let _ = h;
        }
        unsafe { [context, device].into_iter().for_each(|object| release(object)) };
    }

    #[test]
    fn ascii_steady_multi_bg_matches_cpu_gdi_within_tolerance() {
        let (device, context) = warp();
        let mut pipeline = Pipeline::new(device).expect("pipeline");
        let (w, h) = (360, 120);
        let clip = [0, 0, w, h];
        let (strip, dib, handle) = test_gdi("Segoe UI", 14, w, h);
        let font = Font::new(14.0);
        let cards = [
            (0, Color::rgb(0x0f1115), Color::rgb(0xe6e8ee), "Dark card steady ClearType"),
            (40, Color::rgb(0x1e293b), Color::rgb(0xe6e8ee), "Slate card steady ClearType"),
            (80, Color::rgb(0xf4f1ea), Color::rgb(0x18181b), "Light card steady ClearType"),
        ];
        let under = vec![0xff00_0000; (w * h) as usize];
        let mut list = DrawList::default();
        let mut gpu = Vec::new();
        for frame in 0..2 {
            list.begin([w, h]);
            for &(y, bg, fg, text) in &cards {
                let units: Vec<u16> = text.encode_utf16().collect();
                list.rect(crate::geom::rect(0.0, y as f32, w as f32, 40.0), bg, 1.0, clip);
                run(&mut list, &strip, handle, font, 14, (&units, false), [10, y + 10], fg, clip);
            }
            assert!(!list.failed);
            if frame == 1 {
                assert!(list.uploads.is_empty(), "steady multi-bg frame 2 must upload 0 glyphs, got {}", list.uploads.len());
            }
            gpu = drawn(device, context, &mut pipeline, &list, [w, h], &under);
        }
        let cpu = unsafe {
            let pixels = std::slice::from_raw_parts_mut(strip.pixels, (w * h) as usize);
            SelectObject(strip.dc, handle);
            SetBkMode(strip.dc, 1);
            for &(y, bg, fg, text) in &cards {
                for row in y..y + 40 {
                    pixels[row as usize * w as usize..(row + 1) as usize * w as usize].fill(bg.0);
                }
                let units: Vec<u16> = text.encode_utf16().collect();
                let colorref = (fg.0 >> 16 & 0xff) | (fg.0 & 0xff00) | (fg.0 & 0xff) << 16;
                SetTextColor(strip.dc, colorref);
                crate::windows::sys::TextOutW(strip.dc, 10, y + 10, units.as_ptr(), units.len() as i32);
            }
            GdiFlush();
            pixels.to_vec()
        };
        let off = |a: u32, b: u32| [16, 8, 0].map(|s| (a >> s & 255).abs_diff(b >> s & 255)).into_iter().max().unwrap_or(0);
        let most = cpu.iter().zip(&gpu).map(|(&c, &g)| off(c, g)).max().unwrap_or(0);
        free_gdi(strip, dib, handle);
        unsafe { [context, device].into_iter().for_each(|object| release(object)) };
        assert!(most <= crate::gpu_draw::tests::TOLERANCE, "steady multi-bg max diff {most} > {}", crate::gpu_draw::tests::TOLERANCE);
    }

    #[test]
    fn ascii_animated_background_switches_to_bg_independent_with_zero_uploads() {
        let (device, context) = warp();
        let mut pipeline = Pipeline::new(device).expect("pipeline");
        let (w, h) = (320, 64);
        let clip = [0, 0, w, h];
        let (strip, dib, handle) = test_gdi("Segoe UI", 14, w, h);
        let font = Font::new(14.0);
        let ink = Color::rgb(0x38bdf8);
        let units: Vec<u16> = "Animating hover background text 123".encode_utf16().collect();
        let mut list = DrawList::default();
        let mut last_bg = Color::rgb(0x101420);
        let mut gpu = Vec::new();
        for frame in 0..30u32 {
            let shade = 0x10 + frame * 3;
            last_bg = Color::rgb((shade << 16) | ((shade + 6) << 8) | (shade + 14));
            list.begin([w, h]);
            list.rect(crate::geom::rect(0.0, 0.0, w as f32, h as f32), last_bg, 1.0, clip);
            run(&mut list, &strip, handle, font, 14, (&units, false), [12, 20], ink, clip);
            assert!(!list.failed && !list.cache_pressure(), "frame {frame} must stay healthy without cache pressure");
            if frame >= 6 {
                assert!(list.uploads.is_empty(), "frame {frame}: bg-independent cache must upload 0 glyphs, got {}", list.uploads.len());
                assert!(list.staging.is_empty(), "frame {frame}: bg-independent cache must stage 0 bytes");
            }
            if !list.uploads.is_empty() || frame == 29 {
                let under = vec![last_bg.0; (w * h) as usize];
                gpu = drawn(device, context, &mut pipeline, &list, [w, h], &under);
            }
        }
        let inked_pixels = gpu.iter().filter(|&&p| (p & 0x00ff_ffff) != (last_bg.0 & 0x00ff_ffff)).count();
        let blue_shifted = gpu.iter().filter(|&&p| (p & 255) > ((last_bg.0 & 255) + 80)).count();
        free_gdi(strip, dib, handle);
        unsafe { [context, device].into_iter().for_each(|object| release(object)) };
        assert!(inked_pixels > 120, "animated text must render visible glyphs (got {inked_pixels} pixels)");
        assert!(blue_shifted > 60, "colored ink #38bdf8 must tint glyph pixels (got {blue_shifted} pixels)");
    }

    #[test]
    fn ascii_non_solid_gradient_reuses_bg_independent_atlas() {
        let (device, context) = warp();
        let mut pipeline = Pipeline::new(device).expect("pipeline");
        let (w, h) = (320, 80);
        let clip = [0, 0, w, h];
        let (strip, dib, handle) = test_gdi("Segoe UI", 14, w, h);
        let font = Font::new(14.0);
        let units: Vec<u16> = "Gradient text reuse check".encode_utf16().collect();
        let stops = [(0.0, Color::rgb(0x0f172a)), (1.0, Color::rgb(0x312e81))];
        let mut list = DrawList::default();
        // Frame 1: first light ink over gradient populates the shared `(Face, px, dark=false)` atlas.
        let under = vec![0xff00_0000; (w * h) as usize];
        list.begin([w, h]);
        list.gradient(crate::geom::rect(0.0, 0.0, w as f32, h as f32), 0.0, &stops, Some(0.0), 1.0, clip);
        run(&mut list, &strip, handle, font, 14, (&units, false), [12, 24], Color::rgb(0xf8fafc), clip);
        assert!(!list.failed);
        let glyph_uploads_f1 = list.uploads.iter().filter(|u| u.texture == 0).count();
        assert!(glyph_uploads_f1 > 0 && glyph_uploads_f1 <= 95, "frame 1 should upload glyphs once (got {glyph_uploads_f1})");
        let _ = drawn(device, context, &mut pipeline, &list, [w, h], &under);
        // Frame 2: DIFFERENT light ink color (same polarity) over gradient must reuse atlas with 0 cache uploads!
        list.begin([w, h]);
        list.gradient(crate::geom::rect(0.0, 0.0, w as f32, h as f32), 0.0, &stops, Some(0.0), 1.0, clip);
        run(&mut list, &strip, handle, font, 14, (&units, false), [12, 24], Color::rgb(0xfde047), clip);
        assert!(!list.failed);
        let glyph_uploads_f2 = list.uploads.iter().filter(|u| u.texture == 0).count();
        assert_eq!(glyph_uploads_f2, 0, "different light ink must reuse bg-independent atlas with 0 uploads");
        // Render frame 2 on WARP D3D11 and confirm yellow ink #fde047 appears crisply over the dark blue gradient.
        let gpu = drawn(device, context, &mut pipeline, &list, [w, h], &under);
        let yellow_pixels = gpu.iter().filter(|&&p| ((p >> 16 & 255) > 180) && ((p >> 8 & 255) > 160)).count();
        free_gdi(strip, dib, handle);
        unsafe { [context, device].into_iter().for_each(|object| release(object)) };
        assert!(yellow_pixels > 80, "reused atlas must render colored #fde047 text over gradient (got {yellow_pixels} pixels)");
    }

    #[test]
    fn ascii_overhanging_and_touching_pairs_match_cpu_gdi() {
        let (device, context) = warp();
        let mut pipeline = Pipeline::new(device).expect("pipeline");
        let (w, h) = (360, 80);
        let clip = [0, 0, w, h];
        let sample = "AVATAR To Way fi fl ff";
        let units: Vec<u16> = sample.encode_utf16().collect();
        for (face_name, font, px, bg, fg) in [
            ("Segoe UI", Font::new(14.0), 14, Color::rgb(0xf4f1ea), Color::rgb(0x18181b)),
            ("Segoe UI", Font::new(14.0), 14, Color::rgb(0x0f1115), Color::rgb(0xe6e8ee)),
            ("Times New Roman", Font::new(16.0), 16, Color::rgb(0xffffff), Color::rgb(0x111111)),
        ] {
            let (strip, dib, handle) = test_gdi(face_name, px, w, h);
            let mut list = DrawList::default();
            list.begin([w, h]);
            list.rect(crate::geom::rect(0.0, 0.0, w as f32, h as f32), bg, 1.0, clip);
            run(&mut list, &strip, handle, font, px, (&units, false), [12, 20], fg, clip);
            assert!(!list.failed);
            let under = vec![bg.0; (w * h) as usize];
            let gpu = drawn(device, context, &mut pipeline, &list, [w, h], &under);
            let cpu = unsafe {
                let pixels = std::slice::from_raw_parts_mut(strip.pixels, (w * h) as usize);
                pixels.fill(bg.0);
                let text = (fg.0 >> 16 & 0xff) | (fg.0 & 0xff00) | (fg.0 & 0xff) << 16;
                SelectObject(strip.dc, handle);
                SetBkMode(strip.dc, 1);
                SetTextColor(strip.dc, text);
                crate::windows::sys::TextOutW(strip.dc, 12, 20, units.as_ptr(), units.len() as i32);
                GdiFlush();
                pixels.to_vec()
            };
            let off = |a: u32, b: u32| [16, 8, 0].map(|s| (a >> s & 255).abs_diff(b >> s & 255)).into_iter().max().unwrap_or(0);
            let (mut most, mut worst) = (0u32, (0usize, 0usize, 0u32, 0u32));
            for (i, (&c, &g)) in cpu.iter().zip(&gpu).enumerate() {
                let d = off(c, g);
                if d > most {
                    most = d;
                    worst = (i % w as usize, i / w as usize, c, g);
                }
            }
            free_gdi(strip, dib, handle);
            assert!(
                most <= crate::gpu_draw::tests::TOLERANCE,
                "{face_name} {px}px bg={:06x} fg={:06x}: max diff {most} > {} at ({}, {}) cpu={:08x} gpu={:08x}",
                bg.0 & 0xffffff,
                fg.0 & 0xffffff,
                crate::gpu_draw::tests::TOLERANCE,
                worst.0,
                worst.1,
                worst.2,
                worst.3,
            );
        }
        unsafe { [context, device].into_iter().for_each(|object| release(object)) };
    }

    /// Creates a real GDI memory DC, top-down 32-bit DIB section, and ClearType font for tests.
    fn test_gdi(face: &str, px: i32, width: i32, rows: i32) -> (Strip, HANDLE, HANDLE) {
        use crate::windows::sys::{BITMAPINFO, CreateCompatibleDC, CreateDIBSection, CreateFontW};
        let mut name: Vec<u16> = face.encode_utf16().collect();
        name.push(0);
        let info = BITMAPINFO { size: 40, width, height: -rows, planes: 1, bits: 32, ..BITMAPINFO::default() };
        let mut pixels = null_mut();
        unsafe {
            let dc = CreateCompatibleDC(0);
            let dib = CreateDIBSection(dc, &info, 0, &mut pixels, 0, 0);
            SelectObject(dc, dib);
            let font = CreateFontW(-px, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, name.as_ptr());
            assert!(dc != 0 && dib != 0 && font != 0 && !pixels.is_null());
            (Strip { dc, pixels, width, rows }, dib, font)
        }
    }

    fn free_gdi(strip: Strip, dib: HANDLE, font: HANDLE) {
        use crate::windows::sys::{DeleteDC, DeleteObject};
        unsafe {
            DeleteDC(strip.dc);
            DeleteObject(dib);
            DeleteObject(font);
        }
    }

    #[test]
    fn ascii_per_glyph_caches_once_and_uploads_zero_on_lines_100_to_200() {
        let (strip, dib, handle) = test_gdi("Consolas", 16, 512, 64);
        let mut list = DrawList::default();
        let font = Font::new(16.0).mono();
        let clip = [0, 0, 1920, 2400];
        let bg = Color::rgb(0x1e1e1e);
        let fg = Color::rgb(0xd4d4d4);
        // Warm up with 100 unique ASCII lines covering all printable characters used later.
        list.begin([1920, 2400]);
        list.rect(crate::geom::rect(0.0, 0.0, 1920.0, 2400.0), bg, 1.0, clip);
        let alphabet: Vec<u16> = (0x20u16..=0x7eu16).collect();
        run(&mut list, &strip, handle, font, 16, (&alphabet, false), [8, 4], fg, clip);
        for i in 0..100 {
            let line = format!("line {i:03}: fn compute_value(x: i32) -> i32 {{ x * 2 + {i} }}");
            let units: Vec<u16> = line.encode_utf16().collect();
            run(&mut list, &strip, handle, font, 16, (&units, false), [8, 24 + i * 20], fg, clip);
        }
        assert!(!list.failed, "warmup must succeed on GPU");
        assert!(!list.uploads.is_empty(), "warmup uploads the cached glyphs once");
        assert!(list.uploads.len() <= 95, "at most 95 printable ASCII glyphs uploaded, got {}", list.uploads.len());
        // Next frame: 100 brand-new unique ASCII lines (100..200) must upload 0 bytes!
        list.begin([1920, 2400]);
        list.rect(crate::geom::rect(0.0, 0.0, 1920.0, 2400.0), bg, 1.0, clip);
        for i in 100..200 {
            let line = format!("line {i:03}: let result_{i} = compute_value({i}) + 42; // unique #{i}");
            let units: Vec<u16> = line.encode_utf16().collect();
            run(&mut list, &strip, handle, font, 16, (&units, false), [8, 4 + (i - 100) * 20], fg, clip);
        }
        assert!(!list.failed, "cached lines must succeed on GPU");
        assert!(list.uploads.is_empty(), "lines 100..200 must upload 0 glyphs, got {}", list.uploads.len());
        assert!(list.staging.is_empty(), "lines 100..200 must stage 0 bytes, got {}", list.staging.len());
        assert!(list.quads.len() > 2000, "lines 100..200 must emit per-glyph quads (got {})", list.quads.len());
        // Verify solid_under still finds the background after thousands of glyph quads.
        assert_eq!(list.solid_under([8, 2200, 100, 2216]), Some(bg));
        // Also verify non-solid background path (no background rect) uploads 0 bytes on lines 100..200.
        list.begin([1920, 2400]);
        run(&mut list, &strip, handle, font, 16, (&alphabet, false), [8, 4], fg, clip);
        for i in 0..100 {
            let line = format!("non-solid line {i:03}: x = {i} * 3 + 7;");
            let units: Vec<u16> = line.encode_utf16().collect();
            run(&mut list, &strip, handle, font, 16, (&units, false), [8, 24 + i * 20], fg, clip);
        }
        assert!(!list.failed && list.uploads.len() <= 95);
        list.begin([1920, 2400]);
        for i in 100..200 {
            let line = format!("non-solid unique {i:03}: y = {i} + 99; // cached");
            let units: Vec<u16> = line.encode_utf16().collect();
            run(&mut list, &strip, handle, font, 16, (&units, false), [8, 4 + (i - 100) * 20], fg, clip);
        }
        assert!(!list.failed && list.uploads.is_empty() && list.staging.is_empty());
        free_gdi(strip, dib, handle);
    }

    #[test]
    fn ascii_per_glyph_matches_cpu_gdi_within_tolerance() {
        let (device, context) = warp();
        let mut pipeline = Pipeline::new(device).expect("pipeline");
        let (w, h) = (320, 120);
        let clip = [0, 0, w, h];
        for (face_name, font, px, bg, fg, sample) in [
            ("Segoe UI", Font::new(13.0), 13, Color::rgb(0x0f1115), Color::rgb(0xe6e8ee), "Pressed 0 times"),
            ("Segoe UI", Font::new(13.0), 13, Color::rgb(0x1b1f2a), Color::rgb(0xe6e8ee), "Press"),
            ("Segoe UI", Font::new(13.0), 13, Color::rgb(0x151821), Color::rgb(0xe6e8ee), "Typed text"),
            ("Segoe UI", Font::new(14.0), 14, Color::rgb(0xf4f1ea), Color::rgb(0x18181b), "Pressed 0 times  Press  Typed text"),
            ("Consolas", Font::new(14.0).mono(), 14, Color::rgb(0x1e1e1e), Color::rgb(0xd4d4d4), "fn main() { let x = 42; }"),
        ] {
            let (strip, dib, handle) = test_gdi(face_name, px, w, h);
            let units: Vec<u16> = sample.encode_utf16().collect();
            let mut list = DrawList::default();
            list.begin([w, h]);
            list.rect(crate::geom::rect(0.0, 0.0, w as f32, h as f32), bg, 1.0, clip);
            run(&mut list, &strip, handle, font, px, (&units, false), [12, 20], fg, clip);
            assert!(!list.failed);
            let under = vec![bg.0; (w * h) as usize];
            let gpu = drawn(device, context, &mut pipeline, &list, [w, h], &under);
            // CPU GDI reference via TextOutW directly into the strip.
            let cpu = unsafe {
                let pixels = std::slice::from_raw_parts_mut(strip.pixels, (w * h) as usize);
                pixels.fill(bg.0);
                let text = (fg.0 >> 16 & 0xff) | (fg.0 & 0xff00) | (fg.0 & 0xff) << 16;
                SelectObject(strip.dc, handle);
                SetBkMode(strip.dc, 1);
                SetTextColor(strip.dc, text);
                crate::windows::sys::TextOutW(strip.dc, 12, 20, units.as_ptr(), units.len() as i32);
                GdiFlush();
                pixels.to_vec()
            };
            let off = |a: u32, b: u32| [16, 8, 0].map(|s| (a >> s & 255).abs_diff(b >> s & 255)).into_iter().max().unwrap_or(0);
            let mut most = 0;
            let mut worst = (0, 0, 0u32, 0u32);
            for (i, (&c, &g)) in cpu.iter().zip(&gpu).enumerate() {
                let d = off(c, g);
                if d > most {
                    most = d;
                    worst = (i % w as usize, i / w as usize, c, g);
                }
            }
            free_gdi(strip, dib, handle);
            assert!(
                most <= crate::gpu_draw::tests::TOLERANCE,
                "{face_name} bg={:06x} fg={:06x}: max diff {most} > {} at ({}, {}) cpu={:08x} gpu={:08x}",
                bg.0 & 0xffffff,
                fg.0 & 0xffffff,
                crate::gpu_draw::tests::TOLERANCE,
                worst.0,
                worst.1,
                worst.2,
                worst.3,
            );
        }
        unsafe { [context, device].into_iter().for_each(|object| release(object)) };
    }

    /// Real hardware 4K (`3840×2160`) D3D11 `gpu-draw` benchmark: scrolling card grid, animated
    /// card backgrounds (Phase 3 bg-independent ClearType), and live-moving frosted
    /// `backdrop_blur` + `opacity` overlays over scrolling 4K text (proving pure GPU < 2 ms).
    #[test]
    #[ignore = "hardware 4K GPU benchmark (run with --release --ignored --nocapture)"]
    fn gpu_4k_live_frosted_overlay_and_scrolling_benchmark() {
        use crate::platform::system_text;
        use crate::{Color, Length, LocalClipboard, Size, Surface, Ui};
        use std::time::Instant;

        let (mut device, mut context, mut level) = (null_mut(), null_mut(), 0);
        let found = function_in(system_library("d3d11.dll"), c"D3D11CreateDevice");
        // SAFETY: D3D11CreateDevice with HARDWARE (1), single-threaded + BGRA (0x21).
        let hr = unsafe { std::mem::transmute::<usize, MakeDevice>(found)(null_mut(), 1, 0, 0x21, null(), 0, 7, &mut device, &mut level, &mut context) };
        assert!(hr >= 0, "hardware D3D11 device required: {hr:#x}");
        let mut pipeline = Pipeline::new(device).expect("D3D11 hardware pipeline");

        let (w, h) = (3840i32, 2160i32);
        let desc = |usage, bind_flags, cpu_access_flags, tw, th| TextureDescription {
            width: tw,
            height: th,
            mip_levels: 1,
            array_size: 1,
            format: B8G8R8A8_UNORM,
            sample_count: 1,
            sample_quality: 0,
            usage,
            bind_flags,
            cpu_access_flags,
            misc_flags: 0,
        };
        type MakeTexture = unsafe extern "system" fn(Com, *const TextureDescription, *const c_void, *mut Com) -> i32;
        type MapFn = unsafe extern "system" fn(Com, Com, u32, u32, u32, *mut crate::layer_d3d11::Pixels) -> i32;
        type UnmapFn = unsafe extern "system" fn(Com, Com, u32);
        let (mut target, mut sync) = (null_mut(), null_mut());
        let rtv = unsafe {
            let td = desc(0, 0x20, 0, w as u32, h as u32);
            let sd = desc(3, 0, 0x20000, 1, 1);
            assert!(function::<MakeTexture>(device, 5)(device, &td, null(), &mut target) >= 0);
            assert!(function::<MakeTexture>(device, 5)(device, &sd, null(), &mut sync) >= 0);
            Pipeline::target(device, target)
        };
        let finish_gpu = || unsafe {
            let src_box = Box3 { left: 0, top: 0, front: 0, right: 1, bottom: 1, back: 1 };
            function::<CopyRegion>(context, 46)(context, sync, 0, 0, 0, 0, target, 0, &src_box);
            let mut mapped = crate::layer_d3d11::Pixels { first: null(), row_pitch: 0, slice_pitch: 0 };
            if function::<MapFn>(context, 14)(context, sync, 0, 1, 0, &mut mapped) >= 0 {
                function::<UnmapFn>(context, 15)(context, sync, 0);
            }
        };

        let describe_cards = |ui: &mut Ui, frame: usize, anim_bg: bool, frosted: bool| {
            let bg = Color::rgb(0x0f1218);
            let card_bg = if anim_bg {
                let d = ((frame * 7) % 36) as u8;
                Color::rgb(((0x18 + d) as u32) << 16 | ((0x1c + d) as u32) << 8 | (0x26 + d) as u32)
            } else {
                Color::rgb(0x181c26)
            };
            ui.el().flow(crate::Flow::Stack).w(Length::Px(w as f32)).h(Length::Px(h as f32)).fill(bg).open();
            ui.column().pad(16.0).gap(10.0).open();
            for row in 0..18 {
                let idx = row + frame;
                ui.row().gap(10.0).open();
                for col in 0..6 {
                    let id = idx * 6 + col;
                    ui.column().w(Length::Px(620.0)).h(Length::Px(108.0)).fill(card_bg).border(Color::rgb(0x2a3142), 1.0).radius(10.0).pad(12.0).gap(6.0).open();
                    ui.text(&format!("Module {id:04}: layout & paint pipeline"), Font::new(15.0), Color::rgb(0xe8ecf4));
                    ui.text(&format!("frame {frame:03} col {col} - 3840x2160 steady GPU path"), Font::new(13.0), Color::rgb(0x94a3b8));
                    ui.close();
                }
                ui.close();
            }
            ui.close();
            if frosted {
                let ox = 320.0 + ((frame * 29) % 1800) as f32;
                let oy = 200.0 + ((frame * 19) % 1100) as f32;
                ui.column()
                    .place(crate::Align::Start)
                    .offset(ox, oy)
                    .w(Length::Px(960.0))
                    .h(Length::Px(540.0))
                    .radius(16.0)
                    .backdrop_blur(12.0)
                    .shadow(20.0)
                    .fill(Color::rgba(28, 34, 48, 175))
                    .border(Color::rgba(255, 255, 255, 40), 1.0)
                    .pad(24.0)
                    .gap(12.0)
                    .open();
                ui.text("Command Palette - Live Dual-Kawase Frosted Glass", Font::new(20.0), Color::rgb(0xf8fafc));
                ui.column().opacity(0.85).fill(Color::rgb(0x1e293b)).radius(10.0).pad(14.0).gap(6.0).open();
                for i in 0..8 {
                    ui.text(&format!("  [{i}] Go to symbol in 4K workspace (frame {frame:03})"), Font::new(14.0), Color::rgb(0xcbd5e1));
                }
                ui.close();
                ui.close();
            }
            ui.close();
        };

        let mut list = DrawList::default();
        let mut run_case = |label: &str, anim_bg: bool, frosted: bool, check_budget: bool| {
            let mut ui = Ui::new(system_text(), Box::new(LocalClipboard::default()));
            ui.resize(Size { w: w as f32, h: h as f32 }, 1.0);
            let (warmup, frames) = (12usize, 60usize);
            for f in 0..warmup {
                let _ = ui.run(&mut |ui| describe_cards(ui, f, anim_bg, frosted));
                list.begin([w, h]);
                ui.paint(&mut crate::canvas::Canvas::recording(&mut list, w as usize, h as usize, (0, 0), 1.0));
                assert!(!list.failed && pipeline.draw(device, context, rtv, &list, [0, 0, w, h], [w, h]));
            }
            finish_gpu();
            let mut cpu_sum = 0.0f64;
            let mut uploads_steady = 0usize;
            let mut patches_steady = 0usize;
            let t_wall = Instant::now();
            for f in warmup..warmup + frames {
                let t0 = Instant::now();
                let _ = ui.run(&mut |ui| describe_cards(ui, f, anim_bg, frosted));
                list.begin([w, h]);
                ui.paint(&mut crate::canvas::Canvas::recording(&mut list, w as usize, h as usize, (0, 0), 1.0));
                assert!(!list.failed, "{label}: GPU recording failed on frame {f}");
                uploads_steady += list.uploads.len();
                patches_steady += list.quads.iter().filter(|q| q.rows[5][0] == crate::gpu_draw::PATCH).count();
                if frosted {
                    assert!(list.has_passes, "{label}: expected native GPU multi-pass");
                }
                assert!(pipeline.draw(device, context, rtv, &list, [0, 0, w, h], [w, h]), "{label}: D3D11 draw failed");
                cpu_sum += t0.elapsed().as_secs_f64() * 1e6;
            }
            finish_gpu();
            let wall_us = t_wall.elapsed().as_secs_f64() * 1e6 / frames as f64;
            let cpu_us = cpu_sum / frames as f64;
            // Compare against 10 CPU GDI frames of the exact same 4K scene.
            let mut cpu_ui = Ui::new(system_text(), Box::new(LocalClipboard::default()));
            cpu_ui.resize(Size { w: w as f32, h: h as f32 }, 1.0);
            let _ = cpu_ui.run(&mut |ui| describe_cards(ui, 0, anim_bg, frosted));
            let mut surface = Surface::draw(&mut cpu_ui, 64);
            let t_cpu = Instant::now();
            for f in 1..=10 {
                let changed = cpu_ui.run(&mut |ui| describe_cards(ui, f, anim_bg, frosted));
                surface.redraw(&mut cpu_ui, changed);
            }
            let cpu_gdi_us = t_cpu.elapsed().as_secs_f64() * 1e6 / 10.0;
            println!(
                "4K_BENCH | {label:<35} | GPU cpu={cpu_us:7.1} us | GPU+sync={wall_us:7.1} us | CPU(GDI)={cpu_gdi_us:8.1} us | speedup={:5.1}x | uploads={uploads_steady} | patches={patches_steady}",
                cpu_gdi_us / wall_us.max(1.0)
            );
            assert_eq!(patches_steady, 0, "{label}: expected 0 CPU PATCH quads");
            if check_budget {
                assert!(uploads_steady == 0, "{label}: expected 0 steady uploads, got {uploads_steady}");
                assert!(wall_us < 2000.0, "{label}: expected < 2000 us pure GPU, got {wall_us:.1} us");
            }
        };

        run_case("4K scrolling cards (steady bg)", false, false, false);
        run_case("4K all-changed animated card bg", true, false, true);
        run_case("4K live frosted+opacity over scroll", false, true, true);

        unsafe { [sync, rtv, target, context, device].into_iter().for_each(|o| release(o)) };
    }
}
