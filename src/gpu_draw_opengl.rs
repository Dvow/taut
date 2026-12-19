//! OpenGL drawing (the feature `gpu-draw`): a recorded paint (`gpu_draw::DrawList`) drawn into
//! a window's texture through a framebuffer, by OpenGL ES 3 (EGL) or OpenGL 3.3.
//!
//! - The functions are found by name through the context's loader, so nothing links to a GL
//!   library. The shaders are compiled by the driver from the source here.
//! - The quads go up into a buffer read as instanced attributes; glyphs and runs into a kept
//!   cache texture, patches and pictures into a texture of this part's.
//! - The cache and patch textures hold `0xAARRGGBB` words as they are in memory, blue first:
//!   the shaders swap red and blue as they read them. EGL's windows' textures are the same;
//!   WGL's hold red first.
//! - OpenGL 3.3 blends GDI's runs per channel (dual-source blending); OpenGL ES has no GDI runs.
//! - What it changes in the context it puts back: the program, framebuffer, vertex array,
//!   blending and the texture of unit 0. What it makes goes with the context.
use crate::functions::functions;
use crate::gpu_draw::{DrawList, MAX_LAYERS, Op, Quad, SHADING, SIDE};
use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::ptr::null;

functions!(Gl {
    glGetError: fn() -> c_uint;
    glGetIntegerv: fn(c_uint, *mut c_int);
    glClearColor: fn(f32, f32, f32, f32);
    glClear: fn(c_uint);
    glEnable: fn(c_uint);
    glDisable: fn(c_uint);
    glBlendFuncSeparate: fn(c_uint, c_uint, c_uint, c_uint);
    glViewport: fn(c_int, c_int, c_int, c_int);
    glScissor: fn(c_int, c_int, c_int, c_int);
    glActiveTexture: fn(c_uint);
    glGenTextures: fn(c_int, *mut c_uint);
    glDeleteTextures: fn(c_int, *const c_uint);
    glBindTexture: fn(c_uint, c_uint);
    glTexParameteri: fn(c_uint, c_uint, c_int);
    glTexImage2D: fn(c_uint, c_int, c_int, c_int, c_int, c_int, c_uint, c_uint, *const c_void);
    glTexSubImage2D: fn(c_uint, c_int, c_int, c_int, c_int, c_int, c_uint, c_uint, *const c_void);
    glCopyTexSubImage2D: fn(c_uint, c_int, c_int, c_int, c_int, c_int, c_int, c_int);
    glPixelStorei: fn(c_uint, c_int);
    glGenFramebuffers: fn(c_int, *mut c_uint);
    glDeleteFramebuffers: fn(c_int, *const c_uint);
    glBindFramebuffer: fn(c_uint, c_uint);
    glFramebufferTexture2D: fn(c_uint, c_uint, c_uint, c_uint, c_int);
    glCheckFramebufferStatus: fn(c_uint) -> c_uint;
    glGenBuffers: fn(c_int, *mut c_uint);
    glBindBuffer: fn(c_uint, c_uint);
    glBufferData: fn(c_uint, isize, *const c_void, c_uint);
    glBufferSubData: fn(c_uint, isize, isize, *const c_void);
    glGenVertexArrays: fn(c_int, *mut c_uint);
    glDeleteVertexArrays: fn(c_int, *const c_uint);
    glBindVertexArray: fn(c_uint);
    glEnableVertexAttribArray: fn(c_uint);
    glVertexAttribPointer: fn(c_uint, c_int, c_uint, u8, c_int, *const c_void);
    glVertexAttribDivisor: fn(c_uint, c_uint);
    glDrawArrays: fn(c_uint, c_int, c_int);
    glDrawArraysInstanced: fn(c_uint, c_int, c_int, c_int);
    glCreateShader: fn(c_uint) -> c_uint;
    glShaderSource: fn(c_uint, c_int, *const *const c_char, *const c_int);
    glCompileShader: fn(c_uint);
    glGetShaderiv: fn(c_uint, c_uint, *mut c_int);
    glDeleteShader: fn(c_uint);
    glCreateProgram: fn() -> c_uint;
    glAttachShader: fn(c_uint, c_uint);
    glLinkProgram: fn(c_uint);
    glGetProgramiv: fn(c_uint, c_uint, *mut c_int);
    glDeleteProgram: fn(c_uint);
    glUseProgram: fn(c_uint);
    glGetUniformLocation: fn(c_uint, *const c_char) -> c_int;
    glUniform1i: fn(c_int, c_int);
    glUniform4f: fn(c_int, f32, f32, f32, f32);
});

// From OpenGL's headers (gl3.h, glext.h).
const TEXTURE_2D: c_uint = 0x0DE1;
const TEXTURE0: c_uint = 0x84C0;
const RGBA: c_uint = 0x1908;
const RGBA8: c_int = 0x8058;
const UNSIGNED_BYTE: c_uint = 0x1401;
const FLOAT: c_uint = 0x1406;
const MIN_FILTER: c_uint = 0x2801;
const MAG_FILTER: c_uint = 0x2800;
const NEAREST: c_int = 0x2600;
const LINEAR: c_int = 0x2601;
const WRAP_S: c_uint = 0x2802;
const WRAP_T: c_uint = 0x2803;
const CLAMP_TO_EDGE: c_int = 0x812F;
const COLOR_BUFFER_BIT: c_uint = 0x4000;
const MAX_TEXTURE_SIZE: c_uint = 0x0D33;
const UNPACK_ROW_LENGTH: c_uint = 0x0CF2;
const UNPACK_SKIP_PIXELS: c_uint = 0x0CF4;
const UNPACK_SKIP_ROWS: c_uint = 0x0CF3;
const FRAMEBUFFER: c_uint = 0x8D40;
const COLOR_ATTACHMENT0: c_uint = 0x8CE0;
const FRAMEBUFFER_COMPLETE: c_uint = 0x8CD5;
const FRAMEBUFFER_BINDING: c_uint = 0x8CA6;
const ARRAY_BUFFER: c_uint = 0x8892;
const STREAM_DRAW: c_uint = 0x88E0;
const VERTEX_ARRAY_BINDING: c_uint = 0x85B5;
const CURRENT_PROGRAM: c_uint = 0x8B8D;
const TEXTURE_BINDING_2D: c_uint = 0x8069;
const VERTEX_SHADER: c_uint = 0x8B31;
const FRAGMENT_SHADER: c_uint = 0x8B30;
const COMPILE_STATUS: c_uint = 0x8B81;
const LINK_STATUS: c_uint = 0x8B82;
const TRIANGLE_STRIP: c_uint = 0x0005;
const BLEND: c_uint = 0x0BE2;
const SCISSOR_TEST: c_uint = 0x0C11;
const SCISSOR_BOX: c_uint = 0x0C10;
const VIEWPORT: c_uint = 0x0BA2;
const ONE: c_uint = 1;
const ONE_MINUS_SRC_ALPHA: c_uint = 0x0303;
const ONE_MINUS_SRC1_COLOR: c_uint = 0x88FA;
const ONE_MINUS_SRC1_ALPHA: c_uint = 0x88FB;

/// WGL's textures with videos' frames: frame n is texture 2 + n, red first (the decoder's
/// B8G8R8A8 as OpenGL sees it), opaque; the cache and patches as `TEXTURES` reads them.
#[cfg(all(feature = "video", windows))]
const FRAME_TEXTURES: &str = r#"
#define FRAMES
#define as_float uintBitsToFloat
uniform highp sampler2D cache;
uniform highp sampler2D patches;
uniform highp sampler2D frame0;
uniform highp sampler2D frame1;
uniform highp sampler2D frame2;
uniform highp sampler2D frame3;
vec4 texel(int which, int x, int y) {
    ivec2 at = ivec2(x, y);
    if (which == 0) {
        return texelFetch(cache, at, 0).bgra;
    } else if (which == 1) {
        return texelFetch(patches, at, 0).bgra;
    } else if (which == 2) {
        return vec4(texelFetch(frame0, at, 0).rgb, 1.0);
    } else if (which == 3) {
        return vec4(texelFetch(frame1, at, 0).rgb, 1.0);
    } else if (which == 4) {
        return vec4(texelFetch(frame2, at, 0).rgb, 1.0);
    }
    return vec4(texelFetch(frame3, at, 0).rgb, 1.0);
}
"#;

