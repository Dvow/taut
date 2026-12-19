//! Direct3D 12 drawing (the feature `gpu-draw`): a recorded paint (`gpu_draw::DrawList`) drawn
//! by Direct3D 12 into a window's texture, as Direct3D 11 draws it (`gpu_draw_windows`).
//!
//! - The shaders are Direct3D 11's HLSL, compiled when the device is made by
//!   `d3dcompiler_47.dll` for shader model 5.1 (`vs_5_1`, `ps_5_1`), with a root signature of
//!   one table: the quads, the cache and the patches (`rootsig_1_0`).
//! - The quads go up into a buffer in the upload heap, read where they are; the texels through
//!   an upload buffer, copied into the cache and patch textures.
//! - Everything is recorded into the device's command list, after the window's waiting copies:
//!   the caller runs it and waits.
//! - With `video`, videos' frames are read from the decoder's texture, opened here, in views
//!   four to seven of the table (`t3` to `t6`); the queue waits for the decoder's fence first
//!   (`gpu_frames_windows`).
use crate::gpu_draw::{DrawList, MAX_LAYERS, Op, Quad, SIDE};
use crate::gpu_draw_windows::{compiled, source};
#[cfg(feature = "video")]
use crate::gpu_frames::ImportedFrames;
use crate::layer_d3d11::{B8G8R8A8_UNORM, Box3, Com, function, release};
#[cfg(feature = "video")]
use crate::video::FrameTexture;
use crate::windows::named;
use std::ffi::c_void;
use std::ptr::{null, null_mut};

/// The interfaces made.
const ROOT: [u32; 4] = named(0xC54A_6B66, 0x72DF, 0x4EE8, [0x8B, 0xE5, 0xA9, 0x46, 0xA1, 0x42, 0x92, 0x14]);
const PIPELINE: [u32; 4] = named(0x765A_30F3, 0xF624, 0x4C6F, [0xA8, 0x28, 0xAC, 0xE9, 0x48, 0x62, 0x24, 0x45]);
const HEAP: [u32; 4] = named(0x8EFB_471D, 0x616C, 0x4F49, [0x90, 0xF7, 0x12, 0x7B, 0xB7, 0x63, 0xFA, 0x51]);
const RESOURCE: [u32; 4] = named(0x6964_42BE, 0xA72E, 0x4059, [0xBC, 0x79, 0x5B, 0x5C, 0x98, 0x04, 0x0F, 0xAD]);

// Resource states, as d3d12.h has them.
#[cfg(feature = "video")]
const COMMON: u32 = 0;
pub(crate) const RENDER_TARGET: u32 = 0x4;
const PIXEL_SHADER_RESOURCE: u32 = 0x80;
const COPY_DESTINATION: u32 = 0x400;
const COPY_SOURCE: u32 = 0x800;
const GENERIC_READ: u32 = 0xAC3;
/// A resource that may be drawn into (`D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET`).
pub(crate) const DRAWN_INTO: u32 = 0x1;
/// Rows copied from a buffer start a multiple of this apart, and each copy at twice it.
const PITCH: usize = 256;
/// The root signature: one table of three views (quads t0, cache t1, patches t2; plus t3..t6 with
/// `video`), and one 32-bit vertex root constant (`b0`) for the batch's starting quad index.
#[cfg(not(feature = "video"))]
const SIGNATURE: &str = "#define ROOT \"DescriptorTable(SRV(t0, numDescriptors = 3)), RootConstants(num32BitConstants = 1, b0, visibility = SHADER_VISIBILITY_VERTEX)\"\n";
#[cfg(feature = "video")]
const SIGNATURE: &str = "#define ROOT \"DescriptorTable(SRV(t0, numDescriptors = 7)), RootConstants(num32BitConstants = 1, b0, visibility = SHADER_VISIBILITY_VERTEX)\"\n";
/// Appended to the shared quad HLSL so multi-pass `Op::Quads { start, end }` can offset
/// `SV_InstanceID` (which ignores `StartInstanceLocation` in HLSL).
const MAIN_VERTEX_WRAP: &str =
    "\ncbuffer QuadBase : register(b0) { uint quad_base; };\nBetween corner_at(uint vertex : SV_VertexID, uint quad : SV_InstanceID) { return corner(vertex, quad + quad_base); }\n";
/// Post-process root signature: 24 32-bit root constants (`b0`), 1 pixel SRV (`t0`), and a linear
/// clamp static sampler (`s0`).
const POST_SIGNATURE: &str = "#define POST_ROOT \"RootConstants(num32BitConstants = 24, b0), DescriptorTable(SRV(t0, numDescriptors = 1), visibility = SHADER_VISIBILITY_PIXEL), StaticSampler(s0, filter = FILTER_MIN_MAG_MIP_LINEAR, addressU = TEXTURE_ADDRESS_CLAMP, addressV = TEXTURE_ADDRESS_CLAMP, addressW = TEXTURE_ADDRESS_CLAMP, visibility = SHADER_VISIBILITY_PIXEL)\"\n";
/// Post-process HLSL shaders: fullscreen/rect vertex shader, Dual-Kawase downsample/upsample (with
/// optional rounded-rect SDF coverage mask), and premultiplied opacity layer composite.
const POST_SHADERS: &str = r#"
cbuffer PostParams : register(b0) {
    float4 p0;
    float4 p1;
    float4 p2;
    float4 p3;
    float4 p4;
    float4 p5;
};
Texture2D<float4> src_tex : register(t0);
SamplerState lin_samp : register(s0);

float4 post_vs(uint id : SV_VertexID) : SV_Position {
    float2 p = float2((id & 1) != 0 ? p0.z : p0.x, (id & 2) != 0 ? p0.w : p0.y);
    return float4(p.x / p1.x * 2.0 - 1.0, 1.0 - p.y / p1.y * 2.0, 0.0, 1.0);
}

float4 kawase_down_ps(float4 pos : SV_Position) : SV_Target {
    float2 uv = (pos.xy - p3.zw) * p3.xy;
    float2 d = p4.xy;
    float4 c = src_tex.Sample(lin_samp, clamp(uv, p2.xy, p2.zw));
    float4 tl = src_tex.Sample(lin_samp, clamp(uv + float2(-d.x, -d.y), p2.xy, p2.zw));
    float4 tr = src_tex.Sample(lin_samp, clamp(uv + float2( d.x, -d.y), p2.xy, p2.zw));
    float4 bl = src_tex.Sample(lin_samp, clamp(uv + float2(-d.x,  d.y), p2.xy, p2.zw));
    float4 br = src_tex.Sample(lin_samp, clamp(uv + float2( d.x,  d.y), p2.xy, p2.zw));
    return (c * 4.0 + tl + tr + bl + br) * 0.125;
}

float4 kawase_up_ps(float4 pos : SV_Position) : SV_Target {
    float2 uv = (pos.xy - p3.zw) * p3.xy;
    float2 d = p4.xy;
    float4 s = src_tex.Sample(lin_samp, clamp(uv + float2(-d.x * 2.0, 0.0), p2.xy, p2.zw));
    s += src_tex.Sample(lin_samp, clamp(uv + float2( d.x * 2.0, 0.0), p2.xy, p2.zw));
    s += src_tex.Sample(lin_samp, clamp(uv + float2(0.0, -d.y * 2.0), p2.xy, p2.zw));
    s += src_tex.Sample(lin_samp, clamp(uv + float2(0.0,  d.y * 2.0), p2.xy, p2.zw));
    s += src_tex.Sample(lin_samp, clamp(uv + float2(-d.x, -d.y), p2.xy, p2.zw)) * 2.0;
    s += src_tex.Sample(lin_samp, clamp(uv + float2( d.x, -d.y), p2.xy, p2.zw)) * 2.0;
    s += src_tex.Sample(lin_samp, clamp(uv + float2(-d.x,  d.y), p2.xy, p2.zw)) * 2.0;
    s += src_tex.Sample(lin_samp, clamp(uv + float2( d.x,  d.y), p2.xy, p2.zw)) * 2.0;
    float4 col = s / 12.0;
    if (p4.w > 0.5) {
        float2 half_ext = (p5.zw - p5.xy) * 0.5;
        float2 center = (p5.xy + p5.zw) * 0.5;
        float rad = min(p4.z, min(half_ext.x, half_ext.y));
        float2 q = abs(pos.xy - center) - (half_ext - rad);
        float dist = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - rad;
        float cov = clamp(0.5 - dist, 0.0, 1.0);
        return float4(col.rgb * cov, col.a * cov);
    }
    return col;
}

float4 composite_ps(float4 pos : SV_Position) : SV_Target {
    return src_tex.Sample(lin_samp, pos.xy / p1.zw) * p4.z;
}
"#;
/// How many views the main table has.
const VIEWS: usize = if cfg!(feature = "video") { 7 } else { 3 };
/// Pooled offscreen slots: `MAX_LAYERS` opacity layers + `blur_a` + `blur_b`.
const OFFSCREENS: usize = MAX_LAYERS + 2;
const BLUR_A: usize = MAX_LAYERS;
const BLUR_B: usize = MAX_LAYERS + 1;
/// Per-slot stride in the shader-visible SRV heap (`VIEWS` main + `OFFSCREENS` offscreen).
const SLOT_VIEWS: usize = VIEWS + OFFSCREENS;
/// Per-slot stride in the RTV heap (window target + `OFFSCREENS` offscreen targets).
const SLOT_TARGETS: usize = 1 + OFFSCREENS;
/// How many draws may be in flight at once without waiting on the CPU.
const FRAMES: usize = 2;
/// `ID3D12Fence`.
#[cfg(feature = "video")]
const FENCE: [u32; 4] = named(0x0A75_3DCF, 0xC4D8, 0x4B91, [0xAD, 0xF6, 0xBE, 0x5A, 0x60, 0xD9, 0x5A, 0x76]);

