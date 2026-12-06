//! Transposed ("record") view of multiple selected grid rows.
//!
//! Tab flips the selected rows so column names run down the first column and
//! each selected row becomes a column. The view reads from the grid snapshot
//! captured on entry, so it never touches the database and stays consistent
//! until the user flips back.
use super::*;

pub(super) struct Transposed {
    grid: Arc<Grid>,
    rows: Vec<usize>,
    first_number: usize,
    /// Field-name sort: None = table order, Some(false) = ascending.
    sort: Option<bool>,
    identity: (View, String, usize, Option<u64>),
}

impl Rustable {
    fn transpose_identity(&self) -> (View, String, usize, Option<u64>) {
        (
            self.view,
            self.browse.table.clone(),
            self.tab,
            self.active_table_tab,
        )
    }

    /// Enter the transposed view for the selected rows, or leave it.
    pub(super) fn toggle_transpose(&mut self) {
        if self.transposed.take().is_some() {
            return;
        }
        let grid = self.grid();
        let rows: Vec<usize> = self
            .row_selection
            .rows
            .iter()
            .copied()
            .filter(|row| *row < grid.rows.len())
            .collect();
        if rows.len() < 2 {
            return;
        }
        let first_number = match self.view {
            View::Data => self.browse.offset,
            View::Query => self.tabs[self.tab].result_pages.offset,
            _ => 0,
        };
        self.transposed = Some(Transposed {
            grid,
            rows,
            first_number,
            sort: None,
            identity: self.transpose_identity(),
        });
    }

    /// Drop the transposed view when the user moved to another table/tab or
    /// the result was replaced by a different operation.
    fn transpose_valid(&self, live: &Arc<Grid>) -> bool {
        self.transposed.as_ref().is_some_and(|state| {
            state.identity == self.transpose_identity()
                && (Arc::ptr_eq(&state.grid, live)
                    || (live.stream_id != 0 && live.stream_id == state.grid.stream_id))
        })
    }

    /// Returns true when the transposed view owns this frame's grid area.
    pub(super) fn transposed_grid_body(
        &mut self,
        ui: &mut egui::Ui,
        live: &Arc<Grid>,
        focus: &egui::Response,
    ) -> bool {
        if self.transposed.is_none() {
            return false;
        }
        if !self.transpose_valid(live) {
            self.transposed = None;
            return false;
        }
        if focus.has_focus() && self.edit.is_none() && !egui::Popup::is_any_open(ui.ctx()) {
            ui.ctx().memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    focus.id,
                    egui::EventFilter {
                        tab: true,
                        ..Default::default()
                    },
                )
            });
            let leave = ui.input_mut(|input| {
                input.consume_key(egui::Modifiers::NONE, egui::Key::Tab)
                    || input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
            });
            if leave {
                self.transposed = None;
                ui.ctx().request_repaint();
                return false;
            }
        }
        let state = self.transposed.as_ref().unwrap();
        let grid = state.grid.clone();
        let rows = state.rows.clone();
        let first_number = state.first_number;
        let sort = state.sort;
        let mut order: Vec<usize> = (0..grid.columns.len()).collect();
        if let Some(descending) = sort {
            order.sort_by_cached_key(|index| grid.columns[*index].to_lowercase());
            if descending {
                order.reverse();
            }
        }
        let mut cycle_sort = false;
        let salt = ("transposed", &self.browse.table, self.tab, rows.len());
        let name_width = 180.0;
        let value_width = 220.0;
        with_grid_scrollbars(ui, |ui| {
            egui::ScrollArea::horizontal()
                .id_salt(("transposed-horizontal", salt.1, salt.2))
                .show(ui, |ui| {
                    let width = name_width
                        + rows.len() as f32 * (value_width + ui.spacing().item_spacing.x);
                    ui.set_min_width(width.max(ui.available_width()));
                    let mut builder = TableBuilder::new(ui)
                        .id_salt(salt)
                        .striped(true)
                        .auto_shrink([false, false])
                        .resizable(true)
                        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                        .column(TableColumn::initial(name_width).at_least(80.0).clip(true))
                        .min_scrolled_height(0.0);
                    for _ in &rows {
                        builder = builder.column(
                            TableColumn::initial(value_width)
                                .at_least(crate::column_widths::MIN_WIDTH)
                                .at_most(crate::column_widths::MAX_WIDTH)
                                .clip(true),
                        );
                    }
                    builder
                        .header(25.0, |mut header| {
                            header.col(|ui| {
                                let response = paint_column_header(ui, "Column", sort)
                                    .on_hover_text(match sort {
                                        None => "Sort fields ascending",
                                        Some(false) => "Sort fields descending",
                                        Some(true) => "Restore table field order",
                                    });
                                cycle_sort |= response.clicked();
                            });
                            for row in &rows {
                                if header.skip_invisible_column() {
                                    continue;
                                }
                                header.col(|ui| {
                                    paint_column_header(
                                        ui,
                                        &format!("Row {}", first_number + row + 1),
                                        None,
                                    );
                                });
                            }
                        })
                        .body(|body| {
                            body.rows(22.0, grid.columns.len(), |mut table_row| {
                                let column = order[table_row.index()];
                                table_row.col(|ui| {
                                    paint_grid_text_aligned(
                                        ui,
                                        &grid.columns[column],
                                        ui.visuals().strong_text_color(),
                                        false,
                                        false,
                                    );
                                });
                                for row in &rows {
                                    if table_row.skip_invisible_column() {
                                        continue;
                                    }
                                    table_row.col(|ui| {
                                        let Some(value) = grid.rows[*row].get(column) else {
                                            return;
                                        };
                                        let text = db::preview(value, 180);
                                        let color = match value {
                                            Value::Null | Value::Blob(_) => MUTED,
                                            _ => ui.visuals().text_color(),
                                        };
                                        paint_grid_text_aligned(
                                            ui,
                                            text.as_ref(),
                                            color,
                                            false,
                                            false,
                                        );
                                    });
                                }
                            });
                        });
                });
        });
        if cycle_sort && let Some(state) = self.transposed.as_mut() {
            state.sort = match state.sort {
                None => Some(false),
                Some(false) => Some(true),
                Some(true) => None,
            };
            ui.ctx().request_repaint();
        }
        if ui.input(|input| input.pointer.primary_clicked())
            && ui.rect_contains_pointer(ui.min_rect())
        {
            focus.request_focus();
        }
        true
    }
}