/// OpenGL ES's precisions, after its version and extensions (the frames' program's).
#[cfg(all(feature = "video", unix))]
const PRECISION: &str = "precision highp float;\nprecision highp int;\n";

/// Each quad's six rows in, its corner placed from the vertex id; what the pixels need passed
/// on unchanged.
const CORNER: &str = r#"
layout(location = 0) in vec4 place;
layout(location = 1) in vec4 shape;
layout(location = 2) in vec4 more;
layout(location = 3) in vec4 source;
layout(location = 4) in vec4 color;
layout(location = 5) in vec4 kind;
flat out vec4 shape_of_quad;
flat out vec4 more_of_quad;
flat out vec4 source_of_quad;
flat out vec4 color_of_quad;
flat out float kind_of_quad;
void main() {
    vec2 p = vec2((gl_VertexID & 1) != 0 ? place.z : place.x, (gl_VertexID & 2) != 0 ? place.w : place.y);
    gl_Position = vec4(p.x / kind.z * 2.0 - 1.0, p.y / kind.w * 2.0 - 1.0, 0.0, 1.0);
    shape_of_quad = shape;
    more_of_quad = more;
    source_of_quad = source;
    color_of_quad = color;
    kind_of_quad = kind.x;
}
"#;

/// The textures, read red first.
const TEXTURES: &str = r#"
#define as_float uintBitsToFloat
uniform highp sampler2D cache;
uniform highp sampler2D patches;
vec4 texel(int which, int x, int y) {
    if (which == 0) {
        return texelFetch(cache, ivec2(x, y), 0).bgra;
    }
    return texelFetch(patches, ivec2(x, y), 0).bgra;
}
"#;

/// Each pixel: what `SHADING` gives; with dual-source blending (OpenGL 3.3, WGL's windows,
/// whose textures hold red first) also how much of each channel it covers, else blue first.
const PIXEL: &str = r#"
flat in vec4 shape_of_quad;
flat in vec4 more_of_quad;
flat in vec4 source_of_quad;
flat in vec4 color_of_quad;
flat in float kind_of_quad;
#ifdef DUAL
layout(location = 0, index = 0) out vec4 drawn_color;
layout(location = 0, index = 1) out vec4 drawn_covers;
#else
out vec4 drawn_color;
#endif
void main() {
    vec4 covers = vec4(0.0, 0.0, 0.0, 0.0);
    vec4 shaded = shade(gl_FragCoord.xy, shape_of_quad, more_of_quad, source_of_quad, color_of_quad, kind_of_quad, covers);
#ifdef DUAL
    drawn_color = shaded;
    drawn_covers = covers;
#else
    drawn_color = shaded.bgra;
#endif
}
"#;

/// Shared vertex shader for post passes (layer composite & Dual Kawase blur): four corners
/// placed from `u0` (left, top, right, bottom) inside viewport `u1.xy` (width, height), with no
/// vertex buffer needed.
const POST_VS: &str = r#"
uniform vec4 u0;
uniform vec4 u1;
void main() {
    vec2 p = vec2((gl_VertexID & 1) != 0 ? u0.z : u0.x, (gl_VertexID & 2) != 0 ? u0.w : u0.y);
    gl_Position = vec4(p.x / u1.x * 2.0 - 1.0, p.y / u1.y * 2.0 - 1.0, 0.0, 1.0);
}
"#;

/// Dual Kawase 5-tap downsample pass; channel order is kept as stored in the FBO.
const POST_DOWN: &str = r#"
uniform highp sampler2D u_tex;
uniform vec4 u2;
uniform vec4 u3;
uniform vec4 u4;
out vec4 out_color;
void main() {
    vec2 uv = (gl_FragCoord.xy - u2.xy) * u2.zw;
    vec2 d = u4.xy;
    vec4 c = texture(u_tex, clamp(uv, u3.xy, u3.zw)) * 4.0;
    c += texture(u_tex, clamp(uv - d, u3.xy, u3.zw));
    c += texture(u_tex, clamp(uv + d, u3.xy, u3.zw));
    c += texture(u_tex, clamp(uv + vec2(d.x, -d.y), u3.xy, u3.zw));
    c += texture(u_tex, clamp(uv + vec2(-d.x, d.y), u3.xy, u3.zw));
    out_color = c * 0.125;
}
"#;

/// Dual Kawase 8-tap upsample pass, with rounded-rectangle SDF AA when `u4.w > 0.5`
/// (`Op::CompositeBlur`); channel order is kept as stored in the FBO.
const POST_UP: &str = r#"
uniform highp sampler2D u_tex;
uniform vec4 u2;
uniform vec4 u3;
uniform vec4 u4;
uniform vec4 u5;
out vec4 out_color;
float inside_of(vec2 p, vec4 r, float radius) {
    float dx = max(r.x + radius - p.x, p.x - (r.z - radius));
    float dy = max(r.y + radius - p.y, p.y - (r.w - radius));
    if (dx > 0.0 && dy > 0.0) {
        return clamp(radius - sqrt(dx * dx + dy * dy) + 0.5, 0.0, 1.0);
    }
    return 1.0;
}
void main() {
    vec2 uv = (gl_FragCoord.xy - u2.xy) * u2.zw;
    vec2 d = u4.xy;
    vec4 c = texture(u_tex, clamp(uv + vec2(-d.x * 2.0, 0.0), u3.xy, u3.zw));
    c += texture(u_tex, clamp(uv + vec2(-d.x, d.y), u3.xy, u3.zw)) * 2.0;
    c += texture(u_tex, clamp(uv + vec2(0.0, d.y * 2.0), u3.xy, u3.zw));
    c += texture(u_tex, clamp(uv + vec2(d.x, d.y), u3.xy, u3.zw)) * 2.0;
    c += texture(u_tex, clamp(uv + vec2(d.x * 2.0, 0.0), u3.xy, u3.zw));
    c += texture(u_tex, clamp(uv + vec2(d.x, -d.y), u3.xy, u3.zw)) * 2.0;
    c += texture(u_tex, clamp(uv + vec2(0.0, -d.y * 2.0), u3.xy, u3.zw));
    c += texture(u_tex, clamp(uv + vec2(-d.x, -d.y), u3.xy, u3.zw)) * 2.0;
    vec4 out_c = c * (1.0 / 12.0);
    if (u4.w > 0.5) {
        float cover = u4.z > 0.0 ? floor(inside_of(gl_FragCoord.xy, u5, u4.z) * 255.0) / 255.0 : 1.0;
        out_c *= cover;
    }
    out_color = out_c;
}
"#;

/// Offscreen opacity-layer composite pass (`Op::PopLayer`): premultiplied sample scaled by `u4.z`.
const POST_COMP: &str = r#"
uniform highp sampler2D u_tex;
uniform vec4 u2;
uniform vec4 u4;
out vec4 out_color;
void main() {
    vec2 uv = (gl_FragCoord.xy - u2.xy) * u2.zw;
    out_color = texture(u_tex, uv) * u4.z;
}
"#;

/// A pooled offscreen RGBA8 color target (texture + framebuffer), sized in multiples of 256.
struct Offscreen {
    fbo: c_uint,
    tex: c_uint,
    size: [c_int; 2],
}

/// One post-processing shader program and its cached `u0..u5` uniform locations.
#[derive(Clone, Copy, Default)]
struct PostProg {
    program: c_uint,
    u: [c_int; 6],
}

/// What a context draws with: its functions, program, vertex array and the quads' buffer (room
/// for `room`), the cache and patch textures, the framebuffer drawing into a window's texture,
/// pooled offscreen layers and blur ping-pong targets, and whether GDI's runs blend per channel.
pub(crate) struct Pipeline {
    gl: Gl,
    program: c_uint,
    array: c_uint,
    buffer: c_uint,
    room: usize,
    textures: [c_uint; 2],
    frame: c_uint,
    dual: bool,
    post_vao: c_uint,
    post_down: PostProg,
    post_up: PostProg,
    post_comp: PostProg,
    layers: [Option<Offscreen>; MAX_LAYERS],
    blur_a: Option<Offscreen>,
    blur_b: Option<Offscreen>,
    blur_offset: f32,
    quad_base: u32,
    max_tex: c_int,
    /// What draws videos' frames from the decoder's buffers, where EGL imports them
    /// (`video_opengl`; WGL's are given by `gpu_opengl_windows`), and the program that reads
    /// them: made when a part first has frames (0 before; `FAILED` where it didn't compile).
    #[cfg(all(feature = "video", unix))]
    pub(crate) frames: Option<Box<crate::video_opengl::Frames>>,
    #[cfg(all(feature = "video", any(unix, windows)))]
    framing: c_uint,
}