/// `D3D12_HEAP_PROPERTIES`.
#[repr(C)]
struct HeapProperties {
    kind: u32,
    page: u32,
    pool: u32,
    creation_mask: u32,
    visible_mask: u32,
}

/// `D3D12_RESOURCE_DESC`.
#[repr(C)]
struct ResourceDescription {
    dimension: u32,
    alignment: u64,
    width: u64,
    height: u32,
    depth: u16,
    levels: u16,
    format: u32,
    samples: [u32; 2],
    layout: u32,
    flags: u32,
}

/// `D3D12_TEXTURE_COPY_LOCATION`: a texture's first subresource (`kind` 0), or a placed
/// footprint in a buffer (1): its offset, format, width, height, depth and row pitch.
#[repr(C)]
struct Place {
    resource: Com,
    kind: u32,
    offset: u64,
    footprint: [u32; 5],
}

/// `D3D12_RESOURCE_BARRIER`, a transition of a whole resource.
#[repr(C)]
struct Barrier {
    kind: u32,
    flags: u32,
    resource: Com,
    subresource: u32,
    before: u32,
    after: u32,
}

/// A transition of all of `resource` from `before` to `after`.
#[inline]
fn barrier(resource: Com, before: u32, after: u32) -> Barrier {
    Barrier { kind: 0, flags: 0, resource, subresource: 0xFFFF_FFFF, before, after }
}

/// `D3D12_SHADER_BYTECODE`.
#[repr(C)]
#[derive(Clone, Copy)]
struct Bytecode {
    code: *const u32,
    size: usize,
}

/// `D3D12_STREAM_OUTPUT_DESC`.
#[repr(C)]
struct StreamOutput {
    declarations: *const c_void,
    count: u32,
    strides: *const u32,
    stride_count: u32,
    rasterized: u32,
}

/// `D3D12_RENDER_TARGET_BLEND_DESC`.
#[repr(C)]
#[derive(Clone, Copy)]
struct TargetBlend {
    enable: i32,
    logic_enable: i32,
    source: u32,
    destination: u32,
    operation: u32,
    source_alpha: u32,
    destination_alpha: u32,
    operation_alpha: u32,
    logic: u32,
    write_mask: u8,
}

/// `D3D12_GRAPHICS_PIPELINE_STATE_DESC`, as d3d12.h lays it out.
#[repr(C)]
struct PipelineDescription {
    root: Com,
    /// Vertex, pixel, domain, hull and geometry shaders.
    shaders: [Bytecode; 5],
    stream_output: StreamOutput,
    alpha_to_coverage: i32,
    independent_blend: i32,
    targets: [TargetBlend; 8],
    sample_mask: u32,
    /// Fill, cull, front counter-clockwise, depth bias, its clamp and slope (as bits), depth
    /// clip, multisample, antialiased lines, forced sample count, conservative rasterization.
    rasterizer: [u32; 11],
    /// Depth and stencil, all off.
    depth: [u32; 13],
    input_layout: [usize; 2],
    strip_cut: u32,
    topology: u32,
    target_count: u32,
    formats: [u32; 8],
    depth_format: u32,
    samples: [u32; 2],
    node_mask: u32,
    cached: [usize; 2],
    flags: u32,
}

/// `D3D12_SHADER_RESOURCE_VIEW_DESC` of a buffer: format, dimension (1), component mapping,
/// then the first element, the count, the stride and flags.
#[repr(C)]
struct BufferView {
    format: u32,
    dimension: u32,
    mapping: u32,
    first: u64,
    count: u32,
    stride: u32,
    flags: u32,
}

/// A buffer in the upload heap: it, where the CPU writes it, and its size in bytes.
#[derive(Clone, Copy, Debug)]
struct Written {
    buffer: Com,
    at: *mut u8,
    room: usize,
}

/// A committed resource of `described` in a heap of `kind`, starting in `state`.
fn committed(device: Com, kind: u32, described: &ResourceDescription, state: u32) -> Option<Com> {
    let (heap, mut made) = (HeapProperties { kind, page: 0, pool: 0, creation_mask: 0, visible_mask: 0 }, null_mut());
    type Make = unsafe extern "system" fn(Com, *const HeapProperties, u32, *const ResourceDescription, u32, *const c_void, *const [u32; 4], *mut Com) -> i32;
    // SAFETY: the device's CreateCommittedResource (27), with whole descriptions.
    let result = unsafe { function::<Make>(device, 27)(device, &heap, 0, described, state, null(), &RESOURCE, &mut made) };
    (result >= 0).then_some(made)
}

/// A buffer of `bytes` in the upload heap, mapped; nothing where none is made.
fn upload_buffer(device: Com, bytes: usize) -> Option<Written> {
    let described = ResourceDescription { dimension: 1, alignment: 0, width: bytes as u64, height: 1, depth: 1, levels: 1, format: 0, samples: [1, 0], layout: 1, flags: 0 };
    let (buffer, mut at) = (committed(device, 2, &described, GENERIC_READ)?, null_mut());
    // SAFETY: the buffer's Map (8), with nothing read; released where it fails.
    unsafe {
        if function::<unsafe extern "system" fn(Com, u32, *const [usize; 2], *mut *mut u8) -> i32>(buffer, 8)(buffer, 0, &[0, 0], &mut at) < 0 {
            release(buffer);
            return None;
        }
    }
    Some(Written { buffer, at, room: bytes })
}

/// One pooled offscreen render target (an opacity layer or Dual-Kawase blur texture), always kept
/// in `PIXEL_SHADER_RESOURCE` between command lists.
#[derive(Clone, Copy)]
struct Offscreen {
    res: Com,
    size: [i32; 2],
    epoch: u64,
}

impl Offscreen {
    const EMPTY: Offscreen = Offscreen { res: null_mut(), size: [0; 2], epoch: 0 };
}

/// Local multi-pass recording state inside `Pipeline::record`.
struct PassCtx {
    commands: Com,
    slot: usize,
    picture: Com,
    win_rtv: usize,
    views_gpu: u64,
    size: [i32; 2],
    area: [i32; 4],
    layer_depth: usize,
    layer_parts: [[i32; 4]; MAX_LAYERS],
    layer_active: [bool; MAX_LAYERS],
    blur_offset: f32,
    blur_half: [i32; 2],
    main_bound: bool,
    rtv_dirty: bool,
}

/// What a Direct3D 12 device draws with: its main and post-process root signatures and pipeline
/// states, a shader-seen SRV heap and an RTV heap (both partitioned per frame slot), the cache and
/// patch textures, pooled offscreen render targets, deferred retirement queues, and upload buffers.
pub(crate) struct Pipeline {
    root: Com,
    pipeline: Com,
    post_root: Com,
    pso_kawase_down: Com,
    pso_kawase_up: Com,
    pso_kawase_comp: Com,
    pso_composite: Com,
    views: Com,
    targets: Com,
    /// The views' and render target views' steps in their heaps.
    step: usize,
    target_step: usize,
    textures: [Com; 2],
    /// The textures are ready for shaders (else, never copied into yet).
    readied: bool,
    staging: [Option<Written>; FRAMES],
    quads: [Option<Written>; FRAMES],
    /// Pooled offscreen textures (`0..MAX_LAYERS` opacity layers, `BLUR_A`, `BLUR_B`).
    offscreen: [Offscreen; OFFSCREENS],
    /// Last offscreen generation synced into each frame slot's SRV and RTV descriptor slices.
    offscreen_gen: [[u64; OFFSCREENS]; FRAMES],
    /// Replaced offscreen textures held until the other in-flight slot's fence completes.
    retired: [Vec<Com>; FRAMES],
    /// Videos' frames opened on this device; those the prepared list draws.
    #[cfg(feature = "video")]
    opened: ImportedFrames<OpenedFrame>,
    #[cfg(feature = "video")]
    frames: Vec<Taken>,
}

/// A video's frame opened on a device: its texture and the decoder's fence.
#[cfg(feature = "video")]
struct OpenedFrame {
    texture: Com,
    fence: Com,
}

#[cfg(feature = "video")]
impl OpenedFrame {
    /// `frame`'s texture and fence opened on `device` by their NT handles (OpenSharedHandle, 32);
    /// nothing where either can't be (another adapter's).
    fn new(device: Com, frame: &FrameTexture) -> Option<OpenedFrame> {
        let mut opened = OpenedFrame { texture: null_mut(), fence: null_mut() };
        if frame.handle == 0 || frame.fence_handle == 0 {
            return None;
        }
        type Open = unsafe extern "system" fn(Com, isize, *const [u32; 4], *mut Com) -> i32;
        // SAFETY: the handles are the live frame's; what is opened is held by this.
        unsafe {
            function::<Open>(device, 32)(device, frame.handle, &RESOURCE, &mut opened.texture);
            function::<Open>(device, 32)(device, frame.fence_handle, &FENCE, &mut opened.fence);
        }
        (!opened.texture.is_null() && !opened.fence.is_null()).then_some(opened)
    }
}

#[cfg(feature = "video")]
impl Drop for OpenedFrame {
    fn drop(&mut self) {
        // SAFETY: each is held once by this, or null; the device is done with them.
        unsafe { [self.fence, self.texture].into_iter().for_each(|object| release(object)) };
    }
}

/// A frame the prepared list draws: its texture here, and the fence and value the queue waits
/// for before.
#[cfg(feature = "video")]
#[derive(Clone, Copy)]
pub(crate) struct Taken {
    texture: Com,
    pub(crate) fence: Com,
    pub(crate) value: u64,
}

