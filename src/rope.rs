//! Flat chunked rope for large text buffers with fast line and UTF-16 offset lookup.
//!
//! Text is stored as UTF-8 chunks of 512..=2048 bytes grouped into 64-chunk superblocks that
//! cache byte, newline, and UTF-16 code-unit totals. Single-chunk edits update only the touched
//! chunk and its superblock; offset queries skip 64 chunks per step with zero recursion.

use std::borrow::Cow;
use std::ops::Range;

/// Minimum chunk size in bytes when multiple chunks exist.
const MIN_CHUNK: usize = 512;
/// Target chunk size in bytes when splitting oversized text.
const TARGET_CHUNK: usize = 1024;
/// Maximum chunk size in bytes.
const MAX_CHUNK: usize = 2048;
/// Number of chunks summarized by one superblock entry.
const BLOCK_SIZE: usize = 64;

/// Cumulative byte, newline, and UTF-16 code-unit counts.
#[derive(Clone, Copy, Debug, Default)]
struct Summary {
    bytes: usize,
    lines: usize,
    utf16: usize,
}

impl Summary {
    /// Measures a UTF-8 slice (fast ASCII path, branchless UTF-8 counting otherwise).
    fn of_str(s: &str) -> Self {
        let lines = s.as_bytes().iter().filter(|&&b| b == b'\n').count();
        Self { bytes: s.len(), lines, utf16: utf16_len(s) }
    }
    /// Adds `other` into `self`.
    fn add(&mut self, other: Self) {
        self.bytes += other.bytes;
        self.lines += other.lines;
        self.utf16 += other.utf16;
    }
    /// Subtracts `other` from `self`.
    fn sub(&mut self, other: Self) {
        self.bytes -= other.bytes;
        self.lines -= other.lines;
        self.utf16 -= other.utf16;
    }
}

/// One contiguous UTF-8 chunk with cached byte, newline, and UTF-16 counts.
#[derive(Clone, Debug)]
struct Chunk {
    text: String,
    bytes: u32,
    lines: u32,
    utf16: u32,
}

impl Chunk {
    /// Wraps a non-empty string and caches its metrics.
    fn new(text: String) -> Self {
        let s = Summary::of_str(&text);
        Self { text, bytes: s.bytes as u32, lines: s.lines as u32, utf16: s.utf16 as u32 }
    }
    /// Returns this chunk's cached metrics as a [`Summary`].
    fn summary(&self) -> Summary {
        Summary { bytes: self.bytes as usize, lines: self.lines as usize, utf16: self.utf16 as usize }
    }
}

/// Flat chunked rope with O(1) in-chunk edits and sub-microsecond line and UTF-16 lookups.
#[derive(Clone, Debug)]
pub(crate) struct Rope {
    chunks: Vec<Chunk>,
    blocks: Vec<Summary>,
    total: Summary,
}

impl Default for Rope {
    fn default() -> Self {
        Self::new()
    }
}

impl From<&str> for Rope {
    fn from(text: &str) -> Self {
        if text.is_empty() {
            return Self::new();
        }
        let mut chunks = Vec::with_capacity(text.len() / TARGET_CHUNK + 1);
        push_split_chunks(&mut chunks, text);
        let mut rope = Self { chunks, blocks: Vec::new(), total: Summary::default() };
        rope.rebuild_blocks_from(0);
        rope
    }
}

impl From<String> for Rope {
    fn from(text: String) -> Self {
        if text.is_empty() {
            return Self::new();
        }
        if text.len() <= MAX_CHUNK {
            let chunk = Chunk::new(text);
            let total = chunk.summary();
            return Self { chunks: vec![chunk], blocks: vec![total], total };
        }
        Self::from(text.as_str())
    }
}

