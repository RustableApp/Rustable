//! Staged single-document changes; applying is always an explicit action.
use crate::{
    document_backend::Document,
    document_connection::Engine,
    document_mutation::{Kind, Mutation, Revision, Target},
};
use eframe::egui;
use std::sync::Arc;
#[path = "document_text_editor.rs"]
pub(crate) mod text_editor;
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    Editing,
    Applied,
    Conflict,
    Unknown,
}
pub struct Draft {
    pub kind: Kind,
    pub target: Target,
    pub original: Option<Revision>,
    pub json: String,
    pub state: State,
    pub message: Option<String>,
    pub reconciled: bool,
    confirmed_delete: bool,
    text_editor: text_editor::Editor,
}
pub enum Action {
    Apply,
    Discard,
    Reload,
}
/// Document forms share the SQL control geometry and visible input boundaries.
pub(crate) fn form_style(ui: &mut egui::Ui) {
    crate::controls::base_spacing(ui.spacing_mut());
    crate::controls::rounded_action_buttons(ui);
    ui.visuals_mut().widgets.inactive.bg_stroke = ui.visuals().widgets.noninteractive.bg_stroke;
}

impl Draft {
    pub fn reload_request(&self, engine: Engine) -> crate::document_backend::Request {
        if engine == Engine::MongoDb && self.kind == Kind::Create {
            crate::document_backend::Request::ReconcileMongo {
                target: self.target.clone(),
                json: self.json.clone().into(),
            }
        } else {
            crate::document_backend::Request::Reload(self.target.clone())
        }
    }
    pub fn create(engine: Engine, collection: String) -> Self {
        let id = if engine == Engine::MongoDb {
            mongodb::bson::oid::ObjectId::new().to_hex()
        } else {
            String::new()
        };
        let json = if engine == Engine::MongoDb {
            format!("{{\n  \"_id\": {{ \"$oid\": \"{id}\" }}\n}}")
        } else {
            "{\n  \"name\": \"\"\n}".into()
        };
        Self {
            kind: Kind::Create,
            target: Target {
                collection,
                id,
                routing: None,
                mongo_id: None,
            },
            original: None,
            text_editor: text_editor::Editor::new(&json),
            json,
            state: State::Editing,
            message: None,
            reconciled: false,
            confirmed_delete: false,
        }
    }
    pub fn existing(kind: Kind, document: &Document) -> Self {
        let json = if kind == Kind::Delete {
            String::new()
        } else {
            document.json.to_string()
        };
        Self {
            kind,
            target: document.target(),
            original: document.revision.clone(),
            text_editor: text_editor::Editor::new(&json),
            json,
            state: State::Editing,
            message: None,
            reconciled: false,
            confirmed_delete: false,
        }
    }
    pub fn request(&self) -> Mutation {
        Mutation {
            confirmed: false,
            kind: self.kind,
            target: self.target.clone(),
            original: self.original.clone(),
            json: Arc::from(self.json.as_str()),
        }
    }
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        engine: Engine,
        busy: bool,
        safe: bool,
    ) -> Option<Action> {
        form_style(ui);
        let mut action = None;
        ui.strong(match self.kind {
            Kind::Create => "New document",
            Kind::Replace => "Edit document",
            Kind::Delete => "Delete document",
        });
        let identity = format!(
            "{} · {}",
            self.target.collection,
            if self.target.id.is_empty() {
                "Choose an ID"
            } else {
                &self.target.id
            }
        );
        ui.add(egui::Label::new(egui::RichText::new(&identity).weak()).truncate())
            .on_hover_text(&identity);
        if let Some(message) = &self.message {
            ui.colored_label(
                if self.state == State::Applied {
                    ui.visuals().text_color()
                } else {
                    ui.visuals().warn_fg_color
                },
                message,
            );
        }
        if self.kind == Kind::Create && engine == Engine::Elasticsearch {
            let previous_id = self.target.id.clone();
            let previous_routing = self.target.routing.clone();
            let routing = self.target.routing.get_or_insert_default();
            egui::Grid::new("document-create-identity")
                .num_columns(2)
                .spacing(egui::vec2(8.0, 6.0))
                .show(ui, |ui| {
                    ui.label("Document ID");
                    ui.add_enabled(
                        !busy && self.state == State::Editing,
                        egui::TextEdit::singleline(&mut self.target.id)
                            .desired_width(ui.available_width()),
                    );
                    ui.end_row();
                    ui.label("Routing (optional)");
                    ui.add_enabled(
                        !busy && self.state == State::Editing,
                        egui::TextEdit::singleline(routing).desired_width(ui.available_width()),
                    );
                    ui.end_row();
                });
            ui.add_space(6.0);
            if self.target.id.len() > 512
                || self
                    .target
                    .routing
                    .as_ref()
                    .is_some_and(|routing| routing.len() > 1024)
            {
                self.target.id = previous_id;
                self.target.routing = previous_routing;
                self.message = Some("ID/routing edit rejected: IDs support 512 bytes and routing 1024 bytes. The previous complete value was preserved.".into());
            }
        }
        if engine == Engine::MongoDb && self.kind != Kind::Delete {
            ui.weak("Canonical Extended JSON preserves BSON types. Existing _id is immutable.");
        }
        if self.kind == Kind::Delete {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "This permanently deletes one document if its original version still matches.",
            );
            ui.add_enabled(
                !busy && self.state == State::Editing,
                egui::Checkbox::new(
                    &mut self.confirmed_delete,
                    "I confirm deletion of this document",
                ),
            );
        } else {
            if let Some(error) =
                self.text_editor
                    .show(ui, &mut self.json, !busy && self.state == State::Editing)
            {
                self.message = Some(error);
            }
            ui.weak(format!(
                "{} bytes · {}",
                self.json.len(),
                if self.state == State::Applied {
                    "submitted content; reload for server state"
                } else {
                    "changes are staged until Apply"
                }
            ));
        }
        ui.horizontal_wrapped(|ui| {
            let can_apply = !busy && !self.target.id.is_empty() && !safe && self.state == State::Editing && (self.kind != Kind::Delete || self.confirmed_delete);
            if ui.add_enabled(can_apply, crate::controls::primary_button(ui, if self.kind == Kind::Delete { "Delete permanently" } else { "Apply" }).min_size(egui::vec2(80.0, crate::controls::BUTTON_HEIGHT))).on_disabled_hover_text("Choose an ID, turn off Safe mode, finish pending work, and confirm deletion if applicable. Conflicts or uncertain outcomes require Reload and a new draft.").clicked() { action = Some(Action::Apply); }
            if ui.add_enabled(!busy && (self.state != State::Unknown || self.reconciled), egui::Button::new(if self.state == State::Applied { "Close editor" } else { "Discard draft" }).min_size(egui::vec2(90.0, crate::controls::BUTTON_HEIGHT))).clicked() { action = Some(Action::Discard); }
            if ui.add_enabled(!busy && (!self.target.id.is_empty()) && (engine == Engine::Elasticsearch || self.target.mongo_id.is_some() || self.kind == Kind::Create), egui::Button::new("Reload document").min_size(egui::vec2(110.0, crate::controls::BUTTON_HEIGHT))).on_hover_text("Fetch current server state directly. Your staged text is retained until you discard it.").clicked() { action = Some(Action::Reload); }
        });
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "serial release CPU workload for staged document editing"]
    fn document_staged_editor_frame_benchmark() {
        for bytes in [2048usize, 240 * 1024] {
            let ctx = egui::Context::default();
            egui_extras::install_image_loaders(&ctx);
            let mut draft = Draft::create(Engine::Elasticsearch, "customers".into());
            draft.kind = Kind::Replace;
            draft.target.id = "customer-001".into();
            draft.json = format!("{{\n  \"payload\": \"{}\"\n}}", "a".repeat(bytes));
            draft.text_editor = text_editor::Editor::new(&draft.json);
            draft.text_editor.whole();
            let mut samples = Vec::new();
            let mut first = 0.0;
            let mut after_idle = 0.0;
            for frame in 0..220 {
                // Change the actual staged buffer at a fixed cadence, exercising
                // cache invalidation and cursor/layout preparation without a server.
                if frame > 0 && frame % 40 == 0 {
                    let index = draft.json.find('a').unwrap();
                    draft
                        .json
                        .replace_range(index..index + 1, if frame % 80 == 0 { "a" } else { "b" });
                }
                let start = std::time::Instant::now();
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(600.0, 720.0),
                        )),
                        time: Some(frame as f64 / 120.0 + if frame >= 120 { 30.0 } else { 0.0 }),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            draft.show(ui, Engine::Elasticsearch, false, false);
                        });
                    },
                );
                let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                if frame == 0 {
                    first = elapsed;
                }
                if frame == 120 {
                    after_idle = elapsed;
                }
                if frame >= 20 {
                    samples.push(elapsed);
                }
            }
            samples.sort_by(f64::total_cmp);
            crate::ui_benchmark::report(&format!("documents/staged-editor/{bytes}"), &samples);
            eprintln!(
                "Document staged {bytes} bytes first={first:.6}ms changed-after-idle={after_idle:.6}ms"
            );
        }
    }
    #[test]
    #[ignore = "serial release CPU workload for continuous staged text input"]
    fn document_staged_typing_frame_benchmark() {
        for (bytes, payload_line, focused) in [
            (2048usize, false, false),
            (240 * 1024, false, false),
            (240 * 1024, true, false),
            (240 * 1024, true, true),
        ] {
            let ctx = egui::Context::default();
            egui_extras::install_image_loaders(&ctx);
            let mut draft = Draft::create(Engine::Elasticsearch, "customers".into());
            draft.kind = Kind::Replace;
            draft.target.id = "customer-001".into();
            draft.json = format!("{{\n  \"payload\": \"{}\"\n}}", "a".repeat(bytes));
            draft.text_editor = text_editor::Editor::new(&draft.json);
            if !focused {
                draft.text_editor.whole();
            }
            let original_len = draft.json.len();
            let mut samples = Vec::new();
            let mut typed = 0;
            for frame in 0..220 {
                let mut events = Vec::new();
                if frame == 5 {
                    let pos = draft.text_editor.input_point(payload_line);
                    events.push(egui::Event::PointerMoved(pos));
                    for pressed in [true, false] {
                        events.push(egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        });
                    }
                }
                if frame >= 10 {
                    events.push(egui::Event::Text(" ".into()));
                    typed += 1;
                }
                let start = std::time::Instant::now();
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(600.0, 720.0),
                        )),
                        events,
                        time: Some(frame as f64 / 120.0),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            draft.show(ui, Engine::Elasticsearch, false, false);
                        });
                    },
                );
                let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                if frame >= 20 {
                    samples.push(start.elapsed().as_secs_f64() * 1000.0);
                }
            }
            assert_eq!(
                draft.json.len(),
                original_len + typed,
                "Every measured frame must actually insert text"
            );
            if payload_line {
                assert!(
                    draft.json.lines().nth(1).unwrap().len() > bytes + typed,
                    "Input must change the large payload paragraph"
                );
            }
            samples.sort_by(f64::total_cmp);
            crate::ui_benchmark::report(
                &format!(
                    "documents/continuous-typing/{bytes}/{}/{}",
                    if focused {
                        "focused-section"
                    } else {
                        "whole-json"
                    },
                    if payload_line {
                        "payload-line"
                    } else {
                        "structure-line"
                    }
                ),
                &samples,
            );
        }
    }
}
