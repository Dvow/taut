//! The software rasterizer: a pixel buffer and the few primitives a UI is made of. Rectangles
//! (square or rounded, filled or outlined), paths, and glyph coverage from the text system. All
//! anti-aliased, on the CPU.
//!
//! The buffer need not be the whole window. A canvas knows where its buffer sits in the window,
//! so a tall window can be drawn through a short buffer, strip by strip, and memory does not
//! grow with the window.
use crate::color::{Blend, Color};
use crate::geom::{Corners, Insets, Point, Rect, pt, rect};
use crate::layout::Shadow;
use crate::path::Path;
use crate::union_fill::UnionFill;
use std::cell::RefCell;

/// A shape's edges: calls the given function once per straight edge, with its two ends in
/// window pixels.
pub type Edges<'a> = &'a mut dyn FnMut(&mut dyn FnMut(Point, Point));

/// Subcells per pixel, each way, when stroking: lines closer than a pixel stay apart.
pub(crate) const FINE: usize = 2;
/// Pixels per eight subcells: skipped at once where no stroke reached.
const GROUP: usize = 8 / FINE;
/// How far past a line's edge a subcell's centre can be, in subcells, and the line still cover
/// some of it: half the diagonal, plus a little.
pub(crate) const SOFT: f32 = 0.75;

/// The drawing target: a pixel buffer (usually a few-row strip of the window), on which shapes,
/// text and images are placed in units, sharp at any scale.
pub struct Canvas<'a> {
    /// Rows of premultiplied `0xAARRGGBB` (see `Color::over`), top row first.
    pixels: &'a mut [u32],
    width: i32,
    height: i32,
    /// The buffer's top left in the window, in pixels.
    origin: (i32, i32),
    /// Pixels per unit: 1.0 at 100%, 1.5 at 150%.
    scale: f32,
    /// The clip rect in window pixels: left, top, right, bottom. And the same in units, which
    /// every visible box checks before drawing.
    clip: [i32; 4],
    visible: Rect,
    /// Reused by every fill and stroke.
    cover: Vec<f32>,
    cells: Vec<u8>,
    /// Where drawing is recorded for the GPU instead (see `gpu_draw`).
    #[cfg(feature = "gpu-draw")]
    list: Option<&'a mut crate::gpu_draw::DrawList>,
    /// Window-pixel bounding box `[left, top, right, bottom]` of queued, unflushed GDI
    /// `ExtTextOutW` calls into this canvas's strip (`[i32::MAX, i32::MAX, i32::MIN, i32::MIN]`
    /// when empty), flushed lazily only when a later CPU read/write overlaps it or before CPU
    /// reads of the strip buffer (GPU upload).
    #[cfg(windows)]
    gdi_dirty: [i32; 4],
}

#[cfg(windows)]
const NO_GDI_DIRTY: [i32; 4] = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];

impl std::fmt::Debug for Canvas<'_> {
    /// Its size, position and scale; not its pixels.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Canvas").field("width", &self.width).field("height", &self.height).field("origin", &self.origin).field("scale", &self.scale).finish_non_exhaustive()
    }
}

impl<'a> Canvas<'a> {
    /// A canvas over `pixels`: `width` by `height`, at `origin` in the window.
    ///
    /// # Panics
    ///
    /// If `pixels` holds fewer than `width` times `height` pixels.
    pub fn new(pixels: &'a mut [u32], width: usize, height: usize, origin: (i32, i32), scale: f32) -> Self {
        assert!(pixels.len() >= width * height, "the block is smaller than it says");
        let (width, height) = (width as i32, height as i32);
        let mut canvas = Canvas {
            pixels,
            width,
            height,
            origin,
            scale,
            clip: [0; 4],
            visible: Rect::EMPTY,
            cover: Vec::new(),
            cells: Vec::new(),
            #[cfg(feature = "gpu-draw")]
            list: None,
            #[cfg(windows)]
            gdi_dirty: NO_GDI_DIRTY,
        };
        canvas.restore_clip([origin.0, origin.1, origin.0 + width, origin.1 + height]);
        canvas
    }
    /// Records the window-pixel bounding box `[left, top, right, bottom]` of a queued GDI text
    /// draw into this canvas's strip so later overlapping CPU draws flush GDI before writing.
    #[cfg(windows)]
    #[inline]
    pub(crate) fn note_gdi_text(&mut self, area: [i32; 4]) {
        if area[0] < area[2] && area[1] < area[3] {
            let d = &mut self.gdi_dirty;
            *d = [d[0].min(area[0]), d[1].min(area[1]), d[2].max(area[2]), d[3].max(area[3])];
        }
    }
    /// Flushes any queued GDI text draws into this canvas's strip immediately.
    #[cfg(windows)]
    #[cold]
    #[inline(never)]
    pub(crate) fn flush_gdi(&mut self) {
        if self.gdi_dirty[0] < self.gdi_dirty[2] {
            self.gdi_dirty = NO_GDI_DIRTY;
            crate::windows::flush_gdi();
        }
    }
    #[cfg(all(windows, test))]
    pub(crate) fn has_pending_gdi(&self) -> bool {
        self.gdi_dirty[0] < self.gdi_dirty[2]
    }
    /// Flushes queued GDI text only if `area` overlaps any unflushed GDI text bounds.
    #[inline(always)]
    fn sync_gdi(&mut self, area: [i32; 4]) {
        #[cfg(windows)]
        if self.gdi_dirty[0] < area[2] && self.gdi_dirty[2] > area[0] && self.gdi_dirty[1] < area[3] && self.gdi_dirty[3] > area[1] {
            self.flush_gdi();
        }
        #[cfg(not(windows))]
        let _ = area;
    }
    /// A canvas recording into `list` what is drawn on it, for the GPU: `width` by `height`
    /// pixels at `origin` in the window. It has no pixels of its own.
    #[cfg(feature = "gpu-draw")]
    #[inline]
    pub(crate) fn recording(list: &'a mut crate::gpu_draw::DrawList, width: usize, height: usize, origin: (i32, i32), scale: f32) -> Self {
        let mut canvas = Canvas::new(&mut [], 0, 0, origin, scale);
        (canvas.width, canvas.height, canvas.list) = (width as i32, height as i32, Some(list));
        canvas.restore_clip([origin.0, origin.1, origin.0 + width as i32, origin.1 + height as i32]);
        canvas
    }
    /// Whether this canvas is recording quads for the GPU (`gpu-draw`).
    #[cfg(feature = "gpu-draw")]
    #[inline]
    pub(crate) fn is_recording(&self) -> bool {
        self.list.is_some()
    }
    /// Current GPU offscreen opacity layer nesting depth (`0` on the window target or CPU).
    #[cfg(feature = "gpu-draw")]
    #[inline]
    pub(crate) fn gpu_layer_depth(&self) -> u8 {
        self.list.as_deref().map_or(0, |list| list.layer_depth())
    }
    /// Begins a pooled GPU offscreen opacity layer covering the clipped window pixels of `area`.
    /// Returns the clamped pixel rect `part` if pushed, or `None` if not recording, empty, or at
    /// `MAX_LAYERS`.
    #[cfg(feature = "gpu-draw")]
    pub(crate) fn push_gpu_layer(&mut self, area: Rect) -> Option<[i32; 4]> {
        let part = self.within_clip(self.pixels_of(area));
        let part = [part[0].max(0), part[1].max(0), part[2].min(self.width), part[3].min(self.height)];
        if part[0] >= part[2] || part[1] >= part[3] {
            return None;
        }
        self.list.as_deref_mut()?.push_layer(part).then_some(part)
    }
    /// Ends the current GPU offscreen opacity layer and composites `part` multiplied by `opacity`.
    #[cfg(feature = "gpu-draw")]
    #[inline]
    pub(crate) fn pop_gpu_layer(&mut self, part: [i32; 4], opacity: f32) {
        if let Some(list) = self.list.as_deref_mut() {
            list.pop_layer(part, opacity);
        }
    }
    /// Captures and blurs `area` (clamped to window bounds) on the GPU via Dual Kawase blur of
    /// `r_px` pixels. Returns `false` if not recording, inside an opacity layer, or empty.
    #[cfg(feature = "gpu-draw")]
    pub(crate) fn gpu_blur_backdrop(&mut self, area: [i32; 4], r_px: u16) -> bool {
        let capture = [area[0].max(0), area[1].max(0), area[2].min(self.width), area[3].min(self.height)];
        if capture[0] >= capture[2] || capture[1] >= capture[3] {
            return false;
        }
        let Some(list) = self.list.as_deref_mut() else { return false };
        if list.layer_depth() != 0 {
            return false;
        }
        list.blur_backdrop(capture, r_px);
        true
    }
    /// Composites the GPU-blurred `capture` region onto the active target over `r` (units) with
    /// rounded-corner `radius` (units), clipped to the current canvas clip.
    #[cfg(feature = "gpu-draw")]
    pub(crate) fn gpu_composite_blur(&mut self, capture: [i32; 4], r: Rect, radius: f32) {
        let capture = [capture[0].max(0), capture[1].max(0), capture[2].min(self.width), capture[3].min(self.height)];
        let rect = self.backdrop_rect(r).map(|side| side as f32);
        let rad = (radius * self.scale).min((rect[2] - rect[0]) * 0.5).min((rect[3] - rect[1]) * 0.5).max(0.0);
        let clip = self.clip;
        if let Some(list) = self.list.as_deref_mut() {
            list.composite_blur(capture, rect, rad, clip);
        }
    }
    /// What drawing is recorded into for the GPU, if it is.
    #[cfg(all(windows, feature = "gpu-draw"))]
    #[inline]
    pub(crate) fn list(&mut self) -> Option<&mut crate::gpu_draw::DrawList> {
        self.list.as_deref_mut()
    }
    /// Pixels per unit.
    pub fn scale(&self) -> f32 {
        self.scale
    }
    /// The buffer's position in the window, in pixels.
    pub fn origin(&self) -> (i32, i32) {
        self.origin
    }
    /// The clip rect in window pixels: left, top, right, bottom.
    pub fn clip_pixels(&self) -> [i32; 4] {
        self.clip
    }
    /// The window area this buffer covers, in units.
    pub fn area(&self) -> Rect {
        rect(self.origin.0 as f32 / self.scale, self.origin.1 as f32 / self.scale, self.width as f32 / self.scale, self.height as f32 / self.scale)
    }

    /// The clip rect in units: nothing outside it shows.
    pub fn visible(&self) -> Rect {
        self.visible
    }

    /// Clips drawing to `area`, within the current clip. Returns the previous clip, for
    /// [`restore_clip`](Self::restore_clip).
    pub fn clip(&mut self, area: Rect) -> [i32; 4] {
        let before = self.clip;
        let s = self.scale;
        let want = [whole(area.x * s), whole(area.y * s), whole(area.right() * s), whole(area.bottom() * s)];
        self.restore_clip([want[0].max(before[0]), want[1].max(before[1]), want[2].min(before[2]), want[3].min(before[3])]);
        before
    }
    /// Restores a clip `clip` returned.
    pub fn restore_clip(&mut self, clip: [i32; 4]) {
        let ([left, top, right, bottom], s) = (clip, self.scale);
        (self.clip, self.visible) = (clip, rect(left as f32 / s, top as f32 / s, (right - left) as f32 / s, (bottom - top) as f32 / s));
    }
    /// Runs `draw` clipped to `area`.
    pub fn with_clip(&mut self, area: Rect, draw: impl FnOnce(&mut Self)) {
        let before = self.clip(area);
        draw(self);
        self.restore_clip(before);
    }
    /// Renamed to [`with_clip`](Self::with_clip).
    #[deprecated(since = "0.2.1", note = "renamed to `with_clip`")]
    pub fn held_to(&mut self, area: Rect, draw: impl FnOnce(&mut Self)) {
        self.with_clip(area, draw);
    }

