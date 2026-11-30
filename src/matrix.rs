//! Experimental MCP transport into a live desktop workspaces.
//! All IO runs off the UI thread. Commands expire before admission; execution
//! returns immediately and clients inspect the same results the user sees.
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    sync::mpsc,
    time::{Duration, Instant},
};

pub(crate) const MAX_MESSAGE: u64 = 128 * 1024;
pub(crate) struct Request {
    pub name: String,
    pub arguments: Value,
    pub expires: Instant,
    pub reply: mpsc::SyncSender<Result<Value, String>>,
}
pub(crate) struct Bridge {
    pub requests: Option<mpsc::Receiver<Request>>,
    pub id: u64,
    pub demo: bool,
    pub enabled: bool,
    pub activity: String,
    pub owned: std::collections::HashSet<u64>,
    pub running_tab: Option<u64>,
    pub frame_locked: bool,
    pub connector: Option<std::sync::Arc<crate::matrix_connector::Connector>>,
    pub connector_open: bool,
    pub edit: Option<Box<crate::app::matrix_edit::Edit>>,
}

impl Bridge {
    pub(crate) fn next_id() -> u64 {
        use ring::rand::SecureRandom;
        static NEXT: std::sync::OnceLock<std::sync::atomic::AtomicU64> = std::sync::OnceLock::new();
        NEXT.get_or_init(|| {
            let mut bytes = [0u8; 8];
            ring::rand::SystemRandom::new()
                .fill(&mut bytes)
                .expect("workspace ID entropy");
            // A different process must not reuse stale IDs, and JSON clients
            // must preserve integers exactly (stay below JavaScript's 2^53).
            std::sync::atomic::AtomicU64::new(u64::from_le_bytes(bytes) & ((1u64 << 52) - 1))
        })
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }
    pub(crate) fn window() -> Self {
        Self {
            requests: None,
            id: Self::next_id(),
            demo: false,
            enabled: false,
            activity: "AI control is off for this connection".into(),
            owned: Default::default(),
            running_tab: None,
            frame_locked: false,
            connector: None,
            connector_open: false,
            edit: None,
        }
    }
    pub(crate) fn revoke(&mut self) {
        self.enabled = false;
        self.id = Self::next_id();
    }
}

pub(crate) fn definitions() -> Value {
    let tools = [
        (
            "list_workspaces",
            "List only active SQL workspaces explicitly enabled by the user. Open a connection in Rustable and choose AI > Enable AI control if this is empty. Workspace IDs change after takeover or connection/schema changes; never substitute a different workspace automatically.",
            json!({}),
        ),
        (
            "workspace",
            "Inspect the live connection, active_tab_id, editor selection, all open SQL tab IDs and catalog (up to 200 objects).",
            json!({}),
        ),
        (
            "open_query",
            "Open a new SQL tab for a separate analysis or alternative. For requests to change the current query, inspect and edit the existing tab instead. SQL is not executed.",
            json!({"title":{"type":"string"},"sql":{"type":"string"}}),
        ),
        (
            "replace_query",
            "Replace SQL in any open tab when the user requested edits to it, only if expected_sql still matches. Preserves its name and file association. Prefer begin_query_edit/append_query_edit/finish_query_edit for visible progressive edits. Never execute merely because you edited.",
            json!({"tab_id":{"type":"integer"},"expected_sql":{"type":"string"},"sql":{"type":"string"}}),
        ),
        (
            "run_query",
            "Run an open SQL tab through the visible editor, preserving Safe mode and confirmation dialogs. Requires expected_sql. Returns immediately; inspect_query reports completion. Use LIMIT.",
            json!({"tab_id":{"type":"integer"},"expected_sql":{"type":"string"}}),
        ),
        (
            "inspect_query",
            "Inspect any open SQL tab (including the user’s): SQL, selection, running/error state and a bounded preview of the selected result (20 rows, 30 columns). Does not fetch spilled rows.",
            json!({"tab_id":{"type":"integer"}}),
        ),
        (
            "begin_query_edit",
            "Start editing a requested existing tab. Read inspect_query first. expected_sql must match exactly. start/end are zero-based Unicode character offsets (end exclusive); equal offsets insert, 0..SQL length rewrites all. No text changes until append/finish. One live edit per workspace. Returns edit_id and next_sequence.",
            json!({"tab_id":{"type":"integer"},"expected_sql":{"type":"string"},"start":{"type":"integer","minimum":0},"end":{"type":"integer","minimum":0}}),
        ),
        (
            "append_query_edit",
            "Stream a replacement chunk into the visible editor. Send complete useful SQL lines/clauses as generated, in order with sequence starting at 0. Each chunk appears immediately; it replaces the selected original range on the first chunk and appends thereafter. Do not send the whole accumulated replacement again. Human edits stop the stream. Never retry an uncertain append blindly: inspect edit state first.",
            json!({"edit_id":{"type":"integer"},"sequence":{"type":"integer","minimum":0},"text":{"type":"string"}}),
        ),
        (
            "finish_query_edit",
            "Finish the current streamed replacement without executing SQL. With no chunks, deletes the selected range. Leaves the edited tab visible with Undo AI edit available. Call this before running the query.",
            json!({"edit_id":{"type":"integer"}}),
        ),
        (
            "revert_query_edit",
            "Undo the most recent AI edit only when requested and only if its text is still unchanged. Does not undo database operations.",
            json!({"edit_id":{"type":"integer"}}),
        ),
        (
            "cancel_query",
            "Cancel the currently running AI query through the normal database cancellation path.",
            json!({}),
        ),
    ];
    Value::Array(tools.into_iter().map(|(name, description, mut properties)| {
        if name != "list_workspaces" { properties["workspace_id"] = json!({"type":"integer","description":"Exact workspace ID returned by list_workspaces. Never guess or silently switch targets."}); }
        let required: Vec<_> = properties.as_object().unwrap().keys().cloned().collect();
        json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false}})
    }).collect())
}

