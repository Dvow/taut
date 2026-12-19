//! Flat subtree memoization cache for `Ui::memo`.
//!
//! Captures a contiguous slice of [`Tree`] specs, text bytes, gradient stops, icons, focusable
//! entries, and cold per-box style tables with capture-relative indices so untouched panels splice
//! back into a new frame without running the app's describe closure.
use crate::color::Color;
use crate::geom::{Corners, Insets, Point, Rect};
use crate::id::{ById, Id, fold, hash};
use crate::layout::{BoxTransform, Content, NONE, Shadow, Spec, Tree};
use crate::ui::{Gutter, Icon};
use std::ops::Range;

/// Cursors saved before running a memoized closure on a cache miss, finalized on close.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MemoGuard {
    pub(crate) slot_id: Id,
    pub(crate) key: u64,
    pub(crate) env_hash: u64,
    pub(crate) spec_start: usize,
    pub(crate) text_start: usize,
    pub(crate) blend_start: usize,
    pub(crate) saved_layout_key: u64,
    pub(crate) saved_offsets_key: u64,
    pub(crate) focus_at_start: Id,
}

/// Metadata returned by [`MemoCache::splice_full`] so `Ui` keeps hashes and hooks in sync.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SpliceMeta {
    pub(crate) layout_sig: u64,
    pub(crate) offsets_sig: u64,
    pub(crate) has_hidden: bool,
}

/// One captured subtree stored with indices relative to its capture start.
#[derive(Default)]
struct MemoEntry {
    key: u64,
    env_hash: u64,
    splittable: bool,
    captured_focused: bool,
    used: bool,
    has_hidden: bool,
    last_rect: Rect,
    last_base: u32,
    layout_sig: u64,
    offsets_sig: u64,
    roots: Vec<u32>,
    specs: Vec<Spec>,
    strings: String,
    blends: Vec<(f32, Color)>,
    icons: Vec<Icon>,
    focusable: Vec<(Id, u32)>,
    ids: Vec<Id>,
    scrollers: Vec<u32>,
    wrapping: Vec<u32>,
    shifted: Vec<(u32, f32)>,
    line_gaps: Vec<(u32, f32)>,
    radii: Vec<(u32, Corners)>,
    border_sides: Vec<(u32, Color, Insets)>,
    shadows: Vec<(u32, Shadow)>,
    transforms: Vec<(u32, BoxTransform)>,
}

impl MemoEntry {
    fn unsplittable(key: u64, env_hash: u64, last_rect: Rect) -> Self {
        MemoEntry { key, env_hash, used: true, last_rect, ..MemoEntry::default() }
    }
    #[inline]
    fn contains_id(&self, id: Id) -> bool {
        if self.ids.len() <= 8 { self.ids.contains(&id) } else { self.ids.binary_search(&id).is_ok() }
    }
}

/// Per-window cache of memoized subtrees keyed by their stable slot [`Id`].
#[derive(Default)]
pub(crate) struct MemoCache {
    entries: ById<MemoEntry>,
    touched: Vec<Id>,
}

impl std::fmt::Debug for MemoCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoCache").field("entries", &self.entries.len()).finish()
    }
}

