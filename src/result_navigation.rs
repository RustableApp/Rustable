//! Focus-scoped keyboard navigation for bounded, virtualized result lists.
use eframe::egui;

#[derive(Default)]
pub(crate) struct Action {
    pub scroll_to: Option<usize>,
    pub inspect: bool,
}

/// Call before building rows. Only this result surface's focus owns these keys;
/// editors, filters and inspector text retain their normal editing behavior.
pub(crate) fn handle(
    ui: &egui::Ui,
    id: egui::Id,
    row_count: usize,
    selected: &mut Option<usize>,
) -> Action {
    if row_count == 0 || !ui.memory(|memory| memory.has_focus(id)) {
        return Action::default();
    }
    ui.input_mut(|input| {
        let mut action = Action::default();
        for key in [
            egui::Key::ArrowUp,
            egui::Key::ArrowDown,
            egui::Key::Home,
            egui::Key::End,
        ] {
            if !input.consume_key(egui::Modifiers::NONE, key) {
                continue;
            }
            let row = match key {
                egui::Key::Home => 0,
                egui::Key::End => row_count - 1,
                egui::Key::ArrowUp => selected.map_or(0, |row| row.saturating_sub(1)),
                _ => selected.map_or(0, |row| row.saturating_add(1)),
            }
            .min(row_count - 1);
            *selected = Some(row);
            action.scroll_to = Some(row);
        }
        if input.consume_key(egui::Modifiers::NONE, egui::Key::Enter) {
            let row = selected.unwrap_or(0).min(row_count - 1);
            *selected = Some(row);
            action.scroll_to = Some(row);
            action.inspect = true;
        }
        action
    })
}

/// Register the visible table region after rendering it. This adds a Tab stop
/// without stealing pointer events from rows, headers or resize handles.
pub(crate) fn register(ui: &egui::Ui, id: egui::Id, rect: egui::Rect, label: &str) {
    register_with_ring(ui, id, rect, label, true);
}

pub(crate) fn register_with_ring(
    ui: &egui::Ui,
    id: egui::Id,
    rect: egui::Rect,
    label: &str,
    ring: bool,
) {
    let rect = rect.intersect(ui.clip_rect());
    if !rect.is_positive() {
        return;
    }
    let response = ui.interact(rect, id, egui::Sense::focusable_noninteractive());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, ui.is_enabled(), label));
    if ring && response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            2.0,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Inside,
        );
    }
}

pub(crate) fn focus(ui: &egui::Ui, id: egui::Id) {
    ui.memory_mut(|memory| memory.request_focus(id));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_keys_are_focus_scoped_and_do_not_wrap() {
        let ctx = egui::Context::default();
        let id = egui::Id::new("results");
        let mut selected = Some(0);
        let run = |focus: egui::Id, key: egui::Key, selected: &mut Option<usize>| {
            ctx.memory_mut(|memory| memory.request_focus(focus));
            let mut action = Action::default();
            let input = egui::RawInput {
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = handle(ui, id, 3, selected);
                    register(ui, id, ui.max_rect(), "Results");
                    if focus != id {
                        ui.interact(
                            ui.max_rect(),
                            focus,
                            egui::Sense::focusable_noninteractive(),
                        );
                    }
                });
            });
            action
        };
        assert!(
            run(egui::Id::new("editor"), egui::Key::ArrowDown, &mut selected)
                .scroll_to
                .is_none()
        );
        assert_eq!(selected, Some(0));
        assert_eq!(
            run(id, egui::Key::ArrowUp, &mut selected).scroll_to,
            Some(0)
        );
        assert_eq!(run(id, egui::Key::End, &mut selected).scroll_to, Some(2));
        assert_eq!(
            run(id, egui::Key::ArrowDown, &mut selected).scroll_to,
            Some(2)
        );
        assert!(run(id, egui::Key::Enter, &mut selected).inspect);
    }
}
