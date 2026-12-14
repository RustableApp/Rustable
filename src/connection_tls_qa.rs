//! Shared production-layout fixture for regression checks and native captures.
use super::*;

fn fixture(ctx: &egui::Context) -> Rustable {
    let mut app = Rustable::with_optional_connection(ctx, Preferences::default(), None, None);
    app.connections = true;
    let profile = crate::connection_profiles::PostgresProfile {
        host: "database.example.test".into(),
        tls: crate::connection::PostgresTlsMode::Require,
        ..Default::default()
    };
    app.connection_manager.draft = Some(crate::connection_profiles::Profile::draft(
        "Private PostgreSQL".into(),
        crate::connection_profiles::ConnectionKind::Postgres(profile),
    ));
    if let Ok(kind) = std::env::var("RUSTABLE_TLS_REDIS") {
        let mut settings = crate::redis_settings::Settings {
            host: "cache.example.test".into(),
            verify_tls: std::env::var_os("RUSTABLE_TLS_UNVERIFIED").is_none(),
            ..Default::default()
        };
        if kind == "sentinel" {
            settings.sentinel = Some(Default::default());
        }
        if kind == "cluster" {
            settings.cluster = true;
        }
        if std::env::var_os("RUSTABLE_TLS_CERTIFICATES").is_some() {
            settings.root_certificate = Some("/certificates/root-ca.pem".into());
            settings.client_certificate = Some("/certificates/client.pem".into());
            settings.client_key = Some("/certificates/client-key.pem".into());
            if let Some(sentinel) = &mut settings.sentinel {
                sentinel.root_certificate = Some("/certificates/sentinel-ca.pem".into());
                sentinel.client_certificate = Some("/certificates/sentinel-client.pem".into());
                sentinel.client_key = Some("/certificates/sentinel-key.pem".into());
            }
        }
        if kind == "forward" {
            settings.port_forwards = vec![crate::redis_settings::PortForward {
                host: settings.host.clone(),
                port: 6379,
                local_port: 16379,
            }];
        }
        app.connection_manager.draft = Some(crate::connection_profiles::Profile::draft(
            "Forwarded cache".into(),
            ConnectionKind::Redis(Box::new(settings)),
        ));
    }
    if let Ok(engine) = std::env::var("RUSTABLE_TLS_MYSQL") {
        let config = crate::connection_profiles::MysqlProfile {
            root_certificate: Some("/certificates/root-ca.pem".into()),
            ..Default::default()
        };
        let connection = if engine == "mariadb" {
            ConnectionKind::MariaDb(config)
        } else {
            ConnectionKind::Mysql(config)
        };
        app.connection_manager.draft = Some(Profile::draft("Database preview".into(), connection));
    }
    if let Ok(engine) = std::env::var("RUSTABLE_CONNECTOR_PREVIEW") {
        use crate::document_connection::{Engine as D, Settings as DS};
        use crate::service_connection::{Engine as S, Settings as SS};
        let connection = match engine.as_str() {
            "sqlite" => Some(ConnectionKind::SQLite {
                path: "/data/local.sqlite".into(),
            }),
            "singlestore" => Some(ConnectionKind::SingleStore(Default::default())),
            "bigquery" => {
                let mut settings = crate::cloud_warehouse_connection::Settings::new(
                    crate::cloud_warehouse_connection::Engine::BigQuery,
                );
                settings.project = "rustable-preview".into();
                settings.database = "analytics".into();
                Some(ConnectionKind::Warehouse(settings))
            }
            "snowflake" => {
                let mut settings = crate::cloud_warehouse_connection::Settings::new(
                    crate::cloud_warehouse_connection::Engine::Snowflake,
                );
                settings.endpoint = "https://preview.snowflakecomputing.com".into();
                settings.database = "ANALYTICS".into();
                settings.warehouse = "COMPUTE_WH".into();
                Some(ConnectionKind::Warehouse(settings))
            }
            "redshift" | "cockroach" | "greenplum" => {
                let mut settings = crate::pg_compatible::Settings::new(match engine.as_str() {
                    "redshift" => crate::pg_compatible::Engine::Redshift,
                    "cockroach" => crate::pg_compatible::Engine::Cockroach,
                    _ => crate::pg_compatible::Engine::Greenplum,
                });
                settings.connection.host = "warehouse.example.test".into();
                settings.connection.user = "analyst".into();
                Some(ConnectionKind::PgCompatible(settings))
            }
            "duckdb" => Some(ConnectionKind::DuckDb(crate::duckdb_connection::Settings {
                path: "/data/analytics.duckdb".into(),
                ..Default::default()
            })),
            "cassandra" => Some(ConnectionKind::Cassandra(
                crate::cassandra_connection::Settings {
                    keyspace: "analytics".into(),
                    ..Default::default()
                },
            )),
            "influx" => Some(ConnectionKind::InfluxDb(
                crate::influx_connection::Settings {
                    database: "metrics".into(),
                    organization: "engineering".into(),
                    ..Default::default()
                },
            )),
            "athena" => Some(ConnectionKind::Athena(Default::default())),
            "dameng" => {
                let mut settings =
                    crate::jdbc_connection::Settings::new(crate::jdbc_connection::Engine::Dameng);
                settings.username = "analyst".into();
                Some(ConnectionKind::Jdbc(settings))
            }
            "oracle" | "vertica" => {
                let mut settings = crate::jdbc_connection::Settings::new(if engine == "oracle" {
                    crate::jdbc_connection::Engine::Oracle
                } else {
                    crate::jdbc_connection::Engine::Vertica
                });
                settings.username = "analyst".into();
                settings.database = if engine == "oracle" {
                    "FREEPDB1"
                } else {
                    "analytics"
                }
                .into();
                settings.host = "database.example.test".into();
                Some(ConnectionKind::Jdbc(settings))
            }
            "sqlserver" => {
                let settings = crate::sqlserver_connection::Settings {
                    username: "analyst".into(),
                    host: "sql.example.test".into(),
                    ..Default::default()
                };
                Some(ConnectionKind::SqlServer(settings))
            }
            "dynamo" => Some(ConnectionKind::DynamoDb(Default::default())),
            "clickhouse" => Some(ConnectionKind::Service(SS::new(S::ClickHouse))),
            "libsql" => {
                let mut settings = SS::new(S::Libsql);
                settings.endpoint = "https://sample.turso.io".into();
                Some(ConnectionKind::Service(settings))
            }
            "d1" => {
                let mut settings = SS::new(S::CloudflareD1);
                settings.account_id = "example-account".into();
                settings.database = "example-database".into();
                Some(ConnectionKind::Service(settings))
            }
            "mongo" => Some(ConnectionKind::Document(DS::for_engine(D::MongoDb))),
            "elastic" => Some(ConnectionKind::Document(DS::for_engine(D::Elasticsearch))),
            "picker" => {
                let mut picker = crate::connector_picker::Picker::default();
                picker.search = std::env::var("RUSTABLE_CONNECTOR_SEARCH").unwrap_or_default();
                app.connection_manager.new_connection = Some(picker);
                None
            }
            _ => None,
        };
        if let Some(mut connection) = connection {
            if let ConnectionKind::InfluxDb(settings) = &mut connection {
                match std::env::var("RUSTABLE_CONNECTOR_VERSION").as_deref() {
                    Ok("1") => {
                        settings.version = crate::influx_connection::Version::V1InfluxQl;
                        settings.username = "analyst".into();
                    }
                    Ok("3") => {
                        settings.version = crate::influx_connection::Version::V3Sql;
                        settings.endpoint = "https://metrics.example.test:8181".into();
                    }
                    _ => {}
                }
            }
            if let ConnectionKind::Document(settings) = &mut connection
                && let Ok(auth) = std::env::var("RUSTABLE_CONNECTOR_AUTH")
            {
                settings.authentication = if auth == "key" {
                    crate::document_connection::Authentication::ApiKey
                } else {
                    crate::document_connection::Authentication::Password
                };
                settings.username = "analyst".into();
            }
            if let Ok(source) = std::env::var("RUSTABLE_AWS_AUTH") {
                let auth = match &mut connection {
                    ConnectionKind::DynamoDb(settings) => Some(&mut settings.authentication),
                    ConnectionKind::Athena(settings) => Some(&mut settings.aws.authentication),
                    _ => None,
                };
                if let Some(auth) = auth {
                    *auth = if source == "profile" {
                        crate::aws_connection::Authentication::Profile {
                            name: "analytics-development".into(),
                        }
                    } else {
                        crate::aws_connection::Authentication::DefaultChain
                    };
                }
            }
            app.connection_manager.draft =
                Some(Profile::draft("Analytics development".into(), connection));
        }
    }
    #[cfg(feature = "qa")]
    if std::env::var_os("RUSTABLE_CLICK_INTERACTIVE").is_some() {
        for name in ["Click QA first", "Click QA second"] {
            let id = app
                .prefs
                .saved_connections
                .add_profile(Profile::draft(
                    name.into(),
                    ConnectionKind::SQLite {
                        path: std::path::PathBuf::from(":memory:"),
                    },
                ))
                .unwrap();
            app.connection_manager
                .select(app.prefs.saved_connections.profile(id).unwrap().clone());
        }
    }
    app
}

