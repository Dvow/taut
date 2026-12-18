//! Interactive 3D & motion showcase for taut: zero dependencies, smooth Phong-lit liquid-chrome
//! 3D sculptures, undulating 3D wave horizon, tapered centripetal Catmull-Rom cursor ribbons,
//! harmonic vector scopes, and translucent controls.
//!   cargo run --release --example showcase
#![windows_subsystem = "windows"]
use std::f32::consts::TAU;
use std::time::{Duration, Instant};
use taut::{Align, Camera, Color, Flow, Key, Length, Mesh, MeshInstance, Mods, Path, Theme, Ui, Window};

#[derive(Clone, Copy)]
struct Palette {
    name: &'static str,
    bg: Color,
    panel: Color,
    primary: Color,
    secondary: Color,
    tertiary: Color,
    highlight: Color,
    wire: Color,
}

const PALETTES: [Palette; 4] = [
    Palette {
        name: "Cyber",
        bg: Color::rgb(0x050712),
        panel: Color::rgb(0x0c1124),
        primary: Color::rgb(0x00e5ff),
        secondary: Color::rgb(0xff2bd6),
        tertiary: Color::rgb(0x7c5cff),
        highlight: Color::rgb(0xfff0b8),
        wire: Color::rgb(0x38f2ff),
    },
    Palette {
        name: "Aurora",
        bg: Color::rgb(0x040b12),
        panel: Color::rgb(0x091824),
        primary: Color::rgb(0x00f5a8),
        secondary: Color::rgb(0x00c2ff),
        tertiary: Color::rgb(0x9b5cff),
        highlight: Color::rgb(0xd8fff2),
        wire: Color::rgb(0x4dffca),
    },
    Palette {
        name: "Solar",
        bg: Color::rgb(0x110508),
        panel: Color::rgb(0x210c11),
        primary: Color::rgb(0xff6b1a),
        secondary: Color::rgb(0xff1e56),
        tertiary: Color::rgb(0xffc837),
        highlight: Color::rgb(0xfff4c4),
        wire: Color::rgb(0xff9e44),
    },
    Palette {
        name: "Synth",
        bg: Color::rgb(0x0d0418),
        panel: Color::rgb(0x19092d),
        primary: Color::rgb(0xff3c9e),
        secondary: Color::rgb(0x24e0ff),
        tertiary: Color::rgb(0xff8c42),
        highlight: Color::rgb(0xfff099),
        wire: Color::rgb(0xff77c8),
    },
];

const GRID: usize = 42;
const KNOT_SEGS: usize = 120;
const KNOT_SIDES: usize = 22;

struct Spark {
    x: f32,
    y: f32,
    vx: f32,
    vy: f32,
    age: f32,
    life: f32,
    size: f32,
    color: Color,
}

struct Ripple {
    x: f32,
    y: f32,
    age: f32,
    max_r: f32,
    color: Color,
}

struct Bokeh {
    nx: f32,
    ny: f32,
    radius: f32,
    speed: f32,
    phase: f32,
    depth: f32,
    slot: usize,
}

struct Meshes {
    terrain: Mesh,
    knot: Mesh,
    ring: Mesh,
    crystal: Mesh,
    core: Mesh,
    shard: Mesh,
    terrain_tris: Vec<[u32; 3]>,
    terrain_pts: Vec<[f32; 3]>,
    terrain_cols: Vec<Color>,
    knot_pts: Vec<[f32; 3]>,
    knot_norms: Vec<[f32; 3]>,
    knot_uv: Vec<f32>,
    knot_cols: Vec<Color>,
    total_tris: usize,
}

struct Showcase {
    meshes: Option<Meshes>,
    palette: usize,
    applied_palette: usize,
    paused: bool,
    wireframe: bool,
    waves_on: bool,
    tags_on: bool,
    auto_orbit: bool,
    controls_open: bool,
    speed: f32,
    wave_height: f32,
    sim_time: f32,
    cam_yaw: f32,
    cam_pitch: f32,
    cam_dist: f32,
    burst_energy: f32,
    burst_radius: f32,
    rng: u64,
    sparks: Vec<Spark>,
    ripples: Vec<Ripple>,
    trail: Vec<([f32; 2], f32)>,
    bokeh: Vec<Bokeh>,
    last_tick: Instant,
    fps_smooth: f32,
    frame_ms_smooth: f32,
    viewport_w: f32,
    viewport_h: f32,
}

impl Showcase {
    fn new() -> Self {
        let mut app = Self {
            meshes: None,
            palette: 0,
            applied_palette: usize::MAX,
            paused: false,
            wireframe: false,
            waves_on: true,
            tags_on: true,
            auto_orbit: true,
            controls_open: false,
            speed: 1.0,
            wave_height: 1.1,
            sim_time: 0.0,
            cam_yaw: 0.45,
            cam_pitch: 0.30,
            cam_dist: 23.5,
            burst_energy: 0.0,
            burst_radius: 0.0,
            rng: 0x9e37_79b9_7f4a_7c15,
            sparks: Vec::new(),
            ripples: Vec::new(),
            trail: Vec::new(),
            bokeh: Vec::new(),
            last_tick: Instant::now(),
            fps_smooth: 60.0,
            frame_ms_smooth: 16.6,
            viewport_w: 1280.0,
            viewport_h: 760.0,
        };
        for i in 0..14 {
            let nx = app.next_rand();
            let ny = app.next_rand();
            let radius = 24.0 + app.next_rand() * 72.0;
            let speed = 0.25 + app.next_rand() * 0.45;
            let phase = app.next_rand() * TAU;
            let depth = 0.35 + app.next_rand() * 0.9;
            app.bokeh.push(Bokeh { nx, ny, radius, speed, phase, depth, slot: i % 3 });
        }
        app
    }

    fn next_rand(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        ((self.rng >> 40) as f32) / ((1u32 << 24) as f32)
    }

    fn spawn_burst(&mut self, x: f32, y: f32, count: usize, big: bool) {
        let p = PALETTES[self.palette];
        let colors = [p.primary, p.secondary, p.tertiary, p.highlight];
        self.burst_energy = (self.burst_energy + if big { 1.5 } else { 0.7 }).min(2.0);
        self.burst_radius = 0.0;
        self.ripples.push(Ripple { x, y, age: 0.0, max_r: if big { 460.0 } else { 220.0 }, color: p.primary });
        if big {
            self.ripples.push(Ripple { x, y, age: -0.08, max_r: 340.0, color: p.secondary });
            self.ripples.push(Ripple { x, y, age: -0.16, max_r: 230.0, color: p.highlight });
        }
        for i in 0..count {
            let angle = (i as f32 / count as f32) * TAU + (self.next_rand() - 0.5) * 0.24;
            let spd = (if big { 150.0 } else { 95.0 }) + self.next_rand() * (if big { 360.0 } else { 220.0 });
            let life = 0.55 + self.next_rand() * 0.85;
            let size = (if big { 3.5 } else { 2.4 }) + self.next_rand() * 4.2;
            let color = colors[i % colors.len()];
            self.sparks.push(Spark { x, y, vx: angle.cos() * spd, vy: angle.sin() * spd, age: 0.0, life, size, color });
        }
        if self.sparks.len() > 160 {
            let drop_n = self.sparks.len() - 160;
            self.sparks.drain(..drop_n);
        }
    }
}

