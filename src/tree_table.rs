//! Multi-column expandable trees: a table whose first column is a hierarchical tree.
//!
//! ```ignore
//! const COLUMNS: [Column; 2] = [Column::new("Name"), Column::new("Size").px(80.0).align(Align::End)];
//!
//! if ui.tree_table_with(&mut app.tree_table, &COLUMNS, 24.0, |under| app.items_under(under), |ui, state, row| {
//!     let id = state.item(row);
//!     ui.tree_table_row_with(state, row, |ui| {
//!         ui.note(&app.size_of(id));
//!     });
//! }).changed {
//!     app.resort(&app.tree_table.table.sort);
//!     app.tree_table.refresh();
//! }
//! ```
//!
//! Composes [`Table`] (column headers, sorting, dragging to resize or reorder, column menu,
//! horizontal scrolling and frozen columns) with [`TreeView`] (lazy hierarchy, flattened visible
//! rows, multi-selection and tree keyboard navigation). Only visible rows are described.
//!
//! Column 0 is rendered automatically by [`Ui::tree_table_row`] with the item's nesting indent,
//! disclosure chevron (or matching spacer for leaves) and name; describe Cells `1..N` afterwards
//! and close the row. A single [`Ui::close`] closes the entire tree table opened by
//! [`Ui::tree_table`].
//!
//! Screen readers hear a table (`Role::Table`) of column headers and selectable rows
//! (`Role::TableRow`) carrying each item's tree `level`, `expanded` state and `Role::Cell`
//! children.
use crate::color::Color;
use crate::event::Mods;
use crate::layout::Align;
use crate::table::{Column, Table};
use crate::tree_view::{ARROW, STEP, TreeItem, TreeView};
use crate::ui::{Response, Ui};
use crate::widgets::{DOWN, RIGHT};
use std::ops::Range;

/// Combined state for a multi-column expandable tree table, kept by the app (one per tree table).
///
/// Holds [`Table`] state (column widths, sort order, column order, hidden and frozen columns)
/// alongside [`TreeView`] state (expanded hierarchy, flattened visible rows, multi-selection and
/// keyboard focus).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TreeTable {
    /// Column widths, sort keys, column order, hidden columns and frozen column count.
    pub table: Table,
    /// Expanded hierarchy, flattened visible rows, selection and keyboard navigation state.
    pub tree: TreeView,
}

impl TreeTable {
    /// Creates an empty tree table with default column and tree state.
    pub fn new() -> Self {
        Self::default()
    }
    /// Creates a tree table whose items with these ids are expanded as soon as they show.
    pub fn with_expanded(items: &[usize]) -> Self {
        Self { table: Table::default(), tree: TreeView::with_expanded(items) }
    }
    /// Number of currently visible rows.
    pub fn len(&self) -> usize {
        self.tree.len()
    }
    /// Whether no row is currently visible.
    pub fn is_empty(&self) -> bool {
        self.tree.is_empty()
    }
    /// The app's id for the item in `row`.
    pub fn item(&self, row: usize) -> usize {
        self.tree.item(row)
    }
    /// The nesting depth of `row` (0 at the top level).
    pub fn depth(&self, row: usize) -> u32 {
        self.tree.depth(row)
    }
    /// Whether the item in `row` is currently expanded.
    pub fn is_expanded(&self, row: usize) -> bool {
        self.tree.is_expanded(row)
    }
    /// Whether the item in `row` has children and can be expanded.
    pub fn has_children(&self, row: usize) -> bool {
        self.tree.has_children(row)
    }
    /// Asks again for all items on the next run: the app's items or sort order changed. Expanded
    /// items stay expanded.
    pub fn refresh(&mut self) {
        self.tree.refresh();
    }
}

