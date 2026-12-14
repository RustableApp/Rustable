//! Transposed ("record") view of multiple selected grid rows.
//!
//! "Compare Selected Rows" (grid context menu or View menu) flips the selected
//! rows so column names run down the first column and each selected row becomes
//! a column. Escape or the same menu item returns to the grid. The view reads
//! from the grid snapshot captured on entry, so it never touches the database
//! and stays consistent until the user returns.
//!
//! Selection, highlighting and copying follow the grid: the field column plays
//! the row-number gutter's role, each field is a selectable row, and record
//! columns form the cell ranges. The view is read-only; staged edits are shown
//! and copied exactly as the grid shows them.
use super::*;

pub(super) struct Transposed {
    grid: Arc<Grid>,
    rows: Vec<usize>,
    first_number: usize,
    /// Field-name sort: None = table order, Some(false) = ascending.
    sort: Option<bool>,
    /// Field column, then one per selected row; measured on the first frame.
    widths: Option<Vec<f32>>,
    identity: (View, String, usize, Option<u64>),
    /// Selected fields (display order) and record-column cell range. Separate
    /// from the grid's selection, which still defines the transposed rows.
    selection: row_selection::RowSelection,
    /// Field and record column under the last right-click, for the body menu.
    menu_target: Option<(usize, Option<usize>)>,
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

