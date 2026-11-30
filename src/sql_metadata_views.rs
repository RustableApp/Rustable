use super::*;

impl Rustable {
    pub(super) fn trigger_view(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new()
            .fill(ui.visuals().panel_fill)
            .inner_margin(egui::Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} triggers", self.triggers.len())).weak());
                    ui.weak("Select a trigger to view its SQL definition.");
                });
            });
        if self.triggers.is_empty() {
            ui.weak("No triggers for this table.");
        }
        let mut open = None;
        egui::ScrollArea::horizontal()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                TableBuilder::new(ui)
                    .id_salt(("trigger-grid", self.active_table_tab, &self.browse.table))
                    .striped(false)
                    .auto_shrink([false, false])
                    .min_scrolled_height(0.0)
                    .resizable(true)
                    .sense(egui::Sense::click())
                    .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                    .column(
                        TableColumn::initial(240.0)
                            .at_least(100.0)
                            .at_most(640.0)
                            .clip(true),
                    )
                    .column(TableColumn::remainder().at_least(220.0).clip(true))
                    .column(TableColumn::exact(32.0))
                    .header(25.0, |mut row| {
                        for title in ["Name", "Definition", ""] {
                            row.col(|ui| {
                                index_cell(ui, RichText::new(title).strong());
                            });
                        }
                    })
                    .body(|mut body| {
                        let widths = body.widths().to_vec();
                        paint_table_backdrop(body.ui_mut(), &widths, false);
                        body.rows(22.0, self.triggers.len(), |mut row| {
                            let index = row.index();
                            let trigger = &self.triggers[index];
                            row.set_hovered(false);
                            row.col(|ui| {
                                index_cell(ui, RichText::new(&trigger.name).monospace());
                            });
                            row.col(|ui| {
                                if let Some(error) = &trigger.metadata_error {
                                    index_cell(ui, RichText::new("Definition unavailable").weak())
                                        .on_hover_text(error);
                                } else {
                                    // A bounded single-line summary; the full SQL opens in the shared viewer.
                                    let summary: String = trigger
                                        .ddl
                                        .chars()
                                        .take(256)
                                        .map(|c| if c.is_whitespace() { ' ' } else { c })
                                        .collect();
                                    index_cell(ui, RichText::new(summary).monospace())
                                        .on_hover_text("View highlighted SQL definition");
                                }
                            });
                            row.col(|ui| {
                                if ui
                                    .add_enabled_ui(
                                        trigger.metadata_error.is_none(),
                                        clipboard_button,
                                    )
                                    .inner
                                    .clicked()
                                {
                                    ui.ctx().copy_text(trigger.ddl.clone());
                                }
                            });
                            if row.response().clicked() && trigger.metadata_error.is_none() {
                                open = Some(index);
                            }
                        });
                    });
            });
        if let Some(index) = open {
            let trigger = &self.triggers[index];
            self.ddl_preview = Some((trigger.name.clone(), trigger.ddl.clone()));
        }
    }
}
