//! Editable rich text (WYSIWYG) document and editor widget.
//!
//! Supports bold, italic, underline, strikethrough, inline code, headings (`H1`–`H3`), quotes,
//! bullet lists, keyboard shortcuts (`Ctrl+B/I/U/E`, `Ctrl+1/2/3`, `Ctrl+Z/Y`, `Ctrl+C/X/V`),
//! mouse click placement, and an optional formatting bar ([`Ui::rich_toolbar`]). Unused, none of
//! this is compiled in.
use crate::color::Color;
use crate::event::{Cursor, Key, Mods};
use crate::layout::{Align, Flow, Length};
use crate::rich_text::Span;
use crate::text::Font;
use crate::ui::{Response, Stroke, Ui};

/// Inline character formatting in a [`RichDoc`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RichStyle {
    /// Bold weight.
    pub bold: bool,
    /// Italic slant.
    pub italic: bool,
    /// Underlined text.
    pub underline: bool,
    /// Strikethrough line.
    pub strike: bool,
    /// Monospace inline code style.
    pub code: bool,
    /// Optional custom foreground colour.
    pub color: Option<Color>,
}

/// Block-level paragraph style in a [`RichDoc`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum RichBlockKind {
    /// Body paragraph.
    #[default]
    Paragraph,
    /// Heading level `1` (largest) to `3`.
    Heading(u8),
    /// Indented blockquote with a left accent bar.
    Quote,
    /// Bulleted list item.
    Bullet,
}

/// One uniformly formatted run of characters inside a [`RichBlock`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RichSpan {
    /// UTF-8 text of this run.
    pub text: String,
    /// Formatting applied to this run.
    pub style: RichStyle,
}

/// One paragraph, heading, quote or bullet line in a [`RichDoc`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RichBlock {
    /// Block kind.
    pub kind: RichBlockKind,
    /// Contiguous formatted spans (kept merged when adjacent styles match).
    pub spans: Vec<RichSpan>,
}

impl RichBlock {
    /// Creates a plain block of `kind` containing `text`.
    pub fn new(kind: RichBlockKind, text: impl Into<String>) -> Self {
        let text = text.into();
        let spans = if text.is_empty() { Vec::new() } else { vec![RichSpan { text, style: RichStyle::default() }] };
        RichBlock { kind, spans }
    }

    /// Plain UTF-8 length of this block in bytes.
    pub fn byte_len(&self) -> usize {
        self.spans.iter().map(|s| s.text.len()).sum()
    }

    /// Plain text of this block without formatting.
    pub fn plain_text(&self) -> String {
        let mut out = String::with_capacity(self.byte_len());
        for span in &self.spans {
            out.push_str(&span.text);
        }
        out
    }

    /// Style active immediately before `byte_offset`, or the first span's style at offset 0.
    fn style_at(&self, byte_offset: usize) -> RichStyle {
        let mut pos = 0usize;
        for span in &self.spans {
            let end = pos + span.text.len();
            if byte_offset <= end {
                return span.style;
            }
            pos = end;
        }
        self.spans.last().map_or(RichStyle::default(), |s| s.style)
    }

    /// Merges adjacent spans with identical styles and drops empty spans.
    fn normalize(&mut self) {
        let mut out: Vec<RichSpan> = Vec::with_capacity(self.spans.len());
        for span in self.spans.drain(..) {
            if span.text.is_empty() {
                continue;
            }
            if let Some(last) = out.last_mut()
                && last.style == span.style
            {
                last.text.push_str(&span.text);
            } else {
                out.push(span);
            }
        }
        self.spans = out;
    }

    /// Inserts `text` with `style` at byte offset `at`.
    fn insert(&mut self, at: usize, text: &str, style: RichStyle) {
        if text.is_empty() {
            return;
        }
        let mut out = Vec::with_capacity(self.spans.len() + 2);
        let (mut pos, mut inserted) = (0usize, false);
        for span in self.spans.drain(..) {
            let end = pos + span.text.len();
            if !inserted && at >= pos && at <= end {
                let split = at - pos;
                out.push(RichSpan { text: span.text[..split].into(), style: span.style });
                out.push(RichSpan { text: text.into(), style });
                out.push(RichSpan { text: span.text[split..].into(), style: span.style });
                inserted = true;
            } else {
                out.push(span);
            }
            pos = end;
        }
        if !inserted {
            out.push(RichSpan { text: text.into(), style });
        }
        self.spans = out;
        self.normalize();
    }

