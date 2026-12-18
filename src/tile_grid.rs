//! Virtualized responsive 2D tile grid.
//!
//! Inside a scroll box, [`Ui::tile_grid`] computes how many columns fit, virtualizes rows with
//! [`Ui::rows`], and describes only the visible tiles. Fifty thousand tiles cost what a single
//! screenful does. Unused, none of this is compiled in.
use crate::layout::Length;
use crate::ui::Ui;
use std::ops::Range;

/// Summary returned by [`Ui::tile_grid`]: which tile indices were described this run, how many
/// columns fit in the available width, and each tile's computed width.
#[derive(Clone, Debug, PartialEq)]
pub struct TileGridInfo {
    /// Tile indices described during this run.
    pub visible: Range<usize>,
    /// Number of columns per row.
    pub columns: usize,
    /// Width allocated to each tile, in units.
    pub tile_width: f32,
}

impl Ui {
    /// Describes a virtualized responsive 2D grid of `count` tiles inside a vertical scroll box.
    ///
    /// Computes the column count from [`available_size`](Self::available_size) so each tile is at
    /// least `min_tile_width` wide, then describes only the rows currently in view via
    /// [`rows`](Self::rows). `tile(ui, index, tile_width)` describes one tile (its box should be
    /// `tile_width` wide and `tile_height` tall).
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn tile_grid(&mut self, count: usize, min_tile_width: f32, tile_height: f32, gap: f32, mut tile: impl FnMut(&mut Self, usize, f32)) -> TileGridInfo {
        let min_w = min_tile_width.max(1.0);
        let tile_h = tile_height.max(1.0);
        let gap = gap.max(0.0);
        let avail = self.available_size().w.max(min_w);
        let columns = ((avail + gap) / (min_w + gap)).floor().max(1.0) as usize;
        let tile_width = ((avail - gap * columns.saturating_sub(1) as f32) / columns as f32).max(1.0);
        let stride = tile_h + gap;
        let row_count = count.div_ceil(columns);
        let rows = self.rows(row_count, stride);
        for row in rows.clone() {
            let first = row * columns;
            let last = (first + columns).min(count);
            self.row().key(row).w(Length::Grow(1.0)).h(Length::Px(stride)).gap(gap).open();
            for index in first..last {
                self.scope(index, |ui| tile(ui, index, tile_width));
            }
            self.close();
        }
        self.close();
        TileGridInfo { visible: (rows.start * columns).min(count)..(rows.end * columns).min(count), columns, tile_width }
    }
}

#[cfg(test)]
mod tests {
    use super::TileGridInfo;
    use crate::layout::Length;
    use crate::testing::Trial;

    #[test]
    fn virtualized_tile_grid_describes_only_visible_tiles_of_fifty_thousand() {
        #[derive(Default)]
        struct State {
            count: usize,
            info: Option<TileGridInfo>,
            drawn: usize,
        }
        let mut trial = Trial::new(State { count: 50_000, ..Default::default() }, |state, ui| {
            state.drawn = 0;
            ui.column().grow().scroll().pad(10.0).with(|ui| {
                state.info = Some(ui.tile_grid(state.count, 100.0, 80.0, 8.0, |ui, idx, w| {
                    state.drawn += 1;
                    let panel = ui.theme.panel;
                    ui.el().size(w, 80.0).fill(panel).radius(6.0).with(|ui| {
                        ui.label(&format!("#{idx}"));
                    });
                }));
            });
        });
        trial.resize(500.0, 300.0, 1.0);
        let info = trial.app.info.clone().unwrap();
        assert!(info.columns >= 3, "expected at least 3 responsive columns, got {}", info.columns);
        assert!(trial.app.drawn > 0 && trial.app.drawn < 60, "expected only visible tiles to be described, got {}", trial.app.drawn);
        assert_eq!(info.visible.len(), trial.app.drawn);
        assert!(info.tile_width >= 100.0);

        // Empty grid produces no panic and zero described tiles.
        trial.app.count = 0;
        trial.run();
        assert_eq!(trial.app.info.as_ref().unwrap().visible, 0..0);
        let _ = Length::Fit;
    }
}
