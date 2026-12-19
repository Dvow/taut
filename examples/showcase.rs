//! All-in-one interactive showcase for taut: zero dependencies, live Phong/Blinn-Phong textured
//! and chrome 3D world, frosted-glass backdrop blur, damped springs, node graph, 10k editable
//! sortable table, streaming & zoomable charts, Rust code editor, struct inspector, markdown,
//! WYSIWYG rich editor, SVG & Bezier sketch pad, Dock/Tree/PanZoom/Drag-and-Drop workspace,
//! floating panels, second OS window, command palette, gamepad nav, PDF export, and printing.
//!   cargo run --release --example showcase
#![windows_subsystem = "windows"]
use std::f32::consts::TAU;
use std::time::{Duration, Instant};
use taut::{
    Align, Camera, CellEditor, CellValue, Chart, ChartView, CodeEditor, Color, Column, Date, Dock, Drawing, Field, FileDialog, Flow, Font, Graph, Inspector, Key, Length, Markdown, Mesh, MeshInstance,
    Mods, Node, PanZoom, Panel, Paper, Path, Pen, Picture, PrintJob, PrintOutcome, RichDoc, Role, SecondWindow, Selection, Series, Severity, Shadow, Span, Spring, Syntax, Table, Theme, Time,
    TimelineTrack, TreeItem, TreeView, Ui, Window, geom::rect,
};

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
        panel: Color::rgb(0x0c1228),
        primary: Color::rgb(0x00e5ff),
        secondary: Color::rgb(0xff2bd6),
        tertiary: Color::rgb(0x7c5cff),
        highlight: Color::rgb(0xfff0b8),
        wire: Color::rgb(0x38f2ff),
    },
    Palette {
        name: "Aurora",
        bg: Color::rgb(0x040b12),
        panel: Color::rgb(0x091a26),
        primary: Color::rgb(0x00f5a8),
        secondary: Color::rgb(0x00c2ff),
        tertiary: Color::rgb(0x9b5cff),
        highlight: Color::rgb(0xd8fff2),
        wire: Color::rgb(0x4dffca),
    },
    Palette {
        name: "Solar",
        bg: Color::rgb(0x110508),
        panel: Color::rgb(0x220c12),
        primary: Color::rgb(0xff6b1a),
        secondary: Color::rgb(0xff1e56),
        tertiary: Color::rgb(0xffc837),
        highlight: Color::rgb(0xfff4c4),
        wire: Color::rgb(0xff9e44),
    },
    Palette {
        name: "Synth",
        bg: Color::rgb(0x0d0418),
        panel: Color::rgb(0x1a0a30),
        primary: Color::rgb(0xff3c9e),
        secondary: Color::rgb(0x24e0ff),
        tertiary: Color::rgb(0xff8c42),
        highlight: Color::rgb(0xfff099),
        wire: Color::rgb(0xff77c8),
    },
];

const TABS: [&str; 10] = ["3D", "Charts", "Nodes", "Code", "Widgets", "Vector", "Lab", "Dock", "Game", "Game2"];
const GAME_TAB: usize = 8;
const GAME2_TAB: usize = 9;
const SCULPTURES: [&str; 4] = ["Torus Knot", "DNA Helix", "Crystal Star", "Holo Cube"];
const GRID: usize = 28;
const KNOT_SEGS: usize = 76;
const KNOT_SIDES: usize = 16;
const TABLE_ROWS: usize = 10_000;

const SAMPLE_RUST: &str = r#"use taut::{Color, Spring, Window};

fn main() {
    let mut open = false;
    taut::run(Window::default(), move |ui| {
        let slide = ui.spring(ui.id("drawer"), open as u8 as f32, Spring::SNAPPY);
        ui.column()
            .pad(16.0)
            .radius(14.0)
            .backdrop_blur(14.0)
            .fill(Color::rgba(14, 20, 42, 145))
            .open();
        ui.label(&format!("Spring: {:.2}", slide));
        if ui.primary_button("Toggle").clicked {
            open = !open;
        }
        ui.close();
    });
}
"#;

const SAMPLE_MD: &str = "# taut Studio\n\nEverything in this window runs with **0 third-party crates**:\n\n- **Multi-core 3D** (`El::scene`) with smooth liquid-chrome shading\n- **Frosted glass** (`El::backdrop_blur`) + **damped springs** (`Ui::spring`)\n- **10,000-row virtualized tables** (`Ui::rows`), **charts**, **node graphs**, **code editor**, **SVG**, and **PDF**\n\nEdit the `SceneConfig` inspector above or drag nodes in **Node Graph** to drive the live 3D world behind this glass.";

const SVG_EMBLEM: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120">
  <defs>
    <linearGradient id="g1" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="#00e5ff"/>
      <stop offset="50%" stop-color="#7c5cff"/>
      <stop offset="100%" stop-color="#ff2bd6"/>
    </linearGradient>
  </defs>
  <circle cx="60" cy="60" r="52" fill="none" stroke="url(#g1)" stroke-width="5"/>
  <polygon points="60,14 98,38 98,82 60,106 22,82 22,38" fill="url(#g1)" fill-opacity="0.22" stroke="url(#g1)" stroke-width="2.5"/>
  <path d="M36 62 L54 80 L86 42" fill="none" stroke="#ffffff" stroke-width="7" stroke-linecap="round" stroke-linejoin="round"/>
</svg>"##;

const TABLE_COLS: [Column; 4] =
    [Column::new("Node ID").px(108.0), Column::new("Region").px(110.0).editable(CellEditor::Text), Column::new("Load %").px(84.0).align(Align::End), Column::new("Latency").px(92.0).align(Align::End)];

#[derive(Clone)]
struct SceneConfig {
    title: String,
    speed: f32,
    wave_height: f32,
    blur: f32,
    wireframe: bool,
    waves_on: bool,
    auto_orbit: bool,
}

taut::inspect!(SceneConfig {
    title: "Title",
    speed: Field::new("Speed").unit("x").range(0.0, 3.0),
    wave_height: Field::new("Wave amp").range(0.0, 2.4),
    blur: Field::new("Glass blur").unit("px").range(0.0, 32.0),
    wireframe: "Wireframe",
    waves_on: "3D Waves",
    auto_orbit: "Auto-orbit",
});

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

struct KnotGeom {
    pts: Vec<[f32; 3]>,
    norms: Vec<[f32; 3]>,
    uvs: Vec<f32>,
    tris: Vec<[u32; 3]>,
}

struct Meshes {
    terrain: Mesh,
    knot: Mesh,
    helix: Mesh,
    star: Mesh,
    cube: Mesh,
    holo_tex: Picture,
    ring: Mesh,
    crystal: Mesh,
    core: Mesh,
    shard: Mesh,
    ship: Mesh,
    bolt: Mesh,
    track: Mesh,
    sphere: Mesh,
    capsule: Mesh,
    char_torso: Mesh,
    char_head: Mesh,
    cape: Mesh,
    gold_shard: Mesh,
    sword: Mesh,
    slash_arc: Mesh,
    shadow_disc: Mesh,
    stone_tex: Picture,
    world_static: Mesh,
    world_stone: Mesh,
    world_ring: Mesh,
    emblem: Drawing,
    terrain_tris: Vec<[u32; 3]>,
    terrain_pts: Vec<[f32; 3]>,
    terrain_cols: Vec<Color>,
    knot_geom: KnotGeom,
    knot_cols: Vec<Color>,
    helix_geom: KnotGeom,
    helix_cols: Vec<Color>,
    total_tris: usize,
}

struct TableRow {
    id: u32,
    region: String,
    load: u16,
    latency_us: u16,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GameKind {
    Ring,
    Cube,
    Spire,
}

struct GameEntity {
    kind: GameKind,
    x: f32,
    z: f32,
    spin: f32,
    alive: bool,
}

struct VoidRunner {
    ship_x: f32,
    ship_vx: f32,
    ship_roll: f32,
    dash_timer: f32,
    dash_cd: f32,
    fire_cd: f32,
    invuln: f32,
    shake: f32,
    distance: f32,
    speed: f32,
    score: u32,
    best: u32,
    combo: u32,
    destroyed: u32,
    shields: u8,
    game_over: bool,
    last_ptr_x: f32,
    entities: Vec<GameEntity>,
    bolts: Vec<[f32; 3]>,
    spawn_cd: f32,
    rng: u64,
}

impl VoidRunner {
    fn new() -> Self {
        let mut g = Self {
            ship_x: 0.0,
            ship_vx: 0.0,
            ship_roll: 0.0,
            dash_timer: 0.0,
            dash_cd: 0.0,
            fire_cd: 0.0,
            invuln: 0.0,
            shake: 0.0,
            distance: 0.0,
            speed: 38.0,
            score: 0,
            best: 0,
            combo: 1,
            destroyed: 0,
            shields: 3,
            game_over: false,
            last_ptr_x: -1.0,
            entities: Vec::with_capacity(32),
            bolts: Vec::with_capacity(24),
            spawn_cd: 0.15,
            rng: 0x517c_c1b7_2722_0a95,
        };
        g.seed_opening_wave();
        g
    }

    fn reset(&mut self) {
        let best = self.best.max(self.score);
        let rng = self.rng;
        *self = Self::new();
        (self.best, self.rng) = (best, rng ^ 0x9e37_79b9_7f4a_7c15);
    }

    fn next_rand(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        ((self.rng >> 40) as f32) / ((1u32 << 24) as f32)
    }

    fn seed_opening_wave(&mut self) {
        self.entities.clear();
        for i in 0..7 {
            let z = -34.0 - i as f32 * 14.0;
            let x = ((i as f32 * 1.9).sin()) * 5.2;
            let kind = if i % 3 == 0 {
                GameKind::Ring
            } else if i % 3 == 1 {
                GameKind::Cube
            } else {
                GameKind::Spire
            };
            self.entities.push(GameEntity { kind, x, z, spin: i as f32 * 0.9, alive: true });
        }
    }
}

struct WorldNpc {
    name: &'static str,
    role: &'static str,
    x: f32,
    z: f32,
    home_x: f32,
    home_z: f32,
    yaw: f32,
    walk_phase: f32,
    patrol_r: f32,
    body_color: Color,
    accent: Color,
    line_before: &'static str,
    line_after: &'static str,
}

struct WorldEnemy {
    name: &'static str,
    is_boss: bool,
    x: f32,
    z: f32,
    home_x: f32,
    home_z: f32,
    yaw: f32,
    walk_phase: f32,
    hp: u8,
    max_hp: u8,
    hit_flash: f32,
    telegraph: f32,
    lunge_cd: f32,
    respawn: f32,
    vx: f32,
    vz: f32,
}

struct WorldShard {
    x: f32,
    z: f32,
    y_bonus: f32,
    collected: bool,
}

struct WorldPlatform {
    x: f32,
    z: f32,
    w: f32,
    d: f32,
    top_y: f32,
    textured: bool,
    color: Color,
}

struct EnergyWave {
    x: f32,
    y: f32,
    z: f32,
    vx: f32,
    vz: f32,
    yaw: f32,
    life: f32,
}

struct FloatingText {
    pos: [f32; 3],
    text: String,
    color: Color,
    age: f32,
    life: f32,
}

struct AetherWorld {
    px: f32,
    py: f32,
    pz: f32,
    vx: f32,
    vy: f32,
    vz: f32,
    yaw: f32,
    walk_phase: f32,
    grounded: bool,
    coyote: f32,
    jumps_left: u8,
    roll_timer: f32,
    roll_cd: f32,
    cam_yaw: f32,
    cam_pitch: f32,
    cam_dist: f32,
    cam_pos: [f32; 3],
    cam_shake: f32,
    cam_dragged: bool,
    hp: u8,
    max_hp: u8,
    level: u8,
    stamina: f32,
    xp: u32,
    invuln: f32,
    hitstop: f32,
    slash_timer: f32,
    slash_cd: f32,
    slash_pending_hit: bool,
    combo_step: u8,
    combo_window: f32,
    wave_cd: f32,
    heal_accum: f32,
    time: f32,
    boss_defeated: bool,
    talk_npc: Option<usize>,
    near_npc: Option<usize>,
    npcs: Vec<WorldNpc>,
    enemies: Vec<WorldEnemy>,
    shards: Vec<WorldShard>,
    platforms: Vec<WorldPlatform>,
    jump_pads: Vec<[f32; 3]>,
    trees: Vec<([f32; 2], f32, bool)>,
    waves: Vec<EnergyWave>,
    popups: Vec<FloatingText>,
}

impl AetherWorld {
    fn new() -> Self {
        let east_h = world_height(18.0, -9.5);
        let north_h = world_height(-4.0, -24.0);
        let platforms = vec![
            // Central shrine dais (two wide stone-textured tiers + stairs)
            WorldPlatform { x: 0.0, z: 0.0, w: 9.6, d: 9.6, top_y: 0.52, textured: true, color: Color::WHITE },
            WorldPlatform { x: 0.0, z: 0.0, w: 5.6, d: 5.6, top_y: 1.08, textured: true, color: Color::WHITE },
            // Stepping stones & elevated Eastern Crystal Ruin
            WorldPlatform { x: 14.0, z: -6.0, w: 3.6, d: 3.6, top_y: world_height(14.0, -6.0) + 1.15, textured: true, color: Color::WHITE },
            WorldPlatform { x: 18.0, z: -9.5, w: 5.4, d: 5.4, top_y: east_h + 2.25, textured: true, color: Color::WHITE },
            // Floating Sky Island above the valley (easily reached via the Eastern Ruins jump pad!)
            WorldPlatform { x: 12.5, z: -13.5, w: 6.2, d: 6.2, top_y: 5.6, textured: true, color: Color::rgb(0xc7d8ff) },
            // Northern Boss Watchtower Arena plinth
            WorldPlatform { x: -4.0, z: -24.0, w: 10.5, d: 10.5, top_y: north_h + 1.1, textured: true, color: Color::WHITE },
            // Southern Pond timber pier
            WorldPlatform { x: 2.0, z: 16.5, w: 3.8, d: 7.4, top_y: 0.28, textured: false, color: Color::rgb(0x8c5e3c) },
        ];
        let jump_pads = vec![[11.2, world_height(11.2, -3.5) + 0.08, -3.5], [18.0, east_h + 2.33, -9.5], [-9.5, world_height(-9.5, -18.5) + 0.08, -18.5]];
        let npcs = vec![
            WorldNpc {
                name: "Elder Lyra",
                role: "Shrine Keeper",
                x: -3.0,
                z: -2.4,
                home_x: -3.0,
                home_z: -2.4,
                yaw: 0.6,
                walk_phase: 0.0,
                patrol_r: 0.0,
                body_color: Color::rgb(0x2563eb),
                accent: Color::rgb(0xfde047),
                line_before: "Welcome, Knight! Gather the 7 Aether Shards across the valley, ruins, and floating Sky Island — then challenge the Aether Warden on the northern ridge!",
                line_after: "All 7 Aether Shards sing in unison! Your blade glows with full resonance — the realm is safe!",
            },
            WorldNpc {
                name: "Forge-Bot K9",
                role: "Blade Smith",
                x: 8.2,
                z: 4.5,
                home_x: 8.2,
                home_z: 4.5,
                yaw: -1.2,
                walk_phase: 0.0,
                patrol_r: 2.0,
                body_color: Color::rgb(0x0d9488),
                accent: Color::rgb(0x38bdf8),
                line_before: "Tap Click / F for a 3-hit sword combo! Hold Shift to sprint, press C to dodge-roll, R (or Right-Click) for a crescent Aether Wave, and Space twice to double jump!",
                line_after: "Combat telemetry peak! Your Energy Blade is operating at maximum resonance!",
            },
            WorldNpc {
                name: "Scout Vex",
                role: "Ridge Ranger",
                x: -11.0,
                z: -11.5,
                home_x: -11.0,
                home_z: -11.5,
                yaw: 2.1,
                walk_phase: 0.0,
                patrol_r: 4.4,
                body_color: Color::rgb(0x16a34a),
                accent: Color::rgb(0x86efac),
                line_before: "Step onto the glowing cyan Jump Pads to vault onto the Eastern Ruins and the Floating Sky Island! Watch out for the Warden's red `!` telegraph before it lunges!",
                line_after: "What a climb! Not many travelers reach the Sky Island and best the northern ridge.",
            },
        ];
        let enemies = vec![
            WorldEnemy {
                name: "Crimson Sentinel",
                is_boss: false,
                x: 15.5,
                z: -1.5,
                home_x: 15.5,
                home_z: -1.5,
                yaw: 0.0,
                walk_phase: 0.0,
                hp: 4,
                max_hp: 4,
                hit_flash: 0.0,
                telegraph: 0.0,
                lunge_cd: 1.5,
                respawn: 0.0,
                vx: 0.0,
                vz: 0.0,
            },
            WorldEnemy {
                name: "Crimson Sentinel",
                is_boss: false,
                x: -16.5,
                z: -6.0,
                home_x: -16.5,
                home_z: -6.0,
                yaw: 1.5,
                walk_phase: 1.2,
                hp: 4,
                max_hp: 4,
                hit_flash: 0.0,
                telegraph: 0.0,
                lunge_cd: 2.0,
                respawn: 0.0,
                vx: 0.0,
                vz: 0.0,
            },
            WorldEnemy {
                name: "Aether Warden",
                is_boss: true,
                x: -4.0,
                z: -24.0,
                home_x: -4.0,
                home_z: -24.0,
                yaw: 0.0,
                walk_phase: 0.0,
                hp: 14,
                max_hp: 14,
                hit_flash: 0.0,
                telegraph: 0.0,
                lunge_cd: 2.2,
                respawn: 0.0,
                vx: 0.0,
                vz: 0.0,
            },
        ];
        let shards = vec![
            WorldShard { x: 0.0, z: 0.0, y_bonus: 2.2, collected: false },
            WorldShard { x: 18.0, z: -9.5, y_bonus: 3.4, collected: false },
            WorldShard { x: 12.5, z: -13.5, y_bonus: 6.9 - world_height(12.5, -13.5), collected: false },
            WorldShard { x: -4.0, z: -24.0, y_bonus: 2.5, collected: false },
            WorldShard { x: 2.0, z: 19.3, y_bonus: 1.35, collected: false },
            WorldShard { x: -19.0, z: 8.5, y_bonus: 1.45, collected: false },
            WorldShard { x: 19.5, z: 13.0, y_bonus: 1.45, collected: false },
        ];
        let trees = vec![
            ([-11.0, 6.0], 1.15, false),
            ([-16.0, 12.0], 1.35, true),
            ([-22.0, 4.0], 1.25, false),
            ([-24.0, -5.0], 1.4, false),
            ([-18.0, -16.0], 1.2, true),
            ([-12.5, -25.0], 1.3, false),
            ([6.5, -25.5], 1.35, true),
            ([14.5, -20.5], 1.2, false),
            ([23.0, -14.0], 1.4, false),
            ([24.0, -2.0], 1.15, true),
            ([22.0, 9.0], 1.3, false),
            ([15.0, 16.5], 1.2, true),
            ([10.5, 11.5], 1.0, false),
            ([-8.0, 17.0], 1.25, false),
            ([-14.5, 19.5], 1.1, true),
            ([-25.0, 15.0], 1.45, false),
            ([26.0, 18.0], 1.3, false),
            ([4.2, -12.5], 1.05, true),
        ];
        let spawn_y = ground_on_platforms(&platforms, 0.0, 5.8, 0.5);
        Self {
            px: 0.0,
            py: spawn_y,
            pz: 5.8,
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            yaw: std::f32::consts::PI,
            walk_phase: 0.0,
            grounded: true,
            coyote: 0.12,
            jumps_left: 2,
            roll_timer: 0.0,
            roll_cd: 0.0,
            cam_yaw: 0.0,
            cam_pitch: 0.34,
            cam_dist: 13.0,
            cam_pos: [0.0, 6.4, 18.0],
            cam_shake: 0.0,
            cam_dragged: false,
            hp: 5,
            max_hp: 5,
            level: 1,
            stamina: 1.0,
            xp: 0,
            invuln: 0.0,
            hitstop: 0.0,
            slash_timer: 0.0,
            slash_cd: 0.0,
            slash_pending_hit: false,
            combo_step: 0,
            combo_window: 0.0,
            wave_cd: 0.0,
            heal_accum: 0.0,
            time: 0.0,
            boss_defeated: false,
            talk_npc: None,
            near_npc: None,
            npcs,
            enemies,
            shards,
            platforms,
            jump_pads,
            trees,
            waves: Vec::with_capacity(8),
            popups: Vec::with_capacity(16),
        }
    }

    fn spawn_popup(&mut self, pos: [f32; 3], text: impl Into<String>, color: Color) {
        if self.popups.len() >= 18 {
            self.popups.remove(0);
        }
        self.popups.push(FloatingText { pos, text: text.into(), color, age: 0.0, life: 1.15 });
    }

    fn add_xp(&mut self, amount: u32, pos: [f32; 3]) {
        self.xp += amount;
        let next_lvl = (1 + self.xp / 500).min(9) as u8;
        if next_lvl > self.level {
            self.level = next_lvl;
            self.max_hp = (5 + (self.level - 1).min(3)).min(8);
            self.hp = self.max_hp;
            self.spawn_popup([pos[0], pos[1] + 0.9, pos[2]], format!("LEVEL {}!", self.level), Color::rgb(0xfde047));
        }
    }

    fn collected_count(&self) -> usize {
        self.shards.iter().filter(|s| s.collected).count()
    }

    fn ground_at(&self, x: f32, z: f32, feet_y: f32) -> f32 {
        ground_on_platforms(&self.platforms, x, z, feet_y)
    }

    fn zone_name(&self) -> &'static str {
        if self.py > 5.2 {
            "Floating Sky Island"
        } else if self.px.hypot(self.pz) < 8.0 {
            "Central Shrine (Healing)"
        } else if self.pz > 12.0 && self.px.abs() < 11.0 {
            "Azure Pond Pier"
        } else if self.px > 10.0 && self.pz < 0.0 {
            "Eastern Crystal Ruins"
        } else if self.pz < -15.0 {
            "Warden's Watchtower"
        } else if self.px < -10.0 {
            "Whispering Pines"
        } else {
            "Sunlit Valley"
        }
    }
}

fn ground_on_platforms(platforms: &[WorldPlatform], x: f32, z: f32, feet_y: f32) -> f32 {
    let mut h = world_height(x, z);
    for p in platforms {
        let on_xz = (x - p.x).abs() <= p.w * 0.5 + 0.35 && (z - p.z).abs() <= p.d * 0.5 + 0.35;
        if on_xz && feet_y >= p.top_y - 0.62 && p.top_y > h {
            h = p.top_y;
        }
    }
    h
}

fn resolve_world_obstacles(trees: &[([f32; 2], f32, bool)], x: &mut f32, z: &mut f32, body_r: f32) {
    // Solid Central Shrine pillars + Ruin columns
    const PILLARS: [([f32; 2], f32); 8] =
        [([-3.8, -3.8], 0.55), ([3.8, -3.8], 0.55), ([-3.8, 3.8], 0.55), ([3.8, 3.8], 0.55), ([16.0, -11.5], 0.62), ([20.0, -7.5], 0.62), ([-7.5, -27.5], 0.62), ([-0.5, -27.5], 0.62)];
    for ([px, pz], pr) in PILLARS {
        let (dx, dz) = (*x - px, *z - pz);
        let min_d = pr + body_r;
        let d2 = dx * dx + dz * dz;
        if d2 < min_d * min_d {
            let d = d2.sqrt().max(1e-4);
            *x = px + dx / d * min_d;
            *z = pz + dz / d * min_d;
        }
    }
    for &([tx, tz], sc, _) in trees {
        let (dx, dz) = (*x - tx, *z - tz);
        let min_d = 0.42 * sc + body_r;
        let d2 = dx * dx + dz * dz;
        if d2 < min_d * min_d {
            let d = d2.sqrt().max(1e-4);
            *x = tx + dx / d * min_d;
            *z = tz + dz / d * min_d;
        }
    }
}

fn world_height(x: f32, z: f32) -> f32 {
    let r = x.hypot(z);
    // Flat central shrine plaza, gentle elevated sunlit meadows outside, and one deep Azure Pond south.
    let plaza_flat = ((r - 6.0) / 5.5).clamp(0.0, 1.0);
    let hills = (0.55 + (x * 0.09).sin() * (z * 0.085).cos() * 1.9 + ((x * 0.14 - z * 0.12).cos() * 0.85)) * plaza_flat;
    let north_ridge = ((-z - 14.0).max(0.0) * 0.14).min(3.4);
    let pond_d = (x - 2.0).hypot(z - 18.5);
    let pond_dip = if pond_d < 9.2 { -((1.0 - pond_d / 9.2).powi(2)) * 2.15 } else { 0.0 };
    (hills + north_ridge + pond_dip).max(-1.1)
}

struct Showcase {
    meshes: Option<Meshes>,
    palette: usize,
    applied_palette: usize,
    custom_accent: Option<Color>,
    tab: usize,
    last_tab: usize,
    sculpture: usize,
    mesh_dirty: bool,
    zen: bool,
    paused: bool,
    tags_on: bool,
    specular_on: bool,
    cfg: SceneConfig,
    sim_time: f32,
    cam_yaw: f32,
    cam_pitch: f32,
    cam_dist: f32,
    burst_energy: f32,
    burst_radius: f32,
    spring_target: f32,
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
    // Studio tabs state
    history_a: Vec<f32>,
    history_b: Vec<f32>,
    chart_view: ChartView,
    sample_accum: f32,
    table: Table,
    table_sel: Selection,
    table_rows: Vec<TableRow>,
    table_order: Vec<usize>,
    graph: Graph<f32>,
    code: CodeEditor,
    inspector: Inspector,
    doc: Markdown,
    // Widgets tab state
    w_switch: bool,
    w_check: bool,
    w_radio: u8,
    w_slider: f32,
    w_from: f32,
    w_to: f32,
    w_amount: f32,
    w_combo: usize,
    w_tint: Color,
    w_date: Date,
    w_time: Time,
    w_secret: String,
    w_busy: bool,
    w_seg: usize,
    w_fold: bool,
    w_step: usize,
    w_page: usize,
    w_search: String,
    w_tags: Vec<String>,
    w_tag_draft: String,
    w_rating: f32,
    w_banner: bool,
    w_filter_only: bool,
    // Overlays, Workspace & Desktop extras
    cmd_open: bool,
    about_open: bool,
    file_dialog: FileDialog,
    print_job: Option<PrintJob>,
    tools_panel: Panel,
    second_win: SecondWindow,
    dock: Dock,
    tree: TreeView,
    split_w: f32,
    pan_zoom: PanZoom,
    drag_bucket: Vec<&'static str>,
    // Vector & SVG tab state
    liss_fx: f32,
    liss_fy: f32,
    strokes: Vec<(Color, Vec<[f32; 2]>)>,
    drawing_now: bool,
    devtools: bool,
    // Studio Lab tab state
    lab_knob: f32,
    lab_xy: [f32; 2],
    lab_curve: Vec<[f32; 2]>,
    lab_playhead: f32,
    lab_tracks: Vec<TimelineTrack>,
    lab_inset_shadow: bool,
    lab_order: Vec<&'static str>,
    lab_doc: RichDoc,
    game: VoidRunner,
    world: AetherWorld,
}

impl Showcase {
    fn new() -> Self {
        let mut graph = Graph::new();
        graph.grid = 20.0;
        graph.add(Node::new("Time Speed", 28.0, 28.0, 1.0f32).output("x", "f32"));
        graph.add(Node::new("Wave Amp", 28.0, 148.0, 1.15f32).output("m", "f32"));
        graph.add(Node::new("Glass Blur", 28.0, 268.0, 14.0f32).output("px", "f32"));
        graph.add(Node::new("3D Engine", 290.0, 128.0, 1.0f32).input("Speed", "f32").input("Waves", "f32").input("Blur", "f32").output("Frame", "img"));
        graph.wire((0, 0), (3, 0));
        graph.wire((1, 0), (3, 1));
        graph.wire((2, 0), (3, 2));

        let regions = ["us-east", "eu-west", "ap-south", "us-west", "eu-north", "sa-east"];
        let mut table_rows = Vec::with_capacity(TABLE_ROWS);
        for i in 0..TABLE_ROWS {
            let h = (i as u64).wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            table_rows.push(TableRow { id: i as u32 + 1, region: regions[(h >> 56) as usize % regions.len()].into(), load: ((h >> 32) % 100) as u16, latency_us: (12 + ((h >> 16) % 480)) as u16 });
        }
        let table_order = (0..TABLE_ROWS).collect();

        let mut app = Self {
            meshes: None,
            palette: 0,
            applied_palette: usize::MAX,
            custom_accent: None,
            tab: 0,
            last_tab: usize::MAX,
            sculpture: 0,
            mesh_dirty: true,
            zen: false,
            paused: false,
            tags_on: true,
            specular_on: true,
            cfg: SceneConfig { title: "taut Studio".into(), speed: 1.0, wave_height: 1.15, blur: 14.0, wireframe: false, waves_on: true, auto_orbit: true },
            sim_time: 0.0,
            cam_yaw: 0.45,
            cam_pitch: 0.30,
            cam_dist: 24.0,
            burst_energy: 0.0,
            burst_radius: 0.0,
            spring_target: 0.0,
            rng: 0x9e37_79b9_7f4a_7c15,
            sparks: Vec::new(),
            ripples: Vec::new(),
            trail: Vec::new(),
            bokeh: Vec::new(),
            last_tick: Instant::now(),
            fps_smooth: 60.0,
            frame_ms_smooth: 16.6,
            viewport_w: 1320.0,
            viewport_h: 820.0,
            history_a: (0..28).map(|i| 45.0 + 25.0 * (i as f32 * 0.35).sin()).collect(),
            history_b: (0..28).map(|i| 30.0 + 18.0 * (i as f32 * 0.25).cos()).collect(),
            chart_view: ChartView::default(),
            sample_accum: 0.0,
            table: Table::default(),
            table_sel: Selection::default(),
            table_rows,
            table_order,
            graph,
            code: CodeEditor::new(SAMPLE_RUST, &Syntax::RUST),
            inspector: Inspector::default(),
            doc: Markdown::parse(SAMPLE_MD),
            w_switch: true,
            w_check: true,
            w_radio: 0,
            w_slider: 64.0,
            w_from: 20.0,
            w_to: 78.0,
            w_amount: 42.5,
            w_combo: 0,
            w_tint: PALETTES[0].primary,
            w_date: Date::today(),
            w_time: Time::now(),
            w_secret: "zero-dependencies".into(),
            w_busy: true,
            w_seg: 0,
            w_fold: true,
            w_step: 1,
            w_page: 0,
            w_search: String::new(),
            w_tags: vec!["rust".into(), "zero-deps".into(), "gui".into()],
            w_tag_draft: String::new(),
            w_rating: 4.5,
            w_banner: true,
            w_filter_only: false,
            cmd_open: false,
            about_open: false,
            file_dialog: FileDialog::default(),
            print_job: None,
            tools_panel: Panel { open: false, ..Panel::new(56.0, 96.0, 240.0, 210.0) },
            second_win: SecondWindow { open: false, ..SecondWindow::new(360.0, 250.0) },
            dock: Dock::of(&["Explorer"]).beside(Dock::of(&["Pan & Zoom", "Drag & Drop"]), 0.38),
            tree: TreeView::default(),
            split_w: 175.0,
            pan_zoom: PanZoom::default(),
            drag_bucket: Vec::new(),
            liss_fx: 3.0,
            liss_fy: 4.0,
            strokes: Vec::new(),
            drawing_now: false,
            devtools: false,
            lab_knob: 0.35,
            lab_xy: [0.65, 0.72],
            lab_curve: vec![[0.0, 0.15], [0.35, 0.85], [0.7, 0.45], [1.0, 0.92]],
            lab_playhead: 1.4,
            lab_tracks: vec![
                TimelineTrack::new("Opacity", PALETTES[0].primary, vec![0.4, 1.8, 3.2]),
                TimelineTrack::new("Scale", PALETTES[0].secondary, vec![0.8, 2.5]),
                TimelineTrack::new("Glow", PALETTES[0].tertiary, vec![0.2, 1.4, 2.9, 3.7]),
            ],
            lab_inset_shadow: false,
            lab_order: vec!["Bloom Pass", "Frosted Glass", "Spring Physics", "50k Tile Grid"],
            lab_doc: RichDoc::from_plain("Editable WYSIWYG rich text\nTry Ctrl+B, Ctrl+I, Ctrl+1, or the toolbar above."),
            game: VoidRunner::new(),
            world: AetherWorld::new(),
        };
        for i in 0..6 {
            let (nx, ny) = (app.next_rand(), app.next_rand());
            let radius = 22.0 + app.next_rand() * 38.0;
            let speed = 0.25 + app.next_rand() * 0.42;
            let phase = app.next_rand() * TAU;
            let depth = 0.35 + app.next_rand() * 0.85;
            app.bokeh.push(Bokeh { nx, ny, radius, speed, phase, depth, slot: i % 3 });
        }
        app
    }