    /// Removes bytes in `from..to`.
    fn remove_range(&mut self, from: usize, to: usize) {
        if from >= to {
            return;
        }
        let mut out = Vec::with_capacity(self.spans.len());
        let mut pos = 0usize;
        for span in self.spans.drain(..) {
            let end = pos + span.text.len();
            if end <= from || pos >= to {
                out.push(span);
                pos = end;
                continue;
            }
            let (left, right) = (from.saturating_sub(pos).min(span.text.len()), to.saturating_sub(pos).min(span.text.len()));
            push_non_empty(&mut out, &span.text[..left], span.style);
            push_non_empty(&mut out, &span.text[right..], span.style);
            pos = end;
        }
        self.spans = out;
        self.normalize();
    }

    /// Splits the block at `at`, returning the trailing spans.
    fn split_off(&mut self, at: usize) -> Vec<RichSpan> {
        let (mut left, mut right, mut pos) = (Vec::new(), Vec::new(), 0usize);
        for span in self.spans.drain(..) {
            let end = pos + span.text.len();
            if end <= at {
                left.push(span);
            } else if pos >= at {
                right.push(span);
            } else {
                let cut = at - pos;
                left.push(RichSpan { text: span.text[..cut].into(), style: span.style });
                right.push(RichSpan { text: span.text[cut..].into(), style: span.style });
            }
            pos = end;
        }
        self.spans = left;
        self.normalize();
        right
    }

    /// Applies `f` to the style of bytes in `from..to`.
    fn format_range(&mut self, from: usize, to: usize, mut f: impl FnMut(&mut RichStyle)) {
        if from >= to {
            return;
        }
        let mut out = Vec::with_capacity(self.spans.len() + 2);
        let mut pos = 0usize;
        for span in self.spans.drain(..) {
            let end = pos + span.text.len();
            if end <= from || pos >= to {
                out.push(span);
                pos = end;
                continue;
            }
            let (l, r) = (from.saturating_sub(pos).min(span.text.len()), to.saturating_sub(pos).min(span.text.len()));
            push_non_empty(&mut out, &span.text[..l], span.style);
            let mut styled = span.style;
            f(&mut styled);
            push_non_empty(&mut out, &span.text[l..r], styled);
            push_non_empty(&mut out, &span.text[r..], span.style);
            pos = end;
        }
        self.spans = out;
        self.normalize();
    }
}

/// An editable rich-text document for [`Ui::rich_editor`] and [`Ui::rich_toolbar`].
#[derive(Clone, Debug)]
pub struct RichDoc {
    /// Document blocks in reading order (always at least one).
    pub blocks: Vec<RichBlock>,
    /// Current caret position `(block_index, byte_offset)`.
    pub cursor: (usize, usize),
    /// Selection anchor `(block_index, byte_offset)`.
    pub anchor: (usize, usize),
    /// Inline style applied to newly typed characters.
    pub active_style: RichStyle,
    undo: Vec<(Vec<RichBlock>, (usize, usize))>,
    redo: Vec<(Vec<RichBlock>, (usize, usize))>,
}

impl Default for RichDoc {
    fn default() -> Self {
        RichDoc::from_plain("")
    }
}

impl RichDoc {
    /// Creates a rich document from plain newline-separated text.
    pub fn from_plain(text: &str) -> Self {
        let mut blocks: Vec<RichBlock> = text.split('\n').map(|line| RichBlock::new(RichBlockKind::Paragraph, line)).collect();
        if blocks.is_empty() {
            blocks.push(RichBlock::new(RichBlockKind::Paragraph, ""));
        }
        RichDoc { blocks, cursor: (0, 0), anchor: (0, 0), active_style: RichStyle::default(), undo: Vec::new(), redo: Vec::new() }
    }

