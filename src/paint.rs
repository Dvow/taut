//! Drawing the boxes, once laid out.
use crate::canvas::{Canvas, coverage};
use crate::color::Color;
use crate::geom::{Corners, Insets, Point, Rect, pt, rect};
use crate::id::{Id, fold};
use crate::layout::{Align, BAR, Content, EXTRA_BORDERS, EXTRA_RADII, EXTRA_SHADOW, FROZEN, Flow, PAGE, Shadow, Tree, fade_key};
use crate::path::Path;
use crate::scene::Scenes;
use crate::slots::Slots;
use crate::spell::Wavy;
use crate::text::{Carets, Decoration, Font, Line, Paragraph, TextSystem};
use crate::theme::Theme;
use crate::ui::{Icon, Stored};
use crate::visible_boxes::{Fade, VisibleBox};
use std::any::Any;
use std::collections::HashMap;

/// The smallest text drawn as letters, in units, in a pan-zoom view. Smaller text there (a view
/// zoomed far out) shows each line as a faint bar where its letters would be (see `stand_in`):
/// letters that small can't be read, and the bar costs a rectangle.
const LEGIBLE: f32 = 4.0;

/// An icon rasterized once at one size: each pixel's coverage.
pub(crate) struct Mask {
    pub(crate) width: usize,
    pub(crate) cover: Vec<u8>,
}

/// Draws text box `at` (`inside`: the box less its padding), too small to read (see `LEGIBLE`).
/// In a pan-zoom view: each line where `words` would put it, as a faint bar in its colour, as
/// long as the line and as thick as its letters' middle (half their size), in the line's
/// middle; cut to `inside`, on whole pixels. Elsewhere, as `words` draws it.
pub(crate) fn stand_in(painter: &mut Painter, at: u32, inside: Rect, canvas: &mut Canvas) {
    let tree = painter.tree;
    if !crate::pan_zoom::in_view_content(tree, at) {
        return painter.words(at, inside, visible_bounds(canvas), painter.spelling.hooks().map(|hooks| hooks.wavy), canvas);
    }
    let (scale, spec, place) = (canvas.scale(), &tree.specs[at as usize], &tree.places[at as usize]);
    let Content::Text { start, end, font, color, wrap, side } = spec.content else { return };
    let pixel = |units: f32| (units * scale).round() / scale;
    let whole = if wrap { [Line { start: 0, end: 0, width: 0.0 }] } else { [single_line(tree, at, scale)] };
    let lines = if wrap { &tree.lines[place.lines.0 as usize..place.lines.1 as usize] } else { &whole[..] };
    let (own, first, top) = (&tree.strings[start as usize..end as usize], start as usize, first_line_top(tree, at, inside));
    for (i, line) in lines.iter().enumerate() {
        let leftward = Paragraph::of(own, line.start - first..line.end - first).right_to_left;
        let (x, y) = (line_start(inside, line.width, side, leftward), top + i as f32 * place.line_height);
        let (high, low) = (y.max(inside.y), (y + place.line_height).min(inside.bottom()));
        let thick = pixel(font.size * 0.5).max(1.0 / scale).min(((low - high) * scale).floor() / scale);
        let (left, right) = (pixel(x.max(inside.x)), pixel((x + line.width).min(inside.right())));
        canvas.rect(rect(left, pixel((high + low - thick) / 2.0), (right - left).max(0.0), thick.max(0.0)), color.with_alpha(0.45));
    }
}

/// The canvas clip in units as `[left, top, right, bottom]`, or an empty sentinel when clipped
/// away, so boxes test visibility without building an intersection rect.
#[inline(always)]
fn visible_bounds(canvas: &Canvas) -> [f32; 4] {
    let v = canvas.visible();
    if v.w > 0.0 && v.h > 0.0 { [v.x, v.y, v.x + v.w, v.y + v.h] } else { [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY] }
}

/// Whether non-empty `a` overlaps `v` (`[left, top, right, bottom]` from `visible_bounds`).
#[inline(always)]
fn intersects(a: Rect, v: [f32; 4]) -> bool {
    a.x < v[2] && a.x + a.w > v[0] && a.y < v[3] && a.y + a.h > v[1]
}

/// The width of text box `at`'s single line, when it does not wrap.
fn single_width(tree: &Tree, at: u32, scale: f32, side: Align) -> f32 {
    let (spec, place) = (&tree.specs[at as usize], &tree.places[at as usize]);
    let asked = place.fit[0] - spec.frame.pad.horizontal();
    if side == Align::Start { asked } else { tree.text_width(at, scale).unwrap_or(asked) }
}

/// Text box `at`'s one line, where it does not wrap. (Its real width matters only where it does
/// not start at the start.)
fn single_line(tree: &Tree, at: u32, scale: f32) -> Line {
    let Content::Text { start, end, side, .. } = tree.specs[at as usize].content else { return Line { start: 0, end: 0, width: 0.0 } };
    Line { start: start as usize, end: end as usize, width: single_width(tree, at, scale, side) }
}

/// Where text box `at`'s first line starts down from the top of `inside`: one line is centred in
/// its box's height; wrapped lines start at the top.
fn first_line_top(tree: &Tree, at: u32, inside: Rect) -> f32 {
    let wrap = matches!(tree.specs[at as usize].content, Content::Text { wrap: true, .. });
    inside.y + if wrap { 0.0 } else { ((inside.h - tree.places[at as usize].line_height) / 2.0).max(0.0) }
}

/// Where a line `width` wide starts across `inside`: what room it leaves goes before it as its
/// box's `side` says, from the right for a line reading right to left.
fn line_start(inside: Rect, width: f32, side: Align, leftward: bool) -> f32 {
    let before = [0.0, 0.5, 1.0, 0.0][side as usize];
    inside.x + ((inside.w - width).max(0.0) * if leftward { 1.0 - before } else { before }).round()
}

/// Fills every other line of box `at`'s content (the second, fourth and so on) in `color`, the
/// box being at `r` (see [`El::stripes`](crate::El::stripes)): a grid's rows of cells, a
/// column's children. A line spans the box less its padding, and half the gap to its
/// neighbours. Boxes kept in view are not lines (they stay put while the lines scroll); in a
/// long list's rows, lines count from its first row, past the room for those above.
pub(crate) fn stripes(tree: &Tree, at: u32, r: Rect, color: Color, canvas: &mut Canvas) {
    let spec = &tree.specs[at as usize];
    let each = match spec.frame.flow {
        Flow::Grid(columns) => columns.max(1) as usize,
        Flow::Column => 1,
        _ => return,
    };
    let (first, room_above) = match spec.content {
        Content::Stripes { first_row: Some(row), .. } => (row as usize, 1),
        _ => (0, 0),
    };
    let (top, inside) = (r.y - spec.offset[1], r.inset(spec.frame.pad));
    // Each line's top and bottom: the highest top and lowest bottom of its boxes.
    let mut lines: Vec<[f32; 2]> = Vec::new();
    let lined = tree.children(at).skip(room_above).filter(|child| tree.specs[*child as usize].frame.pinned & FROZEN == 0);
    for (n, child) in lined.enumerate() {
        let place = &tree.places[child as usize];
        let [y, bottom] = [top + place.pos[1], top + place.pos[1] + place.dim[1]];
        match lines.last_mut() {
            Some(line) if n % each != 0 => *line = [line[0].min(y), line[1].max(bottom)],
            _ => lines.push([y, bottom]),
        }
    }
    // Half the gap after line `k`, where another follows.
    let gap = |k: usize| lines.get(k + 1).map(|next| (next[0] - lines[k][1]) / 2.0);
    // (In a scroll box, where its content shows: not under what it keeps in view.)
    let held = canvas.clip(tree.scrolled_view(at, r));
    for k in (1 - first % 2..lines.len()).step_by(2) {
        let before = k.checked_sub(1).and_then(gap).or(gap(k)).unwrap_or(0.0);
        let after = gap(k).unwrap_or(before);
        canvas.rect(rect(inside.x, lines[k][0] - before, inside.w, lines[k][1] - lines[k][0] + before + after), color);
    }
    canvas.restore_clip(held);
}

/// The id of the scroll bar of box `of` along `axis`.
pub(crate) fn bar_id(of: Id, axis: usize) -> Id {
    of ^ [0x5c50_11ba_51de_0a15, 0x5c50_11ba_5c50_11ba][axis]
}

/// Where box `at`'s scroll bar along `axis` lies, the box being at `r`: its track (along the
/// bottom or down the right; where both show, each stops short of the corner), and where its
/// thumb starts and how long it is.
pub(crate) fn bar(tree: &Tree, at: u32, r: Rect, axis: usize) -> Option<(Rect, f32, f32)> {
    if !tree.has_bar(at, axis) {
        return None;
    }
    // In a long list laid out from a row near the visible ones, the rows before count too: as
    // scrolled past, and as more to scroll.
    let (room, end, offset, left_out) = (tree.available(at, axis), tree.scroll_end(at, axis), tree.specs[at as usize].offset[axis], tree.shift(at, axis));
    let short = if tree.has_bar(at, 1 - axis) { BAR } else { 0.0 };
    let (strip, from, run) = if axis == 0 { (rect(r.x, r.bottom() - BAR, r.w - short, BAR), r.x, r.w - short) } else { (rect(r.right() - BAR, r.y, BAR, r.h - short), r.y, r.h - short) };
    let long = (run * room / (room + end + left_out)).max(24.0).min(run);
    Some((strip, from + (run - long) * (offset + left_out) / (end + left_out), long))
}