fn message(reader: &mut impl BufRead) -> Result<Option<Value>, String> {
    let mut bytes = Vec::new();
    let count = reader
        .take(MAX_MESSAGE + 1)
        .read_until(b'\n', &mut bytes)
        .map_err(|e| e.to_string())?;
    if count == 0 {
        return Ok(None);
    }
    if count as u64 > MAX_MESSAGE {
        return Err("Request exceeds 128 KiB".into());
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| e.to_string())
}

/// Owned by the native event loop so the private session socket is removed on exit.
pub(crate) struct LaunchSocket {
    pub path: std::path::PathBuf,
    _directory: Option<tempfile::TempDir>,
}

impl LaunchSocket {
    pub fn new(explicit: Option<std::path::PathBuf>) -> std::io::Result<Self> {
        if let Some(path) = explicit {
            return Ok(Self {
                path,
                _directory: None,
            });
        }
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::Builder::new().prefix("rustable-mcp-").tempdir()?;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))?;
        Ok(Self {
            path: directory.path().join("workspace.sock"),
            _directory: Some(directory),
        })
    }
}

#[cfg(test)]
mod launch_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn ordinary_launch_owns_a_private_unique_socket_directory() {
        let first = LaunchSocket::new(None).unwrap();
        let second = LaunchSocket::new(None).unwrap();
        assert_ne!(first.path, second.path);
        let parent = first.path.parent().unwrap().to_owned();
        assert_eq!(
            std::fs::metadata(&parent).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let bridge = listen(&first.path, eframe::egui::Context::default()).unwrap();
        assert!(bridge.connector.is_some());
        assert_eq!(
            std::fs::metadata(&first.path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        drop(bridge);
        drop(first);
        assert!(!parent.exists());
        assert!(second.path.parent().unwrap().exists());
    }

    #[test]
    fn explicit_socket_directory_remains_caller_owned() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("external.sock");
        let socket = LaunchSocket::new(Some(path.clone())).unwrap();
        assert_eq!(socket.path, path);
        drop(socket);
        assert!(directory.path().exists());
    }
}

#[cfg(unix)]
pub(crate) fn listen(path: &std::path::Path, ctx: eframe::egui::Context) -> Result<Bridge, String> {
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};
    let parent = path
        .parent()
        .ok_or("Socket needs a private parent directory")?;
    let permissions = std::fs::metadata(parent)
        .map_err(|e| e.to_string())?
        .permissions();
    if permissions.mode() & 0o077 != 0 {
        return Err("Socket directory must be private (mode 0700); use mktemp -d.".into());
    }
    let connector = std::sync::Arc::new(crate::matrix_connector::Connector::new(
        &std::env::current_exe().map_err(|error| error.to_string())?,
        &std::path::absolute(path).map_err(|error| error.to_string())?,
    )?);
    let listener =
        UnixListener::bind(path).map_err(|e| format!("Cannot bind {}: {e}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    let (send, requests) = mpsc::sync_channel::<Request>(8);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
            let outcome = (|| {
                let value = message(&mut BufReader::new(&mut stream))?.ok_or("Missing request")?;
                let name = value["name"]
                    .as_str()
                    .ok_or("Missing tool name")?
                    .to_owned();
                let arguments = value["arguments"].clone();
                let (reply, receive) = mpsc::sync_channel(1);
                send.try_send(Request {
                    name,
                    arguments,
                    expires: Instant::now() + Duration::from_secs(3),
                    reply,
                })
                .map_err(|_| "Workspace unavailable or queue full")?;
                ctx.request_repaint();
                receive
                    .recv_timeout(Duration::from_secs(4))
                    .map_err(|_| "Workspace did not respond")?
            })();
            let result = match outcome {
                Ok(value) => json!({"ok":value}),
                Err(error) => json!({"error":error}),
            };
            let encoded = result.to_string();
            if encoded.len() as u64 > MAX_MESSAGE - 1024 {
                let _ = writeln!(
                    stream,
                    "{}",
                    json!({"error":"Response exceeds the 128 KiB preview budget; narrow the workspace or query."})
                );
            } else {
                let _ = writeln!(stream, "{encoded}");
            }
        }
    });
    Ok(Bridge {
        requests: Some(requests),
        id: Bridge::next_id(),
        demo: true,
        enabled: true,
        activity: "Ready for your AI client".into(),
        owned: Default::default(),
        running_tab: None,
        frame_locked: false,
        connector: Some(connector),
        connector_open: false,
        edit: None,
    })
}