    /// Exports the plain UTF-8 text of the document, blocks separated by `\n`.
    pub fn to_plain(&self) -> String {
        self.blocks.iter().map(RichBlock::plain_text).collect::<Vec<_>>().join("\n")
    }

    /// Ordered `(start, end)` selection bounds.
    pub fn selection(&self) -> ((usize, usize), (usize, usize)) {
        if self.anchor <= self.cursor { (self.anchor, self.cursor) } else { (self.cursor, self.anchor) }
    }

    /// Whether a non-empty text selection is active.
    pub fn has_selection(&self) -> bool {
        self.anchor != self.cursor
    }

    /// Returns the currently selected plain text.
    pub fn selected_text(&self) -> String {
        let ((b0, o0), (b1, o1)) = self.selection();
        if (b0, o0) == (b1, o1) {
            return String::new();
        }
        let mut out = String::new();
        let last = b1.min(self.blocks.len() - 1);
        for (b, block) in self.blocks.iter().enumerate().take(last + 1).skip(b0) {
            let text = block.plain_text();
            let from = if b == b0 { o0.min(text.len()) } else { 0 };
            let to = if b == b1 { o1.min(text.len()) } else { text.len() };
            if b > b0 {
                out.push('\n');
            }
            out.push_str(&text[from..to]);
        }
        out
    }

    fn snapshot(&mut self) {
        if self.undo.len() >= 64 {
            self.undo.remove(0);
        }
        self.undo.push((self.blocks.clone(), self.cursor));
        self.redo.clear();
    }

    /// Undoes the last edit.
    pub fn undo(&mut self) -> bool {
        let Some((blocks, cursor)) = self.undo.pop() else { return false };
        self.redo.push((std::mem::replace(&mut self.blocks, blocks), self.cursor));
        (self.cursor, self.anchor) = (cursor, cursor);
        self.sync_style();
        true
    }

    /// Redoes the last undone edit.
    pub fn redo(&mut self) -> bool {
        let Some((blocks, cursor)) = self.redo.pop() else { return false };
        self.undo.push((std::mem::replace(&mut self.blocks, blocks), self.cursor));
        (self.cursor, self.anchor) = (cursor, cursor);
        self.sync_style();
        true
    }

    fn sync_style(&mut self) {
        if let Some(block) = self.blocks.get(self.cursor.0) {
            self.active_style = block.style_at(self.cursor.1);
        }
    }

    /// Applies an inline style toggle to the selection (or active typing style if no selection).
    pub fn toggle_style(&mut self, mut get: impl FnMut(&RichStyle) -> bool, mut set: impl FnMut(&mut RichStyle, bool)) {
        let next = !get(&self.active_style);
        set(&mut self.active_style, next);
        if !self.has_selection() {
            return;
        }
        self.snapshot();
        let ((b0, o0), (b1, o1)) = self.selection();
        for b in b0..=b1.min(self.blocks.len() - 1) {
            let len = self.blocks[b].byte_len();
            let from = if b == b0 { o0.min(len) } else { 0 };
            let to = if b == b1 { o1.min(len) } else { len };
            self.blocks[b].format_range(from, to, |s| set(s, next));
        }
    }

    /// Sets the current block's kind (or toggles back to `Paragraph` if already `kind`).
    pub fn set_block_kind(&mut self, kind: RichBlockKind) {
        self.snapshot();
        let ((b0, _), (b1, _)) = self.selection();
        let same = self.blocks[b0].kind == kind;
        let next = if same { RichBlockKind::Paragraph } else { kind };
        for b in b0..=b1.min(self.blocks.len() - 1) {
            self.blocks[b].kind = next;
        }
    }