/// How content only some programs show is drawn: pictures, SVG drawings, an animation's due
/// frame, icons, the app's own shapes, shadows, gradients. Each is set when the app first
/// describes or hands over such a thing ([`El::picture`](crate::El::picture),
/// [`Ui::add_drawing`](crate::Ui::add_drawing),
/// [`Ui::add_animation`](crate::Ui::add_animation), [`El::icon`](crate::El::icon),
/// [`El::shape`](crate::El::shape), [`El::shadow`](crate::El::shadow),
/// [`El::gradient_along`](crate::El::gradient_along)...), and not before. Nothing else reaches
/// that code, so a program that shows none is built without it.
#[derive(Clone, Copy, Default)]
pub(crate) struct Shows {
    /// Lays a picture's pixels into a box with its corners, as [`Canvas::rounded_picture`]
    /// does: a picture, or an animation's frame.
    pub picture: Option<ShowsPicture>,
    pub drawing: Option<fn(&mut crate::svg::ParsedDrawing, Rect, Color, &mut Canvas)>,
    pub animation: Option<ShowsAnimation>,
    /// Rasterizes an icon at a size, as `draw_mask` does.
    pub icon: Option<fn(Icon, usize) -> Mask>,
    /// Draws an app's shape with its top left at a point, as `Inked::draw` does.
    pub shape: Option<fn(&crate::pen::Inked, &mut Canvas, Point)>,
    /// Draws a box's shadow, as [`Canvas::shadow`] does.
    pub shadow: Option<ShowsShadow>,
    /// Draws a custom outer or inset shadow (`El::shadow_with`).
    pub custom_shadow: Option<ShowsCustomShadow>,
    /// Draws a filled box with individual corner radii (`El::radii`).
    pub rounded_corners: Option<ShowsCorners>,
    /// Draws per-side borders (`El::border_sides`).
    pub border_sides: Option<ShowsBorderSides>,
    /// Draws a 2D-transformed box (`El::scale` / `El::rotate`).
    pub transform: Option<ShowsTransform>,
    /// Blurs the backdrop behind a frosted-glass box (`El::backdrop_blur`).
    pub backdrop_blur: Option<ShowsBlur>,
    /// Fills a box with a gradient, as [`Canvas::gradient`] does.
    pub gradient: Option<ShowsGradient>,
    /// Draws see-through boxes, each as one layer kept between paints (see `Fades`).
    pub fade: Option<&'static Fades>,
    /// Fills every other line of a box's content, as `stripes` does.
    pub stripes: Option<ShowsStripes>,
    /// Draws a text box too small to read, as `stand_in` does (as bars in a pan-zoom view):
    /// set by a pan-zoom view, where text shrinks that far.
    pub stand_in: Option<fn(&mut Painter, u32, Rect, &mut Canvas)>,
}
/// Fills every other line of a box's content: the tree, the box, its place, the colour.
type ShowsStripes = fn(&Tree, u32, Rect, Color, &mut Canvas);
/// Brings an animation to a frame and hands out its pixels.
type ShowsAnimation = for<'r> fn(&'r mut crate::animation::LoadedAnimation, usize) -> (&'r [u32], usize);
/// Fills a box with a gradient.
type ShowsGradient = fn(&mut Canvas, Rect, f32, &[(f32, Color)], Option<f32>);
/// Draws a box's shadow: its place, corner radius, reach and colour.
type ShowsShadow = fn(&mut Canvas, Rect, f32, f32, Color);
/// Draws a custom outer or inset shadow.
type ShowsCustomShadow = fn(&mut Canvas, Rect, Corners, Shadow);
/// Draws a filled box with per-corner radii.
type ShowsCorners = fn(&mut Canvas, Rect, Corners, Color);
/// Draws per-side borders with per-corner radii.
type ShowsBorderSides = fn(&mut Canvas, Rect, Corners, Insets, Color);
/// Draws a 2D-transformed box subtree into an offscreen buffer and blits it.
type ShowsTransform = fn(&mut Painter<'_>, &[VisibleBox], usize, &mut Canvas<'_>) -> usize;
/// Captures and blurs a box's backdrop before its fill, border and content are drawn.
type ShowsBlur = fn(&mut Painter<'_>, &[VisibleBox], usize, &mut Canvas<'_>);
/// Lays a picture into a box: an optional GPU cache key, its pixels, row length, the box, its
/// corner radius.
type ShowsPicture = fn(&mut Canvas, Option<u64>, &[u32], usize, Rect, f32);

/// What draws see-through boxes, each as one layer kept between paints: where one starts or
/// ends among the boxes in view (`Painter::fade`, which returns the next box to draw), and what
/// this run's layers depend on (`Fading::key_layers`). Set going by the first such box
/// ([`El::opacity`](crate::El::opacity)) and reached by nothing else.
pub(crate) struct Fades {
    pub draw: fn(&mut Painter<'_>, &[VisibleBox], usize, &mut Canvas<'_>) -> usize,
    pub key: fn(&mut crate::ui::Ui),
}
pub(crate) static FADES: Fades = Fades { draw: |painter, seen, at, canvas| painter.fade(seen, at, canvas), key: Fading::key_layers };

/// The most pixels a see-through box's layer may hold (16 MB): one larger is drawn afresh each
/// time.
const LAYER_MOST: usize = 2048 * 2048;

/// One cached blurred backdrop for a glass box spanning multiple horizontal paint strips of the
/// same frame (`blur_gen`).
struct BlurEntry {
    at: usize,
    area: [i32; 4],
    r_px: usize,
    pixels: Vec<u32>,
    #[cfg(feature = "gpu-draw")]
    gpu_key: u64,
    #[cfg(feature = "gpu-draw")]
    steady: bool,
}

/// Per-frame thread-local cache + scratch buffers for [`backdrop_blur`].
#[derive(Default)]
struct BlurCache {
    frame_gen: u64,
    used: usize,
    entries: Vec<BlurEntry>,
    tmp: Vec<u32>,
}

/// One cached transformed offscreen subtree for a scaled/rotated box spanning horizontal strips.
struct TransformEntry {
    at: usize,
    src_area: [i32; 4],
    pixels: Vec<u32>,
}

/// Per-frame thread-local cache for [`draw_transform`].
#[derive(Default)]
struct TransformCache {
    frame_gen: u64,
    used: usize,
    entries: Vec<TransformEntry>,
}

/// Finds the matching `Fade::TransformEnds` index for `Fade::TransformStarts` at `at`.
fn transform_ends_of(seen: &[VisibleBox], at: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, step) in seen.iter().enumerate().skip(at + 1) {
        if step.leaving && step.fade == Fade::TransformStarts {
            depth += 1;
        } else if step.leaving && step.fade == Fade::TransformEnds {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
        }
    }
    None
}

/// Computes the untransformed bounding rect of `seen[start..end]` so the offscreen buffer covers
/// the box and all its descendants cleanly before scaling/rotating.
fn untransformed_bounds(tree: &Tree, seen: &[VisibleBox], start: usize, end: usize) -> Rect {
    let mut bounds = Rect::EMPTY;
    for step in &seen[start..end] {
        if step.leaving {
            continue;
        }
        let spec = &tree.specs[step.at as usize];
        let pad = (spec.frame.shadow * 1.25).max(if spec.frame.edited { 4.0 } else { 2.0 });
        bounds = bounds.union(step.rect.grow(pad));
    }
    bounds
}

/// Renders a scaled or rotated box (`El::scale` / `El::rotate`) into a per-frame cached offscreen
/// buffer and blits it with bilinear filtering onto `canvas`.
#[cold]
#[inline(never)]
pub(crate) fn draw_transform(painter: &mut Painter<'_>, seen: &[VisibleBox], at: usize, canvas: &mut Canvas<'_>) -> usize {
    let step = &seen[at];
    if step.fade != Fade::TransformStarts {
        return at + 1;
    }
    let Some(end) = transform_ends_of(seen, at) else { return at + 1 };
    let Some(tf) = painter.tree.transform_of(step.at) else { return at + 1 };
    let (scale, dst_area) = (canvas.scale(), canvas.pixels_of(step.area));
    let vis = canvas.within_clip(dst_area);
    if vis[0] >= vis[2] || vis[1] >= vis[3] {
        return end + 1;
    }
    let src_rect = untransformed_bounds(painter.tree, seen, at + 1, end);
    let src_area = canvas.pixels_of(src_rect);
    let (w, h) = ((src_area[2] - src_area[0]).max(0) as usize, (src_area[3] - src_area[1]).max(0) as usize);
    if w == 0 || h == 0 || w * h > LAYER_MOST {
        return end + 1;
    }
    let center_px = [(step.rect.x + step.rect.w * 0.5) * scale, (step.rect.y + step.rect.h * 0.5) * scale];
    let frame_gen = painter.blur_gen;
    thread_local! {
        static TF_CACHE: std::cell::RefCell<TransformCache> = std::cell::RefCell::new(TransformCache::default());
    }
    TF_CACHE.with(|cell| {
        let cache = &mut *cell.borrow_mut();
        if cache.frame_gen != frame_gen {
            (cache.frame_gen, cache.used) = (frame_gen, 0);
        }
        if let Some(hit) = cache.entries[..cache.used].iter().find(|e| e.at == at && e.src_area == src_area) {
            canvas.blit_transformed(&hit.pixels, src_area, dst_area, center_px, tf.scale, tf.rotate);
            return;
        }
        let slot = if cache.used < 16 {
            if cache.used == cache.entries.len() {
                cache.entries.push(TransformEntry { at: 0, src_area: [0; 4], pixels: Vec::new() });
            }
            let idx = cache.used;
            cache.used += 1;
            idx
        } else {
            0
        };
        let buf = &mut cache.entries[slot].pixels;
        buf.clear();
        buf.resize(w * h, 0);
        let mut sub = Canvas::new(buf, w, h, (src_area[0], src_area[1]), scale);
        painter.draw_subtree(&seen[at + 1..end], &mut sub);
        canvas.blit_transformed(buf, src_area, dst_area, center_px, tf.scale, tf.rotate);
        let entry = &mut cache.entries[slot];
        (entry.at, entry.src_area) = (at, src_area);
    });
    end + 1
}

/// Captures what lies behind box `seen[at]` (`El::backdrop_blur`), draws any drop shadow,
/// blurs the captured backdrop once per frame (reused across all paint strips), and blits it
/// through the box's rounded corners.
#[cold]
#[inline(never)]
pub(crate) fn backdrop_blur(painter: &mut Painter<'_>, seen: &[VisibleBox], at: usize, canvas: &mut Canvas<'_>) {
    thread_local! {
        static CACHE: std::cell::RefCell<BlurCache> = std::cell::RefCell::new(BlurCache::default());
    }
    let (spec, r, scale) = (&painter.tree.specs[seen[at].at as usize], seen[at].rect, canvas.scale());
    let [win_w, win_h] = painter.tree.places[PAGE as usize].dim.map(|side| (side * scale).round() as i32);
    let raw = canvas.backdrop_rect(r);
    let area = [raw[0].max(0), raw[1].max(0), raw[2].min(win_w), raw[3].min(win_h)];
    let (w, h, vis) = ((area[2] - area[0]).max(0) as usize, (area[3] - area[1]).max(0) as usize, canvas.within_clip(area));
    if w == 0 || h == 0 || vis[0] >= vis[2] || vis[1] >= vis[3] {
        painter.draw_outer_shadow(seen[at].at, r, canvas);
        return;
    }
    let (blur_units, radius, frame_gen) = (spec.blur, spec.radius, painter.blur_gen);
    let r_px = ((blur_units as f32 * scale).round() as usize).clamp(1, 64);
    #[cfg(feature = "gpu-draw")]
    if canvas.is_recording() && canvas.gpu_layer_depth() == 0 {
        let pad = r_px as i32;
        let capture = [(vis[0] - pad).max(0), (vis[1] - pad).max(0), (vis[2] + pad).min(win_w), (vis[3] + pad).min(win_h)];
        if canvas.gpu_blur_backdrop(capture, r_px as u16) {
            painter.draw_outer_shadow(seen[at].at, r, canvas);
            canvas.gpu_composite_blur(capture, r, radius);
            return;
        }
    }
    if w * h > LAYER_MOST {
        painter.draw_outer_shadow(seen[at].at, r, canvas);
        return;
    }
    CACHE.with(|cell| {
        let cache = &mut *cell.borrow_mut();
        if cache.frame_gen != frame_gen {
            (cache.frame_gen, cache.used) = (frame_gen, 0);
        }
        if let Some(hit) = cache.entries[..cache.used].iter().find(|e| e.at == at && e.area == area && e.r_px == r_px) {
            painter.draw_outer_shadow(seen[at].at, r, canvas);
            #[cfg(feature = "gpu-draw")]
            let key = hit.steady.then_some(hit.gpu_key);
            #[cfg(not(feature = "gpu-draw"))]
            let key = None;
            canvas.blit_blurred(key, &hit.pixels, area, r, radius);
            return;
        }
        let slot = if cache.used < 16 {
            if cache.used == cache.entries.len() {
                #[cfg(feature = "gpu-draw")]
                cache.entries.push(BlurEntry { at: 0, area: [0; 4], r_px: 0, pixels: Vec::new(), gpu_key: 0, steady: false });
                #[cfg(not(feature = "gpu-draw"))]
                cache.entries.push(BlurEntry { at: 0, area: [0; 4], r_px: 0, pixels: Vec::new() });
            }
            let idx = cache.used;
            cache.used += 1;
            idx
        } else {
            0
        };
        #[cfg(feature = "gpu-draw")]
        let prev_key = cache.entries[slot].gpu_key;
        let buf = &mut cache.entries[slot].pixels;
        if canvas.covers_rect(area) {
            canvas.copy_rect(area, buf);
        } else {
            buf.clear();
            buf.resize(w * h, 0);
            let mut sub = Canvas::new(buf, w, h, (area[0], area[1]), scale);
            painter.draw_backdrop(&seen[..at], &mut sub);
        }
        painter.draw_outer_shadow(seen[at].at, r, canvas);
        crate::canvas::blur_pixels(buf, &mut cache.tmp, w, h, r_px);
        #[cfg(feature = "gpu-draw")]
        let (gpu_key, steady) = {
            let key = blur_gpu_key(area, r_px, radius * scale, buf);
            (key, prev_key == key && key != 0)
        };
        #[cfg(feature = "gpu-draw")]
        let key = steady.then_some(gpu_key);
        #[cfg(not(feature = "gpu-draw"))]
        let key = None;
        canvas.blit_blurred(key, buf, area, r, radius);
        let entry = &mut cache.entries[slot];
        (entry.at, entry.area, entry.r_px) = (at, area, r_px);
        #[cfg(feature = "gpu-draw")]
        {
            (entry.gpu_key, entry.steady) = (gpu_key, steady);
        }
    });
}