impl MemoCache {
    /// Returns whether `slot_id` can skip its describe closure and splice its cached subtree.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn can_reuse(&self, slot_id: Id, key: u64, env_hash: u64, pointer: Option<Point>, prev_pointer: Option<Point>, focus: Id, has_key_event: bool) -> bool {
        let Some(entry) = self.entries.get(&slot_id) else { return false };
        if !entry.splittable || entry.key != key || entry.env_hash != env_hash || entry.captured_focused {
            return false;
        }
        if pointer.is_some_and(|p| entry.last_rect.contains(p)) || prev_pointer.is_some_and(|p| entry.last_rect.contains(p)) {
            return false;
        }
        if focus != 0 && entry.contains_id(focus) {
            return false;
        }
        !(has_key_event && focus == 0)
    }

    /// Returns whether `id` (e.g. `active` or `hot`) belongs to the cached subtree for `slot_id`.
    #[inline]
    pub(crate) fn contains_id(&self, slot_id: Id, id: Id) -> bool {
        id != 0 && self.entries.get(&slot_id).is_some_and(|entry| entry.contains_id(id))
    }

    /// Returns whether every scroll box inside `slot_id` still matches `scrolls` and `gutters`.
    pub(crate) fn scrollers_match(&self, slot_id: Id, scrolls: &ById<[f32; 2]>, gutters: &ById<Gutter>) -> bool {
        let Some(entry) = self.entries.get(&slot_id) else { return false };
        for &rel in &entry.scrollers {
            let spec = &entry.specs[rel as usize];
            let offset = if scrolls.is_empty() { [0.0; 2] } else { scrolls.get(&spec.id).copied().unwrap_or_default() };
            let reserved = !gutters.is_empty() && gutters.get(&spec.id).is_some_and(|g| g.reserved);
            if offset != spec.offset || reserved != spec.frame.reserve_gutter {
                return false;
            }
        }
        true
    }

    /// Drops any cached entry for `slot_id` (used when a miss had uncacheable side effects).
    pub(crate) fn invalidate(&mut self, slot_id: Id) {
        self.entries.remove(&slot_id);
    }

    /// Drops every cached entry (e.g. when the text system or language changes).
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.touched.clear();
    }

    /// Marks `slot_id` as having been captured with live hover/active state so it rebuilds once
    /// after interaction leaves.
    pub(crate) fn mark_captured_live(&mut self, slot_id: Id) {
        if let Some(entry) = self.entries.get_mut(&slot_id) {
            entry.captured_focused = true;
        }
    }

    /// Returns whether `point` lies inside the last laid-out bounding rectangle of `slot_id`.
    #[inline]
    pub(crate) fn rect_contains(&self, slot_id: Id, point: Point) -> bool {
        self.entries.get(&slot_id).is_some_and(|entry| entry.last_rect.contains(point))
    }

    /// Starts a cache miss capture, returning a [`MemoGuard`] holding the current cursors.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin_miss(
        &self,
        slot_id: Id,
        key: u64,
        env_hash: u64,
        spec_start: usize,
        text_start: usize,
        blend_start: usize,
        saved_layout_key: u64,
        saved_offsets_key: u64,
        focus_at_start: Id,
    ) -> MemoGuard {
        MemoGuard { slot_id, key, env_hash, spec_start, text_start, blend_start, saved_layout_key, saved_offsets_key, focus_at_start }
    }

    /// Splices `slot_id` with full `Ui` state: zero-copy `same_text`, icons, scrollers, and hashes.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn splice_full(
        &mut self,
        slot_id: Id,
        tree: &mut Tree,
        parent: u32,
        text_said: &mut usize,
        same_text: &mut bool,
        blends: &mut Vec<(f32, Color)>,
        icons: &mut Vec<Icon>,
        reachable: &mut Vec<(u32, Id, u32)>,
        scrollers: &mut Vec<u32>,
        layer: u32,
    ) -> Option<SpliceMeta> {
        let entry = self.entries.get_mut(&slot_id)?;
        if !entry.splittable {
            return None;
        }
        let meta = splice_entry(entry, tree, parent, text_said, same_text, blends, icons, reachable, scrollers, layer);
        self.touched.push(slot_id);
        Some(meta)
    }

    /// Finalizes a [`MemoGuard`] capture with `icons` and focus tracking; returns `(layout_sig, offsets_sig)`.
    pub(crate) fn capture_full(&mut self, guard: &MemoGuard, tree: &Tree, text_end: usize, blends: &[(f32, Color)], icons: &[Icon], last_rect: Rect) -> Option<(u64, u64)> {
        let (sr, tr, br) = (guard.spec_start..tree.specs.len(), guard.text_start..text_end, guard.blend_start..blends.len());
        let entry = build_entry(guard.key, guard.env_hash, tree, sr, tr, br, blends, icons, guard.focus_at_start, last_rect);
        let sigs = entry.splittable.then_some((entry.layout_sig, entry.offsets_sig));
        self.entries.insert(guard.slot_id, entry);
        self.touched.push(guard.slot_id);
        sigs
    }

    /// Recomputes `last_rect` from `tree` for every slot captured or spliced in the current pass.
    pub(crate) fn update_rects(&mut self, tree: &Tree) {
        let limit = tree.places.len().min(tree.specs.len());
        for slot_id in self.touched.drain(..) {
            let Some(entry) = self.entries.get_mut(&slot_id).filter(|e| e.splittable) else { continue };
            entry.last_rect = entry.roots.iter().map(|&rel| entry.last_base + rel).filter(|&at| (at as usize) < limit).fold(Rect::EMPTY, |b, at| b.union(tree.rect_of(at)));
        }
    }

    /// Drops entries not touched during the last frame so closed panels never leak memory.
    pub(crate) fn retain_used(&mut self) {
        self.touched.clear();
        self.entries.retain(|_, entry| std::mem::take(&mut entry.used));
    }
}