    /// Deletes the active selection if non-empty.
    fn delete_selection(&mut self) -> bool {
        let ((b0, o0), (b1, o1)) = self.selection();
        if (b0, o0) == (b1, o1) {
            return false;
        }
        if b0 == b1 {
            self.blocks[b0].remove_range(o0, o1);
        } else {
            let tail = self.blocks[b1].split_off(o1);
            let end_len = self.blocks[b0].byte_len();
            self.blocks[b0].remove_range(o0, end_len);
            self.blocks[b0].spans.extend(tail);
            self.blocks[b0].normalize();
            self.blocks.drain(b0 + 1..=b1);
        }
        (self.cursor, self.anchor) = ((b0, o0), (b0, o0));
        self.sync_style();
        true
    }

    /// Inserts plain UTF-8 text (handling newlines) at the cursor with `active_style`.
    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.snapshot();
        self.delete_selection();
        for (i, part) in text.split('\n').enumerate() {
            if i > 0 {
                self.split_line_raw();
            }
            let (b, o) = self.cursor;
            self.blocks[b].insert(o, part, self.active_style);
            self.cursor.1 += part.len();
        }
        self.anchor = self.cursor;
    }

    fn split_line_raw(&mut self) {
        let (b, o) = self.cursor;
        let tail = self.blocks[b].split_off(o);
        let next_kind = match self.blocks[b].kind {
            RichBlockKind::Bullet => RichBlockKind::Bullet,
            _ => RichBlockKind::Paragraph,
        };
        self.blocks.insert(b + 1, RichBlock { kind: next_kind, spans: tail });
        (self.cursor, self.anchor) = ((b + 1, 0), (b + 1, 0));
    }

    fn backspace(&mut self) {
        self.snapshot();
        if self.delete_selection() {
            return;
        }
        let (b, o) = self.cursor;
        if o > 0 {
            let text = self.blocks[b].plain_text();
            let prev = prev_char(&text, o);
            self.blocks[b].remove_range(prev, o);
            (self.cursor, self.anchor) = ((b, prev), (b, prev));
        } else if b > 0 {
            let joined = self.blocks.remove(b);
            let at = self.blocks[b - 1].byte_len();
            self.blocks[b - 1].spans.extend(joined.spans);
            self.blocks[b - 1].normalize();
            (self.cursor, self.anchor) = ((b - 1, at), (b - 1, at));
        } else if self.blocks[0].kind != RichBlockKind::Paragraph {
            self.blocks[0].kind = RichBlockKind::Paragraph;
        }
        self.sync_style();
    }

    fn delete_forward(&mut self) {
        self.snapshot();
        if self.delete_selection() {
            return;
        }
        let (b, o) = self.cursor;
        let text = self.blocks[b].plain_text();
        if o < text.len() {
            let next = next_char(&text, o);
            self.blocks[b].remove_range(o, next);
        } else if b + 1 < self.blocks.len() {
            let joined = self.blocks.remove(b + 1);
            self.blocks[b].spans.extend(joined.spans);
            self.blocks[b].normalize();
        }
        self.sync_style();
    }

    fn move_cursor(&mut self, dir: i32, vertical: bool, extend: bool) {
        let (mut b, mut o) = self.cursor;
        if vertical {
            b = (b as isize + dir as isize).clamp(0, self.blocks.len().saturating_sub(1) as isize) as usize;
            let text = self.blocks[b].plain_text();
            o = snap_char(&text, o.min(text.len()));
        } else if dir < 0 {
            if o > 0 {
                o = prev_char(&self.blocks[b].plain_text(), o);
            } else if b > 0 {
                b -= 1;
                o = self.blocks[b].byte_len();
            }
        } else {
            let text = self.blocks[b].plain_text();
            if o < text.len() {
                o = next_char(&text, o);
            } else if b + 1 < self.blocks.len() {
                b += 1;
                o = 0;
            }
        }
        self.cursor = (b, o);
        if !extend {
            self.anchor = self.cursor;
        }
        self.sync_style();
    }
}

