//! Native QA uses an actual disposable DuckDB file and the production worker/save path.
use super::*;
impl Rustable {
    pub fn run_duckdb_edit_preview() -> eframe::Result {
        if std::env::var("RUSTABLE_DUCKDB_EDIT_SCENE").is_ok_and(|s| {
            s.starts_with("index-") || s.starts_with("schema-") || s.starts_with("table-")
        }) {
            return Self::run_duckdb_index_preview();
        }
        if std::env::var("RUSTABLE_DUCKDB_EDIT_SCENE").is_ok_and(|s| s.starts_with("import-")) {
            return Self::run_duckdb_csv_preview();
        }
        struct Preview {
            app: Rustable,
            _directory: tempfile::TempDir,
            stage: u8,
            stable_frames: usize,
            staged_frames: usize,
            scene: String,
            path: PathBuf,
            saved: Option<std::sync::mpsc::Receiver<()>>,
            started: Instant,
        }
        impl eframe::App for Preview {
            fn persist_egui_memory(&self) -> bool {
                false
            }
            fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
                // Exercise the real grid's fit-to-content corner, not injected column sizes.
                if self.stage == 1 && matches!(self.staged_frames, 1 | 2) {
                    let pos = egui::pos2(240.0, 93.0);
                    input.events.push(egui::Event::PointerMoved(pos));
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: self.staged_frames == 1,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                if self.scene == "saved"
                    && self.stage == 1
                    && self.app.protection.modal_open()
                    && self.staged_frames > 10
                {
                    input.events.push(egui::Event::Key {
                        key: egui::Key::Enter,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::COMMAND,
                    });
                    self.stage = 2;
                }
            }
            fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
                assert!(
                    self.started.elapsed() < std::time::Duration::from_secs(30),
                    "DuckDB native QA did not settle: error={:?} stage={} pending={} loaded={} engine={} status={} review={} changes={} modal={}",
                    self.app.error,
                    self.stage,
                    self.app.pending.is_some(),
                    self.app.table_loaded,
                    self.app.engine,
                    self.app.status,
                    self.app.review.is_some(),
                    self.app.changes.len(),
                    self.app.protection.modal_open()
                );
                if self.saved.as_ref().is_some_and(|rx| rx.try_recv().is_ok()) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                if let Some(image) = ctx.input(|input| {
                    input.events.iter().find_map(|event| {
                        if let egui::Event::Screenshot { image, .. } = event {
                            Some(image.clone())
                        } else {
                            None
                        }
                    })
                }) {
                    let path = self.path.clone();
                    let (tx, rx) = std::sync::mpsc::channel();
                    self.saved = Some(rx);
                    std::thread::spawn(move || {
                        let mut bytes =
                            format!("P6\n{} {}\n255\n", image.width(), image.height()).into_bytes();
                        for pixel in &image.pixels {
                            bytes.extend_from_slice(&pixel.to_array()[..3]);
                        }
                        std::fs::write(path, bytes).unwrap();
                        let _ = tx.send(());
                    });
                }
                self.app.begin_workspace_frame(ctx);
                assert!(
                    self.app.error.is_none(),
                    "DuckDB native QA error: {:?}",
                    self.app.error
                );
                if self.stage == 0 && self.app.pending.is_none() && self.app.table_loaded {
                    assert_eq!(self.app.engine, "DuckDB");
                    assert!(self.app.capabilities.row_edits);
                    assert_eq!(self.app.table.rows.len(), 2);
                    let table = self.app.browse.table.clone();
                    self.app.changes = vec![
                        Change::Cell {
                            table: table.clone(),
                            original_columns: None,
                            original: self.app.table.rows[0].clone(),
                            column: "name".into(),
                            value: Value::Text("Avery Chen · updated".into()),
                        },
                        Change::DeleteRow {
                            table: table.clone(),
                            original: self.app.table.rows[1].clone(),
                        },
                        Change::InsertRow {
                            id: 9001,
                            table,
                            fields: vec![
                                ("id".into(), Value::Integer(3)),
                                ("name".into(), Value::Text("Sofia Martinez".into())),
                                ("credits".into(), Value::Integer(40)),
                            ],
                        },
                    ];
                    self.app.record_changes();
                    self.stage = 1;
                }
                if self.stage == 1 {
                    self.staged_frames += 1;
                }
                if self.stage == 1
                    && self.staged_frames >= 6
                    && self.scene != "staged"
                    && self.app.pending.is_none()
                    && !self.app.protection.modal_open()
                {
                    self.app.preview_changes();
                }
                let ready = match self.scene.as_str() {
                    "staged" => self.stage == 1 && self.staged_frames >= 6,
                    "review" => self.app.protection.modal_open(),
                    "saved" => {
                        self.stage == 2
                            && self.app.pending.is_none()
                            && self.app.changes.is_empty()
                            && self.app.table_loaded
                    }
                    _ => panic!("Use staged, review or saved QA scene"),
                };
                if ready && self.scene == "saved" {
                    assert_eq!(self.app.table.rows.len(), 2);
                    assert!(
                        self.app
                            .table
                            .rows
                            .iter()
                            .any(|row| row[1] == Value::Text("Avery Chen · updated".into()))
                    );
                    assert!(
                        self.app
                            .table
                            .rows
                            .iter()
                            .any(|row| row[0] == Value::Integer(3) && row[3] == Value::Integer(80))
                    );
                }
                self.app.render_workspace_frame(ctx);
                if ready {
                    self.stable_frames += 1;
                } else {
                    self.stable_frames = 0;
                }
                if self.stable_frames >= 8
                    && self.started.elapsed() > std::time::Duration::from_secs(2)
                    && self.saved.is_none()
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
            }
        }
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("reviewed-edits.duckdb");
        let conn = ::duckdb::Connection::open(&database).unwrap();
        conn.execute_batch("CREATE TABLE customers(id INTEGER PRIMARY KEY,name VARCHAR NOT NULL,credits INTEGER DEFAULT 10,doubled INTEGER GENERATED ALWAYS AS(credits*2)); INSERT INTO customers(id,name,credits) VALUES(1,'Avery Chen',25),(2,'Noah Williams',15)").unwrap();
        drop(conn);
        let path = PathBuf::from(std::env::var_os("RUSTABLE_DUCKDB_EDIT_CAPTURE").unwrap());
        let scene = std::env::var("RUSTABLE_DUCKDB_EDIT_SCENE").unwrap_or_else(|_| "review".into());
        let width = std::env::var("RUSTABLE_DUCKDB_EDIT_WIDTH")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1100.0);
        eframe::run_native(
            "DuckDB reviewed edits",
            eframe::NativeOptions {
                viewport: egui::ViewportBuilder::default().with_inner_size([width, 760.0]),
                persist_window: false,
                ..Default::default()
            },
            Box::new(move |cc| {
                crate::fonts::install(&cc.egui_ctx);
                let mut app = Rustable::with_optional_connection(
                    &cc.egui_ctx,
                    Preferences::default(),
                    None,
                    None,
                );
                app.prefs.appearance = if std::env::var_os("RUSTABLE_DUCKDB_EDIT_LIGHT").is_some() {
                    Appearance::Light
                } else {
                    Appearance::Dark
                };
                apply_theme(&cc.egui_ctx, app.prefs.appearance);
                app.connections = false;
                app.inspector = false;
                app.prefs.activity_visible = false;
                app.safe = false;
                app.dispatch_authorized(
                    Command::OpenDuckDb(crate::duckdb_connection::Settings {
                        path: database,
                        ..Default::default()
                    }),
                    Pending::Connect(None),
                );
                Ok(Box::new(Preview {
                    app,
                    _directory: directory,
                    stage: 0,
                    stable_frames: 0,
                    staged_frames: 0,
                    scene,
                    path,
                    saved: None,
                    started: Instant::now(),
                }))
            }),
        )
    }
}
