//! Searchable product picker. Only the connection factory decides availability.
use crate::connector_catalog::{Connector, Family};
use eframe::egui;

pub struct Picker {
    pub search: String,
    pub selected: Connector,
    focus_search: bool,
}
impl Default for Picker {
    fn default() -> Self {
        Self {
            search: String::new(),
            selected: Connector::Postgres,
            focus_search: true,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Cancel,
    Create(Connector),
}

impl Picker {
    /// `unavailable` returns a user-facing reason, or None for an implemented connection.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        unavailable: impl Fn(Connector) -> Option<&'static str>,
    ) -> Option<Action> {
        egui_extras::install_image_loaders(ctx);
        let mut action = None;
        let (previous, next, create) = ctx.input_mut(|input| {
            (
                input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                input.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            )
        });
        let modal = egui::Modal::new(egui::Id::new("connector-catalog-picker"))
            .frame(
                egui::Frame::popup(&ctx.style())
                    .inner_margin(16)
                    .corner_radius(12),
            )
            .show(ctx, |ui| {
                ui.set_width((ctx.content_rect().width() - 64.0).clamp(240.0, 760.0));
                crate::controls::rounded_action_buttons(ui);
                ui.heading("New connection");
                ui.add_space(8.0);
                let search = ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .char_limit(128)
                        .hint_text("Search databases…")
                        .desired_width(f32::INFINITY),
                );
                if self.focus_search {
                    search.request_focus();
                    self.focus_search = false;
                }
                ui.add_space(8.0);
                let query = self.search.trim().to_lowercase();
                let filtered: Vec<_> = Family::ALL
                    .into_iter()
                    .flat_map(|family| {
                        Connector::ALL
                            .into_iter()
                            .filter(move |engine| engine.metadata().family == family)
                    })
                    .filter(|engine| engine.matches(&query))
                    .collect();
                if !filtered.contains(&self.selected)
                    && let Some(first) = filtered.first()
                {
                    self.selected = *first;
                }
                if let Some(index) = filtered.iter().position(|engine| *engine == self.selected) {
                    let index = if next {
                        (index + 1).min(filtered.len() - 1)
                    } else if previous {
                        index.saturating_sub(1)
                    } else {
                        index
                    };
                    self.selected = filtered[index];
                }
                let reveal = previous || next || search.changed();
                egui::ScrollArea::vertical()
                    .id_salt("connector-catalog-list")
                    .max_height((ctx.content_rect().height() - 250.0).clamp(100.0, 420.0))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if filtered.is_empty() {
                            ui.add_space(12.0);
                            ui.strong("No matching databases");
                            ui.weak("Try a product name, such as PostgreSQL or MongoDB.");
                        }
                        for family in Family::ALL {
                            if !filtered.iter().any(|c| c.metadata().family == family) {
                                continue;
                            }
                            ui.add_space(8.0);
                            ui.weak(family.label());
                            ui.add_space(4.0);
                            // Fixed catalog of 24 products: bounded rendering, no IO or live catalog scan.
                            let columns =
                                ((ui.available_width() + 8.0) / 220.0).floor().max(1.0) as usize;
                            let width = ((ui.available_width() - 8.0 * (columns - 1) as f32)
                                / columns as f32)
                                .max(120.0);
                            let engines: Vec<_> = filtered
                                .iter()
                                .copied()
                                .filter(|c| c.metadata().family == family)
                                .collect();
                            for row in engines.chunks(columns) {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    for &engine in row {
                                        let reason = unavailable(engine);
                                        let response = tile(
                                            ui,
                                            engine,
                                            width,
                                            self.selected == engine,
                                            reason,
                                        );
                                        if reveal && self.selected == engine {
                                            response.scroll_to_me(Some(egui::Align::Center));
                                        }
                                        if response.clicked() {
                                            self.selected = engine;
                                        }
                                    }
                                });
                                ui.add_space(4.0);
                            }
                        }
                    });
                ui.add_space(8.0);
                ui.separator();
                let selected_visible = filtered.contains(&self.selected);
                let reason = unavailable(self.selected);
                if selected_visible {
                    ui.label(self.selected.metadata().description);
                    ui.weak(
                        reason
                            .or(self.selected.preview_note())
                            .unwrap_or(self.selected.metadata().workspace.label()),
                    );
                } else {
                    ui.label("Choose a matching database to continue.");
                    ui.weak("Change or clear the search above.");
                }
                if create && selected_visible && reason.is_none() {
                    action = Some(Action::Create(self.selected));
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::Button::new("Cancel")
                                .min_size(egui::vec2(80.0, crate::controls::BUTTON_HEIGHT)),
                        )
                        .clicked()
                    {
                        action = Some(Action::Cancel);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let button = crate::controls::primary_button(ui, "Create connection")
                            .min_size(egui::vec2(128.0, crate::controls::BUTTON_HEIGHT));
                        let response = ui.add_enabled(selected_visible && reason.is_none(), button);
                        if response.clicked() {
                            action = Some(Action::Create(self.selected));
                        }
                        if let Some(reason) = reason {
                            response.on_disabled_hover_text(reason);
                        }
                    });
                });
            });
        action.or_else(|| modal.should_close().then_some(Action::Cancel))
    }
}

