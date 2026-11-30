//! MongoDB compound-index editor. Validation and BSON preparation are worker operations.
use crate::document_index::{Create, Key, KeyType};
use crate::document_resource::Created;
use crate::document_resource_view::State;
use eframe::egui;
pub enum Action {
    Review(Create),
    Apply(Create),
    Inspect,
    Close,
}
pub struct Editor {
    pub request: Create,
    pub state: State,
    pub message: Option<String>,
    review: Option<std::sync::Arc<str>>,
    server: Option<std::sync::Arc<str>>,
    show_server: bool,
    inspector: crate::json_inspector_view::Inspector,
    reset_text: bool,
}
impl Editor {
    pub fn new(collection: String, collection_uuid: mongodb::bson::Binary) -> Self {
        Self::from_request(Create::new(collection, collection_uuid))
    }
    pub fn from_request(request: Create) -> Self {
        Self {
            request,
            state: State::Editing,
            message: None,
            review: None,
            server: None,
            show_server: false,
            inspector: Default::default(),
            reset_text: true,
        }
    }
    pub fn staged(&self) -> bool {
        self.state != State::Applied
    }
    pub fn prepared(&mut self, request: Create, json: std::sync::Arc<str>) {
        self.request = request;
        self.review = Some(json);
        self.server = None;
        self.show_server = false;
        self.inspector.clear();
        self.state = State::Review;
        self.message = None;
    }
    pub fn loaded(&mut self, json: std::sync::Arc<str>) {
        self.server = Some(json);
        self.show_server = true;
        self.inspector.clear();
        self.message=Some(if self.state==State::Unknown {"Current server index definitions loaded. The earlier build outcome remains unknown; inspect and compare before another change."}else{"Index build acknowledged. Current server index definitions loaded."}.into());
    }
    pub fn outcome(&mut self, outcome: Created) {
        match outcome {
            Created::Applied(_) => {
                self.state = State::Applied;
                self.message=Some("Index build acknowledged. Inspect indexes to load the current server definition.".into());
            }
            Created::Rejected(message) => {
                self.state = State::Editing;
                self.message = Some(message);
            }
            Created::Unknown(message) => {
                self.state = State::Unknown;
                self.message = Some(format!(
                    "{message} Cancelling the local wait does not stop a server index build."
                ));
            }
        }
    }
    pub fn show(&mut self, ui: &mut egui::Ui, busy: bool, safe: bool) -> Option<Action> {
        crate::document_editor::form_style(ui);
        let reset = std::mem::take(&mut self.reset_text);
        ui.strong("Create MongoDB index");
        ui.add(
            egui::Label::new(egui::RichText::new(&self.request.collection).monospace()).truncate(),
        )
        .on_hover_text(&self.request.collection);
        if self.state != State::Editing
            && matches!(
                self.request.identity,
                crate::document_index::Identity::TimeSeriesName { .. }
            )
        {
            ui.colored_label(ui.visuals().warn_fg_color, "Reviewed name-bound target: a replacement collection can be affected; a missing namespace can become an ordinary collection. No UUID condition is sent.");
        }
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !busy,
                    egui::Button::new(if self.staged() {
                        "Discard index draft"
                    } else {
                        "Close index editor"
                    }),
                )
                .clicked()
            {
                action = Some(Action::Close);
            }
            if matches!(self.state, State::Applied | State::Unknown)
                && ui
                    .add_enabled(!busy, egui::Button::new("Inspect indexes"))
                    .clicked()
            {
                action = Some(Action::Inspect);
            }
        });
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);
        if self.server.is_some() {
            ui.horizontal_wrapped(|ui| {
                crate::controls::segments(
                    ui,
                    "index-reconciliation-source",
                    &mut self.show_server,
                    &[
                        (false, "Submitted definition", 150.0),
                        (true, "Server indexes", 112.0),
                    ],
                );
            });
        }
        let displayed = if self.show_server {
            self.server.as_ref()
        } else {
            self.review.as_ref()
        };
        if let Some(json) = displayed {
            ui.push_id(std::sync::Arc::as_ptr(json) as *const u8 as usize, |ui| {
                crate::redis_value_editor::copy(ui, "index-json", Some("Copy JSON"), true, || {
                    json.to_string()
                });
            });
        }
        if let Some(message) = &self.message {
            ui.label(message);
        }
        let editing = self.state == State::Editing && !busy;
        if self.state == State::Editing {
            let height = (ui.available_height() - 96.0).max(40.0);
            let scroll_style = ui.spacing().scroll;
            ui.spacing_mut().scroll = egui::style::ScrollStyle::thin();
            egui::ScrollArea::vertical().id_salt("mongo-index-fields").scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible).max_height(height).show(ui,|ui|{
                if let crate::document_index::Identity::TimeSeriesName { acknowledged } = &mut self.request.identity {
                    ui.colored_label(ui.visuals().warn_fg_color, "Name-bound operation: this server's logical time-series namespace has no usable UUID condition. If it is replaced, the command targets the replacement; if missing, MongoDB may create an ordinary collection.");
                    ui.add_enabled(editing, egui::Checkbox::new(acknowledged, "I accept name-bound targeting and possible ordinary collection creation"));
                }
                ui.label("Index name");
                bounded_text(ui,&mut self.request.name,128,false,editing,&mut self.message,("name",reset));
                ui.weak("Keys are applied in this order. Enter field paths, including dotted paths.");
                let mut remove=None;let mut shift=None;let count=self.request.keys.len();
                for (index,key) in self.request.keys.iter_mut().enumerate(){
                    ui.push_id(index,|ui|{
                        bounded_text(ui,&mut key.field,1024,false,editing,&mut self.message,("key",reset));
                        ui.horizontal_wrapped(|ui|{
                            ui.add_enabled_ui(editing,|ui|{
                                egui::ComboBox::from_id_salt("kind").selected_text(key.kind.label()).show_ui(ui,|ui|{for kind in [KeyType::Ascending,KeyType::Descending,KeyType::Text,KeyType::Sphere]{ui.selectable_value(&mut key.kind,kind,kind.label());}});
                            });
                            if ui.add_enabled(editing && index>0,egui::Button::new("Move up")).clicked(){shift=Some((index,index-1));}
                            if ui.add_enabled(editing && index+1<count,egui::Button::new("Move down")).clicked(){shift=Some((index,index+1));}
                            if ui.add_enabled(editing && count>1,egui::Button::new("Remove")).clicked(){remove=Some(index);}
                        });
                    });
                }
                if let Some(index)=remove{self.request.keys.remove(index);self.reset_text=true;}
                if let Some((a,b))=shift{self.request.keys.swap(a,b);self.reset_text=true;}
                if ui.add_enabled(editing && self.request.keys.len()<16,egui::Button::new("Add key")).clicked(){self.request.keys.push(Key{field:String::new(),kind:KeyType::Ascending});self.reset_text=true;}
                ui.add_enabled_ui(editing,|ui|{
                    ui.horizontal_wrapped(|ui|{ui.checkbox(&mut self.request.unique,"Unique");ui.checkbox(&mut self.request.sparse,"Sparse");});
                    let mut ttl=self.request.ttl.is_some();
                    if ui.checkbox(&mut ttl,"Expire documents automatically (TTL)").changed(){self.request.ttl=ttl.then_some(3600);self.request.ttl_acknowledged=false;}
                    if let Some(seconds)=&mut self.request.ttl{ui.horizontal(|ui|{ui.label("Expire after seconds");ui.add(egui::DragValue::new(seconds).range(0..=2_147_483_647));});ui.colored_label(ui.visuals().warn_fg_color,"TTL deletes expired documents automatically. Use one ascending/descending date field.");ui.checkbox(&mut self.request.ttl_acknowledged,"I understand that this index deletes expired documents");}
                });
                ui.label("Partial filter (Extended JSON)");
                bounded_text(ui,&mut self.request.partial,64*1024,true,editing,&mut self.message,("partial",reset));
            });
            ui.spacing_mut().scroll = scroll_style;
        } else if let Some(json) = displayed {
            // Leave footer room while retaining virtualization in the shared inspector.
            let footer = if self.state == State::Review {
                96.0
            } else {
                0.0
            };
            let height = (ui.available_height() - footer).max(0.0);
            ui.allocate_ui(egui::vec2(ui.available_width(), height), |ui| {
                ui.set_max_height(height);
                self.inspector.show(ui, json.clone());
            });
        }
        if matches!(self.state, State::Editing | State::Review) {
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(6.0);
        }
        ui.horizontal_wrapped(|ui| {
            if self.state == State::Editing
                && ui
                    .add_enabled(!busy, crate::controls::primary_button(ui, "Review index"))
                    .clicked()
            {
                action = Some(Action::Review(self.request.clone()));
            }
            if self.state == State::Review {
                if ui
                    .add_enabled(!busy, egui::Button::new("Back to edit"))
                    .clicked()
                {
                    self.state = State::Editing;
                }
                if ui
                    .add_enabled(
                        !busy && !safe,
                        crate::controls::primary_button(ui, "Apply index"),
                    )
                    .clicked()
                {
                    let mut request = self.request.clone();
                    request.confirmed = true;
                    action = Some(Action::Apply(request));
                }
            }
        });
        if matches!(self.state, State::Editing | State::Review) {
            ui.weak(if safe {
                "Safe mode is on; Apply requires Safe mode off."
            } else {
                "Builds may take time. Cancelling the wait does not abort the server build."
            });
        }
        action
    }
}
fn bounded_text(
    ui: &mut egui::Ui,
    text: &mut String,
    limit: usize,
    multiline: bool,
    enabled: bool,
    message: &mut Option<String>,
    identity: (&str, bool),
) {
    let mut buffer = crate::document_editor::text_editor::BoundedDraft {
        text,
        original: None,
        rejected: false,
        limit,
    };
    let edit = if multiline {
        egui::TextEdit::multiline(&mut buffer)
            .desired_rows(3)
            .font(egui::TextStyle::Monospace)
    } else {
        egui::TextEdit::singleline(&mut buffer)
    };
    let (salt, reset) = identity;
    let id = ui.make_persistent_id(("mongo-index-field", salt));
    if reset {
        egui::text_edit::TextEditState::default().store(ui.ctx(), id);
    }
    ui.add_enabled(enabled, edit.id(id).desired_width(f32::INFINITY));
    if buffer.rejected {
        if let Some(original) = buffer.original.take() {
            *buffer.text = original;
        }
        *message = Some(format!(
            "Input rejected: maximum {limit} bytes; previous text retained."
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uncertain_readback_preserves_submitted_definition_for_comparison() {
        let uuid = mongodb::bson::Binary {
            subtype: mongodb::bson::spec::BinarySubtype::Uuid,
            bytes: vec![3; 16],
        };
        let mut editor = Editor::new("events".into(), uuid);
        let submitted: std::sync::Arc<str> =
            r#"{"indexes":[{"name":"new_index","key":{"tenant":1}}]}"#.into();
        editor.prepared(editor.request.clone(), submitted.clone());
        editor.outcome(Created::unknown());
        let server: std::sync::Arc<str> = r#"[{"name":"old_index","key":{"other":1}}]"#.into();
        editor.loaded(server.clone());
        assert!(editor.state == State::Unknown && editor.staged());
        assert!(std::sync::Arc::ptr_eq(
            editor.review.as_ref().unwrap(),
            &submitted
        ));
        assert!(std::sync::Arc::ptr_eq(
            editor.server.as_ref().unwrap(),
            &server
        ));
        assert!(editor.show_server);
    }
}
