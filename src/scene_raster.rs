//! Triangle rasterization: what scenes are drawn with. A million-triangle mesh draws in a few
//! milliseconds, on every core.
//!
//! The image is split into row bands. For each mesh, every core first projects a share of its
//! points, then bins a share of its triangles by the bands they touch; then each band is filled
//! by one core at a time, so no two ever write the same pixel, and the result is the same
//! whatever the core count. A pixel belongs to a triangle when its centre lies inside, and a
//! shared edge is computed identically for both triangles: neighbours leave no gap and never
//! both take a pixel.
use crate::color::{Blend as Ink, Color, div255};
use std::sync::atomic::{AtomicUsize, Ordering::AcqRel, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::sync::{Arc, Condvar, Mutex};

/// A 4×4 matrix: a point (with w = 1) is multiplied row by row.
pub(crate) type Matrix = [[f32; 4]; 4];

/// Below this many triangles and edges, waking other cores is not worth it on small surfaces.
const ALONE: usize = 6000;
/// Lower per-piece parallel threshold when rendering onto large high-DPI surfaces.
const ALONE_LARGE: usize = 1024;
/// The minimum rows per band: bands are what cores share out.
const BAND: usize = 16;
/// Beyond this distance in pixels, a corner is clipped to the guard band first: past it, an
/// edge's row crossing could no longer be computed to a fraction of a pixel.
const FAR_OUT: f32 = 30_000.0;
/// An outline is taken as this much nearer than its triangle, relative to its depth: so it
/// shows on its triangle and not through what is in front.
const LIFT: f32 = 0.002;

/// One mesh, transformed and coloured, ready to draw. (Every triangle corner and edge end is a
/// point index, and colours are per point or absent: the caller ensures that.)
#[derive(Clone, Copy)]
pub(crate) struct Piece<'a> {
    pub points: &'a [[f32; 3]],
    /// A colour per point (`0xAARRGGBB`), or none: then `ink` colours it all.
    pub colors: &'a [u32],
    /// Optional UV texture coordinates per point (`[u, v]` in `0..=1`), paired with `texture`.
    pub uvs: &'a [[f32; 2]],
    /// Optional texture `(pixels, width, height)` in `0xAARRGGBB`.
    pub texture: Option<(&'a [u32], usize, usize)>,
    pub triangles: &'a [[u32; 3]],
    /// Each triangle's brightness, 255 for full colour (see `shades_of`); empty for all full.
    pub shades: &'a [u8],
    /// Each triangle's Blinn-Phong specular highlight (`0..=255`); empty for none.
    pub specs: &'a [u8],
    /// The edges to outline, each once (see `edges_of`); empty for none.
    pub lines: &'a [[u32; 2]],
    /// From the mesh's own coordinates to clip space: x and y from -w (left, bottom) to w, z
    /// from 0 (nearest) to w (furthest).
    pub to_view: Matrix,
    /// The triangle fill (`0xAARRGGBB`); nothing if fully transparent.
    pub ink: u32,
    /// The outline colour.
    pub edges: u32,
    /// Only the side whose corners run clockwise shows (back-face culling).
    pub one_sided: bool,
}

/// Every edge of a mesh's triangles, once: for outlines. (Most edges are shared; drawn for both
/// triangles, one would show twice as strong as a rim edge.)
pub(crate) fn edges_of(triangles: &[[u32; 3]]) -> Vec<[u32; 2]> {
    let mut edges = Vec::with_capacity(triangles.len() * 3);
    for &[a, b, c] in triangles {
        for (from, to) in [(a, b), (b, c), (c, a)] {
            if from != to {
                edges.push((from.min(to) as u64) << 32 | from.max(to) as u64);
            }
        }
    }
    edges.sort_unstable();
    edges.dedup();
    edges.into_iter().map(|edge| [(edge >> 32) as u32, edge as u32]).collect()
}

/// Writes each triangle's brightness under light from `light` (a unit direction in mesh
/// coordinates) into `out`, reusing its allocation: 255 facing it, a third of that edge-on.
pub(crate) fn shades_into(points: &[[f32; 3]], triangles: &[[u32; 3]], light: [f32; 3], workers: usize, out: &mut Vec<u8>) {
    out.resize(triangles.len(), 0);
    let share = triangles.len().div_ceil(workers.max(1)).max(1);
    let shares = triangles.chunks(share).zip(out.chunks_mut(share));
    let some = |(triangles, shades): (&[[u32; 3]], &mut [u8])| triangles.iter().zip(shades).for_each(|(corners, shade)| *shade = shade_of(corners.map(|corner| points[corner as usize]), light));
    match triangles.len() < ALONE || workers < 2 {
        true => shares.for_each(some),
        false => std::thread::scope(|scope| shares.for_each(|share| drop(scope.spawn(move || some(share))))),
    }
}

/// Each triangle's brightness under light from `light` (convenience wrapper for tests).
#[cfg(test)]
pub(crate) fn shades_of(points: &[[f32; 3]], triangles: &[[u32; 3]], light: [f32; 3], workers: usize) -> Vec<u8> {
    let mut shades = Vec::new();
    shades_into(points, triangles, light, workers, &mut shades);
    shades
}

/// One triangle's brightness in that light.
fn shade_of([a, b, c]: [[f32; 3]; 3], light: [f32; 3]) -> u8 {
    let (u, v) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
    let up = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
    let long = (up[0] * up[0] + up[1] * up[1] + up[2] * up[2]).sqrt();
    let facing = if long > 0.0 { (up[0] * light[0] + up[1] * light[1] + up[2] * light[2]).abs() / long } else { 0.0 };
    (255.0 * (0.34 + 0.66 * facing.min(1.0))) as u8
}

/// Writes each triangle's Blinn-Phong specular highlight (`0..=255`) into `out`, reusing capacity.
/// `gloss` is `[strength, shininess]`.
pub(crate) fn specs_into(points: &[[f32; 3]], triangles: &[[u32; 3]], light: [f32; 3], eye: [f32; 3], gloss: [f32; 2], workers: usize, out: &mut Vec<u8>) {
    out.resize(triangles.len(), 0);
    let share = triangles.len().div_ceil(workers.max(1)).max(1);
    let shares = triangles.chunks(share).zip(out.chunks_mut(share));
    let some = |(tris, out): (&[[u32; 3]], &mut [u8])| {
        for (corners, slot) in tris.iter().zip(out) {
            *slot = spec_of(corners.map(|corner| points[corner as usize]), light, eye, gloss[0], gloss[1]);
        }
    };
    match triangles.len() < ALONE || workers < 2 {
        true => shares.for_each(some),
        false => std::thread::scope(|scope| shares.for_each(|share| drop(scope.spawn(move || some(share))))),
    }
}

/// One triangle's Blinn-Phong specular intensity (`0..=255`).
fn spec_of([a, b, c]: [[f32; 3]; 3], light: [f32; 3], eye: [f32; 3], strength: f32, shininess: f32) -> u8 {
    let (u, v) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
    let up = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
    let n_len = (up[0] * up[0] + up[1] * up[1] + up[2] * up[2]).sqrt();
    if n_len <= 0.0 {
        return 0;
    }
    let n = up.map(|p| p / n_len);
    let mid = [(a[0] + b[0] + c[0]) / 3.0, (a[1] + b[1] + c[1]) / 3.0, (a[2] + b[2] + c[2]) / 3.0];
    let to_eye = [eye[0] - mid[0], eye[1] - mid[1], eye[2] - mid[2]];
    let v_len = (to_eye[0] * to_eye[0] + to_eye[1] * to_eye[1] + to_eye[2] * to_eye[2]).sqrt();
    if v_len <= 0.0 {
        return 0;
    }
    let half = [light[0] + to_eye[0] / v_len, light[1] + to_eye[1] / v_len, light[2] + to_eye[2] / v_len];
    let h_len = (half[0] * half[0] + half[1] * half[1] + half[2] * half[2]).sqrt();
    if h_len <= 0.0 {
        return 0;
    }
    let ndh = ((n[0] * half[0] + n[1] * half[1] + n[2] * half[2]).abs() / h_len).min(1.0);
    (ndh.powf(shininess.max(1.0)) * strength.clamp(0.0, 2.0) * 255.0).min(255.0) as u8
}

/// What a core binned for the bands: the triangles and edges touching each, and those with a
/// vertex behind the eye or far outside the image, which are clipped.
#[derive(Default)]
struct Sorted {
    triangles: Vec<Vec<u32>>,
    cut: Vec<u32>,
    lines: Vec<Vec<u32>>,
    cut_lines: Vec<u32>,
}

/// One band of the image: its index, its rows from `top`, its height, and each pixel's depth.
struct Band<'a> {
    number: usize,
    top: usize,
    high: usize,
    pixels: &'a mut [u32],
    depth: &'a mut [f32],
}

/// A raw pointer shared across workers whose disjoint regions are separated by barriers.
struct SendPtr<T>(*mut T);
unsafe impl<T: Send> Send for SendPtr<T> {}
unsafe impl<T: Sync> Sync for SendPtr<T> {}
impl<T> Clone for SendPtr<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for SendPtr<T> {}

/// Type-erased worker task: function pointer and data pointer.
type Job = (fn(*const (), usize), usize);

/// Shared job state for reusable worker threads.
struct Dispatch {
    func: Option<Job>,
    round: usize,
    stop: bool,
}

/// Synchronisation between the caller and its worker threads.
struct Shared {
    state: Mutex<Dispatch>,
    wake: Condvar,
    done: Condvar,
    remaining: AtomicUsize,
}

/// Reusable worker threads kept between frames so drawing never spawns OS threads per frame.
#[derive(Default)]
struct Pool {
    shared: Option<Arc<Shared>>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

/// Waits for every worker of the current dispatch before the caller's stack frame ends.
struct RunGuard<'a>(&'a Shared);

impl Drop for RunGuard<'_> {
    fn drop(&mut self) {
        for _ in 0..2048 {
            if self.0.remaining.load(Acquire) == 0 {
                let mut state = self.0.state.lock().unwrap_or_else(|held| held.into_inner());
                state.func = None;
                return;
            }
            std::hint::spin_loop();
        }
        let mut state = self.0.state.lock().unwrap_or_else(|held| held.into_inner());
        while self.0.remaining.load(Acquire) > 0 {
            state = self.0.done.wait(state).unwrap_or_else(|held| held.into_inner());
        }
        state.func = None;
    }
}