/// Hashes a blurred backdrop's geometry and pixels into a GPU cache key.
#[cfg(feature = "gpu-draw")]
fn blur_gpu_key(area: [i32; 4], r_px: usize, radius: f32, pixels: &[u32]) -> u64 {
    let mut hash = crate::gpu_draw::Fast(0x424c_5552_u64);
    let head = [((area[2] - area[0]) as u64) << 32 | (area[3] - area[1]) as u64, r_px as u64, radius.to_bits() as u64, pixels.len() as u64];
    head.into_iter().for_each(|word| std::hash::Hasher::write_u64(&mut hash, word));
    pixels.chunks(2).for_each(|pair| std::hash::Hasher::write_u64(&mut hash, pair[0] as u64 | (*pair.get(1).unwrap_or(&0) as u64) << 32));
    hash.0
}

/// What see-through boxes keep (see [`El::opacity`](crate::El::opacity)): what is under the
/// ones being drawn, and each one's layer. Made by the first such box.
#[derive(Default)]
pub(crate) struct Fading {
    /// What lies under the see-through boxes being drawn: their pixels one box after another;
    /// and for each, which of the window's pixels those are and all the box's own.
    under: Vec<u32>,
    parts: Vec<([i32; 4], [i32; 4])>,
    /// Each see-through box's layer: what it drew over what was under it, before that showed
    /// through.
    layers: Vec<Layer>,
    /// This run's see-through boxes in view: each one's index, id, and the looks its layer
    /// depends on, as one number (see `Fading::key_layers`).
    keys: Vec<(u32, Id, u64)>,
}

/// The `Fading` a window keeps (see `Ui::fading`), once a box has been see-through.
fn fading_of(fading: &mut Option<Box<dyn Any>>) -> Option<&mut Fading> {
    fading.as_mut()?.downcast_mut()
}

/// What a see-through box last drew over what was under it, window pixels `area` (left, top,
/// right, bottom) row by row, while its content and what is under it look as `key` says; and
/// how much of each row holds that (from, to).
pub(crate) struct Layer {
    id: Id,
    key: u64,
    area: [i32; 4],
    pixels: Vec<u32>,
    filled: Vec<[i32; 2]>,
}

impl Layer {
    /// Stable GPU cache key for populated window rect `part` of this layer at `fade`.
    #[cfg(feature = "gpu-draw")]
    fn gpu_key(&self, part: [i32; 4], fade: u8) -> u64 {
        let p0 = (part[0] as u32 as u64) << 32 | (part[1] as u32 as u64);
        let p1 = (part[2] as u32 as u64) << 32 | (part[3] as u32 as u64);
        crate::gpu_draw::mix_key(self.key, [0x4641_4445_u64 ^ (fade as u64), self.id, p0, p1])
    }
    /// Whether it holds all of window pixels `part`.
    fn holds(&self, [left, top, right, bottom]: [i32; 4]) -> bool {
        if left >= right || top >= bottom || top < self.area[1] || bottom > self.area[3] {
            return false;
        }
        let Some(rows) = self.filled.get((top - self.area[1]) as usize..(bottom - self.area[1]) as usize) else { return false };
        rows.iter().all(|[from, to]| *from <= left && right <= *to)
    }
    /// Notes that it now holds window pixels `part` too. (Where a row's pixels so far and these
    /// don't meet, it keeps the wider.)
    fn fill(&mut self, [left, top, right, bottom]: [i32; 4]) {
        for y in top..bottom {
            let Some([from, to]) = self.filled.get_mut((y - self.area[1]) as usize) else { continue };
            let meets = *from < *to && left <= *to && *from <= right;
            [*from, *to] = match meets {
                true => [(*from).min(left), (*to).max(right)],
                false if right - left > *to - *from => [left, right],
                false => [*from, *to],
            };
        }
    }
}

impl Fading {
    /// Works out this run's `keys`: for each see-through box in view, its own look, its
    /// content's and what lies under it (the boxes before it there, and marks there besides
    /// the boxes', such as a text cursor's). Layers of boxes no longer see-through in view are
    /// dropped.
    pub(crate) fn key_layers(ui: &mut crate::ui::Ui) {
        let (boxes, marks, tree) = (&ui.visible_boxes.boxes, &ui.marks, &ui.tree);
        let Some(fading) = fading_of(&mut ui.fading) else { return };
        fading.keys.clear();
        // (Marks come one per box entered, in order, then the others.)
        let (mut marked, entered) = (0, boxes.iter().filter(|step| !step.leaving).count());
        for (at, step) in boxes.iter().enumerate() {
            marked += !step.leaving as usize;
            if step.fade != Fade::Starts {
                continue;
            }
            let ends = boxes[at..].iter().position(|end| end.fade == Fade::Ends && end.at == step.at).map_or(boxes.len(), |end| at + end);
            let inside = marked + boxes[at..ends].iter().filter(|step| !step.leaving).count();
            let spec = &tree.specs[step.at as usize];
            // (Its own look, not counting how see-through it is.)
            let own = marks.get(marked).map_or(0, |(look, _)| look ^ fade_key(spec.fade));
            // (What lies under the pixel its layer has all round counts too: see
            // `Canvas::pixels_of`.)
            let around = step.area.grow(2.0);
            let under = marks[..marked].iter().chain(&marks[entered.min(marks.len())..]).filter(|(_, r)| !r.intersect(around).is_empty());
            let looks = marks.get(marked + 1..inside).unwrap_or_default().iter().chain(under).fold(own, |key, (look, _)| fold(key, *look));
            fading.keys.push((step.at, spec.id, looks));
        }
        let Fading { layers, keys, .. } = fading;
        layers.retain(|layer| keys.iter().any(|(_, id, _)| *id == layer.id));
    }

    /// The layers of a window's see-through boxes (`fading`), set aside for a fresh draw
    /// ([`Surface::draw`](crate::Surface::draw)): without them every such box is drawn anew, so
    /// a redraw held against it shows a stale one.
    pub(crate) fn set_aside(fading: &mut Option<Box<dyn Any>>) -> Vec<Layer> {
        fading_of(fading).map_or(Vec::new(), |fading| std::mem::take(&mut fading.layers))
    }
    /// Puts back the layers `set_aside` took, in place of any made meanwhile.
    pub(crate) fn put_back(fading: &mut Option<Box<dyn Any>>, layers: Vec<Layer>) {
        if let Some(fading) = fading_of(fading) {
            fading.layers = layers;
        }
    }

    /// Where see-through box `seen[at]` ends, if passing over it drops no sticky clip for what
    /// follows it.
    fn ends_of(seen: &[VisibleBox], at: usize) -> Option<usize> {
        let of = seen[at].at;
        let ends = at + seen[at..].iter().position(|step| step.fade == Fade::Ends && step.at == of)?;
        (!seen[at..ends].iter().any(|step| step.at == of && step.pins != 0)).then_some(ends)
    }

    /// The layer of see-through box `seen[at]`, if it holds all of window pixels `part` of the
    /// box's `area` as they would be drawn now; and where in `seen` the box ends. (None where
    /// the box's end lets what follows it show only past it: passing over that would lose it.)
    fn layer_for(&self, seen: &[VisibleBox], at: usize, area: [i32; 4], part: [i32; 4]) -> Option<(usize, usize)> {
        let of = seen[at].at;
        let &(_, id, key) = self.keys.iter().find(|(box_at, ..)| *box_at == of)?;
        let layer = self.layers.iter().position(|layer| layer.id == id && layer.key == key && layer.area == area && layer.holds(part))?;
        Some((layer, Self::ends_of(seen, at)?))
    }

    /// Keeps what see-through box `at` drew over window pixels `part` of its `area` in its
    /// layer, as of this run's looks: a layer of other looks, or of another place, starts
    /// afresh. (Not for a box larger than `LAYER_MOST`, nor one this run has no key for.)
    fn keep(&mut self, at: u32, part: [i32; 4], area: [i32; 4], canvas: &mut Canvas) {
        let Some(&(_, id, key)) = self.keys.iter().find(|(box_at, ..)| *box_at == at) else { return };
        let [wide, high] = [area[2] - area[0], area[3] - area[1]].map(|side| side.max(0) as usize);
        if wide * high > LAYER_MOST || part[0] >= part[2] || part[1] >= part[3] {
            return;
        }
        let layer = self.layers.iter().position(|layer| layer.id == id).unwrap_or_else(|| {
            self.layers.push(Layer { id, key, area, pixels: Vec::new(), filled: Vec::new() });
            self.layers.len() - 1
        });
        let layer = &mut self.layers[layer];
        if layer.key != key || layer.area != area || layer.pixels.len() != wide * high {
            (layer.key, layer.area) = (key, area);
            layer.pixels.clear();
            layer.pixels.resize(wide * high, 0);
            layer.filled.clear();
            layer.filled.resize(high, [0, 0]);
        }
        canvas.copy_into(part, &mut layer.pixels, area);
        layer.fill(part);
    }
}

/// Everything drawing needs, for one paint.
pub(crate) struct Painter<'a> {
    pub tree: &'a Tree,
    pub icons: &'a [Icon],
    pub shapes: &'a [crate::pen::Inked],
    pub pictures: &'a mut Slots<Stored>,
    pub drawings: &'a mut Slots<crate::svg::ParsedDrawing>,
    pub animations: &'a mut Slots<crate::animation::LoadedAnimation>,
    /// How content only some programs show is drawn, once described (see `Shows`).
    pub shows: Shows,
    pub scenes: &'a mut Scenes,
    /// The gradients' colour stops.
    pub blends: &'a [(f32, Color)],
    pub masks: &'a mut HashMap<(usize, [u32; 3]), Mask>,
    pub text: &'a mut dyn TextSystem,
    pub theme: &'a Theme,
    /// The box with focus, when its ring is shown; else 0.
    pub focus: Id,
    /// The scroll bar the pointer is over or holds.
    pub bar: Id,
    /// The canvas clip before each clipping box, innermost last.
    pub clips: &'a mut Vec<[i32; 4]>,
    /// Where a line's characters end: kept so its memory is reused.
    pub stops: &'a mut Vec<f32>,
    /// The text cursor shows at the edge of the next character, not the previous one (see
    /// `Edit::after`).
    pub after: bool,
    /// What spell checking keeps once a box asked for it: the misspelled words' wavy lines and
    /// what draws them (see `spell`).
    pub spelling: &'a crate::spell::Spelling,
    /// What see-through boxes keep: what is under the ones being drawn, and their layers.
    pub fading: &'a mut Option<Box<dyn Any>>,
    /// Per-frame token for caching blurred backdrops across horizontal strips.
    pub blur_gen: u64,
}

