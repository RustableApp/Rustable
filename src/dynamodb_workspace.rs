//! DynamoDB's explicit key queries and evaluated-item pages share Rustable controls.
use crate::{
    aws_connection::{Credentials, Settings},
    dynamodb_backend::{self as db, Mode, Request},
};
use eframe::egui;
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

const PAGE_SIZE: usize = 100;
const JSON_LIMIT: usize = 64 * 1024;
#[path = "dynamodb_item_editor.rs"]
mod item_editor;
#[path = "dynamodb_query_builder.rs"]
pub(crate) mod query_builder;
#[path = "dynamodb_table_editor.rs"]
mod table_editor;
#[path = "dynamodb_transfer_view.rs"]
mod transfer_view;
use db::mutation::{self, Kind as MutationKind};
fn ordered_key_names(keys: &[db::Key], mode: Mode) -> Vec<String> {
    let mut keys: Vec<_> = keys.iter().collect();
    if mode == Mode::Query {
        keys.sort_by_key(|key| key.partition);
    }
    keys.into_iter().map(|key| key.name.clone()).collect()
}
fn key_label(value: &Value, keys: &[String]) -> String {
    keys.iter()
        .map(|key| {
            let Some(value) = value.get(key) else {
                return format!("— ({key})");
            };
            if let Some(object) = value.as_object()
                && object.len() == 1
                && let Some((kind, raw)) = object.iter().next()
                && matches!(kind.as_str(), "S" | "N" | "B")
                && let Some(raw) = raw.as_str()
            {
                // DynamoDB key values are bounded by the service. Retain their exact
                // scalar representation, including arbitrary-precision numeric text.
                let text: String = raw.chars().take(4096).collect();
                return format!(
                    "{text}{} ({key}: {kind})",
                    if raw.chars().nth(4096).is_some() {
                        "…"
                    } else {
                        ""
                    }
                );
            }
            format!(
                "{} ({key})",
                crate::document_backend::serialized_preview(value)
            )
        })
        .collect::<Vec<_>>()
        .join(" · ")
}
fn item_preview(value: &Value, keys: &[String]) -> String {
    struct Fields<'a>(&'a Value, &'a [String]);
    impl serde::Serialize for Fields<'_> {
        fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            use serde::ser::SerializeMap;
            let Some(object) = self.0.as_object() else {
                return self.0.serialize(serializer);
            };
            let mut map = serializer.serialize_map(None)?;
            for (name, value) in object {
                if !self.1.contains(name) {
                    map.serialize_entry(name, value)?;
                }
            }
            map.end()
        }
    }
    crate::document_backend::serialized_preview(&Fields(value, keys))
}
enum Job {
    Tables(Option<String>),
    Describe(String),
    Ttl(String),
    Read(Request, Vec<String>),
    Item(String, Value),
    Prepare(
        MutationKind,
        String,
        Vec<db::Key>,
        Option<Value>,
        Option<String>,
    ),
    Write(Box<mutation::Plan>),
    PrepareManagement(Box<(db::management::Change, Option<db::Table>)>),
    Manage(Box<db::management::Plan>),
    StageImport(
        std::path::PathBuf,
        Box<db::Table>,
        Arc<std::sync::atomic::AtomicU64>,
    ),
    Import(String, Arc<std::sync::atomic::AtomicU64>),
    ReconcileImport,
    DiscardImport,
    Export(
        Request,
        std::path::PathBuf,
        Arc<std::sync::atomic::AtomicU64>,
    ),
}
enum Output {
    Tables(db::Tables),
    Table(Box<db::Table>),
    Ttl(db::management::Ttl),
    Page(db::Page, Vec<String>),
    Item(Option<(Value, String)>),
    Prepared(Box<mutation::Plan>, String),
    Written(mutation::Outcome),
    ManagementPrepared(Box<db::management::Plan>, String),
    ManagementWritten(Box<db::management::Outcome>),
    ImportPreview(db::transfer::Preview),
    Imported(db::transfer::Report),
    Exported(db::transfer::ExportReport),
    Reconciled(String),
    ImportDiscarded,
}
struct Reply {
    id: u64,
    result: crate::aws_http::Result<Output>,
}
struct Worker {
    sender: mpsc::SyncSender<(u64, Job, Arc<AtomicBool>)>,
    receiver: mpsc::Receiver<Reply>,
}
impl Worker {
    fn spawn(settings: Settings, credentials: Credentials, ctx: egui::Context) -> Self {
        let (sender, jobs) = mpsc::sync_channel::<(u64, Job, Arc<AtomicBool>)>(1);
        let (replies, receiver) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let session = db::Session::connect(settings, credentials);
            let mut staged: Option<db::transfer::Snapshot> = None;
            while let Ok((id, job, cancel)) = jobs.recv() {
                let result = match &session {
                    Err(error) => Err(error.clone()),
                    Ok(session) => match job {
                        Job::StageImport(path, table, progress) => {
                            staged = None;
                            db::transfer::stage(&path, *table, &cancel, &progress).map(|snapshot| {
                                let preview = snapshot.preview.clone();
                                staged = Some(snapshot);
                                Output::ImportPreview(preview)
                            })
                        }
                        Job::Import(id, progress) => staged
                            .as_mut()
                            .filter(|snapshot| snapshot.preview.id == id)
                            .ok_or_else(|| {
                                crate::aws_http::Error::message(
                                    "Import snapshot is no longer available; choose the file again",
                                )
                            })
                            .map(|snapshot| {
                                Output::Imported(session.import(
                                    snapshot,
                                    &cancel,
                                    &progress,
                                    || ctx.request_repaint(),
                                ))
                            }),
                        Job::ReconcileImport => staged
                            .as_mut()
                            .ok_or_else(|| {
                                crate::aws_http::Error::message(
                                    "Import snapshot is no longer available",
                                )
                            })
                            .and_then(|snapshot| session.reconcile_import(snapshot, &cancel))
                            .map(Output::Reconciled),
                        Job::DiscardImport => {
                            staged = None;
                            Ok(Output::ImportDiscarded)
                        }
                        Job::Export(request, path, progress) => session
                            .export(request, &path, &cancel, &progress, || ctx.request_repaint())
                            .map(Output::Exported),
                        Job::Ttl(table) => session.ttl(&table, &cancel).map(Output::Ttl),
                        Job::PrepareManagement(input) => {
                            db::management::prepare(&input.0, input.1.as_ref()).map(|plan| {
                                let json =
                                    serde_json::to_string_pretty(&plan.body).unwrap_or_default();
                                Output::ManagementPrepared(Box::new(plan), json)
                            })
                        }
                        Job::Manage(plan) => Ok(Output::ManagementWritten(Box::new(
                            session.manage(&plan, &cancel),
                        ))),
                        Job::Item(table, key) => session.item(&table, &key, &cancel).map(|item| {
                            Output::Item(item.map(|value| {
                                let text = serde_json::to_string_pretty(&value).unwrap_or_default();
                                (value, text)
                            }))
                        }),
                        Job::Prepare(kind, table, keys, original, draft) => draft
                            .as_deref()
                            .map(mutation::parse)
                            .transpose()
                            .and_then(|desired| {
                                mutation::prepare(kind, &table, &keys, original.as_ref(), desired)
                            })
                            .map(|plan| {
                                let text =
                                    serde_json::to_string_pretty(&plan.body).unwrap_or_default();
                                Output::Prepared(Box::new(plan), text)
                            }),
                        Job::Write(plan) => Ok(Output::Written(session.write(&plan, &cancel))),
                        Job::Tables(after) => session
                            .tables(after.as_deref(), &cancel)
                            .map(Output::Tables),
                        Job::Describe(table) => session
                            .describe(&table, &cancel)
                            .map(|table| Output::Table(Box::new(table))),
                        Job::Read(request, keys) => {
                            session.read(&request, &cancel).map(|mut page| {
                                let labels = page
                                    .items
                                    .iter_mut()
                                    .map(|item| {
                                        let label = key_label(&item.value, &keys);
                                        item.preview = item_preview(&item.value, &keys);
                                        label
                                    })
                                    .collect();
                                Output::Page(page, labels)
                            })
                        }
                    },
                };
                if replies.send(Reply { id, result }).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        Self { sender, receiver }
    }
}
#[derive(Clone)]
enum Navigation {
    ManagementLoad,
    ManagementPrepare,
    ManagementWrite,
    TransferStage,
    TransferImport,
    TransferExport,
    TransferReconcile,
    MutationLoad,
    MutationPrepare,
    MutationWrite,
    Catalog(bool),
    Describe,
    Read {
        request: Request,
        page: usize,
        reset: bool,
    },
}
struct Pending {
    id: u64,
    navigation: Navigation,
    cancel: Arc<AtomicBool>,
}
pub(crate) struct Workspace {
    safe_mode: bool,
    mutation_editor: Option<item_editor::Editor>,
    table_editor: Option<table_editor::Editor>,
    transfer_editor: Option<transfer_view::Editor>,
    worker: Option<Worker>,
    reconnect: Option<(Settings, Credentials)>,
    pub connected: bool,
    region: String,
    tables: Vec<String>,
    next_table: Option<String>,
    search: String,
    visible: Vec<usize>,
    selected_table: Option<String>,
    table: Option<db::Table>,
    index: Option<String>,
    mode: Mode,
    query_parameters: String,
    scan_parameters: String,
    key_value: String,
    sort: query_builder::Sort,
    advanced_query: bool,
    builder_parameters: String,
    builder_error: Option<String>,
    pending: Option<Pending>,
    sequence: u64,
    executed: Option<Request>,
    page: db::Page,
    labels: Vec<String>,
    cursors: crate::cursor_history::CursorHistory<Value>,
    page_index: usize,
    selected_item: Option<usize>,
    inspector: bool,
    reset_split: bool,
    error: Option<String>,
    notice: Option<String>,
}
impl Drop for Workspace {
    fn drop(&mut self) {
        if let Some(pending) = &self.pending {
            pending.cancel.store(true, Ordering::Relaxed);
        }
    }
}
impl Workspace {
    pub fn new(settings: Settings, credentials: Credentials, ctx: egui::Context) -> Self {
        let region = settings.region.clone();
        let restart = (settings.clone(), credentials.clone());
        let worker = Worker::spawn(settings, credentials, ctx);
        let mut this = Self::empty(region);
        this.worker = Some(worker);
        this.reconnect = Some(restart);
        this.submit(Job::Tables(None), Navigation::Catalog(false));
        this
    }
    fn empty(region: String) -> Self {
        Self {
            safe_mode: true,
            mutation_editor: None,
            table_editor: None,
            transfer_editor: None,
            worker: None,
            reconnect: None,
            connected: false,
            region,
            tables: vec![],
            next_table: None,
            search: String::new(),
            visible: vec![],
            selected_table: None,
            table: None,
            index: None,
            mode: Mode::Query,
            query_parameters: "{}".into(),
            scan_parameters: "{}".into(),
            key_value: String::new(),
            sort: Default::default(),
            advanced_query: false,
            builder_parameters: "{}".into(),
            builder_error: None,
            pending: None,
            sequence: 0,
            executed: None,
            page: db::Page::default(),
            labels: vec![],
            cursors: Default::default(),
            page_index: 0,
            selected_item: None,
            inspector: false,
            reset_split: false,
            error: None,
            notice: None,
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
        self.submit(Job::Tables(None), Navigation::Catalog(false));
    }
    pub(crate) fn has_staged_changes(&self) -> bool {
        self.mutation_editor
            .as_ref()
            .is_some_and(|editor| !editor.locked || editor.unknown || editor.error.is_some())
            || self
                .table_editor
                .as_ref()
                .is_some_and(table_editor::Editor::staged)
            || self
                .transfer_editor
                .as_ref()
                .is_some_and(transfer_view::Editor::staged)
    }
    pub(crate) fn discard_staged_changes(&mut self) {
        if self.pending.as_ref().is_some_and(|pending| {
            matches!(
                pending.navigation,
                Navigation::MutationWrite
                    | Navigation::ManagementWrite
                    | Navigation::TransferImport
            )
        }) {
            return;
        }
        if let Some(pending) = &self.pending
            && matches!(
                pending.navigation,
                Navigation::MutationLoad
                    | Navigation::MutationPrepare
                    | Navigation::ManagementLoad
                    | Navigation::ManagementPrepare
            )
        {
            pending.cancel.store(true, Ordering::Relaxed);
        }
        self.mutation_editor = None;
        self.table_editor = None;
        self.transfer_editor = None;
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    fn submit(&mut self, job: Job, navigation: Navigation) {
        if self.safe_mode && matches!(&job, Job::Write(_) | Job::Manage(_) | Job::Import(..)) {
            self.error = Some("Turn off Safe mode before applying changes.".into());
            if let Some(editor) = &mut self.mutation_editor {
                editor.error = self.error.clone();
            }
            if let Some(editor) = &mut self.table_editor {
                editor.error = self.error.clone();
            }
            if let Some(editor) = &mut self.transfer_editor {
                editor.error = self.error.clone();
            }
            return;
        }
        if self.busy() {
            return;
        }
        let id = self.sequence.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.sender.try_send((id, job, cancel.clone())).is_ok())
        {
            self.sequence = id;
            self.pending = Some(Pending {
                id,
                navigation,
                cancel,
            });
            self.error = None;
            self.notice = None;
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
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|p| matches!(p.navigation, Navigation::MutationWrite))
                    && let Some(editor) = &mut self.mutation_editor
                {
                    editor.locked = true;
                    editor.unknown = true;
                    editor.error=Some("Write worker stopped before reporting an outcome. Reconnect, reload the key, and reconcile; do not replay.".into());
                }
                if self.pending.as_ref().is_some_and(|pending| {
                    matches!(pending.navigation, Navigation::ManagementWrite)
                }) && let Some(editor) = &mut self.table_editor
                {
                    editor.locked = true;
                    editor.unknown = true;
                    editor.error=Some("Worker stopped before the table operation outcome was reported. Refresh state and reconcile; do not replay.".into());
                }
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|p| matches!(p.navigation, Navigation::TransferImport))
                    && let Some(editor) = &mut self.transfer_editor
                {
                    editor.lost_worker();
                }
                self.pending = None;
                self.connected = false;
                self.worker = None;
                self.error = Some("Connection worker stopped. Reconnect to continue; loaded results and drafts are retained.".into());
                return;
            }
        };
        if self
            .pending
            .as_ref()
            .is_none_or(|pending| pending.id != reply.id)
        {
            return;
        }
        let pending = self.pending.take().unwrap();
        if pending.cancel.load(Ordering::Relaxed)
            && !matches!(
                pending.navigation,
                Navigation::MutationWrite
                    | Navigation::ManagementWrite
                    | Navigation::TransferImport
                    | Navigation::TransferExport
            )
        {
            if matches!(
                pending.navigation,
                Navigation::MutationLoad
                    | Navigation::MutationPrepare
                    | Navigation::ManagementLoad
                    | Navigation::ManagementPrepare
            ) && let Some(editor) = &mut self.mutation_editor
            {
                editor.error =
                    Some("Cancelled; item draft retained. Close and reopen to load again.".into());
            }
            if matches!(
                pending.navigation,
                Navigation::ManagementLoad | Navigation::ManagementPrepare
            ) && let Some(editor) = &mut self.table_editor
            {
                editor.error = Some("Cancelled; table draft and loaded state retained.".into());
            }
            if matches!(
                pending.navigation,
                Navigation::TransferStage | Navigation::TransferReconcile
            ) && let Some(editor) = &mut self.transfer_editor
            {
                editor.error = Some("Cancelled; no new import was started.".into());
            }
            self.notice = Some("Read cancelled; previously loaded results are retained.".into());
            return;
        }
        match reply.result {
            Ok(output) => {
                self.connected = true;
                match output {
                    Output::ImportPreview(preview) => {
                        if let Some(editor) = &mut self.transfer_editor {
                            editor.prepared(preview)
                        }
                    }
                    Output::Imported(report) => {
                        if let Some(editor) = &mut self.transfer_editor {
                            editor.imported(report)
                        }
                    }
                    Output::Exported(report) => {
                        if let Some(editor) = &mut self.transfer_editor {
                            editor.exported(report)
                        }
                    }
                    Output::Reconciled(message) => {
                        if let Some(editor) = &mut self.transfer_editor {
                            editor.reconciled = true;
                            editor.status = Some(message);
                            editor.error = None;
                        }
                    }
                    Output::ImportDiscarded => {}
                    Output::ManagementPrepared(plan, json) => {
                        if let Some(editor) = &mut self.table_editor {
                            editor.reviewed(*plan, json);
                        }
                    }
                    Output::Ttl(ttl) => {
                        if let Some(editor) = &mut self.table_editor {
                            editor.set_ttl(ttl);
                            editor.reconciled = editor.locked;
                            editor.status =
                                Some("TTL status refreshed. No items were read or scanned.".into());
                        }
                    }
                    Output::ManagementWritten(outcome) => {
                        if let Some(editor) = &mut self.table_editor {
                            editor.locked = true;
                            editor.reconciled = false;
                            match *outcome {
                                db::management::Outcome::Applied(table) => {
                                    editor.unknown = false;
                                    editor.status=Some("Operation acknowledged by DynamoDB. Creation, updates and deletion complete asynchronously; refresh state explicitly.".into());
                                    if let Some(table) = table {
                                        if self.tables.len() < 10_000
                                            && !self.tables.contains(&table.name)
                                        {
                                            self.tables.push(table.name.clone());
                                            self.tables.sort_unstable();
                                        }
                                        if self.selected_table.as_ref() == Some(&table.name) {
                                            self.table = Some(table.clone());
                                            self.index = None;
                                        }
                                        editor.set_snapshot(Some(table));
                                    }
                                }
                                db::management::Outcome::Rejected(error) => {
                                    editor.unknown = false;
                                    editor.error = Some(format!(
                                        "Operation rejected: {}. Refresh metadata before another review.",
                                        error.message
                                    ));
                                }
                                db::management::Outcome::Unknown(error) => {
                                    editor.unknown = true;
                                    editor.error = Some(error.message);
                                }
                            }
                        }
                        self.filter();
                        self.refresh_builder();
                    }
                    Output::Item(value) => {
                        if let Some(editor) = &mut self.mutation_editor {
                            let (value, text) = match value {
                                Some((value, text)) => (Some(value), text),
                                None => (None, String::new()),
                            };
                            editor.current_json = text;
                            if editor.locked {
                                editor.original = value;
                                editor.reconciled = true;
                                editor.status=Some("Fresh strongly consistent item loaded. Compare it with your retained draft.".into());
                            } else if let Some(value) = value {
                                editor.draft = editor.current_json.clone();
                                editor.original = Some(value);
                                editor.loaded = true;
                            } else {
                                editor.error=Some("This item no longer exists. Close the draft and refresh results.".into());
                            }
                        }
                    }
                    Output::Prepared(plan, text) => {
                        if let Some(editor) = &mut self.mutation_editor {
                            editor.key = plan.key.clone();
                            editor.key_json =
                                serde_json::to_string_pretty(&plan.key).unwrap_or_default();
                            editor.request_json = text;
                            editor.plan = Some(*plan);
                            editor.confirmed = false;
                        }
                    }
                    Output::Written(outcome) => {
                        if let Some(editor) = &mut self.mutation_editor {
                            editor.locked = true;
                            editor.reconciled = false;
                            editor.confirmed = false;
                            match outcome {
                                mutation::Outcome::Applied => {
                                    editor.status=Some("Write confirmed by DynamoDB. Loaded query results are unchanged; run again to refresh them.".into());
                                    editor.unknown = false;
                                    self.notice=Some("Item write completed. Run the query again to refresh these results.".into());
                                }
                                mutation::Outcome::Rejected(error) => {
                                    editor.error = Some(format!(
                                        "Write rejected: {}. Reload and review before trying again.",
                                        error.message
                                    ));
                                    editor.unknown = false;
                                }
                                mutation::Outcome::Unknown(error) => {
                                    editor.error = Some(error.message);
                                    editor.unknown = true;
                                }
                            }
                        }
                    }
                    Output::Tables(tables) => {
                        if !matches!(pending.navigation, Navigation::Catalog(true)) {
                            self.tables.clear();
                        }
                        self.tables.extend(tables.names);
                        self.tables.sort_unstable();
                        self.tables.dedup();
                        self.tables.truncate(10_000);
                        self.next_table = (self.tables.len() < 10_000)
                            .then_some(tables.next)
                            .flatten();
                        self.filter();
                    }
                    Output::Table(table) => {
                        if matches!(pending.navigation, Navigation::ManagementLoad)
                            && let Some(editor) = &mut self.table_editor
                        {
                            editor.set_snapshot(Some((*table).clone()));
                            editor.reconciled = editor.locked;
                            editor.error = None;
                            editor.status=Some("Current table metadata loaded. Compare it with your retained review before proceeding.".into());
                        }
                        if self.selected_table.as_ref() == Some(&table.name)
                            || !matches!(pending.navigation, Navigation::ManagementLoad)
                        {
                            self.table = Some(*table);
                        }
                        self.index = None;
                        self.refresh_builder();
                    }
                    Output::Page(page, labels) => {
                        if let Navigation::Read {
                            request,
                            page: index,
                            reset,
                        } = pending.navigation
                        {
                            self.cursors.record(index, request.cursor.clone(), reset);
                            self.executed = Some(request);
                            self.page_index = index;
                        }
                        self.page = page;
                        self.labels = labels;
                        self.selected_item = None;
                        self.inspector = false;
                    }
                }
            }
            Err(error) => {
                if matches!(
                    pending.navigation,
                    Navigation::TransferStage
                        | Navigation::TransferImport
                        | Navigation::TransferExport
                        | Navigation::TransferReconcile
                ) {
                    if let Some(editor) = &mut self.transfer_editor {
                        editor.error = Some(error.message);
                    }
                    return;
                }
                if matches!(
                    pending.navigation,
                    Navigation::ManagementLoad
                        | Navigation::ManagementPrepare
                        | Navigation::ManagementWrite
                ) {
                    if let Some(editor) = &mut self.table_editor {
                        if matches!(pending.navigation, Navigation::ManagementLoad)
                            && error.code.as_deref() == Some("ResourceNotFoundException")
                        {
                            editor.set_snapshot(None);
                            editor.reconciled = editor.locked;
                            editor.error = None;
                            editor.status = Some("Table does not exist in this region.".into());
                            let removed = editor.table.clone();
                            self.tables.retain(|name| name != &removed);
                            if self.selected_table.as_deref() == Some(removed.as_str()) {
                                self.selected_table = None;
                                self.table = None;
                                self.index = None;
                                self.page = db::Page::default();
                                self.labels.clear();
                                self.executed = None;
                                self.selected_item = None;
                                self.inspector = false;
                                self.cursors = Default::default();
                                self.page_index = 0;
                            }
                            self.filter();
                        } else {
                            editor.error = Some(error.message);
                            if matches!(pending.navigation, Navigation::ManagementWrite) {
                                editor.locked = true;
                                editor.unknown = true;
                            }
                        }
                    }
                    return;
                }
                if matches!(
                    pending.navigation,
                    Navigation::MutationLoad
                        | Navigation::MutationPrepare
                        | Navigation::MutationWrite
                ) {
                    if let Some(editor) = &mut self.mutation_editor {
                        editor.error = Some(error.message);
                        if matches!(
                            pending.navigation,
                            Navigation::MutationWrite | Navigation::ManagementWrite
                        ) {
                            editor.locked = true;
                            editor.unknown = true;
                        }
                    }
                    return;
                }
                let text = if let Some(code) = error.code {
                    format!("{code}: {}", error.message)
                } else {
                    error.message
                };
                if error.cancelled {
                    self.notice = Some(text);
                } else {
                    self.error = Some(text);
                }
            }
        }
    }
    fn filter(&mut self) {
        let query = self.search.trim().to_lowercase();
        self.visible = self
            .tables
            .iter()
            .enumerate()
            .filter_map(|(i, name)| name.to_lowercase().contains(&query).then_some(i))
            .collect();
    }
    fn choose(&mut self, table: String) {
        if self.busy() {
            return;
        }
        self.selected_table = Some(table.clone());
        self.table = None;
        self.index = None;
        self.sort.operator = query_builder::Operator::Any;
        self.page = db::Page::default();
        self.labels.clear();
        self.executed = None;
        self.selected_item = None;
        self.inspector = false;
        self.submit(Job::Describe(table), Navigation::Describe);
    }
    fn keys(&self) -> &[db::Key] {
        self.table
            .as_ref()
            .map(|table| {
                self.index
                    .as_ref()
                    .and_then(|name| table.indexes.iter().find(|index| &index.name == name))
                    .map_or(table.keys.as_slice(), |index| index.keys.as_slice())
            })
            .unwrap_or(&[])
    }
    fn key_names(&self) -> Vec<String> {
        ordered_key_names(self.keys(), self.mode)
    }
    fn parameters(&self) -> &str {
        match self.mode {
            Mode::Query if !self.advanced_query => &self.builder_parameters,
            Mode::Query => &self.query_parameters,
            Mode::Scan => &self.scan_parameters,
        }
    }
    fn run(&mut self) {
        if self.busy() || self.table.is_none() {
            return;
        }
        if let Some(table) = &self.table
            && (!matches!(table.status.as_str(), "ACTIVE" | "UPDATING")
                || self.index.as_ref().is_some_and(|name| {
                    table
                        .indexes
                        .iter()
                        .find(|index| &index.name == name)
                        .is_none_or(|index| index.status != "ACTIVE")
                }))
        {
            self.error=Some("This table or index is not ready for reads. Refresh table metadata to check its status.".into());
            return;
        }
        if self.mode == Mode::Query && !self.advanced_query {
            self.refresh_builder();
            if self.builder_error.is_some() {
                return;
            }
        }
        if self.parameters().len() > JSON_LIMIT {
            self.error = Some("Read parameters exceed 64 KiB.".into());
            return;
        }
        let request = Request {
            table: self.selected_table.clone().unwrap(),
            index: self.index.clone(),
            mode: self.mode,
            parameters: self.parameters().into(),
            limit: PAGE_SIZE,
            cursor: None,
        };
        self.submit(
            Job::Read(request.clone(), self.key_names()),
            Navigation::Read {
                request,
                page: 0,
                reset: true,
            },
        );
    }
    fn page(&mut self, forward: bool) {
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
        if forward {
            if self.page.next.is_none() {
                return;
            }
            request.cursor = self.page.next.clone();
        } else {
            if self.page_index <= self.cursors.first() {
                return;
            }
            request.cursor = self.cursors.get(index).cloned().flatten();
        }
        // Paging preserves the executed table, index, mode and expressions.
        let keys = self
            .table
            .as_ref()
            .map(|table| {
                let keys = request
                    .index
                    .as_ref()
                    .and_then(|name| table.indexes.iter().find(|index| &index.name == name))
                    .map_or(&table.keys, |index| &index.keys);
                ordered_key_names(keys, request.mode)
            })
            .unwrap_or_default();
        self.submit(
            Job::Read(request.clone(), keys),
            Navigation::Read {
                request,
                page: index,
                reset: false,
            },
        );
    }
    fn use_key(&mut self) {
        self.refresh_builder();
        if self.builder_error.is_none() {
            self.query_parameters.clone_from(&self.builder_parameters);
        }
    }
    fn refresh_builder(&mut self) {
        match query_builder::build(self.keys(), &self.key_value, &self.sort) {
            Ok(parameters) => {
                self.builder_parameters = parameters;
                self.builder_error = None;
            }
            Err(error) => {
                self.builder_parameters = "{}".into();
                self.builder_error = Some(error);
            }
        }
    }
    fn begin_mutation(&mut self, kind: MutationKind) {
        if self.transfer_editor.is_some() {
            self.error = Some(
                "Reconcile and close the retained import outcome before staging another write."
                    .into(),
            );
            return;
        }
        if self.busy() || self.safe_mode || self.mutation_editor.is_some() {
            return;
        }
        let Some(table) = &self.table else {
            return;
        };
        let key = if kind == MutationKind::Create {
            let mut map = serde_json::Map::new();
            for key in &table.keys {
                map.insert(key.name.clone(), serde_json::json!({(&key.data_type):""}));
            }
            Value::Object(map)
        } else {
            let Some(item) = self.selected_item.and_then(|i| self.page.items.get(i)) else {
                return;
            };
            match mutation::key(&item.value, &table.keys) {
                Ok(key) => key,
                Err(error) => {
                    self.error = Some(error.message);
                    return;
                }
            }
        };
        let table_name = table.name.clone();
        self.mutation_editor = Some(item_editor::Editor::new(
            kind,
            table_name.clone(),
            table.keys.clone(),
            key.clone(),
        ));
        if kind != MutationKind::Create {
            self.submit(Job::Item(table_name, key), Navigation::MutationLoad);
        }
    }
    fn mutation_dialog(&mut self, ctx: &egui::Context) {
        let busy = self.busy();
        let action = self
            .mutation_editor
            .as_mut()
            .and_then(|editor| editor.show(ctx, busy, self.safe_mode));
        let Some(action) = action else {
            return;
        };
        use item_editor::Action;
        if matches!(action, Action::Close) {
            if self
                .mutation_editor
                .as_ref()
                .is_some_and(|editor| !editor.can_close())
            {
                return;
            }
            self.mutation_editor = None;
            return;
        }
        if matches!(action, Action::Cancel) {
            if let Some(pending) = &self.pending {
                pending.cancel.store(true, Ordering::Relaxed);
            }
            return;
        }
        if matches!(action, Action::Reload) && self.worker.is_none() {
            if let Some((settings, credentials)) = &self.reconnect {
                self.worker = Some(Worker::spawn(
                    settings.clone(),
                    credentials.clone(),
                    ctx.clone(),
                ));
            } else {
                self.mutation_editor.as_mut().unwrap().error =
                    Some("Connection unavailable. Close this draft and reconnect.".into());
                return;
            }
        }
        let editor = self.mutation_editor.as_mut().unwrap();
        editor.error = None;
        match action {
            Action::Review => {
                let job = Job::Prepare(
                    editor.kind,
                    editor.table.clone(),
                    editor.keys.clone(),
                    editor.original.clone(),
                    (editor.kind != MutationKind::Delete).then(|| editor.draft.clone()),
                );
                self.submit(job, Navigation::MutationPrepare);
            }
            Action::Submit => {
                if editor.confirmed
                    && !editor.locked
                    && let Some(plan) = editor.plan.clone()
                {
                    self.submit(Job::Write(Box::new(plan)), Navigation::MutationWrite);
                }
            }
            Action::Reload => {
                let job = Job::Item(editor.table.clone(), editor.key.clone());
                editor.reconciled = false;
                self.submit(job, Navigation::MutationLoad);
            }
            Action::Adopt => {
                if !editor.reconciled {
                    return;
                }
                if editor.kind == MutationKind::Delete && editor.original.is_none() {
                    editor.error = Some("The item no longer exists; nothing to delete.".into());
                    return;
                }
                if editor.kind == MutationKind::Create && editor.original.is_some() {
                    editor.error = Some(
                        "This key now exists. Close this draft and edit the existing item instead."
                            .into(),
                    );
                    return;
                }
                if editor.kind == MutationKind::Edit && editor.original.is_none() {
                    editor.error=Some("The item no longer exists. Use New item for an explicit conditional creation.".into());
                    return;
                }
                editor.locked = false;
                editor.unknown = false;
                editor.reconciled = false;
                editor.plan = None;
                editor.confirmed = false;
                editor.loaded = true;
                editor.status=Some("New review uses the freshly loaded original values. Your draft has been preserved.".into());
            }
            Action::Close | Action::Cancel => {}
        }
    }
    fn begin_transfer(&mut self, importing: bool) {
        if self.busy()
            || self.mutation_editor.is_some()
            || self.table_editor.is_some()
            || self.transfer_editor.is_some()
            || (importing && self.safe_mode)
        {
            return;
        }
        let Some(table) = self.table.clone() else {
            return;
        };
        let query = (self.mode == Mode::Query
            && (self.advanced_query || self.builder_error.is_none()))
        .then(|| Request {
            table: table.name.clone(),
            index: self.index.clone(),
            mode: Mode::Query,
            parameters: self.parameters().into(),
            limit: 500,
            cursor: None,
        });
        self.transfer_editor = Some(transfer_view::Editor::new(table, query, importing));
    }
    fn transfer_dialog(&mut self, ctx: &egui::Context) {
        let busy = self.busy();
        let Some(action) = self
            .transfer_editor
            .as_mut()
            .and_then(|editor| editor.show(ctx, busy, self.safe_mode))
        else {
            return;
        };
        use transfer_view::Action;
        match action {
            Action::Hide => {
                if let Some(editor) = &mut self.transfer_editor {
                    editor.visible = false;
                }
                self.notice=Some("Import outcome remains unknown. Browse or reconnect to inspect the affected keys, then open Import outcome to record reconciliation.".into());
            }
            Action::Close => {
                if self
                    .transfer_editor
                    .as_ref()
                    .is_some_and(transfer_view::Editor::can_close)
                {
                    self.transfer_editor = None;
                    self.submit(Job::DiscardImport, Navigation::TransferStage);
                }
            }
            Action::Cancel => {
                if let Some(pending) = &self.pending {
                    pending.cancel.store(true, Ordering::Relaxed);
                }
            }
            Action::Stage(path) => {
                if let Some(editor) = &self.transfer_editor {
                    let mut table = editor.table.clone();
                    if table.id.is_empty() {
                        table.custom_identity_allowed &= editor.timestamp_accepted;
                    }
                    let progress = editor.progress.clone();
                    self.submit(
                        Job::StageImport(path, Box::new(table), progress),
                        Navigation::TransferStage,
                    );
                }
            }
            Action::Import(id) => {
                if let Some(editor) = &self.transfer_editor
                    && editor.may_import(&id)
                {
                    let progress = editor.progress.clone();
                    self.submit(Job::Import(id, progress), Navigation::TransferImport);
                }
            }
            Action::Export(request, path) => {
                if let Some(editor) = &self.transfer_editor {
                    let progress = editor.progress.clone();
                    self.submit(
                        Job::Export(request, path, progress),
                        Navigation::TransferExport,
                    );
                }
            }
            Action::Reconcile => self.submit(Job::ReconcileImport, Navigation::TransferReconcile),
        }
    }
    fn table_dialog(&mut self, ctx: &egui::Context) {
        let busy = self.busy();
        let Some(action) = self
            .table_editor
            .as_mut()
            .and_then(|editor| editor.show(ctx, busy, self.safe_mode))
        else {
            return;
        };
        use table_editor::Action;
        match action {
            Action::Close => {
                if self
                    .table_editor
                    .as_ref()
                    .is_some_and(table_editor::Editor::can_close)
                {
                    self.table_editor = None;
                }
            }
            Action::Cancel => {
                if let Some(pending) = &self.pending {
                    pending.cancel.store(true, Ordering::Relaxed);
                }
            }
            Action::Review(change) => {
                if self.safe_mode {
                    return;
                }
                let snapshot = self
                    .table_editor
                    .as_ref()
                    .and_then(|editor| editor.snapshot.clone());
                if let Some(editor) = &mut self.table_editor {
                    editor.error = None;
                }
                self.submit(
                    Job::PrepareManagement(Box::new((change, snapshot))),
                    Navigation::ManagementPrepare,
                );
            }
            Action::Submit => {
                if let Some(plan) = self
                    .table_editor
                    .as_ref()
                    .filter(|editor| editor.may_submit())
                    .and_then(|editor| editor.plan.clone())
                {
                    self.submit(Job::Manage(Box::new(plan)), Navigation::ManagementWrite);
                }
            }
            Action::OpenTtl => {
                if let Some(editor) = &mut self.table_editor {
                    editor.open_ttl();
                    let name = editor.table.clone();
                    self.submit(Job::Ttl(name), Navigation::ManagementLoad);
                }
            }
            Action::Refresh => {
                if self.worker.is_none()
                    && let Some((settings, credentials)) = &self.reconnect
                {
                    self.worker = Some(Worker::spawn(
                        settings.clone(),
                        credentials.clone(),
                        ctx.clone(),
                    ));
                }
                if let Some(editor) = &mut self.table_editor {
                    editor.error = None;
                    editor.reconciled = false;
                    let name = editor.table.clone();
                    let job = if editor.mode == table_editor::Mode::Ttl {
                        Job::Ttl(name)
                    } else {
                        Job::Describe(name)
                    };
                    self.submit(job, Navigation::ManagementLoad);
                }
            }
            Action::Resume => {
                if let Some(editor) = &mut self.table_editor
                    && editor.reconciled
                {
                    if editor.mode == table_editor::Mode::Create && editor.snapshot.is_some() {
                        editor.error=Some("This table already exists. Close this review and manage the existing table.".into());
                    } else if editor.mode != table_editor::Mode::Create && editor.snapshot.is_none()
                    {
                        editor.error =
                            Some("The table no longer exists. Close this review.".into());
                    } else {
                        editor.resume();
                    }
                }
            }
        }
    }
    pub fn show(&mut self, ctx: &egui::Context, title: &str, color: egui::Color32) -> bool {
        self.poll();
        if self.mutation_editor.is_none()
            && self.table_editor.is_none()
            && self
                .transfer_editor
                .as_ref()
                .is_none_or(|editor| !editor.visible)
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter))
        {
            self.run();
        }
        let mut manager = false;
        egui::TopBottomPanel::top("dynamo-toolbar")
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
                            .on_hover_text("Refresh table list")
                            .clicked()
                        {
                            self.submit(Job::Tables(None), Navigation::Catalog(false));
                        }
                    });
                    let (identity, _) =
                        ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                    ui.painter().circle_filled(identity.center(), 4.0, color);
                    ui.add(egui::Label::new(egui::RichText::new(title).strong()).truncate())
                        .on_hover_text(title);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_enabled(!self.busy() && self.mutation_editor.is_none() && self.table_editor.is_none() && self.transfer_editor.is_none(),egui::Checkbox::new(&mut self.safe_mode,"Safe mode")).on_hover_text("Safe mode blocks item and table writes. Turn it off to stage changes; writes still require explicit review and confirmation.");
                        ui.weak("DynamoDB").on_hover_text(&self.region);
                    });
                });
            });
        let narrow = ctx.content_rect().width() < 800.0;
        egui::SidePanel::left("dynamo-tables")
            .default_width(if narrow { 170.0 } else { 225.0 })
            .width_range(130.0..=360.0)
            .resizable(true)
            .show(ctx, |ui| self.sidebar(ui));
        let content_width = ctx.available_rect().width();
        if std::mem::take(&mut self.reset_split) {
            ctx.data_mut(|data| {
                data.remove::<egui::containers::panel::PanelState>(egui::Id::new(
                    "dynamo-inspector",
                ))
            });
        }
        if self.inspector {
            if content_width < 720.0 {
                egui::TopBottomPanel::bottom("dynamo-inspector-bottom")
                    .default_height(210.0)
                    .min_height(110.0)
                    .resizable(true)
                    .show(ctx, |ui| self.inspect(ui, false));
            } else {
                egui::SidePanel::right("dynamo-inspector")
                    .default_width((content_width * 0.5).min(content_width - 360.0))
                    .width_range(300.0..=(content_width - 360.0).max(300.0))
                    .resizable(true)
                    .show(ctx, |ui| self.inspect(ui, true));
            }
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::controls::base_spacing(ui.spacing_mut());
            crate::controls::rounded_action_buttons(ui);
            self.editor(ui);
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if let Some(notice) = &self.notice {
                ui.weak(notice);
            }
            ui.add_space(8.0);
            self.results(ui);
        });
        self.mutation_dialog(ctx);
        self.table_dialog(ctx);
        self.transfer_dialog(ctx);
        manager
    }
    fn sidebar(&mut self, ui: &mut egui::Ui) {
        crate::controls::base_spacing(ui.spacing_mut());
        ui.horizontal(|ui| {
            ui.strong("Tables");
            ui.weak(self.tables.len().to_string());
            if ui
                .add_enabled(
                    !self.busy()
                        && !self.safe_mode
                        && self.mutation_editor.is_none()
                        && self.transfer_editor.is_none(),
                    egui::Button::new("+"),
                )
                .on_hover_text("Create table")
                .clicked()
            {
                self.table_editor = Some(table_editor::Editor::new(None, true));
            }
        });
        ui.weak(&self.region);
        ui.add_space(6.0);
        if ui
            .add(
                egui::TextEdit::singleline(&mut self.search)
                    .char_limit(256)
                    .hint_text("Filter tables…")
                    .desired_width(f32::INFINITY),
            )
            .changed()
        {
            self.filter();
        }
        ui.add_space(6.0);
        if self.visible.is_empty() {
            ui.weak(if self.busy() {
                "Loading…"
            } else if self.connected {
                "No matching tables."
            } else {
                "Refresh to load tables."
            });
        }
        let mut chosen = None;
        egui::ScrollArea::vertical()
            .id_salt("dynamo-table-list")
            .max_height((ui.available_height() - 40.0).max(40.0))
            .show_rows(ui, 27.0, self.visible.len(), |ui, range| {
                for i in range {
                    let name = &self.tables[self.visible[i]];
                    let selected = self.selected_table.as_ref() == Some(name);
                    if ui
                        .add_enabled(
                            !self.busy(),
                            egui::Button::new(egui::RichText::new(name).monospace())
                                .selected(selected)
                                .frame(selected)
                                .truncate()
                                .min_size(egui::vec2(ui.available_width(), 25.0)),
                        )
                        .on_hover_text(name)
                        .clicked()
                    {
                        chosen = Some(name.clone());
                    }
                }
            });
        if let Some(name) = chosen {
            self.choose(name);
        }
        if let Some(after) = self.next_table.clone()
            && ui
                .add_enabled(!self.busy(), egui::Button::new("Load more tables"))
                .clicked()
        {
            self.submit(Job::Tables(Some(after)), Navigation::Catalog(true));
        }
    }
    fn editor(&mut self, ui: &mut egui::Ui) {
        let busy = self.busy();
        let mut index_changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.strong("Explore items");
            if let Some(table) = &self.table {
                ui.monospace(&table.name); ui.weak(&table.status);
                if let Some(count) = table.approximate_items { ui.weak(format!("≈ {count} items")).on_hover_text("Approximate table count reported by DynamoDB; not a count of matching items."); }
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !busy
                        && self.table.is_some()
                        && self.mutation_editor.is_none()
                        && self.transfer_editor.is_none(),
                    egui::Button::new("Table details"),
                )
                .clicked()
            {
                self.table_editor = Some(table_editor::Editor::new(self.table.clone(), false));
            }
            if ui
                .add_enabled(
                    !busy
                        && !self.safe_mode
                        && self.table.is_some()
                        && self.mutation_editor.is_none()
                        && self.transfer_editor.is_none(),
                    egui::Button::new("New item"),
                )
                .clicked()
            {
                self.begin_mutation(MutationKind::Create);
            }
            ui.add_enabled_ui(
                !busy && (self.table.is_some() || self.transfer_editor.is_some()),
                |ui| {
                    if let Some(editor) = &mut self.transfer_editor {
                        let unknown = editor.report.as_ref().is_some_and(|report| report.unknown);
                        let label = if unknown {
                            "Import outcome…"
                        } else if editor.importing {
                            "Import review…"
                        } else {
                            "Export review…"
                        };
                        let mut text = egui::RichText::new(label);
                        if unknown {
                            text = text.color(ui.visuals().warn_fg_color);
                        }
                        if ui.button(text).clicked() {
                            editor.visible = true;
                        }
                    } else {
                        ui.menu_button("Transfer…", |ui| {
                            if ui.button("Export items…").clicked() {
                                self.begin_transfer(false);
                                ui.close();
                            }
                            if ui
                                .add_enabled(
                                    !self.safe_mode,
                                    egui::Button::new("Import new items…"),
                                )
                                .on_disabled_hover_text("Turn off Safe mode to import new items")
                                .clicked()
                            {
                                self.begin_transfer(true);
                                ui.close();
                            }
                        });
                    }
                },
            );
        });
        ui.add_space(5.0);
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!busy, |ui| {
                crate::controls::segments(
                    ui,
                    "dynamo-mode",
                    &mut self.mode,
                    &[(Mode::Query, "Query", 70.0), (Mode::Scan, "Scan", 65.0)],
                );
            });
            if let Some(table) = &self.table {
                egui::ComboBox::from_id_salt("dynamo-index")
                    .selected_text(self.index.as_deref().unwrap_or("Primary key"))
                    .width(150.0)
                    .show_ui(ui, |ui| {
                        index_changed |= ui
                            .selectable_value(&mut self.index, None, "Primary key")
                            .changed();
                        for index in &table.indexes {
                            index_changed |= ui
                                .add_enabled_ui(index.status == "ACTIVE", |ui| {
                                    ui.selectable_value(
                                        &mut self.index,
                                        Some(index.name.clone()),
                                        &index.name,
                                    )
                                })
                                .inner
                                .on_hover_text(if index.global {
                                    "Global secondary index"
                                } else {
                                    "Local secondary index"
                                })
                                .changed();
                        }
                    });
            }
        });
        if index_changed {
            if !self.keys().iter().any(|key| !key.partition) {
                self.sort.operator = query_builder::Operator::Any;
            }
            self.refresh_builder();
        }
        if !self.keys().is_empty() {
            ui.horizontal_wrapped(|ui| {
                for key in self.keys() {
                    ui.weak(if key.partition { "Partition:" } else { "Sort:" });
                    ui.monospace(&key.name);
                    ui.weak(match key.data_type.as_str() {
                        "S" => "String",
                        "N" => "Number",
                        "B" => "Binary (base64)",
                        _ => "Unknown type",
                    });
                }
            });
        }
        if self.mode == Mode::Query {
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.advanced_query, "Advanced JSON");
                if self.advanced_query && ui.add_enabled(self.builder_error.is_none(), egui::Button::new("Use builder JSON"))
                    .on_disabled_hover_text(self.builder_error.as_deref().unwrap_or("Correct the key builder first."))
                    .on_hover_text("Replace this JSON draft with the current key builder. Scan draft is unchanged.").clicked() {
                    self.use_key();
                }
            });
            if !self.advanced_query {
                let mut changed = false;
                ui.horizontal_wrapped(|ui| {
                    ui.label("Partition value");
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(&mut self.key_value)
                                .hint_text("Exact key value")
                                .desired_width(170.0)
                                .char_limit(4096),
                        )
                        .changed();
                });
                if let Some(sort_key) = self.keys().iter().find(|key| !key.partition) {
                    let numeric = sort_key.data_type == "N";
                    let name = sort_key.name.clone();
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Sort key");
                        ui.add(egui::Label::new(egui::RichText::new(name).monospace()).truncate());
                        egui::ComboBox::from_id_salt("dynamo-sort-condition")
                            .selected_text(self.sort.operator.label())
                            .width(135.0)
                            .truncate()
                            .show_ui(ui, |ui| {
                                for operator in query_builder::Operator::ALL {
                                    let enabled = !(numeric
                                        && operator == query_builder::Operator::BeginsWith);
                                    changed |= ui
                                        .add_enabled_ui(enabled, |ui| {
                                            ui.selectable_value(
                                                &mut self.sort.operator,
                                                operator,
                                                operator.label(),
                                            )
                                        })
                                        .inner
                                        .changed();
                                }
                            });
                    });
                    if self.sort.operator != query_builder::Operator::Any {
                        ui.horizontal_wrapped(|ui| {
                            changed |= ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.sort.value)
                                        .hint_text("Sort value")
                                        .desired_width(170.0)
                                        .char_limit(4096),
                                )
                                .changed();
                            if self.sort.operator == query_builder::Operator::Between {
                                ui.label("and");
                                changed |= ui
                                    .add(
                                        egui::TextEdit::singleline(&mut self.sort.end)
                                            .hint_text("Upper value")
                                            .desired_width(170.0)
                                            .char_limit(4096),
                                    )
                                    .changed();
                            }
                        });
                    }
                }
                if changed {
                    self.refresh_builder();
                }
                if let Some(error) = &self.builder_error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                egui::CollapsingHeader::new("Generated request")
                    .id_salt("dynamo-generated-request")
                    .show(ui, |ui| {
                        let mut text = self.builder_parameters.as_str();
                        egui::ScrollArea::both().max_height(100.0).show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut text)
                                    .font(egui::TextStyle::Monospace)
                                    .desired_width(f32::INFINITY)
                                    .code_editor()
                                    .layouter(&mut crate::redis_value_editor::layout),
                            );
                        });
                    });
            } else {
                ui.weak("Separate JSON draft. Switching to the key builder preserves this text.");
                self.expression_editor(ui);
            }
        } else {
            ui.colored_label(ui.visuals().warn_fg_color,"Scan reads without a partition key and consumes read capacity. It only runs when you choose Scan page.");
            self.expression_editor(ui);
        }
        ui.add_space(5.0);
        ui.horizontal_wrapped(|ui| {
            if let Some(pending) = &self.pending {
                let cancelling = pending.cancel.load(Ordering::Relaxed);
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
                    pending.cancel.store(true, Ordering::Relaxed);
                }
                ui.weak(if cancelling {
                    "Waiting for the bounded request to finish"
                } else {
                    "Loading…"
                });
            } else {
                let label = if self.mode == Mode::Query {
                    "Query items"
                } else {
                    "Scan page"
                };
                let button = crate::controls::primary_button(ui, label)
                    .min_size(egui::vec2(90.0, crate::controls::BUTTON_HEIGHT));
                if ui.add_enabled(self.table.is_some(), button).clicked() {
                    self.run();
                }
                ui.weak("Up to 100 evaluated/page");
            }
        });
    }
    fn expression_editor(&mut self, ui: &mut egui::Ui) {
        let parameters = if self.mode == Mode::Query {
            &mut self.query_parameters
        } else {
            &mut self.scan_parameters
        };
        egui::Frame::new()
            .fill(ui.visuals().extreme_bg_color)
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
            .corner_radius(6)
            .inner_margin(8)
            .show(ui, |ui| {
                egui::ScrollArea::both()
                    .id_salt("dynamo-expressions")
                    .max_height((ui.available_height() - 210.0).clamp(60.0, 115.0))
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(parameters)
                                .font(egui::TextStyle::Monospace)
                                .desired_rows(3)
                                .desired_width(f32::INFINITY)
                                .code_editor()
                                .char_limit(JSON_LIMIT)
                                .layouter(&mut crate::redis_value_editor::layout),
                        );
                    });
            });
    }
    fn results(&mut self, ui: &mut egui::Ui) {
        if let Some(executed) = &self.executed
            && (executed.mode != self.mode
                || executed.index != self.index
                || executed.parameters != self.parameters())
        {
            ui.weak(
                "Results and paging use the last executed read. Run again to apply your changes.",
            );
            ui.add_space(4.0);
        }
        let height = (((ui.available_height() - 125.0) / 30.0).floor() * 30.0).max(30.0);
        let mut selected = None;
        let mut previous = false;
        let mut next = false;
        crate::controls::table_surface(ui, |ui| {
            let navigation_id = egui::Id::new("dynamo-result-focus");
            let navigation = crate::result_navigation::handle(
                ui,
                navigation_id,
                self.page.items.len(),
                &mut self.selected_item,
            );
            if navigation.inspect {
                self.inspector = true;
            }
            let table_start = ui.next_widget_position();
            let table_width = ui.available_width();
            crate::controls::table_header_background(ui, 30.0);
            let key_width = (ui.available_width() * 0.4).clamp(70.0, 190.0);
            let mut table = egui_extras::TableBuilder::new(ui)
                .id_salt("dynamo-items")
                .striped(true)
                .sense(egui::Sense::CLICK)
                .resizable(true)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(
                    egui_extras::Column::initial(key_width)
                        .range(70.0..=350.0)
                        .clip(true),
                )
                .column(egui_extras::Column::remainder().at_least(80.0).clip(true))
                .max_scroll_height(height)
                .min_scrolled_height(30.0);
            if let Some(index) = navigation.scroll_to {
                table = table.scroll_to_row(index, None);
            }
            table
                .header(30.0, |mut row| {
                    row.col(|ui| crate::controls::table_header(ui, "Key"));
                    row.col(|ui| crate::controls::table_header(ui, "Item preview"));
                })
                .body(|body| {
                    body.rows(30.0, self.page.items.len(), |mut row| {
                        let index = row.index();
                        row.set_selected(self.selected_item == Some(index));
                        row.col(|ui| {
                            let key = self.labels.get(index).map_or("—", String::as_str);
                            ui.add(
                                egui::Label::new(egui::RichText::new(key).monospace())
                                    .selectable(false)
                                    .truncate(),
                            )
                            .on_hover_text(key);
                        });
                        row.col(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&self.page.items[index].preview)
                                        .monospace(),
                                )
                                .selectable(false)
                                .truncate(),
                            )
                            .on_hover_text(&self.page.items[index].preview);
                        });
                        if row.response().clicked() {
                            selected = Some(index);
                        }
                    })
                });
            crate::result_navigation::register(
                ui,
                navigation_id,
                egui::Rect::from_min_max(
                    table_start,
                    egui::pos2(table_start.x + table_width, ui.cursor().min.y),
                ),
                "DynamoDB results",
            );
            if selected.is_some() {
                crate::result_navigation::focus(ui, navigation_id);
            }
            if self.page.items.is_empty() {
                ui.add_space(10.0);
                ui.label(if self.error.is_some() {
                    "No results available. Resolve the error and run again."
                } else if self.busy() {
                    "Loading…"
                } else if self.table.is_none() {
                    "Choose a table to inspect its keys."
                } else if self.executed.is_none() {
                    "Query by key, or explicitly choose Scan to explore a page."
                } else if self.page.next.is_some() {
                    "No matches in this page. More items can be evaluated with Next."
                } else {
                    "No matching items."
                });
                ui.add_space(10.0);
            }
            ui.separator();
            ui.add_space(5.0);
            ui.horizontal_wrapped(|ui| {
                ui.weak(format!(
                    "Page {} · {} returned · {} evaluated",
                    self.page_index + 1,
                    self.page.items.len(),
                    self.page.evaluated
                ));
                if let Some(capacity) = self.page.capacity_units {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!("· {capacity:.2} read units")).weak(),
                        )
                        .wrap_mode(egui::TextWrapMode::Extend),
                    );
                }
                if self.executed.is_some() {
                    ui.weak(format!(
                        "· {:.0} ms",
                        self.page.elapsed.as_secs_f64() * 1000.0
                    ));
                }
            });
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        self.selected_item.is_some(),
                        egui::Button::new("Inspect"),
                    )
                    .on_hover_text("Inspect selected item · Enter when results are focused")
                    .clicked()
                {
                    self.inspector = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    next = ui
                        .add_enabled(
                            !self.busy()
                                && self.page.next.is_some(),
                            egui::Button::new("Next"),
                        )
                        .clicked();
                    previous = ui
                        .add_enabled(
                            !self.busy() && self.page_index > self.cursors.first(),
                            egui::Button::new("Previous"),
                        )
                        .on_disabled_hover_text("Previous pages are retained for the latest 100 pages. Run again to return to the beginning.")
                        .clicked();
                });
            });
        });
        if let Some(index) = selected {
            self.selected_item = Some(index);
            self.inspector = true;
        }
        if previous {
            self.page(false);
        }
        if next {
            self.page(true);
        }
    }
    fn inspect(&mut self, ui: &mut egui::Ui, side_by_side: bool) {
        let Some(index) = self.selected_item else {
            return;
        };
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(
                !self.busy()
                    && !self.safe_mode
                    && self.mutation_editor.is_none()
                    && self.transfer_editor.is_none(),
                |ui| {
                    if ui.button("Edit item").clicked() {
                        action = Some(MutationKind::Edit);
                    }
                    if ui.button("Delete item").clicked() {
                        action = Some(MutationKind::Delete);
                    }
                },
            );
        });
        if let Some(kind) = action {
            self.begin_mutation(kind);
        }
        let Some(item) = self.page.items.get(index) else {
            return;
        };
        crate::controls::base_spacing(ui.spacing_mut());
        ui.horizontal(|ui| {
            ui.strong("Item");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if crate::icons::button(ui, "x", egui::vec2(24.0, 24.0), false)
                    .on_hover_text("Close item inspector")
                    .clicked()
                {
                    self.inspector = false;
                }
                if side_by_side
                    && ui
                        .add(
                            egui::Button::new("50 / 50")
                                .min_size(egui::vec2(0.0, crate::controls::BUTTON_HEIGHT)),
                        )
                        .on_hover_text("Reset query/results and item panes to equal widths")
                        .clicked()
                {
                    self.reset_split = true;
                    ui.ctx().request_repaint();
                }
                crate::redis_value_editor::copy(ui, "dynamo-item", Some("Copy JSON"), true, || {
                    item.json.clone()
                });
            });
        });
        ui.weak("DynamoDB JSON · attribute types preserved");
        ui.separator();
        let end = item
            .json
            .floor_char_boundary(item.json.len().min(JSON_LIMIT));
        let mut text = &item.json[..end];
        if end < item.json.len() {
            ui.weak("Preview limited to 64 KiB. Copy JSON includes the full item.");
        }
        egui::ScrollArea::both()
            .id_salt(("dynamo-item-json", index))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut text)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(f32::INFINITY)
                        .desired_rows(12)
                        .code_editor()
                        .layouter(&mut crate::redis_value_editor::layout),
                );
            });
    }
}