/// Validates and packs `spec_range` into a relative-indexed [`MemoEntry`].
#[allow(clippy::too_many_arguments)]
fn build_entry(
    key: u64,
    env_hash: u64,
    tree: &Tree,
    spec_range: Range<usize>,
    text_range: Range<usize>,
    blend_range: Range<usize>,
    blends: &[(f32, Color)],
    icons: &[Icon],
    focus: Id,
    last_rect: Rect,
) -> MemoEntry {
    let valid_ranges =
        spec_range.start <= spec_range.end && spec_range.end <= tree.specs.len() && text_range.start <= text_range.end && blend_range.start <= blend_range.end && blend_range.end <= blends.len();
    let Some(strings) = valid_ranges.then(|| tree.strings.get(text_range.clone())).flatten() else {
        return MemoEntry::unsplittable(key, env_hash, last_rect);
    };
    let (start, end) = (spec_range.start as u32, spec_range.end as u32);
    let outer_parent = tree.specs.get(spec_range.start).map_or(NONE, |s| s.frame.parent);
    if !spec_range.is_empty() && (outer_parent == NONE || outer_parent >= start) {
        return MemoEntry::unsplittable(key, env_hash, last_rect);
    }
    let mut entry =
        MemoEntry { key, env_hash, splittable: true, used: true, last_rect, last_base: start, strings: strings.to_owned(), blends: blends[blend_range.clone()].to_vec(), ..MemoEntry::default() };
    entry.specs.reserve(spec_range.len());
    for (rel, orig) in tree.specs[spec_range].iter().enumerate() {
        if !capture_spec(&mut entry, *orig, rel as u32, start, end, outer_parent, &text_range, &blend_range, icons) {
            return MemoEntry::unsplittable(key, env_hash, last_rect);
        }
    }
    entry.ids.sort_unstable();
    entry.ids.dedup();
    entry.captured_focused = focus != 0 && entry.contains_id(focus);
    entry.wrapping = slice_range(&tree.wrapping, start, end, |&at| at, |at, s| at - s);
    entry.shifted = tree.shifted.iter().filter(|&&(at, _)| at >= start && at < end).map(|&(at, by)| (at - start, by)).collect();
    entry.line_gaps = slice_range(&tree.line_gaps, start, end, |&(at, _)| at, |(at, v), s| (at - s, v));
    entry.radii = slice_range(&tree.radii, start, end, |&(at, _)| at, |(at, v), s| (at - s, v));
    entry.border_sides = slice_range(&tree.border_sides, start, end, |&(at, ..)| at, |(at, c, b), s| (at - s, c, b));
    entry.shadows = slice_range(&tree.shadows, start, end, |&(at, _)| at, |(at, v), s| (at - s, v));
    entry.transforms = slice_range(&tree.transforms, start, end, |&(at, _)| at, |(at, v), s| (at - s, v));
    entry.offsets_sig = compute_offsets_sig(&entry.specs);
    entry.layout_sig = compute_layout_sig(&entry);
    entry
}

/// Relocates one captured `Spec` into `entry`; returns `false` if the box is uncacheable.
#[allow(clippy::too_many_arguments)]
fn capture_spec(entry: &mut MemoEntry, mut spec: Spec, rel: u32, start: u32, end: u32, outer_parent: u32, text_range: &Range<usize>, blend_range: &Range<usize>, icons: &[Icon]) -> bool {
    if spec.select.is_some() || spec.end <= start + rel || spec.end > end {
        return false;
    }
    if spec.frame.parent == outer_parent {
        spec.frame.parent = NONE;
        entry.roots.push(rel);
    } else if spec.frame.parent >= start && spec.frame.parent < start + rel {
        spec.frame.parent -= start;
    } else {
        return false;
    }
    spec.end -= start;
    if !relocate_capture_content(&mut spec.content, text_range, blend_range, icons, &mut entry.icons) {
        return false;
    }
    entry.has_hidden |= spec.fade == 255;
    if spec.id != 0 {
        entry.ids.push(spec.id);
    }
    if spec.frame.focus {
        entry.focusable.push((spec.id, rel));
    }
    if spec.frame.scroll[0] | spec.frame.scroll[1] {
        entry.scrollers.push(rel);
    }
    entry.specs.push(spec);
    true
}

/// Converts a box's `Content` indices to capture-relative offsets; returns `false` if uncacheable.
fn relocate_capture_content(content: &mut Content, text_range: &Range<usize>, blend_range: &Range<usize>, icons: &[Icon], cached_icons: &mut Vec<Icon>) -> bool {
    match content {
        Content::None | Content::Stripes { .. } | Content::Picture { .. } | Content::Drawing { .. } => true,
        Content::Shape { .. } | Content::Scene { .. } | Content::Animation { .. } => false,
        Content::Text { start, end, .. } => {
            let ok = (*start as usize) >= text_range.start && (*end as usize) <= text_range.end && *start <= *end;
            if ok {
                (*start, *end) = (*start - text_range.start as u32, *end - text_range.start as u32);
            }
            ok
        }
        Content::Gradient { stops, .. } => {
            let ok = (stops[0] as usize) >= blend_range.start && (stops[1] as usize) <= blend_range.end && stops[0] <= stops[1];
            if ok {
                *stops = [stops[0] - blend_range.start as u32, stops[1] - blend_range.start as u32];
            }
            ok
        }
        Content::Icon { icon, .. } => {
            let Some(found) = icons.get(*icon as usize).copied() else { return false };
            *icon = push_cached_icon(cached_icons, found);
            true
        }
    }
}

