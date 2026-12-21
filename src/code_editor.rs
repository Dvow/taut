//! Code editor: source code, config files, anything line-based.
//! [`ui.code_editor(&mut code, "Source")`](Ui::code_editor), where `code` is a [`CodeEditor`]
//! the app keeps: the text and the editing state (cursors, undo, folds).
//!
//! Fast at any file size. The text lives in a chunked rope with superblock line and UTF-16
//! summaries: edits touch only the local chunk, and line or offset lookups skip 64 chunks per
//! step without flattening the document. Only visible rows are described (as [`Ui::rows`] does
//! for a large list), a box per run of one colour. Colouring a line needs what was left open
//! before it (a block comment, a multi-line string): that is kept per line, computed only up to
//! the visible lines, and after an edit recomputed only until it matches the old value again.
//!
//! A language's syntax is plain data ([`Syntax`]): keywords, type names, comment and string
//! syntax. A few languages are built in; an app writes rules for others the same way.
use crate::color::Color;
use crate::event::{Cursor, Key, Mods};
use crate::geom::{Rect, rect};
use crate::id::Id;
use crate::layout::{Align, Flow, Length};
use crate::path::Path;
use crate::platform::Clipboard;
use crate::rope::Rope;
use crate::text::{Font, cluster};
use crate::text_edit::{in_word, step};
use crate::theme::Theme;
use crate::ui::{Icon, Response, Stroke, Ui};
use crate::widgets::{CROSS, DOWN, RIGHT};
use std::borrow::Cow;
use std::ops::Range;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Undo depth.
const HISTORY: usize = 500;
/// An edit at more places than this re-indexes every line, not line by line.
const MANY: usize = 64;
/// Maximum incremental edits queued before [`CodeEditor::edits_overflowed`] is flagged.
const MAX_PENDING_EDITS: usize = 1024;
/// How many lines away a matching bracket is searched for.
const PAIRED_WITHIN: usize = 2000;
/// Line-end state: inside a block comment.
const IN_COMMENT: u8 = 1;
/// Opening brackets, each with its closing one.
const BRACKETS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];
/// The up arrow, for the find-previous button.
const UP: Icon = Icon::line("M4 9.5 8 5.5 12 9.5");
/// Mixes into the editor's id for its diagnostic hover tooltip layer.
const DIAG_TIP: Id = 0x0064_6961_6774_6970;
/// How many times code boxes have found their comments and strings: each finding's number tells
/// it from every other, in any box.
static FINDINGS: AtomicU64 = AtomicU64::new(0);

/// A code token's kind, for its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TokenKind {
    /// Identifiers, punctuation, and anything else.
    Plain,
    /// A keyword: `fn`, `if`, `return`.
    Keyword,
    /// A type name: `u32`, `String`.
    Type,
    /// A number: `42`, `0xff`, `1.5`.
    Number,
    /// A string literal.
    String,
    /// A comment.
    Comment,
}

impl TokenKind {
    /// Its colour in a theme.
    pub fn color(self, theme: &Theme) -> Color {
        match self {
            TokenKind::Plain => theme.text,
            TokenKind::Keyword => theme.accent,
            TokenKind::Type => theme.blue,
            TokenKind::Number => theme.amber,
            TokenKind::String => theme.green,
            TokenKind::Comment => theme.text_faint,
        }
    }
}

/// A semantic highlight span on one line, overriding built-in [`Syntax`] colouring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SemanticToken {
    /// Zero-based line index.
    pub line: usize,
    /// Start byte offset within the line.
    pub start: usize,
    /// End byte offset within the line.
    pub end: usize,
    /// Colour to draw the span in.
    pub color: Color,
}

/// A diagnostic underline on one line, with a colour and hover message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// Zero-based line index.
    pub line: usize,
    /// Start byte offset within the line.
    pub start: usize,
    /// End byte offset within the line.
    pub end: usize,
    /// Underline colour.
    pub color: Color,
    /// Message shown when hovering over the span.
    pub message: String,
}

/// An inline hint shown at a UTF-8 byte column within a line (such as a type annotation or
/// parameter name).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlayHint {
    /// Zero-based line index.
    pub line: usize,
    /// UTF-8 byte offset within the line.
    pub col: usize,
    /// Hint text shown inline.
    pub text: String,
}

/// A marker drawn in the line-number gutter: a 3px vertical diff bar (`dot: false`) or a
/// breakpoint circle (`dot: true`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GutterMark {
    /// Zero-based line index.
    pub line: usize,
    /// Marker colour.
    pub color: Color,
    /// `false` for a vertical diff bar; `true` for a breakpoint circle.
    pub dot: bool,
}

/// One incremental text replacement emitted by [`CodeEditor::take_edits`] for LSP
/// `textDocument/didChange` synchronization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeEdit {
    /// UTF-8 byte range replaced in the document as it stood just before this edit.
    pub range: Range<usize>,
    /// Zero-based `(line, utf16_col)` start position (LSP `Position`) before this edit.
    pub start: (usize, usize),
    /// Zero-based `(line, utf16_col)` end position (LSP `Position`) before this edit.
    pub end: (usize, usize),
    /// Replacement UTF-8 text inserted in place of `range`.
    pub text: String,
}

/// A string syntax of a language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct StringSyntax {
    /// Opening and closing delimiters. (A backslash escapes the next character.)
    pub delimiters: [&'static str; 2],
    /// It may span lines. (Else a line end ends it, closed or not.)
    pub multiline: bool,
    /// It holds one character, or one escape: `'a'`, `'\n'`. A delimiter not closed right after
    /// is no literal (Rust's `'a`, a lifetime).
    pub char_literal: bool,
}

impl Default for StringSyntax {
    /// A single-line double-quoted string (`"..."`).
    fn default() -> Self {
        StringSyntax::new("\"", "\"")
    }
}

impl StringSyntax {
    /// A single-line string syntax delimited by `open` and `close`.
    pub const fn new(open: &'static str, close: &'static str) -> Self {
        StringSyntax { delimiters: [open, close], multiline: false, char_literal: false }
    }
    /// Sets whether the string may span multiple lines.
    pub const fn multiline(mut self, yes: bool) -> Self {
        self.multiline = yes;
        self
    }
    /// Sets whether this syntax is a single-character literal (such as Rust's `'a'`).
    pub const fn char_literal(mut self, yes: bool) -> Self {
        self.char_literal = yes;
        self
    }
}

/// A language's syntax for highlighting, and what indents the next line: plain data, so an app
/// writes rules for its own language the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Syntax {
    /// Keywords.
    pub keywords: &'static [&'static str],
    /// Built-in type names.
    pub types: &'static [&'static str],
    /// A capitalized word is a type name too.
    pub capitalized_types: bool,
    /// Match keywords and type names without regard to ASCII case (for languages like SQL).
    pub case_insensitive: bool,
    /// Line comment start; "" for none.
    pub line_comment: &'static str,
    /// Block comment start and end; "" for none.
    pub block_comment: [&'static str; 2],
    /// String syntaxes. Where two start alike, the longer first.
    pub strings: &'static [StringSyntax],
    /// Line-end characters after which Enter indents one more step.
    pub indent_after: &'static str,
}

impl Default for Syntax {
    /// [`Syntax::PLAIN`]: no highlighting, every token is plain.
    fn default() -> Self {
        Syntax::PLAIN
    }
}

impl Syntax {
    /// No highlighting: every token is plain.
    pub const PLAIN: Syntax = Syntax { keywords: &[], types: &[], capitalized_types: false, case_insensitive: false, line_comment: "", block_comment: ["", ""], strings: &[], indent_after: "([{" };
    /// Rust.
    pub const RUST: Syntax = Syntax {
        keywords: &[
            "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut",
            "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while",
        ],
        types: &["bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "f32", "f64"],
        capitalized_types: true,
        case_insensitive: false,
        line_comment: "//",
        block_comment: ["/*", "*/"],
        strings: &[StringSyntax { delimiters: ["\"", "\""], multiline: true, char_literal: false }, StringSyntax { delimiters: ["'", "'"], multiline: false, char_literal: true }],
        indent_after: "([{",
    };
    /// C and C++.
    pub const C: Syntax = Syntax {
        keywords: &[
            "auto",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "default",
            "delete",
            "do",
            "else",
            "enum",
            "extern",
            "false",
            "for",
            "goto",
            "if",
            "inline",
            "namespace",
            "new",
            "nullptr",
            "private",
            "protected",
            "public",
            "return",
            "sizeof",
            "static",
            "struct",
            "switch",
            "template",
            "this",
            "throw",
            "true",
            "try",
            "typedef",
            "union",
            "using",
            "virtual",
            "volatile",
            "while",
        ],
        types: &["bool", "char", "double", "float", "int", "long", "short", "signed", "size_t", "unsigned", "void"],
        capitalized_types: false,
        case_insensitive: false,
        line_comment: "//",
        block_comment: ["/*", "*/"],
        strings: &[StringSyntax { delimiters: ["\"", "\""], multiline: false, char_literal: false }, StringSyntax { delimiters: ["'", "'"], multiline: false, char_literal: true }],
        indent_after: "([{",
    };
    /// Python.
    pub const PYTHON: Syntax = Syntax {
        keywords: &[
            "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif", "else", "except", "False", "finally", "for", "from", "global", "if", "import", "in", "is",
            "lambda", "None", "nonlocal", "not", "or", "pass", "raise", "return", "True", "try", "while", "with", "yield",
        ],
        types: &["bool", "bytes", "dict", "float", "int", "list", "object", "set", "str", "tuple"],
        capitalized_types: true,
        case_insensitive: false,
        line_comment: "#",
        block_comment: ["", ""],
        strings: &[
            StringSyntax { delimiters: ["\"\"\"", "\"\"\""], multiline: true, char_literal: false },
            StringSyntax { delimiters: ["'''", "'''"], multiline: true, char_literal: false },
            StringSyntax { delimiters: ["\"", "\""], multiline: false, char_literal: false },
            StringSyntax { delimiters: ["'", "'"], multiline: false, char_literal: false },
        ],
        indent_after: "([{:",
    };
    /// JavaScript, TypeScript and JSON.
    pub const JAVASCRIPT: Syntax = Syntax {
        keywords: &[
            "async",
            "await",
            "break",
            "case",
            "catch",
            "class",
            "const",
            "continue",
            "debugger",
            "default",
            "delete",
            "do",
            "else",
            "export",
            "extends",
            "false",
            "finally",
            "for",
            "function",
            "if",
            "import",
            "in",
            "instanceof",
            "interface",
            "let",
            "new",
            "null",
            "of",
            "return",
            "static",
            "super",
            "switch",
            "this",
            "throw",
            "true",
            "try",
            "type",
            "typeof",
            "undefined",
            "var",
            "void",
            "while",
            "yield",
        ],
        types: &["any", "boolean", "never", "number", "object", "string", "unknown"],
        capitalized_types: true,
        case_insensitive: false,
        line_comment: "//",
        block_comment: ["/*", "*/"],
        strings: &[
            StringSyntax { delimiters: ["`", "`"], multiline: true, char_literal: false },
            StringSyntax { delimiters: ["\"", "\""], multiline: false, char_literal: false },
            StringSyntax { delimiters: ["'", "'"], multiline: false, char_literal: false },
        ],
        indent_after: "([{",
    };

    /// An empty syntax with no highlighting, equivalent to [`Syntax::PLAIN`], to customize with
    /// builder methods.
    pub const fn new() -> Self {
        Self::PLAIN
    }
    /// Sets the language's keyword list.
    pub const fn keywords(mut self, keywords: &'static [&'static str]) -> Self {
        self.keywords = keywords;
        self
    }
    /// Sets the language's built-in type names.
    pub const fn types(mut self, types: &'static [&'static str]) -> Self {
        self.types = types;
        self
    }
    /// Sets whether capitalized words are highlighted as type names.
    pub const fn capitalized_types(mut self, yes: bool) -> Self {
        self.capitalized_types = yes;
        self
    }
    /// Sets whether `keywords` and `types` match without regard to ASCII case.
    pub const fn case_insensitive(mut self, yes: bool) -> Self {
        self.case_insensitive = yes;
        self
    }
    /// Sets the line-comment marker (`""` for none).
    pub const fn line_comment(mut self, marker: &'static str) -> Self {
        self.line_comment = marker;
        self
    }
    /// Sets the block-comment delimiters (`"", ""` for none).
    pub const fn block_comment(mut self, open: &'static str, close: &'static str) -> Self {
        self.block_comment = [open, close];
        self
    }
    /// Sets the language's string literal syntaxes (longer prefixes first).
    pub const fn strings(mut self, strings: &'static [StringSyntax]) -> Self {
        self.strings = strings;
        self
    }
    /// Sets the line-end characters after which Enter indents one more step.
    pub const fn indent_after(mut self, openers: &'static str) -> Self {
        self.indent_after = openers;
        self
    }

    /// Highlights one line. Pushes onto `pieces` each run's end (bytes from the line start) and
    /// kind. `open` is the state before the line (0 at the text's start); returns the state at
    /// its end, for the next line. (This is all a code block shown elsewhere needs:
    /// [`TokenKind::color`] colours each piece.)
    pub fn line(&self, line: &str, open: u8, pieces: &mut Vec<(usize, TokenKind)>) -> u8 {
        self.read(line, open, Some(pieces))
    }

    /// Scans a line: returns its end state, and its pieces if asked.
    fn read(&self, line: &str, mut open: u8, mut pieces: Option<&mut Vec<(usize, TokenKind)>>) -> u8 {
        let mut at = 0;
        while at < line.len() {
            let (end, sort, after) = self.piece(line, at, open, pieces.is_some());
            if let Some(pieces) = pieces.as_deref_mut() {
                join(pieces, end, sort);
            }
            (at, open) = (end, after);
        }
        open
    }

    /// The token of `line` starting at byte `at` in state `open`: its end, kind, and the state
    /// after it. (`named`: words are looked up; else only skipped.)
    fn piece(&self, line: &str, at: usize, open: u8, named: bool) -> (usize, TokenKind, u8) {
        let rest = &line[at..];
        if open == IN_COMMENT {
            return self.comment_end(line, at);
        }
        if let Some(quote) = self.strings.get((open as usize).wrapping_sub(2)) {
            return close(rest, quote.delimiters[1]).map_or((line.len(), TokenKind::String, if quote.multiline { open } else { 0 }), |end| (at + end, TokenKind::String, 0));
        }
        let first = rest.as_bytes()[0];
        if first.is_ascii_digit() {
            return (at + number(rest), TokenKind::Number, 0);
        }
        if first == b'_' || first.is_ascii_alphabetic() || first >= 0x80 {
            let end = at + word_end(rest);
            return (end, if named { self.sort_of(&line[at..end]) } else { TokenKind::Plain }, 0);
        }
        if !self.line_comment.is_empty() && rest.starts_with(self.line_comment) {
            return (line.len(), TokenKind::Comment, 0);
        }
        if !self.block_comment[0].is_empty() && rest.starts_with(self.block_comment[0]) {
            return self.comment_end(line, at + self.block_comment[0].len());
        }
        match self.strings.iter().position(|quote| rest.starts_with(quote.delimiters[0])) {
            Some(found) => self.quoted(line, at, found),
            None => (at + self.plain_end(rest), TokenKind::Plain, 0),
        }
    }

    /// The token a block comment makes from byte `from` of `line`: its end, and whether it is
    /// still open after the line.
    fn comment_end(&self, line: &str, from: usize) -> (usize, TokenKind, u8) {
        let mark = self.block_comment[1];
        match line[from..].find(mark).filter(|_| !mark.is_empty()) {
            Some(end) => (from + end + mark.len(), TokenKind::Comment, 0),
            None => (line.len(), TokenKind::Comment, IN_COMMENT),
        }
    }

    /// The token string syntax `quotes[found]` makes, opening at byte `at` of `line`.
    fn quoted(&self, line: &str, at: usize, found: usize) -> (usize, TokenKind, u8) {
        let quote = self.strings[found];
        let from = at + quote.delimiters[0].len();
        let rest = &line[from..];
        if quote.char_literal {
            // One character, or a backslash escape (up to `\u{10ffff}`), then the closing
            // delimiter: else it was no literal.
            let kept = rest.strip_prefix('\\').map_or(0, |after| 1 + cluster(after));
            let inside = if kept > 0 { rest[kept..].find(quote.delimiters[1]).filter(|end| *end <= 9).map(|end| kept + end) } else { Some(cluster(rest)) };
            let closed = inside.filter(|inside| *inside > 0 && rest[*inside..].starts_with(quote.delimiters[1]));
            return closed.map_or((from, TokenKind::Plain, 0), |inside| (from + inside + quote.delimiters[1].len(), TokenKind::String, 0));
        }
        match close(rest, quote.delimiters[1]) {
            Some(end) => (from + end, TokenKind::String, 0),
            None => (line.len(), TokenKind::String, if quote.multiline { found as u8 + 2 } else { 0 }),
        }
    }

    /// A word's kind: keyword, type name, or neither.
    fn sort_of(&self, word: &str) -> TokenKind {
        let matches = |list: &[&str]| if self.case_insensitive { list.iter().any(|item| item.eq_ignore_ascii_case(word)) } else { list.contains(&word) };
        if matches(self.keywords) {
            TokenKind::Keyword
        } else if matches(self.types) || self.capitalized_types && word.starts_with(char::is_uppercase) {
            TokenKind::Type
        } else {
            TokenKind::Plain
        }
    }

    /// The end of the plain run at the start of `rest`: past its first character, up to
    /// anything that could start a word, number, comment or string.
    fn plain_end(&self, rest: &str) -> usize {
        let marks = [self.line_comment, self.block_comment[0]].into_iter().chain(self.strings.iter().map(|quote| quote.delimiters[0]));
        let mut firsts = [0u8; 8];
        let mut count = 0;
        for mark in marks.filter_map(|mark| mark.as_bytes().first()).take(8) {
            (firsts[count], count) = (*mark, count + 1);
        }
        let starts = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_' || *byte >= 0x80 || firsts[..count].contains(byte);
        1 + rest.as_bytes()[1..].iter().position(starts).unwrap_or(rest.len() - 1)
    }
}

/// Appends a piece; merges it with the last if of the same kind.
fn join(pieces: &mut Vec<(usize, TokenKind)>, end: usize, sort: TokenKind) {
    match pieces.last_mut() {
        Some(last) if last.1 == sort => last.0 = end,
        _ => pieces.push((end, sort)),
    }
}

/// The end of the first `mark` in `rest`, skipping escaped ones; `None` if there is none.
fn close(rest: &str, mark: &str) -> Option<usize> {
    let (bytes, mark) = (rest.as_bytes(), mark.as_bytes());
    let mut at = 0;
    while at < bytes.len() && !mark.is_empty() {
        if bytes[at..].starts_with(mark) {
            return Some(at + mark.len());
        }
        at += if bytes[at] == b'\\' { 2 } else { 1 };
    }
    None
}

/// The length of the number at the start of `rest`: digits, letters and `_` (`0x1f`, `10u8`,
/// `1_000`), and a point followed by a digit (`1.5`; `1..5` is two).
fn number(rest: &str) -> usize {
    let bytes = rest.as_bytes();
    let goes_on = |at: usize| bytes[at].is_ascii_alphanumeric() || bytes[at] == b'_' || bytes[at] == b'.' && bytes.get(at + 1).is_some_and(u8::is_ascii_digit);
    (1..bytes.len()).find(|at| !goes_on(*at)).unwrap_or(bytes.len())
}

/// The length of the word at the start of `rest`: letters, digits and `_`, any script.
fn word_end(rest: &str) -> usize {
    rest.bytes().position(|byte| !(byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80)).unwrap_or(rest.len())
}

/// The column width of a piece starting at column `from`: one per character, a tab to the next
/// multiple of `tab`.
fn columns(text: &str, from: u32, tab: u32) -> u32 {
    text.chars().fold(from, |column, letter| if letter == '\t' { (column / tab + 1) * tab } else { column + 1 }) - from
}

/// The byte length of a line's leading indent.
fn indent_len(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

/// The closing bracket for an opening one.
fn closer(open: char) -> Option<char> {
    BRACKETS.iter().find(|(opens, _)| *opens == open).map(|(_, closes)| *closes)
}

/// Where a text position moves when `edits` are made (each a replaced range and its new text,
/// in order, in pre-edit offsets): along with the text before it. Inside a replaced range, it
/// goes to the end of the replacement.
fn moved(at: usize, edits: &[(Range<usize>, String)]) -> usize {
    let mut shift = 0isize;
    for (range, with) in edits {
        if at < range.start || at == range.start && range.start < range.end {
            break;
        }
        if at < range.end {
            return range.start.saturating_add_signed(shift) + with.len();
        }
        shift += with.len() as isize - range.len() as isize;
    }
    at.saturating_add_signed(shift)
}

/// A stable insertion sort by `key`, for short lists (cursors: usually few).
fn in_order<T>(list: &mut [T], key: impl Fn(&T) -> usize) {
    for at in 1..list.len() {
        let mut to = at;
        while to > 0 && key(&list[to - 1]) > key(&list[to]) {
            list.swap(to - 1, to);
            to -= 1;
        }
    }
}

/// Where a line wraps to fit rows so many columns wide: for each row after the first, its start
/// byte and column. After the last space that fits; with none, before the first character that
/// doesn't.
struct Breaks<'a> {
    letters: std::str::CharIndices<'a>,
    width: u32,
    tab: u32,
    column: u32,
    /// The current row's start, and its last space: each as byte and column.
    from: (usize, u32),
    space: Option<(usize, u32)>,
}

impl<'a> Breaks<'a> {
    fn new(line: &'a str, width: u32, tab: u32) -> Self {
        Breaks { letters: line.char_indices(), width: width.max(1), tab, column: 0, from: (0, 0), space: None }
    }
}

impl Iterator for Breaks<'_> {
    type Item = (usize, u32);
    fn next(&mut self) -> Option<(usize, u32)> {
        for (at, letter) in self.letters.by_ref() {
            let after = if letter == '\t' { (self.column / self.tab + 1) * self.tab } else { self.column + 1 };
            // A space that doesn't fit hangs past the edge: the row breaks after it.
            let over = letter != ' ' && after - self.from.1 > self.width && at > self.from.0;
            let broken = over.then(|| self.space.filter(|(space, _)| *space > self.from.0).unwrap_or((at, self.column)));
            self.space = if letter == ' ' { Some((at + 1, after)) } else { self.space.filter(|_| broken.is_none()) };
            self.column = after;
            if let Some(start) = broken {
                self.from = start;
                return Some(start);
            }
        }
        None
    }
}

/// A cursor and its selection anchor, in bytes: the text between is selected.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Sel {
    cursor: usize,
    anchor: usize,
    /// The column it keeps while moving up and down rows.
    column: Option<u32>,
}

impl Sel {
    fn at(at: usize) -> Sel {
        Sel { cursor: at, anchor: at, column: None }
    }
    fn range(&self) -> Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }
}

/// One change, undone as one: at each of some places (in pre-change offsets) what went and what
/// came; and the cursors before and after.
struct Change {
    edits: Vec<(usize, String, String)>,
    before: Vec<Sel>,
    after: Vec<Sel>,
    /// It was typed, so typing right after it undoes with it.
    typed: bool,
}

/// The find bar: open, and whether replacing too; search and replacement text; match case, and
/// whole words.
#[derive(Default)]
struct Finding {
    open: bool,
    replacing: bool,
    /// Highlight matches of `words` even while the built-in find bar is closed (set by
    /// [`CodeEditor::set_highlight_query`]).
    external_highlight: bool,
    words: String,
    with: String,
    case: bool,
    whole: bool,
    /// Focus goes to its box when next described.
    focus: bool,
    /// The total match count, as of the search and text (as one hash); and the selected match's
    /// index (0 for none), as of the selection's start.
    counted: (u64, usize, (usize, usize)),
}

