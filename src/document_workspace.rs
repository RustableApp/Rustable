//! Collection-oriented document workspace; all IO and JSON preparation is off-thread.
use crate::document_backend::{Catalog, Output, Page, Query, Request, Worker};
use crate::document_connection::{Credentials, Engine, Settings};
use eframe::egui;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const PAGE_SIZE: usize = 100;
const EDIT_BYTES: usize = 64 * 1024;
struct Pending {
    id: u64,
    query: Option<Query>,
    cancel: Arc<AtomicBool>,
    mutation: bool,
}
pub(crate) struct Workspace {
    worker: Option<Worker>,
    reconnect: Option<(Settings, Credentials)>,
    engine: Engine,
    pub connected: bool,
    catalog: Catalog,
    collection_search: String,
    visible_collections: Vec<usize>,
    selected_collection: Option<String>,
    query: String,
    pending: Option<Pending>,
    next_id: u64,
    executed: Option<Query>,
    page: Page,
    selected_document: Option<usize>,
    inspector: bool,
    reset_split: bool,
    json_view: crate::json_inspector_view::Inspector,
    draft: Option<crate::document_editor::Draft>,
    resource: Option<crate::document_resource_view::View>,
    safe_mode: bool,
    error: Option<String>,
    notice: Option<String>,
    saved_reload: Option<crate::document_mutation::Target>,
    toast: Option<(String, web_time::Instant)>,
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
        let engine = settings.engine;
        let restart = (settings.clone(), credentials.clone());
        let worker = Worker::spawn(settings, credentials, move || ctx.request_repaint());
        let mut this = Self::empty(engine);
        this.worker = Some(worker);
        this.reconnect = Some(restart);
        this.submit(Request::Catalog);
        this
    }
    fn empty(engine: Engine) -> Self {
        Self {
            worker: None,
            reconnect: None,
            engine,
            connected: false,
            catalog: Catalog::default(),
            collection_search: String::new(),
            visible_collections: vec![],
            selected_collection: None,
            query: match engine {
                Engine::Elasticsearch => "{\n  \"query\": {\n    \"match_all\": {}\n  }\n}".into(),
                Engine::MongoDb => "{}".into(),
            },
            pending: None,
            next_id: 0,
            executed: None,
            page: Page::default(),
            selected_document: None,
            inspector: false,
            reset_split: false,
            json_view: Default::default(),
            draft: None,
            resource: None,
            safe_mode: true,
            error: None,
            notice: None,
            saved_reload: None,
            toast: None,
        }
    }
    fn reconnect(&mut self, ctx: &egui::Context) {
        if self.busy()
            || self
                .resource
                .as_ref()
                .is_some_and(|view| view.blocks_reconnect())
            || self
                .draft
                .as_ref()
                .is_some_and(|draft| draft.state == crate::document_editor::State::Editing)
        {
            return;
        }
        let Some((settings, credentials)) = &self.reconnect else {
            return;
        };
        self.worker = Some(Worker::spawn(settings.clone(), credentials.clone(), {
            let ctx = ctx.clone();
            move || ctx.request_repaint()
        }));
        self.connected = false;
        self.error = None;
        if let Some(view) = &self.resource {
            self.submit(Request::ResourceDetails(view.name.clone(), view.tab));
        } else if let Some(draft) = &self.draft {
            self.submit(draft.reload_request(self.engine));
        } else {
            self.submit(Request::Catalog);
        }
    }
    pub fn has_staged_changes(&self) -> bool {
        self.resource.as_ref().is_some_and(|view| view.staged())
            || self
                .draft
                .as_ref()
                .is_some_and(|draft| draft.state != crate::document_editor::State::Applied)
    }
    pub fn discard_staged_changes(&mut self) {
        if !self.busy() {
            self.draft = None;
            self.resource = None;
            self.inspector = self.selected_document.is_some();
        }
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn native_query_ready(&self) -> bool {
        !self.busy()
            && self.selected_collection.is_some()
            && self.draft.is_none()
            && !self.resource.as_ref().is_some_and(|view| view.staged())
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn native_run(&mut self) {
        if self.native_query_ready() {
            self.run();
        }
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn native_cancel(&mut self) {
        if let Some(pending) = &self.pending {
            pending.cancel.store(true, Ordering::Release);
        }
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn native_refresh(&mut self, catalog: bool) {
        if !self.native_query_ready() {
            return;
        }
        if catalog {
            self.submit(Request::Catalog);
        } else if let Some(query) = self.executed.clone() {
            self.submit(Request::Query(query));
        } else {
            self.run();
        }
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    fn submit(&mut self, request: Request) {
        if self.busy() {
            return;
        }
        if (self.draft.is_some() || self.resource.as_ref().is_some_and(|view| view.staged()))
            && matches!(&request, Request::Catalog | Request::Query(_))
        {
            self.error =
                Some("Apply or discard the staged document before changing the result set.".into());
            return;
        }
        if self.safe_mode
            && matches!(
                &request,
                Request::Mutate(_) | Request::ResourceCreate(_) | Request::IndexCreate(_)
            )
        {
            self.error = Some("Turn off Safe mode before applying document changes.".into());
            return;
        }
        let query = match &request {
            Request::Query(query) => Some(query.clone()),
            _ => None,
        };
        let mutation = matches!(
            &request,
            Request::Mutate(_) | Request::ResourceCreate(_) | Request::IndexCreate(_)
        );
        let id = self.next_id.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        if self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.submit(id, request, cancel.clone()))
        {
            self.next_id = id;
            self.pending = Some(Pending {
                id,
                query,
                cancel,
                mutation,
            });
            self.error = None;
            self.notice = None;
        } else {
            self.error = Some("Connection worker unavailable. Reconnect to continue.".into());
        }
    }
    fn poll(&mut self) {
        // At most one result is admitted per frame; the worker queue is bounded too.
        let Some(worker) = self.worker.as_ref() else {
            return;
        };
        let reply = match worker.replies.try_recv() {
            Ok(reply) => reply,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.mutation)
                    && let Some(draft) = &mut self.draft
                {
                    draft.state = crate::document_editor::State::Unknown;
                    draft.message = Some("Connection worker stopped during a write. Outcome is unknown; reconnect and reload before another change.".into());
                }
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.mutation)
                    && let Some(view) = &mut self.resource
                {
                    view.unknown_pending_write();
                }
                self.pending = None;
                self.saved_reload = None;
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
        if pending.cancel.load(Ordering::Relaxed) && !pending.mutation {
            self.notice = Some(
                if self.saved_reload.take().is_some() {
                    "Document saved. Reload cancelled; refresh to view its current content."
                } else {
                    "Read cancelled; previously loaded results are retained."
                }
                .into(),
            );
            return;
        }
        match reply.result {
            Ok(Output::IndexReady(request, json)) => {
                if let Some(index) = self.resource.as_mut().and_then(|view| view.index.as_mut()) {
                    index.prepared(request, json);
                }
            }
            Ok(Output::IndexCreated(outcome)) => {
                if let Some(index) = self.resource.as_mut().and_then(|view| view.index.as_mut()) {
                    index.outcome(outcome);
                }
            }
            Ok(Output::ResourceReady(request)) => {
                if let Some(view) = &mut self.resource {
                    view.prepared(request);
                }
            }
            Ok(Output::ResourceCreated(outcome)) => {
                if let crate::document_resource::Created::Applied(name) = &outcome
                    && self.catalog.collections.len() < 10_000
                    && !self.catalog.collections.contains(name)
                {
                    // Creation acknowledgement supplies the exact name: no catalog refresh RTT.
                    self.catalog.collections.push(name.clone());
                    self.catalog.collections.sort();
                    self.filter_collections();
                }
                if let Some(view) = &mut self.resource {
                    view.outcome(outcome);
                }
            }
            Ok(Output::ResourceDetails(details)) => {
                self.connected = true;
                if let Some(view) = &mut self.resource
                    && view.name == details.name
                {
                    view.loaded(details);
                }
            }
            Ok(Output::Catalog(catalog)) => {
                self.connected = true;
                self.catalog = catalog;
                self.filter_collections();
                if self
                    .selected_collection
                    .as_ref()
                    .is_some_and(|selected| !self.catalog.collections.contains(selected))
                {
                    self.selected_collection = None;
                    self.executed = None;
                    self.page = Page::default();
                    self.json_view.clear();
                    self.selected_document = None;
                    self.inspector = false;
                }
            }
            Ok(Output::Page(page)) => {
                self.connected = true;
                self.json_view.clear();
                self.page = page;
                self.executed = pending.query;
                self.selected_document = None;
                self.inspector = false;
            }
            Ok(Output::Mutation(outcome)) => {
                use crate::{document_editor::State, document_mutation::Outcome};
                if let Some(draft) = &mut self.draft {
                    match outcome {
                        Outcome::Applied(target) => {
                            let deleted = draft.kind == crate::document_mutation::Kind::Delete;
                            self.draft = None;
                            self.toast = Some((
                                if deleted {
                                    "Document deleted"
                                } else {
                                    "Document saved"
                                }
                                .into(),
                                web_time::Instant::now(),
                            ));
                            self.notice = None;
                            self.json_view.clear();
                            if deleted {
                                self.page.documents.retain(|document| {
                                    document.id != target.id
                                        || document.collection != target.collection
                                });
                                self.selected_document = (!self.page.documents.is_empty())
                                    .then_some(
                                        self.selected_document
                                            .unwrap_or(0)
                                            .min(self.page.documents.len().saturating_sub(1)),
                                    );
                                self.inspector = self.selected_document.is_some();
                                self.page.total = None;
                                self.page.total_exact = false;
                            } else {
                                self.saved_reload = Some(target.clone());
                                self.submit(Request::Reload(target));
                                if self.pending.is_none() {
                                    self.saved_reload = None;
                                    self.error=Some("Document saved, but the connection worker could not reload it. Reconnect and refresh to view its current content.".into());
                                }
                                self.inspector = true;
                            }
                        }
                        Outcome::Conflict(message) => {
                            draft.state = State::Conflict;
                            draft.message = Some(message);
                        }
                        Outcome::Unknown(message) => {
                            draft.state = State::Unknown;
                            draft.message = Some(message);
                        }
                        Outcome::Rejected(message) => draft.message = Some(message),
                    }
                }
            }
            Ok(Output::Reloaded { target, document }) => {
                if self.saved_reload.take().is_some() {
                    self.json_view.clear();
                    if let Some(document) = document {
                        if let Some(index) = self.page.documents.iter().position(|old| {
                            old.id == target.id && old.collection == target.collection
                        }) {
                            let retained: usize = self
                                .page
                                .documents
                                .iter()
                                .enumerate()
                                .filter(|(i, _)| *i != index)
                                .map(|(_, item)| {
                                    item.json.len()
                                        + item.preview.len()
                                        + item.id.len()
                                        + item.collection.len()
                                })
                                .sum();
                            if retained.saturating_add(
                                document.json.len()
                                    + document.preview.len()
                                    + document.id.len()
                                    + document.collection.len(),
                            ) <= 16 * 1024 * 1024
                            {
                                self.page.documents[index] = document;
                                self.selected_document = Some(index);
                            } else {
                                self.error=Some("Document saved, but its updated size exceeds the result memory limit. Refresh the documents to inspect it.".into());
                            }
                        } else {
                            self.page = Page {
                                documents: vec![document],
                                ..Default::default()
                            };
                            self.executed = None;
                            self.selected_document = Some(0);
                        }
                        self.inspector = true;
                    } else {
                        self.error = Some(
                            "Document saved, but it is no longer available when reloading.".into(),
                        );
                    }
                    return;
                }
                self.json_view.clear();
                // A direct lookup is not a search page. Keep it separately scoped
                // instead of growing retained results across repeated creates/reloads.
                self.page = Page {
                    documents: document.into_iter().collect(),
                    ..Default::default()
                };
                self.selected_document = (!self.page.documents.is_empty()).then_some(0);
                self.executed = None;
                if let Some(draft) = &mut self.draft {
                    draft.target = target;
                    draft.reconciled = true;
                    draft.message = Some("Current server state loaded. Your draft is retained. Discard it to inspect the server document, then start a new edit if needed.".into());
                }
                self.notice = Some("Document reloaded directly from the server. Run the query again to refresh result ordering and totals.".into());
            }
            Err(error) => {
                if self.saved_reload.take().is_some() {
                    self.error = Some(format!(
                        "Document saved, but reloading failed: {}",
                        error.message
                    ));
                    return;
                }
                if error.cancelled {
                    self.notice = Some(error.message);
                } else {
                    self.error = Some(error.message);
                }
            }
        }
    }
    fn filter_collections(&mut self) {
        let query = self.collection_search.trim().to_lowercase();
        self.visible_collections = self
            .catalog
            .collections
            .iter()
            .enumerate()
            .filter_map(|(index, name)| name.to_lowercase().contains(&query).then_some(index))
            .collect();
    }
    fn run(&mut self) {
        if self.resource.as_ref().is_some_and(|view| !view.staged()) {
            self.resource = None;
            self.inspector = self.selected_document.is_some();
        }
        if self.query.len() > EDIT_BYTES {
            self.error = Some("Query exceeds the 64 KiB editor limit.".into());
            return;
        }
        if let Some(collection) = &self.selected_collection {
            self.submit(Request::Query(Query {
                collection: collection.clone(),
                text: self.query.clone(),
                offset: 0,
                limit: PAGE_SIZE,
            }));
        }
    }
    fn next_page(&mut self, forward: bool) {
        if let Some(mut query) = self.executed.clone() {
            query.offset = if forward {
                query.offset.saturating_add(query.limit as u64)
            } else {
                query.offset.saturating_sub(query.limit as u64)
            };
            self.submit(Request::Query(query));
        }
    }
    fn choose_collection(&mut self, name: String) {
        if self.busy()
            || self.draft.is_some()
            || self.resource.as_ref().is_some_and(|view| view.staged())
            || self.selected_collection.as_ref() == Some(&name)
        {
            return;
        }
        self.selected_collection = Some(name);
        self.executed = None;
        self.page = Page::default();
        self.json_view.clear();
        self.selected_document = None;
        self.inspector = false;
        self.resource = None;
        self.error = None;
        if self.engine == Engine::Elasticsearch {
            self.query = "{\n  \"query\": { \"match_all\": {} }\n}".into();
            self.run();
        }
    }
    /// Returns true when the user opens the connection manager.
    pub fn show(&mut self, ctx: &egui::Context, title: &str, color: egui::Color32) -> bool {
        self.poll();
        let mut manager = false;
        let busy = self.busy();
        let run_shortcut =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
        if run_shortcut && !busy && self.selected_collection.is_some() {
            self.run();
        }
        egui::TopBottomPanel::top("document-toolbar").exact_height(44.0).show(ctx, |ui| {
            crate::controls::base_spacing(ui.spacing_mut());
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                crate::icons::toolbar_group(ui, 3, |ui| {
                        if ui.add_enabled_ui(!self.busy() && self.reconnect.is_some(), |ui| crate::icons::button(ui, "rotate-cw", crate::icons::TOOLBAR_BUTTON, false)).inner.on_hover_text("Reconnect · keep drafts and loaded results").clicked() {
                            self.reconnect(ctx);
                        }

                    manager = crate::icons::button(ui, "plug", crate::icons::TOOLBAR_BUTTON, false).on_hover_text("Connections").clicked();
                    if ui.add_enabled_ui(!busy && self.draft.is_none() && !self.resource.as_ref().is_some_and(|view|view.staged()) && !self.resource.as_ref().is_some_and(|view|view.staged()), |ui| crate::icons::button(ui, "refresh-cw", crate::icons::TOOLBAR_BUTTON, false)).inner.on_hover_text("Refresh index or collection list").clicked() {
                        self.submit(Request::Catalog);
                    }
                });
                let (identity, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                ui.painter().circle_filled(identity.center(), 4.0, color);
                ui.add(egui::Label::new(egui::RichText::new(title).strong()).truncate()).on_hover_text(title);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_enabled(!busy, egui::Checkbox::new(&mut self.safe_mode, "Safe mode")).on_hover_text("Safe mode blocks document writes. Turn it off to stage changes; Apply is still explicit.");
                    ui.weak(self.engine.label());
                });
            });
        });
        let compact_sidebar = ctx.content_rect().width() < 780.0;
        egui::SidePanel::left("document-collections")
            .default_width(if compact_sidebar { 170.0 } else { 225.0 })
            .width_range(130.0..=360.0)
            .resizable(true)
            .show(ctx, |ui| self.sidebar(ui));
        let content_width = ctx.available_rect().width();
        if std::mem::take(&mut self.reset_split) {
            ctx.data_mut(|data| {
                data.remove::<egui::containers::panel::PanelState>(egui::Id::new(
                    "document-inspector",
                ))
            });
        }
        if self.inspector
            && (self.selected_document.is_some() || self.draft.is_some() || self.resource.is_some())
        {
            if content_width < 720.0 {
                egui::TopBottomPanel::bottom("document-inspector-bottom")
                    .default_height(
                        if self.json_view.is_tree()
                            || self.draft.is_some()
                            || self.resource.is_some()
                        {
                            340.0
                        } else {
                            220.0
                        },
                    )
                    .min_height(
                        if self.json_view.is_tree()
                            || self.draft.is_some()
                            || self.resource.is_some()
                        {
                            340.0
                        } else {
                            110.0
                        },
                    )
                    .resizable(true)
                    .show(ctx, |ui| self.inspect(ui, false));
            } else {
                egui::SidePanel::right("document-inspector")
                    .default_width((content_width * 0.5).min(content_width - 360.0))
                    .width_range(300.0..=(content_width - 360.0).max(300.0))
                    .resizable(true)
                    .show(ctx, |ui| self.inspect(ui, true));
            }
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            if ui.available_height() < 360.0 {
                // Keep controls reachable beside a tall bottom inspector. Cap the
                // child layout so the nested results table remains virtualized.
                egui::ScrollArea::vertical()
                    .id_salt("document-compact-content")
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_max_height(420.0);
                        self.central_content(ui);
                    });
            } else {
                self.central_content(ui);
            }
        });
        self.show_toast(ctx);
        manager
    }
    fn show_toast(&mut self, ctx: &egui::Context) {
        let Some((message, started)) = &self.toast else {
            return;
        };
        let duration = std::time::Duration::from_secs(4);
        if started.elapsed() >= duration {
            self.toast = None;
            return;
        }
        let mut dismiss = false;
        egui::Area::new(egui::Id::new("document-saved-notification"))
            .anchor(egui::Align2::RIGHT_BOTTOM, [-16.0, -48.0])
            .order(egui::Order::Foreground)
            .movable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .inner_margin(14)
                    .corner_radius(8)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(message);
                            dismiss = ui
                                .small_button("×")
                                .on_hover_text("Dismiss notification")
                                .clicked();
                        });
                    });
            });
        if dismiss {
            self.toast = None;
        } else {
            ctx.request_repaint_after(duration.saturating_sub(started.elapsed()));
        }
    }
    fn central_content(&mut self, ui: &mut egui::Ui) {
        crate::controls::base_spacing(ui.spacing_mut());
        crate::controls::rounded_action_buttons(ui);
        self.editor(ui);
        ui.add_space(8.0);
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
            ui.add_space(5.0);
        }
        if let Some(notice) = &self.notice {
            ui.weak(notice);
            ui.add_space(5.0);
        }
        for warning in &self.page.warnings {
            ui.colored_label(ui.visuals().warn_fg_color, warning);
        }
        self.results(ui);
    }
    fn sidebar(&mut self, ui: &mut egui::Ui) {
        crate::controls::base_spacing(ui.spacing_mut());
        let title = match self.engine {
            Engine::Elasticsearch => "Indices",
            Engine::MongoDb => "Collections",
        };
        ui.horizontal(|ui| {
            ui.strong(title);
            ui.weak(self.catalog.collections.len().to_string());
        });
        ui.horizontal_wrapped(|ui| {
            let available = !self.busy()
                && !self.has_staged_changes()
                && self.draft.is_none()
                && !self.resource.as_ref().is_some_and(|view| view.staged());
            if ui
                .add_enabled(
                    available && self.connected,
                    egui::Button::new(if self.engine == Engine::Elasticsearch {
                        "New index"
                    } else {
                        "New collection"
                    }),
                )
                .clicked()
            {
                self.resource = Some(crate::document_resource_view::View::new(
                    String::new(),
                    true,
                ));
                self.inspector = true;
            }
            if ui
                .add_enabled(
                    available && self.selected_collection.is_some(),
                    egui::Button::new("Details"),
                )
                .clicked()
            {
                let name = self.selected_collection.clone().unwrap();
                self.resource = Some(crate::document_resource_view::View::new(
                    name.clone(),
                    false,
                ));
                self.inspector = true;
                self.submit(Request::ResourceDetails(
                    name,
                    crate::document_resource::Tab::Definition,
                ));
            }
        });
        ui.add_space(6.0);
        if ui
            .add(
                egui::TextEdit::singleline(&mut self.collection_search)
                    .char_limit(256)
                    .hint_text(format!("Filter {}…", title.to_lowercase()))
                    .desired_width(f32::INFINITY),
            )
            .changed()
        {
            self.filter_collections();
        }
        ui.add_space(6.0);
        if self.catalog.truncated {
            ui.weak("Showing the first 10,000 names.");
        }
        if self.visible_collections.is_empty() {
            if self.busy() && self.catalog.collections.is_empty() {
                ui.weak("Loading…");
            } else if self.connected && self.catalog.collections.is_empty() {
                ui.weak(format!("No {} available.", title.to_lowercase()));
            } else if !self.collection_search.is_empty() {
                ui.weak("No matching names.");
            } else {
                ui.weak("Refresh to load names.");
            }
        }
        let mut chosen = None;
        let busy = self.busy();
        egui::ScrollArea::vertical()
            .id_salt("document-collection-list")
            .auto_shrink([false, false])
            .show_rows(ui, 27.0, self.visible_collections.len(), |ui, range| {
                for index in range {
                    let name = &self.catalog.collections[self.visible_collections[index]];
                    let selected = self.selected_collection.as_ref() == Some(name);
                    let response = ui.add_enabled(
                        !busy
                            && self.draft.is_none()
                            && !self.resource.as_ref().is_some_and(|view| view.staged())
                            && !self.resource.as_ref().is_some_and(|view| view.staged()),
                        egui::Button::selectable(selected, egui::RichText::new(name).monospace())
                            .right_text("")
                            .truncate()
                            .min_size(egui::vec2(ui.available_width(), 25.0)),
                    );
                    if response.clicked() {
                        chosen = Some(name.clone());
                    }
                    response.on_hover_text(name);
                }
            });
        if let Some(name) = chosen {
            self.resource = None;
            self.choose_collection(name);
        }
    }
    fn editor(&mut self, ui: &mut egui::Ui) {
        let busy = self.busy();
        ui.horizontal_wrapped(|ui| {
            ui.strong(match self.engine {
                Engine::Elasticsearch => "Search documents",
                Engine::MongoDb => "Find documents",
            });
            if let Some(name) = &self.selected_collection {
                ui.add(egui::Label::new(egui::RichText::new(name).monospace()).truncate())
                    .on_hover_text(name);
            }
        });
        ui.weak(match self.engine {
            Engine::Elasticsearch => {
                "JSON search body · 100 hits per page · pagination is managed here"
            }
            Engine::MongoDb => {
                "JSON find filter · 100 documents per page · Extended JSON is supported"
            }
        });
        ui.add_space(6.0);
        egui::Frame::new()
            .fill(ui.visuals().extreme_bg_color)
            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
            .corner_radius(6)
            .inner_margin(8)
            .show(ui, |ui| {
                egui::ScrollArea::both()
                    .id_salt("document-query-editor")
                    .max_height((ui.available_height() - 210.0).clamp(60.0, 130.0))
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.query)
                                .id_salt("document-query-text")
                                .font(egui::TextStyle::Monospace)
                                .desired_rows(5)
                                .desired_width(f32::INFINITY)
                                .char_limit(EDIT_BYTES)
                                .code_editor()
                                .layouter(&mut crate::redis_value_editor::layout),
                        );
                    });
            });
        ui.add_space(6.0);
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
                        })
                        .min_size(egui::vec2(90.0, crate::controls::BUTTON_HEIGHT)),
                    )
                    .clicked()
                {
                    pending.cancel.store(true, Ordering::Relaxed);
                }
                ui.weak(if pending.mutation { if cancelling { "Cancelling locally; write outcome may be unknown" } else { "Applying document change…" } } else if cancelling { "Waiting for the bounded server request to finish" } else { "Loading…" });
            } else {
                let run = crate::icons::primary_shortcut_button(ui, "Run query", false, "Enter");
                if ui
                    .add_enabled(self.selected_collection.is_some() && self.draft.is_none() && !self.resource.as_ref().is_some_and(|view|view.staged()), run)
                    .clicked()
                {
                    self.run();
                }
            }
            if ui.add_enabled(!busy && !self.safe_mode && self.draft.is_none() && !self.resource.as_ref().is_some_and(|view|view.staged()) && self.selected_collection.is_some(), egui::Button::new("New document").min_size(egui::vec2(0.0, crate::controls::BUTTON_HEIGHT))).on_disabled_hover_text("Choose a collection and turn off Safe mode to create a document").clicked() {
                self.draft = Some(crate::document_editor::Draft::create(self.engine, self.selected_collection.clone().unwrap()));
                self.inspector = true;
            }
            if ui.add_enabled(
                self.selected_document.is_some() && self.draft.is_none() && !self.resource.as_ref().is_some_and(|view|view.staged()),
                egui::Button::new(if self.inspector { "Hide document" } else { "Inspect document" })
                    .min_size(egui::vec2(0.0, crate::controls::BUTTON_HEIGHT)),
            ).on_hover_text("Show or hide the selected document; use Enter from the results list to inspect").clicked() {
                self.inspector = !self.inspector;
            }
            if !busy
                && let Some(executed) = &self.executed
                && executed.text != self.query
            {
                ui.weak("Results show the last executed query");
            }
        });
    }
    fn results(&mut self, ui: &mut egui::Ui) {
        let available = ui.available_height();
        let busy = self.busy();
        let mut select = None;
        let mut previous = false;
        let mut next = false;
        crate::controls::table_surface(ui, |ui| {
            // Layout changes when the inspector opens; the result focus must
            // not inherit an auto-generated child UI id from that layout.
            let focus_id = egui::Id::new("document-result-focus");
            let action = if self.draft.is_none()
                && !self.resource.as_ref().is_some_and(|view| view.staged())
            {
                crate::result_navigation::handle(
                    ui,
                    focus_id,
                    self.page.documents.len(),
                    &mut self.selected_document,
                )
            } else {
                Default::default()
            };
            if action.inspect {
                self.resource = None;
                self.inspector = true;
            }
            let table_start = ui.next_widget_position();
            let table_width = ui.available_width();
            let header = 30.0;
            crate::controls::table_header_background(ui, header);
            let mut builder = egui_extras::TableBuilder::new(ui)
                .id_salt("document-results")
                .striped(true)
                .sense(egui::Sense::CLICK)
                .resizable(true)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .column(
                    egui_extras::Column::initial(165.0)
                        .range(70.0..=300.0)
                        .clip(true),
                )
                .column(egui_extras::Column::remainder().at_least(80.0).clip(true))
                .min_scrolled_height(30.0)
                .max_scroll_height((((available - 125.0) / 30.0).floor() * 30.0).max(30.0));
            if let Some(row) = action.scroll_to {
                builder = builder.scroll_to_row(row, None);
            }
            builder
                .header(header, |mut row| {
                    row.col(|ui| crate::controls::table_header(ui, "Document ID"));
                    row.col(|ui| crate::controls::table_header(ui, "Preview"));
                })
                .body(|body| {
                    body.rows(30.0, self.page.documents.len(), |mut row| {
                        let index = row.index();
                        let document = &self.page.documents[index];
                        row.set_selected(self.selected_document == Some(index));
                        row.col(|ui| {
                            ui.add(
                                egui::Label::new(egui::RichText::new(&document.id).monospace())
                                    .truncate()
                                    .selectable(false),
                            )
                            .on_hover_text(&document.id);
                        });
                        row.col(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&document.preview).monospace(),
                                )
                                .truncate()
                                .selectable(false),
                            )
                            .on_hover_text(&document.preview);
                        });
                        if row.response().clicked() {
                            select = Some(index);
                        }
                    })
                });
            let table_rect = egui::Rect::from_min_max(
                table_start,
                egui::pos2(table_start.x + table_width, ui.cursor().min.y),
            );
            crate::result_navigation::register_with_ring(
                ui,
                focus_id,
                table_rect,
                "Document results. Arrow keys select, Enter inspects.",
                false,
            );
            if select.is_some() {
                crate::result_navigation::focus(ui, focus_id);
            }
            if self.page.documents.is_empty() {
                ui.add_space(12.0);
                ui.label(if self.error.is_some() {
                    "No results available. Resolve the error and run again."
                } else if self.busy() {
                    "Loading documents…"
                } else if self.selected_collection.is_none() {
                    "Choose an index or collection to begin."
                } else if self.executed.is_none() {
                    "Run your query to browse documents."
                } else {
                    "No documents match this query."
                });
                ui.add_space(12.0);
            }
            ui.separator();
            ui.add_space(6.0);
            let offset = self.executed.as_ref().map_or(0, |q| q.offset);
            ui.horizontal_wrapped(|ui| {
                let count = self.page.documents.len() as u64;
                if count > 0 {
                    ui.weak(format!("{}–{}", offset + 1, offset + count));
                    if let Some(total) = self.page.total {
                        ui.weak(format!(
                            "of {total}{}",
                            if self.page.total_exact { "" } else { "+" }
                        ));
                    }
                    ui.weak(format!(
                        "· {:.0} ms",
                        self.page.elapsed.as_secs_f64() * 1000.0
                    ));
                } else {
                    ui.weak("0 documents");
                }
            });
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    next = ui
                        .add_enabled(
                            !busy
                                && self.draft.is_none()
                                && !self.resource.as_ref().is_some_and(|view| view.staged())
                                && self.page.has_more,
                            egui::Button::new("Next")
                                .min_size(egui::vec2(56.0, crate::controls::BUTTON_HEIGHT)),
                        )
                        .clicked();
                    previous = ui
                        .add_enabled(
                            !busy
                                && self.draft.is_none()
                                && !self.resource.as_ref().is_some_and(|view| view.staged())
                                && offset > 0,
                            egui::Button::new("Previous")
                                .min_size(egui::vec2(68.0, crate::controls::BUTTON_HEIGHT)),
                        )
                        .clicked();
                });
            });
        });
        if let Some(index) = select.filter(|_| {
            self.draft.is_none() && !self.resource.as_ref().is_some_and(|view| view.staged())
        }) {
            self.resource = None;
            self.selected_document = Some(index);
            self.inspector = true;
        }
        if previous {
            self.next_page(false);
        }
        if next {
            self.next_page(true);
        }
    }
    fn inspect(&mut self, ui: &mut egui::Ui, side_by_side: bool) {
        // Loading/empty management states must preserve the requested split too.
        // The available width already reflects any explicit user resize.
        ui.set_min_width(ui.available_width());
        if self.resource.is_some() {
            let busy = self.busy();
            let action =
                self.resource
                    .as_mut()
                    .unwrap()
                    .show(ui, self.engine, busy, self.safe_mode);
            use crate::document_resource_view::Action;
            match action {
                Some(Action::IndexPrepare(request)) => self.submit(Request::IndexPrepare(request)),
                Some(Action::IndexApply(request)) => self.submit(Request::IndexCreate(request)),
                Some(Action::Validate(request)) => self.submit(Request::ResourceValidate(request)),
                Some(Action::Apply(request)) => self.submit(Request::ResourceCreate(request)),
                Some(Action::Details(name, tab)) => {
                    self.submit(Request::ResourceDetails(name, tab))
                }
                Some(Action::Close) => {
                    self.resource = None;
                    self.inspector = self.selected_document.is_some();
                }
                None => (),
            }
            return;
        }
        if self.draft.is_some() {
            let busy = self.busy();
            let action = self
                .draft
                .as_mut()
                .unwrap()
                .show(ui, self.engine, busy, self.safe_mode);
            match action {
                Some(crate::document_editor::Action::Apply) => {
                    let mut change = self.draft.as_ref().unwrap().request();
                    change.confirmed = !self.safe_mode;
                    self.submit(Request::Mutate(change));
                }
                Some(crate::document_editor::Action::Discard) => {
                    self.draft = None;
                    self.inspector = self.selected_document.is_some();
                }
                Some(crate::document_editor::Action::Reload) => {
                    let request = self.draft.as_ref().unwrap().reload_request(self.engine);
                    self.submit(request);
                }
                None => (),
            }
            return;
        }
        let Some(index) = self.selected_document else {
            return;
        };
        let Some(document) = self.page.documents.get(index) else {
            return;
        };
        crate::controls::base_spacing(ui.spacing_mut());
        ui.horizontal(|ui| {
            ui.strong("Document");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if crate::icons::button(ui, "x", egui::vec2(24.0, 24.0), false)
                    .on_hover_text("Close document inspector")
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
                        .on_hover_text("Reset query/results and document panes to equal widths")
                        .clicked()
                {
                    self.reset_split = true;
                    ui.ctx().request_repaint();
                }
                ui.push_id(Arc::as_ptr(&document.json) as *const () as usize, |ui| {
                    crate::redis_value_editor::copy(
                        ui,
                        "document-json",
                        Some("Copy JSON"),
                        true,
                        || document.json.to_string(),
                    );
                });
            });
        });
        ui.add(egui::Label::new(egui::RichText::new(&document.id).monospace()).truncate())
            .on_hover_text(&document.id);
        ui.horizontal_wrapped(|ui| {
            ui.weak(&document.collection);
            if let Some(field_count) = document.field_count {
                ui.weak(format!("· {field_count} fields"));
            }
        });
        let mut stage = None;
        let mut reload = false;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !self.busy() && !self.safe_mode && document.edit_reason().is_none(),
                    egui::Button::new("Edit document"),
                )
                .on_disabled_hover_text(
                    document
                        .edit_reason()
                        .unwrap_or("Turn off Safe mode to edit this document"),
                )
                .clicked()
            {
                stage = Some(crate::document_mutation::Kind::Replace);
            }
            if ui
                .add_enabled(
                    !self.busy() && !self.safe_mode && document.revision.is_some(),
                    egui::Button::new("Delete document"),
                )
                .on_disabled_hover_text(
                    "Turn off Safe mode and reload the document's revision before deleting",
                )
                .clicked()
            {
                stage = Some(crate::document_mutation::Kind::Delete);
            }
            reload = ui
                .add_enabled(!self.busy(), egui::Button::new("Reload"))
                .on_hover_text(
                    "Fetch the full document directly, with a fresh concurrency revision",
                )
                .clicked();
        });
        ui.separator();
        self.json_view.show(ui, document.json.clone());
        if let Some(kind) = stage {
            self.draft = Some(crate::document_editor::Draft::existing(kind, document));
        } else if reload {
            let target = document.target();
            self.submit(Request::Reload(target));
        }
    }
}

