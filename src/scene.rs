//! Scenes: triangle meshes seen from a viewpoint, in a box of the window.
//!
//! ```ignore
//! // once: the body is kept, as a picture is
//! let hill = ui.add_mesh(points, triangles);
//! // each time the window is described: where it is looked at from, and what is in view
//! let view = Camera::look_at([0.0, 40.0, -90.0], [0.0, 0.0, 0.0]);
//! ui.el().grow().scene(&view, &[hill.filled(t.accent).outlined(t.line)]);
//! ```
//!
//! A scene is redrawn only when what it shows or its viewpoint changed, on every processor
//! core: a million triangles take a few ms.
use crate::canvas::Canvas;
use crate::color::Color;
use crate::geom::{Point, Rect, pt};
use crate::id::{fold, hash};
use crate::scene_raster::{Matrix, Piece, Target, edges_of, shades_into, specs_into};
use crate::slots::Slots;
use crate::ui::{Picture, Stored};

/// A mesh the interface keeps for scenes: points, and triangles between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mesh(pub(crate) u32);

/// A mesh as it is kept.
#[derive(Default)]
pub(crate) struct Body {
    points: Vec<[f32; 3]>,
    /// A colour per point, or none.
    colors: Vec<u32>,
    /// Optional UV texture coordinates per point (`[u, v]` in `0..=1`).
    uvs: Vec<[f32; 2]>,
    triangles: Vec<[u32; 3]>,
    /// How often it was replaced or recoloured.
    version: u32,
    /// Its edges, each once: worked out when first outlined.
    edges: Option<Vec<[u32; 2]>>,
    /// Each triangle's brightness in the light that last fell on it, and that light's direction
    /// (in the mesh's own axes).
    shades: Option<([u32; 3], Vec<u8>)>,
    /// Each triangle's Blinn-Phong specular highlight, keyed by `(light, eye, strength, shininess)`.
    specs: Option<([u32; 8], Vec<u8>)>,
    /// Draw sequence stamp when `shades` / `specs` was claimed by an instance in the current scene.
    shade_draw: u32,
    spec_draw: u32,
}

/// How the view is projected onto the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Lens {
    /// Perspective: what is further away is smaller. The number is how far up from the middle
    /// the view reaches at distance one.
    Angle(f32),
    /// Orthographic, as a plan is drawn: the view is this many units high.
    Flat(f32),
    /// A matrix the app has from elsewhere.
    Whole(Matrix),
}

/// Where a scene is seen from, and how.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    from: [f32; 3],
    at: [f32; 3],
    up: [f32; 3],
    lens: Lens,
    reach: [f32; 2],
    light: [f32; 3],
}

impl Camera {
    /// Seen from `from`, looking at `at`, y up: a 50° vertical field of view, showing
    /// everything between 0.1 and 10,000 units away. Light from above, slightly front and
    /// right.
    pub fn look_at(from: [f32; 3], at: [f32; 3]) -> Camera {
        Camera { from, at, up: [0.0, 1.0, 0.0], lens: Lens::Angle((25.0f32).to_radians().tan()), reach: [0.1, 10_000.0], light: [0.35, 0.85, -0.4] }
    }
    /// With another up direction: `[0.0, 0.0, 1.0]` for a z-up world.
    pub fn up(self, up: [f32; 3]) -> Camera {
        Camera { up, ..self }
    }
    /// With this vertical field of view, in degrees.
    pub fn fov(self, degrees: f32) -> Camera {
        Camera { lens: Lens::Angle((degrees.clamp(1.0, 170.0) / 2.0).to_radians().tan()), ..self }
    }
    /// Orthographic: nothing shrinks with distance, and the view is `high` units tall.
    pub fn orthographic(self, high: f32) -> Camera {
        Camera { lens: Lens::Flat(high.max(f32::MIN_POSITIVE)), ..self }
    }
    /// Showing everything between `near` and `far`. (Nearer than `near` is clipped; depth
    /// precision far away depends on `near` being no smaller than needed.)
    pub fn depth_range(self, near: f32, far: f32) -> Camera {
        Camera { reach: [near.max(f32::MIN_POSITIVE), far.max(near.max(f32::MIN_POSITIVE) * 1.001)], ..self }
    }
    /// With light from that direction: triangles facing it are brightest.
    pub fn light_from(self, direction: [f32; 3]) -> Camera {
        Camera { light: direction, ..self }
    }
    /// A matrix the app has from elsewhere (a game's camera): four rows of four, applied to a
    /// point with a 1 after it; the result is x from -w (left) to w (right), y from -w (bottom)
    /// to w (top), depth from 0 (nearest shown) to w, and w. (Direct3D's convention. Used as
    /// is, whatever the box's aspect.)
    pub fn from_matrix(rows: [[f32; 4]; 4]) -> Camera {
        Camera { lens: Lens::Whole(rows), ..Camera::look_at([0.0; 3], [0.0, 0.0, 1.0]) }
    }