/// A code editor's state ([`Ui::code_editor`]): the text and the editing state. Kept by the
/// app, one per editor, as a [`Table`](crate::Table) is.
///
/// ```
/// use taut::{CodeEditor, Syntax};
/// let mut code = CodeEditor::new("fn main() {}\n", &Syntax::RUST);
/// code.wrap = true; // long lines go on to the next row, in place of scrolling sideways
/// assert_eq!(code.text(), "fn main() {}\n");
/// assert_eq!(code.cursor(), (1, 1)); // line and column of the cursor, counted from 1
/// ```
pub struct CodeEditor {
    /// Highlighting: [`Syntax::RUST`], or the app's own; [`Syntax::PLAIN`] highlights nothing.
    pub syntax: &'static Syntax,
    /// Wraps long lines instead of scrolling sideways.
    pub wrap: bool,
    /// Tab width in columns; also the indent width.
    pub tab_width: usize,
    /// Tab indents with a tab character instead of spaces.
    pub hard_tabs: bool,
    /// Paints vertical 1px indentation guides at each `tab_width` stop inside leading whitespace.
    pub show_indent_guides: bool,
    /// Skips the built-in right-click edit context menu so the app can attach its own via
    /// [`Ui::context_menu_with`].
    pub suppress_context_menu: bool,
    rope: Rope,
    /// Lazy flat copy populated only when a caller asks for [`CodeEditor::text`].
    flat: OnceLock<String>,
    /// Each line's width in columns; and the widest, once computed since the last change.
    widths: Vec<u32>,
    widest: Option<u32>,
    /// The text uses CRLF line ends.
    returns: bool,
    /// Each line's start state, for highlighting (see `open_at`): correct for lines before
    /// `sure`; and for those before `kept`, from the first line after `edited` whose recomputed
    /// start state matches the old one.
    states: Vec<u8>,
    sure: usize,
    kept: usize,
    edited: usize,
    /// For wrapping, each line's row count at `wrapped_at` columns (0: no wrapping). And where
    /// lines wrap or fold, each line's first row, and the total row count after the last line;
    /// empty when each line is one row.
    wraps: Vec<u16>,
    wrapped_at: u32,
    tops: Vec<u32>,
    tops_stale: bool,
    /// Folded line ranges: first and last line of each, in order. (The line before the first
    /// stands for them.)
    folds: Vec<[u32; 2]>,
    /// The cursors, the primary first.
    sels: Vec<Sel>,
    changes: Vec<Change>,
    /// How many of the last changes are undone now.
    undone: usize,
    /// Counts every change to the text.
    version: u64,
    /// The tab width and rules all of the above was computed with (the app may change them).
    made_for: (usize, Syntax),
    finding: Finding,
    /// The go-to-line bar, if open: its text, and whether focus goes to it when next described.
    going: Option<(String, bool)>,
    /// For the box: its id, and its measuring id; its room (width and height); when its cursor
    /// last moved (it blinks from then); whether to scroll the primary cursor into view; the
    /// pointer's click count; and that Escape had nothing to do, so Tab moves on.
    id: Id,
    measured: Id,
    view: [f32; 2],
    moved: Duration,
    reveal: bool,
    reveal_center: bool,
    clicks: u8,
    escaped: bool,
    /// Zero-based first visible line from the last frame.
    top_visible_line: usize,
    /// Width of the line-number gutter in logical units from the last frame.
    gutter_width: f32,
    /// Document byte offset currently hovered over the text area, if any.
    hovered_byte: Option<usize>,
    /// Zero-based line of the most recent non-fold left-click in the gutter, consumed by
    /// [`CodeEditor::take_gutter_click`].
    clicked_gutter: Option<usize>,
    /// Current pointer press originated in a non-selecting gutter zone (fold chevron or
    /// breakpoint margin), so subsequent drag frames do not disturb selection.
    gutter_press: bool,
    /// Per-frame active vertical indent guide `(column, first_line, last_line)`.
    active_guide: Option<(u32, usize, usize)>,
    /// The bracket pair at the primary cursor, as of a version and position.
    paired: (u64, usize, Option<[usize; 2]>),
    /// The last highlighted line's pieces, which line, and as of which version.
    pieces: Vec<(usize, TokenKind)>,
    coloured: (u64, usize),
    /// The language its comments and strings are spell-checked in this run, where the app asked
    /// (see `spell`); and its comments and strings (byte ranges) as found for a version, with that
    /// finding's number (see `FINDINGS`).
    checked_in: Option<usize>,
    comments_and_strings: (u64, u64, Vec<Range<usize>>),
    /// Pluggable semantic highlight tokens, sorted by `(line, start, end)`.
    semantic_tokens: Vec<SemanticToken>,
    /// Diagnostics with wavy underlines and hover messages, sorted by `(line, start, end)`.
    diagnostics: Vec<Diagnostic>,
    /// Index into `diagnostics` currently under the pointer, and its window rect for its tooltip.
    hovered_diag: Option<usize>,
    hovered_diag_rect: Rect,
    /// Inline inlay hints, sorted by `(line, col)`.
    inlay_hints: Vec<InlayHint>,
    /// Active inline ghost completion: `(line, byte_col, text)`.
    ghost: Option<(usize, usize, String)>,
    /// Gutter markers (git diff bars and breakpoint dots), sorted by `(line, dot)`.
    gutter_marks: Vec<GutterMark>,
    /// Incremental edits queued since the last [`CodeEditor::take_edits`] call (bounded so apps
    /// that never drain edits do not accumulate memory).
    pending_edits: Vec<CodeEdit>,
    /// Whether edits were dropped since the last [`CodeEditor::take_edits`] or
    /// [`CodeEditor::set_text`] call because `pending_edits` reached `MAX_PENDING_EDITS`.
    edits_overflowed: bool,
    /// Last painted window-coordinate rectangle of the primary cursor (`Rect::EMPTY` if off-screen).
    cursor_rect: Rect,
}

impl std::fmt::Debug for CodeEditor {
    /// Its length in bytes and lines, and its settings; not the text.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodeEditor")
            .field("bytes", &self.rope.len_bytes())
            .field("lines", &self.rope.len_lines())
            .field("wrap", &self.wrap)
            .field("tab_width", &self.tab_width)
            .field("hard_tabs", &self.hard_tabs)
            .field("show_indent_guides", &self.show_indent_guides)
            .field("suppress_context_menu", &self.suppress_context_menu)
            .finish_non_exhaustive()
    }
}

impl Default for CodeEditor {
    fn default() -> Self {
        CodeEditor::new("", &Syntax::PLAIN)
    }
}

impl CodeEditor {
    /// The text to edit, and its highlighting rules.
    pub fn new(text: impl Into<String>, rules: &'static Syntax) -> CodeEditor {
        let mut code = CodeEditor {
            syntax: rules,
            wrap: false,
            tab_width: 4,
            hard_tabs: false,
            show_indent_guides: false,
            suppress_context_menu: false,
            rope: Rope::from(text.into()),
            flat: OnceLock::new(),
            widths: Vec::new(),
            widest: None,
            returns: false,
            states: Vec::new(),
            sure: 1,
            kept: 1,
            edited: 0,
            wraps: Vec::new(),
            wrapped_at: 0,
            tops: Vec::new(),
            tops_stale: false,
            folds: Vec::new(),
            sels: vec![Sel::at(0)],
            changes: Vec::new(),
            undone: 0,
            version: 0,
            made_for: (4, *rules),
            finding: Finding::default(),
            going: None,
            id: 0,
            measured: 0,
            view: [0.0; 2],
            moved: Duration::ZERO,
            reveal: false,
            reveal_center: false,
            clicks: 1,
            escaped: false,
            top_visible_line: 0,
            gutter_width: 0.0,
            hovered_byte: None,
            clicked_gutter: None,
            gutter_press: false,
            active_guide: None,
            paired: (u64::MAX, 0, None),
            pieces: Vec::new(),
            coloured: (u64::MAX, 0),
            checked_in: None,
            comments_and_strings: (u64::MAX, 0, Vec::new()),
            semantic_tokens: Vec::new(),
            diagnostics: Vec::new(),
            hovered_diag: None,
            hovered_diag_rect: Rect::EMPTY,
            inlay_hints: Vec::new(),
            ghost: None,
            gutter_marks: Vec::new(),
            pending_edits: Vec::new(),
            edits_overflowed: false,
            cursor_rect: Rect::EMPTY,
        };
        code.index();
        code
    }

