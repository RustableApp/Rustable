//! Native QA: captured CSV, live SQL Server metadata, shared review and actual import/readback.
use super::*;
impl Rustable {
    pub(super) fn run_sqlserver_csv_preview() -> eframe::Result {
        struct Preview {
            app: Rustable,
            _directory: tempfile::TempDir,
            source: PathBuf,
            path: PathBuf,
            scene: String,
            stage: u8,
            frames: usize,
            started: Instant,
            saved: Option<std::sync::mpsc::Receiver<()>>,
        }
        impl eframe::App for Preview {
            fn persist_egui_memory(&self) -> bool {
                false
            }
            fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
                if self.scene == "import-saved" && self.stage == 4 && self.frames > 8 {
                    input.events.push(egui::Event::Key {
                        key: egui::Key::Enter,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::COMMAND,
                    });
                    self.stage = 5;
                }
            }
            fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
                assert!(
                    self.started.elapsed() < std::time::Duration::from_secs(30),
                    "CSV QA timeout stage={} status={} error={:?}",
                    self.stage,
                    self.app.status,
                    self.app.error
                );
                if self.saved.as_ref().is_some_and(|rx| rx.try_recv().is_ok()) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                if let Some(image) = ctx.input(|i| {
                    i.events.iter().find_map(|e| {
                        if let egui::Event::Screenshot { image, .. } = e {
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
                assert!(self.app.error.is_none(), "{:?}", self.app.error);
                if self.app.pending.is_none() {
                    match self.stage {
                        0 if self.app.engine == "SQL Server" => {
                            self.app.safe = false;
                            self.app.open_table("[dbo].[imports]".into());
                            self.stage = 1;
                        }
                        1 if self.app.table_loaded => {
                            self.app.dispatch(
                                Command::PreviewCsv {
                                    path: self.source.clone(),
                                    options: Default::default(),
                                    source: None,
                                },
                                Pending::Export,
                            );
                            self.stage = 2;
                        }
                        2 if self.app.csv_preview.is_some() => {
                            self.app.dispatch(
                                Command::ImportTarget("[dbo].[imports]".into()),
                                Pending::ImportMetadata,
                            );
                            self.stage = 3;
                        }
                        3 if self.scene != "import-preview" => {
                            let preview = self.app.csv_preview.as_ref().unwrap();
                            let request = db::csv_import::Request {
                                schema: self.app.csv_mapping.schema.clone(),
                                source: preview.source.clone().unwrap(),
                                options: preview.options,
                                table: self.app.csv_mapping.table.clone(),
                                columns: self.app.csv_mapping.columns.clone(),
                                destinations: self.app.csv_mapping.destinations.clone(),
                                empty_as_null: false,
                                postgres_inserts: false,
                            };
                            let mut samples = vec![request.sqlserver_sql().unwrap()];
                            samples
                                .extend(preview.rows.iter().map(|row| request.source_sample(row)));
                            self.app.csv_review = Some((request, samples));
                            self.stage = 4;
                        }
                        _ => {}
                    }
                }
                let ready = match self.scene.as_str() {
                    "import-preview" => self.stage == 3 && self.app.pending.is_none(),
                    "import-review" => self.stage == 4,
                    "import-saved" => {
                        self.stage == 5
                            && self.app.pending.is_none()
                            && self.app.csv_review.is_none()
                            && self.app.csv_preview.is_none()
                            && self.app.table_loaded
                    }
                    _ => panic!("Unknown CSV QA scene"),
                };
                if ready && self.scene == "import-saved" {
                    assert_eq!(self.app.table.rows.len(), 2);
                    assert!(
                        self.app
                            .table
                            .rows
                            .iter()
                            .any(|row| row[0] == Value::Integer(2)
                                && row[4] == Value::Text("default".into())
                                && row[5] == Value::Integer(4))
                    );
                }
                self.app.render_workspace_frame(ctx);
                if ready || self.stage == 4 {
                    self.frames += 1;
                } else {
                    self.frames = 0;
                }
                if ready
                    && self.frames >= 12
                    && self.started.elapsed() > std::time::Duration::from_secs(2)
                    && self.saved.is_none()
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                }
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
            }
        }
        let directory = tempfile::tempdir().unwrap();
        assert_eq!(
            std::env::var("RUSTABLE_SQLSERVER_QA").as_deref(),
            Ok("1"),
            "Use only the disposable SQL Server fixture"
        );
        let source = directory.path().join("customers.csv");
        std::fs::write(&source,"name,id,amount,payload\nAvery Chen,1,12345678901234.1250,00ff\nSofia Martinez,2,29.9500,4142\n").unwrap();
        let path = PathBuf::from(std::env::var_os("RUSTABLE_SQLSERVER_EDIT_CAPTURE").unwrap());
        let scene = std::env::var("RUSTABLE_SQLSERVER_EDIT_SCENE").unwrap();
        let width = std::env::var("RUSTABLE_SQLSERVER_EDIT_WIDTH")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1100.0);
        eframe::run_native(
            "SQL Server CSV import",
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
                app.prefs.appearance =
                    if std::env::var_os("RUSTABLE_SQLSERVER_EDIT_LIGHT").is_some() {
                        Appearance::Light
                    } else {
                        Appearance::Dark
                    };
                apply_theme(&cc.egui_ctx, app.prefs.appearance);
                app.connections = false;
                app.inspector = false;
                app.prefs.activity_visible = false;
                app.dispatch_authorized(
                    Command::OpenSqlServer(
                        crate::sqlserver_connection::Settings {
                            host: "localhost".into(),
                            port: 43322,
                            database: "master".into(),
                            username: "sa".into(),
                            root_certificate: Some(
                                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                                    .join("target/connection-expansion/sqlserver-tls/ca.pem"),
                            ),
                        }
                        .with_password("Rustable-SqlServer-QA-Only!42".into()),
                    ),
                    Pending::Connect(None),
                );
                Ok(Box::new(Preview {
                    app,
                    _directory: directory,
                    source,
                    path,
                    scene,
                    stage: 0,
                    frames: 0,
                    started: Instant::now(),
                    saved: None,
                }))
            }),
        )
    }
}