/// Multi-column expandable trees: only visible rows are described.
impl Ui {
    /// Opens a multi-column tree table: sortable, resizable, reorderable column headers over a
    /// vertically and horizontally scrolling tree of virtualized rows.
    ///
    /// Returns `(table_response, visible_rows)`. `table_response.changed` is set when clicking a
    /// header changed `state.table.sort`. Describe each visible row with
    /// [`tree_table_row`](Self::tree_table_row) (or
    /// [`tree_table_row_with`](Self::tree_table_row_with)), then call [`close`](Self::close) once
    /// to close the entire tree table.
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn tree_table(&mut self, state: &mut TreeTable, columns: &[Column], row: f32, under: impl FnMut(Option<usize>) -> Vec<TreeItem>) -> (Response, Range<usize>) {
        state.tree.ensure_rows(under);
        let table_resp = self.table_of_rows(&mut state.table, columns);
        let body_id = self.open.last().map_or(0, |open| self.tree.specs[open.at as usize].id);
        let room = self.rooms.get(&self.next_id()).map_or(0.0, |read| read[1]);
        self.join_next = true;
        let shown = self.rows(state.tree.len(), row);
        let high = self.open.last().filter(|open| open.row > 0.0).map_or(row, |open| open.row);
        // Focus moves to its target row if in view; else the body scrolls vertically (preserving
        // horizontal scroll) and focus moves on the next run.
        match state.tree.take_going().filter(|to| *to < state.tree.len()) {
            Some(to) if shown.contains(&to) => self.set_focus(self.id(state.tree.item(to))),
            Some(to) => {
                let (was, top) = (self.scrolls.get(&body_id).copied().unwrap_or_default(), to as f32 * high);
                self.scrolls.insert(body_id, [was[0], was[1].min(top).max(top + high - room).max(0.0)]);
                state.tree.set_going(to);
                self.again = true;
            }
            None => {}
        }
        (table_resp, shown)
    }

    /// Like [`tree_table`](Self::tree_table), but calls `draw` for each visible row and closes
    /// the tree table automatically.
    #[inline]
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn tree_table_with(
        &mut self,
        state: &mut TreeTable,
        columns: &[Column],
        row: f32,
        under: impl FnMut(Option<usize>) -> Vec<TreeItem>,
        mut draw: impl FnMut(&mut Self, &mut TreeTable, usize),
    ) -> Response {
        let (resp, shown) = self.tree_table(state, columns, row, under);
        for r in shown {
            draw(self, state, r);
        }
        self.close();
        resp
    }

    /// Opens a row of a [`tree_table`](Self::tree_table) and renders Cell 0 (the level indent,
    /// disclosure chevron or leaf spacer, and item name).
    ///
    /// Leaves the row open so you can describe Cells `1..N`, then call [`close`](Self::close).
    /// Handles row selection (click, Shift, Ctrl, Space/Enter, screen-reader selection),
    /// disclosure toggling (chevron click or double-click) and keyboard navigation (`Left`,
    /// `Right`, `Up`, `Down`, `Home`, `End`, Shift/Ctrl, type-ahead). `clicked` is set when
    /// pressed; `changed` when the selection changed.
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn tree_table_row(&mut self, state: &mut TreeTable, row: usize) -> Response {
        let t = self.theme;
        let Some((item, depth, opens, open, _)) = state.tree.row_info(row) else {
            return self.table_row().open();
        };
        let row_id = self.id(item);
        let mut resp = self.press(row_id);
        if resp.focused {
            resp.changed |= self.walk_branches(&mut state.tree, row);
        }
        if resp.clicked {
            state.tree.click(row, self.mods());
            resp.changed = true;
        }
        if resp.double_clicked && state.tree.toggle_row(row) {
            self.again = true;
        }
        let picked = state.tree.selection.contains(item);
        let fill = match (picked, resp.hovered) {
            (true, _) => t.selected,
            (false, true) => t.hover,
            (false, false) => Color::NONE,
        };
        let told = self.notes.len();
        self.table_row().key(item).fill(fill).sense().focusable().open();
        if let Some(alone) = (self.notes.len() > told).then(|| self.reader_picks(told)).flatten() {
            state.tree.click(row, if alone { Mods::NONE } else { Mods::CTRL });
            (resp.clicked, resp.changed, self.again) = (true, true, true);
        }
        if self.notes.len() > told {
            self.tell_selected(state.tree.selection.contains(item));
            self.tell_tree_item(depth as usize + 1, opens.then_some(open));
        }
        // Cell 0: non-sensing container so clicking the label hits the row, while the chevron
        // senses independently so clicking it toggles without disturbing row selection.
        self.row().pad((STEP * depth as f32, 0.0, 0.0, 0.0)).gap(4.0).align(Align::Start, Align::Center).open();
        let arrow = self.interact(self.id(ARROW));
        if arrow.clicked && state.tree.toggle_row(row) {
            self.again = true;
        }
        let mark = self.el().key(ARROW).size(16.0, 16.0).align(Align::Center, Align::Center);
        match opens {
            true => mark.icon(if open { DOWN } else { RIGHT }, 12.0, if arrow.hovered { t.text } else { t.text_dim }).sense().show(),
            false => mark.show(),
        };
        if let Some((_, _, _, _, name)) = state.tree.row_info(row) {
            self.text(name, t.font, t.text);
        }
        self.close();
        resp
    }