/// A program that could not be made: nothing is drawn with it, and it isn't tried again.
#[cfg(all(feature = "video", any(unix, windows)))]
const FAILED: c_uint = c_uint::MAX;

impl std::fmt::Debug for Pipeline {
    #[inline]
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pipeline").field("room", &self.room).field("dual", &self.dual).finish_non_exhaustive()
    }
}

impl Pipeline {
    /// What the current context draws with, its functions found by `find`: OpenGL ES 3 (EGL's),
    /// or with `desktop` OpenGL 3.3 core (WGL's: windows' textures red first, GDI's runs blended
    /// per channel). Nothing where any part can't be made.
    pub(crate) fn new(find: &mut dyn FnMut(&CStr) -> *const c_void, desktop: bool) -> Option<Pipeline> {
        let gl = Gl::load(find).ok()?;
        let post_head = if desktop { "#version 330 core\n" } else { "#version 300 es\nprecision highp float;\nprecision highp int;\n" };
        let head = if desktop { "#version 330 core\n#define DUAL\n" } else { post_head };
        let corner = format!("{head}{CORNER}\0");
        let pixel = format!("{head}{TEXTURES}{SHADING}{PIXEL}\0");
        let mut made = Pipeline {
            program: 0,
            array: 0,
            buffer: 0,
            room: 0,
            textures: [0; 2],
            frame: 0,
            dual: desktop,
            post_vao: 0,
            post_down: PostProg::default(),
            post_up: PostProg::default(),
            post_comp: PostProg::default(),
            layers: [const { None }; MAX_LAYERS],
            blur_a: None,
            blur_b: None,
            blur_offset: 1.0,
            quad_base: 0,
            max_tex: 0,
            gl,
            #[cfg(all(feature = "video", unix))]
            frames: None,
            #[cfg(all(feature = "video", any(unix, windows)))]
            framing: 0,
        };
        made.program = made.program(&corner, &pixel);
        let post_vs = format!("{post_head}{POST_VS}\0");
        made.post_down = made.post_prog(&post_vs, &format!("{post_head}{POST_DOWN}\0"));
        made.post_up = made.post_prog(&post_vs, &format!("{post_head}{POST_UP}\0"));
        made.post_comp = made.post_prog(&post_vs, &format!("{post_head}{POST_COMP}\0"));
        let gl = &made.gl;
        // SAFETY: OpenGL's documented calls on the current context; the names end in zeros.
        unsafe {
            (gl.glGetIntegerv)(MAX_TEXTURE_SIZE, &mut made.max_tex);
            (gl.glGenVertexArrays)(1, &mut made.array);
            (gl.glGenVertexArrays)(1, &mut made.post_vao);
            (gl.glGenBuffers)(1, &mut made.buffer);
            (gl.glGenFramebuffers)(1, &mut made.frame);
            (gl.glGenTextures)(2, made.textures.as_mut_ptr());
            for texture in made.textures {
                (gl.glBindTexture)(TEXTURE_2D, texture);
                (gl.glTexParameteri)(TEXTURE_2D, MIN_FILTER, NEAREST);
                (gl.glTexParameteri)(TEXTURE_2D, MAG_FILTER, NEAREST);
                (gl.glTexImage2D)(TEXTURE_2D, 0, RGBA8, SIDE, SIDE, 0, RGBA, UNSIGNED_BYTE, null());
            }
            (gl.glBindTexture)(TEXTURE_2D, 0);
            (gl.glBindVertexArray)(made.array);
            (gl.glBindBuffer)(ARRAY_BUFFER, made.buffer);
            for row in 0..6 {
                (gl.glEnableVertexAttribArray)(row);
                (gl.glVertexAttribPointer)(row, 4, FLOAT, 0, size_of::<Quad>() as c_int, (row as usize * 16) as *const c_void);
                (gl.glVertexAttribDivisor)(row, 1);
            }
            (gl.glBindVertexArray)(0);
            if made.program != 0 {
                let mut before = 0;
                (gl.glGetIntegerv)(CURRENT_PROGRAM, &mut before);
                (gl.glUseProgram)(made.program);
                (gl.glUniform1i)((gl.glGetUniformLocation)(made.program, c"cache".as_ptr()), 0);
                (gl.glUniform1i)((gl.glGetUniformLocation)(made.program, c"patches".as_ptr()), 1);
                (gl.glUseProgram)(before as c_uint);
            }
            let fine = (gl.glGetError)() == 0;
            let post_ok = made.post_down.program != 0 && made.post_up.program != 0 && made.post_comp.program != 0;
            (fine && made.program != 0 && post_ok).then_some(made)
        }
    }

    /// Compiles one post-processing program, binds its `u_tex` sampler to unit 0, and caches
    /// uniform locations `u0..u5` while preserving `CURRENT_PROGRAM`.
    fn post_prog(&self, corner: &str, pixel: &str) -> PostProg {
        let program = self.program(corner, pixel);
        if program == 0 {
            return PostProg::default();
        }
        let (gl, mut before, mut u) = (&self.gl, 0, [-1; 6]);
        let names = [c"u0", c"u1", c"u2", c"u3", c"u4", c"u5"];
        // SAFETY: OpenGL's documented calls on the current context; the names end in zeros.
        unsafe {
            (gl.glGetIntegerv)(CURRENT_PROGRAM, &mut before);
            (gl.glUseProgram)(program);
            let tex = (gl.glGetUniformLocation)(program, c"u_tex".as_ptr());
            if tex >= 0 {
                (gl.glUniform1i)(tex, 0);
            }
            for (slot, name) in u.iter_mut().zip(names) {
                *slot = (gl.glGetUniformLocation)(program, name.as_ptr());
            }
            (gl.glUseProgram)(before as c_uint);
        }
        PostProg { program, u }
    }

    /// The program of the two shaders' sources (each ending in a zero); 0 where they don't
    /// compile or link.
    fn program(&self, corner: &str, pixel: &str) -> c_uint {
        let (gl, mut linked) = (&self.gl, 0);
        let shaders = [(VERTEX_SHADER, corner), (FRAGMENT_SHADER, pixel)].map(|(kind, source)| self.shader(kind, source));
        // SAFETY: OpenGL's documented calls on the current context.
        unsafe {
            let program = (gl.glCreateProgram)();
            shaders.iter().for_each(|shader| (gl.glAttachShader)(program, *shader));
            (gl.glLinkProgram)(program);
            (gl.glGetProgramiv)(program, LINK_STATUS, &mut linked);
            shaders.iter().for_each(|shader| (gl.glDeleteShader)(*shader));
            if linked == 0 || shaders.contains(&0) {
                (gl.glDeleteProgram)(program);
                return 0;
            }
            program
        }
    }

    /// A compiled shader of `source` (ending in a zero); 0 where it didn't compile.
    fn shader(&self, kind: c_uint, source: &str) -> c_uint {
        let (gl, mut compiled) = (&self.gl, 0);
        // SAFETY: as above; the source ends in a zero.
        unsafe {
            let shader = (gl.glCreateShader)(kind);
            (gl.glShaderSource)(shader, 1, &source.as_ptr().cast(), null());
            (gl.glCompileShader)(shader);
            (gl.glGetShaderiv)(shader, COMPILE_STATUS, &mut compiled);
            if compiled != 0 { shader } else { 0 }
        }
    }