impl Pool {
    /// Runs `work(worker)` for `worker` in `0..workers` (with `0` on the calling thread).
    fn run<F: Fn(usize) + Sync>(&mut self, workers: usize, work: F) {
        if workers <= 1 {
            work(0);
            return;
        }
        self.ensure(workers);
        fn call<F: Fn(usize) + Sync>(ptr: *const (), worker: usize) {
            unsafe { (&*ptr.cast::<F>())(worker) };
        }
        let shared = self.shared.as_ref().expect("pool initialized");
        shared.remaining.store(workers - 1, Release);
        let mut state = shared.state.lock().unwrap_or_else(|held| held.into_inner());
        state.func = Some((call::<F>, (&raw const work) as usize));
        state.round += 1;
        shared.wake.notify_all();
        drop(state);
        let _guard = RunGuard(shared);
        work(0);
    }

    fn ensure(&mut self, workers: usize) {
        if self.threads.len() == workers - 1 {
            return;
        }
        self.stop();
        let shared = Arc::new(Shared { state: Mutex::new(Dispatch { func: None, round: 0, stop: false }), wake: Condvar::new(), done: Condvar::new(), remaining: AtomicUsize::new(0) });
        self.threads = (1..workers)
            .map(|id| {
                let shared = Arc::clone(&shared);
                std::thread::spawn(move || worker_loop(shared, id))
            })
            .collect();
        self.shared = Some(shared);
    }

    fn stop(&mut self) {
        if let Some(shared) = self.shared.take() {
            let mut state = shared.state.lock().unwrap_or_else(|held| held.into_inner());
            state.stop = true;
            shared.wake.notify_all();
        }
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.stop();
    }
}

/// One persistent worker's loop: sleeps between frames, runs each dispatched task.
fn worker_loop(shared: Arc<Shared>, id: usize) {
    let mut seen = 0usize;
    while let Some((func, data)) = wait_job(&shared, &mut seen) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| func(data as *const (), id)));
        if shared.remaining.fetch_sub(1, AcqRel) == 1 {
            let _guard = shared.state.lock().unwrap_or_else(|held| held.into_inner());
            shared.done.notify_one();
        }
    }
}

fn wait_job(shared: &Shared, seen: &mut usize) -> Option<Job> {
    let mut state = shared.state.lock().unwrap_or_else(|held| held.into_inner());
    while !state.stop && state.round == *seen {
        state = shared.wake.wait(state).unwrap_or_else(|held| held.into_inner());
    }
    if state.stop {
        return None;
    }
    *seen = state.round;
    state.func
}

/// Fast spin-then-park barrier between phases within a frame.
struct Step {
    total: usize,
    arrived: AtomicUsize,
    phase: AtomicUsize,
    lock: Mutex<()>,
    wake: Condvar,
}

impl Step {
    fn new(total: usize) -> Self {
        Step { total, arrived: AtomicUsize::new(0), phase: AtomicUsize::new(0), lock: Mutex::new(()), wake: Condvar::new() }
    }

    fn wait(&self) {
        if self.total <= 1 {
            return;
        }
        let phase = self.phase.load(Acquire);
        if self.arrived.fetch_add(1, AcqRel) + 1 == self.total {
            self.arrived.store(0, Relaxed);
            let _guard = self.lock.lock().unwrap_or_else(|held| held.into_inner());
            self.phase.store(phase + 1, Release);
            self.wake.notify_all();
            return;
        }
        for _ in 0..2048 {
            if self.phase.load(Acquire) != phase {
                return;
            }
            std::hint::spin_loop();
        }
        let mut guard = self.lock.lock().unwrap_or_else(|held| held.into_inner());
        while self.phase.load(Acquire) == phase {
            guard = self.wake.wait(guard).unwrap_or_else(|held| held.into_inner());
        }
    }
}

/// The image a scene is drawn into, kept between draws.
#[derive(Default)]
pub(crate) struct Target {
    pub width: usize,
    pub height: usize,
    /// Rows of premultiplied `0xAARRGGBB`.
    pub pixels: Vec<u32>,
    depth: Vec<f32>,
    /// Every point of the mesh being drawn, projected: x and y in pixels, depth, and 1/w (0 for
    /// a point behind the eye, -1 for a point outside the guard band).
    shown: Vec<Corner>,
    sorted: Vec<Sorted>,
    next: Vec<AtomicUsize>,
    pool: Pool,
}

/// A projected triangle corner: x, y, depth, 1/w.
type Corner = [f32; 4];

/// A corner being clipped: its clip-space position before the perspective divide, and its
/// colour as blue, green, red and alpha.
type Loose = [f32; 8];

/// One draw of the image, as every working core sees it.
struct Frame<'a> {
    pieces: &'a [Piece<'a>],
    shown: SendPtr<Corner>,
    sorted: SendPtr<Sorted>,
    workers: usize,
    piece_alone: usize,
    pixels: SendPtr<u32>,
    depth: SendPtr<f32>,
    size: [usize; 2],
    /// Log2 of rows per band (`rows = 1 << shift`).
    shift: u32,
    bands: usize,
    ground: u32,
    needs_depth: bool,
    clear_in_first: bool,
    /// For clearing and for each mesh: the next unclaimed band.
    next: &'a [AtomicUsize],
    /// Where cores wait for each other between steps.
    step: Step,
}

impl Target {
    /// Redraws the image, `width` by `height` pixels: all `ground` (premultiplied, as stored),
    /// then the meshes in order, each depth-tested against what is there, on `workers` cores.
    pub fn render(&mut self, [width, height]: [usize; 2], ground: u32, pieces: &[Piece], workers: usize) {
        (self.width, self.height) = (width, height);
        self.pixels.resize(width * height, 0);
        let needs_depth = pieces.iter().any(|piece| !piece.triangles.is_empty() && (piece.ink >> 24 == 255 || !piece.colors.is_empty()));
        if needs_depth {
            self.depth.resize(width * height, 0.0);
        }
        if width == 0 || height == 0 {
            return;
        }
        let work: usize = pieces.iter().map(|piece| piece.triangles.len() + piece.lines.len()).sum();
        let piece_alone = if width * height >= 500_000 { ALONE_LARGE } else { ALONE };
        let any_parallel = pieces.iter().any(|piece| piece.triangles.len() + piece.lines.len() >= piece_alone);
        let workers = if !any_parallel && work < piece_alone && width * height < 500_000 { 1 } else { workers.max(1) };
        let points = pieces.iter().map(|piece| piece.points.len()).max().unwrap_or(0);
        self.shown.resize(points.max(self.shown.len()), [0.0; 4]);
        self.sorted.resize_with(workers.max(self.sorted.len()), Default::default);
        self.next.resize_with((pieces.len() + 1).max(self.next.len()), || AtomicUsize::new(0));
        for claim in &self.next[..=pieces.len()] {
            claim.store(0, Relaxed);
        }
        // Power-of-two band height keeps each band in L2 cache and turns band division into a shift.
        let shift = (height / 64).max(BAND).ilog2();
        let bands = height.div_ceil(1usize << shift);
        let first_alone = pieces.first().is_some_and(|piece| piece.triangles.len() + piece.lines.len() < piece_alone && workers > 1);
        let clear_in_first = !pieces.is_empty() && !first_alone;
        let frame = Frame {
            pieces,
            shown: SendPtr(self.shown.as_mut_ptr()),
            sorted: SendPtr(self.sorted.as_mut_ptr()),
            workers,
            piece_alone,
            pixels: SendPtr(self.pixels.as_mut_ptr()),
            depth: SendPtr(self.depth.as_mut_ptr()),
            size: [width, height],
            shift,
            bands,
            ground,
            needs_depth,
            clear_in_first,
            next: &self.next[..=pieces.len()],
            step: Step::new(workers),
        };
        let frame = &frame;
        self.pool.run(workers, |worker| frame.work(worker));
    }
}

impl Frame<'_> {
    /// One core's work: clears bands, then for each mesh projects a share of its points, bins a
    /// share of its triangles and fills bands, in step with the others.
    fn work(&self, worker: usize) {
        if !self.clear_in_first {
            self.each_band(0, |band| band.clear(self.ground, self.needs_depth));
            self.step.wait();
        }
        let last = self.pieces.len().saturating_sub(1);
        let mut prev_alone = false;
        for (number, piece) in self.pieces.iter().enumerate() {
            let tex_big = piece.texture.is_some() && self.size[0] * self.size[1] >= 500_000;
            let alone = (piece.triangles.len() + piece.lines.len() < self.piece_alone && !tex_big) || self.workers == 1;
            if !alone && prev_alone {
                self.step.wait();
            }
            if !alone || worker == 0 {
                self.draw_piece(number, piece, worker, alone, self.clear_in_first && number == 0);
            }
            if !alone && number < last {
                self.step.wait();
            }
            prev_alone = alone;
        }
    }

    /// Draws one mesh: wholly on core 0 when `alone`, or split across every core.
    fn draw_piece(&self, number: usize, piece: &Piece, worker: usize, alone: bool, clear: bool) {
        let (points, count) = (piece.points.len(), if alone { 1 } else { self.workers });
        let range = chunk_range(points, [worker, count]);
        let shown_mut = unsafe { std::slice::from_raw_parts_mut(self.shown.0.add(range.start), range.len()) };
        place(piece, range, self.size, shown_mut);
        if !alone {
            self.step.wait();
        }
        let shown = unsafe { std::slice::from_raw_parts(self.shown.0, points) };
        let sorted_mut = unsafe { &mut *self.sorted.0.add(worker) };
        sort(piece, shown, [worker, count], self.size, self.shift, self.bands, sorted_mut);
        if !alone {
            self.step.wait();
        }
        let sorted = unsafe { std::slice::from_raw_parts(self.sorted.0, count) };
        self.each_band(number + 1, |band| fill_band(piece, shown, sorted, self.size, band, clear, self.ground, self.needs_depth));
    }

    /// Claims step `step`'s unclaimed bands one after another, doing `work` on each.
    fn each_band(&self, step: usize, mut work: impl FnMut(&mut Band)) {
        let (wide, high_all, rows) = (self.size[0], self.size[1], 1usize << self.shift);
        loop {
            let number = self.next[step].fetch_add(1, Relaxed);
            if number >= self.bands {
                break;
            }
            let top = number * rows;
            let high = (high_all - top).min(rows);
            let offset = top * wide;
            let len = high * wide;
            let pixels = unsafe { std::slice::from_raw_parts_mut(self.pixels.0.add(offset), len) };
            let depth = if self.needs_depth { unsafe { std::slice::from_raw_parts_mut(self.depth.0.add(offset), len) } } else { &mut [] };
            let mut band = Band { number, top, high, pixels, depth };
            work(&mut band);
        }
    }
}

