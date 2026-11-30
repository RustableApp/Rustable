//! Single-item draft/review UI; all reads, validation and writes run on the worker.
use crate::dynamodb_backend::{
    Key,
    mutation::{Kind, Plan},
};
use eframe::egui;
use serde_json::Value;
pub struct Editor {
    pub request_json: String,
    pub current_json: String,
    pub key_json: String,
    pub kind: Kind,
    pub table: String,
    pub keys: Vec<Key>,
    pub key: Value,
    pub original: Option<Value>,
    pub draft: String,
    pub plan: Option<Plan>,
    pub error: Option<String>,
    pub locked: bool,
    pub unknown: bool,
    pub reconciled: bool,
    pub confirmed: bool,
    pub loaded: bool,
    pub status: Option<String>,
}
pub enum Action {
    Cancel,
    Close,
    Review,
    Submit,
    Reload,
    Adopt,
}
impl Editor {
    pub fn new(kind: Kind, table: String, keys: Vec<Key>, key: Value) -> Self {
        let draft = if kind == Kind::Create {
            serde_json::to_string_pretty(&key).unwrap_or_default()
        } else {
            String::new()
        };
        let key_json = serde_json::to_string_pretty(&key).unwrap_or_default();
        Self {
            request_json: String::new(),
            current_json: String::new(),
            key_json,
            kind,
            table,
            keys,
            key,
            original: None,
            draft,
            plan: None,
            error: None,
            locked: false,
            unknown: false,
            reconciled: false,
            confirmed: false,
            loaded: kind == Kind::Create,
            status: None,
        }
    }
    pub fn can_close(&self) -> bool {
        !self.unknown || self.reconciled
    }
    pub fn show(&mut self, ctx: &egui::Context, busy: bool, safe: bool) -> Option<Action> {
        let mut action = None;
        egui::Modal::new(egui::Id::new("dynamo-item-mutation")).show(ctx,|ui| {
            crate::controls::base_spacing(ui.spacing_mut());
            ui.set_width((ctx.content_rect().width()-48.0).clamp(240.0,720.0));
            ui.heading(match self.kind {Kind::Create=>"Create item",Kind::Edit=>"Edit item",Kind::Delete=>"Delete item"});
            ui.horizontal_wrapped(|ui| {ui.weak("Table");ui.monospace(&self.table);});
            ui.weak("DynamoDB JSON · exact typed values · primary keys cannot change when editing");
            if !self.loaded {ui.label("Loading complete item from the base table…");}
            if let Some(status)=&self.status {ui.label(status);}
            if let Some(error)=&self.error {ui.colored_label(ui.visuals().error_fg_color,error);}
            if self.unknown {
                ui.colored_label(ui.visuals().warn_fg_color,"Outcome unknown. The write may have committed. It will not be replayed. Reload this key and reconcile before any further write.");
            }
            if self.loaded {
                egui::ScrollArea::vertical().id_salt("dynamo-write-content")
                    .max_height((ctx.content_rect().height()-260.0).max(100.0)).show(ui,|ui| {
                    if self.kind==Kind::Delete {
                        ui.label("Delete the complete item identified by these primary keys:");
                        ui.monospace(&self.key_json);
                        ui.label("The condition checks all loaded attribute values. Concurrently added attributes cannot be detected and will also be deleted. This is not a full-item version lock.");
                    }
                    if self.plan.is_none() && !self.locked && self.kind!=Kind::Delete {
                        let mut buffer=BoundedDraft{text:&mut self.draft,original:None,rejected:false,limit:crate::dynamodb_backend::mutation::DRAFT_LIMIT};
                        ui.add_enabled(!busy,egui::TextEdit::multiline(&mut buffer).id(egui::Id::new("dynamo-write-draft"))
                            .font(egui::TextStyle::Monospace).desired_width(f32::INFINITY)
                            .desired_rows(14).code_editor().layouter(&mut crate::redis_value_editor::layout));
                        if buffer.rejected {if let Some(original)=buffer.original.take(){*buffer.text=original;}self.error=Some("Paste/edit rejected: item exceeds 512 KiB. The complete previous draft was preserved; nothing was truncated.".into());}
                    } else if let Some(plan)=&self.plan {
                        ui.strong("Review changes");
                        for change in &plan.changes {ui.strong(&change.label);ui.horizontal_wrapped(|ui|{ui.weak("Before");ui.monospace(&change.before);});if self.kind!=Kind::Delete{ui.horizontal_wrapped(|ui|{ui.weak("After");ui.monospace(&change.after);});}ui.add_space(4.0);}
                        if self.kind==Kind::Edit {ui.weak("Only changed attributes are patched. Their original values/absence must still match; unrelated changes are preserved.");}
                        egui::CollapsingHeader::new("Reviewed request").show(ui,|ui| {
                            let mut text=self.request_json.as_str();ui.add(egui::TextEdit::multiline(&mut text).font(egui::TextStyle::Monospace).desired_width(f32::INFINITY));
                        });
                    }
                    if self.reconciled {
                        ui.strong("Current server item");
                        match &self.original {
                            Some(_)=>{let mut text=self.current_json.as_str();ui.add(egui::TextEdit::multiline(&mut text).font(egui::TextStyle::Monospace).desired_width(f32::INFINITY));},
                            None=>{ui.label("This primary key does not currently exist.");}
                        }
                        ui.weak("Your original draft is retained. Starting a new review adopts this fresh server snapshot; inspect it before proceeding.");
                    }
                });
            }
            ui.separator();
            if self.plan.is_some() && !self.locked {ui.checkbox(&mut self.confirmed,match self.kind {Kind::Create=>"Create this item only if its key is unused",Kind::Edit=>"Apply these reviewed attribute changes",Kind::Delete=>"Delete this entire item, including any newly added attributes"});}
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(!busy && self.can_close(),egui::Button::new(if self.locked{"Close"}else{"Discard draft"})).on_disabled_hover_text("Reload this key before closing an unknown write outcome. To abandon reconciliation, explicitly discard when closing the connection window.").clicked(){action=Some(Action::Close);}
                if busy {ui.spinner();ui.label("Working…");
                    if ui.button("Cancel waiting").clicked(){action=Some(Action::Cancel);}}
                else if self.locked {
                    if ui.button("Reload this key").clicked(){action=Some(Action::Reload);}
                    if self.reconciled && ui.button("Start new review").clicked(){action=Some(Action::Adopt);}
                } else if self.plan.is_some() {
                    if ui.button("Back to draft").clicked(){self.plan=None;self.confirmed=false;}
                    if ui.add_enabled(self.confirmed && !safe,egui::Button::new(match self.kind {Kind::Create=>"Create item",Kind::Edit=>"Save changes",Kind::Delete=>"Delete item"})).clicked(){action=Some(Action::Submit);}
                } else if ui.add_enabled(self.loaded,egui::Button::new("Review changes")).clicked(){action=Some(Action::Review);}
            });
        });
        action
    }
}