    /// Draws `list` into `texture` (a window's, `size` pixels, rows from the top), inside `area`
    /// (left, top, right, bottom): its texels put in first. The context is current; what this
    /// changes in it is put back. Says whether OpenGL took it all.
    pub(crate) fn draw(&mut self, texture: c_uint, size: [c_int; 2], list: &DrawList, area: [c_int; 4]) -> bool {
        let kept = self.kept();
        self.put_up(list);
        let gl = &self.gl;
        // SAFETY: OpenGL's documented calls on the current context, with its own framebuffer.
        let complete = unsafe {
            (gl.glBindFramebuffer)(FRAMEBUFFER, self.frame);
            (gl.glFramebufferTexture2D)(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, texture, 0);
            (gl.glCheckFramebufferStatus)(FRAMEBUFFER) == FRAMEBUFFER_COMPLETE
        };
        #[cfg(all(feature = "video", unix))]
        let complete = complete && self.ready_frames(list);
        let drawn = if !complete {
            false
        } else if !list.has_passes {
            if !list.quads.is_empty() {
                self.upload_quads(list);
                self.draw_quads(list, 0, list.quads.len() as u32, size, area);
            }
            true
        } else {
            self.run_passes(list, size, area)
        };
        self.put_back(kept);
        // SAFETY: as above.
        drawn && unsafe { (self.gl.glGetError)() } == 0
    }

    /// Readies the list's videos' frames for the shaders (see `video_opengl`), their program
    /// made the first time: whether they are, or it has none. Where that program can't be made,
    /// the context refuses frames.
    #[cfg(all(feature = "video", unix))]
    fn ready_frames(&mut self, list: &DrawList) -> bool {
        if !list.frames.is_empty() && self.framing == 0 {
            self.framing = self.framing_program();
        }
        let Some(frames) = self.frames.as_mut() else { return list.frames.is_empty() };
        if list.frames.is_empty() {
            return frames.ready(&[]);
        }
        if self.framing == FAILED {
            return frames.refuse();
        }
        // SAFETY: OpenGL's documented call on the current context (`put_back` puts back the
        // program that was).
        unsafe { (self.gl.glUseProgram)(self.framing) };
        frames.ready(&list.frames)
    }

    /// Whether this context refuses videos' frames (it can't draw them, or one could not be
    /// imported): from then on its parts draw them read back.
    #[cfg(all(feature = "video", unix))]
    pub(crate) fn refuses_frames(&self) -> bool {
        self.frames.as_ref().is_none_or(|frames| frames.refused())
    }

    /// The program that draws videos' frames too, its samplers told their units; `FAILED`
    /// where it can't be made.
    #[cfg(all(feature = "video", unix))]
    fn framing_program(&mut self) -> c_uint {
        use crate::video_opengl::{EXTENSION, textures};
        let corner = format!("#version 300 es\n{PRECISION}{CORNER}\0");
        let pixel = format!("#version 300 es\n{EXTENSION}{PRECISION}{}{SHADING}{PIXEL}\0", textures());
        let (made, gl) = (self.program(&corner, &pixel), &self.gl);
        let Some(frames) = self.frames.as_mut().filter(|_| made != 0) else { return FAILED };
        // SAFETY: OpenGL's documented calls on the current context; the names end in zeros.
        unsafe {
            (gl.glUseProgram)(made);
            (gl.glUniform1i)((gl.glGetUniformLocation)(made, c"cache".as_ptr()), 0);
            (gl.glUniform1i)((gl.glGetUniformLocation)(made, c"patches".as_ptr()), 1);
        }
        frames.learn(made);
        made
    }

    /// `draw`, with videos' frames (`list.frames`) in WGL's textures `frames` (in order): their
    /// program made the first time, the textures on units 2 to 5 meanwhile.
    #[cfg(all(feature = "video", windows))]
    pub(crate) fn draw_with_frames(&mut self, texture: c_uint, size: [c_int; 2], list: &DrawList, area: [c_int; 4], frames: &[c_uint]) -> bool {
        if self.framing == 0 {
            self.framing = self.framing_program();
        }
        if self.framing == FAILED {
            return false;
        }
        self.bind_frames(frames);
        let drawn = self.draw(texture, size, list, area);
        self.bind_frames(&[]);
        drawn
    }

    /// WGL's program that draws videos' frames too, its samplers told their units; `FAILED`
    /// where it can't be made.
    #[cfg(all(feature = "video", windows))]
    fn framing_program(&mut self) -> c_uint {
        let head = "#version 330 core\n#define DUAL\n";
        let (corner, pixel) = (format!("{head}{CORNER}\0"), format!("{head}{FRAME_TEXTURES}{SHADING}{PIXEL}\0"));
        let (made, gl) = (self.program(&corner, &pixel), &self.gl);
        if made == 0 {
            return FAILED;
        }
        let units = [c"cache", c"patches", c"frame0", c"frame1", c"frame2", c"frame3"];
        // SAFETY: OpenGL's documented calls on the current context; the names end in zeros.
        unsafe {
            (gl.glUseProgram)(made);
            units.iter().enumerate().for_each(|(unit, name)| (gl.glUniform1i)((gl.glGetUniformLocation)(made, name.as_ptr()), unit as c_int));
        }
        made
    }

    /// Binds `frames` to units 2 to 5, and nothing to those left.
    #[cfg(all(feature = "video", windows))]
    fn bind_frames(&self, frames: &[c_uint]) {
        let gl = &self.gl;
        // SAFETY: OpenGL's documented calls on the current context; each texture is alive.
        unsafe {
            for unit in 0..4 {
                (gl.glActiveTexture)(TEXTURE0 + 2 + unit as c_uint);
                (gl.glBindTexture)(TEXTURE_2D, frames.get(unit).copied().unwrap_or(0));
            }
            (gl.glActiveTexture)(TEXTURE0);
        }
    }

    /// The program a part is drawn with: the one reading frames where it has any.
    fn program_for(&self, list: &DrawList) -> c_uint {
        #[cfg(all(feature = "video", any(unix, windows)))]
        if !list.frames.is_empty() {
            return self.framing;
        }
        #[cfg(not(all(feature = "video", any(unix, windows))))]
        let _ = list;
        self.program
    }

    /// What drawing changes in the context, as it is: the program, framebuffer, vertex array,
    /// unit 0's texture, the scissor test, the scissor box, the viewport.
    fn kept(&self) -> [c_int; 13] {
        let (gl, mut kept) = (&self.gl, [0; 13]);
        // SAFETY: OpenGL's documented queries on the current context, each into room for it.
        unsafe {
            (gl.glActiveTexture)(TEXTURE0);
            let names = [CURRENT_PROGRAM, FRAMEBUFFER_BINDING, VERTEX_ARRAY_BINDING, TEXTURE_BINDING_2D, SCISSOR_TEST];
            names.iter().zip(&mut kept).for_each(|(name, room)| (gl.glGetIntegerv)(*name, room));
            (gl.glGetIntegerv)(SCISSOR_BOX, kept[5..9].as_mut_ptr());
            (gl.glGetIntegerv)(VIEWPORT, kept[9..13].as_mut_ptr());
        }
        kept
    }

    /// Puts back what `kept` took.
    fn put_back(&self, kept: [c_int; 13]) {
        let gl = &self.gl;
        // SAFETY: OpenGL's documented calls on the current context, with what it said before.
        unsafe {
            (gl.glDisable)(BLEND);
            (gl.glBindFramebuffer)(FRAMEBUFFER, self.frame);
            (gl.glFramebufferTexture2D)(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, 0, 0);
            (gl.glBindFramebuffer)(FRAMEBUFFER, kept[1] as c_uint);
            (gl.glBindVertexArray)(kept[2] as c_uint);
            (gl.glUseProgram)(kept[0] as c_uint);
            (gl.glActiveTexture)(TEXTURE0);
            (gl.glBindTexture)(TEXTURE_2D, kept[3] as c_uint);
            (gl.glScissor)(kept[5], kept[6], kept[7], kept[8]);
            (gl.glViewport)(kept[9], kept[10], kept[11], kept[12]);
            if kept[4] == 0 {
                (gl.glDisable)(SCISSOR_TEST);
            }
        }
    }

    /// Puts each of `list`'s uploads into its texture.
    fn put_up(&self, list: &DrawList) {
        let gl = &self.gl;
        // SAFETY: OpenGL's documented calls on the current context. The staging holds every
        // upload's rows, each as wide as said, from its start; read straight from memory.
        unsafe {
            [UNPACK_ROW_LENGTH, UNPACK_SKIP_PIXELS, UNPACK_SKIP_ROWS].into_iter().for_each(|name| (gl.glPixelStorei)(name, 0));
            for upload in &list.uploads {
                let [x, y, width, height] = upload.at;
                (gl.glBindTexture)(TEXTURE_2D, self.textures[upload.texture as usize]);
                (gl.glTexSubImage2D)(TEXTURE_2D, 0, x, y, width, height, RGBA, UNSIGNED_BYTE, list.staging[upload.from..].as_ptr().cast());
            }
        }
    }