impl Band<'_> {
    /// Clears to the ground colour and (when needed) the far depth.
    fn clear(&mut self, ground: u32, needs_depth: bool) {
        self.pixels.fill(ground);
        if needs_depth {
            self.depth.fill(f32::INFINITY);
        }
    }
    /// The row after its last.
    #[inline]
    fn bottom(&self) -> usize {
        self.top + self.high
    }
}

/// A mesh point in clip space, before the perspective divide.
#[inline]
fn loose(piece: &Piece, point: u32) -> [f32; 4] {
    let ([x, y, z], [a, b, c, d]) = (piece.points[point as usize], &piece.to_view);
    let through = |row: &[f32; 4]| row[0] * x + row[1] * y + row[2] * z + row[3];
    [through(a), through(b), through(c), through(d)]
}

/// Projects some of a mesh's points, four at a time so the compiler emits SIMD instructions.
fn place(piece: &Piece, some: std::ops::Range<usize>, [wide, high]: [usize; 2], out: &mut [Corner]) {
    let (m, wide, high) = (piece.to_view, wide as f32, high as f32);
    let ((pts, rem_pts), (dsts, rem_dsts)) = (piece.points[some].as_chunks::<4>(), out.as_chunks_mut::<4>());
    for (p, dst) in pts.iter().zip(dsts) {
        place4(p, dst, &m, wide, high);
    }
    if !rem_pts.is_empty() {
        let (mut pad, mut tmp) = ([[0.0f32; 3]; 4], [[0.0f32; 4]; 4]);
        pad[..rem_pts.len()].copy_from_slice(rem_pts);
        place4(&pad, &mut tmp, &m, wide, high);
        rem_dsts.copy_from_slice(&tmp[..rem_pts.len()]);
    }
}

#[inline(always)]
fn place4(p: &[[f32; 3]; 4], dst: &mut [Corner; 4], m: &Matrix, wide: f32, high: f32) {
    let x = [p[0][0], p[1][0], p[2][0], p[3][0]];
    let y = [p[0][1], p[1][1], p[2][1], p[3][1]];
    let z = [p[0][2], p[1][2], p[2][2], p[3][2]];
    let row = |r: &[f32; 4]| [0, 1, 2, 3].map(|i| r[0] * x[i] + r[1] * y[i] + r[2] * z[i] + r[3]);
    let (cx, cy, cz, cw) = (row(&m[0]), row(&m[1]), row(&m[2]), row(&m[3]));
    let inv = [1.0 / cw[0], 1.0 / cw[1], 1.0 / cw[2], 1.0 / cw[3]];
    for i in 0..4 {
        let valid = cz[i] >= 0.0 && cw[i] > 0.0;
        let near = if valid { inv[i] } else { 0.0 };
        let sx = (cx[i] * near * 0.5 + 0.5) * wide;
        let sy = (0.5 - cy[i] * near * 0.5) * high;
        let sz = cz[i] * near;
        let in_guard = sx.abs() <= FAR_OUT && sy.abs() <= FAR_OUT && sz < f32::INFINITY;
        let w = if !valid {
            0.0
        } else if in_guard {
            near
        } else {
            -1.0
        };
        dst[i] = [sx, sy, sz, w];
    }
}

/// A point in front of the eye, projected into an image of that size.
#[inline]
fn on_screen(at: [f32; 4], [wide, high]: [f32; 2]) -> Corner {
    let near = 1.0 / at[3];
    [(at[0] * near * 0.5 + 0.5) * wide, (0.5 - at[1] * near * 0.5) * high, at[2] * near, near]
}

/// Bins one share of a mesh's triangles and edges (share `share[0]` of `share[1]`): for each
/// band, those touching it, by mesh index, in order.
fn sort(piece: &Piece, shown: &[Corner], share: [usize; 2], [wide, high]: [usize; 2], shift: u32, bands: usize, sorted: &mut Sorted) {
    let Sorted { triangles, cut, lines, cut_lines } = sorted;
    for lists in [&mut *triangles, &mut *lines] {
        lists.resize_with(bands.max(lists.len()), Vec::new);
        lists.iter_mut().for_each(Vec::clear);
    }
    cut.clear();
    cut_lines.clear();
    let size = [wide as i32, high as i32];
    if piece.ink >> 24 != 0 || !piece.colors.is_empty() {
        let range = chunk_range(piece.triangles.len(), share);
        sort_triangles(piece, shown, range, size, shift, triangles, cut);
    }
    if piece.edges >> 24 != 0 && !piece.lines.is_empty() {
        let range = chunk_range(piece.lines.len(), share);
        sort_lines(piece, shown, range, size, shift, lines, cut_lines);
    }
}

#[inline]
fn chunk_range(count: usize, share: [usize; 2]) -> std::ops::Range<usize> {
    let each = count.div_ceil(share[1]);
    (each * share[0]).min(count)..(each * (share[0] + 1)).min(count)
}

fn sort_triangles(piece: &Piece, shown: &[Corner], range: std::ops::Range<usize>, [wide, high]: [i32; 2], shift: u32, bins: &mut [Vec<u32>], cut: &mut Vec<u32>) {
    let one_sided = piece.one_sided;
    let mut out = BinBuf::new(bins);
    for (offset, &[ia, ib, ic]) in piece.triangles[range.clone()].iter().enumerate() {
        let number = (range.start + offset) as u32;
        let (a, b, c) = (shown[ia as usize], shown[ib as usize], shown[ic as usize]);
        if a[3].min(b[3]).min(c[3]) <= 0.0 {
            if a[3] != 0.0 || b[3] != 0.0 || c[3] != 0.0 {
                cut.push(number);
            }
            continue;
        }
        let (first, end) = (first_from(a[1].min(b[1]).min(c[1])).max(0), first_from(a[1].max(b[1]).max(c[1])).min(high));
        if first >= end {
            continue;
        }
        if first_from(a[0].min(b[0]).min(c[0])).max(0) >= first_from(a[0].max(b[0]).max(c[0])).min(wide) {
            continue;
        }
        if one_sided && (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]) <= 0.0 {
            continue;
        }
        out.push(first, end, shift, number);
    }
    out.flush();
}

fn sort_lines(piece: &Piece, shown: &[Corner], range: std::ops::Range<usize>, [wide, high]: [i32; 2], shift: u32, bins: &mut [Vec<u32>], cut: &mut Vec<u32>) {
    let mut out = BinBuf::new(bins);
    for (offset, &[ia, ib]) in piece.lines[range.clone()].iter().enumerate() {
        let number = (range.start + offset) as u32;
        let (a, b) = (shown[ia as usize], shown[ib as usize]);
        if a[3].min(b[3]) <= 0.0 {
            if a[3] != 0.0 || b[3] != 0.0 {
                cut.push(number);
            }
            continue;
        }
        let (ax, ay, bx, by) = (a[0], a[1], b[0], b[1]);
        let (min_x, max_x) = if ax <= bx { (ax, bx) } else { (bx, ax) };
        let (min_y, max_y) = if ay <= by { (ay, by) } else { (by, ay) };
        let (first, end) = if max_y - min_y > max_x - min_x {
            let (first, end) = (first_from(min_y).max(0), first_from(max_y).min(high));
            if first >= end || (first_from(min_x) - 1).max(0) >= (first_from(max_x) + 1).min(wide) {
                continue;
            }
            (first, end)
        } else {
            if first_from(min_x).max(0) >= first_from(max_x).min(wide) {
                continue;
            }
            let (first, end) = ((first_from(min_y) - 1).max(0), (first_from(max_y) + 1).min(high));
            if first >= end {
                continue;
            }
            (first, end)
        };
        out.push(first, end, shift, number);
    }
    out.flush();
}

/// Small stack buffer that coalesces consecutive pushes into the same band bin.
struct BinBuf<'a> {
    bins: &'a mut [Vec<u32>],
    buf: [u32; 32],
    len: usize,
    cur: usize,
}

impl<'a> BinBuf<'a> {
    fn new(bins: &'a mut [Vec<u32>]) -> Self {
        BinBuf { bins, buf: [0; 32], len: 0, cur: 0 }
    }
    #[inline(always)]
    fn push(&mut self, first: i32, end: i32, shift: u32, number: u32) {
        let (b0, b1) = (first as usize >> shift, (end as usize - 1) >> shift);
        if b0 == b1 {
            if b0 != self.cur || self.len == 32 {
                self.flush();
                self.cur = b0;
            }
            self.buf[self.len] = number;
            self.len += 1;
            return;
        }
        self.flush();
        for bin in &mut self.bins[b0..=b1] {
            bin.push(number);
        }
    }
    #[inline(always)]
    fn flush(&mut self) {
        if self.len > 0 {
            unsafe { self.bins.get_unchecked_mut(self.cur) }.extend_from_slice(&self.buf[..self.len]);
            self.len = 0;
        }
    }
}

/// Fills one band with everything binned for it, in mesh order: triangle fills first, then
/// outlines over them.
#[allow(clippy::too_many_arguments)]
fn fill_band(piece: &Piece, shown: &[Corner], sorted: &[Sorted], size: [usize; 2], rows: &mut Band, clear: bool, ground: u32, needs_depth: bool) {
    if clear {
        rows.clear(ground, needs_depth);
    }
    let wide = size[0];
    let shaded = piece.shades.len() >= piece.triangles.len();
    let has_spec = piece.specs.len() >= piece.triangles.len();
    if let Some(tex) = piece.texture.filter(|_| !piece.uvs.is_empty() && piece.ink >> 24 != 0) {
        each_tri(sorted, rows.number, |number| whole_textured(piece, number, shown, tex, wide, rows));
    } else if !piece.colors.is_empty() {
        each_tri(sorted, rows.number, |number| whole_blend(piece, number, shown, wide, rows));
    } else if piece.ink >> 24 == 255 && shaded && !has_spec {
        each_tri(sorted, rows.number, |number| whole_solid::<true>(piece, number, shown, wide, rows));
    } else if piece.ink >> 24 == 255 && !has_spec {
        each_tri(sorted, rows.number, |number| whole_solid::<false>(piece, number, shown, wide, rows));
    } else if piece.ink >> 24 == 255 {
        each_tri(sorted, rows.number, |number| whole_solid_spec(piece, number, shown, wide, rows));
    } else if piece.ink >> 24 != 0 {
        each_tri(sorted, rows.number, |number| whole_sheer(piece, number, shown, wide, rows, needs_depth));
    }
    for part in sorted {
        part.cut.iter().for_each(|&number| cut_to_fit(piece, number, size, rows, needs_depth));
    }
    if piece.edges >> 24 != 0 {
        let ink = Ink::new(Color(piece.edges));
        match (needs_depth, ink.is_solid()) {
            (true, true) => draw_lines::<true, true>(piece, shown, sorted, size, ink, rows),
            (true, false) => draw_lines::<true, false>(piece, shown, sorted, size, ink, rows),
            (false, true) => draw_lines::<false, true>(piece, shown, sorted, size, ink, rows),
            (false, false) => draw_lines::<false, false>(piece, shown, sorted, size, ink, rows),
        }
    }
}