// SAFETY: as its device: made on the device's thread, then used by the windows' alone.
unsafe impl Send for Pipeline {}

impl std::fmt::Debug for Pipeline {
    #[inline]
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pipeline").field("readied", &self.readied).finish_non_exhaustive()
    }
}

/// `a` intersected with `b`, both `[left, top, right, bottom]`.
#[inline]
fn cut(a: [i32; 4], b: [i32; 4]) -> [i32; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

/// Rounds an offscreen texture dimension up to a multiple of 256 (minimum 256) to avoid reallocating
/// on minor resizes.
#[inline]
fn pooled_side(n: i32) -> i32 {
    ((n + 255) & !255).max(256)
}

/// A texture `SIDE` square that shaders read, in its first state (copied into).
fn texture(device: Com) -> Option<Com> {
    let side = SIDE as u32;
    let described = ResourceDescription { dimension: 3, alignment: 0, width: side as u64, height: side, depth: 1, levels: 1, format: B8G8R8A8_UNORM, samples: [1, 0], layout: 0, flags: 0 };
    committed(device, 1, &described, COPY_DESTINATION)
}

/// A pooled offscreen B8G8R8A8 render target of `size` pixels starting in `PIXEL_SHADER_RESOURCE`.
fn offscreen_texture(device: Com, size: [i32; 2]) -> Option<Com> {
    let described =
        ResourceDescription { dimension: 3, alignment: 0, width: size[0] as u64, height: size[1] as u32, depth: 1, levels: 1, format: B8G8R8A8_UNORM, samples: [1, 0], layout: 0, flags: DRAWN_INTO };
    committed(device, 1, &described, PIXEL_SHADER_RESOURCE)
}

/// Creates a D3D12 root signature from compiled `rootsig_1_0` words.
fn root_signature(device: Com, words: &[u32]) -> Option<Com> {
    let mut made = null_mut();
    type MakeRoot = unsafe extern "system" fn(Com, u32, *const u32, usize, *const [u32; 4], *mut Com) -> i32;
    // SAFETY: the device's CreateRootSignature (16) from compiled root signature words.
    (unsafe { function::<MakeRoot>(device, 16)(device, 0, words.as_ptr(), words.len() * 4, &ROOT, &mut made) } >= 0).then_some(made)
}

/// A descriptor heap of `kind` (0 views, 2 render targets) holding `count`, seen by shaders if
/// `seen`.
fn heap(device: Com, kind: u32, count: u32, seen: bool) -> Option<Com> {
    let (described, mut made) = ([kind, count, seen as u32, 0], null_mut());
    // SAFETY: the device's CreateDescriptorHeap (14) from a whole description.
    let result = unsafe { function::<unsafe extern "system" fn(Com, *const [u32; 4], *const [u32; 4], *mut Com) -> i32>(device, 14)(device, &described, &HEAP, &mut made) };
    (result >= 0).then_some(made)
}

/// Where `heap`'s descriptors start, for the CPU.
fn start_of(heap: Com) -> usize {
    let mut start = 0usize;
    // SAFETY: the heap's GetCPUDescriptorHandleForHeapStart (9), its result through a pointer.
    unsafe { function::<unsafe extern "system" fn(Com, *mut usize) -> *mut usize>(heap, 9)(heap, &mut start) };
    start
}

/// Updates `need` with the offscreen texture extents required by `op`; returns `false` if a layer
/// depth exceeds `MAX_LAYERS`.
fn op_needs(op: Op, win: [i32; 2], need: &mut [[i32; 2]; OFFSCREENS]) -> bool {
    match op {
        Op::PushLayer { depth, part } => {
            let d = depth as usize;
            if d >= MAX_LAYERS {
                return false;
            }
            need[d] = [need[d][0].max(part[2]).max(win[0]), need[d][1].max(part[3]).max(win[1])];
        }
        Op::BlurBackdrop { capture, .. } | Op::CompositeBlur { capture, .. } => {
            let (cw, ch) = ((capture[2] - capture[0]).max(1), (capture[3] - capture[1]).max(1));
            need[BLUR_A] = [need[BLUR_A][0].max(cw), need[BLUR_A][1].max(ch)];
            need[BLUR_B] = [need[BLUR_B][0].max((cw + 1) / 2), need[BLUR_B][1].max((ch + 1) / 2)];
        }
        Op::PopLayer { .. } | Op::Quads { .. } => {}
    }
    true
}

/// Records one or more resource transition barriers into `commands`.
#[inline]
fn barriers(commands: Com, list: &[Barrier]) {
    type Barriers = unsafe extern "system" fn(Com, u32, *const Barrier);
    // SAFETY: the command list's ResourceBarrier (26) with valid transition descriptors.
    unsafe { function::<Barriers>(commands, 26)(commands, list.len() as u32, list.as_ptr()) };
}

impl Pipeline {
    /// What `device` (an `ID3D12Device`) draws with; nothing where any part can't be made.
    pub(crate) fn new(device: Com) -> Option<Pipeline> {
        let main_source = format!("{}{MAIN_VERTEX_WRAP}", source());
        let (corner, pixel) = (compiled(&main_source, c"corner_at", c"vs_5_1")?, compiled(&main_source, c"pixel", c"ps_5_1")?);
        let (signature, post_sig) = (compiled(SIGNATURE, c"ROOT", c"rootsig_1_0")?, compiled(POST_SIGNATURE, c"POST_ROOT", c"rootsig_1_0")?);
        let (post_vs, down_ps) = (compiled(POST_SHADERS, c"post_vs", c"vs_5_1")?, compiled(POST_SHADERS, c"kawase_down_ps", c"ps_5_1")?);
        let (up_ps, comp_ps) = (compiled(POST_SHADERS, c"kawase_up_ps", c"ps_5_1")?, compiled(POST_SHADERS, c"composite_ps", c"ps_5_1")?);
        let mut made = Pipeline {
            root: null_mut(),
            pipeline: null_mut(),
            post_root: null_mut(),
            pso_kawase_down: null_mut(),
            pso_kawase_up: null_mut(),
            pso_kawase_comp: null_mut(),
            pso_composite: null_mut(),
            views: null_mut(),
            targets: null_mut(),
            step: 0,
            target_step: 0,
            textures: [null_mut(); 2],
            readied: false,
            staging: [None; FRAMES],
            quads: [None; FRAMES],
            offscreen: [Offscreen::EMPTY; OFFSCREENS],
            offscreen_gen: [[0; OFFSCREENS]; FRAMES],
            retired: [Vec::new(), Vec::new()],
            #[cfg(feature = "video")]
            opened: ImportedFrames::default(),
            #[cfg(feature = "video")]
            frames: Vec::new(),
        };
        made.root = root_signature(device, &signature)?;
        made.post_root = root_signature(device, &post_sig)?;
        // SAFETY: the device's GetDescriptorHandleIncrementSize (15) of views (0) and RTVs (2).
        unsafe {
            made.step = function::<unsafe extern "system" fn(Com, u32) -> u32>(device, 15)(device, 0) as usize;
            made.target_step = function::<unsafe extern "system" fn(Com, u32) -> u32>(device, 15)(device, 2) as usize;
        }
        made.pipeline = pipeline_with_blend(device, made.root, &corner, &pixel, DUAL_SOURCE_BLEND)?;
        made.pso_kawase_down = pipeline_with_blend(device, made.post_root, &post_vs, &down_ps, NO_BLEND)?;
        made.pso_kawase_up = pipeline_with_blend(device, made.post_root, &post_vs, &up_ps, NO_BLEND)?;
        made.pso_kawase_comp = pipeline_with_blend(device, made.post_root, &post_vs, &up_ps, PREMUL_BLEND)?;
        made.pso_composite = pipeline_with_blend(device, made.post_root, &post_vs, &comp_ps, PREMUL_BLEND)?;
        made.views = heap(device, 0, (FRAMES * SLOT_VIEWS) as u32, true)?;
        made.targets = heap(device, 2, (FRAMES * SLOT_TARGETS) as u32, false)?;
        made.textures = [texture(device)?, texture(device)?];
        // The cache and patches in the second and third places of each slot; the cache in the
        // frames' too, until frames are drawn.
        for slot in 0..FRAMES {
            for at in 1..VIEWS {
                made.view(device, made.textures[(at == 2) as usize], slot * SLOT_VIEWS + at);
            }
        }
        Some(made)
    }

    /// A view of all of `texture` in the SRV heap's place `at` (CreateShaderResourceView, 18).
    fn view(&self, device: Com, texture: Com, at: usize) {
        // SAFETY: the texture is alive; the place lies in the heap.
        unsafe { function::<unsafe extern "system" fn(Com, Com, *const c_void, usize)>(device, 18)(device, texture, null(), start_of(self.views) + at * self.step) };
    }

    /// A render target view of all of `texture` in the RTV heap's place `at`
    /// (CreateRenderTargetView, 20).
    fn target_view(&self, device: Com, texture: Com, at: usize) {
        // SAFETY: the texture is alive; the place lies in the heap.
        unsafe { function::<unsafe extern "system" fn(Com, Com, *const c_void, usize)>(device, 20)(device, texture, null(), start_of(self.targets) + at * self.target_step) };
    }

    /// CPU RTV descriptor handle for pooled offscreen `idx` in `slot`.
    #[inline]
    fn offscreen_rtv(&self, slot: usize, idx: usize) -> usize {
        start_of(self.targets) + (slot * SLOT_TARGETS + 1 + idx) * self.target_step
    }

    /// GPU SRV descriptor handle for pooled offscreen `idx` in `slot`.
    #[inline]
    fn offscreen_srv(&self, views_gpu: u64, slot: usize, idx: usize) -> u64 {
        views_gpu + ((slot * SLOT_VIEWS + VIEWS + idx) * self.step) as u64
    }

    /// Releases any offscreen textures retired while `slot` was in flight (caller waited on
    /// `slot`'s fence).
    fn drain_retired(&mut self, slot: usize) {
        for old in self.retired[slot].drain(..) {
            // SAFETY: held here alone; `slot`'s fence has completed so nothing references `old`.
            unsafe { release(old) };
        }
    }

    /// Pre-allocates or grows pooled offscreen textures needed by `list.ops` and syncs `slot`'s
    /// dedicated SRV/RTV descriptor slice without touching the other in-flight slot.
    fn prepare_passes(&mut self, device: Com, slot: usize, list: &DrawList) -> bool {
        let win = list.quads.first().map_or([0, 0], |q| [q.rows[5][2] as i32, q.rows[5][3] as i32]);
        let mut need = [[0i32; 2]; OFFSCREENS];
        for &op in &list.ops {
            if !op_needs(op, win, &mut need) {
                return false;
            }
        }
        need.into_iter().enumerate().all(|(idx, req)| self.ensure_offscreen(device, slot, idx, req))
    }

    /// Grows pooled offscreen `idx` to cover `req` (retiring any replaced texture to the other
    /// slot's queue) and updates `slot`'s SRV and RTV descriptors when the generation advances.
    fn ensure_offscreen(&mut self, device: Com, slot: usize, idx: usize, req: [i32; 2]) -> bool {
        if req[0] <= 0 || req[1] <= 0 {
            return true;
        }
        let cur = &mut self.offscreen[idx];
        if cur.res.is_null() || cur.size[0] < req[0] || cur.size[1] < req[1] {
            let new_size = [pooled_side(req[0].max(cur.size[0])), pooled_side(req[1].max(cur.size[1]))];
            let Some(res) = offscreen_texture(device, new_size) else { return false };
            if !cur.res.is_null() {
                self.retired[1 - slot].push(cur.res);
            }
            (cur.res, cur.size, cur.epoch) = (res, new_size, cur.epoch + 1);
        }
        if self.offscreen_gen[slot][idx] != self.offscreen[idx].epoch {
            self.view(device, self.offscreen[idx].res, slot * SLOT_VIEWS + VIEWS + idx);
            self.target_view(device, self.offscreen[idx].res, slot * SLOT_TARGETS + 1 + idx);
            self.offscreen_gen[slot][idx] = self.offscreen[idx].epoch;
        }
        true
    }

    /// Readies `list` to be recorded in ring `slot`: its texels and quads written to that slot's
    /// upload buffers, made larger where they must be, and any multi-pass offscreen targets grown.
    /// (The caller waited on `slot`'s fence.) Says whether they hold it.
    pub(crate) fn prepare(&mut self, device: Com, slot: usize, list: &DrawList) -> bool {
        let slot = slot % FRAMES;
        self.drain_retired(slot);
        if list.has_passes && !self.prepare_passes(device, slot, list) {
            return false;
        }
        #[cfg(feature = "video")]
        if !self.take_frames(device, slot, &list.frames) {
            return false;
        }
        let staged = list.uploads.iter().map(|upload| (upload.at[2] as usize * 4).next_multiple_of(PITCH) * upload.at[3] as usize + 2 * PITCH).sum::<usize>();
        let quads = list.quads.len().max(1) * size_of::<Quad>();
        let grown = self.quads[slot].is_none_or(|written| written.room < quads);
        let (Some(staging), Some(quads)) = (Pipeline::hold(&mut self.staging[slot], device, staged), Pipeline::hold(&mut self.quads[slot], device, quads)) else { return false };
        if grown {
            self.view_quads(device, slot, quads);
        }
        // SAFETY: the buffer holds the quads (checked above), mapped, read by nothing now.
        unsafe { std::ptr::copy_nonoverlapping(list.quads.as_ptr(), quads.at.cast::<Quad>(), list.quads.len()) };
        let mut offset = 0;
        for upload in &list.uploads {
            let ([width, height], pitch) = ([upload.at[2] as usize, upload.at[3] as usize], (upload.at[2] as usize * 4).next_multiple_of(PITCH));
            for row in 0..height {
                let from = &list.staging[upload.from + row * width..upload.from + (row + 1) * width];
                // SAFETY: the buffer holds every row at its pitch (summed above).
                unsafe { std::ptr::copy_nonoverlapping(from.as_ptr().cast::<u8>(), staging.at.add(offset + row * pitch), width * 4) };
            }
            offset = (offset + pitch * height).next_multiple_of(2 * PITCH);
        }
        true
    }

    /// Readies `frames` to be drawn in `slot`: each opened (as `gpu_frames` says), viewed in its
    /// place (four to seven of `slot`'s table, the places left the cache's), its fence's value
    /// now noted. Says whether all could be.
    #[cfg(feature = "video")]
    fn take_frames(&mut self, device: Com, slot: usize, frames: &[std::sync::Arc<FrameTexture>]) -> bool {
        self.frames.clear();
        if !self.opened.ready(frames, |frame| OpenedFrame::new(device, frame), drop) {
            return false;
        }
        let base = slot * SLOT_VIEWS;
        let opened: Vec<[Com; 2]> = self.opened.drawn().map(|opened| [opened.texture, opened.fence]).collect();
        for (at, ([texture, fence], frame)) in opened.into_iter().zip(frames).enumerate() {
            self.view(device, texture, base + 3 + at);
            self.frames.push(Taken { texture, fence, value: frame.fence_value.load(std::sync::atomic::Ordering::Acquire) });
        }
        (3 + frames.len()..VIEWS).for_each(|at| self.view(device, self.textures[0], base + at));
        true
    }

    /// The frames the prepared list draws.
    #[cfg(feature = "video")]
    pub(crate) fn frames(&self) -> &[Taken] {
        &self.frames
    }

    /// Whether a video's frame could not be opened on this device.
    #[cfg(feature = "video")]
    pub(crate) fn refuses_frames(&self) -> bool {
        self.opened.refused()
    }

    /// The upload buffer `written`, made at least `bytes` big where it is not.
    fn hold(written: &mut Option<Written>, device: Com, bytes: usize) -> Option<Written> {
        if let Some(held) = written.filter(|held| held.room >= bytes) {
            return Some(held);
        }
        if let Some(old) = written.take() {
            // SAFETY: held here alone; the device is done with it.
            unsafe { release(old.buffer) };
        }
        *written = upload_buffer(device, bytes.next_power_of_two().max(65_536));
        *written
    }

    /// The quads' view in `slot`'s first place: `quads` as rows of four floats.
    fn view_quads(&self, device: Com, slot: usize, quads: Written) {
        // Four floats an element (`DXGI_FORMAT_R32G32B32A32_FLOAT`, 2), a buffer (1), every
        // component as it is (0x1688).
        let view = BufferView { format: 2, dimension: 1, mapping: 0x1688, first: 0, count: (quads.room / 16) as u32, stride: 0, flags: 0 };
        let at = start_of(self.views) + slot * SLOT_VIEWS * self.step;
        // SAFETY: the device's CreateShaderResourceView (18) from a whole description.
        unsafe { function::<unsafe extern "system" fn(Com, Com, *const BufferView, usize)>(device, 18)(device, quads.buffer, &view, at) };
    }

    /// Records into `commands` (`ID3D12GraphicsCommandList`, open) the list prepared in `slot`,
    /// drawn into `picture` (a window's texture, `size` pixels, made to be drawn into, copied into
    /// before and after) inside `area` (left, top, right, bottom): its texels copied up first.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record(&self, device: Com, commands: Com, slot: usize, picture: Com, size: [i32; 2], list: &DrawList, area: [i32; 4]) {
        let slot = slot % FRAMES;
        self.put_up(commands, slot, list);
        let win_rtv = start_of(self.targets) + slot * SLOT_TARGETS * self.target_step;
        let mut views_gpu = 0u64;
        // SAFETY: CreateRenderTargetView (20) for `picture`, GetGPUDescriptorHandleForHeapStart
        // (10), SetDescriptorHeaps (28), IASetPrimitiveTopology (20, triangle strip = 5).
        unsafe {
            function::<unsafe extern "system" fn(Com, Com, *const c_void, usize)>(device, 20)(device, picture, null(), win_rtv);
            function::<unsafe extern "system" fn(Com, *mut u64) -> *mut u64>(self.views, 10)(self.views, &mut views_gpu);
            barriers(commands, &[barrier(picture, COPY_DESTINATION, RENDER_TARGET)]);
            function::<unsafe extern "system" fn(Com, u32, *const Com)>(commands, 28)(commands, 1, &self.views);
            function::<unsafe extern "system" fn(Com, u32)>(commands, 20)(commands, 5);
        }
        #[cfg(feature = "video")]
        self.frames_to(commands, COMMON, PIXEL_SHADER_RESOURCE);
        if !list.has_passes {
            self.record_fast(commands, slot, win_rtv, views_gpu, size, list, area);
        } else {
            self.record_passes(commands, slot, picture, win_rtv, views_gpu, size, list, area);
        }
        #[cfg(feature = "video")]
        self.frames_to(commands, PIXEL_SHADER_RESOURCE, COMMON);
        barriers(commands, &[barrier(picture, RENDER_TARGET, COPY_DESTINATION)]);
    }

    /// Single-pass zero-overhead fast path (`!list.has_passes`).
    #[allow(clippy::too_many_arguments)]
    fn record_fast(&self, commands: Com, slot: usize, win_rtv: usize, views_gpu: u64, size: [i32; 2], list: &DrawList, area: [i32; 4]) {
        let viewport = [0.0, 0.0, size[0] as f32, size[1] as f32, 0.0, 1.0];
        let slot_views = views_gpu + (slot * SLOT_VIEWS * self.step) as u64;
        let zero = 0u32;
        // SAFETY: 30 SetGraphicsRootSignature, 25 SetPipelineState, 32
        // SetGraphicsRootDescriptorTable, 36 SetGraphicsRoot32BitConstants, 21 RSSetViewports,
        // 22 RSSetScissorRects, 46 OMSetRenderTargets, 12 DrawInstanced.
        unsafe {
            function::<unsafe extern "system" fn(Com, Com)>(commands, 30)(commands, self.root);
            function::<unsafe extern "system" fn(Com, Com)>(commands, 25)(commands, self.pipeline);
            function::<unsafe extern "system" fn(Com, u32, u64)>(commands, 32)(commands, 0, slot_views);
            function::<unsafe extern "system" fn(Com, u32, u32, *const u32, u32)>(commands, 36)(commands, 1, 1, &zero, 0);
            function::<unsafe extern "system" fn(Com, u32, *const [f32; 6])>(commands, 21)(commands, 1, &viewport);
            function::<unsafe extern "system" fn(Com, u32, *const [i32; 4])>(commands, 22)(commands, 1, &area);
            function::<unsafe extern "system" fn(Com, u32, *const usize, i32, *const usize)>(commands, 46)(commands, 1, &win_rtv, 0, null());
            if !list.quads.is_empty() {
                function::<unsafe extern "system" fn(Com, u32, u32, u32, u32)>(commands, 12)(commands, 4, list.quads.len() as u32, 0, 0);
            }
        }
    }

    /// Multi-pass recording for offscreen opacity layers and Dual-Kawase backdrop blurs.
    #[allow(clippy::too_many_arguments)]
    fn record_passes(&self, commands: Com, slot: usize, picture: Com, win_rtv: usize, views_gpu: u64, size: [i32; 2], list: &DrawList, area: [i32; 4]) {
        let mut ctx = PassCtx {
            commands,
            slot,
            picture,
            win_rtv,
            views_gpu,
            size,
            area,
            layer_depth: 0,
            layer_parts: [[0; 4]; MAX_LAYERS],
            layer_active: [false; MAX_LAYERS],
            blur_offset: 1.0,
            blur_half: [1, 1],
            main_bound: false,
            rtv_dirty: true,
        };
        list.for_each_op(|op| self.record_op(&mut ctx, op));
        for d in 0..MAX_LAYERS {
            if ctx.layer_active[d] {
                barriers(commands, &[barrier(self.offscreen[d].res, RENDER_TARGET, PIXEL_SHADER_RESOURCE)]);
            }
        }
    }

    /// Dispatches one recorded multi-pass `Op`.
    fn record_op(&self, ctx: &mut PassCtx, op: Op) {
        match op {
            Op::Quads { start, end } => self.record_quads(ctx, start, end),
            Op::PushLayer { depth, part } => self.record_push_layer(ctx, depth, part),
            Op::PopLayer { depth, part, opacity } => self.record_pop_layer(ctx, depth, part, opacity),
            Op::BlurBackdrop { capture, r_px } => self.record_blur_backdrop(ctx, capture, r_px),
            Op::CompositeBlur { capture, rect, radius, clip } => self.record_composite_blur(ctx, capture, rect, radius, clip),
        }
    }

    /// Active render target resource (window `picture` at depth 0, else `layers[depth - 1]`).
    #[inline]
    fn cur_res(&self, ctx: &PassCtx) -> Com {
        if ctx.layer_depth == 0 { ctx.picture } else { self.offscreen[ctx.layer_depth - 1].res }
    }

    /// Active RTV CPU descriptor handle.
    #[inline]
    fn cur_rtv(&self, ctx: &PassCtx) -> usize {
        if ctx.layer_depth == 0 { ctx.win_rtv } else { self.offscreen_rtv(ctx.slot, ctx.layer_depth - 1) }
    }

    /// Active scissor rect (intersected with `area`).
    #[inline]
    fn cur_scissor(&self, ctx: &PassCtx) -> [i32; 4] {
        if ctx.layer_depth == 0 { ctx.area } else { cut(ctx.layer_parts[ctx.layer_depth - 1], ctx.area) }
    }

    /// Draws `quads[start..end]` onto the active target using the main quad pipeline.
    fn record_quads(&self, ctx: &mut PassCtx, start: u32, end: u32) {
        let scissor = self.cur_scissor(ctx);
        if start >= end || scissor[0] >= scissor[2] || scissor[1] >= scissor[3] {
            return;
        }
        let (commands, rtv) = (ctx.commands, self.cur_rtv(ctx));
        let viewport = [0.0, 0.0, ctx.size[0] as f32, ctx.size[1] as f32, 0.0, 1.0];
        let slot_views = ctx.views_gpu + (ctx.slot * SLOT_VIEWS * self.step) as u64;
        // SAFETY: valid main root signature, PSO, descriptor table, viewport, scissor, and RTV.
        unsafe {
            if !ctx.main_bound {
                function::<unsafe extern "system" fn(Com, Com)>(commands, 30)(commands, self.root);
                function::<unsafe extern "system" fn(Com, Com)>(commands, 25)(commands, self.pipeline);
                function::<unsafe extern "system" fn(Com, u32, u64)>(commands, 32)(commands, 0, slot_views);
                function::<unsafe extern "system" fn(Com, u32, *const [f32; 6])>(commands, 21)(commands, 1, &viewport);
                ctx.main_bound = true;
            }
            if ctx.rtv_dirty {
                function::<unsafe extern "system" fn(Com, u32, *const usize, i32, *const usize)>(commands, 46)(commands, 1, &rtv, 0, null());
                ctx.rtv_dirty = false;
            }
            function::<unsafe extern "system" fn(Com, u32, u32, *const u32, u32)>(commands, 36)(commands, 1, 1, &start, 0);
            function::<unsafe extern "system" fn(Com, u32, *const [i32; 4])>(commands, 22)(commands, 1, &scissor);
            function::<unsafe extern "system" fn(Com, u32, u32, u32, u32)>(commands, 12)(commands, 4, end - start, 0, 0);
        }
    }

    /// Transitions `layers[depth]` to `RENDER_TARGET`, binds it, and clears `part` to transparent.
    fn record_push_layer(&self, ctx: &mut PassCtx, depth: u8, part: [i32; 4]) {
        let d = depth as usize;
        if d >= MAX_LAYERS || self.offscreen[d].res.is_null() {
            return;
        }
        barriers(ctx.commands, &[barrier(self.offscreen[d].res, PIXEL_SHADER_RESOURCE, RENDER_TARGET)]);
        ctx.layer_active[d] = true;
        ctx.layer_parts[d] = part;
        ctx.layer_depth = d + 1;
        let (rtv, tex) = (self.offscreen_rtv(ctx.slot, d), self.offscreen[d].size);
        let clear = cut(part, [0, 0, tex[0], tex[1]]);
        // SAFETY: OMSetRenderTargets (46) and ClearRenderTargetView (48) on live layer RTV.
        unsafe {
            function::<unsafe extern "system" fn(Com, u32, *const usize, i32, *const usize)>(ctx.commands, 46)(ctx.commands, 1, &rtv, 0, null());
            if clear[0] < clear[2] && clear[1] < clear[3] {
                function::<unsafe extern "system" fn(Com, usize, *const [f32; 4], u32, *const [i32; 4])>(ctx.commands, 48)(ctx.commands, rtv, &[0.0; 4], 1, &clear);
            }
        }
        ctx.rtv_dirty = false;
    }

    /// Transitions `layers[depth]` back to `PIXEL_SHADER_RESOURCE` and composites `part` onto the
    /// parent target multiplied by `opacity`.
    fn record_pop_layer(&self, ctx: &mut PassCtx, depth: u8, part: [i32; 4], opacity: f32) {
        let d = depth as usize;
        if d >= MAX_LAYERS || !ctx.layer_active[d] {
            return;
        }
        barriers(ctx.commands, &[barrier(self.offscreen[d].res, RENDER_TARGET, PIXEL_SHADER_RESOURCE)]);
        ctx.layer_active[d] = false;
        ctx.layer_depth = d;
        let scissor = cut(part, self.cur_scissor(ctx));
        if scissor[0] < scissor[2] && scissor[1] < scissor[3] {
            let [tw, th] = self.offscreen[d].size.map(|s| s as f32);
            let [w, h] = ctx.size.map(|s| s as f32);
            let params = [part[0] as f32, part[1] as f32, part[2] as f32, part[3] as f32, w, h, tw, th, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, opacity, 0.0, 0.0, 0.0, 0.0, 0.0];
            let (rtv, srv) = (self.cur_rtv(ctx), self.offscreen_srv(ctx.views_gpu, ctx.slot, d));
            self.draw_post(ctx.commands, self.pso_composite, rtv, srv, [0.0, 0.0, w, h, 0.0, 1.0], scissor, &params);
            ctx.main_bound = false;
        }
        ctx.rtv_dirty = true;
    }

    /// Copies `capture` from the active target into `blur_a` and runs 2-pass (`r_px <= 12`) or
    /// 4-pass (`r_px > 12`) Dual-Kawase blur, leaving the blurred result in `blur_b` (`PSR`).
    fn record_blur_backdrop(&self, ctx: &mut PassCtx, capture: [i32; 4], r_px: u16) {
        let cap = cut(capture, [0, 0, ctx.size[0], ctx.size[1]]);
        if cap[0] >= cap[2] || cap[1] >= cap[3] || self.offscreen[BLUR_A].res.is_null() || self.offscreen[BLUR_B].res.is_null() {
            return;
        }
        let (cw, ch) = (cap[2] - cap[0], cap[3] - cap[1]);
        let (hw, hh) = ((cw + 1) / 2, (ch + 1) / 2);
        let (src_res, blur_a) = (self.cur_res(ctx), self.offscreen[BLUR_A].res);
        barriers(ctx.commands, &[barrier(src_res, RENDER_TARGET, COPY_SOURCE), barrier(blur_a, PIXEL_SHADER_RESOURCE, COPY_DESTINATION)]);
        let to = Place { resource: blur_a, kind: 0, offset: 0, footprint: [0; 5] };
        let from = Place { resource: src_res, kind: 0, offset: 0, footprint: [0; 5] };
        let region = Box3 { left: cap[0] as u32, top: cap[1] as u32, front: 0, right: cap[2] as u32, bottom: cap[3] as u32, back: 1 };
        type CopyRegion = unsafe extern "system" fn(Com, *const Place, u32, u32, u32, *const Place, *const Box3);
        // SAFETY: CopyTextureRegion (16) from `src_res` (`COPY_SOURCE`) to `blur_a` (`COPY_DEST`).
        unsafe { function::<CopyRegion>(ctx.commands, 16)(ctx.commands, &to, 0, 0, 0, &from, &region) };
        barriers(ctx.commands, &[barrier(src_res, COPY_SOURCE, RENDER_TARGET), barrier(blur_a, COPY_DESTINATION, PIXEL_SHADER_RESOURCE)]);
        if r_px <= 12 {
            let offset = (r_px as f32 * 0.25).clamp(0.5, 3.0);
            self.record_kawase_pass(ctx.commands, ctx.slot, ctx.views_gpu, BLUR_A, [cw, ch], BLUR_B, [hw, hh], offset, self.pso_kawase_down);
            ctx.blur_offset = offset;
        } else {
            let offset = (r_px as f32 * 0.125).clamp(1.0, 4.0);
            let (qw, qh) = ((hw + 1) / 2, (hh + 1) / 2);
            self.record_kawase_pass(ctx.commands, ctx.slot, ctx.views_gpu, BLUR_A, [cw, ch], BLUR_B, [hw, hh], offset, self.pso_kawase_down);
            self.record_kawase_pass(ctx.commands, ctx.slot, ctx.views_gpu, BLUR_B, [hw, hh], BLUR_A, [qw, qh], offset, self.pso_kawase_down);
            self.record_kawase_pass(ctx.commands, ctx.slot, ctx.views_gpu, BLUR_A, [qw, qh], BLUR_B, [hw, hh], offset, self.pso_kawase_up);
            ctx.blur_offset = offset;
        }
        (ctx.blur_half, ctx.main_bound, ctx.rtv_dirty) = ([hw, hh], false, true);
    }

    /// Executes one Dual-Kawase pass from pooled offscreen `src` to `dst`, keeping both in
    /// `PIXEL_SHADER_RESOURCE` before and after.
    #[allow(clippy::too_many_arguments)]
    fn record_kawase_pass(&self, commands: Com, slot: usize, views_gpu: u64, src: usize, src_valid: [i32; 2], dst: usize, dst_valid: [i32; 2], offset: f32, pso: Com) {
        let [sw, sh] = src_valid.map(|s| s as f32);
        let [dw, dh] = dst_valid.map(|s| s as f32);
        let [stex_w, stex_h] = self.offscreen[src].size.map(|s| s as f32);
        let params = [
            0.0,
            0.0,
            dw,
            dh,
            dw,
            dh,
            stex_w,
            stex_h,
            0.5 / stex_w,
            0.5 / stex_h,
            (sw - 0.5) / stex_w,
            (sh - 0.5) / stex_h,
            (sw / dw) / stex_w,
            (sh / dh) / stex_h,
            0.0,
            0.0,
            offset / stex_w,
            offset / stex_h,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
        ];
        barriers(commands, &[barrier(self.offscreen[dst].res, PIXEL_SHADER_RESOURCE, RENDER_TARGET)]);
        let (rtv, srv) = (self.offscreen_rtv(slot, dst), self.offscreen_srv(views_gpu, slot, src));
        self.draw_post(commands, pso, rtv, srv, [0.0, 0.0, dw, dh, 0.0, 1.0], [0, 0, dst_valid[0], dst_valid[1]], &params);
        barriers(commands, &[barrier(self.offscreen[dst].res, RENDER_TARGET, PIXEL_SHADER_RESOURCE)]);
    }

    /// Final Kawase upsample + rounded-rect SDF composite from `blur_b` onto the active target.
    fn record_composite_blur(&self, ctx: &mut PassCtx, capture: [i32; 4], rect: [f32; 4], radius: f32, clip: [i32; 4]) {
        let cap = cut(capture, [0, 0, ctx.size[0], ctx.size[1]]);
        let scissor = cut(clip, self.cur_scissor(ctx));
        if cap[0] >= cap[2] || cap[1] >= cap[3] || scissor[0] >= scissor[2] || scissor[1] >= scissor[3] || self.offscreen[BLUR_B].res.is_null() {
            return;
        }
        let ([cw, ch], [hw, hh]) = ([(cap[2] - cap[0]) as f32, (cap[3] - cap[1]) as f32], ctx.blur_half.map(|s| s as f32));
        let ([bw, bh], [w, h]) = (self.offscreen[BLUR_B].size.map(|s| s as f32), ctx.size.map(|s| s as f32));
        let params = [
            rect[0],
            rect[1],
            rect[2],
            rect[3],
            w,
            h,
            bw,
            bh,
            0.5 / bw,
            0.5 / bh,
            (hw - 0.5) / bw,
            (hh - 0.5) / bh,
            (hw / cw) / bw,
            (hh / ch) / bh,
            cap[0] as f32,
            cap[1] as f32,
            ctx.blur_offset / bw,
            ctx.blur_offset / bh,
            radius,
            1.0,
            rect[0],
            rect[1],
            rect[2],
            rect[3],
        ];
        let (rtv, srv) = (self.cur_rtv(ctx), self.offscreen_srv(ctx.views_gpu, ctx.slot, BLUR_B));
        self.draw_post(ctx.commands, self.pso_kawase_comp, rtv, srv, [0.0, 0.0, w, h, 0.0, 1.0], scissor, &params);
        (ctx.main_bound, ctx.rtv_dirty) = (false, true);
    }

    /// Binds `post_root`, `pso`, root constants, SRV table, viewport, scissor, and RTV, and draws
    /// one 4-vertex strip quad.
    #[allow(clippy::too_many_arguments)]
    fn draw_post(&self, commands: Com, pso: Com, rtv: usize, srv_gpu: u64, viewport: [f32; 6], scissor: [i32; 4], params: &[f32; 24]) {
        // SAFETY: 30 SetGraphicsRootSignature, 25 SetPipelineState, 36
        // SetGraphicsRoot32BitConstants, 32 SetGraphicsRootDescriptorTable, 21 RSSetViewports,
        // 22 RSSetScissorRects, 46 OMSetRenderTargets, 12 DrawInstanced.
        unsafe {
            function::<unsafe extern "system" fn(Com, Com)>(commands, 30)(commands, self.post_root);
            function::<unsafe extern "system" fn(Com, Com)>(commands, 25)(commands, pso);
            function::<unsafe extern "system" fn(Com, u32, u32, *const f32, u32)>(commands, 36)(commands, 0, 24, params.as_ptr(), 0);
            function::<unsafe extern "system" fn(Com, u32, u64)>(commands, 32)(commands, 1, srv_gpu);
            function::<unsafe extern "system" fn(Com, u32, *const [f32; 6])>(commands, 21)(commands, 1, &viewport);
            function::<unsafe extern "system" fn(Com, u32, *const [i32; 4])>(commands, 22)(commands, 1, &scissor);
            function::<unsafe extern "system" fn(Com, u32, *const usize, i32, *const usize)>(commands, 46)(commands, 1, &rtv, 0, null());
            function::<unsafe extern "system" fn(Com, u32, u32, u32, u32)>(commands, 12)(commands, 4, 1, 0, 0);
        }
    }

    /// Records the frames drawn moved from state `before` to `after`: read by shaders, or back
    /// to the state shared textures are in between.
    #[cfg(feature = "video")]
    fn frames_to(&self, commands: Com, before: u32, after: u32) {
        let barriers: Vec<Barrier> = self.frames.iter().map(|frame| barrier(frame.texture, before, after)).collect();
        if barriers.is_empty() {
            return;
        }
        // SAFETY: the list's ResourceBarrier (26); each texture is alive, opened on this device.
        unsafe { function::<unsafe extern "system" fn(Com, u32, *const Barrier)>(commands, 26)(commands, barriers.len() as u32, barriers.as_ptr()) };
    }

    /// Records the list's texels copied from `slot`'s upload buffer into the textures, which are
    /// then ready for shaders.
    fn put_up(&self, commands: Com, slot: usize, list: &DrawList) {
        let Some(staging) = self.staging[slot] else { return };
        type Barriers = unsafe extern "system" fn(Com, u32, *const Barrier);
        type CopyRegion = unsafe extern "system" fn(Com, *const Place, u32, u32, u32, *const Place, *const Box3);
        let (copied, mut offset) = ([0, 1].map(|texture| list.uploads.iter().any(|upload| upload.texture == texture)), 0);
        // Ready textures go back to being copied into, where they are; new ones are so.
        let to_copy: Vec<Barrier> = (0..2).filter(|at| copied[*at] && self.readied).map(|at| barrier(self.textures[at], PIXEL_SHADER_RESOURCE, COPY_DESTINATION)).collect();
        let to_read: Vec<Barrier> = (0..2).filter(|at| copied[*at] || !self.readied).map(|at| barrier(self.textures[at], COPY_DESTINATION, PIXEL_SHADER_RESOURCE)).collect();
        // SAFETY: the list's ResourceBarrier (26) and CopyTextureRegion (16): each footprint
        // lies in the buffer as `prepare` wrote it, each place in its texture.
        unsafe {
            if !to_copy.is_empty() {
                function::<Barriers>(commands, 26)(commands, to_copy.len() as u32, to_copy.as_ptr());
            }
            for upload in &list.uploads {
                let ([x, y, width, height], pitch) = (upload.at.map(|side| side as u32), (upload.at[2] as usize * 4).next_multiple_of(PITCH));
                let to = Place { resource: self.textures[upload.texture as usize], kind: 0, offset: 0, footprint: [0; 5] };
                let from = Place { resource: staging.buffer, kind: 1, offset: offset as u64, footprint: [B8G8R8A8_UNORM, width, height, 1, pitch as u32] };
                function::<CopyRegion>(commands, 16)(commands, &to, x, y, 0, &from, null());
                offset = (offset + pitch * height as usize).next_multiple_of(2 * PITCH);
            }
            if !to_read.is_empty() {
                function::<Barriers>(commands, 26)(commands, to_read.len() as u32, to_read.as_ptr());
            }
        }
    }

    /// Notes that what `record` recorded was run: the textures are ready for shaders.
    pub(crate) fn ran(&mut self) {
        self.readied = true;
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        let all = [
            self.pipeline,
            self.root,
            self.pso_kawase_down,
            self.pso_kawase_up,
            self.pso_kawase_comp,
            self.pso_composite,
            self.post_root,
            self.views,
            self.targets,
            self.textures[0],
            self.textures[1],
        ];
        // SAFETY: each is held once, by this pipeline; the device is done with them.
        unsafe {
            all.into_iter().for_each(|object| release(object));
            self.staging.into_iter().chain(self.quads).flatten().for_each(|written| release(written.buffer));
            self.offscreen.into_iter().for_each(|off| release(off.res));
            self.retired.iter_mut().flat_map(|list| list.drain(..)).for_each(|old| release(old));
        }
    }
}

