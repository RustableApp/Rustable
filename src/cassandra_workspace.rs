//! A partition-first Cassandra explorer. Choosing a table never scans it.
use crate::{
    cassandra_backend as db,
    cassandra_connection::{Credentials, Settings},
};
use eframe::egui;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
fn key_example(data_type: &str) -> &'static str {
    match data_type {
        "text" | "varchar" => "Text without CQL quotes, e.g. customer_001",
        "ascii" => "ASCII text without quotes",
        "boolean" => "true or false",
        "tinyint" | "smallint" | "int" | "bigint" => "Whole number, e.g. 42",
        "float" | "double" => "Finite number, e.g. 12.5",
        "uuid" => "UUID, e.g. 550e8400-e29b-41d4-a716-446655440000",
        "timeuuid" => "Version-1 UUID, e.g. 550e8400-e29b-11d4-a716-446655440000",
        "timestamp" => "RFC 3339 time, e.g. 2026-11-29T12:00:00Z",
        "inet" => "IPv4 or IPv6 address, e.g. 192.0.2.1",
        "blob" => "Hex bytes, e.g. 0xcafe",
        _ => "Unsupported key type; see schema details",
    }
}
enum Job {
    Catalog(bool),
    Read(db::Request, usize),
}
enum Output {
    Catalog(db::Catalog),
    Page(Box<db::Page>, db::Request, usize),
}
struct Worker {
    sender: mpsc::SyncSender<(Job, Arc<AtomicBool>)>,
    receiver: mpsc::Receiver<db::Result<Output>>,
}
impl Worker {
    fn spawn(settings: Settings, credentials: Credentials, ctx: egui::Context) -> Self {
        let (sender, jobs) = mpsc::sync_channel::<(Job, Arc<AtomicBool>)>(1);
        let (replies, receiver) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut session = db::Session::connect(settings, credentials);
            while let Ok((job, cancel)) = jobs.recv() {
                let result = match &mut session {
                    Err(e) => Err(e.clone()),
                    Ok(session) => match job {
                        Job::Catalog(refresh) => {
                            session.catalog(refresh, &cancel).map(Output::Catalog)
                        }
                        Job::Read(request, index) => session
                            .read(&request, &cancel)
                            .map(|page| Output::Page(Box::new(page), request, index)),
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
pub(crate) struct Workspace {
    worker: Option<Worker>,
    reconnect: Option<(Settings, Credentials)>,
    pub connected: bool,
    settings: Settings,
    pending: Option<Arc<AtomicBool>>,
    catalog: db::Catalog,
    search: String,
    visible: Vec<usize>,
    selected: Option<usize>,
    values: Vec<String>,
    key_errors: Vec<Option<String>>,
    executed: Option<db::Request>,
    page: db::Page,
    page_index: usize,
    cursors: crate::cursor_history::CursorHistory<scylla::response::PagingState>,
    error: Option<String>,
    show_query: bool,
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
        this.submit(Job::Catalog(false));
        this
    }
    fn empty(settings: Settings) -> Self {
        Self {
            worker: None,
            reconnect: None,
            connected: false,
            settings,
            pending: None,
            catalog: Default::default(),
            search: String::new(),
            visible: vec![],
            selected: None,
            values: vec![],
            key_errors: vec![],
            executed: None,
            page: Default::default(),
            page_index: 0,
            cursors: Default::default(),
            error: None,
            show_query: false,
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
        self.submit(Job::Catalog(false));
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
            self.error = Some("Read cancelled; previously loaded rows are retained.".into());
            return;
        }
        match reply {
            Err(error) => {
                self.error = Some(if error.cancelled {
                    "Read cancelled; previously loaded rows are retained.".into()
                } else {
                    error.message
                })
            }
            Ok(Output::Catalog(catalog)) => {
                self.connected = true;
                let previous = self
                    .selected
                    .and_then(|index| self.catalog.tables.get(index))
                    .map(|table| {
                        (
                            table.name.clone(),
                            table
                                .partition
                                .iter()
                                .zip(&self.values)
                                .map(|(key, value)| {
                                    ((key.name.clone(), key.data_type.clone()), value.clone())
                                })
                                .collect::<std::collections::HashMap<_, _>>(),
                        )
                    });
                self.catalog = catalog;
                self.selected = previous.as_ref().and_then(|(name, _)| {
                    self.catalog
                        .tables
                        .iter()
                        .position(|table| &table.name == name)
                });
                self.values = self
                    .selected
                    .map(|index| {
                        self.catalog.tables[index]
                            .partition
                            .iter()
                            .map(|key| {
                                previous
                                    .as_ref()
                                    .and_then(|(_, values)| {
                                        values.get(&(key.name.clone(), key.data_type.clone()))
                                    })
                                    .cloned()
                                    .unwrap_or_default()
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                self.key_errors.clear();
                self.filter();
            }
            Ok(Output::Page(page, request, index)) => {
                self.connected = true;
                self.cursors
                    .record(index, request.cursor.clone(), index == 0);
                self.page_index = index;
                self.executed = Some(request);
                self.page = *page;
            }
        }
    }
    fn filter(&mut self) {
        let search = self.search.to_lowercase();
        self.visible = self
            .catalog
            .tables
            .iter()
            .enumerate()
            .filter_map(|(index, table)| {
                table.name.to_lowercase().contains(&search).then_some(index)
            })
            .collect();
    }
    fn run(&mut self) {
        if self.busy() {
            return;
        }
        if let Some(index) = self.selected {
            let table = &self.catalog.tables[index];
            if table.partition.iter().any(|key| !key.supported) {
                self.error = Some(
                    "This table uses a partition-key type not supported by the explorer.".into(),
                );
                return;
            }
            self.key_errors = table
                .partition
                .iter()
                .zip(&self.values)
                .map(|(key, value)| {
                    db::validate_partition_value(&key.data_type, value)
                        .err()
                        .map(|error| error.message)
                })
                .collect();
            if self.key_errors.iter().any(Option::is_some) {
                self.error =
                    Some("Check the highlighted partition-key values before reading.".into());
                return;
            }
            self.submit(Job::Read(
                db::Request {
                    table: table.name.clone(),
                    values: self.values.clone(),
                    cursor: None,
                },
                0,
            ));
        }
    }
    fn navigate(&mut self, forward: bool) {
        if self.busy() {
            return;
        }
        let Some(mut request) = self.executed.clone() else {
            return;
        };
        let index = if forward {
            self.page_index + 1
        } else {
            self.page_index.saturating_sub(1)
        };
        if !forward && self.page_index <= self.cursors.first() {
            return;
        }
        request.cursor = if forward {
            self.page.next.clone()
        } else {
            self.cursors.get(index).cloned().flatten()
        };
        if forward && request.cursor.is_none() {
            return;
        }
        self.submit(Job::Read(request, index));
    }
    pub fn show(&mut self, ctx: &egui::Context, title: &str, color: egui::Color32) -> bool {
        self.poll();
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)) {
            self.run();
        }
        let mut manager = false;
        egui::TopBottomPanel::top("cassandra-toolbar")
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
                            .on_hover_text("Refresh schema")
                            .clicked()
                        {
                            self.submit(Job::Catalog(true));
                        }
                    });
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 4.0, color);
                    ui.add(egui::Label::new(egui::RichText::new(title).strong()).truncate());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.weak("Read only");
                        ui.weak("Cassandra");
                    });
                });
            });
        egui::SidePanel::left("cassandra-tables")
            .default_width(if ctx.content_rect().width() < 800.0 {
                155.0
            } else {
                220.0
            })
            .width_range(120.0..=340.0)
            .show(ctx, |ui| {
                ui.add_space(8.0);
                ui.strong("Tables");
                ui.add(egui::Label::new(&self.settings.keyspace).truncate())
                    .on_hover_text(&self.settings.keyspace);
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.search)
                            .char_limit(256)
                            .hint_text("Search tables")
                            .desired_width(f32::INFINITY),
                    )
                    .changed()
                {
                    self.filter();
                }
                if self.catalog.truncated {
                    ui.weak("First 1,000 tables");
                }
                ui.separator();
                if self.visible.is_empty() {
                    ui.weak(if self.busy() {
                        "Loading schema…"
                    } else {
                        "No matching tables"
                    });
                }
                egui::ScrollArea::vertical().show_rows(
                    ui,
                    28.0,
                    self.visible.len(),
                    |ui, range| {
                        for index in range {
                            let index = self.visible[index];
                            let table = &self.catalog.tables[index];
                            if ui
                                .add_enabled(
                                    !self.busy(),
                                    egui::Button::selectable(
                                        self.selected == Some(index),
                                        egui::RichText::new(&table.name).monospace(),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(&table.name)
                                .clicked()
                            {
                                self.selected = Some(index);
                                self.values = vec![String::new(); table.partition.len()];
                                self.key_errors.clear();
                            }
                        }
                    },
                );
            });
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::controls::base_spacing(ui.spacing_mut());
            ui.add_space(6.0);
            ui.heading("Partition explorer");
            ui.weak("Provide every partition-key component to read a bounded page.");
            ui.add_space(6.0);
            if let Some(index) = self.selected {
                let table = &self.catalog.tables[index];
                ui.horizontal_wrapped(|ui| {
                    ui.strong(&table.name);
                    ui.weak(format!(
                        "{} columns · {} partition keys",
                        table.columns,
                        table.partition.len()
                    ));
                });
                if !table.clustering.is_empty() {
                    ui.add(
                        egui::Label::new(format!(
                            "Clustering order: {}",
                            table.clustering.join(", ")
                        ))
                        .truncate(),
                    )
                    .on_hover_text(table.clustering.join(", "));
                }
                egui::ScrollArea::vertical()
                    .id_salt("cassandra-keys")
                    .max_height(170.0)
                    .show(ui, |ui| {
                        for (index, key) in table.partition.iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.add_sized(
                                    [ui.available_width().min(150.0) * 0.5, 28.0],
                                    egui::Label::new(egui::RichText::new(&key.name).monospace())
                                        .truncate(),
                                )
                                .on_hover_text(&key.name);
                                let response = ui.add_enabled(
                                    key.supported,
                                    egui::TextEdit::singleline(&mut self.values[index])
                                        .char_limit(8192)
                                        .hint_text(key_example(&key.data_type))
                                        .desired_width(f32::INFINITY),
                                )
                                .on_hover_text(format!("{} · {}", key.data_type, key_example(&key.data_type)));
                                if response.changed() {
                                    self.key_errors.resize(table.partition.len(), None);
                                    self.key_errors[index] = db::validate_partition_value(&key.data_type, &self.values[index])
                                        .err().map(|error| error.message);
                                }
                            });
                            if let Some(Some(error)) = self.key_errors.get(index) {
                                ui.colored_label(ui.visuals().error_fg_color, error);
                            }
                            if !key.supported {
                                ui.colored_label(
                                    ui.visuals().warn_fg_color,
                                    format!("{} cannot be bound by this explorer. No partition read will run.", key.data_type),
                                );
                            }
                        }
                    });
                if self.show_query {
                    let query = db::select(
                        &self.settings.keyspace,
                        &table.name,
                        &table
                            .partition
                            .iter()
                            .map(|key| key.name.clone())
                            .collect::<Vec<_>>(),
                    );
                    ui.add(egui::Label::new(egui::RichText::new(query).monospace()).wrap());
                }
            } else {
                ui.weak(
                    "Select a table to inspect its partition keys. No rows load automatically.",
                );
            }
            ui.horizontal_wrapped(|ui| {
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
                    let button = crate::controls::primary_button(ui, "Read partition")
                        .min_size(egui::vec2(110.0, crate::controls::BUTTON_HEIGHT));
                    if ui.add_enabled(self.selected.is_some(), button).clicked() {
                        self.run();
                    }
                }
                ui.toggle_value(&mut self.show_query, "CQL preview");
                ui.weak("100 rows/page");
            });
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            ui.add_space(8.0);
            self.results(ui);
        });
        manager
    }
    fn results(&mut self, ui: &mut egui::Ui) {
        if let Some(executed) = &self.executed {
            ui.add(
                egui::Label::new(format!(
                    "Results: {} · last executed partition",
                    executed.table
                ))
                .truncate(),
            )
            .on_hover_text(&self.page.query);
        }
        let height = (((ui.available_height() - 132.0) / 28.0).floor() * 28.0).max(28.0);
        let mut previous = false;
        let mut next = false;
        crate::controls::table_surface(ui, |ui| {
            if self.page.columns.is_empty() {
                ui.add_space(15.0);
                ui.weak(if self.error.is_some() {
                    "Resolve the error and read the partition again."
                } else {
                    "Read a partition to display its rows."
                });
                ui.add_space(15.0);
            } else {
                egui::ScrollArea::horizontal()
                    .id_salt("cassandra-horizontal")
                    .show(ui, |ui| {
                        crate::controls::table_header_background(ui, 28.0);
                        let mut table = egui_extras::TableBuilder::new(ui)
                            .id_salt("cassandra-results")
                            .striped(true)
                            .resizable(true)
                            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                            .max_scroll_height(height)
                            .min_scrolled_height(28.0);
                        for _ in &self.page.columns {
                            table = table.column(
                                egui_extras::Column::initial(170.0)
                                    .range(70.0..=450.0)
                                    .clip(true),
                            );
                        }
                        table
                            .header(28.0, |mut row| {
                                for name in &self.page.columns {
                                    row.col(|ui| crate::controls::table_header(ui, name));
                                }
                            })
                            .body(|body| {
                                body.rows(28.0, self.page.rows.len(), |mut row| {
                                    let index = row.index();
                                    for column in 0..self.page.columns.len() {
                                        row.col(|ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    egui::RichText::new(
                                                        &self.page.previews[index][column],
                                                    )
                                                    .monospace(),
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(
                                                if self.page.rows[index][column].len() <= 4096 {
                                                    &self.page.rows[index][column]
                                                } else {
                                                    &self.page.previews[index][column]
                                                },
                                            );
                                        });
                                    }
                                });
                            });
                    });
                if self.page.rows.is_empty() {
                    ui.weak("No rows in this partition page.");
                }
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.weak(format!(
                    "{} rows · {:.0} ms",
                    self.page.rows.len(),
                    self.page.elapsed.as_secs_f64() * 1000.0
                ));
                crate::redis_value_editor::copy(
                    ui,
                    "cassandra-csv",
                    Some("Copy CSV"),
                    !self.page.rows.is_empty(),
                    || self.page.csv.clone(),
                );
            });
            ui.horizontal_wrapped(|ui| {
                previous = ui
                    .add_enabled(
                        !self.busy() && self.page_index > self.cursors.first(),
                        egui::Button::new("Previous"),
                    )
                    .on_disabled_hover_text("Previous pages are retained for the latest 100 pages. Read the partition again to return to the beginning.")
                    .clicked();
                ui.weak(format!("Page {}", self.page_index + 1));
                next = ui
                    .add_enabled(
                        !self.busy() && self.page.next.is_some(),
                        egui::Button::new("Next"),
                    )
                    .clicked();
            });
        });
        if previous {
            self.navigate(false);
        }
        if next {
            self.navigate(true);
        }
    }
}
#[cfg(any(test, feature = "qa"))]
pub(crate) fn fixture(scene: &str) -> Workspace {
    let mut workspace = Workspace::empty(Settings {
        keyspace: "analytics".into(),
        ..Default::default()
    });
    workspace.connected = true;
    workspace.catalog.tables = vec![db::Table {
        name: "events_by_tenant".into(),
        partition: vec![
            db::Key {
                name: "tenant_id".into(),
                data_type: "text".into(),
                supported: true,
            },
            db::Key {
                name: "day".into(),
                data_type: "text".into(),
                supported: true,
            },
        ],
        clustering: vec!["occurred_at".into()],
        columns: 4,
    }];
    workspace.filter();
    workspace.selected = Some(0);
    workspace.values = vec!["acme".into(), "2026-11-29".into()];
    workspace.executed = Some(db::Request {
        table: "events_by_tenant".into(),
        values: workspace.values.clone(),
        cursor: None,
    });
    if scene.contains("error") {
        workspace.executed = None;
        workspace.error =
            Some("Partition read failed; check key values, permissions and schema".into());
        return workspace;
    }
    workspace.page.columns = vec![
        "tenant_id".into(),
        "day".into(),
        "occurred_at".into(),
        "event".into(),
    ];
    if !scene.contains("empty") {
        for index in 0..100 {
            workspace.page.rows.push(vec![
                "acme".into(),
                "2026-11-29".into(),
                format!("2026-11-29T12:00:{:02}Z", index % 60),
                "checkout.completed".into(),
            ]);
        }
        workspace.page.previews = workspace.page.rows.clone();
    }
    if scene.contains("history") {
        for page in 1..=150 {
            workspace.cursors.record(
                page,
                Some(scylla::response::PagingState::new_from_raw_bytes(
                    page.to_string().into_bytes(),
                )),
                false,
            );
        }
        workspace.page_index = workspace.cursors.first();
        workspace.page.next = Some(scylla::response::PagingState::new_from_raw_bytes(vec![1]));
    }
    if scene.contains("invalid") {
        workspace.catalog.tables[0].partition[0].data_type = "uuid".into();
        let previous = "550e8400-e29b-41d4-a716-446655440000";
        for row in &mut workspace.page.rows {
            row[0] = previous.into();
        }
        workspace.page.previews = workspace.page.rows.clone();
        if let Some(executed) = &mut workspace.executed {
            executed.values[0] = previous.into();
        }
        workspace.values[0] = "not-a-uuid".into();
        workspace.run();
    }
    workspace
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_partition_validation_preserves_loaded_rows_without_submitting() {
        for (data_type, invalid, valid) in [
            ("int", "2147483648", "42"),
            ("boolean", "yes", "true"),
            ("double", "NaN", "12.5"),
            ("timestamp", "yesterday", "2026-11-29T12:00:00Z"),
            ("blob", "0xxyz", "0xcafe"),
            (
                "timeuuid",
                "550e8400-e29b-41d4-a716-446655440000",
                "550e8400-e29b-11d4-a716-446655440000",
            ),
        ] {
            let mut workspace = fixture("cassandra");
            workspace.catalog.tables[0].partition[0].data_type = data_type.into();
            workspace.values[0] = invalid.into();
            workspace.run();
            assert!(workspace.key_errors[0].is_some(), "{data_type}");
            assert_eq!(workspace.page.rows.len(), 100);
            assert_eq!(workspace.values[0], invalid);
            assert!(!workspace.busy());
            assert!(workspace.error.as_ref().unwrap().contains("highlighted"));
            assert!(db::validate_partition_value(data_type, valid).is_ok());
            assert!(!key_example(data_type).starts_with("Unsupported"));
        }
        assert!(db::validate_partition_value("text", "a quoted ' value").is_ok());
        assert!(db::validate_partition_value("Composite key type (unsupported)", "{}").is_err());
    }
    #[test]
    fn partition_explorer_renders_bounded_states_without_implicit_reads() {
        for width in [500.0, 760.0, 1280.0] {
            for scene in ["cassandra", "cassandra-empty", "cassandra-error"] {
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
                    workspace.show(ctx, "Events", egui::Color32::GREEN);
                });
                assert!(!workspace.busy());
                assert_eq!(workspace.values.len(), 2);
            }
        }
    }
    #[test]
    fn catalog_refresh_preserves_matching_partition_drafts_and_worker_loss_settles() {
        let mut workspace = fixture("cassandra");
        workspace.values[0] = "unsent tenant draft".into();
        let mut catalog = workspace.catalog.clone();
        catalog.tables[0].partition.reverse();
        let (sender, _jobs) = mpsc::sync_channel(1);
        let (replies, receiver) = mpsc::sync_channel(1);
        workspace.worker = Some(Worker { sender, receiver });
        workspace.pending = Some(Arc::new(AtomicBool::new(false)));
        replies.send(Ok(Output::Catalog(catalog))).ok().unwrap();
        workspace.poll();
        assert_eq!(workspace.selected, Some(0));
        assert_eq!(workspace.values[1], "unsent tenant draft");
        assert_eq!(workspace.page.rows.len(), 100);
        drop(replies);
        workspace.poll();
        assert!(!workspace.connected && !workspace.busy());
        assert!(workspace.error.as_ref().unwrap().contains("Reconnect"));
    }
    #[test]
    #[ignore = "release-mode CPU rendering workload; run serially"]
    fn cassandra_workspace_frame_benchmark() {
        for width in [500.0, 760.0, 1280.0] {
            let ctx = egui::Context::default();
            let mut workspace = fixture("cassandra");
            let mut samples = Vec::new();
            let mut first = 0.0;
            let mut idle = 0.0;
            for frame in 0..200 {
                if frame == 100 {
                    workspace.values[0] = "after-idle".into();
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
                    workspace.show(ctx, "Events", egui::Color32::GREEN);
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
            crate::ui_benchmark::report(&format!("cassandra/workspace/{width}"), &samples);
            eprintln!(
                "cassandra width={width} first={first:.3} idle={idle:.3} p50={:.3} p95={:.3} p99={:.3} max={:.3} ms",
                samples[90], samples[171], samples[178], samples[179]
            );
        }
    }
}