#[inline(always)]
fn each_tri(sorted: &[Sorted], band: usize, mut work: impl FnMut(u32)) {
    for part in sorted {
        for &number in &part.triangles[band] {
            work(number);
        }
    }
}

/// Draws all binned and clipped outlines for one band, specialized for depth testing and opacity.
fn draw_lines<const DEPTH: bool, const OPAQUE: bool>(piece: &Piece, shown: &[Corner], sorted: &[Sorted], size: [usize; 2], ink: Ink, rows: &mut Band) {
    let wide = size[0];
    for part in sorted {
        for &number in &part.lines[rows.number] {
            let [ia, ib] = unsafe { *piece.lines.get_unchecked(number as usize) };
            let (a, b) = unsafe { (*shown.get_unchecked(ia as usize), *shown.get_unchecked(ib as usize)) };
            line::<DEPTH, OPAQUE>(a, b, ink, wide, rows);
        }
    }
    for part in sorted {
        part.cut_lines.iter().for_each(|&number| cut_outline::<DEPTH, OPAQUE>(piece, number, size, ink, rows));
    }
}

/// Twice a triangle's signed screen area, if it shows: its winding says which side faces the
/// eye, and zero area means seen edge-on.
#[inline]
fn facing(at: &[Corner; 3], one_sided: bool) -> Option<f32> {
    let turn = (at[1][0] - at[0][0]) * (at[2][1] - at[0][1]) - (at[2][0] - at[0][0]) * (at[1][1] - at[0][1]);
    (turn != 0.0 && !(one_sided && turn < 0.0)).then_some(turn)
}

#[inline(always)]
fn tri_at(piece: &Piece, number: u32, shown: &[Corner]) -> ([u32; 3], [Corner; 3]) {
    let [a, b, c] = unsafe { *piece.triangles.get_unchecked(number as usize) };
    ([a, b, c], unsafe { [*shown.get_unchecked(a as usize), *shown.get_unchecked(b as usize), *shown.get_unchecked(c as usize)] })
}

/// Fills one unclipped opaque triangle of the mesh.
#[inline]
fn whole_solid<const SHADED: bool>(piece: &Piece, number: u32, shown: &[Corner], wide: usize, rows: &mut Band) {
    let (_, at) = tri_at(piece, number, shown);
    fill_solid(at, || if SHADED { dimmed(piece.ink, unsafe { *piece.shades.get_unchecked(number as usize) } as u32 + 1) } else { piece.ink }, wide, rows);
}

/// Fills one unclipped opaque triangle of the mesh with specular highlight.
#[inline]
fn whole_solid_spec(piece: &Piece, number: u32, shown: &[Corner], wide: usize, rows: &mut Band) {
    let (_, at) = tri_at(piece, number, shown);
    fill_solid(at, || shaded_ink(piece, number), wide, rows);
}

/// Fills one unclipped textured triangle of the mesh (perspective-correct UVs + lighting).
#[inline]
fn whole_textured(piece: &Piece, number: u32, shown: &[Corner], tex: (&[u32], usize, usize), wide: usize, rows: &mut Band) {
    let ([a, b, c], at) = tri_at(piece, number, shown);
    let uvs = [piece.uvs[a as usize], piece.uvs[b as usize], piece.uvs[c as usize]];
    let shade = piece.shades.get(number as usize).map_or(256, |shade| *shade as u32 + 1);
    let spec = piece.specs.get(number as usize).copied().unwrap_or(0) as u32;
    fill_textured(at, uvs, tex, shade, spec, wide, rows);
}

/// Fills one unclipped translucent triangle of the mesh.
#[inline]
fn whole_sheer(piece: &Piece, number: u32, shown: &[Corner], wide: usize, rows: &mut Band, needs_depth: bool) {
    let (_, at) = tri_at(piece, number, shown);
    fill_sheer(at, || shaded_ink(piece, number), wide, rows, needs_depth);
}

/// Fills one unclipped per-corner coloured triangle of the mesh.
#[inline]
fn whole_blend(piece: &Piece, number: u32, shown: &[Corner], wide: usize, rows: &mut Band) {
    let ([a, b, c], at) = tri_at(piece, number, shown);
    let colors = || {
        let shade = piece.shades.get(number as usize).map_or(256, |shade| *shade as u32 + 1);
        let spec = piece.specs.get(number as usize).copied().unwrap_or(0) as u32;
        [add_spec(dimmed(piece.colors[a as usize], shade), spec), add_spec(dimmed(piece.colors[b as usize], shade), spec), add_spec(dimmed(piece.colors[c as usize], shade), spec)]
    };
    fill_blend(at, colors, wide, rows);
}

/// Single-colour fill shaded by triangle `number`'s brightness and specular highlight.
#[inline(always)]
fn shaded_ink(piece: &Piece, number: u32) -> u32 {
    let shade = piece.shades.get(number as usize).map_or(256, |shade| *shade as u32 + 1);
    let spec = piece.specs.get(number as usize).copied().unwrap_or(0) as u32;
    add_spec(dimmed(piece.ink, shade), spec)
}

/// Saturating-adds white specular highlight `spec` (`0..=255`) to R, G and B, preserving alpha.
#[inline(always)]
fn add_spec(color: u32, spec: u32) -> u32 {
    if spec == 0 {
        return color;
    }
    let r = ((color >> 16 & 255) + spec).min(255);
    let g = ((color >> 8 & 255) + spec).min(255);
    let b = ((color & 255) + spec).min(255);
    (color & 0xff00_0000) | r << 16 | g << 8 | b
}

/// A colour with red, green and blue scaled by `shade`/256.
#[inline(always)]
fn dimmed(color: u32, shade: u32) -> u32 {
    let (both, green) = (((color & 0x00ff_00ff) * shade) >> 8 & 0x00ff_00ff, ((color & 0xff00) * shade) >> 8 & 0xff00);
    color & 0xff00_0000 | both | green
}

/// Pixel `n`'s centre is at `n + 0.5`: the first whose centre is not before `at`. (Truncation,
/// which is all the processor does natively, plus one where that fell short.)
#[inline(always)]
fn first_from(at: f32) -> i32 {
    let (at, cut) = (at - 0.5, (at - 0.5) as i32);
    cut + (at > cut as f32) as i32
}

/// A value linear across a triangle (depth, a colour channel): its value at the image's origin,
/// and its step per pixel across and down.
#[derive(Clone, Copy)]
struct Even {
    at: f32,
    across: f32,
    down: f32,
}

impl Even {
    /// From its values at the three corners. `per` is one over twice the area.
    #[inline]
    fn of(at: &[Corner; 3], values: [f32; 3], per: f32) -> Even {
        let (ab, ac) = (values[1] - values[0], values[2] - values[0]);
        let across = (ab * (at[2][1] - at[0][1]) - ac * (at[1][1] - at[0][1])) * per;
        let down = (ac * (at[1][0] - at[0][0]) - ab * (at[2][0] - at[0][0])) * per;
        Even { at: values[0] - at[0][0] * across - at[0][1] * down, across, down }
    }
    /// From pre-scaled edge derivatives `[dy2*per, -dy1*per, -dx2*per, dx1*per]`.
    #[inline]
    fn from_basis(x0: f32, y0: f32, basis: [f32; 4], values: [f32; 3]) -> Even {
        let (ab, ac) = (values[1] - values[0], values[2] - values[0]);
        let across = ab * basis[0] + ac * basis[1];
        let down = ab * basis[2] + ac * basis[3];
        Even { at: values[0] - x0 * across - y0 * down, across, down }
    }
    /// Its value at the centre of the pixel in that column and row.
    #[inline(always)]
    fn in_pixel(&self, column: f32, row: f32) -> f32 {
        self.at + (column + 0.5) * self.across + (row + 0.5) * self.down
    }
}

/// A triangle's corners top down: of two equally high, the left first.
#[inline(always)]
fn top_down(mut at: [Corner; 3]) -> [Corner; 3] {
    let before = |a: &Corner, b: &Corner| a[1] < b[1] || a[1] == b[1] && a[0] < b[0];
    if before(&at[1], &at[0]) {
        at.swap(0, 1);
    }
    if before(&at[2], &at[1]) {
        at.swap(1, 2);
    }
    if before(&at[1], &at[0]) {
        at.swap(0, 1);
    }
    at
}

/// A triangle edge, from its upper corner down: its start and its x step per pixel down.
#[derive(Clone, Copy)]
struct Edge {
    from: [f32; 2],
    lean: f32,
}

impl Edge {
    #[inline(always)]
    fn of(from: &Corner, to: &Corner) -> Self {
        Edge { from: [from[0], from[1]], lean: (to[0] - from[0]) / (to[1] - from[1]) }
    }
    #[inline(always)]
    fn crossing(&self, down: f32) -> f32 {
        self.from[0] + (down - self.from[1]) * self.lean
    }
}

/// Scans a triangle's horizontal spans in this band top-down, invoking `draw(row, line, from, to,
/// rows)` for each non-empty span. Returning `false` stops scanning (e.g. a zero-area triangle).
#[inline(always)]
fn scan_tri(at: [Corner; 3], wide: usize, rows: &mut Band, mut draw: impl FnMut(i32, usize, usize, usize, &mut Band) -> bool) {
    let [top, middle, bottom] = top_down(at);
    let (first, end) = (first_from(top[1]).max(rows.top as i32), first_from(bottom[1]).min(rows.bottom() as i32));
    if first >= end {
        return;
    }
    let mid = first_from(middle[1]).clamp(first, end);
    let long = Edge::of(&top, &bottom);
    if first < mid {
        let short = Edge::of(&top, &middle);
        let (left, right) = if long.lean < short.lean { (long, short) } else { (short, long) };
        if !scan_half(left, right, first..mid, wide, rows, &mut draw) {
            return;
        }
    }
    if mid < end {
        let short = Edge::of(&middle, &bottom);
        let (left, right) = if long.lean > short.lean { (long, short) } else { (short, long) };
        scan_half(left, right, mid..end, wide, rows, &mut draw);
    }
}