    /// Uploads all of `list.quads` into `self.buffer`, growing the GPU buffer if needed.
    fn upload_quads(&mut self, list: &DrawList) {
        let (gl, bytes) = (&self.gl, (list.quads.len() * size_of::<Quad>()) as isize);
        let grown = (list.quads.len() > self.room).then(|| list.quads.len().next_power_of_two().max(1024));
        // SAFETY: OpenGL's documented calls on the current context; the buffer is grown before
        // `glBufferSubData` copies `bytes` into it.
        unsafe {
            (gl.glBindBuffer)(ARRAY_BUFFER, self.buffer);
            if let Some(room) = grown {
                (gl.glBufferData)(ARRAY_BUFFER, (room * size_of::<Quad>()) as isize, null(), STREAM_DRAW);
            }
            (gl.glBufferSubData)(ARRAY_BUFFER, 0, bytes, list.quads.as_ptr().cast());
        }
        self.room = grown.unwrap_or(self.room);
    }

    /// Draws `list.quads[start..end]` into the currently bound framebuffer, `size` pixels, inside
    /// `area`, blended over what is there. Uses `glVertexAttribPointer` offsets so it works
    /// identically on OpenGL 3.3, OpenGL ES 3.0, and WebGL2 without `BaseInstance`.
    fn draw_quads(&mut self, list: &DrawList, start: u32, end: u32, size: [c_int; 2], [left, top, right, bottom]: [c_int; 4]) {
        if start >= end || left >= right || top >= bottom {
            return;
        }
        let gl = &self.gl;
        let blend = if self.dual { [ONE, ONE_MINUS_SRC1_COLOR, ONE, ONE_MINUS_SRC1_ALPHA] } else { [ONE, ONE_MINUS_SRC_ALPHA, ONE, ONE_MINUS_SRC_ALPHA] };
        let shift = self.quad_base != start;
        // SAFETY: OpenGL's documented calls on the current context; `list.quads` is already in
        // `self.buffer` with room for `end` quads.
        unsafe {
            (gl.glBindVertexArray)(self.array);
            if shift {
                self.bind_quad_base(start);
            }
            (gl.glUseProgram)(self.program_for(list));
            (gl.glActiveTexture)(TEXTURE0 + 1);
            (gl.glBindTexture)(TEXTURE_2D, self.textures[1]);
            (gl.glActiveTexture)(TEXTURE0);
            (gl.glBindTexture)(TEXTURE_2D, self.textures[0]);
            (gl.glEnable)(BLEND);
            (gl.glBlendFuncSeparate)(blend[0], blend[1], blend[2], blend[3]);
            (gl.glEnable)(SCISSOR_TEST);
            (gl.glViewport)(0, 0, size[0], size[1]);
            (gl.glScissor)(left, top, right - left, bottom - top);
            (gl.glDrawArraysInstanced)(TRIANGLE_STRIP, 0, 4, (end - start) as c_int);
            (gl.glDisable)(BLEND);
        }
        self.quad_base = start;
    }

    /// Shifts the six instanced quad vertex attribute pointers to quad index `start` on the
    /// currently bound quad VAO.
    fn bind_quad_base(&self, start: u32) {
        let (gl, base) = (&self.gl, start as usize * size_of::<Quad>());
        // SAFETY: `self.array` is bound and `self.buffer` is alive on the current context.
        unsafe {
            (gl.glBindBuffer)(ARRAY_BUFFER, self.buffer);
            for row in 0..6 {
                (gl.glVertexAttribPointer)(row, 4, FLOAT, 0, size_of::<Quad>() as c_int, (base + row as usize * 16) as *const c_void);
            }
        }
    }

    /// Executes a multi-pass `DrawList` (offscreen opacity layers and Dual Kawase backdrop blurs).
    fn run_passes(&mut self, list: &DrawList, size: [c_int; 2], area: [c_int; 4]) -> bool {
        if !list.quads.is_empty() {
            self.upload_quads(list);
        }
        let (mut ok, mut depth, mut parts) = (true, 0usize, [[0; 4]; MAX_LAYERS]);
        list.for_each_op(|op| {
            if !ok {
                return;
            }
            ok = self.run_op(list, op, size, area, &mut depth, &mut parts);
        });
        ok
    }

    /// Runs one multi-pass `Op`, updating active layer `depth` and `parts`.
    fn run_op(&mut self, list: &DrawList, op: Op, size: [c_int; 2], area: [c_int; 4], depth: &mut usize, parts: &mut [[c_int; 4]; MAX_LAYERS]) -> bool {
        match op {
            Op::Quads { start, end } => {
                let clip = if *depth == 0 { area } else { parts[*depth - 1] };
                // SAFETY: target FBO is alive for the active depth.
                unsafe { (self.gl.glBindFramebuffer)(FRAMEBUFFER, self.target_fbo(*depth)) };
                self.draw_quads(list, start, end, size, clip);
                true
            }
            Op::PushLayer { depth: d, part } => self.push_layer(d as usize, part, size, area, depth, parts),
            Op::PopLayer { depth: d, part, opacity } => self.pop_layer(d as usize, part, opacity, size, area, depth, parts),
            Op::BlurBackdrop { capture, r_px } => self.blur_backdrop(self.target_fbo(*depth), size, capture, r_px),
            Op::CompositeBlur { capture, rect, radius, clip } => {
                let clip = cut(clip, if *depth == 0 { area } else { parts[*depth - 1] });
                self.composite_blur(self.target_fbo(*depth), size, capture, rect, radius, clip);
                true
            }
        }
    }

    /// The framebuffer bound for layer nesting `depth` (0 = window FBO, `d > 0` = `layers[d - 1]`).
    #[inline]
    fn target_fbo(&self, depth: usize) -> c_uint {
        if depth == 0 { self.frame } else { self.layers[depth - 1].as_ref().map_or(self.frame, |layer| layer.fbo) }
    }

    /// Ensures pooled offscreen target `slot` is at least `min_size`, rounded up to multiples of 256.
    fn ensure_offscreen(gl: &Gl, max_tex: c_int, slot: &mut Option<Offscreen>, min_size: [c_int; 2]) -> bool {
        let mut want = [round_256(min_size[0]), round_256(min_size[1])];
        if max_tex > 0 {
            if min_size[0] > max_tex || min_size[1] > max_tex {
                return false;
            }
            want = [want[0].min(max_tex), want[1].min(max_tex)];
        }
        if slot.as_ref().is_some_and(|off| off.size[0] >= want[0] && off.size[1] >= want[1]) {
            return true;
        }
        if let Some(old) = slot.take() {
            delete_offscreen(gl, old);
        }
        let (mut tex, mut fbo) = (0, 0);
        // SAFETY: OpenGL's documented calls on the current context.
        let ok = unsafe {
            (gl.glGenTextures)(1, &mut tex);
            (gl.glBindTexture)(TEXTURE_2D, tex);
            (gl.glTexParameteri)(TEXTURE_2D, MIN_FILTER, LINEAR);
            (gl.glTexParameteri)(TEXTURE_2D, MAG_FILTER, LINEAR);
            (gl.glTexParameteri)(TEXTURE_2D, WRAP_S, CLAMP_TO_EDGE);
            (gl.glTexParameteri)(TEXTURE_2D, WRAP_T, CLAMP_TO_EDGE);
            (gl.glTexImage2D)(TEXTURE_2D, 0, RGBA8, want[0], want[1], 0, RGBA, UNSIGNED_BYTE, null());
            (gl.glGenFramebuffers)(1, &mut fbo);
            (gl.glBindFramebuffer)(FRAMEBUFFER, fbo);
            (gl.glFramebufferTexture2D)(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, tex, 0);
            (gl.glCheckFramebufferStatus)(FRAMEBUFFER) == FRAMEBUFFER_COMPLETE && (gl.glGetError)() == 0
        };
        if !ok {
            delete_offscreen(gl, Offscreen { fbo, tex, size: want });
            return false;
        }
        *slot = Some(Offscreen { fbo, tex, size: want });
        true
    }