    /// Where a scene point shows in a box at `within`, to put a label or mark there. Nothing
    /// for a point behind the eye.
    pub fn project(&self, point: [f32; 3], within: Rect) -> Option<Point> {
        let through = |row: [f32; 4]| row[0] * point[0] + row[1] * point[1] + row[2] * point[2] + row[3];
        let [x, y, z, w] = self.table(within.w / within.h.max(f32::MIN_POSITIVE)).map(through);
        (z >= 0.0 && w > 0.0).then(|| pt(within.x + (x / w * 0.5 + 0.5) * within.w, within.y + (0.5 - y / w * 0.5) * within.h))
    }

    /// The matrix a point goes through to where it shows, in a box `shape` times as wide as
    /// high.
    fn table(&self, shape: f32) -> Matrix {
        let ahead = united(minus(self.at, self.from));
        let right = united(cross(ahead, self.up));
        let above = cross(right, ahead);
        // Each row is one of the eye's axes, and the eye's position along it.
        let row = |along: [f32; 3], times: f32| [along[0] * times, along[1] * times, along[2] * times, -dot(along, self.from) * times];
        let ([near, far], deep) = (self.reach, row(ahead, 1.0));
        match self.lens {
            Lens::Whole(rows) => rows,
            Lens::Angle(up) => {
                let depth = deep.map(|part| part * far / (far - near));
                [row(right, 1.0 / (up * shape)), row(above, 1.0 / up), [depth[0], depth[1], depth[2], depth[3] - near * far / (far - near)], deep]
            }
            Lens::Flat(high) => {
                let depth = deep.map(|part| part / (far - near));
                [row(right, 2.0 / (high * shape)), row(above, 2.0 / high), [depth[0], depth[1], depth[2], depth[3] - near / (far - near)], [0.0, 0.0, 0.0, 1.0]]
            }
        }
    }

    /// A number that differs for another view.
    fn key(&self) -> u64 {
        let bits = |three: [f32; 3]| hash(three.map(f32::to_bits));
        let lens = match self.lens {
            Lens::Angle(up) => hash((1, up.to_bits())),
            Lens::Flat(high) => hash((2, high.to_bits())),
            Lens::Whole(rows) => hash(rows.map(|row| row.map(f32::to_bits))),
        };
        [bits(self.at), bits(self.up), lens, hash(self.reach.map(f32::to_bits)), bits(self.light)].into_iter().fold(bits(self.from), fold)
    }
}

fn minus(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
/// The same direction at length one. (A zero vector stays zero.)
fn united(a: [f32; 3]) -> [f32; 3] {
    let long = dot(a, a).sqrt();
    if long > 0.0 { a.map(|part| part / long) } else { a }
}

/// A mesh as a scene shows it: where, and in which colours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshInstance {
    mesh: Mesh,
    /// Its placement: three rows of four, applied to each of its points.
    place: [[f32; 4]; 3],
    fill: Color,
    edges: Color,
    lit: bool,
    one_sided: bool,
    pub(crate) texture: Option<Picture>,
    specular: f32,
    shininess: f32,
}

