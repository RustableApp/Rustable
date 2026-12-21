use super::*;

impl Rustable {
    pub(super) fn finish_inline_column(&mut self) -> bool {
        let Some(mut draft) = self.add_column.take() else {
            return true;
        };
        let definition = draft.definition().and_then(|definition| {
            if self.safe || self.pending.is_some() || !self.supports_schema_changes() {
                return Err("Turn off Safe mode before staging this column.".into());
            }
            if self.columns.iter().any(|c| c.name.eq_ignore_ascii_case(&definition.name))
                || self.changes.iter().any(|c| matches!(c, Change::AddColumn {table,definition: prior} if table == &draft.table && prior.name.eq_ignore_ascii_case(&definition.name))) {
                return Err("A column with this name already exists or is staged.".into());
            }
            Ok(definition)
        });
        match definition {
            Ok(definition) => {
                self.changes.push(Change::AddColumn {
                    table: draft.table,
                    definition,
                });
                self.record_changes();
                self.review = None;
                true
            }
            Err(error) => {
                draft.error = Some(error);
                self.add_column = Some(draft);
                false
            }
        }
    }

    pub(super) fn inline_column_row(
        &mut self,
        row: &mut egui_extras::TableRow<'_, '_>,
        change: Option<usize>,
    ) {
        if let Some(index) = change {
            let Some(Change::AddColumn { definition, .. }) = self.changes.get(index) else {
                return;
            };
            let definition = definition.clone();
            let mut edit = false;
            let mut discard = false;
            row.col(|ui| {
                pending_background(ui);
                schema_cell(ui, RichText::new("+"));
            });
            for text in [
                definition.name.clone(),
                definition.data_type.clone(),
                if definition.not_null {
                    "NO".into()
                } else {
                    "YES".into()
                },
                definition
                    .default
                    .as_ref()
                    .map(db::display)
                    .unwrap_or_default(),
            ] {
                row.col(|ui| {
                    pending_background(ui);
                    schema_cell(ui, RichText::new(text).monospace());
                });
            }
            row.col(|ui| {
                pending_background(ui);
                ui.horizontal(|ui| {
                    edit = ui
                        .add_enabled(self.add_column.is_none(), crate::icons::widget("pencil"))
                        .on_hover_text("Edit pending column")
                        .clicked();
                    discard = ui
                        .add(crate::icons::widget("x"))
                        .on_hover_text("Discard pending column")
                        .clicked();
                });
            });
            if edit || discard {
                let Change::AddColumn { table, definition } = self.changes.remove(index) else {
                    unreachable!()
                };
                self.record_changes();
                self.review = None;
                if edit {
                    self.add_column = Some(ColumnDraft {
                        table,
                        name: definition.name,
                        data_type: definition.data_type,
                        not_null: definition.not_null,
                        default_kind: match definition.default {
                            None => 0,
                            Some(Value::Null) => 1,
                            Some(Value::Integer(_)) => 2,
                            Some(Value::Real(_)) => 3,
                            _ => 4,
                        },
                        default_text: definition
                            .default
                            .as_ref()
                            .map(db::display)
                            .unwrap_or_default(),
                        error: None,
                    });
                }
            }
            return;
        }
        let Some(mut draft) = self.add_column.take() else {
            return;
        };
        let mut stage = false;
        let mut discard = false;
        row.col(|ui| {
            pending_background(ui);
            schema_cell(ui, RichText::new("+"));
        });
        row.col(|ui| {
            pending_background(ui);
            let response = ui.add(
                TextEdit::singleline(&mut draft.name)
                    .hint_text("Column name")
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY),
            );
            if ui.ctx().data_mut(|d| {
                d.remove_temp::<bool>(egui::Id::new("focus-inline-column"))
                    .unwrap_or(false)
            }) {
                response.request_focus();
            }
        });
        row.col(|ui| {
            pending_background(ui);
            ui.add(
                TextEdit::singleline(&mut draft.data_type)
                    .hint_text("Data type")
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY),
            );
        });
        row.col(|ui| {
            pending_background(ui);
            let mut nullable = !draft.not_null;
            ui.checkbox(&mut nullable, "NULL");
            draft.not_null = !nullable;
        });
        row.col(|ui| {
            pending_background(ui);
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("inline-column-default")
                    .width(72.0)
                    .selected_text(["None", "NULL", "Integer", "Real", "Text"][draft.default_kind])
                    .show_ui(ui, |ui| {
                        for (i, text) in ["No default", "NULL", "Integer", "Real", "Text"]
                            .iter()
                            .enumerate()
                        {
                            ui.selectable_value(&mut draft.default_kind, i, *text);
                        }
                    });
                if draft.default_kind >= 2 {
                    ui.add(
                        TextEdit::singleline(&mut draft.default_text)
                            .hint_text("Value")
                            .desired_width(ui.available_width()),
                    );
                }
            });
        });
        row.col(|ui| {
            pending_background(ui);
            ui.horizontal(|ui| {
                stage = ui
                    .add(crate::icons::widget("check"))
                    .on_hover_text("Stage column · review and save to apply")
                    .clicked();
                discard = ui
                    .add(crate::icons::widget("x"))
                    .on_hover_text("Discard new column")
                    .clicked();
            });
        });
        if !discard {
            self.add_column = Some(draft);
            if stage {
                self.finish_inline_column();
            }
        }
    }
}

fn pending_background(ui: &egui::Ui) {
    ui.painter()
        .rect_filled(ui.max_rect(), 0.0, insert_fill(ui));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inline_column_preserves_invalid_draft_and_stages_before_save() {
        let ctx = egui::Context::default();
        let mut app = Rustable::with_launcher_preferences(&ctx, Preferences::default());
        app.engine = "SQLite".into();
        app.capabilities = db::ConnectorCapabilities::SQLITE;
        app.safe = false;
        app.browse.table = "customers".into();
        app.objects.push(db::Object {
            name: "customers".into(),
            kind: "table".into(),
            schema: None,
            display_name: None,
            foreign_keys: vec![],
            metadata_error: None,
            columns: vec![],
            ddl: String::new(),
        });
        app.add_column = Some(ColumnDraft {
            table: "customers".into(),
            name: String::new(),
            data_type: "TEXT".into(),
            not_null: false,
            default_kind: 4,
            default_text: "Follow up".into(),
            error: None,
        });
        assert!(app.has_pending_edits());
        assert!(app.navigation_needs_discard(Some("customers")));
        assert!(!app.finish_cell_edit());
        assert!(app.add_column.as_ref().unwrap().error.is_some());
        assert!(app.changes.is_empty());
        app.add_column.as_mut().unwrap().name = "notes".into();
        assert!(app.finish_cell_edit());
        assert!(app.add_column.is_none());
        assert!(
            matches!(app.changes.as_slice(), [Change::AddColumn {table,definition}] if table == "customers" && definition.name == "notes" && definition.default == Some(Value::Text("Follow up".into())))
        );
        assert!(
            app.pending.is_none(),
            "Staging must not send database requests"
        );
        app.discard_changes();
        assert!(!app.has_pending_edits());
    }
}