    /// The current text, materialized lazily on demand and cached until the next edit.
    pub fn text(&self) -> &str {
        self.flat.get_or_init(|| self.rope.text()).as_str()
    }
    /// Total length of the text in UTF-8 bytes.
    pub fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }
    /// Total number of lines in the document (always at least 1).
    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }
    /// Monotonic edit version counter, incremented on every text mutation (including [`set_text`](Self::set_text),
    /// typing, [`replace_range`](Self::replace_range), [`apply_edits`](Self::apply_edits), and undo/redo).
    pub fn version(&self) -> u64 {
        self.version
    }
    /// Drains all incremental text edits recorded since the last call, in application order,
    /// ready to forward to LSP `textDocument/didChange`. Also resets [`edits_overflowed`](Self::edits_overflowed)
    /// to `false`; check [`edits_overflowed`](Self::edits_overflowed) before draining to know
    /// whether a full-document resync is needed.
    pub fn take_edits(&mut self) -> Vec<CodeEdit> {
        self.edits_overflowed = false;
        std::mem::take(&mut self.pending_edits)
    }
    /// Returns `true` if incremental edits were dropped since the last [`take_edits`](Self::take_edits)
    /// or [`set_text`](Self::set_text) call because the pending queue exceeded its capacity.
    /// When `true`, an LSP client should send a full-document sync instead of relying on
    /// [`take_edits`](Self::take_edits).
    pub fn edits_overflowed(&self) -> bool {
        self.edits_overflowed
    }
    /// Replaces UTF-8 byte `range` with `text` as a single undoable edit, keeping cursors and
    /// selections in sync. Out-of-bounds or mid-character offsets clamp down to valid boundaries.
    pub fn replace_range(&mut self, range: Range<usize>, text: impl Into<String>) {
        let (start, end) = (self.clamp_boundary(range.start), self.clamp_boundary(range.end));
        let (lo, hi) = (start.min(end), start.max(end));
        self.change(vec![(lo..hi, text.into())], None, false);
    }
    /// Applies a batch of programmatic `(range, text)` replacements (LSP formatting, quick-fixes,
    /// code actions, or AI patches) as a single atomic undo step. Ranges are clamped to UTF-8
    /// boundaries, sorted, and overlapping trailing ranges are skipped.
    pub fn apply_edits(&mut self, edits: &[(Range<usize>, String)]) {
        let mut clean: Vec<(Range<usize>, String)> = edits
            .iter()
            .map(|(range, with)| {
                let (a, b) = (self.clamp_boundary(range.start), self.clamp_boundary(range.end));
                (a.min(b)..a.max(b), with.clone())
            })
            .collect();
        in_order(&mut clean, |(range, _)| range.start);
        let (mut kept, mut last_end) = (Vec::with_capacity(clean.len()), 0usize);
        for (nth, (range, with)) in clean.into_iter().enumerate() {
            if nth == 0 || range.start >= last_end {
                last_end = range.end;
                kept.push((range, with));
            }
        }
        self.change(kept, None, false);
    }
    /// Primary cursor's byte offset in the document.
    pub fn cursor_byte(&self) -> usize {
        self.sels[0].cursor
    }
    /// Primary cursor's sorted byte selection range (`start..end`; empty when nothing is selected).
    pub fn selection(&self) -> Range<usize> {
        self.sels[0].range()
    }
    /// Text currently selected by the primary cursor (borrows directly from the rope when possible).
    pub fn selected_text(&self) -> Cow<'_, str> {
        self.rope.slice(self.sels[0].range())
    }
    /// Moves the primary cursor to UTF-8 `byte` (clamped to a valid char boundary), clears any
    /// selection, unfolds if hidden, and scrolls it into view on the next frame.
    pub fn set_cursor(&mut self, byte: usize) {
        let at = self.clamp_boundary(byte);
        self.set_selection(at, at);
    }
    /// Sets the primary selection from `anchor` to `cursor` (both clamped to valid UTF-8 char
    /// boundaries), unfolds if hidden, and scrolls the cursor into view on the next frame.
    pub fn set_selection(&mut self, anchor: usize, cursor: usize) {
        let (anchor, cursor) = (self.clamp_boundary(anchor), self.clamp_boundary(cursor));
        self.sels = vec![Sel { cursor, anchor, column: None }];
        self.ghost = None;
        self.unfold_cursors();
        self.reveal = true;
    }
    /// Window-coordinate rectangle of the primary cursor from the last layout/paint, or
    /// [`Rect::EMPTY`] when scrolled off-screen (ideal for anchoring autocomplete or hover popups).
    pub fn cursor_rect(&self) -> Rect {
        self.cursor_rect
    }
    /// Clamps `byte` down to the nearest valid UTF-8 character boundary within the document.
    fn clamp_boundary(&self, byte: usize) -> usize {
        let mut at = byte.min(self.rope.len_bytes());
        while at > 0 && !self.rope.is_char_boundary(at) {
            at -= 1;
        }
        at
    }
    /// Zero-based `line` without its trailing `\n` or `\r\n`, borrowing when it lies inside one chunk.
    pub fn line_text(&self, line: usize) -> Cow<'_, str> {
        match self.rope.line(line) {
            Cow::Borrowed(text) => Cow::Borrowed(text.strip_suffix('\r').unwrap_or(text)),
            Cow::Owned(mut text) => {
                text.truncate(text.len() - usize::from(text.ends_with('\r')));
                Cow::Owned(text)
            }
        }
    }
    /// Converts a UTF-8 byte offset into a document-wide UTF-16 code-unit offset (for LSP).
    pub fn byte_to_utf16(&self, byte: usize) -> usize {
        self.rope.byte_to_utf16(byte)
    }
    /// Converts a document-wide UTF-16 code-unit offset into a UTF-8 byte offset (for LSP).
    pub fn utf16_to_byte(&self, utf16: usize) -> usize {
        self.rope.utf16_to_byte(utf16)
    }
    /// Converts a zero-based `(line, utf16_col)` LSP position into a UTF-8 byte offset, clamped to the line.
    pub fn line_col_to_byte(&self, line: usize, utf16_col: usize) -> usize {
        self.rope.line_col_to_byte(line, utf16_col)
    }
    /// Converts a UTF-8 byte offset into a zero-based `(line, utf16_col)` LSP position.
    pub fn byte_to_line_col(&self, byte: usize) -> (usize, usize) {
        self.rope.byte_to_line_col(byte)
    }
    /// Replaces all the text: the undo history is cleared and the cursor goes to the start.
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.rope = Rope::from(text.into());
        self.flat.take();
        (self.sels, self.undone, self.version, self.hovered_diag) = (vec![Sel::at(0)], 0, self.version + 1, None);
        self.changes.clear();
        self.pending_edits.clear();
        self.edits_overflowed = false;
        self.cursor_rect = Rect::EMPTY;
        (self.reveal_center, self.top_visible_line, self.hovered_byte, self.clicked_gutter, self.gutter_press) = (false, 0, None, None, false);
        self.index();
    }
    /// The primary cursor's line and column, both from 1 (column in characters).
    pub fn cursor(&self) -> (usize, usize) {
        let at = self.sels[0].cursor;
        let line = self.line_of(at);
        let start = self.rope.line_to_byte(line);
        (line + 1, self.rope.slice(start..at).chars().count() + 1)
    }
    /// Puts the cursor at the start of a line (from 1), to be scrolled into view.
    pub fn go_to_line(&mut self, line: usize) {
        let line = line.clamp(1, self.rope.len_lines()) - 1;
        let (start, end) = self.line_ends(line);
        let indent = indent_len(&self.rope.slice(start..end));
        self.sels = vec![Sel::at(start + indent)];
        self.unfold_cursors();
        (self.reveal, self.reveal_center) = (true, false);
    }
    /// Puts the cursor at the start of a line (from 1), unfolded and scrolled near the upper
    /// third of the viewport on the next frame.
    pub fn go_to_line_centered(&mut self, line: usize) {
        self.go_to_line(line);
        self.reveal_center = true;
    }
    /// Schedules the primary cursor to be scrolled near the upper third of the viewport on the
    /// next frame.
    pub fn reveal_centered(&mut self) {
        (self.reveal, self.reveal_center) = (true, true);
    }

    // ---- multi-cursor, folding & viewport inspection ----

    /// Number of active cursors (always at least 1).
    pub fn cursor_count(&self) -> usize {
        self.sels.len()
    }
    /// All active selection ranges (`start..end`, empty for carets without a selection), with the
    /// primary cursor first.
    pub fn selections(&self) -> Vec<Range<usize>> {
        self.sels.iter().map(Sel::range).collect()
    }
    /// Adds a cursor one row above the topmost cursor at the primary cursor's column. Returns
    /// `true` if a new cursor was added.
    pub fn add_cursor_above(&mut self) -> bool {
        self.add_cursor_dir(true)
    }
    /// Adds a cursor one row below the bottommost cursor at the primary cursor's column. Returns
    /// `true` if a new cursor was added.
    pub fn add_cursor_below(&mut self) -> bool {
        self.add_cursor_dir(false)
    }
    /// Selects the word under the primary cursor if nothing is selected, otherwise adds a cursor
    /// selecting the next matching occurrence (wrapping around the document), matching `Ctrl+D`.
    /// Returns `true` if the selection or cursor count changed.
    pub fn add_next_occurrence(&mut self) -> bool {
        let picked = self.sels[0].range();
        if picked.is_empty() {
            return self.select_word_at_primary();
        }
        let needle = self.rope.slice(picked).into_owned();
        let after = self.sels.last().map_or(0, |sel| sel.range().end);
        let len = self.rope.len_bytes();
        let Some(found) = self.next_unselected(&needle, after, len).or_else(|| self.next_unselected(&needle, 0, len)) else {
            return false;
        };
        let forward = self.sels[0].cursor >= self.sels[0].anchor;
        let (anchor, cursor) = if forward { (found.start, found.end) } else { (found.end, found.start) };
        self.sels.push(Sel { cursor, anchor, column: None });
        self.ghost = None;
        self.unfold_cursors();
        self.reveal = true;
        true
    }
    /// Drops all secondary cursors, leaving only the primary cursor.
    pub fn clear_extra_cursors(&mut self) {
        self.sels.truncate(1);
    }

    /// Toggles folding of the block starting at zero-based `line`. Returns `true` if `line`
    /// started a foldable (or already folded) block.
    pub fn toggle_fold(&mut self, line: usize) -> bool {
        line < self.rope.len_lines() && self.fold(line)
    }
    /// Toggles folding at the primary cursor's line, or folds the innermost enclosing foldable
    /// block containing the cursor. Returns `true` if fold state changed.
    pub fn toggle_fold_at_cursor(&mut self) -> bool {
        let line = self.line_of(self.sels[0].cursor);
        self.fold(line) || self.fold_around(line)
    }
    /// Folds every top-level foldable block in the document without nesting inside already-folded
    /// spans.
    pub fn fold_all(&mut self) {
        let (lines, mut line) = (self.rope.len_lines(), 0);
        while line < lines {
            let Some(last) = self.block(line) else {
                line += 1;
                continue;
            };
            if !self.is_folded(line) {
                self.fold(line);
            }
            line = last + 1;
        }
    }
    /// Unfolds every folded block in the document.
    pub fn unfold_all(&mut self) {
        if !self.folds.is_empty() {
            self.folds.clear();
            self.tops_stale = true;
        }
    }
    /// Number of currently folded blocks.
    pub fn folded_count(&self) -> usize {
        self.folds.len()
    }
    /// Whether zero-based `line` is the standing header line of a currently folded block.
    pub fn is_folded(&self, line: usize) -> bool {
        line.checked_add(1).is_some_and(|next| self.folds.iter().any(|run| run[0] as usize == next))
    }

    /// Zero-based line at the top of the viewport from the last frame.
    pub fn top_visible_line(&self) -> usize {
        self.top_visible_line
    }
    /// Width of the line-number gutter in logical units from the last frame (`0.0` before the
    /// first frame).
    pub fn gutter_width(&self) -> f32 {
        self.gutter_width
    }
    /// UTF-8 document byte offset currently hovered over the text area, or `None` when not
    /// hovered or while over the gutter.
    pub fn hovered_byte(&self) -> Option<usize> {
        self.hovered_byte
    }
    /// Returns and clears the zero-based line number of the most recent left-click in the gutter
    /// (excluding fold-chevron toggles), if any.
    pub fn take_gutter_click(&mut self) -> Option<usize> {
        self.clicked_gutter.take()
    }
    /// Highlights all matches of `query` natively without opening the built-in find bar (for
    /// apps providing a custom find bar). Passing an empty `query` clears the highlight.
    pub fn set_highlight_query(&mut self, query: impl Into<String>, case_sensitive: bool, whole_word: bool) {
        let query = query.into();
        self.finding.external_highlight = !query.is_empty();
        self.finding.words = query;
        self.finding.case = case_sensitive;
        self.finding.whole = whole_word;
    }
    /// Clears any external match highlight set by [`set_highlight_query`](Self::set_highlight_query).
    pub fn clear_highlight_query(&mut self) {
        if self.finding.external_highlight {
            self.finding.external_highlight = false;
            if !self.finding.open {
                self.finding.words.clear();
            }
        }
    }

    // ---- IDE overlays ----

    /// Sets semantic highlight tokens, overlaid on top of [`Syntax`] colours for visible lines.
    pub fn set_semantic_tokens(&mut self, mut tokens: Vec<SemanticToken>) {
        tokens.sort_by_key(|token| (token.line, token.start, token.end));
        self.semantic_tokens = tokens;
    }
    /// Clears all semantic highlight tokens.
    pub fn clear_semantic_tokens(&mut self) {
        self.semantic_tokens.clear();
    }
    /// Semantic tokens on `line`, in O(log N) via binary search; empty immediately when unused.
    fn tokens_on(&self, line: usize) -> &[SemanticToken] {
        if self.semantic_tokens.is_empty() {
            return &[];
        }
        let from = self.semantic_tokens.partition_point(|token| token.line < line);
        let to = from + self.semantic_tokens[from..].partition_point(|token| token.line == line);
        &self.semantic_tokens[from..to]
    }

    /// Sets diagnostics drawn as wavy underlines on visible lines, with hover tooltips.
    pub fn set_diagnostics(&mut self, mut diagnostics: Vec<Diagnostic>) {
        diagnostics.sort_by_key(|diag| (diag.line, diag.start, diag.end));
        (self.diagnostics, self.hovered_diag) = (diagnostics, None);
    }
    /// Clears all diagnostics.
    pub fn clear_diagnostics(&mut self) {
        self.diagnostics.clear();
        self.hovered_diag = None;
    }
    /// The diagnostic currently hovered by the pointer, if any.
    pub fn hovered_diagnostic(&self) -> Option<&Diagnostic> {
        self.hovered_diag.and_then(|at| self.diagnostics.get(at))
    }
    /// Index range of diagnostics on `line`, in O(log N).
    fn diag_range(&self, line: usize) -> Range<usize> {
        if self.diagnostics.is_empty() {
            return 0..0;
        }
        let from = self.diagnostics.partition_point(|diag| diag.line < line);
        let to = from + self.diagnostics[from..].partition_point(|diag| diag.line == line);
        from..to
    }

    /// Sets inline inlay hints drawn on visible lines.
    pub fn set_inlay_hints(&mut self, mut hints: Vec<InlayHint>) {
        hints.sort_by_key(|hint| (hint.line, hint.col));
        self.inlay_hints = hints;
    }
    /// Clears all inline inlay hints.
    pub fn clear_inlay_hints(&mut self) {
        self.inlay_hints.clear();
    }
    /// Inlay hints on `line`, in O(log N); empty immediately when unused.
    fn hints_on(&self, line: usize) -> &[InlayHint] {
        if self.inlay_hints.is_empty() {
            return &[];
        }
        let from = self.inlay_hints.partition_point(|hint| hint.line < line);
        let to = from + self.inlay_hints[from..].partition_point(|hint| hint.line == line);
        &self.inlay_hints[from..to]
    }

    /// Sets faint inline ghost completion text at zero-based `line` and UTF-8 byte `col`.
    /// Pressing `Tab` while the primary cursor is at `(line, col)` with no selection inserts it
    /// and clears the ghost text.
    pub fn set_ghost_text(&mut self, line: usize, col: usize, text: impl Into<String>) {
        let text = text.into();
        self.ghost = if text.is_empty() { None } else { Some((line, col, text)) };
    }
    /// Clears any active ghost completion text.
    pub fn clear_ghost_text(&mut self) {
        self.ghost = None;
    }
    /// The active ghost completion text, as `(line, byte_col, text)`, if any.
    pub fn ghost_text(&self) -> Option<(usize, usize, &str)> {
        self.ghost.as_ref().map(|(line, col, text)| (*line, *col, text.as_str()))
    }
    /// Whether active ghost text sits on `line`.
    fn ghost_on(&self, line: usize) -> bool {
        self.ghost.as_ref().is_some_and(|(g_line, ..)| *g_line == line)
    }
    /// Accepts active ghost text if the primary cursor is at its `(line, col)` with no selection.
    fn accept_ghost(&mut self) -> bool {
        let Some((line, col, _)) = self.ghost.as_ref() else { return false };
        let sel = self.sels[0];
        if !sel.range().is_empty() || *line >= self.rope.len_lines() || self.line_of(sel.cursor) != *line || sel.cursor - self.rope.line_to_byte(*line) != *col {
            return false;
        }
        let Some((_, _, text)) = self.ghost.take() else { return false };
        let with = text.replace("\r\n", "\n").replace('\r', "\n");
        let with = if self.returns { with.replace('\n', "\r\n") } else { with };
        let caret = with.len();
        self.change(vec![(sel.cursor..sel.cursor, with)], Some(vec![Sel::at(caret)]), false);
        true
    }
    /// Tab: accepts active ghost text at the cursor, else indents as usual.
    fn tab(&mut self) {
        if !self.accept_ghost() {
            self.indent();
        }
    }

    /// Sets gutter markers (git diff bars and breakpoint dots) drawn on visible lines.
    pub fn set_gutter_marks(&mut self, mut marks: Vec<GutterMark>) {
        marks.sort_by_key(|mark| (mark.line, mark.dot));
        self.gutter_marks = marks;
    }
    /// Clears all gutter markers.
    pub fn clear_gutter_marks(&mut self) {
        self.gutter_marks.clear();
    }
    /// Gutter markers on `line`, in O(log N); empty immediately when unused.
    fn gutter_marks_on(&self, line: usize) -> &[GutterMark] {
        if self.gutter_marks.is_empty() {
            return &[];
        }
        let from = self.gutter_marks.partition_point(|mark| mark.line < line);
        let to = from + self.gutter_marks[from..].partition_point(|mark| mark.line == line);
        &self.gutter_marks[from..to]
    }

    // ---- the lines ----

    /// Indexes every line's width from scratch: for a new text, or after a change too large to
    /// patch line by line.
    fn index(&mut self) {
        self.widths.clear();
        let lines = self.rope.len_lines();
        self.widths.reserve(lines);
        let tab = self.tab_width.max(1) as u32;
        let mut returns = false;
        self.rope.for_each_line_from(0, |idx, raw| {
            if idx == 0 && lines > 1 {
                returns = raw.ends_with('\r');
            }
            self.widths.push(columns(raw.strip_suffix('\r').unwrap_or(raw), 0, tab));
            true
        });
        self.returns = returns;
        self.states.clear();
        self.states.resize(lines, 0);
        (self.sure, self.kept, self.edited, self.widest) = (1, 1, 0, None);
        (self.made_for, self.wrapped_at, self.tops_stale) = ((self.tab_width, *self.syntax), 0, true);
        self.folds.clear();
        self.wraps.clear();
    }

    /// The line containing byte `at`.
    fn line_of(&self, at: usize) -> usize {
        self.rope.byte_to_line(at)
    }
    /// Line `line`'s start and end (before its line end).
    fn line_ends(&self, line: usize) -> (usize, usize) {
        self.rope.line_ends_no_cr(line)
    }

    /// Re-indexes line widths and per-line state after lines `first..=last` became `new` lines.
    fn relines(&mut self, first: usize, last: usize, new: usize) {
        let tab = self.tab_width.max(1) as u32;
        if first == last && new == 1 {
            let new_w = columns(&self.line_text(first), 0, tab);
            let old_w = self.widths[first];
            self.widths[first] = new_w;
            self.update_widest_single(old_w, new_w);
            self.relined_single(first);
            return;
        }
        let mut found = Vec::with_capacity(new);
        self.rope.for_each_line_from(first, |idx, raw| {
            found.push(columns(raw.strip_suffix('\r').unwrap_or(raw), 0, tab));
            idx + 1 < first + new
        });
        self.update_widest_range(first..=last, &found);
        self.widths.splice(first..=last, found);
        self.relined(first, last, new);
    }

    /// Updates cached `self.widest` in O(1) after a single line changed from `old_w` to `new_w`.
    fn update_widest_single(&mut self, old_w: u32, new_w: u32) {
        let Some(max_w) = self.widest else { return };
        if new_w >= max_w {
            self.widest = Some(new_w);
        } else if old_w >= max_w {
            self.widest = None;
        }
    }

    /// Updates cached `self.widest` after replacing lines `replaced` with widths `added`.
    fn update_widest_range(&mut self, replaced: std::ops::RangeInclusive<usize>, added: &[u32]) {
        let Some(max_w) = self.widest else { return };
        let added_max = added.iter().copied().max().unwrap_or(0);
        if added_max >= max_w {
            self.widest = Some(added_max);
        } else if self.widths[replaced].iter().any(|&w| w >= max_w) {
            self.widest = None;
        }
    }

    /// O(1) per-line state update when a single line `line` was edited without changing line count.
    fn relined_single(&mut self, line: usize) {
        self.edited = if self.sure > self.edited { line } else { self.edited.max(line) };
        self.kept = if self.kept > line + 1 { self.kept } else { self.kept.min(line + 1) };
        self.sure = self.sure.min(line + 1);
        if self.wrapped_at > 0 {
            let rows = self.rows_of(line);
            if self.wraps[line] != rows {
                self.wraps[line] = rows;
                self.tops_stale = true;
            }
        }
        if !self.folds.is_empty() {
            let before = self.folds.len();
            self.folds.retain(|fold| (fold[1] as usize) < line || fold[0] as usize > line + 1);
            self.tops_stale |= self.folds.len() != before;
        }
    }

    /// Patches the per-line state after lines `first` to `last` became `new` lines.
    fn relined(&mut self, first: usize, last: usize, new: usize) {
        let shift = new as isize - (last + 1 - first) as isize;
        let along = |line: usize| if line > last { line.saturating_add_signed(shift) } else { line };
        self.states.splice(first + 1..=last, std::iter::repeat_n(0, new - 1));
        // Start states are correct up to the first touched line; after the touched lines they
        // may well match again.
        self.edited = if self.sure > self.edited { first + new - 1 } else { along(self.edited).max(first + new - 1) };
        self.kept = if self.kept > last + 1 { along(self.kept) } else { self.kept.min(first + 1) };
        self.sure = self.sure.min(first + 1);
        if self.wrapped_at > 0 {
            let rows: Vec<u16> = (first..first + new).map(|line| self.rows_of(line)).collect();
            self.wraps.splice(first..=last, rows);
        }
        // A fold whose lines, or whose standing line, were touched is unfolded.
        self.folds.retain(|fold| (fold[1] as usize) < first || fold[0] as usize > last + 1);
        for fold in &mut self.folds {
            *fold = fold.map(|line| along(line as usize) as u32);
        }
        self.tops_stale = true;
    }

    /// Line `line`'s row count when wrapping at `wrapped_at` columns.
    fn rows_of(&self, line: usize) -> u16 {
        let text = self.line_text(line);
        Breaks::new(&text, self.wrapped_at, self.tab_width.max(1) as u32).count().saturating_add(1).min(u16::MAX as usize) as u16
    }

    /// Syncs the per-line state with the app's settings, which may have changed: tab width,
    /// rules, and wrapping at `width` columns.
    fn fit(&mut self, width: u32) {
        if self.made_for.0 != self.tab_width {
            self.index();
        }
        if self.made_for.1 != *self.syntax {
            (self.made_for.1, self.sure, self.kept, self.coloured) = (*self.syntax, 1, 1, (u64::MAX, 0));
            self.comments_and_strings.0 = u64::MAX;
        }
        let wrap = if self.wrap { width.max(8) } else { 0 };
        if wrap == self.wrapped_at {
            return;
        }
        (self.wrapped_at, self.tops_stale) = (wrap, true);
        self.wraps.clear();
        if wrap > 0 {
            let tab = self.tab_width.max(1) as u32;
            self.wraps.reserve(self.rope.len_lines());
            self.rope.for_each_line_from(0, |_, raw| {
                let text = raw.strip_suffix('\r').unwrap_or(raw);
                self.wraps.push(Breaks::new(text, wrap, tab).count().saturating_add(1).min(u16::MAX as usize) as u16);
                true
            });
        }
    }

    /// The widest line, in columns.
    fn widest(&mut self) -> u32 {
        let widths = &self.widths;
        *self.widest.get_or_insert_with(|| widths.iter().copied().max().unwrap_or(0))
    }

    // ---- rows: what the box shows of the lines ----

    /// Recomputes each line's first row, where it differs from its line number.
    fn tops(&mut self) {
        if !std::mem::take(&mut self.tops_stale) {
            return;
        }
        self.tops.clear();
        if self.wraps.is_empty() && self.folds.is_empty() {
            return;
        }
        let (mut top, mut fold) = (0u32, 0);
        for line in 0..self.rope.len_lines() {
            self.tops.push(top);
            fold += self.folds.get(fold).is_some_and(|run| run[1] < line as u32) as usize;
            let hidden = self.folds.get(fold).is_some_and(|run| run[0] <= line as u32);
            top += if hidden { 0 } else { self.wraps.get(line).map_or(1, |rows| *rows as u32) };
        }
        self.tops.push(top);
    }
    /// The row count.
    fn row_count(&self) -> usize {
        self.tops.last().map_or(self.rope.len_lines(), |rows| *rows as usize)
    }
    /// The row line `line` starts at.
    fn top_of(&self, line: usize) -> usize {
        self.tops.get(line).map_or(line, |top| *top as usize)
    }
    /// The line of row `row`.
    fn line_at(&self, row: usize) -> usize {
        let last = self.rope.len_lines() - 1;
        match self.tops.is_empty() {
            true => row.min(last),
            false => self.tops.partition_point(|top| *top as usize <= row).saturating_sub(1).min(last),
        }
    }
    /// Row `row`: its line, its byte range, and its start column.
    fn row_span(&self, row: usize) -> (usize, usize, usize, u32) {
        let line = self.line_at(row);
        let (start, end) = self.line_ends(line);
        if self.wraps.is_empty() {
            return (line, start, end, 0);
        }
        let part = row.saturating_sub(self.top_of(line));
        let line_text = self.rope.slice(start..end);
        let mut breaks = Breaks::new(&line_text, self.wrapped_at, self.tab_width.max(1) as u32);
        let from = if part == 0 { (0, 0) } else { breaks.nth(part - 1).unwrap_or((end - start, 0)) };
        let to = breaks.next().map_or(end, |next| start + next.0);
        (line, start + from.0, to, from.1)
    }
    /// The row byte `at` shows in, and its column within that row.
    fn place(&self, at: usize) -> (usize, u32) {
        let line = self.line_of(at);
        let (start, end) = self.line_ends(line);
        let tab = self.tab_width.max(1) as u32;
        let column = columns(&self.rope.slice(start..at), 0, tab);
        if self.wraps.is_empty() {
            return (self.top_of(line), column);
        }
        let line_text = self.rope.slice(start..end);
        let before = Breaks::new(&line_text, self.wrapped_at, tab).take_while(|(byte, _)| start + byte <= at);
        let (part, from) = before.fold((0, 0), |(part, _), (_, from)| (part + 1, from));
        (self.top_of(line) + part, column - from)
    }
    /// The position in row `row` at `column`, or the row's end. (A row a line wraps after ends
    /// before its last character: the position after it is the next row's.)
    fn at_column(&self, row: usize, column: u32) -> usize {
        let (line, from, to, start) = self.row_span(row);
        let last = to == self.line_ends(line).1;
        let span = self.rope.slice(from..to);
        let (mut at, mut went, tab) = (from, start, self.tab_width.max(1) as u32);
        while at < to {
            let next = at + cluster(&span[at - from..]);
            went += columns(&span[at - from..next - from], went, tab);
            if went > start + column || next == to && !last {
                break;
            }
            at = next;
        }
        at
    }

    // ---- folding ----

    /// A line's indent depth in columns; `None` for a blank line.
    fn depth(&self, line: usize) -> Option<u32> {
        let text = self.line_text(line);
        let indent = indent_len(&text);
        (indent < text.len()).then(|| columns(&text[..indent], 0, self.tab_width.max(1) as u32))
    }
    /// Visual leading indentation column of `line`, inheriting from the nearest non-blank line
    /// within 16 lines when `line` is blank.
    fn indent_for_guides(&self, line: usize) -> u32 {
        if let Some(depth) = self.depth(line) {
            return depth;
        }
        let lines = self.rope.len_lines();
        let above = (line.saturating_sub(16)..line).rev().find_map(|idx| self.depth(idx));
        let below = (line + 1..(line + 17).min(lines)).find_map(|idx| self.depth(idx));
        match (above, below) {
            (Some(a), Some(b)) => a.max(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => 0,
        }
    }
    /// Active vertical indent guide `(column, first_line, last_line)` enclosing `line` within
    /// `[vis_start, vis_end]`, if any.
    fn active_indent_guide(&self, line: usize, vis_start: usize, vis_end: usize) -> Option<(u32, usize, usize)> {
        let tab = self.tab_width.max(1) as u32;
        let indent = self.indent_for_guides(line);
        if indent >= tab
            && let Some(last) = self.block(line)
        {
            return Some(((indent / tab) * tab, line + 1, last));
        }
        if indent <= tab {
            return None;
        }
        let col = ((indent - 1) / tab) * tab;
        let up_limit = vis_start.min(line).max(line.saturating_sub(256));
        let start = (up_limit..line).rev().find(|&idx| self.depth(idx).is_some_and(|d| d <= col)).map_or(up_limit, |idx| idx + 1);
        let down_limit = vis_end.max(line).min(self.rope.len_lines().saturating_sub(1)).min(line.saturating_add(256));
        let end = (line + 1..=down_limit).find(|&idx| self.depth(idx).is_some_and(|d| d <= col)).map_or(down_limit, |idx| idx.saturating_sub(1));
        Some((col, start, end))
    }
    /// The last line of the block line `line` starts, if it starts one: the following lines
    /// indented further, up to the last non-blank one. (The next non-blank line is searched
    /// only a few lines on.)
    fn block(&self, line: usize) -> Option<usize> {
        let lines = self.rope.len_lines();
        let depth = self.depth(line)?;
        let next = (line + 1..lines.min(line + 64)).find_map(|next| self.depth(next).map(|deeper| (next, deeper)))?;
        if next.1 <= depth {
            return None;
        }
        let after = (next.0..lines).find(|later| self.depth(*later).is_some_and(|deeper| deeper <= depth)).unwrap_or(lines);
        (line + 1..after).rev().find(|inside| self.depth(*inside).is_some())
    }
    /// Folds the block line `line` starts (with any folds inside), or unfolds it if folded.
    /// Returns whether there was such a block.
    fn fold(&mut self, line: usize) -> bool {
        if let Some(run) = self.folds.iter().position(|run| run[0] as usize == line + 1) {
            self.folds.remove(run);
            self.tops_stale = true;
            return true;
        }
        let Some(last) = self.block(line) else { return false };
        let run = [line as u32 + 1, last as u32];
        self.folds.retain(|inner| inner[1] < run[0] || inner[0] > run[1]);
        let at = self.folds.partition_point(|before| before[0] < run[0]);
        self.folds.insert(at, run);
        self.tops_stale = true;
        // A cursor in the folded lines moves to the end of the standing line.
        let shows = self.line_ends(line).1;
        let inside: Vec<bool> = self.sels.iter().map(|sel| (line + 1..=last).contains(&self.line_of(sel.cursor))).collect();
        for (sel, inside) in self.sels.iter_mut().zip(inside) {
            if inside {
                *sel = Sel::at(shows);
            }
        }
        self.merge();
        true
    }
    /// Unfolds whatever a cursor entered.
    fn unfold_cursors(&mut self) {
        let lines: Vec<usize> = self.sels.iter().map(|sel| self.line_of(sel.cursor)).collect();
        let before = self.folds.len();
        self.folds.retain(|run| !lines.iter().any(|line| (run[0] as usize..=run[1] as usize).contains(line)));
        self.tops_stale |= self.folds.len() != before;
    }

    // ---- colours ----

    /// Line `line`'s start state (see [`Syntax::line`]): scanned on from the last known line,
    /// and after an edit only until it matches again.
    fn open_at(&mut self, line: usize) -> u8 {
        if self.sure > line {
            self.kept = self.kept.max(self.sure);
            return self.states[line];
        }
        let syntax = self.syntax;
        let (mut sure, kept, edited) = (self.sure, self.kept, self.edited);
        let states = &mut self.states;
        self.rope.for_each_line_from(sure - 1, |idx, raw| {
            let at = idx + 1;
            let open = syntax.read(raw.strip_suffix('\r').unwrap_or(raw), states[idx], None);
            if at > edited && at < kept && states[at] == open {
                sure = kept;
                return false;
            }
            states[at] = open;
            sure = at + 1;
            sure <= line
        });
        self.sure = sure;
        if self.sure <= line {
            return self.open_at(line);
        }
        self.kept = self.kept.max(self.sure);
        self.states[line]
    }
    /// Finds its comments and strings, as byte ranges, unless known as of this version.
    fn find_comments_and_strings(&mut self) {
        if self.comments_and_strings.0 == self.version {
            return;
        }
        let syntax = self.syntax;
        let (mut found, mut pieces, mut open, mut base) = (Vec::new(), Vec::new(), 0u8, 0usize);
        self.rope.for_each_line_from(0, |_, raw| {
            pieces.clear();
            open = syntax.read(raw.strip_suffix('\r').unwrap_or(raw), open, Some(&mut pieces));
            let starts = std::iter::once(0).chain(pieces.iter().map(|(end, _)| *end));
            let checked = starts.zip(&pieces).filter(|(_, (_, sort))| matches!(sort, TokenKind::Comment | TokenKind::String));
            found.extend(checked.map(|(start, (end, _))| base + start..base + end));
            base += raw.len() + 1;
            true
        });
        self.comments_and_strings = (self.version, FINDINGS.fetch_add(1, Ordering::Relaxed), found);
    }
    /// Highlights line `line` into `pieces`, unless it was the last highlighted.
    fn colour(&mut self, line: usize) {
        if self.coloured == (self.version, line) {
            return;
        }
        let open = self.open_at(line);
        self.pieces.clear();
        let syntax = self.syntax;
        let raw = self.rope.line(line);
        syntax.read(raw.strip_suffix('\r').unwrap_or(&raw), open, Some(&mut self.pieces));
        self.coloured = (self.version, line);
    }

    /// The bracket matching the one at the primary cursor (after it, else before), where both
    /// are code, not in a comment or string: both positions. Searched up to `PAIRED_WITHIN`
    /// lines away.
    fn paired(&mut self) -> Option<[usize; 2]> {
        let at = self.sels[0].cursor;
        if self.paired.0 == self.version && self.paired.1 == at {
            return self.paired.2;
        }
        let (before, after) = (self.char_before(at), self.char_after(at));
        let found = [after, before].into_iter().flatten().find_map(|(at, letter)| self.partner(at, letter).map(|other| [at, other]));
        self.paired = (self.version, at, found);
        found
    }
    /// The position of the bracket matching `letter` at byte `at`.
    fn partner(&mut self, at: usize, letter: char) -> Option<usize> {
        let (open, close) = *BRACKETS.iter().find(|(open, close)| *open == letter || *close == letter)?;
        let (forward, home) = (letter == open, self.line_of(at));
        if !self.is_code(home, at) {
            return None;
        }
        let mut depth = 0usize;
        let lines: Vec<usize> = if forward { (home..self.rope.len_lines().min(home + PAIRED_WITHIN)).collect() } else { (home.saturating_sub(PAIRED_WITHIN)..=home).rev().collect() };
        for line in lines {
            if let Some(found) = self.pair_in(line, at, [open, close], forward, &mut depth) {
                return Some(found);
            }
        }
        None
    }
    /// Whether byte `at` of line `line` is code: not in a comment or string.
    fn is_code(&mut self, line: usize, at: usize) -> bool {
        self.colour(line);
        let start = self.rope.line_to_byte(line);
        let piece = self.pieces.partition_point(|(end, _)| *end <= at - start);
        self.pieces.get(piece).is_some_and(|(_, sort)| *sort == TokenKind::Plain)
    }
    /// Scans line `line`'s code for the bracket matching the one at `at`, forward or back,
    /// tracking nesting depth of its kind.
    fn pair_in(&mut self, line: usize, at: usize, [open, close]: [char; 2], forward: bool, depth: &mut usize) -> Option<usize> {
        self.colour(line);
        let (start, end_byte) = self.line_ends(line);
        let line_text = self.rope.slice(start..end_byte);
        let mut letters: Vec<(usize, char)> = Vec::new();
        let mut from = 0;
        for (end, sort) in self.pieces.iter().copied() {
            let piece = &line_text[from..end];
            letters.extend(piece.char_indices().filter(|(_, letter)| *letter == open || *letter == close).filter(|_| sort == TokenKind::Plain).map(|(byte, letter)| (start + from + byte, letter)));
            from = end;
        }
        if !forward {
            letters.reverse();
        }
        for (byte, letter) in letters.into_iter().filter(|(byte, _)| if forward { *byte > at } else { *byte < at }) {
            match letter == open && forward || letter == close && !forward {
                true => *depth += 1,
                false if *depth == 0 => return Some(byte),
                false => *depth -= 1,
            }
        }
        None
    }

    // ---- local rope navigation ----

    /// The character immediately before byte `at` and its start byte, if `at > 0`.
    fn char_before(&self, at: usize) -> Option<(usize, char)> {
        if at == 0 {
            return None;
        }
        let slice = self.rope.slice(at.saturating_sub(4)..at);
        slice.chars().next_back().map(|letter| (at - letter.len_utf8(), letter))
    }
    /// The character starting at byte `at` and its start byte, if before EOF.
    fn char_after(&self, at: usize) -> Option<(usize, char)> {
        if at >= self.rope.len_bytes() {
            return None;
        }
        let slice = self.rope.slice(at..(at + 4).min(self.rope.len_bytes()));
        slice.chars().next().map(|letter| (at, letter))
    }
    /// Next (or previous) grapheme cluster boundary from byte `at`, without flattening the rope.
    fn step_at(&self, at: usize, forward: bool) -> usize {
        if forward {
            return self.step_forward(at);
        }
        if at == 0 {
            return 0;
        }
        let mut span = 128usize;
        loop {
            let slice = self.rope.slice(at.saturating_sub(span)..at);
            let actual_from = at - slice.len();
            let pos = step(&slice, slice.len(), false);
            if pos > 0 || actual_from == 0 {
                return actual_from + pos;
            }
            span = span.saturating_mul(2);
        }
    }
    /// Next grapheme cluster boundary after byte `at`.
    fn step_forward(&self, at: usize) -> usize {
        let len = self.rope.len_bytes();
        if at >= len {
            return at;
        }
        let mut span = 128usize;
        loop {
            let end = at.saturating_add(span).min(len);
            let slice = self.rope.slice(at..end);
            let adv = cluster(&slice);
            if adv < slice.len() || end == len {
                return at + adv;
            }
            span = span.saturating_mul(2);
        }
    }
    /// Whether the character at byte `at` is part of a word.
    fn in_word_at(&self, at: usize) -> bool {
        if at >= self.rope.len_bytes() {
            return false;
        }
        let slice = self.rope.slice(at..(at + 4).min(self.rope.len_bytes()));
        in_word(&slice, 0)
    }
    /// End (or start) of the word at, or just before, byte `at`.
    fn word_edge_at(&self, at: usize, end: bool) -> usize {
        let mut to = at;
        while end && self.in_word_at(to) {
            to = self.step_at(to, true);
        }
        while !end && to > 0 && self.in_word_at(self.step_at(to, false)) {
            to = self.step_at(to, false);
        }
        if end && to == at { self.step_at(at, true) } else { to }
    }
    /// Where Ctrl+arrow moves the cursor from byte `at`: past non-word characters, then the word.
    fn word_at(&self, at: usize, forward: bool) -> usize {
        let (mut to, len) = (at, self.rope.len_bytes());
        while forward && to < len && !self.in_word_at(to) {
            to = self.step_at(to, true);
        }
        while !forward && to > 0 && !self.in_word_at(self.step_at(to, false)) {
            to = self.step_at(to, false);
        }
        self.word_edge_at(to, forward)
    }

    // ---- changing the text ----

    /// Makes one change, undone as one: each of `edits` replaces a range of the text (in order,
    /// non-overlapping). With `placed`, a cursor and its anchor go into each replacement, at
    /// those bytes into it; else cursors move with the text.
    fn change(&mut self, edits: Vec<(Range<usize>, String)>, placed: Option<Vec<Sel>>, typed: bool) {
        if edits.iter().all(|(range, with)| range.is_empty() && with.is_empty()) {
            return;
        }
        let before = self.sels.clone();
        let written: Vec<(usize, String, String)> = edits.iter().map(|(range, with)| (range.start, self.rope.slice(range.clone()).into_owned(), with.clone())).collect();
        self.apply(&edits);
        if let Some(placed) = placed {
            self.sels = self.placed(&edits, &placed);
            self.merge();
        }
        self.changes.truncate(self.changes.len() - self.undone);
        self.undone = 0;
        // Consecutive typed letters undo together, a word at a time.
        let after = self.sels.clone();
        match self.changes.last_mut().filter(|last| typed && last.typed && joins(last, &written)) {
            Some(last) => {
                last.edits[0].2.push_str(&written[0].2);
                last.after = after;
            }
            None => self.changes.push(Change { edits: written, before, after, typed }),
        }
        if self.changes.len() > HISTORY {
            self.changes.remove(0);
        }
    }

    /// The cursors after `edits`: one in each replacement, `placed` (bytes into it) moved to
    /// where that replacement now starts.
    fn placed(&self, edits: &[(Range<usize>, String)], placed: &[Sel]) -> Vec<Sel> {
        let mut shift = 0isize;
        let mut sels = Vec::with_capacity(edits.len());
        for ((range, with), sel) in edits.iter().zip(placed) {
            let start = range.start.saturating_add_signed(shift);
            sels.push(Sel { cursor: start + sel.cursor, anchor: start + sel.anchor, column: None });
            shift += with.len() as isize - range.len() as isize;
        }
        sels
    }

    /// Applies each replacement (in order, non-overlapping, in current offsets), re-indexes the
    /// lines, records incremental [`CodeEdit`] deltas, and moves the cursors.
    fn apply(&mut self, edits: &[(Range<usize>, String)]) {
        self.flat.take();
        let many = edits.len() > MANY;
        for (range, with) in edits.iter().rev() {
            if !self.edits_overflowed && self.pending_edits.len() < MAX_PENDING_EDITS {
                let (start, end) = (self.rope.byte_to_line_col(range.start), self.rope.byte_to_line_col(range.end));
                self.pending_edits.push(CodeEdit { range: range.clone(), start, end, text: with.clone() });
            } else {
                self.edits_overflowed = true;
            }
            let first = self.rope.byte_to_line(range.start);
            let old_last = self.rope.byte_to_line(range.end);
            self.rope.replace(range.clone(), with);
            if !many {
                let new_last = self.rope.byte_to_line(range.start + with.len());
                self.relines(first, old_last, new_last - first + 1);
            }
        }
        if many {
            self.index();
        }
        for sel in &mut self.sels {
            (sel.cursor, sel.anchor) = (moved(sel.cursor, edits), moved(sel.anchor, edits));
        }
        self.version += 1;
    }

    /// Undoes the last change, or (`again`) redoes the last undone one.
    fn undo(&mut self, again: bool) {
        let at = if again { self.changes.len() - self.undone } else { self.changes.len().wrapping_sub(self.undone + 1) };
        let Some(change) = self.changes.get(at).filter(|_| !again || self.undone > 0) else { return };
        let mut shift = 0isize;
        let mut edits = Vec::with_capacity(change.edits.len());
        for (place, removed, added) in &change.edits {
            let (from, to) = if again { (removed, added) } else { (added, removed) };
            let start = if again { *place } else { place.saturating_add_signed(shift) };
            edits.push((start..start + from.len(), to.clone()));
            shift += added.len() as isize - removed.len() as isize;
        }
        let sels = if again { change.after.clone() } else { change.before.clone() };
        self.apply(&edits);
        self.sels = sels;
        self.undone = if again { self.undone - 1 } else { self.undone + 1 };
        self.unfold_cursors();
    }

    /// Edits at every cursor as `make` says: the range to replace, its replacement, and the
    /// cursor and anchor in bytes into it. (Where two cursors' ranges meet, the first's edit
    /// wins.)
    fn each(&mut self, typed: bool, make: impl Fn(&CodeEditor, &Sel) -> (Range<usize>, String, Sel)) {
        let mut made: Vec<(Range<usize>, String, Sel)> = self.sels.iter().map(|sel| make(self, sel)).collect();
        in_order(&mut made, |(range, ..)| range.start);
        let (mut edits, mut placed, mut end) = (Vec::with_capacity(made.len()), Vec::with_capacity(made.len()), 0);
        for (nth, (range, with, sel)) in made.into_iter().enumerate() {
            if nth == 0 || range.start >= end {
                end = range.end;
                edits.push((range, with));
                placed.push(sel);
            }
        }
        self.change(edits, Some(placed), typed);
    }

    /// Deletes what an input method asks around each selection (Android), keeping the
    /// selections, as text boxes do.
    #[cfg(any(target_os = "android", test))]
    fn delete_around(&mut self, around: crate::text_edit::DeleteAround) {
        self.each(false, |code, sel| {
            let selected = sel.range();
            let kept = code.rope.slice(selected.clone()).into_owned();
            let (anchor, cursor) = if sel.cursor < sel.anchor { (kept.len(), 0) } else { (0, kept.len()) };
            let lo = selected.start.saturating_sub(around.before.saturating_mul(4));
            let hi = selected.end.saturating_add(around.after.saturating_mul(4).saturating_add(4)).min(code.rope.len_bytes());
            let before_slice = code.rope.slice(lo..selected.start);
            let after_slice = code.rope.slice(selected.end..hi);
            let del_before = before_slice.len() - around.range(&before_slice, before_slice.len()..before_slice.len()).start;
            let del_after = around.range(&after_slice, 0..0).end;
            (selected.start - del_before..selected.end + del_after, kept, Sel { cursor, anchor, column: None })
        });
    }

    /// Inserts typed or pasted text at every cursor, replacing each selection. (Its line ends
    /// become the text's own.)
    fn put(&mut self, text: &str, typed: bool) {
        let with: String = text.replace("\r\n", "\n").replace('\r', "\n");
        let with = if self.returns { with.replace('\n', "\r\n") } else { with };
        self.each(typed, |_, sel| (sel.range(), with.clone(), Sel::at(with.len())));
    }

    /// What Enter inserts for a cursor: a line end and the line's indent; after a block opener,
    /// one step more; with the matching closing bracket right after the cursor, that bracket on
    /// its own line below.
    fn line_break(&self, sel: &Sel) -> (Range<usize>, String, Sel) {
        let range = sel.range();
        let start = self.rope.line_to_byte(self.line_of(range.start));
        let typed = self.rope.slice(start..range.start);
        let indent = &typed[..indent_len(&typed)];
        let last = typed.trim_end().chars().next_back();
        let ending = if self.returns { "\r\n" } else { "\n" };
        let mut with = format!("{ending}{indent}");
        if !last.is_some_and(|last| self.syntax.indent_after.contains(last)) {
            let caret = with.len();
            return (range, with, Sel::at(caret));
        }
        with.push_str(&self.indent_step(indent.len() as u32));
        let caret = with.len();
        if last.and_then(closer).is_some_and(|close| self.char_after(range.end).is_some_and(|(_, ch)| ch == close)) {
            with.push_str(&format!("{ending}{indent}"));
        }
        (range, with, Sel::at(caret))
    }

    /// What Tab inserts at column `column`: a tab, or spaces to the next stop.
    fn indent_step(&self, column: u32) -> String {
        let tab = self.tab_width.max(1);
        if self.hard_tabs { "\t".into() } else { " ".repeat(tab - column as usize % tab) }
    }

    /// The lines the cursors' selections touch, in order, each once. (A selection ending at a
    /// line's start doesn't take that line.)
    fn selected_lines(&self) -> Vec<usize> {
        let mut lines = Vec::new();
        for range in self.sels.iter().map(Sel::range) {
            let ends_a_line = range.end > range.start && self.rope.line_to_byte(self.line_of(range.end)) == range.end;
            let last = self.line_of(if ends_a_line { range.end - 1 } else { range.end });
            lines.extend(self.line_of(range.start)..=last);
        }
        in_order(&mut lines, |line| *line);
        lines.dedup();
        lines
    }

    /// Tab: indents the selected lines, if any selection spans lines; else inserts an indent at
    /// each cursor.
    fn indent(&mut self) {
        let spans = self.sels.iter().any(|sel| self.line_of(sel.cursor) != self.line_of(sel.anchor));
        if !spans {
            return self.each(true, |code, sel| {
                let range = sel.range();
                let start = code.rope.line_to_byte(code.line_of(range.start));
                let step = code.indent_step(columns(&code.rope.slice(start..range.start), 0, code.tab_width.max(1) as u32));
                let caret = step.len();
                (range, step, Sel::at(caret))
            });
        }
        let edits = self.selected_lines().into_iter().filter(|line| !self.line_text(*line).trim().is_empty()).map(|line| {
            let start = self.rope.line_to_byte(line);
            (start..start, if self.hard_tabs { "\t".to_string() } else { " ".repeat(self.tab_width.max(1)) })
        });
        let edits = edits.collect();
        self.change(edits, None, false);
    }

    /// Shift+Tab: removes one indent step from each cursor's line.
    fn outdent(&mut self) {
        let edits = self.selected_lines().into_iter().map(|line| {
            let (start, text) = (self.rope.line_to_byte(line), self.line_text(line));
            let spaces = text.bytes().take(self.tab_width.max(1)).take_while(|byte| *byte == b' ').count();
            (start..start + if text.starts_with('\t') { 1 } else { spaces }, String::new())
        });
        let edits = edits.filter(|(range, _)| !range.is_empty()).collect();
        self.change(edits, None, false);
    }

    /// What Backspace (or `forward`, Delete) removes at a cursor: the selection, else a
    /// character (with Ctrl a word); and in a space indent, back to the last stop.
    fn doomed(&self, sel: &Sel, forward: bool, words: bool) -> Range<usize> {
        let at = sel.cursor;
        if !sel.range().is_empty() {
            return sel.range();
        }
        let start = self.rope.line_to_byte(self.line_of(at));
        let lead = self.rope.slice(start..at);
        if !forward && !words && !lead.is_empty() && lead.bytes().all(|byte| byte == b' ') {
            let tab = self.tab_width.max(1);
            return at - ((lead.len() - 1) % tab + 1)..at;
        }
        let other = if words { self.word_at(at, forward) } else { self.step_at(at, forward) };
        at.min(other)..at.max(other)
    }

    // ---- the keyboard ----

    /// Handles a key; returns whether the box took it. `page` is the visible row count.
    fn key(&mut self, key: Key, mods: Mods, page: usize, clipboard: &mut dyn Clipboard) -> bool {
        self.escaped = false;
        if key == Key::Escape && mods == Mods::NONE {
            return self.escape();
        }
        if self.edit_key(key, mods, clipboard) || self.bar_key(key, mods) {
            return true;
        }
        if mods.ctrl && mods.alt && matches!(key, Key::Up | Key::Down) {
            self.add_cursor_dir(key == Key::Up);
            return true;
        }
        if mods.ctrl && mods.alt && key == Key::Char('f') {
            return self.toggle_fold_at_cursor();
        }
        self.go(key, mods, page)
    }

    /// Escape: closes an open bar, or reduces several cursors to one. With nothing to do it is
    /// not taken, and Tab after it moves focus on.
    fn escape(&mut self) -> bool {
        if self.finding.open || self.going.is_some() {
            (self.finding.open, self.going) = (false, None);
            return true;
        }
        if self.sels.len() > 1 {
            self.sels.truncate(1);
            return true;
        }
        if self.ghost.is_some() {
            self.ghost = None;
            return true;
        }
        self.escaped = true;
        false
    }

    /// Keys that edit the text or use the clipboard; returns whether this was one.
    fn edit_key(&mut self, key: Key, mods: Mods, clipboard: &mut dyn Clipboard) -> bool {
        let plain = !mods.ctrl && !mods.alt;
        match key {
            Key::Backspace | Key::Delete if !mods.alt => self.each(false, |code, sel| (code.doomed(sel, key == Key::Delete, mods.ctrl), String::new(), Sel::at(0))),
            Key::Enter if plain => self.each(true, CodeEditor::line_break),
            Key::Tab if plain && mods.shift => self.outdent(),
            Key::Tab if plain => self.tab(),
            Key::Char('a') if mods == Mods::CTRL => self.sels = vec![Sel { cursor: self.rope.len_bytes(), anchor: 0, column: None }],
            Key::Char('d') if mods == Mods::CTRL => _ = self.add_next_occurrence(),
            Key::Char('c') if mods == Mods::CTRL => self.copy(clipboard),
            Key::Char('x') if mods == Mods::CTRL => {
                self.copy(clipboard);
                self.each(false, |_, sel| (sel.range(), String::new(), Sel::at(0)));
            }
            Key::Char('v') if mods == Mods::CTRL => clipboard.get().iter().for_each(|pasted| self.put(pasted, false)),
            Key::Char('z' | 'y') if mods.ctrl && !mods.alt => self.undo(mods.shift || key == Key::Char('y')),
            _ => return false,
        }
        true
    }

    /// Copies the cursors' selections, a line each: nothing if none select anything.
    fn copy(&self, clipboard: &mut dyn Clipboard) {
        let mut ranges: Vec<Range<usize>> = self.sels.iter().map(Sel::range).filter(|range| !range.is_empty()).collect();
        in_order(&mut ranges, |range| range.start);
        if !ranges.is_empty() {
            clipboard.set(&ranges.into_iter().map(|range| self.rope.slice(range)).collect::<Vec<_>>().join("\n"));
        }
    }

    /// Keys that open the bars or step through matches; returns whether this was one.
    fn bar_key(&mut self, key: Key, mods: Mods) -> bool {
        match key {
            Key::Char('f' | 'h') if mods == Mods::CTRL => self.open_finding(key == Key::Char('h')),
            Key::Char('g') if mods == Mods::CTRL => self.going = Some((String::new(), true)),
            Key::F(3) if !mods.ctrl && !mods.alt => self.find_next(mods.shift),
            _ => return false,
        }
        true
    }

    /// Opens the find bar (and, `replacing`, replace) with the selection in it, if on one line.
    fn open_finding(&mut self, replacing: bool) {
        let picked = self.rope.slice(self.sels[0].range());
        if !picked.is_empty() && !picked.contains('\n') {
            self.finding.words = picked.into_owned();
        }
        (self.finding.open, self.finding.replacing, self.finding.focus, self.finding.external_highlight) = (true, replacing, true, false);
    }

    /// Adds a cursor one row above (`up`) or below the outermost cursor at the primary cursor's
    /// column, merging duplicates. Returns `true` if the cursor count grew.
    fn add_cursor_dir(&mut self, up: bool) -> bool {
        self.tops();
        let edge = self.sels.iter().map(|sel| sel.cursor).fold(if up { usize::MAX } else { 0 }, |edge, at| if up { edge.min(at) } else { edge.max(at) });
        let (row, _) = self.place(edge);
        let Some(target) = row.checked_add_signed(if up { -1 } else { 1 }).filter(|&r| r < self.row_count()) else { return false };
        let column = self.sels[0].column.unwrap_or_else(|| self.place(self.sels[0].cursor).1);
        let to = self.at_column(target, column);
        let before = self.sels.len();
        self.sels.push(Sel { column: Some(column), ..Sel::at(to) });
        self.merge();
        if self.sels.len() > before {
            self.reveal = true;
            return true;
        }
        false
    }

    /// Selects the word under or immediately before the primary cursor.
    fn select_word_at_primary(&mut self) -> bool {
        let at = self.sels[0].cursor;
        if !self.in_word_at(at) && (at == 0 || !self.in_word_at(self.step_at(at, false))) {
            return false;
        }
        let start = self.word_edge_at(at, false);
        let end = self.word_edge_at(start, true);
        if start == end {
            return false;
        }
        self.sels[0] = Sel { cursor: end, anchor: start, column: None };
        self.ghost = None;
        self.unfold_cursors();
        self.reveal = true;
        true
    }

    /// First case-sensitive occurrence of `needle` in `from..to` that does not overlap any
    /// existing selection.
    fn next_unselected(&self, needle: &str, mut from: usize, to: usize) -> Option<Range<usize>> {
        while let Some(found) = self.rope.find_in(from..to, needle, true) {
            if !self.sels.iter().map(Sel::range).any(|r| found.start < r.end && r.start < found.end) {
                return Some(found);
            }
            from = found.end.max(self.step_at(found.start, true));
        }
        None
    }

    /// Cursor movement keys (with Shift, selecting); returns whether this was one.
    fn go(&mut self, key: Key, mods: Mods, page: usize) -> bool {
        if mods.alt || !matches!(key, Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End | Key::PageUp | Key::PageDown) {
            return false;
        }
        self.tops();
        for at in 0..self.sels.len() {
            let sel = self.sels[at];
            let (to, column) = self.went(&sel, key, mods, page);
            self.sels[at] = Sel { cursor: to, anchor: if mods.shift { sel.anchor } else { to }, column };
        }
        self.merge();
        self.unfold_cursors();
        true
    }

    /// Where a key moves a cursor, and the column it then keeps.
    fn went(&self, sel: &Sel, key: Key, mods: Mods, page: usize) -> (usize, Option<u32>) {
        let (at, picked) = (sel.cursor, sel.range());
        let (start, end) = self.line_ends(self.line_of(at));
        let lead = start + indent_len(&self.rope.slice(start..end));
        let to = match key {
            Key::Left | Key::Right if mods.ctrl => self.word_at(at, key == Key::Right),
            Key::Left if !mods.shift && !picked.is_empty() => picked.start,
            Key::Right if !mods.shift && !picked.is_empty() => picked.end,
            Key::Left | Key::Right => self.step_at(at, key == Key::Right),
            Key::Home if mods.ctrl => 0,
            Key::End if mods.ctrl => self.rope.len_bytes(),
            // Home goes to the line's first non-blank character, and from there to the line
            // start.
            Key::Home => [lead, start][(at == lead) as usize],
            Key::End => end,
            Key::Up | Key::Down => return self.row_away(at, if key == Key::Up { -1 } else { 1 }, sel.column),
            _ => return self.row_away(at, if key == Key::PageUp { -(page as isize) } else { page as isize }, sel.column),
        };
        (to, None)
    }

    /// The position `rows` up or down from `at` (before the first row: the start; past the
    /// last: the end), at `column`, else at `at`'s column.
    fn row_away(&self, at: usize, rows: isize, column: Option<u32>) -> (usize, Option<u32>) {
        let (row, across) = self.place(at);
        let want = column.unwrap_or(across);
        match row.checked_add_signed(rows) {
            None => (0, Some(want)),
            Some(to) if to >= self.row_count() => (self.rope.len_bytes(), Some(want)),
            Some(to) => (self.at_column(to, want), Some(want)),
        }
    }

    /// Merges cursors that overlap or touch.
    fn merge(&mut self) {
        let mut at = 1;
        while at < self.sels.len() {
            let (one, other) = (self.sels[at].range(), at);
            let over = (0..at).find(|before| {
                let two = self.sels[*before].range();
                let (low, high) = (one.start.max(two.start), one.end.min(two.end));
                low < high || low == high && (one.is_empty() || two.is_empty())
            });
            let Some(before) = over else {
                at += 1;
                continue;
            };
            let (kept, both) = (self.sels[before], self.sels[before].range().start.min(one.start)..self.sels[before].range().end.max(one.end));
            let forward = kept.cursor >= kept.anchor;
            self.sels[before] = Sel { cursor: if forward { both.end } else { both.start }, anchor: if forward { both.start } else { both.end }, column: kept.column };
            self.sels.remove(other);
        }
    }

    /// Folds the innermost enclosing foldable block containing `line` that starts above it.
    fn fold_around(&mut self, line: usize) -> bool {
        let mut min_depth = self.depth(line).unwrap_or(u32::MAX);
        for above in (0..line).rev() {
            let Some(depth) = self.depth(above).filter(|&d| d < min_depth) else { continue };
            min_depth = depth;
            if self.block(above).is_some_and(|last| last >= line) {
                return self.fold(above);
            }
        }
        false
    }

    // ---- the pointer ----

    /// A press at byte `at`, the `clicks`th in a row: one places the cursor, two select the
    /// word, three the line. With Shift the anchor stays; with Alt a cursor is added. Or (not
    /// `first`) the pointer is dragged there.
    fn point(&mut self, at: usize, clicks: u8, first: bool, mods: Mods) {
        if !first {
            self.sels[0].cursor = self.dragged(at);
            return;
        }
        self.clicks = clicks;
        if mods.alt {
            self.sels.insert(0, Sel::at(at));
            return self.merge();
        }
        let anchor = self.sels[0].anchor;
        let picked = match clicks {
            _ if mods.shift => Sel { cursor: at, anchor, column: None },
            2 => Sel { cursor: self.word_edge_at(at, true), anchor: self.word_edge_at(at, false), column: None },
            3.. => self.whole_line(at),
            _ => Sel::at(at),
        };
        self.sels = vec![picked];
    }
    /// Where a drag to byte `at` moves the primary cursor: by character, by word after a double
    /// click, by line after a triple one.
    fn dragged(&self, at: usize) -> usize {
        let forward = at >= self.sels[0].anchor;
        match self.clicks {
            2 => self.word_edge_at(at, forward),
            3.. if forward => self.whole_line(at).cursor,
            3.. => self.rope.line_to_byte(self.line_of(at)),
            _ => at,
        }
    }
    /// The whole line containing byte `at`, with its line end.
    fn whole_line(&self, at: usize) -> Sel {
        let line = self.line_of(at);
        let end = if line + 1 < self.rope.len_lines() { self.rope.line_to_byte(line + 1) } else { self.rope.len_bytes() };
        Sel { cursor: end, anchor: self.rope.line_to_byte(line), column: None }
    }

    // ---- finding ----

    /// The first match starting at or after byte `from` and ending by `to`: case-sensitive or
    /// not, whole word or not.
    fn next_match(&self, from: usize, to: usize) -> Option<Range<usize>> {
        let (words, mut at) = (self.finding.words.as_str(), from);
        while at < to && !words.is_empty() {
            let found = self.rope.find_in(at..to, words, self.finding.case)?;
            let alone = !self.finding.whole || found.start == 0 || !self.in_word_at(self.step_at(found.start, false));
            if alone && (!self.finding.whole || !self.in_word_at(found.end)) {
                return Some(found);
            }
            at = self.step_at(found.start, true);
        }
        None
    }

    /// Selects the next match after the primary cursor (or before, `back`), wrapping around the
    /// text; and scrolls to it.
    fn find_next(&mut self, back: bool) {
        let (picked, len) = (self.sels[0].range(), self.rope.len_bytes());
        let found = match back {
            false => self.next_match(picked.end, len).or_else(|| self.next_match(0, picked.end)),
            true => self.last_match(picked.start).or_else(|| self.last_match(len)),
        };
        if let Some(found) = found {
            self.sels = vec![Sel { cursor: found.end, anchor: found.start, column: None }];
            self.unfold_cursors();
            self.reveal = true;
        }
    }
    /// The last match ending by byte `to`.
    fn last_match(&self, to: usize) -> Option<Range<usize>> {
        let mut last = None;
        let mut from = 0;
        while let Some(found) = self.next_match(from, to) {
            from = self.step_at(found.start, true);
            last = Some(found);
        }
        last
    }

    /// Replaces the selection with the replacement text, if it is a match; then finds the next.
    fn replace_one(&mut self) {
        let picked = self.sels[0].range();
        if !picked.is_empty() && self.next_match(picked.start, picked.end) == Some(picked.clone()) {
            let with = self.finding.with.clone();
            let caret = with.len();
            self.change(vec![(picked, with)], Some(vec![Sel::at(caret)]), false);
        }
        self.find_next(false);
    }
    /// Replaces every match, as one change.
    fn replace_all(&mut self) {
        let (mut edits, mut from, len) = (Vec::new(), 0, self.rope.len_bytes());
        while let Some(found) = self.next_match(from, len) {
            from = found.end.max(found.start + 1);
            edits.push((found, self.finding.with.clone()));
        }
        self.change(edits, None, false);
    }

    /// The total match count, and the selected match's index (0 for none). Recounted only when
    /// the search, text or selection changed.
    fn count(&mut self) -> (usize, usize) {
        let picked = self.sels[0].range();
        let key = crate::id::hash((&self.finding.words, self.finding.case, self.finding.whole, self.version));
        if self.finding.counted.0 != key {
            self.finding.counted = (key, self.matches_before(self.rope.len_bytes()), (0, usize::MAX));
        }
        if self.finding.counted.2.1 != picked.start {
            let place = if self.next_match(picked.start, picked.end) == Some(picked.clone()) { self.matches_before(picked.end) } else { 0 };
            self.finding.counted.2 = (place, picked.start);
        }
        (self.finding.counted.1, self.finding.counted.2.0)
    }
    /// The number of matches ending by byte `to`.
    fn matches_before(&self, to: usize) -> usize {
        let (mut count, mut from) = (0, 0);
        while let Some(found) = self.next_match(from, to) {
            (count, from) = (count + 1, found.end.max(found.start + 1));
        }
        count
    }
}

