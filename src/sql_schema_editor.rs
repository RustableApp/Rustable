//! Shared reviewed schema drafts; enabled only by explicit driver capabilities.
use super::*;
#[derive(Clone)]
struct DraftColumn {
    name: String,
    kind: String,
    required: bool,
    primary: bool,
    default_enabled: bool,
    default_text: String,
}
pub(super) struct TableDraft {
    schema: String,
    name: String,
    columns: Vec<DraftColumn>,
    error: Option<String>,
}
impl TableDraft {
    #[cfg(feature = "qa")]
    pub(super) fn qa_fixture() -> Self {
        let mut draft = Self::new("main".into());
        draft.name = "customer_notes".into();
        draft.columns.push(DraftColumn {
            name: "note".into(),
            kind: "VARCHAR".into(),
            required: true,
            primary: false,
            default_enabled: true,
            default_text: "Follow up".into(),
        });
        draft
    }
    pub(super) fn new(schema: String) -> Self {
        Self {
            schema,
            name: String::new(),
            columns: vec![DraftColumn {
                name: "id".into(),
                kind: "BIGINT".into(),
                required: true,
                primary: true,
                default_enabled: false,
                default_text: String::new(),
            }],
            error: None,
        }
    }
    pub(super) fn change(&self) -> Result<Change, String> {
        if self.name.trim().is_empty() || self.schema.trim().is_empty() {
            return Err("Enter a schema and table name.".into());
        }
        if self
            .columns
            .iter()
            .any(|c| c.name.trim().is_empty() || c.kind.trim().is_empty())
        {
            return Err("Every column needs a name and scalar type.".into());
        }
        let quote = |value: &str| format!("\"{}\"", value.replace('"', "\"\""));
        Ok(Change::CreateTable {
            table: format!("{}.{}", quote(&self.schema), quote(&self.name)),
            definition: db::TableDefinition {
                schema: self.schema.clone(),
                name: self.name.clone(),
                primary_key: self
                    .columns
                    .iter()
                    .filter(|c| c.primary)
                    .map(|c| c.name.clone())
                    .collect(),
                columns: self
                    .columns
                    .iter()
                    .map(|c| db::ColumnDefinition {
                        name: c.name.clone(),
                        data_type: c.kind.clone(),
                        not_null: c.required || c.primary,
                        default: c
                            .default_enabled
                            .then(|| Value::Text(c.default_text.clone())),
                    })
                    .collect(),
            },
        })
    }
}
pub(super) fn input_field(
    ui: &mut egui::Ui,
    text: &mut String,
    salt: &str,
    limit: usize,
    explicit_id: Option<egui::Id>,
) -> egui::Response {
    let id = explicit_id.unwrap_or_else(|| ui.id().with(salt));
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    let fill = ui.visuals().extreme_bg_color;
    let width = (ui.available_width() - 12.0).clamp(80.0, 240.0);
    let frame = egui::Frame::new()
        .fill(fill)
        .stroke(egui::Stroke::new(border.width.max(1.0), border.color))
        .corner_radius(5.0)
        .inner_margin(egui::Margin::symmetric(6, 3))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(text)
                    .id(id)
                    .frame(false)
                    .margin(egui::Vec2::ZERO)
                    .desired_width(width)
                    .char_limit(limit),
            )
        });
    if frame.inner.has_focus() {
        ui.painter().rect_stroke(
            frame.response.rect,
            5.0,
            egui::Stroke::new(1.0_f32, ui.visuals().selection.bg_fill),
            egui::StrokeKind::Inside,
        );
    }
    frame.inner
}
// Full-width fields for the column editor. Keep the shared index-form helper's
// dimensions unchanged; these fields inherit the same theme/focus treatment.
fn draft_input(
    ui: &mut egui::Ui,
    text: &mut String,
    salt: &str,
    limit: usize,
    hint: &str,
    explicit_id: Option<egui::Id>,
) -> egui::Response {
    let width = (ui.available_width() - 12.0).max(20.0);
    let id = explicit_id.unwrap_or_else(|| ui.id().with(salt));
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    let frame = egui::Frame::new()
        .fill(ui.visuals().extreme_bg_color)
        .stroke(egui::Stroke::new(stroke.width.max(1.0), stroke.color))
        .corner_radius(5.0)
        .inner_margin(egui::Margin::symmetric(6, 4))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(text)
                    .id(id)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(width)
                    .char_limit(limit)
                    .hint_text(hint)
                    .frame(false)
                    .margin(egui::Vec2::ZERO),
            )
        });
    if frame.inner.has_focus() {
        ui.painter().rect_stroke(
            frame.response.rect,
            5.0,
            egui::Stroke::new(1.0_f32, ui.visuals().selection.bg_fill),
            egui::StrokeKind::Inside,
        );
    }
    frame.inner
}
fn column_editor(ui: &mut egui::Ui, columns: &mut Vec<DraftColumn>, height: f32) {
    use egui_extras::{Column, TableBuilder};
    let wide = ui.available_width() >= 660.0;
    let count = columns.len();
    let mut remove = None;
    let outer_clip = ui.clip_rect();
    let surface = egui::Frame::new()
        .fill(ui.visuals().panel_fill)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(10, 0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(12.0, 0.0);
            ui.visuals_mut().faint_bg_color = ui
                .visuals()
                .widgets
                .inactive
                .weak_bg_fill
                .gamma_multiply(0.25);
            // Frame content has a10px inset; paint to the inside edge of its
            // border, independently of TableBuilder's6px half-gutters.
            let left = ui.next_widget_position().x - 10.0;
            let right = left + ui.available_width() + 20.0;
            let header = egui::Rect::from_min_max(
                egui::pos2(left, ui.next_widget_position().y),
                egui::pos2(right, ui.next_widget_position().y + 32.0),
            );
            ui.painter()
                .rect_filled(header, 5.0, ui.visuals().widgets.inactive.weak_bg_fill);
            ui.painter().line_segment(
                [header.left_bottom(), header.right_bottom()],
                ui.visuals().widgets.noninteractive.bg_stroke,
            );
            if wide {
                let compact = ui.available_width() < 740.0;
                TableBuilder::new(ui)
                    .id_salt("new-table-columns-wide")
                    .striped(false)
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                    .max_scroll_height(height)
                    .auto_shrink([false, true])
                    .column(Column::exact(20.0))
                    .column(Column::remainder().at_least(90.0))
                    .column(Column::exact(if compact { 100.0 } else { 130.0 }))
                    .column(Column::exact(30.0))
                    .column(Column::exact(56.0))
                    .column(Column::exact(if compact { 132.0 } else { 180.0 }))
                    .column(Column::exact(24.0))
                    .header(32.0, |mut row| {
                        for label in ["#", "Name", "Type", "PK", "Required", "Default", ""] {
                            row.col(|ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(label).strong().size(12.0),
                                    )
                                    .truncate(),
                                );
                            });
                        }
                    })
                    .body(|body| {
                        body.rows(42.0, count, |mut row| {
                            let index = row.index();
                            let column = &mut columns[index];
                            row.col(|ui| {
                                if index % 2 == 0 {
                                    let rect = egui::Rect::from_min_max(
                                        egui::pos2(left, ui.max_rect().top()),
                                        egui::pos2(right, ui.max_rect().top() + 42.0),
                                    );
                                    paint_column_stripe(ui, rect, outer_clip);
                                }
                                ui.weak((index + 1).to_string());
                            });
                            row.col(|ui| {
                                ui.horizontal(|ui| {
                                    ui.push_id(index, |ui| {
                                        draft_input(
                                            ui,
                                            &mut column.name,
                                            "column-name",
                                            1024,
                                            "column_name",
                                            None,
                                        );
                                    });
                                });
                            });
                            row.col(|ui| {
                                ui.horizontal(|ui| {
                                    ui.push_id(index, |ui| {
                                        draft_input(
                                            ui,
                                            &mut column.kind,
                                            "column-type",
                                            128,
                                            "VARCHAR",
                                            None,
                                        );
                                    });
                                });
                            });
                            row.col(|ui| {
                                ui.checkbox(&mut column.primary, "")
                                    .on_hover_text("Include in the primary key");
                            });
                            row.col(|ui| {
                                let mut required = column.required || column.primary;
                                if ui
                                    .add_enabled(
                                        !column.primary,
                                        egui::Checkbox::new(&mut required, ""),
                                    )
                                    .on_hover_text("Reject NULL values")
                                    .changed()
                                {
                                    column.required = required;
                                }
                            });
                            row.col(|ui| {
                                ui.push_id(index, |ui| {
                                    default_input(ui, column);
                                });
                            });
                            row.col(|ui| {
                                if ui
                                    .add_enabled(count > 1, crate::icons::widget("x"))
                                    .on_hover_text("Remove draft column")
                                    .clicked()
                                {
                                    remove = Some(index);
                                }
                            });
                        })
                    });
            } else {
                // Compact view preserves aligned identifiers and groups each row's
                // options below them, avoiding a horizontally scrolling form.
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [20.0, 32.0],
                        egui::Label::new(egui::RichText::new("#").strong()),
                    );
                    ui.strong("Column name / type");
                });
                egui::ScrollArea::vertical()
                    .id_salt("new-table-columns-compact")
                    .max_height(height)
                    .auto_shrink([false, true])
                    .show_rows(ui, 76.0, count, |ui, range| {
                        for index in range {
                            let column = &mut columns[index];
                            ui.push_id(index, |ui| {
                                let start = ui.next_widget_position();
                                let rect = egui::Rect::from_min_size(
                                    start,
                                    egui::vec2(ui.available_width(), 76.0),
                                )
                                .expand2(egui::vec2(10.0, 0.0));
                                if index % 2 == 1 {
                                    paint_column_stripe(ui, rect, outer_clip);
                                }
                                ui.allocate_ui_with_layout(
                                    egui::vec2(ui.available_width(), 76.0),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.add_space(7.0);
                                        ui.horizontal(|ui| {
                                            ui.add_sized(
                                                [20.0, 26.0],
                                                egui::Label::new(
                                                    egui::RichText::new((index + 1).to_string())
                                                        .weak(),
                                                ),
                                            );
                                            let name_width =
                                                (ui.available_width() - 140.0).max(70.0);
                                            ui.allocate_ui_with_layout(
                                                egui::vec2(name_width, 28.0),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    draft_input(
                                                        ui,
                                                        &mut column.name,
                                                        "column-name",
                                                        1024,
                                                        "column_name",
                                                        None,
                                                    );
                                                },
                                            );
                                            ui.allocate_ui_with_layout(
                                                egui::vec2(92.0, 28.0),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    draft_input(
                                                        ui,
                                                        &mut column.kind,
                                                        "column-type",
                                                        128,
                                                        "VARCHAR",
                                                        None,
                                                    );
                                                },
                                            );
                                            if ui
                                                .add_enabled(count > 1, crate::icons::widget("x"))
                                                .on_hover_text("Remove draft column")
                                                .clicked()
                                            {
                                                remove = Some(index);
                                            }
                                        });
                                        ui.add_space(6.0);
                                        ui.horizontal(|ui| {
                                            ui.add_space(20.0);
                                            ui.checkbox(&mut column.primary, "PK")
                                                .on_hover_text("Include in the primary key");
                                            let mut required = column.required || column.primary;
                                            if ui
                                                .add_enabled(
                                                    !column.primary,
                                                    egui::Checkbox::new(&mut required, "Required"),
                                                )
                                                .changed()
                                            {
                                                column.required = required;
                                            }
                                            default_input(ui, column);
                                        });
                                    },
                                );
                            });
                        }
                    });
            }
        });
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::new("table-draft-surface-bounds"),
            surface.response.rect,
        )
    });
    #[cfg(not(test))]
    let _ = surface;
    if let Some(index) = remove {
        columns.remove(index);
    }
}
fn paint_column_stripe(ui: &egui::Ui, rect: egui::Rect, outer_clip: egui::Rect) {
    // Retain the scroll viewport's vertical clip while allowing the background
    // to cover the horizontal content inset; never paint outside the modal.
    let mut clip = ui.clip_rect();
    clip.min.x = rect.left().max(outer_clip.left());
    clip.max.x = rect.right().min(outer_clip.right());
    let mut painter = ui.painter().clone();
    painter.set_clip_rect(clip);
    painter.rect_filled(rect, 0.0, ui.visuals().faint_bg_color);
}
fn default_input(ui: &mut egui::Ui, column: &mut DraftColumn) {
    ui.horizontal(|ui| {
        ui.checkbox(&mut column.default_enabled, "")
            .on_hover_text("Use a constant default value, including an empty string");
        ui.add_enabled_ui(column.default_enabled, |ui| {
            draft_input(
                ui,
                &mut column.default_text,
                "column-default",
                65536,
                if column.default_enabled {
                    "Value"
                } else {
                    "No default"
                },
                None,
            );
        });
    });
}
impl Rustable {
    pub(super) fn can_create_table(&self) -> bool {
        self.capabilities.table_create
            && !self.safe
            && self.pending.is_none()
            && self.changes.is_empty()
    }
    pub(super) fn new_table_window(&mut self, ctx: &egui::Context) {
        let Some(mut draft) = self.create_table.take() else {
            return;
        };
        let mut close = false;
        let mut stage = false;
        let modal = egui::Modal::new(egui::Id::new((ctx.viewport_id(), "new-table-draft")))
            .frame(egui::Frame::window(&ctx.style()).inner_margin(16))
            .show(ctx, |ui| {
                crate::controls::base_spacing(ui.spacing_mut());
                rounded_action_buttons(ui);
                ui.set_width((ctx.content_rect().width() - 96.0).clamp(260.0, 860.0));
                ui.heading("Create table");
                ui.weak("Define the structure. Review the SQL before anything is created.");
                ui.add_space(12.0);
                let available = ui.available_width();
                let schema_width = (available * 0.28).clamp(90.0, 190.0);
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(schema_width, 52.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.strong("Schema");
                            draft_input(ui, &mut draft.schema, "schema", 1024, "main", None);
                        },
                    );
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.strong("Table name");
                        draft_input(
                            ui,
                            &mut draft.name,
                            "name",
                            1024,
                            "new_table",
                            Some(egui::Id::new((ctx.viewport_id(), "new-table-name"))),
                        );
                    });
                });
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.strong("Columns");
                    ui.weak(format!("{} / 64", draft.columns.len()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(
                                draft.columns.len() < 64,
                                egui::Button::new("+ Add column"),
                            )
                            .clicked()
                        {
                            draft.columns.push(DraftColumn {
                                name: String::new(),
                                kind: "VARCHAR".into(),
                                required: false,
                                primary: false,
                                default_enabled: false,
                                default_text: String::new(),
                            });
                        }
                    });
                });
                ui.add_space(5.0);
                column_editor(
                    ui,
                    &mut draft.columns,
                    (ctx.content_rect().height()
                        - if draft.error.is_some() { 368.0 } else { 344.0 })
                    .clamp(100.0, 440.0),
                );
                ui.add_space(7.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(
                            "Primary key columns are required. Select several for a composite key.",
                        )
                        .small()
                        .weak(),
                    )
                    .wrap(),
                );
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(
                            "Defaults are constant values; SQL expressions are not evaluated.",
                        )
                        .small()
                        .weak(),
                    )
                    .wrap(),
                );
                if let Some(error) = &draft.error {
                    ui.add_space(5.0);
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                ui.add_space(10.0);
                ui.separator();
                ui.add_space(7.0);
                ui.horizontal(|ui| {
                    ui.weak("Changes stay local until saved.");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        stage = ui
                            .add_enabled(
                                self.can_create_table(),
                                crate::controls::primary_button(ui, "Stage table"),
                            )
                            .clicked();
                        close = ui.button("Cancel").clicked();
                    });
                });
            });
        if stage {
            match draft.change() {
                Ok(change) => {
                    self.changes.push(change);
                    self.record_changes();
                    self.review = None;
                    self.status = "New table staged · save to review".into();
                }
                Err(error) => {
                    draft.error = Some(error);
                    self.create_table = Some(draft);
                }
            }
        } else if !close && !modal.should_close() {
            self.create_table = Some(draft);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(ctx: &egui::Context, count: usize) -> Rustable {
        let mut app = Rustable::with_launcher_preferences(ctx, Preferences::default());
        app.engine = "DuckDB".into();
        app.safe = false;
        app.capabilities.table_create = true;
        let mut draft = TableDraft::new("main".into());
        draft.name = "items".into();
        for index in 1..count {
            draft.columns.push(DraftColumn {
                name: format!("column_{index}"),
                kind: "VARCHAR".into(),
                required: false,
                primary: false,
                default_enabled: false,
                default_text: String::new(),
            });
        }
        app.create_table = Some(draft);
        app
    }
    #[test]
    fn creation_draft_close_guard_and_capability_are_independent_of_row_edit_support() {
        let ctx = egui::Context::default();
        let mut app = fixture(&ctx, 2);
        assert!(app.has_pending_edits());
        assert!(app.can_create_table());
        assert!(!app.capabilities.row_edits);
        app.safe = true;
        assert!(!app.can_create_table());
        app.safe = false;
        app.capabilities.table_create = false;
        assert!(!app.can_create_table());
        app.discard_changes();
        assert!(app.create_table.is_none());
        assert!(!app.has_pending_edits());
    }
    #[test]
    fn table_draft_layout_keeps_identity_and_stage_accessible_with_many_columns() {
        fn label(shape: &egui::Shape, needle: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text) if text.galley.text() == needle => {
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| label(shape, needle)),
                _ => None,
            }
        }
        for width in [500.0, 760.0, 1100.0] {
            for light in [false, true] {
                let ctx = egui::Context::default();
                let mut app = fixture(&ctx, 64);
                ctx.set_visuals(if light {
                    egui::Visuals::light()
                } else {
                    egui::Visuals::dark()
                });
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 640.0));
                let mut point = None;
                for frame in 0..5 {
                    let events = if frame >= 3 {
                        let pos = point.unwrap();
                        vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed: frame == 3,
                                modifiers: Default::default(),
                            },
                        ]
                    } else {
                        vec![]
                    };
                    let output = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            time: Some(frame as f64 / 60.0),
                            events,
                            ..Default::default()
                        },
                        |ctx| app.new_table_window(ctx),
                    );
                    if frame == 2 {
                        for text in [
                            "Create table",
                            "Schema",
                            "Table name",
                            "Columns",
                            "Stage table",
                            "Cancel",
                        ] {
                            let rect = output
                                .shapes
                                .iter()
                                .find_map(|shape| label(&shape.shape, text))
                                .unwrap_or_else(|| panic!("missing {text} at{width}px"));
                            assert!(
                                screen.contains_rect(rect),
                                "{text} outside {width}px viewport: {rect:?}"
                            );
                            if text == "Stage table" {
                                point = Some(rect.center());
                            }
                        }
                        // Modal animation changes painted colors; inspect actual
                        // filled background geometry rather than matching unfaded theme colors.
                        fn rects(
                            shape: &egui::Shape,
                            clip: egui::Rect,
                            output: &mut Vec<(egui::Rect, egui::Rect)>,
                        ) {
                            match shape {
                                egui::Shape::Rect(shape)
                                    if shape.fill != egui::Color32::TRANSPARENT =>
                                {
                                    output.push((shape.rect, clip))
                                }
                                egui::Shape::Vec(shapes) => {
                                    for shape in shapes {
                                        rects(shape, clip, output)
                                    }
                                }
                                _ => {}
                            }
                        }
                        let surface = ctx
                            .data(|data| {
                                data.get_temp::<egui::Rect>(egui::Id::new(
                                    "table-draft-surface-bounds",
                                ))
                            })
                            .unwrap();
                        let mut headers = vec![];
                        for shape in &output.shapes {
                            rects(&shape.shape, shape.clip_rect, &mut headers);
                        }
                        let stripes = &headers;
                        let header = headers
                            .iter()
                            .find(|(r, _)| (r.height() - 32.0).abs() < 0.1 && r.width() > 300.0)
                            .map(|(r, _)| r)
                            .unwrap();
                        assert!(
                            (header.left() - (surface.left() + 1.0)).abs() < 0.2,
                            "header left edge {header:?} vs {surface:?}"
                        );
                        assert!(
                            (header.right() - (surface.right() - 1.0)).abs() < 0.2,
                            "header right edge {header:?} vs {surface:?}"
                        );
                        let visible_stripes = stripes
                            .iter()
                            .filter(|(r, _)| {
                                r.width() > 300.0
                                    && ((r.height() - 42.0).abs() < 0.1
                                        || (r.height() - 76.0).abs() < 0.1)
                            })
                            .collect::<Vec<_>>();
                        assert!(!visible_stripes.is_empty());
                        for (stripe, clip) in visible_stripes {
                            assert!(
                                clip.left() <= stripe.left() + 0.2
                                    && clip.right() >= stripe.right() - 0.2,
                                "stripe is horizontally clipped: {stripe:?} by {clip:?}"
                            );
                            assert!(
                                (stripe.left() - header.left()).abs() < 0.2
                                    && (stripe.right() - header.right()).abs() < 0.2,
                                "stripe/header edge mismatch: {stripe:?} vs {header:?}"
                            );
                        }
                        let name = ctx
                            .read_response(egui::Id::new((ctx.viewport_id(), "new-table-name")))
                            .unwrap();
                        assert!(screen.contains_rect(name.rect));
                    }
                }
                assert!(
                    app.create_table.is_none(),
                    "footer was not clickable at{width}px/light={light}"
                );
                assert!(
                    matches!(app.changes.as_slice(),[Change::CreateTable{definition,..}] if definition.columns.len()==64)
                );
            }
        }
    }
    #[test]
    #[ignore = "release CPU workload for actual bounded table draft rendering and typing"]
    fn table_creation_frame_benchmark() {
        for width in [500.0, 1100.0] {
            for count in [2, 64] {
                let ctx = egui::Context::default();
                let mut app = fixture(&ctx, count);
                let mut samples = Vec::new();
                for frame in 0..240 {
                    if frame == 1 {
                        let id = egui::Id::new((ctx.viewport_id(), "new-table-name"));
                        ctx.memory_mut(|m| m.request_focus(id));
                    }
                    let typing = frame > 1 && frame % 4 == 2;
                    let before = app.create_table.as_ref().unwrap().name.len();
                    let start = std::time::Instant::now();
                    let output = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 640.0),
                            )),
                            events: if typing {
                                vec![egui::Event::Text("x".into())]
                            } else {
                                vec![]
                            },
                            time: Some(
                                frame as f64 / 120.0 + if frame >= 120 { 30.0 } else { 0.0 },
                            ),
                            ..Default::default()
                        },
                        |ctx| {
                            app.new_table_window(ctx);
                        },
                    );
                    let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                    let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                    if typing {
                        assert_eq!(app.create_table.as_ref().unwrap().name.len(), before + 1);
                    }
                    if frame == 0 || frame == 120 {
                        eprintln!(
                            "Table draft {width}px/{count}columns frame{frame}: {elapsed:.6}ms"
                        );
                    }
                    if frame >= 20 {
                        samples.push(elapsed);
                    }
                }
                samples.sort_by(f64::total_cmp);
                crate::ui_benchmark::report(&format!("sql/table-create/{width}/{count}"), &samples);
            }
        }
    }
}