#[cfg(feature = "qa")]
impl Rustable {
    pub fn run_connection_tls_preview() -> eframe::Result {
        struct Preview {
            app: Rustable,
            logo_sheet: bool,
            interactive: bool,
            native_count: u32,
            frame: usize,
            menu: bool,
            scroll: bool,
            started: std::time::Instant,
            requested: bool,
            path: std::path::PathBuf,
            saved: Option<std::sync::mpsc::Receiver<()>>,
        }
        impl eframe::App for Preview {
            fn persist_egui_memory(&self) -> bool {
                false
            }
            fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
                if !self.interactive {
                    input.time = Some(self.frame as f64 / 60.0);
                }
                if std::env::var_os("RUSTABLE_JDBC_RUNTIME_PREVIEW").is_some()
                    && (3..=4).contains(&self.frame)
                {
                    let pos = egui::pos2(350.0, 548.0);
                    input.events.push(egui::Event::PointerMoved(pos));
                    input.events.push(egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: self.frame == 3,
                        modifiers: egui::Modifiers::NONE,
                    });
                }
                for event in &input.events {
                    if let egui::Event::PointerClickCount(count) = event {
                        self.native_count = *count;
                    }
                }
                if self.scroll && (2..6).contains(&self.frame) {
                    input
                        .events
                        .push(egui::Event::PointerMoved(egui::pos2(800.0, 500.0)));
                    input.events.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -140.0),
                        modifiers: egui::Modifiers::NONE,
                    });
                }
            }
            fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
                if self.saved.as_ref().is_some_and(|rx| rx.try_recv().is_ok()) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                let screenshot = ctx.input(|input| {
                    input.events.iter().find_map(|event| {
                        if let egui::Event::Screenshot { image, .. } = event {
                            Some(image.clone())
                        } else {
                            None
                        }
                    })
                });
                if let Some(image) = screenshot {
                    let path = self.path.clone();
                    let (tx, rx) = std::sync::mpsc::channel();
                    self.saved = Some(rx);
                    std::thread::spawn(move || {
                        let mut data =
                            format!("P6\n{} {}\n255\n", image.width(), image.height()).into_bytes();
                        for pixel in &image.pixels {
                            data.extend_from_slice(&pixel.to_array()[..3]);
                        }
                        std::fs::write(path, data).expect("write native TLS screenshot");
                        let _ = tx.send(());
                    });
                }
                if self.menu && self.frame == 2 {
                    ctx.data_mut(|data| data.insert_temp(egui::Id::new("tls-preview-open"), true));
                }
                if self.logo_sheet {
                    egui::CentralPanel::default().show(ctx, crate::icons::connector_logo_sheet);
                } else {
                    self.app.connections_window(ctx);
                }
                if !self.interactive
                    && !self.requested
                    && self.frame >= 20
                    && (!self.menu
                        || self.started.elapsed() >= std::time::Duration::from_millis(600))
                {
                    self.requested = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                }
                self.frame += 1;
                if self.interactive {
                    egui::Window::new("Native input QA")
                        .anchor(egui::Align2::RIGHT_BOTTOM, [-12.0, -12.0])
                        .show(ctx, |ui| {
                            ui.label(format!("Native click count: {}", self.native_count));
                            ui.label(format!(
                                "Connection requests: {}",
                                self.app.window_requests.len()
                            ));
                            ui.label(format!("SQL selection: {:?}", self.app.tabs[0].cursor));
                        });
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                }
            }
        }
        let path = std::path::PathBuf::from(std::env::var_os("RUSTABLE_TLS_CAPTURE").unwrap());
        let light = std::env::var_os("RUSTABLE_TLS_LIGHT").is_some();
        let width = std::env::var("RUSTABLE_TLS_WIDTH")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(1280.0);
        eframe::run_native(
            "Connection TLS preview",
            eframe::NativeOptions {
                viewport: egui::ViewportBuilder::default().with_inner_size([width, 760.0]),
                persist_window: false,
                persistence_path: Some(
                    path.with_extension(format!("state-{}", std::process::id())),
                ),
                ..Default::default()
            },
            Box::new(move |cc| {
                crate::fonts::install(&cc.egui_ctx);
                let mut app = fixture(&cc.egui_ctx);
                app.prefs.appearance = if std::env::var_os("RUSTABLE_QUERY_SOLARIZED").is_some() {
                    if light {
                        Appearance::SolarizedLight
                    } else {
                        Appearance::SolarizedDark
                    }
                } else if light {
                    Appearance::Light
                } else {
                    Appearance::Dark
                };
                apply_theme(&cc.egui_ctx, app.prefs.appearance);
                Ok(Box::new(Preview {
                    app,
                    logo_sheet: std::env::var_os("RUSTABLE_CONNECTOR_LOGO_SHEET").is_some(),
                    interactive: std::env::var_os("RUSTABLE_CLICK_INTERACTIVE").is_some(),
                    native_count: 0,
                    frame: 0,
                    started: std::time::Instant::now(),
                    requested: false,
                    menu: std::env::var_os("RUSTABLE_TLS_MENU").is_some(),
                    scroll: std::env::var_os("RUSTABLE_TLS_SCROLL").is_some(),
                    path,
                    saved: None,
                }))
            }),
        )
    }
}