#[inline(always)]
fn scan_half(left: Edge, right: Edge, span: std::ops::Range<i32>, wide: usize, rows: &mut Band, draw: &mut impl FnMut(i32, usize, usize, usize, &mut Band) -> bool) -> bool {
    let (mut line, wide_i) = ((span.start as usize - rows.top) * wide, wide as i32);
    for row in span {
        let level = row as f32 + 0.5;
        let (from, to) = (first_from(left.crossing(level)).max(0), first_from(right.crossing(level)).min(wide_i));
        if from < to && !draw(row, line, from as usize, to as usize, rows) {
            return false;
        }
        line += wide;
    }
    true
}

/// Lazily builds a triangle's depth plane on its first covered span; `None` if zero-area.
#[inline(always)]
fn depth_plane(at: &[Corner; 3], plane: &mut Option<Even>) -> Option<Even> {
    if let Some(deep) = *plane {
        return Some(deep);
    }
    let turn = (at[1][0] - at[0][0]) * (at[2][1] - at[0][1]) - (at[2][0] - at[0][0]) * (at[1][1] - at[0][1]);
    if turn == 0.0 {
        return None;
    }
    let deep = Even::of(at, [at[0][2], at[1][2], at[2][2]], 1.0 / turn);
    *plane = Some(deep);
    Some(deep)
}

/// Fills an opaque single-colour triangle in this band.
fn fill_solid(at: [Corner; 3], ink: impl FnOnce() -> u32, wide: usize, rows: &mut Band) {
    let min_z = at[0][2].min(at[1][2]).min(at[2][2]);
    let (mut plane, mut colour, mut ink) = (None, 0u32, Some(ink));
    scan_tri(at, wide, rows, |row, line, from, to, rows| {
        if from + 1 == to && plane.is_none() && min_z >= unsafe { *rows.depth.get_unchecked(line + from) } {
            return true;
        }
        let fresh = plane.is_none();
        let Some(deep) = depth_plane(&at, &mut plane) else { return false };
        if fresh {
            colour = ink.take().expect("once")();
        }
        let start = deep.in_pixel(from as f32, row as f32);
        solid(unsafe { rows.pixels.get_unchecked_mut(line + from..line + to) }, unsafe { rows.depth.get_unchecked_mut(line + from..line + to) }, start, deep.across, colour);
        true
    });
}

/// Fills a translucent single-colour triangle in this band.
fn fill_sheer(at: [Corner; 3], ink: impl FnOnce() -> u32, wide: usize, rows: &mut Band, needs_depth: bool) {
    let (mut style, mut plane, mut ink) = (None, None, Some(ink));
    scan_tri(at, wide, rows, |row, line, from, to, rows| {
        let style = *style.get_or_insert_with(|| Ink::new(Color(ink.take().expect("once")())));
        let pixels = unsafe { rows.pixels.get_unchecked_mut(line + from..line + to) };
        if needs_depth {
            let Some(deep) = depth_plane(&at, &mut plane) else { return false };
            sheer(pixels, unsafe { rows.depth.get_unchecked(line + from..line + to) }, deep.in_pixel(from as f32, row as f32), deep.across, style);
        } else {
            style.span(pixels);
        }
        true
    });
}

/// Fills a per-corner coloured triangle in this band.
fn fill_blend(at: [Corner; 3], colors: impl FnOnce() -> [u32; 3], wide: usize, rows: &mut Band) {
    let min_z = at[0][2].min(at[1][2]).min(at[2][2]);
    let (mut planes, mut colors) = (None, Some(colors));
    scan_tri(at, wide, rows, |row, line, from, to, rows| {
        if from + 1 == to && planes.is_none() && min_z >= unsafe { *rows.depth.get_unchecked(line + from) } {
            return true;
        }
        if planes.is_none() {
            let Some(ready) = blend_planes(&at, colors.take().expect("once")()) else { return false };
            planes = Some(ready);
        }
        let (deep, blend) = planes.as_ref().expect("ready");
        let start = deep.in_pixel(from as f32, row as f32);
        let pixels = unsafe { rows.pixels.get_unchecked_mut(line + from..line + to) };
        let depth = unsafe { rows.depth.get_unchecked_mut(line + from..line + to) };
        if blend.solid {
            blend.row::<true>(pixels, depth, [start, deep.across], [from as f32, row as f32]);
        } else {
            blend.row::<false>(pixels, depth, [start, deep.across], [from as f32, row as f32]);
        }
        true
    });
}

/// Depth and colour planes of a per-corner coloured triangle, sharing its edge basis.
fn blend_planes(at: &[Corner; 3], colors: [u32; 3]) -> Option<(Even, Blend)> {
    let (dx1, dy1) = (at[1][0] - at[0][0], at[1][1] - at[0][1]);
    let (dx2, dy2) = (at[2][0] - at[0][0], at[2][1] - at[0][1]);
    let turn = dx1 * dy2 - dx2 * dy1;
    if turn == 0.0 {
        return None;
    }
    let per = 1.0 / turn;
    let basis = [dy2 * per, -dy1 * per, -dx2 * per, dx1 * per];
    let (x0, y0) = (at[0][0], at[0][1]);
    let deep = Even::from_basis(x0, y0, basis, [at[0][2], at[1][2], at[2][2]]);
    let part = |shift: u32| Even::from_basis(x0, y0, basis, [0, 1, 2].map(|corner| (colors[corner] >> shift & 255) as f32 * at[corner][3]));
    let near = Even::from_basis(x0, y0, basis, [at[0][3], at[1][3], at[2][3]]);
    let solid = colors[0] >> 24 == 255 && colors[1] >> 24 == 255 && colors[2] >> 24 == 255;
    let alpha = if solid { Even { at: 0.0, across: 0.0, down: 0.0 } } else { part(24) };
    Some((deep, Blend { parts: [part(0), part(8), part(16), alpha, near], solid }))
}