struct BoundedDraft<'a> {
    text: &'a mut String,
    original: Option<String>,
    rejected: bool,
    limit: usize,
}
impl egui::TextBuffer for BoundedDraft<'_> {
    fn type_id(&self) -> std::any::TypeId {
        std::any::TypeId::of::<BoundedDraft<'static>>()
    }
    fn is_mutable(&self) -> bool {
        true
    }
    fn as_str(&self) -> &str {
        self.text
    }
    fn insert_text(&mut self, text: &str, index: usize) -> usize {
        if self.text.len().saturating_add(text.len()) > self.limit {
            self.rejected = true;
            return 0;
        }
        if self.original.is_none() {
            self.original = Some(self.text.clone());
        }
        let byte = self
            .text
            .char_indices()
            .nth(index)
            .map_or(self.text.len(), |(byte, _)| byte);
        self.text.insert_str(byte, text);
        text.chars().count()
    }
    fn delete_char_range(&mut self, range: std::ops::Range<usize>) {
        if self.original.is_none() {
            self.original = Some(self.text.clone());
        }
        let start = self
            .text
            .char_indices()
            .nth(range.start)
            .map_or(self.text.len(), |(byte, _)| byte);
        let end = self
            .text
            .char_indices()
            .nth(range.end)
            .map_or(self.text.len(), |(byte, _)| byte);
        self.text.replace_range(start..end, "");
    }
}

/// Reject a whole oversized insertion, including replacement of selected text.
pub(super) fn bounded_field(
    ui: &mut egui::Ui,
    text: &mut String,
    id: &str,
    limit: usize,
    multiline: bool,
) -> Result<egui::Response, ()> {
    let mut buffer = BoundedDraft {
        text,
        original: None,
        rejected: false,
        limit,
    };
    let edit = if multiline {
        egui::TextEdit::multiline(&mut buffer).desired_rows(3)
    } else {
        egui::TextEdit::singleline(&mut buffer)
    };
    let edit = if id == "confirmation" {
        edit.hint_text("Enter the exact name")
    } else {
        edit
    };
    let response = ui.add(
        edit.id(egui::Id::new((
            "dynamo-table-field",
            id,
            ui.ctx().viewport_id(),
        )))
        .desired_width(f32::INFINITY),
    );
    if buffer.rejected {
        if let Some(original) = buffer.original.take() {
            *buffer.text = original;
        }
        Err(())
    } else {
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::TextBuffer;
    #[test]
    fn oversized_unicode_paste_restores_selection_instead_of_truncating() {
        let mut text = String::from("{\"pk\":{\"S\":\"original\"}}");
        let prior = text.clone();
        let mut buffer = BoundedDraft {
            text: &mut text,
            original: None,
            rejected: false,
            limit: crate::dynamodb_backend::mutation::DRAFT_LIMIT,
        };
        buffer.delete_char_range(0..prior.chars().count());
        assert_eq!(
            buffer.insert_text(
                &"é".repeat(crate::dynamodb_backend::mutation::DRAFT_LIMIT / 2 + 1),
                0
            ),
            0
        );
        assert!(buffer.rejected);
        if let Some(original) = buffer.original.take() {
            *buffer.text = original;
        }
        assert_eq!(text, prior);
    }
}