/// Appends `icon` to `cached_icons`, reusing the previous entry when identical.
fn push_cached_icon(cached_icons: &mut Vec<Icon>, icon: Icon) -> u32 {
    if let Some(last) = cached_icons.last()
        && last.path.as_ptr() == icon.path.as_ptr()
        && last.path.len() == icon.path.len()
        && last.view.to_bits() == icon.view.to_bits()
        && last.stroke.to_bits() == icon.stroke.to_bits()
    {
        return cached_icons.len() as u32 - 1;
    }
    cached_icons.push(icon);
    cached_icons.len() as u32 - 1
}

/// Splices a validated `entry` into `tree` and auxiliary `Ui` tables, relocating all indices.
#[allow(clippy::too_many_arguments)]
fn splice_entry(
    entry: &mut MemoEntry,
    tree: &mut Tree,
    parent: u32,
    text_said: &mut usize,
    same_text: &mut bool,
    blends: &mut Vec<(f32, Color)>,
    icons: &mut Vec<Icon>,
    reachable: &mut Vec<(u32, Id, u32)>,
    scrollers: &mut Vec<u32>,
    layer: u32,
) -> SpliceMeta {
    let new_base = tree.specs.len() as u32;
    let text_base = splice_strings(tree, &entry.strings, text_said, same_text);
    let blend_base = blends.len() as u32;
    if !entry.blends.is_empty() {
        blends.extend_from_slice(&entry.blends);
    }
    let icon_base = icons.len() as u32;
    if !entry.icons.is_empty() {
        icons.extend_from_slice(&entry.icons);
    }
    tree.specs.reserve(entry.specs.len());
    for &(mut spec) in &entry.specs {
        spec.frame.parent = if spec.frame.parent == NONE { parent } else { new_base + spec.frame.parent };
        spec.end += new_base;
        relocate_content(&mut spec.content, text_base, blend_base, icon_base);
        tree.specs.push(spec);
    }
    if !entry.focusable.is_empty() {
        reachable.extend(entry.focusable.iter().map(|&(id, rel)| (layer, id, new_base + rel)));
    }
    if !entry.scrollers.is_empty() {
        scrollers.extend(entry.scrollers.iter().map(|&rel| new_base + rel));
    }
    splice_side_tables(entry, tree, new_base);
    (entry.used, entry.last_base) = (true, new_base);
    SpliceMeta { layout_sig: entry.layout_sig, offsets_sig: entry.offsets_sig, has_hidden: entry.has_hidden }
}

/// Appends cached `Tree` side-tables relocated by `base`.
fn splice_side_tables(entry: &MemoEntry, tree: &mut Tree, base: u32) {
    if !entry.wrapping.is_empty() {
        tree.wrapping.extend(entry.wrapping.iter().map(|&rel| base + rel));
    }
    if !entry.shifted.is_empty() {
        tree.shifted.extend(entry.shifted.iter().map(|&(rel, by)| (base + rel, by)));
    }
    if !entry.line_gaps.is_empty() {
        tree.line_gaps.extend(entry.line_gaps.iter().map(|&(rel, gap)| (base + rel, gap)));
    }
    if !entry.radii.is_empty() {
        tree.radii.extend(entry.radii.iter().map(|&(rel, c)| (base + rel, c)));
    }
    if !entry.border_sides.is_empty() {
        tree.border_sides.extend(entry.border_sides.iter().map(|&(rel, c, s)| (base + rel, c, s)));
    }
    if !entry.shadows.is_empty() {
        tree.shadows.extend(entry.shadows.iter().map(|&(rel, sh)| (base + rel, sh)));
    }
    if !entry.transforms.is_empty() {
        tree.transforms.extend(entry.transforms.iter().map(|&(rel, tf)| (base + rel, tf)));
    }
}

/// Writes `cached` text into `tree.strings`, preserving `Ui`'s zero-copy `same_text` fast path.
fn splice_strings(tree: &mut Tree, cached: &str, text_said: &mut usize, same_text: &mut bool) -> u32 {
    let (start, end) = (*text_said, *text_said + cached.len());
    let bytes = tree.strings.as_bytes();
    if !(*same_text && end <= bytes.len() && &bytes[start..end] == cached.as_bytes()) {
        *same_text = false;
        tree.strings.truncate(start);
        tree.strings.push_str(cached);
    }
    *text_said = end;
    start as u32
}

