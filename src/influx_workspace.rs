//! Explicit, generated time-range reads; no arbitrary Flux writes execute here.
use crate::{
    influx_backend as db,
    influx_connection::{Credentials, Settings, Version},
};
use eframe::egui;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
enum Job {
    Catalog,
    Read(db::Query),
}
enum Output {
    Catalog(db::Catalog),
    Data(db::Data),
}
struct Worker {
    sender: mpsc::SyncSender<(Job, Arc<AtomicBool>)>,
    receiver: mpsc::Receiver<Result<Output, db::Error>>,
}
impl Worker {
    fn spawn(settings: Settings, credentials: Credentials, ctx: egui::Context) -> Self {
        let (sender, jobs) = mpsc::sync_channel::<(Job, Arc<AtomicBool>)>(1);
        let (replies, receiver) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let session = db::Session::connect(settings, credentials);
            while let Ok((job, cancel)) = jobs.recv() {
                let result = match &session {
                    Err(e) => Err(e.clone()),
                    Ok(s) => match job {
                        Job::Catalog => s.catalog(&cancel).map(Output::Catalog),
                        Job::Read(q) => s.query(&q, &cancel).map(Output::Data),
                    },
                };
                if replies.send(result).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Self { sender, receiver }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum ResultView {
    Table,
    Chart,
    Both,
}
pub(crate) struct Workspace {
    worker: Option<Worker>,
    reconnect: Option<(Settings, Credentials)>,
    pub connected: bool,
    settings: Settings,
    pending: Option<Arc<AtomicBool>>,
    catalog: db::Catalog,
    search: String,
    visible: Vec<usize>,
    measurement: String,
    start: String,
    stop: String,
    data: db::Data,
    has_results: bool,
    error: Option<String>,
    series: usize,
    show_query: bool,
    result_view: ResultView,
}
impl Drop for Workspace {
    fn drop(&mut self) {
        if let Some(cancel) = &self.pending {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}
impl Workspace {
    pub fn new(settings: Settings, credentials: Credentials, ctx: egui::Context) -> Self {
        let restart = (settings.clone(), credentials.clone());
        let worker = Worker::spawn(settings.clone(), credentials, ctx);
        let mut this = Self::empty(settings);
        this.worker = Some(worker);
        this.reconnect = Some(restart);
        this.submit(Job::Catalog);
        this
    }
    fn empty(settings: Settings) -> Self {
        let now = chrono::Utc::now();
        Self {
            worker: None,
            reconnect: None,
            connected: false,
            settings,
            pending: None,
            catalog: Default::default(),
            search: String::new(),
            visible: vec![],
            measurement: String::new(),
            start: (now - chrono::Duration::hours(1))
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            stop: now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            data: Default::default(),
            has_results: false,
            error: None,
            series: 0,
            show_query: false,
            result_view: ResultView::Both,
        }
    }
    fn reconnect(&mut self, ctx: &egui::Context) {
        if self.busy() {
            return;
        }
        let Some((settings, credentials)) = &self.reconnect else {
            return;
        };
        self.worker = Some(Worker::spawn(
            settings.clone(),
            credentials.clone(),
            ctx.clone(),
        ));
        self.connected = false;
        self.error = None;
        self.submit(Job::Catalog);
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    fn submit(&mut self, job: Job) {
        if self.busy() {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.sender.try_send((job, cancel.clone())).is_ok())
        {
            self.pending = Some(cancel);
            self.error = None;
        } else {
            self.error = Some("Connection worker unavailable. Reconnect to continue.".into());
        }
    }
    fn poll(&mut self) {
        let Some(worker) = self.worker.as_ref() else {
            return;
        };
        let reply = match worker.receiver.try_recv() {
            Ok(reply) => reply,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                self.connected = false;
                self.worker = None;
                self.error = Some("Connection worker stopped. Reconnect to continue; loaded results and drafts are retained.".into());
                return;
            }
        };
        let cancelled = self
            .pending
            .take()
            .is_some_and(|cancel| cancel.load(Ordering::Relaxed));
        if cancelled {
            self.error = Some("Read cancelled. Previously loaded results are retained.".into());
            return;
        }
        match reply {
            Err(e) => {
                self.error = Some(if e.cancelled {
                    "Read cancelled. Previously loaded results are retained.".into()
                } else {
                    e.message
                })
            }
            Ok(Output::Catalog(catalog)) => {
                self.connected = true;
                self.catalog = catalog;
                self.filter();
            }
            Ok(Output::Data(data)) => {
                self.connected = true;
                self.data = data;
                self.has_results = true;
                self.series = 0;
            }
        }
    }
    fn filter(&mut self) {
        let search = self.search.to_lowercase();
        self.visible = self
            .catalog
            .measurements
            .iter()
            .enumerate()
            .filter_map(|(i, name)| name.to_lowercase().contains(&search).then_some(i))
            .collect();
    }
    fn query(&self) -> db::Query {
        db::Query {
            measurement: self.measurement.clone(),
            start: self.start.clone(),
            stop: self.stop.clone(),
        }
    }
    fn run(&mut self) {
        if self.busy() {
            return;
        }
        let query = self.query();
        match db::query_text(&self.settings, &query) {
            Ok(_) => self.submit(Job::Read(query)),
            Err(e) => {
                self.error = Some(if e.cancelled {
                    "Read cancelled. Previously loaded results are retained.".into()
                } else {
                    e.message
                })
            }
        }
    }
    pub fn show(&mut self, ctx: &egui::Context, title: &str, color: egui::Color32) -> bool {
        self.poll();
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)) {
            self.run();
        }
        let mut manager = false;
        egui::TopBottomPanel::top("influx-toolbar")
            .exact_height(44.0)
            .show(ctx, |ui| {
                crate::controls::base_spacing(ui.spacing_mut());
                ui.add_space(3.0);
                ui.horizontal(|ui| {
                    crate::icons::toolbar_group(ui, 3, |ui| {
                        if ui
                            .add_enabled_ui(!self.busy() && self.reconnect.is_some(), |ui| {
                                crate::icons::button(
                                    ui,
                                    "rotate-cw",
                                    crate::icons::TOOLBAR_BUTTON,
                                    false,
                                )
                            })
                            .inner
                            .on_hover_text("Reconnect · keep drafts and loaded results")
                            .clicked()
                        {
                            self.reconnect(ctx);
                        }

                        manager =
                            crate::icons::button(ui, "plug", crate::icons::TOOLBAR_BUTTON, false)
                                .on_hover_text("Connections")
                                .clicked();
                        if ui
                            .add_enabled_ui(!self.busy(), |ui| {
                                crate::icons::button(
                                    ui,
                                    "refresh-cw",
                                    crate::icons::TOOLBAR_BUTTON,
                                    false,
                                )
                            })
                            .inner
                            .on_hover_text("Refresh measurements")
                            .clicked()
                        {
                            self.submit(Job::Catalog);
                        }
                    });
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 4.0, color);
                    ui.add(egui::Label::new(egui::RichText::new(title).strong()).truncate());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.weak("Read only");
                        ui.weak(self.settings.version.language());
                    });
                });
            });
        egui::SidePanel::left("influx-measurements")
            .default_width(if ctx.content_rect().width() < 800.0 {
                155.0
            } else {
                220.0
            })
            .width_range(120.0..=340.0)
            .show(ctx, |ui| {
                ui.add_space(8.0);
                ui.strong("Measurements");
                ui.add(egui::Label::new(&self.settings.database).truncate())
                    .on_hover_text(&self.settings.database);
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.search)
                            .char_limit(256)
                            .hint_text("Search measurements")
                            .desired_width(f32::INFINITY),
                    )
                    .changed()
                {
                    self.filter();
                }
                if self.settings.version == Version::V2Flux {
                    ui.weak("Catalog: last 30 days");
                }
                if self.catalog.truncated {
                    ui.weak("First 1,000 measurements");
                }
                ui.separator();
                if self.visible.is_empty() {
                    ui.weak(if self.busy() {
                        "Loading measurements…"
                    } else {
                        "No matching measurements"
                    });
                }
                egui::ScrollArea::vertical().show_rows(
                    ui,
                    28.0,
                    self.visible.len(),
                    |ui, range| {
                        for index in range {
                            let name = &self.catalog.measurements[self.visible[index]];
                            if ui
                                .add(
                                    egui::Button::selectable(
                                        self.measurement == *name,
                                        egui::RichText::new(name).monospace(),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(name)
                                .clicked()
                            {
                                self.measurement = name.clone();
                            }
                        }
                    },
                );
            });
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::controls::base_spacing(ui.spacing_mut());
            ui.add_space(6.0);
            ui.heading("Time series");
            ui.weak("Explore a measurement within an explicit UTC time range.");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Measurement");
                ui.add(
                    egui::TextEdit::singleline(&mut self.measurement)
                        .char_limit(1024)
                        .desired_width(f32::INFINITY)
                        .hint_text("Choose or enter a measurement"),
                );
            });
            if ui.available_width() < 470.0 {
                egui::Grid::new("influx-time-inputs")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("From");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.start)
                                .char_limit(64)
                                .desired_width(ui.available_width()),
                        );
                        ui.end_row();
                        ui.label("To");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.stop)
                                .char_limit(64)
                                .desired_width(ui.available_width()),
                        );
                        ui.end_row();
                    });
            } else {
                ui.horizontal(|ui| {
                    ui.label("From");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.start)
                            .char_limit(64)
                            .desired_width(180.0),
                    );
                    ui.label("To");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.stop)
                            .char_limit(64)
                            .desired_width(180.0),
                    );
                });
            }
            ui.horizontal_wrapped(|ui| {
                for (label, hours) in [("Last hour", 1), ("24 hours", 24), ("7 days", 168)] {
                    if ui.small_button(label).clicked() {
                        let now = chrono::Utc::now();
                        self.start = (now - chrono::Duration::hours(hours))
                            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                        self.stop = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                    }
                }
                if let Some(cancel) = &self.pending {
                    let cancelling = cancel.load(Ordering::Relaxed);
                    if ui
                        .add_enabled(
                            !cancelling,
                            egui::Button::new(if cancelling {
                                "Cancelling…"
                            } else {
                                "Cancel"
                            }),
                        )
                        .clicked()
                    {
                        cancel.store(true, Ordering::Relaxed);
                    }
                } else {
                    let button = crate::controls::primary_button(ui, "Run query")
                        .min_size(egui::vec2(90.0, crate::controls::BUTTON_HEIGHT));
                    if ui
                        .add_enabled(!self.measurement.is_empty(), button)
                        .clicked()
                    {
                        self.run();
                    }
                }
                ui.toggle_value(&mut self.show_query, "Query preview");
            });
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if self.show_query
                && let Ok(query) = db::query_text(&self.settings, &self.query())
            {
                egui::ScrollArea::vertical()
                    .id_salt("influx-query")
                    .max_height(100.0)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(egui::RichText::new(query).monospace()).wrap());
                    });
            }
            ui.add_space(6.0);
            crate::controls::segments(
                ui,
                "influx-result-view",
                &mut self.result_view,
                &[
                    (ResultView::Table, "Table", 65.0),
                    (ResultView::Chart, "Chart", 65.0),
                    (ResultView::Both, "Both", 60.0),
                ],
            );
            ui.add_space(6.0);
            if self.has_results {
                ui.weak(
                    "Results from the last completed query. Run again to apply changed inputs.",
                );
            }
            match self.result_view {
                ResultView::Table => self.table(ui),
                ResultView::Chart => {
                    crate::controls::table_surface(ui, |ui| {
                        let height = (ui.available_height() - 130.0).max(100.0);
                        self.chart(ui, height);
                        self.result_footer(ui);
                    });
                }
                ResultView::Both => {
                    let height = (ui.available_height() - 180.0).clamp(90.0, 150.0);
                    self.chart(ui, height);
                    ui.add_space(6.0);
                    self.table(ui);
                }
            }
        });
        manager
    }
    fn chart(&mut self, ui: &mut egui::Ui, height: f32) {
        if self.data.series.is_empty() {
            ui.weak(if self.error.is_some() && self.data.rows.is_empty() {
                "No chart available until the query succeeds."
            } else if self.has_results {
                "No numeric time series in these results."
            } else {
                "Run a query to chart numeric fields."
            });
            return;
        }
        ui.horizontal(|ui| {
            ui.strong("Series");
            egui::ComboBox::from_id_salt("influx-series")
                .selected_text(
                    self.data.series[self.series]
                        .name
                        .chars()
                        .take(65)
                        .collect::<String>(),
                )
                .width(ui.available_width().min(420.0))
                .truncate()
                .show_ui(ui, |ui| {
                    for (index, series) in self.data.series.iter().enumerate() {
                        ui.selectable_value(&mut self.series, index, &series.name);
                    }
                });
        });
        ui.weak("UTC time · raw field values")
            .on_hover_text("Units are not supplied by this query. Values are displayed without conversion; inspect the raw table for exact values. Up to 16 numeric series are charted from loaded rows.");
        let points = &self.data.series[self.series].points;
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), height),
            egui::Sense::hover(),
        );
        let plot = rect.shrink2(egui::vec2(12.0, 22.0));
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4.0, ui.visuals().faint_bg_color);
        if points.is_empty() {
            return;
        }
        let min_x = points[0].0;
        let max_x = points.last().unwrap().0;
        let min_y = points.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
        let max_y = points.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
        let scale_y = min_y.abs().max(max_y.abs()).max(1.0);
        let position = |&(x, y): &(i64, f64)| {
            egui::pos2(
                plot.left()
                    + ((x - min_x) as f64 / (max_x - min_x).max(1) as f64) as f32 * plot.width(),
                plot.bottom()
                    - (if max_y > min_y {
                        (y / scale_y - min_y / scale_y) / (max_y / scale_y - min_y / scale_y)
                    } else {
                        0.5
                    }) as f32
                        * plot.height(),
            )
        };
        let color = ui.visuals().hyperlink_color;
        for pair in points.windows(2) {
            painter.line_segment(
                [position(&pair[0]), position(&pair[1])],
                egui::Stroke::new(1.5_f32, color),
            );
        }
        if points.len() == 1 {
            painter.circle_filled(position(&points[0]), 3.0, color);
        }
        let font = egui::FontId::monospace(10.0);
        let text = ui.visuals().weak_text_color();
        painter.text(
            rect.left_top() + egui::vec2(8.0, 3.0),
            egui::Align2::LEFT_TOP,
            format!("{min_y:.3} … {max_y:.3}"),
            font.clone(),
            text,
        );
        let time = |stamp| {
            chrono::DateTime::from_timestamp_millis(stamp)
                .map(|t| t.format("%m-%d %H:%M:%S UTC").to_string())
                .unwrap_or_default()
        };
        painter.text(
            rect.left_bottom() - egui::vec2(-8.0, 3.0),
            egui::Align2::LEFT_BOTTOM,
            time(min_x),
            font.clone(),
            text,
        );
        if rect.width() > 380.0 {
            painter.text(
                rect.right_bottom() - egui::vec2(8.0, 3.0),
                egui::Align2::RIGHT_BOTTOM,
                time(max_x),
                font,
                text,
            );
        }
        if let Some(pointer) = response.hover_pos()
            && let Some(point) = points.iter().min_by(|a, b| {
                (position(a).x - pointer.x)
                    .abs()
                    .total_cmp(&(position(b).x - pointer.x).abs())
            })
        {
            response.on_hover_text(format!("{}\n{}", time(point.0), point.1));
        }
    }
    fn table(&mut self, ui: &mut egui::Ui) {
        let height = (((ui.available_height() - 65.0) / 28.0).floor() * 28.0).max(28.0);
        crate::controls::table_surface(ui, |ui| {
            if self.data.columns.is_empty() {
                ui.add_space(12.0);
                ui.weak(if self.error.is_some() {
                    "No results available. Resolve the error and run again."
                } else if self.has_results {
                    "No points in this time range."
                } else {
                    "Results appear here after you run a query."
                });
                ui.add_space(12.0);
            } else {
                egui::ScrollArea::horizontal()
                    .id_salt("influx-horizontal")
                    .show(ui, |ui| {
                        crate::controls::table_header_background(ui, 28.0);
                        let mut table = egui_extras::TableBuilder::new(ui)
                            .id_salt("influx-results")
                            .striped(true)
                            .resizable(true)
                            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                            .max_scroll_height(height)
                            .min_scrolled_height(28.0);
                        for (index, _) in self.data.columns.iter().enumerate() {
                            table = table.column(
                                egui_extras::Column::initial(if index == 0 {
                                    205.0
                                } else {
                                    140.0
                                })
                                .range(70.0..=450.0)
                                .clip(true),
                            );
                        }
                        table
                            .header(28.0, |mut row| {
                                for name in &self.data.columns {
                                    row.col(|ui| crate::controls::table_header(ui, name));
                                }
                            })
                            .body(|body| {
                                body.rows(28.0, self.data.rows.len(), |mut row| {
                                    let index = row.index();
                                    for column in 0..self.data.columns.len() {
                                        row.col(|ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(
                                                        &self.data.previews[index][column],
                                                    )
                                                    .monospace(),
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(
                                                if self.data.rows[index][column].len() <= 4096 {
                                                    &self.data.rows[index][column]
                                                } else {
                                                    &self.data.previews[index][column]
                                                },
                                            );
                                        });
                                    }
                                });
                            });
                    });
            }
            self.result_footer(ui);
        });
    }
    fn result_footer(&self, ui: &mut egui::Ui) {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.weak(format!(
                "{} points · {:.0} ms",
                self.data.rows.len(),
                self.data.elapsed.as_secs_f64() * 1000.0
            ));
            if self.data.truncated {
                ui.weak("First 1,000 rows · shorten the range");
            }
            crate::redis_value_editor::copy(
                ui,
                "influx-csv",
                Some("Copy CSV"),
                !self.data.rows.is_empty(),
                || self.data.csv.clone(),
            );
        });
    }
}
#[cfg(any(test, feature = "qa"))]
pub(crate) fn fixture(scene: &str) -> Workspace {
    let mut workspace = Workspace::empty(Settings {
        database: "observability".into(),
        organization: "Engineering".into(),
        ..Default::default()
    });
    workspace.connected = true;
    workspace.catalog.measurements = vec![
        "cpu".into(),
        "http_request_duration_seconds".into(),
        "memory".into(),
        "service_latency_with_a_very_long_measurement_name".into(),
    ];
    workspace.filter();
    workspace.measurement = "cpu".into();
    workspace.start = "2026-11-29T12:00:00Z".into();
    workspace.stop = "2026-11-29T13:00:00Z".into();
    workspace.has_results = true;
    if scene.contains("table") {
        workspace.result_view = ResultView::Table;
    } else if scene.contains("chart") {
        workspace.result_view = ResultView::Chart;
    }
    if scene.contains("error") {
        workspace.has_results = false;
        workspace.error =
            Some("InfluxDB HTTP 403: check token permissions and organization".into());
        return workspace;
    }
    if scene.contains("empty") {
        return workspace;
    }
    workspace.data.columns = vec![
        "_time".into(),
        "_value".into(),
        "_field".into(),
        "host".into(),
    ];
    let mut points = Vec::new();
    for i in 0..1000 {
        let stamp = 1795953600000 + i * 3600;
        let value = 35.0 + (i as f64 / 15.0).sin() * 12.0;
        points.push((stamp, value));
        workspace.data.rows.push(vec![
            chrono::DateTime::from_timestamp_millis(stamp)
                .unwrap()
                .to_rfc3339(),
            format!("{value:.3}"),
            "usage_percent".into(),
            "production-eu-01".into(),
        ]);
    }
    workspace.data.previews = workspace.data.rows.clone();
    workspace.data.series.push(db::Series {
        name: "usage_percent · host=production-eu-01".into(),
        points,
    });
    workspace.data.elapsed = std::time::Duration::from_millis(42);
    workspace
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn result_modes_preserve_data_and_visible_copy_action() {
        fn bounded_cards(shape: &egui::Shape, width: f32) {
            match shape {
                egui::Shape::Rect(rect)
                    if rect.rect.height() > 100.0 && rect.rect.width() > 200.0 =>
                {
                    assert!(
                        rect.rect.right() <= width + 1.0,
                        "result card expanded beyond viewport: {:?}",
                        rect.rect
                    );
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        bounded_cards(shape, width);
                    }
                }
                _ => (),
            }
        }
        fn copy_visible(shape: &egui::Shape, clip: egui::Rect) -> bool {
            match shape {
                egui::Shape::Text(text) if text.galley.job.text == "Copy CSV" => {
                    assert!(
                        clip.contains_rect(
                            text.galley.rect.translate(text.pos.to_vec2()).expand(2.0)
                        )
                    );
                    true
                }
                egui::Shape::Vec(shapes) => shapes.iter().any(|shape| copy_visible(shape, clip)),
                _ => false,
            }
        }
        for width in [500.0, 760.0, 1280.0] {
            let ctx = egui::Context::default();
            crate::fonts::install(&ctx);
            let mut workspace = fixture("influx");
            let original = workspace.data.csv.clone();
            for mode in [ResultView::Chart, ResultView::Table, ResultView::Both] {
                workspace.result_view = mode;
                for _ in 0..3 {
                    let output = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 760.0),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            workspace.show(ctx, "Metrics", egui::Color32::GREEN);
                        },
                    );
                    assert!(
                        output
                            .shapes
                            .iter()
                            .any(|shape| copy_visible(&shape.shape, shape.clip_rect))
                    );
                    if mode == ResultView::Chart {
                        for shape in &output.shapes {
                            bounded_cards(&shape.shape, width);
                        }
                    }
                }
                assert!(!workspace.busy(), "view switching must not submit a query");
                assert_eq!(workspace.data.rows.len(), 1000);
                assert_eq!(workspace.data.csv, original);
            }
        }
    }
    #[test]
    fn influx_workspace_handles_narrow_empty_error_and_populated_states() {
        for width in [500.0, 760.0, 1280.0] {
            for scene in ["influx", "influx-empty", "influx-error"] {
                let ctx = egui::Context::default();
                let mut workspace = fixture(scene);
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 760.0),
                    )),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    workspace.show(ctx, "Test", egui::Color32::GREEN);
                });
                assert!(!workspace.busy());
            }
        }
    }
    #[test]
    fn worker_loss_settles_and_preserves_time_range_and_results() {
        let mut workspace = fixture("influx");
        let range = (workspace.start.clone(), workspace.stop.clone());
        let rows = workspace.data.rows.len();
        let (sender, _jobs) = mpsc::sync_channel(1);
        let (replies, receiver) = mpsc::sync_channel(1);
        workspace.worker = Some(Worker { sender, receiver });
        workspace.pending = Some(Arc::new(AtomicBool::new(false)));
        drop(replies);
        workspace.poll();
        assert!(!workspace.connected && !workspace.busy());
        assert!(workspace.error.as_ref().unwrap().contains("Reconnect"));
        assert_eq!((&workspace.start, &workspace.stop), (&range.0, &range.1));
        assert_eq!(workspace.data.rows.len(), rows);
    }
    #[test]
    #[ignore = "release-mode CPU rendering workload; run serially"]
    fn influx_workspace_frame_benchmark() {
        for width in [500.0, 760.0, 1280.0] {
            let ctx = egui::Context::default();
            let mut workspace = fixture("influx");
            let mut samples = Vec::new();
            let mut first = 0.0;
            let mut idle = 0.0;
            for frame in 0..200 {
                if frame == 100 {
                    workspace.measurement = "http_request_duration_seconds".into();
                }
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 760.0),
                    )),
                    time: Some(if frame >= 100 { 30.0 } else { 0.0 } + frame as f64 / 60.0),
                    ..Default::default()
                };
                let started = std::time::Instant::now();
                let output = ctx.run(input, |ctx| {
                    workspace.show(ctx, "Metrics", egui::Color32::GREEN);
                });
                let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                let ms = started.elapsed().as_secs_f64() * 1000.0;
                if frame == 0 {
                    first = ms;
                }
                if frame == 100 {
                    idle = ms;
                }
                if frame >= 20 {
                    samples.push(ms);
                }
            }
            samples.sort_by(f64::total_cmp);
            crate::ui_benchmark::report(&format!("influx/workspace/{width}"), &samples);
            eprintln!(
                "influx width={width} first={first:.3} idle={idle:.3} p50={:.3} p95={:.3} p99={:.3} max={:.3} ms",
                samples[90], samples[171], samples[178], samples[179]
            );
        }
    }
    #[test]
    #[ignore = "release-mode CPU rendering workload; run serially"]
    fn influx_result_modes_frame_benchmark() {
        for width in [500.0, 760.0, 1280.0] {
            let ctx = egui::Context::default();
            let mut workspace = fixture("influx");
            let mut samples = Vec::new();
            let mut first = 0.0;
            let mut idle = 0.0;
            for frame in 0..200 {
                if frame == 100 {
                    workspace.measurement = "http_request_duration_seconds".into();
                }
                workspace.result_view =
                    [ResultView::Both, ResultView::Table, ResultView::Chart][(frame / 20) % 3];
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 760.0),
                    )),
                    time: Some(if frame >= 100 { 30.0 } else { 0.0 } + frame as f64 / 60.0),
                    ..Default::default()
                };
                let started = std::time::Instant::now();
                let output = ctx.run(input, |ctx| {
                    workspace.show(ctx, "Metrics", egui::Color32::GREEN);
                });
                let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                let ms = started.elapsed().as_secs_f64() * 1000.0;
                if frame == 0 {
                    first = ms;
                }
                if frame == 100 {
                    idle = ms;
                }
                if frame >= 20 {
                    samples.push(ms);
                }
            }
            samples.sort_by(f64::total_cmp);
            crate::ui_benchmark::report(&format!("influx/result-modes/{width}"), &samples);
            eprintln!(
                "influx modes width={width} first={first:.3} idle={idle:.3} p50={:.3} p95={:.3} p99={:.3} max={:.3} ms",
                samples[90], samples[171], samples[178], samples[179]
            );
        }
    }
}