impl Mesh {
    /// The mesh with its triangles filled in `color`. (A mesh given a colour per point with
    /// [`Ui::color_mesh`](crate::Ui::color_mesh) is filled in those instead, unless `color` is
    /// fully clear.)
    pub fn filled(self, color: Color) -> MeshInstance {
        MeshInstance {
            mesh: self,
            place: [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
            fill: color,
            edges: Color::NONE,
            lit: true,
            one_sided: false,
            texture: None,
            specular: 0.0,
            shininess: 32.0,
        }
    }
    /// The mesh as its triangles' outlines only, in `color`.
    pub fn outlined(self, color: Color) -> MeshInstance {
        self.filled(Color::NONE).outlined(color)
    }
}

impl MeshInstance {
    /// With its triangles' outlines drawn over it in `color`, one pixel thick.
    pub fn outlined(self, color: Color) -> MeshInstance {
        MeshInstance { edges: color, ..self }
    }
    /// Moved: the centre of the mesh's points goes to `to`.
    pub fn centered_at(self, to: [f32; 3]) -> MeshInstance {
        let [x, y, z] = self.place;
        MeshInstance { place: [[x[0], x[1], x[2], to[0]], [y[0], y[1], y[2], to[1]], [z[0], z[1], z[2], to[2]]], ..self }
    }
    /// Placed by the app's own matrix: three rows of four, applied to each point (with a 1
    /// after it). Rotate, scale, move: all of it.
    pub fn transform(self, rows: [[f32; 4]; 3]) -> MeshInstance {
        MeshInstance { place: rows, ..self }
    }
    /// In its colours as they are, whichever way a triangle faces: no shading.
    pub fn unlit(self) -> MeshInstance {
        MeshInstance { lit: false, ..self }
    }
    /// One-sided: seen only from the side where a triangle's corners go clockwise. (A closed
    /// mesh's far side is then not drawn: half the work.)
    pub fn one_sided(self) -> MeshInstance {
        MeshInstance { one_sided: true, ..self }
    }
    /// Samples `picture` using the mesh's UV coordinates ([`Ui::set_mesh_uvs`](crate::Ui::set_mesh_uvs)).
    pub fn textured(self, picture: Picture) -> MeshInstance {
        MeshInstance { texture: Some(picture), ..self }
    }
    /// Adds Blinn-Phong specular highlights (`strength` in `0..=1`, `shininess` e.g. `16.0..=128.0`).
    pub fn specular(self, strength: f32, shininess: f32) -> MeshInstance {
        MeshInstance { specular: strength.max(0.0), shininess: shininess.max(1.0), ..self }
    }
}

/// A scene of this run: its view, which of the run's meshes it shows, and a number that changes
/// when any of that does.
struct Scene {
    view: Camera,
    shown: [usize; 2],
    key: u64,
}

/// A scene's picture as last drawn: for which scene, on what background, plus reusable scratch
/// buffers for meshes drawn multiple times with distinct orientations in one scene.
#[derive(Default)]
struct Drawn {
    target: Target,
    key: u64,
    ground: u32,
    shades_pool: Vec<Vec<u8>>,
    specs_pool: Vec<Vec<u8>>,
    slots: Vec<(Option<usize>, Option<usize>)>,
}

/// What draws scene `scene` of a run into `within` on `ground`: set by the first mesh taken in
/// and reached no other way, so a program that never takes one in carries nothing of scenes or the
/// triangle rasterizer (including their drop glue).
type ShowScene = fn(&mut Scenes, u32, Rect, Option<Color>, &Slots<Stored>, &mut Canvas);
type SettleScene = fn(&mut Scenes);

/// Everything the interface keeps for scenes.
#[derive(Default)]
pub(crate) struct Scenes {
    bodies: Slots<Body>,
    scenes: Vec<Scene>,
    shown: Vec<MeshInstance>,
    /// Drawn pictures (`Vec<Drawn>`), type-erased so `drop_glue<Ui>` never pulls in `Target`.
    drawn: Option<Box<dyn std::any::Any>>,
    /// Set by the first mesh taken in: draws and settles scenes (see `ShowScene`).
    afresh: Option<(ShowScene, SettleScene)>,
    /// Monotonic counter incremented per scene draw to detect shared meshes in one frame.
    draw_seq: u32,
}

impl Scenes {
    /// Takes a mesh in. (A triangle with a corner that is none of the points is dropped.)
    pub fn add(&mut self, points: Vec<[f32; 3]>, mut triangles: Vec<[u32; 3]>) -> Mesh {
        triangles.retain(|corners| corners.iter().all(|corner| (*corner as usize) < points.len()));
        self.afresh = Some((Scenes::show_drawn, Scenes::settle_drawn));
        Mesh(self.bodies.put(Body { points, triangles, ..Default::default() }))
    }
    /// Replaces a mesh with another.
    pub fn set(&mut self, mesh: Mesh, points: Vec<[f32; 3]>, mut triangles: Vec<[u32; 3]>) {
        triangles.retain(|corners| corners.iter().all(|corner| (*corner as usize) < points.len()));
        let Some(body) = self.bodies.get_mut(mesh.0) else { return };
        *body = Body { points, triangles, version: body.version + 1, ..Default::default() };
    }
    /// Lets a mesh go. Says whether it was there.
    pub fn let_go(&mut self, mesh: Mesh) -> bool {
        self.bodies.take(mesh.0).is_some()
    }
    /// Gives a mesh a colour per point; with another number of colours than points, it has none
    /// of its own again.
    pub fn color(&mut self, mesh: Mesh, colors: Vec<Color>) {
        let Some(body) = self.bodies.get_mut(mesh.0) else { return };
        let fits = colors.len() == body.points.len();
        (body.colors, body.version) = (colors.into_iter().filter(|_| fits).map(|color| color.0).collect(), body.version + 1);
    }
    /// Gives a mesh UV texture coordinates per point (`[u, v]` in `0..=1`); with a mismatched
    /// count, clears UVs.
    pub fn set_uvs(&mut self, mesh: Mesh, uvs: Vec<[f32; 2]>) {
        let Some(body) = self.bodies.get_mut(mesh.0) else { return };
        let fits = uvs.len() == body.points.len();
        (body.uvs, body.version) = (if fits { uvs } else { Vec::new() }, body.version + 1);
    }