    /// Like [`tree_table_row`](Self::tree_table_row), but runs `cells` for Cells `1..N` and
    /// closes the row automatically.
    #[inline]
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn tree_table_row_with(&mut self, state: &mut TreeTable, row: usize, cells: impl FnOnce(&mut Self)) -> Response {
        let resp = self.tree_table_row(state, row);
        cells(self);
        self.close();
        resp
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accessibility::Role;
    use crate::event::Button;
    use crate::geom::pt;
    use crate::testing::Trial;

    const COLUMNS: [Column<'static>; 2] = [Column::new("Name"), Column::new("Kind").px(80.0)];

    fn sample_items(under: Option<usize>) -> Vec<TreeItem> {
        match under {
            None => vec![TreeItem::with_children(1, "src"), TreeItem::with_children(2, "docs"), TreeItem::new(3, "Cargo.toml")],
            Some(1) => vec![TreeItem::new(11, "lib.rs"), TreeItem::new(12, "tree_table.rs")],
            Some(2) => vec![TreeItem::new(21, "guide.md")],
            Some(_) => Vec::new(),
        }
    }

    fn kind_of(id: usize) -> &'static str {
        if id <= 2 { "folder" } else { "file" }
    }

    #[test]
    fn tree_table_renders_expands_selects_and_sorts() {
        let mut trial = Trial::new(TreeTable::with_expanded(&[1]), |state, ui| {
            ui.tree_table_with(state, &COLUMNS, 24.0, sample_items, |ui, state, row| {
                let id = state.item(row);
                ui.tree_table_row_with(state, row, |ui| {
                    ui.note(kind_of(id));
                });
            });
        });

        assert_eq!(trial.app.len(), 5);
        assert!(!trial.app.is_empty());
        assert_eq!((trial.app.item(0), trial.app.depth(0), trial.app.is_expanded(0), trial.app.has_children(0)), (1, 0, true, true));
        assert_eq!((trial.app.item(1), trial.app.depth(1), trial.app.is_expanded(1), trial.app.has_children(1)), (11, 1, false, false));
        assert_eq!((trial.app.item(4), trial.app.depth(4), trial.app.is_expanded(4), trial.app.has_children(4)), (3, 0, false, false));

        // Accessibility: table, column headers, rows with level/expanded/selected, and cells.
        assert!(trial.has(Role::ColumnHeader, "Name"));
        assert!(trial.has(Role::ColumnHeader, "Kind"));
        let rows: Vec<_> = trial.visible_access_nodes().iter().filter(|n| n.role == Role::TableRow).collect();
        assert_eq!(rows.len(), 5);
        assert_eq!((rows[0].level, rows[0].expanded, rows[0].on), (1, Some(true), Some(false)));
        assert_eq!((rows[1].level, rows[1].expanded, rows[1].on), (2, None, Some(false)));
        assert_eq!((rows[3].level, rows[3].expanded, rows[3].on), (1, Some(false), Some(false)));

        // Clicking a row selects it; keyboard Right/Left/Down navigate the tree.
        let lib_cell = trial.center_of(Role::Cell, "lib.rs");
        trial.click(lib_cell);
        assert!(trial.app.tree.selection.contains(11));

        // Left from child jumps to parent (row 0 = "src"), Left again collapses it.
        trial.key("Left");
        assert!(trial.app.tree.selection.contains(1));
        trial.key("Left");
        assert_eq!(trial.app.len(), 3);
        assert!(!trial.app.is_expanded(0));

        // Right expands it again.
        trial.key("Right");
        assert_eq!(trial.app.len(), 5);
        assert!(trial.app.is_expanded(0));

        // Ctrl+click toggles additional selection; clicking header updates sort.
        let cargo_cell = trial.center_of(Role::Cell, "Cargo.toml");
        trial.click_with(cargo_cell, Button::Left, Mods::CTRL);
        assert!(trial.app.tree.selection.contains(1) && trial.app.tree.selection.contains(3));

        // Clicking chevron toggles expand without disturbing selection.
        let src_row = trial.visible_access_nodes().iter().find(|n| n.role == Role::TableRow && n.level == 1 && n.expanded == Some(true)).unwrap().rect;
        trial.click(pt(src_row.x + 16.0, src_row.y + src_row.h / 2.0));
        assert!(!trial.app.is_expanded(0));
        assert!(trial.app.tree.selection.contains(1) && trial.app.tree.selection.contains(3));

        // Clicking column header sorts.
        trial.press(Role::ColumnHeader, "Kind");
        assert_eq!(trial.app.table.sort, [(1, false)]);

        // Refresh preserves expanded items on next run.
        trial.app.refresh();
        assert!(trial.app.is_empty());
    }
}