/// Relocates `Content` offsets by their splice bases.
#[inline(always)]
fn relocate_content(content: &mut Content, text_base: u32, blend_base: u32, icon_base: u32) {
    match content {
        Content::Text { start, end, .. } => (*start, *end) = (*start + text_base, *end + text_base),
        Content::Gradient { stops, .. } => *stops = [stops[0] + blend_base, stops[1] + blend_base],
        Content::Icon { icon, .. } => *icon += icon_base,
        _ => {}
    }
}

/// Extracts entries from a sorted `Tree` side-table in `start..end`, shifting indices by `start`.
fn slice_range<T: Copy>(table: &[T], start: u32, end: u32, at: fn(&T) -> u32, shift: fn(T, u32) -> T) -> Vec<T> {
    if table.is_empty() {
        return Vec::new();
    }
    let (from, to) = (table.partition_point(|x| at(x) < start), table.partition_point(|x| at(x) < end));
    table[from..to].iter().map(|&x| shift(x, start)).collect()
}

/// Computes a stable hash of everything layout reads in `entry`.
fn compute_layout_sig(entry: &MemoEntry) -> u64 {
    let mut h = hash(entry.specs.len() as u64);
    for spec in &entry.specs {
        h = fold(h, spec.sum());
        h = fold(h, (spec.frame.parent as u64) << 32 | spec.end as u64);
        if let Content::Text { start, end, .. } = spec.content {
            h = fold(h, (end - start) as u64);
        }
    }
    for &(rel, gap) in &entry.line_gaps {
        h = fold(h, (rel as u64) << 32 | gap.to_bits() as u64);
    }
    for &(rel, tf) in &entry.transforms {
        h = fold(h, hash((rel, tf.scale.map(f32::to_bits), tf.rotate.to_bits())));
    }
    for &(rel, by) in &entry.shifted {
        h = fold(h, (rel as u64) << 32 | by.to_bits() as u64);
    }
    h
}