/// Whether a typed change right after `last` undoes with it: both insert one or more letters at
/// one place, the second right after the first, and the first didn't end a word where the
/// second starts one.
fn joins(last: &Change, edits: &[(usize, String, String)]) -> bool {
    let ([(at, removed, added)], [(was, _, before)]) = (edits, last.edits.as_slice()) else { return false };
    removed.is_empty() && *was + before.len() == *at && (!before.ends_with(char::is_whitespace) || added.starts_with(char::is_whitespace))
}

/// A code editor's metrics, computed each run: its font, row and font line heights, column
/// width, line number gutter width, and the text's x start.
#[derive(Clone, Copy)]
struct Sizes {
    font: Font,
    row: f32,
    line: f32,
    column: f32,
    numbers: f32,
    text: f32,
}

/// One visible row's span and metrics, passed between row-drawing helpers.
#[derive(Clone, Copy)]
struct RowCtx {
    line: usize,
    from: usize,
    to: usize,
    ends: bool,
    start: u32,
    sizes: Sizes,
    inline: bool,
}

/// Code editor.
impl Ui {
    /// A code editor showing `code`'s text, highlighted by `code.rules`, with line numbers in a
    /// gutter on the left. It fills its room. `hint` is its screen reader name. `changed` is
    /// set when the user edits the text.
    ///
    /// Keys, besides those of every text box: Tab and Shift+Tab indent and outdent the selected
    /// lines (Escape, then Tab, moves focus on); Enter keeps the indent. Ctrl+F finds, Ctrl+H
    /// replaces, F3 and Shift+F3 find next and previous, Ctrl+G goes to a line.
    /// Ctrl+Alt+Up/Down add a cursor, as does Alt+click; Escape leaves one. Ctrl+Alt+F folds or
    /// unfolds the cursor's block, as does a click on the marker by its line number. Files of
    /// any length open, scroll and edit instantly: only what is visible is described and
    /// highlighted.
    ///
    /// After [`check_spelling`](Self::check_spelling), its comments and strings are
    /// spell-checked, as its language's rules find them.
    pub fn code_editor(&mut self, code: &mut CodeEditor, hint: &str) -> Response {
        // (Typed into by the system's keyboard, as text boxes are.)
        #[cfg(target_os = "android")]
        crate::android_input_method::hand_over();
        // (Asked to check spelling, its comments and strings are: see `spell`.)
        code.checked_in = self.asks.spelling.hooks().and_then(|hooks| (hooks.asked)(&mut self.asks.spelling));
        let t = self.theme;
        let sizes = self.code_sizes(code);
        code.gutter_width = sizes.numbers;
        if let Some(room) = self.rooms.get(&code.measured) {
            code.view = [room[0], room[1]];
        }
        code.fit(((code.view[0] - sizes.text - sizes.column) / sizes.column).max(0.0) as u32);
        code.tops();
        let edge = if code.id != 0 && self.focus == code.id { t.accent } else { t.line_strong };
        self.column().grow().min(0.0, 3.0 * sizes.row).fill(t.panel).border(edge, 1.0).radius(t.radius).clip().open();
        let id = self.id("code");
        code.id = id;
        self.tell_code_spelling(code);
        let mut state = self.interact(id);
        let version = code.version;
        if state.focused {
            self.code_input(code, &state, sizes);
        } else if state.hovered {
            self.set_cursor(Cursor::Text);
        }
        self.update_code_hover(code, &state, sizes);
        self.find_bar(code);
        self.go_bar(code);
        if code.reveal {
            if code.view[1] > 0.0 {
                code.reveal = false;
                self.reveal_code(code, id, sizes);
            } else {
                self.again = true;
            }
        }
        self.code_view(code, &state, sizes, hint);
        self.close();
        if let Some(diag) = code.hovered_diagnostic()
            && !diag.message.is_empty()
        {
            let tip = Response { id: state.id ^ DIAG_TIP, rect: code.hovered_diag_rect, hovered: true, ..Default::default() };
            self.tooltip(&tip, &diag.message);
        }
        state.changed = code.version != version;
        if !code.suppress_context_menu {
            self.edit_menu(&state, false);
        }
        state
    }