    fn active_palette(&self) -> Palette {
        let mut p = PALETTES[self.palette];
        if let Some(custom) = self.custom_accent {
            p.primary = custom;
            p.wire = custom;
        }
        p
    }

    fn next_rand(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        ((self.rng >> 40) as f32) / ((1u32 << 24) as f32)
    }

    fn spawn_burst(&mut self, x: f32, y: f32, count: usize, big: bool) {
        let p = self.active_palette();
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
            let spd = (if big { 150.0 } else { 95.0 }) + self.next_rand() * (if big { 350.0 } else { 210.0 });
            let life = 0.55 + self.next_rand() * 0.85;
            let size = (if big { 3.5 } else { 2.4 }) + self.next_rand() * 4.0;
            self.sparks.push(Spark { x, y, vx: angle.cos() * spd, vy: angle.sin() * spd, age: 0.0, life, size, color: colors[i % colors.len()] });
        }
        if self.sparks.len() > 150 {
            let drop_n = self.sparks.len() - 150;
            self.sparks.drain(..drop_n);
        }
    }

    fn sort_table(&mut self) {
        let Some(&(col, asc)) = self.table.sort.first() else { return };
        let rows = &self.table_rows;
        self.table_order.sort_by(|&a, &b| {
            let ord = match col {
                0 => rows[a].id.cmp(&rows[b].id),
                1 => rows[a].region.cmp(&rows[b].region),
                2 => rows[a].load.cmp(&rows[b].load),
                _ => rows[a].latency_us.cmp(&rows[b].latency_us),
            };
            if asc { ord } else { ord.reverse() }
        });
    }
}

fn transform_3x4(pos: [f32; 3], rot: [f32; 3], scale: f32) -> [[f32; 4]; 3] {
    transform_3x4_s(pos, rot, [scale, scale, scale])
}

fn transform_3x4_s(pos: [f32; 3], rot: [f32; 3], s: [f32; 3]) -> [[f32; 4]; 3] {
    let ((sx, cx), (sy, cy), (sz, cz)) = (rot[0].sin_cos(), rot[1].sin_cos(), rot[2].sin_cos());
    [
        [(cy * cz + sy * sx * sz) * s[0], (-cy * sz + sy * sx * cz) * s[1], (sy * cx) * s[2], pos[0]],
        [(cx * sz) * s[0], (cx * cz) * s[1], (-sx) * s[2], pos[1]],
        [(-sy * cz + cy * sx * sz) * s[0], (sy * sz + cy * sx * cz) * s[1], (cy * cx) * s[2], pos[2]],
    ]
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

fn build_torus_knot() -> KnotGeom {
    let (mut pts, mut norms, mut uvs, mut tris) =
        (Vec::with_capacity(KNOT_SEGS * KNOT_SIDES), Vec::with_capacity(KNOT_SEGS * KNOT_SIDES), Vec::with_capacity(KNOT_SEGS * KNOT_SIDES), Vec::with_capacity(KNOT_SEGS * KNOT_SIDES * 2));
    let sample = |t: f32| -> [f32; 3] {
        let r = 2.8 + 1.08 * (3.0 * t).cos();
        [r * (2.0 * t).cos(), 1.32 * (3.0 * t).sin(), r * (2.0 * t).sin()]
    };
    for i in 0..KNOT_SEGS {
        let t = (i as f32 / KNOT_SEGS as f32) * TAU;
        let (c, c_next) = (sample(t), sample(t + 0.005));
        let tang = norm3([c_next[0] - c[0], c_next[1] - c[1], c_next[2] - c[2]]);
        let up = if tang[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
        let side = norm3(cross3(tang, up));
        let binorm = cross3(side, tang);
        let u = i as f32 / KNOT_SEGS as f32;
        let tube_r = 0.62 + 0.14 * (t * 6.0).sin();
        for j in 0..KNOT_SIDES {
            let (sa, ca) = ((j as f32 / KNOT_SIDES as f32) * TAU).sin_cos();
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
            let (a, b, c, d) = ((i * KNOT_SIDES + j) as u32, (ni * KNOT_SIDES + j) as u32, (ni * KNOT_SIDES + nj) as u32, (i * KNOT_SIDES + nj) as u32);
            // Clockwise in screen space (y down) so the outer tube wall shows under `.one_sided()`.
            tris.extend([[a, c, b], [a, d, c]]);
        }
    }
    KnotGeom { pts, norms, uvs, tris }
}

/// Builds a glowing double-helix sculpture with analytical normals for liquid-chrome shading.
fn build_double_helix() -> KnotGeom {
    let (segs, sides) = (64usize, 12usize);
    let (mut pts, mut norms, mut uvs, mut tris) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for strand in 0..2 {
        let base_idx = pts.len() as u32;
        let phase = strand as f32 * std::f32::consts::PI;
        let sample = |u: f32| -> [f32; 3] {
            let a = u * TAU * 2.2 + phase;
            [a.cos() * 2.1, (u - 0.5) * 7.6, a.sin() * 2.1]
        };
        for i in 0..segs {
            let u = i as f32 / (segs - 1) as f32;
            let (c, c_next) = (sample(u), sample(u + 0.005));
            let tang = norm3([c_next[0] - c[0], c_next[1] - c[1], c_next[2] - c[2]]);
            let side = norm3(cross3(tang, [0.0, 1.0, 0.0]));
            let binorm = cross3(side, tang);
            for j in 0..sides {
                let (sa, ca) = ((j as f32 / sides as f32) * TAU).sin_cos();
                let n = norm3([side[0] * ca + binorm[0] * sa, side[1] * ca + binorm[1] * sa, side[2] * ca + binorm[2] * sa]);
                pts.push([c[0] + n[0] * 0.42, c[1] + n[1] * 0.42, c[2] + n[2] * 0.42]);
                norms.push(n);
                uvs.push(u + strand as f32 * 0.5);
            }
        }
        for i in 0..(segs - 1) {
            for j in 0..sides {
                let nj = (j + 1) % sides;
                let (a, b, c, d) = (base_idx + (i * sides + j) as u32, base_idx + ((i + 1) * sides + j) as u32, base_idx + ((i + 1) * sides + nj) as u32, base_idx + (i * sides + nj) as u32);
                // Clockwise in screen space (y down) so the outer helix wall shows under `.one_sided()`.
                tris.extend([[a, c, b], [a, d, c]]);
            }
        }
    }
    KnotGeom { pts, norms, uvs, tris }
}

fn shade_chrome(geom: &KnotGeom, out: &mut Vec<Color>, model: &[[f32; 4]; 3], eye: [f32; 3], lights: [[f32; 3]; 2], time: f32, pal: Palette) {
    out.clear();
    let (l1, l2, ambient) = (norm3(lights[0]), norm3(lights[1]), pal.bg.lerp(pal.tertiary, 0.28));
    for idx in 0..geom.pts.len() {
        let wp = mul_point(model, geom.pts[idx]);
        let wn = norm3(mul_mat3(model, geom.norms[idx]));
        let view = norm3([eye[0] - wp[0], eye[1] - wp[1], eye[2] - wp[2]]);
        let fresnel = (1.0 - dot3(wn, view).clamp(0.0, 1.0)).powf(2.3);
        let (diff1, diff2) = (dot3(wn, l1).max(0.0), dot3(wn, l2).max(0.0));
        let h1 = norm3([l1[0] + view[0], l1[1] + view[1], l1[2] + view[2]]);
        let h2 = norm3([l2[0] + view[0], l2[1] + view[1], l2[2] + view[2]]);
        let (spec1, spec2) = (dot3(wn, h1).max(0.0).powi(24), dot3(wn, h2).max(0.0).powi(18));
        let base = gradient3(pal.primary, pal.secondary, pal.tertiary, geom.uvs[idx] + time * 0.14 + fresnel * 0.35);
        let lit = ambient.lerp(base, (0.28 + diff1 * 0.62 + diff2 * 0.35).min(1.0));
        let rim = lit.lerp(pal.primary.lerp(pal.highlight, 0.5), fresnel * 0.72);
        let gloss = rim.lerp(pal.highlight, (spec1 * 0.85 + spec2 * 0.45).min(1.0));
        out.push(gloss.lerp(Color::WHITE, (spec1 * 0.55).min(1.0)));
    }
}

fn build_ring(segs: usize, sides: usize, major: f32, minor: f32, pal: Palette) -> (Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<Color>) {
    let (mut pts, mut cols, mut tris) = (Vec::with_capacity(segs * sides), Vec::with_capacity(segs * sides), Vec::with_capacity(segs * sides * 2));
    for i in 0..segs {
        let u = i as f32 / segs as f32;
        let (sa, ca) = (u * TAU).sin_cos();
        let c = gradient3(pal.primary, pal.highlight, pal.secondary, u * 2.0);
        for j in 0..sides {
            let (sb, cb) = ((j as f32 / sides as f32) * TAU).sin_cos();
            let r = major + minor * cb;
            pts.push([r * ca, minor * sb, r * sa]);
            cols.push(c);
        }
    }
    for i in 0..segs {
        let ni = (i + 1) % segs;
        for j in 0..sides {
            let nj = (j + 1) % sides;
            let (a, b, c, d) = ((i * sides + j) as u32, (ni * sides + j) as u32, (ni * sides + nj) as u32, (i * sides + nj) as u32);
            tris.extend([[a, b, c], [a, c, d]]);
        }
    }
    (pts, tris, cols)
}

fn build_crystal(rings: usize, pal: Palette) -> (Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<Color>) {
    let (mut pts, mut cols, mut tris) = (Vec::with_capacity(rings + 2), Vec::with_capacity(rings + 2), Vec::with_capacity(rings * 2));
    pts.extend([[0.0, 1.55, 0.0], [0.0, -1.55, 0.0]]);
    cols.extend([pal.highlight, pal.tertiary]);
    for i in 0..rings {
        let a = (i as f32 / rings as f32) * TAU;
        pts.push([a.cos() * 0.82, 0.0, a.sin() * 0.82]);
        cols.push(pal.primary.lerp(pal.secondary, i as f32 / rings as f32));
    }
    for i in 0..rings {
        let (a, b) = ((2 + i) as u32, (2 + (i + 1) % rings) as u32);
        tris.extend([[0, a, b], [1, b, a]]);
    }
    (pts, tris, cols)
}

fn build_star_crystal(pal: Palette) -> (Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<Color>) {
    let (mut pts, mut cols, mut tris) = (Vec::new(), Vec::new(), Vec::new());
    let axes =
        [[1.0, 0.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, 1.0], [0.0, 0.0, -1.0], [0.58, 0.58, 0.58], [-0.58, 0.58, -0.58], [-0.58, -0.58, 0.58], [0.58, -0.58, -0.58]];
    for (k, dir) in axes.iter().enumerate() {
        let d = norm3(*dir);
        let up = if d[1].abs() < 0.9 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
        let u = norm3(cross3(d, up));
        let v = cross3(d, u);
        let base = pts.len() as u32;
        let tip_len = if k < 6 { 4.2 } else { 3.1 };
        pts.push([d[0] * tip_len, d[1] * tip_len, d[2] * tip_len]);
        cols.push(pal.highlight);
        let c = if k % 2 == 0 { pal.primary } else { pal.secondary };
        for s in 0..4 {
            let (sa, ca) = ((s as f32 / 4.0) * TAU).sin_cos();
            pts.push([(u[0] * ca + v[0] * sa) * 0.95, (u[1] * ca + v[1] * sa) * 0.95, (u[2] * ca + v[2] * sa) * 0.95]);
            cols.push(c.lerp(pal.tertiary, s as f32 / 4.0));
        }
        for s in 0..4 {
            tris.push([base, base + 1 + ((s + 1) % 4) as u32, base + 1 + s as u32]);
        }
    }
    (pts, tris, cols)
}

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
    let (mut pts, mut tris) = (base_pts, Vec::with_capacity(80));
    let mid = |a: [f32; 3], b: [f32; 3]| norm3([a[0] + b[0], a[1] + b[1], a[2] + b[2]]);
    for [a, b, c] in base_tris {
        let ab = pts.len() as u32;
        pts.push(mid(pts[a], pts[b]));
        let bc = pts.len() as u32;
        pts.push(mid(pts[b], pts[c]));
        let ca = pts.len() as u32;
        pts.push(mid(pts[c], pts[a]));
        let (a, b, c) = (a as u32, b as u32, c as u32);
        tris.extend([[a, ca, ab], [b, ab, bc], [c, bc, ca], [ab, ca, bc]]);
    }
    let cols = pts.iter().map(|p| pal.secondary.lerp(pal.highlight, (p[1] * 0.5 + 0.5).clamp(0.0, 1.0))).collect();
    (pts, tris, cols)
}

struct TexturedMesh {
    pts: Vec<[f32; 3]>,
    tris: Vec<[u32; 3]>,
    uvs: Vec<[f32; 2]>,
}

fn build_holo_cube() -> TexturedMesh {
    let s = 2.65f32;
    let faces: [[[f32; 3]; 4]; 6] = [
        [[-s, -s, s], [s, -s, s], [s, s, s], [-s, s, s]],
        [[s, -s, -s], [-s, -s, -s], [-s, s, -s], [s, s, -s]],
        [[s, -s, s], [s, -s, -s], [s, s, -s], [s, s, s]],
        [[-s, -s, -s], [-s, -s, s], [-s, s, s], [-s, s, -s]],
        [[-s, s, s], [s, s, s], [s, s, -s], [-s, s, -s]],
        [[-s, -s, -s], [s, -s, -s], [s, -s, s], [-s, -s, s]],
    ];
    let (mut pts, mut tris, mut uvs) = (Vec::with_capacity(24), Vec::with_capacity(12), Vec::with_capacity(24));
    for [a, b, c, d] in faces {
        let base = pts.len() as u32;
        pts.extend([a, b, c, d]);
        uvs.extend([[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
        // Clockwise in screen space (y down) so all 6 faces show outward with `.one_sided()`.
        tris.extend([[base, base + 2, base + 1], [base, base + 3, base + 2]]);
    }
    TexturedMesh { pts, tris, uvs }
}

fn build_holo_texture(pal: Palette) -> (usize, Vec<u32>) {
    let n = 128usize;
    let mut px = vec![0u32; n * n];
    for y in 0..n {
        let v = y as f32 / (n - 1) as f32;
        for x in 0..n {
            let u = x as f32 / (n - 1) as f32;
            let checker = ((x / 16 + y / 16) % 2) == 0;
            let edge = x < 4 || x >= n - 4 || y < 4 || y >= n - 4;
            let grid = (x % 16) == 0 || (y % 16) == 0;
            let dist = ((u - 0.5).hypot(v - 0.5) * 2.0).clamp(0.0, 1.0);
            let base = if checker { pal.panel.lerp(pal.primary, 0.42) } else { pal.panel.lerp(pal.secondary, 0.34) };
            let col = if edge {
                pal.highlight
            } else if grid {
                pal.primary.lerp(Color::WHITE, 0.35)
            } else {
                base.lerp(pal.tertiary, (1.0 - dist) * 0.45)
            };
            px[y * n + x] = col.0;
        }
    }
    (n, px)
}

fn build_starfighter(pal: Palette) -> (Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<Color>) {
    // Sleek delta-wing starfighter pointing down -Z; outward winding for `.one_sided()`.
    let pts = vec![
        [0.0, 0.05, -2.35],   // 0: nose
        [0.0, 0.52, 0.20],    // 1: cockpit canopy peak
        [-0.55, 0.16, 0.85],  // 2: left hull top
        [0.55, 0.16, 0.85],   // 3: right hull top
        [0.0, -0.24, 0.72],   // 4: belly
        [-2.05, -0.08, 1.05], // 5: left wingtip
        [2.05, -0.08, 1.05],  // 6: right wingtip
        [0.0, 0.92, 1.12],    // 7: vertical tail fin tip
        [0.0, 0.14, 1.18],    // 8: rear tail base
        [-0.36, 0.0, 1.10],   // 9: left thruster
        [0.36, 0.0, 1.10],    // 10: right thruster
    ];
    let cols = vec![pal.highlight, Color::WHITE, pal.primary, pal.primary, pal.panel.lerp(pal.tertiary, 0.55), pal.secondary, pal.secondary, pal.highlight, pal.tertiary, pal.highlight, pal.highlight];
    let tris = vec![
        // Upper hull & canopy
        [0, 1, 2],
        [0, 3, 1],
        [1, 3, 8],
        [1, 8, 2],
        // Swept delta wings (top & underside)
        [0, 2, 5],
        [0, 6, 3],
        [0, 5, 4],
        [0, 4, 6],
        // Belly & rear bulkhead
        [0, 4, 2],
        [0, 3, 4],
        [2, 4, 5],
        [3, 6, 4],
        [2, 8, 4],
        [3, 4, 8],
        // Tail fin (both sides)
        [1, 7, 8],
        [1, 8, 7],
        // Twin thruster glow accents
        [2, 9, 4],
        [3, 4, 10],
    ];
    (pts, tris, cols)
}

fn build_laser_bolt(pal: Palette) -> (Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<Color>) {
    let pts = vec![[0.0, 0.0, -1.6], [0.0, 0.0, 0.9], [-0.14, 0.08, 0.0], [0.14, 0.08, 0.0], [0.0, -0.14, 0.0]];
    let cols = vec![Color::WHITE, pal.primary, pal.highlight, pal.highlight, pal.secondary];
    let tris = vec![[0, 3, 2], [0, 2, 4], [0, 4, 3], [1, 2, 3], [1, 4, 2], [1, 3, 4]];
    (pts, tris, cols)
}

fn build_highway(pal: Palette) -> (Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<Color>) {
    let segs = 16usize;
    let half_w = 9.0f32;
    let seg_len = 10.0f32;
    let (mut pts, mut cols, mut tris) = (Vec::with_capacity((segs + 1) * 4), Vec::with_capacity((segs + 1) * 4), Vec::with_capacity(segs * 6));
    let xs = [-half_w, -3.0, 3.0, half_w];
    for s in 0..=segs {
        let z = 12.0 - s as f32 * seg_len;
        let fade = (1.0 - s as f32 / segs as f32).powf(1.4);
        for (xi, &x) in xs.iter().enumerate() {
            pts.push([x, -0.65, z]);
            let edge = xi == 0 || xi == 3;
            let base = if edge { pal.secondary.lerp(pal.primary, 0.35) } else { pal.panel.lerp(pal.tertiary, 0.25) };
            cols.push(pal.bg.lerp(base, (if edge { 0.82 } else { 0.36 }) * fade));
        }
    }
    for s in 0..segs {
        let row = (s * 4) as u32;
        let next = ((s + 1) * 4) as u32;
        for c in 0..3u32 {
            tris.extend([[row + c, next + c, row + c + 1], [row + c + 1, next + c, next + c + 1]]);
        }
    }
    (pts, tris, cols)
}

fn build_stone_texture() -> (usize, Vec<u32>) {
    let n = 128usize;
    let mut px = vec![0u32; n * n];
    for y in 0..n {
        let row = y / 32;
        let ly = y % 32;
        for x in 0..n {
            let sx = (x + if row % 2 == 1 { 32 } else { 0 }) % n;
            let lx = sx % 64;
            let mortar = ly < 3 || lx < 3;
            let bevel_hi = (ly == 3 || ly == 4 || lx == 3 || lx == 4) && !mortar;
            let bevel_lo = (ly >= 30 || lx >= 62) && !mortar;
            let h = ((x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263)) >> 20) & 31;
            let grain = (h as f32 / 31.0 - 0.5) * 0.14;
            let brick_tint = (((sx / 64 + row * 3) % 5) as f32) * 0.03;
            let mut base = Color::rgb(0x64708a).lerp(Color::rgb(0x7c8aa6), (0.35 + brick_tint + grain).clamp(0.0, 1.0));
            if mortar {
                base = Color::rgb(0x2c364b).lerp(Color::rgb(0x2d5a47), if (x + y) % 7 < 2 { 0.45 } else { 0.1 });
            } else if bevel_hi {
                base = base.lerp(Color::rgb(0xdbe7ff), 0.28);
            } else if bevel_lo {
                base = base.lerp(Color::rgb(0x1f283b), 0.32);
            }
            px[y * n + x] = base.0;
        }
    }
    (n, px)
}

fn build_shaded_sphere(stacks: usize, slices: usize) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
    let (mut pts, mut tris) = (Vec::with_capacity((stacks + 1) * slices), Vec::with_capacity(stacks * slices * 2));
    for i in 0..=stacks {
        let phi = (i as f32 / stacks as f32) * std::f32::consts::PI;
        let (sp, cp) = phi.sin_cos();
        for j in 0..slices {
            let theta = (j as f32 / slices as f32) * TAU;
            let (st, ct) = theta.sin_cos();
            pts.push([sp * ct * 0.5, cp * 0.5, sp * st * 0.5]);
        }
    }
    for i in 0..stacks {
        for j in 0..slices {
            let nj = (j + 1) % slices;
            let (a, b, c, d) = ((i * slices + j) as u32, ((i + 1) * slices + j) as u32, ((i + 1) * slices + nj) as u32, (i * slices + nj) as u32);
            if i > 0 {
                tris.push([a, b, d]);
            }
            if i + 1 < stacks {
                tris.push([b, c, d]);
            }
        }
    }
    (pts, tris)
}

fn build_capsule(slices: usize) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
    // Unit-height smooth rounded capsule along Y (`-0.5..=0.5`, radius `0.5`).
    let rings: [(f32, f32); 7] = [(-0.5, 0.0), (-0.43, 0.34), (-0.30, 0.50), (0.0, 0.50), (0.30, 0.50), (0.43, 0.34), (0.5, 0.0)];
    let (mut pts, mut tris) = (Vec::with_capacity(rings.len() * slices), Vec::with_capacity(rings.len() * slices * 2));
    for (y, r) in rings {
        for j in 0..slices {
            let a = (j as f32 / slices as f32) * TAU;
            pts.push([a.cos() * r, y, a.sin() * r]);
        }
    }
    for i in 0..(rings.len() - 1) {
        for j in 0..slices {
            let nj = (j + 1) % slices;
            let (a, b, c, d) = ((i * slices + j) as u32, ((i + 1) * slices + j) as u32, ((i + 1) * slices + nj) as u32, (i * slices + nj) as u32);
            tris.extend([[a, d, b], [b, d, c]]);
        }
    }
    (pts, tris)
}

fn build_fantasy_sword() -> (Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<Color>) {
    // Sculpted energy broadsword pointing up +Y from grip origin `y = 0`.
    let pts = vec![
        // Pommel & hilt
        [0.0, -0.26, 0.0],  // 0: pommel tip
        [-0.08, 0.02, 0.0], // 1: grip L
        [0.08, 0.02, 0.0],  // 2: grip R
        [0.0, 0.02, 0.08],  // 3: grip F
        [0.0, 0.02, -0.08], // 4: grip B
        // Crossguard
        [-0.36, 0.06, 0.0], // 5: guard L
        [0.36, 0.06, 0.0],  // 6: guard R
        [0.0, 0.14, 0.12],  // 7: guard top F
        [0.0, 0.14, -0.12], // 8: guard top B
        // Tapered crystal blade
        [-0.14, 0.14, 0.0], // 9: blade base L
        [0.14, 0.14, 0.0],  // 10: blade base R
        [0.0, 0.92, 0.09],  // 11: mid ridge F
        [0.0, 0.92, -0.09], // 12: mid ridge B
        [-0.11, 1.25, 0.0], // 13: blade shoulder L
        [0.11, 1.25, 0.0],  // 14: blade shoulder R
        [0.0, 1.65, 0.0],   // 15: blade tip
    ];
    let (gold, core, glow) = (Color::rgb(0xf59e0b), Color::rgb(0x38bdf8), Color::rgb(0xe0f2fe));
    let cols = vec![
        gold,
        Color::rgb(0x334155),
        Color::rgb(0x334155),
        Color::rgb(0x475569),
        Color::rgb(0x475569),
        gold,
        gold,
        Color::rgb(0xfde68a),
        Color::rgb(0xfde68a),
        core,
        core,
        glow,
        glow,
        glow,
        glow,
        Color::WHITE,
    ];
    let tris = vec![
        // Hilt
        [0, 1, 3],
        [0, 3, 2],
        [0, 2, 4],
        [0, 4, 1],
        // Crossguard
        [5, 7, 6],
        [6, 8, 5],
        [5, 3, 7],
        [6, 7, 3],
        [5, 8, 4],
        [6, 4, 8],
        // Blade front
        [9, 13, 11],
        [10, 11, 14],
        [9, 11, 10],
        [13, 15, 11],
        [11, 15, 14],
        // Blade back
        [9, 12, 13],
        [10, 14, 12],
        [9, 10, 12],
        [13, 12, 15],
        [12, 14, 15],
    ];
    (pts, tris, cols)
}

fn build_slash_arc() -> (Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<Color>) {
    // Curved horizontal glowing energy crescent spanning 150 degrees around +Z.
    let segs = 12usize;
    let (mut pts, mut cols, mut tris) = (Vec::with_capacity((segs + 1) * 2), Vec::with_capacity((segs + 1) * 2), Vec::with_capacity(segs * 2));
    for i in 0..=segs {
        let u = i as f32 / segs as f32;
        let a = (u - 0.5) * 2.55;
        let (sa, ca) = a.sin_cos();
        let width = 0.25 + (u * std::f32::consts::PI).sin() * 0.95;
        let (r_in, r_out) = (1.35, 1.35 + width);
        pts.push([sa * r_in, 0.0, ca * r_in]);
        pts.push([sa * r_out, 0.05, ca * r_out]);
        let lead = u.powf(0.7);
        cols.push(Color::rgb(0x00c2ff).lerp(Color::rgb(0x7c5cff), 1.0 - lead));
        cols.push(Color::rgb(0x38f2ff).lerp(Color::WHITE, lead));
    }
    for i in 0..segs {
        let b = (i * 2) as u32;
        tris.extend([[b, b + 1, b + 2], [b + 1, b + 3, b + 2]]);
    }
    (pts, tris, cols)
}

fn build_shadow_disc() -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
    let sides = 10usize;
    let (mut pts, mut tris) = (Vec::with_capacity(sides + 1), Vec::with_capacity(sides));
    pts.push([0.0, 0.0, 0.0]);
    for i in 0..sides {
        let a = (i as f32 / sides as f32) * TAU;
        pts.push([a.cos() * 0.5, 0.0, a.sin() * 0.5]);
    }
    for i in 0..sides {
        let (a, b) = (1 + i as u32, 1 + ((i + 1) % sides) as u32);
        tris.push([0, a, b]);
    }
    (pts, tris)
}

struct WorldBake {
    pts: Vec<[f32; 3]>,
    tris: Vec<[u32; 3]>,
    cols: Vec<Color>,
    sun: [f32; 3],
    sky_tint: Color,
    sun_tint: Color,
    mist: Color,
}

impl WorldBake {
    fn lit_sphere(&mut self, center: [f32; 3], radii: [f32; 3], [stacks, slices]: [usize; 2], base: Color) {
        let start = self.pts.len() as u32;
        let fog = ((center[0].hypot(center[2]) - 28.0) / 18.0).clamp(0.0, 1.0).powf(1.35) * 0.72;
        for i in 0..=stacks {
            let phi = (i as f32 / stacks as f32) * std::f32::consts::PI;
            let (sp, cp) = phi.sin_cos();
            for j in 0..slices {
                let theta = (j as f32 / slices as f32) * TAU;
                let (st, ct) = theta.sin_cos();
                let n = [sp * ct, cp, sp * st];
                self.pts.push([center[0] + n[0] * radii[0], center[1] + n[1] * radii[1], center[2] + n[2] * radii[2]]);
                let ndl = dot3(n, self.sun).clamp(0.0, 1.0);
                let hemi = (n[1] * 0.5 + 0.5).clamp(0.0, 1.0);
                let shaded = base.lerp(self.sky_tint, 0.44 * (1.0 - hemi * 0.45));
                let sunlit = base.lerp(self.sun_tint, 0.28);
                self.cols.push(shaded.lerp(sunlit, (0.20 + ndl * 0.80).clamp(0.0, 1.0)).lerp(self.mist, fog));
            }
        }
        for i in 0..stacks {
            for j in 0..slices {
                let nj = (j + 1) % slices;
                let (a, b, c, d) = (start + (i * slices + j) as u32, start + ((i + 1) * slices + j) as u32, start + ((i + 1) * slices + nj) as u32, start + (i * slices + nj) as u32);
                if i > 0 {
                    self.tris.push([a, b, d]);
                }
                if i + 1 < stacks {
                    self.tris.push([b, c, d]);
                }
            }
        }
    }

