//! Disposable native index create/review/apply and on-demand details.
use super::*;
impl Rustable {
    pub(super) fn run_duckdb_index_preview() -> eframe::Result {
        struct Preview {
            app: Rustable,
            _directory: tempfile::TempDir,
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
                if matches!(
                    self.scene.as_str(),
                    "index-saved" | "schema-saved" | "table-saved" | "schema-drop-saved"
                ) && self.stage == 2
                    && self.app.protection.modal_open()
                    && self.frames > 8
                {
                    input.events.push(egui::Event::Key {
                        key: egui::Key::Enter,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::COMMAND,
                    });
                    self.stage = 3;
                    self.frames = 0;
                }
            }
            fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
                assert!(
                    self.started.elapsed() < std::time::Duration::from_secs(30),
                    "Index QA timeout stage={} status={} error={:?}",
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
                        0 if self.app.engine == "DuckDB"
                            || (self.scene == "schema-triggers" && self.app.engine == "SQLite") =>
                        {
                            self.app.safe = false;
                            self.app.open_table(if self.app.engine == "SQLite" {
                                "customers".into()
                            } else {
                                "\"main\".\"customers\"".into()
                            });
                            self.stage = 1;
                        }
                        1 if self.app.table_loaded => {
                            let schema = self.scene.starts_with("schema-")
                                || self.scene.starts_with("table-");
                            self.app.view = if self.scene == "schema-triggers" {
                                View::Triggers
                            } else if schema {
                                View::Structure
                            } else {
                                View::Indexes
                            };
                            if schema || self.app.details_loaded {
                                if matches!(
                                    self.scene.as_str(),
                                    "schema-structure" | "index-list" | "schema-triggers"
                                ) {
                                    // Actual driver metadata with no pending draft or write.
                                } else if self.scene == "schema-ddl" {
                                    self.app.dispatch(
                                        Command::Definition(self.app.browse.table.clone()),
                                        Pending::Export,
                                    );
                                } else if self.scene == "schema-properties" {
                                    let column = self
                                        .app
                                        .columns
                                        .iter()
                                        .find(|column| column.name == "name")
                                        .unwrap();
                                    self.app.alter_column = Some(AlterDraft {
                                        table: self.app.browse.table.clone(),
                                        column: column.name.clone(),
                                        data_type: column.data_type.clone(),
                                        original_type: column.data_type.clone(),
                                        not_null: column.not_null,
                                        original_not_null: column.not_null,
                                        default_kind: 5,
                                        default_text: "Unknown customer".into(),
                                        error: None,
                                    });
                                } else if self.scene.starts_with("table-") {
                                    let draft = sql_schema_editor::TableDraft::qa_fixture();
                                    if self.scene == "table-draft" {
                                        self.app.create_table = Some(draft);
                                    } else {
                                        self.app.changes = vec![draft.change().unwrap()];
                                        self.app.record_changes();
                                        self.app.preview_changes();
                                    }
                                } else if self.scene == "schema-draft" {
                                    self.app.add_column = Some(ColumnDraft {
                                        table: self.app.browse.table.clone(),
                                        name: "tier".into(),
                                        data_type: "VARCHAR".into(),
                                        not_null: true,
                                        default_kind: 4,
                                        default_text: "standard".into(),
                                        error: None,
                                    });
                                } else if self.scene.starts_with("schema-drop-") {
                                    self.app.changes = vec![Change::DropColumn {
                                        table: self.app.browse.table.clone(),
                                        column: "obsolete".into(),
                                    }];
                                    self.app.selected_column =
                                        self.app.columns.iter().position(|c| c.name == "obsolete");
                                    self.app.record_changes();
                                    self.app.preview_changes();
                                } else if schema {
                                    self.app.changes = vec![
                                        Change::AddColumn {
                                            table: self.app.browse.table.clone(),
                                            definition: db::ColumnDefinition {
                                                name: "tier".into(),
                                                data_type: "VARCHAR".into(),
                                                not_null: true,
                                                default: Some(Value::Text("standard".into())),
                                            },
                                        },
                                        Change::RenameColumn {
                                            table: self.app.browse.table.clone(),
                                            from: "name".into(),
                                            to: "full_name".into(),
                                        },
                                    ];
                                    self.app.record_changes();
                                    self.app.preview_changes();
                                } else if self.scene == "index-draft" {
                                    self.app.index_draft = Some(IndexDraft {
                                        table: self.app.browse.table.clone(),
                                        name: "customers_name_idx".into(),
                                        available_columns: vec![
                                            "id".into(),
                                            "name".into(),
                                            "email".into(),
                                        ],
                                        keys: vec![("name".into(), false), ("email".into(), false)],
                                        unique: false,
                                    });
                                } else {
                                    self.app.changes = vec![Change::CreateIndex {
                                        table: self.app.browse.table.clone(),
                                        name: "customers_name_idx".into(),
                                        columns: vec![("name".into(), false)],
                                        unique: false,
                                    }];
                                    self.app.record_changes();
                                    self.app.preview_changes();
                                }
                                self.stage = 2;
                            }
                        }
                        _ => {}
                    }
                }
                let ready = match self.scene.as_str() {
                    "index-draft" | "schema-draft" | "table-draft" | "schema-properties"
                    | "schema-structure" | "index-list" => self.stage == 2,
                    "schema-triggers" => {
                        self.stage == 2 && self.app.pending.is_none() && self.app.details_loaded
                    }
                    "schema-ddl" => {
                        self.stage == 2
                            && self.app.pending.is_none()
                            && self.app.ddl_preview.is_some()
                    }
                    "index-review" | "schema-review" | "table-review" | "schema-drop-review" => {
                        self.app.protection.modal_open()
                    }
                    "schema-saved" | "table-saved" | "schema-drop-saved" => {
                        self.stage == 3
                            && self.app.pending.is_none()
                            && self.app.table_loaded
                            && self.app.changes.is_empty()
                    }
                    "index-saved" => {
                        self.stage == 3
                            && self.app.pending.is_none()
                            && self.app.details_loaded
                            && self.app.changes.is_empty()
                    }
                    _ => panic!("Unknown index QA scene"),
                };
                if ready && self.scene == "index-saved" {
                    assert!(
                        self.app
                            .indexes
                            .iter()
                            .any(|i| i.name == "customers_name_idx")
                    );
                    assert!(self.app.indexes.iter().any(|i| i.origin == "pk"));
                    assert!(self.app.indexes.iter().any(|i| i.origin == "u"));
                }
                if ready && self.scene == "schema-drop-saved" {
                    assert!(!self.app.columns.iter().any(|c| c.name == "obsolete"));
                    assert!(self.app.columns.iter().any(|c| c.name == "id" && c.pk));
                }
                if ready && self.scene == "table-saved" {
                    assert_eq!(self.app.browse.table, "\"main\".\"customer_notes\"");
                    assert!(self.app.columns.iter().any(|c| c.name == "id" && c.pk));
                    assert!(self.app.columns.iter().any(|c| c.name == "note"
                        && c.not_null
                        && c.default.contains("Follow up")));
                    self.app.view = View::Structure;
                }
                if ready && self.scene == "schema-saved" {
                    assert!(self.app.columns.iter().any(|column| column.name == "tier"
                        && column.not_null
                        && column.default.contains("standard")));
                    assert!(
                        self.app
                            .columns
                            .iter()
                            .any(|column| column.name == "full_name")
                    );
                    assert!(
                        self.app
                            .columns
                            .iter()
                            .any(|column| column.name == "id" && column.pk)
                    );
                }
                self.app.render_workspace_frame(ctx);
                if ready || self.app.protection.modal_open() {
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
        let mut database = directory.path().join("indexes.duckdb");
        let connection = ::duckdb::Connection::open(&database).unwrap();
        connection.execute_batch("CREATE TABLE customers(id INTEGER PRIMARY KEY,name VARCHAR,email VARCHAR UNIQUE,CHECK(length(name)>0)); INSERT INTO customers VALUES(1,'Avery Chen','avery@example.test'),(2,'Sofia Martinez','sofia@example.test')").unwrap();
        if std::env::var("RUSTABLE_DUCKDB_EDIT_SCENE").is_ok_and(|s| s.starts_with("schema-drop-"))
        {
            connection
                .execute_batch("ALTER TABLE customers ADD COLUMN obsolete INTEGER DEFAULT 42")
                .unwrap();
        }
        if std::env::var("RUSTABLE_DUCKDB_EDIT_SCENE").is_ok_and(|scene| {
            matches!(
                scene.as_str(),
                "schema-structure" | "schema-ddl" | "schema-properties" | "index-list"
            )
        }) {
            connection.execute_batch("ALTER TABLE customers ADD COLUMN created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP; ALTER TABLE customers ADD COLUMN customer_service_note_with_a_deliberately_long_name VARCHAR DEFAULT 'Contact customer before changing delivery details'; CREATE INDEX customers_name_created_at_idx ON customers(name,created_at)").unwrap();
        }
        drop(connection);
        let path = PathBuf::from(std::env::var_os("RUSTABLE_DUCKDB_EDIT_CAPTURE").unwrap());
        let scene = std::env::var("RUSTABLE_DUCKDB_EDIT_SCENE").unwrap();
        if scene == "schema-triggers" {
            database = directory.path().join("triggers.sqlite");
            let sqlite = rusqlite::Connection::open(&database).unwrap();
            sqlite.execute_batch("CREATE TABLE customers(id INTEGER PRIMARY KEY, name TEXT NOT NULL, email TEXT UNIQUE); CREATE TABLE customer_events(customer_id INTEGER, old_name TEXT, new_name TEXT); CREATE TRIGGER customer_name_audit AFTER UPDATE OF name ON customers BEGIN INSERT INTO customer_events(customer_id,old_name,new_name) VALUES(OLD.id,OLD.name,NEW.name); END; CREATE TRIGGER protect_customer_name BEFORE UPDATE OF name ON customers WHEN length(NEW.name)=0 BEGIN SELECT RAISE(ABORT,'Customer name is required'); END; INSERT INTO customers VALUES(1,'Avery Chen','avery@example.test')").unwrap();
        }
        let width = std::env::var("RUSTABLE_DUCKDB_EDIT_WIDTH")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1100.0);
        eframe::run_native(
            "Schema review",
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
                app.dispatch_authorized(
                    if scene == "schema-triggers" {
                        Command::Open(Some(database))
                    } else {
                        Command::OpenDuckDb(crate::duckdb_connection::Settings {
                            path: database,
                            ..Default::default()
                        })
                    },
                    Pending::Connect(None),
                );
                Ok(Box::new(Preview {
                    app,
                    _directory: directory,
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
