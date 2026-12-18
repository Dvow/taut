//! Interactive 3D & animation showcase for taut: zero dependencies, multi-core 3D scene
//! background, live vector FX, physics particles, projected 3D HUD tags, and translucent
//! animated controls.
//!   cargo run --release --example showcase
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
        name: "Cyber Neon",
        bg: Color::rgb(0x060816),
        panel: Color::rgb(0x0d1228),
        primary: Color::rgb(0x00e5ff),
        secondary: Color::rgb(0xff2bd6),
        tertiary: Color::rgb(0x7c5cff),
        highlight: Color::rgb(0xffc43d),
        wire: Color::rgb(0x36f0ff),
    },
    Palette {
        name: "Aurora",
        bg: Color::rgb(0x040d15),
        panel: Color::rgb(0x0a1b28),
        primary: Color::rgb(0x00f5a8),
        secondary: Color::rgb(0x00c8ff),
        tertiary: Color::rgb(0xa855f7),
        highlight: Color::rgb(0xb8ffe8),
        wire: Color::rgb(0x4dffca),
    },
    Palette {
        name: "Solar Flare",
        bg: Color::rgb(0x130608),
        panel: Color::rgb(0x230d12),
        primary: Color::rgb(0xff6b1a),
        secondary: Color::rgb(0xff1e56),
        tertiary: Color::rgb(0xffc837),
        highlight: Color::rgb(0xfff1a8),
        wire: Color::rgb(0xff9e44),
    },
    Palette {
        name: "Synthwave",
        bg: Color::rgb(0x10051d),
        panel: Color::rgb(0x1d0b33),
        primary: Color::rgb(0xff3c9e),
        secondary: Color::rgb(0x24e0ff),
        tertiary: Color::rgb(0xff8c42),
        highlight: Color::rgb(0xffe066),
        wire: Color::rgb(0xff77c8),
    },
];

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

struct Meshes {
    terrain: Mesh,
    knot: Mesh,
    crystal: Mesh,
    core: Mesh,
    shard: Mesh,
    terrain_tris: Vec<[u32; 3]>,
    terrain_pts: Vec<[f32; 3]>,
    terrain_cols: Vec<Color>,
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
    rng: u64,
    sparks: Vec<Spark>,
    ripples: Vec<Ripple>,
    trail: Vec<([f32; 2], f32)>,
    last_tick: Instant,
    fps_smooth: f32,
    frame_ms_smooth: f32,
    viewport_w: f32,
    viewport_h: f32,
}