    /// Allocates and clears `part` in pooled offscreen layer `d` and makes it active.
    fn push_layer(&mut self, d: usize, part: [c_int; 4], size: [c_int; 2], area: [c_int; 4], depth: &mut usize, parts: &mut [[c_int; 4]; MAX_LAYERS]) -> bool {
        if d >= MAX_LAYERS || !Self::ensure_offscreen(&self.gl, self.max_tex, &mut self.layers[d], size) {
            return false;
        }
        let clip = cut(cut(part, area), [0, 0, size[0], size[1]]);
        parts[d] = clip;
        *depth = d + 1;
        let (gl, fbo) = (&self.gl, self.layers[d].as_ref().map_or(0, |layer| layer.fbo));
        // SAFETY: `fbo` is complete on the current context; `glClear` is clipped by `glScissor`.
        unsafe {
            (gl.glBindFramebuffer)(FRAMEBUFFER, fbo);
            (gl.glEnable)(SCISSOR_TEST);
            (gl.glScissor)(clip[0], clip[1], (clip[2] - clip[0]).max(0), (clip[3] - clip[1]).max(0));
            (gl.glClearColor)(0.0, 0.0, 0.0, 0.0);
            (gl.glClear)(COLOR_BUFFER_BIT);
        }
        true
    }

    /// Composites pooled offscreen layer `d` over `part` onto its parent target scaled by `opacity`.
    #[allow(clippy::too_many_arguments)]
    fn pop_layer(&mut self, d: usize, part: [c_int; 4], opacity: f32, size: [c_int; 2], area: [c_int; 4], depth: &mut usize, parts: &[[c_int; 4]; MAX_LAYERS]) -> bool {
        if d >= MAX_LAYERS {
            return false;
        }
        *depth = d;
        let parent_fbo = self.target_fbo(d);
        let parent_clip = if d == 0 { area } else { parts[d - 1] };
        let clip = cut(cut(part, parent_clip), [0, 0, size[0], size[1]]);
        let Some(layer) = self.layers[d].as_ref() else { return false };
        if clip[0] >= clip[2] || clip[1] >= clip[3] {
            return true;
        }
        let u = [
            [clip[0] as f32, clip[1] as f32, clip[2] as f32, clip[3] as f32],
            [size[0] as f32, size[1] as f32, 0.0, 0.0],
            [0.0, 0.0, 1.0 / layer.size[0] as f32, 1.0 / layer.size[1] as f32],
            [0.0; 4],
            [0.0, 0.0, opacity, 0.0],
            [0.0; 4],
        ];
        self.draw_post(self.post_comp, parent_fbo, layer.tex, size, Some(clip), true, &u);
        true
    }

    /// Captures `capture` from `active_fbo` into `blur_a` and runs Dual Kawase blur into `blur_b`
    /// at half resolution (`[0..hw, 0..hh]`), leaving `active_fbo` bound afterwards.
    fn blur_backdrop(&mut self, active_fbo: c_uint, size: [c_int; 2], capture: [c_int; 4], r_px: u16) -> bool {
        let [cl, ct, cr, cb] = cut(capture, [0, 0, size[0], size[1]]);
        let (cw, ch) = (cr - cl, cb - ct);
        if cw <= 0 || ch <= 0 {
            return true;
        }
        let (hw, hh) = (((cw + 1) / 2).max(1), ((ch + 1) / 2).max(1));
        if !Self::ensure_offscreen(&self.gl, self.max_tex, &mut self.blur_a, [cw, ch]) || !Self::ensure_offscreen(&self.gl, self.max_tex, &mut self.blur_b, [hw, hh]) {
            return false;
        }
        let (Some(a), Some(b)) = (self.blur_a.as_ref(), self.blur_b.as_ref()) else { return false };
        let (a_fbo, a_tex, a_sz, b_fbo, b_tex, b_sz) = (a.fbo, a.tex, a.size, b.fbo, b.tex, b.size);
        let (levels, offset) = kawase_schedule(r_px, cw, ch);
        self.blur_offset = offset;
        let gl = &self.gl;
        // SAFETY: `active_fbo` holds the top-down target and `a_tex` has room for `(cw, ch)`.
        unsafe {
            (gl.glBindFramebuffer)(FRAMEBUFFER, active_fbo);
            (gl.glActiveTexture)(TEXTURE0);
            (gl.glBindTexture)(TEXTURE_2D, a_tex);
            (gl.glCopyTexSubImage2D)(TEXTURE_2D, 0, 0, 0, cl, ct, cw, ch);
        }
        let mut dims = [[cw, ch]; 5];
        for i in 1..=levels {
            dims[i] = [((dims[i - 1][0] + 1) / 2).max(1), ((dims[i - 1][1] + 1) / 2).max(1)];
        }
        for i in 1..=levels {
            let (src_tex, src_sz, dst_fbo) = if i % 2 == 1 { (a_tex, a_sz, b_fbo) } else { (b_tex, b_sz, a_fbo) };
            self.kawase_step(self.post_down, dst_fbo, src_tex, src_sz, dims[i - 1], dims[i], offset);
        }
        for i in (2..=levels).rev() {
            let (src_tex, src_sz, dst_fbo) = if i % 2 == 1 { (b_tex, b_sz, a_fbo) } else { (a_tex, a_sz, b_fbo) };
            self.kawase_step(self.post_up, dst_fbo, src_tex, src_sz, dims[i], dims[i - 1], offset);
        }
        // SAFETY: restores the active target FBO for any quads drawn before `CompositeBlur`.
        unsafe { (self.gl.glBindFramebuffer)(FRAMEBUFFER, active_fbo) };
        true
    }

    /// Runs one intermediate Kawase downsample or upsample pass (`src_dim` -> `dst_dim`, no blend).
    #[allow(clippy::too_many_arguments)]
    fn kawase_step(&self, prog: PostProg, dst_fbo: c_uint, src_tex: c_uint, src_sz: [c_int; 2], src_dim: [c_int; 2], dst_dim: [c_int; 2], offset: f32) {
        let (sw, sh) = (src_sz[0] as f32, src_sz[1] as f32);
        let (dw, dh) = (dst_dim[0] as f32, dst_dim[1] as f32);
        let u = [
            [0.0, 0.0, dw, dh],
            [dw, dh, 0.0, 0.0],
            [0.0, 0.0, (src_dim[0] as f32 / dw) / sw, (src_dim[1] as f32 / dh) / sh],
            [0.5 / sw, 0.5 / sh, (src_dim[0] as f32 - 0.5) / sw, (src_dim[1] as f32 - 0.5) / sh],
            [offset / sw, offset / sh, 0.0, 0.0],
            [0.0; 4],
        ];
        self.draw_post(prog, dst_fbo, src_tex, dst_dim, None, false, &u);
    }

    /// Final Kawase upsample + rounded-rectangle SDF composite from `blur_b` onto `active_fbo`.
    fn composite_blur(&self, active_fbo: c_uint, size: [c_int; 2], capture: [c_int; 4], rect: [f32; 4], radius: f32, clip: [c_int; 4]) {
        let [cl, ct, cr, cb] = cut(capture, [0, 0, size[0], size[1]]);
        let clip = cut(clip, [0, 0, size[0], size[1]]);
        let (cw, ch) = (cr - cl, cb - ct);
        let Some(blur) = self.blur_b.as_ref() else { return };
        if cw <= 0 || ch <= 0 || clip[0] >= clip[2] || clip[1] >= clip[3] {
            return;
        }
        let (hw, hh) = (((cw + 1) / 2).max(1) as f32, ((ch + 1) / 2).max(1) as f32);
        let (bw, bh) = (blur.size[0] as f32, blur.size[1] as f32);
        let u = [
            [rect[0].floor(), rect[1].floor(), rect[2].ceil(), rect[3].ceil()],
            [size[0] as f32, size[1] as f32, 0.0, 0.0],
            [cl as f32, ct as f32, (hw / cw as f32) / bw, (hh / ch as f32) / bh],
            [0.5 / bw, 0.5 / bh, (hw - 0.5) / bw, (hh - 0.5) / bh],
            [self.blur_offset / bw, self.blur_offset / bh, radius, 1.0],
            rect,
        ];
        self.draw_post(self.post_up, active_fbo, blur.tex, size, Some(clip), true, &u);
    }

