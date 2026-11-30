//! Shared modal treatment for reviewed SQL index and column-property drafts.
use super::*;

pub(super) struct Result {
    pub open: bool,
    pub stage: bool,
}
fn footer(ui: &mut egui::Ui, label: &str, enabled: bool, result: &mut Result) {
    ui.add_space(12.0);
    ui.separator();
    ui.add_space(7.0);
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            result.stage = ui
                .add_enabled(enabled, crate::controls::primary_button(ui, label))
                .clicked();
            if ui.button("Cancel").clicked() {
                result.open = false;
            }
        });
    });
}
fn heading(ui: &mut egui::Ui, title: &str, identity: &str) {
    ui.heading(title);
    ui.add(egui::Label::new(RichText::new(identity).monospace()).truncate())
        .on_hover_text(identity);
    ui.add_space(14.0);
}
pub(super) fn index(
    ctx: &egui::Context,
    draft: &mut IndexDraft,
    engine: &str,
    editable: bool,
    safe: bool,
    busy: bool,
) -> Result {
    let mut result = Result {
        open: true,
        stage: false,
    };
    let modal = egui::Modal::new(egui::Id::new((ctx.viewport_id(), "create-index-dialog")))
        .frame(egui::Frame::popup(&ctx.style()).inner_margin(16))
        .show(ctx, |ui| {
            crate::controls::base_spacing(ui.spacing_mut());
            ui.set_width((ctx.content_rect().width() - 68.0).clamp(260.0, 580.0));
            heading(ui, "Create index", &draft.table);
            egui::Grid::new("index-identity").num_columns(2).spacing([18.0, 9.0]).show(ui, |ui| {
                ui.label("Index name");
                sql_schema_editor::input_field(ui, &mut draft.name, "index-name", 128, None);
                ui.end_row();
                ui.label("Uniqueness");
                ui.checkbox(&mut draft.unique, "Reject duplicate key values");
                ui.end_row();
            });
            ui.add_space(14.0);
            ui.strong("Index columns");
            ui.weak("Columns are applied in this order. Move a key to change its priority.");
            ui.add_space(6.0);
            index_keys(ui, draft, engine, (ctx.content_rect().height() - 390.0).clamp(66.0, 240.0));
            ui.add_space(7.0);
            let used: std::collections::HashSet<_> = draft.keys.iter().map(|(name, _)| name.as_str()).collect();
            let duplicate = used.len() != draft.keys.len();
            let next = draft.available_columns.iter().find(|column| !used.contains(column.as_str())).cloned();
            if ui.add_enabled(next.is_some(), egui::Button::new("+ Column")).clicked() {
                draft.keys.push((next.unwrap(), false));
            }
            ui.add_space(12.0);
            if engine == "DuckDB" { ui.weak("ART indexes support selective lookups and uniqueness, not sorting. Creation must fit within the connection memory limit."); }
            if engine == "SQL Server" { ui.weak("Index changes lock the table until the batch finishes. Review them separately from row edits."); }
            ui.weak("Staging changes this draft only. Review and save to apply it to the database.");
            if duplicate { ui.colored_label(ui.visuals().error_fg_color, "Choose each column only once."); }
            if safe { ui.weak("Turn off Safe mode before staging database changes."); }
            footer(ui, "Stage index", editable && !safe && !busy && !draft.name.trim().is_empty()
                && !draft.keys.is_empty() && !duplicate, &mut result);
        });
    if modal.should_close() {
        result.open = false;
    }
    result
}
fn index_keys(ui: &mut egui::Ui, draft: &mut IndexDraft, engine: &str, height: f32) {
    use egui_extras::{Column, TableBuilder};
    let mut remove = None;
    let mut movement = None;
    let count = draft.keys.len();
    egui::Frame::new()
        .fill(ui.visuals().panel_fill)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(10, 0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(10.0, 0.0);
            ui.spacing_mut().scroll = egui::style::ScrollStyle::thin();
            let top = ui.next_widget_position();
            let header = egui::Rect::from_min_max(
                top - egui::vec2(10.0, 0.0),
                top + egui::vec2(ui.available_width() + 10.0, 30.0),
            );
            ui.painter()
                .rect_filled(header, 5.0, ui.visuals().widgets.inactive.weak_bg_fill);
            ui.painter().line_segment(
                [header.left_bottom(), header.right_bottom()],
                ui.visuals().widgets.noninteractive.bg_stroke,
            );
            TableBuilder::new(ui)
                .id_salt("index-ordered-keys")
                .striped(false)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .max_scroll_height(height)
                .auto_shrink([false, true])
                .column(Column::exact(20.0))
                .column(Column::remainder().at_least(90.0))
                .column(Column::exact(68.0))
                .column(Column::exact(82.0))
                .header(30.0, |mut row| {
                    for label in ["#", "Column", "Order", ""] {
                        row.col(|ui| {
                            ui.label(RichText::new(label).strong().size(12.0));
                        });
                    }
                })
                .body(|body| {
                    body.rows(34.0, count, |mut row| {
                        let index = row.index();
                        let (name, descending) = &mut draft.keys[index];
                        row.col(|ui| {
                            ui.weak((index + 1).to_string());
                        });
                        row.col(|ui| {
                            egui::ComboBox::from_id_salt(("index-key", index))
                                .width(ui.available_width())
                                .selected_text(name.as_str())
                                .truncate()
                                .show_ui(ui, |ui| {
                                    ui.set_max_width(
                                        (ui.ctx().content_rect().width() - 80.0)
                                            .clamp(180.0, 380.0),
                                    );
                                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                                    for column in &draft.available_columns {
                                        ui.selectable_value(name, column.clone(), column)
                                            .on_hover_text(column);
                                    }
                                });
                        });
                        row.col(|ui| {
                            ui.add_enabled_ui(engine != "DuckDB", |ui| {
                                egui::ComboBox::from_id_salt(("index-order", index))
                                    .width(64.0)
                                    .selected_text(if *descending { "DESC" } else { "ASC" })
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(descending, false, "ASC");
                                        ui.selectable_value(descending, true, "DESC");
                                    });
                            })
                            .response
                            .on_hover_text(if engine == "DuckDB" {
                                "DuckDB ART indexes do not provide sort ordering"
                            } else {
                                "Ascending or descending key order"
                            });
                        });
                        row.col(|ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                if ui
                                    .add_enabled_ui(index > 0, |ui| {
                                        arrow_button(ui, false, "Move column earlier")
                                    })
                                    .inner
                                    .clicked()
                                {
                                    movement = Some((index, index - 1));
                                }
                                if ui
                                    .add_enabled_ui(index + 1 < count, |ui| {
                                        arrow_button(ui, true, "Move column later")
                                    })
                                    .inner
                                    .clicked()
                                {
                                    movement = Some((index, index + 1));
                                }
                                if ui
                                    .add(crate::icons::widget("x"))
                                    .on_hover_text("Remove column from index")
                                    .clicked()
                                {
                                    remove = Some(index);
                                }
                            });
                        });
                    });
                });
            if count == 0 {
                ui.add_space(10.0);
                ui.weak("Add a column to define the index.");
                ui.add_space(10.0);
            }
        });
    if let Some(index) = remove {
        draft.keys.remove(index);
    }
    if let Some((from, to)) = movement {
        draft.keys.swap(from, to);
    }
}
pub(super) fn alter(
    ctx: &egui::Context,
    draft: &mut AlterDraft,
    engine: &str,
    editable: bool,
    safe: bool,
    busy: bool,
) -> Result {
    let mut result = Result {
        open: true,
        stage: false,
    };
    let modal = egui::Modal::new(egui::Id::new((ctx.viewport_id(), "edit-column-dialog")))
        .frame(egui::Frame::popup(&ctx.style()).inner_margin(16)).show(ctx, |ui| {
            crate::controls::base_spacing(ui.spacing_mut());
            ui.set_width((ctx.content_rect().width() - 68.0).clamp(260.0, 520.0));
            heading(ui, "Edit column properties", &format!("{}.{}",draft.table,draft.column));
            egui::ScrollArea::vertical().max_height((ctx.content_rect().height()-240.0).max(100.0)).show(ui, |ui| {
                egui::Grid::new("alter-column-fields").num_columns(2).spacing([18.0,10.0]).show(ui,|ui| {
                    ui.label("Data type");
                    sql_schema_editor::input_field(ui,&mut draft.data_type,"alter-data-type",usize::MAX,None);ui.end_row();
                    ui.label("Required");ui.checkbox(&mut draft.not_null,"NOT NULL");ui.end_row();
                    ui.label("Default");
                    egui::ComboBox::from_id_salt("alter-default-kind").width(252.0)
                        .selected_text(["Keep existing","Remove default","NULL","Integer","Real","Text"][draft.default_kind]).show_ui(ui,|ui|{
                        for (index,label) in ["Keep existing","Remove default","NULL","Integer","Real","Text"].iter().enumerate(){
                            ui.selectable_value(&mut draft.default_kind,index,*label);
                        }
                    });ui.end_row();
                    if draft.default_kind>=3 {ui.label("Default value");
                        sql_schema_editor::input_field(ui,&mut draft.default_text,"alter-default-value",usize::MAX,None);ui.end_row();}
                });
                ui.add_space(14.0);
                ui.strong("Review before applying");
                ui.label(if engine=="SQLite" {"SQLite rebuilds this table and validates existing rows."}
                    else {"Existing rows must satisfy the new type and constraints."});
                if engine=="DuckDB" {ui.weak("Scalar types only. Lossy casts and dependency changes are rejected; indexes and constraints are preserved. Review column changes separately from row and index changes.");}
                ui.weak(format!("Staging changes this draft only. Review and save with {} to apply it.",crate::icons::shortcut(ui.ctx(),false,"S")));
                if let Some(error)=&draft.error {ui.add_space(8.0);ui.colored_label(ui.visuals().error_fg_color,error);}
                if safe {ui.weak("Turn off Safe mode before staging database changes.");}
            });
            footer(ui,"Stage column changes",editable&&!safe&&!busy,&mut result);
        });
    if modal.should_close() {
        result.open = false;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn index_draft() -> IndexDraft {
        IndexDraft {
            table: "public.customers".into(),
            name: "customers_name_idx".into(),
            available_columns: vec!["id".into(), "display_name".into(), "created_at".into()],
            keys: vec![("display_name".into(), false), ("created_at".into(), true)],
            unique: false,
        }
    }
    fn alter_draft() -> AlterDraft {
        AlterDraft {
            table: "public.customers".into(),
            column: "display_name".into(),
            data_type: "VARCHAR(255)".into(),
            original_type: "VARCHAR(255)".into(),
            not_null: false,
            original_not_null: false,
            default_kind: 5,
            default_text: "Unknown".into(),
            error: None,
        }
    }
    fn render(
        ctx: &egui::Context,
        width: f32,
        events: Vec<egui::Event>,
        mut contents: impl FnMut(&egui::Context) -> Result,
    ) -> (egui::FullOutput, Result) {
        let mut result = Result {
            open: true,
            stage: false,
        };
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 760.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                result = contents(ctx);
            },
        );
        (output, result)
    }
    fn position(output: &egui::FullOutput, text: &str) -> egui::Pos2 {
        fn find(shape: &egui::Shape, text: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(value) if value.galley.text() == text => Some(value.pos),
                egui::Shape::Vec(values) => values.iter().find_map(|value| find(value, text)),
                _ => None,
            }
        }
        output
            .shapes
            .iter()
            .find_map(|shape| find(&shape.shape, text))
            .expect(text)
    }
    fn click(point: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(point),
            egui::Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }
    #[test]
    fn schema_modals_keep_actions_visible_and_require_safe_mode_off() {
        for width in [500.0, 760.0, 1280.0] {
            let ctx = egui::Context::default();
            let mut draft = index_draft();
            for _ in 0..3 {
                render(&ctx, width, vec![], |ctx| {
                    index(ctx, &mut draft, "SQL Server", true, true, false)
                });
            }
            let (output, _) = render(&ctx, width, vec![], |ctx| {
                index(ctx, &mut draft, "SQL Server", true, true, false)
            });
            let stage = position(&output, "Stage index");
            let cancel = position(&output, "Cancel");
            assert!(
                stage.x >= 0.0 && stage.x < width && stage.y > 0.0 && stage.y < 735.0,
                "{width}: {stage:?}"
            );
            assert!((stage.y - cancel.y).abs() < 2.0);
            let (_, result) = render(&ctx, width, click(stage + egui::vec2(4.0, 5.0)), |ctx| {
                index(ctx, &mut draft, "SQL Server", true, true, false)
            });
            assert!(!result.stage);
            render(&ctx, width, vec![], |ctx| {
                index(ctx, &mut draft, "SQL Server", true, false, false)
            });
            let (enabled, _) = render(&ctx, width, vec![], |ctx| {
                index(ctx, &mut draft, "SQL Server", true, false, false)
            });
            let stage = position(&enabled, "Stage index");
            let (_, result) = render(&ctx, width, click(stage + egui::vec2(4.0, 5.0)), |ctx| {
                index(ctx, &mut draft, "SQL Server", true, false, false)
            });
            assert!(result.stage);
            assert_eq!(
                draft.keys,
                vec![("display_name".into(), false), ("created_at".into(), true)]
            );
        }
    }
    #[test]
    fn column_properties_have_explicit_cancel_and_staging_actions() {
        for width in [500.0, 760.0, 1280.0] {
            let ctx = egui::Context::default();
            let mut draft = alter_draft();
            for _ in 0..3 {
                render(&ctx, width, vec![], |ctx| {
                    alter(ctx, &mut draft, "DuckDB", true, false, false)
                });
            }
            let (output, _) = render(&ctx, width, vec![], |ctx| {
                alter(ctx, &mut draft, "DuckDB", true, false, false)
            });
            let stage = position(&output, "Stage column changes");
            let cancel = position(&output, "Cancel");
            assert!(stage.x >= 0.0 && stage.x < width && stage.y < 735.0);
            assert!((stage.y - cancel.y).abs() < 2.0);
            let (_, result) = render(&ctx, width, click(cancel + egui::vec2(4.0, 5.0)), |ctx| {
                alter(ctx, &mut draft, "DuckDB", true, false, false)
            });
            assert!(!result.open && !result.stage);
            assert_eq!(draft.default_text, "Unknown");
        }
    }
}