fn prev_char(s: &str, at: usize) -> usize {
    s[..at.min(s.len())].char_indices().next_back().map_or(0, |(i, _)| i)
}
fn next_char(s: &str, at: usize) -> usize {
    let at = at.min(s.len());
    s[at..].chars().next().map_or(s.len(), |c| at + c.len_utf8())
}
fn snap_char(s: &str, mut at: usize) -> usize {
    at = at.min(s.len());
    while at > 0 && !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn block_font(base: Font, kind: RichBlockKind) -> Font {
    match kind {
        RichBlockKind::Heading(1) => Font { size: (base.size * 1.55).round(), ..base }.bold(),
        RichBlockKind::Heading(2) => Font { size: (base.size * 1.28).round(), ..base }.bold(),
        RichBlockKind::Heading(_) => Font { size: (base.size * 1.12).round(), ..base }.bold(),
        _ => base,
    }
}

impl Ui {
    /// A compact WYSIWYG formatting toolbar for [`RichDoc`]: bold, italic, underline, strike,
    /// inline code, headings, quote, bullet list, undo and redo.
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn rich_toolbar(&mut self, doc: &mut RichDoc) -> Response {
        let t = self.theme;
        let small = Font { size: 11.5, ..t.font };
        let mut changed = false;
        let kind = doc.blocks.get(doc.cursor.0).map_or(RichBlockKind::Paragraph, |b| b.kind);
        let st = doc.active_style;

        let resp = self.row().w(Length::Grow(1.0)).pad((6.0, 4.0)).gap(4.0).radius(8.0).fill(t.raised).border(t.line, 1.0).open();
        let btns: [(&str, bool, u8); 9] = [
            ("B", st.bold, 0),
            ("I", st.italic, 1),
            ("U", st.underline, 2),
            ("S", st.strike, 3),
            ("</>", st.code, 4),
            ("H1", kind == RichBlockKind::Heading(1), 5),
            ("H2", kind == RichBlockKind::Heading(2), 6),
            ("Quote", kind == RichBlockKind::Quote, 7),
            ("List", kind == RichBlockKind::Bullet, 8),
        ];
        for (label, on, action) in btns {
            let fill = if on { t.accent.with_alpha(0.24) } else { Color::NONE };
            let fg = if on { t.accent } else { t.text };
            let font = if action == 0 {
                small.bold()
            } else if action == 1 {
                small.italic()
            } else {
                small
            };
            if self.el().pad((7.0, 3.0)).radius(5.0).fill(fill).text(label, font, fg).sense().show().clicked {
                apply_toolbar_action(doc, action);
                changed = true;
            }
        }
        self.spacer();
        if self.el().pad((6.0, 3.0)).radius(5.0).text("Undo", small, if doc.undo.is_empty() { t.text_faint } else { t.text }).sense().show().clicked {
            changed |= doc.undo();
        }
        if self.el().pad((6.0, 3.0)).radius(5.0).text("Redo", small, if doc.redo.is_empty() { t.text_faint } else { t.text }).sense().show().clicked {
            changed |= doc.redo();
        }
        self.close();
        if changed {
            self.again = true;
        }
        Response { changed, ..resp }
    }

    /// An editable WYSIWYG rich-text box over `doc` (`height` units tall, scrollable).
    ///
    /// Supports typing, `Enter`, `Backspace`/`Delete`, arrow/Home/End navigation with `Shift`
    /// selection, `Ctrl+B/I/U/E`, `Ctrl+1/2/3`, `Ctrl+A/C/X/V`, and `Ctrl+Z/Y`.
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn rich_editor(&mut self, doc: &mut RichDoc, height: f32) -> Response {
        let t = self.theme;
        let before = (doc.blocks.len(), doc.cursor, doc.anchor, doc.active_style);
        let resp = self.column().w(Length::Grow(1.0)).h(Length::Px(height.max(72.0))).pad(12.0).gap(6.0).radius(8.0).fill(t.panel).border(t.line_strong, 1.0).scroll().sense().focusable().open();
        if resp.hovered {
            self.set_cursor(Cursor::Text);
        }
        let mut clicked_block = None;
        for bi in 0..doc.blocks.len() {
            let block_resp = self.draw_rich_block(doc, bi, resp.focused);
            if block_resp.pressed && self.input.pressed[0] {
                clicked_block = Some(bi);
            }
        }
        self.close();

        let mut changed = false;
        if let Some(bi) = clicked_block {
            let end = doc.blocks[bi].byte_len();
            (doc.cursor, doc.anchor) = ((bi, end), (bi, end));
            doc.sync_style();
            self.set_focus(resp.id);
        } else if resp.pressed && self.input.pressed[0] {
            self.set_focus(resp.id);
        }
        if resp.focused {
            changed |= self.rich_handle_input(doc);
        }
        let mutated = changed || (doc.blocks.len(), doc.cursor, doc.anchor, doc.active_style) != before;
        if mutated {
            self.again = true;
        }
        Response { changed, ..resp }
    }

    fn draw_rich_block(&mut self, doc: &RichDoc, bi: usize, focused: bool) -> Response {
        let t = self.theme;
        let block = &doc.blocks[bi];
        let base_font = block_font(t.font, block.kind);
        let (sel_start, sel_end) = doc.selection();
        let has_sel = doc.has_selection() && bi >= sel_start.0 && bi <= sel_end.0;
        let pad_left = match block.kind {
            RichBlockKind::Quote => 10.0,
            RichBlockKind::Bullet => 6.0,
            _ => 0.0,
        };
        let row = self.row().w(Length::Grow(1.0)).pad((pad_left, 2.0, 0.0, 2.0)).gap(6.0).align(Align::Start, Align::Center);
        let row = if block.kind == RichBlockKind::Quote { row.border_sides(t.accent, (3.0, 0.0, 0.0, 0.0)) } else { row };
        let resp = row.sense().open();
        if block.kind == RichBlockKind::Bullet {
            self.el().text("•", base_font.bold(), t.accent).show();
        }
        let sel_range = if has_sel {
            let len = block.byte_len();
            [if bi == sel_start.0 { sel_start.1.min(len) } else { 0 }, if bi == sel_end.0 { sel_end.1.min(len) } else { len }]
        } else {
            [0, 0]
        };
        let spans = build_display_spans(block, base_font, t, focused && doc.cursor.0 == bi, doc.cursor.1, sel_range);
        self.el().flow(Flow::Column).grow().open();
        let refs: Vec<Span<'_>> = spans.iter().map(|s| s.as_span()).collect();
        self.rich(&refs);
        self.close();
        self.close();
        resp
    }

    fn rich_handle_input(&mut self, doc: &mut RichDoc) -> bool {
        let strokes = std::mem::take(&mut self.input.strokes);
        let (mut changed, mut kept) = (false, Vec::new());
        for stroke in strokes {
            match stroke {
                Stroke::Text(text) => changed |= insert_typed(doc, &text),
                Stroke::Key(key, mods) if !self.rich_key(doc, key, mods, &mut changed) => kept.push(Stroke::Key(key, mods)),
                Stroke::Key(..) => {}
                #[cfg(any(target_os = "android", target_os = "ios", test))]
                other => kept.push(other),
            }
        }
        self.input.strokes = kept;
        changed
    }

    fn rich_key(&mut self, doc: &mut RichDoc, key: Key, mods: Mods, changed: &mut bool) -> bool {
        if mods.ctrl && !mods.alt {
            return self.rich_ctrl_key(doc, key, changed);
        }
        match key {
            Key::Enter => (doc.snapshot(), doc.delete_selection(), doc.split_line_raw(), *changed = true).3,
            Key::Backspace => (doc.backspace(), *changed = true).1,
            Key::Delete => (doc.delete_forward(), *changed = true).1,
            Key::Left => doc.move_cursor(-1, false, mods.shift),
            Key::Right => doc.move_cursor(1, false, mods.shift),
            Key::Up => doc.move_cursor(-1, true, mods.shift),
            Key::Down => doc.move_cursor(1, true, mods.shift),
            Key::Home => jump_edge(doc, 0, mods.shift),
            Key::End => jump_edge(doc, doc.blocks[doc.cursor.0].byte_len(), mods.shift),
            _ => return false,
        }
        true
    }

    fn rich_ctrl_key(&mut self, doc: &mut RichDoc, key: Key, changed: &mut bool) -> bool {
        match key {
            Key::Char('b' | 'B') => (doc.toggle_style(|s| s.bold, |s, v| s.bold = v), *changed = true).1,
            Key::Char('i' | 'I') => (doc.toggle_style(|s| s.italic, |s, v| s.italic = v), *changed = true).1,
            Key::Char('u' | 'U') => (doc.toggle_style(|s| s.underline, |s, v| s.underline = v), *changed = true).1,
            Key::Char('e' | 'E') => (doc.toggle_style(|s| s.code, |s, v| s.code = v), *changed = true).1,
            Key::Char('1') => (doc.set_block_kind(RichBlockKind::Heading(1)), *changed = true).1,
            Key::Char('2') => (doc.set_block_kind(RichBlockKind::Heading(2)), *changed = true).1,
            Key::Char('3') => (doc.set_block_kind(RichBlockKind::Heading(3)), *changed = true).1,
            Key::Char('z' | 'Z') => *changed |= doc.undo(),
            Key::Char('y' | 'Y') => *changed |= doc.redo(),
            Key::Char('a' | 'A') => select_all(doc),
            Key::Char('c' | 'C') => copy_selected(self, doc),
            Key::Char('x' | 'X') => *changed |= cut_selected(self, doc),
            Key::Char('v' | 'V') => *changed |= paste_text(self, doc),
            _ => return false,
        }
        true
    }
}

fn push_non_empty(out: &mut Vec<RichSpan>, text: &str, style: RichStyle) {
    if !text.is_empty() {
        out.push(RichSpan { text: text.into(), style });
    }
}

fn insert_typed(doc: &mut RichDoc, text: &str) -> bool {
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    if clean.is_empty() {
        return false;
    }
    doc.insert_text(&clean);
    true
}

fn jump_edge(doc: &mut RichDoc, col: usize, extend: bool) {
    doc.cursor.1 = col;
    if !extend {
        doc.anchor = doc.cursor;
    }
    doc.sync_style();
}

fn select_all(doc: &mut RichDoc) {
    let last = doc.blocks.len().saturating_sub(1);
    (doc.anchor, doc.cursor) = ((0, 0), (last, doc.blocks[last].byte_len()));
}

fn copy_selected(ui: &mut Ui, doc: &RichDoc) {
    let text = doc.selected_text();
    if !text.is_empty() {
        ui.clipboard.set(&text);
    }
}

fn cut_selected(ui: &mut Ui, doc: &mut RichDoc) -> bool {
    let text = doc.selected_text();
    if text.is_empty() {
        return false;
    }
    ui.clipboard.set(&text);
    doc.snapshot();
    doc.delete_selection();
    true
}

fn paste_text(ui: &mut Ui, doc: &mut RichDoc) -> bool {
    let Some(pasted) = ui.clipboard.get() else { return false };
    doc.insert_text(&pasted.replace("\r\n", "\n"));
    true
}

fn apply_toolbar_action(doc: &mut RichDoc, action: u8) {
    match action {
        0 => doc.toggle_style(|s| s.bold, |s, v| s.bold = v),
        1 => doc.toggle_style(|s| s.italic, |s, v| s.italic = v),
        2 => doc.toggle_style(|s| s.underline, |s, v| s.underline = v),
        3 => doc.toggle_style(|s| s.strike, |s, v| s.strike = v),
        4 => doc.toggle_style(|s| s.code, |s, v| s.code = v),
        5 => doc.set_block_kind(RichBlockKind::Heading(1)),
        6 => doc.set_block_kind(RichBlockKind::Heading(2)),
        7 => doc.set_block_kind(RichBlockKind::Quote),
        _ => doc.set_block_kind(RichBlockKind::Bullet),
    }
}

struct OwnedSpan {
    text: String,
    size: f32,
    style: RichStyle,
    color: Color,
    bg: Color,
    heading: bool,
}

impl OwnedSpan {
    fn as_span(&self) -> Span<'_> {
        let mut s = Span::text(&self.text).size(self.size).color(self.color);
        if self.style.bold || self.heading {
            s = s.bold();
        }
        if self.style.italic {
            s = s.italic();
        }
        if self.style.code {
            s = s.code();
        }
        if self.style.underline {
            s = s.underlined();
        } else if self.style.strike {
            s = s.strikethrough();
        }
        if !self.bg.is_none() {
            s = s.background(self.bg);
        }
        s
    }
}