    /// Draws one 4-vertex post-processing quad into `dst_fbo` sampling `src_tex` on unit 0.
    #[allow(clippy::too_many_arguments)]
    fn draw_post(&self, prog: PostProg, dst_fbo: c_uint, src_tex: c_uint, viewport: [c_int; 2], scissor: Option<[c_int; 4]>, blend: bool, u: &[[f32; 4]; 6]) {
        let gl = &self.gl;
        // SAFETY: OpenGL's documented calls on the current context; `prog` and `post_vao` are alive.
        unsafe {
            (gl.glBindFramebuffer)(FRAMEBUFFER, dst_fbo);
            (gl.glViewport)(0, 0, viewport[0], viewport[1]);
            if let Some([l, t, r, b]) = scissor {
                (gl.glEnable)(SCISSOR_TEST);
                (gl.glScissor)(l, t, r - l, b - t);
            } else {
                (gl.glDisable)(SCISSOR_TEST);
            }
            if blend {
                (gl.glEnable)(BLEND);
                (gl.glBlendFuncSeparate)(ONE, ONE_MINUS_SRC_ALPHA, ONE, ONE_MINUS_SRC_ALPHA);
            } else {
                (gl.glDisable)(BLEND);
            }
            (gl.glUseProgram)(prog.program);
            (gl.glActiveTexture)(TEXTURE0);
            (gl.glBindTexture)(TEXTURE_2D, src_tex);
            for (loc, val) in prog.u.into_iter().zip(u).filter(|(loc, _)| *loc >= 0) {
                (gl.glUniform4f)(loc, val[0], val[1], val[2], val[3]);
            }
            (gl.glBindVertexArray)(self.post_vao);
            (gl.glDrawArrays)(TRIANGLE_STRIP, 0, 4);
            (gl.glDisable)(BLEND);
        }
    }
}

impl Drop for Pipeline {
    /// Deletes pooled offscreen targets and post-processing objects when a GL context is current.
    fn drop(&mut self) {
        let (gl, mut max_tex) = (&self.gl, 0);
        // SAFETY: `glGetIntegerv` is a safe no-op leaving `max_tex == 0` when no context is current.
        unsafe { (gl.glGetIntegerv)(MAX_TEXTURE_SIZE, &mut max_tex) };
        if max_tex == 0 {
            return;
        }
        for slot in &mut self.layers {
            if let Some(off) = slot.take() {
                delete_offscreen(gl, off);
            }
        }
        for slot in [&mut self.blur_a, &mut self.blur_b] {
            if let Some(off) = slot.take() {
                delete_offscreen(gl, off);
            }
        }
        // SAFETY: the GL context is current; each object belongs to this pipeline.
        unsafe {
            for prog in [self.post_down.program, self.post_up.program, self.post_comp.program].into_iter().filter(|&p| p != 0) {
                (gl.glDeleteProgram)(prog);
            }
            if self.post_vao != 0 {
                (gl.glDeleteVertexArrays)(1, &self.post_vao);
            }
        }
    }
}

/// Deletes an offscreen target's framebuffer and texture on the current context.
fn delete_offscreen(gl: &Gl, off: Offscreen) {
    // SAFETY: the GL context is current; both handles belong to `off`.
    unsafe {
        if off.fbo != 0 {
            (gl.glDeleteFramebuffers)(1, &off.fbo);
        }
        if off.tex != 0 {
            (gl.glDeleteTextures)(1, &off.tex);
        }
    }
}

/// Rounds a texture dimension up to a multiple of 256 (at least 256).
#[inline]
fn round_256(n: c_int) -> c_int {
    ((n.max(1) + 255) & !255).max(256)
}