    /// Swaps the meshes taken in (and what draws them) with another window's scenes: called
    /// twice, all is back. (Meshes belong to every window; a run's scenes and pictures to each
    /// window.)
    pub fn share(&mut self, with: &mut Scenes) {
        std::mem::swap(&mut self.bodies, &mut with.bodies);
        std::mem::swap(&mut self.afresh, &mut with.afresh);
    }

    /// Before the app describes the window: no scene yet.
    pub fn begin(&mut self) {
        self.scenes.clear();
        self.shown.clear();
    }
    /// A scene the app describes: its index in this run.
    pub fn note(&mut self, view: &Camera, shown: &[MeshInstance], pictures: &Slots<Stored>) -> u32 {
        let Scenes { bodies, scenes, shown: all, .. } = self;
        let first = all.len();
        // A mesh the app let go is in no scene.
        all.extend(shown.iter().filter(|shown| bodies.get(shown.mesh.0).is_some()));
        let version = |shown: &MeshInstance| bodies.get(shown.mesh.0).map_or(0, |body| body.version);
        let tex_key = |shown: &MeshInstance| shown.texture.map(|p| (p.0, pictures.get(p.0).map_or(0, |s| s.version)));
        let part = |shown: &MeshInstance| {
            hash((
                shown.mesh.0,
                version(shown),
                shown.place.map(|row| row.map(f32::to_bits)),
                shown.fill.0,
                shown.edges.0,
                shown.lit,
                shown.one_sided,
                tex_key(shown),
                shown.specular.to_bits(),
                shown.shininess.to_bits(),
            ))
        };
        let key = all[first..].iter().map(part).fold(view.key(), fold);
        scenes.push(Scene { view: *view, shown: [first, all.len()], key });
        scenes.len() as u32 - 1
    }
    /// The number that changes when scene `scene` of this run looks different.
    pub fn key(&self, scene: u32) -> u64 {
        self.scenes[scene as usize].key
    }

    /// Draws scene `scene` of this run where its box lies: the kept picture, redrawn first if
    /// the scene, its size or the background differs from what it was drawn for. `ground` is
    /// the box's colour if opaque: the picture then has it wherever no mesh is, and is copied
    /// as is; over any other background it is blended pixel by pixel.
    pub fn show(&mut self, scene: u32, within: Rect, ground: Option<Color>, pictures: &Slots<Stored>, canvas: &mut Canvas) {
        if let Some((show, _)) = self.afresh {
            show(self, scene, within, ground, pictures, canvas);
        }
    }

    /// The `Vec<Drawn>` kept in `self.drawn`, created once a scene is shown.
    fn drawn(&mut self) -> &mut Vec<Drawn> {
        self.drawn.get_or_insert_with(|| Box::new(Vec::<Drawn>::new())).downcast_mut().expect("scene pictures")
    }