#[cfg(any(test, feature = "qa"))]
pub(crate) fn fixture(engine: Engine, scene: &str) -> Workspace {
    let mut workspace = Workspace::empty(engine);
    workspace.connected = true;
    workspace.catalog.collections = [
        "customers",
        "events",
        "orders",
        "product_catalog",
        "production_events_archive_with_a_deliberately_long_name",
        "sessions",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    workspace.filter_collections();
    workspace.selected_collection = Some("customers".into());
    if engine == Engine::MongoDb {
        workspace.query =
            "{\n  \"active\": true,\n  \"plan\": { \"$in\": [\"Pro\", \"Enterprise\"] }\n}".into();
    }
    workspace.executed = Some(Query {
        collection: "customers".into(),
        text: workspace.query.clone(),
        offset: 0,
        limit: PAGE_SIZE,
    });
    for index in 0..100 {
        let mut value = serde_json::json!({
            "_id": format!("customer_{index:06}"),
            "name": (["Avery Chen", "Noah Williams", "Sofia Martinez", "Liam Anderson"][index % 4]),
            "email": format!("customer{index}@example.test"),
            "plan": if index % 3 == 0 { "Enterprise" } else { "Pro" },
            "active": true,
            "address": { "city": "Amsterdam", "country": "NL" },
            "tags": ["newsletter", "early-access"],
            "created_at": "2026-11-01T09:30:00Z"
        });
        if scene.contains("deep") {
            value["subscription"] = serde_json::json!({
                "status":"active", "billing":{"currency":"EUR","interval":"monthly","contact":{"name":"Avery Chen","email":"billing@example.test","address":{"street":"42 Canal Street","city":"Amsterdam","postal_code":"1012 AB","country":"NL"}}},
                "features":[{"name":"analytics","enabled":true,"limits":{"events_per_month":1000000,"retention_days":90}},{"name":"exports","enabled":true,"destinations":["warehouse","archive"]}],
                "notes":"Customer uses a shared workspace across regional teams. Preserve the full document for inspection and copying, including nested properties and long values."
            });
        }
        if engine == Engine::MongoDb {
            value["_id"] = serde_json::json!({"$oid":format!("{:08x}a17e9b2c3d4e5f60", 0x507f1f77usize + index)});
            value["created_at"] = serde_json::json!({"$date":"2026-11-01T09:30:00Z"});
        }
        let id = if engine == Engine::MongoDb {
            crate::document_backend::mongo_document_id(&value)
        } else {
            format!("customer_{index:06}")
        };
        workspace
            .page
            .documents
            .push(crate::document_backend::document(
                id,
                "customers".into(),
                value,
            ));
    }
    workspace.page.total = (engine == Engine::Elasticsearch).then_some(2_438);
    workspace.page.total_exact = engine == Engine::Elasticsearch;
    workspace.page.has_more = true;
    workspace.page.elapsed = std::time::Duration::from_millis(24);
    workspace.selected_document = Some(0);
    workspace.inspector = true;
    if scene.contains("tree") {
        workspace.json_view.select_tree();
    }
    if scene == "empty" || scene == "error" {
        workspace.page = Page::default();
        workspace.selected_document = None;
        workspace.inspector = false;
        if scene == "error" {
            workspace.error = Some("Authentication failed. Check your credentials and index or collection permissions.".into());
        }
    }
    if scene.contains("write-edit") {
        workspace.safe_mode = false;
        workspace.draft = Some(crate::document_editor::Draft::create(
            engine,
            "customers".into(),
        ));
    }
    if scene.contains("write-large") {
        workspace.safe_mode = false;
        let document = crate::document_backend::document(
            "customer-large".into(),
            "customers".into(),
            serde_json::json!({"name":"Large document example","payload":"a".repeat(240*1024)}),
        );
        workspace.draft = Some(crate::document_editor::Draft::existing(
            crate::document_mutation::Kind::Replace,
            &document,
        ));
    }
    workspace
}

#[cfg(feature = "qa")]
impl crate::Rustable {
    /// Disposable preview: no saved profiles, preferences, credentials or network.
    pub fn run_document_preview() -> eframe::Result {
        struct Preview {
            app: crate::Rustable,
            picker: Option<crate::connector_picker::Picker>,
            path: std::path::PathBuf,
            frames: u32,
            compact_scroll: bool,
            viewport_width: f32,
            live_stage: Option<u8>,
            live_scene: String,
            started: std::time::Instant,
            saved: Option<std::sync::mpsc::Receiver<()>>,
        }
        impl eframe::App for Preview {
            fn persist_egui_memory(&self) -> bool {
                false
            }
            fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
                input.time = Some(self.frames as f64 / 60.0);
                if self.compact_scroll && (8..15).contains(&self.frames) {
                    input.events.push(egui::Event::PointerMoved(egui::pos2(
                        self.viewport_width - 30.0,
                        180.0,
                    )));
                    input.events.push(egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -80.0),
                        modifiers: egui::Modifiers::NONE,
                    });
                }
            }
            fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
                if self.saved.as_ref().is_some_and(|rx| rx.try_recv().is_ok()) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                let mut live_ready = self.live_stage.is_none();
                if let Some(stage) = &mut self.live_stage {
                    let workspace = self
                        .app
                        .document_workspace_mut()
                        .expect("document fixture workspace");
                    workspace.poll();
                    if let Some(error) = &workspace.error {
                        panic!("Live document fixture failed: {error}");
                    }
                    if self.live_scene.starts_with("index-") {
                        assert_eq!(workspace.engine, Engine::MongoDb);
                        let time_series = self.live_scene.contains("timeseries");
                        let collection = if time_series {
                            "rustable_qa_measurements"
                        } else {
                            "events"
                        };
                        if *stage == 0 && !workspace.busy() && workspace.connected {
                            workspace.safe_mode = false;
                            workspace.inspector = true;
                            workspace.selected_collection = Some(collection.into());
                            workspace.resource = Some(crate::document_resource_view::View::new(
                                collection.into(),
                                false,
                            ));
                            workspace.submit(Request::ResourceDetails(
                                collection.into(),
                                crate::document_resource::Tab::Definition,
                            ));
                            *stage = 1;
                        } else if *stage == 1 && !workspace.busy() {
                            let view = workspace.resource.as_mut().unwrap();
                            let details = view.details.as_ref().unwrap();
                            let mut index = if time_series {
                                assert!(details.mongo_time_series);
                                crate::document_index_view::Editor::from_request(
                                    crate::document_index::Create::time_series(
                                        collection.into(),
                                        details.mongo_uuid.clone(),
                                    ),
                                )
                            } else {
                                crate::document_index_view::Editor::new(
                                    collection.into(),
                                    details
                                        .mongo_uuid
                                        .clone()
                                        .expect("ordinary fixture collection UUID"),
                                )
                            };
                            if time_series && !self.live_scene.contains("edit") {
                                index.request.identity =
                                    crate::document_index::Identity::TimeSeriesName {
                                        acknowledged: true,
                                    };
                            }
                            index.request.name = "rustable_qa_tenant_created".into();
                            index.request.keys = vec![
                                crate::document_index::Key {
                                    field: "tenant".into(),
                                    kind: crate::document_index::KeyType::Ascending,
                                },
                                crate::document_index::Key {
                                    field: if time_series {
                                        "timestamp"
                                    } else {
                                        "created_at"
                                    }
                                    .into(),
                                    kind: crate::document_index::KeyType::Descending,
                                },
                            ];
                            let request = index.request.clone();
                            view.index = Some(index);
                            if self.live_scene.contains("edit") {
                                *stage = 7;
                            } else {
                                workspace.submit(Request::IndexPrepare(request));
                                *stage = 2;
                            }
                        } else if *stage == 2
                            && !workspace.busy()
                            && self.live_scene.contains("saved")
                        {
                            let index =
                                workspace.resource.as_ref().unwrap().index.as_ref().unwrap();
                            assert!(index.state == crate::document_resource_view::State::Review);
                            let mut request = index.request.clone();
                            request.confirmed = true;
                            workspace.submit(Request::IndexCreate(request));
                            *stage = 3;
                        } else if *stage == 3 && !workspace.busy() {
                            assert!(
                                workspace
                                    .resource
                                    .as_ref()
                                    .unwrap()
                                    .index
                                    .as_ref()
                                    .unwrap()
                                    .state
                                    == crate::document_resource_view::State::Applied
                            );
                            workspace.submit(Request::ResourceDetails(
                                collection.into(),
                                crate::document_resource::Tab::Indexes,
                            ));
                            *stage = 4;
                        } else if *stage == 4 && !workspace.busy() {
                            *stage = 5;
                        }
                        live_ready = *stage == 5
                            || *stage == 7
                            || (*stage == 2
                                && !workspace.busy()
                                && !self.live_scene.contains("saved"));
                    } else if self.live_scene.starts_with("resource-") {
                        if *stage == 0 && !workspace.busy() && workspace.connected {
                            workspace.safe_mode = false;
                            workspace.inspector = true;
                            let name = format!(
                                "rustable-managed-{}",
                                chrono::Utc::now().timestamp_millis()
                            );
                            workspace.resource =
                                Some(crate::document_resource_view::View::new(name, true));
                            workspace.submit(Request::ResourceValidate(
                                workspace.resource.as_ref().unwrap().request(),
                            ));
                            *stage = 1;
                        } else if *stage == 1
                            && !workspace.busy()
                            && self.live_scene.contains("saved")
                        {
                            assert!(
                                workspace.resource.as_ref().is_some_and(|view| view.state
                                    == crate::document_resource_view::State::Review)
                            );
                            let mut request = workspace.resource.as_ref().unwrap().request();
                            request.confirmed = true;
                            workspace.submit(Request::ResourceCreate(request));
                            *stage = 2;
                        } else if *stage == 2 && !workspace.busy() {
                            let view = workspace.resource.as_ref().unwrap();
                            assert!(
                                view.state == crate::document_resource_view::State::Applied,
                                "resource creation must be acknowledged"
                            );
                            workspace.submit(Request::ResourceDetails(
                                view.name.clone(),
                                crate::document_resource::Tab::Definition,
                            ));
                            *stage = 3;
                        } else if *stage == 3 && !workspace.busy() {
                            assert!(workspace.resource.as_ref().unwrap().details.is_some());
                            *stage = 4;
                        }
                        live_ready = *stage == 4
                            || (*stage == 1
                                && !workspace.busy()
                                && !self.live_scene.contains("saved"));
                    } else {
                        if *stage == 0 && !workspace.busy() && workspace.connected {
                            workspace.choose_collection(
                                if workspace.engine == Engine::MongoDb {
                                    "customers"
                                } else {
                                    "rustable-doc-write-qa"
                                }
                                .into(),
                            );
                            workspace.run();
                            *stage = 1;
                        } else if *stage == 1
                            && !workspace.busy()
                            && !workspace.page.documents.is_empty()
                        {
                            workspace.safe_mode = false;
                            workspace.selected_document = Some(0);
                            workspace.inspector = true;
                            let document = &workspace.page.documents[0];
                            assert!(
                                document.edit_reason().is_none(),
                                "live fixture must expose revision/full source"
                            );
                            let mut draft = crate::document_editor::Draft::existing(
                                if self.live_scene.contains("delete") {
                                    crate::document_mutation::Kind::Delete
                                } else {
                                    crate::document_mutation::Kind::Replace
                                },
                                document,
                            );
                            draft.json = draft
                                .json
                                .replace("Avery Chen", "Avery Chen · reviewed edit");
                            workspace.draft = Some(draft);
                            *stage = 2;
                        } else if *stage == 2 && self.live_scene.contains("saved") {
                            let mut change = workspace.draft.as_ref().unwrap().request();
                            change.confirmed = true;
                            workspace.submit(Request::Mutate(change));
                            *stage = 3;
                        } else if *stage == 3 && !workspace.busy() {
                            assert!(
                                workspace.draft.is_none()
                                    && workspace.toast.is_some()
                                    && workspace.error.is_none(),
                                "fixture mutation must be acknowledged and reloaded"
                            );
                            *stage = 4;
                        }
                        live_ready =
                            *stage == 4 || (*stage == 2 && !self.live_scene.contains("saved"));
                    }
                    assert!(
                        self.started.elapsed().as_secs() < 60 || live_ready,
                        "document fixture did not become ready"
                    );
                    if !live_ready {
                        ctx.request_repaint();
                    }
                }
                if let Some(picker) = &mut self.picker {
                    egui::CentralPanel::default().show(ctx, |_| {});
                    picker.show(ctx, crate::app::connections::connector_unavailable);
                } else {
                    self.app.begin_workspace_frame(ctx);
                    self.app.render_workspace_frame(ctx);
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
                    let (sender, saved) = std::sync::mpsc::channel();
                    self.saved = Some(saved);
                    let ctx = ctx.clone();
                    std::thread::spawn(move || {
                        let mut bytes =
                            format!("P6\n{} {}\n255\n", image.width(), image.height()).into_bytes();
                        for pixel in &image.pixels {
                            bytes.extend_from_slice(&pixel.to_array()[..3]);
                        }
                        std::fs::write(path, bytes).expect("write document preview");
                        let _ = sender.send(());
                        ctx.request_repaint();
                    });
                }
                if live_ready {
                    self.frames += 1;
                }
                if self.frames <= 20 {
                    ctx.request_repaint();
                }
                if self.frames == 20 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                }
            }
        }
        let path = std::path::PathBuf::from(
            std::env::var_os("RUSTABLE_DOCUMENT_CAPTURE").expect("capture path"),
        );
        let width = std::env::var("RUSTABLE_DOCUMENT_WIDTH")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(1280.0);
        let height = std::env::var("RUSTABLE_DOCUMENT_HEIGHT")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(760.0);
        let light = std::env::var_os("RUSTABLE_DOCUMENT_LIGHT").is_some();
        let engine = if std::env::var_os("RUSTABLE_DOCUMENT_MONGO").is_some() {
            Engine::MongoDb
        } else {
            Engine::Elasticsearch
        };
        let scene = std::env::var("RUSTABLE_DOCUMENT_SCENE").unwrap_or_default();
        eframe::run_native(
            "Document workspace preview",
            eframe::NativeOptions {
                viewport: egui::ViewportBuilder::default().with_inner_size([width, height]),
                persist_window: false,
                ..Default::default()
            },
            Box::new(move |cc| {
                crate::fonts::install(&cc.egui_ctx);
                cc.egui_ctx.set_visuals(if light {
                    egui::Visuals::light()
                } else {
                    egui::Visuals::dark()
                });
                let mut app = crate::Rustable::specialized_preview(&cc.egui_ctx, &scene, engine);
                let live = std::env::var_os("RUSTABLE_DOCUMENT_LIVE").is_some();
                if live {
                    let (settings, secret) = if engine == Engine::MongoDb {
                        (
                            Settings {
                                engine,
                                endpoint:
                                    "mongodb://127.0.0.1:47017/?tls=false&directConnection=true"
                                        .into(),
                                database: "rustable_document_fixture".into(),
                                username: "rustable_fixture_admin".into(),
                                auth_database: "admin".into(),
                                authentication:
                                    crate::document_connection::Authentication::Password,
                            },
                            "rustable-test-only-admin",
                        )
                    } else {
                        (
                            Settings {
                                endpoint: "http://127.0.0.1:49200".into(),
                                username: "elastic".into(),
                                authentication:
                                    crate::document_connection::Authentication::Password,
                                ..Default::default()
                            },
                            "rustable-disposable-elastic-password",
                        )
                    };
                    app.replace_document_workspace(Workspace::new(
                        settings,
                        Credentials {
                            secret: secret.into(),
                        },
                        cc.egui_ctx.clone(),
                    ));
                }
                Ok(Box::new(Preview {
                    app,
                    picker: (scene == "picker").then(crate::connector_picker::Picker::default),
                    path,
                    frames: 0,
                    compact_scroll: scene.contains("compact-scroll"),
                    viewport_width: width,
                    live_stage: live.then_some(0),
                    live_scene: scene.clone(),
                    started: std::time::Instant::now(),
                    saved: None,
                }))
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loading_resource_preserves_equal_split_and_explicit_resize() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        egui_extras::install_image_loaders(&ctx);
        let mut workspace = fixture(Engine::MongoDb, "");
        workspace.selected_document = None;
        workspace.resource = Some(crate::document_resource_view::View::new(
            "events".into(),
            false,
        ));
        let mut frame = || {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 760.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    workspace.show(ctx, "Test", egui::Color32::BLUE);
                },
            );
        };
        for _ in 0..4 {
            frame();
        }
        let sidebar =
            egui::containers::panel::PanelState::load(&ctx, egui::Id::new("document-collections"))
                .unwrap();
        let inspector =
            egui::containers::panel::PanelState::load(&ctx, egui::Id::new("document-inspector"))
                .unwrap();
        assert!(
            (inspector.rect.width() - (1280.0 - sidebar.rect.width()) * 0.5).abs() <= 1.0,
            "loading content must not collapse the default split: {:?}",
            inspector.rect
        );
        ctx.data_mut(|data| {
            data.insert_persisted(
                egui::Id::new("document-inspector"),
                egui::containers::panel::PanelState {
                    rect: egui::Rect::from_min_size(
                        egui::pos2(880.0, 44.0),
                        egui::vec2(400.0, 716.0),
                    ),
                },
            )
        });
        frame();
        let inspector =
            egui::containers::panel::PanelState::load(&ctx, egui::Id::new("document-inspector"))
                .unwrap();
        assert!((inspector.rect.width() - 400.0).abs() <= 1.0);
    }
    #[test]
    fn index_worker_loss_keeps_unknown_state_and_close_guard() {
        use crate::document_resource_view::{State, View};
        let mut workspace = fixture(Engine::MongoDb, "");
        let mut view = View::new("events".into(), false);
        let uuid = mongodb::bson::Binary {
            subtype: mongodb::bson::spec::BinarySubtype::Uuid,
            bytes: vec![1; 16],
        };
        view.index = Some(crate::document_index_view::Editor::new(
            "events".into(),
            uuid,
        ));
        view.index.as_mut().unwrap().state = State::Review;
        workspace.resource = Some(view);
        let (worker, sender) = Worker::test_replies();
        workspace.worker = Some(worker);
        drop(sender);
        workspace.pending = Some(Pending {
            id: 1,
            query: None,
            cancel: Arc::new(AtomicBool::new(false)),
            mutation: true,
        });
        workspace.poll();
        assert!(
            workspace
                .resource
                .as_ref()
                .unwrap()
                .index
                .as_ref()
                .unwrap()
                .state
                == State::Unknown
        );
        assert!(workspace.has_staged_changes());
        assert!(!workspace.resource.as_ref().unwrap().blocks_reconnect());
    }
    #[test]
    fn resource_review_and_unknown_outcome_keep_navigation_guard() {
        use crate::document_resource_view::{State, View};
        let mut workspace = fixture(Engine::Elasticsearch, "");
        workspace.resource = Some(View::new("events".into(), true));
        for state in [State::Editing, State::Review, State::Unknown] {
            workspace.resource.as_mut().unwrap().state = state;
            assert!(workspace.has_staged_changes());
        }
        workspace.resource.as_mut().unwrap().state = State::Applied;
        assert!(!workspace.has_staged_changes());
        workspace.discard_staged_changes();
        assert!(workspace.resource.is_none());
    }
    #[test]
    fn staged_close_guard_protects_unsaved_and_uncertain_but_not_acknowledged_changes() {
        use crate::document_editor::{Draft, State};
        let mut workspace = fixture(Engine::Elasticsearch, "");
        workspace.draft = Some(Draft::create(Engine::Elasticsearch, "customers".into()));
        for state in [State::Editing, State::Conflict, State::Unknown] {
            workspace.draft.as_mut().unwrap().state = state;
            assert!(workspace.has_staged_changes());
        }
        workspace.draft.as_mut().unwrap().state = State::Applied;
        assert!(!workspace.has_staged_changes());
        workspace.discard_staged_changes();
        assert!(workspace.draft.is_none());
    }
    #[test]
    fn acknowledged_write_survives_late_cancel_and_worker_loss_preserves_unknown_draft() {
        use crate::document_editor::{Draft, State};
        use crate::document_mutation::Outcome;
        let mut workspace = fixture(Engine::Elasticsearch, "");
        let mut draft = Draft::create(Engine::Elasticsearch, "customers".into());
        draft.target.id = "created".into();
        let target = draft.target.clone();
        workspace.draft = Some(draft);
        let (worker, sender) = Worker::test_replies();
        workspace.worker = Some(worker);
        workspace.pending = Some(Pending {
            id: 7,
            query: None,
            cancel: Arc::new(AtomicBool::new(true)),
            mutation: true,
        });
        sender
            .send(crate::document_backend::Reply {
                id: 7,
                result: Ok(Output::Mutation(Outcome::Applied(target))),
            })
            .unwrap();
        workspace.poll();
        assert!(workspace.draft.is_none());
        assert_eq!(
            workspace.toast.as_ref().map(|(text, _)| text.as_str()),
            Some("Document saved")
        );
        assert!(!workspace.has_staged_changes());
        workspace.draft = Some(Draft::create(Engine::Elasticsearch, "customers".into()));
        workspace.pending = Some(Pending {
            id: 8,
            query: None,
            cancel: Arc::new(AtomicBool::new(false)),
            mutation: true,
        });
        drop(sender);
        workspace.poll();
        assert!(
            workspace
                .draft
                .as_ref()
                .is_some_and(|draft| draft.state == State::Unknown)
        );
        assert!(workspace.has_staged_changes());
    }
    fn texts(shape: &egui::Shape, output: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(text) => output.push((
                text.galley.text().into(),
                egui::Rect::from_min_size(text.pos, text.galley.size()),
            )),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    texts(shape, output);
                }
            }
            _ => {}
        }
    }
    #[test]
    fn document_navigation_reopens_and_resets_without_stealing_editor_keys() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        let mut workspace = fixture(Engine::Elasticsearch, "");
        workspace.inspector = false;
        let frame = |workspace: &mut Workspace, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 760.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    workspace.show(ctx, "Test", egui::Color32::BLUE);
                },
            )
        };
        let click = |output: &egui::FullOutput, prefix: &str| {
            let mut labels = Vec::new();
            for shape in &output.shapes {
                texts(&shape.shape, &mut labels);
            }
            let rect = labels
                .iter()
                .find(|(text, _)| text.starts_with(prefix))
                .expect(prefix)
                .1;
            let pos = rect.min + egui::vec2(5.0, 5.0);
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let key = |key| {
            vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        frame(&mut workspace, vec![]);
        let output = frame(&mut workspace, vec![]);
        frame(&mut workspace, click(&output, "customer_000000"));
        assert!(workspace.inspector, "row click must open the inspector");
        assert_eq!(
            ctx.memory(|memory| memory.focused()),
            Some(egui::Id::new("document-result-focus")),
            "clicked result table must own navigation focus"
        );
        frame(&mut workspace, key(egui::Key::End));
        assert_eq!(workspace.selected_document, Some(99));
        workspace.inspector = false;
        frame(&mut workspace, key(egui::Key::Enter));
        assert!(workspace.inspector);
        workspace.inspector = false;
        let output = frame(&mut workspace, vec![]);
        frame(&mut workspace, click(&output, "Inspect document"));
        assert!(workspace.inspector);
        // A visible reset also works for a previously dragged panel.
        ctx.data_mut(|data| {
            data.insert_persisted(
                egui::Id::new("document-inspector"),
                egui::containers::panel::PanelState {
                    rect: egui::Rect::from_min_size(
                        egui::pos2(800.0, 44.0),
                        egui::vec2(480.0, 716.0),
                    ),
                },
            )
        });
        let output = frame(&mut workspace, vec![]);
        frame(&mut workspace, click(&output, "50 / 50"));
        frame(&mut workspace, vec![]);
        let sidebar =
            egui::containers::panel::PanelState::load(&ctx, egui::Id::new("document-collections"))
                .unwrap();
        let inspector =
            egui::containers::panel::PanelState::load(&ctx, egui::Id::new("document-inspector"))
                .unwrap();
        assert!((inspector.rect.width() - (1280.0 - sidebar.rect.width()) * 0.5).abs() <= 1.0);
        ctx.memory_mut(|memory| {
            if let Some(id) = memory.focused() {
                memory.surrender_focus(id);
            }
        });
        frame(&mut workspace, key(egui::Key::Home));
        assert_eq!(workspace.selected_document, Some(99));
    }
    #[test]
    fn compact_tree_layout_scrolls_to_paging_without_unbounded_table_rows() {
        for engine in [Engine::Elasticsearch, Engine::MongoDb] {
            let ctx = egui::Context::default();
            crate::fonts::install(&ctx);
            let mut app = crate::Rustable::specialized_preview(&ctx, "document-tree", engine);
            let mut render = |events| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(760.0, 640.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        app.begin_workspace_frame(ctx);
                        app.render_workspace_frame(ctx);
                    },
                )
            };
            for _ in 0..3 {
                render(vec![]);
            }
            render(vec![
                egui::Event::PointerMoved(egui::pos2(690.0, 65.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -2000.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            let output = render(vec![]);
            let mut visible = Vec::new();
            for shape in &output.shapes {
                let mut labels = Vec::new();
                texts(&shape.shape, &mut labels);
                for (label, rect) in labels {
                    if shape.clip_rect.contains_rect(rect) {
                        visible.push(label);
                    }
                }
            }
            assert!(
                visible.iter().any(|text| text == "Previous"),
                "Previous must be reachable after central scrolling: {visible:?}"
            );
            assert!(
                visible.iter().any(|text| text == "Next"),
                "Next must be reachable after central scrolling"
            );
            assert!(
                visible.iter().any(|text| text == "Copy JSON"),
                "Inspector remains available"
            );
            assert!(
                visible
                    .iter()
                    .filter(|text| text.starts_with("customer_"))
                    .count()
                    < 20,
                "table remains virtualized"
            );
        }
    }
    #[test]
    fn integrated_document_layout_preserves_inspector_height_and_footer_controls() {
        for engine in [Engine::Elasticsearch, Engine::MongoDb] {
            for (width, height, side_by_side) in [
                (1280.0, 760.0, true),
                (960.0, 640.0, true),
                (760.0, 640.0, false),
            ] {
                let ctx = egui::Context::default();
                crate::fonts::install(&ctx);
                let mut app = crate::Rustable::specialized_preview(&ctx, "document-deep", engine);
                for _ in 0..3 {
                    let output = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, height),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            app.begin_workspace_frame(ctx);
                            app.render_workspace_frame(ctx);
                        },
                    );
                    let mut labels = vec![];
                    for shape in &output.shapes {
                        let mut local = vec![];
                        texts(&shape.shape, &mut local);
                        for (text, rect) in &local {
                            if matches!(text.as_str(), "Previous" | "Next" | "Copy JSON") {
                                assert!(
                                    shape.clip_rect.contains_rect(rect.expand(2.0)),
                                    "{width}x{height} {text} clipped: {rect:?} outside {:?}",
                                    shape.clip_rect
                                );
                            }
                        }
                        labels.extend(local);
                    }
                    let document = labels
                        .iter()
                        .find(|(text, _)| text == "Document")
                        .unwrap()
                        .1;
                    let search = labels
                        .iter()
                        .find(|(text, _)| {
                            matches!(text.as_str(), "Search documents" | "Find documents")
                        })
                        .unwrap()
                        .1;
                    if side_by_side {
                        assert!(document.left() > search.right() + 100.0);
                        assert!((document.top() - search.top()).abs() < 12.0);
                    } else {
                        assert!(document.top() > search.bottom() + 100.0);
                    }
                }
            }
        }
    }
    #[test]
    fn document_workspace_preserves_drafts_and_has_bounded_empty_states() {
        for width in [500.0, 760.0, 1280.0] {
            for engine in [Engine::MongoDb, Engine::Elasticsearch] {
                for scene in ["", "empty", "error"] {
                    let ctx = egui::Context::default();
                    let mut workspace = fixture(engine, scene);
                    let query = workspace.query.clone();
                    for _ in 0..4 {
                        let output = ctx.run(
                            egui::RawInput {
                                screen_rect: Some(egui::Rect::from_min_size(
                                    egui::Pos2::ZERO,
                                    egui::vec2(width, 760.0),
                                )),
                                ..Default::default()
                            },
                            |ctx| {
                                assert!(!workspace.show(ctx, "Development", egui::Color32::GREEN));
                            },
                        );
                        let mut labels = vec![];
                        for shape in &output.shapes {
                            texts(&shape.shape, &mut labels);
                        }
                        assert!(labels.iter().any(|(text, _)| text == "Safe mode"));
                        assert!(labels.iter().any(|(text, _)| text.contains("Run query")));
                        for (text, rect) in labels.iter().filter(|(text, _)| {
                            matches!(text.as_str(), "Run query" | "Previous" | "Next")
                        }) {
                            assert!(
                                rect.left() >= 0.0
                                    && rect.right() <= width
                                    && rect.bottom() <= 760.0,
                                "{engine:?} {scene} {width}: {text} {rect:?}"
                            );
                        }
                    }
                    assert_eq!(workspace.query, query);
                    assert!(!workspace.busy());
                }
            }
        }
    }
    #[test]
    fn cancellation_wins_over_queued_success_and_worker_loss_settles() {
        let mut workspace = fixture(Engine::Elasticsearch, "");
        let rows = workspace.page.documents.len();
        let draft = workspace.query.clone();
        let (worker, replies) = Worker::test_replies();
        workspace.worker = Some(worker);
        workspace.pending = Some(Pending {
            id: 7,
            query: None,
            cancel: Arc::new(AtomicBool::new(true)),
            mutation: false,
        });
        replies
            .send(crate::document_backend::Reply {
                id: 7,
                result: Ok(Output::Page(Page::default())),
            })
            .ok()
            .unwrap();
        workspace.poll();
        assert_eq!(workspace.page.documents.len(), rows);
        assert_eq!(workspace.query, draft);
        assert!(workspace.notice.as_ref().unwrap().contains("cancelled"));
        assert!(!workspace.busy());
        drop(replies);
        workspace.poll();
        assert!(!workspace.connected && !workspace.busy());
        assert!(workspace.error.as_ref().unwrap().contains("Reconnect"));
        assert_eq!(workspace.page.documents.len(), rows);
    }
    #[test]
    #[ignore = "release-mode compact document scroll workload; run without competing builds"]
    fn document_compact_scroll_frame_benchmark() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx);
        let mut workspace = fixture(Engine::Elasticsearch, "document-deep-tree");
        let mut samples = Vec::with_capacity(200);
        for frame in 0..240 {
            let events = vec![
                egui::Event::PointerMoved(egui::pos2(730.0, 260.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, if (frame / 20) % 2 == 0 { -24.0 } else { 24.0 }),
                    modifiers: egui::Modifiers::NONE,
                },
            ];
            let start = std::time::Instant::now();
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(760.0, 640.0),
                    )),
                    time: Some(frame as f64 / 120.0 + if frame >= 140 { 30.0 } else { 0.0 }),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    workspace.show(ctx, "Development", egui::Color32::GREEN);
                },
            );
            if frame == 39 {
                let mut labels = Vec::new();
                for shape in &output.shapes {
                    texts(&shape.shape, &mut labels);
                }
                assert!(
                    labels.iter().any(|(text, _)| text == "Field"),
                    "Tree model must be ready before measured samples"
                );
            }
            let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            if frame == 0 || frame == 140 {
                eprintln!("Compact tree frame {frame}: {elapsed:.6}ms");
            }
            if frame >= 40 {
                samples.push(elapsed);
            }
            // Give the lazy model worker time to prepare outside measured work.
            if frame < 40 {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        samples.sort_by(f64::total_cmp);
        crate::ui_benchmark::report("documents/compact-tree-scroll/760x640", &samples);
    }
    #[test]
    #[ignore = "release-mode document management/index CPU workload; run serially"]
    fn document_management_frame_benchmark() {
        for width in [760.0, 1280.0] {
            for mode in [
                "create",
                "index-edit",
                "timeseries-edit",
                "index-review",
                "index-reconcile",
            ] {
                let ctx = egui::Context::default();
                crate::fonts::install(&ctx);
                let mut workspace = fixture(Engine::MongoDb, "");
                let mut view =
                    crate::document_resource_view::View::new("events".into(), mode == "create");
                if mode != "create" {
                    let mut request = if mode == "timeseries-edit" {
                        crate::document_index::Create::time_series("measurements".into(), None)
                    } else {
                        crate::document_index::Create::new(
                            "events".into(),
                            mongodb::bson::Binary {
                                subtype: mongodb::bson::spec::BinarySubtype::Uuid,
                                bytes: vec![5; 16],
                            },
                        )
                    };
                    request.name = "tenant_created".into();
                    request.keys[0].field = "tenant".into();
                    request.keys.push(crate::document_index::Key {
                        field: "created_at".into(),
                        kind: crate::document_index::KeyType::Descending,
                    });
                    let mut editor =
                        crate::document_index_view::Editor::from_request(request.clone());
                    if mode == "index-review" || mode == "index-reconcile" {
                        let json =
                            mongodb::bson::Bson::Document(request.command(request.spec().unwrap()))
                                .into_canonical_extjson()
                                .to_string();
                        editor.prepared(request, json.into());
                    }
                    if mode == "index-reconcile" {
                        editor.outcome(crate::document_resource::Created::unknown());
                        editor.loaded(
                            r#"[{"name":"tenant_created","key":{"tenant":1,"created_at":-1}}]"#
                                .into(),
                        );
                    }
                    view.index = Some(editor);
                }
                workspace.resource = Some(view);
                workspace.inspector = true;
                let mut samples = Vec::with_capacity(200);
                for frame in 0..240 {
                    let events = vec![
                        egui::Event::PointerMoved(egui::pos2(width - 30.0, 400.0)),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(
                                0.0,
                                if (frame / 20) % 2 == 0 { -12.0 } else { 12.0 },
                            ),
                            modifiers: egui::Modifiers::NONE,
                        },
                    ];
                    let start = std::time::Instant::now();
                    let output = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 760.0),
                            )),
                            time: Some(
                                frame as f64 / 120.0 + if frame >= 140 { 30.0 } else { 0.0 },
                            ),
                            events,
                            ..Default::default()
                        },
                        |ctx| {
                            workspace.show(ctx, "Development", egui::Color32::GREEN);
                        },
                    );
                    let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                    let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                    if frame == 0 || frame == 140 {
                        eprintln!(
                            "Document management {mode}/{width} frame {frame}: {elapsed:.6}ms"
                        );
                    }
                    if frame >= 40 {
                        samples.push(elapsed);
                    }
                }
                samples.sort_by(f64::total_cmp);
                crate::ui_benchmark::report(
                    &format!("documents/management/{mode}/{width}"),
                    &samples,
                );
            }
        }
    }
    #[test]
    #[ignore = "release-mode CPU layout/tessellation workload for document workspace"]
    fn document_workspace_frame_benchmark() {
        for width in [500.0, 760.0, 1280.0] {
            let ctx = egui::Context::default();
            let mut workspace = fixture(Engine::Elasticsearch, "");
            let mut samples = vec![];
            for frame in 0..180 {
                if frame % 30 == 0 || frame == 100 {
                    workspace.selected_document = Some((frame / 30) % 100);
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
                    eprintln!("Document {width}px frame {frame}: {elapsed:.6}ms");
                }
                if frame >= 20 {
                    samples.push(elapsed);
                }
            }
            samples.sort_by(f64::total_cmp);
            crate::ui_benchmark::report(&format!("documents/workspace/{width}"), &samples);
        }
    }
}