/// Intersects two `[left, top, right, bottom]` pixel rectangles.
#[inline]
fn cut(a: [c_int; 4], b: [c_int; 4]) -> [c_int; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

/// Dual Kawase pyramid depth (`1..=4`) and source-texel tap offset for blur radius `r_px` (`1..=64`).
#[inline]
fn kawase_schedule(r_px: u16, cw: c_int, ch: c_int) -> (usize, f32) {
    let r = r_px.max(1) as f32;
    let (want, offset) = match r_px {
        0..=4 => (1, (r * 0.35).clamp(0.4, 1.5)),
        5..=14 => (2, (r / 9.5).clamp(0.55, 1.5)),
        15..=32 => (3, (r / 19.5).clamp(0.75, 1.65)),
        _ => (4, (r / 39.0).clamp(0.85, 1.65)),
    };
    let (mut levels, mut w, mut h) = (1usize, ((cw + 1) / 2).max(1), ((ch + 1) / 2).max(1));
    while levels < want && (w > 2 || h > 2) {
        (levels, w, h) = (levels + 1, ((w + 1) / 2).max(1), ((h + 1) / 2).max(1));
    }
    (levels, offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_256_rounds_up_to_multiples_of_256() {
        assert_eq!(round_256(0), 256);
        assert_eq!(round_256(1), 256);
        assert_eq!(round_256(256), 256);
        assert_eq!(round_256(257), 512);
        assert_eq!(round_256(1920), 2048);
    }

    #[test]
    fn kawase_schedule_stays_bounded_and_scales_with_radius() {
        for r in 0..=64u16 {
            let (levels, offset) = kawase_schedule(r, 320, 200);
            assert!((1..=4).contains(&levels), "r={r}: levels={levels}");
            assert!(offset > 0.0 && offset <= 2.0, "r={r}: offset={offset}");
        }
        assert_eq!(kawase_schedule(64, 1, 1).0, 1);
        assert_eq!(kawase_schedule(64, 4, 4).0, 1);
        assert!(kawase_schedule(32, 320, 200).0 >= 3);
        assert_eq!(kawase_schedule(64, 320, 200).0, 4);
    }

    #[cfg(windows)]
    mod wgl_integration {
        use super::*;
        use crate::color::Color;
        use crate::geom::Size;
        use crate::gpu_draw::tests::{Scene, compare};
        use crate::surface::Surface;
        use crate::text::BuiltInFont;
        use crate::windows::sys::{CreateWindowExW, DestroyWindow, GetModuleHandleW, HANDLE};
        use crate::windows::{function_in, system_library};
        use crate::{Align, Flow, LocalClipboard, Ui};
        use std::ptr::null_mut;

        #[repr(C)]
        struct PixelFormat {
            size: u16,
            version: u16,
            flags: u32,
            bytes: [u8; 20],
            masks: [u32; 3],
        }

        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetDC(hwnd: HANDLE) -> HANDLE;
            fn ReleaseDC(hwnd: HANDLE, dc: HANDLE) -> i32;
        }
        #[link(name = "gdi32")]
        unsafe extern "system" {
            fn ChoosePixelFormat(dc: HANDLE, wanted: *const PixelFormat) -> i32;
            fn SetPixelFormat(dc: HANDLE, format: i32, wanted: *const PixelFormat) -> i32;
        }

        struct TestGl {
            hwnd: HANDLE,
            dc: HANDLE,
            ctx: HANDLE,
            lib: isize,
            make_current: unsafe extern "system" fn(HANDLE, HANDLE) -> i32,
            delete_ctx: unsafe extern "system" fn(HANDLE) -> i32,
            get_proc: unsafe extern "system" fn(*const c_char) -> *const c_void,
        }

        impl TestGl {
            fn new() -> Option<TestGl> {
                let lib = system_library("opengl32.dll");
                if lib == 0 {
                    return None;
                }
                let load = |n: &CStr| Some(function_in(lib, n)).filter(|&p| p != 0);
                let [create, delete, current, get_proc] = [c"wglCreateContext", c"wglDeleteContext", c"wglMakeCurrent", c"wglGetProcAddress"].map(load);
                let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
                unsafe {
                    let create: unsafe extern "system" fn(HANDLE) -> HANDLE = std::mem::transmute(create?);
                    let delete_ctx: unsafe extern "system" fn(HANDLE) -> i32 = std::mem::transmute(delete?);
                    let make_current: unsafe extern "system" fn(HANDLE, HANDLE) -> i32 = std::mem::transmute(current?);
                    let get_proc: unsafe extern "system" fn(*const c_char) -> *const c_void = std::mem::transmute(get_proc?);
                    let hwnd = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), 0x8000_0000, 0, 0, 1, 1, 0, 0, GetModuleHandleW(null()), null_mut());
                    let dc = GetDC(hwnd);
                    let pfd = PixelFormat { size: 40, version: 1, flags: 0x25, bytes: [0, 24, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], masks: [0; 3] };
                    let fmt = ChoosePixelFormat(dc, &pfd);
                    if fmt == 0 || SetPixelFormat(dc, fmt, &pfd) == 0 {
                        ReleaseDC(hwnd, dc);
                        DestroyWindow(hwnd);
                        return None;
                    }
                    let first = create(dc);
                    if first == 0 || make_current(dc, first) == 0 {
                        delete_ctx(first);
                        ReleaseDC(hwnd, dc);
                        DestroyWindow(hwnd);
                        return None;
                    }
                    let attribs_fn = get_proc(c"wglCreateContextAttribsARB".as_ptr());
                    let ctx = if !attribs_fn.is_null() {
                        let make_core: unsafe extern "system" fn(HANDLE, HANDLE, *const i32) -> HANDLE = std::mem::transmute(attribs_fn);
                        let attrs = [0x2091, 3, 0x2092, 3, 0x9126, 1, 0];
                        let core = make_core(dc, 0, attrs.as_ptr());
                        if core != 0 && make_current(dc, core) != 0 {
                            delete_ctx(first);
                            core
                        } else {
                            delete_ctx(core);
                            delete_ctx(first);
                            0
                        }
                    } else {
                        delete_ctx(first);
                        0
                    };
                    if ctx == 0 {
                        ReleaseDC(hwnd, dc);
                        DestroyWindow(hwnd);
                        return None;
                    }
                    Some(TestGl { hwnd, dc, ctx, lib, make_current, delete_ctx, get_proc })
                }
            }

            fn find(&self, name: &CStr) -> *const c_void {
                let p = unsafe { (self.get_proc)(name.as_ptr()) };
                if matches!(p as isize, -1..=3) { function_in(self.lib, name) as *const c_void } else { p }
            }

            fn render(&self, pipeline: &mut Pipeline, size: [c_int; 2], list: &DrawList) -> Vec<u32> {
                let read_pixels: unsafe extern "system" fn(c_int, c_int, c_int, c_int, c_uint, c_uint, *mut c_void) = unsafe { std::mem::transmute(self.find(c"glReadPixels")) };
                let (mut tex, mut fbo) = (0, 0);
                let mut out = vec![0u32; (size[0] * size[1]) as usize];
                unsafe {
                    let gl = &pipeline.gl;
                    (gl.glGenTextures)(1, &mut tex);
                    (gl.glBindTexture)(TEXTURE_2D, tex);
                    (gl.glTexParameteri)(TEXTURE_2D, MIN_FILTER, NEAREST);
                    (gl.glTexParameteri)(TEXTURE_2D, MAG_FILTER, NEAREST);
                    (gl.glTexImage2D)(TEXTURE_2D, 0, RGBA8, size[0], size[1], 0, RGBA, UNSIGNED_BYTE, null());
                    assert!(pipeline.draw(tex, size, list, [0, 0, size[0], size[1]]), "Pipeline::draw must succeed");
                    let gl = &pipeline.gl;
                    (gl.glGenFramebuffers)(1, &mut fbo);
                    (gl.glBindFramebuffer)(FRAMEBUFFER, fbo);
                    (gl.glFramebufferTexture2D)(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, tex, 0);
                    // Read as BGRA + UNSIGNED_INT_8_8_8_8_REV (`0xAARRGGBB` in memory, matching `Surface`).
                    read_pixels(0, 0, size[0], size[1], 0x80E1, 0x8367, out.as_mut_ptr().cast());
                    (gl.glBindFramebuffer)(FRAMEBUFFER, 0);
                    (gl.glDeleteFramebuffers)(1, &fbo);
                    (gl.glDeleteTextures)(1, &tex);
                }
                out
            }
        }

        impl Drop for TestGl {
            fn drop(&mut self) {
                unsafe {
                    (self.make_current)(0, 0);
                    (self.delete_ctx)(self.ctx);
                    ReleaseDC(self.hwnd, self.dc);
                    DestroyWindow(self.hwnd);
                }
            }
        }

        #[test]
        fn opengl_offscreen_opacity_layers_match_cpu() {
            let Some(ctx) = TestGl::new() else { return };
            let Some(mut pipeline) = Pipeline::new(&mut |n| ctx.find(n), true) else { return };
            let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
            ui.resize(Size { w: 240.0, h: 160.0 }, 1.0);
            ui.run(&mut |ui| {
                ui.el().flow(Flow::Stack).grow().fill(Color::rgb(0x204080)).open();
                ui.column().place(Align::Center).pad(16.0).gap(8.0).fill(Color::rgb(0xf0e8d0)).radius(10.0).opacity(0.6).open();
                ui.el().size(100.0, 28.0).fill(Color::rgb(0xd03030)).radius(6.0).show();
                ui.el().size(100.0, 28.0).fill(Color::rgb(0x209040)).radius(6.0).opacity(0.5).show();
                ui.close();
                ui.close();
            });
            let cpu = Surface::draw(&mut ui, 64);
            let size = [cpu.width as i32, cpu.height as i32];
            let mut scene = Scene { ui, size, under: vec![0; cpu.pixels.len()], cpu: cpu.pixels };
            let mut list = DrawList::default();
            scene.record(&mut list);
            assert!(list.has_passes, "opacity layers must emit multi-pass ops");
            let gpu = ctx.render(&mut pipeline, size, &list);
            compare(&scene, &gpu, "opengl nested opacity layers");
            drop(pipeline);
        }

        #[test]
        fn opengl_kawase_backdrop_blur_softens_interior_and_preserves_exterior() {
            let Some(ctx) = TestGl::new() else { return };
            let Some(mut pipeline) = Pipeline::new(&mut |n| ctx.find(n), true) else { return };
            let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
            ui.resize(Size { w: 200.0, h: 120.0 }, 1.0);
            ui.run(&mut |ui| {
                ui.el().flow(Flow::Stack).grow().open();
                ui.column().grow().open();
                ui.el().grow().fill(Color::rgb(0xe02020)).show();
                ui.el().grow().fill(Color::rgb(0x2020e0)).show();
                ui.close();
                ui.el().place(Align::Center).size(100.0, 60.0).radius(12.0).backdrop_blur(12.0).show();
                ui.close();
            });
            let size = [200, 120];
            let mut list = DrawList::default();
            list.begin(size);
            let mut canvas = crate::canvas::Canvas::recording(&mut list, size[0] as usize, size[1] as usize, (0, 0), 1.0);
            ui.paint(&mut canvas);
            assert!(list.has_passes, "backdrop_blur must emit multi-pass ops");
            let gpu = ctx.render(&mut pipeline, size, &list);
            let px = |x: usize, y: usize| gpu[y * 200 + x];
            let rgb = |c: u32| ((c >> 16) & 255, (c >> 8) & 255, c & 255);
            // Exterior pixels (outside the centered 100x60 panel [50..150, 30..90]) must stay crisp.
            assert_eq!(rgb(px(100, 10)), (0xe0, 0x20, 0x20), "top exterior must stay pure red");
            assert_eq!(rgb(px(100, 110)), (0x20, 0x20, 0xe0), "bottom exterior must stay pure blue");
            // Rounded corner outside pixel (51, 31) of radius 12 must stay crisp red.
            assert_eq!(rgb(px(51, 31)), (0xe0, 0x20, 0x20), "rounded corner exterior must stay sharp");
            // Top interior of blurred panel must remain reddish and bottom interior bluish (zero Y-flip).
            let (tr, _, tb) = rgb(px(100, 38));
            let (br, _, bb) = rgb(px(100, 82));
            assert!(tr > tb + 80, "top interior should be reddish (no Y-flip), got r={tr}, b={tb}");
            assert!(bb > br + 80, "bottom interior should be bluish (no Y-flip), got r={br}, b={bb}");
            // Horizontal seam at y = 60 inside the blurred panel must be smoothly blended purple.
            let (mr, _, mb) = rgb(px(100, 60));
            assert!(mr > 60 && mb > 60, "blurred center seam should blend red and blue, got r={mr}, b={mb}");
            // Verify Drop after context unbind does not crash.
            unsafe { (ctx.make_current)(0, 0) };
            drop(pipeline);
        }
    }
}
