//! Shared bounded JSON/Tree presentation. No source parsing runs during rendering.
use crate::json_inspector::{Model, Output, ViewState, Worker};
use eframe::egui;
use std::sync::Arc;

#[derive(Default)]
pub struct Inspector {
    source: Option<Arc<str>>,
    worker: Option<Worker>,
    generation: u64,
    tree: bool,
    reset_raw_scroll: bool,
    preparing: bool,
    searching: bool,
    searched: bool,
    model: Option<Arc<Model>>,
    state: Option<ViewState>,
    selected: Option<usize>,
    path: Option<Result<String, String>>,
    search: String,
    matches: Vec<usize>,
    match_index: usize,
    matches_limited: bool,
    scroll_to: Option<usize>,
    error: Option<String>,
}
impl Inspector {
    #[cfg(any(test, feature = "qa"))]
    pub fn select_tree(&mut self) {
        self.tree = true;
    }

    pub fn clear(&mut self) {
        let worker = self.worker.take();
        if let Some(worker) = &worker {
            worker.cancel();
        }
        *self = Self {
            worker,
            tree: self.tree,
            ..Self::default()
        };
    }

    pub fn is_tree(&self) -> bool {
        self.tree
    }
    fn select(&mut self, node: usize) {
        if self.selected != Some(node) {
            self.selected = Some(node);
            self.path = self.model.as_ref().map(|model| model.copy_path(node));
        }
    }
    fn receive(&mut self) {
        let Some(reply) = self.worker.as_ref().and_then(Worker::poll) else {
            return;
        };
        if reply.generation != self.generation {
            return;
        }
        match reply.output {
            Output::Prepared(result) => {
                self.preparing = false;
                match result {
                    Ok(model) => {
                        self.state = Some(ViewState::new(&model));
                        self.model = Some(model);
                        self.select(0);
                        self.scroll_to = Some(0);
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            Output::Found(result) => {
                self.searching = false;
                match result {
                    Ok(matches) => {
                        self.matches = matches.nodes;
                        self.matches_limited = matches.limited;
                        self.match_index = 0;
                        self.reveal_match();
                    }
                    Err(error) => self.error = Some(error),
                }
            }
        }
    }
    fn reveal_match(&mut self) {
        if let Some(&node) = self.matches.get(self.match_index) {
            if let (Some(model), Some(state)) = (&self.model, &mut self.state) {
                self.scroll_to = state.reveal(model, node);
            }
            self.select(node);
        }
    }
    pub fn show(&mut self, ui: &mut egui::Ui, source: Arc<str>) {
        if !self
            .source
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, &source))
        {
            if let Some(worker) = &self.worker {
                worker.cancel();
            }
            self.source = Some(source.clone());
            self.reset_raw_scroll = true;
            self.model = None;
            self.state = None;
            self.selected = None;
            self.path = None;
            self.matches.clear();
            self.search.clear();
            self.preparing = false;
            self.searching = false;
            self.error = None;
            self.scroll_to = None;
            self.matches_limited = false;
            self.searched = false;
        }
        self.receive();
        ui.horizontal(|ui| {
            ui.strong("Value");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                crate::controls::segments(ui, "document-json-format", &mut self.tree, &[(false, "JSON", 52.0), (true, "Tree", 48.0)]);
            });
        }).response.on_hover_text("JSON shows exact text (whitespace may be formatted). Tree expands nested fields and supports exact value and JSON Pointer copying.");
        if !self.tree {
            self.raw(ui, &source);
            return;
        }
        if self.model.is_none() && !self.preparing && self.error.is_none() {
            let worker = self.worker.get_or_insert_with(|| {
                let ctx = ui.ctx().clone();
                Worker::new(move || ctx.request_repaint())
            });
            self.generation = worker.prepare(source);
            self.preparing = true;
        }
        if self.preparing {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.weak("Preparing document tree…");
            });
            return;
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let Some(model) = self.model.clone() else {
            ui.weak("JSON text remains available.");
            return;
        };
        self.search_controls(ui, &model);
        if model.limited {
            ui.weak("Partial tree: node, depth or display limit reached. Copy JSON retains the complete document.");
        }
        self.copy_controls(ui, &model);
        self.rows(ui, &model);
    }
    fn raw(&mut self, ui: &mut egui::Ui, source: &str) {
        let end = source.floor_char_boundary(source.len().min(64 * 1024));
        if end < source.len() {
            ui.weak("Preview limited to 64 KiB. Copy JSON includes the whole document.");
        }
        let mut displayed = &source[..end];
        let mut scroll = egui::ScrollArea::both()
            .id_salt("json-inspector-text")
            .auto_shrink([false, false]);
        if std::mem::take(&mut self.reset_raw_scroll) {
            scroll = scroll
                .vertical_scroll_offset(0.0)
                .horizontal_scroll_offset(0.0);
        }
        scroll.show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut displayed)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY)
                    .desired_rows(12)
                    .code_editor()
                    .layouter(&mut crate::redis_value_editor::layout),
            );
        });
    }
    fn search_controls(&mut self, ui: &mut egui::Ui, model: &Arc<Model>) {
        let mut find = false;
        ui.horizontal(|ui| {
            let response = ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Find field or JSON text").char_limit(256).desired_width((ui.available_width() - 65.0).max(70.0)))
                .on_hover_text("Search retained field names and scalar JSON text, including escape sequences. ASCII case-insensitive. Press Enter or Find; no server request.");
            if response.changed() {
                if self.searching && let Some(worker) = &self.worker { worker.cancel(); }
                self.searching = false; self.searched = false; self.matches.clear();
            }
            find = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            find |= ui.add_enabled(!self.searching, egui::Button::new("Find").min_size(egui::vec2(50.0, crate::controls::BUTTON_HEIGHT))).clicked();
        });
        if find {
            self.matches.clear();
            self.matches_limited = false;
            self.error = None;
            self.searched = true;
            if let Some(worker) = &self.worker {
                self.generation = worker.search(model.clone(), self.search.clone());
                self.searching = true;
            }
        }
        ui.horizontal(|ui| {
            if self.searching {
                ui.spinner();
                ui.weak("Searching document…");
            } else if !self.matches.is_empty() {
                if crate::redis_value_editor::icon(ui, "chevron-up", "Previous match", true)
                    .clicked()
                {
                    self.match_index =
                        (self.match_index + self.matches.len() - 1) % self.matches.len();
                    self.reveal_match();
                }
                if crate::redis_value_editor::icon(ui, "chevron-down", "Next match", true).clicked()
                {
                    self.match_index = (self.match_index + 1) % self.matches.len();
                    self.reveal_match();
                }
                ui.weak(format!(
                    "{} / {}{}",
                    self.match_index + 1,
                    self.matches.len(),
                    if self.matches_limited {
                        " · limited search"
                    } else {
                        ""
                    }
                ));
            } else if !self.search.is_empty() {
                ui.weak(if self.searched {
                    if self.matches_limited {
                        "No matches in retained tree"
                    } else {
                        "No matching fields or values"
                    }
                } else {
                    "Press Find to search"
                });
            }
        });
    }
    fn copy_controls(&self, ui: &mut egui::Ui, model: &Model) {
        ui.horizontal_wrapped(|ui| {
            let value = self.selected.and_then(|node| model.value(node));
            ui.push_id(("json-node-copy", self.generation, self.selected), |ui| {
                crate::redis_value_editor::copy(
                    ui,
                    "value",
                    Some("Copy value"),
                    value.is_some(),
                    || value.unwrap_or_default().to_owned(),
                )
                .on_hover_text("Copy exact JSON value; strings include their quotes");
                let path = self.path.as_ref().and_then(|path| path.as_ref().ok());
                crate::redis_value_editor::copy(
                    ui,
                    "path",
                    Some("Copy path"),
                    path.is_some(),
                    || path.cloned().unwrap_or_default(),
                )
                .on_hover_text(
                    self.path
                        .as_ref()
                        .and_then(|path| path.as_ref().err())
                        .map_or("Copy RFC 6901 JSON Pointer (root is empty)", String::as_str),
                )
                .on_disabled_hover_text(
                    self.path
                        .as_ref()
                        .and_then(|path| path.as_ref().err())
                        .map_or("Select a field to copy its JSON Pointer", String::as_str),
                );
            });
        });
    }
    fn rows(&mut self, ui: &mut egui::Ui, model: &Model) {
        if ui.available_height() < 58.0 {
            ui.weak("Enlarge the inspector to browse tree rows.");
            return;
        }
        let Some(state) = self.state.as_mut() else {
            return;
        };
        let mut selected_row = self.selected.and_then(|node| state.row(node));
        let focus_id = ui.make_persistent_id("json-tree-focus");
        let action = crate::result_navigation::handle(
            ui,
            focus_id,
            state.visible().len(),
            &mut selected_row,
        );
        let mut select = selected_row.and_then(|row| state.visible().get(row).copied());
        let mut toggle = if action.inspect { select } else { None };
        if let Some(row) = action.scroll_to {
            self.scroll_to = Some(row);
        }
        if ui.memory(|memory| memory.has_focus(focus_id))
            && let Some(node) = select
        {
            if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft))
            {
                if state.expanded(node) {
                    toggle = Some(node);
                } else if let Some(parent) = model.nodes[node].parent {
                    select = Some(parent);
                    self.scroll_to = state.reveal(model, parent);
                }
            }
            if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight))
                && model.nodes[node].kind.container()
            {
                if !state.expanded(node) {
                    toggle = Some(node);
                } else if model.nodes[node].subtree_end > node + 1 {
                    select = Some(node + 1);
                    self.scroll_to = state.reveal(model, node + 1);
                }
            }
        }
        let mut clicked = false;
        crate::controls::table_surface(ui, |ui| {
            let start = ui.next_widget_position();
            let width = ui.available_width();
            let height = ((ui.available_height() - 30.0) / 28.0).floor().max(0.0) * 28.0;
            crate::controls::table_header_background(ui, 30.0);
            let mut table = egui_extras::TableBuilder::new(ui)
                .id_salt("json-tree-rows")
                .striped(true)
                .sense(egui::Sense::CLICK)
                .resizable(true)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(
                    egui_extras::Column::initial((width * 0.45).max(100.0))
                        .range(70.0..=600.0)
                        .clip(true),
                )
                .column(egui_extras::Column::remainder().at_least(70.0).clip(true))
                .min_scrolled_height(0.0)
                .max_scroll_height(height);
            if let Some(row) = self.scroll_to.take() {
                table = table.scroll_to_row(row, None);
            }
            table
                .header(30.0, |mut row| {
                    row.col(|ui| crate::controls::table_header(ui, "Field"));
                    row.col(|ui| crate::controls::table_header(ui, "Value"));
                })
                .body(|body| {
                    body.rows(28.0, state.visible().len(), |mut row| {
                        let id = state.visible()[row.index()];
                        let node = &model.nodes[id];
                        row.set_selected(select == Some(id));
                        row.col(|ui| {
                            ui.add_space(
                                ((node.depth.min(12) * 12) as f32)
                                    .min((ui.available_width() - 80.0).max(0.0)),
                            );
                            if node.kind.container() {
                                let hint = if state.expanded(id) {
                                    "Collapse field"
                                } else {
                                    "Expand field"
                                };
                                let response = crate::icons::button(
                                    ui,
                                    if state.expanded(id) {
                                        "chevron-down"
                                    } else {
                                        "chevron-right"
                                    },
                                    egui::vec2(18.0, 22.0),
                                    false,
                                )
                                .on_hover_text(hint);
                                response.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::Button,
                                        ui.is_enabled(),
                                        format!("{hint} {}", node.label),
                                    )
                                });
                                if response.clicked() {
                                    toggle = Some(id);
                                    select = Some(id);
                                    clicked = true;
                                }
                            } else {
                                ui.add_space(18.0);
                            }
                            let font = egui::TextStyle::Monospace.resolve(ui.style());
                            let shown =
                                crate::bidi_text::fit(ui, &node.label, &font, ui.available_width());
                            let response = ui.add(
                                egui::Label::new(egui::RichText::new(shown).monospace())
                                    .truncate()
                                    .selectable(false),
                            );
                            crate::bidi_text::hover(response, &node.label);
                        });
                        row.col(|ui| {
                            let font = egui::TextStyle::Monospace.resolve(ui.style());
                            let shown = crate::bidi_text::fit(
                                ui,
                                &node.summary,
                                &font,
                                ui.available_width(),
                            );
                            let response = ui.add(
                                egui::Label::new(egui::RichText::new(shown).monospace())
                                    .truncate()
                                    .selectable(false),
                            );
                            let full = format!("{:?} · {}", node.kind, node.summary);
                            crate::bidi_text::hover(response, &full);
                        });
                        if row.response().clicked() {
                            select = Some(id);
                            clicked = true;
                        }
                    })
                });
            let rect =
                egui::Rect::from_min_max(start, egui::pos2(start.x + width, ui.cursor().min.y));
            crate::result_navigation::register(
                ui,
                focus_id,
                rect,
                "JSON tree. Up and Down select; Left collapses; Right expands; Enter toggles.",
            );
            if clicked {
                crate::result_navigation::focus(ui, focus_id);
            }
        });
        if let Some(node) = toggle {
            state.toggle(model, node);
        }
        if let Some(node) = select {
            self.select(node);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    fn prepared(source: Arc<str>) -> Inspector {
        let model = crate::json_inspector::prepare(source.clone(), || false).unwrap();
        let mut inspector = Inspector {
            source: Some(source),
            tree: true,
            state: Some(ViewState::new(&model)),
            model: Some(model),
            ..Default::default()
        };
        inspector.select(0);
        inspector
    }
    fn frame(
        ctx: &egui::Context,
        inspector: &mut Inspector,
        source: &Arc<str>,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        frame_at(ctx, inspector, source, events, egui::vec2(600.0, 560.0))
    }
    fn frame_at(
        ctx: &egui::Context,
        inspector: &mut Inspector,
        source: &Arc<str>,
        events: Vec<egui::Event>,
        size: egui::Vec2,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| inspector.show(ui, source.clone()));
            },
        )
    }
    fn find_text(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Pos2> {
        fn find(shape: &egui::epaint::Shape, text: &str) -> Option<egui::Pos2> {
            match shape {
                egui::epaint::Shape::Text(shape) if shape.galley.text() == text => {
                    Some(shape.pos + shape.galley.size() * 0.5)
                }
                egui::epaint::Shape::Vec(shapes) => {
                    shapes.iter().find_map(|shape| find(shape, text))
                }
                _ => None,
            }
        }
        shapes.iter().find_map(|shape| find(&shape.shape, text))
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
    fn key(key: egui::Key) -> Vec<egui::Event> {
        vec![egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]
    }
    #[test]
    fn rtl_tree_shows_joined_labels_but_copies_original_json() {
        let ctx = egui::Context::default();
        let source: Arc<str> = Arc::from(r#"{"نام":"سلام 👩‍💻"}"#);
        let mut inspector = prepared(source.clone());
        frame(&ctx, &mut inspector, &source, vec![]);
        let output = frame(&ctx, &mut inspector, &source, vec![]);
        let label = crate::bidi_text::display(r#""نام""#);
        let field = find_text(&output.shapes, &label).expect("joined field");
        frame(&ctx, &mut inspector, &source, click(field));
        let output = frame(&ctx, &mut inspector, &source, vec![]);
        let copy = find_text(&output.shapes, "Copy value").unwrap();
        let output = frame(&ctx, &mut inspector, &source, click(copy));
        assert!(output.platform_output.commands.iter().any(|command|
            matches!(command, egui::OutputCommand::CopyText(text) if text == r#""سلام 👩‍💻""#)));
        assert_eq!(inspector.path.as_ref().unwrap().as_ref().unwrap(), "/نام");
    }

    #[test]
    fn tree_selection_keyboard_and_copy_preserve_exact_value() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        let source: Arc<str> =
            Arc::from(r#"{"branch":{"precise":18446744073709551616123456789},"empty":[]}"#);
        let mut inspector = prepared(source.clone());
        frame(&ctx, &mut inspector, &source, vec![]);
        let output = frame(&ctx, &mut inspector, &source, vec![]);
        let field = find_text(&output.shapes, "\"branch\"").expect("visible field");
        frame(&ctx, &mut inspector, &source, click(field));
        assert_eq!(inspector.selected, Some(1));
        frame(&ctx, &mut inspector, &source, key(egui::Key::ArrowRight));
        assert!(inspector.state.as_ref().unwrap().expanded(1));
        frame(&ctx, &mut inspector, &source, key(egui::Key::ArrowDown));
        assert_eq!(inspector.selected, Some(2));
        let output = frame(&ctx, &mut inspector, &source, vec![]);
        let copy = find_text(&output.shapes, "Copy value").expect("copy action");
        let output = frame(&ctx, &mut inspector, &source, click(copy));
        assert!(output.platform_output.commands.iter().any(|command| matches!(command, egui::OutputCommand::CopyText(text) if text == "18446744073709551616123456789")));
        assert_eq!(
            inspector.path.as_ref().unwrap().as_ref().unwrap(),
            "/branch/precise"
        );
        // A new source clears stale model/selection; JSON mode avoids any preparation job.
        inspector.tree = false;
        let other: Arc<str> = Arc::from("{\"other\":null}");
        frame(&ctx, &mut inspector, &other, vec![]);
        assert!(inspector.model.is_none() && inspector.selected.is_none() && !inspector.preparing);
    }
    #[test]
    fn switching_modes_reuses_model_and_new_source_reveals_root() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        let source: Arc<str> = Arc::from("{\"branch\":{\"x\":1}}");
        let mut inspector = prepared(source.clone());
        inspector
            .state
            .as_mut()
            .unwrap()
            .toggle(inspector.model.as_ref().unwrap(), 1);
        let retained = inspector.model.as_ref().unwrap().clone();
        inspector.tree = false;
        frame(&ctx, &mut inspector, &source, vec![]);
        inspector.tree = true;
        frame(&ctx, &mut inspector, &source, vec![]);
        assert!(Arc::ptr_eq(inspector.model.as_ref().unwrap(), &retained));
        assert!(inspector.state.as_ref().unwrap().expanded(1));
        let replacement: Arc<str> = Arc::from("{\"replacement\":[]}");
        frame(&ctx, &mut inspector, &replacement, vec![]);
        assert!(inspector.model.is_none());
        let deadline = Instant::now() + std::time::Duration::from_secs(3);
        while inspector.model.is_none() {
            inspector.receive();
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(inspector.selected, Some(0));
        assert_eq!(inspector.scroll_to, Some(0));
        assert!(Arc::ptr_eq(
            &inspector.model.as_ref().unwrap().source,
            &replacement
        ));
    }
    #[test]
    fn clear_releases_selected_source_and_reuses_worker() {
        let source: Arc<str> = Arc::from("{\"x\":1}");
        let mut inspector = prepared(source.clone());
        inspector.worker = Some(Worker::new(|| {}));
        inspector.search = "x".into();
        inspector.matches.push(1);
        inspector.clear();
        assert_eq!(Arc::strong_count(&source), 1);
        assert!(inspector.tree && inspector.worker.is_some());
        assert!(
            inspector.source.is_none() && inspector.model.is_none() && inspector.state.is_none()
        );
        assert!(inspector.search.is_empty() && inspector.matches.is_empty());
        assert!(!inspector.preparing && !inspector.searching);
    }
    #[test]
    fn tree_rows_are_virtualized_and_json_default_is_idle() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        let source: Arc<str> = Arc::from(format!(
            "[{}]",
            vec!["12345678901234567890123456789"; 8000].join(",")
        ));
        let mut inspector = Inspector::default();
        frame(&ctx, &mut inspector, &source, vec![]);
        assert!(inspector.worker.is_none());
        inspector = prepared(source.clone());
        let output = frame(&ctx, &mut inspector, &source, vec![]);
        assert!(
            output.shapes.len() < 800,
            "{} shapes for bounded visible rows",
            output.shapes.len()
        );
        assert!(inspector.state.as_ref().unwrap().visible().len() > 1000);
    }
    #[test]
    fn narrow_tree_controls_fit_and_rows_remain_bounded() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        let source: Arc<str> = Arc::from(format!("[{}]", vec!["1"; 9000].join(",")));
        let mut inspector = prepared(source.clone());
        assert!(inspector.model.as_ref().unwrap().limited);
        for _ in 0..3 {
            let output = frame_at(
                &ctx,
                &mut inspector,
                &source,
                vec![],
                egui::vec2(300.0, 260.0),
            );
            for label in ["JSON", "Tree", "Find", "Copy value", "Copy path"] {
                let center =
                    find_text(&output.shapes, label).unwrap_or_else(|| panic!("missing {label}"));
                assert!(
                    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 260.0))
                        .contains(center),
                    "{label}: {center:?}"
                );
            }
            fn check(shape: &egui::epaint::Shape, clip: egui::Rect) {
                match shape {
                    egui::epaint::Shape::Text(text)
                        if ["JSON", "Tree", "Find", "Copy value", "Copy path"]
                            .contains(&text.galley.text()) =>
                    {
                        let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                        assert!(
                            clip.contains_rect(rect),
                            "control clipped: {} {rect:?} {clip:?}",
                            text.galley.text()
                        );
                    }
                    egui::epaint::Shape::Vec(shapes) => {
                        for shape in shapes {
                            check(shape, clip);
                        }
                    }
                    _ => (),
                }
            }
            for shape in &output.shapes {
                check(&shape.shape, shape.clip_rect);
            }
            assert!(output.shapes.len() < 800);
        }
    }
    #[test]
    #[ignore = "release-mode JSON tree workload; run without competing builds or benchmarks"]
    fn bounded_tree_ui_workload() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        let source: Arc<str> = Arc::from(format!(
            "[{}]",
            vec![r#"{"name":"Document","nested":{"precise":1.234567890123456789e400}}"#; 2500]
                .join(",")
        ));
        let mut inspector = prepared(source.clone());
        let mut timings = Vec::new();
        for index in 0..240 {
            let start = Instant::now();
            if index % 20 == 0 {
                inspector
                    .state
                    .as_mut()
                    .unwrap()
                    .toggle(inspector.model.as_ref().unwrap(), 1);
            }
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(600.0, 560.0),
                    )),
                    time: Some(index as f64 / 120.0 + if index >= 140 { 30.0 } else { 0.0 }),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| inspector.show(ui, source.clone()));
                },
            );
            let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            if index == 0 || index == 140 {
                eprintln!("Tree frame {index}: {elapsed:.6}ms");
            }
            if index >= 40 {
                timings.push(elapsed);
            }
        }
        timings.sort_by(f64::total_cmp);
        eprintln!(
            "JSON tree600x560 warmups40 samples200 p50={:.3}ms p95={:.3}ms p99={:.3}ms max={:.3}ms",
            timings[100], timings[190], timings[198], timings[199]
        );
        crate::ui_benchmark::report("documents/tree-fold/600x560", &timings);
    }
}