    fn lit_cylinder(&mut self, center: [f32; 3], [r_bot, r_top, height]: [f32; 3], slices: usize, base: Color) {
        let start = self.pts.len() as u32;
        let half_h = height * 0.5;
        let fog = ((center[0].hypot(center[2]) - 28.0) / 18.0).clamp(0.0, 1.0).powf(1.35) * 0.72;
        for (ring, (y, r)) in [(-half_h, r_bot), (half_h, r_top)].into_iter().enumerate() {
            for j in 0..slices {
                let a = (j as f32 / slices as f32) * TAU;
                let (sa, ca) = a.sin_cos();
                self.pts.push([center[0] + ca * r, center[1] + y, center[2] + sa * r]);
                let ndl = (ca * self.sun[0] + sa * self.sun[2]).clamp(0.0, 1.0);
                let ao = if ring == 0 { 0.82 } else { 1.0 };
                let shaded = base.lerp(self.sky_tint, 0.45);
                let sunlit = base.lerp(self.sun_tint, 0.24);
                let lit = shaded.lerp(sunlit, (0.20 + ndl * 0.80) * ao);
                self.cols.push(lit.lerp(self.mist, fog));
            }
        }
        for j in 0..slices {
            let nj = (j + 1) % slices;
            let (a, b, c, d) = (start + j as u32, start + (slices + j) as u32, start + (slices + nj) as u32, start + nj as u32);
            self.tris.extend([[a, d, b], [b, d, c]]);
        }
    }

    fn lit_box(&mut self, center: [f32; 3], size: [f32; 3], base: Color) {
        let [hx, hy, hz] = [size[0] * 0.5, size[1] * 0.5, size[2] * 0.5];
        let faces: [([[f32; 3]; 4], [f32; 3]); 6] = [
            ([[-hx, -hy, hz], [hx, -hy, hz], [hx, hy, hz], [-hx, hy, hz]], [0.0, 0.0, 1.0]),
            ([[hx, -hy, -hz], [-hx, -hy, -hz], [-hx, hy, -hz], [hx, hy, -hz]], [0.0, 0.0, -1.0]),
            ([[hx, -hy, hz], [hx, -hy, -hz], [hx, hy, -hz], [hx, hy, hz]], [1.0, 0.0, 0.0]),
            ([[-hx, -hy, -hz], [-hx, -hy, hz], [-hx, hy, hz], [-hx, hy, -hz]], [-1.0, 0.0, 0.0]),
            ([[-hx, hy, hz], [hx, hy, hz], [hx, hy, -hz], [-hx, hy, -hz]], [0.0, 1.0, 0.0]),
            ([[-hx, -hy, -hz], [hx, -hy, -hz], [hx, -hy, hz], [-hx, -hy, hz]], [0.0, -1.0, 0.0]),
        ];
        for (quad, n) in faces {
            let base_i = self.pts.len() as u32;
            let ndl = dot3(n, self.sun).clamp(0.0, 1.0);
            let col = base.lerp(self.sky_tint, 0.36).lerp(base.lerp(self.sun_tint, 0.24), 0.25 + ndl * 0.75);
            for v in quad {
                self.pts.push([center[0] + v[0], center[1] + v[1], center[2] + v[2]]);
                self.cols.push(col);
            }
            self.tris.extend([[base_i, base_i + 2, base_i + 1], [base_i, base_i + 3, base_i + 2]]);
        }
    }
}

fn build_char_torso() -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
    // Pre-merged sculpted armored torso + twin rounded shoulder pauldrons + waist belt (1 draw call!).
    let (mut pts, mut tris) = (Vec::with_capacity(140), Vec::with_capacity(240));
    let mut add_part = |c: [f32; 3], r: [f32; 3], stacks: usize, slices: usize| {
        let start = pts.len() as u32;
        for i in 0..=stacks {
            let phi = (i as f32 / stacks as f32) * std::f32::consts::PI;
            let (sp, cp) = phi.sin_cos();
            for j in 0..slices {
                let theta = (j as f32 / slices as f32) * TAU;
                let (st, ct) = theta.sin_cos();
                pts.push([c[0] + sp * ct * r[0], c[1] + cp * r[1], c[2] + sp * st * r[2]]);
            }
        }
        for i in 0..stacks {
            for j in 0..slices {
                let nj = (j + 1) % slices;
                let (a, b, c, d) = (start + (i * slices + j) as u32, start + ((i + 1) * slices + j) as u32, start + ((i + 1) * slices + nj) as u32, start + (i * slices + nj) as u32);
                if i > 0 {
                    tris.push([a, b, d]);
                }
                if i + 1 < stacks {
                    tris.push([b, c, d]);
                }
            }
        }
    };
    add_part([0.0, 0.0, 0.0], [0.36, 0.46, 0.25], 5, 8); // armored chest
    add_part([-0.44, 0.30, 0.0], [0.18, 0.16, 0.18], 4, 6); // left pauldron
    add_part([0.44, 0.30, 0.0], [0.18, 0.16, 0.18], 4, 6); // right pauldron
    add_part([0.0, -0.32, 0.0], [0.38, 0.10, 0.27], 3, 8); // waist belt
    (pts, tris)
}

fn build_char_head() -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
    // Smooth stylized rounded head (clean silhouette, 6×10 sphere).
    let (mut pts, tris) = build_shaded_sphere(6, 10);
    for p in &mut pts {
        *p = [p[0] * 0.58, p[1] * 0.58, p[2] * 0.56];
    }
    (pts, tris)
}

fn build_cape() -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
    // Tapered flowing cloth cape anchored at top-center shoulder origin `(0, 0, 0)` and
    // hanging downward along `-Y` with a graceful backward billow along `-Z`.
    let rows: [(f32, f32, f32); 4] = [(0.00, 0.24, 0.00), (-0.34, 0.29, -0.04), (-0.70, 0.34, -0.09), (-1.04, 0.39, -0.14)];
    let (mut pts, mut tris) = (Vec::with_capacity(12), Vec::with_capacity(12));
    for (y, hw, z) in rows {
        pts.extend([[-hw, y, z], [0.0, y, z - 0.03], [hw, y, z]]);
    }
    for r in 0..3u32 {
        let a = r * 3;
        let b = (r + 1) * 3;
        tris.extend([[a, a + 1, b], [a + 1, b + 1, b], [a + 1, a + 2, b + 1], [a + 2, b + 2, b + 1]]);
    }
    (pts, tris)
}

fn build_gold_shard() -> (Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<Color>) {
    let rings = 6usize;
    let (mut pts, mut cols, mut tris) = (Vec::with_capacity(rings + 2), Vec::with_capacity(rings + 2), Vec::with_capacity(rings * 2));
    pts.extend([[0.0, 1.55, 0.0], [0.0, -1.55, 0.0]]);
    cols.extend([Color::rgb(0xfffbeb), Color::rgb(0xd97706)]);
    for i in 0..rings {
        let a = (i as f32 / rings as f32) * TAU;
        pts.push([a.cos() * 0.78, 0.0, a.sin() * 0.78]);
        cols.push(Color::rgb(0xfacc15).lerp(Color::rgb(0xfef08a), (i % 2) as f32 * 0.5));
    }
    for i in 0..rings {
        let (a, b) = ((2 + i) as u32, (2 + (i + 1) % rings) as u32);
        tris.extend([[0, a, b], [1, b, a]]);
    }
    (pts, tris, cols)
}

fn build_world_static(trees: &[([f32; 2], f32, bool)], platforms: &[WorldPlatform]) -> (Vec<[f32; 3]>, Vec<[u32; 3]>, Vec<Color>) {
    // Single unified multi-core baked static world mesh:
    // 1) 360° Golden-hour twilight 3D Sky Dome + glowing sun halo (enables 100% opaque fast blit!)
    // 2) 42×42 smooth Gouraud-shaded rolling biome terrain with baked soft tree AO ground shadows
    // 3) All 18 stylized multi-puff pine/sakura trees + 4 Shrine columns + Southern timber pier
    let sun = norm3([0.58, 0.68, -0.45]);
    let sun_sky = norm3([0.58, 0.30, -0.45]);
    let sky_tint = Color::rgb(0x324376);
    let sun_tint = Color::rgb(0xffeed0);
    let mist = Color::rgb(0x524279);
    let (mut pts, mut cols, mut tris) = (Vec::with_capacity(4200), Vec::with_capacity(4200), Vec::with_capacity(7200));

    // --- 1. 42×42 Rolling Biome Terrain with Baked Soft Tree Ground AO (drawn FIRST for early-Z!) ---
    let (n, half, eps) = (42usize, 44.0f32, 0.65f32);
    let step = (half * 2.0) / (n - 1) as f32;
    let (grass_shade, grass_sun, meadow_gold, cliff, sand, path_col, water_deep, water_shallow) =
        (Color::rgb(0x1f6b57), Color::rgb(0x49b66e), Color::rgb(0x88c963), Color::rgb(0x69748c), Color::rgb(0xdcc28c), Color::rgb(0x9a8f7c), Color::rgb(0x0c4a6e), Color::rgb(0x22d3ee));
    let terr_start = pts.len() as u32;
    for gz in 0..n {
        let z = -half + gz as f32 * step;
        for gx in 0..n {
            let x = -half + gx as f32 * step;
            let h = world_height(x, z);
            let pond_d = (x - 2.0).hypot(z - 18.5);
            let is_water = pond_d < 8.8 && h < -0.10;
            pts.push([x, if is_water { -0.12 } else { h }, z]);

            let normal = if is_water { [0.0, 1.0, 0.0] } else { norm3([world_height(x - eps, z) - world_height(x + eps, z), 2.0 * eps, world_height(x, z - eps) - world_height(x, z + eps)]) };
            let ndl = dot3(normal, sun).clamp(0.0, 1.0);
            let slope = 1.0 - normal[1].clamp(0.0, 1.0);
            let r = x.hypot(z);
            let meadow_patch = ((x * 0.17).sin() * (z * 0.15).cos() * 0.5 + 0.5).clamp(0.0, 1.0);

            let albedo = if is_water {
                water_shallow.lerp(water_deep, ((-h - 0.10) * 1.1).clamp(0.0, 1.0))
            } else if pond_d < 10.2 && h < 0.28 {
                sand
            } else if r < 8.4 || ((x - 2.0).abs() < 1.8 && z > 3.5 && z < 15.0) {
                path_col.lerp(grass_sun, ((r - 6.0) / 3.0).clamp(0.0, 1.0) * 0.45)
            } else if slope > 0.16 || h > 2.8 {
                grass_shade.lerp(cliff, ((slope * 3.8).max((h - 2.5) * 0.45)).clamp(0.0, 1.0))
            } else {
                grass_shade.lerp(grass_sun, (h * 0.32 + 0.28).clamp(0.0, 1.0)).lerp(meadow_gold, meadow_patch * 0.30)
            };

            let mut lit = if is_water { albedo.lerp(Color::rgb(0xfcd34d), 0.14 + meadow_patch * 0.14) } else { albedo.lerp(sky_tint, 0.42).lerp(albedo.lerp(sun_tint, 0.22), 0.22 + ndl * 0.78) };
            // Bake soft tree canopy AO shadow right into terrain vertices (zero z-fighting!)
            if !is_water {
                let mut ao = 0.0f32;
                for &([tx, tz], sc, _) in trees {
                    let d = (x - tx).hypot(z - tz);
                    let sr = 2.9 * sc;
                    if d < sr {
                        ao = ao.max((1.0 - d / sr) * 0.48);
                    }
                }
                if ao > 0.0 {
                    lit = lit.lerp(Color::rgb(0x0b1326), ao);
                }
            }
            let fog = ((r - 28.0) / 18.0).clamp(0.0, 1.0).powf(1.35);
            cols.push(lit.lerp(mist, fog * 0.80));
        }
    }
    for gz in 0..(n - 1) {
        for gx in 0..(n - 1) {
            let a = terr_start + (gz * n + gx) as u32;
            // Upward-facing CW winding so the entire static world can use `.one_sided()`.
            tris.extend([[a, a + 1, a + n as u32], [a + 1, a + n as u32 + 1, a + n as u32]]);
        }
    }

    let mut bake = WorldBake { pts, tris, cols, sun, sky_tint, sun_tint, mist };
    // --- 2. All 18 Stylized Multi-Puff Trees Baked into Static World ---
    for &([tx, tz], sc, blossom) in trees {
        let gy = world_height(tx, tz);
        bake.lit_cylinder([tx, gy + 1.15 * sc, tz], [0.32 * sc, 0.22 * sc, 2.4 * sc], 6, Color::rgb(0x7c4f2b));
        let (c_bot, c_mid, c_top) = if blossom { (Color::rgb(0xdb2777), Color::rgb(0xf472b6), Color::rgb(0xfce7f3)) } else { (Color::rgb(0x166534), Color::rgb(0x22c55e), Color::rgb(0x86efac)) };
        bake.lit_sphere([tx - 0.55 * sc, gy + 2.50 * sc, tz + 0.35 * sc], [1.05 * sc, 0.85 * sc, 1.05 * sc], [5, 8], c_bot);
        bake.lit_sphere([tx + 0.55 * sc, gy + 2.75 * sc, tz - 0.30 * sc], [1.10 * sc, 0.90 * sc, 1.10 * sc], [5, 8], c_mid);
        bake.lit_sphere([tx, gy + 3.65 * sc, tz], [0.98 * sc, 0.82 * sc, 0.98 * sc], [5, 8], c_top);
    }

    // --- 3. Central Shrine Columns + Southern Wooden Pier ---
    for [sx, sz] in [[-3.8f32, -3.8], [3.8, -3.8], [-3.8, 3.8], [3.8, 3.8]] {
        bake.lit_cylinder([sx, 2.5, sz], [0.40, 0.36, 3.9], 8, Color::rgb(0x7483a1));
    }
    for plat in platforms.iter().filter(|p| !p.textured) {
        let base_y = world_height(plat.x, plat.z) - 0.65;
        let h = (plat.top_y - base_y).max(0.45);
        bake.lit_box([plat.x, base_y + h * 0.5, plat.z], [plat.w, h, plat.d], plat.color);
    }
    let WorldBake { mut pts, mut tris, mut cols, .. } = bake;

    // --- 4. 3D Golden-Hour Sunset Sky Dome LAST (early-Z rejects ~65% of occluded sky pixels!) ---
    let (dome_r, dome_stacks, dome_slices) = (128.0f32, 8usize, 20usize);
    let dome_start = pts.len() as u32;
    for i in 0..=dome_stacks {
        let phi = (i as f32 / dome_stacks as f32) * (std::f32::consts::PI * 0.60);
        let (sp, cp) = phi.sin_cos();
        for j in 0..dome_slices {
            let theta = (j as f32 / dome_slices as f32) * TAU;
            let (st, ct) = theta.sin_cos();
            let dir = [sp * ct, cp, sp * st];
            pts.push([dir[0] * dome_r, dir[1] * dome_r - 12.0, dir[2] * dome_r]);
            let el = cp.clamp(0.0, 1.0);
            let base_sky = if el < 0.14 {
                Color::rgb(0xf4a261).lerp(Color::rgb(0xd97362), el / 0.14)
            } else if el < 0.36 {
                Color::rgb(0xd97362).lerp(Color::rgb(0x523f7a), (el - 0.14) / 0.22)
            } else if el < 0.66 {
                Color::rgb(0x523f7a).lerp(Color::rgb(0x1f2d61), (el - 0.36) / 0.30)
            } else {
                Color::rgb(0x1f2d61).lerp(Color::rgb(0x0c1433), (el - 0.66) / 0.34)
            };
            let sdot = dot3(dir, sun_sky).clamp(0.0, 1.0);
            let halo = ((sdot - 0.72) / 0.28).clamp(0.0, 1.0).powf(2.4);
            let core = ((sdot - 0.965) / 0.035).clamp(0.0, 1.0);
            let cloud = ((theta * 3.0 + el * 4.0).sin() * (el * 12.0).cos()).clamp(0.0, 1.0) * (1.0 - (el - 0.35).abs() * 2.5).clamp(0.0, 1.0);
            let sky = base_sky.lerp(Color::rgb(0xffc99e), cloud * 0.18).lerp(Color::rgb(0xffb870), halo * 0.72).lerp(Color::rgb(0xfff7d6), core);
            cols.push(sky);
        }
    }
    for i in 0..dome_stacks {
        for j in 0..dome_slices {
            let nj = (j + 1) % dome_slices;
            let (a, b, c, d) = (
                dome_start + (i * dome_slices + j) as u32,
                dome_start + ((i + 1) * dome_slices + j) as u32,
                dome_start + ((i + 1) * dome_slices + nj) as u32,
                dome_start + (i * dome_slices + nj) as u32,
            );
            if i > 0 {
                tris.push([a, d, b]);
            }
            tris.push([b, d, c]);
        }
    }

    (pts, tris, cols)
}

fn build_world_stone(platforms: &[WorldPlatform]) -> TexturedMesh {
    // All stone-textured masonry platforms, Shrine pillar caps, Eastern Ruins & Northern Watchtower Arch merged into ONE draw call!
    let (mut pts, mut tris, mut uvs) = (Vec::with_capacity(384), Vec::with_capacity(192), Vec::with_capacity(384));
    let mut add_box = |center: [f32; 3], size: [f32; 3]| {
        let [hx, hy, hz] = [size[0] * 0.5, size[1] * 0.5, size[2] * 0.5];
        let tile = 0.28f32;
        let faces: [([[f32; 3]; 4], [f32; 2]); 6] = [
            ([[-hx, -hy, hz], [hx, -hy, hz], [hx, hy, hz], [-hx, hy, hz]], [size[0] * tile, size[1] * tile]),
            ([[hx, -hy, -hz], [-hx, -hy, -hz], [-hx, hy, -hz], [hx, hy, -hz]], [size[0] * tile, size[1] * tile]),
            ([[hx, -hy, hz], [hx, -hy, -hz], [hx, hy, -hz], [hx, hy, hz]], [size[2] * tile, size[1] * tile]),
            ([[-hx, -hy, -hz], [-hx, -hy, hz], [-hx, hy, hz], [-hx, hy, -hz]], [size[2] * tile, size[1] * tile]),
            ([[-hx, hy, hz], [hx, hy, hz], [hx, hy, -hz], [-hx, hy, -hz]], [size[0] * tile, size[2] * tile]),
            ([[-hx, -hy, -hz], [hx, -hy, -hz], [hx, -hy, hz], [-hx, -hy, hz]], [size[0] * tile, size[2] * tile]),
        ];
        for (quad, [su, sv]) in faces {
            let base = pts.len() as u32;
            let (u1, v1) = (su.clamp(0.4, 1.0), sv.clamp(0.4, 1.0));
            for v in quad {
                pts.push([center[0] + v[0], center[1] + v[1], center[2] + v[2]]);
            }
            uvs.extend([[0.0, v1], [u1, v1], [u1, 0.0], [0.0, 0.0]]);
            tris.extend([[base, base + 2, base + 1], [base, base + 3, base + 2]]);
        }
    };
    for plat in platforms.iter().filter(|p| p.textured) {
        let is_sky = plat.top_y > 5.0;
        let base_y = if is_sky { plat.top_y - 1.25 } else { world_height(plat.x, plat.z) - 1.55 };
        let h = (plat.top_y - base_y).max(0.45);
        add_box([plat.x, base_y + h * 0.5, plat.z], [plat.w, h, plat.d]);
    }
    for [sx, sz] in [[-3.8f32, -3.8], [3.8, -3.8], [-3.8, 3.8], [3.8, 3.8]] {
        add_box([sx, 4.45, sz], [1.05, 0.28, 1.05]);
    }
    for ([rx, rz], h) in [([16.0f32, -11.5], 4.4f32), ([20.0, -7.5], 4.4), ([-7.5, -27.5], 5.2), ([-0.5, -27.5], 5.2)] {
        let gy = world_height(rx, rz) - 0.8;
        let full_h = h + 0.8;
        add_box([rx, gy + full_h * 0.5, rz], [0.95, full_h, 0.95]);
    }
    let arch_y = world_height(-4.0, -27.5) + 5.3;
    add_box([-4.0, arch_y, -27.5], [8.6, 0.9, 1.1]);
    TexturedMesh { pts, tris, uvs }
}

fn terrain_topology() -> Vec<[u32; 3]> {
    let mut tris = Vec::with_capacity((GRID - 1) * (GRID - 1) * 2);
    for z in 0..(GRID - 1) {
        for x in 0..(GRID - 1) {
            let a = (z * GRID + x) as u32;
            // Upward-facing CW winding so the animated wave grid can use `.one_sided()`.
            tris.extend([[a, a + 1, a + GRID as u32], [a + 1, a + GRID as u32 + 1, a + GRID as u32]]);
        }
    }
    tris
}

fn fill_terrain(pts: &mut Vec<[f32; 3]>, cols: &mut Vec<Color>, time: f32, amp: f32, burst: f32, burst_r: f32, pal: Palette) {
    pts.clear();
    cols.clear();
    let (span, half, step) = (44.0, 22.0, 44.0 / (GRID - 1) as f32);
    let _ = span;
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
    let pal = app.active_palette();
    if let Some(meshes) = &mut app.meshes {
        if app.applied_palette != app.palette {
            let (_, _, r_cols) = build_ring(40, 6, 5.2, 0.075, pal);
            ui.color_mesh(meshes.ring, r_cols);
            let (_, _, c_cols) = build_crystal(6, pal);
            ui.color_mesh(meshes.crystal, c_cols);
            let (_, _, st_cols) = build_star_crystal(pal);
            ui.color_mesh(meshes.star, st_cols);
            let (_, _, o_cols) = build_geodesic(pal);
            ui.color_mesh(meshes.core, o_cols);
            let (_, _, s_cols) = build_crystal(4, pal);
            ui.color_mesh(meshes.shard, s_cols);
            let (_, _, sh_cols) = build_starfighter(pal);
            ui.color_mesh(meshes.ship, sh_cols);
            let (_, _, b_cols) = build_laser_bolt(pal);
            ui.color_mesh(meshes.bolt, b_cols);
            let (_, _, h_cols) = build_highway(pal);
            ui.color_mesh(meshes.track, h_cols);
            let (tw, tpx) = build_holo_texture(pal);
            ui.set_picture(meshes.holo_tex, tw, tpx);
            app.applied_palette = app.palette;
            app.mesh_dirty = true;
        }
        return;
    }

    let terrain_tris = terrain_topology();
    let (mut terrain_pts, mut terrain_cols) = (Vec::with_capacity(GRID * GRID), Vec::with_capacity(GRID * GRID));
    fill_terrain(&mut terrain_pts, &mut terrain_cols, 0.0, app.cfg.wave_height, 0.0, 0.0, pal);
    let terrain = ui.add_mesh(terrain_pts.clone(), terrain_tris.clone());
    ui.color_mesh(terrain, terrain_cols.clone());

    let knot_geom = build_torus_knot();
    let knot_count = knot_geom.tris.len();
    let knot_cols = vec![pal.primary; knot_geom.pts.len()];
    let knot = ui.add_mesh(knot_geom.pts.clone(), knot_geom.tris.clone());
    ui.color_mesh(knot, knot_cols.clone());

    let helix_geom = build_double_helix();
    let helix_cols = vec![pal.secondary; helix_geom.pts.len()];
    let helix = ui.add_mesh(helix_geom.pts.clone(), helix_geom.tris.clone());
    ui.color_mesh(helix, helix_cols.clone());

    let (st_pts, st_tris, st_cols) = build_star_crystal(pal);
    let star = ui.add_mesh(st_pts, st_tris);
    ui.color_mesh(star, st_cols);

    let cb = build_holo_cube();
    let cube = ui.add_mesh(cb.pts, cb.tris);
    ui.set_mesh_uvs(cube, cb.uvs);
    let (tw, tpx) = build_holo_texture(pal);
    let holo_tex = ui.add_picture(tw, tpx);

    let (r_pts, r_tris, r_cols) = build_ring(40, 6, 5.2, 0.075, pal);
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

    let (sh_pts, sh_tris, sh_cols) = build_starfighter(pal);
    let ship = ui.add_mesh(sh_pts, sh_tris);
    ui.color_mesh(ship, sh_cols);

    let (b_pts, b_tris, b_cols) = build_laser_bolt(pal);
    let bolt = ui.add_mesh(b_pts, b_tris);
    ui.color_mesh(bolt, b_cols);

    let (h_pts, h_tris, h_cols) = build_highway(pal);
    let track = ui.add_mesh(h_pts, h_tris);
    ui.color_mesh(track, h_cols);

    let (sp_pts, sp_tris) = build_shaded_sphere(5, 8);
    let sphere = ui.add_mesh(sp_pts, sp_tris);
    let (cp_pts, cp_tris) = build_capsule(7);
    let capsule = ui.add_mesh(cp_pts, cp_tris);
    let (ct_pts, ct_tris) = build_char_torso();
    let char_torso = ui.add_mesh(ct_pts, ct_tris);
    let (ch_pts, ch_tris) = build_char_head();
    let char_head = ui.add_mesh(ch_pts, ch_tris);
    let (ca_pts, ca_tris) = build_cape();
    let cape = ui.add_mesh(ca_pts, ca_tris);
    let (gs_pts, gs_tris, gs_cols) = build_gold_shard();
    let gold_shard = ui.add_mesh(gs_pts, gs_tris);
    ui.color_mesh(gold_shard, gs_cols);
    let (sw_pts, sw_tris, sw_cols) = build_fantasy_sword();
    let sword = ui.add_mesh(sw_pts, sw_tris);
    ui.color_mesh(sword, sw_cols);
    let (sl_pts, sl_tris, sl_cols) = build_slash_arc();
    let slash_arc = ui.add_mesh(sl_pts, sl_tris);
    ui.color_mesh(slash_arc, sl_cols);
    let (sd_pts, sd_tris) = build_shadow_disc();
    let shadow_disc = ui.add_mesh(sd_pts, sd_tris);
    let (sw_w, sw_px) = build_stone_texture();
    let stone_tex = ui.add_picture(sw_w, sw_px);
    let (ws_pts, ws_tris, ws_cols) = build_world_static(&app.world.trees, &app.world.platforms);
    let world_static = ui.add_mesh(ws_pts, ws_tris);
    ui.color_mesh(world_static, ws_cols);
    let wst = build_world_stone(&app.world.platforms);
    let world_stone = ui.add_mesh(wst.pts, wst.tris);
    ui.set_mesh_uvs(world_stone, wst.uvs);
    let (wr_pts, wr_tris, _) = build_ring(16, 4, 5.2, 0.14, pal);
    let world_ring = ui.add_mesh(wr_pts, wr_tris);

    let emblem = ui.add_drawing(SVG_EMBLEM).expect("embedded SVG parses");
    let total_tris = terrain_tris.len() + knot_count + ring_count * 2 + core_count + crystal_count * 6 + shard_count * 16;
    app.meshes = Some(Meshes {
        terrain,
        knot,
        helix,
        star,
        cube,
        holo_tex,
        ring,
        crystal,
        core,
        shard,
        ship,
        bolt,
        track,
        sphere,
        capsule,
        char_torso,
        char_head,
        cape,
        gold_shard,
        sword,
        slash_arc,
        shadow_disc,
        stone_tex,
        world_static,
        world_stone,
        world_ring,
        emblem,
        terrain_tris,
        terrain_pts,
        terrain_cols,
        knot_geom,
        knot_cols,
        helix_geom,
        helix_cols,
        total_tris,
    });
    app.applied_palette = app.palette;
}

