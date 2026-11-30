//! Reviewed resource creation and bounded on-demand metadata in the document pane.
use crate::{
    document_connection::Engine,
    document_resource::{Create, Created, Details, Tab},
};
use eframe::egui;
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum State {
    Editing,
    Review,
    Applied,
    Unknown,
}
pub enum Action {
    IndexPrepare(crate::document_index::Create),
    IndexApply(crate::document_index::Create),
    Validate(Create),
    Apply(Create),
    Details(String, Tab),
    Close,
}
pub struct View {
    pub name: String,
    options: String,
    pub creating: bool,
    pub state: State,
    pub tab: Tab,
    pub details: Option<Details>,
    pub message: Option<String>,
    inspector: crate::json_inspector_view::Inspector,
    pub index: Option<crate::document_index_view::Editor>,
    uuid: Option<mongodb::bson::Binary>,
    time_series: bool,
    index_reason: Option<String>,
    reset_text: bool,
}
impl View {
    pub fn new(name: String, creating: bool) -> Self {
        Self {
            name,
            options: "{}".into(),
            creating,
            state: State::Editing,
            tab: Tab::Definition,
            details: None,
            message: None,
            inspector: Default::default(),
            index: None,
            uuid: None,
            time_series: false,
            index_reason: None,
            reset_text: true,
        }
    }
    pub fn staged(&self) -> bool {
        self.index.as_ref().is_some_and(|index| index.staged())
            || (self.creating && self.state != State::Applied)
    }
    pub fn blocks_reconnect(&self) -> bool {
        self.index
            .as_ref()
            .is_some_and(|index| matches!(index.state, State::Editing | State::Review))
            || (self.creating && matches!(self.state, State::Editing | State::Review))
    }
    pub fn unknown_pending_write(&mut self) {
        if let Some(index) = &mut self.index {
            index.outcome(Created::unknown());
        } else {
            self.outcome(Created::unknown());
        }
    }
    pub fn request(&self) -> Create {
        Create {
            name: self.name.clone(),
            options: self.options.clone().into(),
            confirmed: false,
        }
    }
    pub fn prepared(&mut self, request: Create) {
        // The worker validated this immutable snapshot; editing is locked in Review.
        self.name = request.name;
        self.options = request.options.to_string();
        self.state = State::Review;
        self.message = None;
    }
    pub fn outcome(&mut self, outcome: Created) {
        match outcome {
            Created::Applied(name) => {
                self.name = name;
                self.state = State::Applied;
                self.message=Some("Creation acknowledged. Inspect server state to view defaults and applied settings.".into());
            }
            Created::Rejected(message) => {
                self.state = State::Editing;
                self.message = Some(message);
            }
            Created::Unknown(message) => {
                self.state = State::Unknown;
                self.message = Some(message);
            }
        }
    }
    pub fn loaded(&mut self, details: Details) {
        if details.tab == Tab::Definition {
            self.uuid = details.mongo_uuid.clone();
            self.time_series = details.mongo_time_series;
            self.index_reason = details.index_reason.clone();
        }
        if details.tab == Tab::Indexes
            && let Some(index) = &mut self.index
        {
            index.loaded(details.json.clone());
        }
        if self.creating {
            self.message=Some(match (self.state,details.missing) {
                (State::Applied,false)=>"Creation request acknowledged. Current server metadata loaded.",
                (State::Applied,true)=>"Creation request acknowledged, but the current lookup did not find this resource. It may have changed since acknowledgement.",
                (State::Unknown,false)=>"Current server metadata loaded. The earlier write outcome remains unknown; compare the stored options before another change.",
                (State::Unknown,true)=>"The current lookup did not find this resource. The earlier write outcome remains unknown and was not retried.",
                _=>"Current server metadata loaded.",
            }.into());
        }
        self.tab = details.tab;
        self.details = Some(details);
        self.inspector.clear();
    }
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        engine: Engine,
        busy: bool,
        safe: bool,
    ) -> Option<Action> {
        if let Some(index) = &mut self.index {
            use crate::document_index_view::Action as IndexAction;
            return match index.show(ui, busy, safe) {
                Some(IndexAction::Review(request)) => Some(Action::IndexPrepare(request)),
                Some(IndexAction::Apply(request)) => Some(Action::IndexApply(request)),
                Some(IndexAction::Inspect) => {
                    Some(Action::Details(self.name.clone(), Tab::Indexes))
                }
                Some(IndexAction::Close) => {
                    if self
                        .index
                        .as_ref()
                        .is_some_and(|index| index.state == State::Unknown)
                    {
                        self.uuid = None;
                        self.time_series = false;
                        self.index_reason=Some("Reload Options to verify collection identity before another index change.".into());
                    }
                    self.index = None;
                    None
                }
                None => None,
            };
        }
        crate::document_editor::form_style(ui);
        let noun = if engine == Engine::Elasticsearch {
            "index"
        } else {
            "collection"
        };
        ui.strong(if self.creating {
            format!("Create {noun}")
        } else {
            format!("{noun} details")
        });
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !busy,
                    egui::Button::new(if self.staged() {
                        "Discard and close"
                    } else {
                        "Close"
                    }),
                )
                .clicked()
            {
                action = Some(Action::Close);
            }
            if !self.name.is_empty()
                && (!self.creating || matches!(self.state, State::Applied | State::Unknown))
                && ui
                    .add_enabled(
                        !busy
                            && (!self.creating
                                || matches!(self.state, State::Applied | State::Unknown)),
                        egui::Button::new("Inspect server state"),
                    )
                    .clicked()
            {
                action = Some(Action::Details(self.name.clone(), self.tab));
            }
        });
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);
        if let Some(message) = &self.message {
            ui.label(message);
        }
        if self.creating && matches!(self.state, State::Editing | State::Review) {
            let editing = !busy && self.state == State::Editing;
            let reset = std::mem::take(&mut self.reset_text);
            let name_id = ui.make_persistent_id("resource-name-input");
            if reset {
                egui::text_edit::TextEditState::default().store(ui.ctx(), name_id);
            }
            ui.label("Name");
            let mut name = crate::document_editor::text_editor::BoundedDraft {
                text: &mut self.name,
                original: None,
                rejected: false,
                limit: 255,
            };
            ui.add(
                egui::TextEdit::singleline(&mut name)
                    .interactive(editing)
                    .id(name_id)
                    .desired_width(f32::INFINITY),
            );
            if name.rejected {
                if let Some(original) = name.original.take() {
                    *name.text = original;
                }
                self.message = Some("Name paste rejected: maximum 255 bytes.".into());
            }
            ui.weak(if engine==Engine::Elasticsearch {"Options JSON: settings, mappings, aliases. {} uses server defaults."}else{"Options Extended JSON: validator, collation, capped or timeseries. {} creates a normal collection."});
            ui.add_space(6.0);
            let height = (ui.available_height() - 120.0).max(40.0);
            egui::Frame::new()
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .corner_radius(5.0)
                .inner_margin(8)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("resource-options")
                        .max_height((height - 16.0).max(20.0))
                        .show(ui, |ui| {
                            let input_id = ui.make_persistent_id("resource-options-input");
                            if reset {
                                egui::text_edit::TextEditState::default().store(ui.ctx(), input_id);
                            }
                            let mut buffer = crate::document_editor::text_editor::BoundedDraft {
                                text: &mut self.options,
                                original: None,
                                rejected: false,
                                limit: crate::document_resource::MAX_OPTIONS,
                            };
                            ui.add(
                                egui::TextEdit::multiline(&mut buffer)
                                    .interactive(editing)
                                    .frame(false)
                                    .id(input_id)
                                    .font(egui::TextStyle::Monospace)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(
                                        (((height - 20.0)
                                            / ui.text_style_height(&egui::TextStyle::Monospace))
                                        .floor() as usize)
                                            .clamp(1, 8),
                                    ),
                            );
                            if buffer.rejected {
                                if let Some(original) = buffer.original.take() {
                                    *buffer.text = original;
                                }
                                self.message = Some(
                            "Options paste rejected: maximum 64 KiB. Previous text retained."
                                .into(),
                        );
                            }
                        });
                });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if self.state == State::Editing {
                    if ui
                        .add_enabled(
                            !busy,
                            crate::controls::primary_button(ui, "Review creation"),
                        )
                        .clicked()
                    {
                        action = Some(Action::Validate(self.request()));
                    }
                } else {
                    if ui
                        .add_enabled(!busy, egui::Button::new("Back to edit"))
                        .clicked()
                    {
                        self.state = State::Editing;
                    }
                    if ui
                        .add_enabled(
                            !busy && !safe,
                            crate::controls::primary_button(ui, "Apply creation"),
                        )
                        .clicked()
                    {
                        let mut request = self.request();
                        request.confirmed = true;
                        action = Some(Action::Apply(request));
                    }
                }
            });
            if engine == Engine::MongoDb {
                ui.weak("An identical existing collection is accepted without replacing it.");
            }
            ui.weak(if safe {
                "Safe mode is on. Review is available; Apply requires Safe mode off."
            } else {
                "One explicitly named resource will be created. No command is sent while typing."
            });
        } else {
            ui.add(egui::Label::new(egui::RichText::new(&self.name).monospace()).truncate())
                .on_hover_text(&self.name);
            if engine == Engine::MongoDb {
                let previous = self.tab;
                ui.add_enabled_ui(!busy, |ui| {
                    crate::controls::segments(
                        ui,
                        "resource-tabs",
                        &mut self.tab,
                        &[
                            (Tab::Definition, "Options", 76.0),
                            (Tab::Indexes, "Indexes", 76.0),
                        ],
                    );
                });
                if self.tab != previous {
                    action = Some(Action::Details(self.name.clone(), self.tab));
                }
            }
            if engine == Engine::MongoDb && self.tab == Tab::Indexes {
                let ready = (self.uuid.is_some() || self.time_series) && !busy && !self.staged();
                if ui
                    .add_enabled(ready, egui::Button::new("Create index"))
                    .on_disabled_hover_text(
                        self.index_reason
                            .as_deref()
                            .unwrap_or("Load collection Options first to obtain its identity."),
                    )
                    .clicked()
                {
                    self.index = Some(if self.time_series {
                        crate::document_index_view::Editor::from_request(
                            crate::document_index::Create::time_series(
                                self.name.clone(),
                                self.uuid.clone(),
                            ),
                        )
                    } else {
                        crate::document_index_view::Editor::new(
                            self.name.clone(),
                            self.uuid.clone().unwrap(),
                        )
                    });
                }
            }
            if let Some(details) = &self.details {
                if details.missing {
                    ui.weak("This resource was not found. No creation was retried.");
                }
                if details.partial {
                    ui.weak("Metadata is partial (bounded to 128 entries / 2 MiB).");
                }
                if details.tab != self.tab {
                    ui.weak("Showing previously loaded metadata while the selected tab loads.");
                }
                ui.push_id(
                    std::sync::Arc::as_ptr(&details.json) as *const u8 as usize,
                    |ui| {
                        crate::redis_value_editor::copy(
                            ui,
                            "resource-json",
                            Some("Copy metadata"),
                            true,
                            || details.json.to_string(),
                        );
                    },
                );
                self.inspector.show(ui, details.json.clone());
            } else {
                ui.weak(if busy {
                    "Loading server metadata…"
                } else {
                    "Inspect server state to load current metadata."
                });
            }
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readback_does_not_turn_unknown_creation_into_acknowledgement() {
        let mut view = View::new("events".into(), true);
        view.outcome(Created::unknown());
        view.loaded(Details {
            name: "events".into(),
            tab: Tab::Definition,
            json: "{}".into(),
            missing: false,
            partial: false,
            mongo_uuid: None,
            mongo_time_series: false,
            index_reason: None,
        });
        assert!(view.state == State::Unknown && view.staged());
        assert!(view.message.as_ref().unwrap().contains("remains unknown"));
        view.outcome(Created::Applied("events".into()));
        view.loaded(Details {
            name: "events".into(),
            tab: Tab::Definition,
            json: "{}".into(),
            missing: false,
            partial: false,
            mongo_uuid: None,
            mongo_time_series: false,
            index_reason: None,
        });
        assert!(!view.staged());
        assert_eq!(
            view.message.as_deref(),
            Some("Creation request acknowledged. Current server metadata loaded.")
        );
    }
}