/// Dual-source blend (main quad pipeline): `ONE, INV_SRC1_COLOR` / `ONE, INV_SRC1_ALPHA`.
const DUAL_SOURCE_BLEND: TargetBlend =
    TargetBlend { enable: 1, logic_enable: 0, source: 2, destination: 17, operation: 1, source_alpha: 2, destination_alpha: 19, operation_alpha: 1, logic: 4, write_mask: 0xf };
/// Blend disabled (intermediate Kawase downsample and upsample passes).
const NO_BLEND: TargetBlend = TargetBlend { enable: 0, logic_enable: 0, source: 2, destination: 1, operation: 1, source_alpha: 2, destination_alpha: 1, operation_alpha: 1, logic: 4, write_mask: 0xf };
/// Standard premultiplied alpha blend (`ONE, INV_SRC_ALPHA`): `PopLayer` and `CompositeBlur`.
const PREMUL_BLEND: TargetBlend =
    TargetBlend { enable: 1, logic_enable: 0, source: 2, destination: 6, operation: 1, source_alpha: 2, destination_alpha: 6, operation_alpha: 1, logic: 4, write_mask: 0xf };

/// Creates a graphics pipeline state for triangle strips with no culling, no depth, and `target`
/// blend configuration.
fn pipeline_with_blend(device: Com, root: Com, vertex: &[u32], pixel: &[u32], target: TargetBlend) -> Option<Com> {
    let none = Bytecode { code: null(), size: 0 };
    let shaders = [Bytecode { code: vertex.as_ptr(), size: vertex.len() * 4 }, Bytecode { code: pixel.as_ptr(), size: pixel.len() * 4 }, none, none, none];
    let described = PipelineDescription {
        root,
        shaders,
        stream_output: StreamOutput { declarations: null(), count: 0, strides: null(), stride_count: 0, rasterized: 0 },
        alpha_to_coverage: 0,
        independent_blend: 0,
        targets: [target; 8],
        sample_mask: u32::MAX,
        rasterizer: [3, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0],
        depth: [0, 0, 8, 0, 0xffff, 1, 1, 1, 8, 1, 1, 1, 8],
        input_layout: [0; 2],
        strip_cut: 0,
        topology: 3,
        target_count: 1,
        formats: [B8G8R8A8_UNORM, 0, 0, 0, 0, 0, 0, 0],
        depth_format: 0,
        samples: [1, 0],
        node_mask: 0,
        cached: [0; 2],
        flags: 0,
    };
    let mut made = null_mut();
    type Make = unsafe extern "system" fn(Com, *const PipelineDescription, *const [u32; 4], *mut Com) -> i32;
    // SAFETY: the device's CreateGraphicsPipelineState (10); the description and the code it
    // points to are whole.
    (unsafe { function::<Make>(device, 10)(device, &described, &PIPELINE, &mut made) } >= 0).then_some(made)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::gpu_draw::tests::{Scene, compare};

    #[test]
    fn the_structures_are_laid_out_as_direct3d_lays_them_out() {
        assert_eq!(size_of::<PipelineDescription>(), 656);
        assert_eq!(std::mem::offset_of!(PipelineDescription, formats), 580);
        assert_eq!(size_of::<BufferView>(), 40);
        assert_eq!(std::mem::offset_of!(BufferView, first), 16);
        assert_eq!(size_of::<Place>(), 48);
        assert_eq!(size_of::<Barrier>(), 32);
    }

    /// Draws `list` on WARP's Direct3D 12 in ring `slot` into a texture first filled with `under`.
    fn drawn_slot(device: &crate::gpu_d3d12::Device, pipeline: &mut Pipeline, slot: usize, size: [i32; 2], under: &[u32], list: &DrawList) -> Vec<u32> {
        crate::gpu_d3d12::tests::drawn_on_warp(device, size, under, |device, commands, picture| {
            assert!(pipeline.prepare(device, slot, list));
            pipeline.record(device, commands, slot, picture, size, list, [0, 0, size[0], size[1]]);
        })
    }

    /// Draws the scene on WARP's Direct3D 12 into a texture first filled with `under`, and
    /// reads it back.
    fn drawn(device: &crate::gpu_d3d12::Device, pipeline: &mut Pipeline, scene: &Scene, list: &DrawList) -> Vec<u32> {
        drawn_slot(device, pipeline, 0, scene.size, &scene.under, list)
    }

    /// Builds a `Scene` from a UI closure, rendered by the CPU for ground-truth comparison.
    fn custom_scene(w: f32, h: f32, scale: f32, mut build: impl FnMut(&mut crate::Ui)) -> Scene {
        let mut ui = crate::Ui::new(Box::new(crate::text::BuiltInFont), Box::new(crate::LocalClipboard::default()));
        ui.resize(crate::geom::Size { w, h }, scale);
        ui.run(&mut build);
        let cpu = crate::Surface::draw(&mut ui, 64);
        let size = [cpu.width as i32, cpu.height as i32];
        Scene { ui, size, under: vec![0xff12_3456; cpu.pixels.len()], cpu: cpu.pixels }
    }

    #[test]
    fn direct3d_12_draws_every_kind_of_thing_as_the_cpu_does() {
        let device = crate::gpu_d3d12::tests::warp();
        let mut pipeline = Pipeline::new(device.com()).expect("the shaders compile and the states are made");
        for scale in [1.0, 1.5, 2.0] {
            let (mut scene, mut list) = (Scene::new(scale), DrawList::default());
            scene.record(&mut list);
            assert!(!list.failed && !list.has_passes, "all of it on the GPU fast path");
            let gpu = drawn(&device, &mut pipeline, &scene, &list);
            pipeline.ran();
            compare(&scene, &gpu, &format!("Direct3D 12 (WARP) at {scale}"));
            scene.record(&mut list);
            let again = drawn(&device, &mut pipeline, &scene, &list);
            compare(&scene, &again, &format!("Direct3D 12 again at {scale}"));
        }
        drop(pipeline);
    }

    #[test]
    fn opacity_single_and_nested_match_cpu_on_warp_d3d12() {
        use crate::{Align, Color, Flow};
        let device = crate::gpu_d3d12::tests::warp();
        let mut pipeline = Pipeline::new(device.com()).expect("the shaders compile and the states are made");
        for scale in [1.0, 1.5] {
            // Single opacity layer with overlapping children, borders, and text over colorful backdrop.
            let mut single = custom_scene(320.0, 200.0, scale, |ui| {
                ui.el().flow(Flow::Stack).grow().fill(Color::rgb(0x203050)).open();
                ui.row().grow().open();
                ui.el().grow().fill(Color::rgb(0xd04030)).show();
                ui.el().grow().fill(Color::rgb(0x309050)).show();
                ui.close();
                ui.column().place(Align::Center).size(200.0, 120.0).pad(12.0).gap(6.0).fill(Color::WHITE).border(Color::rgb(0x102030), 2.0).radius(10.0).opacity(0.55).open();
                ui.label("Single D3D12 layer");
                ui.el().size(80.0, 28.0).fill(Color::rgb(0x2060e0)).radius(6.0).show();
                ui.close();
                ui.close();
            });
            let mut list = DrawList::default();
            single.record(&mut list);
            assert!(!list.failed && list.has_passes, "single opacity must use GPU multi-pass");
            assert!(!list.quads.iter().any(|q| q.rows[5][0] == crate::gpu_draw::PATCH), "must not fall back to CPU PATCH");
            let gpu = drawn(&device, &mut pipeline, &single, &list);
            pipeline.ran();
            compare(&single, &gpu, &format!("D3D12 single opacity at {scale}"));

            // Nested 3-deep opacity layers (`depth 0 -> 1 -> 2`).
            let mut nested = custom_scene(340.0, 220.0, scale, |ui| {
                ui.el().flow(Flow::Stack).grow().fill(Color::rgb(0xf0ead8)).open();
                ui.row().grow().open();
                ui.el().grow().fill(Color::rgb(0xc83030)).show();
                ui.el().grow().fill(Color::rgb(0x204890)).show();
                ui.close();
                ui.column().place(Align::Center).size(260.0, 170.0).pad(12.0).gap(6.0).fill(Color::rgb(0x182838)).radius(12.0).opacity(0.75).open();
                ui.label("Outer 0.75");
                ui.column().size(200.0, 105.0).pad(10.0).gap(6.0).fill(Color::WHITE).radius(8.0).opacity(0.6).open();
                ui.label("Middle 0.6");
                ui.el().size(120.0, 36.0).fill(Color::rgb(0xe8a020)).border(Color::BLACK, 2.0).radius(6.0).opacity(0.5).show();
                ui.close();
                ui.close();
                ui.close();
            });
            nested.record(&mut list);
            assert!(!list.failed && list.has_passes, "nested opacity must use GPU multi-pass");
            assert!(!list.quads.iter().any(|q| q.rows[5][0] == crate::gpu_draw::PATCH), "nested layers must not use CPU PATCH");
            let gpu = drawn(&device, &mut pipeline, &nested, &list);
            pipeline.ran();
            compare(&nested, &gpu, &format!("D3D12 nested opacity at {scale}"));
        }
        drop(pipeline);
    }

    #[test]
    fn backdrop_blur_2pass_and_4pass_match_cpu_on_warp_d3d12() {
        use crate::{Align, Color, Flow};
        let device = crate::gpu_d3d12::tests::warp();
        let mut pipeline = Pipeline::new(device.com()).expect("the shaders compile and the states are made");
        let px_at = |buf: &[u32], w: usize, x: usize, y: usize| -> [i32; 3] {
            let p = buf[y * w + x];
            [((p >> 16) & 255) as i32, ((p >> 8) & 255) as i32, (p & 255) as i32]
        };
        let render_blur = |pipeline: &mut Pipeline, blur_r: f32, shadow_r: f32| -> (Vec<u32>, [i32; 2], DrawList) {
            let mut scene = custom_scene(320.0, 200.0, 1.0, |ui| {
                ui.el().flow(Flow::Stack).grow().open();
                ui.row().grow().open();
                ui.el().grow().fill(Color::rgb(0xe02020)).show();
                ui.el().grow().fill(Color::rgb(0x2040e0)).show();
                ui.close();
                let mut card = ui.el().place(Align::Center).size(160.0, 100.0).radius(16.0).backdrop_blur(blur_r);
                if shadow_r > 0.0 {
                    card = card.shadow(shadow_r);
                }
                card.show();
                ui.close();
            });
            let mut list = DrawList::default();
            scene.record(&mut list);
            assert!(!list.failed && list.has_passes);
            assert!(list.ops.iter().any(|op| matches!(op, Op::BlurBackdrop { .. })));
            assert!(list.ops.iter().any(|op| matches!(op, Op::CompositeBlur { .. })));
            let gpu = drawn(&device, pipeline, &scene, &list);
            pipeline.ran();
            (gpu, scene.size, list)
        };

        // 1. 2-pass (`r_px = 8 <= 12`) and 4-pass (`r_px = 24 > 12`) Kawase blur over red/blue split.
        let (blur_2p, [w, h], _) = render_blur(&mut pipeline, 8.0, 0.0);
        let (blur_4p, _, _) = render_blur(&mut pipeline, 24.0, 0.0);
        let (w, cy) = (w as usize, (h / 2) as usize);
        let seam_2p = px_at(&blur_2p, w, 160, cy);
        let seam_4p = px_at(&blur_4p, w, 160, cy);
        // At the red/blue seam (x=160), both red and blue channels must be substantially blended.
        assert!(seam_2p[0] > 70 && seam_2p[0] < 190 && seam_2p[2] > 70 && seam_2p[2] < 190, "2-pass seam not blurred: {seam_2p:?}");
        assert!(seam_4p[0] > 70 && seam_4p[0] < 190 && seam_4p[2] > 70 && seam_4p[2] < 190, "4-pass seam not blurred: {seam_4p:?}");
        // 4-pass (`r=24`) must spread blue noticeably farther left of the seam than 2-pass (`r=8`).
        let off_2p = px_at(&blur_2p, w, 146, cy);
        let off_4p = px_at(&blur_4p, w, 146, cy);
        assert!(off_4p[2] > off_2p[2] + 8, "4-pass blur should spread wider than 2-pass: off_4p={off_4p:?} vs off_2p={off_2p:?}");
        // Outside the rounded corner (box is [80..240, 50..150], radius 16 -> pixel (81, 51) is outside).
        let corner_out = px_at(&blur_2p, w, 81, 51);
        assert_eq!(corner_out, [0xe0, 0x20, 0x20], "pixel outside rounded corner must keep crisp unblurred backdrop");

        // 2. Outer shadow must NOT bleed into the blurred glass interior.
        let (blur_shadow, _, _) = render_blur(&mut pipeline, 10.0, 14.0);
        let (blur_plain, _, _) = render_blur(&mut pipeline, 10.0, 0.0);
        let mut interior_max = 0i32;
        for y in 68..132 {
            for x in 98..222 {
                let (a, b) = (px_at(&blur_shadow, w, x, y), px_at(&blur_plain, w, x, y));
                for c in 0..3 {
                    interior_max = interior_max.max((a[c] - b[c]).abs());
                }
            }
        }
        assert!(interior_max <= 1, "outer shadow must not bleed into blurred glass interior (max diff {interior_max})");

        // 3. No border bleed from pooled blur textures: poison blur_a/blur_b with bright neon green
        // on a large capture, then run a smaller capture over solid dark gray `#202020`.
        let mut poison = custom_scene(500.0, 360.0, 1.0, |ui| {
            ui.el().flow(Flow::Stack).grow().fill(Color::rgb(0x00ff00)).open();
            ui.el().place(Align::Center).size(420.0, 280.0).backdrop_blur(20.0).show();
            ui.close();
        });
        let mut list = DrawList::default();
        poison.record(&mut list);
        let _ = drawn(&device, &mut pipeline, &poison, &list);
        pipeline.ran();

        let mut clean = custom_scene(200.0, 140.0, 1.0, |ui| {
            ui.el().flow(Flow::Stack).grow().fill(Color::rgb(0x202020)).open();
            ui.el().place(Align::Center).size(120.0, 80.0).radius(8.0).backdrop_blur(24.0).show();
            ui.close();
        });
        clean.record(&mut list);
        let gpu_clean = drawn(&device, &mut pipeline, &clean, &list);
        pipeline.ran();
        let max_green_leak = gpu_clean.iter().map(|&p| (((p >> 8) & 255) as i32 - 0x20).abs()).max().unwrap_or(0);
        assert!(max_green_leak <= 2, "pooled blur texture bled stale neon green into smaller capture (max diff {max_green_leak})");
        drop(pipeline);
    }

    #[test]
    fn repeated_resize_and_2slot_pipelining_offscreen_layers_never_crash() {
        use crate::{Align, Color, Flow};
        let device = crate::gpu_d3d12::tests::warp();
        let mut pipeline = Pipeline::new(device.com()).expect("the shaders compile and the states are made");
        let mut list = DrawList::default();
        let sizes = [(180.0, 120.0), (300.0, 220.0), (540.0, 320.0), (800.0, 540.0), (320.0, 200.0), (1040.0, 620.0)];
        for (frame, &(w, h)) in sizes.iter().enumerate() {
            let slot = frame % FRAMES;
            let mut scene = custom_scene(w, h, 1.0, |ui| {
                ui.el().flow(Flow::Stack).grow().fill(Color::rgb(0x283848)).open();
                ui.row().grow().open();
                ui.el().grow().fill(Color::rgb(0xd03030)).show();
                ui.el().grow().fill(Color::rgb(0x3050d0)).show();
                ui.close();
                ui.el().place(Align::Center).size(w * 0.6, h * 0.6).radius(10.0).backdrop_blur(18.0).show();
                ui.column().place(Align::Center).size(w * 0.45, h * 0.4).pad(8.0).fill(Color::WHITE).radius(8.0).opacity(0.6).open();
                ui.label("Resize stress");
                ui.close();
                ui.close();
            });
            scene.record(&mut list);
            assert!(!list.failed && list.has_passes);
            let gpu = drawn_slot(&device, &mut pipeline, slot, scene.size, &scene.under, &list);
            pipeline.ran();
            assert_eq!(gpu.len(), (scene.size[0] * scene.size[1]) as usize);
            // When growing on `slot`, old offscreen textures are deferred to `retired[1 - slot]`
            // and drained on the next `prepare` of `1 - slot`.
            if frame == 1 {
                assert!(!pipeline.retired[0].is_empty(), "growing on slot 1 must defer old resources to retired[0]");
            }
            if frame == 2 {
                assert!(pipeline.retired[0].is_empty(), "preparing slot 0 after its fence must drain retired[0]");
            }
        }
        drop(pipeline);
    }
}