    /// Draws scene `scene`, redrawing its kept picture when needed.
    fn show_drawn(&mut self, scene: u32, within: Rect, ground: Option<Color>, pictures: &Slots<Stored>, canvas: &mut Canvas) {
        let scale = canvas.scale();
        let corner = |x: f32, y: f32| ((x * scale).round() as i32, (y * scale).round() as i32);
        let ((left, top), (right, bottom)) = (corner(within.x, within.y), corner(within.right(), within.bottom()));
        let size = [(right - left).max(0) as usize, (bottom - top).max(0) as usize];
        if size[0] == 0 || size[1] == 0 {
            return;
        }
        let (count, key, ground_pixel) = (self.scenes.len(), self.scenes[scene as usize].key, ground.map_or(0, |ground| ground.0));
        let drawn = self.drawn();
        drawn.resize_with(count.max(drawn.len()), Default::default);
        let kept = &drawn[scene as usize];
        let stale = (kept.key, kept.ground, [kept.target.width, kept.target.height]) != (key, ground_pixel, size);
        if stale {
            self.draw(scene as usize, size, ground_pixel, pictures);
        }
        let drawn = self.drawn();
        canvas.pixels(&drawn[scene as usize].target.pixels, size[0], [left, top], ground.is_some());
    }

    /// Redraws the picture of scene `scene`.
    fn draw(&mut self, scene: usize, size: [usize; 2], ground: u32, pictures: &Slots<Stored>) {
        let workers = std::thread::available_parallelism().map_or(1, |count| count.get());
        self.draw_seq = self.draw_seq.wrapping_add(1).max(1);
        let seq = self.draw_seq;
        let Scenes { bodies, scenes, shown, drawn, .. } = self;
        let Scene { view, shown: [first, end], key } = scenes[scene];
        let table = view.table(size[0] as f32 / size[1] as f32);
        let light = united(view.light);
        let drawn = drawn.as_mut().and_then(|any| any.downcast_mut::<Vec<Drawn>>()).expect("scene pictures");
        let kept = &mut drawn[scene];
        kept.slots.clear();
        let (mut next_shade, mut next_spec) = (0usize, 0usize);
        // What each mesh needs worked out for this drawing comes first. (One let go since the
        // scene was described is skipped.) Shared meshes with distinct orientations get their
        // own pooled shading buffers so instances never overwrite each other's lighting.
        for inst in &shown[first..end] {
            let Some(body) = bodies.get_mut(inst.mesh.0) else { continue };
            let sh = body.ready_shades(inst, light, workers, seq, &mut kept.shades_pool, &mut next_shade);
            let sp = body.ready_specs(inst, [light, view.from], workers, seq, &mut kept.specs_pool, &mut next_spec);
            kept.slots.push((sh, sp));
        }
        let mut slot_it = kept.slots.iter();
        let pieces: Vec<Piece> = shown[first..end]
            .iter()
            .filter_map(|inst| {
                let body = bodies.get(inst.mesh.0)?;
                let &(sh_idx, sp_idx) = slot_it.next()?;
                let sh = sh_idx.map(|i| &kept.shades_pool[i][..]);
                let sp = sp_idx.map(|i| &kept.specs_pool[i][..]);
                Some(body.piece(inst, &table, pictures, sh, sp))
            })
            .collect();
        kept.target.render(size, ground, &pieces, workers);
        (kept.key, kept.ground) = (key, ground);
    }

    /// After a run: pictures of scenes no longer there are let go.
    pub fn settle(&mut self) {
        if let Some((_, settle)) = self.afresh.filter(|_| self.drawn.is_some()) {
            settle(self);
        }
    }

    /// Drops kept pictures past the run's scenes.
    fn settle_drawn(&mut self) {
        let count = self.scenes.len();
        if let Some(drawn) = self.drawn.as_mut().and_then(|any| any.downcast_mut::<Vec<Drawn>>()) {
            drawn.truncate(count);
        }
    }
}

impl Body {
    /// The light's direction for a mesh placed so, in the mesh's own axes, as the bits of three
    /// numbers that tell one light from another.
    fn light(shown: &MeshInstance, light: [f32; 3]) -> [u32; 3] {
        let [x, y, z] = shown.place;
        united([x[0] * light[0] + y[0] * light[1] + z[0] * light[2], x[1] * light[0] + y[1] * light[1] + z[1] * light[2], x[2] * light[0] + y[2] * light[1] + z[2] * light[2]]).map(f32::to_bits)
    }