impl Painter<'_> {
    /// Draws the boxes in view in the survey's order, as far as the canvas covers them. Boxes
    /// out of view are not looked at: a window of 100,000 boxes draws as fast as its visible
    /// screenful.
    pub fn draw(&mut self, seen: &[VisibleBox], canvas: &mut Canvas) {
        self.clips.clear();
        let (mut vis, wavy, mut at) = (visible_bounds(canvas), self.spelling.hooks().map(|hooks| hooks.wavy), 0);
        while let Some(step) = seen.get(at) {
            at = match (step.leaving, step.fade) {
                (false, _) => (self.enter(seen, at, &mut vis, wavy, canvas), at + 1).1,
                (true, Fade::No) => (self.leave(step, &mut vis, canvas), at + 1).1,
                (true, Fade::Starts | Fade::Ends) => self.shows.fade.map_or(at + 1, |fades| (fades.draw)(self, seen, at, canvas)),
                (true, Fade::TransformStarts | Fade::TransformEnds) => self.shows.transform.map_or(at + 1, |draw| draw(self, seen, at, canvas)),
            };
        }
    }

    /// Non-recursive subtree draw used for transformed offscreen buffers.
    #[cold]
    #[inline(never)]
    fn draw_subtree(&mut self, seen: &[VisibleBox], canvas: &mut Canvas) {
        let mut saved_clips = Vec::new();
        std::mem::swap(self.clips, &mut saved_clips);
        let saved_tf = self.shows.transform.take();
        let (mut vis, wavy, mut i) = (visible_bounds(canvas), self.spelling.hooks().map(|hooks| hooks.wavy), 0);
        while let Some(step) = seen.get(i) {
            i = match (step.leaving, step.fade) {
                (false, _) => (self.enter(seen, i, &mut vis, wavy, canvas), i + 1).1,
                (true, Fade::No) => (self.leave(step, &mut vis, canvas), i + 1).1,
                (true, Fade::Starts | Fade::Ends) => self.shows.fade.map_or(i + 1, |fades| (fades.draw)(self, seen, i, canvas)),
                (true, Fade::TransformStarts | Fade::TransformEnds) => i + 1,
            };
        }
        self.shows.transform = saved_tf;
        std::mem::swap(self.clips, &mut saved_clips);
    }

    /// Draws `seen[at..end]` into `canvas`, preserving ancestor clips and full `seen` indices for
    /// nested GPU offscreen opacity layers, transforms, and backdrop blurs.
    #[cfg(feature = "gpu-draw")]
    fn draw_range(&mut self, seen: &[VisibleBox], mut at: usize, end: usize, canvas: &mut Canvas) {
        let (mut vis, wavy) = (visible_bounds(canvas), self.spelling.hooks().map(|hooks| hooks.wavy));
        while at < end {
            let step = &seen[at];
            at = match (step.leaving, step.fade) {
                (false, _) => (self.enter(seen, at, &mut vis, wavy, canvas), at + 1).1,
                (true, Fade::No) => (self.leave(step, &mut vis, canvas), at + 1).1,
                (true, Fade::Starts | Fade::Ends) => self.shows.fade.map_or(at + 1, |fades| (fades.draw)(self, seen, at, canvas)),
                (true, Fade::TransformStarts | Fade::TransformEnds) => self.shows.transform.map_or(at + 1, |draw| draw(self, seen, at, canvas)),
            };
        }
    }

    /// The box itself, under its content.
    fn enter(&mut self, seen: &[VisibleBox], at: usize, vis: &mut [f32; 4], wavy: Option<Wavy>, canvas: &mut Canvas) {
        let step = &seen[at];
        let (spec, r) = (&self.tree.specs[step.at as usize], step.rect);
        if spec.frame.pinned & FROZEN != 0 {
            self.widen(step.at, canvas);
            *vis = visible_bounds(canvas);
        }
        if intersects(step.area, *vis) {
            if spec.blur > 0 {
                self.apply_backdrop_blur(seen, at, canvas);
            } else if spec.extra & EXTRA_SHADOW != 0 {
                self.draw_custom_shadow(step.at, r, false, canvas);
            } else if spec.frame.shadow > 0.0 {
                self.shadow(r, spec.radius, spec.frame.shadow, canvas);
            }
            let opaque_border = if spec.extra & (EXTRA_BORDERS | EXTRA_RADII | EXTRA_SHADOW) == 0 && spec.radius > 0.0 {
                let focus_w = if self.focus != 0 && spec.id == self.focus { 2.0 } else { 0.0 };
                let border_w = if spec.border_width > 0.0 && (spec.border.0 >> 24) == 0xff { spec.border_width } else { 0.0 };
                border_w.max(focus_w)
            } else {
                0.0
            };
            match spec.content {
                Content::Gradient { stops, turn } => self.gradient(r, spec.radius, stops, turn, canvas),
                _ if !spec.fill.is_none() && spec.extra & EXTRA_RADII != 0 => self.fill_corners(step.at, r, spec.fill, canvas),
                _ if !spec.fill.is_none() && opaque_border > 0.0 => canvas.rounded_under_border(r, spec.radius, opaque_border, spec.fill),
                _ if !spec.fill.is_none() => canvas.rounded(r, spec.radius, spec.fill),
                _ => {}
            }
            if spec.extra & EXTRA_SHADOW != 0 {
                self.draw_custom_shadow(step.at, r, true, canvas);
            }
            if spec.extra & (EXTRA_BORDERS | EXTRA_RADII) != 0 {
                self.draw_extra_border(step.at, r, canvas);
            } else if spec.border_width > 0.0 && !spec.border.is_none() {
                canvas.border(r, spec.radius, spec.border_width, spec.border);
            }
            if !matches!(spec.content, Content::None | Content::Gradient { .. }) {
                self.content(step.at, r, *vis, wavy, canvas);
            }
        }
        if spec.frame.clip {
            self.clips.push(canvas.clip(self.tree.scrolled_view(step.at, r)));
            *vis = visible_bounds(canvas);
        }
    }

    /// Cold bridge for `El::backdrop_blur`: keeps `enter` compact for programs without blurs.
    #[cold]
    #[inline(never)]
    fn apply_backdrop_blur(&mut self, seen: &[VisibleBox], at: usize, canvas: &mut Canvas) {
        if let Some(blur) = self.shows.backdrop_blur {
            blur(self, seen, at, canvas);
        }
    }

    #[cold]
    #[inline(never)]
    fn fill_corners(&self, at: u32, r: Rect, color: Color, canvas: &mut Canvas) {
        if let Some(draw) = self.shows.rounded_corners {
            draw(canvas, r, self.tree.corners_of(at), color);
        }
    }

    #[cold]
    #[inline(never)]
    fn draw_extra_border(&self, at: u32, r: Rect, canvas: &mut Canvas) {
        let Some(draw) = self.shows.border_sides else { return };
        let corners = self.tree.corners_of(at);
        if let Some((color, sides)) = self.tree.border_sides_of(at) {
            draw(canvas, r, corners, sides, color);
        } else {
            let spec = &self.tree.specs[at as usize];
            if spec.border_width > 0.0 && !spec.border.is_none() {
                draw(canvas, r, corners, Insets::all(spec.border_width), spec.border);
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn draw_outer_shadow(&self, at: u32, r: Rect, canvas: &mut Canvas) {
        let spec = &self.tree.specs[at as usize];
        if spec.extra & EXTRA_SHADOW != 0 {
            self.draw_custom_shadow(at, r, false, canvas);
        } else if spec.frame.shadow > 0.0 {
            self.shadow(r, spec.radius, spec.frame.shadow, canvas);
        }
    }

    #[cold]
    #[inline(never)]
    fn draw_custom_shadow(&self, at: u32, r: Rect, inset: bool, canvas: &mut Canvas) {
        let (Some(draw), Some(shadow)) = (self.shows.custom_shadow, self.tree.shadow_of(at)) else { return };
        if shadow.inset == inset {
            draw(canvas, r, self.tree.corners_of(at), shadow);
        }
    }

    /// Non-recursive backdrop pass over `seen[..end]` used when a backdrop-blur box crosses a
    /// strip boundary or partial clip.
    #[cold]
    #[inline(never)]
    fn draw_backdrop(&mut self, seen: &[VisibleBox], canvas: &mut Canvas) {
        let mut saved_clips = Vec::new();
        std::mem::swap(self.clips, &mut saved_clips);
        let saved_blur = self.shows.backdrop_blur.take();
        let (mut vis, wavy, mut i) = (visible_bounds(canvas), self.spelling.hooks().map(|hooks| hooks.wavy), 0);
        while let Some(step) = seen.get(i) {
            let skip_open_fade = step.leaving && step.fade == Fade::Starts && Fading::ends_of(seen, i).is_none();
            i = match (step.leaving, step.fade, skip_open_fade) {
                (false, _, _) => (self.enter(seen, i, &mut vis, wavy, canvas), i + 1).1,
                (true, Fade::No, _) => (self.leave(step, &mut vis, canvas), i + 1).1,
                (true, Fade::Starts | Fade::Ends, true) => i + 1,
                (true, Fade::Starts | Fade::Ends, false) => self.shows.fade.map_or(i + 1, |fades| (fades.draw)(self, seen, i, canvas)),
                (true, Fade::TransformStarts | Fade::TransformEnds, _) => self.shows.transform.map_or(i + 1, |draw| draw(self, seen, i, canvas)),
            };
        }
        self.shows.backdrop_blur = saved_blur;
        std::mem::swap(self.clips, &mut saved_clips);
    }

    /// The shadow under a box at `r` with corner `radius`, reaching so far: where the app
    /// described one, which hands over what draws it (see `Shows`).
    fn shadow(&self, r: Rect, radius: f32, reach: f32, canvas: &mut Canvas) {
        if let Some(shadow) = self.shows.shadow {
            shadow(canvas, r, radius, reach, Color::BLACK.with_alpha(0.4));
        }
    }

    /// A box at `r` filled with the gradient's stops `from..to` along `turn`: where the app
    /// described one, which hands over what draws it (see `Shows`).
    fn gradient(&self, r: Rect, radius: f32, [from, to]: [u32; 2], turn: Option<f32>, canvas: &mut Canvas) {
        if let Some(gradient) = self.shows.gradient {
            gradient(canvas, r, radius, &self.blends[from as usize..to as usize], turn);
        }
    }

    /// A box kept in view shows in all of its parent's view, not just where the parent's
    /// scrolled content shows: the canvas is clipped to that until the box is left.
    #[cold]
    #[inline(never)]
    fn widen(&mut self, at: u32, canvas: &mut Canvas) {
        let (up, held) = (self.tree.specs[at as usize].frame.parent, canvas.clip_pixels());
        // The last clip put away is the parent's.
        canvas.restore_clip(self.clips.last().copied().unwrap_or(held));
        canvas.clip(self.tree.view(up, self.tree.rect_of(up)));
        self.clips.push(held);
    }

    /// Draws scroll bars for box `at` at `r`.
    #[cold]
    #[inline(never)]
    fn paint_bars(&self, at: u32, r: Rect, canvas: &mut Canvas) {
        let id = self.tree.specs[at as usize].id;
        for axis in 0..2 {
            let Some((strip, from, long)) = bar(self.tree, at, r, axis) else { continue };
            let color = if self.bar == bar_id(id, axis) { self.theme.text_faint } else { self.theme.line_strong };
            let part = if axis == 0 { rect(from + 2.0, strip.y + 2.0, long - 4.0, 6.0) } else { rect(strip.x + 2.0, from + 2.0, 6.0, long - 4.0) };
            canvas.rounded(part, 3.0, color);
        }
    }

    /// What lies over a box's content: its scroll bars and focus ring. (And the clip sticky
    /// boxes in it set is released; or, for such a box, what follows it in its box is clipped
    /// to past it, as the survey has it: see `Lying::pin`.)
    fn leave(&mut self, step: &VisibleBox, vis: &mut [f32; 4], canvas: &mut Canvas) {
        let (spec, r, mut clipped) = (&self.tree.specs[step.at as usize], step.rect, false);
        if step.lets_go != 0 && !self.clips.is_empty() {
            let keep = self.clips.len().saturating_sub(step.lets_go as usize);
            canvas.restore_clip(self.clips[keep]);
            self.clips.truncate(keep);
            clipped = true;
        }
        if let Some(before) = self.clips.pop_if(|_| spec.frame.clip) {
            canvas.restore_clip(before);
            clipped = true;
        }
        if spec.frame.scroll != [false; 2] || step.at == PAGE {
            self.paint_bars(step.at, r, canvas);
        }
        // On a box filled with the accent, the ring takes the colour of text on it, to be seen.
        if self.focus != 0 && spec.id == self.focus {
            let ring = if spec.fill.solid() == self.theme.accent.solid() { self.theme.on_accent } else { self.theme.accent };
            canvas.border(r, spec.radius, 2.0, ring);
        }
        if let Some(before) = self.clips.pop_if(|_| spec.frame.pinned & FROZEN != 0) {
            canvas.restore_clip(before);
            clipped = true;
        }
        // What follows a stuck box shows only past it, as the survey has it.
        if let Some(sticks) = self.tree.sticks.filter(|_| step.pins != 0) {
            self.clips.push(canvas.clip((sticks.past)(step.pins, r)));
            clipped = true;
        }
        if clipped {
            *vis = visible_bounds(canvas);
        }
    }

    /// Where see-through box `seen[at]` starts or ends (see `Fade`), drawing it as one layer:
    /// returns the next of `seen` to draw.
    pub(crate) fn fade(&mut self, seen: &[VisibleBox], at: usize, canvas: &mut Canvas) -> usize {
        if seen[at].fade == Fade::Starts {
            return self.start_fade(seen, at, canvas);
        }
        self.end_fade(&seen[at], canvas);
        at + 1
    }

    /// Where a see-through box starts: if its layer holds what it drew over what is under it
    /// now (neither has changed since), the layer is blended in and its content passed over,
    /// to the box after its end; else what is under it is kept.
    fn start_fade(&mut self, seen: &[VisibleBox], at: usize, canvas: &mut Canvas) -> usize {
        let (step, fade) = (&seen[at], self.tree.specs[seen[at].at as usize].fade);
        let area = canvas.pixels_of(step.area);
        let part = canvas.within_clip(area);
        if part[0] >= part[2] || part[1] >= part[3] {
            if let Some(ends) = Fading::ends_of(seen, at) {
                return ends + 1;
            }
            if let Some(fading) = fading_of(self.fading) {
                fading.parts.push((part, area));
            }
            return at + 1;
        }
        #[cfg(feature = "gpu-draw")]
        if canvas.is_recording() {
            return self.start_fade_gpu(seen, at, area, part, fade, canvas);
        }
        let Some(fading) = fading_of(self.fading) else { return at + 1 };
        if let Some((layer, ends)) = fading.layer_for(seen, at, area, part) {
            canvas.blend_layer(None, part, &fading.layers[layer].pixels, area, fade);
            return ends + 1;
        }
        fading.parts.push((canvas.keep_under(step.area, &mut fading.under), area));
        at + 1
    }

    /// GPU-recording path for `start_fade`: routes `El::opacity` into pooled offscreen layers
    /// (`Op::PushLayer` / `Op::PopLayer`), falling back cleanly when `MAX_LAYERS` is reached or
    /// sticky pins disallow skipping.
    #[cfg(feature = "gpu-draw")]
    fn start_fade_gpu(&mut self, seen: &[VisibleBox], at: usize, area: [i32; 4], part: [i32; 4], fade: u8, canvas: &mut Canvas) -> usize {
        if let Some(ends) = self.fade_on_gpu(seen, at, fade, canvas) {
            return ends + 1;
        }
        if canvas.gpu_layer_depth() == 0
            && let Some(ends) = self.fade_for_gpu(seen, at, area, part, fade, canvas)
        {
            return ends + 1;
        }
        if let Some(fading) = fading_of(self.fading) {
            fading.parts.push((canvas.keep_under(seen[at].area, &mut fading.under), area));
        }
        at + 1
    }

    /// Renders an `El::opacity` subtree into a pooled GPU offscreen layer (`Op::PushLayer` /
    /// `Op::PopLayer`), returning the matching `Fade::Ends` index on success.
    #[cfg(feature = "gpu-draw")]
    fn fade_on_gpu(&mut self, seen: &[VisibleBox], at: usize, fade: u8, canvas: &mut Canvas) -> Option<usize> {
        let ends = Fading::ends_of(seen, at)?;
        if fade == 255 {
            return Some(ends);
        }
        let part = canvas.push_gpu_layer(seen[at].area)?;
        let before = canvas.clip_pixels();
        canvas.restore_clip(part);
        self.draw_range(seen, at + 1, ends, canvas);
        canvas.restore_clip(before);
        canvas.pop_gpu_layer(part, (255 - fade) as f32 / 255.0);
        Some(ends)
    }

    /// Renders an uncached `El::opacity` subtree into its offscreen layer directly when recording
    /// for `gpu-draw`, avoiding full-window CPU fallback on frame 1 or when content changes.
    #[cfg(feature = "gpu-draw")]
    #[cold]
    #[inline(never)]
    fn fade_for_gpu(&mut self, seen: &[VisibleBox], at: usize, area: [i32; 4], part: [i32; 4], fade: u8, canvas: &mut Canvas) -> Option<usize> {
        let ends = Fading::ends_of(seen, at)?;
        let (aw, ah) = ((area[2] - area[0]).max(0) as usize, (area[3] - area[1]).max(0) as usize);
        let (pw, ph) = ((part[2] - part[0]).max(0) as usize, (part[3] - part[1]).max(0) as usize);
        if aw == 0 || ah == 0 || aw * ah > LAYER_MOST || pw == 0 || ph == 0 {
            return None;
        }
        let (box_at, scale) = (seen[at].at, canvas.scale());
        let mut buf = vec![0u32; pw * ph];
        let mut sub = Canvas::new(&mut buf, pw, ph, (part[0], part[1]), scale);
        self.draw_backdrop(&seen[..at], &mut sub);
        self.draw_subtree(&seen[at + 1..ends], &mut sub);
        let fading = fading_of(self.fading)?;
        fading.keep(box_at, part, area, &mut sub);
        let (layer, _) = fading.layer_for(seen, at, area, part)?;
        let key = Some(fading.layers[layer].gpu_key(part, fade));
        canvas.blend_layer(key, part, &fading.layers[layer].pixels, area, fade);
        Some(ends)
    }

    /// Where a see-through box ends: what was drawn of it is kept as its layer, and what was
    /// under it shows through that, as through one picture.
    fn end_fade(&mut self, step: &VisibleBox, canvas: &mut Canvas) {
        let Some(fading) = fading_of(self.fading) else { return };
        let Some((part, area)) = fading.parts.pop() else { return };
        fading.keep(step.at, part, area, canvas);
        canvas.let_through(part, &mut fading.under, self.tree.specs[step.at as usize].fade);
    }

    /// What a box at `r` holds: a picture, a shape, an icon, or text.
    fn content(&mut self, at: u32, r: Rect, vis: [f32; 4], wavy: Option<Wavy>, canvas: &mut Canvas) {
        let spec = &self.tree.specs[at as usize];
        let inside = r.inset(spec.frame.pad);
        // A clipping box (a table cell) keeps its own content inside too, but for its text's
        // lift: an accent is not cut off by it.
        let held = spec.frame.clip.then(|| {
            let [up, down] = self.tree.lifted(at);
            canvas.clip(rect(r.x, r.y - up, r.w, r.h + up + down))
        });
        let vis = if held.is_some() { visible_bounds(canvas) } else { vis };
        match spec.content {
            Content::None | Content::Gradient { .. } => {}
            // (Text too small to read, where a pan-zoom view shrinks it, shows as bars.)
            Content::Text { font, .. } => match self.shows.stand_in {
                Some(stand_in) if font.size < LEGIBLE => stand_in(self, at, inside, canvas),
                _ => self.words(at, inside, vis, wavy, canvas),
            },
            Content::Icon { icon, color } => self.icon(icon, color, inside, r, canvas),
            _ => self.content_other(at, inside, r, canvas),
        }
        if let Some(before) = held {
            canvas.restore_clip(before);
        }
    }

    /// Non-text, non-icon content: stripes, pictures, drawings, animations, scenes, and shapes.
    #[cold]
    #[inline(never)]
    fn content_other(&mut self, at: u32, inside: Rect, r: Rect, canvas: &mut Canvas) {
        let spec = &self.tree.specs[at as usize];
        match spec.content {
            Content::Stripes { color, .. } => self.shows.stripes.map_or((), |stripes| stripes(self.tree, at, r, color, canvas)),
            Content::Picture { picture, keep } => self.draw_picture(picture, keep, inside, spec.radius, canvas),
            Content::Drawing { drawing, color, keep } => self.draw_drawing(drawing, color, keep, inside, canvas),
            Content::Animation { animation, frame, keep } => self.draw_animation(animation, frame, keep, inside, spec.radius, canvas),
            // A box with a solid fill, square corners and no border gets its scene drawn on
            // that colour and copied as is; any other has it blended over the box.
            Content::Scene { scene } => self.scenes.show(scene, inside, (spec.fill.a() == 255 && spec.radius == 0.0 && spec.border_width == 0.0).then_some(spec.fill), self.pictures, canvas),
            // The app's own shape, clipped to its box.
            Content::Shape { shape } => self.draw_shape(shape, inside, r, canvas),
            _ => {}
        }
    }

    fn draw_picture(&mut self, picture: u32, keep: bool, inside: Rect, radius: f32, canvas: &mut Canvas) {
        let Some(stored) = self.pictures.get_mut(picture) else { return };
        let (scale, to) = (canvas.scale(), fit_aspect(inside, [stored.width as f32, (stored.pixels.len() / stored.width.max(1)) as f32], keep));
        // (A video's frame left on the GPU is drawn from there where the GPU records this
        // paint and can.)
        #[cfg(all(feature = "video", feature = "gpu-draw", not(target_family = "wasm")))]
        if stored.frame.as_ref().is_some_and(|frame| canvas.video_frame(frame, to, radius)) {
            return;
        }
        let Some(lay) = self.shows.picture else { return };
        let key = (stored.version < 4).then_some(((picture as u64) << 32) ^ (stored.version as u64) ^ (stored.pixels.as_ptr() as u64));
        let (pixels, width) = stored.shown(to.w * scale, to.h * scale);
        lay(canvas, key, pixels, width, to, radius);
    }

    fn draw_drawing(&mut self, drawing: u32, color: Color, keep: bool, inside: Rect, canvas: &mut Canvas) {
        let (Some(show), Some(kept)) = (self.shows.drawing, self.drawings.get_mut(drawing)) else { return };
        show(kept, fit_aspect(inside, kept.size(), keep), color, canvas);
    }

    fn draw_animation(&mut self, animation: u32, frame: u32, keep: bool, inside: Rect, radius: f32, canvas: &mut Canvas) {
        let (Some(shown), Some(lay), Some(anim)) = (self.shows.animation, self.shows.picture, self.animations.get_mut(animation)) else { return };
        let to = fit_aspect(inside, anim.size().map(|side| side as f32), keep);
        let (pixels, width) = shown(anim, frame as usize);
        lay(canvas, None, pixels, width, to, radius);
    }

    fn draw_shape(&self, shape: u32, inside: Rect, r: Rect, canvas: &mut Canvas) {
        let Some(draw) = self.shows.shape else { return };
        let before = canvas.clip(r);
        draw(&self.shapes[shape as usize], canvas, pt(inside.x, inside.y));
        canvas.restore_clip(before);
    }

    /// An icon at `inside` in a colour, clipped to its box at `r`. Rasterized once per size
    /// shown and kept, keyed by its path and how it is drawn (one path may show filled and
    /// stroked). It is a square as wide as `inside` on whole pixels: in a box shorter than
    /// wide, or at a scale putting its corner and width half way between pixels, a pixel could
    /// lie past the box, where changes are not tracked; so none does.
    #[inline(never)]
    fn icon(&mut self, at: u32, color: Color, inside: Rect, r: Rect, canvas: &mut Canvas) {
        let (icon, scale, Some(draw_mask)) = (self.icons[at as usize], canvas.scale(), self.shows.icon) else { return };
        let px = (inside.w * scale).round().max(1.0) as u32;
        let drawn_as = [px, icon.stroke.to_bits(), icon.view.to_bits()];
        let mask = self.masks.entry((icon.path.as_ptr() as usize, drawn_as)).or_insert_with(|| draw_mask(icon, px as usize));
        let held = canvas.clip(r);
        canvas.cover((inside.x * scale).round() as i32, (inside.y * scale).round() as i32, mask.width, &mask.cover, color);
        canvas.restore_clip(held);
    }

    /// A box's text line by line from the corner of `inside`, with its selection and cursor.
    fn words(&mut self, at: u32, inside: Rect, vis: [f32; 4], wavy: Option<Wavy>, canvas: &mut Canvas) {
        let (tree, scale) = (self.tree, canvas.scale());
        let (spec, place) = (&tree.specs[at as usize], &tree.places[at as usize]);
        let Content::Text { start, end, font, color, wrap, side } = spec.content else { return };
        if !wrap && spec.select.is_none() && !spec.frame.clip && font.decoration == Decoration::None {
            let y = inside.y + ((inside.h - place.line_height) / 2.0).max(0.0);
            if y < vis[3] && y + place.line_height > vis[1] {
                let text = &tree.strings[start as usize..end as usize];
                let paragraph = if cfg!(feature = "right-to-left") { Paragraph::of(text, 0..text.len()) } else { Paragraph::whole(false) };
                let x = if !paragraph.right_to_left && side == Align::Start { inside.x } else { line_start(inside, single_width(tree, at, scale, side), side, paragraph.right_to_left) };
                self.text.draw_line(canvas, text, x, y - place.lift, font, color, paragraph);
            }
        } else if wrap && spec.select.is_none() && font.decoration == Decoration::None {
            self.words_wrapped(at, inside, vis, canvas);
        } else {
            self.words_styled(at, inside, vis, scale, canvas);
        }
        // And the wavy lines under misspelled words, where checked (see `spell`).
        if let Some(wavy) = wavy {
            wavy(canvas, self.spelling, at);
        }
    }

    /// Wrapped, unedited, undecorated text: only the lines touching `vis` are drawn.
    #[inline(never)]
    fn words_wrapped(&mut self, at: u32, inside: Rect, vis: [f32; 4], canvas: &mut Canvas) {
        let (tree, place) = (self.tree, &self.tree.places[at as usize]);
        let Content::Text { start, end, font, color, side, .. } = tree.specs[at as usize].content else { return };
        let (lines, lh) = (&tree.lines[place.lines.0 as usize..place.lines.1 as usize], place.line_height);
        let (own, first) = (&tree.strings[start as usize..end as usize], start as usize);
        let skip = if lh > 0.0 && vis[1] > inside.y { (((vis[1] - inside.y) / lh).floor() as isize - 1).max(0) as usize } else { 0 };
        let from = skip.min(lines.len());
        for (offset, line) in lines[from..].iter().enumerate() {
            let y = inside.y + (from + offset) as f32 * lh;
            if y >= vis[3] {
                break;
            }
            if y + lh <= vis[1] {
                continue;
            }
            let paragraph = if cfg!(feature = "right-to-left") { Paragraph::of(own, line.start - first..line.end - first) } else { Paragraph::whole(false) };
            let x = if !paragraph.right_to_left && side == Align::Start { inside.x } else { line_start(inside, line.width, side, paragraph.right_to_left) };
            self.text.draw_line(canvas, &tree.strings[line.start..line.end], x, y - place.lift, font, color, paragraph);
        }
    }

    /// Text with selection, cursor, decoration, or single-line ellipsis clipping.
    #[cold]
    #[inline(never)]
    fn words_styled(&mut self, at: u32, inside: Rect, vis: [f32; 4], scale: f32, canvas: &mut Canvas) {
        let tree = self.tree;
        let (spec, place) = (&tree.specs[at as usize], &tree.places[at as usize]);
        let Content::Text { start, end, font, color, wrap, side } = spec.content else { return };
        // Text that does not wrap is one line.
        let whole = if wrap { [Line { start: 0, end: 0, width: 0.0 }] } else { [single_line(tree, at, scale)] };
        let lines = if wrap { &tree.lines[place.lines.0 as usize..place.lines.1 as usize] } else { &whole[..] };
        // The selection (from, to) and the cursor, as byte offsets in the run's text.
        let marked = spec.select.map(|[a, b]| (start as usize + a.min(b) as usize, start as usize + a.max(b) as usize, start as usize + b as usize));
        let cursor_line = marked.and_then(|(.., at)| lines.iter().rposition(|l| l.start <= at));
        let (top, lh) = (first_line_top(tree, at, inside), place.line_height);
        // One line too long for a clipping box is cut and ends in "…".
        let cut = if wrap || marked.is_some() || !spec.frame.clip { None } else { self.cut(at, inside.w, scale) };
        let (own, first) = (&tree.strings[start as usize..end as usize], start as usize);
        let mut selected = Vec::new();
        let skip = if lh > 0.0 && vis[1] > top { (((vis[1] - top) / lh).floor() as isize - 1).max(0) as usize } else { 0 };
        let from = skip.min(lines.len());
        for (offset, line) in lines[from..].iter().enumerate() {
            let (i, y) = (from + offset, top + (from + offset) as f32 * lh);
            if y >= vis[3] {
                break;
            }
            if y + lh <= vis[1] {
                continue;
            }
            // A line runs in its paragraph's direction (see `Paragraph`); a right-to-left line
            // starts at the right.
            let paragraph = if cfg!(feature = "right-to-left") { Paragraph::of(own, line.start - first..line.end - first) } else { Paragraph::whole(false) };
            let leftward = paragraph.right_to_left;
            let x = if !leftward && side == Align::Start { inside.x } else { line_start(inside, line.width, side, leftward) };
            // The line's selected part (several pieces where it runs both ways), and where the
            // cursor shows on it.
            let caret = (spec.caret && cursor_line == Some(i)).then_some(());
            let cursor = marked.and_then(|(lo, hi, cur)| self.draw_marks([lo, hi], caret.map(|()| cur), *line, [x, y], lh, font, scale, paragraph, &mut selected, canvas));
            // Letters are centred in the line's height (see `Metrics::lift`). A cut line keeps
            // its start (at the right for right-to-left) and the dots go at its end.
            let room = inside.x + inside.w;
            let ends = cut.map(|(_, wide)| if leftward { (room - wide, room - wide - self.text.measure("…", font, scale, None)) } else { (x, x + wide) });
            let (start_x, shown) = (ends.map_or(x, |(from, _)| from), cut.map_or(line.end, |(end, _)| end));
            let drawn = if cfg!(feature = "right-to-left") && cut.is_some() { Paragraph::of(own, line.start - first..shown - first) } else { paragraph };
            self.text.draw_line(canvas, &tree.strings[line.start..shown], start_x, y - place.lift, font, color, drawn);
            if let Some((_, dots)) = ends {
                self.text.draw(canvas, "…", dots, y - place.lift, font, color);
            }
            if font.decoration != Decoration::None {
                self.rule(canvas, rect(x, y - place.lift, cut.map_or(line.width, |_| inside.w), lh), font, color);
            }
            self.draw_cursor(cursor, x, y, lh, canvas);
        }
    }

    /// Draws a line's selection background and returns its cursor position, if any.
    #[allow(clippy::too_many_arguments)]
    fn draw_marks(
        &mut self,
        range: [usize; 2],
        caret: Option<usize>,
        line: Line,
        at: [f32; 2],
        lh: f32,
        font: Font,
        scale: f32,
        paragraph: Paragraph<'_>,
        selected: &mut Vec<[f32; 2]>,
        canvas: &mut Canvas,
    ) -> Option<Carets> {
        let text = &self.tree.strings[line.start..line.end];
        let cursor = crate::text::marks(self.text, text, line.start, line.width, font, scale, paragraph, range, caret, self.after, selected);
        for &[left, right] in selected.iter() {
            canvas.rect(rect(at[0] + left, at[1], right - left, lh), self.theme.accent.with_alpha(0.35));
        }
        cursor
    }

    /// Draws a text cursor at `cursor` on a line starting at `(x, y)` of height `high`.
    fn draw_cursor(&self, cursor: Option<Carets>, x: f32, y: f32, high: f32, canvas: &mut Canvas) {
        #[cfg(feature = "right-to-left")]
        if let Some([at, other]) = cursor {
            self.caret(canvas, [x + at, x + other], y, high);
        }
        #[cfg(not(feature = "right-to-left"))]
        if let Some(at) = cursor {
            canvas.rect(rect(x + at, y, 1.0, high), self.theme.text);
        }
    }
}

impl Painter<'_> {
    /// The text cursor on a line `high` tall from `y`, at `at`: where directions meet it is
    /// split, its upper half there and its lower half at `other`.
    #[cfg(feature = "right-to-left")]
    fn caret(&self, canvas: &mut Canvas, [at, other]: [f32; 2], y: f32, high: f32) {
        let split = (at - other).abs() >= 0.5;
        let upper = if split { (high / 2.0).round() } else { high };
        canvas.rect(rect(at, y, 1.0, upper), self.theme.text);
        if split {
            canvas.rect(rect(other, y + upper, 1.0, high - upper), self.theme.text);
        }
    }

    /// A font's decoration line for one line of text in `line`: just under the letters, or
    /// through the middle of the x-height. A fourteenth of the letters' height thick, at least
    /// a pixel.
    fn rule(&mut self, canvas: &mut Canvas, line: Rect, font: Font, color: Color) {
        let (m, scale) = (self.text.metrics(font, canvas.scale()), canvas.scale());
        let thick = (font.size / 14.0 * scale).round().max(1.0) / scale;
        // A font without an x-height: about half its size.
        let small = if m.x_height > 0.0 { m.x_height } else { font.size / 2.0 };
        let down = if font.decoration == Decoration::Underline { m.ascent + thick } else { m.ascent - (small + thick) / 2.0 };
        canvas.rect(rect(line.x, line.y + down, line.w, thick), color);
    }

    /// Where the single line in box `at` is cut to fit `room` with "…" after it: the end byte
    /// and the remaining width. Nothing when it all fits.
    fn cut(&mut self, at: u32, room: f32, scale: f32) -> Option<(usize, f32)> {
        let Content::Text { start, end, font, .. } = self.tree.specs[at as usize].content else { return None };
        let piece = &self.tree.strings[start as usize..end as usize];
        let wide = self.tree.text_width(at, scale).unwrap_or_else(|| self.text.measure(piece, font, scale, None));
        if wide <= room {
            return None;
        }
        self.stops.clear();
        self.text.measure(piece, font, scale, Some(self.stops));
        let dots = self.text.measure("…", font, scale, None);
        // As many characters as end early enough to leave room for the dots.
        let kept = self.stops.partition_point(|stop| *stop + dots <= room);
        let bytes = piece.char_indices().nth(kept).map_or(piece.len(), |(byte, _)| byte);
        Some((start as usize + bytes, if kept == 0 { 0.0 } else { self.stops[kept - 1] }))
    }
}

/// Where in `inside` something `size` large is drawn: all of it; or keeping its aspect
/// (`keep_aspect`), as large as fits, centred. (Something of no size covers all of it, as
/// nothing.)
pub(crate) fn fit_aspect(inside: Rect, [wide, high]: [f32; 2], keep_aspect: bool) -> Rect {
    if !keep_aspect || wide <= 0.0 || high <= 0.0 {
        return inside;
    }
    let by = (inside.w / wide).min(inside.h / high);
    let (w, h) = (wide * by, high * by);
    rect(inside.x + ((inside.w - w) / 2.0).round(), inside.y + ((inside.h - h) / 2.0).round(), w, h)
}

/// An icon rasterized at `px` pixels square: each pixel's coverage.
pub(crate) fn draw_mask(icon: Icon, px: usize) -> Mask {
    Mask { width: px, cover: coverage(&Path::svg(icon.path), px as f32 / icon.view, icon.stroke, (0, 0), px, px) }
}

#[cfg(test)]
mod tests {
    use crate::geom::Size;
    use crate::text::BuiltInFont;
    use crate::{Color, Icon, LocalClipboard, Path, Picture, Surface, Ui};

    /// A window of plain words, and with a picture, a row of the five things only some programs
    /// show above them: five boxes 40 units square, 10 apart, from the top left.
    fn describe(ui: &mut Ui, all: Option<Picture>) {
        let red = Color::rgb(0xff0000);
        if let Some(picture) = all {
            ui.row().gap(10.0).open();
            ui.el().icon(Icon::line("M2 2 14 14M14 2 2 14"), 40.0, red).show();
            ui.el().size(40.0, 40.0).shape(&Path::svg("M0 0h40v40h-40z"), red).show();
            ui.el().size(40.0, 40.0).fill(red).shadow(6.0).show();
            ui.el().size(40.0, 40.0).gradient(red, Color::rgb(0x0000ff)).show();
            ui.el().picture(picture).size(40.0, 40.0).show();
            ui.close();
        }
        ui.label("Plain words");
    }

    #[test]
    fn what_only_some_programs_show_is_handed_over_by_the_first_call_that_describes_it() {
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 260.0, h: 120.0 }, 1.0);
        ui.theme.bg = Color::WHITE;
        ui.run(&mut |ui| describe(ui, None));
        // A program that never described an icon, shape, shadow, gradient or picture has
        // nothing that draws them, so it is built without that. (Taking a picture in is not
        // showing it.)
        let green = ui.add_picture(1, vec![0xff00_ff00]);
        let shows = ui.shows;
        assert!(shows.icon.is_none() && shows.shape.is_none() && shows.shadow.is_none() && shows.gradient.is_none() && shows.picture.is_none());
        ui.run(&mut |ui| describe(ui, Some(green)));
        let shows = ui.shows;
        assert!(shows.icon.is_some() && shows.shape.is_some() && shows.shadow.is_some() && shows.gradient.is_some() && shows.picture.is_some());
        // And each is drawn: red where the icon crosses, all over the shape and the third box,
        // a shadow under that box, blue at the bottom of the fourth.
        let screen = Surface::draw(&mut ui, 64);
        let at = |x: usize, y: usize| screen.pixels[y * 260 + x] & 0xff_ffff;
        assert_eq!([at(20, 20), at(70, 20), at(120, 20)], [0xff0000; 3], "the icon's crossing, the shape, the filled box");
        assert!(at(120, 43) != 0xff_ffff && at(120, 43) & 0xff == at(120, 43) >> 16, "a grey shadow under the third box");
        assert!(at(170, 37) & 0xff > 0x80 && at(170, 2) & 0xff < 0x20, "the fourth box goes over into blue");
        assert_eq!(at(220, 20), 0x00ff00, "the picture fills the fifth");
    }

    /// A bar across the top and, under it, stacked boxes: what lies under, and at the right a
    /// panel drawing only its shadow, which reaches up over the bar. In it, a filled column.
    #[derive(Default)]
    struct Shaded {
        open: bool,
        wide: bool,
        count: u32,
    }
    fn shaded(app: &mut Shaded, ui: &mut Ui) {
        use crate::{Align, Flow, Length, Role};
        let t = ui.theme;
        ui.column().grow().open();
        ui.row().h(Length::Px(40.0)).fill(t.panel).open();
        ui.label(&format!("Bar {}", app.count));
        ui.close();
        ui.el().flow(Flow::Stack).grow().open();
        ui.column().grow().pad(10.0).open();
        app.open ^= ui.button("Panel").clicked;
        app.wide ^= ui.button("Wider").clicked;
        app.count += ui.button("Count").clicked as u32;
        ui.close();
        if app.open {
            let wide = if app.wide { 250.0 } else { 150.0 };
            ui.el().place((Align::End, Align::Start)).w(Length::Px(wide)).h(Length::Grow(1.0)).shadow(16.0).open();
            let shown = ui.column().grow().fill(t.raised).sense().open();
            ui.tell(&shown, Role::Group, None, "Side");
            ui.label(&format!("In it {}", app.count));
            ui.close();
            ui.close();
        }
        ui.close();
        ui.close();
    }

    #[test]
    fn a_shadow_that_reaches_past_the_box_is_drawn_again_where_it_was() {
        use crate::Role;
        use crate::testing::Trial;
        // Its shadow comes, goes, grows and changes over the bar step by step; each time the
        // redraw matches a full redraw (`Trial` checks that). A box drawing only its shadow was
        // once taken to draw nothing, and its shadow over the bar stayed when it went.
        let mut trial = Trial::new(Shaded::default(), shaded);
        for _ in 0..2 {
            trial.press(Role::Button, "Panel");
            trial.press(Role::Button, "Count");
            trial.press(Role::Button, "Wider");
            trial.press(Role::Button, "Panel");
        }
        assert!(!trial.app.open && trial.app.count == 2);
    }

    #[test]
    fn an_icon_draws_nothing_outside_its_box() {
        use crate::testing::Trial;
        // An icon 11 units wide, 7 units from the left, at 150%: corner at 10.5 pixels and
        // width 16.5, each rounded up, so it drew to pixel 28, one past its box (which ends at
        // 27). Removed, it left that column behind.
        fn icon(on: &mut bool, ui: &mut Ui) {
            let red = Color::rgb(0xff0000);
            ui.column().grow().pad(7.0).open();
            *on ^= ui.button("Icon").clicked;
            if *on {
                ui.el().icon(Icon::solid("M0 0h24v24H0z"), 11.0, red).show();
            }
            ui.close();
        }
        let mut trial = Trial::new(true, icon);
        trial.resize(300.0, 200.0, 1.5);
        trial.press(crate::Role::Button, "Icon");
        trial.press(crate::Role::Button, "Icon");
        trial.press(crate::Role::Button, "Icon");
        assert!(!trial.app);
    }

    #[test]
    fn dirtying_a_box_beside_a_cached_opacity_box_neither_panics_nor_corrupts_pixels() {
        use super::Layer;
        use crate::Length;
        use crate::geom::rect;
        // `Layer::holds` must reject empty or inverted clip intersections (e.g. a dirty clip
        // completely to the right of a cached opacity layer on the same Y band).
        let layer = Layer { id: 1, key: 1, area: [0, 0, 100, 100], pixels: vec![0; 100 * 100], filled: vec![[0, 100]; 100] };
        assert!(layer.holds([10, 10, 80, 50]));
        assert!(!layer.holds([150, 10, 100, 50]), "inverted horizontal part (clip right of layer)");
        assert!(!layer.holds([50, 10, 50, 50]), "zero-width part");
        assert!(!layer.holds([10, 50, 80, 10]), "inverted vertical part");
        assert!(!layer.holds([10, 50, 80, 50]), "zero-height part");
        assert!(!layer.holds([10, -5, 80, 50]), "above layer area");
        assert!(!layer.holds([10, 50, 80, 120]), "below layer area");

        // End-to-end: a cached see-through box on the left, and a box on the right sharing the
        // same Y band that changes independently.
        let describe_pair = |ui: &mut Ui, lit: bool| {
            ui.row().pad(10.0).gap(30.0).open();
            ui.column().w(Length::Px(100.0)).h(Length::Px(80.0)).pad(8.0).fill(Color::rgb(0x2060c0)).opacity(0.5).open();
            ui.label("Cached");
            ui.close();
            let right_fill = if lit { Color::rgb(0xd04040) } else { Color::rgb(0x40a040) };
            ui.column().w(Length::Px(100.0)).h(Length::Px(80.0)).pad(8.0).fill(right_fill).open();
            ui.label(if lit { "Lit" } else { "Dim" });
            ui.close();
            ui.close();
        };
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 300.0, h: 120.0 }, 1.0);
        ui.run(&mut |ui| describe_pair(ui, false));
        // Full redraw populates the opacity box's cached layer.
        let mut screen = Surface { width: 300, height: 120, pixels: vec![0; 300 * 120] };
        screen.redraw(&mut ui, rect(0.0, 0.0, 300.0, 120.0));
        assert_eq!(screen.pixels, Surface::draw(&mut ui, 64).pixels);
        // Dirty only the right box (same Y band, strictly to the right of the cached opacity box).
        for lit in [true, false, true] {
            let changed = ui.run(&mut |ui| describe_pair(ui, lit));
            assert!(!changed.is_empty() && changed.x > 115.0, "dirty rect should lie to the right of the opacity box: {changed:?}");
            screen.redraw(&mut ui, changed);
            assert_eq!(screen.pixels, Surface::draw(&mut ui, 64).pixels);
        }
    }

    #[test]
    fn scoped_ids_keep_widget_ids_stable_when_dynamic_siblings_change() {
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 240.0, h: 120.0 }, 1.0);
        let run = |ui: &mut Ui, count: usize| {
            let mut btn_id = 0;
            let mut clicked = false;
            ui.run(&mut |ui| {
                ui.el().flow(crate::Flow::Stack).grow().open();
                ui.scope("dynamic", |ui| {
                    for _ in 0..count {
                        ui.el().size(4.0, 4.0).show();
                    }
                });
                let resp = ui.button("Act");
                btn_id = resp.id;
                clicked |= resp.clicked;
                ui.close();
            });
            (btn_id, clicked)
        };
        let (id_a, _) = run(&mut ui, 2);
        let (id_b, _) = run(&mut ui, 9);
        assert_eq!(id_a, id_b);
        assert_ne!(id_a, 0);
        // Press while 2 dynamic siblings exist, change to 7 siblings mid-click, release -> still clicks!
        let r = ui.visible_boxes.rects[&id_a];
        let mid = crate::geom::pt(r.x + r.w * 0.5, r.y + r.h * 0.5);
        ui.event(crate::Event::Move(mid));
        run(&mut ui, 2);
        ui.event(crate::Event::Press(crate::Button::Left, crate::Mods::NONE));
        run(&mut ui, 2);
        run(&mut ui, 7);
        ui.event(crate::Event::Release(crate::Button::Left));
        let (_, clicked) = run(&mut ui, 7);
        assert!(clicked, "button inside stable scope must click even when dynamic siblings change mid-click");
    }

    #[test]
    fn spring_preserves_velocity_and_settles_to_target() {
        use std::time::Duration;
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 200.0, h: 80.0 }, 1.0);
        let mut t = Duration::ZERO;
        let mut step = |ui: &mut Ui, dt_ms: u64, target: f32, spring: crate::Spring| {
            t += Duration::from_millis(dt_ms);
            ui.set_time(t);
            let mut out = 0.0;
            ui.run(&mut |ui| {
                let id = ui.id("s");
                out = ui.spring(id, target, spring);
            });
            out
        };
        assert_eq!(step(&mut ui, 0, 0.0, crate::Spring::SNAPPY), 0.0);
        let v1 = step(&mut ui, 16, 100.0, crate::Spring::SNAPPY);
        let v2 = step(&mut ui, 16, 100.0, crate::Spring::SNAPPY);
        assert!(v1 > 0.0 && v2 > v1 && v2 < 100.0, "spring should advance smoothly: v1={v1}, v2={v2}");
        assert!(ui.wake_in().is_some());
        // Flip target mid-flight: velocity keeps moving slightly upward before reversing cleanly.
        let v3 = step(&mut ui, 16, 0.0, crate::Spring::SNAPPY);
        assert!(v3.is_finite());
        let mut settled = v3;
        for _ in 0..120 {
            settled = step(&mut ui, 16, 0.0, crate::Spring::SNAPPY);
        }
        assert_eq!(settled, 0.0);
        assert!(ui.wake_in().is_none(), "settled spring must not keep waking");
        // Reduced motion snaps immediately.
        ui.set_preferences(crate::Preferences { reduced_motion: true, ..Default::default() });
        assert_eq!(step(&mut ui, 16, 42.0, crate::Spring::BOUNCY), 42.0);
    }

    #[test]
    fn backdrop_blur_matches_across_strips_and_partial_redraws() {
        // Solid colour blur must be bit-exact identity.
        let mut solid = vec![0xff33_6699u32; 40 * 30];
        let mut tmp = Vec::new();
        crate::canvas::blur_pixels(&mut solid, &mut tmp, 40, 30, 12);
        assert!(solid.iter().all(|&p| p == 0xff33_6699));

        let describe = |ui: &mut Ui, flip: bool| {
            ui.el().flow(crate::Flow::Stack).w(crate::Length::Px(220.0)).h(crate::Length::Px(140.0)).open();
            // High-contrast vertical stripes behind the glass card.
            ui.row().grow().open();
            for i in 0..8 {
                let col = if (i % 2 == 0) ^ flip { Color::rgb(0x102040) } else { Color::rgb(0xe040a0) };
                ui.el().grow().fill(col).show();
            }
            ui.close();
            // Frosted-glass rounded card crossing the y=64 strip boundary, with drop shadow.
            ui.column()
                .place(crate::Align::Center)
                .w(crate::Length::Px(140.0))
                .h(crate::Length::Px(80.0))
                .radius(12.0)
                .shadow(8.0)
                .backdrop_blur(14.0)
                .fill(Color::rgba(255, 255, 255, 48))
                .border(Color::rgba(255, 255, 255, 96), 1.0)
                .pad(10.0)
                .open();
            ui.label("Glass");
            ui.close();
            ui.close();
        };

        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 220.0, h: 140.0 }, 1.0);
        ui.run(&mut |ui| describe(ui, false));

        // 64-row strip draw MUST match full-height single-buffer draw pixel for pixel.
        let full = Surface::draw(&mut ui, 140);
        let striped = Surface::draw(&mut ui, 64);
        assert_eq!(striped.pixels, full.pixels, "backdrop_blur must be seamless across strip boundaries");

        // Verify pixels inside the glass card are actually blurred (not crisp stripe colors).
        let center_px = full.pixels[70 * 220 + 110];
        assert_ne!(center_px, 0xff10_2040);
        assert_ne!(center_px, 0xffe0_40a0);

        // Partial redraw after background behind the card flips must match full draw pixel for pixel.
        let mut screen = full;
        let changed = ui.run(&mut |ui| describe(ui, true));
        assert!(!changed.is_empty());
        screen.redraw(&mut ui, changed);
        assert_eq!(screen.pixels, Surface::draw(&mut ui, 64).pixels, "partial redraw behind backdrop_blur must match full redraw");
    }

    #[test]
    fn closure_containers_radii_border_sides_shadows_and_transforms_match_partial_redraw() {
        use crate::{Shadow, testing::Trial};
        struct App {
            angle: f32,
            scale: f32,
            accent: Color,
            inset: bool,
        }
        let mut trial = Trial::new(App { angle: 12.0, scale: 1.05, accent: Color::rgb(0x38bdf8), inset: false }, |app, ui| {
            ui.column().grow().pad(24.0).gap(16.0).with(|ui| {
                // Per-corner radii + per-side borders + custom outer/inset shadow.
                let sh =
                    if app.inset { Shadow::inset(10.0, app.accent.with_alpha(0.65)) } else { Shadow { color: app.accent.with_alpha(0.55), offset: [4.0, 6.0], blur: 12.0, spread: 2.0, inset: false } };
                let panel = ui.theme.panel;
                ui.row().size(180.0, 56.0).pad(12.0).radii((18.0, 4.0, 18.0, 4.0)).fill(panel).border_sides(app.accent, (4.0, 1.0, 1.0, 2.0)).shadow_with(sh).with(|ui| {
                    ui.label("Styled card");
                });

                // Scaled + rotated box crossing a 64-px strip boundary with a dynamic child.
                ui.row().size(120.0, 50.0).pad(10.0).radius(10.0).fill(app.accent).scale(app.scale).rotate(app.angle).with(|ui| {
                    ui.label("Tilted");
                });
            });
        });
        trial.resize(320.0, 240.0, 1.0);
        // Strip vs full equality for transformed + custom-styled boxes.
        assert_eq!(Surface::draw(&mut trial.ui, 64).pixels, Surface::draw(&mut trial.ui, 240).pixels);

        // Mutate shadow mode, color, angle, and scale — Trial checks partial == full every run!
        trial.app.inset = true;
        trial.app.accent = Color::rgb(0xf43f5e);
        trial.run();
        trial.app.angle = -18.0;
        trial.app.scale = 0.92;
        trial.run();
        assert_eq!(Surface::draw(&mut trial.ui, 64).pixels, Surface::draw(&mut trial.ui, 240).pixels);
    }
}

