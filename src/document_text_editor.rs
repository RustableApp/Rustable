//! Full JSON stays authoritative. Focused sections bound shaping work for giant paragraphs.
use eframe::egui;
use std::ops::Range;
const SECTION: usize = 32 * 1024;
const SECTION_LIMIT: usize = 64 * 1024;

pub(super) struct Editor {
    available: bool,
    focused: bool,
    range: Range<usize>,
    text: String,
    chars: Range<usize>,
    total_chars: usize,
    reset: bool,
    revision: u64,
    observed_len: usize,
    #[cfg(test)]
    editor_rect: egui::Rect,
}
impl Editor {
    pub fn new(source: &str) -> Self {
        let available = source.split('\n').any(|line| line.len() > SECTION_LIMIT);
        let mut this = Self {
            available,
            focused: available,
            range: 0..0,
            text: String::new(),
            chars: 0..0,
            total_chars: 0,
            reset: true,
            revision: 0,
            observed_len: source.len(),
            #[cfg(test)]
            editor_rect: egui::Rect::NOTHING,
        };
        if available {
            this.load(source, 0);
        }
        this
    }
    #[cfg(test)]
    pub fn whole(&mut self) {
        self.focused = false;
        self.reset = true;
    }
    #[cfg(test)]
    pub fn input_point(&self, payload_line: bool) -> egui::Pos2 {
        self.editor_rect.min
            + if payload_line {
                egui::vec2(140.0, 28.0)
            } else {
                egui::vec2(20.0, 9.0)
            }
    }
    fn load(&mut self, source: &str, start: usize) {
        let mut start = start.min(source.len());
        while !source.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = (start + SECTION).min(source.len());
        while !source.is_char_boundary(end) {
            end -= 1;
        }
        self.range = start..end;
        self.text.clear();
        self.text.push_str(&source[self.range.clone()]);
        self.chars = source[..start].chars().count()..source[..end].chars().count();
        self.total_chars = source.chars().count();
        self.reset = true;
    }
    fn commit(&mut self, source: &mut String) {
        source.replace_range(self.range.clone(), &self.text);
        self.range.end = self.range.start + self.text.len();
        self.chars.end = self.chars.start + self.text.chars().count();
        self.total_chars = source.chars().count();
        self.revision = self.revision.wrapping_add(1);
    }
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        source: &mut String,
        enabled: bool,
    ) -> Option<String> {
        // Re-evaluate only after an actual text change. A large paste does not
        // silently switch modes or throw away its whole-document undo history.
        if !self.available && self.observed_len != source.len() {
            self.available = source.split('\n').any(|line| line.len() > SECTION_LIMIT);
        }
        self.observed_len = source.len();
        let mut error = None;
        if self.available {
            let old = self.focused;
            ui.horizontal_wrapped(|ui| {
                crate::controls::segments(
                    ui,
                    "document-text-mode",
                    &mut self.focused,
                    &[
                        (true, "Focused section", 128.0),
                        (false, "Whole JSON", 104.0),
                    ],
                );
                ui.push_id(("full-draft-copy", self.revision), |ui| {
                    crate::redis_value_editor::copy(
                        ui,
                        "full-json",
                        Some("Copy full JSON"),
                        true,
                        || source.clone(),
                    );
                });
            });
            if old != self.focused {
                if self.focused {
                    self.load(source, 0);
                }
                self.reset = true;
            }
            if self.focused {
                ui.weak(format!(
                    "Bytes {}–{} of {} · characters {}–{} of {}",
                    self.range.start + 1,
                    self.range.end,
                    source.len(),
                    self.chars.start + 1,
                    self.chars.end,
                    self.total_chars
                ));
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(self.range.start>0,egui::Button::new("Previous section").min_size(egui::vec2(0.0,crate::controls::BUTTON_HEIGHT))).clicked() {
                        self.load(source,self.range.start.saturating_sub(SECTION));
                    }
                    if ui.add_enabled(self.range.end<source.len(),egui::Button::new("Next section").min_size(egui::vec2(0.0,crate::controls::BUTTON_HEIGHT))).clicked() {
                        self.load(source,self.range.end);
                    }
                    ui.weak("Full draft retained").on_hover_text("Only this section is displayed. Apply validates and saves the complete document. Undo applies to the current section and resets when changing sections or mode. Use Whole JSON for whole-document undo and large pastes.");
                });
            } else {
                ui.weak("Whole document · very long lines can take longer to redraw");
            }
        }
        let focused = self.focused;
        let max = if focused {
            SECTION_LIMIT.min(
                crate::document_mutation::MAX_EDIT_BYTES
                    .saturating_sub(source.len() - self.text.len()),
            )
        } else {
            crate::document_mutation::MAX_EDIT_BYTES
        };
        let mut changed = false;
        let mut scroll = egui::ScrollArea::both()
            .id_salt("document-staged-json")
            .max_height((ui.available_height() - 100.0).max(60.0));
        if self.reset {
            scroll = scroll
                .vertical_scroll_offset(0.0)
                .horizontal_scroll_offset(0.0);
        }
        scroll.show(ui,|ui| {
            let id=ui.make_persistent_id("document-text-buffer");
            if self.reset {egui::text_edit::TextEditState::default().store(ui.ctx(),id);}
            let text=if focused {&mut self.text} else {&mut *source};
            let mut buffer=BoundedDraft{text,original:None,rejected:false,limit:max};
            let mut plain=|ui:&egui::Ui,text:&dyn egui::TextBuffer,width:f32| {
                let mut job=egui::text::LayoutJob::default();
                job.append(text.as_str(),0.0,egui::TextFormat{font_id:egui::FontId::monospace(14.0),line_height:Some(18.0),color:ui.visuals().text_color(),..Default::default()});
                job.wrap.max_width=width.max(1.0);
                ui.fonts_mut(|fonts|fonts.layout_job(job))
            };
            let edit=egui::TextEdit::multiline(&mut buffer).id(id).font(egui::TextStyle::Monospace).desired_width(f32::INFINITY).desired_rows(12).code_editor();
            let response=if focused {ui.add_enabled(enabled,edit.layouter(&mut plain))} else {ui.add_enabled(enabled,edit.layouter(&mut crate::redis_value_editor::layout))};
            #[cfg(test)] {self.editor_rect=response.rect;}
            changed=response.changed();
            if buffer.rejected {
                if let Some(original)=buffer.original.take(){*buffer.text=original;}
                changed=false;
                error=Some(if focused {"Paste/edit rejected: this section supports up to 64 KiB and the complete draft up to 256 KiB. Switch to Whole JSON for a larger paste. The previous text was preserved."}else{"Paste/edit rejected: document exceeds 256 KiB. The complete previous draft was preserved; nothing was truncated."}.into());
            }
        });
        self.reset = false;
        if changed {
            if focused {
                self.commit(source);
            } else {
                self.revision = self.revision.wrapping_add(1);
            }
        }
        error
    }
}
pub(crate) struct BoundedDraft<'a> {
    pub(crate) text: &'a mut String,
    pub(crate) original: Option<String>,
    pub(crate) rejected: bool,
    pub(crate) limit: usize,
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
    fn delete_char_range(&mut self, range: Range<usize>) {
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
#[cfg(test)]
mod tests {
    use super::*;
    use egui::TextBuffer;
    #[test]
    fn oversize_selection_paste_preserves_previous_text() {
        let mut text = "{\"name\":\"λ\"}".to_owned();
        let original = text.clone();
        let mut buffer = BoundedDraft {
            text: &mut text,
            original: None,
            rejected: false,
            limit: crate::document_mutation::MAX_EDIT_BYTES,
        };
        buffer.delete_char_range(0..original.chars().count());
        assert_eq!(
            buffer.insert_text(&"λ".repeat(crate::document_mutation::MAX_EDIT_BYTES), 0),
            0
        );
        assert!(buffer.rejected);
        if let Some(original) = buffer.original.take() {
            *buffer.text = original;
        }
        assert_eq!(text, original);
    }
    #[test]
    fn sections_preserve_every_byte_and_unicode_boundaries() {
        let mut source = format!("{{\"value\":\"{}\"}}", "λ🙂".repeat(30000));
        let original = source.clone();
        let mut editor = Editor::new(&source);
        assert!(editor.focused);
        let start = editor.range.start;
        let end = editor.range.end;
        editor.text.insert_str(7, "exact");
        editor.commit(&mut source);
        assert_eq!(&source[..start], &original[..start]);
        assert_eq!(&source[end + 5..], &original[end..]);
        editor.load(&source, editor.range.end);
        assert!(
            source.is_char_boundary(editor.range.start)
                && source.is_char_boundary(editor.range.end)
        );
        assert_eq!(editor.text, &source[editor.range.clone()]);
        let mut rebuilt = String::new();
        editor.load(&source, 0);
        loop {
            rebuilt.push_str(&editor.text);
            if editor.range.end == source.len() {
                break;
            }
            editor.load(&source, editor.range.end);
        }
        assert_eq!(rebuilt, source);
    }
    #[test]
    fn section_switch_resets_undo_and_copy_uses_complete_document() {
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        let mut source = format!("{{\n  \"value\": \"{}\"\n}}", "x".repeat(120000));
        let mut editor = Editor::new(&source);
        let mut time = 0.0;
        let mut frame = |editor: &mut Editor, source: &mut String, events| {
            time += 0.25;
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(600.0, 600.0),
                    )),
                    events,
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        editor.show(ui, source, true);
                    });
                },
            )
        };
        frame(&mut editor, &mut source, vec![]);
        let click = |pos| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let point = editor.input_point(true);
        frame(&mut editor, &mut source, click(point));
        frame(
            &mut editor,
            &mut source,
            vec![egui::Event::Paste("λ".into())],
        );
        assert!(source.contains('λ'));
        let with_paste = source.clone();
        frame(
            &mut editor,
            &mut source,
            vec![egui::Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
        );
        assert!(
            !source.contains('λ'),
            "Undo in the current section must restore the prior bytes"
        );
        frame(
            &mut editor,
            &mut source,
            vec![egui::Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers {
                    command: true,
                    shift: true,
                    ..Default::default()
                },
            }],
        );
        assert_eq!(source, with_paste, "Redo restores the same complete draft");
        editor.load(&source, editor.range.end);
        frame(&mut editor, &mut source, vec![]);
        let point = editor.input_point(false);
        frame(&mut editor, &mut source, click(point));
        let before_undo = source.clone();
        frame(
            &mut editor,
            &mut source,
            vec![egui::Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
        );
        assert_eq!(
            source, before_undo,
            "Undo from a previous section must not affect the new byte range"
        );
        let output = frame(&mut editor, &mut source, vec![]);
        let position = output
            .shapes
            .iter()
            .find_map(|shape| {
                if let egui::Shape::Text(text) = &shape.shape {
                    (text.galley.text() == "Copy full JSON")
                        .then_some(text.pos + text.galley.size() * 0.5)
                } else {
                    None
                }
            })
            .expect("full copy control");
        let copied = frame(&mut editor, &mut source, click(position));
        assert!(
            copied.platform_output.commands.iter().any(
                |command| matches!(command,egui::OutputCommand::CopyText(text) if text==&source)
            ),
            "Copy must include content outside the displayed section"
        );
    }
}