impl Rope {
    /// Creates an empty rope with no heap allocation.
    pub(crate) fn new() -> Self {
        Self { chunks: Vec::new(), blocks: Vec::new(), total: Summary::default() }
    }
    /// Total UTF-8 length in bytes.
    pub(crate) fn len_bytes(&self) -> usize {
        self.total.bytes
    }
    /// Returns `true` when the rope contains zero bytes.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.total.bytes == 0
    }
    /// Total number of lines (always at least 1: number of `\n` plus 1).
    pub(crate) fn len_lines(&self) -> usize {
        self.total.lines + 1
    }
    /// Total length in UTF-16 code units.
    #[cfg(test)]
    pub(crate) fn len_utf16(&self) -> usize {
        self.total.utf16
    }

    /// Removes all text from the rope.
    pub(crate) fn clear(&mut self) {
        self.chunks.clear();
        self.blocks.clear();
        self.total = Summary::default();
    }

    /// Materializes the full text as a single `String`.
    pub(crate) fn text(&self) -> String {
        let mut out = String::with_capacity(self.total.bytes);
        for chunk in &self.chunks {
            out.push_str(&chunk.text);
        }
        out
    }

    /// Inserts `text` at UTF-8 byte offset `byte` (clamped and snapped to a char boundary).
    pub(crate) fn insert(&mut self, byte: usize, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.chunks.is_empty() {
            push_split_chunks(&mut self.chunks, text);
            self.rebuild_blocks_from(0);
            return;
        }
        let (ci, local) = self.locate_edit_pos(byte.min(self.total.bytes));
        if self.chunks[ci].text.len() + text.len() <= MAX_CHUNK {
            let delta = Summary::of_str(text);
            let chunk = &mut self.chunks[ci];
            chunk.text.insert_str(local, text);
            chunk.bytes += delta.bytes as u32;
            chunk.lines += delta.lines as u32;
            chunk.utf16 += delta.utf16 as u32;
            self.blocks[ci / BLOCK_SIZE].add(delta);
            self.total.add(delta);
            return;
        }
        let old = std::mem::take(&mut self.chunks[ci].text);
        let fresh = build_insert_chunks(&old[..local], text, &old[local..]);
        self.chunks.splice(ci..=ci, fresh);
        self.rebuild_blocks_from(ci);
    }

    /// Removes the UTF-8 byte `range` (clamped and snapped to char boundaries).
    pub(crate) fn remove(&mut self, range: Range<usize>) {
        let (start, end) = (range.start.min(self.total.bytes), range.end.min(self.total.bytes));
        if start >= end {
            return;
        }
        if start == 0 && end == self.total.bytes {
            self.clear();
            return;
        }
        let (start_ci, start_local) = self.locate_edit_pos(start);
        let (end_ci, end_local) = self.locate_edit_pos(end);
        if start_ci == end_ci {
            self.remove_in_chunk(start_ci, start_local, end_local);
            return;
        }
        let drop_start = if start_local == 0 { start_ci } else { start_ci + 1 };
        let drop_end = if end_local == self.chunks[end_ci].text.len() { end_ci + 1 } else { end_ci };
        if start_local > 0 {
            let mut left = std::mem::take(&mut self.chunks[start_ci].text);
            left.truncate(start_local);
            self.chunks[start_ci] = Chunk::new(left);
        }
        if end_local < self.chunks[end_ci].text.len() {
            let mut right = std::mem::take(&mut self.chunks[end_ci].text);
            right.drain(..end_local);
            self.chunks[end_ci] = Chunk::new(right);
        }
        self.chunks.drain(drop_start..drop_end);
        if self.chunks.is_empty() {
            self.clear();
            return;
        }
        if start_ci + 1 < self.chunks.len() {
            self.rebalance_at(start_ci + 1);
        }
        if start_ci < self.chunks.len() {
            self.rebalance_at(start_ci);
        }
        self.rebuild_blocks_from(start_ci.saturating_sub(1));
    }

    /// Replaces `range` with `text`.
    pub(crate) fn replace(&mut self, range: Range<usize>, text: &str) {
        let at = range.start.min(self.total.bytes);
        if range.start < range.end {
            self.remove(range);
        }
        if !text.is_empty() {
            self.insert(at.min(self.total.bytes), text);
        }
    }

    /// Returns the start UTF-8 byte offset of 0-based `line`, clamped to `len_bytes()`.
    pub(crate) fn line_to_byte(&self, line: usize) -> usize {
        if line == 0 {
            return 0;
        }
        if line > self.total.lines {
            return self.total.bytes;
        }
        let (ci, pre) = self.walk(|p, s| p.lines + s.lines < line);
        pre.bytes + nth_newline_end(&self.chunks[ci].text, line - pre.lines)
    }

    /// Returns the 0-based line index containing UTF-8 byte offset `byte`.
    pub(crate) fn byte_to_line(&self, byte: usize) -> usize {
        if byte == 0 {
            return 0;
        }
        if byte >= self.total.bytes {
            return self.total.lines;
        }
        let (ci, pre) = self.walk(|p, s| p.bytes + s.bytes <= byte);
        pre.lines + self.chunks[ci].text.as_bytes()[..byte - pre.bytes].iter().filter(|&&b| b == b'\n').count()
    }

    /// Returns 0-based `line` without its trailing `\n`, borrowing when it sits inside one chunk.
    pub(crate) fn line(&self, line: usize) -> Cow<'_, str> {
        if line >= self.len_lines() || self.chunks.is_empty() {
            return Cow::Borrowed("");
        }
        let (mut idx, mut local) = if line == 0 {
            (0, 0)
        } else {
            let (ci, pre) = self.walk(|p, s| p.lines + s.lines < line);
            (ci, nth_newline_end(&self.chunks[ci].text, line - pre.lines))
        };
        if local == self.chunks[idx].text.len() {
            idx += 1;
            local = 0;
            if idx == self.chunks.len() {
                return Cow::Borrowed("");
            }
        }
        let first = &self.chunks[idx].text[local..];
        if let Some(rel) = first.as_bytes().iter().position(|&b| b == b'\n') {
            return Cow::Borrowed(&first[..rel]);
        }
        if idx + 1 == self.chunks.len() {
            return Cow::Borrowed(first);
        }
        let mut out = String::from(first);
        for chunk in &self.chunks[idx + 1..] {
            if let Some(rel) = chunk.text.as_bytes().iter().position(|&b| b == b'\n') {
                out.push_str(&chunk.text[..rel]);
                break;
            }
            out.push_str(&chunk.text);
        }
        Cow::Owned(out)
    }

    /// Returns the text in UTF-8 byte `range`, borrowing when it lies inside one chunk.
    pub(crate) fn slice(&self, range: Range<usize>) -> Cow<'_, str> {
        let (start, end) = (range.start.min(self.total.bytes), range.end.min(self.total.bytes));
        if start >= end {
            return Cow::Borrowed("");
        }
        let (ci, pre) = self.walk(|p, s| p.bytes + s.bytes <= start);
        let local_start = floor_char_boundary(&self.chunks[ci].text, start - pre.bytes);
        let raw_len = end - (pre.bytes + local_start);
        if local_start + raw_len <= self.chunks[ci].text.len() {
            let local_end = floor_char_boundary(&self.chunks[ci].text, local_start + raw_len);
            return Cow::Borrowed(&self.chunks[ci].text[local_start..local_end]);
        }
        let mut out = String::with_capacity(raw_len);
        out.push_str(&self.chunks[ci].text[local_start..]);
        let mut rem = raw_len - (self.chunks[ci].text.len() - local_start);
        for chunk in &self.chunks[ci + 1..] {
            if rem <= chunk.text.len() {
                out.push_str(&chunk.text[..floor_char_boundary(&chunk.text, rem)]);
                break;
            }
            out.push_str(&chunk.text);
            rem -= chunk.text.len();
        }
        Cow::Owned(out)
    }

    /// Converts a UTF-8 byte offset into a UTF-16 code-unit offset.
    pub(crate) fn byte_to_utf16(&self, byte: usize) -> usize {
        if byte == 0 {
            return 0;
        }
        if byte >= self.total.bytes {
            return self.total.utf16;
        }
        if self.total.bytes == self.total.utf16 {
            return byte;
        }
        let (ci, pre) = self.walk(|p, s| p.bytes + s.bytes <= byte);
        let chunk = &self.chunks[ci];
        let local = floor_char_boundary(&chunk.text, byte - pre.bytes);
        pre.utf16 + if chunk.bytes == chunk.utf16 { local } else { utf16_len(&chunk.text[..local]) }
    }

    /// Converts a UTF-16 code-unit offset into a UTF-8 byte offset.
    pub(crate) fn utf16_to_byte(&self, utf16: usize) -> usize {
        if utf16 == 0 {
            return 0;
        }
        if utf16 >= self.total.utf16 {
            return self.total.bytes;
        }
        if self.total.bytes == self.total.utf16 {
            return utf16;
        }
        let (ci, pre) = self.walk(|p, s| p.utf16 + s.utf16 <= utf16);
        let chunk = &self.chunks[ci];
        let rem = utf16 - pre.utf16;
        pre.bytes + if chunk.bytes == chunk.utf16 { rem } else { utf16_to_byte_in_str(&chunk.text, rem) }
    }

    /// Converts a 0-based `(line, utf16_col)` pair into a UTF-8 byte offset, clamped to the line.
    pub(crate) fn line_col_to_byte(&self, line: usize, utf16_col: usize) -> usize {
        if line >= self.len_lines() {
            return self.total.bytes;
        }
        let line_start = self.line_to_byte(line);
        if utf16_col == 0 {
            return line_start;
        }
        let line_end = if line + 1 < self.len_lines() { self.line_to_byte(line + 1) - 1 } else { self.total.bytes };
        if self.total.bytes == self.total.utf16 {
            return line_start.saturating_add(utf16_col).min(line_end);
        }
        let target = self.byte_to_utf16(line_start).saturating_add(utf16_col).min(self.byte_to_utf16(line_end));
        self.utf16_to_byte(target)
    }

    /// Converts a UTF-8 byte offset into a 0-based `(line, utf16_col)` pair.
    pub(crate) fn byte_to_line_col(&self, byte: usize) -> (usize, usize) {
        let clamped = byte.min(self.total.bytes);
        let line = self.byte_to_line(clamped);
        (line, self.byte_to_utf16(clamped) - self.byte_to_utf16(self.line_to_byte(line)))
    }

    /// Returns `true` if `byte` lies on a UTF-8 character boundary within the rope.
    pub(crate) fn is_char_boundary(&self, byte: usize) -> bool {
        if byte == 0 || byte == self.total.bytes {
            return true;
        }
        if byte > self.total.bytes {
            return false;
        }
        let (ci, pre) = self.walk(|p, s| p.bytes + s.bytes <= byte);
        self.chunks[ci].text.is_char_boundary(byte - pre.bytes)
    }

    /// Returns `(start, end)` UTF-8 byte offsets for 0-based `line`, excluding trailing `\n` or `\r\n`.
    pub(crate) fn line_ends_no_cr(&self, line: usize) -> (usize, usize) {
        if line >= self.len_lines() || self.chunks.is_empty() {
            return (self.total.bytes, self.total.bytes);
        }
        let (mut idx, mut local, start) = self.locate_line_start(line);
        if idx < self.chunks.len() && local == self.chunks[idx].text.len() {
            (idx, local) = (idx + 1, 0);
        }
        let mut pos = start;
        while idx < self.chunks.len() {
            let bytes = self.chunks[idx].text.as_bytes();
            if let Some(rel) = bytes[local..].iter().position(|&b| b == b'\n') {
                let end = pos + rel;
                let cr = end > start && self.byte_before_newline(idx, local + rel) == Some(b'\r');
                return (start, end - usize::from(cr));
            }
            pos += bytes.len() - local;
            (idx, local) = (idx + 1, 0);
        }
        let cr = self.total.bytes > start && self.chunks.last().and_then(|c| c.text.as_bytes().last()) == Some(&b'\r');
        (start, self.total.bytes - usize::from(cr))
    }

    /// Streams lines starting at 0-based `start_line` (without trailing `\n`) until EOF or `f` returns `false`.
    pub(crate) fn for_each_line_from(&self, start_line: usize, mut f: impl FnMut(usize, &str) -> bool) {
        if start_line >= self.len_lines() {
            return;
        }
        if self.chunks.is_empty() {
            f(0, "");
            return;
        }
        let (mut ci, mut local, _) = self.locate_line_start(start_line);
        let (mut line, mut scratch) = (start_line, String::new());
        while ci < self.chunks.len() {
            if !emit_chunk_lines(&self.chunks[ci].text, local, &mut line, &mut scratch, &mut f) {
                return;
            }
            (ci, local) = (ci + 1, 0);
        }
        if line < self.len_lines() {
            f(line, &scratch);
        }
    }

    /// Finds the first match of `needle` inside UTF-8 byte `range` without flattening the rope.
    pub(crate) fn find_in(&self, range: Range<usize>, needle: &str, case_sensitive: bool) -> Option<Range<usize>> {
        let (start, end) = (range.start.min(self.total.bytes), range.end.min(self.total.bytes));
        if start >= end || needle.is_empty() || self.chunks.is_empty() {
            return None;
        }
        let (mut ci, pre) = self.walk(|p, s| p.bytes + s.bytes <= start);
        let mut local = floor_char_boundary(&self.chunks[ci].text, start - pre.bytes);
        let mut base = pre.bytes;
        if end <= base + self.chunks[ci].text.len() {
            let local_end = floor_char_boundary(&self.chunks[ci].text, end - base);
            return find_in_str(&self.chunks[ci].text[local..local_end], needle, case_sensitive).map(|(s, l)| base + local + s..base + local + s + l);
        }
        let max_match = if case_sensitive || needle.is_ascii() { needle.len() } else { needle.len().saturating_mul(4).max(16) };
        let mut bridge = String::new();
        while ci < self.chunks.len() && base < end {
            let text = &self.chunks[ci].text;
            let slice_end = floor_char_boundary(text, (end - base).min(text.len()));
            if let Some((s, l)) = find_in_str(&text[local..slice_end], needle, case_sensitive) {
                return Some(base + local + s..base + local + s + l);
            }
            if let Some(found) = self.find_bridge(&mut bridge, ci, base, local, end, max_match, needle, case_sensitive) {
                return Some(found);
            }
            (base, ci, local) = (base + text.len(), ci + 1, 0);
        }
        None
    }

    /// Searches across the boundary leaving chunk `ci`, using `bridge` as scratch storage.
    #[allow(clippy::too_many_arguments)]
    fn find_bridge(&self, bridge: &mut String, ci: usize, base: usize, local: usize, end: usize, max_match: usize, needle: &str, case_sensitive: bool) -> Option<Range<usize>> {
        let text = &self.chunks[ci].text;
        if base + text.len() >= end || ci + 1 >= self.chunks.len() {
            return None;
        }
        let tail_start = floor_char_boundary(text, text.len().saturating_sub(max_match.saturating_sub(1))).max(local);
        bridge.clear();
        bridge.push_str(&text[tail_start..]);
        self.fill_bridge(bridge, ci + 1, base + text.len(), end, max_match);
        find_in_str(bridge, needle, case_sensitive).map(|(s, l)| base + tail_start + s..base + tail_start + s + l)
    }

    /// Locates `(chunk_idx, local_byte, doc_byte)` at the start of 0-based `line` on a non-empty rope.
    fn locate_line_start(&self, line: usize) -> (usize, usize, usize) {
        if line == 0 {
            return (0, 0, 0);
        }
        let (ci, pre) = self.walk(|p, s| p.lines + s.lines < line);
        let local = nth_newline_end(&self.chunks[ci].text, line - pre.lines);
        (ci, local, pre.bytes + local)
    }

    /// Byte immediately preceding `(chunk_idx, local_pos)` when `pos > 0`.
    fn byte_before_newline(&self, ci: usize, local_pos: usize) -> Option<u8> {
        if local_pos > 0 { Some(self.chunks[ci].text.as_bytes()[local_pos - 1]) } else { self.chunks.get(ci.wrapping_sub(1)).and_then(|c| c.text.as_bytes().last().copied()) }
    }

    /// Appends up to `budget` bytes from chunks starting at `ci` (clamped by `end`) into `bridge`.
    fn fill_bridge(&self, bridge: &mut String, mut ci: usize, mut pos: usize, end: usize, mut budget: usize) {
        while ci < self.chunks.len() && pos < end && budget > 0 {
            let text = &self.chunks[ci].text;
            let lim = floor_char_boundary(text, (end - pos).min(text.len()));
            let cut = if budget >= lim { lim } else { ceil_char_boundary(text, budget).min(lim) };
            if cut == 0 {
                break;
            }
            bridge.push_str(&text[..cut]);
            (pos, budget, ci) = (pos + cut, budget.saturating_sub(cut), ci + 1);
        }
    }

    /// Walks superblocks then chunks while `step(prefix, summary)` holds, returning `(chunk_idx, prefix)`.
    fn walk(&self, mut step: impl FnMut(Summary, Summary) -> bool) -> (usize, Summary) {
        let (mut prefix, mut block) = (Summary::default(), 0);
        while block < self.blocks.len() && step(prefix, self.blocks[block]) {
            prefix.add(self.blocks[block]);
            block += 1;
        }
        let mut idx = block * BLOCK_SIZE;
        while idx < self.chunks.len() && step(prefix, self.chunks[idx].summary()) {
            prefix.add(self.chunks[idx].summary());
            idx += 1;
        }
        (idx, prefix)
    }

    /// Locates `(chunk_idx, snapped_local_byte)` for any `byte <= self.total.bytes` on a non-empty rope.
    fn locate_edit_pos(&self, byte: usize) -> (usize, usize) {
        if byte == self.total.bytes {
            let last = self.chunks.len() - 1;
            return (last, self.chunks[last].text.len());
        }
        let (ci, pre) = self.walk(|p, s| p.bytes + s.bytes <= byte);
        (ci, floor_char_boundary(&self.chunks[ci].text, byte - pre.bytes))
    }

    /// Removes `start..end` inside a single chunk `ci`, rebalancing only if it shrinks below `MIN_CHUNK`.
    fn remove_in_chunk(&mut self, ci: usize, start: usize, end: usize) {
        if start >= end {
            return;
        }
        let delta = Summary::of_str(&self.chunks[ci].text[start..end]);
        let chunk = &mut self.chunks[ci];
        chunk.text.drain(start..end);
        chunk.bytes -= delta.bytes as u32;
        chunk.lines -= delta.lines as u32;
        chunk.utf16 -= delta.utf16 as u32;
        let rem_len = chunk.text.len();
        if rem_len == 0 && self.chunks.len() == 1 {
            self.clear();
            return;
        }
        if rem_len >= MIN_CHUNK || self.chunks.len() == 1 {
            self.blocks[ci / BLOCK_SIZE].sub(delta);
            self.total.sub(delta);
            return;
        }
        self.rebalance_at(ci);
        self.rebuild_blocks_from(ci.saturating_sub(1));
    }

    /// Merges or splits chunk `idx` with a neighbor when it drops below `MIN_CHUNK`.
    fn rebalance_at(&mut self, mut idx: usize) {
        if idx < self.chunks.len() && self.chunks[idx].text.is_empty() {
            self.chunks.remove(idx);
            return;
        }
        while self.chunks.len() > 1 && idx < self.chunks.len() && self.chunks[idx].text.len() < MIN_CHUNK {
            let left = if idx + 1 < self.chunks.len() { idx } else { idx - 1 };
            let comb = self.chunks[left].text.len() + self.chunks[left + 1].text.len();
            if comb <= MAX_CHUNK {
                let rhs = self.chunks.remove(left + 1);
                let lhs = &mut self.chunks[left];
                lhs.text.push_str(&rhs.text);
                lhs.bytes += rhs.bytes;
                lhs.lines += rhs.lines;
                lhs.utf16 += rhs.utf16;
                idx = left;
                continue;
            }
            let mut both = String::with_capacity(comb);
            both.push_str(&self.chunks[left].text);
            both.push_str(&self.chunks[left + 1].text);
            let right_text = both.split_off(floor_char_boundary(&both, comb / 2));
            self.chunks[left] = Chunk::new(both);
            self.chunks[left + 1] = Chunk::new(right_text);
            break;
        }
    }

    /// Rebuilds superblock summaries starting at `start_chunk`'s block and refreshes `self.total`.
    fn rebuild_blocks_from(&mut self, start_chunk: usize) {
        let start_block = start_chunk / BLOCK_SIZE;
        self.blocks.truncate(start_block);
        let slice = self.chunks.get(start_block * BLOCK_SIZE..).unwrap_or(&[]);
        for group in slice.chunks(BLOCK_SIZE) {
            let mut sum = Summary::default();
            for chunk in group {
                sum.add(chunk.summary());
            }
            self.blocks.push(sum);
        }
        let mut total = Summary::default();
        for &block in &self.blocks {
            total.add(block);
        }
        self.total = total;
    }
}