    /// This run's metrics.
    fn code_sizes(&mut self, code: &CodeEditor) -> Sizes {
        let font = self.theme.font.mono();
        let line = self.text.metrics(font, self.scale).height().ceil();
        let column = self.text.measure(" ", font, self.scale, None).max(1.0);
        let digits = (code.rope.len_lines().ilog10() + 1).max(2) as f32;
        let marks = if code.gutter_marks.is_empty() { 0.0 } else { 10.0 };
        let numbers = (digits * column + 26.0 + marks).ceil();
        Sizes { font, row: line.max((font.size * 1.45).round()), line, column, numbers, text: numbers + 6.0 }
    }

    /// Feeds pointer and keys to a focused code editor.
    fn code_input(&mut self, code: &mut CodeEditor, state: &Response, sizes: Sizes) {
        // A selection asked for by a screen reader, or the app (`select_all`), first.
        if self.edit.id == state.id && std::mem::take(&mut self.edit.reveal) {
            let len = code.rope.len_bytes();
            code.sels = vec![Sel { cursor: self.edit.cursor.min(len), anchor: self.edit.anchor.min(len), column: None }];
        }
        if std::mem::take(&mut self.select_all) {
            code.sels = vec![Sel { cursor: code.rope.len_bytes(), anchor: 0, column: None }];
        }
        self.take_correction(code, state.id);
        let was = (code.version, code.sels.clone());
        self.code_pointer(code, state, sizes);
        // The system's keyboard types into it (iOS).
        #[cfg(target_os = "ios")]
        crate::ios_text_input::hand_typing();
        let page = ((code.view[1] / sizes.row) as usize).saturating_sub(1).max(1);
        let Ui { input, clipboard, .. } = self;
        input.strokes.retain(|stroke| match stroke {
            Stroke::Key(key, mods) => !code.key(*key, *mods, page, clipboard.as_mut()),
            Stroke::Text(typed) => {
                code.escaped = false;
                code.put(typed, true);
                false
            }
            #[cfg(any(target_os = "android", test))]
            Stroke::DeleteAround(around) => {
                code.delete_around(*around);
                false
            }
            // (The system's keyboard edits text boxes only.)
            #[cfg(target_os = "ios")]
            Stroke::Replace(_) => true,
        });
        if was != (code.version, code.sels.clone()) {
            (code.moved, code.reveal, self.again) = (self.now, true, true);
        }
        // (The word at the cursor is being written while the last change was to the text; see
        // `spell`.)
        if was.0 != code.version {
            self.edit.writing = true;
        } else if was.1 != code.sels {
            self.edit.writing = false;
        }
        // The box stands for the edited text: the context menu, and screen reader selection,
        // use it.
        let primary = code.sels[0];
        (self.edit.id, self.edit.secret, self.edit.code, self.edit.cursor, self.edit.anchor) = (state.id, false, true, primary.cursor, primary.anchor);
        self.takes_tab = [if code.escaped { 0 } else { state.id }; 2];
    }

    /// Makes the correction chosen from its menu for a misspelled word, unless the text there
    /// changed meanwhile.
    fn take_correction(&mut self, code: &mut CodeEditor, id: Id) {
        let Some((range, word, with)) = self.asks.spelling.hooks().and_then(|hooks| (hooks.correction)(&mut self.asks.spelling, id)) else { return };
        let valid = range.start <= range.end && range.end <= code.rope.len_bytes() && range.len() == word.len() && code.rope.is_char_boundary(range.start);
        if valid && code.rope.slice(range.clone()).as_ref() == word.as_str() {
            code.change(vec![(range, with)], None, false);
            self.edit.writing = false;
        }
    }

    /// The pointer in a code editor: on the text it places the cursor (dragging selects); on
    /// the gutter it selects the line, or on a fold marker folds the block.
    fn code_pointer(&mut self, code: &mut CodeEditor, state: &Response, sizes: Sizes) {
        let Some(whole) = self.visible_boxes.scrollers.iter().find(|scroller| scroller.id == state.id).map(|scroller| scroller.rect) else { return };
        let Some(p) = self.input.pointer else { return };
        code.tops();
        let offset = self.scrolls.get(&state.id).copied().unwrap_or_default();
        let on_numbers = p.x - whole.x < sizes.numbers;
        if state.hovered {
            self.set_cursor(if on_numbers { Cursor::Arrow } else { Cursor::Text });
        }
        if !state.pressed {
            code.gutter_press = false;
            return;
        }
        let first = self.input.pressed[0] && state.hovered;
        let row = (((p.y - whole.y + offset[1]) / sizes.row).max(0.0) as usize).min(code.row_count() - 1);
        if first && on_numbers {
            return self.number_pressed(code, row, p.x - whole.x, sizes.numbers);
        }
        if !first && code.gutter_press {
            return;
        }
        let at = self.code_at_x(code, row, p.x - whole.x + offset[0] - sizes.text, sizes);
        code.point(at, self.input.clicks, first, self.input.mods);
    }

    /// A click on the gutter at row `row` at gutter-local `gx`: on a foldable chevron it toggles
    /// folding; in the left breakpoint margin it records a gutter click without disturbing
    /// selection; elsewhere it records a gutter click and selects the line.
    fn number_pressed(&mut self, code: &mut CodeEditor, row: usize, gx: f32, numbers: f32) {
        let line = code.line_at(row);
        if gx > numbers - 16.0 && code.fold(line) {
            code.gutter_press = true;
            return;
        }
        code.clicked_gutter = Some(line);
        self.again = true;
        if gx < 16.0 {
            code.gutter_press = true;
            return;
        }
        code.gutter_press = false;
        let picked = code.whole_line(code.rope.line_to_byte(line));
        code.sels = vec![picked];
        code.clicks = 3;
    }

    /// The position in row `row` nearest `x` units from its text start.
    fn code_at_x(&mut self, code: &CodeEditor, row: usize, x: f32, sizes: Sizes) -> usize {
        let (line, from, to, start) = code.row_span(row);
        let inline = !code.hints_on(line).is_empty() || code.ghost_on(line);
        let ctx = RowCtx { line, from, to, ends: to == code.line_ends(line).1, start, sizes, inline };
        let span = code.rope.slice(from..to);
        let (mut at, mut left) = (from, if inline { self.code_inline_shift(code, line, from, from, true, sizes) } else { 0.0 });
        while at < to {
            let next = at + cluster(&span[at - from..]);
            let right = self.code_x_at(code, ctx, next, false);
            if x < (left + right) / 2.0 {
                return at;
            }
            let after = if inline { self.code_inline_shift(code, line, from, next, true, sizes) - self.code_inline_shift(code, line, from, next, false, sizes) } else { 0.0 };
            (at, left) = (next, right + after);
        }
        to
    }

    /// The x of byte `at` on `ctx`'s row, including inline overlay shifts when active.
    fn code_x_at(&mut self, code: &CodeEditor, ctx: RowCtx, at: usize, inclusive: bool) -> f32 {
        let base = self.code_x(code, ctx.from, at, ctx.start, ctx.sizes);
        if !ctx.inline {
            return base;
        }
        base + self.code_inline_shift(code, ctx.line, ctx.from, at, inclusive, ctx.sizes)
    }

    /// Font used for subtle inline inlay hints.
    fn inlay_font(sizes: Sizes) -> Font {
        Font { size: (sizes.font.size - 1.0).max(8.0), ..sizes.font }
    }

    /// Box width of an inlay hint badge for `text`.
    fn inlay_box_width(&mut self, text: &str, sizes: Sizes) -> f32 {
        self.text.measure(text, Self::inlay_font(sizes), self.scale, None).ceil() + 6.0
    }

    /// Total horizontal advance of an inlay hint badge including breathing room.
    fn inlay_advance(&mut self, text: &str, sizes: Sizes) -> f32 {
        self.inlay_box_width(text, sizes) + 4.0
    }

    /// Width of `text` in the editor's monospace font.
    fn measure_mono(&mut self, text: &str, sizes: Sizes) -> f32 {
        if text.is_ascii() { text.len() as f32 * sizes.column } else { self.text.measure(text, sizes.font, self.scale, None) }
    }

    /// Extra horizontal width on `line` from inlay hints between `from` and `at`.
    fn code_hints_shift(&mut self, code: &CodeEditor, line: usize, from: usize, at: usize, inclusive: bool, sizes: Sizes) -> f32 {
        if code.inlay_hints.is_empty() {
            return 0.0;
        }
        let (base, line_end) = code.line_ends(line);
        let line_text = code.rope.slice(base..line_end);
        let mut shift = 0.0;
        for hint in code.hints_on(line).iter().filter(|hint| !hint.text.is_empty()) {
            let pos = base + floor_boundary(&line_text, hint.col);
            if pos >= from && (pos < at || inclusive && pos == at) {
                shift += self.inlay_advance(&hint.text, sizes);
            }
        }
        shift
    }

    /// Extra horizontal width on `line` from inline inlay hints and ghost text between `from`
    /// and `at`.
    fn code_inline_shift(&mut self, code: &CodeEditor, line: usize, from: usize, at: usize, inclusive: bool, sizes: Sizes) -> f32 {
        let mut shift = self.code_hints_shift(code, line, from, at, inclusive, sizes);
        let Some((_, g_col, g_text)) = code.ghost_text().filter(|(g_line, ..)| *g_line == line) else { return shift };
        let (base, line_end) = code.line_ends(line);
        let pos = base + floor_boundary(&code.rope.slice(base..line_end), g_col);
        let first = ghost_first_line(g_text);
        if !first.is_empty() && pos >= from && (pos < at || inclusive && pos == at) {
            shift += self.measure_mono(first, sizes);
        }
        shift
    }

    /// The x of byte `at` from its row's text start, the row starting at byte `from` and column
    /// `start`. ASCII characters are one column each, tabs go to their stop, anything else is
    /// measured.
    fn code_x(&mut self, code: &CodeEditor, from: usize, at: usize, start: u32, sizes: Sizes) -> f32 {
        let slice = code.rope.slice(from..at);
        self.code_x_str(&slice, code.tab_width, (0.0, start), sizes).0
    }

    /// Advances `(x, column)` across `slice` with tab stops at `tab_width`.
    fn code_x_str(&mut self, slice: &str, tab_width: usize, (mut x, mut column): (f32, u32), sizes: Sizes) -> (f32, u32) {
        let tab = tab_width.max(1) as u32;
        for (nth, piece) in slice.split('\t').enumerate() {
            if nth > 0 {
                let stop = (column / tab + 1) * tab;
                (x, column) = (x + (stop - column) as f32 * sizes.column, stop);
            }
            let wide = if piece.is_ascii() { piece.len() as f32 * sizes.column } else { self.text.measure(piece, sizes.font, self.scale, None) };
            (x, column) = (x + wide, column + piece.chars().count() as u32);
        }
        (x, column)
    }

    /// Scrolls so the primary cursor is in view.
    fn reveal_code(&mut self, code: &mut CodeEditor, id: Id, sizes: Sizes) {
        let [wide, high] = code.view;
        if high <= 0.0 {
            return;
        }
        code.unfold_cursors();
        code.tops();
        let at = code.sels[0].cursor;
        let (row, _) = code.place(at);
        let (line, from, _, start) = code.row_span(row);
        let shift = if code.inlay_hints.is_empty() && !code.ghost_on(line) { 0.0 } else { self.code_inline_shift(code, line, from, at, false, sizes) };
        let x = sizes.text + self.code_x(code, from, at, start, sizes) + shift;
        let mut offset = self.scrolls.get(&id).copied().unwrap_or_default();
        let center = std::mem::take(&mut code.reveal_center);
        let top = row as f32 * sizes.row;
        let max_y = (code.row_count() as f32 * sizes.row - high).max(0.0);
        offset[1] = if center { (top - high * 0.35).clamp(0.0, max_y) } else { offset[1].min(top).max(top + sizes.row - high) };
        offset[0] = offset[0].min(x - sizes.text).max(x + 2.0 * sizes.column - wide).max(0.0);
        match offset == [0.0; 2] {
            true => self.scrolls.remove(&id),
            false => self.scrolls.insert(id, offset),
        };
    }

    /// The find and replace bar, while open.
    fn find_bar(&mut self, code: &mut CodeEditor) {
        if !code.finding.open {
            return;
        }
        let (t, words) = (self.theme, self.code_words);
        self.column().pad(6.0).gap(6.0).fill(t.raised).open();
        self.wrapping_row().gap(6.0).open();
        self.el().w(Length::Px(200.0)).open();
        if std::mem::take(&mut code.finding.focus) {
            let field = self.next_id();
            self.set_focus(field);
            self.select_all();
        }
        let field = self.text_box(&mut code.finding.words, words[0]);
        self.close();
        let back = self.icon_button(UP, words[9]).clicked;
        let next = self.icon_button(DOWN, words[8]).clicked;
        let (count, place) = code.count();
        self.note(&format!("{place} {} {count}", words[7]));
        self.toggle(&mut code.finding.case, words[2]);
        self.toggle(&mut code.finding.whole, words[3]);
        let shut = self.icon_button(CROSS, words[10]).clicked;
        self.close();
        let with = code.finding.replacing && self.replace_row(code);
        self.close();
        let in_bar = field.focused || with;
        let keyed = |ui: &mut Ui, mods: Mods| in_bar && ui.key(Key::Enter, mods) || ui.key(Key::F(3), mods);
        if field.changed {
            code.sels = vec![Sel::at(code.sels[0].range().start)];
            code.find_next(false);
        } else if back || keyed(self, Mods::SHIFT) {
            code.find_next(true);
        } else if next || keyed(self, Mods::NONE) {
            code.find_next(false);
        }
        if shut || in_bar && self.key(Key::Escape, Mods::NONE) {
            code.finding.open = false;
            self.set_focus(code.id);
        }
    }

    /// The replace row of the bar. Returns whether its box has focus.
    fn replace_row(&mut self, code: &mut CodeEditor) -> bool {
        let words = self.code_words;
        self.wrapping_row().gap(6.0).open();
        self.el().w(Length::Px(200.0)).open();
        let field = self.text_box(&mut code.finding.with, words[1]);
        self.close();
        let one = self.button(words[4]).clicked;
        let all = self.button(words[5]).clicked;
        self.close();
        if one {
            code.replace_one();
        }
        if all {
            code.replace_all();
        }
        field.focused
    }

    /// The go-to-line bar, while open.
    fn go_bar(&mut self, code: &mut CodeEditor) {
        let Some((mut typed, focus)) = code.going.take() else { return };
        let t = self.theme;
        self.row().pad(6.0).gap(6.0).fill(t.raised).open();
        self.el().w(Length::Px(140.0)).open();
        if focus {
            let field = self.next_id();
            self.set_focus(field);
        }
        let field = self.text_box(&mut typed, self.code_words[6]);
        self.close();
        let shut = self.icon_button(CROSS, self.code_words[10]).clicked;
        self.close();
        let go = field.focused && self.key(Key::Enter, Mods::NONE);
        if go && let Ok(line) = typed.trim().parse::<usize>() {
            code.go_to_line(line);
            code.moved = self.now;
        }
        if go || shut || field.focused && self.key(Key::Escape, Mods::NONE) {
            return self.set_focus(code.id);
        }
        code.going = Some((typed, false));
    }

    /// The scrolling area with the visible rows; and what screen readers get of it.
    fn code_view(&mut self, code: &mut CodeEditor, state: &Response, sizes: Sizes, hint: &str) {
        let wide = if code.wrap { 0.0 } else { sizes.text + (code.widest() + 2) as f32 * sizes.column };
        self.el().key("code").grow().scroll().scroll_x().align(Align::Start, Align::Spread).sense().focusable().open();
        // Screen readers get a text box with all its text, the cursor position in characters,
        // and its line of how many.
        if self.listening {
            let text = code.text();
            self.tell_text(state, hint, text);
            let letters = |at: usize| text[..at].chars().count() as u32;
            self.tell_caret([letters(code.sels[0].anchor), letters(code.sels[0].cursor)]);
            self.tell_position(code.line_of(code.sels[0].cursor) + 1, code.rope.len_lines());
        }
        self.column().min(wide, 0.0).open();
        code.tops();
        code.measured = self.next_id();
        code.cursor_rect = Rect::EMPTY;
        let caret = state.focused && self.window_focused && self.blink(code.moved);
        let rows = self.rows(code.row_count(), sizes.row);
        code.top_visible_line = code.line_at(rows.start);
        let line = code.line_of(code.sels[0].cursor);
        let vis_end = code.line_at(rows.end.saturating_sub(1));
        code.active_guide = code.show_indent_guides.then(|| code.active_indent_guide(line, code.top_visible_line, vis_end)).flatten();
        let paired = if state.focused { code.paired() } else { None };
        for row in rows {
            self.code_row(code, row, line, [state.focused, caret], paired, sizes, state.rect);
        }
        self.close();
        self.close();
        self.close();
    }

    /// One row: its selections, matches and bracket pair, its highlighted text, its cursors,
    /// and over it all, its line number. `line` is the primary cursor's; `shows` says whether
    /// the box has focus, and whether the cursor shows now (it blinks).
    #[allow(clippy::too_many_arguments)]
    fn code_row(&mut self, code: &mut CodeEditor, row: usize, line: usize, shows: [bool; 2], paired: Option<[usize; 2]>, sizes: Sizes, view: Rect) {
        let t = self.theme;
        let (this, from, to, start) = code.row_span(row);
        let ends = to == code.line_ends(this).1;
        let inline = !code.hints_on(this).is_empty() || code.ghost_on(this);
        let ctx = RowCtx { line: this, from, to, ends, start, sizes, inline };
        self.el().flow(Flow::Stack).fill(if this == line { t.hover } else { Color::NONE }).open();
        // Behind the text: selections, matches, the bracket pair.
        let picked = t.accent.with_alpha(if shows[0] { 0.35 } else { 0.2 });
        for range in code.sels.iter().map(Sel::range).filter(|range| !range.is_empty() && range.start <= to && range.end > from).collect::<Vec<_>>() {
            let left = self.code_x_at(code, ctx, range.start.max(from), true);
            let right = if range.end > to { self.code_x_at(code, ctx, to, false) + if ends { sizes.column } else { 0.0 } } else { self.code_x_at(code, ctx, range.end, false) };
            self.code_mark(left, right - left, sizes, picked, false);
        }
        let show_matches = code.finding.open || code.finding.external_highlight;
        let mut found = from;
        while let Some(range) = show_matches.then(|| code.next_match(found, to)).flatten() {
            let (left, right) = (self.code_x_at(code, ctx, range.start, true), self.code_x_at(code, ctx, range.end, false));
            self.code_mark(left, right - left, sizes, t.amber.with_alpha(0.3), false);
            found = range.end.max(range.start + 1);
        }
        for at in paired.into_iter().flatten().filter(|at| (from..to).contains(at)) {
            let left = self.code_x_at(code, ctx, at, true);
            self.code_mark(left, sizes.column, sizes, t.text_dim, true);
        }
        let first_row = from == code.rope.line_to_byte(this);
        if code.show_indent_guides && first_row {
            self.code_indent_guides(code, this, sizes);
        }
        self.code_letters(code, ctx);
        if inline {
            self.code_inline_overlays(code, ctx);
        }
        if !code.diagnostics.is_empty() {
            self.code_diagnostics(code, ctx);
        }
        // The cursors: the primary where the input method's window goes, the others as marks.
        for (nth, sel) in code.sels.iter().enumerate().filter(|(_, sel)| sel.cursor >= from && (sel.cursor < to || sel.cursor == to && ends)) {
            let x = sizes.text + self.code_x_at(code, ctx, sel.cursor, false);
            let blinks = shows[0] && shows[1];
            // The primary is a text box only while the box has focus: the focused text box's
            // cursor is watched for blinking.
            match nth {
                0 => code.cursor_rect = self.show_primary_caret(code.id, view, row, x, sizes, shows[0], blinks),
                _ => _ = self.el().size(1.0, sizes.line).fill(if blinks { t.text } else { Color::NONE }).place((Align::Start, Align::Center)).offset(x, 0.0).show(),
            }
        }
        self.code_numbers(code, this, first_row, line, sizes);
        self.close();
    }

    /// Paints crisp 1px vertical indent guides at each `tab_width` stop strictly below `line`'s
    /// visual indentation (skipping column 0).
    fn code_indent_guides(&mut self, code: &CodeEditor, line: usize, sizes: Sizes) {
        let tab = code.tab_width.max(1) as u32;
        let indent = code.indent_for_guides(line).min(tab.saturating_mul(64));
        if indent <= tab {
            return;
        }
        let t = self.theme;
        let dim = t.line.with_alpha(0.6);
        let active_col = code.active_guide.filter(|&(_, s, e)| (s..=e).contains(&line)).map(|(col, _, _)| col);
        let mut col = tab;
        while col < indent {
            let color = if active_col == Some(col) { t.line_strong } else { dim };
            self.el().size(1.0, sizes.row).fill(color).offset(sizes.text + col as f32 * sizes.column, 0.0).show();
            col += tab;
        }
    }

    /// Draws the primary caret box and returns its window-coordinate rectangle (falling back to
    /// `view` and scroll offset on the first pass before `drawn` settles).
    #[allow(clippy::too_many_arguments)]
    fn show_primary_caret(&mut self, id: Id, view: Rect, row: usize, x: f32, sizes: Sizes, focused: bool, blinks: bool) -> Rect {
        let ink = self.theme.text;
        let drawn = self.el().text("", sizes.font, ink).select(focused.then_some([0, 0]), blinks).place((Align::Start, Align::Center)).offset(x, 0.0).show().rect;
        if !drawn.is_empty() {
            return rect(drawn.x, drawn.y, 1.0, drawn.h.max(sizes.line));
        }
        if view.is_empty() {
            return Rect::EMPTY;
        }
        let scroll = self.scrolls.get(&id).copied().unwrap_or_default();
        rect(view.x + x - scroll[0], view.y + row as f32 * sizes.row + (sizes.row - sizes.line) / 2.0 - scroll[1], 1.0, sizes.line)
    }