/// Bound the final MCP envelope too: embedding JSON in text adds escaping.
fn result_line(id: &Value, result: Value) -> String {
    let line = json!({"jsonrpc":"2.0","id":id,"result":result}).to_string();
    if line.len() as u64 <= MAX_MESSAGE {
        return line;
    }
    json!({"jsonrpc":"2.0","id":id,"result":{"isError":true,"content":[{"type":"text","text":"Response exceeds the 128 KiB preview budget; narrow the request."}]}}).to_string()
}

/// Stdio MCP adapter. Each tool request opens a short-lived local connection.
#[cfg(unix)]
pub fn client(path: &std::path::Path) -> i32 {
    use std::os::unix::net::UnixStream;
    let mut input = std::io::stdin().lock();
    let mut output = std::io::stdout().lock();
    loop {
        let request = match message(&mut input) {
            Ok(Some(value)) => value,
            Ok(None) => return 0,
            Err(error) => {
                eprintln!("Matrix MCP: {error}");
                return 1;
            }
        };
        let Some(id) = request.get("id") else {
            continue;
        };
        if !(id.is_i64() || id.is_u64() || id.as_str().is_some_and(|id| id.len() <= 256)) {
            let error = json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Request ID must be an integer or a string of at most 256 bytes"}});
            if writeln!(output, "{error}")
                .and_then(|_| output.flush())
                .is_err()
            {
                return 0;
            }
            continue;
        }

        let result = match request["method"].as_str() {
            Some("initialize") => {
                json!({"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"rustable-matrix","version":env!("CARGO_PKG_VERSION")},"instructions":"You control explicitly enabled SQL workspaces in Rustable. Start with list_workspaces and use the exact workspace_id on every action. Read workspace to identify the active tab and inspect_query to read the user’s SQL and selection. When asked to fix or change the current query, edit that tab; use a new named tab for separate analyses or alternatives. Never edit merely because you were asked to read or explain. Use begin_query_edit, ordered append_query_edit chunks, then finish_query_edit for progressive visible edits. Reinspect and stop on conflicts; never automatically replace concurrent human changes. Editing is separate from executing SQL. Query tools return immediately; wait before polling. The user can take over at any time. Never claim a query succeeded until inspect_query confirms it. Never automatically replay a write with an unknown commit outcome. Never choose a different workspace when a target disappears. Credentials stay in Rustable. Safe mode and user confirmations govern writes; inspect the workspace before executing."})
            }
            Some("ping") => json!({}),
            Some("tools/list") => json!({"tools":definitions()}),
            Some("tools/call") => {
                let result = (|| -> Result<Value, String> {
                    let mut stream = UnixStream::connect(path).map_err(|e| {
                        format!(
                            "Open Rustable and copy its current AI connection configuration: {e}"
                        )
                    })?;
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .map_err(|e| e.to_string())?;
                    stream
                        .set_write_timeout(Some(Duration::from_secs(5)))
                        .map_err(|e| e.to_string())?;
                    writeln!(stream, "{}", request["params"]).map_err(|e| e.to_string())?;
                    let response =
                        message(&mut BufReader::new(stream))?.ok_or("Workspace disconnected")?;
                    if let Some(error) = response["error"].as_str() {
                        return Err(error.into());
                    }
                    Ok(response["ok"].clone())
                })();
                match result {
                    Ok(value) => {
                        json!({"content":[{"type":"text","text":value.to_string()}],"isError":false})
                    }
                    Err(error) => json!({"content":[{"type":"text","text":error}],"isError":true}),
                }
            }
            _ => {
                let error = json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unknown method"}});
                if writeln!(output, "{error}")
                    .and_then(|_| output.flush())
                    .is_err()
                {
                    return 0;
                }
                continue;
            }
        };
        if writeln!(output, "{}", result_line(id, result))
            .and_then(|_| output.flush())
            .is_err()
        {
            return 0;
        }
    }
}

/// Capture the manager banner once in an explicit fixture run.
#[cfg(feature = "qa")]
pub(crate) fn capture_launcher(ctx: &eframe::egui::Context) {
    let Some(prefix) = std::env::var_os("RUSTABLE_MATRIX_CAPTURE") else {
        return;
    };
    let connector = std::env::var_os("RUSTABLE_MATRIX_CONNECTOR_QA").is_some();
    if std::env::var_os("RUSTABLE_MATRIX_FIXTURE").is_none() && !connector {
        return;
    }
    if connector && ctx.cumulative_frame_nr() < 20 {
        ctx.request_repaint();
        return;
    }
    let key = eframe::egui::Id::new("matrix-launcher-capture");
    let stage = ctx.data(|d| d.get_temp::<u8>(key).unwrap_or(0));
    if stage == 0 {
        ctx.data_mut(|d| d.insert_temp(key, 1u8));
        ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Screenshot(Default::default()));
        ctx.request_repaint();
    } else if stage == 1 {
        let image = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                eframe::egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(image) = image {
            ctx.data_mut(|d| d.insert_temp(key, 2u8));
            std::thread::spawn(move || {
                let mut bytes =
                    format!("P6\n{} {}\n255\n", image.width(), image.height()).into_bytes();
                for pixel in &image.pixels {
                    bytes.extend_from_slice(&pixel.to_array()[..3]);
                }
                std::fs::write(
                    format!("{}-manager.ppm", std::path::PathBuf::from(prefix).display()),
                    bytes,
                )
                .expect("write manager capture");
            });
        }
    }
}

/// Native rendering QA: capture the completed scripted tour without OS automation.
#[cfg(feature = "qa")]
pub(crate) struct Capture {
    pub app: crate::Rustable,
    pub path: std::path::PathBuf,
    pub requested: bool,
    pub saved: Option<mpsc::Receiver<()>>,
}
#[cfg(feature = "qa")]
impl eframe::App for Capture {
    fn update(&mut self, ctx: &eframe::egui::Context, frame: &mut eframe::Frame) {
        let connector_qa = std::env::var_os("RUSTABLE_MATRIX_CONNECTOR_QA").is_some();
        let manager_qa = std::env::var_os("RUSTABLE_MATRIX_CONNECTOR_MANAGER_QA").is_some();
        if connector_qa {
            self.app.open_matrix_connector();
        }
        if manager_qa && std::env::var_os("RUSTABLE_MATRIX_CONNECTOR_GROUP_QA").is_some() {
            self.app.matrix_connector_manager_fixture();
        }
        if manager_qa {
            self.app.render_launcher(ctx);
        } else {
            self.app.update(ctx, frame);
        }
        if (connector_qa || manager_qa) && ctx.cumulative_frame_nr() < 20 {
            ctx.request_repaint();
        }
        if std::env::var_os("RUSTABLE_MATRIX_EDIT_QA").is_some() {
            self.app.matrix_shared_edit_capture(ctx, &self.path);
            return;
        }
        if std::env::var_os("RUSTABLE_MATRIX_FIXTURE").is_some() {
            self.app.matrix_fixture_capture(ctx);
            return;
        }
        if self
            .saved
            .as_ref()
            .is_some_and(|done| done.try_recv().is_ok())
        {
            self.saved = None;
        }
        let image = ctx.input(|input| {
            input.events.iter().find_map(|event| match event {
                eframe::egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(image) = image {
            let path = self.path.clone();
            let (done, saved) = mpsc::channel();
            self.saved = Some(saved);
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let mut bytes =
                    format!("P6\n{} {}\n255\n", image.width(), image.height()).into_bytes();
                for pixel in &image.pixels {
                    bytes.extend_from_slice(&pixel.to_array()[..3]);
                }
                std::fs::write(path, bytes).expect("write Matrix preview");
                let _ = done.send(());
                ctx.request_repaint();
            });
        }
        if !self.requested
            && (self.app.matrix_capture_ready()
                || ((connector_qa || manager_qa) && ctx.cumulative_frame_nr() >= 20))
        {
            self.requested = true;
            ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Screenshot(Default::default()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounds_final_mcp_envelope_after_escaping() {
        let text = "\\\"".repeat(50_000);
        let line = result_line(
            &json!(1),
            json!({"content":[{"type":"text","text":text}],"isError":false}),
        );
        assert!(line.len() as u64 <= MAX_MESSAGE);
        let value: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["result"]["isError"], true);
    }
    #[test]
    fn bounds_incoming_messages() {
        let mut too_large = std::io::Cursor::new(vec![b' '; MAX_MESSAGE as usize + 1]);
        assert!(message(&mut too_large).unwrap_err().contains("128 KiB"));
        assert_eq!(
            message(&mut std::io::Cursor::new(b"{\"id\":1}\n")).unwrap(),
            Some(json!({"id":1}))
        );
    }
}