fn step_simulation(app: &mut Showcase, ui: &mut Ui) -> f32 {
    let now = Instant::now();
    let elapsed = now.saturating_duration_since(app.last_tick).as_secs_f32();
    let real_dt = elapsed.clamp(0.001, 0.05);
    app.last_tick = now;

    if elapsed >= 0.002 {
        app.fps_smooth = app.fps_smooth * 0.92 + (1.0 / real_dt) * 0.08;
        app.frame_ms_smooth = app.frame_ms_smooth * 0.92 + (real_dt * 1000.0) * 0.08;
    }

    let in_game = app.tab == GAME_TAB || app.tab == GAME2_TAB;
    if !app.paused && !in_game {
        let dt = real_dt * app.cfg.speed;
        app.sim_time += dt;
        if app.cfg.auto_orbit {
            app.cam_yaw += dt * 0.26;
        }
        app.sample_accum += real_dt;
        if app.sample_accum >= 0.22 {
            app.sample_accum = 0.0;
            let t = app.sim_time;
            let a = (48.0 + 26.0 * (t * 1.4).sin() + 12.0 * (t * 3.1).cos() + app.burst_energy * 14.0).clamp(5.0, 99.0);
            let b = (32.0 + 18.0 * (t * 0.9 + 1.2).cos() + 9.0 * (t * 2.2).sin()).clamp(5.0, 95.0);
            app.history_a.push(a);
            app.history_b.push(b);
            if app.history_a.len() > 28 {
                app.history_a.remove(0);
                app.history_b.remove(0);
            }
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
    app.trail.retain(|(_, age)| *age < 0.34);
    if !in_game && let Some(ptr) = ui.pointer() {
        let cur = [ptr.x, ptr.y];
        if app.trail.last().is_none_or(|(p, _)| (p[0] - cur[0]).hypot(p[1] - cur[1]) >= 9.0) {
            app.trail.push((cur, 0.0));
            if app.trail.len() > 24 {
                app.trail.remove(0);
            }
        }
    }
    real_dt
}

fn describe(app: &mut Showcase, ui: &mut Ui) {
    let pal = app.active_palette();
    ui.theme = Theme::dark().accented(pal.primary);
    ui.theme.bg = pal.bg;
    ui.theme.panel = pal.panel;

    ensure_meshes(app, ui);
    let real_dt = step_simulation(app, ui);
    ui.poll_gamepad();
    let playing_game = (app.tab == GAME_TAB && !app.game.game_over) || app.tab == GAME2_TAB;
    let animating = playing_game || !app.paused || !app.sparks.is_empty() || !app.ripples.is_empty() || !app.trail.is_empty() || app.burst_energy > 0.001;
    if animating {
        ui.wake_after(Duration::from_millis(16));
    }

    if ui.key(Key::Char('k'), Mods::CTRL) {
        app.cmd_open = !app.cmd_open;
    }

    // Global hotkeys only when not in Game tabs and no text/code/table-cell/dialog input holds focus.
    if app.tab != GAME_TAB && app.tab != GAME2_TAB && !app.cmd_open && !app.about_open && !ui.wants_keyboard() {
        if ui.key(Key::Space, Mods::NONE) {
            app.paused = !app.paused;
        }
        if ui.key(Key::Char('b'), Mods::NONE) || ui.key(Key::Char('B'), Mods::NONE) {
            app.spawn_burst(app.viewport_w * 0.5, app.viewport_h * 0.48, 52, true);
        }
        if ui.key(Key::Char('z'), Mods::NONE) || ui.key(Key::Char('Z'), Mods::NONE) {
            app.zen = !app.zen;
        }
    }

    if app.tab == GAME_TAB {
        describe_game_view(app, ui, pal, real_dt);
        return;
    }
    if app.tab == GAME2_TAB {
        describe_world_view(app, ui, pal, real_dt);
        return;
    }

    let time = app.sim_time;
    let (px_norm, py_norm) = ui.pointer().map(|p| ((p.x / app.viewport_w.max(1.0) - 0.5) * 2.0, (p.y / app.viewport_h.max(1.0) - 0.5) * 2.0)).unwrap_or((0.0, 0.0));

    let pitch = (app.cam_pitch + (time * 0.42).sin() * 0.05).clamp(-0.28, 1.08);
    let dist = app.cam_dist - app.burst_energy * 0.85;
    let eye = [app.cam_yaw.cos() * pitch.cos() * dist, pitch.sin() * dist + 2.0, app.cam_yaw.sin() * pitch.cos() * dist];
    let target = [px_norm * 1.2, -0.35 - py_norm * 0.8, 0.0];
    let light1 = [(time * 0.85).cos() * 0.85, 0.95, (time * 0.85).sin() * 0.85];
    let light2 = [-(time * 0.6).cos() * 0.75, -0.35, -(time * 0.6).sin() * 0.75];
    let camera = Camera::look_at(eye, target).fov(50.0).depth_range(0.5, 240.0).light_from(light1);

    let bob = (time * 1.45).sin() * 0.5 + 1.15;
    let center_mat = transform_3x4([0.0, bob, 0.0], [time * 0.55, time * 0.80, time * 0.34], 1.0 + app.burst_energy * 0.12);
    let amp = if app.cfg.waves_on { app.cfg.wave_height } else { 0.05 };

    let update_meshes = !app.paused || app.burst_energy > 0.001 || app.mesh_dirty;
    app.mesh_dirty = false;
    let (terrain_m, center_m, holo_tex, ring_m, crystal_m, core_m, shard_m, emblem, total_tris) = {
        let m = app.meshes.as_mut().unwrap();
        if update_meshes {
            fill_terrain(&mut m.terrain_pts, &mut m.terrain_cols, time, amp, app.burst_energy, app.burst_radius, pal);
            ui.set_mesh(m.terrain, m.terrain_pts.clone(), m.terrain_tris.clone());
            ui.color_mesh(m.terrain, m.terrain_cols.clone());
        }

        let chosen = match app.sculpture {
            0 => {
                if update_meshes {
                    shade_chrome(&m.knot_geom, &mut m.knot_cols, &center_mat, eye, [light1, light2], time, pal);
                    ui.color_mesh(m.knot, m.knot_cols.clone());
                }
                m.knot
            }
            1 => {
                if update_meshes {
                    shade_chrome(&m.helix_geom, &mut m.helix_cols, &center_mat, eye, [light1, light2], time, pal);
                    ui.color_mesh(m.helix, m.helix_cols.clone());
                }
                m.helix
            }
            2 => m.star,
            _ => m.cube,
        };
        (m.terrain, chosen, m.holo_tex, m.ring, m.crystal, m.core, m.shard, m.emblem, m.total_tris)
    };

    let mut instances: Vec<MeshInstance> = Vec::with_capacity(30);
    let terrain_inst = if app.cfg.wireframe { terrain_m.filled(Color::WHITE).outlined(pal.wire.with_alpha(0.32)).one_sided() } else { terrain_m.filled(Color::WHITE).one_sided() };
    instances.push(terrain_inst);

    let mut center_inst = match app.sculpture {
        0 | 1 => center_m.filled(Color::WHITE).transform(center_mat).unlit().one_sided(),
        2 => {
            let inst = center_m.filled(Color::WHITE).transform(center_mat).one_sided();
            if app.specular_on { inst.specular(0.85, 42.0) } else { inst }
        }
        _ => {
            let inst = center_m.filled(Color::WHITE).textured(holo_tex).transform(center_mat).one_sided();
            if app.specular_on { inst.specular(0.90, 44.0) } else { inst }
        }
    };
    if app.cfg.wireframe {
        center_inst = center_inst.outlined(pal.highlight.with_alpha(0.32));
    }
    instances.push(center_inst);

    let ring1_mat = transform_3x4([0.0, bob, 0.0], [0.55 + time * 0.4, time * 0.7, 0.25], 1.0 + app.burst_energy * 0.08);
    let ring2_mat = transform_3x4([0.0, bob, 0.0], [-0.7 - time * 0.35, -time * 0.55, 0.85], 1.18 + app.burst_energy * 0.12);
    instances.push(ring_m.filled(Color::WHITE).transform(ring1_mat).unlit().one_sided());
    instances.push(ring_m.filled(Color::WHITE).transform(ring2_mat).unlit().one_sided());

    let core_mat = transform_3x4([0.0, bob, 0.0], [-time * 1.2, -time * 1.7, time * 0.7], 1.15 + (time * 3.4).sin() * 0.12 + app.burst_energy * 0.22);
    instances.push(core_m.filled(Color::WHITE).outlined(pal.highlight.with_alpha(0.55)).transform(core_mat).one_sided());

    let mut orb_positions = [[0.0f32; 3]; 6];
    for (i, slot) in orb_positions.iter_mut().enumerate() {
        let frac = i as f32 / 6.0;
        let angle = time * (0.62 + (i % 2) as f32 * 0.16) + frac * TAU;
        let radius = 7.8 + (time * 1.2 + frac * TAU).sin() * 0.85 + app.burst_energy * 0.6;
        let pos = [angle.cos() * radius, 1.4 + (angle * 2.0 + time).sin() * 2.0, angle.sin() * radius];
        *slot = pos;
        let mat = transform_3x4(pos, [time * 1.5 + frac * 4.0, -angle * 1.4, time * 0.9], 0.74);
        let mut c = crystal_m.filled(Color::WHITE).transform(mat).one_sided();
        if app.specular_on {
            c = c.specular(0.75, 36.0);
        }
        if app.cfg.wireframe {
            c = c.outlined(pal.primary.with_alpha(0.55));
        }
        instances.push(c);
    }

    for i in 0..16 {
        let frac = i as f32 / 16.0;
        let angle = -time * 0.22 + frac * TAU;
        let r = 14.4 + (frac * TAU * 3.0 + time).sin() * 0.85;
        let (x, z) = (angle.cos() * r, angle.sin() * r);
        let mat = transform_3x4([x, 1.6 + x * 0.20 + (time * 1.3 + i as f32).sin() * 0.6, z], [time * 0.7 + i as f32, angle, time * 1.0], 0.36);
        instances.push(shard_m.filled(Color::WHITE).outlined(pal.secondary.with_alpha(0.32)).transform(mat).one_sided());
    }

    // === FULL-WINDOW STACK ===
    ui.el().flow(Flow::Stack).grow().clip().open();

    // Layer 0: Interactive 3D World
    let scene_box = ui.el().grow().fill(pal.bg).sense().scene(&camera, &instances).show();
    if scene_box.rect.w > 1.0 && scene_box.rect.h > 1.0 {
        (app.viewport_w, app.viewport_h) = (scene_box.rect.w, scene_box.rect.h);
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
    if let Some(files) = ui.files_dropped(&scene_box) {
        ui.notice(&format!("Dropped {} file(s): {}", files.len(), files[0].display()));
    }
    if let Some(text) = ui.text_dropped(&scene_box) {
        ui.notice(&format!("Dropped text: {}", text.chars().take(40).collect::<String>()));
    }
    if ui.context_menu(&scene_box) {
        if ui.menu_item("Launch Burst\tB").clicked {
            app.spawn_burst(app.viewport_w * 0.5, app.viewport_h * 0.48, 56, true);
        }
        ui.menu_checkbox(&mut app.paused, "Pause Simulation\tSpace");
        ui.menu_checkbox(&mut app.cfg.wireframe, "Wireframe Overlay");
        ui.menu_checkbox(&mut app.specular_on, "Blinn-Phong Specular");
        if ui.submenu("Sculpture") {
            let mut pick = app.sculpture as u8;
            for (idx, name) in SCULPTURES.iter().enumerate() {
                ui.menu_radio(&mut pick, idx as u8, name);
            }
            app.sculpture = pick as usize;
            ui.close();
        }
        ui.separator();
        ui.menu_checkbox(&mut app.tools_panel.open, "Floating Tools Panel");
        ui.menu_checkbox(&mut app.second_win.open, "Second OS Window");
        ui.menu_checkbox(&mut app.devtools, "DevTools Inspector\tF12");
        ui.close();
    }

    // Layer 1..4 isolated inside `ui.scope` so dynamic FX/tags NEVER shift HUD button IDs!
    let (w, h) = (app.viewport_w, app.viewport_h);
    let open_view = app.tab == 0 || app.zen;
    ui.scope("bokeh", |ui| {
        if open_view {
            draw_ambient_bokeh(ui, app, w, h, px_norm, py_norm, pal);
        }
    });
    ui.scope("ribbons", |ui| {
        if open_view {
            draw_energy_ribbons(ui, w, h, time, app.burst_energy, pal);
        }
    });
    ui.scope("tags", |ui| {
        if app.tags_on && open_view {
            draw_3d_tags(ui, &camera, scene_box.rect, &orb_positions, time, pal);
        }
    });
    ui.scope("fx", |ui| draw_particles_and_trail(ui, app, pal));

    // Layer 5: Frosted-Glass Studio HUD
    ui.scope("hud", |ui| draw_studio_hud(ui, app, pal, emblem, holo_tex, total_tris));

    ui.close();
    draw_global_overlays(ui, app, pal);
    ui.devtools_toggle(&mut app.devtools);
}

fn draw_ambient_bokeh(ui: &mut Ui, app: &Showcase, w: f32, h: f32, px_norm: f32, py_norm: f32, pal: Palette) {
    let cols = [pal.primary, pal.secondary, pal.tertiary];
    for b in &app.bokeh {
        let cx = b.nx * w + (app.sim_time * b.speed + b.phase).sin() * 28.0 * b.depth - px_norm * 24.0 * b.depth;
        let cy = b.ny * h + (app.sim_time * b.speed * 0.78 + b.phase).cos() * 22.0 * b.depth - py_norm * 18.0 * b.depth;
        let breathe = 0.65 + 0.35 * (app.sim_time * 1.4 + b.phase).sin();
        let (col, d) = (cols[b.slot], b.radius * 2.0);
        ui.el()
            .place(Align::Start)
            .offset(cx - b.radius, cy - b.radius)
            .size(d, d)
            .gradient_around(&[(0.0, col.with_alpha(0.09 * breathe)), (0.55, col.with_alpha(0.025 * breathe)), (1.0, Color::NONE)])
            .show();
    }
}

fn draw_energy_ribbons(ui: &mut Ui, w: f32, h: f32, time: f32, burst: f32, pal: Palette) {
    // Keep all 3 ribbons inside a compact bottom band instead of a full-window path box so
    // upper horizontal paint strips skip them completely.
    let band_h = 220.0f32.min(h);
    let band_y = (h - band_h).max(0.0);
    for (idx, &col) in [pal.primary, pal.secondary, pal.tertiary].iter().enumerate() {
        let fi = idx as f32;
        let base_y = band_h * (0.42 + fi * 0.16);
        let amp = (18.0 + fi * 6.0) * (1.0 + burst * 0.45);
        let phase = time * (1.0 + fi * 0.3) + fi * 2.1;
        let (k1, k2) = (TAU * 1.4, TAU * 2.9);
        let sample = |u: f32| -> (f32, f32) {
            let y = base_y + (u * k1 + phase).sin() * amp + (u * k2 - phase * 1.25).cos() * (amp * 0.3);
            let dy = (u * k1 + phase).cos() * (amp * k1) - (u * k2 - phase * 1.25).sin() * (amp * 0.3 * k2);
            (y, dy)
        };
        let (mut path, steps) = (Path::new(), 12);
        let (du, dx) = (1.0 / steps as f32, w / steps as f32);
        let (mut y0, mut dy0) = sample(0.0);
        path.move_to(0.0, y0);
        for s in 1..=steps {
            let (x0, x1) = ((s - 1) as f32 * dx, s as f32 * dx);
            let (y1, dy1) = sample(s as f32 * du);
            path.cubic_to(x0 + dx / 3.0, y0 + dy0 * (du / 3.0), x1 - dx / 3.0, y1 - dy1 * (du / 3.0), x1, y1);
            (y0, dy0) = (y1, dy1);
        }
        ui.el().place(Align::Start).offset(0.0, band_y).size(w, band_h).outline(&path, 1.8, col.with_alpha(0.55)).show();
    }
}

fn draw_3d_tags(ui: &mut Ui, camera: &Camera, r: taut::Rect, orbs: &[[f32; 3]; 6], time: f32, pal: Palette) {
    let t = ui.theme;
    for (i, &pos) in orbs.iter().enumerate() {
        let Some(screen) = camera.project(pos, r) else { continue };
        let (sx, sy) = (screen.x - r.x, screen.y - r.y);
        if sx < 48.0 || sx > r.w - 130.0 || sy < 86.0 || sy > r.h - 110.0 {
            continue;
        }
        let pulse = 0.55 + 0.45 * (time * 3.2 + i as f32).sin();
        let accent = if i % 2 == 0 { pal.primary } else { pal.secondary };
        let mut ret = Path::new();
        ret.circle(18.0, 18.0, 10.0 + pulse * 2.5);
        ui.el().place(Align::Start).offset(sx - 18.0, sy - 18.0).size(36.0, 36.0).outline(&ret, 1.2, accent.with_alpha(0.75)).show();
        ui.row()
            .place(Align::Start)
            .offset(sx + 15.0, sy - 10.0)
            .pad((7.0, 2.5))
            .gap(5.0)
            .align(Align::Start, Align::Center)
            .fill(pal.panel.with_alpha(0.72))
            .border(accent.with_alpha(0.45), 1.0)
            .radius(999.0)
            .open();
        ui.el().size(5.0, 5.0).radius(2.5).fill(accent.with_alpha(0.55 + 0.45 * pulse)).show();
        ui.text(&format!("0{} · {:.1}m", i + 1, pos[1] + 5.8), t.small_font.mono(), Color::rgba(255, 255, 255, 224));
        ui.close();
    }
}

fn draw_particles_and_trail(ui: &mut Ui, app: &Showcase, pal: Palette) {
    for r in &app.ripples {
        if r.age < 0.0 {
            continue;
        }
        let u = (r.age / 1.15).clamp(0.0, 1.0);
        let rad = 12.0 + (1.0 - (1.0 - u).powi(3)) * r.max_r;
        let thick = 1.8 + (1.0 - u) * 3.2;
        let pad = rad + thick + 2.0;
        let mut ring = Path::new();
        ring.circle(pad, pad, rad);
        ui.el().place(Align::Start).offset(r.x - pad, r.y - pad).size(pad * 2.0, pad * 2.0).outline(&ring, thick, r.color.with_alpha((1.0 - u).powi(2) * 0.82)).show();
    }
    for s in &app.sparks {
        let u = (s.age / s.life).clamp(0.0, 1.0);
        let alpha = (1.0 - u).powf(1.4);
        let sz = s.size * (1.0 - u * 0.55);
        let glow = sz * 3.4;
        ui.el().place(Align::Start).offset(s.x - glow * 0.5, s.y - glow * 0.5).size(glow, glow).gradient_around(&[(0.0, s.color.with_alpha(alpha * 0.65)), (1.0, Color::NONE)]).show();
        ui.el().place(Align::Start).offset(s.x - sz * 0.5, s.y - sz * 0.5).size(sz, sz).radius(sz * 0.5).fill(Color::WHITE.with_alpha(alpha)).show();
    }

    let mut pts: Vec<[f32; 2]> = app.trail.iter().map(|(p, _)| *p).collect();
    if let Some(ptr) = ui.pointer() {
        let cur = [ptr.x, ptr.y];
        if pts.last().is_some_and(|p| (p[0] - cur[0]).hypot(p[1] - cur[1]) > 1.5) {
            pts.push(cur);
        }
        let rad = 15.0 + (app.sim_time * 3.5).sin() * 2.0;
        let pad = rad + 3.0;
        let mut halo = Path::new();
        halo.circle(pad, pad, rad);
        ui.el().place(Align::Start).offset(cur[0] - pad, cur[1] - pad).size(pad * 2.0, pad * 2.0).outline(&halo, 1.1, pal.primary.with_alpha(0.30)).show();
    }
    if pts.len() >= 2 {
        let segs = catmull_rom_cubics(&pts);
        let total = segs.len().max(1);
        let bands = 4.min(total);
        for b in 0..bands {
            let (start, end) = ((b * total) / bands, ((b + 1) * total) / bands);
            if start >= end {
                continue;
            }
            let (mut min_x, mut min_y, mut max_x, mut max_y) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
            for seg in &segs[start..end] {
                for p in seg {
                    (min_x, min_y, max_x, max_y) = (min_x.min(p[0]), min_y.min(p[1]), max_x.max(p[0]), max_y.max(p[1]));
                }
            }
            let pad = 10.0;
            let (ox, oy) = (min_x - pad, min_y - pad);
            let (bw, bh) = ((max_x - min_x + pad * 2.0).max(1.0), (max_y - min_y + pad * 2.0).max(1.0));
            let frac = (b + 1) as f32 / bands as f32;
            let mut sub = Path::new();
            sub.move_to(segs[start][0][0] - ox, segs[start][0][1] - oy);
            for seg in &segs[start..end] {
                sub.cubic_to(seg[1][0] - ox, seg[1][1] - oy, seg[2][0] - ox, seg[2][1] - oy, seg[3][0] - ox, seg[3][1] - oy);
            }
            let tint = pal.secondary.lerp(pal.primary, frac);
            ui.el().place(Align::Start).offset(ox, oy).size(bw, bh).outline(&sub, 2.0 + frac * 7.0, tint.with_alpha(0.06 + frac * 0.15)).show();
            ui.el().place(Align::Start).offset(ox, oy).size(bw, bh).outline(&sub, 0.7 + frac * 2.0, pal.highlight.with_alpha(0.18 + frac * 0.70)).show();
        }
    }
}

fn catmull_rom_cubics(pts: &[[f32; 2]]) -> Vec<[[f32; 2]; 4]> {
    let n = pts.len();
    let mut out = Vec::with_capacity(n.saturating_sub(1));
    if n < 2 {
        return out;
    }
    if n == 2 {
        let (a, b) = (pts[0], pts[1]);
        out.push([a, [a[0] + (b[0] - a[0]) / 3.0, a[1] + (b[1] - a[1]) / 3.0], [b[0] - (b[0] - a[0]) / 3.0, b[1] - (b[1] - a[1]) / 3.0], b]);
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

fn draw_studio_hud(ui: &mut Ui, app: &mut Showcase, pal: Palette, emblem: Drawing, holo_tex: Picture, total_tris: usize) {
    let t = ui.theme;
    let blur = if app.tab == GAME_TAB || app.tab == GAME2_TAB { 0.0 } else { app.cfg.blur };
    let bar_shadow = if blur <= 0.1 { 0.0 } else { 14.0 };
    let bar_alpha = if blur <= 0.1 { 0.80 } else { 0.60 };
    let zen_vis = ui.spring(ui.id("zen_vis"), if app.zen { 0.0 } else { 1.0 }, Spring::SNAPPY);
    let room_blur = if zen_vis > 0.97 { blur } else { 0.0 };

    // === TOP GLASS COMMAND BAR (concentric 12px outer / 8px inner radii, fits cleanly <= 1320px) ===
    ui.row().w(Length::Grow(1.0)).place((Align::Start, Align::Start)).pad((12.0, 10.0)).gap(8.0).align(Align::Start, Align::Center).open();

    // Brand + Menu + Compact Telemetry Bar
    ui.row()
        .pad((8.0, 5.0))
        .gap(6.0)
        .align(Align::Start, Align::Center)
        .radius(12.0)
        .shadow(bar_shadow)
        .backdrop_blur(blur)
        .fill(pal.panel.with_alpha(bar_alpha))
        .border(Color::rgba(255, 255, 255, 32), 1.0)
        .open();

    let pulse = 0.5 + 0.5 * (app.sim_time * 3.8).sin();
    ui.el().size(9.0, 9.0).radius(4.5).gradient_around(&[(0.0, pal.highlight), (0.55, pal.primary), (1.0, pal.primary.with_alpha(0.25 + 0.6 * pulse))]).show();
    ui.text(&app.cfg.title, t.font.bold(), Color::WHITE);
    let menu_btn = ui.button("Menu");
    ui.tooltip(&menu_btn, "File, Windows, Sculptures & View");
    if menu_btn.clicked {
        ui.open_popup(menu_btn.id, menu_btn.rect);
    }
    if ui.menu(menu_btn.id) {
        if ui.menu_item("Command Palette…\tCtrl+K").clicked {
            app.cmd_open = true;
        }
        if ui.menu_item("Open File Dialog…").clicked {
            app.file_dialog.pick(".");
        }
        if ui.menu_item("Export PDF Report").clicked {
            export_pdf_report(ui, app);
        }
        if ui.menu_item("Print Report…").clicked {
            app.print_job = Some(taut::print(build_pdf_paper(app), "taut Studio Report"));
        }
        ui.separator();
        ui.menu_checkbox(&mut app.tools_panel.open, "Floating Tools Panel");
        ui.menu_checkbox(&mut app.second_win.open, "Second OS Window");
        ui.menu_checkbox(&mut app.devtools, "DevTools Overlay\tF12");
        ui.separator();
        if ui.menu_item("About taut Studio…").clicked {
            app.about_open = true;
        }
        ui.close();
    }
    stat_pill(ui, &format!("{:.0}fps | {:.1}ms", app.fps_smooth, app.frame_ms_smooth), pal.primary);
    let _ = total_tris;
    ui.close();

    // Studio Room Switcher
    if zen_vis > 0.04 {
        ui.row()
            .pad((5.0, 5.0))
            .gap(4.0)
            .align(Align::Start, Align::Center)
            .radius(12.0)
            .shadow(bar_shadow)
            .backdrop_blur(room_blur)
            .fill(pal.panel.with_alpha(bar_alpha))
            .border(Color::rgba(255, 255, 255, 32), 1.0)
            .opacity(zen_vis.clamp(0.0, 1.0))
            .open();
        for (idx, name) in TABS.iter().enumerate() {
            let active = app.tab == idx;
            let pill = ui
                .row()
                .pad((8.0, 5.0))
                .fill(if active { pal.primary.with_alpha(0.22) } else { Color::NONE })
                .border(if active { pal.primary.with_alpha(0.75) } else { Color::NONE }, 1.0)
                .radius(8.0)
                .sense()
                .open();
            ui.text(name, t.small_font.bold(), if active { Color::WHITE } else { Color::rgba(255, 255, 255, 175) });
            ui.close();
            if pill.clicked {
                app.tab = idx;
            }
        }
        ui.close();
    }

    ui.spacer();

    // Palettes + Zen + Burst Action Bar
    ui.row()
        .pad((8.0, 5.0))
        .gap(6.0)
        .align(Align::Start, Align::Center)
        .radius(12.0)
        .shadow(bar_shadow)
        .backdrop_blur(blur)
        .fill(pal.panel.with_alpha(bar_alpha))
        .border(Color::rgba(255, 255, 255, 32), 1.0)
        .open();
    for (idx, p) in PALETTES.iter().enumerate() {
        let active = app.palette == idx && app.custom_accent.is_none();
        let dot = ui
            .el()
            .size(16.0, 16.0)
            .radius(8.0)
            .gradient_along(45.0, &[(0.0, p.primary), (1.0, p.secondary)])
            .border(if active { Color::WHITE } else { Color::rgba(255, 255, 255, 45) }, if active { 2.0 } else { 1.0 })
            .sense()
            .show();
        if dot.clicked {
            app.palette = idx;
            app.custom_accent = None;
            app.w_tint = p.primary;
            app.spawn_burst(app.viewport_w * 0.5, app.viewport_h * 0.48, 42, true);
        }
    }
    ui.el().size(1.0, 16.0).fill(Color::rgba(255, 255, 255, 28)).show();
    let cmd_btn = ui.button("Ctrl+K");
    ui.tooltip(&cmd_btn, "Open Command Palette");
    if cmd_btn.clicked {
        app.cmd_open = true;
    }
    if ui.button(if app.zen { "Show UI" } else { "Zen" }).clicked {
        app.zen = !app.zen;
    }
    if ui.primary_button("Burst").clicked {
        app.spawn_burst(app.viewport_w * 0.5, app.viewport_h * 0.48, 56, true);
    }
    ui.close();
    ui.close();

    // === ACTIVE STUDIO ROOM ===
    if zen_vis > 0.04 {
        if app.last_tab != app.tab {
            app.last_tab = app.tab;
            if app.tab == 2 && app.graph.nodes.len() >= 3 {
                let wired = |dst_port: usize| app.graph.wires.iter().any(|w| w.to == (3, dst_port));
                if wired(0) {
                    app.graph.nodes[0].data = app.cfg.speed;
                }
                if wired(1) {
                    app.graph.nodes[1].data = app.cfg.wave_height;
                }
                if wired(2) {
                    app.graph.nodes[2].data = app.cfg.blur;
                }
            } else if app.tab == 4 {
                app.w_switch = app.cfg.blur > 0.0;
            }
        }
        let slide_y = (1.0 - zen_vis) * 28.0;
        ui.scope("studio_room", |ui| match app.tab {
            0 => room_3d_and_springs(ui, app, pal, room_blur, slide_y, zen_vis),
            1 => room_charts_and_table(ui, app, pal, room_blur, slide_y, zen_vis),
            2 => room_node_graph(ui, app, pal, room_blur, slide_y, zen_vis),
            3 => room_code_and_inspector(ui, app, pal, room_blur, slide_y, zen_vis),
            4 => room_widgets_and_pdf(ui, app, pal, holo_tex, room_blur, slide_y, zen_vis),
            5 => room_vector_and_svg(ui, app, pal, emblem, room_blur, slide_y, zen_vis),
            6 => room_studio_lab(ui, app, pal, room_blur, slide_y, zen_vis),
            7 => room_workspace(ui, app, pal, room_blur, slide_y, zen_vis),
            8 => room_void_runner(ui, app, pal, room_blur, slide_y, zen_vis),
            _ => room_aether_world(ui, app, pal, room_blur, slide_y, zen_vis),
        });
    }
}

fn glass_card<'a>(ui: &'a mut Ui, pal: Palette, blur: f32, w: Length, h: Length) -> taut::El<'a> {
    let (alpha, shadow) = if blur <= 0.1 { (0.82, 0.0) } else { (0.58, 18.0) };
    ui.column().w(w).h(h).pad(14.0).gap(10.0).radius(16.0).shadow(shadow).backdrop_blur(blur).fill(pal.panel.with_alpha(alpha)).border(Color::rgba(255, 255, 255, 42), 1.0)
}

fn room_3d_and_springs(ui: &mut Ui, app: &mut Showcase, pal: Palette, blur: f32, slide_y: f32, vis: f32) {
    let t = ui.theme;
    // Left floating frosted-glass control & spring lab card (leaves center 3D wide open!)
    glass_card(ui, pal, blur, Length::Px(312.0), Length::Fit).place((Align::Start, Align::End)).offset(18.0, -18.0 + slide_y).opacity(vis.clamp(0.0, 1.0)).open();

    ui.row().align(Align::Start, Align::Center).gap(6.0).open();
    ui.text("3D & SPRING LAB", t.small_font.bold(), pal.primary);
    ui.spacer();
    ui.text("drag · scroll · click", t.small_font, Color::rgba(255, 255, 255, 115));
    ui.close();

    // Sculpture switcher (2x2 grid for 4 sculptures including UV-textured Holo Cube)
    ui.grid(2).gap(6.0).open();
    for (idx, name) in SCULPTURES.iter().enumerate() {
        let on = app.sculpture == idx;
        let b = ui
            .row()
            .grow()
            .pad((6.0, 5.0))
            .align(Align::Center, Align::Center)
            .radius(8.0)
            .fill(if on { pal.primary.with_alpha(0.24) } else { Color::rgba(255, 255, 255, 12) })
            .border(if on { pal.primary.with_alpha(0.8) } else { Color::rgba(255, 255, 255, 22) }, 1.0)
            .sense()
            .open();
        ui.text(name, t.small_font.bold(), if on { Color::WHITE } else { Color::rgba(255, 255, 255, 175) });
        ui.close();
        if b.clicked {
            app.sculpture = idx;
            app.mesh_dirty = true;
            app.spawn_burst(app.viewport_w * 0.5, app.viewport_h * 0.48, 36, true);
        }
    }
    ui.close();

    // Sliders: Speed, Wave Amp, Live Backdrop Blur!
    slider_row(ui, "Speed", &mut app.cfg.speed, 0.0..=3.0, 1, "x", pal.primary);
    slider_row(ui, "Waves", &mut app.cfg.wave_height, 0.0..=2.4, 1, "", pal.secondary);
    slider_row(ui, "Blur", &mut app.cfg.blur, 0.0..=32.0, 0, "px", pal.highlight);

    ui.wrapping_row().gap(6.0).open();
    let pause_lbl = if app.paused { "Play" } else { "Pause" };
    ui.toggle(&mut app.paused, pause_lbl);
    ui.toggle(&mut app.cfg.wireframe, "Wire");
    ui.toggle(&mut app.specular_on, "Spec");
    ui.toggle(&mut app.cfg.auto_orbit, "Orbit");
    ui.toggle(&mut app.tags_on, "Tags");
    ui.close();

    ui.separator();

    // Interactive Spring Physics Race (SNAPPY vs SMOOTH vs BOUNCY!)
    ui.row().align(Align::Start, Align::Center).gap(8.0).open();
    ui.text("SPRING PHYSICS", t.small_font.bold(), pal.secondary);
    ui.spacer();
    if ui.button("Launch!").clicked {
        app.spring_target = if app.spring_target < 0.5 { 1.0 } else { 0.0 };
    }
    ui.close();

    let springs = [("Snappy", Spring::SNAPPY, pal.primary), ("Smooth", Spring::SMOOTH, pal.tertiary), ("Bouncy", Spring::BOUNCY, pal.secondary)];
    for (name, spring, col) in springs {
        let v = ui.spring(ui.id(name), app.spring_target, spring);
        ui.row().gap(8.0).align(Align::Start, Align::Center).open();
        ui.el().w(Length::Px(48.0)).open();
        ui.text(name, t.small_font, Color::rgba(255, 255, 255, 190));
        ui.close();
        ui.el().flow(Flow::Stack).size(220.0, 14.0).radius(7.0).fill(Color::rgba(255, 255, 255, 18)).open();
        let x = (v * 194.0).clamp(0.0, 206.0);
        ui.el().place(Align::Start).offset(x, 1.0).size(12.0, 12.0).radius(6.0).fill(col).show();
        ui.close();
        ui.close();
    }
    ui.close();

    // Right bottom harmonic equalizer + Lissajous scope card
    glass_card(ui, pal, blur, Length::Px(308.0), Length::Fit).place((Align::End, Align::End)).offset(-18.0, -18.0 + slide_y).opacity(vis.clamp(0.0, 1.0)).open();
    ui.row().align(Align::Start, Align::Center).gap(8.0).open();
    ui.text("HARMONIC FIELD", t.small_font.bold(), pal.primary);
    ui.spacer();
    ui.text("frosted glass", t.small_font, Color::rgba(255, 255, 255, 115));
    ui.close();
    ui.row().gap(12.0).align(Align::Start, Align::Center).open();
    draw_lissajous_scope(ui, 68.0, app.sim_time, 3.0, 2.0, pal);
    ui.row().h(Length::Px(64.0)).gap(4.0).align(Align::Start, Align::End).open();
    for b in 0..20 {
        let fb = b as f32 / 19.0;
        let v = ((app.sim_time * 4.4 + fb * 7.2).sin() * 0.5 + 0.5) * 0.58 + ((app.sim_time * 2.7 - fb * 10.5).cos() * 0.5 + 0.5) * 0.42;
        let h_bar = (9.0 + v * (1.0 - (fb - 0.5).abs() * 0.85) * (46.0 + app.burst_energy * 16.0)).clamp(8.0, 62.0);
        ui.el().size(5.5, h_bar).radius(3.0).gradient(gradient3(pal.primary, pal.secondary, pal.highlight, fb), pal.tertiary.with_alpha(0.3)).show();
    }
    ui.close();
    ui.close();
    ui.close();
}

fn room_charts_and_table(ui: &mut Ui, app: &mut Showcase, pal: Palette, blur: f32, slide_y: f32, vis: f32) {
    let t = ui.theme;
    ui.row()
        .place((Align::Center, Align::End))
        .offset(0.0, -18.0 + slide_y)
        .w(Length::Px((app.viewport_w - 48.0).clamp(640.0, 1140.0)))
        .h(Length::Px((app.viewport_h - 140.0).clamp(320.0, 520.0)))
        .gap(14.0)
        .opacity(vis.clamp(0.0, 1.0))
        .open();

    // Left: Streaming & interactive zoom/pan charts + sparklines (no scroll so wheel zooms chart cleanly)
    glass_card(ui, pal, blur, Length::Grow(1.0), Length::Grow(1.0)).open();
    ui.row().align(Align::Spread, Align::Center).with(|ui| {
        ui.text("LIVE STREAMING CHARTS (WHEEL ZOOM / DRAG PAN)", t.small_font.bold(), pal.primary);
    });
    let series = [Series::area("Signal A", &app.history_a).color(pal.primary).smooth(), Series::line("Signal B", &app.history_b).color(pal.secondary).smooth()];
    let avail_w = (ui.available_size().w).max(240.0);
    ui.chart_view(&mut app.chart_view, &Chart::of(&series), avail_w, 165.0);
    ui.row().gap(10.0).with(|ui| {
        ui.plot_lines(&app.history_a, (avail_w * 0.5 - 8.0).max(110.0), 36.0);
        ui.plot_bars(&app.history_b, (avail_w * 0.5 - 8.0).max(110.0), 36.0);
    });
    ui.separator();
    ui.text("CLUSTER MIX (RING CHART)", t.small_font.bold(), pal.secondary);
    let share = [38.0, 27.0, 19.0, 16.0];
    let ring = [Series::ring("Load", &share)];
    ui.chart(&Chart::of(&ring).categories(&["us-east", "eu-west", "ap-south", "other"]), avail_w, 112.0);
    ui.close();

    // Right: 10,000-row virtualized sortable & editable table over live 3D!
    glass_card(ui, pal, blur, Length::Px(460.0), Length::Grow(1.0)).open();
    ui.row().align(Align::Start, Align::Center).gap(8.0).open();
    ui.text("10,000-ROW EDITABLE TABLE (F2 / CTRL+C)", t.small_font.bold(), pal.primary);
    ui.spacer();
    ui.text(&format!("{} selected", app.table_sel.len()), t.small_font.mono(), pal.highlight);
    ui.close();

    ui.striped_rows(Color::rgba(255, 255, 255, 10));
    let tbl = ui.table(&mut app.table, &TABLE_COLS);
    if tbl.changed {
        app.sort_table();
    }
    let cells = |row: usize, col: usize| {
        let r = &app.table_rows[app.table_order[row]];
        match col {
            0 => format!("node-{:05}", r.id),
            1 => r.region.clone(),
            2 => format!("{}%", r.load),
            _ => format!("{} µs", r.latency_us),
        }
    };
    for change in ui.cell_changes(&tbl, &TABLE_COLS, cells) {
        if change.column == 1
            && let CellValue::Text(v) = change.value
        {
            app.table_rows[app.table_order[change.row]].region = v;
        }
    }
    let (rows_ref, order_ref) = (&app.table_rows, &app.table_order);
    ui.copy_rows(
        &tbl,
        app.table_sel.iter().map(|row| {
            let r = &rows_ref[order_ref[row]];
            [format!("node-{:05}", r.id), r.region.clone(), format!("{}%", r.load), format!("{} µs", r.latency_us)]
        }),
    );
    for visible in ui.rows(TABLE_ROWS, 26.0) {
        let row = &app.table_rows[app.table_order[visible]];
        if ui.selectable_row(visible, app.table_sel.contains(visible)).clicked {
            app.table_sel.click(visible, ui.mods());
        }
        ui.text(&format!("node-{:05}", row.id), t.small_font.mono(), Color::WHITE);
        ui.cell(&row.region);
        let col = if row.load > 80 {
            pal.secondary
        } else if row.load > 50 {
            pal.highlight
        } else {
            pal.primary
        };
        ui.text(&format!("{}%", row.load), t.small_font.mono(), col);
        ui.text(&format!("{} µs", row.latency_us), t.small_font.mono(), Color::rgba(255, 255, 255, 170));
        ui.close();
    }
    ui.close();
    ui.close();
    ui.close();
    ui.close();
}

fn room_node_graph(ui: &mut Ui, app: &mut Showcase, pal: Palette, blur: f32, slide_y: f32, vis: f32) {
    let t = ui.theme;
    glass_card(ui, pal, blur, Length::Px((app.viewport_w - 64.0).clamp(640.0, 960.0)), Length::Px((app.viewport_h - 165.0).clamp(320.0, 480.0)))
        .place((Align::Center, Align::End))
        .offset(0.0, -18.0 + slide_y)
        .opacity(vis.clamp(0.0, 1.0))
        .open();

    ui.row().align(Align::Start, Align::Center).gap(10.0).open();
    ui.text("LIVE 3D NODE GRAPH", t.small_font.bold(), pal.primary);
    ui.text("Drag nodes, rewire ports, or edit values — they drive the 3D scene behind this glass!", t.small_font, Color::rgba(255, 255, 255, 165));
    ui.close();
    while let Some(n) = ui.graph(&mut app.graph, "3D FX Graph") {
        match n {
            0 => _ = ui.number_in(&mut app.graph.nodes[n].data, 0.0..=3.0, 0.1, "x"),
            1 => _ = ui.number_in(&mut app.graph.nodes[n].data, 0.0..=2.4, 0.1, "m"),
            2 => _ = ui.number_in(&mut app.graph.nodes[n].data, 0.0..=32.0, 1.0, "px"),
            _ => _ = ui.text(&format!("{:.0} fps live", app.fps_smooth), t.small_font.mono(), pal.primary),
        }
        ui.close();
    }
    if app.graph.nodes.len() >= 3 {
        let wired = |dst_port: usize| app.graph.wires.iter().any(|w| w.to == (3, dst_port));
        app.cfg.speed = if wired(0) { app.graph.nodes[0].data } else { 0.0 };
        app.cfg.wave_height = if wired(1) { app.graph.nodes[1].data } else { 0.0 };
        app.cfg.blur = if wired(2) { app.graph.nodes[2].data } else { 0.0 };
    }
    ui.close();
}

fn room_code_and_inspector(ui: &mut Ui, app: &mut Showcase, pal: Palette, blur: f32, slide_y: f32, vis: f32) {
    let t = ui.theme;
    ui.row()
        .place((Align::Center, Align::End))
        .offset(0.0, -18.0 + slide_y)
        .w(Length::Px((app.viewport_w - 48.0).clamp(680.0, 1140.0)))
        .h(Length::Px((app.viewport_h - 140.0).clamp(340.0, 520.0)))
        .gap(14.0)
        .opacity(vis.clamp(0.0, 1.0))
        .open();

    // Left: Syntax-highlighted Rust CodeEditor
    glass_card(ui, pal, blur, Length::Grow(1.2), Length::Grow(1.0)).open();
    ui.row().align(Align::Start, Align::Center).gap(8.0).open();
    ui.text("RUST CODE EDITOR", t.small_font.bold(), pal.primary);
    ui.spacer();
    ui.text("Ctrl+F find · Ctrl+Z undo · multi-cursor", t.small_font, Color::rgba(255, 255, 255, 130));
    ui.close();
    ui.code_editor(&mut app.code, "Rust source");
    ui.close();

    // Right: Live taut::inspect! struct editor + Markdown preview
    ui.column().w(Length::Grow(1.0)).h(Length::Grow(1.0)).gap(12.0).open();
    glass_card(ui, pal, blur, Length::Grow(1.0), Length::Fit).open();
    ui.text("LIVE STRUCT INSPECTOR (taut::inspect!)", t.small_font.bold(), pal.secondary);
    ui.inspect(&mut app.inspector, &mut app.cfg);
    ui.close();

    glass_card(ui, pal, blur, Length::Grow(1.0), Length::Grow(1.0)).open();
    ui.text("MARKDOWN VIEWER", t.small_font.bold(), pal.highlight);
    ui.column().grow().scroll().open();
    let _ = ui.markdown(&app.doc);
    ui.close();
    ui.close();
    ui.close();
    ui.close();
}

fn room_widgets_and_pdf(ui: &mut Ui, app: &mut Showcase, pal: Palette, holo_tex: Picture, blur: f32, slide_y: f32, vis: f32) {
    let t = ui.theme;
    ui.row()
        .place((Align::Center, Align::End))
        .offset(0.0, -18.0 + slide_y)
        .w(Length::Px((app.viewport_w - 48.0).clamp(680.0, 1140.0)))
        .h(Length::Px((app.viewport_h - 140.0).clamp(340.0, 540.0)))
        .gap(14.0)
        .opacity(vis.clamp(0.0, 1.0))
        .open();

    // Left: Sliders, Switches, Radios, Pickers, Segmented, Fold, Rich text
    glass_card(ui, pal, blur, Length::Grow(1.0), Length::Grow(1.0)).scroll().open();
    ui.text("TACTILE & FORM WIDGETS", t.small_font.bold(), pal.primary);
    ui.row().gap(14.0).align(Align::Start, Align::Center).open();
    if ui.switch(&mut app.w_switch, "Frosted glass").changed {
        app.cfg.blur = if app.w_switch { 14.0 } else { 0.0 };
    }
    ui.checkbox(&mut app.w_check, "Glow trails");
    ui.close();
    ui.segmented(&mut app.w_seg, &["Fast", "Balanced", "Ultra"]);

    ui.row().gap(12.0).open();
    ui.radio(&mut app.w_radio, 0, "Snappy");
    ui.radio(&mut app.w_radio, 1, "Smooth");
    ui.radio(&mut app.w_radio, 2, "Bouncy");
    ui.close();

    ui.slider_with_value(&mut app.w_slider, 0.0..=100.0, "%");
    ui.range(&mut app.w_from, &mut app.w_to, 0.0..=100.0);
    ui.row().gap(10.0).open();
    ui.number_in(&mut app.w_amount, 0.0..=500.0, 2.5, "ms");
    ui.drag_value_in(&mut app.cfg.speed, 0.0..=3.0, 0.05);
    ui.close();

    ui.combo(&mut app.w_combo, &["Direct3D 11", "Direct3D 12", "Vulkan", "OpenGL", "Metal", "Software CPU"]);
    ui.password_box(&mut app.w_secret, "Password");
    ui.row().gap(10.0).align(Align::Start, Align::Center).open();
    ui.progress_with_percent(app.w_slider / 100.0);
    if app.w_busy {
        ui.spinner();
    }
    ui.close();
    if ui.fold(&mut app.w_fold, "Rich Text, Vertical CJK & Loading") {
        let spans = [Span::text("Built with "), Span::text("zero crates").bold().color(pal.primary), Span::text(" — click "), Span::text("burst").link(), Span::text(" or try vertical text:")];
        if ui.rich(&spans) == Some(3) {
            app.spawn_burst(app.viewport_w * 0.5, app.viewport_h * 0.48, 38, true);
        }
        ui.row().gap(14.0).align(Align::Start, Align::Center).with(|ui| {
            ui.el().h(Length::Px(74.0)).pad(6.0).radius(8.0).fill(pal.bg.with_alpha(0.5)).with(|ui| {
                ui.vertical_paragraph("縦書き日本語\nゼロ依存");
            });
            ui.column().grow().gap(6.0).with(|ui| {
                ui.skeleton().show();
                ui.skeleton().w(Length::Px(140.0)).show();
            });
        });
    }
    ui.close();

    // Right: Web/App Controls, Pickers, Popover, Split Button, Print & PDF
    glass_card(ui, pal, blur, Length::Grow(1.0), Length::Grow(1.0)).scroll().open();
    ui.row().align(Align::Spread, Align::Center).with(|ui| {
        ui.text("APP PARTS, PICKERS, PRINT & PDF", t.small_font.bold(), pal.secondary);
        ui.row().gap(6.0).align(Align::Start, Align::Center).with(|ui| {
            ui.avatar("taut Studio", Some(holo_tex), 26.0);
            ui.shortcut("Ctrl+K");
        });
    });
    if app.w_banner {
        app.w_banner = !ui.banner(Severity::Info, "Tip: right-click the 3D scene or press Ctrl+K / F12").clicked;
        if ui.button("Try F12").clicked {
            app.devtools = !app.devtools;
        }
        ui.close();
    }
    if let Some(crumb) = ui.breadcrumbs(&["Studio", "Modules", "Showcase"]) {
        ui.notice(&format!("Jumped to breadcrumb #{crumb}"));
    }
    ui.steps(&mut app.w_step, &["Design", "Benchmark", "Ship"]);
    ui.row().gap(10.0).align(Align::Start, Align::Center).with(|ui| {
        ui.rating(&mut app.w_rating, 5, 0.5);
        ui.pagination(&mut app.w_page, 8);
    });
    ui.search(&mut app.w_search, "Filter modules…");
    ui.tag_input(&mut app.w_tags, &mut app.w_tag_draft, "Add tag + Enter");

    ui.row().gap(10.0).align(Align::Start, Align::Center).open();
    ui.label("Live 3D Accent:");
    if ui.color_picker(&mut app.w_tint).changed {
        app.custom_accent = Some(app.w_tint);
        app.applied_palette = usize::MAX;
    }
    ui.close();
    ui.row().gap(10.0).open();
    ui.date(&mut app.w_date);
    ui.time(&mut app.w_time, false);
    ui.close();

    ui.separator();
    ui.wrapping_row().gap(8.0).open();
    let split = ui.split_button("Export PDF");
    if split.clicked {
        export_pdf_report(ui, app);
    }
    if ui.menu(split.id) {
        if ui.menu_item("Export PDF Report").clicked {
            export_pdf_report(ui, app);
        }
        if ui.menu_item("Print via System Dialog…").clicked {
            app.print_job = Some(taut::print(build_pdf_paper(app), "taut Studio Report"));
        }
        ui.close();
    }
    let pop_btn = ui.button("Filter ▾");
    if pop_btn.clicked {
        ui.open_popup(pop_btn.id, pop_btn.rect);
    }
    if ui.popover(pop_btn.id) {
        ui.checkbox(&mut app.w_filter_only, "Only GPU-accelerated");
        ui.checkbox(&mut app.specular_on, "Blinn-Phong Specular");
        ui.close();
    }
    if ui.button("Modal Dialog").clicked {
        app.about_open = true;
    }
    if ui.button("File Dialog").clicked {
        app.file_dialog.pick(".");
    }
    if ui.button("Toast").clicked {
        ui.notice("Zero dependencies, frosted glass, 60 FPS!");
    }
    ui.close();
    ui.close();
    ui.close();
}

fn room_vector_and_svg(ui: &mut Ui, app: &mut Showcase, pal: Palette, emblem: Drawing, blur: f32, slide_y: f32, vis: f32) {
    let t = ui.theme;
    ui.row()
        .place((Align::Center, Align::End))
        .offset(0.0, -18.0 + slide_y)
        .w(Length::Px((app.viewport_w - 48.0).clamp(680.0, 1080.0)))
        .h(Length::Px((app.viewport_h - 145.0).clamp(340.0, 500.0)))
        .gap(14.0)
        .opacity(vis.clamp(0.0, 1.0))
        .open();

    // Left: Embedded SVG + Parametric Cubic-Bezier Lissajous Synth
    glass_card(ui, pal, blur, Length::Px(340.0), Length::Grow(1.0)).open();
    ui.text("SVG & PARAMETRIC CURVES", t.small_font.bold(), pal.primary);
    ui.row().gap(14.0).align(Align::Center, Align::Center).open();
    ui.el().size(96.0, 96.0).drawing(emblem, pal.primary).show();
    draw_lissajous_scope(ui, 132.0, app.sim_time, app.liss_fx, app.liss_fy, pal);
    ui.close();
    slider_row(ui, "Freq X", &mut app.liss_fx, 1.0..=7.0, 0, "", pal.primary);
    slider_row(ui, "Freq Y", &mut app.liss_fy, 1.0..=7.0, 0, "", pal.secondary);
    ui.text("Built-in zero-dep SVG engine + exact-derivative cubic Bezier Path::cubic_to.", t.small_font, Color::rgba(255, 255, 255, 165));
    ui.close();

    // Right: Interactive Centripetal Catmull-Rom Glow Sketch Pad
    glass_card(ui, pal, blur, Length::Grow(1.0), Length::Grow(1.0)).open();
    ui.row().align(Align::Start, Align::Center).gap(8.0).open();
    ui.text("SMOOTH BEZIER SKETCH PAD", t.small_font.bold(), pal.secondary);
    ui.spacer();
    if ui.button("Undo").clicked {
        app.strokes.pop();
    }
    if ui.button("Clear").clicked {
        app.strokes.clear();
    }
    ui.close();

    let pad = ui.el().flow(Flow::Stack).grow().radius(12.0).fill(pal.bg.with_alpha(0.68)).border(pal.primary.with_alpha(0.32), 1.0).clip().sense().open();
    if pad.hovered {
        ui.follow_pointer();
    }
    if pad.pressed
        && let Some(ptr) = ui.pointer()
    {
        let local = [ptr.x - pad.rect.x, ptr.y - pad.rect.y];
        if !app.drawing_now {
            app.strokes.push((pal.primary, vec![local]));
            app.drawing_now = true;
        } else if let Some((_, pts)) = app.strokes.last_mut()
            && pts.last().is_none_or(|p| (p[0] - local[0]).hypot(p[1] - local[1]) >= 6.0)
        {
            pts.push(local);
        }
    } else {
        app.drawing_now = false;
    }
    if app.strokes.is_empty() {
        ui.text("Drag anywhere here to paint smooth glowing cubic-Bezier curves!", t.small_font, Color::rgba(255, 255, 255, 115));
    } else {
        let (pw, ph) = (pad.rect.w.max(1.0), pad.rect.h.max(1.0));
        for (col, pts) in &app.strokes {
            if pts.len() < 2 {
                continue;
            }
            let segs = catmull_rom_cubics(pts);
            let mut path = Path::new();
            path.move_to(segs[0][0][0], segs[0][0][1]);
            for seg in &segs {
                path.cubic_to(seg[1][0], seg[1][1], seg[2][0], seg[2][1], seg[3][0], seg[3][1]);
            }
            ui.el().place(Align::Start).size(pw, ph).outline(&path, 7.0, col.with_alpha(0.24)).show();
            ui.el().place(Align::Start).size(pw, ph).outline(&path, 2.4, Color::WHITE.with_alpha(0.92)).show();
        }
    }
    ui.close();
    ui.close();
    ui.close();
}

fn draw_lissajous_scope(ui: &mut Ui, size: f32, time: f32, fx: f32, fy: f32, pal: Palette) {
    let (half, r1, r2) = (size * 0.5, size * 0.37, size * 0.28);
    let (mut liss, mut liss2, segs) = (Path::new(), Path::new(), 28);
    let da = TAU / segs as f32;
    let pt_at = |a: f32, fx: f32, px: f32, fy: f32, py: f32, r: f32| -> (f32, f32, f32, f32) {
        (half + (a * fx + px).sin() * r, half + (a * fy + py).cos() * r, (a * fx + px).cos() * (r * fx), -(a * fy + py).sin() * (r * fy))
    };
    let (mut x0, mut y0, mut dx0, mut dy0) = pt_at(0.0, fx.round(), time * 1.9, fy.round(), -time * 1.3, r1);
    let (mut u0, mut v0, mut du0, mut dv0) = pt_at(0.0, (fy.round() - 1.0).max(1.0), -time * 1.5, fx.round() + 1.0, time * 1.1, r2);
    liss.move_to(x0, y0);
    liss2.move_to(u0, v0);
    for s in 1..=segs {
        let a = s as f32 * da;
        let (x1, y1, dx1, dy1) = pt_at(a, fx.round(), time * 1.9, fy.round(), -time * 1.3, r1);
        let (u1, v1, du1, dv1) = pt_at(a, (fy.round() - 1.0).max(1.0), -time * 1.5, fx.round() + 1.0, time * 1.1, r2);
        let k = da / 3.0;
        liss.cubic_to(x0 + dx0 * k, y0 + dy0 * k, x1 - dx1 * k, y1 - dy1 * k, x1, y1);
        liss2.cubic_to(u0 + du0 * k, v0 + dv0 * k, u1 - du1 * k, v1 - dv1 * k, u1, v1);
        (x0, y0, dx0, dy0) = (x1, y1, dx1, dy1);
        (u0, v0, du0, dv0) = (u1, v1, du1, dv1);
    }
    liss.close();
    liss2.close();
    ui.el().flow(Flow::Stack).size(size, size).radius(half).fill(pal.bg.with_alpha(0.82)).border(pal.primary.with_alpha(0.32), 1.0).open();
    ui.el().size(size, size).outline(&liss, 1.5, pal.primary.with_alpha(0.88)).show();
    ui.el().size(size, size).outline(&liss2, 1.2, pal.secondary.with_alpha(0.78)).show();
    ui.el().place(Align::Start).offset(half + (time * 3.2).sin() * r1 - 3.0, half + (time * 2.1).cos() * r1 - 3.0).size(6.0, 6.0).radius(3.0).fill(pal.highlight).show();
    ui.close();
}

fn slider_row(ui: &mut Ui, label: &str, val: &mut f32, range: std::ops::RangeInclusive<f32>, prec: usize, unit: &str, color: Color) {
    let t = ui.theme;
    ui.row().gap(8.0).align(Align::Start, Align::Center).open();
    ui.el().w(Length::Px(46.0)).open();
    ui.text(label, t.small_font, Color::rgba(255, 255, 255, 185));
    ui.close();
    ui.slider(val, range);
    ui.el().w(Length::Px(38.0)).open();
    ui.text(&format!("{val:.prec$}{unit}"), t.small_font.mono(), color);
    ui.close();
    ui.close();
}

fn stat_pill(ui: &mut Ui, text: &str, color: Color) {
    let t = ui.theme;
    ui.row().pad((7.0, 2.5)).fill(color.with_alpha(0.13)).border(color.with_alpha(0.30), 1.0).radius(6.0).open();
    ui.text(text, t.small_font.bold().mono(), color);
    ui.close();
}

fn build_pdf_paper(app: &Showcase) -> Paper {
    let pal = app.active_palette();
    let mut paper = Paper::new();
    paper.title = "taut Studio Snapshot".into();
    paper.page(Paper::A4);
    paper.begin_heading(1);
    paper.text("taut Studio — Live Telemetry Report", 64.0, 64.0, Font::new(24.0).bold(), Color::BLACK);
    paper.end();
    paper.text(
        &format!("FPS: {:.1}   Frame: {:.2} ms   Palette: {}   Blur: {:.0} px", app.fps_smooth, app.frame_ms_smooth, pal.name, app.cfg.blur),
        64.0,
        108.0,
        Font::new(12.0),
        Color::rgb(0x334155),
    );
    paper.begin(Role::Picture);
    paper.describe("Live signal curve exported from taut Studio");
    let mut curve = Path::new();
    for (i, &v) in app.history_a.iter().enumerate() {
        let (x, y) = (64.0 + i as f32 * 22.0, 280.0 - v * 1.4);
        if i == 0 {
            curve.move_to(x, y);
        } else {
            curve.line_to(x, y);
        }
    }
    paper.outline(&curve, Pen::new(2.5), pal.primary);
    paper.end();
    paper.link(rect(64.0, 310.0, 200.0, 20.0), "https://github.com/Dvow/taut");
    paper.text("Generated with zero third-party crates by taut::Paper", 64.0, 316.0, Font::new(11.0), Color::rgb(0x2563eb));
    paper
}

fn export_pdf_report(ui: &mut Ui, app: &Showcase) {
    let path = std::env::temp_dir().join("taut_showcase_report.pdf");
    match std::fs::write(&path, build_pdf_paper(app).to_pdf()) {
        Ok(()) => ui.notice(&format!("Saved PDF -> {}", path.display())),
        Err(e) => ui.notice(&format!("PDF write failed: {e}")),
    }
}

fn workspace_tree_children(under: Option<usize>) -> Vec<TreeItem> {
    match under {
        None => vec![TreeItem::with_children(1, "src"), TreeItem::with_children(2, "examples"), TreeItem::new(3, "include/taut.h"), TreeItem::new(4, "Cargo.toml")],
        Some(1) => vec![TreeItem::new(10, "canvas.rs"), TreeItem::new(11, "scene_raster.rs"), TreeItem::new(12, "creative.rs"), TreeItem::new(13, "rich_editor.rs"), TreeItem::new(14, "gamepad.rs")],
        Some(2) => vec![TreeItem::new(20, "showcase.rs"), TreeItem::new(21, "overlay.rs"), TreeItem::new(22, "bench.rs")],
        _ => Vec::new(),
    }
}

fn room_workspace(ui: &mut Ui, app: &mut Showcase, pal: Palette, blur: f32, slide_y: f32, vis: f32) {
    let t = ui.theme;
    glass_card(ui, pal, blur, Length::Px((app.viewport_w - 48.0).clamp(680.0, 1180.0)), Length::Px((app.viewport_h - 135.0).clamp(360.0, 560.0)))
        .place((Align::Center, Align::End))
        .offset(0.0, -18.0 + slide_y)
        .opacity(vis.clamp(0.0, 1.0))
        .with(|ui| {
            ui.row().gap(8.0).align(Align::Start, Align::Center).with(|ui| {
                ui.text("DOCK, TREE, PAN-ZOOM, DRAG & WINDOWS", t.small_font.bold(), pal.primary);
                ui.spacer();
                if ui.button(if app.tools_panel.open { "Hide Floating Panel" } else { "Floating Panel" }).clicked {
                    app.tools_panel.open = !app.tools_panel.open;
                }
                if ui.button(if app.second_win.open { "Close 2nd Window" } else { "2nd OS Window" }).clicked {
                    app.second_win.open = !app.second_win.open;
                }
                if ui.button("File Dialog").clicked {
                    app.file_dialog.pick(".");
                }
                if !app.dock.closed.is_empty() && ui.button("Reopen Closed Tabs").clicked {
                    let closed: Vec<String> = app.dock.closed.clone();
                    for name in closed {
                        app.dock.set_open(&name, true);
                    }
                }
                if ui.button("Ctrl+K Palette").clicked {
                    app.cmd_open = true;
                }
            });
            ui.text(
                "Drag dock tabs to split or float · XInput gamepad D-pad/Stick/A/B/LB/RB active automatically · Drop external files onto the 3D viewport",
                t.small_font,
                Color::rgba(255, 255, 255, 145),
            );

            ui.dock(&mut app.dock);
            if ui.docked(&mut app.dock, "Explorer") {
                ui.row().grow().gap(6.0).with(|ui| {
                    ui.column().w(Length::Px(app.split_w.clamp(110.0, 260.0))).h(Length::Grow(1.0)).with(|ui| {
                        for row in ui.tree_view(&mut app.tree, 22.0, workspace_tree_children) {
                            if ui.tree_row(&mut app.tree, row).double_clicked {
                                let item = app.tree.item(row);
                                ui.notice(&format!("Opened tree item #{item}"));
                            }
                            ui.close();
                        }
                        ui.close();
                    });
                    ui.splitter(&mut app.split_w, 110.0, 260.0);
                    ui.column().grow().pad(8.0).gap(6.0).radius(8.0).fill(pal.bg.with_alpha(0.45)).with(|ui| {
                        ui.text("Tree + Splitter", t.small_font.bold(), pal.secondary);
                        ui.paragraph("Lazy TreeView only builds visible rows. Drag the splitter bar to resize this pane.");
                    });
                });
                ui.close();
            }
            if ui.docked(&mut app.dock, "Pan & Zoom") {
                ui.pan_zoom(&mut app.pan_zoom, "Architecture Blueprint", 0.25..=4.0);
                let blocks = [
                    (rect(24.0, 24.0, 170.0, 74.0), "Ui::describe", "Immediate API, 0 crates", pal.primary),
                    (rect(230.0, 24.0, 170.0, 74.0), "Layout & Diff", "Only dirty rects redraw", pal.secondary),
                    (rect(128.0, 134.0, 178.0, 74.0), "CPU / GPU / 3D", "Multi-core & GPU draw", pal.tertiary),
                ];
                for (r, title, sub, accent) in blocks {
                    if ui.in_view(r) {
                        ui.column().place(Align::Start).offset(r.x, r.y).size(r.w, r.h).pad(10.0).gap(4.0).radius(10.0).fill(pal.panel.with_alpha(0.92)).border(accent.with_alpha(0.8), 1.5).with(
                            |ui| {
                                ui.text(title, t.small_font.bold(), Color::WHITE);
                                ui.text(sub, t.small_font, accent);
                            },
                        );
                    }
                }
                ui.close();
                ui.close();
            }
            if ui.docked_closable(&mut app.dock, "Drag & Drop") {
                const ITEMS: [&str; 4] = ["Bloom Shader", "Mica Glass", "Blinn-Phong Specular", "Spring Damper"];
                ui.row().grow().gap(12.0).pad(8.0).with(|ui| {
                    ui.column().w(Length::Px(190.0)).gap(6.0).with(|ui| {
                        ui.text("DRAG ITEMS ->", t.small_font.bold(), pal.primary);
                        for (idx, name) in ITEMS.iter().enumerate() {
                            let item = ui.selectable(false, name);
                            if ui.drag_source(&item, idx as u64 + 1) {
                                ui.text(name, t.small_font.bold(), pal.highlight);
                                ui.close();
                            }
                        }
                    });
                    let dragging = ui.drag_payload().is_some();
                    let drop_zone = ui
                        .column()
                        .grow()
                        .pad(12.0)
                        .gap(6.0)
                        .radius(10.0)
                        .fill(if dragging { pal.primary.with_alpha(0.16) } else { pal.bg.with_alpha(0.45) })
                        .border(if dragging { pal.primary } else { Color::rgba(255, 255, 255, 32) }, 1.5)
                        .open();
                    ui.row().align(Align::Spread, Align::Center).with(|ui| {
                        ui.text("DROP PIPELINE ZONE", t.small_font.bold(), pal.secondary);
                        if !app.drag_bucket.is_empty() && ui.button("Clear").clicked {
                            app.drag_bucket.clear();
                        }
                    });
                    if app.drag_bucket.is_empty() {
                        ui.note("Drag any shader from the left and release it here.");
                    }
                    for entry in &app.drag_bucket {
                        ui.label(entry);
                    }
                    ui.close();
                    if let Some(id) = ui.dropped(&drop_zone)
                        && let Some(&name) = ITEMS.get(id.saturating_sub(1) as usize)
                    {
                        app.drag_bucket.push(name);
                        ui.notice(&format!("Added {name} to pipeline"));
                    }
                });
                ui.close();
            }
            ui.close();
        });
}

fn draw_global_overlays(ui: &mut Ui, app: &mut Showcase, pal: Palette) {
    let t = ui.theme;
    // Floating draggable & resizable Panel
    if ui.panel(&mut app.tools_panel, "Quick Tools") {
        ui.text("Floating Panel Layer", t.small_font.bold(), pal.primary);
        slider_row(ui, "Speed", &mut app.cfg.speed, 0.0..=3.0, 1, "x", pal.primary);
        slider_row(ui, "Blur", &mut app.cfg.blur, 0.0..=32.0, 0, "px", pal.secondary);
        ui.checkbox(&mut app.specular_on, "Specular highlights");
        if ui.primary_button("Burst!").clicked {
            app.spawn_burst(app.viewport_w * 0.5, app.viewport_h * 0.48, 48, true);
        }
        ui.close();
    }

    // Native Second OS Window sharing live app state!
    if ui.window(&mut app.second_win, "taut Telemetry Pop-out") {
        ui.column().grow().pad(14.0).gap(10.0).with(|ui| {
            ui.text("SECOND NATIVE OS WINDOW", t.small_font.bold(), pal.primary);
            ui.text(&format!("{:.0} fps · {:.1} ms frame", app.fps_smooth, app.frame_ms_smooth), t.font.mono(), Color::WHITE);
            ui.plot_lines(&app.history_a, 320.0, 72.0);
            ui.row().gap(10.0).align(Align::Start, Align::Center).with(|ui| {
                ui.label("Accent:");
                if ui.color_picker(&mut app.w_tint).changed {
                    app.custom_accent = Some(app.w_tint);
                    app.applied_palette = usize::MAX;
                }
            });
            if ui.primary_button("Trigger Main Burst").clicked {
                app.spawn_burst(app.viewport_w * 0.5, app.viewport_h * 0.48, 56, true);
            }
        });
        ui.close();
    }

    // Modal Dialog
    if app.about_open {
        let outside = ui.dialog();
        ui.text("taut Studio — Zero-Dependency Rust GUI", t.font.bold(), pal.primary);
        ui.paragraph("Single-crate Rust GUI with 3D textured/specular meshes, frosted glass, springs, 10k editable tables, charts, node graphs, WYSIWYG rich text, creative controls, docking, DevTools, gamepad navigation, PDF export, and printing.");
        ui.row().gap(8.0).with(|ui| {
            if ui.primary_button("Close").clicked || outside.clicked {
                app.about_open = false;
            }
        });
        ui.close();
    }

    // File Dialog
    if let Some(path) = ui.file_dialog(&mut app.file_dialog) {
        ui.notice(&format!("Picked file: {}", path.display()));
    }

    // Print Job status
    if let Some(outcome) = app.print_job.as_ref().and_then(PrintJob::outcome) {
        app.print_job = None;
        let msg = match outcome {
            PrintOutcome::Sent => "Report sent to printer",
            PrintOutcome::Closed => "Print dialog cancelled",
            _ => "Printing unavailable on this system",
        };
        ui.notice(msg);
    }

    // Command Palette (Ctrl+K)
    const COMMANDS: [&str; 17] = [
        "Room: 3D & Springs",
        "Room: Charts & 10k Table",
        "Room: Node Graph",
        "Room: Code & Inspect",
        "Room: Widgets & PDF",
        "Room: Vector & SVG",
        "Room: Studio Lab",
        "Room: Workspace (Dock/Tree/PanZoom)",
        "Room: Void Runner 3D Game",
        "Room: Aether Realm 3D Open World (Game2)",
        "Action: Switch to UV-Textured Holo Cube",
        "Action: Launch Particle Burst\tB",
        "Action: Toggle Zen Mode\tZ",
        "Action: Toggle Floating Tools Panel",
        "Action: Toggle Second OS Window",
        "Action: Toggle DevTools Overlay\tF12",
        "Action: Export PDF Report",
    ];
    if let Some(cmd) = ui.command_palette(&mut app.cmd_open, &COMMANDS) {
        match cmd {
            0..=9 => app.tab = cmd,
            10 => {
                app.tab = 0;
                app.sculpture = 3;
            }
            11 => app.spawn_burst(app.viewport_w * 0.5, app.viewport_h * 0.48, 56, true),
            12 => app.zen = !app.zen,
            13 => app.tools_panel.open = !app.tools_panel.open,
            14 => app.second_win.open = !app.second_win.open,
            15 => app.devtools = !app.devtools,
            _ => export_pdf_report(ui, app),
        }
    }
}

fn room_studio_lab(ui: &mut Ui, app: &mut Showcase, pal: Palette, blur: f32, slide_y: f32, vis: f32) {
    let t = ui.theme;
    ui.row()
        .place((Align::Center, Align::End))
        .offset(0.0, -18.0 + slide_y)
        .w(Length::Px((app.viewport_w - 48.0).clamp(680.0, 1180.0)))
        .h(Length::Px((app.viewport_h - 135.0).clamp(380.0, 580.0)))
        .gap(14.0)
        .opacity(vis.clamp(0.0, 1.0))
        .with(|ui| {
            // Left column: Creative controls + Timeline + WYSIWYG Rich Editor
            glass_card(ui, pal, blur, Length::Grow(1.0), Length::Grow(1.0)).scroll().with(|ui| {
                ui.row().align(Align::Spread, Align::Center).with(|ui| {
                    ui.text("CREATIVE CONTROLS & WYSIWYG", t.small_font.bold(), pal.primary);
                    ui.text("Press F12 for live DevTools", t.small_font, Color::rgba(255, 255, 255, 130));
                });
                let curve_w = (ui.available_size().w - 196.0).clamp(150.0, 280.0);
                ui.row().gap(12.0).align(Align::Start, Align::Center).with(|ui| {
                    ui.column().gap(4.0).align(Align::Center, Align::Center).with(|ui| {
                        ui.knob(&mut app.lab_knob, -1.0..=1.0, 0.35);
                        ui.text(&format!("Tilt {:.0}°", app.lab_knob * 24.0), t.small_font, Color::rgba(255, 255, 255, 175));
                    });
                    ui.xy_pad(&mut app.lab_xy, 92.0);
                    ui.curve_editor(&mut app.lab_curve, curve_w, 92.0);
                });
                ui.timeline(&mut app.lab_playhead, 4.0, &mut app.lab_tracks, 108.0);
                ui.rich_toolbar(&mut app.lab_doc);
                ui.rich_editor(&mut app.lab_doc, 130.0);
            });

            // Right column: Per-corner radii / border_sides / shadow_with / 2D transform + Reorder + 50k Tile Grid
            glass_card(ui, pal, blur, Length::Grow(1.0), Length::Grow(1.0)).with(|ui| {
                ui.row().align(Align::Spread, Align::Center).with(|ui| {
                    ui.text("STYLING, REORDER & 50K TILE GRID", t.small_font.bold(), pal.secondary);
                    if ui.button(if app.lab_inset_shadow { "Shadow: Inset" } else { "Shadow: Glow" }).clicked {
                        app.lab_inset_shadow = !app.lab_inset_shadow;
                    }
                });
                let sh = if app.lab_inset_shadow { Shadow::inset(12.0, pal.primary.with_alpha(0.65)) } else { Shadow::glow(14.0, pal.primary.with_alpha(0.50)) };
                ui.row().w(Length::Grow(1.0)).h(Length::Px(74.0)).align(Align::Center, Align::Center).with(|ui| {
                    ui.row()
                        .size(220.0, 48.0)
                        .pad(10.0)
                        .align(Align::Center, Align::Center)
                        .radii((18.0, 4.0, 18.0, 4.0))
                        .fill(pal.panel.with_alpha(0.88))
                        .border_sides(pal.primary, (4.0, 1.0, 1.0, 1.0))
                        .shadow_with(sh)
                        .scale(0.92 + app.lab_xy[1] * 0.16)
                        .rotate(app.lab_knob * 18.0)
                        .with(|ui| {
                            ui.text("radii · border_sides · transform", t.small_font.bold(), Color::WHITE);
                        });
                });

                ui.reorder_list(&mut app.lab_order, 30.0, 5.0, |ui, idx, name, lifted| {
                    let bg = if lifted { pal.primary.with_alpha(0.32) } else { pal.bg.with_alpha(0.55) };
                    ui.row().grow().pad((10.0, 4.0)).gap(8.0).align(Align::Start, Align::Center).radius(7.0).fill(bg).border(Color::rgba(255, 255, 255, 26), 1.0).with(|ui| {
                        ui.text(&format!("≡  {}.", idx + 1), t.small_font, pal.primary);
                        ui.text(name, t.small_font.bold(), Color::WHITE);
                    });
                });

                ui.text("50,000 Virtualized Responsive Tiles (scroll!)", t.small_font.bold(), pal.tertiary);
                ui.column().grow().scroll().radius(8.0).fill(pal.bg.with_alpha(0.45)).pad(6.0).with(|ui| {
                    ui.tile_grid(50_000, 96.0, 46.0, 6.0, |ui, idx, w| {
                        let accent = [pal.primary, pal.secondary, pal.tertiary][idx % 3];
                        ui.row().size(w, 46.0).pad((8.0, 6.0)).align(Align::Start, Align::Center).radius(7.0).fill(pal.panel.with_alpha(0.72)).border_sides(accent, (3.0, 0.0, 0.0, 0.0)).with(|ui| {
                            ui.text(&format!("#{idx:05}"), t.small_font.bold(), Color::WHITE);
                        });
                    });
                });
            });
        });
}

struct GameFrame {
    camera: Camera,
    instances: Vec<MeshInstance>,
    bursts: Vec<([f32; 3], bool)>,
}

fn describe_game_view(app: &mut Showcase, ui: &mut Ui, pal: Palette, dt: f32) {
    let m = app.meshes.as_ref().unwrap();
    let (emblem, holo_tex, total_tris) = (m.emblem, m.holo_tex, m.total_tris);

    let frame = step_and_build_game(app, ui, pal, dt);
    let view_r = rect(0.0, 0.0, app.viewport_w, app.viewport_h);
    for (pos3, big) in frame.bursts {
        if let Some(p) = frame.camera.project(pos3, view_r) {
            app.spawn_burst(p.x, p.y, if big { 34 } else { 18 }, big);
        }
    }

    ui.el().flow(Flow::Stack).grow().clip().open();
    let scene_box = ui.el().grow().fill(pal.bg).sense().scene(&frame.camera, &frame.instances).show();
    if scene_box.rect.w > 1.0 && scene_box.rect.h > 1.0 {
        (app.viewport_w, app.viewport_h) = (scene_box.rect.w, scene_box.rect.h);
    }
    if scene_box.hovered {
        ui.follow_pointer();
    }
    if !app.game.game_over {
        if scene_box.pressed && app.game.fire_cd <= 0.0 {
            fire_twin_bolts(&mut app.game);
        }
        if scene_box.right_clicked && app.game.dash_cd <= 0.0 {
            trigger_dash(&mut app.game);
        }
    }
    ui.scope("fx", |ui| draw_particles_and_trail(ui, app, pal));
    ui.scope("hud", |ui| draw_studio_hud(ui, app, pal, emblem, holo_tex, total_tris));
    ui.close();
    draw_global_overlays(ui, app, pal);
    ui.devtools_toggle(&mut app.devtools);
}

fn fire_twin_bolts(g: &mut VoidRunner) {
    g.fire_cd = 0.14;
    g.bolts.push([g.ship_x - 0.95, 1.05, -1.7]);
    g.bolts.push([g.ship_x + 0.95, 1.05, -1.7]);
}

fn trigger_dash(g: &mut VoidRunner) {
    g.dash_timer = 0.42;
    g.dash_cd = 1.65;
    g.invuln = g.invuln.max(0.45);
}

fn step_and_build_game(app: &mut Showcase, ui: &mut Ui, pal: Palette, dt: f32) -> GameFrame {
    let mut bursts: Vec<([f32; 3], bool)> = Vec::new();
    let g = &mut app.game;

    if g.game_over {
        if !app.cmd_open && !app.about_open && (ui.key(Key::Char('r'), Mods::NONE) || ui.key(Key::Char('R'), Mods::NONE) || ui.key(Key::Enter, Mods::NONE)) {
            g.reset();
        }
        g.shake = (g.shake - dt * 3.0).max(0.0);
    } else {
        g.dash_timer = (g.dash_timer - dt).max(0.0);
        g.dash_cd = (g.dash_cd - dt).max(0.0);
        g.fire_cd = (g.fire_cd - dt).max(0.0);
        g.invuln = (g.invuln - dt).max(0.0);
        g.shake = (g.shake - dt * 3.2).max(0.0);

        // Smooth keyboard OR pointer steering (keyboard immediately takes priority when held).
        let mut steer_key = 0.0f32;
        if ui.key_held(Key::Left) || ui.key_held(Key::Char('a')) || ui.key_held(Key::Char('A')) {
            steer_key -= 1.0;
        }
        if ui.key_held(Key::Right) || ui.key_held(Key::Char('d')) || ui.key_held(Key::Char('D')) {
            steer_key += 1.0;
        }
        if steer_key != 0.0 {
            let target_vx = steer_key * 15.5;
            g.ship_vx += (target_vx - g.ship_vx) * (dt * 12.0).min(1.0);
        } else if let Some(ptr) = ui.pointer() {
            if (ptr.x - g.last_ptr_x).abs() > 0.5 && ptr.y > 68.0 {
                g.last_ptr_x = ptr.x;
                let target_x = ((ptr.x / app.viewport_w.max(1.0)) - 0.5) * 16.4;
                let desired_vx = ((target_x - g.ship_x) * 10.0).clamp(-19.0, 19.0);
                g.ship_vx += (desired_vx - g.ship_vx) * (dt * 14.0).min(1.0);
            } else {
                g.ship_vx *= (1.0 - dt * 10.0).max(0.0);
            }
        } else {
            g.ship_vx *= (1.0 - dt * 10.0).max(0.0);
        }
        g.ship_x = (g.ship_x + g.ship_vx * dt).clamp(-7.6, 7.6);
        let target_roll = (-g.ship_vx * 0.045).clamp(-0.62, 0.62);
        g.ship_roll += (target_roll - g.ship_roll) * (dt * 10.0).min(1.0);

        // Fire & barrel-roll dash keys.
        let firing = ui.key_held(Key::Space) || ui.key_held(Key::Up) || ui.key_held(Key::Char('w')) || ui.key_held(Key::Char('W'));
        if firing && g.fire_cd <= 0.0 {
            fire_twin_bolts(g);
        }
        if (ui.mods().shift || ui.key(Key::Char('e'), Mods::NONE) || ui.key(Key::Char('E'), Mods::NONE)) && g.dash_cd <= 0.0 {
            trigger_dash(g);
        }

        // Advance world speed & distance.
        let boost = if g.dash_timer > 0.0 { 1.38 } else { 1.0 };
        g.speed = (38.0 + g.distance * 0.015).min(78.0);
        let dz = g.speed * boost * dt;
        g.distance += dz;
        g.score = g.score.saturating_add((dz * 0.35) as u32);
        g.best = g.best.max(g.score);

        // Advance laser bolts & check hits against hazards.
        for b in &mut g.bolts {
            b[2] -= 130.0 * dt;
        }
        for b in &mut g.bolts {
            for ent in &mut g.entities {
                if !ent.alive || ent.kind == GameKind::Ring {
                    continue;
                }
                if (b[0] - ent.x).abs() < 1.65 && (b[2] - ent.z).abs() < 2.6 {
                    ent.alive = false;
                    b[2] = -999.0;
                    g.destroyed += 1;
                    let pts = if ent.kind == GameKind::Cube { 50 } else { 75 };
                    g.score = g.score.saturating_add(pts * g.combo);
                    g.best = g.best.max(g.score);
                    g.shake = (g.shake + 0.22).min(0.9);
                    bursts.push(([ent.x, 1.25, ent.z], false));
                    break;
                }
            }
        }
        g.bolts.retain(|b| b[2] > -135.0);

        // Advance entities & check ship collisions / ring collection.
        for ent in &mut g.entities {
            if !ent.alive {
                continue;
            }
            ent.z += dz;
            ent.spin += dt * 2.1;
            if ent.z > -1.8 && ent.z < 1.9 {
                let dx = (ent.x - g.ship_x).abs();
                match ent.kind {
                    GameKind::Ring if dx < 2.25 => {
                        ent.alive = false;
                        g.score = g.score.saturating_add(100 * g.combo);
                        g.combo = (g.combo + 1).min(8);
                        g.best = g.best.max(g.score);
                        bursts.push(([ent.x, 1.35, ent.z], true));
                    }
                    GameKind::Cube | GameKind::Spire if dx < 1.65 && g.invuln <= 0.0 => {
                        ent.alive = false;
                        g.shields = g.shields.saturating_sub(1);
                        g.combo = 1;
                        g.invuln = 1.25;
                        g.shake = 1.0;
                        bursts.push(([g.ship_x, 1.2, 0.0], true));
                        if g.shields == 0 {
                            g.game_over = true;
                        }
                    }
                    _ => {}
                }
            }
        }
        g.entities.retain(|e| e.alive && e.z < 14.0);

        // Spawn fresh waves downrange.
        g.spawn_cd -= dt;
        if g.spawn_cd <= 0.0 && g.entities.len() < 26 {
            let interval = (0.52 - (g.speed - 38.0) * 0.0055).clamp(0.22, 0.52);
            g.spawn_cd = interval;
            let roll = g.next_rand();
            let lane_x = (g.next_rand() * 2.0 - 1.0) * 6.8;
            let kind = if roll < 0.36 {
                GameKind::Ring
            } else if roll < 0.72 {
                GameKind::Cube
            } else {
                GameKind::Spire
            };
            let spin = g.next_rand() * TAU;
            g.entities.push(GameEntity { kind, x: lane_x, z: -128.0, spin, alive: true });
        }
    }

    // Build 3D scene instances for Void Runner.
    let g = &app.game;
    let m = app.meshes.as_ref().unwrap();
    let shake_x = (g.distance * 1.9).sin() * g.shake * 0.55;
    let shake_y = (g.distance * 2.7).cos() * g.shake * 0.35;
    let eye = [g.ship_x * 0.45 + shake_x, 3.65 + shake_y, 9.2];
    let target = [g.ship_x * 0.72, 1.05, -20.0];
    let camera = Camera::look_at(eye, target).fov(58.0).depth_range(0.4, 180.0).light_from([0.45, 0.92, 0.55]);

    let mut instances = Vec::with_capacity(64);
    let track_z = g.distance % 10.0;
    let track_mat = transform_3x4([0.0, 0.0, track_z], [0.0, 0.0, 0.0], 1.0);
    instances.push(m.track.filled(Color::WHITE).outlined(pal.primary.with_alpha(0.32)).transform(track_mat).unlit());

    // Roadside neon speed pylons rushing past on both sides.
    let pylon_off = g.distance % 14.0;
    for i in 0..9 {
        let pz = 8.0 + pylon_off - i as f32 * 14.0;
        for side in [-1.0f32, 1.0f32] {
            let mat = transform_3x4([side * 10.2, 1.1, pz], [0.0, g.distance * 0.04 + i as f32, 0.0], 1.15);
            instances.push(m.shard.filled(Color::WHITE).outlined(pal.primary.with_alpha(0.45)).transform(mat).one_sided());
        }
    }

    // Player Starfighter (flashes briefly when invulnerable after taking damage).
    let show_ship = g.invuln <= 0.0 || ((g.invuln * 18.0) as i32) % 2 == 0 || g.dash_timer > 0.0;
    if show_ship && !g.game_over {
        let hover_y = 1.12 + (g.distance * 0.12).sin() * 0.14;
        let barrel = if g.dash_timer > 0.0 { (1.0 - g.dash_timer / 0.42) * TAU } else { 0.0 };
        let ship_mat = transform_3x4([g.ship_x, hover_y, 0.0], [-0.06, 0.0, g.ship_roll + barrel], 0.95);
        instances.push(m.ship.filled(Color::WHITE).outlined(pal.highlight.with_alpha(0.55)).specular(0.95, 56.0).transform(ship_mat));
    }

    // Twin laser bolts.
    for &b in &g.bolts {
        let bm = transform_3x4(b, [0.0, 0.0, 0.0], 1.0);
        instances.push(m.bolt.filled(Color::WHITE).transform(bm).unlit());
    }

    // Golden energy rings & textured/specular obstacles.
    for ent in &g.entities {
        match ent.kind {
            GameKind::Ring => {
                let rm = transform_3x4([ent.x, 1.45, ent.z], [std::f32::consts::FRAC_PI_2, 0.0, ent.spin], 0.38);
                instances.push(m.ring.filled(Color::rgb(0xffd54f)).outlined(Color::WHITE.with_alpha(0.55)).transform(rm).unlit());
            }
            GameKind::Cube => {
                let cm = transform_3x4([ent.x, 1.35, ent.z], [ent.spin * 0.8, ent.spin, 0.3], 0.46);
                instances.push(m.cube.filled(Color::WHITE).textured(m.holo_tex).outlined(pal.secondary.with_alpha(0.65)).specular(0.88, 42.0).transform(cm).one_sided());
            }
            GameKind::Spire => {
                let sm = transform_3x4([ent.x, 1.2, ent.z], [0.0, ent.spin * 1.2, 0.0], 1.15);
                instances.push(m.crystal.filled(Color::rgb(0xff2e63)).outlined(pal.highlight.with_alpha(0.55)).specular(0.9, 48.0).transform(sm).one_sided());
            }
        }
    }

    GameFrame { camera, instances, bursts }
}

fn room_void_runner(ui: &mut Ui, app: &mut Showcase, pal: Palette, blur: f32, slide_y: f32, vis: f32) {
    let t = ui.theme;
    // Bottom-left compact Telemetry & Dash HUD
    glass_card(ui, pal, blur, Length::Fit, Length::Fit).place((Align::Start, Align::End)).offset(18.0, -18.0 + slide_y).opacity(vis.clamp(0.0, 1.0)).with(|ui| {
        ui.row().gap(12.0).align(Align::Start, Align::Center).with(|ui| {
            ui.text("VOID RUNNER 3D", t.small_font.bold(), pal.primary);
            stat_pill(ui, &format!("SCORE {:06}", app.game.score), Color::WHITE);
            stat_pill(ui, &format!("BEST {:06}", app.game.best), pal.highlight);
            stat_pill(ui, &format!("x{}", app.game.combo), pal.secondary);
            stat_pill(ui, &format!("{:.0} m/s", app.game.speed), pal.tertiary);
        });
        let dash_ready = (1.0 - (app.game.dash_cd / 1.65)).clamp(0.0, 1.0);
        ui.row().gap(8.0).align(Align::Start, Align::Center).with(|ui| {
            ui.text(if dash_ready >= 0.99 { "ROLL READY" } else { "ROLLING…" }, t.small_font.bold(), if dash_ready >= 0.99 { pal.primary } else { Color::rgba(255, 255, 255, 130) });
            ui.el().w(Length::Px(130.0)).h(Length::Px(6.0)).radius(3.0).fill(Color::rgba(255, 255, 255, 24)).with(|ui| {
                ui.el().w(Length::Px(130.0 * dash_ready)).h(Length::Px(6.0)).radius(3.0).fill(pal.primary).show();
            });
            ui.text(&format!("{} blasted", app.game.destroyed), t.small_font.mono(), Color::rgba(255, 255, 255, 165));
        });
    });

    // Bottom-right Shields & Controls HUD
    glass_card(ui, pal, blur, Length::Fit, Length::Fit).place((Align::End, Align::End)).offset(-18.0, -18.0 + slide_y).opacity(vis.clamp(0.0, 1.0)).with(|ui| {
        ui.row().gap(8.0).align(Align::Start, Align::Center).with(|ui| {
            ui.text("SHIELDS", t.small_font.bold(), Color::rgba(255, 255, 255, 175));
            for i in 0..3u8 {
                let on = i < app.game.shields;
                ui.el()
                    .size(16.0, 10.0)
                    .radius(4.0)
                    .fill(if on { pal.primary } else { Color::rgba(255, 255, 255, 18) })
                    .border(if on { pal.highlight } else { Color::rgba(255, 255, 255, 34) }, 1.0)
                    .show();
            }
            if ui.button("Restart").clicked {
                app.game.reset();
            }
        });
        ui.text("Mouse / A D: Steer  ·  Click / Space: Lasers  ·  Right-Click / Shift: Barrel Roll", t.small_font, Color::rgba(255, 255, 255, 145));
    });

    // Centered Game Over overlay card
    if app.game.game_over {
        glass_card(ui, pal, blur, Length::Px(330.0), Length::Fit).place(Align::Center).align(Align::Center, Align::Center).with(|ui| {
            ui.text("HULL BREACHED", t.font.bold(), pal.secondary);
            ui.text(&format!("Score: {}   ·   Best: {}", app.game.score, app.game.best), t.font.mono(), Color::WHITE);
            ui.text(&format!("Distance: {:.0} m   ·   Targets Blasted: {}", app.game.distance, app.game.destroyed), t.small_font, Color::rgba(255, 255, 255, 175));
            if ui.primary_button("Play Again [R]").clicked {
                app.game.reset();
            }
        });
    }
}

struct CharPose {
    x: f32,
    y: f32,
    z: f32,
    ground_y: f32,
    yaw: f32,
    walk_phase: f32,
    speed_norm: f32,
    airborne: bool,
    roll_t: f32,
    scale: f32,
    slash_t: f32,
    combo_step: u8,
    body: Color,
    accent: Color,
    head: Color,
    has_sword: bool,
    has_cape: bool,
    has_crown: bool,
    has_staff: bool,
}

fn push_character(instances: &mut Vec<MeshInstance>, m: &Meshes, p: &CharPose) {
    let (sy, cy) = p.yaw.sin_cos();
    let s = p.scale;
    // Compact ground contact shadow disc (shrinks smoothly as character jumps higher)
    let alt = (p.y - p.ground_y).max(0.0);
    let sh_r = ((1.10 - alt * 0.12).clamp(0.38, 1.10)) * s;
    let sh_m = transform_3x4_s([p.x, p.ground_y + 0.06, p.z], [0.0, 0.0, 0.0], [sh_r, 1.0, sh_r]);
    instances.push(m.shadow_disc.filled(Color::rgba(8, 12, 24, 145)).transform(sh_m).unlit());

    // Cohesive body transform: dodge-roll tumbles the ENTIRE character around hip center (0, 1.0, 0).
    let roll_pitch = if p.roll_t > 0.0 { (1.0 - p.roll_t) * TAU } else { 0.0 };
    let (sr, cr) = roll_pitch.sin_cos();
    let to_world = |lx: f32, ly: f32, lz: f32| -> [f32; 3] {
        let (dy, dz) = (ly - 1.0, lz);
        let (ry, rz) = (1.0 + dy * cr - dz * sr, dy * sr + dz * cr);
        [p.x + (lx * cy + rz * sy) * s, p.y + ry * s, p.z + (-lx * sy + rz * cy) * s]
    };
    let stride = if p.airborne { 0.48 } else { p.walk_phase.sin() * 0.72 * p.speed_norm };
    let bob = if p.airborne { 0.04 } else { (p.walk_phase * 2.0).sin().abs() * 0.07 * p.speed_norm };
    let leg_col = p.body.lerp(Color::rgb(0x0f172a), 0.38);

    // Joint-pinned capsule legs (top pinned at hip `(side, 0.84, 0.0)`, foot swings forward on `+leg_ang`)
    for (side, leg_ang) in [(-0.19f32, stride), (0.19f32, -stride)] {
        let (sa, ca) = leg_ang.sin_cos();
        let leg_pos = to_world(side, 0.84 + bob * 0.25 - 0.42 * ca, 0.42 * sa);
        let leg_m = transform_3x4_s(leg_pos, [-leg_ang + roll_pitch, p.yaw, 0.0], [0.26 * s, 0.84 * s, 0.26 * s]);
        instances.push(m.capsule.filled(leg_col).specular(0.32, 18.0).transform(leg_m).one_sided());
    }

    // Unified sculpted armored chest + twin shoulder pauldrons + waist belt (1 draw call!)
    let lean = 0.10 * p.speed_norm + roll_pitch;
    let torso_m = transform_3x4_s(to_world(0.0, 1.16 + bob, 0.0), [lean, p.yaw, 0.0], [s, s, s]);
    instances.push(m.char_torso.filled(p.body).specular(0.75, 36.0).transform(torso_m).one_sided());

    // Smooth sculpted helmeted head + glowing visor + optional Boss/Champion crown
    let head_m = transform_3x4_s(to_world(0.0, 1.88 + bob, 0.02), [roll_pitch, p.yaw, 0.0], [s, s, s]);
    instances.push(m.char_head.filled(p.head).specular(0.55, 28.0).transform(head_m).one_sided());
    let visor_m = transform_3x4_s(to_world(0.0, 1.90 + bob, 0.26), [roll_pitch, p.yaw, 0.0], [0.36 * s, 0.12 * s, 0.12 * s]);
    instances.push(m.capsule.filled(p.accent).transform(visor_m).unlit().one_sided());
    if p.has_crown {
        let crown_m = transform_3x4_s(to_world(0.0, 2.34 + bob, 0.02), [roll_pitch, p.yaw, 0.0], [0.26 * s, 0.34 * s, 0.26 * s]);
        instances.push(m.gold_shard.filled(Color::WHITE).specular(0.95, 56.0).transform(crown_m).one_sided());
    }

    // Tapered cloth cape anchored at the back of the shoulders, flowing gracefully BACKWARD (`+flap` pitch!)
    if p.has_cape {
        let flap = 0.18 + p.speed_norm * 0.44 + (p.walk_phase * 1.6).sin() * 0.08;
        let cape_m = transform_3x4_s(to_world(0.0, 1.46 + bob, -0.22), [flap + roll_pitch, p.yaw, 0.0], [s, s, s]);
        instances.push(m.cape.filled(p.accent.lerp(p.body, 0.42)).transform(cape_m));
    }

    // Joint-pinned left arm + optional glowing NPC staff
    let l_ang = -stride * 0.80;
    let (lsa, lca) = l_ang.sin_cos();
    let la_m = transform_3x4_s(to_world(-0.48, 1.42 + bob - 0.36 * lca, 0.36 * lsa), [-l_ang + roll_pitch, p.yaw, 0.10], [0.22 * s, 0.72 * s, 0.22 * s]);
    instances.push(m.capsule.filled(p.body.lerp(p.head, 0.2)).specular(0.45, 22.0).transform(la_m).one_sided());
    if p.has_staff {
        let staff_m = transform_3x4_s(to_world(-0.56, 1.24 + bob, 0.26), [0.10 + roll_pitch, p.yaw, 0.0], [0.09 * s, 2.2 * s, 0.09 * s]);
        instances.push(m.capsule.filled(Color::rgb(0x8c5e3c)).transform(staff_m).one_sided());
        let orb_m = transform_3x4_s(to_world(-0.56, 2.40 + bob, 0.37), [roll_pitch, p.yaw, 0.0], [0.34 * s, 0.34 * s, 0.34 * s]);
        instances.push(m.sphere.filled(p.accent).transform(orb_m).unlit().one_sided());
    }

    // Joint-pinned right arm + Sculpted Fantasy Crystal Broadsword + Sweeping 3D Glowing Crescent Slash Arc
    let slash_active = p.slash_t > 0.0;
    let dir = if p.combo_step % 2 == 1 { -1.0f32 } else { 1.0f32 };
    let r_ang = if slash_active { 1.35 } else { stride * 0.80 };
    let (rsa, rca) = r_ang.sin_cos();
    let slash_yaw = if slash_active { p.yaw + (0.5 - p.slash_t) * 2.9 * dir } else { p.yaw };
    let ra_m = transform_3x4_s(to_world(0.48, 1.42 + bob - 0.36 * rca, 0.36 * rsa), [-r_ang + roll_pitch, slash_yaw, -0.10], [0.22 * s, 0.72 * s, 0.22 * s]);
    instances.push(m.capsule.filled(p.body.lerp(p.head, 0.2)).specular(0.45, 22.0).transform(ra_m).one_sided());

    if p.has_sword {
        let (sw_pos, sw_rot) = if slash_active {
            let a = (0.5 - p.slash_t) * 2.7 * dir;
            let heavy = p.combo_step == 2;
            let rx = if heavy { 0.35 + (1.0 - p.slash_t) * 2.1 } else { std::f32::consts::FRAC_PI_2 };
            (to_world(a.sin() * 0.85 + 0.25 * dir, 1.24 + bob, 0.45 + a.cos() * 0.55), [rx + roll_pitch, p.yaw + a, 0.0])
        } else {
            // Anchored cleanly at right hand position
            (to_world(0.52, 1.42 + bob - 0.68 * rca, 0.68 * rsa + 0.06), [0.85 - r_ang * 0.55 + roll_pitch, p.yaw, -0.12])
        };
        let blade_s = if p.combo_step == 2 && slash_active { 1.28 * s } else { 1.0 * s };
        let sword_m = transform_3x4_s(sw_pos, sw_rot, [blade_s, blade_s, blade_s]);
        instances.push(m.sword.filled(Color::WHITE).specular(0.95, 64.0).transform(sword_m));
        if slash_active {
            let arc_s = if p.combo_step == 2 { 1.45 * s } else { 1.12 * s };
            let tilt = if p.combo_step == 2 { 0.32 } else { 0.12 * dir };
            let arc_m = transform_3x4_s(to_world(0.0, 1.26 + bob, 0.25), [tilt, p.yaw + (0.5 - p.slash_t) * 0.85 * dir, 0.0], [arc_s, arc_s, arc_s]);
            instances.push(m.slash_arc.filled(Color::WHITE).transform(arc_m).unlit());
        }
    }
}

fn game_key(ui: &mut Ui, key: Key) -> bool {
    if ui.key(key, Mods::NONE) || ui.key(key, Mods::SHIFT) {
        return true;
    }
    if let Key::Char(c) = key {
        let up = Key::Char(c.to_ascii_uppercase());
        if up != key && (ui.key(up, Mods::NONE) || ui.key(up, Mods::SHIFT)) {
            return true;
        }
    }
    false
}

fn trigger_hero_slash(w: &mut AetherWorld) {
    w.combo_step = if w.combo_window > 0.0 { (w.combo_step + 1) % 3 } else { 0 };
    w.slash_timer = if w.combo_step == 2 { 0.30 } else { 0.22 };
    w.slash_cd = if w.combo_step == 2 { 0.40 } else { 0.24 };
    w.slash_pending_hit = true;
    w.combo_window = 0.72;
    let (sx, cz) = w.yaw.sin_cos();
    let lunge = if w.combo_step == 2 { 6.5 } else { 3.5 };
    w.vx += sx * lunge;
    w.vz += cz * lunge;
}

fn fire_aether_wave(w: &mut AetherWorld) {
    if w.wave_cd > 0.0 || w.stamina < 0.22 {
        return;
    }
    w.wave_cd = 0.55;
    w.stamina = (w.stamina - 0.22).max(0.0);
    let (sx, cz) = w.yaw.sin_cos();
    w.waves.push(EnergyWave { x: w.px + sx * 1.1, y: w.py + 1.15, z: w.pz + cz * 1.1, vx: sx * 26.0, vz: cz * 26.0, yaw: w.yaw, life: 0.95 });
}

fn describe_world_view(app: &mut Showcase, ui: &mut Ui, pal: Palette, dt: f32) {
    let m = app.meshes.as_ref().unwrap();
    let (emblem, holo_tex, total_tris) = (m.emblem, m.holo_tex, m.total_tris);

    let frame = step_and_build_world(app, ui, pal, dt);
    let view_r = rect(0.0, 0.0, app.viewport_w, app.viewport_h);
    for (pos3, big) in frame.bursts {
        if let Some(p) = frame.camera.project(pos3, view_r) {
            app.spawn_burst(p.x, p.y, if big { 38 } else { 18 }, big);
        }
    }

    ui.el().flow(Flow::Stack).grow().clip().open();
    // Layer 0: 100% Opaque 3D Open World (golden-hour sunset sky dome baked inside for zero-blend blit!)
    let scene_box = ui.el().grow().fill(Color::rgb(0x0c1433)).sense().scene(&frame.camera, &frame.instances).show();
    if scene_box.rect.w > 1.0 && scene_box.rect.h > 1.0 {
        (app.viewport_w, app.viewport_h) = (scene_box.rect.w, scene_box.rect.h);
    }
    if let Some((delta, start)) = ui.drag_delta(&scene_box, [app.world.cam_yaw, app.world.cam_pitch, 0.0, 0.0]) {
        app.world.cam_yaw = start[0] - delta.x * 0.0075;
        app.world.cam_pitch = (start[1] + delta.y * 0.0055).clamp(0.10, 1.05);
        if delta.x.hypot(delta.y) > 5.0 {
            app.world.cam_dragged = true;
        }
    }
    if let Some([_, dy]) = ui.wheel_delta(&scene_box) {
        app.world.cam_dist = (app.world.cam_dist - dy * 0.024).clamp(6.5, 24.0);
    }
    if scene_box.clicked {
        if !app.world.cam_dragged && app.world.talk_npc.is_none() && app.world.slash_cd <= 0.0 {
            trigger_hero_slash(&mut app.world);
        }
        app.world.cam_dragged = false;
    } else if !scene_box.pressed {
        app.world.cam_dragged = false;
    }
    if scene_box.right_clicked && app.world.talk_npc.is_none() {
        fire_aether_wave(&mut app.world);
    }

    ui.scope("world_tags", |ui| draw_world_labels(ui, app, &frame.camera, scene_box.rect, pal));
    ui.scope("fx", |ui| draw_particles_and_trail(ui, app, pal));
    ui.scope("hud", |ui| draw_studio_hud(ui, app, pal, emblem, holo_tex, total_tris));
    ui.close();
    draw_global_overlays(ui, app, pal);
    ui.devtools_toggle(&mut app.devtools);
}

fn step_and_build_world(app: &mut Showcase, ui: &mut Ui, pal: Palette, raw_dt: f32) -> GameFrame {
    let mut bursts: Vec<([f32; 3], bool)> = Vec::new();
    let w = &mut app.world;
    let dt = if w.hitstop > 0.0 {
        w.hitstop = (w.hitstop - raw_dt).max(0.0);
        raw_dt * 0.12
    } else {
        raw_dt
    };
    w.time += dt;
    w.invuln = (w.invuln - dt).max(0.0);
    w.slash_cd = (w.slash_cd - dt).max(0.0);
    w.combo_window = (w.combo_window - dt).max(0.0);
    w.wave_cd = (w.wave_cd - dt).max(0.0);
    w.roll_cd = (w.roll_cd - dt).max(0.0);
    w.roll_timer = (w.roll_timer - dt).max(0.0);
    w.cam_shake = (w.cam_shake - raw_dt * 3.8).max(0.0);
    w.slash_timer = (w.slash_timer - dt).max(0.0);

    // Floating combat popups
    for pop in &mut w.popups {
        pop.age += raw_dt;
        pop.pos[1] += raw_dt * 1.45;
    }
    w.popups.retain(|p| p.age < p.life);

    if !app.cmd_open && !app.about_open {
        if ui.key_held(Key::Char('q')) || ui.key_held(Key::Char('Q')) {
            w.cam_yaw += dt * 1.9;
        }
        if ui.key_held(Key::Char('x')) || ui.key_held(Key::Char('X')) {
            w.cam_yaw -= dt * 1.9;
        }
        if game_key(ui, Key::Char('f')) && w.slash_cd <= 0.0 {
            trigger_hero_slash(w);
        }
        if game_key(ui, Key::Char('r')) {
            fire_aether_wave(w);
        }
        if game_key(ui, Key::Char('e')) {
            if w.talk_npc.is_some() {
                w.talk_npc = None;
            } else if let Some(idx) = w.near_npc {
                w.talk_npc = Some(idx);
            }
        }
        if game_key(ui, Key::Escape) && w.talk_npc.is_some() {
            w.talk_npc = None;
        }
    }

    // Movement (camera-relative WASD / Arrows + Shift Sprint + C Dodge-Roll + Coyote Time + Double Jump!)
    let (mut fwd, mut right) = (0.0f32, 0.0f32);
    if !app.cmd_open && !app.about_open {
        if ui.key_held(Key::Char('w')) || ui.key_held(Key::Char('W')) || ui.key_held(Key::Up) {
            fwd += 1.0;
        }
        if ui.key_held(Key::Char('s')) || ui.key_held(Key::Char('S')) || ui.key_held(Key::Down) {
            fwd -= 1.0;
        }
        if ui.key_held(Key::Char('d')) || ui.key_held(Key::Char('D')) || ui.key_held(Key::Right) {
            right += 1.0;
        }
        if ui.key_held(Key::Char('a')) || ui.key_held(Key::Char('A')) || ui.key_held(Key::Left) {
            right -= 1.0;
        }
    }
    let shift = ui.mods().shift;
    let move_len = fwd.hypot(right);
    if !app.cmd_open && !app.about_open && game_key(ui, Key::Char('c')) && w.roll_cd <= 0.0 && w.stamina >= 0.25 {
        w.roll_timer = 0.34;
        w.roll_cd = 0.65;
        w.invuln = w.invuln.max(0.38);
        w.stamina = (w.stamina - 0.25).max(0.0);
        if move_len > 0.01 {
            let (nf, nr) = (fwd / move_len, right / move_len);
            let (sy, cy) = w.cam_yaw.sin_cos();
            let (dx, dz) = (-sy * nf + cy * nr, -cy * nf - sy * nr);
            w.yaw = dx.atan2(dz);
        }
        let (sx, cz) = w.yaw.sin_cos();
        (w.vx, w.vz) = (sx * 16.5, cz * 16.5);
        bursts.push(([w.px, w.py + 0.4, w.pz], false));
    }
    let sprinting = shift && move_len > 0.01 && w.stamina > 0.04 && w.roll_timer <= 0.0;
    if sprinting {
        w.stamina = (w.stamina - dt * 0.22).max(0.0);
    } else if w.roll_timer <= 0.0 {
        w.stamina = (w.stamina + dt * 0.30).min(1.0);
    }

    if w.roll_timer <= 0.0 {
        if move_len > 0.01 {
            let (nf, nr) = (fwd / move_len, right / move_len);
            let (sy, cy) = w.cam_yaw.sin_cos();
            let (dx, dz) = (-sy * nf + cy * nr, -cy * nf - sy * nr);
            let max_spd = if sprinting { 12.8 } else { 8.2 };
            let accel = if w.grounded { 13.0 } else { 7.5 };
            w.vx += (dx * max_spd - w.vx) * (dt * accel).min(1.0);
            w.vz += (dz * max_spd - w.vz) * (dt * accel).min(1.0);
            let target_yaw = dx.atan2(dz);
            let diff = ((target_yaw - w.yaw + std::f32::consts::PI).rem_euclid(TAU) - std::f32::consts::PI).clamp(-dt * 15.0, dt * 15.0);
            w.yaw += diff;
            if w.talk_npc.is_some() {
                w.talk_npc = None;
            }
        } else if w.grounded {
            let damp = (1.0 - dt * 11.0).max(0.0);
            (w.vx, w.vz) = (w.vx * damp, w.vz * damp);
        } else {
            let damp = (1.0 - dt * 2.5).max(0.0);
            (w.vx, w.vz) = (w.vx * damp, w.vz * damp);
        }
    }

    if w.grounded {
        w.coyote = 0.14;
        w.jumps_left = 2;
    } else {
        w.coyote = (w.coyote - dt).max(0.0);
    }
    if !app.cmd_open && !app.about_open && game_key(ui, Key::Space) {
        if w.coyote > 0.0 {
            w.vy = 10.8;
            w.grounded = false;
            w.coyote = 0.0;
            w.jumps_left = 1;
            bursts.push(([w.px, w.py + 0.1, w.pz], false));
        } else if w.jumps_left > 0 {
            w.vy = 10.4;
            w.jumps_left -= 1;
            bursts.push(([w.px, w.py + 0.2, w.pz], true));
        }
    }

    w.vy -= 26.0 * dt;
    w.px = (w.px + w.vx * dt).clamp(-36.0, 36.0);
    w.pz = (w.pz + w.vz * dt).clamp(-36.0, 36.0);
    resolve_world_obstacles(&w.trees, &mut w.px, &mut w.pz, 0.55);
    w.py += w.vy * dt;

    let ground = w.ground_at(w.px, w.pz, w.py);
    if w.py <= ground {
        if !w.grounded && w.vy < -7.0 {
            bursts.push(([w.px, ground + 0.1, w.pz], false));
        }
        w.py = ground;
        w.vy = 0.0;
        w.grounded = true;
    } else {
        w.grounded = false;
    }

    // Bouncy Aether Jump Pads (pad #1 arcs cleanly toward the Floating Sky Island!)
    let mut launched_pad = None;
    for (idx, &[jx, jy, jz]) in w.jump_pads.iter().enumerate() {
        if (w.px - jx).hypot(w.pz - jz) < 1.65 && (w.py - jy).abs() < 1.05 && w.vy <= 4.0 {
            launched_pad = Some((idx, [jx, jy, jz]));
            break;
        }
    }
    if let Some((idx, pos)) = launched_pad {
        w.vy = 16.0;
        if idx == 1 {
            w.vx = -6.2;
            w.vz = -4.6;
        }
        w.grounded = false;
        w.jumps_left = 1;
        bursts.push((pos, true));
        w.spawn_popup([pos[0], pos[1] + 1.2, pos[2]], "AETHER LAUNCH!", Color::rgb(0x38bdf8));
    }

    let horiz_spd = w.vx.hypot(w.vz);
    if w.grounded && horiz_spd > 0.2 {
        w.walk_phase += dt * (2.8 + horiz_spd * 0.95);
    }

    // Central Shrine Healing Aura
    if w.px.hypot(w.pz) < 6.0 && w.hp < w.max_hp {
        w.heal_accum += dt;
        if w.heal_accum >= 1.1 {
            w.heal_accum = 0.0;
            w.hp = (w.hp + 1).min(w.max_hp);
            bursts.push(([w.px, w.py + 1.3, w.pz], false));
            w.spawn_popup([w.px, w.py + 2.2, w.pz], "HEAL +1", Color::rgb(0x4ade80));
        }
    } else {
        w.heal_accum = 0.0;
    }

    // Update NPCs
    let (mut nearest_npc, mut nearest_d) = (None, 4.6f32);
    for (idx, npc) in w.npcs.iter_mut().enumerate() {
        let d_player = (npc.x - w.px).hypot(npc.z - w.pz);
        if d_player < nearest_d {
            (nearest_d, nearest_npc) = (d_player, Some(idx));
        }
        if d_player < 5.2 {
            npc.yaw = (w.px - npc.x).atan2(w.pz - npc.z);
        } else if npc.patrol_r > 0.1 {
            let a = w.time * 0.55 + idx as f32 * 2.0;
            let (tx, tz) = (npc.home_x + a.cos() * npc.patrol_r, npc.home_z + a.sin() * npc.patrol_r);
            let (dx, dz) = (tx - npc.x, tz - npc.z);
            let step = dx.hypot(dz).max(1e-4);
            let md = (dt * 2.3).min(step);
            npc.x += dx / step * md;
            npc.z += dz / step * md;
            npc.yaw = dx.atan2(dz);
            npc.walk_phase += dt * 5.2;
        }
    }
    w.near_npc = nearest_npc;

    // Collect floating Aether Shards
    let mut gained_xp: Vec<(u32, [f32; 3], String, Color)> = Vec::new();
    for shard in &mut w.shards {
        if shard.collected {
            continue;
        }
        let sy = world_height(shard.x, shard.z) + shard.y_bonus;
        if (shard.x - w.px).hypot(shard.z - w.pz) < 2.2 && (sy - (w.py + 1.1)).abs() < 2.4 {
            shard.collected = true;
            bursts.push(([shard.x, sy, shard.z], true));
            gained_xp.push((250, [shard.x, sy + 0.5, shard.z], "SHARD +250 XP".into(), Color::rgb(0xfacc15)));
        }
    }

    // Advance Ranged Energy Waves
    for wave in &mut w.waves {
        wave.x += wave.vx * dt;
        wave.z += wave.vz * dt;
        wave.life -= dt;
    }

    // Update Sentinels & Aether Warden Boss (telegraphed lunges, reliable Left-Click & F combo hits, wave hits!)
    let slash_hit_window = std::mem::take(&mut w.slash_pending_hit);
    let combo_dmg = if w.combo_step == 2 { 2u8 } else { 1u8 };
    let (fsx, fcz) = w.yaw.sin_cos();
    let (mut hit_shake, mut do_hitstop, mut boss_just_died) = (0.0f32, false, false);
    for enemy in &mut w.enemies {
        enemy.hit_flash = (enemy.hit_flash - dt).max(0.0);
        enemy.lunge_cd = (enemy.lunge_cd - dt).max(0.0);
        if enemy.hp == 0 {
            if !enemy.is_boss {
                enemy.respawn -= dt;
                if enemy.respawn <= 0.0 {
                    (enemy.x, enemy.z, enemy.hp) = (enemy.home_x, enemy.home_z, enemy.max_hp);
                }
            }
            continue;
        }
        let d_player = (w.px - enemy.x).hypot(w.pz - enemy.z);
        let d_home = (enemy.x - enemy.home_x).hypot(enemy.z - enemy.home_z);
        let aggro_r = if enemy.is_boss { 15.0 } else { 11.5 };
        if enemy.telegraph > 0.0 {
            enemy.telegraph = (enemy.telegraph - dt).max(0.0);
            enemy.vx *= 0.85;
            enemy.vz *= 0.85;
            enemy.yaw = (w.px - enemy.x).atan2(w.pz - enemy.z);
            if enemy.telegraph <= 0.0 {
                let (lx, lz) = ((w.px - enemy.x) / d_player.max(0.2), (w.pz - enemy.z) / d_player.max(0.2));
                let lspd = if enemy.is_boss { 17.5 } else { 13.5 };
                (enemy.vx, enemy.vz) = (lx * lspd, lz * lspd);
                enemy.lunge_cd = if enemy.is_boss { 2.4 } else { 2.8 };
            }
        } else if d_player < 6.2 && enemy.lunge_cd <= 0.0 {
            enemy.telegraph = 0.52;
        } else {
            let (tx, tz, spd) = if d_player < aggro_r && d_home < 16.5 {
                (w.px, w.pz, if enemy.is_boss { 4.8 } else { 4.3 })
            } else {
                let a = w.time * 0.65 + enemy.home_x;
                (enemy.home_x + a.cos() * 4.2, enemy.home_z + a.sin() * 4.2, 2.3)
            };
            let (dx, dz) = (tx - enemy.x, tz - enemy.z);
            let dist = dx.hypot(dz).max(1e-4);
            enemy.vx += (dx / dist * spd - enemy.vx) * (dt * 6.0).min(1.0);
            enemy.vz += (dz / dist * spd - enemy.vz) * (dt * 6.0).min(1.0);
            enemy.yaw = enemy.vx.atan2(enemy.vz);
        }
        enemy.x = (enemy.x + enemy.vx * dt).clamp(-34.0, 34.0);
        enemy.z = (enemy.z + enemy.vz * dt).clamp(-34.0, 34.0);
        resolve_world_obstacles(&w.trees, &mut enemy.x, &mut enemy.z, if enemy.is_boss { 0.85 } else { 0.60 });
        enemy.walk_phase += dt * (2.2 + enemy.vx.hypot(enemy.vz) * 1.0);

        let ey = ground_on_platforms(&w.platforms, enemy.x, enemy.z, world_height(enemy.x, enemy.z) + 2.0) + 1.4;
        // Sword combo hit (works identically for Left-Click AND F!)
        if slash_hit_window && d_player < (if enemy.is_boss { 4.6 } else { 4.0 }) {
            let dot = ((enemy.x - w.px) * fsx + (enemy.z - w.pz) * fcz) / d_player.max(0.01);
            if dot > -0.25 {
                enemy.hp = enemy.hp.saturating_sub(combo_dmg);
                enemy.hit_flash = 0.24;
                enemy.telegraph = 0.0;
                let (kx, kz) = ((enemy.x - w.px) / d_player.max(0.2), (enemy.z - w.pz) / d_player.max(0.2));
                (enemy.vx, enemy.vz) = (kx * (if combo_dmg > 1 { 17.0 } else { 11.5 }), kz * (if combo_dmg > 1 { 17.0 } else { 11.5 }));
                hit_shake = hit_shake.max(if combo_dmg > 1 { 0.7 } else { 0.35 });
                do_hitstop |= combo_dmg > 1;
                let lbl = if combo_dmg > 1 { format!("-{combo_dmg} CRIT!") } else { format!("-{combo_dmg}") };
                let col = if combo_dmg > 1 { Color::rgb(0xfde047) } else { Color::WHITE };
                if enemy.hp == 0 {
                    let xp = if enemy.is_boss { 1000 } else { 180 };
                    boss_just_died |= enemy.is_boss;
                    enemy.respawn = 16.0;
                    bursts.push(([enemy.x, ey, enemy.z], true));
                    gained_xp.push((xp, [enemy.x, ey + 0.6, enemy.z], format!("+{xp} XP!"), Color::rgb(0xfacc15)));
                } else {
                    bursts.push(([enemy.x, ey, enemy.z], combo_dmg > 1));
                    gained_xp.push((0, [enemy.x, ey + 0.5, enemy.z], lbl, col));
                }
            }
        }
        // Ranged Energy Wave hit
        for wave in &mut w.waves {
            if wave.life > 0.0 && enemy.hp > 0 && (wave.x - enemy.x).hypot(wave.z - enemy.z) < (if enemy.is_boss { 2.3 } else { 1.8 }) {
                wave.life = 0.0;
                enemy.hp = enemy.hp.saturating_sub(2);
                enemy.hit_flash = 0.26;
                hit_shake = hit_shake.max(0.45);
                if enemy.hp == 0 {
                    let xp = if enemy.is_boss { 1000 } else { 180 };
                    boss_just_died |= enemy.is_boss;
                    enemy.respawn = 16.0;
                    bursts.push(([enemy.x, ey, enemy.z], true));
                    gained_xp.push((xp, [enemy.x, ey + 0.6, enemy.z], format!("+{xp} XP!"), Color::rgb(0xfacc15)));
                } else {
                    bursts.push(([enemy.x, ey, enemy.z], false));
                    gained_xp.push((0, [enemy.x, ey + 0.5, enemy.z], "-2 WAVE!".into(), Color::rgb(0x38bdf8)));
                }
            }
        }

        // Contact damage against hero
        let hit_r = if enemy.is_boss { 1.85 } else { 1.35 };
        if enemy.hp > 0 && d_player < hit_r && (w.py - (ey - 1.4)).abs() < 1.8 && w.invuln <= 0.0 {
            w.hp = w.hp.saturating_sub(1);
            w.invuln = 1.15;
            hit_shake = 0.9;
            let (kx, kz) = ((w.px - enemy.x) / d_player.max(0.2), (w.pz - enemy.z) / d_player.max(0.2));
            (w.vx, w.vy, w.vz) = (kx * 12.0, 5.8, kz * 12.0);
            bursts.push(([w.px, w.py + 1.2, w.pz], true));
            gained_xp.push((0, [w.px, w.py + 2.0, w.pz], "-1 HP".into(), Color::rgb(0xf43f5e)));
            if w.hp == 0 {
                (w.px, w.py, w.pz, w.vx, w.vy, w.vz, w.hp) = (0.0, 1.2, 5.8, 0.0, 0.0, 0.0, w.max_hp);
            }
        }
    }
    w.waves.retain(|v| v.life > 0.0);
    w.cam_shake = w.cam_shake.max(hit_shake);
    if do_hitstop {
        w.hitstop = 0.04;
    }
    if boss_just_died {
        w.boss_defeated = true;
    }
    for (xp, pos, text, col) in gained_xp {
        w.spawn_popup(pos, text, col);
        if xp > 0 {
            w.add_xp(xp, pos);
        }
    }

    // Smooth damped 3rd-person chase camera with terrain clearance clamp & hit-shake
    let (sy, cy) = w.cam_yaw.sin_cos();
    let (sp, cp) = w.cam_pitch.sin_cos();
    let mut desired_eye = [w.px + sy * cp * w.cam_dist, w.py + 2.1 + sp * w.cam_dist, w.pz + cy * cp * w.cam_dist];
    desired_eye[1] = desired_eye[1].max(world_height(desired_eye[0], desired_eye[2]) + 1.5);
    let cam_lerp = (raw_dt * 10.0).min(1.0);
    for i in 0..3 {
        w.cam_pos[i] += (desired_eye[i] - w.cam_pos[i]) * cam_lerp;
    }
    w.cam_pos[1] = w.cam_pos[1].max(world_height(w.cam_pos[0], w.cam_pos[2]) + 1.4);
    let shk_x = (w.time * 42.0).sin() * w.cam_shake * 0.45;
    let shk_y = (w.time * 35.0).cos() * w.cam_shake * 0.30;
    let eye = [w.cam_pos[0] + shk_x, w.cam_pos[1] + shk_y, w.cam_pos[2]];
    let target = [w.px, w.py + 1.45, w.pz];
    let camera = Camera::look_at(eye, target).fov(55.0).depth_range(0.4, 210.0).light_from([0.58, 0.78, -0.42]);

    // === BUILD HIGH-PERF BAKED + DYNAMIC 3D WORLD (~85 instances total!) ===
    let w = &app.world;
    let m = app.meshes.as_ref().unwrap();
    let mut instances = Vec::with_capacity(110);
    // 1. Unified multi-core static world: 360° sunset sky dome + 42×42 terrain + baked tree AO + 18 trees + shrine columns + pier!
    instances.push(m.world_static.filled(Color::WHITE).unlit().one_sided());
    // 2. Unified UV-textured stone masonry architecture: shrine dais + ruins + Sky Island + watchtower arch!
    instances.push(m.world_stone.filled(Color::WHITE).textured(m.stone_tex).specular(0.38, 22.0).one_sided());

    // Floating Sky Island glowing crystal anchor beneath it
    let sky_anchor = transform_3x4([12.5, 3.45, -13.5], [0.0, w.time * 1.1, 0.0], 1.15);
    instances.push(m.crystal.filled(Color::rgb(0x38bdf8)).specular(0.95, 52.0).transform(sky_anchor).one_sided());

    // Animated Central Shrine brazier flames + sleek glowing Aether Shrine Crystal Core
    for [sx, sz] in [[-3.8f32, -3.8], [3.8, -3.8], [-3.8, 3.8], [3.8, 3.8]] {
        let flame = transform_3x4_s([sx, 4.85 + (w.time * 5.0 + sx).sin() * 0.12, sz], [0.0, w.time * 2.0 + sx, 0.0], [0.46, 0.58, 0.46]);
        instances.push(m.sphere.filled(Color::rgb(0xfdba74)).transform(flame).unlit().one_sided());
    }
    let shrine_y = 4.9 + (w.time * 1.6).sin() * 0.30;
    let core_s = 0.90 + w.collected_count() as f32 * 0.06;
    let shrine_core = transform_3x4([0.0, shrine_y, 0.0], [0.0, w.time * 0.9, 0.0], core_s);
    let core_mesh = if w.collected_count() == w.shards.len() { m.gold_shard } else { m.crystal };
    instances.push(core_mesh.filled(Color::WHITE).specular(0.95, 56.0).transform(shrine_core).one_sided());
    let shrine_halo = transform_3x4([0.0, shrine_y, 0.0], [0.55, w.time * 1.2, 0.35], 0.34);
    instances.push(m.world_ring.filled(pal.primary).transform(shrine_halo).unlit());

    // Glowing Cyan Bouncy Jump Pads (low-poly torus ring — zero thread-barrier spam!)
    for (i, &[jx, jy, jz]) in w.jump_pads.iter().enumerate() {
        let pulse = 0.24 + (w.time * 3.8 + i as f32).sin() * 0.03;
        let outer = transform_3x4([jx, jy + 0.06, jz], [0.0, w.time * 1.6 + i as f32, 0.0], pulse);
        instances.push(m.world_ring.filled(Color::rgb(0x00e5ff)).transform(outer).unlit());
    }

    // Collectible Radiant Golden Aether Shards
    for (idx, shard) in w.shards.iter().enumerate() {
        if shard.collected {
            continue;
        }
        let sy = world_height(shard.x, shard.z) + shard.y_bonus + (w.time * 2.8 + idx as f32).sin() * 0.28;
        let sm = transform_3x4([shard.x, sy, shard.z], [0.22, w.time * 2.2 + idx as f32, 0.14], 0.65);
        instances.push(m.gold_shard.filled(Color::WHITE).specular(0.98, 60.0).transform(sm).one_sided());
        let ring_m = transform_3x4([shard.x, sy, shard.z], [w.time * 1.5, w.time * 2.0, 0.0], 0.19);
        instances.push(m.world_ring.filled(Color::rgb(0x38bdf8)).transform(ring_m).unlit());
    }

    // Flying 3D Crescent Energy Waves
    for wave in &w.waves {
        let wm = transform_3x4_s([wave.x, wave.y, wave.z], [0.0, wave.yaw, 0.0], [1.2, 1.2, 1.2]);
        instances.push(m.slash_arc.filled(Color::WHITE).transform(wm).unlit());
    }

    // Friendly Articulated NPCs (with glowing staffs & capes)
    for npc in &w.npcs {
        let ny = w.ground_at(npc.x, npc.z, world_height(npc.x, npc.z) + 2.0);
        let moving = if npc.patrol_r > 0.1 && (npc.x - w.px).hypot(npc.z - w.pz) >= 5.2 { 0.68 } else { 0.0 };
        push_character(
            &mut instances,
            m,
            &CharPose {
                x: npc.x,
                y: ny,
                z: npc.z,
                ground_y: ny,
                yaw: npc.yaw,
                walk_phase: npc.walk_phase,
                speed_norm: moving,
                airborne: false,
                roll_t: 0.0,
                scale: 0.98,
                slash_t: 0.0,
                combo_step: 0,
                body: npc.body_color,
                accent: npc.accent,
                head: Color::rgb(0xfde68a),
                has_sword: false,
                has_cape: true,
                has_crown: false,
                has_staff: true,
            },
        );
    }

    // Patrolling Crimson Sentinels + Towering Aether Warden Boss
    for enemy in &w.enemies {
        if enemy.hp == 0 {
            continue;
        }
        let ey = w.ground_at(enemy.x, enemy.z, world_height(enemy.x, enemy.z) + 2.0);
        let spd_n = (enemy.vx.hypot(enemy.vz) / 4.5).clamp(0.0, 1.1);
        let body = if enemy.hit_flash > 0.0 {
            Color::WHITE
        } else if enemy.telegraph > 0.0 {
            Color::rgb(0xdc2626)
        } else if enemy.is_boss {
            Color::rgb(0x4c1d95)
        } else {
            Color::rgb(0x881337)
        };
        let accent = if enemy.hit_flash > 0.0 || enemy.telegraph > 0.0 {
            Color::rgb(0xfef08a)
        } else if enemy.is_boss {
            Color::rgb(0xf43f5e)
        } else {
            Color::rgb(0xff2e63)
        };
        push_character(
            &mut instances,
            m,
            &CharPose {
                x: enemy.x,
                y: ey,
                z: enemy.z,
                ground_y: ey,
                yaw: enemy.yaw,
                walk_phase: enemy.walk_phase,
                speed_norm: spd_n,
                airborne: false,
                roll_t: 0.0,
                scale: if enemy.is_boss { 1.65 } else { 1.18 },
                slash_t: 0.0,
                combo_step: 0,
                body,
                accent,
                head: Color::rgb(0x1f1428),
                has_sword: true,
                has_cape: enemy.is_boss,
                has_crown: enemy.is_boss,
                has_staff: false,
            },
        );
    }

    // Player Hero Character
    let show_hero = w.invuln <= 0.0 || ((w.invuln * 18.0) as i32) % 2 == 0 || w.roll_timer > 0.0;
    if show_hero {
        let spd_n = (w.vx.hypot(w.vz) / 8.5).clamp(0.0, 1.35);
        let gy = w.ground_at(w.px, w.pz, w.py);
        push_character(
            &mut instances,
            m,
            &CharPose {
                x: w.px,
                y: w.py,
                z: w.pz,
                ground_y: gy,
                yaw: w.yaw,
                walk_phase: w.walk_phase,
                speed_norm: spd_n,
                airborne: !w.grounded,
                roll_t: (w.roll_timer / 0.34).clamp(0.0, 1.0),
                scale: 1.02,
                slash_t: (w.slash_timer / if w.combo_step == 2 { 0.30 } else { 0.22 }).clamp(0.0, 1.0),
                combo_step: w.combo_step,
                body: Color::rgb(0x1d4ed8).lerp(pal.primary, 0.45),
                accent: Color::rgb(0x38f2ff),
                head: Color::rgb(0xfed7aa),
                has_sword: true,
                has_cape: true,
                has_crown: w.level >= 3 || w.boss_defeated,
                has_staff: false,
            },
        );
    }

    GameFrame { camera, instances, bursts }
}

fn draw_world_labels(ui: &mut Ui, app: &mut Showcase, camera: &Camera, r: taut::Rect, pal: Palette) {
    let t = ui.theme;
    let mut open_talk = None;
    for (idx, npc) in app.world.npcs.iter().enumerate() {
        let ny = app.world.ground_at(npc.x, npc.z, world_height(npc.x, npc.z) + 2.0) + 2.65;
        let Some(p) = camera.project([npc.x, ny, npc.z], r) else { continue };
        let (sx, sy) = (p.x - r.x, p.y - r.y);
        if sx < 40.0 || sx > r.w - 120.0 || sy < 72.0 || sy > r.h - 110.0 {
            continue;
        }
        let near = app.world.near_npc == Some(idx);
        let pill = ui
            .row()
            .place(Align::Start)
            .offset(sx - 54.0, sy - 14.0)
            .pad((8.0, 3.0))
            .gap(6.0)
            .radius(999.0)
            .fill(pal.panel.with_alpha(if near { 0.88 } else { 0.68 }))
            .border(if near { pal.highlight } else { npc.accent.with_alpha(0.55) }, 1.0)
            .sense()
            .open();
        ui.text(npc.name, t.small_font.bold(), Color::WHITE);
        if near {
            ui.text("[E] Talk", t.small_font.bold(), pal.highlight);
        }
        ui.close();
        if pill.clicked {
            open_talk = Some(idx);
        }
    }
    if let Some(idx) = open_talk {
        app.world.talk_npc = Some(idx);
    }

    // Floating Sentinel HP bars & Red Telegraph `!` Warnings
    for enemy in &app.world.enemies {
        if enemy.hp == 0 {
            continue;
        }
        let top_h = if enemy.is_boss { 4.3 } else { 2.95 };
        let ey = app.world.ground_at(enemy.x, enemy.z, world_height(enemy.x, enemy.z) + 2.0) + top_h;
        let Some(p) = camera.project([enemy.x, ey, enemy.z], r) else { continue };
        let (sx, sy) = (p.x - r.x, p.y - r.y);
        if sx < 30.0 || sx > r.w - 60.0 || sy < 72.0 || sy > r.h - 90.0 {
            continue;
        }
        if enemy.telegraph > 0.0 {
            ui.row().place(Align::Start).offset(sx - 12.0, sy - 26.0).pad((7.0, 2.0)).radius(999.0).fill(Color::rgb(0xdc2626)).with(|ui| {
                ui.text("!", t.font.bold(), Color::rgb(0xfef08a));
            });
        }
        if !enemy.is_boss && enemy.hp < enemy.max_hp {
            let frac = enemy.hp as f32 / enemy.max_hp as f32;
            ui.el().place(Align::Start).offset(sx - 24.0, sy - 4.0).size(48.0, 6.0).radius(3.0).fill(Color::rgba(0, 0, 0, 185)).with(|ui| {
                ui.el().size(48.0 * frac, 6.0).radius(3.0).fill(Color::rgb(0xff2e63)).show();
            });
        }
    }

    // Rising 3D-Projected Floating Combat / Loot / Level-Up Text
    for pop in &app.world.popups {
        let Some(p) = camera.project(pop.pos, r) else { continue };
        let (sx, sy) = (p.x - r.x, p.y - r.y);
        if sx < 24.0 || sx > r.w - 90.0 || sy < 68.0 || sy > r.h - 80.0 {
            continue;
        }
        let alpha = (1.0 - pop.age / pop.life).clamp(0.0, 1.0);
        ui.el().place(Align::Start).offset(sx - 28.0, sy - 10.0).text(&pop.text, t.small_font.bold(), pop.color.with_alpha(alpha)).show();
    }
}

fn room_aether_world(ui: &mut Ui, app: &mut Showcase, pal: Palette, blur: f32, slide_y: f32, vis: f32) {
    let t = ui.theme;
    let found = app.world.collected_count();
    let total = app.world.shards.len();

    // Top-center Boss Health Bar whenever near the Aether Warden Boss!
    if let Some(boss) = app.world.enemies.iter().find(|e| e.is_boss && e.hp > 0 && (e.x - app.world.px).hypot(e.z - app.world.pz) < 22.0) {
        let frac = boss.hp as f32 / boss.max_hp as f32;
        glass_card(ui, pal, blur, Length::Px(360.0), Length::Fit).place((Align::Center, Align::Start)).offset(0.0, 70.0).with(|ui| {
            ui.row().align(Align::Spread, Align::Center).with(|ui| {
                ui.text(boss.name, t.small_font.bold(), Color::rgb(0xfda4af));
                ui.text(&format!("{} / {} HP", boss.hp, boss.max_hp), t.small_font.mono(), Color::WHITE);
            });
            ui.el().w(Length::Grow(1.0)).h(Length::Px(8.0)).radius(4.0).fill(Color::rgba(255, 255, 255, 22)).with(|ui| {
                ui.el().w(Length::Px(332.0 * frac)).h(Length::Px(8.0)).radius(4.0).gradient_across(Color::rgb(0xf43f5e), Color::rgb(0xfacc15)).show();
            });
        });
    } else if app.world.boss_defeated && found == total {
        glass_card(ui, pal, blur, Length::Fit, Length::Fit).place((Align::Center, Align::Start)).offset(0.0, 70.0).with(|ui| {
            ui.text("REALM CHAMPION — ALL 7 SHARDS & AETHER WARDEN CONQUERED!", t.small_font.bold(), Color::rgb(0xfacc15));
        });
    }

    // Bottom-left Hero RPG HUD (Level, Hearts, Stamina, Shards, XP, Zone)
    glass_card(ui, pal, blur, Length::Fit, Length::Fit).place((Align::Start, Align::End)).offset(18.0, -18.0 + slide_y).opacity(vis.clamp(0.0, 1.0)).with(|ui| {
        ui.row().gap(10.0).align(Align::Start, Align::Center).with(|ui| {
            ui.text("AETHER REALM", t.small_font.bold(), pal.primary);
            stat_pill(ui, &format!("LVL {}", app.world.level), Color::rgb(0x4ade80));
            stat_pill(ui, app.world.zone_name(), pal.tertiary);
            stat_pill(ui, &format!("SHARDS {found}/{total}"), Color::rgb(0xfacc15));
            stat_pill(ui, &format!("XP {}", app.world.xp), pal.secondary);
        });
        ui.row().gap(8.0).align(Align::Start, Align::Center).with(|ui| {
            ui.text("HP", t.small_font.bold(), Color::rgba(255, 255, 255, 175));
            for i in 0..app.world.max_hp {
                let on = i < app.world.hp;
                ui.el()
                    .size(13.0, 10.0)
                    .radius(4.0)
                    .fill(if on { Color::rgb(0xf43f5e) } else { Color::rgba(255, 255, 255, 18) })
                    .border(if on { Color::rgb(0xfda4af) } else { Color::rgba(255, 255, 255, 34) }, 1.0)
                    .show();
            }
            ui.text("STAM", t.small_font.bold(), Color::rgba(255, 255, 255, 165));
            ui.el().w(Length::Px(82.0)).h(Length::Px(6.0)).radius(3.0).fill(Color::rgba(255, 255, 255, 24)).with(|ui| {
                ui.el().w(Length::Px(82.0 * app.world.stamina)).h(Length::Px(6.0)).radius(3.0).fill(Color::rgb(0x22c55e)).show();
            });
            if ui.button("Reset").clicked {
                app.world = AetherWorld::new();
            }
        });
        ui.text("WASD Walk | Shift Sprint | Space 2x Jump | C Roll | Click/F Combo | R-Click/R Wave | Drag/Q/X Orbit | E Talk", t.small_font, Color::rgba(255, 255, 255, 165));
    });

    // Bottom-right Live 2D Radar Minimap
    glass_card(ui, pal, blur, Length::Fit, Length::Fit).place((Align::End, Align::End)).offset(-18.0, -18.0 + slide_y).opacity(vis.clamp(0.0, 1.0)).with(|ui| {
        draw_radar_minimap(ui, &app.world, pal);
    });

    // Interactive NPC Dialogue Overlay Card
    if let Some(idx) = app.world.talk_npc
        && let Some(npc) = app.world.npcs.get(idx)
    {
        let done = found == total;
        let line = if done { npc.line_after } else { npc.line_before };
        let (name, role, accent) = (npc.name, npc.role, npc.accent);
        glass_card(ui, pal, blur, Length::Px(470.0), Length::Fit).place((Align::Center, Align::End)).offset(0.0, -140.0).with(|ui| {
            ui.row().align(Align::Spread, Align::Center).with(|ui| {
                ui.row().gap(8.0).align(Align::Start, Align::Center).with(|ui| {
                    ui.text(name, t.font.bold(), accent);
                    stat_pill(ui, role, pal.primary);
                });
                if ui.button("Close [E]").clicked {
                    app.world.talk_npc = None;
                }
            });
            ui.paragraph(line);
        });
    }
}

fn draw_radar_minimap(ui: &mut Ui, w: &AetherWorld, pal: Palette) {
    let t = ui.theme;
    let sz = 114.0f32;
    let half = sz * 0.5;
    let scale = half / 38.0;
    ui.row().align(Align::Spread, Align::Center).with(|ui| {
        ui.text("WORLD RADAR", t.small_font.bold(), pal.primary);
        ui.text(&format!("{:.0},{:.0}", w.px, w.pz), t.small_font.mono(), Color::rgba(255, 255, 255, 130));
    });
    ui.el().flow(Flow::Stack).size(sz, sz).radius(half).fill(pal.bg.with_alpha(0.78)).border(pal.primary.with_alpha(0.45), 1.2).clip().with(|ui| {
        let mut rings = Path::new();
        rings.circle(half, half, half * 0.5);
        rings.move_to(half, 4.0).line_to(half, sz - 4.0);
        rings.move_to(4.0, half).line_to(sz - 4.0, half);
        ui.el().size(sz, sz).outline(&rings, 1.0, Color::rgba(255, 255, 255, 22)).show();

        let map_pt = |wx: f32, wz: f32| -> (f32, f32) { (half + wx * scale, half + wz * scale) };
        let (px, py) = map_pt(w.px, w.pz);
        // Camera heading view-cone wedge
        let (fsx, fcz) = (-w.cam_yaw.sin(), -w.cam_yaw.cos());
        let (rx, rz) = (w.cam_yaw.cos(), -w.cam_yaw.sin());
        let mut cone = Path::new();
        cone.move_to(px, py).line_to(px + (fsx * 20.0 - rx * 11.0), py + (fcz * 20.0 - rz * 11.0)).line_to(px + (fsx * 20.0 + rx * 11.0), py + (fcz * 20.0 + rz * 11.0)).close();
        ui.el().size(sz, sz).shape(&cone, pal.primary.with_alpha(0.18)).show();

        // Jump Pads (cyan rings)
        for &[jx, _, jz] in &w.jump_pads {
            let (x, y) = map_pt(jx, jz);
            ui.el().place(Align::Start).offset(x - 3.0, y - 3.0).size(6.0, 6.0).radius(3.0).border(Color::rgb(0x38bdf8), 1.2).show();
        }
        // Shards (gold)
        for s in &w.shards {
            if !s.collected {
                let (x, y) = map_pt(s.x, s.z);
                ui.el().place(Align::Start).offset(x - 3.0, y - 3.0).size(6.0, 6.0).radius(3.0).fill(Color::rgb(0xfacc15)).show();
            }
        }
        // NPCs (emerald)
        for n in &w.npcs {
            let (x, y) = map_pt(n.x, n.z);
            ui.el().place(Align::Start).offset(x - 3.0, y - 3.0).size(6.0, 6.0).radius(3.0).fill(Color::rgb(0x22c55e)).show();
        }
        // Enemies + Boss (larger pulsing crimson marker)
        for e in &w.enemies {
            if e.hp > 0 {
                let (x, y) = map_pt(e.x, e.z);
                let d = if e.is_boss { 9.0 } else { 6.0 };
                ui.el()
                    .place(Align::Start)
                    .offset(x - d * 0.5, y - d * 0.5)
                    .size(d, d)
                    .radius(d * 0.5)
                    .fill(Color::rgb(0xff2e63))
                    .border(if e.is_boss { Color::rgb(0xfacc15) } else { Color::NONE }, 1.0)
                    .show();
            }
        }
        // Player dot
        ui.el().place(Align::Start).offset(px - 3.5, py - 3.5).size(7.0, 7.0).radius(3.5).fill(Color::WHITE).border(pal.primary, 1.5).show();
    });
}

fn main() {
    let mut app = Showcase::new();
    let window = Window { title: "taut Studio — All-in-One Live Showcase", width: 1320.0, height: 820.0, ..Default::default() };
    taut::run(window, move |ui| describe(&mut app, ui));
}

#[cfg(test)]
mod tests {
    use super::*;
    use taut::geom::{Size, pt};
    use taut::text::BuiltInFont;
    use taut::{Button, Event, LocalClipboard, Surface};

    #[test]
    fn all_tabs_and_10k_table_scroll_run_and_draw_cleanly() {
        let mut app = Showcase::new();
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 1320.0, h: 820.0 }, 1.0);
        let mut surface = Surface::default();
        for tab in 0..TABS.len() {
            app.tab = tab;
            app.sculpture = tab % SCULPTURES.len();
            ui.set_time(Duration::from_millis((tab as u64 + 1) * 32));
            let changed = ui.run(&mut |ui| describe(&mut app, ui));
            surface.redraw(&mut ui, changed);
            let _ = Surface::draw(&mut ui, 64);
        }
        // Exercise Command Palette, Modal Dialog, Floating Panel, and Holo Cube textured 3D!
        app.sculpture = 3;
        app.tools_panel.open = true;
        app.about_open = true;
        app.cmd_open = true;
        ui.set_time(Duration::from_millis(320));
        let changed = ui.run(&mut |ui| describe(&mut app, ui));
        surface.redraw(&mut ui, changed);
        (app.tools_panel.open, app.about_open, app.cmd_open) = (false, false, false);

        // Switch to Charts & 10k table, hover over the table on the right, click, and scroll!
        app.tab = 1;
        ui.set_time(Duration::from_millis(350));
        let changed = ui.run(&mut |ui| describe(&mut app, ui));
        surface.redraw(&mut ui, changed);
        let table_pt = pt(980.0, 560.0);
        ui.event(Event::Move(table_pt));
        ui.event(Event::Press(Button::Left, Mods::NONE));
        let changed = ui.run(&mut |ui| describe(&mut app, ui));
        surface.redraw(&mut ui, changed);
        ui.event(Event::Release(Button::Left));
        let changed = ui.run(&mut |ui| describe(&mut app, ui));
        surface.redraw(&mut ui, changed);
        for step in 1..=10 {
            ui.set_time(Duration::from_millis(300 + step * 16));
            ui.event(Event::Move(pt(980.0, 520.0 + step as f32 * 5.0)));
            ui.event(Event::Wheel(0.0, -180.0));
            let changed = ui.run(&mut |ui| describe(&mut app, ui));
            surface.redraw(&mut ui, changed);
            let _ = Surface::draw(&mut ui, 64);
        }
        // Verify Holo Cube actually renders textured pixels at screen center (not backface-culled!).
        app.tab = 0;
        app.zen = true;
        app.sculpture = 3;
        app.mesh_dirty = true;
        ui.set_time(Duration::from_millis(600));
        let changed = ui.run(&mut |ui| describe(&mut app, ui));
        surface.redraw(&mut ui, changed);
        let bg = app.active_palette().bg.0;
        let center_non_bg = (360..460usize).flat_map(|y| (610..710usize).map(move |x| (x, y))).filter(|&(x, y)| surface.pixels[y * 1320 + x] != bg).count();
        assert!(center_non_bg > 1500, "Holo Cube center should be visible, got {center_non_bg} non-bg pixels");
        app.zen = false;

        // Verify Widgets tab never clobbers a custom blur slider value on entry.
        app.cfg.blur = 4.0;
        app.tab = 4;
        ui.set_time(Duration::from_millis(640));
        let _ = ui.run(&mut |ui| describe(&mut app, ui));
        assert!((app.cfg.blur - 4.0).abs() < 1e-3, "Widgets tab clobbered blur to {}", app.cfg.blur);

        // Verify Node Graph preserves unwired node values instead of zeroing them out.
        app.graph.nodes[0].data = 1.75;
        app.graph.wires.retain(|w| w.to != (3, 0));
        app.tab = 2;
        for f in 0..3u64 {
            ui.set_time(Duration::from_millis(680 + f * 16));
            let _ = ui.run(&mut |ui| describe(&mut app, ui));
        }
        assert!((app.graph.nodes[0].data - 1.75).abs() < 1e-3, "Unwired node data wiped: {}", app.graph.nodes[0].data);
        assert_eq!(app.cfg.speed, 0.0);

        // Verify Void Runner 3D Game runs, renders the starfighter, fires lasers, and scores rings!
        app.tab = GAME_TAB;
        app.game.reset();
        app.game.entities.clear();
        app.game.entities.push(GameEntity { kind: GameKind::Ring, x: 0.0, z: -0.5, spin: 0.0, alive: true });
        fire_twin_bolts(&mut app.game);
        ui.set_time(Duration::from_millis(740));
        let changed = ui.run(&mut |ui| describe(&mut app, ui));
        surface.redraw(&mut ui, changed);
        assert!(app.game.score >= 100 && app.game.combo >= 2, "Ring collection should award >=100 score and combo>=2, got score={} combo={}", app.game.score, app.game.combo);

        // Verify Game2 (Aether Realm 3D Open World) renders characters/world, walks, jumps, and collects a shard!
        app.tab = GAME2_TAB;
        app.world = AetherWorld::new();
        app.world.shards[0].x = app.world.px;
        app.world.shards[0].z = app.world.pz;
        app.world.shards[0].y_bonus = 1.0;
        ui.set_time(Duration::from_millis(760));
        let changed = ui.run(&mut |ui| describe(&mut app, ui));
        surface.redraw(&mut ui, changed);
        assert!(app.world.collected_count() >= 1 && app.world.xp >= 250, "Walking into shard should collect it and award XP");

        // Verify top-bar Burst button fits cleanly inside 1320px even with all 10 tabs.
        app.tab = 0;
        ui.set_time(Duration::from_millis(800));
        let _ = ui.run(&mut |ui| describe(&mut app, ui));
        let nodes = ui.access_nodes();
        if let Some(burst) = nodes.iter().find(|n| n.name == "Burst") {
            assert!(burst.rect.right() <= 1320.0, "Top bar overflowed 1320px: Burst right = {}", burst.rect.right());
        }
    }

    #[test]
    fn game2_controls_combat_and_rendering_work_cleanly() {
        let mut app = Showcase::new();
        app.tab = GAME2_TAB;
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 1320.0, h: 820.0 }, 1.0);
        let mut surface = Surface::default();

        // 1. Render initial frame & verify 3D golden-hour sky dome + terrain + world are drawn (non-uniform pixels).
        ui.set_time(Duration::from_millis(16));
        let changed = ui.run(&mut |ui| describe(&mut app, ui));
        surface.redraw(&mut ui, changed);
        let bg = Color::rgb(0x0c1433).0;
        let sky_lit = (80..220usize).flat_map(|y| (200..1100usize).step_by(4).map(move |x| (x, y))).filter(|&(x, y)| surface.pixels[y * 1320 + x] != bg).count();
        let ground_lit = (500..700usize).flat_map(|y| (300..1020usize).step_by(4).map(move |x| (x, y))).filter(|&(x, y)| surface.pixels[y * 1320 + x] != bg).count();
        assert!(sky_lit > 1000 && ground_lit > 5000, "Game2 3D sky & terrain should render visibly (sky={sky_lit}, ground={ground_lit})");

        // 2. Shift sprints WITHOUT auto-rolling, and Shift+Space STILL jumps cleanly!
        ui.event(Event::ModifiersChanged(Mods::SHIFT));
        ui.event(Event::Key(Key::Char('w'), Mods::SHIFT));
        ui.event(Event::Key(Key::Space, Mods::SHIFT));
        ui.set_time(Duration::from_millis(32));
        let _ = ui.run(&mut |ui| describe(&mut app, ui));
        assert!(app.world.roll_timer == 0.0, "Holding Shift should sprint, never auto-spam dodge roll");
        assert!(app.world.vy > 5.0 && !app.world.grounded, "Space while holding Shift must still jump, got vy={}", app.world.vy);

        // 3. Releasing uppercase 'W' clears held lowercase 'w' (no stuck WASD keys!).
        ui.event(Event::KeyUp(Key::Char('W')));
        ui.event(Event::ModifiersChanged(Mods::NONE));
        assert!(!ui.key_held(Key::Char('w')), "KeyUp('W') must release held 'w'");

        // 4. Pressing 'C' triggers the invulnerable dodge roll!
        ui.event(Event::Key(Key::Char('c'), Mods::NONE));
        ui.set_time(Duration::from_millis(48));
        let _ = ui.run(&mut |ui| describe(&mut app, ui));
        assert!(app.world.roll_timer > 0.0 && app.world.invuln > 0.0, "Pressing C must trigger invulnerable dodge roll");

        // 5. Left-Click sword slash MUST reliably damage an enemy in front of the hero!
        app.world = AetherWorld::new();
        app.world.enemies[0].x = app.world.px;
        app.world.enemies[0].z = app.world.pz - 2.0; // hero faces -Z (yaw = PI)
        let hp_before = app.world.enemies[0].hp;
        ui.event(Event::Move(pt(660.0, 410.0)));
        ui.event(Event::Press(Button::Left, Mods::NONE));
        ui.set_time(Duration::from_millis(64));
        let _ = ui.run(&mut |ui| describe(&mut app, ui));
        ui.event(Event::Release(Button::Left));
        ui.set_time(Duration::from_millis(80));
        let _ = ui.run(&mut |ui| describe(&mut app, ui));
        ui.set_time(Duration::from_millis(96));
        let _ = ui.run(&mut |ui| describe(&mut app, ui));
        assert!(app.world.enemies[0].hp < hp_before, "Left-click sword slash must damage enemy in front (hp {} -> {})", hp_before, app.world.enemies[0].hp);

        // 6. Camera height stays clamped safely above terrain even near hills.
        app.world.cam_pitch = 0.10;
        app.world.cam_yaw = 2.4;
        ui.set_time(Duration::from_millis(112));
        let _ = ui.run(&mut |ui| describe(&mut app, ui));
        let cam_ground = world_height(app.world.cam_pos[0], app.world.cam_pos[2]);
        assert!(app.world.cam_pos[1] >= cam_ground + 1.35, "Camera dipped below terrain: y={} ground={}", app.world.cam_pos[1], cam_ground);
    }

    #[test]
    fn all_closed_3d_meshes_face_outward_under_one_sided_culling() {
        // Under taut's screen-space CW convention, a closed outward-facing mesh has negative
        // signed volume (`sum(dot(a, cross(b, c))) < 0`), and every tube triangle's cross product
        // points opposite its outward vertex normal (`dot(cross(b - a, c - a), n) < 0`).
        let signed_vol = |pts: &[[f32; 3]], tris: &[[u32; 3]]| -> f32 { tris.iter().map(|&[ia, ib, ic]| dot3(pts[ia as usize], cross3(pts[ib as usize], pts[ic as usize]))).sum() };
        let check_tube = |name: &str, geom: &KnotGeom| {
            let bad = geom
                .tris
                .iter()
                .filter(|&&[ia, ib, ic]| {
                    let (a, b, c) = (geom.pts[ia as usize], geom.pts[ib as usize], geom.pts[ic as usize]);
                    let face = cross3([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
                    let n = geom.norms[ia as usize];
                    dot3(face, n) >= 0.0
                })
                .count();
            assert_eq!(bad, 0, "{name} has {bad} inverted (inside-out) triangles!");
        };
        let pal = PALETTES[0];
        let knot = build_torus_knot();
        check_tube("torus_knot", &knot);
        assert!(signed_vol(&knot.pts, &knot.tris) < -1.0, "torus_knot signed volume must be negative");
        let helix = build_double_helix();
        check_tube("double_helix", &helix);

        let (r_pts, r_tris, _) = build_ring(16, 6, 5.2, 0.2, pal);
        assert!(signed_vol(&r_pts, &r_tris) < -1.0, "ring inverted");
        let (c_pts, c_tris, _) = build_crystal(6, pal);
        assert!(signed_vol(&c_pts, &c_tris) < -1.0, "crystal inverted");
        let (g_pts, g_tris, _) = build_gold_shard();
        assert!(signed_vol(&g_pts, &g_tris) < -1.0, "gold_shard inverted");
        let (st_pts, st_tris, _) = build_star_crystal(pal);
        assert!(signed_vol(&st_pts, &st_tris) < -1.0, "star_crystal inverted");
        let (geo_pts, geo_tris, _) = build_geodesic(pal);
        assert!(signed_vol(&geo_pts, &geo_tris) < -1.0, "geodesic inverted");
        let cube = build_holo_cube();
        assert!(signed_vol(&cube.pts, &cube.tris) < -1.0, "holo_cube inverted");
        let (sp_pts, sp_tris) = build_shaded_sphere(5, 8);
        assert!(signed_vol(&sp_pts, &sp_tris) < -0.1, "sphere inverted");
        let (cp_pts, cp_tris) = build_capsule(7);
        assert!(signed_vol(&cp_pts, &cp_tris) < -0.1, "capsule inverted");
        let (ct_pts, ct_tris) = build_char_torso();
        assert!(signed_vol(&ct_pts, &ct_tris) < -0.1, "char_torso inverted");
        let (ch_pts, ch_tris) = build_char_head();
        assert!(signed_vol(&ch_pts, &ch_tris) < -0.1, "char_head inverted");
        let world = AetherWorld::new();
        let stone = build_world_stone(&world.platforms);
        assert!(signed_vol(&stone.pts, &stone.tris) < -1.0, "world_stone inverted");
    }
}