/// Largest UTF-8 char boundary `<= index` in `s` (MSRV 1.88 compatible).
fn floor_char_boundary(s: &str, index: usize) -> usize {
    let mut i = index.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Smallest UTF-8 char boundary `>= index` in `s` (MSRV 1.88 compatible).
fn ceil_char_boundary(s: &str, index: usize) -> usize {
    let mut i = index.min(s.len());
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// Emits complete `\n`-terminated lines from `&text[local..]`, buffering any trailing fragment in `scratch`.
fn emit_chunk_lines(text: &str, mut local: usize, line: &mut usize, scratch: &mut String, f: &mut impl FnMut(usize, &str) -> bool) -> bool {
    while local < text.len() {
        let rest = &text[local..];
        let Some(rel) = rest.as_bytes().iter().position(|&b| b == b'\n') else {
            scratch.push_str(rest);
            return true;
        };
        let cont = emit_one_line(*line, &rest[..rel], scratch, f);
        *line += 1;
        local += rel + 1;
        if !cont {
            return false;
        }
    }
    true
}

/// Invokes `f` for one line, joining any cross-chunk prefix held in `scratch`.
fn emit_one_line(line: usize, piece: &str, scratch: &mut String, f: &mut impl FnMut(usize, &str) -> bool) -> bool {
    if scratch.is_empty() {
        return f(line, piece);
    }
    scratch.push_str(piece);
    let cont = f(line, scratch);
    scratch.clear();
    cont
}

/// First match of `needle` in `hay`: its start byte and byte length.
fn find_in_str(hay: &str, needle: &str, case_sensitive: bool) -> Option<(usize, usize)> {
    if case_sensitive {
        return hay.find(needle).map(|start| (start, needle.len()));
    }
    if needle.is_ascii() {
        let (bytes, wanted) = (hay.as_bytes(), needle.as_bytes());
        let first = wanted[0].to_ascii_lowercase();
        let found = (0..(bytes.len() + 1).saturating_sub(wanted.len())).find(|at| bytes[*at].to_ascii_lowercase() == first && bytes[*at..*at + wanted.len()].eq_ignore_ascii_case(wanted));
        return found.map(|at| (at, wanted.len()));
    }
    hay.char_indices().find_map(|(at, _)| alike(&hay[at..], needle).map(|long| (at, long)))
}

/// Bytes of `hay` matching `needle` at its start, case-insensitively.
fn alike(hay: &str, needle: &str) -> Option<usize> {
    let mut letters = hay.char_indices();
    for wanted in needle.chars() {
        let (_, letter) = letters.next()?;
        if !letter.to_lowercase().eq(wanted.to_lowercase()) {
            return None;
        }
    }
    Some(letters.next().map_or(hay.len(), |(at, _)| at))
}

/// Counts UTF-16 code units in valid UTF-8 `s`.
fn utf16_len(s: &str) -> usize {
    if s.is_ascii() {
        return s.len();
    }
    s.as_bytes().iter().map(|&b| usize::from((b & 0xC0) != 0x80) + usize::from(b >= 0xF0)).sum()
}

/// Converts a UTF-16 code-unit offset inside `s` to a UTF-8 byte offset (snapping mid-surrogates down).
fn utf16_to_byte_in_str(s: &str, target: usize) -> usize {
    if s.is_ascii() {
        return target.min(s.len());
    }
    let mut units = 0;
    for (idx, ch) in s.char_indices() {
        let w = ch.len_utf16();
        if units + w > target {
            return idx;
        }
        units += w;
    }
    s.len()
}

/// Returns the byte offset immediately after the 1-based `n`-th `\n` in `s`.
fn nth_newline_end(s: &str, mut n: usize) -> usize {
    for (pos, &b) in s.as_bytes().iter().enumerate() {
        if b == b'\n' {
            n -= 1;
            if n == 0 {
                return pos + 1;
            }
        }
    }
    s.len()
}

/// Splits non-empty `rem` into balanced chunks of at most `MAX_CHUNK` bytes.
fn push_split_chunks(out: &mut Vec<Chunk>, mut rem: &str) {
    while rem.len() > MAX_CHUNK {
        let cut = floor_char_boundary(rem, TARGET_CHUNK);
        out.push(Chunk::new(rem[..cut].to_owned()));
        rem = &rem[cut..];
    }
    if !rem.is_empty() {
        out.push(Chunk::new(rem.to_owned()));
    }
}

/// Splits `prefix + middle + suffix` into balanced chunks without a full copy on huge inserts.
fn build_insert_chunks(prefix: &str, middle: &str, suffix: &str) -> Vec<Chunk> {
    let mut out = Vec::new();
    let take = if prefix.len() < TARGET_CHUNK { floor_char_boundary(middle, TARGET_CHUNK - prefix.len()) } else { 0 };
    let mut head = String::with_capacity(prefix.len() + take);
    head.push_str(prefix);
    head.push_str(&middle[..take]);
    let mut rem = &middle[take..];
    if head.len() < MIN_CHUNK || rem.len() + suffix.len() < MIN_CHUNK {
        head.push_str(rem);
        head.push_str(suffix);
        push_split_chunks(&mut out, &head);
        return out;
    }
    push_split_chunks(&mut out, &head);
    while rem.len() > MAX_CHUNK {
        let cut = floor_char_boundary(rem, TARGET_CHUNK);
        out.push(Chunk::new(rem[..cut].to_owned()));
        rem = &rem[cut..];
    }
    let mut tail = String::with_capacity(rem.len() + suffix.len());
    tail.push_str(rem);
    tail.push_str(suffix);
    push_split_chunks(&mut out, &tail);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// Reference helper: 0-based line start byte in a plain `&str`.
    fn ref_line_to_byte(s: &str, line: usize) -> usize {
        if line == 0 {
            return 0;
        }
        let mut seen = 0;
        for (i, &b) in s.as_bytes().iter().enumerate() {
            if b == b'\n' {
                seen += 1;
                if seen == line {
                    return i + 1;
                }
            }
        }
        s.len()
    }

    /// Reference helper: 0-based line index of `byte` in `s`.
    fn ref_byte_to_line(s: &str, byte: usize) -> usize {
        s.as_bytes()[..byte.min(s.len())].iter().filter(|&&c| c == b'\n').count()
    }

    /// Reference helper: line content without trailing `\n`.
    fn ref_line(s: &str, line: usize) -> &str {
        let total_lines = s.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1;
        if line >= total_lines {
            return "";
        }
        let start = ref_line_to_byte(s, line);
        let end = if line + 1 < total_lines { ref_line_to_byte(s, line + 1) - 1 } else { s.len() };
        &s[start..end]
    }

    /// Reference helper: byte offset -> UTF-16 offset.
    fn ref_byte_to_utf16(s: &str, byte: usize) -> usize {
        let b = floor_char_boundary(s, byte.min(s.len()));
        s[..b].encode_utf16().count()
    }

    /// Reference helper: UTF-16 offset -> byte offset (snapping mid-surrogates down).
    fn ref_utf16_to_byte(s: &str, target: usize) -> usize {
        let mut u = 0;
        for (i, ch) in s.char_indices() {
            let w = ch.len_utf16();
            if u + w > target {
                return i;
            }
            u += w;
        }
        s.len()
    }

    /// Verifies internal chunk and superblock invariants on `rope`.
    fn assert_invariants(rope: &Rope) {
        if rope.is_empty() {
            assert!(rope.chunks.is_empty());
            assert!(rope.blocks.is_empty());
            assert_eq!((rope.total.bytes, rope.total.lines, rope.total.utf16), (0, 0, 0));
            return;
        }
        let multi = rope.chunks.len() > 1;
        let mut tot = Summary::default();
        for c in &rope.chunks {
            assert!(!c.text.is_empty(), "empty chunk");
            assert!(c.text.len() <= MAX_CHUNK, "oversized chunk: {}", c.text.len());
            if multi {
                assert!(c.text.len() >= MIN_CHUNK, "undersized chunk: {}", c.text.len());
            }
            let actual = Summary::of_str(&c.text);
            assert_eq!((c.bytes as usize, c.lines as usize, c.utf16 as usize), (actual.bytes, actual.lines, actual.utf16));
            tot.add(actual);
        }
        assert_eq!((rope.total.bytes, rope.total.lines, rope.total.utf16), (tot.bytes, tot.lines, tot.utf16));
        assert_eq!(rope.blocks.len(), rope.chunks.len().div_ceil(BLOCK_SIZE));
    }

    #[test]
    fn empty_and_basic_lines() {
        let r = Rope::default();
        assert!(r.is_empty());
        assert_eq!((r.len_bytes(), r.len_lines(), r.len_utf16()), (0, 1, 0));
        assert_eq!((r.line(0).as_ref(), r.line(1).as_ref(), r.slice(0..10).as_ref(), r.text().as_str()), ("", "", "", ""));
        assert_eq!((r.line_to_byte(0), r.line_to_byte(5), r.byte_to_line(0), r.byte_to_line(99)), (0, 0, 0, 0));
        assert_eq!((r.byte_to_line_col(0), r.line_col_to_byte(0, 0)), ((0, 0), 0));
        assert_invariants(&r);

        let single = Rope::from("hello");
        assert_eq!((single.len_lines(), single.line(0).as_ref()), (1, "hello"));
        assert!(matches!(single.line(0), Cow::Borrowed(_)));

        let trailing = Rope::from("a\nb\n");
        assert_eq!(trailing.len_lines(), 3);
        assert_eq!((trailing.line(0).as_ref(), trailing.line(1).as_ref(), trailing.line(2).as_ref()), ("a", "b", ""));
        assert_eq!((trailing.line_to_byte(0), trailing.line_to_byte(1), trailing.line_to_byte(2), trailing.line_to_byte(3)), (0, 2, 4, 4));
        assert_eq!((trailing.byte_to_line(0), trailing.byte_to_line(1), trailing.byte_to_line(2), trailing.byte_to_line(3), trailing.byte_to_line(4)), (0, 0, 1, 1, 2));
    }

    #[test]
    fn multibyte_utf8_and_utf16_surrogates() {
        let sample = "aé中🦀\n🚀!";
        let r = Rope::from(sample.to_owned());
        assert_eq!((r.len_bytes(), r.len_utf16(), r.len_lines()), (sample.len(), sample.encode_utf16().count(), 2));
        assert_eq!((r.line(0).as_ref(), r.line(1).as_ref()), ("aé中🦀", "🚀!"));

        for byte in 0..=sample.len() {
            assert_eq!(r.byte_to_utf16(byte), ref_byte_to_utf16(sample, byte), "byte={byte}");
            assert_eq!(r.byte_to_line(byte), ref_byte_to_line(sample, byte), "byte={byte}");
        }
        for u16_off in 0..=r.len_utf16() + 2 {
            assert_eq!(r.utf16_to_byte(u16_off), ref_utf16_to_byte(sample, u16_off), "u16={u16_off}");
        }
        for (byte, _) in sample.char_indices() {
            let (line, col) = r.byte_to_line_col(byte);
            assert_eq!(r.line_col_to_byte(line, col), byte);
        }
        assert_eq!(r.line_col_to_byte(0, 999), "aé中🦀".len());
        assert_eq!(r.line_col_to_byte(0, 4), "aé中".len());
        assert_eq!(r.line_col_to_byte(0, 5), "aé中🦀".len());
        assert_eq!(r.line_col_to_byte(1, 0), "aé中🦀\n".len());
        assert_eq!(r.line_col_to_byte(1, 1), "aé中🦀\n".len());
        assert_eq!(r.line_col_to_byte(1, 2), "aé中🦀\n🚀".len());
        assert_eq!(r.line_col_to_byte(1, 3), sample.len());
    }

    #[test]
    fn borrowing_and_cross_chunk_lines() {
        let mut text = String::new();
        for i in 0..300 {
            text.push_str(&format!("line_{i:04}_hello_world\n"));
        }
        let rope = Rope::from(text.as_str());
        assert!(rope.chunks.len() > 3);
        let mut borrowed = 0usize;
        for line in 0..rope.len_lines() {
            let got = rope.line(line);
            assert_eq!(got.as_ref(), ref_line(&text, line));
            if matches!(got, Cow::Borrowed(_)) {
                borrowed += 1;
            }
        }
        assert!(borrowed > 290, "expected >95% borrowed lines, got {borrowed}");

        let big_line = "🦀".repeat(1200);
        let big = Rope::from(big_line.as_str());
        assert!(big.chunks.len() > 2);
        assert_eq!(big.line(0), big_line.as_str());
        assert_eq!(big.slice(4..big_line.len() - 4), &big_line[4..big_line.len() - 4]);
    }

    #[test]
    fn fuzz_2000_ops_equivalence() {
        let mut seed: u64 = 0x5EED_CAFE_BABE_1234;
        let mut next = || -> usize {
            seed ^= seed >> 12;
            seed ^= seed << 25;
            seed ^= seed >> 27;
            (seed.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16) as usize
        };
        let long_ascii = "x".repeat(700);
        let long_emoji = "🦀\n".repeat(400);
        let long_lines = "abcde\n".repeat(600);
        let snippets = ["a", "\n", "hello world\n", "é", "日本語\n", "🦀🚀✨", "line1\nline2\nline3\n", &long_ascii, &long_emoji, &long_lines];

        let mut rope = Rope::new();
        let mut model = String::new();

        for step in 0..2000 {
            let op = next() % 10;
            if op < 5 || model.is_empty() {
                let raw = if model.is_empty() { 0 } else { next() % (model.len() + 1) };
                let pos = floor_char_boundary(&model, raw);
                let s = snippets[next() % snippets.len()];
                rope.insert(pos, s);
                model.insert_str(pos, s);
            } else if op < 8 {
                let a = floor_char_boundary(&model, next() % (model.len() + 1));
                let b = floor_char_boundary(&model, next() % (model.len() + 1));
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                rope.remove(lo..hi);
                model.drain(lo..hi);
            } else if op == 8 {
                let a = floor_char_boundary(&model, next() % (model.len() + 1));
                let b = floor_char_boundary(&model, next() % (model.len() + 1));
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                let s = snippets[next() % snippets.len()];
                rope.replace(lo..hi, s);
                model.replace_range(lo..hi, s);
            } else if step % 200 == 199 {
                rope.clear();
                model.clear();
            }

            assert_invariants(&rope);
            assert_eq!(rope.len_bytes(), model.len(), "step={step}");
            assert_eq!(rope.is_empty(), model.is_empty(), "step={step}");
            assert_eq!(rope.len_utf16(), model.encode_utf16().count(), "step={step}");
            let expected_lines = model.as_bytes().iter().filter(|&&b| b == b'\n').count() + 1;
            assert_eq!(rope.len_lines(), expected_lines, "step={step}");

            for _ in 0..4 {
                let b = if model.is_empty() { 0 } else { next() % (model.len() + 1) };
                assert_eq!(rope.byte_to_line(b), ref_byte_to_line(&model, b), "step={step} b={b}");
                assert_eq!(rope.byte_to_utf16(b), ref_byte_to_utf16(&model, b), "step={step} b={b}");
                let (ln, col) = rope.byte_to_line_col(b);
                let snapped = floor_char_boundary(&model, b);
                assert_eq!(ln, ref_byte_to_line(&model, snapped), "step={step} b={b}");
                assert_eq!(rope.line_col_to_byte(ln, col), snapped, "step={step} b={b}");

                let u = if rope.len_utf16() == 0 { 0 } else { next() % (rope.len_utf16() + 1) };
                assert_eq!(rope.utf16_to_byte(u), ref_utf16_to_byte(&model, u), "step={step} u={u}");

                let line = next() % (expected_lines + 1);
                assert_eq!(rope.line_to_byte(line), ref_line_to_byte(&model, line), "step={step} line={line}");
                assert_eq!(rope.line(line).as_ref(), ref_line(&model, line), "step={step} line={line}");

                let s1 = floor_char_boundary(&model, if model.is_empty() { 0 } else { next() % (model.len() + 1) });
                let s2 = floor_char_boundary(&model, if model.is_empty() { 0 } else { next() % (model.len() + 1) });
                let (lo, hi) = if s1 <= s2 { (s1, s2) } else { (s2, s1) };
                assert_eq!(rope.slice(lo..hi).as_ref(), &model[lo..hi], "step={step} slice={lo}..{hi}");
            }
            if step % 100 == 0 {
                assert_eq!(rope.text(), model, "step={step}");
            }
        }
        assert_eq!(rope.text(), model);
    }

    #[test]
    fn large_10mb_edit_and_lookup_speed() {
        let line = "fn example_function(arg: usize) -> usize { arg.wrapping_add(1) }\n";
        let repeats = 10 * 1024 * 1024 / line.len();
        let mut big = String::with_capacity(repeats * line.len());
        for _ in 0..repeats {
            big.push_str(line);
        }
        let mut rope = Rope::from(big.as_str());
        assert!(rope.len_bytes() >= 10 * 1024 * 1024 - line.len());
        assert_invariants(&rope);

        let mid = rope.len_bytes() / 2;
        let t0 = Instant::now();
        for i in 0..500 {
            let pos = mid + i;
            rope.insert(pos, "x");
            let l = rope.byte_to_line(pos);
            let b = rope.line_to_byte(l);
            let u = rope.byte_to_utf16(b);
            assert_eq!(rope.utf16_to_byte(u), b);
        }
        for _ in 0..500 {
            rope.remove(mid..mid + 1);
        }
        let elapsed = t0.elapsed();
        assert_eq!(rope.len_bytes(), big.len());
        assert!(elapsed.as_secs_f64() < 2.0, "10MB edits/lookups too slow: {elapsed:?}");
    }
}