#[cfg(any(test, feature = "qa"))]
pub(crate) fn fixture(scene: &str) -> Workspace {
    let scene = scene.strip_prefix("dynamo-").unwrap_or(scene);
    let mut workspace = Workspace::empty("eu-west-1".into());
    workspace.connected = true;
    workspace.tables = vec![
        "accounts".into(),
        "events".into(),
        "orders".into(),
        "production_archive_with_long_table_name".into(),
    ];
    workspace.filter();
    workspace.selected_table = Some("orders".into());
    workspace.table = Some(db::Table {
        name: "orders".into(),
        status: "ACTIVE".into(),
        approximate_items: Some(125_640),
        keys: vec![
            db::Key {
                name: "account_id".into(),
                data_type: "S".into(),
                partition: true,
            },
            db::Key {
                name: "order_id".into(),
                data_type: "S".into(),
                partition: false,
            },
        ],
        indexes: vec![db::Index {
            name: "status-created_at".into(),
            global: true,
            keys: vec![
                db::Key {
                    name: "status".into(),
                    data_type: "S".into(),
                    partition: true,
                },
                db::Key {
                    name: "created_at".into(),
                    data_type: "S".into(),
                    partition: false,
                },
            ],
            status: "ACTIVE".into(),
            projection: "ALL".into(),
            ..Default::default()
        }],
        billing_mode: "PAY_PER_REQUEST".into(),
        ..Default::default()
    });
    workspace.key_value = "account_001".into();
    workspace.use_key();
    workspace.executed = Some(Request {
        table: "orders".into(),
        index: None,
        mode: Mode::Query,
        parameters: workspace.query_parameters.clone(),
        limit: 100,
        cursor: None,
    });
    for index in 0..100 {
        let value = serde_json::json!({"account_id":{"S":"account_001"},"order_id":{"S":format!("order_{index:06}")},"total":{"N":"129.95"},"status":{"S":"paid"},"shipping":{"M":{"city":{"S":"Amsterdam"},"country":{"S":"NL"}}}});
        let json = serde_json::to_string_pretty(&value).unwrap();
        let keys = workspace.key_names();
        let preview = item_preview(&value, &keys);
        workspace.labels.push(key_label(&value, &keys));
        workspace.page.items.push(db::Item {
            value,
            json,
            preview,
        });
    }
    workspace.page.evaluated = 100;
    workspace.page.capacity_units = Some(3.5);
    workspace.page.elapsed = std::time::Duration::from_millis(38);
    workspace.page.next =
        Some(serde_json::json!({"account_id":{"S":"account_001"},"order_id":{"S":"order_000099"}}));
    if scene.contains("history") {
        for page in 1..=150 {
            workspace.cursors.record(
                page,
                Some(serde_json::json!({"id":{"N":page.to_string()}})),
                false,
            );
        }
        workspace.page_index = workspace.cursors.first();
    }
    workspace.selected_item = Some(0);
    workspace.inspector = true;
    if scene.contains("empty") {
        workspace.page.items.clear();
        workspace.labels.clear();
        workspace.selected_item = None;
        workspace.inspector = false;
    }
    if scene.contains("scan") {
        workspace.mode = Mode::Scan;
        workspace.inspector = false;
    }
    if scene.contains("between") {
        workspace.sort.operator = query_builder::Operator::Between;
        workspace.sort.value = "order_000010".into();
        workspace.sort.end = "order_000099".into();
        workspace.refresh_builder();
    }
    if scene.contains("advanced") {
        workspace.advanced_query = true;
    }
    if scene.contains("write-") {
        workspace.safe_mode = false;
        let kind = if scene.contains("create") {
            MutationKind::Create
        } else if scene.contains("delete") {
            MutationKind::Delete
        } else {
            MutationKind::Edit
        };
        let table = workspace.table.as_ref().unwrap();
        let original = workspace.page.items[0].value.clone();
        let key = mutation::key(&original, &table.keys).unwrap();
        let mut editor =
            item_editor::Editor::new(kind, table.name.clone(), table.keys.clone(), key);
        let mut desired = original.clone();
        if kind == MutationKind::Create {
            desired["order_id"] = serde_json::json!({"S":"order_new_001"});
            editor.key = mutation::key(&desired, &editor.keys).unwrap();
            editor.key_json = serde_json::to_string_pretty(&editor.key).unwrap();
        }
        desired["status"] = serde_json::json!({"S":"refunded"});
        desired["total"] = serde_json::json!({"N":"12345678901234567890123456789012345678"});
        editor.original = (kind != MutationKind::Create).then_some(original);
        editor.draft = serde_json::to_string_pretty(&desired).unwrap();
        editor.loaded = true;
        if !scene.contains("draft") {
            let plan = mutation::prepare(
                kind,
                &editor.table,
                &editor.keys,
                editor.original.as_ref(),
                (kind != MutationKind::Delete).then_some(desired),
            )
            .unwrap();
            editor.request_json = serde_json::to_string_pretty(&plan.body).unwrap();
            editor.plan = Some(plan);
        }
        if scene.contains("unknown") {
            editor.locked = true;
            editor.unknown = true;
            editor.error = Some("Connection closed before write acknowledgement.".into());
        }
        workspace.mutation_editor = Some(editor);
    }
    if scene.starts_with("transfer-") {
        workspace.safe_mode = scene.contains("export");
        workspace.transfer_editor = Some(transfer_view::fixture(
            workspace.table.clone().unwrap(),
            scene,
        ));
    }
    if scene.starts_with("table-") {
        workspace.safe_mode = false;
        workspace.table_editor = Some(table_editor::fixture(
            workspace.table.clone().unwrap(),
            scene,
        ));
    }
    workspace
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn table_management_modal_keeps_footer_visible_and_blocks_query_shortcut() {
        for width in [500.0, 1280.0] {
            for scene in [
                "table-details",
                "table-create",
                "table-create-review",
                "table-create-local",
                "table-create-local-review",
                "table-ttl",
                "table-ttl-review",
                "table-index-review",
                "table-delete-review",
                "table-unknown",
            ] {
                let mut workspace = fixture(scene);
                let ctx = egui::Context::default();
                for frame in 0..3 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 760.0),
                            )),
                            time: Some(frame as f64 / 60.0),
                            events: vec![egui::Event::Key {
                                key: egui::Key::Enter,
                                physical_key: Some(egui::Key::Enter),
                                pressed: true,
                                repeat: false,
                                modifiers: egui::Modifiers::COMMAND,
                            }],
                            ..Default::default()
                        },
                        |ctx| {
                            workspace.show(ctx, "Development", egui::Color32::GREEN);
                        },
                    );
                }
                let bounds = ctx
                    .data(|data| {
                        data.get_temp::<egui::Rect>(egui::Id::new("dynamo-table-modal-bounds"))
                    })
                    .unwrap();
                assert!(
                    ctx.content_rect().expand(1.0).contains_rect(bounds),
                    "{scene} at {width}: {bounds:?}"
                );
                assert!(!workspace.busy());
                assert!(workspace.table_editor.is_some());
            }
        }
    }
    #[test]
    fn management_absent_table_reconciliation_clears_stale_rows_preserving_drafts() {
        let mut workspace = fixture("table-details");
        let name = workspace.table_editor.as_ref().unwrap().table.clone();
        workspace.selected_table = Some(name.clone());
        workspace.tables = vec![name];
        workspace.query_parameters = "preserved query draft".into();
        workspace.scan_parameters = "preserved scan draft".into();
        let (sender, _jobs) = mpsc::sync_channel(1);
        let (replies, receiver) = mpsc::sync_channel(1);
        workspace.worker = Some(Worker { sender, receiver });
        workspace.pending = Some(Pending {
            id: 7,
            navigation: Navigation::ManagementLoad,
            cancel: Arc::new(AtomicBool::new(false)),
        });
        replies
            .send(Reply {
                id: 7,
                result: Err(crate::aws_http::Error {
                    message: "Table absent".into(),
                    code: Some("ResourceNotFoundException".into()),
                    cancelled: false,
                }),
            })
            .unwrap();
        workspace.poll();
        assert!(workspace.tables.is_empty());
        assert!(workspace.visible.is_empty());
        assert!(workspace.selected_table.is_none());
        assert!(workspace.table.is_none());
        assert!(workspace.page.items.is_empty());
        assert!(!workspace.inspector);
        assert_eq!(workspace.query_parameters, "preserved query draft");
        assert_eq!(workspace.scan_parameters, "preserved scan draft");
    }
    #[test]
    fn table_write_ack_survives_cancel_and_safe_mode_blocks_dispatch() {
        let mut workspace = fixture("table-create-review");
        let plan = workspace
            .table_editor
            .as_ref()
            .unwrap()
            .plan
            .clone()
            .unwrap();
        workspace.safe_mode = true;
        workspace.submit(Job::Manage(Box::new(plan)), Navigation::ManagementWrite);
        assert!(!workspace.busy());
        assert!(
            workspace
                .table_editor
                .as_ref()
                .unwrap()
                .error
                .as_ref()
                .unwrap()
                .contains("Safe mode")
        );
        workspace.table_editor.as_mut().unwrap().error = None;
        let (sender, _jobs) = mpsc::sync_channel(1);
        let (replies, receiver) = mpsc::sync_channel(1);
        workspace.worker = Some(Worker { sender, receiver });
        workspace.pending = Some(Pending {
            id: 4,
            navigation: Navigation::ManagementWrite,
            cancel: Arc::new(AtomicBool::new(true)),
        });
        workspace.discard_staged_changes();
        assert!(workspace.table_editor.is_some());
        replies
            .send(Reply {
                id: 4,
                result: Ok(Output::ManagementWritten(Box::new(
                    db::management::Outcome::Applied(None),
                ))),
            })
            .unwrap();
        workspace.poll();
        let editor = workspace.table_editor.as_ref().unwrap();
        assert!(editor.locked);
        assert!(!editor.unknown);
        assert!(editor.status.as_ref().unwrap().contains("acknowledged"));
        assert!(!workspace.has_staged_changes());
    }
    #[test]
    fn safe_mode_and_close_guards_protect_mutation_dispatch_and_drafts() {
        let mut workspace = fixture("");
        assert!(workspace.safe_mode);
        workspace.begin_mutation(MutationKind::Create);
        assert!(workspace.mutation_editor.is_none());
        workspace.safe_mode = false;
        workspace.begin_mutation(MutationKind::Create);
        assert!(workspace.has_staged_changes());
        workspace.discard_staged_changes();
        assert!(!workspace.has_staged_changes());
        let mut workspace = fixture("write-edit");
        let plan = workspace
            .mutation_editor
            .as_ref()
            .unwrap()
            .plan
            .clone()
            .unwrap();
        workspace.safe_mode = true;
        workspace.submit(Job::Write(Box::new(plan)), Navigation::MutationWrite);
        assert!(!workspace.busy());
        assert!(
            workspace
                .mutation_editor
                .as_ref()
                .unwrap()
                .error
                .as_ref()
                .unwrap()
                .contains("Safe mode")
        );
        workspace.pending = Some(Pending {
            id: 9,
            navigation: Navigation::MutationWrite,
            cancel: Arc::new(AtomicBool::new(false)),
        });
        workspace.discard_staged_changes();
        assert!(workspace.mutation_editor.is_some());
        assert!(workspace.busy());
        let mut workspace = fixture("write-unknown");
        assert!(!workspace.mutation_editor.as_ref().unwrap().can_close());
        workspace.mutation_editor.as_mut().unwrap().reconciled = true;
        assert!(workspace.mutation_editor.as_ref().unwrap().can_close());
    }
    #[test]
    fn write_outcome_survives_cancel_and_unknown_requires_reconciliation() {
        for applied in [true, false] {
            let mut workspace = fixture("write-edit");
            let (sender, _jobs) = mpsc::sync_channel(1);
            let (replies, receiver) = mpsc::sync_channel(1);
            workspace.worker = Some(Worker { sender, receiver });
            workspace.pending = Some(Pending {
                id: 4,
                navigation: Navigation::MutationWrite,
                cancel: Arc::new(AtomicBool::new(true)),
            });
            let outcome = if applied {
                mutation::Outcome::Applied
            } else {
                mutation::Outcome::Unknown(crate::aws_http::Error::message("transport interrupted"))
            };
            replies
                .send(Reply {
                    id: 4,
                    result: Ok(Output::Written(outcome)),
                })
                .unwrap();
            workspace.poll();
            let editor = workspace.mutation_editor.as_ref().unwrap();
            assert!(editor.locked);
            assert_eq!(editor.unknown, !applied);
            assert!(!editor.reconciled);
            assert!(
                editor
                    .draft
                    .contains("12345678901234567890123456789012345678")
            );
            assert_eq!(workspace.page.items.len(), 100);
        }
    }
    #[test]
    fn mutation_modal_preserves_draft_and_does_not_run_query_shortcut() {
        let ctx = egui::Context::default();
        let mut workspace = fixture("write-edit-draft");
        let before = workspace.mutation_editor.as_ref().unwrap().draft.clone();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(500.0, 760.0),
            )),
            events: vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            }],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            workspace.show(ctx, "Development", egui::Color32::GREEN);
        });
        assert!(!workspace.busy());
        assert_eq!(workspace.mutation_editor.as_ref().unwrap().draft, before);
        assert_eq!(workspace.page.items.len(), 100);
    }

    #[test]
    fn key_builder_and_advanced_drafts_stay_independent() {
        let mut workspace = fixture("");
        workspace.query_parameters = "{\"KeyConditionExpression\":\"manual draft\"}".into();
        workspace.scan_parameters = "{\"FilterExpression\":\"scan draft\"}".into();
        let manual = workspace.query_parameters.clone();
        let scan = workspace.scan_parameters.clone();
        workspace.sort.operator = query_builder::Operator::Between;
        workspace.sort.value = "order_000010".into();
        workspace.sort.end = "order_000099".into();
        workspace.refresh_builder();
        assert!(workspace.parameters().contains("BETWEEN"));
        assert_eq!(workspace.query_parameters, manual);
        workspace.advanced_query = true;
        assert_eq!(workspace.parameters(), manual);
        workspace.advanced_query = false;
        assert!(workspace.parameters().contains("BETWEEN"));
        workspace.key_value.clear();
        workspace.run();
        assert!(workspace.builder_error.is_some());
        assert!(!workspace.busy());
        assert_eq!(workspace.page.items.len(), 100);
        assert_eq!(workspace.query_parameters, manual);
        assert_eq!(workspace.scan_parameters, scan);
        workspace.key_value = "account_001".into();
        workspace.use_key();
        assert!(workspace.query_parameters.contains("BETWEEN"));
        assert_eq!(workspace.scan_parameters, scan);
    }
    #[test]
    fn item_labels_prioritize_query_sort_key_and_preserve_typed_values() {
        let workspace = fixture("");
        let keys = workspace.keys();
        let query = ordered_key_names(keys, Mode::Query);
        let scan = ordered_key_names(keys, Mode::Scan);
        assert_eq!(query, ["order_id", "account_id"]);
        assert_eq!(scan, ["account_id", "order_id"]);
        let value = serde_json::json!({
            "account_id": {"S": "account_001"},
            "order_id": {"N": "12345678901234567890123456789012345678"},
            "status": {"S": "paid"},
            "total": {"N": "129.9500000000000000000001"}
        });
        let original = value.to_string();
        let label = key_label(&value, &query);
        assert!(label.starts_with("12345678901234567890123456789012345678 (order_id: N)"));
        assert!(label.contains("account_001 (account_id: S)"));
        let preview = item_preview(&value, &query);
        assert!(!preview.contains("account_id") && !preview.contains("order_id"));
        assert!(preview.contains("129.9500000000000000000001"));
        assert_eq!(value.to_string(), original);
    }
    #[test]
    fn integrated_narrow_paging_stays_above_the_item_inspector() {
        fn paging_bounds(shape: &egui::Shape, clip: egui::Rect, found: &mut usize) {
            match shape {
                egui::Shape::Text(text)
                    if matches!(
                        text.galley.job.text.as_str(),
                        "Inspect" | "Previous" | "Next"
                    ) =>
                {
                    let rect = text.galley.rect.translate(text.pos.to_vec2()).expand(3.0);
                    assert!(
                        clip.contains_rect(rect),
                        "Paging control is clipped: {rect:?} outside {clip:?}"
                    );
                    *found += 1;
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        paging_bounds(shape, clip, found);
                    }
                }
                _ => (),
            }
        }
        for scene in ["dynamo", "dynamo-history"] {
            let ctx = egui::Context::default();
            crate::fonts::install(&ctx);
            let mut app = crate::Rustable::specialized_preview(
                &ctx,
                scene,
                crate::document_connection::Engine::Elasticsearch,
            );
            for _ in 0..3 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(500.0, 760.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        app.begin_workspace_frame(ctx);
                        app.render_workspace_frame(ctx);
                    },
                );
                let mut found = 0;
                for shape in output.shapes {
                    paging_bounds(&shape.shape, shape.clip_rect, &mut found);
                }
                assert_eq!(found, 3);
            }
        }
    }
    #[test]
    fn result_keyboard_selection_and_inspector_reopen_stay_local() {
        fn text_position(shapes: &[egui::epaint::ClippedShape], prefix: &str) -> egui::Pos2 {
            fn find(shape: &egui::Shape, prefix: &str) -> Option<egui::Pos2> {
                match shape {
                    egui::Shape::Text(text) if text.galley.job.text.starts_with(prefix) => {
                        Some(text.pos + egui::vec2(4.0, 6.0))
                    }
                    egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, prefix)),
                    _ => None,
                }
            }
            shapes
                .iter()
                .find_map(|shape| find(&shape.shape, prefix))
                .expect(prefix)
        }
        fn click(position: egui::Pos2) -> Vec<egui::Event> {
            vec![
                egui::Event::PointerMoved(position),
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        }
        fn key(key: egui::Key) -> Vec<egui::Event> {
            vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        }
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        let mut workspace = fixture("");
        workspace.inspector = false;
        let frame = |workspace: &mut Workspace, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 700.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    workspace.show(ctx, "Test", egui::Color32::BLUE);
                },
            )
        };
        frame(&mut workspace, vec![]);
        let output = frame(&mut workspace, vec![]);
        let row = text_position(&output.shapes, "order_000000");
        frame(&mut workspace, click(row));
        assert_eq!(workspace.selected_item, Some(0));
        assert!(workspace.inspector);
        frame(&mut workspace, key(egui::Key::End));
        assert_eq!(workspace.selected_item, Some(99));
        workspace.inspector = false;
        frame(&mut workspace, key(egui::Key::Enter));
        assert!(workspace.inspector);
        workspace.inspector = false;
        let output = frame(&mut workspace, vec![]);
        let inspect = text_position(&output.shapes, "Inspect");
        frame(&mut workspace, click(inspect));
        assert!(workspace.inspector);
        ctx.memory_mut(|memory| {
            if let Some(id) = memory.focused() {
                memory.surrender_focus(id);
            }
        });
        frame(&mut workspace, key(egui::Key::Home));
        assert_eq!(
            workspace.selected_item,
            Some(99),
            "unfocused results must not consume editor/navigation keys"
        );
    }
    #[test]
    fn key_template_preserves_typed_values_and_scan_draft() {
        let mut workspace = fixture("");
        let params: Value = serde_json::from_str(&workspace.query_parameters).unwrap();
        assert_eq!(
            params["ExpressionAttributeValues"][":pk"]["S"],
            "account_001"
        );
        workspace.scan_parameters = "{\"FilterExpression\":\"attribute_exists(#pk)\"}".into();
        workspace.key_value = "different account".into();
        workspace.use_key();
        assert!(workspace.scan_parameters.contains("FilterExpression"));
        assert!(workspace.query_parameters.contains("different account"));
    }
    #[test]
    fn empty_filtered_page_preserves_continuation() {
        let workspace = fixture("empty");
        assert!(workspace.page.items.is_empty());
        assert!(workspace.page.next.is_some());
        assert_eq!(workspace.page.evaluated, 100);
    }
    #[test]
    fn cancellation_wins_over_queued_success_and_worker_loss_settles() {
        let mut workspace = fixture("");
        let tables = workspace.tables.clone();
        let draft = workspace.query_parameters.clone();
        let (sender, _jobs) = mpsc::sync_channel(1);
        let (replies, receiver) = mpsc::sync_channel(1);
        workspace.worker = Some(Worker { sender, receiver });
        workspace.pending = Some(Pending {
            id: 7,
            navigation: Navigation::Catalog(false),
            cancel: Arc::new(AtomicBool::new(true)),
        });
        replies
            .send(Reply {
                id: 7,
                result: Ok(Output::Tables(db::Tables::default())),
            })
            .ok()
            .unwrap();
        workspace.poll();
        assert_eq!(workspace.tables, tables);
        assert_eq!(workspace.query_parameters, draft);
        assert!(workspace.notice.as_ref().unwrap().contains("cancelled"));
        assert!(!workspace.busy());
        drop(replies);
        workspace.poll();
        assert!(!workspace.connected && !workspace.busy());
        assert!(workspace.error.as_ref().unwrap().contains("Reconnect"));
        assert_eq!(workspace.tables, tables);
    }
    #[test]
    #[ignore = "release CPU workload for typed file transfer review and retained outcomes"]
    fn dynamodb_transfer_frame_benchmark() {
        for width in [500.0, 1280.0] {
            let ctx = egui::Context::default();
            let scenes = [
                "transfer-import",
                "transfer-import-custom-review",
                "transfer-export-query",
                "transfer-export-scan",
                "transfer-unknown",
                "transfer-partial",
            ];
            let mut workspace = fixture(scenes[0]);
            let mut samples = Vec::with_capacity(340);
            for frame in 0..360 {
                if frame % 30 == 0 {
                    workspace = fixture(scenes[(frame / 30) % scenes.len()]);
                }
                let start = std::time::Instant::now();
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 760.0),
                        )),
                        time: Some(frame as f64 / 120.0 + if frame >= 100 { 30.0 } else { 0.0 }),
                        events: if frame % 30 > 10 && frame % 30 < 20 {
                            vec![
                                egui::Event::PointerMoved(egui::pos2(width / 2.0, 420.0)),
                                egui::Event::MouseWheel {
                                    unit: egui::MouseWheelUnit::Point,
                                    delta: egui::vec2(0.0, -12.0),
                                    modifiers: egui::Modifiers::NONE,
                                },
                            ]
                        } else {
                            vec![]
                        },
                        ..Default::default()
                    },
                    |ctx| {
                        workspace.show(ctx, "Development", egui::Color32::GREEN);
                    },
                );
                let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                if frame == 0 || frame == 100 {
                    eprintln!("Dynamo transfer {width}px frame{frame}: {elapsed:.6}ms");
                }
                if frame >= 20 {
                    samples.push(elapsed);
                }
            }
            samples.sort_by(f64::total_cmp);
            crate::ui_benchmark::report(&format!("dynamodb/transfer/{width}"), &samples);
        }
    }
    #[test]
    #[ignore = "release CPU workload for table metadata, typed form, review and reconciliation"]
    fn dynamodb_management_frame_benchmark() {
        for width in [500.0, 1280.0] {
            let ctx = egui::Context::default();
            let mut workspace = fixture("table-details");
            let mut samples = vec![];
            for frame in 0..360 {
                let phase = (frame / 30) % 6;
                if frame % 30 == 0 {
                    workspace = fixture(
                        [
                            "table-details",
                            "table-create",
                            "table-index-review",
                            "table-unknown",
                            "table-create-local",
                            "table-ttl-review",
                        ][phase],
                    );
                }
                if phase == 1 && frame % 30 == 1 {
                    let id = egui::Id::new(("dynamo-table-field", "table-name", ctx.viewport_id()));
                    ctx.memory_mut(|m| m.request_focus(id));
                }
                let typing = phase == 1 && frame % 30 > 1 && frame % 4 == 2;
                let before = workspace.table_editor.as_ref().unwrap().table.len();
                let start = std::time::Instant::now();
                let output = ctx.run(
                    egui::RawInput {
                        events: if typing {
                            vec![egui::Event::Text("x".into())]
                        } else {
                            vec![]
                        },
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 760.0),
                        )),
                        time: Some(frame as f64 / 120.0 + if frame >= 100 { 30.0 } else { 0.0 }),
                        ..Default::default()
                    },
                    |ctx| {
                        workspace.show(ctx, "Development", egui::Color32::GREEN);
                    },
                );
                let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                if typing {
                    assert_eq!(
                        workspace.table_editor.as_ref().unwrap().table.len(),
                        before + 1
                    );
                }
                if frame == 0 || frame == 100 {
                    eprintln!("Dynamo management {width}px frame{frame}: {elapsed:.6}ms");
                }
                if frame >= 20 {
                    samples.push(elapsed);
                }
            }
            samples.sort_by(f64::total_cmp);
            crate::ui_benchmark::report(&format!("dynamodb/management/{width}"), &samples);
        }
    }
    #[test]
    #[ignore = "release CPU workload for typed item draft/review/reconciliation"]
    fn dynamodb_item_editor_frame_benchmark() {
        for width in [500.0, 1280.0] {
            let ctx = egui::Context::default();
            let mut workspace = fixture("write-edit-draft");
            let mut samples = vec![];
            for frame in 0..180 {
                if frame % 30 == 0 {
                    workspace = fixture(match (frame / 30) % 3 {
                        0 => "write-edit-draft",
                        1 => "write-edit",
                        _ => "write-unknown",
                    });
                }
                if (frame / 30) % 3 == 0 && frame % 30 == 1 {
                    ctx.memory_mut(|m| m.request_focus(egui::Id::new("dynamo-write-draft")));
                }
                let start = std::time::Instant::now();
                let output = ctx.run(
                    egui::RawInput {
                        events: if (frame / 30) % 3 == 0 && frame % 4 == 2 {
                            vec![egui::Event::Text(" ".into())]
                        } else {
                            vec![]
                        },
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 760.0),
                        )),
                        time: Some(frame as f64 / 120.0 + if frame >= 100 { 30.0 } else { 0.0 }),
                        ..Default::default()
                    },
                    |ctx| {
                        workspace.show(ctx, "Development", egui::Color32::GREEN);
                    },
                );
                let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                if frame == 0 || frame == 100 {
                    eprintln!("Dynamo item editor {width}px frame{frame}: {elapsed:.6}ms");
                }
                if frame >= 20 {
                    samples.push(elapsed);
                }
            }
            samples.sort_by(f64::total_cmp);
            crate::ui_benchmark::report(&format!("dynamodb/item-editor/{width}"), &samples);
        }
    }
    #[test]
    #[ignore = "release CPU workload for DynamoDB key builder and advanced draft"]
    fn dynamodb_query_builder_frame_benchmark() {
        for width in [500.0, 760.0, 1280.0] {
            let ctx = egui::Context::default();
            let mut workspace = fixture("");
            let mut samples = vec![];
            for frame in 0..200 {
                let start = std::time::Instant::now();
                workspace.advanced_query = (frame / 20) % 3 == 2;
                workspace.sort.operator = if (frame / 20) % 3 == 1 {
                    query_builder::Operator::Between
                } else {
                    query_builder::Operator::Any
                };
                if frame % 20 == 0 {
                    workspace.sort.value = "order_000010".into();
                    workspace.sort.end = "order_000099".into();
                    workspace.refresh_builder();
                }
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 760.0),
                        )),
                        time: Some(frame as f64 / 120.0 + if frame >= 100 { 30.0 } else { 0.0 }),
                        ..Default::default()
                    },
                    |ctx| {
                        workspace.show(ctx, "Development", egui::Color32::GREEN);
                    },
                );
                let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                if frame == 0 || frame == 100 {
                    eprintln!("DynamoDB builder {width}px frame {frame}: {elapsed:.6}ms");
                }
                if frame >= 20 {
                    samples.push(elapsed);
                }
            }
            samples.sort_by(f64::total_cmp);
            crate::ui_benchmark::report(&format!("dynamodb/query-builder/{width}"), &samples);
        }
    }
    #[test]
    #[ignore = "release CPU workload for key-aware DynamoDB workspace"]
    fn dynamodb_workspace_frame_benchmark() {
        for width in [500.0, 760.0, 1280.0] {
            let ctx = egui::Context::default();
            let mut workspace = fixture("");
            let mut samples = vec![];
            for frame in 0..180 {
                if frame % 30 == 0 || frame == 100 {
                    workspace.selected_item = Some((frame / 30) % 100);
                }
                let start = std::time::Instant::now();
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 760.0),
                        )),
                        time: Some(frame as f64 / 120.0 + if frame >= 100 { 30.0 } else { 0.0 }),
                        ..Default::default()
                    },
                    |ctx| {
                        workspace.show(ctx, "Development", egui::Color32::GREEN);
                    },
                );
                let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                if frame == 0 || frame == 100 {
                    eprintln!("DynamoDB {width}px frame {frame}: {elapsed:.6}ms");
                }
                if frame >= 20 {
                    samples.push(elapsed);
                }
            }
            samples.sort_by(f64::total_cmp);
            crate::ui_benchmark::report(&format!("dynamodb/workspace/{width}"), &samples);
        }
    }
}