/// Perspective-correct textured triangle rasterizer with diffuse shade and specular highlight.
fn fill_textured(at: [Corner; 3], uvs: [[f32; 2]; 3], (tex, tw, th): (&[u32], usize, usize), shade: u32, spec: u32, wide: usize, rows: &mut Band) {
    if tw == 0 || th == 0 {
        return;
    }
    let (dx1, dy1) = (at[1][0] - at[0][0], at[1][1] - at[0][1]);
    let (dx2, dy2) = (at[2][0] - at[0][0], at[2][1] - at[0][1]);
    let turn = dx1 * dy2 - dx2 * dy1;
    if turn == 0.0 {
        return;
    }
    let per = 1.0 / turn;
    let basis = [dy2 * per, -dy1 * per, -dx2 * per, dx1 * per];
    let (x0, y0) = (at[0][0], at[0][1]);
    let deep = Even::from_basis(x0, y0, basis, [at[0][2], at[1][2], at[2][2]]);
    let pu = Even::from_basis(x0, y0, basis, [0, 1, 2].map(|c| uvs[c][0] * at[c][3]));
    let pv = Even::from_basis(x0, y0, basis, [0, 1, 2].map(|c| uvs[c][1] * at[c][3]));
    let pw = Even::from_basis(x0, y0, basis, [at[0][3], at[1][3], at[2][3]]);
    let (tw_f, th_f) = (tw as f32, th as f32);
    scan_tri(at, wide, rows, |row, line, from, to, rows| {
        let (x, y) = (from as f32, row as f32);
        let (mut z, mut u, mut v, mut w) = (deep.in_pixel(x, y), pu.in_pixel(x, y), pv.in_pixel(x, y), pw.in_pixel(x, y));
        let pixels = unsafe { rows.pixels.get_unchecked_mut(line + from..line + to) };
        let depth = unsafe { rows.depth.get_unchecked_mut(line + from..line + to) };
        draw_tex_span(pixels, depth, (tex, tw, th, tw_f, th_f), shade, spec, (&mut z, deep.across), (&mut u, pu.across), (&mut v, pv.across), (&mut w, pw.across));
        true
    });
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn draw_tex_span(
    pixels: &mut [u32],
    depth: &mut [f32],
    (tex, tw, th, tw_f, th_f): (&[u32], usize, usize, f32, f32),
    shade: u32,
    spec: u32,
    (z, dz): (&mut f32, f32),
    (u, du): (&mut f32, f32),
    (v, dv): (&mut f32, f32),
    (w, dw): (&mut f32, f32),
) {
    // 16-pixel affine sub-spans cut per-pixel float divisions by 16× while staying perspective-accurate.
    const SUB: usize = 16;
    let mut off = 0usize;
    let len = pixels.len();
    while off < len {
        let n = (len - off).min(SUB);
        let (u0, v0) = uv_at(*u, *v, *w);
        let nf = n as f32;
        let (un, vn, wn) = (*u + du * nf, *v + dv * nf, *w + dw * nf);
        let (u1, v1) = uv_at(un, vn, wn);
        let (step_u, step_v) = ((u1 - u0) / nf, (v1 - v0) / nf);
        let (mut cu, mut cv) = (u0, v0);
        for (pixel, kept) in pixels[off..off + n].iter_mut().zip(&mut depth[off..off + n]) {
            if *z < *kept {
                put_texel(pixel, kept, *z, tex, (tw, th, tw_f, th_f), (cu, cv), shade, spec);
            }
            (*z, cu, cv) = (*z + dz, cu + step_u, cv + step_v);
        }
        (*u, *v, *w) = (un, vn, wn);
        off += n;
    }
}

#[inline(always)]
fn uv_at(u: f32, v: f32, w: f32) -> (f32, f32) {
    let inv = if w > 0.0 { 1.0 / w } else { 0.0 };
    (u * inv, v * inv)
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn put_texel(pixel: &mut u32, kept: &mut f32, z: f32, tex: &[u32], (tw, th, tw_f, th_f): (usize, usize, f32, f32), (u, v): (f32, f32), shade: u32, spec: u32) {
    let tx = (((u - u.floor()) * tw_f) as usize).min(tw - 1);
    let ty = (((v - v.floor()) * th_f) as usize).min(th - 1);
    let texel = unsafe { *tex.get_unchecked(ty * tw + tx) };
    if texel >> 24 == 0 {
        return;
    }
    let lit = if shade == 255 && spec == 0 { texel } else { add_spec(dimmed(texel, shade), spec) };
    if lit >> 24 == 255 {
        (*pixel, *kept) = (lit, z);
    } else {
        *pixel = Color(lit).over(*pixel, 255);
    }
}

/// A row span in one opaque colour: written where nothing nearer is, updating depth.
#[inline(always)]
fn solid(pixels: &mut [u32], depth: &mut [f32], mut deep: f32, step: f32, ink: u32) {
    for (pixel, kept) in pixels.iter_mut().zip(depth) {
        if deep < *kept {
            (*pixel, *kept) = (ink, deep);
        }
        deep += step;
    }
}

/// A row span in a translucent colour: blended over what is there, where nothing nearer is. (It
/// does not write depth.)
#[inline]
fn sheer(pixels: &mut [u32], depth: &[f32], mut deep: f32, step: f32, ink: Ink) {
    let a = ink.alpha();
    for (pixel, &kept) in pixels.iter_mut().zip(depth) {
        if deep < kept {
            *pixel = ink.mix(*pixel, a);
        }
        deep += step;
    }
}

/// Per-corner colours interpolated over the triangle itself, not its projection: a far corner's
/// colour covers less of the image than a near one's. So each channel is kept divided by w,
/// with 1/w beside it, both of which are linear in screen space.
struct Blend {
    /// Blue, green, red and alpha, each over w; and 1/w.
    parts: [Even; 5],
    /// Every corner is opaque: so is everything between.
    solid: bool,
}

impl Blend {
    /// A row span, from the pixel at column and row `first`, specialized on full opacity.
    fn row<const SOLID: bool>(&self, pixels: &mut [u32], depth: &mut [f32], [mut deep, step]: [f32; 2], first: [f32; 2]) {
        let [blue, green, red, solid, near] = &self.parts;
        let (mut b, mut g, mut r, mut w) = (blue.in_pixel(first[0], first[1]), green.in_pixel(first[0], first[1]), red.in_pixel(first[0], first[1]), near.in_pixel(first[0], first[1]));
        if SOLID {
            let mut off = 0usize;
            let len = pixels.len();
            while off < len {
                let n = (len - off).min(16);
                let nf = n as f32;
                let (bn, gn, rn, wn) = (b + blue.across * nf, g + green.across * nf, r + red.across * nf, w + near.across * nf);
                let (f0, f1) = (1.0 / w, 1.0 / wn);
                let (r0, g0, b0) = (r * f0, g * f0, b * f0);
                let (dr, dg, db) = ((rn * f1 - r0) / nf, (gn * f1 - g0) / nf, (bn * f1 - b0) / nf);
                solid_subspan(&mut pixels[off..off + n], &mut depth[off..off + n], (&mut deep, step), [r0, g0, b0], [dr, dg, db]);
                (b, g, r, w) = (bn, gn, rn, wn);
                off += n;
            }
            return;
        }
        let mut a = solid.in_pixel(first[0], first[1]);
        for (pixel, kept) in pixels.iter_mut().zip(depth) {
            if deep < *kept {
                let far = 1.0 / w;
                let rgb = ((r * far).clamp(0.0, 255.0) as u32) << 16 | ((g * far).clamp(0.0, 255.0) as u32) << 8 | (b * far).clamp(0.0, 255.0) as u32;
                *pixel = Color(((a * far).clamp(0.0, 255.0) as u32) << 24 | rgb).over(*pixel, 255);
            }
            deep += step;
            (b, g, r, w, a) = (b + blue.across, g + green.across, r + red.across, w + near.across, a + solid.across);
        }
    }
}

/// Fills up to 16 opaque Gouraud-interpolated pixels with zero per-pixel float divisions.
#[inline(always)]
fn solid_subspan(pixels: &mut [u32], depth: &mut [f32], (deep, step): (&mut f32, f32), [mut r, mut g, mut b]: [f32; 3], [dr, dg, db]: [f32; 3]) {
    for (pixel, kept) in pixels.iter_mut().zip(depth) {
        if *deep < *kept {
            let rgb = (r.clamp(0.0, 255.0) as u32) << 16 | (g.clamp(0.0, 255.0) as u32) << 8 | b.clamp(0.0, 255.0) as u32;
            (*pixel, *kept) = (0xff00_0000 | rgb, *deep);
        }
        (*deep, r, g, b) = (*deep + step, r + dr, g + dg, b + db);
    }
}

/// An antialiased one-pixel line between two points, a little nearer than its ends: it shows on
/// the triangles it borders.
#[inline]
fn line<const DEPTH: bool, const OPAQUE: bool>(from: Corner, to: Corner, ink: Ink, wide: usize, rows: &mut Band) {
    if (to[1] - from[1]).abs() > (to[0] - from[0]).abs() {
        let (from, to) = if from[1] <= to[1] { (from, to) } else { (to, from) };
        line_steep::<DEPTH, OPAQUE>(from, to, ink, wide, rows);
    } else {
        let (from, to) = if from[0] <= to[0] { (from, to) } else { (to, from) };
        line_shallow::<DEPTH, OPAQUE>(from, to, ink, wide, rows);
    }
}

/// Converts a float coordinate to 24-bit fixed point (floor), once per line.
#[inline(always)]
fn to_fp24(v: f32) -> i64 {
    ((v * 16_777_216.0) as i64) - (v < 0.0) as i64
}

/// Blends an interior pixel pair using fixed-point fractional coverage (`frac` in `0..2^24`).
#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn put_pair_fp<const DEPTH: bool, const OPAQUE: bool>(pixels: &mut [u32], depth: &[f32], at0: usize, at1: usize, frac: u64, deep: f32, ink: Ink) {
    let (a0, a1) = pair_alphas::<OPAQUE>(frac, ink.alpha());
    if !DEPTH || deep < unsafe { *depth.get_unchecked(at0) } {
        let p = unsafe { pixels.get_unchecked_mut(at0) };
        *p = if OPAQUE && a0 == 255 { ink.fill() } else { ink.mix(*p, a0) };
    }
    if !DEPTH || deep < unsafe { *depth.get_unchecked(at1) } {
        let p = unsafe { pixels.get_unchecked_mut(at1) };
        *p = ink.mix(*p, a1);
    }
}

#[inline(always)]
fn pair_alphas<const OPAQUE: bool>(frac: u64, alpha: u32) -> (u32, u32) {
    if OPAQUE {
        let c = ((frac * 255) >> 24) as u32;
        (255 - c, c)
    } else {
        ((((0x100_0000 - frac) * alpha as u64) >> 24) as u32, ((frac * alpha as u64) >> 24) as u32)
    }
}

#[inline]
fn line_steep<const DEPTH: bool, const OPAQUE: bool>(from: Corner, to: Corner, ink: Ink, wide: usize, rows: &mut Band) {
    let long = to[1] - from[1];
    if long <= 0.0 {
        return;
    }
    let (first, end) = (first_from(from[1]).max(rows.top as i32), first_from(to[1]).min(rows.bottom() as i32));
    if first >= end {
        return;
    }
    let inv = 1.0 / long;
    let slope = (to[0] - from[0]) * inv;
    let gone0 = first as f32 + 0.5 - from[1];
    let mut fp = to_fp24(from[0] + gone0 * slope - 0.5);
    let fp_step = (slope * 16_777_216.0) as i64;
    let (mut deep, dstep) = if DEPTH {
        let dstep = (to[2] - from[2]) * inv * (1.0 + LIFT);
        (from[2] * (1.0 + LIFT) - (LIFT + 1e-6) + gone0 * dstep, dstep)
    } else {
        (0.0, 0.0)
    };
    let wide_m1 = wide - 1;
    let mut row_off = (first as usize - rows.top) * wide;
    for _ in first..end {
        let (low, frac) = ((fp >> 24) as i32, fp as u64 & 0xff_ffff);
        if (low as usize) < wide_m1 {
            let at = row_off + low as usize;
            put_pair_fp::<DEPTH, OPAQUE>(rows.pixels, rows.depth, at, at + 1, frac, deep, ink);
        } else {
            let cover = ((frac * 255) >> 24) as u32;
            put_checked::<DEPTH, OPAQUE>(rows.pixels, rows.depth, ((low as usize) < wide).then(|| row_off + low as usize), deep, ink, 255 - cover);
            put_checked::<DEPTH, OPAQUE>(rows.pixels, rows.depth, (((low + 1) as usize) < wide).then(|| row_off + (low + 1) as usize), deep, ink, cover);
        }
        fp += fp_step;
        if DEPTH {
            deep += dstep;
        }
        row_off += wide;
    }
}

#[inline]
fn line_shallow<const DEPTH: bool, const OPAQUE: bool>(from: Corner, to: Corner, ink: Ink, wide: usize, rows: &mut Band) {
    let long = to[0] - from[0];
    if long <= 0.0 {
        return;
    }
    let (mut first, mut end) = (first_from(from[0]).max(0), first_from(to[0]).min(wide as i32));
    if first >= end {
        return;
    }
    let inv = 1.0 / long;
    let slope = (to[1] - from[1]) * inv;
    let (top, bottom) = (rows.top as i32, rows.bottom() as i32);
    if end - first > 4 && slope != 0.0 && (from[1].min(to[1]) < top as f32 || from[1].max(to[1]) > bottom as f32) {
        let inv_slope = 1.0 / slope;
        let (enters, leaves) = (from[0] + (top as f32 - 1.0 - from[1]) * inv_slope, from[0] + (bottom as f32 + 1.0 - from[1]) * inv_slope);
        (first, end) = (first.max(enters.min(leaves) as i32 - 1), end.min(enters.max(leaves) as i32 + 2));
        if first >= end {
            return;
        }
    }
    let gone0 = first as f32 + 0.5 - from[0];
    let mut fp = to_fp24(from[1] + gone0 * slope - 0.5);
    let fp_step = (slope * 16_777_216.0) as i64;
    let (mut deep, dstep) = if DEPTH {
        let dstep = (to[2] - from[2]) * inv * (1.0 + LIFT);
        (from[2] * (1.0 + LIFT) - (LIFT + 1e-6) + gone0 * dstep, dstep)
    } else {
        (0.0, 0.0)
    };
    let (high, high_m1) = (rows.high, rows.high - 1);
    for step in first..end {
        let (low, frac) = ((fp >> 24) as i32, fp as u64 & 0xff_ffff);
        let down = low.wrapping_sub(top) as usize;
        if down < high_m1 {
            let at = down * wide + step as usize;
            put_pair_fp::<DEPTH, OPAQUE>(rows.pixels, rows.depth, at, at + wide, frac, deep, ink);
        } else {
            let cover = ((frac * 255) >> 24) as u32;
            put_checked::<DEPTH, OPAQUE>(rows.pixels, rows.depth, (down < high).then(|| down * wide + step as usize), deep, ink, 255 - cover);
            let next = down.wrapping_add(1);
            put_checked::<DEPTH, OPAQUE>(rows.pixels, rows.depth, (next < high).then(|| next * wide + step as usize), deep, ink, cover);
        }
        fp += fp_step;
        if DEPTH {
            deep += dstep;
        }
    }
}

#[inline(always)]
fn put_checked<const DEPTH: bool, const OPAQUE: bool>(pixels: &mut [u32], depth: &[f32], at: Option<usize>, deep: f32, ink: Ink, cover: u32) {
    let Some(at) = at.filter(|_| cover != 0) else { return };
    if !DEPTH || deep < unsafe { *depth.get_unchecked(at) } {
        let p = unsafe { pixels.get_unchecked_mut(at) };
        *p = if OPAQUE { if cover == 255 { ink.fill() } else { ink.mix(*p, cover) } } else { ink.mix(*p, div255(ink.alpha() * cover)) };
    }
}

/// The clip planes for an image of that size: the near plane, and four guard-band planes far
/// outside the edges. A point is inside one when its x, y, z and w dotted with the plane are at
/// least zero.
fn sides([wide, high]: [f32; 2]) -> [[f32; 4]; 5] {
    let reach = [2.0 * FAR_OUT / wide, 2.0 * FAR_OUT / high];
    [[0.0, 0.0, 1.0, 0.0], [1.0, 0.0, 0.0, reach[0]], [-1.0, 0.0, 0.0, reach[0]], [0.0, 1.0, 0.0, reach[1]], [0.0, -1.0, 0.0, reach[1]]]
}

/// A point's signed distance inside a plane: negative is outside.
#[inline]
fn inside(side: &[f32; 4], at: &[f32]) -> f32 {
    side[0] * at[0] + side[1] * at[1] + side[2] * at[2] + side[3] * at[3]
}

/// A triangle with a vertex behind the eye or far outside the image: what remains in front of
/// the eye and within the guard band is filled, as the triangles it becomes. (Each plane can
/// add a corner: five planes, so eight at most.)
fn cut_to_fit(piece: &Piece, number: u32, [wide, high]: [usize; 2], rows: &mut Band, needs_depth: bool) {
    let (corners, size) = (piece.triangles[number as usize], [wide as f32, high as f32]);
    let shade = piece.shades.get(number as usize).map_or(256, |shade| *shade as u32 + 1);
    let spec = piece.specs.get(number as usize).copied().unwrap_or(0) as u32;
    let textured = piece.texture.filter(|_| !piece.uvs.is_empty() && piece.ink >> 24 != 0);
    let colour = |point: u32| add_spec(dimmed(piece.colors.get(point as usize).copied().unwrap_or(piece.ink), shade), spec);
    let with_attr = |point: u32| {
        let at = loose(piece, point);
        if textured.is_some() {
            let uv = piece.uvs[point as usize];
            return [at[0], at[1], at[2], at[3], uv[0], uv[1], 0.0, 255.0];
        }
        let c = colour(point);
        [at[0], at[1], at[2], at[3], (c & 255) as f32, (c >> 8 & 255) as f32, (c >> 16 & 255) as f32, (c >> 24) as f32]
    };
    let (mut kept, mut count) = ([[0.0f32; 8]; 8], 3);
    kept[..3].copy_from_slice(&corners.map(with_attr));
    for side in sides(size) {
        (kept, count) = cut_by(&kept[..count], side);
    }
    // (A remaining corner has positive w, except one at the eye itself.)
    if count < 3 || kept[..count].iter().any(|at| at[3] <= 0.0) {
        return;
    }
    let shown = |at: &Loose| on_screen([at[0], at[1], at[2], at[3]], size);
    let coloured = |at: &Loose| (at[7] as u32) << 24 | (at[6] as u32) << 16 | (at[5] as u32) << 8 | at[4] as u32;
    for next in 2..count {
        let three = [&kept[0], &kept[next - 1], &kept[next]];
        let at = three.map(shown);
        if facing(&at, piece.one_sided).is_none() {
            continue;
        }
        if let Some(tex) = textured {
            let uvs = three.map(|v| [v[4], v[5]]);
            fill_textured(at, uvs, tex, shade, spec, wide, rows);
            continue;
        }
        let colours = three.map(coloured);
        if !piece.colors.is_empty() {
            fill_blend(at, || colours, wide, rows);
        } else if colours[0] >> 24 == 255 {
            fill_solid(at, || colours[0], wide, rows);
        } else {
            fill_sheer(at, || colours[0], wide, rows, needs_depth);
        }
    }
}

/// What remains of a polygon on the inner side of `side`.
fn cut_by(corners: &[Loose], side: [f32; 4]) -> ([Loose; 8], usize) {
    let (mut kept, mut count) = ([[0.0f32; 8]; 8], 0);
    for (number, from) in corners.iter().enumerate() {
        let to = &corners[(number + 1) % corners.len()];
        let (here, there) = (inside(&side, from), inside(&side, to));
        if here >= 0.0 && count < 8 {
            (kept[count], count) = (*from, count + 1);
        }
        // An edge crossing the plane leaves a corner at the crossing.
        if (here >= 0.0) != (there >= 0.0) && count < 8 {
            let gone = here / (here - there);
            (kept[count], count) = (std::array::from_fn(|part| from[part] + (to[part] - from[part]) * gone), count + 1);
        }
    }
    (kept, count)
}

/// An edge with an end behind the eye or far outside the image: what remains in front of the
/// eye and within the guard band is drawn.
fn cut_outline<const DEPTH: bool, const OPAQUE: bool>(piece: &Piece, number: u32, [wide, high]: [usize; 2], ink: Ink, rows: &mut Band) {
    let ([from, to], size) = (piece.lines[number as usize].map(|point| loose(piece, point)), [wide as f32, high as f32]);
    // The parameters where the remaining part starts and ends along the edge.
    let (mut start, mut end) = (0.0f32, 1.0f32);
    for side in sides(size) {
        let (here, there) = (inside(&side, &from), inside(&side, &to));
        let crossed = here / (here - there);
        (start, end) = (if here < 0.0 { start.max(crossed) } else { start }, if there < 0.0 { end.min(crossed) } else { end });
        // (Both ends outside this plane: nothing remains.)
        end = if here < 0.0 && there < 0.0 { -1.0 } else { end };
    }
    let at = |gone: f32| [0, 1, 2, 3].map(|part| from[part] + (to[part] - from[part]) * gone);
    let ends = [at(start), at(end)];
    if start < end && ends.iter().all(|end| end[3] > 0.0) {
        line::<DEPTH, OPAQUE>(on_screen(ends[0], size), on_screen(ends[1], size), ink, wide, rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An orthographic view of an image that size: x and y are pixels, y down, and z (0 to 1)
    /// is depth.
    fn straight(wide: f32, high: f32) -> Matrix {
        [[2.0 / wide, 0.0, 0.0, -1.0], [0.0, -2.0 / high, 0.0, 1.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]]
    }

    fn piece<'a>(points: &'a [[f32; 3]], triangles: &'a [[u32; 3]], to_view: Matrix, ink: u32) -> Piece<'a> {
        Piece { points, colors: &[], uvs: &[], texture: None, triangles, shades: &[], specs: &[], lines: &[], to_view, ink, edges: 0, one_sided: false }
    }

    /// The image of some meshes, drawn on so many cores.
    fn drawn(size: [usize; 2], ground: u32, pieces: &[Piece], workers: usize) -> Vec<u32> {
        let mut target = Target::default();
        target.render(size, ground, pieces, workers);
        target.pixels
    }

    /// Deterministic pseudo-random numbers.
    fn chance(seed: &mut u64) -> f32 {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (*seed >> 40) as f32 / (1u64 << 24) as f32
    }

    #[test]
    fn a_triangle_takes_the_pixels_whose_middles_lie_in_it() {
        let mut seed = 7;
        for _ in 0..300 {
            let corners: Vec<[f32; 3]> = (0..3).map(|_| [chance(&mut seed) * 40.0, chance(&mut seed) * 30.0, 0.5]).collect();
            let pixels = drawn([40, 30], 0, &[piece(&corners, &[[0, 1, 2]], straight(40.0, 30.0), 0xffff_ffff)], 1);
            // Each edge's side for a pixel centre, in much higher precision than the corners:
            // on the inner side of all three, it is in.
            let edge = |a: [f32; 3], b: [f32; 3], x: f64, y: f64| (b[0] as f64 - a[0] as f64) * (y - a[1] as f64) - (b[1] as f64 - a[1] as f64) * (x - a[0] as f64);
            let mut wrong = 0;
            for (at, pixel) in pixels.iter().enumerate() {
                let (x, y) = ((at % 40) as f64 + 0.5, (at / 40) as f64 + 0.5);
                let sides = [edge(corners[0], corners[1], x, y), edge(corners[1], corners[2], x, y), edge(corners[2], corners[0], x, y)];
                // (A centre on an edge within that precision may go either way.)
                if sides.iter().any(|side| side.abs() < 1e-3) {
                    continue;
                }
                let inside = sides.iter().all(|side| *side > 0.0) || sides.iter().all(|side| *side < 0.0);
                wrong += (inside != (*pixel != 0)) as usize;
            }
            assert_eq!(wrong, 0, "{corners:?}");
        }
    }

    #[test]
    fn triangles_that_share_edges_leave_no_gap_and_take_no_pixel_twice() {
        // A grid of slightly jittered points, two triangles per square: drawn translucent,
        // every pixel inside the sheet is covered exactly once.
        let (mut seed, across, mut points, mut triangles) = (3, 24u32, Vec::new(), Vec::new());
        for at in 0..across * across {
            let (column, row) = ((at % across) as f32, (at / across) as f32);
            points.push([column * 3.7 + chance(&mut seed) * 2.0 - 4.0, row * 2.9 + chance(&mut seed) * 2.0 - 4.0, 0.5]);
        }
        for at in (0..across * (across - 1)).filter(|at| at % across != across - 1) {
            triangles.extend([[at, at + 1, at + across], [at + 1, at + across + 1, at + across]]);
        }
        let pixels = drawn([64, 48], 0, &[piece(&points, &triangles, straight(64.0, 48.0), 0x4000_00ff)], 1);
        let once = Color(0x4000_00ff).over(0, 255);
        assert!(pixels.iter().all(|pixel| *pixel == once), "{:x?}", pixels.iter().find(|pixel| **pixel != once));
    }

    #[test]
    fn what_is_nearer_hides_what_is_further_whichever_comes_first() {
        let points = [[2.0, 2.0, 0.3], [30.0, 2.0, 0.3], [2.0, 30.0, 0.3], [0.0, 0.0, 0.7], [32.0, 0.0, 0.7], [0.0, 32.0, 0.7]];
        let (near, far) = ([[0, 1, 2]], [[3, 4, 5]]);
        let (red, blue) = (piece(&points, &near, straight(32.0, 32.0), 0xffff_0000), piece(&points, &far, straight(32.0, 32.0), 0xff00_00ff));
        let pictures = [drawn([32, 32], 0, &[red, blue], 1), drawn([32, 32], 0, &[blue, red], 1)];
        assert!(pictures[0] == pictures[1]);
        assert_eq!((pictures[0][5 * 32 + 5], pictures[0][32], pictures[0][31 * 32 + 31]), (0xffff_0000, 0xff00_00ff, 0));
    }

    /// A hilly sheet of so many squares each way, seen from above and in front.
    fn hills(across: u32) -> (Vec<[f32; 3]>, Vec<[u32; 3]>, Matrix) {
        let (mut points, mut triangles) = (Vec::new(), Vec::new());
        for at in 0..(across + 1) * (across + 1) {
            let (x, z) = ((at % (across + 1)) as f32 / across as f32 - 0.5, (at / (across + 1)) as f32 / across as f32 - 0.5);
            points.push([x * 10.0, ((x * 23.0).sin() + (z * 17.0).cos()) * 0.35, z * 10.0]);
        }
        for at in (0..(across + 1) * across).filter(|at| at % (across + 1) != across) {
            triangles.extend([[at, at + 1, at + across + 1], [at + 1, at + across + 2, at + across + 1]]);
        }
        // The eye at (0, 4, -9) looks at the centre; depth from half a unit to sixty.
        let (far, near) = (60.0f32, 0.5f32);
        let (down, level) = (4.0 / 97.0f32.sqrt(), 9.0 / 97.0f32.sqrt());
        let eye = [[1.0, 0.0, 0.0, 0.0], [0.0, level, down, -4.0 * level + 9.0 * down], [0.0, -down, level, 4.0 * down + 9.0 * level]];
        let deep = eye[2].map(|part| part * far / (far - near));
        let to_view = [eye[0].map(|part| part * 1.2), eye[1].map(|part| part * 1.6), [deep[0], deep[1], deep[2], deep[3] - near * far / (far - near)], eye[2]];
        (points, triangles, to_view)
    }

    #[test]
    fn many_processors_draw_what_one_draws() {
        let (points, triangles, to_view) = hills(90);
        let colors: Vec<u32> = (0..points.len() as u32).map(|at| 0xff00_0000 | at.wrapping_mul(2654435761) >> 8).collect();
        let (lines, shades) = (edges_of(&triangles), shades_of(&points, &triangles, [0.0, 1.0, 0.0], 3));
        assert_eq!((lines.len(), shades.len()), (90 * 91 * 2 + 90 * 90, triangles.len()));
        assert!(shades == shades_of(&points, &triangles, [0.0, 1.0, 0.0], 1) && shades.iter().all(|shade| *shade >= 86));
        let looks = [(0xff40_80c0, 0, false), (0x8040_80c0, 0xffff_ffff, false), (0, 0xff20_2020, false), (0xff40_80c0, 0, true)];
        for (ink, edges, own) in looks {
            let body = Piece { colors: if own { &colors } else { &[] }, edges, shades: &shades, lines: if edges != 0 { &lines } else { &[] }, ..piece(&points, &triangles, to_view, ink) };
            // (With a small mesh beside the large one, which one core draws alone.)
            let small = piece(&points[..3], &[[0, 1, 2]], to_view, 0xffff_ff00);
            let (one, seven) = (drawn([320, 200], 0xff10_1010, &[small, body, small], 1), drawn([320, 200], 0xff10_1010, &[small, body, small], 7));
            assert!(one == seven, "with {ink:x} and {edges:x}");
            assert!(one.iter().filter(|pixel| **pixel != 0xff10_1010).count() > 20_000);
        }
    }

    #[test]
    fn what_is_behind_the_eye_is_cut_off_where_the_eye_is() {
        // A floor from far in front of the eye to far behind it shows from the image's bottom
        // to the horizon, with nothing missing; and the same floor of many small squares gives
        // the same image below the horizon.
        let floor = |across: u32| {
            let (mut points, mut triangles) = (Vec::new(), Vec::new());
            for at in 0..(across + 1) * (across + 1) {
                let (x, z) = ((at % (across + 1)) as f32 / across as f32 - 0.5, (at / (across + 1)) as f32 / across as f32 - 0.5);
                points.push([x * 400.0, -1.0, z * 400.0]);
            }
            for at in (0..(across + 1) * across).filter(|at| at % (across + 1) != across) {
                triangles.extend([[at, at + 1, at + across + 1], [at + 1, at + across + 2, at + across + 1]]);
            }
            (points, triangles)
        };
        // The eye at the origin, looking along z: x and y as they are, depth from 0.1 to 1000.
        let (near, far) = (0.1f32, 1000.0f32);
        let to_view = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, far / (far - near), -near * far / (far - near)], [0.0, 0.0, 1.0, 0.0]];
        let draw = |across: u32, edges: u32| {
            let (points, triangles) = floor(across);
            let lines = if edges != 0 { edges_of(&triangles) } else { Vec::new() };
            drawn([80, 60], 0, &[Piece { edges, lines: &lines, ..piece(&points, &triangles, to_view, 0xff00_ff00) }], 1)
        };
        let (two, many) = (draw(1, 0), draw(64, 0));
        // Below the horizon (the middle row) all is floor; above, nothing.
        assert!(two[..29 * 80].iter().all(|pixel| *pixel == 0) && two[31 * 80..].iter().all(|pixel| *pixel == 0xff00_ff00));
        assert!(two[31 * 80..] == many[31 * 80..]);
        // Its outline is clipped there too: the edge from behind the eye to far in front shows
        // as a line from the image's bottom to the horizon. (It runs down the left edge, half
        // outside: so half white, on green.)
        let outlined = draw(1, 0xffff_ffff);
        let white = |row: usize| outlined[row * 80..(row + 1) * 80].iter().filter(|pixel| **pixel & 0xff > 60).count();
        assert!((34..60).all(|row| white(row) >= 1) && (0..28).all(|row| white(row) == 0));
    }

    #[test]
    fn colours_at_the_corners_go_evenly_from_one_to_the_other() {
        let points = [[0.0, 0.0, 0.5], [64.0, 0.0, 0.5], [0.0, 64.0, 0.5]];
        let colors = [0xffff_0000, 0xff00_ff00, 0xff00_00ff];
        let pixels = drawn([64, 64], 0, &[Piece { colors: &colors, ..piece(&points, &[[0, 1, 2]], straight(64.0, 64.0), 0) }], 1);
        let part = |pixel: u32, shift: u32| (pixel >> shift & 255) as i32;
        // Near each corner its colour; halfway along an edge, half of each end's.
        assert!(part(pixels[0], 16) > 245 && part(pixels[62], 8) > 240 && part(pixels[62 * 64], 0) > 240);
        let halfway = pixels[31];
        assert!((part(halfway, 16) - 127).abs() < 6 && (part(halfway, 8) - 127).abs() < 6 && part(halfway, 0) < 4, "{halfway:x}");
    }

    #[test]
    fn an_outline_runs_round_a_triangle_and_shows_on_it() {
        let points = [[4.0, 4.0, 0.5], [28.0, 6.0, 0.5], [10.0, 26.0, 0.5], [30.0, 28.0, 0.5]];
        let one = [[0, 1, 2]];
        let lines = edges_of(&one);
        let pixels = drawn([32, 32], 0, &[Piece { edges: 0xffff_ffff, lines: &lines, ..piece(&points, &one, straight(32.0, 32.0), 0xff00_0080) }], 1);
        // Along its top edge the outline's white is over the fill; well inside, the fill alone.
        let white = |pixel: u32| pixel >> 8 & 255;
        assert!((5..27).all(|x| (3..8).any(|y| white(pixels[y * 32 + x]) > 120)));
        assert_eq!(pixels[12 * 32 + 14], 0xff00_0080);
        // An outline alone: nothing inside.
        let alone = drawn([32, 32], 0, &[Piece { edges: 0xffff_ffff, lines: &lines, ..piece(&points, &one, straight(32.0, 32.0), 0) }], 1);
        assert_eq!(alone[12 * 32 + 14], 0);
        assert!(alone.iter().filter(|pixel| **pixel != 0).count() > 60);
        // A shared edge is one edge: five edges for two triangles, and the shared one looks the
        // same with or without the second triangle.
        let two = [[0, 1, 2], [1, 3, 2]];
        let lines = edges_of(&two);
        assert_eq!(lines, [[0, 1], [0, 2], [1, 2], [1, 3], [2, 3]]);
        let both = drawn([32, 32], 0, &[Piece { edges: 0xffff_ffff, lines: &lines, ..piece(&points, &two, straight(32.0, 32.0), 0) }], 1);
        assert!((10..20).all(|at| both[at * 32 + 21 - at / 2] == alone[at * 32 + 21 - at / 2]));
    }

    /// How long a million triangles take:
    /// `cargo test -p taut --release --lib raster -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement: run it by itself, built for release"]
    fn how_long_a_million_triangles_take() {
        let (points, triangles, to_view) = hills(708);
        let all = std::thread::available_parallelism().map_or(1, |count| count.get());
        let start = std::time::Instant::now();
        let lines = edges_of(&triangles);
        let found = start.elapsed().as_secs_f64() * 1000.0;
        let shades = shades_of(&points, &triangles, [0.0, 1.0, 0.0], all);
        let shaded = start.elapsed().as_secs_f64() * 1000.0 - found;
        println!("{} triangles, {} points, {} edges (found in {found:.0} ms; shaded in {shaded:.1} ms), {all} processors", triangles.len(), points.len(), lines.len());
        let colors: Vec<u32> = (0..points.len() as u32).map(|at| 0xff00_0000 | at.wrapping_mul(2654435761) >> 8).collect();
        let looks = [
            ("one colour, lit", 0xff40_80c0, 0, false),
            ("lit, with outlines", 0xff40_80c0, 0xff10_2030, false),
            ("outlines alone", 0, 0xffe0_e0e0, false),
            ("a colour at each point", 0xff40_80c0, 0, true),
        ];
        for (name, ink, edges, own) in looks {
            for workers in [1, all] {
                let mut target = Target::default();
                let body = Piece { colors: if own { &colors } else { &[] }, edges, shades: &shades, lines: if edges != 0 { &lines } else { &[] }, ..piece(&points, &triangles, to_view, ink) };
                let mut best = f64::MAX;
                for _ in 0..12 {
                    let start = std::time::Instant::now();
                    target.render([1920, 1080], 0xff10_1010, &[body], workers);
                    best = best.min(start.elapsed().as_secs_f64() * 1000.0);
                }
                println!("{name:>24}, {workers:>2} at work: {best:>6.2} ms");
            }
        }
    }
}