/// Computes a stable hash of scroll/shift offsets inside `specs`.
fn compute_offsets_sig(specs: &[Spec]) -> u64 {
    let mut h = 0u64;
    for spec in specs {
        let scrolls = spec.frame.scroll[0] | spec.frame.scroll[1];
        if scrolls | (spec.offset[0] != 0.0) | (spec.offset[1] != 0.0) {
            h = fold(h, (spec.offset[0].to_bits() as u64) << 32 | spec.offset[1].to_bits() as u64);
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::{pt, rect};
    use crate::layout::{Align, EXTRA_BORDERS, EXTRA_RADII, EXTRA_SHADOW, EXTRA_TRANSFORM, Frame, Place};
    use crate::text::Font;

    fn page_spec(end: u32) -> Spec {
        Spec { id: 1, end, frame: Frame { parent: NONE, ..Frame::default() }, ..Spec::default() }
    }

    struct SampleTree {
        tree: Tree,
        blends: Vec<(f32, Color)>,
        specs: Range<usize>,
        text: Range<usize>,
        blend: Range<usize>,
    }

    fn build_sample_tree() -> SampleTree {
        let mut tree = Tree::default();
        let mut blends = vec![(0.0, Color::BLACK), (1.0, Color::WHITE)];
        tree.strings.push_str("prefix");
        // Box 0: page, Box 1: unrelated sibling before memo.
        tree.specs.push(page_spec(6));
        tree.specs.push(Spec {
            id: 10,
            end: 2,
            frame: Frame { parent: 0, ..Frame::default() },
            content: Content::Text { start: 0, end: 6, font: Font::new(14.0), color: Color::WHITE, wrap: false, side: Align::Start },
            ..Spec::default()
        });

        let spec_start = tree.specs.len(); // 2
        let text_start = tree.strings.len(); // 6
        let blend_start = blends.len(); // 2

        // Box 2: memo container (parent = 0, end = 6), has radii + transform + line_gap.
        tree.line_gaps.push((2, 12.0));
        tree.radii.push((2, Corners::from([2.0, 4.0, 6.0, 8.0])));
        tree.transforms.push((2, BoxTransform { scale: [1.25, 1.25], rotate: 15.0 }));
        tree.specs.push(Spec { id: 100, end: 6, extra: EXTRA_RADII | EXTRA_TRANSFORM, frame: Frame { parent: 0, ..Frame::default() }, ..Spec::default() });

        // Box 3: wrapped text child (parent = 2, end = 4), has border_sides.
        let t0 = tree.strings.len() as u32;
        tree.strings.push_str("Hello memo");
        let t1 = tree.strings.len() as u32;
        tree.wrapping.push(3);
        tree.border_sides.push((3, Color::WHITE, Insets::xy(1.0, 2.0)));
        tree.specs.push(Spec {
            id: 101,
            end: 4,
            extra: EXTRA_BORDERS,
            frame: Frame { parent: 2, ..Frame::default() },
            content: Content::Text { start: t0, end: t1, font: Font::new(14.0), color: Color::WHITE, wrap: true, side: Align::Start },
            ..Spec::default()
        });

        // Box 4: focusable button with gradient + shadow (parent = 2, end = 5).
        let b0 = blends.len() as u32;
        blends.push((0.0, Color::rgb(0x102030)));
        blends.push((1.0, Color::rgb(0x405060)));
        let b1 = blends.len() as u32;
        tree.shadows.push((4, Shadow::drop(6.0, Color::BLACK)));
        tree.specs.push(Spec {
            id: 102,
            end: 5,
            extra: EXTRA_SHADOW,
            frame: Frame { parent: 2, senses: true, focus: true, ..Frame::default() },
            content: Content::Gradient { stops: [b0, b1], turn: Some(90.0) },
            ..Spec::default()
        });

        // Box 5: another text child (parent = 2, end = 6).
        let t2 = tree.strings.len() as u32;
        tree.strings.push_str("World!");
        let t3 = tree.strings.len() as u32;
        tree.specs.push(Spec {
            id: 103,
            end: 6,
            frame: Frame { parent: 2, ..Frame::default() },
            content: Content::Text { start: t2, end: t3, font: Font::new(14.0), color: Color::WHITE, wrap: false, side: Align::End },
            ..Spec::default()
        });

        let specs = spec_start..tree.specs.len();
        let text = text_start..tree.strings.len();
        let blend = blend_start..blends.len();
        SampleTree { tree, blends, specs, text, blend }
    }

    fn capture_sample(cache: &mut MemoCache, slot: Id, key: u64, env_hash: u64, sample: &SampleTree, bounds: Rect) {
        let guard = cache.begin_miss(slot, key, env_hash, sample.specs.start, sample.text.start, sample.blend.start, 0, 0, 0);
        let _ = cache.capture_full(&guard, &sample.tree, sample.text.end, &sample.blends, &[], bounds);
    }

    #[test]
    fn relocation_math_handles_all_indices_and_side_tables() {
        let sample = build_sample_tree();
        let mut cache = MemoCache::default();
        let slot = 999;
        let bounds = rect(10.0, 20.0, 200.0, 400.0);
        capture_sample(&mut cache, slot, 42, 777, &sample, bounds);

        // Splice into a destination tree at a DIFFERENT base index, text offset, and blend offset.
        let mut dst = Tree::default();
        dst.strings.push_str("different-prefix-length-here:");
        let mut dst_blends = vec![(0.0, Color::rgb(0x010203)); 5];
        let (mut dst_icons, mut reachable, mut scrollers) = (Vec::new(), Vec::new(), Vec::new());
        // Push 4 boxes before the splice so new_base = 4 and new parent = 3.
        dst.specs.push(page_spec(8));
        dst.specs.push(Spec { id: 2, end: 2, frame: Frame { parent: 0, ..Frame::default() }, ..Spec::default() });
        dst.specs.push(Spec { id: 3, end: 3, frame: Frame { parent: 0, ..Frame::default() }, ..Spec::default() });
        dst.specs.push(Spec { id: 4, end: 8, frame: Frame { parent: 0, ..Frame::default() }, ..Spec::default() });

        let text_base = dst.strings.len() as u32;
        let blend_base = dst_blends.len() as u32;
        let (mut text_said, mut same_text) = (dst.strings.len(), false);
        assert!(cache.splice_full(slot, &mut dst, 3, &mut text_said, &mut same_text, &mut dst_blends, &mut dst_icons, &mut reachable, &mut scrollers, 2).is_some());

        assert_eq!(dst.specs.len(), 8);
        assert_eq!(dst.specs[4].frame.parent, 3);
        assert_eq!(dst.specs[4].end, 8);
        assert_eq!(dst.specs[5].frame.parent, 4);
        assert_eq!(dst.specs[5].end, 6);
        assert_eq!(dst.specs[6].frame.parent, 4);
        assert_eq!(dst.specs[6].end, 7);
        assert_eq!(dst.specs[7].frame.parent, 4);
        assert_eq!(dst.specs[7].end, 8);

        let Content::Text { start: s5, end: e5, wrap: w5, .. } = dst.specs[5].content else { panic!("expected text") };
        assert!(w5);
        assert_eq!(s5, text_base);
        assert_eq!(&dst.strings[s5 as usize..e5 as usize], "Hello memo");

        let Content::Text { start: s7, end: e7, .. } = dst.specs[7].content else { panic!("expected text") };
        assert_eq!(&dst.strings[s7 as usize..e7 as usize], "World!");

        let Content::Gradient { stops: [g0, g1], turn } = dst.specs[6].content else { panic!("expected gradient") };
        assert_eq!((g0, g1, turn), (blend_base, blend_base + 2, Some(90.0)));
        assert_eq!(dst_blends[g0 as usize..g1 as usize], [(0.0, Color::rgb(0x102030)), (1.0, Color::rgb(0x405060))]);

        assert_eq!(reachable, vec![(2, 102, 6)]);
        assert_eq!(dst.wrapping, vec![5]);
        assert_eq!(dst.line_gaps, vec![(4, 12.0)]);
        assert_eq!(dst.corners_of(4), Corners::from([2.0, 4.0, 6.0, 8.0]));
        assert_eq!(dst.transform_of(4), Some(BoxTransform { scale: [1.25, 1.25], rotate: 15.0 }));
        assert_eq!(dst.border_sides_of(5), Some((Color::WHITE, Insets::xy(1.0, 2.0))));
        assert_eq!(dst.shadow_of(6), Some(Shadow::drop(6.0, Color::BLACK)));
    }

    #[test]
    fn pointer_inside_and_prev_pointer_bypass_reuse() {
        let mut sample = build_sample_tree();
        let mut cache = MemoCache::default();
        let slot = 7;
        capture_sample(&mut cache, slot, 1, 100, &sample, rect(50.0, 50.0, 100.0, 80.0));

        assert!(cache.can_reuse(slot, 1, 100, Some(pt(10.0, 10.0)), Some(pt(20.0, 20.0)), 0, false));
        assert!(!cache.can_reuse(slot, 1, 100, Some(pt(75.0, 90.0)), Some(pt(10.0, 10.0)), 0, false));
        assert!(!cache.can_reuse(slot, 1, 100, Some(pt(10.0, 10.0)), Some(pt(75.0, 90.0)), 0, false));
        sample.tree.places = vec![Place::default(); sample.tree.specs.len()];
        sample.tree.places[2].pos = [300.0, 300.0];
        sample.tree.places[2].dim = [40.0, 40.0];
        cache.update_rects(&sample.tree);
        assert!(cache.can_reuse(slot, 1, 100, Some(pt(75.0, 90.0)), None, 0, false));
        assert!(!cache.can_reuse(slot, 1, 100, Some(pt(310.0, 310.0)), None, 0, false));
    }

    #[test]
    fn focus_inside_and_key_events_behave_safely() {
        let sample = build_sample_tree();
        let mut cache = MemoCache::default();
        let slot = 8;
        capture_sample(&mut cache, slot, 1, 100, &sample, rect(0.0, 0.0, 100.0, 100.0));

        assert!(!cache.can_reuse(slot, 1, 100, None, None, 102, false));
        assert!(cache.can_reuse(slot, 1, 100, None, None, 5555, true));
        assert!(!cache.can_reuse(slot, 1, 100, None, None, 0, true));
    }

    #[test]
    fn env_hash_and_key_mismatch_bypass_reuse() {
        let sample = build_sample_tree();
        let mut cache = MemoCache::default();
        let slot = 9;
        capture_sample(&mut cache, slot, 11, 22, &sample, rect(0.0, 0.0, 10.0, 10.0));

        assert!(cache.can_reuse(slot, 11, 22, None, None, 0, false));
        assert!(!cache.can_reuse(slot, 12, 22, None, None, 0, false));
        assert!(!cache.can_reuse(slot, 11, 23, None, None, 0, false));
    }

    #[test]
    fn retain_used_evicts_untouched_panels() {
        let sample = build_sample_tree();
        let mut cache = MemoCache::default();
        capture_sample(&mut cache, 1, 10, 20, &sample, rect(0.0, 0.0, 10.0, 10.0));
        capture_sample(&mut cache, 2, 10, 20, &sample, rect(0.0, 0.0, 10.0, 10.0));

        cache.retain_used();
        assert!(cache.can_reuse(1, 10, 20, None, None, 0, false));
        assert!(cache.can_reuse(2, 10, 20, None, None, 0, false));

        let mut dst = Tree::default();
        dst.specs.push(page_spec(1));
        let (mut dst_blends, mut dst_icons, mut reachable, mut scrollers) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (mut text_said, mut same_text) = (0, false);
        assert!(cache.splice_full(1, &mut dst, 0, &mut text_said, &mut same_text, &mut dst_blends, &mut dst_icons, &mut reachable, &mut scrollers, 0).is_some());

        cache.retain_used();
        assert!(cache.can_reuse(1, 10, 20, None, None, 0, false));
        assert!(!cache.can_reuse(2, 10, 20, None, None, 0, false));
    }

    #[test]
    fn uncacheable_content_falls_back_safely() {
        let mut tree = Tree::default();
        tree.specs.push(page_spec(2));
        tree.specs.push(Spec { id: 50, end: 2, frame: Frame { parent: 0, ..Frame::default() }, content: Content::Shape { shape: 0 }, ..Spec::default() });
        let mut cache = MemoCache::default();
        let guard = cache.begin_miss(1, 1, 1, 1, 0, 0, 0, 0, 0);
        assert!(cache.capture_full(&guard, &tree, 0, &[], &[], rect(0.0, 0.0, 50.0, 50.0)).is_none());
        assert!(!cache.can_reuse(1, 1, 1, None, None, 0, false));

        tree.specs[1].content = Content::Icon { icon: 0, color: Color::WHITE };
        let guard2 = cache.begin_miss(2, 1, 1, 1, 0, 0, 0, 0, 0);
        assert!(cache.capture_full(&guard2, &tree, 0, &[], &[], rect(0.0, 0.0, 50.0, 50.0)).is_none());
        assert!(!cache.can_reuse(2, 1, 1, None, None, 0, false));

        let icon = Icon::line("M0 0 L16 16");
        let src_icons = vec![icon];
        let guard = cache.begin_miss(3, 1, 1, 1, 0, 0, 0, 0, 0);
        assert!(cache.capture_full(&guard, &tree, 0, &[], &src_icons, rect(0.0, 0.0, 50.0, 50.0)).is_some());
        assert!(cache.can_reuse(3, 1, 1, None, None, 0, false));

        let mut dst = Tree::default();
        dst.specs.push(page_spec(1));
        let (mut dst_blends, mut dst_icons, mut reachable, mut scrollers) = (Vec::new(), vec![Icon::solid("M1 1")], Vec::new(), Vec::new());
        let (mut text_said, mut same_text) = (0, true);
        let meta = cache.splice_full(3, &mut dst, 0, &mut text_said, &mut same_text, &mut dst_blends, &mut dst_icons, &mut reachable, &mut scrollers, 0);
        assert!(meta.is_some());
        assert_eq!(dst_icons.len(), 2);
        assert!(dst.specs[1].content == Content::Icon { icon: 1, color: Color::WHITE });
    }

    #[test]
    fn same_text_zero_copy_and_update_rects() {
        let mut sample = build_sample_tree();
        sample.tree.places = vec![Place::default(); sample.tree.specs.len()];
        sample.tree.places[2].pos = [15.0, 25.0];
        sample.tree.places[2].dim = [120.0, 300.0];

        let mut cache = MemoCache::default();
        let guard = cache.begin_miss(4, 7, 8, sample.specs.start, sample.text.start, sample.blend.start, 0, 0, 0);
        assert!(cache.capture_full(&guard, &sample.tree, sample.text.end, &sample.blends, &[], Rect::EMPTY).is_some());
        cache.update_rects(&sample.tree);
        assert!(!cache.can_reuse(4, 7, 8, Some(pt(50.0, 50.0)), None, 0, false));
        assert!(cache.can_reuse(4, 7, 8, Some(pt(5.0, 5.0)), None, 0, false));

        let mut dst = Tree::default();
        dst.strings = sample.tree.strings.clone();
        dst.specs.push(page_spec(1));
        let (mut text_said, mut same_text) = (sample.text.start, true);
        let (mut dst_blends, mut dst_icons, mut reachable, mut scrollers) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        assert!(cache.splice_full(4, &mut dst, 0, &mut text_said, &mut same_text, &mut dst_blends, &mut dst_icons, &mut reachable, &mut scrollers, 0).is_some());
        assert!(same_text);
        assert_eq!(text_said, sample.text.end);
    }

    #[test]
    fn focus_leaving_subtree_triggers_one_live_rebuild() {
        let sample = build_sample_tree();
        let mut cache = MemoCache::default();
        let guard = cache.begin_miss(5, 1, 1, sample.specs.start, sample.text.start, sample.blend.start, 0, 0, 102);
        assert!(cache.capture_full(&guard, &sample.tree, sample.text.end, &sample.blends, &[], rect(0.0, 0.0, 50.0, 50.0)).is_some());
        assert!(!cache.can_reuse(5, 1, 1, None, None, 9999, false));
        let guard2 = cache.begin_miss(5, 1, 1, sample.specs.start, sample.text.start, sample.blend.start, 0, 0, 9999);
        assert!(cache.capture_full(&guard2, &sample.tree, sample.text.end, &sample.blends, &[], rect(0.0, 0.0, 50.0, 50.0)).is_some());
        assert!(cache.can_reuse(5, 1, 1, None, None, 9999, false));
    }
}