    /// The eye position transformed into mesh space (using transpose of the 3×3 placement).
    fn eye_local(shown: &MeshInstance, eye: [f32; 3]) -> [f32; 3] {
        let [x, y, z] = shown.place;
        let d = [eye[0] - x[3], eye[1] - y[3], eye[2] - z[3]];
        [x[0] * d[0] + y[0] * d[1] + z[0] * d[2], x[1] * d[0] + y[1] * d[1] + z[1] * d[2], x[2] * d[0] + y[2] * d[1] + z[2] * d[2]]
    }

    /// Works out edges and diffuse shading for `shown`, reusing `self.shades` for the first
    /// distinct orientation in a scene and pooling additional orientations without reallocating.
    fn ready_shades(&mut self, shown: &MeshInstance, light: [f32; 3], workers: usize, seq: u32, pool: &mut Vec<Vec<u8>>, next: &mut usize) -> Option<usize> {
        if !shown.edges.is_none() && self.edges.is_none() {
            self.edges = Some(edges_of(&self.triangles));
        }
        if !shown.lit {
            return None;
        }
        let from = Body::light(shown, light);
        if self.shades.as_ref().is_some_and(|(was, _)| *was == from) {
            self.shade_draw = seq;
            return None;
        }
        if self.shade_draw != seq {
            let (_, buf) = self.shades.get_or_insert_with(|| (from, Vec::new()));
            shades_into(&self.points, &self.triangles, from.map(f32::from_bits), workers, buf);
            self.shades.as_mut().expect("shades").0 = from;
            self.shade_draw = seq;
            return None;
        }
        let (idx, buf) = pool_slot(pool, next);
        shades_into(&self.points, &self.triangles, from.map(f32::from_bits), workers, buf);
        Some(idx)
    }

    /// Works out Blinn-Phong specular highlights for `shown`, using `self.specs` for the first
    /// distinct key in a scene and pooling additional instances cleanly.
    fn ready_specs(&mut self, shown: &MeshInstance, [light, eye]: [[f32; 3]; 2], workers: usize, seq: u32, pool: &mut Vec<Vec<u8>>, next: &mut usize) -> Option<usize> {
        if !shown.lit || shown.specular <= 0.0 {
            return None;
        }
        let from = Body::light(shown, light);
        let local_eye = Body::eye_local(shown, eye);
        let eb = local_eye.map(f32::to_bits);
        let key = [from[0], from[1], from[2], eb[0], eb[1], eb[2], shown.specular.to_bits(), shown.shininess.to_bits()];
        if self.specs.as_ref().is_some_and(|(was, _)| *was == key) {
            self.spec_draw = seq;
            return None;
        }
        if self.spec_draw != seq {
            let (_, buf) = self.specs.get_or_insert_with(|| (key, Vec::new()));
            specs_into(&self.points, &self.triangles, from.map(f32::from_bits), local_eye, [shown.specular, shown.shininess], workers, buf);
            self.specs.as_mut().expect("specs").0 = key;
            self.spec_draw = seq;
            return None;
        }
        let (idx, buf) = pool_slot(pool, next);
        specs_into(&self.points, &self.triangles, from.map(f32::from_bits), local_eye, [shown.specular, shown.shininess], workers, buf);
        Some(idx)
    }

    /// The mesh as drawn for `shown`, through the scene's matrix.
    fn piece<'a>(&'a self, shown: &MeshInstance, table: &Matrix, pictures: &'a Slots<Stored>, extra_shades: Option<&'a [u8]>, extra_specs: Option<&'a [u8]>) -> Piece<'a> {
        // The mesh's points go through its placement, then the scene's matrix: both at once, as
        // one matrix.
        let placed = [shown.place[0], shown.place[1], shown.place[2], [0.0, 0.0, 0.0, 1.0]];
        let through = |row: &[f32; 4], part: usize| row[0] * placed[0][part] + row[1] * placed[1][part] + row[2] * placed[2][part] + row[3] * placed[3][part];
        let to_view = table.map(|row| [through(&row, 0), through(&row, 1), through(&row, 2), through(&row, 3)]);
        let shades = extra_shades.unwrap_or_else(|| self.shades.as_ref().filter(|_| shown.lit).map_or(&[][..], |(_, shades)| shades));
        let specs = extra_specs.unwrap_or_else(|| self.specs.as_ref().filter(|_| shown.lit && shown.specular > 0.0).map_or(&[][..], |(_, specs)| specs));
        let lines = self.edges.as_ref().filter(|_| !shown.edges.is_none()).map_or(&[][..], |edges| edges);
        let texture = shown.texture.and_then(|p| pictures.get(p.0)).map(|s| (&s.pixels[..], s.width, s.pixels.len() / s.width.max(1)));
        // A mesh with its own colours is hidden by a fully clear fill, as any is.
        let colors = if shown.fill.is_none() { &[][..] } else { &self.colors[..] };
        Piece { points: &self.points, colors, uvs: &self.uvs, texture, triangles: &self.triangles, shades, specs, lines, to_view, ink: shown.fill.0, edges: shown.edges.0, one_sided: shown.one_sided }
    }
}

/// Claims the next reusable shading buffer from `pool`.
fn pool_slot<'a>(pool: &'a mut Vec<Vec<u8>>, next: &mut usize) -> (usize, &'a mut Vec<u8>) {
    let idx = *next;
    *next += 1;
    if idx == pool.len() {
        pool.push(Vec::new());
    }
    (idx, &mut pool[idx])
}