    /// Whether "Compare Selected Rows" can run now: two or more loaded rows are
    /// selected in a data grid, or the comparison is open and can be closed.
    pub(super) fn can_compare_rows(&self) -> bool {
        if self.transposed.is_some() {
            return true;
        }
        if self.edit.is_some()
            || !matches!(self.view, View::Data | View::Query)
            || (self.view == View::Query && self.tabs[self.tab].result_view != ResultView::Data)
        {
            return false;
        }
        let loaded = self.grid().rows.len();
        self.row_selection
            .rows
            .iter()
            .filter(|row| **row < loaded)
            .take(2)
            .count()
            == 2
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
            widths: None,
            identity: self.transpose_identity(),
            selection: Default::default(),
            menu_target: None,
        });
    }

    /// Native capture fixture: select displayed fields and an optional cell range.
    #[cfg(any(test, feature = "qa"))]
    pub(super) fn select_transposed(&mut self, fields: &[usize], cells: Option<(usize, usize)>) {
        if let Some(state) = self.transposed.as_mut() {
            state.selection.rows = fields.iter().copied().collect();
            state.selection.focused = fields.last().copied();
            state.selection.cell_columns = cells;
        }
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
        let keyboard = focus.has_focus()
            && self.edit.is_none()
            && self.rename.is_none()
            && !self.dialog_owns_workspace_shortcuts()
            && !egui::Popup::is_any_open(ui.ctx());
        if keyboard {
            ui.ctx().memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    focus.id,
                    // Escape must reach this view: egui otherwise clears focus on it.
                    egui::EventFilter {
                        tab: true,
                        escape: true,
                        vertical_arrows: true,
                        horizontal_arrows: true,
                    },
                )
            });
            let leave =
                ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            if leave {
                self.transposed = None;
                ui.ctx().request_repaint();
                return false;
            }
        }
        let edit_table = self.staged_table().unwrap_or_default().to_owned();
        let dialect = self
            .session_dialect
            .unwrap_or_else(|| crate::sql::Dialect::for_engine(&self.engine));
        let insert_allowed = self.view == View::Data;
        let table_name = self.browse.table.clone();
        let tab = self.tab;
        let changes = &self.changes;
        let state = self.transposed.as_mut().unwrap();
        let grid = state.grid.clone();
        let rows = state.rows.clone();
        let first_number = state.first_number;
        let sort = state.sort;
        let mut selection = std::mem::take(&mut state.selection);
        let mut menu_target = state.menu_target;
        // Content widths are measured once per view, from a bounded sample.
        let widths = state
            .widths
            .get_or_insert_with(|| transposed_widths(ui, &grid, &rows))
            .clone();
        let mut order: Vec<usize> = (0..grid.columns.len()).collect();
        if let Some(descending) = sort {
            order.sort_by_cached_key(|index| grid.columns[*index].to_lowercase());
            if descending {
                order.reverse();
            }
        }
        let fields = order.len();
        let records = rows.len();
        let cells = |displayed: &[usize], range: (usize, usize), names: bool| {
            transposed_cells(
                &grid,
                &rows,
                displayed.iter().map(|index| order[*index]),
                range,
                names,
                changes,
                &edit_table,
            )
        };
        let rows_as = |format| {
            row_copy::formatted(
                &grid.columns,
                rows.iter()
                    .filter_map(|i| grid.rows.get(*i).map(Vec::as_slice)),
                changes,
                (!edit_table.is_empty()).then_some(edit_table.as_str()),
                None,
                format,
                dialect,
            )
        };
        let mut copied: Option<Result<String, String>> = None;
        let mut back = false;
        if keyboard {
            let copy = ui.input_mut(|input| {
                if !input.modifiers.shift
                    && !input.modifiers.alt
                    && input.consume_key(egui::Modifiers::COMMAND, egui::Key::A)
                {
                    selection.select_all(fields, selection.focused.unwrap_or(0));
                }
                for (key, down) in [(egui::Key::ArrowDown, true), (egui::Key::ArrowUp, false)] {
                    // Shift first: plain matching ignores Shift.
                    for shift in [true, false] {
                        let modifiers = if shift {
                            egui::Modifiers::SHIFT
                        } else {
                            egui::Modifiers::NONE
                        };
                        for _ in 0..input.count_and_consume_key(modifiers, key) {
                            match selection.focused.filter(|focused| *focused < fields) {
                                Some(focused) => {
                                    selection.move_vertical(focused, down, shift, fields);
                                }
                                None if fields > 0 => {
                                    selection.click(0, false, false, None);
                                    selection.pending_focus = Some(0);
                                }
                                None => {}
                            }
                        }
                    }
                }
                // Tab and Shift+Tab move between cells, as in the grid.
                let moves = [
                    (egui::Modifiers::SHIFT, egui::Key::Tab, false),
                    (egui::Modifiers::NONE, egui::Key::Tab, true),
                    (egui::Modifiers::NONE, egui::Key::ArrowRight, true),
                    (egui::Modifiers::NONE, egui::Key::ArrowLeft, false),
                ];
                for (modifiers, key, forward) in moves {
                    for _ in 0..input.count_and_consume_key(modifiers, key) {
                        let column = if forward {
                            selection
                                .cell_column
                                .saturating_add(1)
                                .min(records.saturating_sub(1))
                        } else {
                            selection.cell_column.saturating_sub(1)
                        };
                        selection.cell_column = column;
                        if selection.cell_columns.is_some() {
                            selection.cell_columns = Some((column, column));
                        }
                        selection.pending_cell_scroll = true;
                    }
                }
                // Native integrations emit Copy rather than a literal Cmd+C key event.
                let event = input
                    .events
                    .iter()
                    .any(|event| matches!(event, egui::Event::Copy));
                if event {
                    input
                        .events
                        .retain(|event| !matches!(event, egui::Event::Copy));
                }
                input.consume_key(egui::Modifiers::COMMAND, egui::Key::C) || event
            });
            if copy && !selection.rows.is_empty() {
                let displayed: Vec<usize> = selection.rows.iter().copied().collect();
                let range = selection
                    .cell_columns
                    .unwrap_or((0, records.saturating_sub(1)));
                copied = Some(cells(&displayed, range, false));
            }
        }
        let mut cycle_sort = false;
        let salt = ("transposed", &table_name, tab, records);
        let spacing = ui.spacing().item_spacing.x;
        let content_width = widths.iter().sum::<f32>() + spacing * (widths.len() + 1) as f32;
        let overflow = content_width > ui.available_width() + 0.5;
        let mut overlays = Vec::new();
        let mut table_clip = egui::Rect::NOTHING;
        with_grid_scrollbars(ui, |ui| {
            egui::ScrollArea::horizontal()
                .wheel_before_layout(true)
                .scroll_bar_visibility(if overflow {
                    egui::scroll_area::ScrollBarVisibility::AlwaysVisible
                } else {
                    egui::scroll_area::ScrollBarVisibility::AlwaysHidden
                })
                .id_salt(("transposed-horizontal", salt.1, salt.2))
                .show(ui, |ui| {
                    ui.set_min_width(content_width.max(ui.available_width()));
                    let mut builder = TableBuilder::new(ui)
                        .wheel_before_layout(true)
                        .id_salt(salt)
                        .striped(false)
                        .auto_shrink([false, false])
                        .resizable(true)
                        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                        .column(
                            TableColumn::initial(widths[0])
                                .at_least(80.0)
                                .at_most(crate::column_widths::MAX_WIDTH)
                                .clip(true),
                        )
                        .min_scrolled_height(0.0);
                    for width in &widths[1..] {
                        builder = builder.column(
                            TableColumn::initial(*width)
                                .at_least(crate::column_widths::MIN_WIDTH)
                                .at_most(crate::column_widths::MAX_WIDTH)
                                .clip(true),
                        );
                    }
                    if let Some(index) = selection.pending_focus.take().filter(|i| *i < fields) {
                        builder = builder.scroll_to_row(index, None);
                    }
                    builder
                        .header(25.0, |mut header| {
                            header.col(|ui| {
                                let response = paint_column_header(ui, "Field", sort)
                                    .on_hover_text(match sort {
                                        None => "Sort fields A–Z",
                                        Some(false) => "Sort fields Z–A",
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
                        .body(|mut body| {
                            let live_widths = body.widths().to_vec();
                            let ui = body.ui_mut();
                            table_clip = ui.clip_rect();
                            let item_spacing = ui.spacing().item_spacing;
                            let origin = ui.cursor().min;
                            let pitch = 22.0 + item_spacing.y;
                            // Map a pointer to (field, record column) from table geometry,
                            // as the grid does: one interaction, no per-cell hit widgets.
                            let column_at = |x: f32| {
                                let mut right = origin.x;
                                for (column, width) in live_widths.iter().enumerate() {
                                    right += width + item_spacing.x;
                                    if x < right {
                                        return column.checked_sub(1);
                                    }
                                }
                                None
                            };
                            let press = ui.input(|input| {
                                input.events.iter().rev().find_map(|event| match event {
                                    egui::Event::PointerButton {
                                        pos,
                                        button,
                                        pressed: true,
                                        modifiers,
                                    } if matches!(
                                        button,
                                        egui::PointerButton::Primary
                                            | egui::PointerButton::Secondary
                                    ) =>
                                    {
                                        Some((
                                            *pos,
                                            *modifiers,
                                            *button == egui::PointerButton::Secondary,
                                        ))
                                    }
                                    _ => None,
                                })
                            });
                            if let Some((pos, modifiers, secondary)) = press
                                && ui.is_enabled()
                                && !ui.is_sizing_pass()
                                && table_clip.contains(pos)
                                && pos.y >= origin.y
                                && !egui::Popup::is_any_open(ui.ctx())
                            {
                                let index = ((pos.y - origin.y) / pitch).floor() as usize;
                                if index < fields {
                                    let clicked = column_at(pos.x);
                                    if let Some(column) = clicked {
                                        selection.cell_column = column;
                                    }
                                    if secondary {
                                        selection.context_click(index);
                                        menu_target = Some((index, clicked));
                                    } else {
                                        selection.click(
                                            index,
                                            modifiers.shift,
                                            modifiers.command,
                                            None,
                                        );
                                    }
                                    if !secondary && !modifiers.shift && !modifiers.command {
                                        selection.cell_columns = clicked.map(|c| (c, c));
                                        selection.drag_anchor = Some((index, clicked));
                                    }
                                } else if secondary {
                                    menu_target = None;
                                } else {
                                    // Space below all fields clears the selection.
                                    selection.clear();
                                }
                                focus.request_focus();
                            }
                            if selection.drag_anchor.is_some()
                                && ui.is_enabled()
                                && !ui.is_sizing_pass()
                                && let Some(pos) = ui.input(|i| i.pointer.interact_pos())
                                && table_clip.contains(pos)
                                && pos.y >= origin.y
                                && ui.input(|i| {
                                    i.pointer.primary_down() && i.pointer.is_decidedly_dragging()
                                })
                                && fields > 0
                            {
                                let index =
                                    (((pos.y - origin.y) / pitch).floor() as usize).min(fields - 1);
                                let column = column_at(pos.x).unwrap_or(0);
                                selection.drag_to(index, column);
                                ui.ctx().request_repaint();
                            }
                            if !ui.input(|i| i.pointer.primary_down()) {
                                selection.drag_anchor = None;
                            }
                            // One click target for the whole body: cells only sense hover,
                            // and the right-clicked cell comes from the press geometry.
                            let body_response = ui.interact(
                                egui::Rect::from_min_max(
                                    egui::pos2(table_clip.left(), origin.y.max(table_clip.top())),
                                    table_clip.max,
                                ),
                                focus.id.with("transposed-body"),
                                egui::Sense::click(),
                            );
                            // Same backdrop and selection painting as the grid: stripes
                            // and dividers fill the viewport, the field column acts as
                            // the gutter, and cell ranges get the shared outline.
                            paint_table_backdrop(ui, &live_widths, false);
                            paint_grid_selected_rows(
                                ui,
                                &live_widths,
                                selection.rows.iter().copied(),
                            );
                            overlays = grid_selection_rects(
                                ui,
                                &live_widths,
                                selection.cell_columns,
                                selection.rows.iter().copied(),
                            );
                            body.rows(22.0, fields, |mut table_row| {
                                let field = table_row.index();
                                let column = order[field];
                                let selected = selection.rows.contains(&field);
                                table_row.col(|ui| {
                                    paint_transposed_text(
                                        ui,
                                        &grid.columns[column],
                                        ui.visuals().weak_text_color(),
                                        10.0,
                                    );
                                });
                                for (record, row) in rows.iter().enumerate() {
                                    let active = selection.pending_cell_scroll
                                        && selection.focused == Some(field)
                                        && selection.cell_column == record;
                                    if !active && table_row.skip_invisible_column() {
                                        continue;
                                    }
                                    let mut elided = false;
                                    let shown =
                                        displayed_value(&grid, *row, column, changes, &edit_table);
                                    let (_, response) = table_row.col(|ui| {
                                        if active {
                                            ui.scroll_to_rect(ui.max_rect(), None);
                                        }
                                        if !active && !ui.is_rect_visible(ui.max_rect()) {
                                            return;
                                        }
                                        let Some((value, staged)) = shown else {
                                            return;
                                        };
                                        if staged {
                                            paint_cell_background(ui, table_clip, pending_fill(ui));
                                        }
                                        let color = if staged {
                                            ui.visuals().text_color()
                                        } else if selected {
                                            ui.visuals().selection.stroke.color
                                        } else {
                                            match value {
                                                Value::Null | Value::Blob(_) => MUTED,
                                                _ => ui.visuals().text_color(),
                                            }
                                        };
                                        elided = paint_transposed_text(
                                            ui,
                                            db::preview(value, 180).as_ref(),
                                            color,
                                            0.0,
                                        );
                                    });
                                    if active {
                                        selection.pending_cell_scroll = false;
                                    }
                                    // The cell's own hover response: no extra widget per cell.
                                    if elided {
                                        response.on_hover_ui(|ui| {
                                            ui.set_max_width(480.0);
                                            if let Some((value, _)) = shown {
                                                let preview = db::preview(value, 2000);
                                                let font =
                                                    egui::TextStyle::Monospace.resolve(ui.style());
                                                let shown = crate::bidi_text::wrap(
                                                    ui,
                                                    &preview,
                                                    &font,
                                                    ui.available_width(),
                                                );
                                                ui.label(RichText::new(shown).monospace());
                                            }
                                        });
                                    }
                                }
                            });
                            if let Some((field, record)) =
                                menu_target.filter(|(field, _)| *field < fields)
                            {
                                let column = order[field];
                                body_response.context_menu(|ui| {
                                    let value = record.and_then(|record| {
                                        displayed_value(
                                            &grid,
                                            rows[record],
                                            column,
                                            changes,
                                            &edit_table,
                                        )
                                        .map(|(value, _)| value)
                                    });
                                    copied = copied.take().or(transposed_menu(
                                        ui,
                                        &selection,
                                        field,
                                        record.map(|record| (record, value)),
                                        &cells,
                                        records,
                                        &grid.columns[column],
                                        &rows_as,
                                        insert_allowed,
                                        &mut back,
                                    ));
                                });
                            }
                        });
                    for rect in overlays.drain(..) {
                        paint_active_cell(ui, rect, table_clip);
                    }
                });
        });
        match copied {
            Some(Ok(text)) => ui.ctx().copy_text(text),
            Some(Err(error)) => self.error = Some(error),
            None => {}
        }
        if back {
            self.transposed = None;
            focus.request_focus();
            ui.ctx().request_repaint();
            return true;
        }
        if let Some(state) = self.transposed.as_mut() {
            if cycle_sort {
                state.sort = match state.sort {
                    None => Some(false),
                    Some(false) => Some(true),
                    Some(true) => None,
                };
                // Selection indices are display positions; a new order invalidates them.
                selection.clear();
                ui.ctx().request_repaint();
            }
            state.selection = selection;
            state.menu_target = menu_target;
        }
        if ui.input(|input| input.pointer.primary_clicked())
            && ui.rect_contains_pointer(ui.min_rect())
        {
            focus.request_focus();
        }
        true
    }
}

/// Copies the given displayed fields over a record-column range, optionally with names.
type CopyCells<'a> = dyn Fn(&[usize], (usize, usize), bool) -> Result<String, String> + 'a;

/// Copy actions shared by field and value cells. Returns the text to copy.
#[allow(clippy::too_many_arguments)]
fn transposed_menu(
    ui: &mut egui::Ui,
    selection: &row_selection::RowSelection,
    field: usize,
    record: Option<(usize, Option<&Value>)>,
    cells: &CopyCells,
    records: usize,
    name: &str,
    rows_as: &dyn Fn(row_copy::Format) -> Result<String, String>,
    insert_allowed: bool,
    back: &mut bool,
) -> Option<Result<String, String>> {
    ui.set_width(240.0);
    let mut result = None;
    if ui.button("Back to Grid").on_hover_text("Esc").clicked() {
        *back = true;
        ui.close();
    }
    ui.separator();
    match record {
        Some((_, value)) => {
            if ui.button("Copy cell").clicked() {
                result = value.map(|value| Ok(db::clipboard_text(value)));
                ui.close();
            }
        }
        None => {
            if ui.button("Copy field name").clicked() {
                result = Some(Ok(name.to_owned()));
                ui.close();
            }
        }
    }
    let displayed = selection.copy_indices(field);
    let all = (0, records.saturating_sub(1));
    if let Some((record, _)) = record
        && ui.button("Copy Selected Cells").clicked()
    {
        result = Some(cells(&displayed, (record, record), false));
        ui.close();
    }
    let plural = displayed.len() > 1;
    if ui
        .button(if plural { "Copy Fields" } else { "Copy Field" })
        .clicked()
    {
        result = Some(cells(&displayed, all, false));
        ui.close();
    }
    if ui
        .button(if plural {
            "Copy Fields with Names"
        } else {
            "Copy Field with Name"
        })
        .clicked()
    {
        result = Some(cells(&displayed, all, true));
        ui.close();
    }
    ui.separator();
    ui.menu_button("Copy Rows As", |ui| {
        for (label, format) in row_copy::FORMATS {
            let insert = matches!(format, row_copy::Format::Insert);
            if ui
                .add_enabled(!insert || insert_allowed, egui::Button::new(*label))
                .clicked()
            {
                result = Some(rows_as(*format));
                ui.close();
            }
        }
    });
    result
}

/// The value the grid would show for this cell: a staged edit, if any, else the
/// loaded value. Returns whether the value is staged.
fn displayed_value<'a>(
    grid: &'a Grid,
    row: usize,
    column: usize,
    changes: &'a [Change],
    table: &str,
) -> Option<(&'a Value, bool)> {
    let original = grid.rows.get(row)?;
    let value = original.get(column)?;
    if table.is_empty() {
        return Some((value, false));
    }
    let staged = changes.iter().find_map(|change| match change {
        Change::Cell {
            table: target,
            column: name,
            original: source,
            value,
            original_columns,
        } if original_columns
            .as_ref()
            .is_none_or(|names| names == &grid.columns)
            && target == table
            && *name == grid.columns[column]
            && source == original =>
        {
            Some(value)
        }
        _ => None,
    });
    Some(staged.map_or((value, false), |value| (value, true)))
}

/// Tab-separated literal values for the given fields (one line each) across a
/// record-column range, optionally led by the field name. Matches the grid's
/// plain cell copy: no quoting, no truncation, bounded by the clipboard limit.
fn transposed_cells(
    grid: &Grid,
    rows: &[usize],
    fields: impl Iterator<Item = usize>,
    range: (usize, usize),
    names: bool,
    changes: &[Change],
    table: &str,
) -> Result<String, String> {
    let mut output = String::new();
    for (line, column) in fields.enumerate() {
        if line > 0 {
            output.push('\n');
        }
        let mut first = true;
        if names {
            output.push_str(&grid.columns[column]);
            first = false;
        }
        for row in rows.iter().take(range.1.saturating_add(1)).skip(range.0) {
            if !first {
                output.push('\t');
            }
            first = false;
            let text = displayed_value(grid, *row, column, changes, table)
                .map(|(value, _)| db::clipboard_text(value))
                .unwrap_or_default();
            row_copy::check_size(output.len().saturating_add(text.len()))?;
            output.push_str(&text);
        }
    }
    Ok(output)
}

/// Initial widths: field names plus one column per selected row, sized to a
/// bounded sample of their content like the grid's fitted columns. Text is
/// monospace, so widths come from character counts and one glyph advance
/// instead of laying out every sampled value.
fn transposed_widths(ui: &egui::Ui, grid: &Grid, rows: &[usize]) -> Vec<f32> {
    const SAMPLE_FIELDS: usize = 64;
    let advance = ui.fonts_mut(|fonts| fonts.glyph_width(&egui::FontId::monospace(12.0), '0'));
    let width = |text: &str| text.chars().count() as f32 * advance;
    let names = grid
        .columns
        .iter()
        .map(|name| width(name))
        .fold(0.0f32, f32::max);
    let mut widths = vec![(names + 24.0).clamp(80.0, 280.0)];
    for row in rows {
        let content = grid.rows[*row]
            .iter()
            .take(SAMPLE_FIELDS)
            .map(|value| width(&db::preview(value, 100)))
            .fold(0.0f32, f32::max);
        widths.push((content + 16.0).clamp(120.0, 420.0));
    }
    widths
}

/// Single-line monospace text, vertically centred after `inset`, painted
/// without allocating a child layout. Returns whether it was truncated to fit.
fn paint_transposed_text(ui: &mut egui::Ui, text: &str, color: Color32, inset: f32) -> bool {
    let rect = ui.max_rect();
    let font = egui::FontId::monospace(12.0);
    let width = (rect.width() - inset).max(0.0);
    let shown = crate::bidi_text::fit(ui, text, &font, width);
    // Right-to-left text is shortened here rather than by egui, at either end.
    let shortened = shown.starts_with('…') || shown.ends_with('…');
    let mut job = egui::text::LayoutJob::simple_singleline(shown.into_owned(), font, color);
    job.break_on_newline = true;
    job.wrap.max_width = width;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let elided = galley.elided || shortened;
    let pos = egui::pos2(rect.left() + inset, rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(pos, galley, color);
    elided
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(
        app: &mut Rustable,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| app.data_grid(ui));
            },
        )
    }

    fn text_position(output: &egui::FullOutput, text: &str) -> egui::Pos2 {
        fn find(shape: &egui::Shape, text: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(t) if t.galley.job.text == text => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, text)),
                _ => None,
            }
        }
        output
            .shapes
            .iter()
            .find_map(|s| find(&s.shape, text))
            .unwrap_or_else(|| panic!("{text} is painted"))
    }

    fn click(app: &mut Rustable, ctx: &egui::Context, pos: egui::Pos2, modifiers: egui::Modifiers) {
        for pressed in [true, false] {
            frame(
                app,
                ctx,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers,
                    },
                ],
            );
        }
        // Keep successive clicks apart so they never read as a double-click.
        for _ in 0..30 {
            frame(app, ctx, vec![]);
        }
    }

    fn copied(output: egui::FullOutput) -> Option<String> {
        output
            .platform_output
            .commands
            .into_iter()
            .find_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            })
    }

    fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn app() -> Rustable {
        let ctx = egui::Context::default();
        let mut app = Rustable::with_optional_connection(&ctx, Preferences::default(), None, None);
        app.connections = false;
        app.view = View::Query;
        app.tabs[0].grid = Arc::new(Grid {
            columns: vec!["id".into(), "name".into(), "note".into()],
            rows: vec![
                vec![
                    Value::Integer(1),
                    Value::Text("Ann".into()),
                    Value::Text("x".into()),
                ],
                vec![Value::Integer(2), Value::Text("Bob".into()), Value::Null],
                vec![
                    Value::Integer(3),
                    Value::Text("Cy".into()),
                    Value::Text("y".into()),
                ],
            ],
            ..Default::default()
        });
        app.row_selection.rows.extend([0, 2]);
        assert!(app.can_compare_rows(), "two loaded rows can be compared");
        app.toggle_transpose();
        app
    }

    #[test]
    fn transposed_rows_select_and_copy_like_the_grid() {
        let mut app = app();
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, vec![]);
        let output = frame(&mut app, &ctx, vec![]);
        let name = text_position(&output, "name");
        let cy = text_position(&output, "Cy");

        // The field column selects the whole field, like the grid's gutter.
        click(&mut app, &ctx, name, egui::Modifiers::NONE);
        let selection = &app.transposed.as_ref().unwrap().selection;
        assert_eq!(selection.rows.iter().copied().collect::<Vec<_>>(), [1]);
        assert_eq!(selection.cell_columns, None);
        let text = copied(frame(&mut app, &ctx, vec![egui::Event::Copy]));
        assert_eq!(text.as_deref(), Some("Ann\tCy"), "Copy event copies values");

        // Shift+Down extends to the next field; Cmd+C copies both lines.
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::ArrowDown, egui::Modifiers::SHIFT)],
        );
        let text = copied(frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::C, egui::Modifiers::COMMAND)],
        ));
        assert_eq!(text.as_deref(), Some("Ann\tCy\nx\ty"));

        // Cmd-click toggles a field into the selection without a range.
        let id = text_position(&frame(&mut app, &ctx, vec![]), "id");
        click(&mut app, &ctx, id, egui::Modifiers::COMMAND);
        let rows = &app.transposed.as_ref().unwrap().selection.rows;
        assert_eq!(rows.iter().copied().collect::<Vec<_>>(), [0, 1, 2]);

        // A value cell selects one cell; arrows move that cell.
        click(&mut app, &ctx, cy, egui::Modifiers::NONE);
        let text = copied(frame(&mut app, &ctx, vec![egui::Event::Copy]));
        assert_eq!(text.as_deref(), Some("Cy"));
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::Tab, egui::Modifiers::SHIFT)],
        );
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::ArrowDown, egui::Modifiers::NONE)],
        );
        let text = copied(frame(&mut app, &ctx, vec![egui::Event::Copy]));
        assert_eq!(text.as_deref(), Some("x"));

        // Cmd+A selects every whole field, clearing the cell range as in the grid.
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::A, egui::Modifiers::COMMAND)],
        );
        let text = copied(frame(&mut app, &ctx, vec![egui::Event::Copy]));
        assert_eq!(text.as_deref(), Some("1\t3\nAnn\tCy\nx\ty"));

        // Sorting fields clears the selection, since positions change.
        let field = text_position(&frame(&mut app, &ctx, vec![]), "Field");
        click(&mut app, &ctx, field, egui::Modifiers::NONE);
        assert!(app.transposed.as_ref().unwrap().selection.rows.is_empty());

        // Tab moves cells and never leaves the comparison.
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::Tab, egui::Modifiers::NONE)],
        );
        assert!(app.transposed.is_some());

        // Leaving restores the grid with its own row selection untouched.
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
        );
        assert!(app.transposed.is_none());
        assert_eq!(
            app.row_selection.rows.iter().copied().collect::<Vec<_>>(),
            [0, 2]
        );
    }

    #[test]
    fn transposed_copy_includes_staged_edits_and_field_names() {
        let mut app = app();
        app.view = View::Data;
        app.browse.table = "t".into();
        app.table = app.tabs[0].grid.clone();
        app.transposed = None;
        app.toggle_transpose();
        app.changes.push(Change::Cell {
            original_columns: None,
            table: "t".into(),
            column: "name".into(),
            original: app.table.rows[2].clone(),
            value: Value::Text("Cyd".into()),
        });
        let grid = app.table.clone();
        let state = app.transposed.as_ref().unwrap();
        let shown = displayed_value(&grid, 2, 1, &app.changes, "t");
        assert!(matches!(shown, Some((Value::Text(text), true)) if text == "Cyd"));
        let text = transposed_cells(
            &grid,
            &state.rows,
            [1, 2].into_iter(),
            (0, 1),
            true,
            &app.changes,
            "t",
        );
        assert_eq!(text.unwrap(), "name\tAnn\tCyd\nnote\tx\ty");
        // Without a staged table the loaded value is shown and copied.
        let text = transposed_cells(
            &grid,
            &state.rows,
            [1].into_iter(),
            (1, 1),
            false,
            &app.changes,
            "",
        );
        assert_eq!(text.unwrap(), "Cy");
        let nulls = transposed_cells(&grid, &[1], [2].into_iter(), (0, 0), false, &[], "");
        assert_eq!(nulls.unwrap(), db::clipboard_text(&Value::Null));
    }

    #[test]
    fn compare_rows_needs_two_loaded_rows_and_toggles_back() {
        let mut app = app();
        assert!(app.can_compare_rows(), "the open comparison can be closed");
        app.toggle_transpose();
        assert!(app.transposed.is_none());
        app.row_selection.rows = [1].into_iter().collect();
        assert!(!app.can_compare_rows(), "one row is not a comparison");
        app.row_selection.rows = [1, 99].into_iter().collect();
        assert!(
            !app.can_compare_rows(),
            "rows that are not loaded do not count"
        );
        app.row_selection.rows = [0, 1].into_iter().collect();
        app.tabs[0].result_view = ResultView::Chart;
        assert!(!app.can_compare_rows(), "only the data grid compares rows");
        app.tabs[0].result_view = ResultView::Data;
        app.view = View::Structure;
        assert!(!app.can_compare_rows());
        app.view = View::Query;
        app.toggle_transpose();
        assert!(app.transposed.is_some());
    }

    fn right_click(app: &mut Rustable, ctx: &egui::Context, pos: egui::Pos2) -> egui::FullOutput {
        for pressed in [true, false] {
            frame(
                app,
                ctx,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Secondary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        frame(app, ctx, vec![]);
        frame(app, ctx, vec![])
    }

    #[test]
    fn menus_open_and_close_the_comparison() {
        let mut app = app();
        app.transposed = None;
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, vec![]);
        // Grid: right-click one of the selected rows.
        let ann = text_position(&frame(&mut app, &ctx, vec![]), "Ann");
        let output = right_click(&mut app, &ctx, ann);
        let compare = text_position(&output, "Compare Selected Rows");
        click(&mut app, &ctx, compare, egui::Modifiers::NONE);
        assert!(
            app.transposed.is_some(),
            "the grid menu opens the comparison"
        );
        assert_eq!(
            app.row_selection.rows.iter().copied().collect::<Vec<_>>(),
            [0, 2]
        );

        // Comparison: right-click a value, then go back from its menu.
        let cy = text_position(&frame(&mut app, &ctx, vec![]), "Cy");
        let output = right_click(&mut app, &ctx, cy);
        for item in [
            "Copy cell",
            "Copy Selected Cells",
            "Copy Field",
            "Copy Rows As",
        ] {
            text_position(&output, item);
        }
        let back = text_position(&output, "Back to Grid");
        click(&mut app, &ctx, back, egui::Modifiers::NONE);
        assert!(
            app.transposed.is_none(),
            "Back to Grid closes the comparison"
        );
    }
}