    /// The window pixels covered by box `r` (units), matching `rounded_picture`.
    pub(crate) fn backdrop_rect(&self, r: Rect) -> [i32; 4] {
        let s = self.scale;
        [whole(r.x * s), whole(r.y * s), whole(r.right() * s), whole(r.bottom() * s)]
    }
    /// Whether this canvas's buffer and clip completely cover window pixels `area`.
    pub(crate) fn covers_rect(&self, [x0, y0, x1, y1]: [i32; 4]) -> bool {
        #[cfg(feature = "gpu-draw")]
        if self.list.is_some() {
            return false;
        }
        let [cx0, cy0, cx1, cy1] = self.clip;
        x0 >= self.origin.0 && y0 >= self.origin.1 && x1 <= self.origin.0 + self.width && y1 <= self.origin.1 + self.height && x0 >= cx0 && y0 >= cy0 && x1 <= cx1 && y1 <= cy1
    }
    /// Copies window pixels `area` out of this canvas into `out` (reusing its allocation).
    pub(crate) fn copy_rect(&mut self, [x0, y0, x1, y1]: [i32; 4], out: &mut Vec<u32>) {
        out.clear();
        let (w, stride) = ((x1 - x0).max(0) as usize, self.width as usize);
        if w == 0 || y0 >= y1 {
            return;
        }
        self.sync_gdi([x0, y0, x1, y1]);
        out.reserve(w * (y1 - y0) as usize);
        let mut at = ((y0 - self.origin.1) * self.width + (x0 - self.origin.0)) as usize;
        for _ in y0..y1 {
            out.extend_from_slice(&self.pixels[at..at + w]);
            at += stride;
        }
    }
    /// Blits blurred pixels `src` (covering window pixels `area`) onto this canvas, clipped to
    /// `self.clip` and masked by rounded rectangle `r` with corner `radius`. When `cache_key` is
    /// given under `gpu-draw`, caches the full masked blur in the persistent GPU cache texture.
    pub(crate) fn blit_blurred(&mut self, cache_key: Option<u64>, src: &[u32], area: [i32; 4], r: Rect, radius: f32) {
        let ([ax0, ay0, ax1, ay1], [cx0, cy0, cx1, cy1]) = (area, self.clip);
        let (aw, rad) = ((ax1 - ax0).max(0) as usize, radius * self.scale);
        let (x0, y0, x1, y1) = (ax0.max(cx0), ay0.max(cy0), ax1.min(cx1), ay1.min(cy1));
        if aw == 0 || x0 >= x1 || y0 >= y1 {
            return;
        }
        let rect_px = self.backdrop_rect(r);
        let cr = if rad > 0.0 { (rad.ceil() as i32 + 1).min((rect_px[3] - rect_px[1]) / 2 + 1) } else { 0 };
        let (covered, span) = (corners(rect_px, rad), (x1 - x0) as usize);
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            if let Some(key) = cache_key
                && list.pixels_cached_with(key, [ax1 - ax0, ay1 - ay0], [ax0, ay0], self.clip, |dst| fill_blurred_patch(dst, src, area, area, rect_px, cr, &covered))
            {
                return;
            }
            let mut masked = vec![0u32; span * (y1 - y0) as usize];
            fill_blurred_patch(&mut masked, src, area, [x0, y0, x1, y1], rect_px, cr, &covered);
            return list.pixels(&masked, span, [x0, y0], self.clip);
        }
        let _ = cache_key;
        for y in y0..y1 {
            let from = (y - ay0) as usize * aw + (x0 - ax0) as usize;
            let srow = &src[from..from + span];
            let drow = self.row(y, x0, x1);
            if cr == 0 || (y >= rect_px[1] + cr && y < rect_px[3] - cr) {
                drow.copy_from_slice(srow);
                continue;
            }
            for (i, (dst, &px)) in drow.iter_mut().zip(srow).enumerate() {
                *dst = mix_cover(*dst, px, covered(x0 + i as i32, y));
            }
        }
    }

    /// Saves the pixels under `area` (units) within the clip, appended to `kept`: what a
    /// translucent box covers (see [`El::opacity`](crate::El::opacity)). Returns their window
    /// pixel rect, for `let_through`.
    pub(crate) fn keep_under(&mut self, area: Rect, kept: &mut Vec<u32>) -> [i32; 4] {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            list.failed = true;
            return [0; 4];
        }
        let part = self.within_clip(self.pixels_of(area));
        let [left, top, right, bottom] = part;
        if left < right {
            (top..bottom).for_each(|y| kept.extend_from_slice(self.row(y, left, right)));
        }
        part
    }
    /// The window pixels `area` (units) touches: left, top, right, bottom, one pixel more all
    /// round (an edge covering half a pixel is included).
    pub(crate) fn pixels_of(&self, area: Rect) -> [i32; 4] {
        let s = self.scale;
        [whole(area.x * s - 1.0), whole(area.y * s - 1.0), whole(area.right() * s + 1.0), whole(area.bottom() * s + 1.0)]
    }
    /// Window pixels `part` cut to the clip.
    pub(crate) fn within_clip(&self, [left, top, right, bottom]: [i32; 4]) -> [i32; 4] {
        let [cx0, cy0, cx1, cy1] = self.clip;
        [left.max(cx0), top.max(cy0), right.min(cx1), bottom.min(cy1)]
    }
    /// Blends the pixels `keep_under` last saved (the end of `kept`) back through what was
    /// drawn over them since, by `fade` (0 none, 255 fully), and removes them from `kept`.
    pub(crate) fn let_through(&mut self, [left, top, right, bottom]: [i32; 4], kept: &mut Vec<u32>, fade: u8) {
        #[cfg(feature = "gpu-draw")]
        if self.list.is_some() {
            return;
        }
        let wide = if left < right && top < bottom { (right - left) as usize } else { return };
        let from = kept.len().saturating_sub(wide * (bottom - top) as usize);
        if fade == 0 {
            return kept.truncate(from);
        }
        self.sync_gdi([left, top, right, bottom]);
        let stride = self.width as usize;
        let mut at = ((top - self.origin.1) * self.width + (left - self.origin.0)) as usize;
        for under in kept[from..].chunks_exact(wide) {
            let row = &mut self.pixels[at..at + wide];
            match fade {
                255 => row.copy_from_slice(under),
                _ => row.iter_mut().zip(under).for_each(|(d, &s)| *d = between(*d, s, fade as u32)),
            }
            at += stride;
        }
        kept.truncate(from);
    }
    /// Copies the pixels of `part` (window pixels within the clip) into `layer`, which holds
    /// those of `area`, a row of `area` at a time: what a see-through box drew, kept to blend
    /// again (see `paint::Fading`).
    pub(crate) fn copy_into(&mut self, [left, top, right, bottom]: [i32; 4], layer: &mut [u32], area: [i32; 4]) {
        #[cfg(feature = "gpu-draw")]
        if self.list.is_some() {
            return;
        }
        let wide = (area[2] - area[0]) as usize;
        for y in top..bottom.max(top) {
            let from = (y - area[1]) as usize * wide + (left - area[0]) as usize;
            layer[from..from + (right - left).max(0) as usize].copy_from_slice(self.row(y, left, right.max(left)));
        }
    }
    /// Blends `layer` (holding the pixels of `area`, a row of `area` at a time) over the pixels
    /// of `part` by `fade`, as `let_through` does: what is drawn there now shows through it.
    pub(crate) fn blend_layer(&mut self, cache_key: Option<u64>, [left, top, right, bottom]: [i32; 4], layer: &[u32], area: [i32; 4], fade: u8) {
        let (wide, solid) = ((area[2] - area[0]) as usize, 255 - fade as u32);
        // For the GPU, the layer as see-through as the box, premultiplied: laid over what the
        // GPU drew under it, that is the blend.
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            let (pw, ph) = ((right - left).max(0) as usize, (bottom - top).max(0) as usize);
            if pw == 0 || ph == 0 || fade == 255 {
                return;
            }
            let part = [left, top, right, bottom];
            if let Some(key) = cache_key
                && list.pixels_cached_with(key, [pw as i32, ph as i32], [left, top], self.clip, |dst| fill_faded_layer(dst, layer, area, part, solid))
            {
                return;
            }
            let mut faded = vec![0u32; pw * ph];
            fill_faded_layer(&mut faded, layer, area, part, solid);
            return list.pixels(&faded, pw, [left, top], self.clip);
        }
        let _ = cache_key;
        if left >= right || top >= bottom || fade == 255 {
            return;
        }
        self.sync_gdi([left, top, right, bottom]);
        let (span, stride) = ((right - left) as usize, self.width as usize);
        let mut dst = ((top - self.origin.1) * self.width + (left - self.origin.0)) as usize;
        let mut src = (top - area[1]) as usize * wide + (left - area[0]) as usize;
        for _ in top..bottom {
            let (row, drawn) = (&mut self.pixels[dst..dst + span], &layer[src..src + span]);
            match fade {
                0 => row.copy_from_slice(drawn),
                _ => row.iter_mut().zip(drawn).for_each(|(d, &s)| *d = between(*d, s, solid)),
            }
            dst += stride;
            src += wide;
        }
    }

    /// The pixels of row `y` from `x0` to `x1`. (Always inlined, like other per-pixel or
    /// per-row helpers: drawing speed must not depend on the optimizer's choices.)
    #[inline(always)]
    fn row(&mut self, y: i32, x0: i32, x1: i32) -> &mut [u32] {
        self.sync_gdi([x0, y, x1, y + 1]);
        let at = ((y - self.origin.1) * self.width + (x0 - self.origin.0)) as usize;
        &mut self.pixels[at..at + (x1 - x0) as usize]
    }

    /// Fills the whole buffer.
    pub fn clear(&mut self, color: Color) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            return list.failed = true;
        }
        #[cfg(windows)]
        self.flush_gdi();
        self.pixels.fill(color.over(0, 255));
    }
    /// Clears the clip rect to transparent.
    pub fn erase(&mut self) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            return list.failed = true;
        }
        let [left, top, right, bottom] = self.clip;
        if left >= right || top >= bottom {
            return;
        }
        self.sync_gdi([left, top, right, bottom]);
        let (stride, mut span, mut rows) = (self.width as usize, (right - left) as usize, (bottom - top) as usize);
        if left == self.origin.0 && right == self.origin.0 + self.width {
            (span, rows) = (span * rows, 1);
        }
        let mut at = ((top - self.origin.1) * self.width + (left - self.origin.0)) as usize;
        for _ in 0..rows {
            self.pixels[at..at + span].fill(0);
            at += stride;
        }
    }

    /// Fills or blends a pixel-aligned rectangle already within the clip.
    #[inline(never)]
    fn fill_box(&mut self, [left, top, right, bottom]: [i32; 4], blend: Blend) {
        if left >= right || top >= bottom {
            return;
        }
        self.sync_gdi([left, top, right, bottom]);
        let (stride, mut span, mut rows) = (self.width as usize, (right - left) as usize, (bottom - top) as usize);
        if left == self.origin.0 && right == self.origin.0 + self.width {
            (span, rows) = (span * rows, 1);
        }
        let mut at = ((top - self.origin.1) * self.width + (left - self.origin.0)) as usize;
        if blend.is_solid() {
            let fill = blend.fill();
            for _ in 0..rows {
                self.pixels[at..at + span].fill(fill);
                at += stride;
            }
            return;
        }
        for _ in 0..rows {
            blend.span(&mut self.pixels[at..at + span]);
            at += stride;
        }
    }

    /// A square-cornered rectangle. Its edges snap to whole pixels, so it is crisp. (Most of
    /// what is drawn is this, so it takes the short path: whole rows of pixels.)
    pub fn rect(&mut self, r: Rect, color: Color) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            return list.rect(r, color, self.scale, self.clip);
        }
        let (s, [cx0, cy0, cx1, cy1]) = (self.scale, self.clip);
        let (left, top) = (((r.x * s).round() as i32).max(cx0), ((r.y * s).round() as i32).max(cy0));
        let (right, bottom) = (((r.right() * s).round() as i32).min(cx1), ((r.bottom() * s).round() as i32).min(cy1));
        if color.is_none() || left >= right || top >= bottom {
            return;
        }
        self.fill_box([left, top, right, bottom], Blend::new(color));
    }

    /// A filled rectangle with rounded corners.
    pub fn rounded(&mut self, r: Rect, radius: f32, color: Color) {
        match radius > 0.0 {
            true => self.ring(r, radius, f32::INFINITY, color),
            false => self.rect(r, color),
        }
    }

    /// A rectangle's outline, `width` thick, inside it.
    pub fn border(&mut self, r: Rect, radius: f32, width: f32, color: Color) {
        if width > 0.0 {
            self.ring(r, radius, width, color);
        }
    }

    /// A soft drop shadow around a rounded rectangle: darkest at its edge, gone at `reach`, and
    /// offset slightly down.
    pub fn shadow(&mut self, r: Rect, radius: f32, reach: f32, color: Color) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            return list.shadow(r, radius, reach, color, self.scale, self.clip);
        }
        if color.is_none() || r.is_empty() || reach <= 0.0 {
            return;
        }
        let s = self.scale;
        let (reach, drop) = (reach * s, reach * s / 4.0);
        let (x0, y0, x1, y1) = (r.x * s, r.y * s + drop, r.right() * s, r.bottom() * s + drop);
        let radius = (radius * s).min((x1 - x0) / 2.0).min((y1 - y0) / 2.0).max(0.0);
        let [cx0, cy0, cx1, cy1] = self.clip;
        let (left, top) = (((x0 - reach).floor() as i32).max(cx0), ((y0 - reach).floor() as i32).max(cy0));
        let (right, bottom) = (((x1 + reach).ceil() as i32).min(cx1), ((y1 + reach).ceil() as i32).min(cy1));
        if left >= right || top >= bottom {
            return;
        }
        let (blend, x_lo, x_hi) = (Blend::new(color), x0 + radius, x1 - radius);
        let (y_lo, y_hi, under_y) = (y0 + radius, y1 - radius, y1 - drop - radius - 1.0);
        let mid_l = (x_lo - 0.5).ceil().clamp(left as f32, right as f32) as i32;
        let mid_r = ((x_hi - 0.5).floor() + 1.0).clamp(mid_l as f32, right as f32) as i32;
        let mid_top = (y_lo - 0.5).ceil().clamp(top as f32, bottom as f32) as i32;
        let mid_bot = ((y_hi - 0.5).floor() + 1.0).clamp(mid_top as f32, bottom as f32) as i32;
        let split_y = (under_y - 0.5).ceil().clamp(mid_top as f32, mid_bot as f32) as i32;
        let (limit, inner_r) = ((radius + reach) * (radius + reach), (radius - 1.001).max(0.0));
        let inner_lim = if radius > 1.001 { inner_r * inner_r } else { -1.0 };
        let (xs, edges, params) = ([left, mid_l, mid_r, right], [x_lo, x_hi, y_lo, y_hi], [radius, reach, limit, inner_lim, under_y]);
        let (left_n, far_n) = ((mid_l - left) as usize, (right - mid_r) as usize);
        let ints = x0.fract() == 0.0 && y0.fract() == 0.0 && x1.fract() == 0.0 && y1.fract() == 0.0 && radius.fract() == 0.0 && reach.fract() == 0.0;
        let side = (radius + reach) as usize;
        let canonical = ints && side > 0 && side <= 32 && y1 - y0 >= 2.0 * radius + drop + 1.0 && x0.abs().max(y0.abs()).max(x1.abs()).max(y1.abs()) <= 4_194_304.0;
        if canonical {
            let box_px = [(x0 - reach) as i32, (x1 + reach) as i32, (y0 - reach) as i32, (y1 + reach) as i32];
            return SHADOWS.with(|cache| {
                let mut slot = cache.borrow_mut();
                let [top_mask, bot_mask] = slot.get_or_insert_with(MaskCache::boxed).get(radius, reach, |m| fill_shadow_corner(m, radius, reach, side));
                self.shadow_corner_band(top_mask, box_px, xs, top..mid_top, side, [radius, reach, 0.0], blend);
                self.shadow_mid(mid_top..split_y, xs, [x_lo, x_hi, radius, reach], blend);
                self.shadow_band(split_y..mid_bot, xs, edges, params, blend);
                self.shadow_corner_band(bot_mask, box_px, xs, mid_bot..bottom, side, [radius, reach, 1.0], blend);
            });
        }
        if mid_top < split_y && left_n <= 64 && far_n <= 64 {
            self.shadow_band(top..mid_top, xs, edges, params, blend);
            self.shadow_mid(mid_top..split_y, xs, [x_lo, x_hi, radius, reach], blend);
            self.shadow_band(split_y..bottom, xs, edges, params, blend);
            return;
        }
        self.shadow_band(top..bottom, xs, edges, params, blend);
    }

    /// Draws the top or bottom corner band of a canonical shadow from a cached quarter-corner mask.
    #[allow(clippy::too_many_arguments)]
    fn shadow_corner_band(
        &mut self,
        mask: &[u8; 1024],
        [x_start, x_end, y_start, y_end]: [i32; 4],
        [left, mid_l, mid_r, right]: [i32; 4],
        rows: std::ops::Range<i32>,
        side: usize,
        [radius, reach, below]: [f32; 3],
        blend: Blend,
    ) {
        if rows.is_empty() {
            return;
        }
        self.sync_gdi([left, rows.start, right, rows.end]);
        let (nl, nr) = ((left - x_start).min(side as i32) as usize, (mid_l - x_start).min(side as i32) as usize);
        let (fl, fr) = ((x_end - right).min(side as i32) as usize, (x_end - mid_r).min(side as i32) as usize);
        let (left_n, mid_n, solid) = ((mid_l - left) as usize, (mid_r - mid_l) as usize, blend.is_solid());
        let (stride, span) = (self.width as usize, (right - left) as usize);
        let mut at = ((rows.start - self.origin.1) * self.width + (left - self.origin.0)) as usize;
        for y in rows {
            let cy = (y - y_start).min(y_end - 1 - y) as usize;
            let crow = &mask[cy * side..cy * side + side];
            let (near, rest) = self.pixels[at..at + span].split_at_mut(left_n);
            let (mid, far) = rest.split_at_mut(mid_n);
            match solid {
                true => (blend.mask::<true, false>(near, &crow[nl..nr]), blend.mask::<true, true>(far, &crow[fl..fr])),
                false => (blend.mask::<false, false>(near, &crow[nl..nr]), blend.mask::<false, true>(far, &crow[fl..fr])),
            };
            if !mid.is_empty() {
                blend.span_alpha(mid, blend.effective(shadow_cov(side as f32 - (cy as f32 + 0.5), radius, reach, below)));
            }
            at += stride;
        }
    }

    /// Draws rows of a shadow where `dy > 0`, `py >= under_y`, or edge spans exceed 64 pixels.
    #[allow(clippy::too_many_arguments)]
    fn shadow_band(
        &mut self,
        rows: std::ops::Range<i32>,
        [left, mid_l, mid_r, right]: [i32; 4],
        [x_lo, x_hi, y_lo, y_hi]: [f32; 4],
        [radius, reach, limit, inner_lim, under_y]: [f32; 5],
        blend: Blend,
    ) {
        if rows.is_empty() {
            return;
        }
        self.sync_gdi([left, rows.start, right, rows.end]);
        let (left_n, mid_n, stride, span) = ((mid_l - left) as usize, (mid_r - mid_l) as usize, self.width as usize, (right - left) as usize);
        let mut at = ((rows.start - self.origin.1) * self.width + (left - self.origin.0)) as usize;
        for y in rows {
            let py = y as f32 + 0.5;
            let dy = (y_lo - py).max(py - y_hi).max(0.0);
            let (dy2, below) = (dy * dy, (py >= under_y) as u8 as f32);
            let (near, rest) = self.pixels[at..at + span].split_at_mut(left_n);
            let (mid, far) = rest.split_at_mut(mid_n);
            shadow_edge(near, left, [x_lo, x_hi], dy2, [radius, reach, limit, inner_lim, below], blend);
            shadow_edge(far, mid_r, [x_lo, x_hi], dy2, [radius, reach, limit, inner_lim, below], blend);
            if !mid.is_empty() && dy2 < limit {
                // Under the box nothing shows anyway; below its lower edge the shadow is darkest.
                blend.span_alpha(mid, blend.effective(shadow_cov(dy, radius, reach, below)));
            }
            at += stride;
        }
    }

    /// Draws middle rows of a shadow (`dy == 0`, `py < under_y`) using precomputed 1D edge alphas.
    fn shadow_mid(&mut self, rows: std::ops::Range<i32>, [left, mid_l, mid_r, right]: [i32; 4], [x_lo, x_hi, radius, reach]: [f32; 4], blend: Blend) {
        if rows.is_empty() {
            return;
        }
        self.sync_gdi([left, rows.start, right, rows.end]);
        let (left_n, mid_n, far_n) = ((mid_l - left) as usize, (mid_r - mid_l) as usize, (right - mid_r) as usize);
        let (mut lbuf, mut rbuf) = ([0u8; 64], [0u8; 64]);
        let (lo, ln) = shadow_profile(&mut lbuf, left, left_n, [x_lo, x_hi], [radius, reach], blend);
        let (ro, rn) = shadow_profile(&mut rbuf, mid_r, far_n, [x_lo, x_hi], [radius, reach], blend);
        let mid_a = blend.effective(shadow_cov(0.0, radius, reach, 0.0));
        let (stride, solid) = (self.width as usize, blend.is_solid());
        let (l_off, r_off, m_off) = (lo, left_n + mid_n + ro, left_n);
        let (lmask, rmask) = (&lbuf[lo..lo + ln], &rbuf[ro..ro + rn]);
        let mut at = ((rows.start - self.origin.1) * self.width + (left - self.origin.0)) as usize;
        for _ in rows {
            match solid {
                true => (blend.mask::<true, false>(&mut self.pixels[at + l_off..at + l_off + ln], lmask), blend.mask::<true, false>(&mut self.pixels[at + r_off..at + r_off + rn], rmask)),
                false => (blend.mask_scaled(&mut self.pixels[at + l_off..at + l_off + ln], lmask), blend.mask_scaled(&mut self.pixels[at + r_off..at + r_off + rn], rmask)),
            };
            if mid_n > 0 && mid_a != 0 {
                blend.span_alpha(&mut self.pixels[at + m_off..at + m_off + mid_n], mid_a);
            }
            at += stride;
        }
    }

    /// A filled rounded rectangle inset by half of an opaque border drawn on top of it, so the
    /// fill never bleeds through the border's anti-aliased outer corners.
    pub(crate) fn rounded_under_border(&mut self, r: Rect, radius: f32, border_width: f32, color: Color) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            return list.ring_under_border(r, radius, border_width, color, self.scale, self.clip);
        }
        if color.is_none() || r.is_empty() {
            return;
        }
        let s = self.scale;
        let (x0, y0, x1, y1) = ((r.x * s).round(), (r.y * s).round(), (r.right() * s).round(), (r.bottom() * s).round());
        let radius = (radius * s).min((x1 - x0) / 2.0).min((y1 - y0) / 2.0).max(0.0);
        let shrink = (border_width * s).round().max(1.0) * 0.5;
        let (whole, half) = (shrink.floor(), shrink.fract());
        let (ix0, iy0, ix1, iy1) = (x0 + whole, y0 + whole, x1 - whole, y1 - whole);
        if ix0 >= ix1 || iy0 >= iy1 {
            return;
        }
        let r_at_int = (radius - whole).max(0.0);
        let (radius, thick) = if r_at_int <= half {
            (0.0, f32::INFINITY)
        } else if half > 0.0 {
            (r_at_int, f32::NEG_INFINITY)
        } else {
            (r_at_int, f32::INFINITY)
        };
        self.ring_snapped([ix0, iy0, ix1, iy1], radius, thick, color);
    }

    /// A rounded rectangle, of which only the outer `thick` is drawn (all of it for infinity).
    fn ring(&mut self, r: Rect, radius: f32, thick: f32, color: Color) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            return list.ring(r, radius, thick, color, self.scale, self.clip);
        }
        if color.is_none() || r.is_empty() {
            return;
        }
        let s = self.scale;
        let (x0, y0, x1, y1) = ((r.x * s).round(), (r.y * s).round(), (r.right() * s).round(), (r.bottom() * s).round());
        let radius = (radius * s).min((x1 - x0) / 2.0).min((y1 - y0) / 2.0).max(0.0);
        let thick = if thick.is_finite() { (thick * s).round().max(1.0) } else { f32::INFINITY };
        self.ring_snapped([x0, y0, x1, y1], radius, thick, color);
    }

    /// Draws a rounded rectangle or outline already snapped to physical pixel coordinates.
    fn ring_snapped(&mut self, [x0, y0, x1, y1]: [f32; 4], radius: f32, thick: f32, color: Color) {
        let [cx0, cy0, cx1, cy1] = self.clip;
        let (left, top, right, bottom) = ((x0 as i32).max(cx0), (y0 as i32).max(cy0), (x1 as i32).min(cx1), (y1 as i32).min(cy1));
        if left >= right || top >= bottom {
            return;
        }
        let (hollow, blend) = (thick.is_finite(), Blend::new(color));
        // Only the four corners need per-pixel work. A row through them has a middle that is
        // all shape or all hole; a row between them is all shape, or for an outline its two
        // sides.
        let edge = if hollow { thick as i32 } else { 0 };
        // Clamped to 2^24 pixels, as are the corners: beyond that is far off any canvas, and no
        // sum overflows.
        let ends = (radius.ceil() as i32).max(edge).min(1 << 24);
        let far = |at: f32| at.clamp(-16_777_216.0, 16_777_216.0) as i32;
        let (ix0, iy0, ix1, iy1) = (far(x0), far(y0), far(x1), far(y1));
        let mid_top = (iy0 + ends).clamp(top, bottom);
        let mid_bot = (iy1 - ends).clamp(mid_top, bottom);
        if mid_top < mid_bot {
            self.ring_middle([left, mid_top, right, mid_bot], [ix0, ix1], edge, hollow, blend);
        }
        if top >= mid_top && mid_bot >= bottom {
            return;
        }
        // Square outline: top and bottom bands are full-coverage rectangles too.
        if radius == 0.0 && x0.abs().max(y0.abs()).max(x1.abs()).max(y1.abs()) <= 16_777_216.0 {
            self.fill_box([left, top, right, mid_top], blend);
            self.fill_box([left, mid_bot, right, bottom], blend);
            return;
        }
        self.ring_corners([x0, y0, x1, y1], [ix0, iy0, ix1, iy1], [left, top, right, bottom, mid_top, mid_bot], radius, thick, ends, blend);
    }

    /// Draws the non-corner middle rows of a rounded rect or outline.
    fn ring_middle(&mut self, [left, top, right, bottom]: [i32; 4], [x0, x1]: [i32; 2], edge: i32, hollow: bool, blend: Blend) {
        if !hollow {
            return self.fill_box([left, top, right, bottom], blend);
        }
        let from = (x0 + edge).clamp(left, right);
        let to = (x1 - edge).clamp(from, right);
        self.fill_box([left, top, from, bottom], blend);
        self.fill_box([to, top, right, bottom], blend);
    }

    /// Draws the top and bottom corner bands of a rounded rect or outline.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn ring_corners(&mut self, bounds: [f32; 4], ints: [i32; 4], view: [i32; 6], radius: f32, thick: f32, ends: i32, blend: Blend) {
        let ([x0, y0, x1, y1], [ix0, iy0, ix1, iy1], [left, top, right, bottom, mid_top, mid_bot]) = (bounds, ints, view);
        let (from, hollow) = ((ix0 + ends).clamp(left, right), thick.is_finite());
        let (to, edge) = ((ix1 - ends).clamp(from, right), if hollow { thick.min(16_777_216.0) as i32 } else { 0 });
        let (xs, ys) = ([left, from, to, right], [top, mid_top, mid_bot, bottom]);
        let bound_max = x0.abs().max(y0.abs()).max(x1.abs()).max(y1.abs());
        if bound_max <= 16_777_216.0 && left >= from && to >= right {
            // Only the straight middle between corners is visible: no corner mask needed.
            let top_end = if hollow { (iy0 + edge).clamp(top, mid_top) } else { mid_top };
            let bot_start = if hollow { (iy1 - edge).clamp(mid_bot, bottom) } else { mid_bot };
            self.fill_box([from, top, to, top_end], blend);
            return self.fill_box([from, bot_start, to, bottom], blend);
        }
        if ends > 16 || bound_max > 16_777_216.0 || ix1 - ix0 < 2 * ends {
            return self.ring_corners_slow(bounds, xs, ys, radius, thick, blend);
        }
        // The four corners are one corner mirrored: canonical corners (half-integer radii, not
        // overlapping across the box) depend only on `(radius, thick)` and are cached per thread.
        if iy1 - iy0 >= 2 * ends && (radius * 2.0).fract() == 0.0 && bound_max <= 4_194_304.0 {
            return CORNERS.with(|cache| {
                let mut slot = cache.borrow_mut();
                let mask = slot.get_or_insert_with(MaskCache::boxed).get(radius, thick, |m| fill_origin_corner(m, radius, thick, ends as usize));
                self.lay_corner_bands(mask, ints, xs, ys, ends as usize, edge, blend);
            });
        }
        let mut mask = [0u8; 256];
        fill_local_corner(&mut mask, bounds, [ix0, iy0], radius, thick, ends);
        self.lay_corner_bands(&mask, ints, xs, ys, ends as usize, edge, blend);
    }

    /// Draws both corner bands from a precomputed `ends`x`ends` quarter-corner mask.
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn lay_corner_bands(&mut self, mask: &[u8; 256], [x0, y0, x1, y1]: [i32; 4], [left, from, to, right]: [i32; 4], [top, mid_top, mid_bot, bottom]: [i32; 4], ends: usize, edge: i32, blend: Blend) {
        let (nl, nr) = ((left - x0).min(ends as i32) as usize, (from - x0).min(ends as i32) as usize);
        let (fl, fr) = ((x1 - right).min(ends as i32) as usize, (x1 - to).min(ends as i32) as usize);
        let (near_n, mid_n) = ((from - left) as usize, (to - from) as usize);
        for y in (top..mid_top).chain(mid_bot..bottom) {
            let cy = (y - y0).min(y1 - 1 - y) as usize;
            let crow = &mask[cy * ends..cy * ends + ends];
            let (near, rest) = self.row(y, left, right).split_at_mut(near_n);
            let (mid, far) = rest.split_at_mut(mid_n);
            blend.mask_short::<false>(near, &crow[nl..nr]);
            blend.mask_short::<true>(far, &crow[fl..fr]);
            if !mid.is_empty() && (edge == 0 || y < y0 + edge || y >= y1 - edge) {
                blend.span(mid);
            }
        }
    }

    /// Per-pixel fallback for large corners (`ends > 16`), very narrow pills, or huge coordinates.
    #[cold]
    #[inline(never)]
    fn ring_corners_slow(&mut self, bounds: [f32; 4], [left, from, to, right]: [i32; 4], [top, mid_top, mid_bot, bottom]: [i32; 4], radius: f32, thick: f32, blend: Blend) {
        let (hollow, hy0, hy1) = (thick.is_finite(), bounds[1] + thick, bounds[3] - thick);
        let paint = |row: &mut [u32], x0: i32, y: i32| {
            row.iter_mut().enumerate().for_each(|(i, p)| *p = blend.over(*p, (ring_cover_at(x0 + i as i32, y, bounds, radius, thick) * 255.0) as u32));
        };
        for y in (top..mid_top).chain(mid_bot..bottom) {
            paint(self.row(y, left, from), left, y);
            paint(self.row(y, to, right), to, y);
            if from < to && (!hollow || (y as f32 + 0.5) < hy0 || (y as f32 + 0.5) > hy1) {
                self.fill_box([from, y, to, y + 1], blend);
            }
        }
    }

    /// A rounded rectangle filled with a gradient. Each of `colors` has a position from 0 to 1,
    /// ascending. The gradient runs along a line through the centre at `turn` degrees from
    /// straight up (90 left to right, 180 top to bottom); or, with no `turn`, radially from the
    /// centre to the edges. The first and last colours are exactly the end pixels.
    pub fn gradient(&mut self, r: Rect, radius: f32, colors: &[(f32, Color)], turn: Option<f32>) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            return list.gradient(r, radius, colors, turn, self.scale, self.clip);
        }
        let s = self.scale;
        let (x0, y0, x1, y1) = ((r.x * s).round(), (r.y * s).round(), (r.right() * s).round(), (r.bottom() * s).round());
        let radius = (radius * s).min((x1 - x0) / 2.0).min((y1 - y0) / 2.0).max(0.0);
        let [cx0, cy0, cx1, cy1] = self.clip;
        let (left, top, right, bottom) = ((x0 as i32).max(cx0), (y0 as i32).max(cy0), (x1 as i32).min(cx1), (y1 as i32).min(cy1));
        if left >= right || top >= bottom {
            return;
        }
        // From the box's centre to its outermost pixels' centres, x and y; the line's
        // direction; and the distance along it from the centre to the outermost pixel.
        let (mid_x, mid_y, half_x, half_y) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, ((x1 - x0 - 1.0) / 2.0).max(0.5), ((y1 - y0 - 1.0) / 2.0).max(0.5));
        let (sin, cos) = turn.map_or((0.0, 0.0), |turn| turn.to_radians().sin_cos());
        let (reach, ends) = ((sin.abs() * half_x + cos.abs() * half_y).max(0.5), (radius.ceil() as i32).min(1 << 24));
        let far = |at: f32| at.clamp(-16_777_216.0, 16_777_216.0) as i32;
        let (ix0, iy0, ix1, iy1) = (far(x0), far(y0), far(x1), far(y1));
        if turn.is_some() && sin == 0.0 {
            return self.gradient_vertical([x0, y0, x1, y1], [ix0, iy0, ix1, iy1], [left, top, right, bottom], radius, ends, [mid_y, cos, 2.0 * reach], colors);
        }
        let denom = 2.0 * reach;
        if turn.is_none() {
            return self.gradient_radial([x0, y0, x1, y1], [ix0, iy0, ix1, iy1], [left, top, right, bottom], radius, ends, [mid_x, mid_y, 1.0 / half_x, 1.0 / half_y], colors);
        }
        for y in top..bottom {
            let (dy, cornered) = (y as f32 + 0.5 - mid_y, radius > 0.0 && (y < iy0 + ends || y >= iy1 - ends));
            let row = self.row(y, left, right);
            gradient_diag_row(row, left, y, [x0, y0, x1, y1], [ix0, ix1, ends], radius, cornered, [mid_x, sin, dy * cos, denom], colors);
        }
    }

    /// A radial gradient from box centre to edges: skips transparent outside-circle corners.
    #[allow(clippy::too_many_arguments)]
    fn gradient_radial(
        &mut self,
        [x0, y0, x1, y1]: [f32; 4],
        [ix0, iy0, ix1, iy1]: [i32; 4],
        [left, top, right, bottom]: [i32; 4],
        radius: f32,
        ends: i32,
        [mid_x, mid_y, inv_hx, inv_hy]: [f32; 4],
        colors: &[(f32, Color)],
    ) {
        let end_none = colors.last().is_none_or(|(_, c)| c.is_none());
        let last_t2 = colors.last().map_or(1.0, |(t, _)| *t * *t);
        for y in top..bottom {
            let dy_h = (y as f32 + 0.5 - mid_y) * inv_hy;
            let dy2 = dy_h * dy_h;
            if end_none && dy2 >= last_t2 {
                continue;
            }
            let cornered = radius > 0.0 && (y < iy0 + ends || y >= iy1 - ends);
            let row = self.row(y, left, right);
            gradient_radial_row(row, left, y, [x0, y0, x1, y1], [ix0, ix1, ends], radius, cornered, [mid_x, inv_hx, dy2, last_t2], end_none, colors);
        }
    }

    /// A vertical linear gradient (`sin == 0`): one colour per row, filled a run at a time.
    #[allow(clippy::too_many_arguments)]
    fn gradient_vertical(
        &mut self,
        [x0, y0, x1, y1]: [f32; 4],
        [ix0, iy0, ix1, iy1]: [i32; 4],
        [left, top, right, bottom]: [i32; 4],
        radius: f32,
        ends: i32,
        [mid_y, cos, denom]: [f32; 3],
        colors: &[(f32, Color)],
    ) {
        let from = (ix0 + ends).clamp(left, right);
        let to = (ix1 - ends).clamp(from, right);
        let (near_n, mid_n) = ((from - left) as usize, (to - from) as usize);
        for y in top..bottom {
            let dy = y as f32 + 0.5 - mid_y;
            let blend = Blend::new(color_at(colors, 0.5 + (-dy * cos) / denom));
            let row = self.row(y, left, right);
            if radius == 0.0 || (y >= iy0 + ends && y < iy1 - ends) {
                blend.span(row);
                continue;
            }
            let (near, rest) = row.split_at_mut(near_n);
            let (mid, far) = rest.split_at_mut(mid_n);
            near.iter_mut().enumerate().for_each(|(i, p)| *p = blend.over(*p, (inside(left + i as i32, y, x0, y0, x1, y1, radius) * 255.0) as u32));
            far.iter_mut().enumerate().for_each(|(i, p)| *p = blend.over(*p, (inside(to + i as i32, y, x0, y0, x1, y1, radius) * 255.0) as u32));
            blend.span(mid);
        }
    }

    /// A filled path, scaled by `size` and placed at `at`.
    pub fn fill(&mut self, path: &Path, at: Point, size: f32, color: Color) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            let (s, to) = (size * self.scale, pt(at.x * self.scale, at.y * self.scale));
            return list.fill_one(&mut |each| path.flatten(s, to, 1.0, each), color, self.scale, self.clip);
        }
        let (s, to) = (size * self.scale, pt(at.x * self.scale, at.y * self.scale));
        if !color.is_none() {
            self.fill_one(&mut |each| path.flatten(s, to, 1.0, each), color);
        }
    }

    /// A path's stroke, `width` thick (in path units, at least a pixel), with round caps and
    /// joins. Each segment is a round-capped bar, and overlaps (at every join, and all along a
    /// curve) count once: a curve's stroke is as smooth as a straight one's.
    pub fn stroke(&mut self, path: &Path, at: Point, size: f32, width: f32, color: Color) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            return list.stroke(path, at, size, width, color, self.scale, self.clip);
        }
        let (fine, [cx0, cy0, cx1, cy1]) = (FINE as f32, self.clip);
        let (s, to) = (size * self.scale * fine, pt(at.x * self.scale * fine, at.y * self.scale * fine));
        let reach = (width * s / 2.0).max(0.5 * fine) + SOFT;
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        path.flatten(s, to, fine, |a, b| {
            (x0, y0) = (x0.min(a.x).min(b.x), y0.min(a.y).min(b.y));
            (x1, y1) = (x1.max(a.x).max(b.x), y1.max(a.y).max(b.y));
        });
        // The pixels it reaches within the clip. (A subcell's coverage depends only on its
        // window position, not on where drawing is clipped.)
        let (left, top) = ((((x0 - reach) / fine).floor() as i32).max(cx0), (((y0 - reach) / fine).floor() as i32).max(cy0));
        let (right, bottom) = ((((x1 + reach) / fine).ceil() as i32).min(cx1), (((y1 + reach) / fine).ceil() as i32).min(cy1));
        if color.is_none() || left >= right || top >= bottom {
            return;
        }
        // Subcells are all clear between strokes: laying them down clears them.
        let (stride, mut cells) = ((right - left) as usize * FINE, std::mem::take(&mut self.cells));
        let used = stride * (bottom - top) as usize * FINE;
        cells.resize(cells.len().max(used), 0);
        path.flatten(s, to, fine, |a, b| thick(&mut cells[..used], stride, (left * FINE as i32, top * FINE as i32), a, b, reach));
        let blend = Blend::new(color);
        for (y, rows) in cells[..used].chunks_exact_mut(stride * FINE).enumerate() {
            lay(self.row(top + y as i32, left, right), rows, stride, blend);
        }
        self.cells = cells;
    }

    /// Fills whatever `edges` encloses in one colour, by the nonzero rule: as `fill_with`, but
    /// drawn by the GPU itself where it draws (`gpu-draw`).
    #[inline(always)]
    pub(crate) fn fill_one(&mut self, edges: Edges, color: Color) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            return list.fill_one(edges, color, self.scale, self.clip);
        }
        if color.is_none() {
            return;
        }
        if let Some(area) = self.summed(edges) {
            self.lay_summed_solid(&area, color);
        }
    }

    /// Fills whatever `edges` encloses. It is asked for its edges twice: for the bounds, then
    /// to draw. With `even_odd`, the even-odd rule; else nonzero. `ink` gives the colour of
    /// each covered pixel by its window position, so a shape can be filled with a gradient, as
    /// SVG drawings are.
    pub fn fill_with(&mut self, edges: Edges, even_odd: bool, ink: impl FnMut(i32, i32) -> Color) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            return list.fill_with(edges, even_odd, ink, self.scale, self.clip);
        }
        if let Some(area) = self.summed(edges) {
            self.lay_summed(&area, even_odd, ink);
        }
    }

    /// Fills a shape of several subpaths as `fill_with` does: `edges` in window pixels, each
    /// subpath's ending among them in `ends`. Where edges of two subpaths cross one pixel, its
    /// coverage is worked out apart (see `seams.rs`): two that meet there leave no seam.
    pub(crate) fn fill_subpaths(&mut self, edges: &[[Point; 2]], ends: &[usize], even_odd: bool, ink: impl FnMut(i32, i32) -> Color) {
        let mut each_edge = |each: &mut dyn FnMut(Point, Point)| edges.iter().for_each(|[a, b]| each(*a, *b));
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            return list.fill_with(&mut each_edge, even_odd, ink, self.scale, self.clip);
        }
        let Some(area) = self.summed(&mut each_edge) else { return };
        let exact = crate::seams::exact(&area, (edges, ends), even_odd);
        self.set_shares(&area, &exact);
        self.lay_summed(&area, even_odd, ink);
    }

    /// Fills the union of a shape's outlines, as a stroke is drawn: `edges` in window pixels,
    /// each outline's ending among them in `ends`. Each pixel is covered once by what they
    /// enclose, however often they wind round it (see `union_fill.rs`). `scratch` is reused.
    pub(crate) fn fill_union(&mut self, edges: &[[Point; 2]], ends: &[usize], scratch: &mut UnionFill, ink: impl FnMut(i32, i32) -> Color) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            let area = crate::gpu_draw::bounds(&mut |each| edges.iter().for_each(|[a, b]| each(*a, *b)), 1.0);
            return list.patch(area, self.clip, self.scale, |canvas| canvas.lay_union(edges, ends, scratch, ink));
        }
        self.lay_union(edges, ends, scratch, ink);
    }

    /// Fills the union of a shape's outlines on the CPU (see `fill_union`).
    fn lay_union(&mut self, edges: &[[Point; 2]], ends: &[usize], scratch: &mut UnionFill, ink: impl FnMut(i32, i32) -> Color) {
        let Some(area) = self.cleared(&mut |each| edges.iter().for_each(|[a, b]| each(*a, *b))) else { return };
        let mut cover = std::mem::take(&mut self.cover);
        scratch.sum_into(edges, ends, &area, &mut cover);
        self.cover = cover;
        self.lay_summed(&area, false, ink);
    }

    /// Sets the coverage of each pixel `exact` gives (by its cell, in order) in the coverage
    /// summed over `area`: its cell makes the sum there that share, and the next cell gives the
    /// difference back, so the sums past it stay.
    fn set_shares(&mut self, area: &Summed, exact: &[(usize, f32)]) {
        let (stride, _) = area.size();
        // The sum of the cells of `next`'s row before it.
        let (mut next, mut sum) = (0, 0.0);
        for &(cell, share) in exact {
            if cell / stride != next / stride {
                (next, sum) = (cell / stride * stride, 0.0);
            }
            sum += self.cover[next..=cell].iter().sum::<f32>();
            self.cover[cell] += share - sum;
            self.cover[cell + 1] -= share - sum;
            (next, sum) = (cell + 1, share);
        }
    }

    /// Sums the coverage of whatever `edges` encloses into `cover`: each edge adds its coverage
    /// of each pixel it crosses, and "all to the right is inside" after it, so a prefix sum
    /// along a row gives each pixel's coverage. Says where: nothing if nowhere drawn.
    fn summed(&mut self, edges: Edges) -> Option<Summed> {
        let area = self.cleared(edges)?;
        let (stride, h) = area.size();
        let mut cover = std::mem::take(&mut self.cover);
        edges(&mut |a, b| edge(&mut cover, stride, h, area.near(a), area.near(b)));
        self.cover = cover;
        Some(area)
    }

    /// Where whatever `edges` encloses has its coverage summed, with `cover` cleared to sum it:
    /// nothing if nowhere drawn.
    fn cleared(&mut self, edges: Edges) -> Option<Summed> {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        edges(&mut |a, b| {
            (x0, y0) = (x0.min(a.x).min(b.x), y0.min(a.y).min(b.y));
            (x1, y1) = (x1.max(a.x).max(b.x), y1.max(a.y).max(b.y));
        });
        // The shape's columns in this buffer, whatever is clipped: a pixel's coverage then
        // never depends on the clip. Of the rows, only those clipped in: each row is computed
        // alone.
        let [cx0, cy0, cx1, cy1] = self.clip;
        let (left, right) = ((x0.floor() as i32).max(self.origin.0), (x1.ceil() as i32).saturating_add(1).min(self.origin.0 + self.width));
        let (top, bottom) = ((y0.floor() as i32).max(cy0), (y1.ceil() as i32).min(cy1));
        let (from, to) = (left.max(cx0), right.min(cx1));
        if from >= to || top >= bottom {
            return None;
        }
        let area = Summed { left, right, top, bottom, from, to };
        let (stride, h) = area.size();
        self.cover.clear();
        self.cover.resize(stride * h, 0.0);
        Some(area)
    }

    /// Lays coverage summed over `area` down in `ink`: by the even-odd rule, or nonzero.
    fn lay_summed(&mut self, area: &Summed, even_odd: bool, mut ink: impl FnMut(i32, i32) -> Color) {
        self.sync_gdi([area.from, area.top, area.to, area.bottom]);
        let (cover, (stride, _)) = (std::mem::take(&mut self.cover), area.size());
        let (skipped, row_stride, span) = ((area.from - area.left) as usize, self.width as usize, (area.to - area.from) as usize);
        let mut at = ((area.top - self.origin.1) * self.width + (area.from - self.origin.0)) as usize;
        for (y, cells) in cover.chunks_exact(stride).enumerate() {
            let sum: f32 = cells[..skipped].iter().sum();
            lay_ink_row(&mut self.pixels[at..at + span], &cells[skipped..], sum, area.from, area.top + y as i32, even_odd, &mut ink);
            at += row_stride;
        }
        self.cover = cover;
    }

    /// Lays coverage summed over `area` down in a single colour by the nonzero rule.
    fn lay_summed_solid(&mut self, area: &Summed, color: Color) {
        self.sync_gdi([area.from, area.top, area.to, area.bottom]);
        let (cover, (stride, _)) = (std::mem::take(&mut self.cover), area.size());
        let (skipped, blend) = ((area.from - area.left) as usize, Blend::new(color));
        let (row_stride, span) = (self.width as usize, (area.to - area.from) as usize);
        let mut at = ((area.top - self.origin.1) * self.width + (area.from - self.origin.0)) as usize;
        for cells in cover.chunks_exact(stride) {
            let sum: f32 = cells[..skipped].iter().sum();
            lay_solid_row(&mut self.pixels[at..at + span], &cells[skipped..], sum, blend);
            at += row_stride;
        }
        self.cover = cover;
    }

    /// An image stretched to `r`: rows of `0xAARRGGBB` (not premultiplied), `width` per row.
    /// Enlarged, bilinear; reduced, each pixel the mean of the ones it covers.
    pub fn picture(&mut self, pixels: &[u32], width: usize, r: Rect) {
        self.rounded_picture(pixels, width, r, 0.0);
    }
    /// Internal `rounded_picture` carrying an optional stable cache key for `gpu-draw`.
    pub(crate) fn rounded_picture_cached(&mut self, cache_key: Option<u64>, pixels: &[u32], width: usize, r: Rect, radius: f32) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            return list.picture_cached(cache_key, pixels, width, r, radius, self.scale, self.clip);
        }
        let _ = cache_key;
        self.rounded_picture(pixels, width, r, radius);
    }
    /// The same, clipped to rounded corners of this radius (an avatar, an image in a card).
    pub fn rounded_picture(&mut self, pixels: &[u32], width: usize, r: Rect, radius: f32) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            return list.picture(pixels, width, r, radius, self.scale, self.clip);
        }
        let (s, height) = (self.scale, pixels.len() / width.max(1));
        let (x0, y0, x1, y1) = (whole(r.x * s), whole(r.y * s), whole(r.right() * s), whole(r.bottom() * s));
        let [cx0, cy0, cx1, cy1] = self.clip;
        let (from, to) = (x0.max(cx0), x1.min(cx1));
        if from >= to || y1 <= y0 || height == 0 {
            return;
        }
        let (step_x, step_y) = (width as f32 / (x1 - x0) as f32, height as f32 / (y1 - y0) as f32);
        if step_x > 1.0 || step_y > 1.0 {
            return self.shrunk(pixels, width, [x0, y0, x1, y1], radius * s);
        }
        // Blends two colours `t`/256 of the way: red and blue in one step, green and alpha in
        // another.
        let (covered, unscaled) = (corners([x0, y0, x1, y1], radius * s), x1 - x0 == width as i32 && y1 - y0 == height as i32);
        if unscaled {
            for y in y0.max(cy0)..y1.min(cy1) {
                let src = &pixels[(y - y0) as usize * width + (from - x0) as usize..];
                self.row(y, from, to).iter_mut().zip(src).enumerate().for_each(|(i, (p, &c))| *p = Color(c).over(*p, covered(from + i as i32, y)));
            }
            return;
        }
        let mix = |a: u32, b: u32, t: u32| ((((a & 0xff00ff) * (256 - t) + (b & 0xff00ff) * t) >> 8) & 0xff00ff) | (((a >> 8 & 0xff00ff) * (256 - t) + (b >> 8 & 0xff00ff) * t) & 0xff00_ff00);
        for y in y0.max(cy0)..y1.min(cy1) {
            // Where this pixel's centre falls in the image: between which two rows, and how
            // far.
            let v = (((y - y0) as f32 + 0.5) * step_y - 0.5).clamp(0.0, (height - 1) as f32);
            let (above, below, down) = (v as usize * width, (v as usize + 1).min(height - 1) * width, (v.fract() * 256.0) as u32);
            for (i, p) in self.row(y, from, to).iter_mut().enumerate() {
                let u = (((from - x0) as f32 + i as f32 + 0.5) * step_x - 0.5).clamp(0.0, (width - 1) as f32);
                let (left, right, along) = (u as usize, (u as usize + 1).min(width - 1), (u.fract() * 256.0) as u32);
                let color = mix(mix(pixels[above + left], pixels[above + right], along), mix(pixels[below + left], pixels[below + right], along), down);
                *p = Color(color).over(*p, covered(from + i as i32, y));
            }
        }
    }

    /// A video's frame left on the GPU, stretched to `r` with corners of this radius, where a
    /// GPU records this paint and can draw it from there: whether it does.
    #[cfg(all(feature = "video", feature = "gpu-draw", not(target_family = "wasm")))]
    pub(crate) fn video_frame(&mut self, frame: &crate::video::FrameOnGpu, r: Rect, radius: f32) -> bool {
        let (scale, clip) = (self.scale, self.clip);
        self.list.as_deref_mut().is_some_and(|list| list.video_frame(frame, r, radius, scale, clip))
    }

    /// An image drawn reduced over pixels `x0, y0` to `x1, y1`: each shows the mean of the
    /// image area on it.
    fn shrunk(&mut self, pixels: &[u32], width: usize, [x0, y0, x1, y1]: [i32; 4], radius: f32) {
        let height = pixels.len() / width;
        let (step_x, step_y) = (width as f32 / (x1 - x0) as f32, height as f32 / (y1 - y0) as f32);
        // The image span on pixel `i` along one axis, the image being `size` long: `step`
        // pixels of it. (Or one, where the image isn't reduced that way: interpolated between
        // neighbours.)
        let on = |i: i32, step: f32, size: usize| {
            let from = (i as f32 + 0.5) * step - step.max(1.0) / 2.0;
            [from.max(0.0), (from + step.max(1.0)).min(size as f32)]
        };
        let [cx0, cy0, cx1, cy1] = self.clip;
        let (first, covered) = (x0.max(cx0), corners([x0, y0, x1, y1], radius));
        for y in y0.max(cy0)..y1.min(cy1) {
            let [top, bottom] = on(y - y0, step_y, height);
            for (i, p) in self.row(y, first, x1.min(cx1)).iter_mut().enumerate() {
                let [left, right] = on(first - x0 + i as i32, step_x, width);
                *p = Color(mean(pixels, width, [left, top, right, bottom])).over(*p, covered(first + i as i32, y));
            }
        }
    }

    /// Draws a buffer of canvas pixels (premultiplied `0xAARRGGBB`), `width` per row, top left
    /// at `at` in window pixels: blended over what is there, or, if `solid` (no transparency),
    /// copied.
    pub fn pixels(&mut self, pixels: &[u32], width: usize, [x, y]: [i32; 2], solid: bool) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            return list.pixels(pixels, width, [x, y], self.clip);
        }
        let ([cx0, cy0, cx1, cy1], high) = (self.clip, (pixels.len() / width.max(1)) as i32);
        let (from, to) = (x.max(cx0), x.saturating_add(width as i32).min(cx1));
        if from >= to {
            return;
        }
        for row in y.max(cy0)..y.saturating_add(high).min(cy1) {
            let start = (row - y) as usize * width;
            let (under, block) = (self.row(row, from, to), &pixels[start + (from - x) as usize..start + (to - x) as usize]);
            match solid {
                true => under.copy_from_slice(block),
                false => under.iter_mut().zip(block).filter(|(_, over)| **over >> 24 != 0).for_each(|(under, &over)| *under = laid(over, *under)),
            }
        }
    }

    /// Draws a buffer something was drawn on in white (canvas pixels), `width` per row, top
    /// left at `at` in window pixels: each canvas pixel covered by the buffer's coverage, in
    /// the colour `color` gives for its window position. So overlapping strokes are drawn into
    /// such a buffer one by one and laid down at once, with a gradient.
    pub fn fill_mask(&mut self, block: &[u32], width: usize, [x, y]: [i32; 2], mut color: impl FnMut(i32, i32) -> Color) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            let area = [x, y, x.saturating_add(width as i32), y.saturating_add((block.len() / width.max(1)) as i32)];
            return list.patch(area, self.clip, self.scale, |canvas| canvas.fill_mask(block, width, [x, y], color));
        }
        let ([cx0, cy0, cx1, cy1], high) = (self.clip, (block.len() / width.max(1)) as i32);
        let (from, to) = (x.max(cx0), x.saturating_add(width as i32).min(cx1));
        if from >= to {
            return;
        }
        for row in y.max(cy0)..y.saturating_add(high).min(cy1) {
            let start = (row - y) as usize * width + (from - x) as usize;
            let covered = self.row(row, from, to).iter_mut().zip(&block[start..]).zip(from..).filter(|((_, cover), _)| **cover >> 24 != 0);
            covered.for_each(|((pixel, cover), x)| *pixel = color(x, row).over(*pixel, cover >> 24));
        }
    }
    /// Renamed to [`fill_mask`](Self::fill_mask).
    #[deprecated(since = "0.2.1", note = "renamed to `fill_mask`")]
    pub fn ink(&mut self, block: &[u32], width: usize, at: [i32; 2], color: impl FnMut(i32, i32) -> Color) {
        self.fill_mask(block, width, at, color);
    }

    /// Draws a coverage mask, one byte per pixel (0 none, 255 full): a glyph, as the text
    /// system draws it. `x` and `y` are window pixels.
    pub fn cover(&mut self, x: i32, y: i32, width: usize, cover: &[u8], color: Color) {
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            return list.mask(x, y, width, cover, color, self.clip);
        }
        if width == 0 || color.is_none() {
            return;
        }
        let [cx0, cy0, cx1, cy1] = self.clip;
        let (x0, x1) = ((x as i64).max(cx0 as i64), (x as i64 + width as i64).min(cx1 as i64));
        let (y0, y1) = ((y as i64).max(cy0 as i64), (y as i64 + (cover.len() / width) as i64).min(cy1 as i64));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        self.sync_gdi([x0 as i32, y0 as i32, x1 as i32, y1 as i32]);
        let (span, rows, stride, blend) = ((x1 - x0) as usize, (y1 - y0) as usize, self.width as usize, Blend::new(color));
        let mut dst = ((y0 as i32 - self.origin.1) * self.width + (x0 as i32 - self.origin.0)) as usize;
        let mut src = (y0 - y as i64) as usize * width + (x0 - x as i64) as usize;
        if blend.is_solid() {
            for _ in 0..rows {
                blend.mask::<true, false>(&mut self.pixels[dst..dst + span], &cover[src..src + span]);
                dst += stride;
                src += width;
            }
            return;
        }
        for _ in 0..rows {
            blend.mask::<false, false>(&mut self.pixels[dst..dst + span], &cover[src..src + span]);
            dst += stride;
            src += width;
        }
    }

    /// Draws a filled rectangle with individual corner radii (`Corners`).
    #[cold]
    #[inline(never)]
    pub fn rounded_corners(&mut self, r: Rect, corners: Corners, color: Color) {
        if corners.is_uniform() {
            return self.rounded(r, corners.top_left, color);
        }
        #[cfg(feature = "gpu-draw")]
        if self.list.is_some() {
            let (area, clip, scale) = (self.pixels_of(r), self.clip, self.scale);
            return self.list.as_deref_mut().unwrap().patch(area, clip, scale, |canvas| canvas.rounded_corners(r, corners, color));
        }
        if color.is_none() || r.is_empty() {
            return;
        }
        let s = self.scale;
        let bounds = [(r.x * s).round(), (r.y * s).round(), (r.right() * s).round(), (r.bottom() * s).round()];
        let [cx0, cy0, cx1, cy1] = self.clip;
        let (left, top, right, bottom) = ((bounds[0] as i32).max(cx0), (bounds[1] as i32).max(cy0), (bounds[2] as i32).min(cx1), (bounds[3] as i32).min(cy1));
        if left >= right || top >= bottom {
            return;
        }
        let radii = clamp_corners(corners, s, bounds[2] - bounds[0], bounds[3] - bounds[1]);
        let blend = Blend::new(color);
        let (flat_top, flat_bot) = ((bounds[1] + radii[0].max(radii[1])).ceil() as i32, (bounds[3] - radii[2].max(radii[3])).floor() as i32);
        for y in top..bottom {
            let row = self.row(y, left, right);
            if y >= flat_top && y < flat_bot {
                blend.span(row);
            } else {
                fill_corners_row(row, left, y as f32 + 0.5, bounds, radii, blend);
            }
        }
    }

    /// Draws individual per-side borders (`Insets { left, top, right, bottom }`) inside `r`,
    /// respecting per-corner `corners`.
    #[cold]
    #[inline(never)]
    pub fn border_sides(&mut self, r: Rect, corners: Corners, sides: Insets, color: Color) {
        if corners.is_uniform() && sides.left == sides.top && sides.left == sides.right && sides.left == sides.bottom {
            return self.border(r, corners.top_left, sides.left, color);
        }
        #[cfg(feature = "gpu-draw")]
        if self.list.is_some() {
            let (area, clip, scale) = (self.pixels_of(r), self.clip, self.scale);
            return self.list.as_deref_mut().unwrap().patch(area, clip, scale, |canvas| canvas.border_sides(r, corners, sides, color));
        }
        if color.is_none() || r.is_empty() || sides.left.max(sides.top).max(sides.right).max(sides.bottom) <= 0.0 {
            return;
        }
        let s = self.scale;
        let bounds = [(r.x * s).round(), (r.y * s).round(), (r.right() * s).round(), (r.bottom() * s).round()];
        let [bl, bt, br, bb] = [sides.left, sides.top, sides.right, sides.bottom].map(|v| if v > 0.0 { (v * s).round().max(1.0) } else { 0.0 });
        let [cx0, cy0, cx1, cy1] = self.clip;
        let (left, top, right, bottom) = ((bounds[0] as i32).max(cx0), (bounds[1] as i32).max(cy0), (bounds[2] as i32).min(cx1), (bounds[3] as i32).min(cy1));
        if left >= right || top >= bottom {
            return;
        }
        let blend = Blend::new(color);
        if corners.max_radius() <= 0.0 {
            let (ix0, iy0, ix1, iy1) = ((bounds[0] + bl) as i32, (bounds[1] + bt) as i32, (bounds[2] - br) as i32, (bounds[3] - bb) as i32);
            self.fill_box([left, top, right, iy0.min(bottom)], blend);
            self.fill_box([left, iy1.max(top).max(iy0), right, bottom], blend);
            let (mt, mb) = (iy0.max(top), iy1.min(bottom));
            if mt < mb {
                self.fill_box([left, mt, ix0.min(right), mb], blend);
                self.fill_box([ix1.max(left).max(ix0), mt, right, mb], blend);
            }
            return;
        }
        let out_r = clamp_corners(corners, s, bounds[2] - bounds[0], bounds[3] - bounds[1]);
        let inner = [bounds[0] + bl, bounds[1] + bt, bounds[2] - br, bounds[3] - bb];
        let has_in = inner[0] < inner[2] && inner[1] < inner[3];
        let in_r = if has_in {
            let raw = Corners {
                top_left: (out_r[0] - bl.max(bt)).max(0.0),
                top_right: (out_r[1] - br.max(bt)).max(0.0),
                bottom_right: (out_r[2] - br.max(bb)).max(0.0),
                bottom_left: (out_r[3] - bl.max(bb)).max(0.0),
            };
            clamp_corners(raw, 1.0, inner[2] - inner[0], inner[3] - inner[1])
        } else {
            [0.0; 4]
        };
        let (in_top, in_bot) = if has_in { ((inner[1] + in_r[0].max(in_r[1])).ceil() as i32, (inner[3] - in_r[2].max(in_r[3])).floor() as i32) } else { (bottom, top) };
        let (in_left, in_right) = ((inner[0].ceil() as i32).clamp(left, right), (inner[2].floor() as i32).clamp(left, right));
        for y in top..bottom {
            let flat = has_in && y >= in_top && y < in_bot;
            if flat {
                self.fill_side_spans(y, left, right, in_left, in_right, bl > 0.0, br > 0.0, blend);
                continue;
            }
            fill_border_row(self.row(y, left, right), left, y as f32 + 0.5, bounds, out_r, has_in.then_some((inner, in_r)), blend);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_side_spans(&mut self, y: i32, left: i32, right: i32, in_left: i32, in_right: i32, has_l: bool, has_r: bool, blend: Blend) {
        if has_l && left < in_left {
            blend.span(self.row(y, left, in_left));
        }
        if has_r && in_right < right {
            blend.span(self.row(y, in_right, right));
        }
    }

    /// Draws a custom outer or inset shadow (`Shadow`) around or inside `r` with `corners`.
    #[cold]
    #[inline(never)]
    pub fn shadow_custom(&mut self, r: Rect, corners: Corners, shadow: Shadow) {
        #[cfg(feature = "gpu-draw")]
        if self.list.is_some() {
            let reach = shadow.outer_reach();
            let (area, clip, scale) = (self.pixels_of(if reach > 0.0 { r.grow(reach + 1.0) } else { r }), self.clip, self.scale);
            return self.list.as_deref_mut().unwrap().patch(area, clip, scale, |canvas| canvas.shadow_custom(r, corners, shadow));
        }
        if shadow.color.is_none() || r.is_empty() {
            return;
        }
        match shadow.inset {
            true => self.shadow_inset(r, corners, shadow),
            false => self.shadow_outer(r, corners, shadow),
        }
    }

    /// Draws an inset shadow inside `r`.
    fn shadow_inset(&mut self, r: Rect, corners: Corners, shadow: Shadow) {
        let s = self.scale;
        let (ox, oy, blur, spread) = (shadow.offset[0] * s, shadow.offset[1] * s, shadow.blur.max(0.0) * s, shadow.spread * s);
        let base = [r.x * s, r.y * s, r.right() * s, r.bottom() * s];
        let [cx0, cy0, cx1, cy1] = self.clip;
        let (left, top, right, bottom) = ((base[0].floor() as i32).max(cx0), (base[1].floor() as i32).max(cy0), (base[2].ceil() as i32).min(cx1), (base[3].ceil() as i32).min(cy1));
        if left >= right || top >= bottom {
            return;
        }
        let out_r = clamp_corners(corners, s, base[2] - base[0], base[3] - base[1]);
        let lit = [base[0] + ox + spread, base[1] + oy + spread, base[2] + ox - spread, base[3] + oy - spread];
        let lit_opt = (lit[0] < lit[2] && lit[1] < lit[3]).then(|| {
            let lr = clamp_corners(Corners::from(out_r.map(|v| (v - spread).max(0.0))), 1.0, lit[2] - lit[0], lit[3] - lit[1]);
            (lit, lr)
        });
        let blend = Blend::new(shadow.color);
        for y in top..bottom {
            let py = y as f32 + 0.5;
            fill_inset_shadow_row(self.row(y, left, right), left, py, base, out_r, lit_opt, blur, blend);
        }
    }

    /// Draws a custom outer shadow around `r`.
    fn shadow_outer(&mut self, r: Rect, corners: Corners, shadow: Shadow) {
        let s = self.scale;
        let (ox, oy, blur, spread) = (shadow.offset[0] * s, shadow.offset[1] * s, shadow.blur.max(0.0) * s, shadow.spread * s);
        let shape = [r.x * s + ox - spread, r.y * s + oy - spread, r.right() * s + ox + spread, r.bottom() * s + oy + spread];
        if shape[0] >= shape[2] || shape[1] >= shape[3] {
            return;
        }
        let [cx0, cy0, cx1, cy1] = self.clip;
        let (left, top) = (((shape[0] - blur - 1.0).floor() as i32).max(cx0), ((shape[1] - blur - 1.0).floor() as i32).max(cy0));
        let (right, bottom) = (((shape[2] + blur + 1.0).ceil() as i32).min(cx1), ((shape[3] + blur + 1.0).ceil() as i32).min(cy1));
        if left >= right || top >= bottom {
            return;
        }
        let adj = Corners::from(corners.array().map(|v| if v > 0.0 { (v * s + spread).max(0.0) } else { 0.0 }));
        let radii = clamp_corners(adj, 1.0, shape[2] - shape[0], shape[3] - shape[1]);
        let blend = Blend::new(shadow.color);
        for y in top..bottom {
            let py = y as f32 + 0.5;
            fill_outer_shadow_row(self.row(y, left, right), left, py, shape, radii, blur, blend);
        }
    }

    /// Blits premultiplied offscreen `src` (`src_area` in window pixels) onto `self` with
    /// bilinear filtering, scaled by `scale_xy` and rotated `rotate_deg` clockwise around
    /// `center_px`.
    #[cold]
    #[inline(never)]
    pub(crate) fn blit_transformed(&mut self, src: &[u32], src_area: [i32; 4], dst_area: [i32; 4], center_px: [f32; 2], scale_xy: [f32; 2], rotate_deg: f32) {
        let (sw, sh) = ((src_area[2] - src_area[0]).max(0), (src_area[3] - src_area[1]).max(0));
        if sw == 0 || sh == 0 || scale_xy[0].abs() < 1e-4 || scale_xy[1].abs() < 1e-4 {
            return;
        }
        let [cx0, cy0, cx1, cy1] = self.clip;
        let (left, top, right, bottom) = (dst_area[0].max(cx0), dst_area[1].max(cy0), dst_area[2].min(cx1), dst_area[3].min(cy1));
        if left >= right || top >= bottom {
            return;
        }
        let (sin, cos) = rotate_deg.to_radians().sin_cos();
        let (inv_sx, inv_sy) = (1.0 / scale_xy[0], 1.0 / scale_xy[1]);
        let (cx, cy, ox, oy) = (center_px[0], center_px[1], src_area[0] as f32, src_area[1] as f32);
        let (dux, duy) = (cos * inv_sx, -sin * inv_sy);
        #[cfg(feature = "gpu-draw")]
        if let Some(list) = self.list.as_deref_mut() {
            let (pw, ph) = ((right - left) as usize, (bottom - top) as usize);
            let mut patch = vec![0u32; pw * ph];
            for (ry, y) in (top..bottom).enumerate() {
                let (dy, dx0) = ((y as f32 + 0.5) - cy, (left as f32 + 0.5) - cx);
                let ux = (dx0 * cos + dy * sin) * inv_sx + cx - ox - 0.5;
                let uy = (-dx0 * sin + dy * cos) * inv_sy + cy - oy - 0.5;
                blit_transformed_row(&mut patch[ry * pw..(ry + 1) * pw], src, sw, sh, [ux, uy], [dux, duy]);
            }
            return list.pixels(&patch, pw, [left, top], self.clip);
        }
        for y in top..bottom {
            let dy = (y as f32 + 0.5) - cy;
            let dx0 = (left as f32 + 0.5) - cx;
            let ux = (dx0 * cos + dy * sin) * inv_sx + cx - ox - 0.5;
            let uy = (-dx0 * sin + dy * cos) * inv_sy + cy - oy - 0.5;
            blit_transformed_row(self.row(y, left, right), src, sw, sh, [ux, uy], [dux, duy]);
        }
    }
}

/// Blurs an ARGB pixel buffer `buf` (`w`×`h`) in place using a 3-pass separable box blur
/// approximating a Gaussian of radius `radius_px` (O(1) per pixel, exact identity on solid
/// colours). For larger radii (`radius_px >= 6` and `w, h >= 8`), blurs at half resolution with
/// bilinear upsampling for ~4× higher throughput.
#[cold]
#[inline(never)]
pub(crate) fn blur_pixels(buf: &mut [u32], tmp: &mut Vec<u32>, w: usize, h: usize, radius_px: usize) {
    if w == 0 || h == 0 || radius_px == 0 {
        return;
    }
    if radius_px >= 12 && w >= 16 && h >= 16 {
        blur_quarter(buf, tmp, w, h, radius_px);
        return;
    }
    if radius_px >= 6 && w >= 8 && h >= 8 {
        blur_half(buf, tmp, w, h, radius_px);
        return;
    }
    let k = (radius_px * 5 / 12).clamp(1, 32);
    tmp.resize(w * h, 0);
    for _ in 0..3 {
        blur_h(buf, tmp, w, h, k);
        blur_v(tmp, buf, w, h, k);
    }
}

/// Quarter-resolution 3-pass box blur (`2×` downsample twice, blur, `2×` upsample twice):
/// visually identical to Gaussian frost for `radius_px >= 12` and ~4× faster than half-res.
fn blur_quarter(buf: &mut [u32], tmp: &mut Vec<u32>, w: usize, h: usize, radius_px: usize) {
    let (hw, hh) = (w.div_ceil(2), h.div_ceil(2));
    let (qw, qh) = (hw.div_ceil(2), hh.div_ceil(2));
    let k = (radius_px * 5 / 48).clamp(1, 16);
    tmp.resize(hw * hh + qw * qh * 2, 0);
    let (half, rest) = tmp.split_at_mut(hw * hh);
    let (small, work) = rest.split_at_mut(qw * qh);
    downsample_2x(buf, w, h, half, hw, hh);
    downsample_2x(half, hw, hh, small, qw, qh);
    for _ in 0..3 {
        blur_h(small, work, qw, qh, k);
        blur_v(work, small, qw, qh, k);
    }
    upsample_2x(small, qw, qh, half, hw, hh);
    upsample_2x(half, hw, hh, buf, w, h);
}

/// Half-resolution 3-pass box blur with 2×2 box downsample and bilinear upsample (exact identity
/// on solid colours, ~4× faster for frosted-glass panels).
fn blur_half(buf: &mut [u32], tmp: &mut Vec<u32>, w: usize, h: usize, radius_px: usize) {
    let (hw, hh) = (w.div_ceil(2), h.div_ceil(2));
    let k = (radius_px * 5 / 24).clamp(1, 24);
    tmp.resize(hw * hh * 2, 0);
    let (small, work) = tmp.split_at_mut(hw * hh);
    downsample_2x(buf, w, h, small, hw, hh);
    for _ in 0..3 {
        blur_h(small, work, hw, hh, k);
        blur_v(work, small, hw, hh, k);
    }
    upsample_2x(small, hw, hh, buf, w, h);
}

fn downsample_2x(src: &[u32], w: usize, h: usize, dst: &mut [u32], hw: usize, hh: usize) {
    for y in 0..hh {
        let (y0, y1) = (y * 2, (y * 2 + 1).min(h - 1));
        let (r0, r1) = (&src[y0 * w..(y0 + 1) * w], &src[y1 * w..(y1 + 1) * w]);
        for (x, out) in dst[y * hw..(y + 1) * hw].iter_mut().enumerate() {
            let (x0, x1) = (x * 2, (x * 2 + 1).min(w - 1));
            let (a, b, c, d) = (r0[x0], r0[x1], r1[x0], r1[x1]);
            let rb = ((a & 0x00ff_00ff) + (b & 0x00ff_00ff) + (c & 0x00ff_00ff) + (d & 0x00ff_00ff) + 0x0002_0002) >> 2 & 0x00ff_00ff;
            let ag = ((a >> 8 & 0x00ff_00ff) + (b >> 8 & 0x00ff_00ff) + (c >> 8 & 0x00ff_00ff) + (d >> 8 & 0x00ff_00ff) + 0x0002_0002) >> 2 & 0x00ff_00ff;
            *out = rb | ag << 8;
        }
    }
}

#[inline(always)]
fn avg2(a: u32, b: u32) -> u32 {
    (((a ^ b) & 0xfefe_fefe) >> 1) + (a & b)
}

fn upsample_even_row(r0: &[u32], drow: &mut [u32], last_x: usize) {
    for (sx, pair) in drow.chunks_mut(2).enumerate() {
        let a = r0[sx];
        pair[0] = a;
        if pair.len() == 2 {
            pair[1] = avg2(a, r0[(sx + 1).min(last_x)]);
        }
    }
}

fn upsample_odd_row(r0: &[u32], r1: &[u32], drow: &mut [u32], last_x: usize) {
    for (sx, pair) in drow.chunks_mut(2).enumerate() {
        let left = avg2(r0[sx], r1[sx]);
        pair[0] = left;
        if pair.len() == 2 {
            let nx = (sx + 1).min(last_x);
            pair[1] = avg2(left, avg2(r0[nx], r1[nx]));
        }
    }
}

fn upsample_2x(src: &[u32], hw: usize, hh: usize, dst: &mut [u32], w: usize, h: usize) {
    let last_x = hw - 1;
    for y in 0..h {
        let (sy0, sy1) = (y >> 1, ((y + 1) >> 1).min(hh - 1));
        let (r0, r1, drow) = (&src[sy0 * hw..(sy0 + 1) * hw], &src[sy1 * hw..(sy1 + 1) * hw], &mut dst[y * w..(y + 1) * w]);
        if y & 1 == 0 {
            upsample_even_row(r0, drow, last_x);
        } else {
            upsample_odd_row(r0, r1, drow, last_x);
        }
    }
}

/// One horizontal sliding-window box blur pass of radius `k` (`win = 2*k + 1`).
fn blur_h(src: &[u32], dst: &mut [u32], w: usize, h: usize, k: usize) {
    let win = (2 * k + 1) as u64;
    let inv = (1u64 << 24) / win + 1;
    let last = w - 1;
    for y in 0..h {
        let (srow, drow) = (&src[y * w..(y + 1) * w], &mut dst[y * w..(y + 1) * w]);
        let (mut sa, mut sr, mut sg, mut sb) = unpack_scaled(srow[0], (k + 1) as u32);
        for x in 1..=k {
            add_px(&mut sa, &mut sr, &mut sg, &mut sb, srow[x.min(last)]);
        }
        for (x, out) in drow.iter_mut().enumerate() {
            *out = pack_blurred(sa, sr, sg, sb, inv);
            let old = srow[x.saturating_sub(k)];
            let new = srow[(x + k + 1).min(last)];
            step_px(&mut sa, &mut sr, &mut sg, &mut sb, old, new);
        }
    }
}

/// One vertical sliding-window box blur pass of radius `k` (`win = 2*k + 1`), written row-major
/// so every memory access streams sequentially through L1 cache.
fn blur_v(src: &[u32], dst: &mut [u32], w: usize, h: usize, k: usize) {
    let win = (2 * k + 1) as u64;
    let inv = (1u64 << 24) / win + 1;
    let last = h - 1;
    let mut sums = vec![[0u32; 4]; w];
    for (s, &px) in sums.iter_mut().zip(&src[..w]) {
        let (a, r, g, b) = unpack_scaled(px, (k + 1) as u32);
        *s = [a, r, g, b];
    }
    for y in 1..=k {
        let row = &src[y.min(last) * w..y.min(last) * w + w];
        for ([sa, sr, sg, sb], &px) in sums.iter_mut().zip(row) {
            add_px(sa, sr, sg, sb, px);
        }
    }
    for y in 0..h {
        let drow = &mut dst[y * w..y * w + w];
        let old_row = &src[y.saturating_sub(k) * w..y.saturating_sub(k) * w + w];
        let new_row = &src[(y + k + 1).min(last) * w..(y + k + 1).min(last) * w + w];
        for ((([sa, sr, sg, sb], out), &old), &new) in sums.iter_mut().zip(drow).zip(old_row).zip(new_row) {
            *out = pack_blurred(*sa, *sr, *sg, *sb, inv);
            step_px(sa, sr, sg, sb, old, new);
        }
    }
}

#[inline(always)]
fn unpack_scaled(px: u32, n: u32) -> (u32, u32, u32, u32) {
    ((px >> 24) * n, ((px >> 16) & 0xff) * n, ((px >> 8) & 0xff) * n, (px & 0xff) * n)
}
#[inline(always)]
fn add_px(sa: &mut u32, sr: &mut u32, sg: &mut u32, sb: &mut u32, px: u32) {
    (*sa, *sr, *sg, *sb) = (*sa + (px >> 24), *sr + ((px >> 16) & 0xff), *sg + ((px >> 8) & 0xff), *sb + (px & 0xff));
}
#[inline(always)]
fn step_px(sa: &mut u32, sr: &mut u32, sg: &mut u32, sb: &mut u32, old: u32, new: u32) {
    *sa = *sa + (new >> 24) - (old >> 24);
    *sr = *sr + ((new >> 16) & 0xff) - ((old >> 16) & 0xff);
    *sg = *sg + ((new >> 8) & 0xff) - ((old >> 8) & 0xff);
    *sb = *sb + (new & 0xff) - (old & 0xff);
}
#[inline(always)]
fn pack_blurred(sa: u32, sr: u32, sg: u32, sb: u32, inv: u64) -> u32 {
    let a = ((sa as u64 * inv) >> 24) as u32;
    let r = ((sr as u64 * inv) >> 24) as u32;
    let g = ((sg as u64 * inv) >> 24) as u32;
    let b = ((sb as u64 * inv) >> 24) as u32;
    a << 24 | r << 16 | g << 8 | b
}

#[inline(always)]
fn mix_cover(dst: u32, px: u32, cov: u32) -> u32 {
    if cov == 255 {
        px
    } else if cov == 0 {
        dst
    } else {
        between(dst, px, cov)
    }
}

/// Clamps `corners` (scaled by `scale`) to fit within `w × h` without adjacent arcs overlapping.
#[inline]
fn clamp_corners(corners: Corners, scale: f32, w: f32, h: f32) -> [f32; 4] {
    let mut r = corners.array().map(|v| (v * scale).max(0.0));
    let k =
        (w / (r[0] + r[1]).max(f32::MIN_POSITIVE)).min(w / (r[3] + r[2]).max(f32::MIN_POSITIVE)).min(h / (r[0] + r[3]).max(f32::MIN_POSITIVE)).min(h / (r[1] + r[2]).max(f32::MIN_POSITIVE)).min(1.0);
    if k < 1.0 {
        r = r.map(|v| v * k);
    }
    r
}

/// Signed distance from `(px, py)` to a rounded rectangle `[x0, y0, x1, y1]` with corner radii
/// `[top_left, top_right, bottom_right, bottom_left]` (negative inside, positive outside).
#[inline(always)]
fn sdf_corners(px: f32, py: f32, [x0, y0, x1, y1]: [f32; 4], [tl, tr, br, bl]: [f32; 4]) -> f32 {
    let (mx, my) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
    let rad = if py < my {
        if px < mx { tl } else { tr }
    } else if px < mx {
        bl
    } else {
        br
    };
    let qx = (px - mx).abs() - ((x1 - x0) * 0.5 - rad);
    let qy = (py - my).abs() - ((y1 - y0) * 0.5 - rad);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rad
}

fn fill_corners_row(row: &mut [u32], left: i32, py: f32, bounds: [f32; 4], radii: [f32; 4], blend: Blend) {
    for (i, dst) in row.iter_mut().enumerate() {
        let cov = ((0.5 - sdf_corners((left + i as i32) as f32 + 0.5, py, bounds, radii)).clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
        if cov != 0 {
            *dst = blend.over(*dst, cov);
        }
    }
}

fn fill_border_row(row: &mut [u32], left: i32, py: f32, bounds: [f32; 4], out_r: [f32; 4], inner: Option<([f32; 4], [f32; 4])>, blend: Blend) {
    for (i, dst) in row.iter_mut().enumerate() {
        let px = (left + i as i32) as f32 + 0.5;
        let c_out = (0.5 - sdf_corners(px, py, bounds, out_r)).clamp(0.0, 1.0);
        let c_in = inner.map_or(0.0, |(ib, ir)| (0.5 - sdf_corners(px, py, ib, ir)).clamp(0.0, 1.0));
        let cov = ((c_out - c_in).max(0.0) * 255.0 + 0.5) as u32;
        if cov != 0 {
            *dst = blend.over(*dst, cov);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_inset_shadow_row(row: &mut [u32], left: i32, py: f32, base: [f32; 4], out_r: [f32; 4], lit: Option<([f32; 4], [f32; 4])>, blur: f32, blend: Blend) {
    let inv_blur = 1.0 / blur.max(1.0);
    for (i, dst) in row.iter_mut().enumerate() {
        let px = (left + i as i32) as f32 + 0.5;
        let c_box = (0.5 - sdf_corners(px, py, base, out_r)).clamp(0.0, 1.0);
        if c_box <= 0.0 {
            continue;
        }
        let strength = match lit {
            None => 1.0,
            Some((lb, lr)) if blur <= 0.0 => (sdf_corners(px, py, lb, lr) + 0.5).clamp(0.0, 1.0),
            Some((lb, lr)) => {
                let t = ((sdf_corners(px, py, lb, lr) + blur) * inv_blur).clamp(0.0, 1.0);
                t * t
            }
        };
        let cov = (c_box * strength * 255.0 + 0.5) as u32;
        if cov != 0 {
            *dst = blend.over(*dst, cov);
        }
    }
}

fn fill_outer_shadow_row(row: &mut [u32], left: i32, py: f32, shape: [f32; 4], radii: [f32; 4], blur: f32, blend: Blend) {
    let inv_blur = 1.0 / blur.max(1.0);
    let max_r = radii[0].max(radii[1]).max(radii[2]).max(radii[3]);
    let right = left + row.len() as i32;
    let solid_y = py >= shape[1] + max_r && py <= shape[3] - max_r;
    let (in_l, in_r) = if solid_y { (((shape[0] + max_r).ceil() as i32).clamp(left, right), ((shape[2] - max_r).floor() as i32).clamp(left, right)) } else { (left, left) };
    let (left_n, mid_n) = ((in_l - left) as usize, (in_r - in_l).max(0) as usize);
    let (near, rest) = row.split_at_mut(left_n);
    let (mid, far) = rest.split_at_mut(mid_n);
    for (i, dst) in near.iter_mut().enumerate() {
        outer_shadow_px(dst, (left + i as i32) as f32 + 0.5, py, shape, radii, blur, inv_blur, blend);
    }
    if !mid.is_empty() {
        blend.span(mid);
    }
    for (i, dst) in far.iter_mut().enumerate() {
        outer_shadow_px(dst, (in_l + mid_n as i32 + i as i32) as f32 + 0.5, py, shape, radii, blur, inv_blur, blend);
    }
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn outer_shadow_px(dst: &mut u32, px: f32, py: f32, shape: [f32; 4], radii: [f32; 4], blur: f32, inv_blur: f32, blend: Blend) {
    let d = sdf_corners(px, py, shape, radii);
    let strength = if blur <= 0.0 { (0.5 - d).clamp(0.0, 1.0) } else { (1.0 - d * inv_blur).clamp(0.0, 1.0).powi(2) };
    let cov = (strength * 255.0 + 0.5) as u32;
    if cov != 0 {
        *dst = blend.over(*dst, cov);
    }
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn gradient_diag_row(row: &mut [u32], left: i32, y: i32, box_r: [f32; 4], [ix0, ix1, ends]: [i32; 3], radius: f32, cornered: bool, [mid_x, sin, dy_cos, denom]: [f32; 4], colors: &[(f32, Color)]) {
    for (i, p) in row.iter_mut().enumerate() {
        let x = left + i as i32;
        let dx = x as f32 + 0.5 - mid_x;
        let c = color_at(colors, 0.5 + (dx * sin - dy_cos) / denom);
        if c.is_none() {
            continue;
        }
        let cov = if cornered && (x < ix0 + ends || x >= ix1 - ends) { (inside(x, y, box_r[0], box_r[1], box_r[2], box_r[3], radius) * 255.0) as u32 } else { 255 };
        *p = c.over(*p, cov);
    }
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn gradient_radial_row(
    row: &mut [u32],
    left: i32,
    y: i32,
    box_r: [f32; 4],
    [ix0, ix1, ends]: [i32; 3],
    radius: f32,
    cornered: bool,
    [mid_x, inv_hx, dy2, last_t2]: [f32; 4],
    end_none: bool,
    colors: &[(f32, Color)],
) {
    for (i, p) in row.iter_mut().enumerate() {
        let x = left + i as i32;
        let nx = (x as f32 + 0.5 - mid_x) * inv_hx;
        let d2 = nx * nx + dy2;
        if end_none && d2 >= last_t2 {
            continue;
        }
        let c = color_at(colors, d2.sqrt());
        if c.is_none() {
            continue;
        }
        let cov = if cornered && (x < ix0 + ends || x >= ix1 - ends) { (inside(x, y, box_r[0], box_r[1], box_r[2], box_r[3], radius) * 255.0) as u32 } else { 255 };
        *p = c.over(*p, cov);
    }
}

/// Copies a faded layer region premultiplied by `solid` into a tight patch for `gpu-draw`.
#[cfg(feature = "gpu-draw")]
fn fill_faded_layer(dst: &mut [u32], layer: &[u32], area: [i32; 4], [left, top, right, bottom]: [i32; 4], solid: u32) {
    let (wide, pw) = ((area[2] - area[0]) as usize, (right - left) as usize);
    for (ry, y) in (top..bottom).enumerate() {
        let from = (y - area[1]) as usize * wide + (left - area[0]) as usize;
        dst[ry * pw..(ry + 1) * pw].iter_mut().zip(&layer[from..from + pw]).for_each(|(d, s)| *d = between(0, *s, solid));
    }
}

/// Packs rounded-corner masked blurred pixels into a tight premultiplied patch for `gpu-draw`.
#[cfg(feature = "gpu-draw")]
fn fill_blurred_patch(masked: &mut [u32], src: &[u32], [ax0, ay0, ax1, _]: [i32; 4], [x0, y0, x1, y1]: [i32; 4], rect_px: [i32; 4], cr: i32, covered: &impl Fn(i32, i32) -> u32) {
    let (aw, span) = ((ax1 - ax0) as usize, (x1 - x0) as usize);
    for (ry, y) in (y0..y1).enumerate() {
        let from = (y - ay0) as usize * aw + (x0 - ax0) as usize;
        let (srow, drow) = (&src[from..from + span], &mut masked[ry * span..(ry + 1) * span]);
        if cr == 0 || (y >= rect_px[1] + cr && y < rect_px[3] - cr) {
            drow.copy_from_slice(srow);
            continue;
        }
        drow.iter_mut().zip(srow).enumerate().for_each(|(i, (d, &px))| *d = between(0, px, covered(x0 + i as i32, y)));
    }
}

fn blit_transformed_row(row: &mut [u32], src: &[u32], sw: i32, sh: i32, [mut ux, mut uy]: [f32; 2], [dux, duy]: [f32; 2]) {
    for dst in row.iter_mut() {
        let px = sample_premul_bilinear(src, sw, sh, ux, uy);
        if px >> 24 != 0 {
            *dst = laid(px, *dst);
        }
        ux += dux;
        uy += duy;
    }
}

/// Bilinearly samples a premultiplied `0xAARRGGBB` buffer (`w × h`), returning `0` outside bounds.
#[inline(always)]
fn sample_premul_bilinear(src: &[u32], w: i32, h: i32, ux: f32, uy: f32) -> u32 {
    if ux <= -1.0 || uy <= -1.0 || ux >= w as f32 || uy >= h as f32 {
        return 0;
    }
    let (ix, iy) = (ux.floor() as i32, uy.floor() as i32);
    let (wx, wy) = (((ux - ix as f32) * 255.0 + 0.5) as u32, ((uy - iy as f32) * 255.0 + 0.5) as u32);
    let at = |x: i32, y: i32| if x >= 0 && x < w && y >= 0 && y < h { src[(y * w + x) as usize] } else { 0 };
    let top = between(at(ix, iy), at(ix + 1, iy), wx);
    let bot = between(at(ix, iy + 1), at(ix + 1, iy + 1), wx);
    between(top, bot, wy)
}

/// Interpolates from pixel `from` to pixel `to` by `along` (0 none, 255 all): each channel in
/// its own byte, rounded as `laid` does.
#[inline(always)]
fn between(from: u32, to: u32, along: u32) -> u32 {
    let w_from = 255 - along;
    let rb = (from & 0x00ff_00ff) * w_from + (to & 0x00ff_00ff) * along + 0x0080_0080;
    let ag = (from >> 8 & 0x00ff_00ff) * w_from + (to >> 8 & 0x00ff_00ff) * along + 0x0080_0080;
    ((rb + (rb >> 8 & 0x00ff_00ff)) >> 8 & 0x00ff_00ff) | ((ag + (ag >> 8 & 0x00ff_00ff)) >> 8 & 0x00ff_00ff) << 8
}

/// Composites premultiplied pixel `over` onto `under`.
#[inline(always)]
fn laid(over: u32, under: u32) -> u32 {
    let clear = 255 - (over >> 24);
    if clear == 0 || clear == 255 {
        return if clear == 0 { over } else { under };
    }
    // Two channels of the lower pixel at a time, times the upper's transparency, over 255: each
    // stays in its own byte.
    let part = |pair: u32| {
        let prod = pair * clear + 0x0080_0080;
        (prod + (prod >> 8 & 0x00ff_00ff)) >> 8 & 0x00ff_00ff
    };
    over + (part(under & 0x00ff_00ff) | part(under >> 8 & 0x00ff_00ff) << 8)
}

/// Lays one row of summed path coverage down in `ink`.
#[inline(always)]
fn lay_ink_row(row: &mut [u32], cells: &[f32], mut sum: f32, from: i32, py: i32, even_odd: bool, ink: &mut impl FnMut(i32, i32) -> Color) {
    for ((p, &cell), x) in row.iter_mut().zip(cells).zip(from..) {
        sum += cell;
        // Winding twice, four times… is as good as zero.
        let share = if even_odd { (sum - 2.0 * (sum / 2.0).round()).abs() } else { sum.abs().min(1.0) };
        // The colour is asked for only where the shape is: it may be costly.
        if share > 0.0 {
            *p = ink(x, py).over(*p, (share * 255.0 + 0.5) as u32);
        }
    }
}

/// Lays one row of summed path coverage down in a single colour by the nonzero rule.
#[inline(always)]
fn lay_solid_row(row: &mut [u32], cells: &[f32], mut sum: f32, blend: Blend) {
    let solid = blend.is_solid();
    for (p, &cell) in row.iter_mut().zip(cells) {
        sum += cell;
        if sum == 0.0 {
            continue;
        }
        let share = sum.abs().min(1.0);
        *p = if solid && share >= 1.0 { blend.fill() } else { blend.over(*p, (share * 255.0 + 0.5) as u32) };
    }
}

/// Shadow coverage (`0..=255`) at corner distance `dist`, with interior value `below` (`0.0` or
/// `1.0`).
#[inline(always)]
fn shadow_cov(dist: f32, radius: f32, reach: f32, below: f32) -> u32 {
    let away = dist - radius;
    let near = if away > -1.0 { (1.0 - away / reach).clamp(0.0, 1.0) } else { below };
    (near * near * 255.0) as u32
}

/// Precomputes 1D horizontal shadow edge alpha bytes (`dy == 0`, `below == 0`), trimming leading
/// and trailing zeros: returns `(offset, len)` of the active slice inside `buf`.
fn shadow_profile(buf: &mut [u8; 64], start: i32, len: usize, [x_lo, x_hi]: [f32; 2], [radius, reach]: [f32; 2], blend: Blend) -> (usize, usize) {
    let (mut first, mut last) = (len, 0usize);
    for (i, slot) in buf[..len].iter_mut().enumerate() {
        let px = (start + i as i32) as f32 + 0.5;
        let dx = (x_lo - px).max(px - x_hi).max(0.0);
        let a = blend.effective(shadow_cov(dx, radius, reach, 0.0)) as u8;
        *slot = a;
        if a != 0 {
            (first, last) = (first.min(i), i + 1);
        }
    }
    if first < last { (first, last - first) } else { (0, 0) }
}

/// Fills a symmetric `side`x`side` shadow corner mask pair (`[top, bot]`), exploiting
/// `(x, y) == (y, x)`.
fn fill_shadow_corner([top, bot]: &mut [[u8; 1024]; 2], radius: f32, reach: f32, side: usize) {
    let sf = side as f32;
    for ly in 0..side {
        let dy = sf - (ly as f32 + 0.5);
        let dy2 = dy * dy;
        for lx in ly..side {
            let dx = sf - (lx as f32 + 0.5);
            let dist = (dx * dx + dy2).sqrt();
            let (bt, bb) = (shadow_cov(dist, radius, reach, 0.0) as u8, shadow_cov(dist, radius, reach, 1.0) as u8);
            (top[ly * side + lx], top[lx * side + ly]) = (bt, bt);
            (bot[ly * side + lx], bot[lx * side + ly]) = (bb, bb);
        }
    }
}

/// Blends the left or right corner edge of one shadow row (`dx > 0` possible).
#[inline(always)]
fn shadow_edge(row: &mut [u32], start: i32, [x_lo, x_hi]: [f32; 2], dy2: f32, [radius, reach, limit, inner_lim, below]: [f32; 5], blend: Blend) {
    for (i, p) in row.iter_mut().enumerate() {
        let px = (start + i as i32) as f32 + 0.5;
        let dx = (x_lo - px).max(px - x_hi).max(0.0);
        let d2 = dx * dx + dy2;
        if d2 >= limit {
            continue;
        }
        let cov = if d2 < inner_lim { (below != 0.0) as u32 * 255 } else { shadow_cov(d2.sqrt(), radius, reach, below) };
        if cov != 0 {
            *p = blend.over(*p, cov);
        }
    }
}

/// Per-pixel coverage of a rounded rect or outline at `(x, y)`.
#[cold]
#[inline(never)]
fn ring_cover_at(x: i32, y: i32, [x0, y0, x1, y1]: [f32; 4], radius: f32, thick: f32) -> f32 {
    if thick == f32::NEG_INFINITY {
        return inside(x, y, x0 + 0.5, y0 + 0.5, x1 - 0.5, y1 - 0.5, (radius - 0.5).max(0.0));
    }
    let outer = inside(x, y, x0, y0, x1, y1, radius);
    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
    // Inside the hole's bounding box but outside its rounded corner counts as outline.
    if !thick.is_finite() || outer <= 0.0 || px < x0 + thick || px > x1 - thick || py < y0 + thick || py > y1 - thick {
        return outer;
    }
    outer - inside(x, y, x0 + thick, y0 + thick, x1 - thick, y1 - thick, (radius - thick).max(0.0)).min(outer)
}

/// Fills a local `ends`x`ends` corner mask for a non-canonical rounded rect/outline.
#[cold]
#[inline(never)]
fn fill_local_corner(mask: &mut [u8; 256], bounds: [f32; 4], [x0, y0]: [i32; 2], radius: f32, thick: f32, ends: i32) {
    for ly in 0..ends {
        for lx in 0..ends {
            mask[(ly * ends + lx) as usize] = (ring_cover_at(x0 + lx, y0 + ly, bounds, radius, thick) * 255.0) as u8;
        }
    }
}

/// Fills a symmetric `ends`x`ends` quarter-corner mask at the origin, exploiting `(x, y) == (y, x)`.
fn fill_origin_corner(mask: &mut [u8; 256], radius: f32, thick: f32, ends: usize) {
    let (hollow, inner_r) = (thick.is_finite(), (radius - thick).max(0.0));
    let (inner_edge, bias) = (thick + inner_r, if thick == f32::NEG_INFINITY { 0.0 } else { 0.5 });
    for ly in 0..ends {
        let (py, dy) = (ly as f32 + 0.5, radius - (ly as f32 + 0.5));
        let idy = inner_edge - py;
        for lx in ly..ends {
            let (px, dx) = (lx as f32 + 0.5, radius - (lx as f32 + 0.5));
            let outer = if dx > 0.0 && dy > 0.0 { (radius - (dx * dx + dy * dy).sqrt() + bias).clamp(0.0, 1.0) } else { 1.0 };
            let cov = if !hollow || outer <= 0.0 || px < thick || py < thick {
                outer
            } else {
                let idx = inner_edge - px;
                let inner = if idx > 0.0 && idy > 0.0 { (inner_r - (idx * idx + idy * idy).sqrt() + 0.5).clamp(0.0, 1.0) } else { 1.0 };
                outer - inner.min(outer)
            };
            let byte = (cov * 255.0) as u8;
            mask[ly * ends + lx] = byte;
            mask[lx * ends + ly] = byte;
        }
    }
}

/// Fixed-size zero-initialized quarter-corner mask stored in a [`MaskCache`].
trait ZeroMask: Copy {
    const ZERO: Self;
}
impl ZeroMask for [u8; 256] {
    const ZERO: Self = [0; 256];
}
impl ZeroMask for [[u8; 1024]; 2] {
    const ZERO: Self = [[0; 1024]; 2];
}

/// Small per-thread FIFO cache of quarter-corner masks, keyed by two `f32` bit patterns.
struct MaskCache<T, const N: usize> {
    keys: [(u32, u32); N],
    masks: [T; N],
    next: usize,
}

impl<T: ZeroMask, const N: usize> MaskCache<T, N> {
    #[cold]
    #[inline(never)]
    fn boxed() -> Box<Self> {
        Box::new(MaskCache { keys: [(u32::MAX, u32::MAX); N], masks: [T::ZERO; N], next: 0 })
    }
    fn get(&mut self, a: f32, b: f32, fill: impl FnOnce(&mut T)) -> &T {
        let key = (a.to_bits(), b.to_bits());
        if let Some(i) = self.keys.iter().position(|&k| k == key) {
            return &self.masks[i];
        }
        self.insert(key, fill)
    }
    #[cold]
    #[inline(never)]
    fn insert(&mut self, key: (u32, u32), fill: impl FnOnce(&mut T)) -> &T {
        let slot = self.next;
        self.next = (slot + 1) % N;
        self.keys[slot] = key;
        fill(&mut self.masks[slot]);
        &self.masks[slot]
    }
}

type CacheSlot<T, const N: usize> = RefCell<Option<Box<MaskCache<T, N>>>>;

thread_local! {
    static CORNERS: CacheSlot<[u8; 256], 8> = const { RefCell::new(None) };
    static SHADOWS: CacheSlot<[[u8; 1024]; 2], 2> = const { RefCell::new(None) };
}

/// Per-pixel coverage of a path, one byte per pixel (0 none, 255 full), in a `width` by
/// `height` block with top left at `origin`: how glyphs and icons are cached, to draw in any
/// colour with [`Canvas::cover`]. Path units are scaled by `size`. With `stroke` above 0, the
/// path's stroke, that wide in path units, round-capped; else the filled path.
pub fn coverage(path: &Path, size: f32, stroke: f32, origin: (i32, i32), width: usize, height: usize) -> Vec<u8> {
    if stroke > 0.0 {
        // As in `Canvas::stroke`.
        let (fine, stride, mut cells) = (FINE as f32, width * FINE, vec![0u8; width * FINE * height * FINE]);
        let reach = (stroke * size / 2.0).max(0.5) * fine + SOFT;
        path.flatten(size * fine, pt(0.0, 0.0), fine, |a, b| thick(&mut cells, stride, (origin.0 * FINE as i32, origin.1 * FINE as i32), a, b, reach));
        return cells.chunks_exact((stride * FINE).max(1)).flat_map(|rows| (0..width).map(move |x| covered(rows, stride, x) as u8)).collect();
    }
    let (stride, mut cells) = (width + 2, vec![0.0f32; (width + 2) * height]);
    let mut add = |a: Point, b: Point| edge(&mut cells, stride, height, pt(a.x - origin.0 as f32, a.y - origin.1 as f32), pt(b.x - origin.0 as f32, b.y - origin.1 as f32));
    path.flatten(size, pt(0.0, 0.0), 1.0, &mut add);
    // As in `fill_with`: a prefix sum along a row gives each pixel's coverage.
    let mut covers = Vec::with_capacity(width * height);
    for row in cells.chunks_exact(stride) {
        let mut sum = 0.0;
        covers.extend(row[..width].iter().map(|cell| {
            sum += cell;
            (sum.abs().min(1.0) * 255.0) as u8
        }));
    }
    covers
}

/// A pixel position, rounded: clamped to ±16 million (0 for NaN), so any two are an `i32`
/// apart. (A page's rects may be any size; a screen's never come near.)
fn whole(at: f32) -> i32 {
    at.round().clamp(-16_777_216.0, 16_777_216.0) as i32
}

/// Per-pixel coverage of an image spanning `x0, y0` to `x1, y1` (pixels) with corners of this
/// radius: full everywhere except near a rounded corner.
fn corners([x0, y0, x1, y1]: [i32; 4], radius: f32) -> impl Fn(i32, i32) -> u32 {
    let radius = radius.min((x1 - x0) as f32 / 2.0).min((y1 - y0) as f32 / 2.0).max(0.0);
    let (left, top, right, bottom) = (x0 as f32, y0 as f32, x1 as f32, y1 as f32);
    move |x, y| if radius > 0.0 { (inside(x, y, left, top, right, bottom, radius) * 255.0) as u32 } else { 255 }
}

/// How far inside a rounded rectangle a pixel's centre is: 1 well inside, 0 outside, between
/// along a corner's curve.
#[inline(always)]
fn inside(px: i32, py: i32, x0: f32, y0: f32, x1: f32, y1: f32, radius: f32) -> f32 {
    let (x, y) = (px as f32 + 0.5, py as f32 + 0.5);
    let (dx, dy) = ((x0 + radius - x).max(x - (x1 - radius)), (y0 + radius - y).max(y - (y1 - radius)));
    // Only in a corner does the distance to its circle matter.
    if dx > 0.0 && dy > 0.0 { (radius - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0) } else { 1.0 }
}

/// The colour `along` a gradient of stops `colors` (ascending): the two it lies between,
/// blended; before the first or past the last, that one.
#[inline]
pub(crate) fn color_at(colors: &[(f32, Color)], along: f32) -> Color {
    if let &[a, b] = colors {
        return match along {
            _ if along >= b.0 => b.1,
            _ if along <= a.0 => a.1,
            _ => a.1.lerp(b.1, (along - a.0) / (b.0 - a.0)),
        };
    }
    let after = colors.partition_point(|color| color.0 <= along);
    match (after.checked_sub(1).map(|before| colors[before]), colors.get(after)) {
        (Some(before), Some(after)) => before.1.lerp(after.1, (along - before.0) / (after.0 - before.0)),
        (Some(only), None) | (None, Some(&only)) => only.1,
        (None, None) => Color::NONE,
    }
}

/// The mean colour of an image area from `left, top` to `right, bottom`, in (fractional)
/// pixels. (Each pixel counts by its alpha.)
fn mean(pixels: &[u32], width: usize, [left, top, right, bottom]: [f32; 4]) -> u32 {
    let mut sum = [0.0f32; 4];
    for y in top as usize..bottom.ceil() as usize {
        let high = bottom.min(y as f32 + 1.0) - top.max(y as f32);
        for x in left as usize..right.ceil() as usize {
            let (pixel, part) = (pixels[y * width + x], high * (right.min(x as f32 + 1.0) - left.max(x as f32)));
            let solid = (pixel >> 24) as f32 * part;
            sum = [sum[0] + solid, sum[1] + (pixel >> 16 & 255) as f32 * solid, sum[2] + (pixel >> 8 & 255) as f32 * solid, sum[3] + (pixel & 255) as f32 * solid];
        }
    }
    let (area, solid) = ((right - left) * (bottom - top), sum[0].max(1e-6));
    let [how_solid, red, green, blue] = [sum[0] / area, sum[1] / solid, sum[2] / solid, sum[3] / solid].map(|part| (part + 0.5).min(255.0) as u32);
    how_solid << 24 | red << 16 | green << 8 | blue
}

/// An image halved each way, and its width: each pixel the mean of the four it covers (two,
/// along an odd edge).
pub(crate) fn halve(pixels: &[u32], width: usize) -> (usize, Vec<u32>) {
    let (height, wide) = (pixels.len() / width.max(1), width.div_ceil(2));
    let at = |x: usize, y: usize| pixels[y.min(height - 1) * width + x.min(width - 1)];
    let four = |x: usize, y: usize| [at(x, y), at(x + 1, y), at(x, y + 1), at(x + 1, y + 1)];
    // The mean of four pixels in integers; each colour counts by its alpha.
    let mean = |four: [u32; 4]| {
        let solid: u32 = four.iter().map(|pixel| pixel >> 24).sum();
        let part = |shift: u32| (four.iter().map(|pixel| (pixel >> shift & 255) * (pixel >> 24)).sum::<u32>() + solid / 2) / solid.max(1);
        ((solid + 2) / 4) << 24 | part(16) << 16 | part(8) << 8 | part(0)
    };
    (wide, (0..wide * height.div_ceil(2)).map(|i| mean(four(i % wide * 2, i / wide * 2))).collect())
}

/// Lays a round-capped segment onto the subcells near it, `stride` per row, the first being
/// subcell `origin`. A subcell is covered (255 fully) by how much lies inside the line's edge,
/// at `reach` minus `SOFT` from its middle: as if the edge passed straight by the subcell at
/// the segment's slant (see `Square`). Each subcell keeps the maximum any segment gives it, so
/// overlaps count once. (At the caps the edge is also taken at the segment's slant: where
/// segments join the next one's side covers that, and a line's end is off by a few hundredths
/// of a subcell at most.)
fn thick(cells: &mut [u8], stride: usize, origin: (i32, i32), a: Point, b: Point, reach: f32) {
    let ((dx, dy), rows) = ((b.x - a.x, b.y - a.y), (cells.len() / stride.max(1)) as i32);
    // Reciprocals taken once, for all subcells.
    let (per_long, per_down) = (1.0 / (dx * dx + dy * dy).max(1e-12), if dy == 0.0 { 0.0 } else { 1.0 / dy });
    // No subcell further from the middle than half the line plus half the square, at its slant,
    // is covered: the cells around are not visited.
    let square = Square::of(dx, dy, reach - SOFT);
    let reach = square.deep;
    let first = ((a.y.min(b.y) - reach).floor() as i32).saturating_sub(origin.1).max(0);
    let last = ((a.y.max(b.y) + reach).ceil() as i32).saturating_sub(origin.1).min(rows);
    for y in first..last {
        // The part of the segment this row's subcells can be near, and from that the row's
        // subcells that can be.
        let down = (y + origin.1) as f32 + 0.5 - a.y;
        let (u, v) = if dy == 0.0 { (0.0, 1.0) } else { ((down - reach) * per_down, (down + reach) * per_down) };
        let (p, q) = (a.x + u.clamp(0.0, 1.0) * dx, a.x + v.clamp(0.0, 1.0) * dx);
        let from = ((p.min(q) - reach).floor() as i32).saturating_sub(origin.0).clamp(0, stride as i32);
        let to = ((p.max(q) + reach).ceil() as i32).saturating_sub(origin.0).min(stride as i32).max(from);
        let row = &mut cells[y as usize * stride..][from as usize..to as usize];
        let down_dy = down * dy;
        for (cell, x) in row.iter_mut().zip(from..) {
            // The distance from the subcell's centre to the nearest point of the segment.
            let across = (x + origin.0) as f32 + 0.5 - a.x;
            let along = ((across * dx + down_dy) * per_long).clamp(0.0, 1.0);
            let (ex, ey) = (across - along * dx, down - along * dy);
            let away = (ex * ex + ey * ey).sqrt();
            *cell = (*cell).max(square.cover(away));
        }
    }
}

/// The exact area of a subcell inside the edge of a line passing straight by it, at any slant.
/// Seen along the edge's normal, a square spans `a + b` (the smaller and larger of the normal's
/// components, for a unit-length normal). Its first `a` is a widening corner, then `b - a` at
/// full width, then the other corner: the area inside the edge is a sum of four such corners,
/// each as large as the edge reaches past its start. What depends only on the slant is computed
/// once per segment.
struct Square {
    a: f32,
    b: f32,
    /// How deep into the square the edge lies, from its outermost corner, for a subcell centred
    /// on the line: half the line's width plus half the square.
    deep: f32,
    /// 1 / (2ab): the area scale of the corners.
    per: f32,
}

impl Square {
    /// For a line `half` wide each side, going `dx` across and `dy` down.
    fn of(dx: f32, dy: f32, half: f32) -> Square {
        let long = dx.hypot(dy);
        let (p, q) = if long > 0.0 { ((dy / long).abs(), (dx / long).abs()) } else { (0.0, 1.0) };
        // An exactly horizontal or vertical line is taken as slanted a hair, which changes no
        // subcell by a tenth of a 255th and avoids dividing by zero: a pixel-aligned line
        // covers its pixels fully, and nothing of the next.
        let (a, b) = (p.min(q).max(1.0 / 1024.0), p.max(q).max(std::f32::consts::FRAC_1_SQRT_2));
        Square { a, b, deep: half + (a + b) / 2.0, per: 1.0 / (2.0 * a * b) }
    }
    /// The coverage (255 full) of a subcell whose centre is `away` from the line's middle.
    /// (Branch-free between the corners, so the CPU computes many subcells at once.)
    #[inline(always)]
    fn cover(&self, away: f32) -> u8 {
        let (Square { a, b, per, .. }, deep) = (self, self.deep - away);
        let corner = |past: f32| past.max(0.0) * past.max(0.0);
        let cover = (corner(deep) - corner(deep - *a) - corner(deep - *b) + corner(deep - *a - *b)) * *per;
        (cover.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
    }
}

/// Draws one pixel row's subcells onto it in a colour, and clears the subcells. Where eight
/// subcells in a row are clear in every subcell row (nearly everywhere under a thin line in a
/// wide area), their pixels are skipped at once.
fn lay(pixels: &mut [u32], rows: &mut [u8], stride: usize, blend: Blend) {
    let (r0, r1) = rows.split_at_mut(stride);
    for (group, x) in pixels.chunks_mut(GROUP).zip((0..).step_by(GROUP)) {
        let off = x * FINE;
        // Fewer than eight subcells, at a row's end, are never skipped.
        let eight = |row: &[u8]| row[off..].first_chunk::<8>().map_or(1, |cells| u64::from_ne_bytes(*cells));
        if eight(r0) | eight(r1) == 0 {
            continue;
        }
        for (i, p) in group.iter_mut().enumerate() {
            let at = (x + i) * FINE;
            let cov = (r0[at] as u32 + r0[at + 1] as u32 + r1[at] as u32 + r1[at + 1] as u32) >> 2;
            if cov > 0 {
                *p = blend.over(*p, cov);
            }
        }
        let end = (off + 8).min(stride);
        r0[off..end].fill(0);
        r1[off..end].fill(0);
    }
}

/// The stroke coverage of pixel `x`, 255 full: the mean of its subcells. `cells` holds one
/// pixel row's subcell rows, `stride` per row.
#[inline(always)]
fn covered(cells: &[u8], stride: usize, x: usize) -> u32 {
    let at = x * FINE;
    (cells[at] as u32 + cells[at + 1] as u32 + cells[stride + at] as u32 + cells[stride + at + 1] as u32) >> 2
}

/// Where a shape's coverage is summed (see `Canvas::summed`), in window pixels: the buffer
/// columns it reaches (`left` to `right`) and of them those drawn (`from` to `to`), and the rows
/// drawn (`top` to `bottom`). Each row has two cells more than pixels, for what edges at its far
/// right add past its end.
pub(crate) struct Summed {
    left: i32,
    right: i32,
    top: i32,
    bottom: i32,
    from: i32,
    to: i32,
}

impl Summed {
    /// Cells per row, and rows.
    pub(crate) fn size(&self) -> (usize, usize) {
        ((self.right - self.left) as usize + 2, (self.bottom - self.top) as usize)
    }

    /// A window point in pixels from the first cell.
    pub(crate) fn near(&self, p: Point) -> Point {
        pt(p.x - self.left as f32, p.y - self.top as f32)
    }
}

/// The pixels an edge from `a` to `b` crosses in each row it reaches, in rows of `stride` cells
/// (two more than pixels), `h` of them: for each, the row and the edge's least and greatest x
/// there (see `in_row`).
pub(crate) fn rows(stride: usize, h: usize, a: Point, b: Point, mut each: impl FnMut(usize, f32, f32)) {
    if a.y == b.y {
        return;
    }
    let (a, b) = if a.y < b.y { (a, b) } else { (b, a) };
    let (slope, wide) = ((b.x - a.x) / (b.y - a.y), (stride - 2) as f32);
    for y in (a.y.max(0.0) as usize)..h.min(b.y.ceil().max(0.0) as usize) {
        let (_, x0, x1) = in_row([a, b], slope, wide, y);
        each(y, x0, x1);
    }
}

/// An edge's part in row `y`, the edge going down from `a` to `b`, `slope` across per row down:
/// its height there, and its least and greatest x, from its own ends (not the row above, so a
/// row comes out the same in any buffer). Left of the buffer, `wide` pixels across, counts as
/// its first pixel, right of it as just past its last.
#[inline(always)]
fn in_row([a, b]: [Point; 2], slope: f32, wide: f32, y: usize) -> (f32, f32, f32) {
    let (from, to) = ((y as f32).max(a.y), ((y + 1) as f32).min(b.y));
    let (p, q) = ((a.x + (from - a.y) * slope).clamp(0.0, wide), (a.x + (to - a.y) * slope).clamp(0.0, wide));
    let (x0, x1) = if p < q { (p, q) } else { (q, p) };
    (to - from, x0, x1)
}

/// Adds one edge of a shape to the coverage of the pixels it crosses, in rows of `stride`
/// cells. (After font-rs, by Raph Levien: each pixel gets the area of it right of the edge.)
pub(crate) fn edge(cover: &mut [f32], stride: usize, h: usize, a: Point, b: Point) {
    if a.y == b.y {
        return;
    }
    // Walk it downward; an upward edge counts negatively.
    let (dir, a, b) = if a.y < b.y { (1.0, a, b) } else { (-1.0, b, a) };
    let (slope, wide) = ((b.x - a.x) / (b.y - a.y), (stride - 2) as f32);
    for y in (a.y.max(0.0) as usize)..h.min(b.y.ceil().max(0.0) as usize) {
        let (high, x0, x1) = in_row([a, b], slope, wide, y);
        let d = high * dir;
        let (first, last) = (x0.floor() as usize, x1.ceil() as usize);
        // The span's start and end, from the first pixel it touches.
        let (row, start, end) = (&mut cover[y * stride..], x0 - first as f32, x1 - first as f32);
        if last <= first + 1 {
            // It stays within one pixel in this row.
            let mid = 0.5 * (start + end);
            row[first] += d - d * mid;
            row[first + 1] += d * mid;
            continue;
        }
        // It crosses several: each gets its part of the slanted edge.
        let run = 1.0 / (end - start);
        let head = 0.5 * run * (1.0 - start) * (1.0 - start);
        let into_last = end - (last - first) as f32 + 1.0;
        let tail = 0.5 * run * into_last * into_last;
        row[first] += d * head;
        if last == first + 2 {
            row[first + 1] += d * (1.0 - head - tail);
        } else {
            let (second, step) = (run * (1.5 - start), d * run);
            row[first + 1] += d * (second - head);
            row[first + 2..last - 1].iter_mut().for_each(|c| *c += step);
            let before = second + (last - first - 3) as f32 * run;
            row[last - 1] += d * (1.0 - before - tail);
        }
        row[last] += d * tail;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(w: usize, h: usize) -> Vec<u32> {
        vec![0; w * h]
    }

    #[test]
    fn a_rectangle_fills_exactly_its_pixels() {
        let mut px = block(8, 8);
        Canvas::new(&mut px, 8, 8, (0, 0), 1.0).rect(rect(2.0, 3.0, 4.0, 2.0), Color::WHITE);
        let lit: Vec<usize> = px.iter().enumerate().filter(|(_, p)| **p != 0).map(|(i, _)| i).collect();
        assert_eq!(lit, [26, 27, 28, 29, 34, 35, 36, 37]);
    }

    #[test]
    fn a_picture_drawn_smaller_shows_the_mean_of_what_falls_on_each_pixel() {
        // Eight by eight, black and white checks. Reduced to four, two or one pixels, every
        // pixel is half black, half white: grey; to three, a little more of one or the other.
        let checks: Vec<u32> = (0..64).map(|i| if (i % 8 + i / 8) % 2 == 0 { 0xff00_0000 } else { 0xffff_ffff }).collect();
        for (side, greys) in [(4usize, 0x7f..=0x80), (2, 0x7f..=0x80), (1, 0x7f..=0x80), (3, 0x78..=0x87)] {
            let mut px = block(side, side);
            Canvas::new(&mut px, side, side, (0, 0), 1.0).picture(&checks, 8, rect(0.0, 0.0, side as f32, side as f32));
            assert!(px.iter().all(|p| greys.contains(&(p & 255)) && p >> 24 == 255), "drawn {side} wide: {px:x?}");
        }
        // Halved, an image is the mean of each four pixels; transparent pixels give no colour,
        // only transparency. (Three wide: red, clear, blue. Two wide: red half clear, and blue
        // alone.)
        let (red, clear, blue) = (0xffff_0000, 0x0000_ff00, 0xff00_00ff);
        assert_eq!(halve(&[red, clear, blue, red, clear, blue], 3), (2, vec![0x80ff_0000, blue]));
    }

    #[test]
    fn a_shadow_is_dark_right_from_the_lower_edge_of_its_box() {
        // A box with rounded corners from 10 to 30 over a white page: its shadow reaches 8 and
        // is 2 lower. Just under the box the page is darkest, with no pale seam between box and
        // shadow; further down it fades, and beyond its reach it is white.
        let mut px = vec![0xffff_ffffu32; 48 * 48];
        Canvas::new(&mut px, 48, 48, (0, 0), 1.0).shadow(rect(10.0, 10.0, 20.0, 20.0), 6.0, 8.0, Color::BLACK.with_alpha(0.4));
        let grey = |y: usize| px[y * 48 + 20] & 255;
        assert!(grey(30) == grey(31) && grey(31) < grey(34) && grey(34) < grey(38), "{:?}", [30, 31, 32, 34, 38, 44].map(grey));
        assert_eq!((grey(44), grey(20)), (255, 255), "white past its reach, and under the box (which covers that)");
    }

    #[test]
    fn nothing_is_drawn_outside_the_clip_or_the_block() {
        let mut px = block(8, 8);
        let mut c = Canvas::new(&mut px, 8, 8, (0, 0), 1.0);
        c.clip(rect(4.0, 0.0, 100.0, 100.0));
        c.rounded(rect(-10.0, -10.0, 100.0, 100.0), 3.0, Color::WHITE);
        c.stroke(&Path::svg("M-5 4h30"), pt(0.0, 0.0), 1.0, 2.0, Color::WHITE);
        assert!(px.chunks(8).all(|row| row[..4].iter().all(|p| *p == 0) && row[4..].iter().all(|p| *p != 0)));
    }

    /// The names 0.2.1 replaced still work, and draw what the new ones do.
    #[test]
    #[allow(deprecated)]
    fn the_old_names_draw_as_the_new_ones() {
        let mask: Vec<u32> = (0..16).map(|at| (at * 16) << 24 | 0x00ff_ffff).collect();
        let draw = |old: bool| {
            let mut px = block(8, 8);
            let mut c = Canvas::new(&mut px, 8, 8, (0, 0), 1.0);
            let fill = |c: &mut Canvas| c.rounded(rect(0.0, 0.0, 8.0, 8.0), 0.0, Color::WHITE);
            let color = |x: i32, y: i32| Color::rgb(0x10_2030 + (x * 8 + y) as u32);
            match old {
                true => (c.held_to(rect(2.0, 2.0, 3.0, 3.0), fill), c.ink(&mask, 4, [5, 4], color)),
                false => (c.with_clip(rect(2.0, 2.0, 3.0, 3.0), fill), c.fill_mask(&mask, 4, [5, 4], color)),
            };
            px
        };
        let new = draw(false);
        assert_eq!(draw(true), new);
        assert_eq!(new.iter().filter(|p| **p == Color::WHITE.0).count(), 9, "the clip held the fill to 3 by 3 pixels");
        assert!(new[5 * 8 + 6] != 0, "the mask laid down its colours");
    }

    #[test]
    fn a_strip_of_a_window_holds_the_same_pixels_as_the_whole() {
        let draw = |c: &mut Canvas| {
            c.rounded(rect(1.0, 1.0, 14.0, 14.0), 5.0, Color::rgb(0x8b93ff));
            c.border(rect(1.0, 1.0, 14.0, 14.0), 5.0, 1.0, Color::WHITE);
            c.fill(&Path::svg("M8 1.8 9.4 6.6 14.2 8 9.4 9.4 8 14.2 6.6 9.4 1.8 8 6.6 6.6z"), pt(0.0, 0.0), 1.0, Color::BLACK);
            c.stroke(&Path::svg("M2.5 7a4.5 4.5 0 1 0 9 0a4.5 4.5 0 1 0-9 0M10.5 10.5 14 14"), pt(0.3, 0.6), 1.0, 1.5, Color::WHITE);
        };
        let mut whole = block(16, 16);
        draw(&mut Canvas::new(&mut whole, 16, 16, (0, 0), 1.0));
        let mut strip = block(16, 4);
        draw(&mut Canvas::new(&mut strip, 16, 4, (0, 8), 1.0));
        assert_eq!(strip[..], whole[8 * 16..12 * 16]);
    }

    /// A path's stroke coverage per pixel, computed the slow way: counting which of 16 by 16
    /// sample points per pixel lie within half the line width of the path.
    fn counted(d: &str, px: usize, stroke: f32) -> Vec<f32> {
        let (scale, mut pieces) = (px as f32 / 16.0, Vec::new());
        Path::svg(d).flatten(scale * 4.0, pt(0.0, 0.0), 4.0, |a, b| pieces.push((pt(a.x / 4.0, a.y / 4.0), pt(b.x / 4.0, b.y / 4.0))));
        let half = (stroke * scale / 2.0).max(0.5);
        let near = |x: f32, y: f32| {
            pieces.iter().any(|(a, b)| {
                let (dx, dy) = (b.x - a.x, b.y - a.y);
                let t = (((x - a.x) * dx + (y - a.y) * dy) / (dx * dx + dy * dy).max(1e-12)).clamp(0.0, 1.0);
                (x - a.x - t * dx).powi(2) + (y - a.y - t * dy).powi(2) <= half * half
            })
        };
        let inside = |i: usize, sub: usize| near((i % px) as f32 + (sub % 16) as f32 / 16.0 + 1.0 / 32.0, (i / px) as f32 + (sub / 16) as f32 / 16.0 + 1.0 / 32.0);
        (0..px * px).map(|i| (0..256).filter(|sub| inside(i, *sub)).count() as f32 / 256.0).collect()
    }

    #[test]
    fn an_outline_covers_each_pixel_by_as_much_as_lies_on_it() {
        // Icon-like line drawings at icon sizes: a folder with rounded corners, a star with
        // sharp ones, a ring with a handle, a tick, and three dots that are rings too small to
        // have a hole. No pixel is off by more than a twelfth, and the total by less than a
        // twentieth of the drawing. (Curve segments overlap all along a curve, and at corners:
        // counted once per overlap, a ring had no smooth edge at all, and half its pixels off
        // by more than half.)
        let drawings = [
            "M1.8 4.3a1 1 0 0 1 1-1h3l1.4 1.5h6a1 1 0 0 1 1 1v6.4a1 1 0 0 1-1 1H2.8a1 1 0 0 1-1-1z",
            "M8 1.8 9.4 6.6 14.2 8 9.4 9.4 8 14.2 6.6 9.4 1.8 8 6.6 6.6z",
            "M2.5 7a4.5 4.5 0 1 0 9 0a4.5 4.5 0 1 0-9 0M10.5 10.5 14 14",
            "M3 8.5 6.5 12 13 4.5",
            "M2.7 8a0.8 0.8 0 1 0 1.6 0a0.8 0.8 0 1 0-1.6 0M7.2 8a0.8 0.8 0 1 0 1.6 0a0.8 0.8 0 1 0-1.6 0M11.7 8a0.8 0.8 0 1 0 1.6 0a0.8 0.8 0 1 0-1.6 0",
        ];
        // Coverage error against counting: the worst pixel, and the total as a fraction of the
        // drawing.
        let off = |d: &str, px: usize| {
            let (have, want) = (coverage(&Path::svg(d), px as f32 / 16.0, 1.5, (0, 0), px, px), counted(d, px, 1.5));
            let off = have.iter().zip(&want).map(|(have, want)| (*have as f32 / 255.0 - want).abs());
            let (worst, all) = off.fold((0.0f32, 0.0), |(worst, all), off| (worst.max(off), all + off));
            (worst, all / want.iter().sum::<f32>())
        };
        for (d, px) in drawings.iter().flat_map(|d| [12usize, 13, 16, 18, 24].map(|px| (*d, px))) {
            let (worst, all) = off(d, px);
            assert!(worst < 0.085 && all < 0.05, "{px} pixels: the worst pixel is off by {worst:.3}, all by {all:.3} of the drawing, of {d}");
        }
        // Lines closer than a pixel stay apart, and lines touching all along their edges (the
        // hardest case) leave a seam no darker than a quarter pixel.
        for px in [12, 13, 16, 18, 24] {
            let (worst, all) = off("M3 4h10M3 6h10M3 9.5h10M3 11h10", px);
            assert!(worst < 0.26 && all < 0.07, "{px} pixels: the worst pixel is off by {worst:.3}, all by {all:.3} of the drawing");
        }
    }

    #[test]
    fn a_circle_is_round_at_any_size() {
        // Filled, and stroked 1 to 8 pixels wide, a circle covers each edge pixel by its area
        // inside the true circle (counted at 32 by 32 points per pixel), from dot size to
        // screen size: no pixel is off by more than 1/25, and edge pixels by 1/170 on average.
        // (Cut into a few segments each, as small curves were, a 2-pixel circle was off by an
        // eighth of a pixel; drawn as four curves of at most 48 segments each, a 600-pixel one
        // by a sixth.)
        let inside = |[r, inner]: [f32; 2], middle: f32, x: i32, y: i32| {
            let points = (0..32 * 32).filter(|at| {
                let (px, py) = (x as f32 + (at % 32) as f32 / 32.0 + 1.0 / 64.0 - middle, y as f32 + (at / 32) as f32 / 32.0 + 1.0 / 64.0 - middle);
                (inner..=r).contains(&px.hypot(py))
            });
            points.count() as f32 / 1024.0
        };
        for (r, width) in [2.0f32, 4.5, 10.0, 40.0, 600.0].into_iter().flat_map(|r| [0.0f32, 1.0, 2.0, 8.0].map(|width| (r, width))) {
            let side = (2.0 * r + width + 6.0).ceil() as usize;
            let (middle, mut px) = (side as f32 / 2.0, block(side, side));
            let mut ring = Path::new();
            ring.circle(middle, middle, r);
            let mut canvas = Canvas::new(&mut px, side, side, (0, 0), 1.0);
            match width {
                0.0 => canvas.fill(&ring, pt(0.0, 0.0), 1.0, Color::WHITE),
                _ => canvas.stroke(&ring, pt(0.0, 0.0), 1.0, width, Color::WHITE),
            }
            let edges = if width == 0.0 { [r, -1.0] } else { [r + width / 2.0, r - width / 2.0] };
            // Only pixels near an edge: the rest are fully in or out.
            let (mut worst, mut all, mut count) = (0.0f32, 0.0, 0);
            for (x, y) in (0..side as i32).flat_map(|y| (0..side as i32).map(move |x| (x, y))) {
                let away = (x as f32 + 0.5 - middle).hypot(y as f32 + 0.5 - middle);
                if edges.iter().all(|edge| (away - edge).abs() > 1.5) {
                    continue;
                }
                let off = ((px[y as usize * side + x as usize] >> 24) as f32 / 255.0 - inside(edges, middle, x, y)).abs();
                (worst, all, count) = (worst.max(off), all + off, count + 1);
            }
            assert!(worst < 0.04 && all / (count as f32) < 1.5 / 255.0, "radius {r}, line {width}: the worst pixel is off by {worst:.4}, the mean one by {:.4}", all / count as f32);
        }
    }

    #[test]
    fn a_round_corner_is_smooth() {
        let mut px = block(12, 12);
        Canvas::new(&mut px, 12, 12, (0, 0), 1.0).rounded(rect(0.0, 0.0, 12.0, 12.0), 6.0, Color::WHITE);
        assert_eq!(px[0], 0, "the very corner is outside");
        assert_eq!(px[6 * 12 + 6], 0xffffffff, "the middle is inside");
        assert!(px.iter().any(|p| *p != 0 && *p != 0xffffffff), "the edge has in-between pixels");
    }

    #[test]
    fn rounded_under_border_stops_fill_from_bleeding_through_corners() {
        let (bg, fill, edge) = (Color::rgb(0x171717), Color::rgb(0xbdbdbd), Color::rgb(0x2c2c2c));
        for width in [1.0f32, 2.0, 3.0] {
            let mut px = vec![bg.0; 48 * 32];
            let mut c = Canvas::new(&mut px, 48, 32, (0, 0), 1.0);
            let box_r = rect(2.0, 2.0, 44.0, 28.0);
            c.rounded_under_border(box_r, 14.0, width, fill);
            c.border(box_r, 14.0, width, edge);
            // Outer top row (y = 2) must never bleed bright fill past the dark border.
            let max_r = (0..48).map(|x| (px[2 * 48 + x] >> 16) & 0xff).max().unwrap();
            let limit = if width >= 2.0 { 0x2c } else { 0x34 };
            assert!(max_r <= limit, "width={width}: outer corner bled bright fill (max R = {max_r:#x} > {limit:#x})");
            // Interior must still be exact fill.
            assert_eq!(px[16 * 48 + 24], fill.0, "width={width}: interior fill mismatch");
        }
    }

    #[test]
    fn a_filled_square_shape_covers_its_area() {
        let mut px = block(10, 10);
        Canvas::new(&mut px, 10, 10, (0, 0), 1.0).fill(&Path::svg("M2 2h6v6h-6z"), pt(0.0, 0.0), 1.0, Color::WHITE);
        let lit = px.iter().filter(|p| **p == 0xffffffff).count();
        assert_eq!(lit, 36);
        assert_eq!(px.iter().filter(|p| **p != 0).count(), 36, "its edges fall on whole pixels, so nothing is half covered");
    }

    #[test]
    fn fast_paths_match_reference_pixels_to_the_bit() {
        let (w, h) = (72usize, 64usize);
        let base: Vec<u32> = (0..w * h).map(|i| 0xff00_0000 | (((i * 7) & 255) as u32) << 16 | (((i * 13) & 255) as u32) << 8 | ((i * 29) & 255) as u32).collect();
        let clips = [rect(0.0, 0.0, 72.0, 64.0), rect(0.0, 0.0, 14.0, 64.0), rect(45.0, 0.0, 27.0, 64.0), rect(22.0, 0.0, 20.0, 64.0), rect(12.0, 14.0, 48.0, 36.0), rect(48.0, 44.0, 18.0, 18.0)];
        // Rounded rects & borders vs direct per-pixel `ring_cover_at`.
        let cases = [
            (rect(6.0, 8.0, 56.0, 44.0), 6.0, f32::INFINITY, 1.0, Color::rgb(0x3a4050)),
            (rect(6.0, 8.0, 56.0, 44.0), 12.0, 1.0, 1.0, Color::rgb(0x8b93ff).with_alpha(0.6)),
            (rect(6.0, 8.0, 56.0, 44.0), 0.0, 2.0, 1.0, Color::rgb(0xe8b04b)),
            (rect(10.0, 10.0, 10.0, 30.0), 5.0, 6.0, 1.0, Color::WHITE),
            (rect(6.0, 8.0, 40.0, 30.0), 6.3, f32::INFINITY, 1.0, Color::rgb(0x20c080)),
            (rect(4.0, 4.0, 44.0, 36.0), 18.0, 3.0, 1.0, Color::rgb(0xff4080).with_alpha(0.5)),
            (rect(5.0, 5.0, 32.0, 24.0), 6.0, 1.0, 1.5, Color::rgb(0x90a0ff)),
        ];
        for (r, radius, thick, scale, color) in cases {
            for clip in clips {
                let (mut got, mut want) = (base.clone(), base.clone());
                let mut c = Canvas::new(&mut got, w, h, (0, 0), scale);
                c.clip(clip);
                let [cx0, cy0, cx1, cy1] = c.clip_pixels();
                c.ring(r, radius, thick, color);
                let (x0, y0, x1, y1) = ((r.x * scale).round(), (r.y * scale).round(), (r.right() * scale).round(), (r.bottom() * scale).round());
                let rad = (radius * scale).min((x1 - x0) / 2.0).min((y1 - y0) / 2.0).max(0.0);
                let th = if thick.is_finite() { (thick * scale).round().max(1.0) } else { f32::INFINITY };
                for y in (y0 as i32).max(cy0)..(y1 as i32).min(cy1) {
                    for x in (x0 as i32).max(cx0)..(x1 as i32).min(cx1) {
                        let cov = (ring_cover_at(x, y, [x0, y0, x1, y1], rad, th) * 255.0) as u32;
                        want[y as usize * w + x as usize] = color.over(want[y as usize * w + x as usize], cov);
                    }
                }
                assert_eq!(got, want, "ring {r:?} r={radius} t={thick} s={scale} clip={clip:?}");
            }
        }
        // Shadows (canonical cached, non-canonical fractional, short, translucent & solid).
        let shadows = [
            (rect(16.0, 14.0, 40.0, 36.0), 6.0, 8.0, 1.0, Color::BLACK.with_alpha(0.4)),
            (rect(16.0, 14.0, 40.0, 36.0), 12.0, 12.0, 1.0, Color::BLACK.with_alpha(0.4)),
            (rect(16.0, 14.0, 40.0, 36.0), 6.0, 6.0, 1.0, Color::BLACK.with_alpha(0.4)),
            (rect(16.5, 14.3, 30.0, 20.0), 4.0, 8.0, 1.0, Color::rgb(0x102030)),
            (rect(18.0, 18.0, 20.0, 14.0), 6.0, 8.0, 1.0, Color::BLACK.with_alpha(0.5)),
        ];
        for (r, radius, reach, scale, color) in shadows {
            for clip in clips {
                let (mut got, mut want) = (base.clone(), base.clone());
                let mut c = Canvas::new(&mut got, w, h, (0, 0), scale);
                c.clip(clip);
                let [cx0, cy0, cx1, cy1] = c.clip_pixels();
                c.shadow(r, radius, reach, color);
                let (re, drop) = (reach * scale, reach * scale / 4.0);
                let (x0, y0, x1, y1) = (r.x * scale, r.y * scale + drop, r.right() * scale, r.bottom() * scale + drop);
                let rad = (radius * scale).min((x1 - x0) / 2.0).min((y1 - y0) / 2.0).max(0.0);
                for y in ((y0 - re).floor() as i32).max(cy0)..((y1 + re).ceil() as i32).min(cy1) {
                    let py = y as f32 + 0.5;
                    let dy = (y0 + rad - py).max(py - (y1 - rad)).max(0.0);
                    for x in ((x0 - re).floor() as i32).max(cx0)..((x1 + re).ceil() as i32).min(cx1) {
                        let px = x as f32 + 0.5;
                        let dx = (x0 + rad - px).max(px - (x1 - rad)).max(0.0);
                        let away = (dx * dx + dy * dy).sqrt() - rad;
                        let near = if away > -1.0 { (1.0 - away / re).clamp(0.0, 1.0) } else { (py >= y1 - drop - rad - 1.0) as u8 as f32 };
                        want[y as usize * w + x as usize] = color.over(want[y as usize * w + x as usize], (near * near * 255.0) as u32);
                    }
                }
                assert_eq!(got, want, "shadow {r:?} r={radius} reach={reach} clip={clip:?}");
            }
        }
        // Gradients (vertical 0/180, diagonal 45, radial None; 2 stops and 3 stops).
        let stops2 = [(0.0, Color::rgb(0xff2040)), (1.0, Color::rgb(0x2080ff).with_alpha(0.7))];
        let stops3 = [(0.0, Color::rgb(0xff0000)), (0.4, Color::rgb(0x00ff00)), (1.0, Color::rgb(0x0000ff))];
        for (turn, stops) in [(Some(0.0), &stops2[..]), (Some(180.0), &stops2[..]), (Some(45.0), &stops3[..]), (None, &stops2[..])] {
            let (mut got, mut want) = (base.clone(), base.clone());
            let r = rect(8.0, 6.0, 50.0, 44.0);
            Canvas::new(&mut got, w, h, (0, 0), 1.0).gradient(r, 8.0, stops, turn);
            let (x0, y0, x1, y1, rad) = (8.0f32, 6.0f32, 58.0f32, 50.0f32, 8.0f32);
            let (mx, my, hx, hy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0, ((x1 - x0 - 1.0) / 2.0).max(0.5), ((y1 - y0 - 1.0) / 2.0).max(0.5));
            let (sin, cos) = turn.map_or((0.0, 0.0), |t: f32| t.to_radians().sin_cos());
            let reach = (sin.abs() * hx + cos.abs() * hy).max(0.5);
            for y in 6..50i32 {
                for x in 8..58i32 {
                    let (dx, dy) = (x as f32 + 0.5 - mx, y as f32 + 0.5 - my);
                    let along = if turn.is_some() { 0.5 + (dx * sin - dy * cos) / (2.0 * reach) } else { (dx / hx).hypot(dy / hy) };
                    let cov = (inside(x, y, x0, y0, x1, y1, rad) * 255.0) as u32;
                    want[y as usize * w + x as usize] = color_at(stops, along).over(want[y as usize * w + x as usize], cov);
                }
            }
            assert_eq!(got, want, "gradient turn={turn:?}");
        }
    }
}