#[cfg(all(test, feature = "gpu-draw"))]
mod gpu_tests {
    use crate::canvas::Canvas;
    use crate::geom::Size;
    use crate::gpu_draw::{DrawList, Op, PATCH, SHADOW};
    use crate::text::BuiltInFont;
    use crate::{Color, Length, LocalClipboard, Surface, Ui};

    /// A panel of words at `solid`, over blue.
    fn faded(ui: &mut Ui, solid: f32) {
        ui.el().w(Length::Px(200.0)).h(Length::Px(100.0)).fill(Color::rgb(0x2050c0)).open();
        ui.column().pad(8.0).fill(Color::WHITE).opacity(solid).open();
        ui.label("Words");
        ui.close();
        ui.close();
    }

    #[test]
    fn for_the_gpu_a_see_through_box_is_its_layer_laid_over_what_is_under_it() {
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 300.0, h: 200.0 }, 1.0);
        ui.run(&mut |ui| faded(ui, 0.5));
        let mut list = DrawList::default();
        let record = |ui: &mut Ui, list: &mut DrawList| {
            list.begin([300, 200]);
            ui.paint(&mut Canvas::recording(list, 300, 200, (0, 0), 1.0));
        };
        let collect_ops = |list: &DrawList| {
            let mut ops = Vec::new();
            list.for_each_op(|op| ops.push(op));
            ops
        };
        // Frame 1: emits native GPU offscreen PushLayer / PopLayer ops with zero CPU PATCH fallback.
        record(&mut ui, &mut list);
        assert!(!list.failed && list.has_passes);
        assert!(!list.quads.iter().any(|q| q.rows[5][0] == PATCH), "opacity layer must not fall back to CPU PATCH");
        let ops = collect_ops(&list);
        assert!(ops.iter().any(|op| matches!(op, Op::PushLayer { depth: 0, .. })));
        assert!(ops.iter().any(|op| matches!(op, Op::PopLayer { depth: 0, opacity, .. } if (*opacity - 0.5).abs() < 0.01)));
        // CPU path still matches full vs partial redraw.
        let cpu = Surface::draw(&mut ui, 64);
        let mut kept = Surface { width: 300, height: 200, pixels: vec![0; 300 * 200] };
        kept.redraw(&mut ui, crate::geom::rect(0.0, 0.0, 300.0, 200.0));
        assert_eq!(kept.pixels, cpu.pixels);
        // More faded: still emits native GPU layer ops at ~0.25 opacity with zero CPU PATCH fallback
        // and zero texture uploads (glyphs already cached).
        ui.run(&mut |ui| faded(ui, 0.25));
        record(&mut ui, &mut list);
        assert!(!list.failed && list.has_passes && list.uploads.is_empty());
        assert!(!list.quads.iter().any(|q| q.rows[5][0] == PATCH));
        let ops = collect_ops(&list);
        assert!(ops.iter().any(|op| matches!(op, Op::PushLayer { depth: 0, .. })));
        assert!(ops.iter().any(|op| matches!(op, Op::PopLayer { depth: 0, opacity, .. } if (*opacity - 0.25).abs() < 0.01)));
        // Clipping to a dirty box strictly to the right of the opacity box skips pushing a layer.
        list.begin([300, 200]);
        let mut canvas = Canvas::recording(&mut list, 300, 200, (0, 0), 1.0);
        canvas.clip(crate::geom::rect(220.0, 10.0, 60.0, 60.0));
        ui.paint(&mut canvas);
        assert!(!list.failed && !list.has_passes);
    }

    #[test]
    fn backdrop_blur_draws_as_gpu_patch_without_fallback() {
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 160.0, h: 100.0 }, 1.0);
        ui.run(&mut |ui| {
            ui.el().w(Length::Px(120.0)).h(Length::Px(60.0)).radius(8.0).shadow(6.0).backdrop_blur(10.0).fill(Color::rgba(255, 255, 255, 40)).show();
        });
        let mut list = DrawList::default();
        list.begin([160, 100]);
        ui.paint(&mut Canvas::recording(&mut list, 160, 100, (0, 0), 1.0));
        assert!(!list.failed && list.has_passes && list.uploads.is_empty());
        assert!(!list.quads.iter().any(|q| q.rows[5][0] == PATCH), "top-level backdrop_blur must not fall back to CPU PATCH");
        let mut ops = Vec::new();
        list.for_each_op(|op| ops.push(op));
        let blur_at = ops.iter().position(|op| matches!(op, Op::BlurBackdrop { capture: [0, 0, 130, 70], r_px: 10 })).expect("BlurBackdrop op with padded capture");
        let comp_at =
            ops.iter().position(|op| matches!(op, Op::CompositeBlur { capture: [0, 0, 130, 70], rect: [0.0, 0.0, 120.0, 60.0], radius: 8.0, clip: [0, 0, 160, 100] })).expect("CompositeBlur op");
        assert!(blur_at < comp_at, "BlurBackdrop must precede CompositeBlur");
        // Drop shadow must be emitted AFTER BlurBackdrop and BEFORE CompositeBlur so it does not bleed into the glass.
        let shadow_between = ops[blur_at + 1..comp_at].iter().any(|op| match *op {
            Op::Quads { start, end } => list.quads[start as usize..end as usize].iter().any(|q| q.rows[5][0] == SHADOW),
            _ => false,
        });
        assert!(shadow_between, "outer shadow must be drawn between BlurBackdrop and CompositeBlur: {ops:?}");
    }

    #[test]
    fn extra_styles_and_transforms_record_as_gpu_patches_without_fallback() {
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 200.0, h: 120.0 }, 1.0);
        ui.run(&mut |ui| {
            ui.el()
                .size(120.0, 50.0)
                .radii((14.0, 2.0, 14.0, 2.0))
                .fill(Color::rgb(0x203050))
                .border_sides(Color::rgb(0x38bdf8), (3.0, 1.0, 1.0, 1.0))
                .shadow_with(crate::Shadow::glow(8.0, Color::rgb(0x38bdf8).with_alpha(0.5)))
                .show();
        });
        let mut list = DrawList::default();
        list.begin([200, 120]);
        ui.paint(&mut Canvas::recording(&mut list, 200, 120, (0, 0), 1.0));
        assert!(!list.failed && list.quads.iter().any(|q| q.rows[5][0] == PATCH));

        // Transformed boxes upload their transformed patch directly to the GPU without fallback.
        ui.run(&mut |ui| {
            ui.el().size(80.0, 40.0).fill(Color::WHITE).rotate(15.0).show();
        });
        list.begin([200, 120]);
        ui.paint(&mut Canvas::recording(&mut list, 200, 120, (0, 0), 1.0));
        assert!(!list.failed && list.quads.iter().any(|q| q.rows[5][0] == PATCH));
    }

    #[test]
    fn nested_opacity_layers_and_blur_inside_opacity_record_cleanly() {
        let mut ui = Ui::new(Box::new(BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(Size { w: 200.0, h: 120.0 }, 1.0);
        ui.run(&mut |ui| {
            ui.column().size(180.0, 100.0).pad(8.0).fill(Color::rgb(0x203050)).opacity(0.8).open();
            ui.column().size(120.0, 60.0).pad(6.0).fill(Color::WHITE).opacity(0.5).open();
            ui.el().size(80.0, 30.0).backdrop_blur(6.0).fill(Color::rgba(255, 255, 255, 40)).show();
            ui.close();
            ui.close();
        });
        let mut list = DrawList::default();
        list.begin([200, 120]);
        ui.paint(&mut Canvas::recording(&mut list, 200, 120, (0, 0), 1.0));
        assert!(!list.failed && list.has_passes);
        let mut ops = Vec::new();
        list.for_each_op(|op| ops.push(op));
        assert!(ops.iter().any(|op| matches!(op, Op::PushLayer { depth: 0, .. })));
        assert!(ops.iter().any(|op| matches!(op, Op::PushLayer { depth: 1, .. })));
        assert!(ops.iter().any(|op| matches!(op, Op::PopLayer { depth: 1, .. })));
        assert!(ops.iter().any(|op| matches!(op, Op::PopLayer { depth: 0, .. })));
        // Blur nested inside an opacity layer uses CPU blur patch rather than top-level BlurBackdrop.
        assert!(!ops.iter().any(|op| matches!(op, Op::BlurBackdrop { .. })));
        assert!(list.quads.iter().any(|q| q.rows[5][0] == PATCH));
    }
}