#[cfg(test)]
mod tests {
    use super::Camera;
    use crate::color::Color;
    use crate::geom::Size;
    use crate::platform::LocalClipboard;
    use crate::surface::Surface;
    use crate::text::BuiltInFont;
    use crate::ui::Ui;

    #[test]
    fn textured_and_specular_3d_mesh_draws_distinct_texels_and_highlights() {
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 120.0, h: 120.0 }, 1.0);
        // 2×2 red/blue checkerboard texture.
        let tex = ui.add_picture(2, vec![0xffff_0000, 0xff00_00ff, 0xff00_00ff, 0xffff_0000]);
        let quad = ui.add_mesh(vec![[-1.0, -1.0, 0.0], [1.0, -1.0, 0.0], [1.0, 1.0, 0.0], [-1.0, 1.0, 0.0]], vec![[0, 1, 2], [0, 2, 3]]);
        ui.set_mesh_uvs(quad, vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
        let view = Camera::look_at([0.0, 0.0, -2.8], [0.0, 0.0, 0.0]).light_from([0.0, 0.0, -1.0]);

        ui.run(&mut |ui| {
            ui.el().grow().scene(&view, &[quad.filled(Color::WHITE).textured(tex).specular(0.45, 24.0)]).show();
        });
        let img = Surface::draw(&mut ui, 120);
        let red_px = img.pixels.iter().filter(|&&p| ((p >> 16) & 255) > ((p & 255) + 40)).count();
        let blue_px = img.pixels.iter().filter(|&&p| (p & 255) > (((p >> 16) & 255) + 40)).count();
        assert!(red_px > 200 && blue_px > 200, "expected both checkerboard colours, got red={red_px}, blue={blue_px}");
    }

    #[test]
    fn shared_mesh_instances_keep_distinct_per_instance_lighting() {
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 160.0, h: 80.0 }, 1.0);
        // Unit quad facing +Z; place two instances side by side — left facing the light (+Z),
        // right tilted 75° away so it must render significantly darker than the left one.
        let quad = ui.add_mesh(vec![[-0.8, -0.8, 0.0], [0.8, -0.8, 0.0], [0.8, 0.8, 0.0], [-0.8, 0.8, 0.0]], vec![[0, 1, 2], [0, 2, 3]]);
        let view = Camera::look_at([0.0, 0.0, 6.0], [0.0, 0.0, 0.0]).light_from([0.0, 0.0, 1.0]);
        let (s, c) = (75.0f32.to_radians()).sin_cos();
        let left = [[1.0, 0.0, 0.0, -1.5], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];
        let right = [[c, 0.0, s, 1.5], [0.0, 1.0, 0.0, 0.0], [-s, 0.0, c, 0.0]];
        ui.run(&mut |ui| {
            ui.el().grow().fill(Color::BLACK).scene(&view, &[quad.filled(Color::WHITE).transform(left), quad.filled(Color::WHITE).transform(right)]).show();
        });
        let img = Surface::draw(&mut ui, 80);
        let peak = |xs: std::ops::Range<usize>| xs.map(|x| img.pixels[40 * 160 + x] & 255).max().unwrap_or(0);
        let (left_luma, right_luma) = (peak(10..70), peak(90..150));
        assert!(left_luma > right_luma + 80, "shared mesh overwrote per-instance lighting: left={left_luma}, right={right_luma}");
    }
}