    /// A mark behind a row's text, `left` units from its text start and so wide: filled, or
    /// (`ring`) outlined.
    fn code_mark(&mut self, left: f32, wide: f32, sizes: Sizes, color: Color, ring: bool) {
        let mark = self.el().size(wide.max(1.0), sizes.row).offset(sizes.text + left, 0.0);
        match ring {
            true => mark.border(color, 1.0).radius(2.0).show(),
            false => mark.fill(color).show(),
        };
    }

    /// A row's text, from byte `ctx.from` to `ctx.to` of `ctx.line` (the row starting at column
    /// `ctx.start`): a box per run of one colour, placed where it starts.
    fn code_letters(&mut self, code: &mut CodeEditor, ctx: RowCtx) {
        code.colour(ctx.line);
        let has_sem = !code.tokens_on(ctx.line).is_empty();
        if has_sem || ctx.inline {
            return self.code_letters_overlaid(code, ctx, has_sem);
        }
        let t = self.theme;
        let (base, line_end) = code.line_ends(ctx.line);
        let line_text = code.rope.slice(base..line_end);
        // Where the last piece went, and its byte: each piece is placed from there.
        let (mut begun, mut went) = (base, (0.0, ctx.start, ctx.from));
        for nth in 0..code.pieces.len() {
            let (end, sort) = code.pieces[nth];
            let (low, high) = (begun.max(ctx.from), (base + end).min(ctx.to).max(begun.max(ctx.from)));
            begun = base + end;
            // Each piece between tabs on its own: a tab is space, up to its stop.
            for (at, piece) in between_tabs_at(&line_text, base, low, high) {
                let (x, column) = self.code_x_str(&line_text[went.2 - base..at - base], code.tab_width, (went.0, went.1), ctx.sizes);
                went = (x, column, at);
                self.el().text(piece, ctx.sizes.font, sort.color(&t)).select(None, false).place((Align::Start, Align::Center)).offset(ctx.sizes.text + x, 0.0).show();
                self.check_piece(code, sort, at);
            }
        }
    }

    /// Draws a row's text when its line has semantic tokens and/or inline overlays.
    fn code_letters_overlaid(&mut self, code: &CodeEditor, ctx: RowCtx, has_sem: bool) {
        let t = self.theme;
        let (base, line_end) = code.line_ends(ctx.line);
        let line_text = code.rope.slice(base..line_end);
        let mut breaks = Vec::new();
        if ctx.inline {
            inline_breaks(code, ctx.line, base, &line_text, [ctx.from, ctx.to], &mut breaks);
        }
        let mut runs = Vec::new();
        let (mut begun, mut went) = (base, (0.0, ctx.start, ctx.from));
        for &(end, sort) in &code.pieces {
            let (low, high) = (begun.max(ctx.from), (base + end).min(ctx.to).max(begun.max(ctx.from)));
            begun = base + end;
            if low >= high {
                continue;
            }
            if has_sem {
                semantic_runs(&line_text, base, [low, high], sort.color(&t), code.tokens_on(ctx.line), &mut runs);
            } else {
                runs.clear();
                runs.push((low, high, sort.color(&t)));
            }
            self.emit_split_runs(code, ctx, (base, &line_text), &runs, &breaks, sort, &mut went);
        }
    }

    /// Emits `runs`, further splitting each at any inline overlay position in `breaks`.
    #[allow(clippy::too_many_arguments)]
    fn emit_split_runs(&mut self, code: &CodeEditor, ctx: RowCtx, line: (usize, &str), runs: &[(usize, usize, Color)], breaks: &[usize], sort: TokenKind, went: &mut (f32, u32, usize)) {
        for &(low, high, color) in runs {
            let mut cur = low;
            for &pos in breaks.iter().filter(|&&pos| pos > low && pos < high) {
                self.emit_code_run(code, ctx, line, [cur, pos], (color, sort), went);
                cur = pos;
            }
            self.emit_code_run(code, ctx, line, [cur, high], (color, sort), went);
        }
    }

    /// Draws one coloured doc-byte range `[low, high)` of `ctx.line` (splitting across tabs).
    fn emit_code_run(&mut self, code: &CodeEditor, ctx: RowCtx, (base, line_text): (usize, &str), [low, high]: [usize; 2], (color, sort): (Color, TokenKind), went: &mut (f32, u32, usize)) {
        for (at, piece) in between_tabs_at(line_text, base, low, high) {
            let (x, column) = self.code_x_str(&line_text[went.2 - base..at - base], code.tab_width, (went.0, went.1), ctx.sizes);
            *went = (x, column, at);
            let shift = if ctx.inline { self.code_inline_shift(code, ctx.line, ctx.from, at, true, ctx.sizes) } else { 0.0 };
            self.el().text(piece, ctx.sizes.font, color).select(None, false).place((Align::Start, Align::Center)).offset(ctx.sizes.text + x + shift, 0.0).show();
            self.check_piece(code, sort, at);
        }
    }

    /// Draws inline inlay hints and ghost completion text on `ctx`'s row.
    fn code_inline_overlays(&mut self, code: &CodeEditor, ctx: RowCtx) {
        let t = self.theme;
        let (base, line_end) = code.line_ends(ctx.line);
        let line_text = code.rope.slice(base..line_end);
        let mut g_pos_w: Option<(usize, f32)> = None;
        if let Some((_, g_col, g_text)) = code.ghost_text().filter(|(g_line, ..)| *g_line == ctx.line) {
            let pos = base + floor_boundary(&line_text, g_col);
            let first = ghost_first_line(g_text);
            if !first.is_empty() && pos >= ctx.from && (pos < ctx.to || pos == ctx.to && ctx.ends) {
                let x = self.code_x(code, ctx.from, pos, ctx.start, ctx.sizes) + self.code_hints_shift(code, ctx.line, ctx.from, pos, false, ctx.sizes);
                self.el().text(first, ctx.sizes.font, t.text_faint).select(None, false).place((Align::Start, Align::Center)).offset(ctx.sizes.text + x, 0.0).show();
                g_pos_w = Some((pos, self.measure_mono(first, ctx.sizes)));
            }
        }
        let (mut last_pos, mut same_extra) = (usize::MAX, 0.0f32);
        for hint in code.hints_on(ctx.line).iter().filter(|hint| !hint.text.is_empty()) {
            let pos = base + floor_boundary(&line_text, hint.col);
            if pos < ctx.from || pos > ctx.to || pos == ctx.to && !ctx.ends {
                continue;
            }
            same_extra = if pos == last_pos { same_extra } else { 0.0 };
            last_pos = pos;
            let g_shift = g_pos_w.filter(|(g_pos, _)| *g_pos <= pos).map_or(0.0, |(_, w)| w);
            let x = self.code_x(code, ctx.from, pos, ctx.start, ctx.sizes) + self.code_hints_shift(code, ctx.line, ctx.from, pos, false, ctx.sizes) + g_shift + same_extra;
            same_extra += self.draw_inlay_hint(&hint.text, ctx.sizes, x);
        }
    }

    /// Draws one inline inlay hint badge at `x` from the text start; returns its total advance.
    fn draw_inlay_hint(&mut self, text: &str, sizes: Sizes, x: f32) -> f32 {
        let t = self.theme;
        let wide = self.inlay_box_width(text, sizes);
        let high = (sizes.line + 2.0).min(sizes.row - 2.0).max(1.0);
        self.el()
            .size(wide, high)
            .fill(t.hover)
            .radius(3.0)
            .text(text, Self::inlay_font(sizes), t.text_faint)
            .text_align(Align::Center)
            .place((Align::Start, Align::Center))
            .offset(sizes.text + x + 2.0, 0.0)
            .show();
        wide + 4.0
    }

    /// Visual `[left, right]` x offsets (from the text start) for a diagnostic byte range on
    /// `ctx`'s row, or `None` if it does not touch this row.
    fn diag_span_x(&mut self, code: &CodeEditor, ctx: RowCtx, [d_start, d_end]: [usize; 2]) -> Option<[f32; 2]> {
        let (base, line_end) = code.line_ends(ctx.line);
        let line_text = code.rope.slice(base..line_end);
        let a = base + floor_boundary(&line_text, d_start);
        let b = base + ceil_boundary(&line_text, d_end.max(d_start));
        let touches = if a == b { a >= ctx.from && (a < ctx.to || a == ctx.to && ctx.ends) } else { a < ctx.to && b > ctx.from };
        if !touches {
            return None;
        }
        let (vis_from, vis_to) = (a.max(ctx.from), b.min(ctx.to));
        let left = self.code_x_at(code, ctx, vis_from, true);
        let right = if vis_to > vis_from { self.code_x_at(code, ctx, vis_to, false) } else { left + ctx.sizes.column };
        Some([left, right.max(left + ctx.sizes.column)])
    }

    /// Draws wavy diagnostic underlines for any diagnostics touching `ctx`'s row.
    fn code_diagnostics(&mut self, code: &CodeEditor, ctx: RowCtx) {
        let y = ((ctx.sizes.row + ctx.sizes.line) / 2.0 - 2.0).min(ctx.sizes.row - 4.0).max(0.0);
        for idx in code.diag_range(ctx.line) {
            let (span, color) = ([code.diagnostics[idx].start, code.diagnostics[idx].end], code.diagnostics[idx].color);
            let Some([left, right]) = self.diag_span_x(code, ctx, span) else { continue };
            let wide = (right - left).max(ctx.sizes.column);
            let path = wave_path(wide);
            self.el().size(wide, 4.0).outline(&path, 1.0, color).offset(ctx.sizes.text + left, y).show();
        }
    }

    /// Updates `code.hovered_byte`, `code.hovered_diag`, and `code.hovered_diag_rect` from the
    /// pointer position.
    fn update_code_hover(&mut self, code: &mut CodeEditor, state: &Response, sizes: Sizes) {
        let scroller = self.visible_boxes.scrollers.iter().find(|scroller| scroller.id == state.id).map(|scroller| scroller.rect);
        let (Some(whole), Some(p)) = (scroller, self.input.pointer.filter(|_| state.hovered)) else {
            (code.hovered_byte, code.hovered_diag) = (None, None);
            return;
        };
        if p.x - whole.x < sizes.numbers {
            (code.hovered_byte, code.hovered_diag) = (None, None);
            return;
        }
        code.tops();
        let offset = self.scrolls.get(&state.id).copied().unwrap_or_default();
        let row_f = (p.y - whole.y + offset[1]) / sizes.row;
        if row_f < 0.0 || row_f as usize >= code.row_count() {
            (code.hovered_byte, code.hovered_diag) = (None, None);
            return;
        }
        let row = row_f as usize;
        let rel_x = p.x - whole.x + offset[0] - sizes.text;
        code.hovered_byte = Some(self.code_at_x(code, row, rel_x, sizes));
        self.update_hovered_diagnostic(code, (whole, offset), (row, rel_x), sizes);
    }

    /// Updates `code.hovered_diag` and `code.hovered_diag_rect` for a pointer over `row` at `rel_x`.
    fn update_hovered_diagnostic(&mut self, code: &mut CodeEditor, (whole, offset): (Rect, [f32; 2]), (row, rel_x): (usize, f32), sizes: Sizes) {
        if code.diagnostics.is_empty() {
            code.hovered_diag = None;
            return;
        }
        let (line, from, to, start) = code.row_span(row);
        let ends = to == code.line_ends(line).1;
        let inline = !code.hints_on(line).is_empty() || code.ghost_on(line);
        let ctx = RowCtx { line, from, to, ends, start, sizes, inline };
        let mut found = None;
        for idx in code.diag_range(line) {
            let span = [code.diagnostics[idx].start, code.diagnostics[idx].end];
            if let Some([left, right]) = self.diag_span_x(code, ctx, span)
                && rel_x >= left
                && rel_x <= right
            {
                let y = whole.y + row as f32 * sizes.row - offset[1];
                found = Some((idx, rect(whole.x + sizes.text + left - offset[0], y, (right - left).max(sizes.column), sizes.row)));
                break;
            }
        }
        code.hovered_diag = found.map(|(idx, _)| idx);
        if let Some((_, area)) = found {
            code.hovered_diag_rect = area;
        }
    }

    /// While a screen reader listens, a spell-checked code box of up to `TOLD_WHOLE` bytes has
    /// the misspellings in all its comments and strings told, not only in those described.
    fn tell_code_spelling(&mut self, code: &mut CodeEditor) {
        let told_whole = self.listening && code.rope.len_bytes() <= crate::spell::TOLD_WHOLE;
        let (Some(language), Some(hooks), true) = (code.checked_in, self.asks.spelling.hooks(), told_whole) else { return };
        code.find_comments_and_strings();
        let (_, finding, parts) = &code.comments_and_strings;
        let text = code.flat.get_or_init(|| code.rope.text());
        (hooks.whole)(self, code.id, *finding, text, parts, language);
    }

    /// Has the piece of text just described, from byte `at` of the code, checked for spelling
    /// where it is a comment or string and the box asked.
    fn check_piece(&mut self, code: &CodeEditor, sort: TokenKind, at: usize) {
        let (Some(language), Some(hooks), TokenKind::Comment | TokenKind::String) = (code.checked_in, self.asks.spelling.hooks(), sort) else { return };
        (hooks.part)(&mut self.asks.spelling, code.id, self.tree.specs.len() as u32 - 1, at, language);
    }

    /// The line number, at the row's left however far it is scrolled sideways, over what
    /// scrolls under it; and beside it, for a line starting a block, the fold marker. Only a
    /// line's first row shows these (`first`).
    fn code_numbers(&mut self, code: &CodeEditor, line: usize, first: bool, current: usize, sizes: Sizes) {
        let t = self.theme;
        let across = self.scrolls.get(&code.id).map_or(0.0, |offset| offset[0]);
        self.row().size(sizes.numbers, sizes.row).fill(t.panel).offset(across, 0.0).pad((0.0, 0.0, 4.0, 0.0)).gap(2.0).align(Align::End, Align::Center).open();
        if first {
            let mut digits = [0u8; 20];
            let shown = number_text(line + 1, &mut digits);
            self.el().text(shown, sizes.font, if line == current { t.text } else { t.text_faint }).show();
        }
        let folded = code.folds.iter().any(|run| run[0] as usize == line + 1);
        match first && (folded || code.block(line).is_some()) {
            true => _ = self.el().icon(if folded { RIGHT } else { DOWN }, 12.0, t.text_faint).show(),
            false => _ = self.el().size(12.0, 12.0).show(),
        }
        self.close();
        if !code.gutter_marks.is_empty() {
            self.code_gutter_marks(code, line, first, across, sizes);
        }
    }

    /// Draws git-diff bars (`dot: false`) and breakpoint circles (`dot: true`) in the gutter for
    /// `line`.
    fn code_gutter_marks(&mut self, code: &CodeEditor, line: usize, first: bool, across: f32, sizes: Sizes) {
        for mark in code.gutter_marks_on(line) {
            if mark.dot && first {
                self.el().size(8.0, 8.0).radius(4.0).fill(mark.color).place((Align::Start, Align::Center)).offset(across + 4.0, 0.0).show();
            } else if !mark.dot {
                self.el().size(3.0, sizes.row).fill(mark.color).offset(across + sizes.numbers - 3.0, 0.0).show();
            }
        }
    }
}

/// Nearest UTF-8 character boundary in `text` at or before `at`.
fn floor_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// Nearest UTF-8 character boundary in `text` at or after `at`.
fn ceil_boundary(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while at < text.len() && !text.is_char_boundary(at) {
        at += 1;
    }
    at
}

/// First line of a ghost completion (without trailing CR).
fn ghost_first_line(text: &str) -> &str {
    text.split('\n').next().unwrap_or("").trim_end_matches('\r')
}

/// A wavy underline path spanning `wide` units inside a 4-unit-tall box.
fn wave_path(wide: f32) -> Path {
    const WAVE: f32 = 4.0;
    const RISE: f32 = 1.1;
    let end = (wide - 0.5).max(0.5);
    let (middle, mut path, mut x, mut up) = (2.0, Path::new(), 0.5f32.min(end), true);
    path.move_to(x, middle);
    while x < end - 0.01 {
        let half = (WAVE / 2.0).min(end - x);
        path.quad_to(x + half / 2.0, middle + if up { -2.0 * RISE } else { 2.0 * RISE }, x + half, middle);
        (x, up) = (x + half, !up);
    }
    path
}

/// Splits doc byte range `[low, high)` of `line` (starting at `base`) into coloured runs,
/// overlaying `tokens` over `fallback`.
fn semantic_runs(line: &str, base: usize, [low, high]: [usize; 2], fallback: Color, tokens: &[SemanticToken], out: &mut Vec<(usize, usize, Color)>) {
    out.clear();
    if low >= high {
        return;
    }
    let (mut cur, end) = (low - base, high - base);
    for tok in tokens {
        let (tok_start, tok_end) = (floor_boundary(line, tok.start), ceil_boundary(line, tok.end));
        if tok_end <= cur || tok_start >= tok_end {
            continue;
        }
        if tok_start >= end {
            break;
        }
        if tok_start > cur {
            out.push((base + cur, base + tok_start, fallback));
        }
        let stop = tok_end.min(end);
        out.push((base + tok_start.max(cur), base + stop, tok.color));
        cur = stop;
    }
    if cur < end {
        out.push((base + cur, base + end, fallback));
    }
}

/// Collects sorted unique doc byte positions strictly inside `(from, to)` where inline overlays sit
/// on `line`.
fn inline_breaks(code: &CodeEditor, line: usize, base: usize, text: &str, [from, to]: [usize; 2], out: &mut Vec<usize>) {
    out.clear();
    for hint in code.hints_on(line).iter().filter(|hint| !hint.text.is_empty()) {
        let pos = base + floor_boundary(text, hint.col);
        if pos > from && pos < to {
            out.push(pos);
        }
    }
    if let Some((_, g_col, g_text)) = code.ghost_text().filter(|(g_line, ..)| *g_line == line) {
        let pos = base + floor_boundary(text, g_col);
        if pos > from && pos < to && !ghost_first_line(g_text).is_empty() {
            out.push(pos);
        }
    }
    in_order(out, |pos| *pos);
    out.dedup();
}

/// Non-empty pieces of `line_text` (starting at doc byte `base`) in doc byte range `from..to`
/// between tabs, each with its doc start byte.
fn between_tabs_at(line_text: &str, base: usize, from: usize, to: usize) -> impl Iterator<Item = (usize, &str)> {
    let pieces = line_text[from - base..to - base].split('\t').scan(from, |at, piece| Some((std::mem::replace(at, *at + piece.len() + 1), piece)));
    pieces.filter(|(_, piece)| !piece.is_empty())
}