impl Showcase {
    fn new() -> Self {
        Self {
            meshes: None,
            palette: 0,
            applied_palette: usize::MAX,
            paused: false,
            wireframe: true,
            waves_on: true,
            tags_on: true,
            auto_orbit: true,
            controls_open: true,
            speed: 1.0,
            wave_height: 1.15,
            sim_time: 0.0,
            cam_yaw: 0.4,
            cam_pitch: 0.34,
            cam_dist: 24.5,
            burst_energy: 0.0,
            rng: 0x9e37_79b9_7f4a_7c15,
            sparks: Vec::new(),
            ripples: Vec::new(),
            trail: Vec::new(),
            last_tick: Instant::now(),
            fps_smooth: 60.0,
            frame_ms_smooth: 16.6,
            viewport_w: 1280.0,
            viewport_h: 760.0,
        }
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
        self.burst_energy = (self.burst_energy + if big { 1.4 } else { 0.65 }).min(2.0);
        self.ripples.push(Ripple { x, y, age: 0.0, max_r: if big { 420.0 } else { 210.0 }, color: p.primary });
        if big {
            self.ripples.push(Ripple { x, y, age: -0.09, max_r: 310.0, color: p.secondary });
            self.ripples.push(Ripple { x, y, age: -0.18, max_r: 220.0, color: p.highlight });
        }
        for i in 0..count {
            let angle = (i as f32 / count as f32) * TAU + (self.next_rand() - 0.5) * 0.28;
            let spd = (if big { 140.0 } else { 85.0 }) + self.next_rand() * (if big { 340.0 } else { 210.0 });
            let life = 0.55 + self.next_rand() * 0.85;
            let size = (if big { 3.5 } else { 2.5 }) + self.next_rand() * 4.5;
            let color = colors[i % colors.len()];
            self.sparks.push(Spark { x, y, vx: angle.cos() * spd, vy: angle.sin() * spd, age: 0.0, life, size, color });
        }
        if self.sparks.len() > 140 {
            let drop_n = self.sparks.len() - 140;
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

/// Builds a (p, q) torus knot tube mesh with iridescent per-vertex colors.
fn build_torus_knot(segs: usize, sides: usize, p_twist: f32, q_twist: f32, pal: Palette) -> (Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<Color>) {
    let mut pts = Vec::with_capacity(segs * sides);
    let mut cols = Vec::with_capacity(segs * sides);
    let mut tris = Vec::with_capacity(segs * sides * 2);
    let sample = |t: f32| -> [f32; 3] {
        let r = 2.7 + 1.05 * (q_twist * t).cos();
        [r * (p_twist * t).cos(), 1.25 * (q_twist * t).sin(), r * (p_twist * t).sin()]
    };
    for i in 0..segs {
        let t = (i as f32 / segs as f32) * TAU;
        let c = sample(t);
        let c_next = sample(t + 0.01);
        let tang = norm3([c_next[0] - c[0], c_next[1] - c[1], c_next[2] - c[2]]);
        let up = if tang[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
        let side = norm3(cross3(tang, up));
        let binorm = cross3(side, tang);
        let u = i as f32 / segs as f32;
        let tube_r = 0.56 + 0.12 * (t * 6.0).sin();
        let base_col = gradient3(pal.primary, pal.secondary, pal.tertiary, u);
        for j in 0..sides {
            let a = (j as f32 / sides as f32) * TAU;
            let (sa, ca) = a.sin_cos();
            let px = c[0] + (side[0] * ca + binorm[0] * sa) * tube_r;
            let py = c[1] + (side[1] * ca + binorm[1] * sa) * tube_r;
            let pz = c[2] + (side[2] * ca + binorm[2] * sa) * tube_r;
            pts.push([px, py, pz]);
            let rim = 0.5 + 0.5 * sa;
            cols.push(base_col.lerp(pal.highlight, rim * 0.32));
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

/// Builds an elongated faceted crystal (bipyramid) mesh.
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
        pts.push([a.cos() * 0.85, 0.0, a.sin() * 0.85]);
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

/// Builds an icosahedron mesh for the glowing inner core.
fn build_icosahedron(pal: Palette) -> (Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<Color>) {
    let phi = (1.0 + 5.0f32.sqrt()) * 0.5;
    let raw = [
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
    ];
    let pts: Vec<[f32; 3]> = raw.into_iter().map(norm3).collect();
    let cols: Vec<Color> = pts.iter().map(|p| pal.secondary.lerp(pal.highlight, (p[1] * 0.5 + 0.5).clamp(0.0, 1.0))).collect();
    let tris = vec![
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
    (pts, tris, cols)
}

const GRID: usize = 36;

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

fn fill_terrain(pts: &mut Vec<[f32; 3]>, cols: &mut Vec<Color>, time: f32, amp: f32, burst: f32, pal: Palette) {
    pts.clear();
    cols.clear();
    let span = 38.0;
    let half = span * 0.5;
    let step = span / (GRID - 1) as f32;
    let dark_floor = pal.bg.lerp(pal.panel, 0.85);
    for gz in 0..GRID {
        let z = -half + gz as f32 * step;
        for gx in 0..GRID {
            let x = -half + gx as f32 * step;
            let r = (x * x + z * z).sqrt();
            let w1 = (x * 0.34 + time * 1.8).sin() * (z * 0.31 - time * 1.4).cos();
            let w2 = (r * 0.52 - time * 3.0).sin() * (1.0 / (1.0 + r * 0.06));
            let pulse = (r * 0.9 - time * 7.5).sin() * burst * 0.95 * (1.0 / (1.0 + r * 0.1));
            let y = -5.6 + (w1 * 1.35 + w2 * 1.25) * amp + pulse;
            pts.push([x, y, z]);
            let h_norm = ((y + 7.6) / 4.2).clamp(0.0, 1.0);
            let edge_fade = (1.0 - (r / 22.0).clamp(0.0, 1.0)).powf(0.8);
            let peak = pal.tertiary.lerp(pal.primary, h_norm).lerp(pal.secondary, (w2 * 0.5 + 0.5) * 0.45);
            let col = dark_floor.lerp(peak, (0.25 + h_norm * 0.75) * edge_fade);
            cols.push(col);
        }
    }
}

fn norm3(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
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

fn ensure_meshes(app: &mut Showcase, ui: &mut Ui) {
    let pal = PALETTES[app.palette];
    if app.meshes.is_none() {
        let terrain_tris = terrain_topology();
        let mut terrain_pts = Vec::with_capacity(GRID * GRID);
        let mut terrain_cols = Vec::with_capacity(GRID * GRID);
        fill_terrain(&mut terrain_pts, &mut terrain_cols, 0.0, app.wave_height, 0.0, pal);
        let terrain = ui.add_mesh(terrain_pts.clone(), terrain_tris.clone());
        ui.color_mesh(terrain, terrain_cols.clone());

        let (k_pts, k_tris, k_cols) = build_torus_knot(72, 14, 2.0, 3.0, pal);
        let knot_count = k_tris.len();
        let knot = ui.add_mesh(k_pts, k_tris);
        ui.color_mesh(knot, k_cols);

        let (c_pts, c_tris, c_cols) = build_crystal(6, pal);
        let crystal_count = c_tris.len();
        let crystal = ui.add_mesh(c_pts, c_tris);
        ui.color_mesh(crystal, c_cols);

        let (o_pts, o_tris, o_cols) = build_icosahedron(pal);
        let core_count = o_tris.len();
        let core = ui.add_mesh(o_pts, o_tris);
        ui.color_mesh(core, o_cols);

        let (s_pts, s_tris, s_cols) = build_crystal(4, pal);
        let shard_count = s_tris.len();
        let shard = ui.add_mesh(s_pts, s_tris);
        ui.color_mesh(shard, s_cols);

        let total_tris = terrain_tris.len() + knot_count + core_count + crystal_count * 6 + shard_count * 16;
        app.meshes = Some(Meshes { terrain, knot, crystal, core, shard, terrain_tris, terrain_pts, terrain_cols, total_tris });
        app.applied_palette = app.palette;
    } else if app.applied_palette != app.palette {
        let meshes = app.meshes.as_ref().unwrap();
        let (_, _, k_cols) = build_torus_knot(72, 14, 2.0, 3.0, pal);
        ui.color_mesh(meshes.knot, k_cols);
        let (_, _, c_cols) = build_crystal(6, pal);
        ui.color_mesh(meshes.crystal, c_cols);
        let (_, _, o_cols) = build_icosahedron(pal);
        ui.color_mesh(meshes.core, o_cols);
        let (_, _, s_cols) = build_crystal(4, pal);
        ui.color_mesh(meshes.shard, s_cols);
        app.applied_palette = app.palette;
    }
}

fn step_simulation(app: &mut Showcase, ui: &mut Ui) {
    let now = Instant::now();
    let real_dt = now.saturating_duration_since(app.last_tick).as_secs_f32().clamp(0.001, 0.05);
    app.last_tick = now;

    let fps = 1.0 / real_dt;
    app.fps_smooth = app.fps_smooth * 0.9 + fps * 0.1;
    app.frame_ms_smooth = app.frame_ms_smooth * 0.9 + (real_dt * 1000.0) * 0.1;

    if !app.paused {
        let dt = real_dt * app.speed;
        app.sim_time += dt;
        if app.auto_orbit {
            app.cam_yaw += dt * 0.34;
        }
    }
    app.burst_energy = (app.burst_energy - real_dt * 1.35).max(0.0);

    // Update particles and shockwave ripples even while 3D pause is active.
    for spark in &mut app.sparks {
        spark.age += real_dt;
        spark.x += spark.vx * real_dt;
        spark.y += spark.vy * real_dt;
        spark.vx *= 1.0 - 1.8 * real_dt;
        spark.vy = spark.vy * (1.0 - 1.5 * real_dt) + 120.0 * real_dt;
    }
    app.sparks.retain(|s| s.age < s.life);

    for ripple in &mut app.ripples {
        ripple.age += real_dt;
    }
    app.ripples.retain(|r| r.age < 1.15);

    for (_, age) in &mut app.trail {
        *age += real_dt;
    }
    app.trail.retain(|(_, age)| *age < 0.34);
    if let Some(ptr) = ui.pointer() {
        let cur = [ptr.x, ptr.y];
        let should_push = app.trail.last().is_none_or(|(p, _)| (p[0] - cur[0]).hypot(p[1] - cur[1]) >= 8.0);
        if should_push {
            app.trail.push((cur, 0.0));
            if app.trail.len() > 28 {
                app.trail.remove(0);
            }
        }
    }

    // Update animated 3D wave terrain mesh.
    let pal = PALETTES[app.palette];
    let time = app.sim_time;
    let amp = if app.waves_on { app.wave_height } else { 0.08 };
    let burst = app.burst_energy;
    if let Some(m) = app.meshes.as_mut() {
        fill_terrain(&mut m.terrain_pts, &mut m.terrain_cols, time, amp, burst, pal);
        ui.set_mesh(m.terrain, m.terrain_pts.clone(), m.terrain_tris.clone());
        ui.color_mesh(m.terrain, m.terrain_cols.clone());
    }
}

fn describe(app: &mut Showcase, ui: &mut Ui) {
    let pal = PALETTES[app.palette];
    ui.theme = Theme::dark().accented(pal.primary);
    ui.theme.bg = pal.bg;
    ui.theme.panel = pal.panel;

    ensure_meshes(app, ui);
    step_simulation(app, ui);

    // Request continuous smooth frames.
    ui.wake_after(Duration::from_millis(8));

    // Keyboard shortcuts.
    if ui.key(Key::Space, Mods::NONE) {
        app.paused = !app.paused;
    }
    if ui.key(Key::Char('b'), Mods::NONE) || ui.key(Key::Char('B'), Mods::NONE) {
        let (cx, cy) = (app.viewport_w * 0.5, app.viewport_h * 0.5);
        app.spawn_burst(cx, cy, 48, true);
    }
    if ui.key(Key::Char('w'), Mods::NONE) || ui.key(Key::Char('W'), Mods::NONE) {
        app.wireframe = !app.wireframe;
    }

    let time = app.sim_time;
    let total_tris = app.meshes.as_ref().unwrap().total_tris;
    let meshes = app.meshes.as_ref().unwrap();

    // Pointer parallax subtly tilts the camera look target.
    let (px_norm, py_norm) = ui
        .pointer()
        .map(|p| ((p.x / app.viewport_w.max(1.0) - 0.5) * 2.0, (p.y / app.viewport_h.max(1.0) - 0.5) * 2.0))
        .unwrap_or((0.0, 0.0));

    let pitch = (app.cam_pitch + (time * 0.45).sin() * 0.06).clamp(-0.35, 1.15);
    let dist = app.cam_dist - app.burst_energy * 1.1;
    let eye = [app.cam_yaw.cos() * pitch.cos() * dist, pitch.sin() * dist + 2.2, app.cam_yaw.sin() * pitch.cos() * dist];
    let target = [px_norm * 1.4, -0.4 - py_norm * 0.9, 0.0];
    let light_dir = [(time * 0.9).cos() * 0.7, 0.95, (time * 0.9).sin() * 0.7];
    let camera = Camera::look_at(eye, target).fov(52.0).depth_range(0.5, 220.0).light_from(light_dir);

    // Build 3D scene instances.
    let mut instances: Vec<MeshInstance> = Vec::with_capacity(28);

    // 1. Undulating 3D wave terrain floor.
    let terrain_inst = if app.wireframe { meshes.terrain.filled(Color::WHITE).outlined(pal.wire.with_alpha(0.28)) } else { meshes.terrain.filled(Color::WHITE) };
    instances.push(terrain_inst);

    // 2. Central spinning 3D torus knot sculpture.
    let knot_bob = (time * 1.6).sin() * 0.55 + 1.1;
    let knot_scale = 1.0 + app.burst_energy * 0.14;
    let knot_mat = transform_3x4([0.0, knot_bob, 0.0], [time * 0.65, time * 0.9, time * 0.4], knot_scale);
    let mut knot_inst = meshes.knot.filled(Color::WHITE).transform(knot_mat).one_sided();
    if app.wireframe {
        knot_inst = knot_inst.outlined(pal.highlight.with_alpha(0.32));
    }
    instances.push(knot_inst);

    // 3. Counter-rotating inner glowing icosahedron core.
    let core_scale = 1.25 + (time * 3.8).sin() * 0.14 + app.burst_energy * 0.25;
    let core_mat = transform_3x4([0.0, knot_bob, 0.0], [-time * 1.4, -time * 1.9, time * 0.8], core_scale);
    instances.push(meshes.core.filled(Color::WHITE).outlined(pal.highlight.with_alpha(0.75)).transform(core_mat).one_sided());

    // 4. Six orbiting faceted 3D crystals (track their positions for 3D HUD tags!).
    let mut orb_positions = [[0.0f32; 3]; 6];
    for (i, slot) in orb_positions.iter_mut().enumerate() {
        let frac = i as f32 / 6.0;
        let angle = time * (0.72 + (i % 2) as f32 * 0.18) + frac * TAU;
        let radius = 7.4 + (time * 1.3 + frac * TAU).sin() * 0.9 + app.burst_energy * 0.7;
        let y = 1.3 + (angle * 2.0 + time).sin() * 2.2;
        let pos = [angle.cos() * radius, y, angle.sin() * radius];
        *slot = pos;
        let mat = transform_3x4(pos, [time * 1.7 + frac * 4.0, -angle * 1.5, time * 1.1], 0.78 + 0.15 * (time * 3.0 + i as f32).sin());
        let mut c_inst = meshes.crystal.filled(Color::WHITE).transform(mat).one_sided();
        if app.wireframe {
            c_inst = c_inst.outlined(pal.primary.with_alpha(0.6));
        }
        instances.push(c_inst);
    }

    // 5. Sixteen sweeping outer halo shards forming a tilted 3D ring.
    for i in 0..16 {
        let frac = i as f32 / 16.0;
        let angle = -time * 0.28 + frac * TAU;
        let r = 13.8 + (frac * TAU * 3.0 + time).sin() * 0.8;
        let x = angle.cos() * r;
        let z = angle.sin() * r;
        let y = 1.8 + x * 0.22 + (time * 1.5 + i as f32).sin() * 0.7;
        let mat = transform_3x4([x, y, z], [time * 0.8 + i as f32, angle, time * 1.2], 0.42);
        instances.push(meshes.shard.filled(Color::WHITE).outlined(pal.secondary.with_alpha(0.4)).transform(mat).one_sided());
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
        app.cam_pitch = (start[1] + delta.y * 0.006).clamp(-0.32, 1.12);
    }
    if let Some([_, dy]) = ui.wheel_delta(&scene_box) {
        app.cam_dist = (app.cam_dist - dy * 0.035).clamp(11.0, 44.0);
    }
    if scene_box.clicked
        && let Some(ptr) = ui.pointer()
    {
        app.spawn_burst(ptr.x - scene_box.rect.x, ptr.y - scene_box.rect.y, 28, false);
    }

    // Layer 1: Atmospheric Floating Radial Glow Orbs
    let (w, h) = (app.viewport_w, app.viewport_h);
    let orb1_x = w * (0.18 + 0.08 * (time * 0.55).sin());
    let orb1_y = h * (0.22 + 0.09 * (time * 0.43).cos());
    ui.el()
        .place(Align::Start)
        .offset(orb1_x - 160.0, orb1_y - 160.0)
        .size(320.0, 320.0)
        .gradient_around(&[(0.0, pal.primary.with_alpha(0.16)), (0.55, pal.primary.with_alpha(0.05)), (1.0, Color::NONE)])
        .show();

    let orb2_x = w * (0.82 + 0.07 * (time * 0.48 + 1.4).cos());
    let orb2_y = h * (0.68 + 0.08 * (time * 0.62).sin());
    ui.el()
        .place(Align::Start)
        .offset(orb2_x - 180.0, orb2_y - 180.0)
        .size(360.0, 360.0)
        .gradient_around(&[(0.0, pal.secondary.with_alpha(0.17)), (0.55, pal.secondary.with_alpha(0.05)), (1.0, Color::NONE)])
        .show();

    // Layer 2: Flowing Glowing 2D Bezier Energy Ribbons
    draw_energy_ribbons(ui, w, h, time, app.burst_energy, pal);

    // Layer 3: Projected 3D HUD Reticles & Live Coordinate Tags on Orbiting Crystals
    if app.tags_on {
        draw_3d_tags(ui, &camera, scene_box.rect, &orb_positions, time, pal);
    }

    // Layer 4: Interactive Shockwave Ripples, Sparks, and Pointer Trail
    draw_particles_and_trail(ui, app, pal);

    // Layer 5: Translucent Glassmorphic HUD Overlay
    draw_hud(ui, app, pal, total_tris);

    ui.close();
}

fn draw_energy_ribbons(ui: &mut Ui, w: f32, h: f32, time: f32, burst: f32, pal: Palette) {
    let ribbon_colors = [pal.primary, pal.secondary, pal.tertiary];
    for (idx, &col) in ribbon_colors.iter().enumerate() {
        let fi = idx as f32;
        let base_y = h * (0.76 + fi * 0.055);
        let amp = (28.0 + fi * 10.0) * (1.0 + burst * 0.55);
        let speed = 1.15 + fi * 0.35;
        let phase = time * speed + fi * 1.9;
        let k1 = TAU * 1.5;
        let k2 = TAU * 3.1;
        let sample = |u: f32| -> (f32, f32) {
            let y = base_y + (u * k1 + phase).sin() * amp + (u * k2 - phase * 1.3).cos() * (amp * 0.35);
            let dy_du = (u * k1 + phase).cos() * (amp * k1) - (u * k2 - phase * 1.3).sin() * (amp * 0.35 * k2);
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
            let x0 = (s - 1) as f32 * dx;
            let x1 = s as f32 * dx;
            let (y1, dy1) = sample(u1);
            // Exact cubic Hermite -> Bezier using true wave derivatives.
            let c1x = x0 + dx / 3.0;
            let c1y = y0 + dy0 * (du / 3.0);
            let c2x = x1 - dx / 3.0;
            let c2y = y1 - dy1 * (du / 3.0);
            path.cubic_to(c1x, c1y, c2x, c2y, x1, y1);
            (y0, dy0) = (y1, dy1);
        }
        ui.el().place(Align::Start).size(w, h).outline(&path, 5.5, col.with_alpha(0.14)).show();
        ui.el().place(Align::Start).size(w, h).outline(&path, 1.8, col.with_alpha(0.62)).show();
    }
}

fn draw_3d_tags(ui: &mut Ui, camera: &Camera, rect: taut::Rect, orbs: &[[f32; 3]; 6], time: f32, pal: Palette) {
    let t = ui.theme;
    for (i, &pos) in orbs.iter().enumerate() {
        let Some(screen) = camera.project(pos, rect) else { continue };
        let sx = screen.x - rect.x;
        let sy = screen.y - rect.y;
        if sx < 40.0 || sx > rect.w - 140.0 || sy < 72.0 || sy > rect.h - 90.0 {
            continue;
        }
        let pulse = 0.55 + 0.45 * (time * 3.4 + i as f32).sin();
        let accent = if i % 2 == 0 { pal.primary } else { pal.secondary };
        // Rotating diamond reticle around the 3D crystal
        let mut ret = Path::new();
        let r = 11.0 + pulse * 3.0;
        ret.move_to(18.0, 18.0 - r).line_to(18.0 + r, 18.0).line_to(18.0, 18.0 + r).line_to(18.0 - r, 18.0).close();
        ui.el().place(Align::Start).offset(sx - 18.0, sy - 18.0).size(36.0, 36.0).outline(&ret, 1.4, accent.with_alpha(0.82)).show();

        // Compact floating coordinate tag
        ui.row()
            .place(Align::Start)
            .offset(sx + 16.0, sy - 11.0)
            .pad((7.0, 3.0))
            .gap(5.0)
            .align(Align::Start, Align::Center)
            .fill(pal.panel.with_alpha(0.76))
            .border(accent.with_alpha(0.55), 1.0)
            .radius(5.0)
            .open();
        ui.el().size(6.0, 6.0).radius(3.0).fill(accent.with_alpha(0.5 + 0.5 * pulse)).show();
        ui.text(&format!("ORB-0{}  {:.1}m", i + 1, pos[1] + 5.6), t.small_font.mono(), Color::WHITE.with_alpha(0.92));
        ui.close();
    }
}

fn draw_particles_and_trail(ui: &mut Ui, app: &Showcase, pal: Palette) {
    let (w, h) = (app.viewport_w, app.viewport_h);

    // Expanding shockwave ripples
    for r in &app.ripples {
        if r.age < 0.0 {
            continue;
        }
        let u = (r.age / 1.15).clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - u).powi(3);
        let rad = 12.0 + ease * r.max_r;
        let alpha = (1.0 - u).powi(2) * 0.85;
        let mut ring = Path::new();
        ring.circle(r.x, r.y, rad);
        ui.el().place(Align::Start).size(w, h).outline(&ring, 2.0 + (1.0 - u) * 3.5, r.color.with_alpha(alpha)).show();
    }

    // Physics spark particles with glow halos
    for s in &app.sparks {
        let u = (s.age / s.life).clamp(0.0, 1.0);
        let alpha = (1.0 - u).powf(1.4);
        let sz = s.size * (1.0 - u * 0.55);
        let glow = sz * 3.2;
        ui.el()
            .place(Align::Start)
            .offset(s.x - glow * 0.5, s.y - glow * 0.5)
            .size(glow, glow)
            .gradient_around(&[(0.0, s.color.with_alpha(alpha * 0.65)), (1.0, Color::NONE)])
            .show();
        ui.el().place(Align::Start).offset(s.x - sz * 0.5, s.y - sz * 0.5).size(sz, sz).radius(sz * 0.5).fill(Color::WHITE.with_alpha(alpha)).show();
    }

    // True C1 centripetal Catmull-Rom cubic Bezier pointer trail (zero straight-line polylines)
    let mut pts: Vec<[f32; 2]> = app.trail.iter().map(|(p, _)| *p).collect();
    if let Some(ptr) = ui.pointer() {
        let cur = [ptr.x, ptr.y];
        if pts.last().is_some_and(|p| (p[0] - cur[0]).hypot(p[1] - cur[1]) > 1.5) {
            pts.push(cur);
        }
    }
    if pts.len() >= 2 {
        let mut tp = Path::new();
        smooth_catmull_rom(&mut tp, &pts);
        ui.el().place(Align::Start).size(w, h).outline(&tp, 7.0, pal.primary.with_alpha(0.20)).show();
        ui.el().place(Align::Start).size(w, h).outline(&tp, 2.4, pal.highlight.with_alpha(0.82)).show();
    }
}

/// Converts sampled points into a continuous C1 centripetal Catmull-Rom cubic Bezier spline.
fn smooth_catmull_rom(path: &mut Path, pts: &[[f32; 2]]) {
    let n = pts.len();
    if n < 2 {
        return;
    }
    path.move_to(pts[0][0], pts[0][1]);
    if n == 2 {
        let mid = [(pts[0][0] + pts[1][0]) * 0.5, (pts[0][1] + pts[1][1]) * 0.5];
        path.quad_to(mid[0], mid[1], pts[1][0], pts[1][1]);
        return;
    }
    let dt_half = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).hypot(a[1] - b[1]).max(1e-3).sqrt();
    for i in 0..(n - 1) {
        let p0 = if i == 0 { [2.0 * pts[0][0] - pts[1][0], 2.0 * pts[0][1] - pts[1][1]] } else { pts[i - 1] };
        let p1 = pts[i];
        let p2 = pts[i + 1];
        let p3 = if i + 2 < n { pts[i + 2] } else { [2.0 * pts[n - 1][0] - pts[n - 2][0], 2.0 * pts[n - 1][1] - pts[n - 2][1]] };

        let t01 = dt_half(p0, p1);
        let t12 = dt_half(p1, p2);
        let t23 = dt_half(p2, p3);

        // Non-uniform centripetal Catmull-Rom tangents scaled to [0, t12] -> cubic Bezier control points.
        let m1x = (p2[0] - p1[0]) + t12 * ((p1[0] - p0[0]) / t01 - (p2[0] - p0[0]) / (t01 + t12));
        let m1y = (p2[1] - p1[1]) + t12 * ((p1[1] - p0[1]) / t01 - (p2[1] - p0[1]) / (t01 + t12));
        let m2x = (p2[0] - p1[0]) + t12 * ((p3[0] - p2[0]) / t23 - (p3[0] - p1[0]) / (t12 + t23));
        let m2y = (p2[1] - p1[1]) + t12 * ((p3[1] - p2[1]) / t23 - (p3[1] - p1[1]) / (t12 + t23));

        path.cubic_to(p1[0] + m1x / 3.0, p1[1] + m1y / 3.0, p2[0] - m2x / 3.0, p2[1] - m2y / 3.0, p2[0], p2[1]);
    }
}

fn draw_hud(ui: &mut Ui, app: &mut Showcase, pal: Palette, total_tris: usize) {
    let t = ui.theme;
    let time = app.sim_time;

    // === TOP FLOATING BAR ===
    ui.row()
        .w(Length::Grow(1.0))
        .place((Align::Start, Align::Start))
        .pad((16.0, 14.0))
        .gap(10.0)
        .align(Align::Start, Align::Center)
        .open();

    // Brand + Live Telemetry Pill
    ui.row()
        .pad((14.0, 9.0))
        .gap(12.0)
        .align(Align::Start, Align::Center)
        .fill(pal.panel.with_alpha(0.78))
        .border(pal.primary.with_alpha(0.45), 1.0)
        .radius(12.0)
        .shadow(16.0)
        .open();

    // Animated pulsing orb badge
    let pulse = 0.5 + 0.5 * (time * 4.2).sin();
    ui.el()
        .size(12.0, 12.0)
        .radius(6.0)
        .gradient_around(&[(0.0, pal.highlight), (0.6, pal.primary), (1.0, pal.primary.with_alpha(0.25 + 0.55 * pulse))])
        .show();

    ui.column().gap(1.0).open();
    ui.text("TAUT LIVE 3D & MOTION", t.font.bold(), Color::WHITE);
    ui.text("Zero deps · Multi-core 3D + Vector FX · Drag to orbit · Click to burst", t.small_font, Color::WHITE.with_alpha(0.65));
    ui.close();

    stat_chip(ui, "FPS", &format!("{:.0}", app.fps_smooth), pal.primary);
    stat_chip(ui, "FRAME", &format!("{:.1} ms", app.frame_ms_smooth), pal.secondary);
    stat_chip(ui, "3D TRIS", &format!("{total_tris}"), pal.tertiary);
    stat_chip(ui, "SPARKS", &format!("{}", app.sparks.len()), pal.highlight);
    ui.close();

    ui.spacer();

    // Palette Switcher Pill
    ui.row()
        .pad((8.0, 6.0))
        .gap(6.0)
        .align(Align::Start, Align::Center)
        .fill(pal.panel.with_alpha(0.78))
        .border(Color::WHITE.with_alpha(0.14), 1.0)
        .radius(12.0)
        .shadow(14.0)
        .open();
    for (idx, p) in PALETTES.iter().enumerate() {
        let active = app.palette == idx;
        let btn = ui
            .row()
            .pad((9.0, 5.0))
            .gap(6.0)
            .align(Align::Start, Align::Center)
            .fill(if active { p.primary.with_alpha(0.25) } else { Color::NONE })
            .border(if active { p.primary.with_alpha(0.85) } else { Color::WHITE.with_alpha(0.08) }, 1.0)
            .radius(8.0)
            .sense()
            .open();
        ui.el().size(9.0, 9.0).radius(4.5).gradient_along(45.0, &[(0.0, p.primary), (1.0, p.secondary)]).show();
        ui.text(p.name, t.small_font.bold(), if active { Color::WHITE } else { Color::WHITE.with_alpha(0.72) });
        ui.close();
        if btn.clicked {
            app.palette = idx;
            app.spawn_burst(app.viewport_w * 0.5, app.viewport_h * 0.48, 36, true);
        }
    }
    ui.close();
    ui.close();

    // === BOTTOM-LEFT LIVE SPECTRUM + LISSAJOUS PULSE CARD ===
    ui.column()
        .place((Align::Start, Align::End))
        .offset(16.0, -16.0)
        .w(Length::Px(332.0))
        .pad(14.0)
        .gap(10.0)
        .fill(pal.panel.with_alpha(0.78))
        .border(pal.secondary.with_alpha(0.38), 1.0)
        .radius(14.0)
        .shadow(18.0)
        .open();

    ui.row().align(Align::Start, Align::Center).gap(8.0).open();
    ui.text("HARMONIC WAVE MONITOR", t.small_font.bold(), pal.primary);
    ui.spacer();
    let energy_pct = ((0.35 + 0.35 * (time * 1.7).sin() + app.burst_energy * 0.45).clamp(0.0, 1.0) * 100.0) as u32;
    ui.text(&format!("ENERGY {energy_pct}%"), t.small_font.mono(), pal.highlight);
    ui.close();

    ui.row().gap(12.0).align(Align::Start, Align::Center).open();

    // Animated Lissajous orbital scope using exact derivative cubic Bezier segments
    let scope_size = 76.0;
    let mut liss = Path::new();
    let mut liss2 = Path::new();
    let segs = 24;
    let da = TAU / segs as f32;
    let liss_pt = |a: f32, fx: f32, px: f32, fy: f32, py: f32, r: f32| -> (f32, f32, f32, f32) {
        let x = 38.0 + (a * fx + px).sin() * r;
        let y = 38.0 + (a * fy + py).cos() * r;
        let dx = (a * fx + px).cos() * (r * fx);
        let dy = -(a * fy + py).sin() * (r * fy);
        (x, y, dx, dy)
    };
    let (mut x0, mut y0, mut dx0, mut dy0) = liss_pt(0.0, 3.0, time * 2.1, 2.0, -time * 1.5, 29.0);
    let (mut u0, mut v0, mut du0, mut dv0) = liss_pt(0.0, 2.0, -time * 1.8, 5.0, time * 1.3, 22.0);
    liss.move_to(x0, y0);
    liss2.move_to(u0, v0);
    for s in 1..=segs {
        let a = s as f32 * da;
        let (x1, y1, dx1, dy1) = liss_pt(a, 3.0, time * 2.1, 2.0, -time * 1.5, 29.0);
        let (u1, v1, du1, dv1) = liss_pt(a, 2.0, -time * 1.8, 5.0, time * 1.3, 22.0);
        let k = da / 3.0;
        liss.cubic_to(x0 + dx0 * k, y0 + dy0 * k, x1 - dx1 * k, y1 - dy1 * k, x1, y1);
        liss2.cubic_to(u0 + du0 * k, v0 + dv0 * k, u1 - du1 * k, v1 - dv1 * k, u1, v1);
        (x0, y0, dx0, dy0) = (x1, y1, dx1, dy1);
        (u0, v0, du0, dv0) = (u1, v1, du1, dv1);
    }
    liss.close();
    liss2.close();
    ui.el()
        .flow(Flow::Stack)
        .size(scope_size, scope_size)
        .radius(38.0)
        .fill(pal.bg.with_alpha(0.82))
        .border(pal.primary.with_alpha(0.35), 1.0)
        .open();
    ui.el().size(scope_size, scope_size).outline(&liss, 1.6, pal.primary.with_alpha(0.85)).show();
    ui.el().size(scope_size, scope_size).outline(&liss2, 1.3, pal.secondary.with_alpha(0.8)).show();
    let dot_x = 38.0 + (time * 3.6).sin() * 29.0 - 3.5;
    let dot_y = 38.0 + (time * 2.4).cos() * 29.0 - 3.5;
    ui.el().place(Align::Start).offset(dot_x, dot_y).size(7.0, 7.0).radius(3.5).fill(pal.highlight).show();
    ui.close();

    // 22-band live animated gradient equalizer bars
    ui.row().h(Length::Px(74.0)).gap(4.0).align(Align::Start, Align::End).open();
    for b in 0..22 {
        let fb = b as f32 / 21.0;
        let v1 = (time * 4.6 + fb * 7.5).sin() * 0.5 + 0.5;
        let v2 = (time * 2.9 - fb * 11.0).cos() * 0.5 + 0.5;
        let center_boost = 1.0 - (fb - 0.5).abs() * 0.9;
        let h_bar = (10.0 + (v1 * 0.58 + v2 * 0.42) * center_boost * (52.0 + app.burst_energy * 16.0)).clamp(8.0, 72.0);
        let top_col = gradient3(pal.primary, pal.secondary, pal.highlight, fb);
        ui.el()
            .size(5.5, h_bar)
            .radius(3.0)
            .gradient(top_col, pal.tertiary.with_alpha(0.35))
            .show();
    }
    ui.close();
    ui.close();

    // Animated gradient pulse bar
    let bar_fill = (0.25 + 0.75 * ((time * 1.4).sin() * 0.5 + 0.5 + app.burst_energy * 0.35).clamp(0.0, 1.0)) * 304.0;
    ui.el().size(304.0, 6.0).radius(3.0).fill(Color::WHITE.with_alpha(0.1)).open();
    ui.el()
        .size(bar_fill, 6.0)
        .radius(3.0)
        .gradient_across(pal.primary, pal.secondary)
        .show();
    ui.close();
    ui.close();

    // === BOTTOM-RIGHT COLLAPSIBLE CONTROL DOCK ===
    let open_amt = ui.animate(ui.id("controls_drawer"), if app.controls_open { 1.0 } else { 0.0 }, Duration::from_millis(240));
    ui.column()
        .place((Align::End, Align::End))
        .offset(-16.0, -16.0)
        .w(Length::Px(286.0))
        .pad(14.0)
        .gap(9.0)
        .fill(pal.panel.with_alpha(0.82))
        .border(pal.primary.with_alpha(0.42), 1.0)
        .radius(14.0)
        .shadow(20.0)
        .open();

    ui.row().align(Align::Start, Align::Center).gap(8.0).open();
    ui.text("EFFECT CONTROLS", t.small_font.bold(), pal.primary);
    ui.spacer();
    if ui.button(if app.controls_open { "Hide" } else { "Controls" }).clicked {
        app.controls_open = !app.controls_open;
    }
    ui.close();

    if open_amt > 0.02 {
        ui.column().gap(8.0).opacity(open_amt).open();
        ui.row().gap(8.0).open();
        let pause_label = if app.paused { "Resume" } else { "Pause" };
        ui.toggle(&mut app.paused, pause_label);
        ui.toggle(&mut app.wireframe, "Wireframe");
        ui.toggle(&mut app.auto_orbit, "Orbit");
        ui.close();

        ui.row().gap(10.0).open();
        ui.checkbox(&mut app.waves_on, "3D Waves");
        ui.checkbox(&mut app.tags_on, "3D Tags");
        ui.close();

        ui.row().gap(8.0).align(Align::Start, Align::Center).open();
        ui.text("Speed", t.small_font, Color::WHITE.with_alpha(0.75));
        ui.slider(&mut app.speed, 0.0..=3.0);
        ui.text(&format!("{:.1}x", app.speed), t.small_font.mono(), pal.primary);
        ui.close();

        ui.row().gap(8.0).align(Align::Start, Align::Center).open();
        ui.text("Waves", t.small_font, Color::WHITE.with_alpha(0.75));
        ui.slider(&mut app.wave_height, 0.0..=2.4);
        ui.text(&format!("{:.1}", app.wave_height), t.small_font.mono(), pal.secondary);
        ui.close();

        if ui.primary_button("Supernova Burst  [B]").clicked {
            let (cx, cy) = (app.viewport_w * 0.5, app.viewport_h * 0.46);
            app.spawn_burst(cx, cy, 52, true);
        }
        ui.close();
    }
    ui.close();
}

fn stat_chip(ui: &mut Ui, label: &str, value: &str, color: Color) {
    let t = ui.theme;
    ui.column()
        .pad((8.0, 3.0))
        .fill(color.with_alpha(0.11))
        .border(color.with_alpha(0.32), 1.0)
        .radius(7.0)
        .open();
    ui.text(label, t.small_font, Color::WHITE.with_alpha(0.55));
    ui.text(value, t.small_font.bold().mono(), color);
    ui.close();
}

fn main() {
    let mut app = Showcase::new();
    let window = Window { title: "taut — Live 3D & Animation Showcase", width: 1280.0, height: 760.0, ..Default::default() };
    taut::run(window, move |ui| describe(&mut app, ui));
}