fn build_display_spans(block: &RichBlock, base: Font, t: crate::theme::Theme, has_caret: bool, caret_off: usize, [sel_from, sel_to]: [usize; 2]) -> Vec<OwnedSpan> {
    let mut out = Vec::new();
    let heading = matches!(block.kind, RichBlockKind::Heading(_));
    if block.spans.is_empty() {
        let text = if has_caret { "|" } else { " " };
        out.push(OwnedSpan { text: text.into(), size: base.size, style: RichStyle::default(), color: if has_caret { t.accent } else { t.text }, bg: Color::NONE, heading });
        return out;
    }
    let mut pos = 0usize;
    let mut caret_drawn = false;
    for sp in &block.spans {
        let end = pos + sp.text.len();
        let color = sp.style.color.unwrap_or(if sp.style.code { t.accent } else { t.text });
        let base_bg = if sp.style.code { t.raised } else { Color::NONE };
        let mut cuts = vec![0usize, sp.text.len()];
        if has_caret && caret_off >= pos && caret_off <= end {
            cuts.push(caret_off - pos);
        }
        if sel_from < sel_to {
            if sel_from > pos && sel_from < end {
                cuts.push(sel_from - pos);
            }
            if sel_to > pos && sel_to < end {
                cuts.push(sel_to - pos);
            }
        }
        cuts.sort_unstable();
        cuts.dedup();
        for pair in cuts.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if has_caret && !caret_drawn && pos + a == caret_off {
                out.push(OwnedSpan { text: "|".into(), size: base.size, style: RichStyle::default(), color: t.accent, bg: Color::NONE, heading });
                caret_drawn = true;
            }
            if a < b {
                let in_sel = sel_from < sel_to && pos + a >= sel_from && pos + b <= sel_to;
                let bg = if in_sel { t.accent.with_alpha(0.32) } else { base_bg };
                out.push(OwnedSpan { text: sp.text[a..b].into(), size: base.size, style: sp.style, color, bg, heading });
            }
        }
        if has_caret && !caret_drawn && end == caret_off {
            out.push(OwnedSpan { text: "|".into(), size: base.size, style: RichStyle::default(), color: t.accent, bg: Color::NONE, heading });
            caret_drawn = true;
        }
        pos = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{RichBlockKind, RichDoc};
    use crate::geom::pt;
    use crate::testing::Trial;

    #[test]
    fn rich_editor_types_formats_splits_and_undoes_cleanly() {
        let mut trial = Trial::new(RichDoc::from_plain("Hello"), |doc, ui| {
            ui.column().grow().pad(12.0).gap(8.0).with(|ui| {
                ui.rich_toolbar(doc);
                ui.rich_editor(doc, 180.0);
            });
        });
        trial.click(pt(60.0, 72.0));
        trial.type_text(" world");
        assert_eq!(trial.app.to_plain(), "Hello world");

        // Select all, toggle bold & H1 via shortcuts.
        trial.key("Ctrl+A");
        trial.key("Ctrl+B");
        trial.key("Ctrl+1");
        assert_eq!(trial.app.blocks[0].kind, RichBlockKind::Heading(1));
        assert!(trial.app.blocks[0].spans[0].style.bold);

        // Undo restores block kind cleanly.
        trial.key("Ctrl+Z");
        assert_eq!(trial.app.blocks[0].kind, RichBlockKind::Paragraph);

        // End + Enter splits into a second block.
        trial.key("End");
        trial.key("Enter");
        trial.type_text("Line 2");
        assert_eq!(trial.app.blocks.len(), 2);
        assert_eq!(trial.app.to_plain(), "Hello world\nLine 2");
    }
}