fn tile(
    ui: &mut egui::Ui,
    engine: Connector,
    width: f32,
    selected: bool,
    unavailable: Option<&str>,
) -> egui::Response {
    let metadata = engine.metadata();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 58.0), egui::Sense::click());
    let visuals = ui.style().interact_selectable(&response, selected);
    let (fill, foreground, stroke) = if selected {
        (
            ui.visuals().selection.bg_fill,
            ui.visuals().selection.stroke.color,
            ui.visuals().selection.stroke,
        )
    } else {
        (
            visuals.weak_bg_fill,
            visuals.fg_stroke.color,
            visuals.bg_stroke,
        )
    };
    ui.painter()
        .rect(rect, 7.0, fill, stroke, egui::StrokeKind::Inside);
    let icon_center = egui::pos2(rect.left() + 25.0, rect.center().y);
    ui.painter()
        .circle_filled(icon_center, 18.0, egui::Color32::from_rgb(244, 241, 234));
    engine.paint_logo(
        ui,
        egui::Rect::from_center_size(icon_center, egui::vec2(28.0, 28.0)),
    );
    let text_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 48.0, rect.top() + 9.0),
        rect.right_bottom() - egui::vec2(8.0, 8.0),
    );
    let painter = ui
        .painter()
        .with_clip_rect(text_rect.intersect(ui.clip_rect()));
    painter.text(
        text_rect.left_top(),
        egui::Align2::LEFT_TOP,
        metadata.name,
        egui::FontId::proportional(13.0),
        foreground,
    );
    painter.text(
        text_rect.left_top() + egui::vec2(0.0, 21.0),
        egui::Align2::LEFT_TOP,
        if unavailable.is_some() {
            "Unavailable in this build"
        } else if engine.preview_note().is_some() {
            "Preview · SQL editor"
        } else {
            metadata.workspace.label()
        },
        egui::FontId::proportional(11.0),
        if selected {
            foreground
        } else {
            ui.visuals().weak_text_color()
        },
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            selected,
            metadata.name,
        )
    });
    let port = metadata
        .default_port
        .map(|port| format!(" · Default port {port}"))
        .unwrap_or_default();
    response.on_hover_text(format!(
        "{}\n{}\n{}{}{}",
        metadata.name,
        unavailable.unwrap_or(metadata.description),
        metadata.authentication.label(),
        port,
        engine
            .preview_note()
            .map(|note| format!("\n{note}"))
            .unwrap_or_default()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_and_keyboard_create_only_a_visible_available_selection() {
        let ctx = egui::Context::default();
        let mut picker = Picker {
            search: "redis".into(),
            ..Default::default()
        };
        let render = |picker: &mut Picker, unavailable: bool| {
            let mut action = None;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(760.0, 760.0),
                    )),
                    events: vec![egui::Event::Key {
                        key: egui::Key::Enter,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                },
                |ctx| {
                    action = picker.show(ctx, |_| unavailable.then_some("Unavailable"));
                },
            );
            action
        };
        assert_eq!(
            render(&mut picker, false),
            Some(Action::Create(Connector::Redis))
        );
        picker.search = "no-such-engine".into();
        assert_eq!(render(&mut picker, false), None);
        picker.search = "oracle".into();
        assert_eq!(render(&mut picker, true), None);
        assert_eq!(picker.selected, Connector::Oracle);
    }
    #[test]
    #[ignore = "release-mode CPU layout/tessellation workload for connector search and keyboard navigation"]
    fn connector_picker_frame_benchmark() {
        for width in [500.0, 760.0] {
            let ctx = egui::Context::default();
            let mut picker = Picker::default();
            let mut samples = Vec::with_capacity(160);
            for frame in 0..180 {
                if frame % 30 == 0 {
                    picker.search = match frame {
                        60 => "redis",
                        90 => "no-such-engine",
                        _ => "",
                    }
                    .into();
                }
                let events = if frame == 30 {
                    vec![egui::Event::Paste("x".repeat(4096))]
                } else if frame % 5 == 0 || frame == 100 {
                    vec![egui::Event::Key {
                        key: egui::Key::ArrowDown,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }]
                } else {
                    vec![]
                };
                let start = std::time::Instant::now();
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 760.0),
                        )),
                        time: Some(frame as f64 / 120.0 + if frame >= 100 { 30.0 } else { 0.0 }),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        picker.show(ctx, |_| None);
                    },
                );
                let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                if frame == 0 || frame == 30 || frame == 100 {
                    eprintln!("Picker {width}px frame {frame}: {elapsed:.6}ms");
                }
                if frame == 30 {
                    assert_eq!(
                        picker.search.chars().count(),
                        128,
                        "Actual paste must honor the search input limit"
                    );
                }
                if frame >= 20 {
                    samples.push(elapsed);
                }
            }
            samples.sort_by(f64::total_cmp);
            crate::ui_benchmark::report(&format!("connectors/picker/{width}"), &samples);
        }
    }
    #[test]
    fn unsupported_selection_cannot_create_a_profile() {
        let ctx = egui::Context::default();
        let mut picker = Picker {
            selected: Connector::Oracle,
            ..Default::default()
        };
        for _ in 0..3 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 640.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    assert_eq!(
                        picker.show(ctx, |_| Some("Driver is not available in this build.")),
                        None
                    );
                },
            );
        }
    }
}