/// A number written into `digits`, as text.
fn number_text(mut number: usize, digits: &mut [u8; 20]) -> &str {
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (number % 10) as u8;
        number /= 10;
        if number == 0 {
            break;
        }
    }
    std::str::from_utf8(&digits[at..]).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::LocalClipboard;

    /// The text with `|` at each cursor and `[` `]` around each selection.
    fn shown(code: &CodeEditor) -> String {
        let mut marks: Vec<(usize, char)> = Vec::new();
        for sel in &code.sels {
            match sel.range().is_empty() {
                true => marks.push((sel.cursor, '|')),
                false => marks.extend([(sel.range().start, '['), (sel.range().end, ']')]),
            }
        }
        marks.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        let mut text = code.rope.text();
        for (at, mark) in marks {
            text.insert(at, mark);
        }
        text
    }

    /// Presses keys in a windowless code editor, and types.
    fn keys(code: &mut CodeEditor, keys: &[(Key, Mods)]) {
        let mut clipboard = LocalClipboard::default();
        for (key, mods) in keys {
            code.key(*key, *mods, 10, &mut clipboard);
        }
    }
    const NONE: Mods = Mods::NONE;
    const SHIFT: Mods = Mods::SHIFT;
    const CTRL: Mods = Mods::CTRL;

    /// What every line keeps, recomputed from scratch: as it must be after any edit.
    fn same_as_afresh(code: &CodeEditor) {
        let afresh = CodeEditor::new(code.rope.text(), code.syntax);
        assert_eq!(code.widths, afresh.widths, "the line widths of {:?}", code.rope.text());
        assert_eq!(code.rope.len_lines(), afresh.rope.len_lines());
        for line in 0..afresh.rope.len_lines() {
            assert_eq!(code.rope.line_to_byte(line), afresh.rope.line_to_byte(line), "line {line}");
        }
    }

    #[test]
    fn a_line_is_coloured_by_the_rules() {
        let mut pieces = Vec::new();
        let open = Syntax::RUST.line("let x: u32 = 0x1f; // done", 0, &mut pieces);
        assert_eq!(open, 0);
        let sorts: Vec<(&str, TokenKind)> = {
            let line = "let x: u32 = 0x1f; // done";
            let mut from = 0;
            pieces.iter().map(|(end, sort)| (&line[std::mem::replace(&mut from, *end)..*end], *sort)).collect()
        };
        assert_eq!(
            sorts,
            [
                ("let", TokenKind::Keyword),
                (" x: ", TokenKind::Plain),
                ("u32", TokenKind::Type),
                (" = ", TokenKind::Plain),
                ("0x1f", TokenKind::Number),
                ("; ", TokenKind::Plain),
                ("// done", TokenKind::Comment)
            ]
        );
        // A multi-line string and a block comment stay open and close on a later line.
        pieces.clear();
        assert_eq!(Syntax::RUST.line("let s = \"one", 0, &mut pieces), 2);
        pieces.clear();
        assert_eq!(Syntax::RUST.line("two\"; /* three", 2, &mut pieces), IN_COMMENT);
        assert_eq!(pieces, [(4, TokenKind::String), (6, TokenKind::Plain), (14, TokenKind::Comment)]);
        pieces.clear();
        assert_eq!(Syntax::RUST.line("four */ x", IN_COMMENT, &mut pieces), 0);
        assert_eq!(pieces, [(7, TokenKind::Comment), (9, TokenKind::Plain)]);
        // A character literal is a string, a lifetime is not; an escaped delimiter doesn't
        // close.
        pieces.clear();
        Syntax::RUST.line("f::<'a>('\\'', 'b', \"\\\"\")", 0, &mut pieces);
        assert_eq!(pieces, [(8, TokenKind::Plain), (12, TokenKind::String), (14, TokenKind::Plain), (17, TokenKind::String), (19, TokenKind::Plain), (23, TokenKind::String), (24, TokenKind::Plain)]);
        // Python's triple quotes span lines, its single ones don't.
        pieces.clear();
        assert_eq!(Syntax::PYTHON.line("x = \"\"\"doc", 0, &mut pieces), 2);
        assert_eq!(Syntax::PYTHON.line("y = 'no end", 0, &mut pieces), 0);
    }

    #[test]
    fn lines_are_kept_right_through_every_edit() {
        let mut code = CodeEditor::new("one\ntwo\r\nthree\n\tfour", &Syntax::PLAIN);
        same_as_afresh(&code);
        assert_eq!(code.widths, [3, 3, 5, 8]);
        for (at, removed, added) in [(0, 0, "zero\n"), (5, 4, ""), (2, 3, "a\nb\nc"), (0, 0, ""), (4, 6, "\r\n\r\n")] {
            let at = at.min(code.len_bytes());
            let end = (at + removed).min(code.len_bytes());
            code.change(vec![(at..end, added.to_string())], None, false);
            same_as_afresh(&code);
        }
        // And a change at more places than are patched one by one.
        let edits: Vec<_> = (0..100).map(|n| (0..0, format!("{n}\n"))).take(1).collect();
        code.change(edits, None, false);
        let many: Vec<(Range<usize>, String)> = (0..code.len_bytes()).step_by(2).map(|at| (at..at, "\n".to_string())).filter(|(range, _)| code.rope.is_char_boundary(range.start)).collect();
        code.change(many, None, false);
        same_as_afresh(&code);
    }

    #[test]
    fn what_is_left_open_is_read_only_as_far_as_needed_and_again_only_until_it_agrees() {
        let mut lines: Vec<String> = (0..1000).map(|n| format!("let x{n} = {n};")).collect();
        lines[10] = "/* a comment".into();
        lines[12] = "that ends */".into();
        let mut code = CodeEditor::new(lines.join("\n"), &Syntax::RUST);
        assert_eq!(code.open_at(11), IN_COMMENT);
        assert_eq!(code.sure, 12, "no further than asked");
        assert_eq!(code.open_at(900), 0);
        assert_eq!(code.sure, 901);
        // An edit far above: rescanned from there until it matches, and no further.
        let at = code.rope.line_to_byte(3);
        code.change(vec![(at..at, "1".into())], None, false);
        assert_eq!(code.sure, 4);
        assert_eq!(code.open_at(800), 0);
        assert_eq!(code.sure, 901, "it agreed again at once, and kept the rest");
        // An edit opening a comment: everything after it is inside.
        code.change(vec![(at..at, "/*".into())], None, false);
        assert_eq!(code.open_at(5), IN_COMMENT);
        assert_eq!(code.open_at(800), 0, "the comment ends at line 12");
        assert_eq!(code.open_at(11), IN_COMMENT);
        // Each state is what scanning every line from the start gives.
        let mut open = 0;
        for line in 0..code.rope.len_lines() {
            assert_eq!(code.open_at(line), open, "line {line}");
            open = code.syntax.read(&code.line_text(line), open, None);
        }
    }

    #[test]
    fn enter_keeps_the_indent_and_tab_indents() {
        let mut code = CodeEditor::new("fn main() {}", &Syntax::RUST);
        code.sels = vec![Sel::at(11)];
        keys(&mut code, &[(Key::Enter, NONE)]);
        assert_eq!(shown(&code), "fn main() {\n    |\n}", "after a bracket that opens, a step further; the closing one under");
        code.put("let x = 1;", true);
        keys(&mut code, &[(Key::Enter, NONE)]);
        assert_eq!(shown(&code), "fn main() {\n    let x = 1;\n    |\n}");
        keys(&mut code, &[(Key::Backspace, NONE)]);
        assert_eq!(shown(&code), "fn main() {\n    let x = 1;\n|\n}", "Backspace in spaces goes back a stop");
        keys(&mut code, &[(Key::Tab, NONE), (Key::Char('a'), CTRL), (Key::Tab, NONE)]);
        assert_eq!(code.text(), "    fn main() {\n        let x = 1;\n    \n    }", "Tab indents every line selected, but blank ones");
        keys(&mut code, &[(Key::Tab, SHIFT), (Key::Tab, SHIFT)]);
        assert_eq!(code.text(), "fn main() {\nlet x = 1;\n\n}");
        code.hard_tabs = true;
        code.sels = vec![Sel::at(12)];
        keys(&mut code, &[(Key::Tab, NONE)]);
        assert_eq!(shown(&code), "fn main() {\n\t|let x = 1;\n\n}");
        keys(&mut code, &[(Key::Char('z'), CTRL)]);
        assert_eq!(shown(&code), "fn main() {\n|let x = 1;\n\n}");
    }

    #[test]
    fn several_cursors_type_and_move_together() {
        let mut code = CodeEditor::new("one\ntwo\nthree", &Syntax::PLAIN);
        keys(&mut code, &[(Key::Down, Mods { ctrl: true, alt: true, shift: false }), (Key::Down, Mods { ctrl: true, alt: true, shift: false })]);
        assert_eq!(shown(&code), "|one\n|two\n|three");
        code.put("- ", true);
        assert_eq!(shown(&code), "- |one\n- |two\n- |three");
        keys(&mut code, &[(Key::End, NONE), (Key::Left, SHIFT)]);
        assert_eq!(shown(&code), "- on[e]\n- tw[o]\n- thre[e]");
        keys(&mut code, &[(Key::Char('x'), CTRL), (Key::Char('z'), CTRL)]);
        assert_eq!(shown(&code), "- on[e]\n- tw[o]\n- thre[e]", "undone, the cursors are back as they were");
        keys(&mut code, &[(Key::Home, NONE), (Key::Escape, NONE)]);
        assert_eq!(shown(&code), "|- one\n- two\n- three", "Escape leaves the main cursor: the first");
        // Overlapping cursors merge.
        code.sels = vec![Sel::at(1), Sel::at(2)];
        keys(&mut code, &[(Key::Home, NONE)]);
        assert_eq!(code.sels.len(), 1);
    }

    #[test]
    fn an_input_method_deletes_whole_characters_before_every_cursor() {
        let mut code = CodeEditor::new("a😀\nbe\u{301}", &Syntax::PLAIN);
        code.sels = vec![Sel::at(5), Sel::at(code.len_bytes())];
        code.delete_around(crate::text_edit::DeleteAround { before: 1, after: 0, in_code_points: false });
        assert_eq!(shown(&code), "a|\nbe|", "half an emoji takes it whole; an accent goes without its letter");
        keys(&mut code, &[(Key::Char('z'), CTRL)]);
        assert_eq!(code.text(), "a😀\nbe\u{301}", "undone at once");
    }

    #[test]
    fn an_input_method_delete_keeps_every_selection() {
        let mut code = CodeEditor::new("one two\nthree four", &Syntax::PLAIN);
        code.sels = vec![Sel { cursor: 7, anchor: 4, column: None }, Sel { cursor: 14, anchor: 18, column: None }];
        code.delete_around(crate::text_edit::DeleteAround { before: 1, after: 0, in_code_points: false });
        assert_eq!(shown(&code), "one[two]\nthree[four]");
        assert_eq!((code.sels[0].anchor, code.sels[0].cursor), (3, 6));
        assert_eq!((code.sels[1].anchor, code.sels[1].cursor), (16, 12), "made leftward, it stays so");
        keys(&mut code, &[(Key::Char('z'), CTRL)]);
        assert_eq!(code.text(), "one two\nthree four", "undone at once");
    }

    #[test]
    fn rows_follow_wrapping_and_folding() {
        let mut code = CodeEditor::new("fn a() {\n    one two three four five\n    six\n}\nend", &Syntax::RUST);
        code.wrap = true;
        code.fit(12);
        code.tops();
        assert_eq!(code.wraps, [1, 3, 1, 1, 1]);
        assert_eq!(code.row_count(), 7);
        let spans: Vec<String> = (0..7).map(|row| code.row_span(row)).map(|(_, from, to, _)| code.rope.slice(from..to).into_owned()).collect();
        assert_eq!(spans, ["fn a() {", "    one two ", "three four ", "five", "    six", "}", "end"]);
        // Down keeps its column across rows of one line.
        code.sels = vec![Sel::at(code.rope.line_to_byte(1) + 5)];
        keys(&mut code, &[(Key::Down, NONE)]);
        assert_eq!(code.place(code.sels[0].cursor), (2, 5));
        // Folding hides the block's lines; a cursor in them moves to the standing line.
        assert!(code.fold(0));
        code.tops();
        assert_eq!(code.row_count(), 3);
        assert_eq!((code.line_at(1), code.line_at(2)), (3, 4));
        assert_eq!(code.sels[0].cursor, 8);
        keys(&mut code, &[(Key::Down, NONE)]);
        assert_eq!(code.line_of(code.sels[0].cursor), 3, "Down goes past what is folded");
        // An edit on a fold's standing line unfolds it.
        code.sels = vec![Sel::at(2)];
        code.put("x", true);
        assert!(code.folds.is_empty());
        same_as_afresh(&code);
    }

    #[test]
    fn find_and_replace_with_case_and_whole_words() {
        let mut code = CodeEditor::new("Cat cat catalog\ncat", &Syntax::PLAIN);
        code.finding.words = "cat".into();
        assert_eq!(code.count(), (4, 0));
        code.finding.whole = true;
        assert_eq!(code.count(), (3, 0));
        code.finding.case = true;
        assert_eq!(code.count(), (2, 0));
        keys(&mut code, &[(Key::F(3), NONE)]);
        assert_eq!(shown(&code), "Cat [cat] catalog\ncat");
        assert_eq!(code.count(), (2, 1));
        keys(&mut code, &[(Key::F(3), NONE), (Key::F(3), NONE)]);
        assert_eq!(shown(&code), "Cat [cat] catalog\ncat", "it goes round");
        keys(&mut code, &[(Key::F(3), SHIFT)]);
        assert_eq!(shown(&code), "Cat cat catalog\n[cat]");
        code.finding.with = "dog".into();
        code.replace_one();
        assert_eq!(shown(&code), "Cat [cat] catalog\ndog");
        code.finding.case = false;
        code.replace_all();
        assert_eq!(code.text(), "dog dog catalog\ndog");
        keys(&mut code, &[(Key::Char('z'), CTRL)]);
        assert_eq!(code.text(), "Cat cat catalog\ndog", "replacing all is undone as one");
        // Non-ASCII letters are found case-insensitively.
        code.set_text("Ärger ärger");
        (code.finding.words, code.finding.whole) = ("ÄRGER".into(), false);
        assert_eq!(code.count().0, 2);
    }

    #[test]
    fn brackets_pair_only_in_code() {
        let mut code = CodeEditor::new("f(a, \"(\", [b]) // )\n{\n  g()\n}", &Syntax::RUST);
        code.sels = vec![Sel::at(1)];
        assert_eq!(code.paired(), Some([1, 13]));
        code.sels = vec![Sel::at(14)];
        assert_eq!(code.paired(), Some([13, 1]), "the one before the cursor, where none is after it");
        code.sels = vec![Sel::at(20)];
        assert_eq!(code.paired(), Some([20, 28]), "over lines");
        code.sels = vec![Sel::at(6)];
        assert_eq!(code.paired(), None, "a bracket in a quote pairs with nothing");
    }

    #[test]
    fn the_pointer_selects_by_letter_word_and_line() {
        let mut code = CodeEditor::new("one two\nthree", &Syntax::PLAIN);
        code.point(5, 1, true, NONE);
        code.point(10, 1, false, NONE);
        assert_eq!(shown(&code), "one t[wo\nth]ree");
        code.point(5, 2, true, NONE);
        assert_eq!(shown(&code), "one [two]\nthree");
        code.point(5, 3, true, NONE);
        assert_eq!(shown(&code), "[one two\n]three");
        code.point(10, 1, true, NONE);
        code.point(1, 1, true, Mods { alt: true, ..NONE });
        assert_eq!(code.sels.len(), 2, "a press with Alt is one cursor more");
        code.point(2, 1, true, Mods { alt: true, ..NONE });
        assert_eq!(code.sels.len(), 3);
    }

    /// Headless window for testing rendering and verifying partial redraws match full redraws.
    struct Headless {
        ui: Ui,
        screen: crate::surface::Surface,
    }

    impl Headless {
        fn new() -> Self {
            let mut ui = Ui::new(Box::new(crate::text::BuiltInFont), Box::new(LocalClipboard::default()));
            ui.resize(crate::geom::Size { w: 480.0, h: 240.0 }, 1.0);
            let screen = crate::surface::Surface::draw(&mut ui, 64);
            Headless { ui, screen }
        }
        fn run(&mut self, code: &mut CodeEditor) -> Rect {
            let changed = self.ui.run(&mut |ui| {
                ui.code_editor(code, "Source");
            });
            self.screen.redraw(&mut self.ui, changed);
            let afresh = crate::surface::Surface::draw(&mut self.ui, 64);
            assert_eq!(self.screen.pixels, afresh.pixels, "partial redraw ({changed:?}) differed from full redraw");
            changed
        }
        fn settle(&mut self, code: &mut CodeEditor) {
            self.run(code);
            self.run(code);
        }
        fn event(&mut self, event: crate::event::Event, code: &mut CodeEditor) {
            self.ui.event(event);
            self.run(code);
        }
        fn click(&mut self, at: crate::geom::Point, code: &mut CodeEditor) {
            use crate::event::{Button, Event};
            for ev in [Event::Move(at), Event::Press(Button::Left, NONE), Event::Release(Button::Left)] {
                self.event(ev, code);
            }
        }
        fn count_color(&self, color: Color) -> usize {
            self.screen.pixels.iter().filter(|&&px| px == color.0).count()
        }
        fn count_in_band(&self, y0: usize, y1: usize, pred: impl Fn(u32) -> bool) -> usize {
            let width = self.screen.width;
            let height = self.screen.pixels.len() / width.max(1);
            (y0.min(height)..y1.min(height)).flat_map(|y| &self.screen.pixels[y * width..(y + 1) * width]).filter(|&&px| pred(px)).count()
        }
    }

    #[test]
    fn semantic_tokens_override_syntax_and_redraw_cleanly() {
        let mut code = CodeEditor::new("let foo = bar;\nfn baz() {}\n// naïve café", &Syntax::RUST);
        let magenta = Color::rgb(0xff00ff);
        let cyan = Color::rgb(0x00ffff);
        // Unsorted input across lines is sorted by (line, start, end) for O(log N) lookup.
        code.set_semantic_tokens(vec![
            SemanticToken { line: 2, start: 4, end: 11, color: cyan },
            SemanticToken { line: 0, start: 10, end: 13, color: cyan },
            SemanticToken { line: 0, start: 4, end: 7, color: magenta },
            // Overlapping and out-of-bounds spans must never panic.
            SemanticToken { line: 0, start: 5, end: 6, color: Color::rgb(0x010203) },
            SemanticToken { line: 99, start: 0, end: 5, color: magenta },
        ]);
        assert_eq!(code.tokens_on(0).len(), 3);
        assert_eq!(code.tokens_on(0)[0].start, 4);
        assert_eq!(code.tokens_on(0)[2].start, 10);
        assert_eq!(code.tokens_on(1).len(), 0);
        assert_eq!(code.tokens_on(2).len(), 1);

        // Verify semantic_runs produces exact colour splits without overlap.
        let mut runs = Vec::new();
        let fallback = Color::rgb(0x0a0a0a);
        semantic_runs("let foo = bar;", 0, [0, 14], fallback, code.tokens_on(0), &mut runs);
        assert_eq!(runs, [(0, 4, fallback), (4, 7, magenta), (7, 10, fallback), (10, 13, cyan), (13, 14, fallback)]);

        // Render without tokens, then add tokens, then clear: partial redraw matches full redraw.
        code.clear_semantic_tokens();
        let mut w = Headless::new();
        w.settle(&mut code);
        assert_eq!(w.count_color(magenta), 0);
        assert_eq!(w.count_color(cyan), 0);

        code.set_semantic_tokens(vec![SemanticToken { line: 0, start: 4, end: 7, color: magenta }, SemanticToken { line: 0, start: 10, end: 13, color: cyan }]);
        w.run(&mut code);
        assert!(w.count_color(magenta) > 0, "semantic token colour must be drawn");
        assert!(w.count_color(cyan) > 0, "second semantic token colour must be drawn");

        code.clear_semantic_tokens();
        w.run(&mut code);
        assert_eq!(w.count_color(magenta), 0);
        assert_eq!(w.count_color(cyan), 0);
    }

    #[test]
    fn diagnostics_underline_hover_tooltip_and_redraw_cleanly() {
        let mut code = CodeEditor::new("let x: u32 = \"bad\";\nlet y = 1;\n", &Syntax::RUST);
        let err_color = Color::rgb(0xff0055);
        let warn_color = Color::rgb(0xffb400);
        let mut w = Headless::new();
        w.settle(&mut code);
        let baseline = w.screen.pixels.clone();
        assert!(code.hovered_diagnostic().is_none());

        // Unsorted diagnostics, including a zero-width span and an out-of-bounds line.
        code.set_diagnostics(vec![
            Diagnostic { line: 1, start: 10, end: 10, color: warn_color, message: "missing semicolon".into() },
            Diagnostic { line: 0, start: 13, end: 18, color: err_color, message: "expected u32, found &str".into() },
            Diagnostic { line: 50, start: 0, end: 4, color: err_color, message: "off end".into() },
        ]);
        w.run(&mut code);
        let sizes = w.ui.code_sizes(&code);
        let row_h = sizes.row as usize;
        // Row 0 has reddish wavy pixels; row 1 has warm amber wavy pixels.
        let reddish = |px: u32| ((px >> 16) & 0xff) > ((px >> 8) & 0xff) + 40;
        let amberish = |px: u32| ((px >> 16) & 0xff) > (px & 0xff) + 40 && ((px >> 8) & 0xff) > (px & 0xff) + 20;
        assert!(w.count_in_band(0, row_h + 4, reddish) > 0, "wavy diagnostic underline pixels must appear on row 0");
        assert!(w.count_in_band(row_h, 2 * row_h + 4, amberish) > 0, "zero-width diagnostic underline must render on row 1");

        // Compute the exact screen position of `"bad"` (bytes 13..18 on row 0) and hover it.
        let x_bad = 1.0 + sizes.text + 15.0 * sizes.column;
        let y_row0 = 1.0 + sizes.row * 0.5;
        w.ui.set_time(Duration::from_millis(100));
        w.event(crate::event::Event::Move(crate::geom::pt(x_bad, y_row0)), &mut code);
        assert_eq!(code.hovered_diagnostic().map(|d| d.message.as_str()), Some("expected u32, found &str"));

        // Resting over the diagnostic shows its tooltip cleanly with matching partial redraw.
        let before_tip = w.screen.pixels.clone();
        w.ui.set_time(Duration::from_secs(2));
        w.run(&mut code);
        assert_ne!(w.screen.pixels, before_tip, "hover tooltip should appear after rest delay");

        // Moving pointer off the diagnostic clears hovered_diagnostic and removes tooltip.
        w.event(crate::event::Event::Move(crate::geom::pt(1.0 + sizes.text + sizes.column, y_row0)), &mut code);
        assert!(code.hovered_diagnostic().is_none());

        // Moving into gutter also clears hovered_diagnostic.
        w.event(crate::event::Event::Move(crate::geom::pt(10.0, y_row0)), &mut code);
        assert!(code.hovered_diagnostic().is_none());

        // Clearing diagnostics removes underlines cleanly and restores baseline pixels.
        code.clear_diagnostics();
        w.run(&mut code);
        assert_eq!(w.screen.pixels, baseline);
    }

    #[test]
    fn inlay_hints_render_inline_shift_text_and_redraw_cleanly() {
        let mut code = CodeEditor::new("let x = 42;\nfoo(1, 2);\n", &Syntax::RUST);
        let mut w = Headless::new();
        w.settle(&mut code);
        let baseline = w.screen.pixels.clone();

        // Add unsorted inlay hints: mid-line type hint, duplicate-col hints, end-of-line hint, empty hint.
        code.set_inlay_hints(vec![
            InlayHint { line: 1, col: 4, text: "a:".into() },
            InlayHint { line: 0, col: 5, text: ": i32".into() },
            InlayHint { line: 0, col: 11, text: " // int".into() },
            InlayHint { line: 0, col: 5, text: "".into() },
        ]);
        w.run(&mut code);
        assert_ne!(w.screen.pixels, baseline, "inlay hints must render inline");

        // Clicking on shifted "42" after the `: i32` inlay hint lands on "42", not earlier.
        let sizes = w.ui.code_sizes(&code);
        let hint_w = w.ui.inlay_advance(": i32", sizes);
        let x_four = 1.0 + sizes.text + 8.0 * sizes.column + hint_w + 2.0;
        w.click(crate::geom::pt(x_four, 1.0 + sizes.row * 0.5), &mut code);
        assert_eq!(code.cursor(), (1, 9), "click after inline hint maps to byte 8 (column 9, '4')");

        // Clearing inlay hints restores layout cleanly.
        code.clear_inlay_hints();
        w.run(&mut code);
    }

    #[test]
    fn ghost_text_renders_accepts_on_tab_and_dismisses_on_escape() {
        let mut code = CodeEditor::new("fn main() {\n    let x = \n}", &Syntax::RUST);
        assert_eq!(code.ghost_text(), None);

        // Empty ghost text is ignored.
        code.set_ghost_text(1, 12, "");
        assert_eq!(code.ghost_text(), None);

        // Set ghost text at line 1, col 12 (end of "    let x = ").
        code.set_ghost_text(1, 12, "42;\n    println!(\"{x}\");");
        assert_eq!(code.ghost_text(), Some((1, 12, "42;\n    println!(\"{x}\");")));

        // Tab when cursor is elsewhere indents normally and keeps ghost text.
        code.sels = vec![Sel::at(0)];
        keys(&mut code, &[(Key::Tab, NONE)]);
        assert!(code.text().starts_with("    fn main()"));
        assert!(code.ghost_text().is_some());
        keys(&mut code, &[(Key::Char('z'), CTRL)]);

        // Tab when primary cursor has a selection ending at (1, 12) does not accept ghost text.
        let line1 = code.rope.line_to_byte(1);
        code.sels = vec![Sel { cursor: line1 + 12, anchor: line1 + 8, column: None }];
        keys(&mut code, &[(Key::Tab, NONE)]);
        assert!(code.ghost_text().is_some());
        keys(&mut code, &[(Key::Char('z'), CTRL)]);

        // Render with ghost text active, then accept via Tab in a headless window.
        code.sels = vec![Sel::at(line1 + 12)];
        let mut w = Headless::new();
        w.settle(&mut code);
        let with_ghost = w.screen.pixels.clone();
        code.clear_ghost_text();
        w.run(&mut code);
        assert_ne!(w.screen.pixels, with_ghost, "ghost text must render visibly");

        // Restore ghost text, focus editor, press Tab -> accepts ghost text and clears it.
        code.set_ghost_text(1, 12, "42;\n    println!(\"{x}\");");
        let sizes = w.ui.code_sizes(&code);
        w.click(crate::geom::pt(1.0 + sizes.text + 12.0 * sizes.column, 1.0 + sizes.row * 1.5), &mut code);
        assert_eq!(code.sels[0].cursor, line1 + 12);
        w.event(crate::event::Event::Key(Key::Tab, NONE), &mut code);
        assert_eq!(code.ghost_text(), None);
        assert_eq!(code.text(), "fn main() {\n    let x = 42;\n    println!(\"{x}\");\n}");

        // Undo reverses the ghost acceptance in a single step.
        w.event(crate::event::Event::Key(Key::Char('z'), CTRL), &mut code);
        assert_eq!(code.text(), "fn main() {\n    let x = \n}");

        // Escape dismisses active ghost text without leaving editor focus.
        code.set_ghost_text(1, 12, "99;");
        w.run(&mut code);
        w.event(crate::event::Event::Key(Key::Escape, NONE), &mut code);
        assert_eq!(code.ghost_text(), None);
        assert!(!code.escaped, "first Escape dismisses ghost text instead of arming focus exit");
    }

    #[test]
    fn gutter_marks_draw_diff_bars_and_breakpoint_dots_cleanly() {
        let mut code = CodeEditor::new("line 0\nline 1\nline 2\nline 3\n", &Syntax::PLAIN);
        let diff_green = Color::rgb(0x00e66e);
        let bp_red = Color::rgb(0xf51941);
        let mut w = Headless::new();
        w.settle(&mut code);
        assert_eq!(w.count_color(diff_green), 0);
        assert_eq!(w.count_color(bp_red), 0);

        // Both a diff bar and a breakpoint dot on line 1, plus a diff bar on line 2.
        code.set_gutter_marks(vec![
            GutterMark { line: 2, color: diff_green, dot: false },
            GutterMark { line: 1, color: bp_red, dot: true },
            GutterMark { line: 1, color: diff_green, dot: false },
            GutterMark { line: 50, color: bp_red, dot: true },
        ]);
        assert_eq!(code.gutter_marks_on(1).len(), 2);
        assert_eq!(code.gutter_marks_on(0).len(), 0);
        w.run(&mut code);
        assert!(w.count_color(diff_green) > 0, "git diff bar pixels must be drawn in gutter");
        assert!(w.count_color(bp_red) > 0, "breakpoint dot pixels must be drawn in gutter");

        // Clearing removes all gutter markers cleanly.
        code.clear_gutter_marks();
        w.run(&mut code);
        assert_eq!(w.count_color(diff_green), 0);
        assert_eq!(w.count_color(bp_red), 0);
    }

    #[test]
    fn all_ide_overlays_compose_cleanly_with_partial_redraw() {
        let mut code = CodeEditor::new("fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n", &Syntax::RUST);
        let mut w = Headless::new();
        w.settle(&mut code);

        code.set_semantic_tokens(vec![SemanticToken { line: 0, start: 3, end: 6, color: Color::rgb(0x78c8ff) }]);
        code.set_diagnostics(vec![Diagnostic { line: 1, start: 4, end: 9, color: Color::rgb(0xff5050), message: "sample warning".into() }]);
        code.set_inlay_hints(vec![InlayHint { line: 1, col: 5, text: ": i32".into() }]);
        code.set_ghost_text(1, 5, " + 0");
        code.set_gutter_marks(vec![GutterMark { line: 0, color: Color::rgb(0x3cd278), dot: false }, GutterMark { line: 1, color: Color::rgb(0xe63232), dot: true }]);
        w.run(&mut code);

        // Select across the line with inlay hint + ghost text + diagnostic.
        let line1 = code.rope.line_to_byte(1);
        code.sels = vec![Sel { cursor: line1 + 9, anchor: line1 + 4, column: None }];
        w.run(&mut code);

        // Place cursor at ghost position and accept via Tab.
        let pos = line1 + 5;
        code.sels = vec![Sel::at(pos)];
        let sizes = w.ui.code_sizes(&code);
        w.click(crate::geom::pt(1.0 + sizes.text + 5.0 * sizes.column, 1.0 + sizes.row * 1.5), &mut code);
        w.event(crate::event::Event::Key(Key::Tab, NONE), &mut code);
        assert_eq!(code.line_text(1), "    a + 0 + b");
        assert_eq!(code.ghost_text(), None);

        // Clear every overlay and verify partial redraw matches full redraw.
        code.clear_semantic_tokens();
        code.clear_diagnostics();
        code.clear_inlay_hints();
        code.clear_gutter_marks();
        w.run(&mut code);
    }

    #[test]
    fn lazy_text_cache_stays_empty_during_editing_rendering_and_invalidates_on_mutations() {
        let mut code = CodeEditor::new("fn main() {\n    let alpha = 1;\n    let beta = 2;\n}\n", &Syntax::RUST);
        assert!(code.flat.get().is_none(), "new() must not flatten");

        // Headless rendering, cursor movement, search, and editing never call text().
        let mut w = Headless::new();
        w.settle(&mut code);
        code.finding.words = "let".into();
        assert_eq!(code.count(), (2, 0));
        keys(&mut code, &[(Key::F(3), NONE)]);
        code.put("const", true);
        w.run(&mut code);
        assert!(code.flat.get().is_none(), "editing, searching, and painting must not populate lazy flat cache");

        // Calling text() materializes and caches the full flat string.
        assert_eq!(code.text(), "fn main() {\n    const alpha = 1;\n    let beta = 2;\n}\n");
        assert!(code.flat.get().is_some());

        // Undo invalidates the cache, and text() reflects the restored buffer.
        keys(&mut code, &[(Key::Char('z'), CTRL)]);
        assert!(code.flat.get().is_none(), "undo must invalidate flat cache");
        assert_eq!(code.text(), "fn main() {\n    let alpha = 1;\n    let beta = 2;\n}\n");

        // Redo invalidates the cache again.
        keys(&mut code, &[(Key::Char('y'), CTRL)]);
        assert!(code.flat.get().is_none(), "redo must invalidate flat cache");
        assert_eq!(code.text(), "fn main() {\n    const alpha = 1;\n    let beta = 2;\n}\n");

        // set_text() invalidates the cache.
        code.set_text("hello");
        assert!(code.flat.get().is_none(), "set_text must invalidate flat cache");
        assert_eq!(code.text(), "hello");
    }

    #[test]
    fn lsp_utf16_and_line_helpers_round_trip_ascii_multibyte_and_surrogates() {
        let sample = "ascii\né中🦀!\r\n🚀end";
        let code = CodeEditor::new(sample, &Syntax::PLAIN);
        assert_eq!(code.len_bytes(), sample.len());
        assert_eq!(code.line_text(0).as_ref(), "ascii");
        assert_eq!(code.line_text(1).as_ref(), "é中🦀!");
        assert_eq!(code.line_text(2).as_ref(), "🚀end");
        assert_eq!(code.line_text(99).as_ref(), "");

        // Every char boundary round-trips through byte_to_utf16/utf16_to_byte and byte_to_line_col/line_col_to_byte.
        for (byte, _) in sample.char_indices() {
            let u16_off = code.byte_to_utf16(byte);
            assert_eq!(u16_off, sample[..byte].encode_utf16().count(), "byte={byte}");
            assert_eq!(code.utf16_to_byte(u16_off), byte, "u16={u16_off}");
            let (line, col) = code.byte_to_line_col(byte);
            assert_eq!(code.line_col_to_byte(line, col), byte, "byte={byte} -> ({line}, {col})");
        }
        // End-of-document offsets.
        let total_u16 = sample.encode_utf16().count();
        assert_eq!(code.byte_to_utf16(sample.len()), total_u16);
        assert_eq!(code.utf16_to_byte(total_u16), sample.len());
        assert_eq!(code.utf16_to_byte(total_u16 + 10), sample.len());

        // Surrogate pair '🦀' on line 1 starts at UTF-16 col 2 ("é"(1) + "中"(1)) and occupies 2 UTF-16 units.
        let line1_start = "ascii\n".len();
        let crab_start = line1_start + "é中".len();
        let crab_end = line1_start + "é中🦀".len();
        assert_eq!(code.byte_to_line_col(crab_start), (1, 2));
        assert_eq!(code.byte_to_line_col(crab_end), (1, 4));
        // Mid-surrogate snaps down to start of '🦀'.
        assert_eq!(code.line_col_to_byte(1, 3), crab_start);
        assert_eq!(code.line_col_to_byte(1, 4), crab_end);

        // Surrogate pair '🚀' on line 2 occupies UTF-16 cols 0..2.
        let line2_start = "ascii\né中🦀!\r\n".len();
        assert_eq!(code.line_col_to_byte(2, 0), line2_start);
        assert_eq!(code.line_col_to_byte(2, 1), line2_start);
        assert_eq!(code.line_col_to_byte(2, 2), line2_start + "🚀".len());
        assert_eq!(code.line_col_to_byte(2, 999), sample.len());
    }

    #[test]
    fn large_file_middle_edits_undo_search_and_syntax_stay_consistent() {
        let lines = 15_000usize;
        let text: String = (0..lines).map(|i| format!("let v{i} = {i}; // row {i}\n")).collect();
        let mut code = CodeEditor::new(text, &Syntax::RUST);
        assert_eq!(code.rope.len_lines(), lines + 1);

        // Jump to middle (line 7,500) and scan syntax states up to line 7,520.
        code.go_to_line(7_500);
        assert_eq!(code.cursor(), (7_500, 1));
        assert_eq!(code.open_at(7_520), 0);
        assert_eq!(code.sure, 7_521);

        // Insert and delete at line 7,500 without flattening or invalidating lines above 7,500.
        code.put("/*note*/ ", true);
        assert_eq!(code.line_text(7_499).as_ref(), "/*note*/ let v7499 = 7499; // row 7499");
        assert_eq!(code.sure, 7_500, "lines above the edit remain cached");
        assert_eq!(code.open_at(7_520), 0);
        assert_eq!(code.sure, 7_521, "unchanged end state resumes cached tail immediately");

        // Multi-line search across chunk boundaries finds the inserted marker.
        code.finding.words = "/*note*/".into();
        code.finding.case = true;
        assert_eq!(code.count(), (1, 0));
        keys(&mut code, &[(Key::F(3), NONE)]);
        assert_eq!(code.cursor(), (7_500, 9));

        // Undo restores the exact original line and never flattens internally.
        keys(&mut code, &[(Key::Char('z'), CTRL)]);
        assert_eq!(code.line_text(7_499).as_ref(), "let v7499 = 7499; // row 7499");
        assert!(code.flat.get().is_none(), "large-file operations must never flatten the rope");
    }

    #[test]
    fn programmatic_lsp_edits_deltas_selection_and_cursor_rect() {
        let mut code = CodeEditor::new("fn main() {\n    let 🦀 = 1;\n}\n", &Syntax::RUST);
        assert_eq!((code.len_lines(), code.version(), code.selection(), code.cursor_byte()), (4, 0, 0..0, 0));
        assert!(code.take_edits().is_empty());

        // Go-to-definition style set_selection + selected_text with UTF-8 boundary clamping.
        let line1 = code.line_col_to_byte(1, 0);
        let crab_start = line1 + "    let ".len();
        let crab_end = crab_start + "🦀".len();
        code.set_selection(crab_start + 1, crab_end); // mid-char clamps down cleanly
        assert_eq!(code.selection(), crab_start..crab_end);
        assert_eq!(code.selected_text().as_ref(), "🦀");

        // replace_range is undoable, updates version, shifts cursor, and emits exact UTF-16 LSP delta.
        code.replace_range(crab_start..crab_end, "ferris");
        assert_eq!(code.version(), 1);
        assert_eq!(code.line_text(1).as_ref(), "    let ferris = 1;");
        let edits = code.take_edits();
        assert_eq!(edits.len(), 1);
        assert_eq!((edits[0].start, edits[0].end, edits[0].text.as_str()), ((1, 8), (1, 10), "ferris"));
        assert!(code.take_edits().is_empty());

        // Atomic batch apply_edits (unsorted + out-of-bounds clamped) undoes in one step.
        let end_num = code.line_col_to_byte(1, 17);
        code.apply_edits(&[(end_num..end_num + 1, "42".into()), (0..2, "pub fn".into())]);
        assert_eq!(code.version(), 2);
        assert_eq!(code.line_text(0).as_ref(), "pub fn main() {");
        assert_eq!(code.line_text(1).as_ref(), "    let ferris = 42;");
        assert_eq!(code.take_edits().len(), 2);

        // Single undo reverts both hunks of apply_edits and emits inverse deltas.
        keys(&mut code, &[(Key::Char('z'), CTRL)]);
        assert_eq!(code.version(), 3);
        assert_eq!(code.line_text(0).as_ref(), "fn main() {");
        assert_eq!(code.line_text(1).as_ref(), "    let ferris = 1;");
        assert_eq!(code.take_edits().len(), 2);

        // cursor_rect reports window coordinates when visible and Rect::EMPTY when scrolled off-screen.
        let mut ui = Ui::new(Box::new(crate::text::BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(crate::geom::Size { w: 400.0, h: 120.0 }, 1.0);
        let many: String = (0..200).map(|i| format!("let x_{i} = {i};\n")).collect();
        code.set_text(many);
        assert!(code.take_edits().is_empty(), "set_text resets incremental deltas");
        let target = code.line_col_to_byte(2, 4);
        code.set_cursor(target);
        assert_eq!(code.cursor_byte(), target);
        ui.run(&mut |ui| _ = ui.code_editor(&mut code, "Source"));
        ui.run(&mut |ui| _ = ui.code_editor(&mut code, "Source"));
        let r = code.cursor_rect();
        assert!(!r.is_empty() && r.x > 0.0 && r.y > 0.0 && r.h > 0.0, "visible cursor rect was {r:?}");

        // Move cursor to line 180 without revealing (scroll stays at top) -> cursor_rect is EMPTY.
        code.sels = vec![Sel::at(code.line_col_to_byte(180, 0))];
        code.reveal = false;
        ui.run(&mut |ui| _ = ui.code_editor(&mut code, "Source"));
        assert_eq!(code.cursor_rect(), Rect::EMPTY, "off-screen cursor must report Rect::EMPTY");
    }

    #[test]
    fn pending_edits_overflow_flag_tracks_cap_and_resets_on_take_and_set_text() {
        let mut code = CodeEditor::new("", &Syntax::PLAIN);
        assert!(!code.edits_overflowed());

        // Exactly MAX_PENDING_EDITS (1,024) single edits fit without overflowing.
        for _ in 0..MAX_PENDING_EDITS {
            let end = code.len_bytes();
            code.replace_range(end..end, "a");
        }
        assert!(!code.edits_overflowed(), "exactly {MAX_PENDING_EDITS} edits must not overflow");
        assert_eq!(code.pending_edits.len(), MAX_PENDING_EDITS);

        // Edit #1,025 (and any further edits) overflows; pending_edits stays capped at 1,024.
        let end = code.len_bytes();
        code.replace_range(end..end, "b");
        assert!(code.edits_overflowed(), "edit #{} must flag overflow", MAX_PENDING_EDITS + 1);
        assert_eq!(code.pending_edits.len(), MAX_PENDING_EDITS);
        let end = code.len_bytes();
        code.replace_range(end..end, "c");
        assert!(code.edits_overflowed());
        assert_eq!(code.pending_edits.len(), MAX_PENDING_EDITS);

        // take_edits drains the 1,024 recorded edits and resets edits_overflowed to false.
        let drained = code.take_edits();
        assert_eq!(drained.len(), MAX_PENDING_EDITS);
        assert!(!code.edits_overflowed());
        assert!(code.take_edits().is_empty());

        // Subsequent edits after draining are recorded cleanly without overflow.
        code.replace_range(0..1, "Z");
        assert!(!code.edits_overflowed());
        let next = code.take_edits();
        assert_eq!(next.len(), 1);
        assert_eq!((next[0].range.clone(), next[0].text.as_str()), (0..1, "Z"));

        // Large batch apply_edits (> MAX_PENDING_EDITS) flags overflow and caps queued edits.
        let batch_len = MAX_PENDING_EDITS + 25;
        code.set_text("x".repeat(batch_len));
        assert!(!code.edits_overflowed());
        let batch: Vec<(Range<usize>, String)> = (0..batch_len).map(|i| (i..i + 1, "y".into())).collect();
        code.apply_edits(&batch);
        assert!(code.edits_overflowed());
        assert_eq!(code.text().len(), batch_len);
        assert!(code.text().bytes().all(|b| b == b'y'));
        let drained_batch = code.take_edits();
        assert_eq!(drained_batch.len(), MAX_PENDING_EDITS);
        assert!(!code.edits_overflowed());

        // set_text clears overflow state and pending_edits.
        let batch2: Vec<(Range<usize>, String)> = (0..batch_len).map(|i| (i..i + 1, "z".into())).collect();
        code.apply_edits(&batch2);
        assert!(code.edits_overflowed());
        code.set_text("fresh");
        assert!(!code.edits_overflowed());
        assert!(code.take_edits().is_empty());

        // Subsequent edits after set_text are recorded cleanly.
        code.replace_range(5..5, "!");
        assert!(!code.edits_overflowed());
        let after_reset = code.take_edits();
        assert_eq!(after_reset.len(), 1);
        assert_eq!(after_reset[0].text, "!");
        assert_eq!(code.text(), "fresh!");
    }

    #[test]
    fn const_syntax_builders_and_case_insensitive_highlighting() {
        const SQL: Syntax = Syntax::new().keywords(&["select", "from", "where"]).types(&["int", "varchar"]).case_insensitive(true).line_comment("--");
        const SQL_STRINGS: &[StringSyntax] = &[StringSyntax::new("'", "'").multiline(true)];
        const SQL_FULL: Syntax = SQL.block_comment("/*", "*/").strings(SQL_STRINGS).capitalized_types(false).indent_after("(");
        assert_eq!(Syntax::default(), Syntax::PLAIN);
        assert_eq!(StringSyntax::default(), StringSyntax::new("\"", "\""));
        assert!(StringSyntax::new("'", "'").char_literal(true).char_literal);
        assert_eq!(SQL_FULL.indent_after, "(");

        fn tokens<'a>(syntax: &Syntax, line: &'a str) -> Vec<(&'a str, TokenKind)> {
            let mut pieces = Vec::new();
            syntax.line(line, 0, &mut pieces);
            let mut from = 0;
            pieces.into_iter().map(|(end, kind)| (&line[std::mem::replace(&mut from, end)..end], kind)).collect()
        }

        assert_eq!(
            tokens(&SQL, "SELECT id FROM users WHERE count > 0 -- int\n"),
            [
                ("SELECT", TokenKind::Keyword),
                (" id ", TokenKind::Plain),
                ("FROM", TokenKind::Keyword),
                (" users ", TokenKind::Plain),
                ("WHERE", TokenKind::Keyword),
                (" count > ", TokenKind::Plain),
                ("0", TokenKind::Number),
                (" ", TokenKind::Plain),
                ("-- int\n", TokenKind::Comment),
            ]
        );
        assert_eq!(tokens(&SQL, "Int VARCHAR int"), [("Int", TokenKind::Type), (" ", TokenKind::Plain), ("VARCHAR", TokenKind::Type), (" ", TokenKind::Plain), ("int", TokenKind::Type)]);
        // Built-in Syntax::RUST remains case-sensitive: "FN" and "LET" are capitalized types, not keywords, and "u32" vs "U32".
        assert_eq!(
            tokens(&Syntax::RUST, "FN LET fn let"),
            [("FN", TokenKind::Type), (" ", TokenKind::Plain), ("LET", TokenKind::Type), (" ", TokenKind::Plain), ("fn", TokenKind::Keyword), (" ", TokenKind::Plain), ("let", TokenKind::Keyword)]
        );
    }

    #[test]
    fn public_multi_cursor_and_next_occurrence_api() {
        let mut code = CodeEditor::new("foo bar\nfoo baz\nfoo qux", &Syntax::PLAIN);
        assert_eq!(code.cursor_count(), 1);
        assert_eq!(code.selections(), vec![0..0]);

        // Above from row 0 does not add a bogus cursor on the same row.
        assert!(!code.add_cursor_above());
        assert_eq!(code.cursor_count(), 1);

        // Below adds cursors on row 1 and row 2, then stops at the bottom row.
        assert!(code.add_cursor_below());
        assert!(code.add_cursor_below());
        assert!(!code.add_cursor_below());
        assert_eq!(code.cursor_count(), 3);
        assert_eq!(code.selections(), vec![0..0, 8..8, 16..16]);

        // Clearing extra cursors keeps only the primary cursor.
        code.clear_extra_cursors();
        assert_eq!(code.cursor_count(), 1);
        assert_eq!(code.selections(), vec![0..0]);

        // From row 2, add_cursor_above adds row 1 and row 0.
        code.set_cursor(18); // "fo|o qux"
        assert!(code.add_cursor_above());
        assert!(code.add_cursor_above());
        assert!(!code.add_cursor_above());
        assert_eq!(code.cursor_count(), 3);
        code.clear_extra_cursors();

        // add_next_occurrence selects word under cursor first, then each next occurrence (wrapping), then returns false.
        code.set_cursor(9); // inside second "foo" (8..11)
        assert!(code.add_next_occurrence());
        assert_eq!(code.selections(), vec![8..11]);
        assert!(code.add_next_occurrence());
        assert_eq!(code.selections(), vec![8..11, 16..19]);
        assert!(code.add_next_occurrence());
        assert_eq!(code.selections(), vec![8..11, 16..19, 0..3]);
        assert!(!code.add_next_occurrence(), "no remaining unselected occurrences");

        // Typing replaces all three occurrences simultaneously.
        code.put("cat", true);
        assert_eq!(code.text(), "cat bar\ncat baz\ncat qux");
        code.clear_extra_cursors();

        // Native Ctrl+D behaves identically.
        code.set_cursor(1);
        keys(&mut code, &[(Key::Char('d'), CTRL), (Key::Char('d'), CTRL)]);
        assert_eq!(code.selections(), vec![0..3, 8..11]);
    }

    #[test]
    fn public_code_folding_api_shrinks_row_count() {
        let sample = "fn a() {\n    if true {\n        x();\n    }\n    y();\n}\nfn b() {\n    z();\n}\n";
        let mut code = CodeEditor::new(sample, &Syntax::RUST);
        code.tops();
        let full_rows = code.row_count();
        assert_eq!(full_rows, 10);
        assert_eq!(code.folded_count(), 0);
        assert!(!code.is_folded(0));

        // Toggle fold on line 0 shrinks row count and sets is_folded(0).
        assert!(code.toggle_fold(0));
        code.tops();
        assert!(code.is_folded(0));
        assert_eq!(code.folded_count(), 1);
        assert!(code.row_count() < full_rows, "folding line 0 must reduce row_count ({} < {full_rows})", code.row_count());

        // Non-foldable line returns false.
        assert!(!code.toggle_fold(5));
        assert!(!code.toggle_fold(999));

        // Unfolding restores full row count.
        assert!(code.toggle_fold(0));
        code.tops();
        assert_eq!(code.folded_count(), 0);
        assert_eq!(code.row_count(), full_rows);

        // toggle_fold_at_cursor from inside nested `if` folds the innermost enclosing block (line 1).
        code.set_cursor(code.line_col_to_byte(2, 8));
        assert!(code.toggle_fold_at_cursor());
        assert!(code.is_folded(1));
        assert!(!code.is_folded(0));
        // Calling again on the standing header line unfolds line 1.
        assert!(code.toggle_fold_at_cursor());
        assert!(!code.is_folded(1));

        // fold_all folds all top-level blocks without nesting inside already-folded spans.
        code.fold_all();
        code.tops();
        assert_eq!(code.folded_count(), 2);
        assert!(code.is_folded(0));
        assert!(!code.is_folded(1));
        assert!(code.is_folded(6));
        assert!(code.row_count() < full_rows);

        // unfold_all clears every fold and restores full row count.
        code.unfold_all();
        code.tops();
        assert_eq!(code.folded_count(), 0);
        assert_eq!(code.row_count(), full_rows);
    }

    #[test]
    fn first_frame_centered_reveal_scrolls_and_keeps_selection() {
        let many: String = (1..=200).map(|i| format!("    let line_{i} = {i};\n")).collect();
        let mut code = CodeEditor::new(many, &Syntax::RUST);
        code.go_to_line_centered(120);
        let mut ui = Ui::new(Box::new(crate::text::BuiltInFont), Box::new(LocalClipboard::default()));
        ui.resize(crate::geom::Size { w: 480.0, h: 240.0 }, 1.0);
        // Single first frame must settle reveal without dropping it or losing cursor position.
        ui.run(&mut |ui| _ = ui.code_editor(&mut code, "Source"));
        assert_eq!(code.cursor(), (120, 5));
        let r = code.cursor_rect();
        assert!(!r.is_empty(), "first-frame go_to_line_centered must yield a visible cursor_rect");
        assert!(r.y > 40.0 && r.y < 140.0, "centered cursor should sit near top 35% of 240px viewport, got y={}", r.y);
        assert!(code.top_visible_line() > 100 && code.top_visible_line() < 120, "top_visible_line={}", code.top_visible_line());

        // reveal_centered preserves a multi-character selection across the jump.
        let line180 = code.line_col_to_byte(179, 4);
        code.set_selection(line180, line180 + 3);
        code.reveal_centered();
        ui.run(&mut |ui| _ = ui.code_editor(&mut code, "Source"));
        assert_eq!(code.selected_text().as_ref(), "let");
        assert!(!code.cursor_rect().is_empty());
        assert!(code.top_visible_line() > 160 && code.top_visible_line() < 180);
    }

    #[test]
    fn indent_guides_hover_gutter_click_external_highlight_and_suppress_menu() {
        let sample = "fn main() {\n    if ok {\n        work();\n\n        more();\n    }\n}\n";
        let mut code = CodeEditor::new(sample, &Syntax::RUST);
        let mut w = Headless::new();
        w.settle(&mut code);
        let baseline = w.screen.pixels.clone();
        assert!(code.gutter_width() > 20.0);
        assert_eq!(code.top_visible_line(), 0);
        assert_eq!(code.hovered_byte(), None);
        assert_eq!(code.take_gutter_click(), None);

        // Enabling show_indent_guides paints vertical hairlines (including blank line inheritance) with partial-redraw parity.
        code.show_indent_guides = true;
        code.set_cursor(code.line_col_to_byte(2, 8));
        w.run(&mut code);
        assert_ne!(w.screen.pixels, baseline, "indent guides must render visibly when enabled");
        code.show_indent_guides = false;
        code.set_cursor(0);
        w.run(&mut code);
        assert_eq!(w.screen.pixels, baseline, "disabling indent guides restores exact baseline pixels");

        // External highlight query highlights matches without opening the built-in find bar.
        code.set_highlight_query("work", true, true);
        w.run(&mut code);
        assert!(!code.finding.open, "external highlight must not open the built-in find bar");
        assert_ne!(w.screen.pixels, baseline, "external highlight query must paint match boxes");
        code.clear_highlight_query();
        w.run(&mut code);
        assert_eq!(w.screen.pixels, baseline);

        // hovered_byte maps pointer over text area to exact byte offset and None over gutter.
        let sizes = w.ui.code_sizes(&code);
        w.event(crate::event::Event::Move(crate::geom::pt(1.0 + sizes.text + 3.0 * sizes.column, 1.0 + sizes.row * 0.5)), &mut code);
        assert_eq!(code.hovered_byte(), Some(3), "hovering column 3 on line 0 ('m' in main) returns byte 3");
        w.event(crate::event::Event::Move(crate::geom::pt(8.0, 1.0 + sizes.row * 0.5)), &mut code);
        assert_eq!(code.hovered_byte(), None, "hovering over the gutter returns None");

        // Clicking left breakpoint margin (< 16px) records clicked_gutter without wiping selection.
        code.set_selection(3, 7); // "main"
        w.run(&mut code);
        w.click(crate::geom::pt(8.0, 1.0 + sizes.row * 2.5), &mut code);
        assert_eq!(code.take_gutter_click(), Some(2));
        assert_eq!(code.take_gutter_click(), None);
        assert_eq!(code.selection(), 3..7, "breakpoint margin click must not wipe selection");

        // Clicking the fold chevron on foldable line 0 toggles fold without recording a gutter click.
        w.click(crate::geom::pt(1.0 + code.gutter_width() - 6.0, 1.0 + sizes.row * 0.5), &mut code);
        assert!(code.is_folded(0));
        assert_eq!(code.take_gutter_click(), None);
        code.unfold_all();
        w.run(&mut code);

        // suppress_context_menu prevents the built-in edit context menu on right-click.
        code.suppress_context_menu = true;
        w.run(&mut code);
        let before_rc = w.screen.pixels.clone();
        let text_pt = crate::geom::pt(1.0 + sizes.text + 2.0 * sizes.column, 1.0 + sizes.row * 0.5);
        for ev in [crate::event::Event::Move(text_pt), crate::event::Event::Press(crate::event::Button::Right, NONE), crate::event::Event::Release(crate::event::Button::Right)] {
            w.event(ev, &mut code);
        }
        assert_eq!(w.screen.pixels, before_rc, "suppress_context_menu must prevent built-in context menu");
    }
}