/// Builds a 3x4 model transform matrix: translate * Ry * Rx * Rz * scale.
fn transform_3x4(pos: [f32; 3], rot: [f32; 3], scale: f32) -> [[f32; 4]; 3] {
    let (sx, cx) = rot[0].sin_cos();
    let (sy, cy) = rot[1].sin_cos();
    let (sz, cz) = rot[2].sin_cos();
    let r00 = (cy * cz + sy * sx * sz) * scale;
    let r01 = (-cy * sz + sy * sx * cz) * scale;
    let r02 = (sy * cx) * scale;
    let r10 = (cx * sz) * scale;
    let r11 = (cx * cz) * scale;
    let r12 = (-sx) * scale;
    let r20 = (-sy * cz + cy * sx * sz) * scale;
    let r21 = (sy * sz + cy * sx * cz) * scale;
    let r22 = (cy * cx) * scale;
    [[r00, r01, r02, pos[0]], [r10, r11, r12, pos[1]], [r20, r21, r22, pos[2]]]
}

fn mul_mat3(m: &[[f32; 4]; 3], v: [f32; 3]) -> [f32; 3] {
    [m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2], m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2], m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2]]
}

fn mul_point(m: &[[f32; 4]; 3], v: [f32; 3]) -> [f32; 3] {
    let r = mul_mat3(m, v);
    [r[0] + m[0][3], r[1] + m[1][3], r[2] + m[2][3]]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm3(v: [f32; 3]) -> [f32; 3] {
    let l = dot3(v, v).sqrt().max(1e-6);
    [v[0] / l, v[1] / l, v[2] / l]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn gradient3(a: Color, b: Color, c: Color, t: f32) -> Color {
    let t = t.rem_euclid(1.0);
    if t < 1.0 / 3.0 {
        a.lerp(b, t * 3.0)
    } else if t < 2.0 / 3.0 {
        b.lerp(c, (t - 1.0 / 3.0) * 3.0)
    } else {
        c.lerp(a, (t - 2.0 / 3.0) * 3.0)
    }
}

struct KnotGeom {
    pts: Vec<[f32; 3]>,
    norms: Vec<[f32; 3]>,
    uvs: Vec<f32>,
    tris: Vec<[u32; 3]>,
}

/// High-res smooth (2, 3) torus knot with analytical surface normals for liquid-chrome shading.
fn build_torus_knot() -> KnotGeom {
    let mut pts = Vec::with_capacity(KNOT_SEGS * KNOT_SIDES);
    let mut norms = Vec::with_capacity(KNOT_SEGS * KNOT_SIDES);
    let mut uvs = Vec::with_capacity(KNOT_SEGS * KNOT_SIDES);
    let mut tris = Vec::with_capacity(KNOT_SEGS * KNOT_SIDES * 2);
    let sample = |t: f32| -> [f32; 3] {
        let r = 2.8 + 1.08 * (3.0 * t).cos();
        [r * (2.0 * t).cos(), 1.32 * (3.0 * t).sin(), r * (2.0 * t).sin()]
    };
    for i in 0..KNOT_SEGS {
        let t = (i as f32 / KNOT_SEGS as f32) * TAU;
        let c = sample(t);
        let c_next = sample(t + 0.005);
        let tang = norm3([c_next[0] - c[0], c_next[1] - c[1], c_next[2] - c[2]]);
        let up = if tang[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
        let side = norm3(cross3(tang, up));
        let binorm = cross3(side, tang);
        let u = i as f32 / KNOT_SEGS as f32;
        let tube_r = 0.62 + 0.14 * (t * 6.0).sin();
        for j in 0..KNOT_SIDES {
            let a = (j as f32 / KNOT_SIDES as f32) * TAU;
            let (sa, ca) = a.sin_cos();
            let n = norm3([side[0] * ca + binorm[0] * sa, side[1] * ca + binorm[1] * sa, side[2] * ca + binorm[2] * sa]);
            pts.push([c[0] + n[0] * tube_r, c[1] + n[1] * tube_r, c[2] + n[2] * tube_r]);
            norms.push(n);
            uvs.push(u);
        }
    }
    for i in 0..KNOT_SEGS {
        let ni = (i + 1) % KNOT_SEGS;
        for j in 0..KNOT_SIDES {
            let nj = (j + 1) % KNOT_SIDES;
            let a = (i * KNOT_SIDES + j) as u32;
            let b = (ni * KNOT_SIDES + j) as u32;
            let c = (ni * KNOT_SIDES + nj) as u32;
            let d = (i * KNOT_SIDES + nj) as u32;
            tris.push([a, b, c]);
            tris.push([a, c, d]);
        }
    }
    KnotGeom { pts, norms, uvs, tris }
}

/// Computes live per-vertex smooth Phong + Blinn-Phong specular + Fresnel iridescent chrome lighting.
fn shade_liquid_knot(m: &mut Meshes, model: &[[f32; 4]; 3], eye: [f32; 3], light1: [f32; 3], light2: [f32; 3], time: f32, pal: Palette) {
    m.knot_cols.clear();
    let l1 = norm3(light1);
    let l2 = norm3(light2);
    let ambient = pal.bg.lerp(pal.tertiary, 0.28);
    for idx in 0..m.knot_pts.len() {
        let wp = mul_point(model, m.knot_pts[idx]);
        let wn = norm3(mul_mat3(model, m.knot_norms[idx]));
        let view = norm3([eye[0] - wp[0], eye[1] - wp[1], eye[2] - wp[2]]);
        let ndv = dot3(wn, view).clamp(0.0, 1.0);
        let fresnel = (1.0 - ndv).powf(2.4);

        let diff1 = dot3(wn, l1).max(0.0);
        let diff2 = dot3(wn, l2).max(0.0);

        let h1 = norm3([l1[0] + view[0], l1[1] + view[1], l1[2] + view[2]]);
        let h2 = norm3([l2[0] + view[0], l2[1] + view[1], l2[2] + view[2]]);
        let spec1 = dot3(wn, h1).max(0.0).powi(24);
        let spec2 = dot3(wn, h2).max(0.0).powi(18);

        let shift = m.knot_uv[idx] + time * 0.14 + fresnel * 0.35;
        let base = gradient3(pal.primary, pal.secondary, pal.tertiary, shift);
        let lit = ambient.lerp(base, (0.28 + diff1 * 0.62 + diff2 * 0.35).min(1.0));
        let rimmed = lit.lerp(pal.primary.lerp(pal.highlight, 0.5), fresnel * 0.72);
        let gloss = rimmed.lerp(pal.highlight, (spec1 * 0.85 + spec2 * 0.45).min(1.0));
        m.knot_cols.push(gloss.lerp(Color::WHITE, (spec1 * 0.55).min(1.0)));
    }
}

/// Builds a sleek thin 3D orbital halo ring.
fn build_ring(segs: usize, sides: usize, major: f32, minor: f32, pal: Palette) -> (Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<Color>) {
    let mut pts = Vec::with_capacity(segs * sides);
    let mut cols = Vec::with_capacity(segs * sides);
    let mut tris = Vec::with_capacity(segs * sides * 2);
    for i in 0..segs {
        let u = i as f32 / segs as f32;
        let a = u * TAU;
        let (sa, ca) = a.sin_cos();
        let c = gradient3(pal.primary, pal.highlight, pal.secondary, u * 2.0);
        for j in 0..sides {
            let b = (j as f32 / sides as f32) * TAU;
            let (sb, cb) = b.sin_cos();
            let r = major + minor * cb;
            pts.push([r * ca, minor * sb, r * sa]);
            cols.push(c);
        }
    }
    for i in 0..segs {
        let ni = (i + 1) % segs;
        for j in 0..sides {
            let nj = (j + 1) % sides;
            let a = (i * sides + j) as u32;
            let b = (ni * sides + j) as u32;
            let c = (ni * sides + nj) as u32;
            let d = (i * sides + nj) as u32;
            tris.push([a, b, c]);
            tris.push([a, c, d]);
        }
    }
    (pts, tris, cols)
}

/// Builds an elongated faceted crystal mesh.
fn build_crystal(rings: usize, pal: Palette) -> (Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<Color>) {
    let mut pts = Vec::with_capacity(rings + 2);
    let mut cols = Vec::with_capacity(rings + 2);
    let mut tris = Vec::with_capacity(rings * 2);
    pts.push([0.0, 1.55, 0.0]);
    cols.push(pal.highlight);
    pts.push([0.0, -1.55, 0.0]);
    cols.push(pal.tertiary);
    for i in 0..rings {
        let a = (i as f32 / rings as f32) * TAU;
        pts.push([a.cos() * 0.82, 0.0, a.sin() * 0.82]);
        cols.push(pal.primary.lerp(pal.secondary, i as f32 / rings as f32));
    }
    for i in 0..rings {
        let a = (2 + i) as u32;
        let b = (2 + (i + 1) % rings) as u32;
        tris.push([0, b, a]);
        tris.push([1, a, b]);
    }
    (pts, tris, cols)
}

/// Builds a subdivided geodesic icosphere (80 triangles) for the glowing inner core.
fn build_geodesic(pal: Palette) -> (Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<Color>) {
    let phi = (1.0 + 5.0f32.sqrt()) * 0.5;
    let base_pts: Vec<[f32; 3]> = [
        [-1.0, phi, 0.0],
        [1.0, phi, 0.0],
        [-1.0, -phi, 0.0],
        [1.0, -phi, 0.0],
        [0.0, -1.0, phi],
        [0.0, 1.0, phi],
        [0.0, -1.0, -phi],
        [0.0, 1.0, -phi],
        [phi, 0.0, -1.0],
        [phi, 0.0, 1.0],
        [-phi, 0.0, -1.0],
        [-phi, 0.0, 1.0],
    ]
    .into_iter()
    .map(norm3)
    .collect();
    let base_tris: [[usize; 3]; 20] = [
        [0, 11, 5],
        [0, 5, 1],
        [0, 1, 7],
        [0, 7, 10],
        [0, 10, 11],
        [1, 5, 9],
        [5, 11, 4],
        [11, 10, 2],
        [10, 7, 6],
        [7, 1, 8],
        [3, 9, 4],
        [3, 4, 2],
        [3, 2, 6],
        [3, 6, 8],
        [3, 8, 9],
        [4, 9, 5],
        [2, 4, 11],
        [6, 2, 10],
        [8, 6, 7],
        [9, 8, 1],
    ];
    let mut pts = base_pts;
    let mut tris = Vec::with_capacity(80);
    let mid = |a: [f32; 3], b: [f32; 3]| norm3([a[0] + b[0], a[1] + b[1], a[2] + b[2]]);
    for [a, b, c] in base_tris {
        let ab = pts.len() as u32;
        pts.push(mid(pts[a], pts[b]));
        let bc = pts.len() as u32;
        pts.push(mid(pts[b], pts[c]));
        let ca = pts.len() as u32;
        pts.push(mid(pts[c], pts[a]));
        let (a, b, c) = (a as u32, b as u32, c as u32);
        tris.extend([[a, ab, ca], [b, bc, ab], [c, ca, bc], [ab, bc, ca]]);
    }
    let cols = pts.iter().map(|p| pal.secondary.lerp(pal.highlight, (p[1] * 0.5 + 0.5).clamp(0.0, 1.0))).collect();
    (pts, tris, cols)
}

fn terrain_topology() -> Vec<[u32; 3]> {
    let mut tris = Vec::with_capacity((GRID - 1) * (GRID - 1) * 2);
    for z in 0..(GRID - 1) {
        for x in 0..(GRID - 1) {
            let a = (z * GRID + x) as u32;
            let b = a + 1;
            let c = a + GRID as u32;
            let d = c + 1;
            tris.push([a, c, b]);
            tris.push([b, c, d]);
        }
    }
    tris
}

fn fill_terrain(pts: &mut Vec<[f32; 3]>, cols: &mut Vec<Color>, time: f32, amp: f32, burst: f32, burst_r: f32, pal: Palette) {
    pts.clear();
    cols.clear();
    let span = 44.0;
    let half = span * 0.5;
    let step = span / (GRID - 1) as f32;
    for gz in 0..GRID {
        let z = -half + gz as f32 * step;
        for gx in 0..GRID {
            let x = -half + gx as f32 * step;
            let r = (x * x + z * z).sqrt();
            let w1 = (x * 0.30 + time * 1.65).sin() * (z * 0.28 - time * 1.35).cos();
            let w2 = (r * 0.48 - time * 2.8).sin() / (1.0 + r * 0.055);
            let ring_dist = (r - burst_r).abs();
            let ring_wave = (-ring_dist * ring_dist * 0.14).exp() * burst * 1.6;
            let y = -5.8 + (w1 * 1.25 + w2 * 1.15) * amp + ring_wave;
            pts.push([x, y, z]);

            // Smooth horizon fade + crest specular highlights + traveling shockwave ring glow.
            let h_norm = ((y + 7.6) / 3.9).clamp(0.0, 1.0);
            let fog = (1.0 - (r / 22.5).clamp(0.0, 1.0)).powf(1.35);
            let crest = (h_norm - 0.55).max(0.0) * 2.2;
            let base = pal.tertiary.lerp(pal.primary, h_norm).lerp(pal.secondary, (w2 * 0.5 + 0.5) * 0.42);
            let lit = base.lerp(pal.highlight, (crest * 0.32 + ring_wave * 0.45).clamp(0.0, 0.9));
            cols.push(pal.bg.lerp(lit, (0.14 + h_norm * 0.86) * fog));
        }
    }
}

fn ensure_meshes(app: &mut Showcase, ui: &mut Ui) {
    let pal = PALETTES[app.palette];
    if let Some(meshes) = &app.meshes {
        if app.applied_palette != app.palette {
            let (_, _, r_cols) = build_ring(72, 10, 5.2, 0.075, pal);
            ui.color_mesh(meshes.ring, r_cols);
            let (_, _, c_cols) = build_crystal(6, pal);
            ui.color_mesh(meshes.crystal, c_cols);
            let (_, _, o_cols) = build_geodesic(pal);
            ui.color_mesh(meshes.core, o_cols);
            let (_, _, s_cols) = build_crystal(4, pal);
            ui.color_mesh(meshes.shard, s_cols);
            app.applied_palette = app.palette;
        }
        return;
    }

    let terrain_tris = terrain_topology();
    let mut terrain_pts = Vec::with_capacity(GRID * GRID);
    let mut terrain_cols = Vec::with_capacity(GRID * GRID);
    fill_terrain(&mut terrain_pts, &mut terrain_cols, 0.0, app.wave_height, 0.0, 0.0, pal);
    let terrain = ui.add_mesh(terrain_pts.clone(), terrain_tris.clone());
    ui.color_mesh(terrain, terrain_cols.clone());

    let KnotGeom { pts: knot_pts, norms: knot_norms, uvs: knot_uv, tris: k_tris } = build_torus_knot();
    let knot_count = k_tris.len();
    let knot_cols = vec![pal.primary; knot_pts.len()];
    let knot = ui.add_mesh(knot_pts.clone(), k_tris);
    ui.color_mesh(knot, knot_cols.clone());

    let (r_pts, r_tris, r_cols) = build_ring(72, 10, 5.2, 0.075, pal);
    let ring_count = r_tris.len();
    let ring = ui.add_mesh(r_pts, r_tris);
    ui.color_mesh(ring, r_cols);

    let (c_pts, c_tris, c_cols) = build_crystal(6, pal);
    let crystal_count = c_tris.len();
    let crystal = ui.add_mesh(c_pts, c_tris);
    ui.color_mesh(crystal, c_cols);

    let (o_pts, o_tris, o_cols) = build_geodesic(pal);
    let core_count = o_tris.len();
    let core = ui.add_mesh(o_pts, o_tris);
    ui.color_mesh(core, o_cols);

    let (s_pts, s_tris, s_cols) = build_crystal(4, pal);
    let shard_count = s_tris.len();
    let shard = ui.add_mesh(s_pts, s_tris);
    ui.color_mesh(shard, s_cols);

    let total_tris = terrain_tris.len() + knot_count + ring_count * 2 + core_count + crystal_count * 6 + shard_count * 18;
    app.meshes = Some(Meshes { terrain, knot, ring, crystal, core, shard, terrain_tris, terrain_pts, terrain_cols, knot_pts, knot_norms, knot_uv, knot_cols, total_tris });
    app.applied_palette = app.palette;
}

fn step_simulation(app: &mut Showcase, ui: &mut Ui) {
    let now = Instant::now();
    let real_dt = now.saturating_duration_since(app.last_tick).as_secs_f32().clamp(0.001, 0.05);
    app.last_tick = now;

    let fps = 1.0 / real_dt;
    app.fps_smooth = app.fps_smooth * 0.92 + fps * 0.08;
    app.frame_ms_smooth = app.frame_ms_smooth * 0.92 + (real_dt * 1000.0) * 0.08;

    if !app.paused {
        let dt = real_dt * app.speed;
        app.sim_time += dt;
        if app.auto_orbit {
            app.cam_yaw += dt * 0.28;
        }
    }
    app.burst_energy = (app.burst_energy - real_dt * 1.15).max(0.0);
    app.burst_radius += real_dt * 18.0;

    for spark in &mut app.sparks {
        spark.age += real_dt;
        spark.x += spark.vx * real_dt;
        spark.y += spark.vy * real_dt;
        spark.vx *= 1.0 - 1.9 * real_dt;
        spark.vy = spark.vy * (1.0 - 1.6 * real_dt) + 95.0 * real_dt;
    }
    app.sparks.retain(|s| s.age < s.life);

    for ripple in &mut app.ripples {
        ripple.age += real_dt;
    }
    app.ripples.retain(|r| r.age < 1.15);

    for (_, age) in &mut app.trail {
        *age += real_dt;
    }
    app.trail.retain(|(_, age)| *age < 0.36);
    if let Some(ptr) = ui.pointer() {
        let cur = [ptr.x, ptr.y];
        let should_push = app.trail.last().is_none_or(|(p, _)| (p[0] - cur[0]).hypot(p[1] - cur[1]) >= 9.0);
        if should_push {
            app.trail.push((cur, 0.0));
            if app.trail.len() > 26 {
                app.trail.remove(0);
            }
        }
    }
}

fn describe(app: &mut Showcase, ui: &mut Ui) {
    let pal = PALETTES[app.palette];
    ui.theme = Theme::dark().accented(pal.primary);
    ui.theme.bg = pal.bg;
    ui.theme.panel = pal.panel;

    ensure_meshes(app, ui);
    step_simulation(app, ui);
    ui.wake_after(Duration::from_millis(8));

    if ui.key(Key::Space, Mods::NONE) {
        app.paused = !app.paused;
    }
    if ui.key(Key::Char('b'), Mods::NONE) || ui.key(Key::Char('B'), Mods::NONE) {
        app.spawn_burst(app.viewport_w * 0.5, app.viewport_h * 0.48, 52, true);
    }
    if ui.key(Key::Char('w'), Mods::NONE) || ui.key(Key::Char('W'), Mods::NONE) {
        app.wireframe = !app.wireframe;
    }

    let time = app.sim_time;
    let (px_norm, py_norm) = ui.pointer().map(|p| ((p.x / app.viewport_w.max(1.0) - 0.5) * 2.0, (p.y / app.viewport_h.max(1.0) - 0.5) * 2.0)).unwrap_or((0.0, 0.0));

    let pitch = (app.cam_pitch + (time * 0.42).sin() * 0.055).clamp(-0.30, 1.10);
    let dist = app.cam_dist - app.burst_energy * 0.9;
    let eye = [app.cam_yaw.cos() * pitch.cos() * dist, pitch.sin() * dist + 2.0, app.cam_yaw.sin() * pitch.cos() * dist];
    let target = [px_norm * 1.25, -0.35 - py_norm * 0.85, 0.0];
    let light1 = [(time * 0.85).cos() * 0.85, 0.95, (time * 0.85).sin() * 0.85];
    let light2 = [-(time * 0.6).cos() * 0.75, -0.35, -(time * 0.6).sin() * 0.75];
    let camera = Camera::look_at(eye, target).fov(50.0).depth_range(0.5, 240.0).light_from(light1);

    let knot_bob = (time * 1.45).sin() * 0.52 + 1.15;
    let knot_scale = 1.0 + app.burst_energy * 0.13;
    let knot_mat = transform_3x4([0.0, knot_bob, 0.0], [time * 0.58, time * 0.82, time * 0.36], knot_scale);

    // Update animated 3D terrain + live liquid-chrome per-vertex specular shading on the centerpiece.
    let amp = if app.waves_on { app.wave_height } else { 0.06 };
    let (terrain_m, knot_m, ring_m, crystal_m, core_m, shard_m, total_tris) = {
        let m = app.meshes.as_mut().unwrap();
        fill_terrain(&mut m.terrain_pts, &mut m.terrain_cols, time, amp, app.burst_energy, app.burst_radius, pal);
        ui.set_mesh(m.terrain, m.terrain_pts.clone(), m.terrain_tris.clone());
        ui.color_mesh(m.terrain, m.terrain_cols.clone());

        shade_liquid_knot(m, &knot_mat, eye, light1, light2, time, pal);
        ui.color_mesh(m.knot, m.knot_cols.clone());
        (m.terrain, m.knot, m.ring, m.crystal, m.core, m.shard, m.total_tris)
    };

    // Assemble 3D scene instances.
    let mut instances: Vec<MeshInstance> = Vec::with_capacity(32);

    // 1. Undulating horizon terrain (unlit vertex-colored crests + subtle wireframe).
    let terrain_inst = if app.wireframe { terrain_m.filled(Color::WHITE).outlined(pal.wire.with_alpha(0.30)) } else { terrain_m.filled(Color::WHITE).outlined(pal.wire.with_alpha(0.10)) };
    instances.push(terrain_inst);

    // 2. Smooth Phong/Fresnel liquid-chrome 3D torus knot (.unlit() preserves exact smooth vertex shading!).
    let mut knot_inst = knot_m.filled(Color::WHITE).transform(knot_mat).unlit().one_sided();
    if app.wireframe {
        knot_inst = knot_inst.outlined(pal.highlight.with_alpha(0.32));
    }
    instances.push(knot_inst);

    // 3. Dual intersecting gyroscope halo rings orbiting the sculpture.
    let ring1_mat = transform_3x4([0.0, knot_bob, 0.0], [0.55 + time * 0.4, time * 0.7, 0.25], 1.0 + app.burst_energy * 0.08);
    let ring2_mat = transform_3x4([0.0, knot_bob, 0.0], [-0.7 - time * 0.35, -time * 0.55, 0.85], 1.18 + app.burst_energy * 0.12);
    instances.push(ring_m.filled(Color::WHITE).transform(ring1_mat).unlit().one_sided());
    instances.push(ring_m.filled(Color::WHITE).transform(ring2_mat).unlit().one_sided());

    // 4. Pulsing glowing geodesic core inside the knot.
    let core_scale = 1.18 + (time * 3.4).sin() * 0.12 + app.burst_energy * 0.24;
    let core_mat = transform_3x4([0.0, knot_bob, 0.0], [-time * 1.2, -time * 1.7, time * 0.7], core_scale);
    instances.push(core_m.filled(Color::WHITE).outlined(pal.highlight.with_alpha(0.55)).transform(core_mat).one_sided());

    // 5. Six orbiting faceted crystals tracked by projected 3D HUD reticles.
    let mut orb_positions = [[0.0f32; 3]; 6];
    for (i, slot) in orb_positions.iter_mut().enumerate() {
        let frac = i as f32 / 6.0;
        let angle = time * (0.65 + (i % 2) as f32 * 0.16) + frac * TAU;
        let radius = 7.8 + (time * 1.2 + frac * TAU).sin() * 0.85 + app.burst_energy * 0.65;
        let y = 1.4 + (angle * 2.0 + time).sin() * 2.1;
        let pos = [angle.cos() * radius, y, angle.sin() * radius];
        *slot = pos;
        let mat = transform_3x4(pos, [time * 1.5 + frac * 4.0, -angle * 1.4, time * 0.9], 0.74 + 0.14 * (time * 2.8 + i as f32).sin());
        let mut c_inst = crystal_m.filled(Color::WHITE).transform(mat).one_sided();
        if app.wireframe {
            c_inst = c_inst.outlined(pal.primary.with_alpha(0.6));
        }
        instances.push(c_inst);
    }

    // 6. Eighteen distant horizon shards forming a tilted luminous ring.
    for i in 0..18 {
        let frac = i as f32 / 18.0;
        let angle = -time * 0.22 + frac * TAU;
        let r = 14.5 + (frac * TAU * 3.0 + time).sin() * 0.9;
        let x = angle.cos() * r;
        let z = angle.sin() * r;
        let y = 1.6 + x * 0.20 + (time * 1.3 + i as f32).sin() * 0.65;
        let mat = transform_3x4([x, y, z], [time * 0.7 + i as f32, angle, time * 1.0], 0.36);
        instances.push(shard_m.filled(Color::WHITE).outlined(pal.secondary.with_alpha(0.32)).transform(mat).one_sided());
    }

    // === FULL-WINDOW STACK ===
    ui.el().flow(Flow::Stack).grow().clip().open();

    // Layer 0: Interactive 3D Scene Background
    let scene_box = ui.el().grow().fill(pal.bg).sense().scene(&camera, &instances).show();
    if scene_box.rect.w > 1.0 && scene_box.rect.h > 1.0 {
        app.viewport_w = scene_box.rect.w;
        app.viewport_h = scene_box.rect.h;
    }
    if scene_box.hovered {
        ui.follow_pointer();
    }
    if let Some((delta, start)) = ui.drag_delta(&scene_box, [app.cam_yaw, app.cam_pitch, 0.0, 0.0]) {
        app.cam_yaw = start[0] - delta.x * 0.008;
        app.cam_pitch = (start[1] + delta.y * 0.006).clamp(-0.28, 1.08);
    }
    if let Some([_, dy]) = ui.wheel_delta(&scene_box) {
        app.cam_dist = (app.cam_dist - dy * 0.035).clamp(11.0, 42.0);
    }
    if scene_box.clicked
        && let Some(ptr) = ui.pointer()
    {
        app.spawn_burst(ptr.x - scene_box.rect.x, ptr.y - scene_box.rect.y, 32, false);
    }

    // Layer 1: Atmospheric Parallax Bokeh & Radial Glow Orbs
    let (w, h) = (app.viewport_w, app.viewport_h);
    draw_ambient_bokeh(ui, app, w, h, px_norm, py_norm, pal);

    // Layer 2: Exact-Derivative Smooth Cubic Bezier Energy Ribbons
    draw_energy_ribbons(ui, w, h, time, app.burst_energy, pal);

    // Layer 3: Projected 3D HUD Reticles & Live Altitude Tags (isolated container so dynamic child count never shifts HUD IDs)
    ui.el().flow(Flow::Stack).grow().key("layer_3d_tags").open();
    if app.tags_on {
        draw_3d_tags(ui, &camera, scene_box.rect, &orb_positions, time, pal);
    }
    ui.close();

    // Layer 4: Shockwaves, Sparks & Tapered Centripetal Catmull-Rom Cursor Ribbon
    ui.el().flow(Flow::Stack).grow().key("layer_fx").open();
    draw_particles_and_trail(ui, app, pal);
    ui.close();

    // Layer 5: Minimal Gallery-Grade Translucent HUD (stable keyed container so buttons/sliders never shift IDs mid-click)
    ui.el().flow(Flow::Stack).grow().key("layer_hud").open();
    draw_hud(ui, app, pal, total_tris);
    ui.close();

    ui.close();
}

fn draw_ambient_bokeh(ui: &mut Ui, app: &Showcase, w: f32, h: f32, px_norm: f32, py_norm: f32, pal: Palette) {
    let time = app.sim_time;
    let cols = [pal.primary, pal.secondary, pal.tertiary];
    for b in &app.bokeh {
        let drift_x = (time * b.speed + b.phase).sin() * 28.0 * b.depth - px_norm * 24.0 * b.depth;
        let drift_y = (time * b.speed * 0.78 + b.phase).cos() * 22.0 * b.depth - py_norm * 18.0 * b.depth;
        let cx = b.nx * w + drift_x;
        let cy = b.ny * h + drift_y;
        let breathe = 0.65 + 0.35 * (time * 1.4 + b.phase).sin();
        let col = cols[b.slot];
        let d = b.radius * 2.0;
        ui.el()
            .place(Align::Start)
            .offset(cx - b.radius, cy - b.radius)
            .size(d, d)
            .gradient_around(&[(0.0, col.with_alpha(0.095 * breathe)), (0.55, col.with_alpha(0.03 * breathe)), (1.0, Color::NONE)])
            .show();
    }
}

fn draw_energy_ribbons(ui: &mut Ui, w: f32, h: f32, time: f32, burst: f32, pal: Palette) {
    let ribbon_colors = [pal.primary, pal.secondary, pal.tertiary];
    for (idx, &col) in ribbon_colors.iter().enumerate() {
        let fi = idx as f32;
        let base_y = h * (0.79 + fi * 0.048);
        let amp = (24.0 + fi * 9.0) * (1.0 + burst * 0.55);
        let speed = 1.05 + fi * 0.32;
        let phase = time * speed + fi * 2.1;
        let (k1, k2) = (TAU * 1.4, TAU * 2.9);
        let sample = |u: f32| -> (f32, f32) {
            let y = base_y + (u * k1 + phase).sin() * amp + (u * k2 - phase * 1.25).cos() * (amp * 0.32);
            let dy_du = (u * k1 + phase).cos() * (amp * k1) - (u * k2 - phase * 1.25).sin() * (amp * 0.32 * k2);
            (y, dy_du)
        };
        let mut path = Path::new();
        let steps = 12;
        let du = 1.0 / steps as f32;
        let dx = w * du;
        let (mut y0, mut dy0) = sample(0.0);
        path.move_to(0.0, y0);
        for s in 1..=steps {
            let u1 = s as f32 * du;
            let (x0, x1) = ((s - 1) as f32 * dx, s as f32 * dx);
            let (y1, dy1) = sample(u1);
            path.cubic_to(x0 + dx / 3.0, y0 + dy0 * (du / 3.0), x1 - dx / 3.0, y1 - dy1 * (du / 3.0), x1, y1);
            (y0, dy0) = (y1, dy1);
        }
        ui.el().place(Align::Start).size(w, h).outline(&path, 5.5, col.with_alpha(0.11)).show();
        ui.el().place(Align::Start).size(w, h).outline(&path, 1.5, col.with_alpha(0.55)).show();
    }
}

fn draw_3d_tags(ui: &mut Ui, camera: &Camera, rect: taut::Rect, orbs: &[[f32; 3]; 6], time: f32, pal: Palette) {
    let t = ui.theme;
    for (i, &pos) in orbs.iter().enumerate() {
        let Some(screen) = camera.project(pos, rect) else { continue };
        let (sx, sy) = (screen.x - rect.x, screen.y - rect.y);
        if sx < 44.0 || sx > rect.w - 130.0 || sy < 74.0 || sy > rect.h - 105.0 {
            continue;
        }
        let pulse = 0.55 + 0.45 * (time * 3.2 + i as f32).sin();
        let accent = if i % 2 == 0 { pal.primary } else { pal.secondary };
        let mut ret = Path::new();
        let r = 10.0 + pulse * 2.5;
        ret.circle(18.0, 18.0, r);
        ui.el().place(Align::Start).offset(sx - 18.0, sy - 18.0).size(36.0, 36.0).outline(&ret, 1.2, accent.with_alpha(0.75)).show();

        ui.row()
            .place(Align::Start)
            .offset(sx + 15.0, sy - 10.0)
            .pad((7.0, 2.5))
            .gap(5.0)
            .align(Align::Start, Align::Center)
            .fill(pal.panel.with_alpha(0.70))
            .border(accent.with_alpha(0.45), 1.0)
            .radius(999.0)
            .open();
        ui.el().size(5.0, 5.0).radius(2.5).fill(accent.with_alpha(0.55 + 0.45 * pulse)).show();
        ui.text(&format!("0{} · {:.1}m", i + 1, pos[1] + 5.8), t.small_font.mono(), Color::WHITE.with_alpha(0.88));
        ui.close();
    }
}

fn draw_particles_and_trail(ui: &mut Ui, app: &Showcase, pal: Palette) {
    let (w, h) = (app.viewport_w, app.viewport_h);

    for r in &app.ripples {
        if r.age < 0.0 {
            continue;
        }
        let u = (r.age / 1.15).clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - u).powi(3);
        let rad = 12.0 + ease * r.max_r;
        let alpha = (1.0 - u).powi(2) * 0.82;
        let mut ring = Path::new();
        ring.circle(r.x, r.y, rad);
        ui.el().place(Align::Start).size(w, h).outline(&ring, 1.8 + (1.0 - u) * 3.2, r.color.with_alpha(alpha)).show();
    }

    for s in &app.sparks {
        let u = (s.age / s.life).clamp(0.0, 1.0);
        let alpha = (1.0 - u).powf(1.4);
        let sz = s.size * (1.0 - u * 0.55);
        let glow = sz * 3.4;
        ui.el().place(Align::Start).offset(s.x - glow * 0.5, s.y - glow * 0.5).size(glow, glow).gradient_around(&[(0.0, s.color.with_alpha(alpha * 0.65)), (1.0, Color::NONE)]).show();
        ui.el().place(Align::Start).offset(s.x - sz * 0.5, s.y - sz * 0.5).size(sz, sz).radius(sz * 0.5).fill(Color::WHITE.with_alpha(alpha)).show();
    }

    // Tapered C1 centripetal Catmull-Rom cubic Bezier cursor ribbon: fades and widens smoothly toward the tip.
    let mut pts: Vec<[f32; 2]> = app.trail.iter().map(|(p, _)| *p).collect();
    if let Some(ptr) = ui.pointer() {
        let cur = [ptr.x, ptr.y];
        if pts.last().is_some_and(|p| (p[0] - cur[0]).hypot(p[1] - cur[1]) > 1.5) {
            pts.push(cur);
        }
        // Subtle precision halo around cursor
        let halo_r = 16.0 + (app.sim_time * 3.5).sin() * 2.0;
        let mut halo = Path::new();
        halo.circle(cur[0], cur[1], halo_r);
        ui.el().place(Align::Start).size(w, h).outline(&halo, 1.1, pal.primary.with_alpha(0.32)).show();
    }
    if pts.len() >= 2 {
        let segs = catmull_rom_cubics(&pts);
        let total = segs.len().max(1);
        let bands = 4.min(total);
        for b in 0..bands {
            let start = (b * total) / bands;
            let end = ((b + 1) * total) / bands;
            if start >= end {
                continue;
            }
            let frac = (b + 1) as f32 / bands as f32;
            let mut sub = Path::new();
            let first = segs[start];
            sub.move_to(first[0][0], first[0][1]);
            for seg in &segs[start..end] {
                sub.cubic_to(seg[1][0], seg[1][1], seg[2][0], seg[2][1], seg[3][0], seg[3][1]);
            }
            let glow_w = 2.0 + frac * 7.5;
            let core_w = 0.7 + frac * 2.1;
            let tint = pal.secondary.lerp(pal.primary, frac);
            ui.el().place(Align::Start).size(w, h).outline(&sub, glow_w, tint.with_alpha(0.06 + frac * 0.16)).show();
            ui.el().place(Align::Start).size(w, h).outline(&sub, core_w, pal.highlight.with_alpha(0.18 + frac * 0.72)).show();
        }
    }
}

/// Converts sampled points into continuous C1 centripetal Catmull-Rom cubic Bezier segments `[p1, c1, c2, p2]`.
fn catmull_rom_cubics(pts: &[[f32; 2]]) -> Vec<[[f32; 2]; 4]> {
    let n = pts.len();
    let mut out = Vec::with_capacity(n.saturating_sub(1));
    if n < 2 {
        return out;
    }
    if n == 2 {
        let (a, b) = (pts[0], pts[1]);
        let c1 = [a[0] + (b[0] - a[0]) / 3.0, a[1] + (b[1] - a[1]) / 3.0];
        let c2 = [b[0] - (b[0] - a[0]) / 3.0, b[1] - (b[1] - a[1]) / 3.0];
        out.push([a, c1, c2, b]);
        return out;
    }
    let dt_half = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).hypot(a[1] - b[1]).max(1e-3).sqrt();
    for i in 0..(n - 1) {
        let p0 = if i == 0 { [2.0 * pts[0][0] - pts[1][0], 2.0 * pts[0][1] - pts[1][1]] } else { pts[i - 1] };
        let (p1, p2) = (pts[i], pts[i + 1]);
        let p3 = if i + 2 < n { pts[i + 2] } else { [2.0 * pts[n - 1][0] - pts[n - 2][0], 2.0 * pts[n - 1][1] - pts[n - 2][1]] };
        let (t01, t12, t23) = (dt_half(p0, p1), dt_half(p1, p2), dt_half(p2, p3));
        let m1x = (p2[0] - p1[0]) + t12 * ((p1[0] - p0[0]) / t01 - (p2[0] - p0[0]) / (t01 + t12));
        let m1y = (p2[1] - p1[1]) + t12 * ((p1[1] - p0[1]) / t01 - (p2[1] - p0[1]) / (t01 + t12));
        let m2x = (p2[0] - p1[0]) + t12 * ((p3[0] - p2[0]) / t23 - (p3[0] - p1[0]) / (t12 + t23));
        let m2y = (p2[1] - p1[1]) + t12 * ((p3[1] - p2[1]) / t23 - (p3[1] - p1[1]) / (t12 + t23));
        out.push([p1, [p1[0] + m1x / 3.0, p1[1] + m1y / 3.0], [p2[0] - m2x / 3.0, p2[1] - m2y / 3.0], p2]);
    }
    out
}

fn draw_hud(ui: &mut Ui, app: &mut Showcase, pal: Palette, total_tris: usize) {
    let t = ui.theme;
    let time = app.sim_time;

    // === TOP FLOATING BAR ===
    ui.row().w(Length::Grow(1.0)).place((Align::Start, Align::Start)).pad((18.0, 14.0)).gap(10.0).align(Align::Start, Align::Center).open();

    // Clean minimal brand + telemetry pill
    ui.row().pad((14.0, 8.0)).gap(12.0).align(Align::Start, Align::Center).fill(pal.panel.with_alpha(0.72)).border(Color::WHITE.with_alpha(0.14), 1.0).radius(999.0).shadow(16.0).open();

    let pulse = 0.5 + 0.5 * (time * 3.8).sin();
    ui.el().size(10.0, 10.0).radius(5.0).gradient_around(&[(0.0, pal.highlight), (0.55, pal.primary), (1.0, pal.primary.with_alpha(0.25 + 0.6 * pulse))]).show();

    ui.text("taut", t.font.bold(), Color::WHITE);
    ui.text("0 deps · live 3D + vector FX", t.small_font, Color::WHITE.with_alpha(0.55));
    stat_pill(ui, &format!("{:.0} fps", app.fps_smooth), pal.primary);
    stat_pill(ui, &format!("{:.1} ms", app.frame_ms_smooth), pal.secondary);
    stat_pill(ui, &format!("{:.1}k tris", total_tris as f32 / 1000.0), pal.tertiary);
    ui.close();

    ui.spacer();

    // Sleek palette switcher
    ui.row().pad((6.0, 5.0)).gap(5.0).align(Align::Start, Align::Center).fill(pal.panel.with_alpha(0.72)).border(Color::WHITE.with_alpha(0.14), 1.0).radius(999.0).shadow(14.0).open();
    for (idx, p) in PALETTES.iter().enumerate() {
        let active = app.palette == idx;
        let btn = ui
            .row()
            .pad((10.0, 5.0))
            .gap(6.0)
            .align(Align::Start, Align::Center)
            .fill(if active { p.primary.with_alpha(0.22) } else { Color::NONE })
            .border(if active { p.primary.with_alpha(0.8) } else { Color::NONE }, 1.0)
            .radius(999.0)
            .sense()
            .open();
        ui.el().size(8.0, 8.0).radius(4.0).gradient_along(45.0, &[(0.0, p.primary), (1.0, p.secondary)]).show();
        ui.text(p.name, t.small_font.bold(), if active { Color::WHITE } else { Color::WHITE.with_alpha(0.65) });
        ui.close();
        if btn.clicked {
            app.palette = idx;
            app.spawn_burst(app.viewport_w * 0.5, app.viewport_h * 0.48, 42, true);
        }
    }
    ui.close();
    ui.close();

    // === BOTTOM-LEFT COMPACT HARMONIC SCOPE + SPECTRUM ===
    ui.column()
        .place((Align::Start, Align::End))
        .offset(18.0, -18.0)
        .w(Length::Px(308.0))
        .pad(13.0)
        .gap(9.0)
        .fill(pal.panel.with_alpha(0.72))
        .border(Color::WHITE.with_alpha(0.13), 1.0)
        .radius(16.0)
        .shadow(18.0)
        .open();

    ui.row().align(Align::Start, Align::Center).gap(8.0).open();
    ui.text("HARMONIC FIELD", t.small_font.bold(), pal.primary);
    ui.spacer();
    ui.text("drag · scroll · click", t.small_font, Color::WHITE.with_alpha(0.45));
    ui.close();

    ui.row().gap(12.0).align(Align::Start, Align::Center).open();

    // Exact-derivative cubic Bezier Lissajous orbital scope
    let scope_size = 68.0;
    let (mut liss, mut liss2) = (Path::new(), Path::new());
    let segs = 24;
    let da = TAU / segs as f32;
    let liss_pt = |a: f32, fx: f32, px: f32, fy: f32, py: f32, r: f32| -> (f32, f32, f32, f32) {
        (34.0 + (a * fx + px).sin() * r, 34.0 + (a * fy + py).cos() * r, (a * fx + px).cos() * (r * fx), -(a * fy + py).sin() * (r * fy))
    };
    let (mut x0, mut y0, mut dx0, mut dy0) = liss_pt(0.0, 3.0, time * 2.0, 2.0, -time * 1.4, 25.0);
    let (mut u0, mut v0, mut du0, mut dv0) = liss_pt(0.0, 2.0, -time * 1.7, 5.0, time * 1.2, 19.0);
    liss.move_to(x0, y0);
    liss2.move_to(u0, v0);
    for s in 1..=segs {
        let a = s as f32 * da;
        let (x1, y1, dx1, dy1) = liss_pt(a, 3.0, time * 2.0, 2.0, -time * 1.4, 25.0);
        let (u1, v1, du1, dv1) = liss_pt(a, 2.0, -time * 1.7, 5.0, time * 1.2, 19.0);
        let k = da / 3.0;
        liss.cubic_to(x0 + dx0 * k, y0 + dy0 * k, x1 - dx1 * k, y1 - dy1 * k, x1, y1);
        liss2.cubic_to(u0 + du0 * k, v0 + dv0 * k, u1 - du1 * k, v1 - dv1 * k, u1, v1);
        (x0, y0, dx0, dy0) = (x1, y1, dx1, dy1);
        (u0, v0, du0, dv0) = (u1, v1, du1, dv1);
    }
    liss.close();
    liss2.close();
    ui.el().flow(Flow::Stack).size(scope_size, scope_size).radius(34.0).fill(pal.bg.with_alpha(0.84)).border(pal.primary.with_alpha(0.32), 1.0).open();
    ui.el().size(scope_size, scope_size).outline(&liss, 1.5, pal.primary.with_alpha(0.88)).show();
    ui.el().size(scope_size, scope_size).outline(&liss2, 1.2, pal.secondary.with_alpha(0.78)).show();
    let dot_x = 34.0 + (time * 3.4).sin() * 25.0 - 3.0;
    let dot_y = 34.0 + (time * 2.2).cos() * 25.0 - 3.0;
    ui.el().place(Align::Start).offset(dot_x, dot_y).size(6.0, 6.0).radius(3.0).fill(pal.highlight).show();
    ui.close();

    // 20-band gradient equalizer
    ui.row().h(Length::Px(64.0)).gap(4.0).align(Align::Start, Align::End).open();
    for b in 0..20 {
        let fb = b as f32 / 19.0;
        let v1 = (time * 4.4 + fb * 7.2).sin() * 0.5 + 0.5;
        let v2 = (time * 2.7 - fb * 10.5).cos() * 0.5 + 0.5;
        let boost = 1.0 - (fb - 0.5).abs() * 0.85;
        let h_bar = (9.0 + (v1 * 0.58 + v2 * 0.42) * boost * (46.0 + app.burst_energy * 16.0)).clamp(8.0, 62.0);
        let top_col = gradient3(pal.primary, pal.secondary, pal.highlight, fb);
        ui.el().size(5.5, h_bar).radius(3.0).gradient(top_col, pal.tertiary.with_alpha(0.3)).show();
    }
    ui.close();
    ui.close();
    ui.close();

    // === BOTTOM-RIGHT COLLAPSIBLE CONTROL DOCK ===
    let open_amt = ui.animate(ui.id("controls_drawer"), if app.controls_open { 1.0 } else { 0.0 }, Duration::from_millis(240));
    ui.column()
        .place((Align::End, Align::End))
        .offset(-18.0, -18.0)
        .w(Length::Px(272.0))
        .pad(13.0)
        .gap(9.0)
        .fill(pal.panel.with_alpha(0.76))
        .border(Color::WHITE.with_alpha(0.14), 1.0)
        .radius(16.0)
        .shadow(18.0)
        .open();

    if open_amt > 0.02 {
        ui.column().key("tune_body").gap(8.0).opacity(open_amt).open();
        ui.row().gap(6.0).open();
        let pause_label = if app.paused { "Play" } else { "Pause" };
        ui.toggle(&mut app.paused, pause_label);
        ui.toggle(&mut app.wireframe, "Wire");
        ui.toggle(&mut app.auto_orbit, "Orbit");
        ui.close();

        ui.row().gap(10.0).open();
        ui.checkbox(&mut app.waves_on, "3D Waves");
        ui.checkbox(&mut app.tags_on, "3D Tags");
        ui.close();

        ui.row().gap(8.0).align(Align::Start, Align::Center).open();
        ui.text("Speed", t.small_font, Color::WHITE.with_alpha(0.72));
        ui.slider(&mut app.speed, 0.0..=3.0);
        ui.text(&format!("{:.1}x", app.speed), t.small_font.mono(), pal.primary);
        ui.close();

        ui.row().gap(8.0).align(Align::Start, Align::Center).open();
        ui.text("Waves", t.small_font, Color::WHITE.with_alpha(0.72));
        ui.slider(&mut app.wave_height, 0.0..=2.4);
        ui.text(&format!("{:.1}", app.wave_height), t.small_font.mono(), pal.secondary);
        ui.close();
        ui.close();
    }

    // Keyed bottom action bar so the Tune/Close button stays stationary as the drawer expands upward.
    ui.row().key("tune_bar").align(Align::Start, Align::Center).gap(8.0).open();
    if ui.primary_button("Supernova [B]").clicked {
        app.spawn_burst(app.viewport_w * 0.5, app.viewport_h * 0.46, 56, true);
    }
    ui.spacer();
    if ui.button(if app.controls_open { "Close" } else { "Tune" }).clicked {
        app.controls_open = !app.controls_open;
    }
    ui.close();
    ui.close();
}

fn stat_pill(ui: &mut Ui, text: &str, color: Color) {
    let t = ui.theme;
    ui.row().pad((8.0, 2.5)).fill(color.with_alpha(0.13)).border(color.with_alpha(0.32), 1.0).radius(999.0).open();
    ui.text(text, t.small_font.bold().mono(), color);
    ui.close();
}

fn main() {
    let mut app = Showcase::new();
    let window = Window { title: "taut — Live 3D & Motion Showcase", width: 1280.0, height: 760.0, ..Default::default() };
    taut::run(window, move |ui| describe(&mut app, ui));
}
