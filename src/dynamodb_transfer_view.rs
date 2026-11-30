//! Reviewed file-transfer controls for DynamoDB's typed item format.
use crate::dynamodb_backend::{
    self as db,
    transfer::{ExportReport, Preview, Report},
};
use eframe::egui;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
};
pub enum Action {
    Close,
    Hide,
    Stage(PathBuf),
    Import(String),
    Export(db::Request, PathBuf),
    Reconcile,
    Cancel,
}
pub struct Editor {
    pub importing: bool,
    pub visible: bool,
    manual_ack: bool,
    pub timestamp_accepted: bool,
    pub table: db::Table,
    query: Option<db::Request>,
    full_table: bool,
    preview: Option<Preview>,
    destination: Option<PathBuf>,
    pub progress: Arc<AtomicU64>,
    pub report: Option<Report>,
    pub error: Option<String>,
    pub status: Option<String>,
    pub locked: bool,
    pub reconciled: bool,
    confirmed: bool,
    file_pending: bool,
    files_tx: mpsc::SyncSender<Option<PathBuf>>,
    files_rx: mpsc::Receiver<Option<PathBuf>>,
}
impl Editor {
    pub fn new(table: db::Table, query: Option<db::Request>, importing: bool) -> Self {
        let (tx, rx) = mpsc::sync_channel(1);
        let full_table = query.is_none();
        Self {
            importing,
            visible: true,
            manual_ack: false,
            timestamp_accepted: false,
            table,
            query,
            full_table,
            preview: None,
            destination: None,
            progress: Arc::new(AtomicU64::new(0)),
            report: None,
            error: None,
            status: None,
            locked: false,
            reconciled: false,
            confirmed: false,
            file_pending: false,
            files_tx: tx,
            files_rx: rx,
        }
    }
    pub fn staged(&self) -> bool {
        self.importing
            && (!self.locked
                || self
                    .report
                    .as_ref()
                    .is_some_and(|report| report.unknown || report.failed_range.is_some()))
    }
    pub fn can_close(&self) -> bool {
        !self
            .report
            .as_ref()
            .is_some_and(|report| report.unknown && !self.reconciled)
    }
    pub fn may_import(&self, id: &str) -> bool {
        self.importing
            && !self.locked
            && self.confirmed
            && self.preview.as_ref().is_some_and(|preview| {
                preview.id == id
                    && preview.table == self.table.name
                    && (!preview.weak_identity || self.timestamp_accepted)
            })
    }
    pub fn prepared(&mut self, preview: Preview) {
        self.preview = Some(preview);
        self.error = None;
        self.status = None;
        self.confirmed = false;
        self.progress.store(0, Ordering::Relaxed);
    }
    pub fn imported(&mut self, report: Report) {
        self.locked = true;
        self.error = None;
        self.report = Some(report);
    }
    pub fn exported(&mut self, report: ExportReport) {
        self.locked = true;
        self.status = Some(format!(
            "Exported {} items across {} pages ({} evaluated, {:.2} read units) to {}.",
            report.rows,
            report.pages,
            report.evaluated,
            report.capacity,
            report.path.display()
        ));
    }
    pub fn lost_worker(&mut self) {
        self.locked = true;
        self.report=Some(Report{acknowledged:self.progress.load(Ordering::Relaxed),batches:0,failed_range:None,unknown:true,message:"Import worker disconnected. The in-flight transaction may have committed. Reconnect and reconcile the imported keys; this operation cannot be replayed.".into()});
    }
    fn pick(&mut self, ctx: &egui::Context) {
        self.file_pending = true;
        let importing = self.importing;
        let tx = self.files_tx.clone();
        let ctx = ctx.clone();
        let name = format!("{}-items.jsonl", self.table.name);
        std::thread::spawn(move || {
            let dialog = rfd::FileDialog::new()
                .add_filter("DynamoDB typed JSON Lines", &["jsonl", "ndjson"]);
            let selected = if importing {
                dialog.set_title("Import DynamoDB items").pick_file()
            } else {
                dialog
                    .set_title("Export DynamoDB items")
                    .set_file_name(name)
                    .save_file()
            };
            let _ = tx.send(selected);
            ctx.request_repaint();
        });
    }
    pub fn show(&mut self, ctx: &egui::Context, busy: bool, safe: bool) -> Option<Action> {
        if !self.visible {
            return None;
        }
        let mut action = None;
        if let Ok(path) = self.files_rx.try_recv() {
            self.file_pending = false;
            if let Some(path) = path {
                if self.importing {
                    self.progress.store(0, Ordering::Relaxed);
                    self.preview = None;
                    self.confirmed = false;
                    self.report = None;
                    self.status = None;
                    self.error = None;
                    action = Some(Action::Stage(path));
                } else {
                    self.destination = Some(path);
                }
            }
        }
        let mut pick = false;
        let modal=egui::Modal::new(egui::Id::new("dynamo-transfer"))
            .frame(egui::Frame::popup(&ctx.style()).inner_margin(16))
            .show(ctx,|ui|{
            crate::controls::base_spacing(ui.spacing_mut());
            ui.set_width((ctx.content_rect().width()-68.0).clamp(220.0,720.0));
            ui.heading(if self.importing{"Import items"}else{"Export items"});
            ui.add(egui::Label::new(egui::RichText::new(format!("Table · {}", self.table.name)).monospace()).truncate()).on_hover_text(&self.table.name);
            ui.add_space(12.0);
            ui.spacing_mut().scroll = egui::style::ScrollStyle::thin();
            egui::ScrollArea::vertical().id_salt("dynamo-transfer-body").scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded).max_height((ctx.content_rect().height()-280.0).max(100.0)).show(ui,|ui|{
                if let Some(error)=&self.error{ui.colored_label(ui.visuals().error_fg_color,error);}
                if let Some(status)=&self.status{ui.label(status);}
                if self.importing {
                    ui.weak("Typed JSON Lines · exact numbers, binary and nested values preserved");
                    ui.add_space(12.0);
                    if !self.locked {
                    if let Some(preview)=&self.preview {
                        egui::Frame::new().fill(ui.visuals().extreme_bg_color)
                            .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                            .corner_radius(6.0).inner_margin(12).show(ui,|ui| {
                            ui.set_width(ui.available_width());
                            ui.strong("Reviewed source");
                            ui.add(egui::Label::new(egui::RichText::new(&preview.source).monospace()).truncate()).on_hover_text(&preview.source);
                            ui.add_space(8.0);
                            egui::Grid::new("dynamo-transfer-summary").num_columns(2).spacing([24.0,6.0]).show(ui,|ui|{
                                ui.weak("Items");ui.label(preview.rows.to_string());ui.end_row();
                                ui.weak("Transactions");ui.label(preview.batches.to_string());ui.end_row();
                                ui.weak("File size");ui.label(format!("{:.1} KiB",preview.bytes as f64/1024.0)).on_hover_text(format!("{} bytes",preview.bytes));ui.end_row();
                            });
                            ui.add_space(8.0);
                            ui.collapsing("Snapshot fingerprint",|ui|{ui.add(egui::Label::new(egui::RichText::new(&preview.digest).monospace()).wrap());ui.weak("SHA-256 · private immutable snapshot");});
                            ui.collapsing("First 20 primary keys",|ui|{for (index,key) in preview.keys.iter().enumerate(){ui.add(egui::Label::new(egui::RichText::new(format!("{}  {key}",index+1)).monospace()).truncate()).on_hover_text(key);}});
                        });
                        ui.add_space(12.0);
                    }
                    ui.strong("Write policy");
                    ui.label("Create new items only. Existing keys are never overwritten.");
                    ui.weak("Each transaction contains up to 100 items. Earlier batches stay committed if a later batch fails; the entire file is not atomic.");
                    ui.add_space(12.0);
                    ui.strong("Table identity");
                    if self.table.id.is_empty(){
                        if self.table.custom_identity_allowed {
                            ui.colored_label(ui.visuals().warn_fg_color,"This custom endpoint omits table UUIDs. Creation time plus key schema is lower-assurance identity checking; it cannot guarantee detection of table replacement, including replacement with the same timestamp.");
                            ui.add_enabled_ui(!busy&&!self.locked,|ui|{ui.checkbox(&mut self.timestamp_accepted,"Use creation-time/key-schema preflight for this custom endpoint");});
                        }else{ui.colored_label(ui.visuals().error_fg_color,"Table UUID unavailable. Import is blocked; refresh table metadata. AWS endpoints never fall back to timestamps.");}
                    }

                    ui.weak("Identity and key schema are checked before dispatch. This preflight cannot prevent replacement after the check.");
                    if self.preview.is_none(){ui.add_space(12.0);ui.weak("Choose a UTF-8 file up to 1 GiB and 100,000 items. Validation and snapshot staging happen before any write.");}
                    } else if let Some(preview)=&self.preview {
                        ui.add(egui::Label::new(egui::RichText::new(&preview.source).monospace()).truncate()).on_hover_text(&preview.source);
                        ui.weak(format!("{} reviewed items · {} transactions",preview.rows,preview.batches));
                    }
                    if let Some(report)=&self.report {
                        ui.add_space(12.0);ui.separator();ui.strong("Import outcome");ui.add_space(4.0);if report.unknown&&report.failed_range.is_none(){ui.strong(format!("{} items acknowledged; final transaction outcome unavailable",report.acknowledged));}else{ui.strong(format!("{} items acknowledged · {} {}",report.acknowledged,report.batches,if report.batches==1{"transaction"}else{"transactions"}));}
                        if let Some((first,last))=report.failed_range{ui.label(format!("Affected batch: records {first}–{last}"));}
                        ui.label(&report.message);
                        if report.unknown{
                            ui.colored_label(ui.visuals().warn_fg_color,"Unknown outcome: do not replay the batch. Refresh its current item state or return to the browser to reconcile.");
                            if !busy&&ui.checkbox(&mut self.manual_ack,"I inspected the affected items and recorded the outcome").changed(){self.reconciled=self.manual_ack;}
                        }
                        else if report.failed_range.is_some(){ui.weak("The rejected batch committed no items. Earlier acknowledged batches remain. Correct the source and review only the remaining records.");}
                    }
                }else{
                    ui.weak("Typed JSON Lines · exact numbers, binary and nested values preserved");
                    ui.add_space(12.0);ui.strong("Export scope");ui.add_space(4.0);
                    ui.add_enabled_ui(!busy&&!self.locked,|ui|{
                        ui.add_enabled_ui(self.query.is_some(),|ui|{if ui.radio_value(&mut self.full_table,false,"All pages of the current Query").changed(){self.confirmed=false;}});
                        if ui.radio_value(&mut self.full_table,true,"Full base table (explicit Scan)").changed(){self.confirmed=false;}
                    });
                    if self.full_table{ui.weak("Scans the base table without your current filter or index. This reads every item and can consume substantial read capacity.");}
                    else if let Some(query)=&self.query{
                        if let Some(index)=&query.index{ui.label(format!("Index: {index}. Export contains the query's projected attributes, which may not be complete base-table items."));}
                        else{ui.label("Uses the current key condition and expressions; any projection remains in effect.");}
                        ui.collapsing("Query parameters",|ui|{let mut parameters=query.parameters.as_str();ui.add(egui::TextEdit::multiline(&mut parameters).code_editor().desired_width(f32::INFINITY));});
                    }
                    ui.add_space(12.0);ui.strong("Consistency and publication");
                    ui.weak("Pages are not a point-in-time snapshot. Concurrent changes can affect the exported data. The destination is replaced only after all pages succeed; cancellation keeps the previous file.");
                    if let Some(path)=&self.destination{ui.add_space(12.0);ui.strong("Destination");ui.add(egui::Label::new(egui::RichText::new(path.display().to_string()).monospace()).wrap());}
                }
            });
            ui.add_space(12.0);ui.separator();ui.add_space(8.0);
            if busy{ui.horizontal(|ui|{ui.spinner();ui.label(format!("{} items {}",self.progress.load(Ordering::Relaxed),if self.importing&&self.preview.is_some(){"acknowledged"}else{"processed"}));});}
            if !self.locked&&!busy {ui.checkbox(&mut self.confirmed,if self.importing{"I reviewed the create-only batch scope"}else if self.full_table{"I understand this exports the full table with a Scan"}else{"I reviewed this Query's export scope"});}
            if safe&&self.importing{ui.weak("Safe mode blocks importing. Close this view and turn Safe mode off to apply writes.");}
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui|{
                ui.spacing_mut().interact_size.y = crate::controls::BUTTON_HEIGHT;
                if ui.add_enabled(!busy&&!self.file_pending&&self.can_close(),egui::Button::new(if self.locked{"Close outcome"}else if self.staged(){"Discard import"}else{"Close"})).clicked(){action=Some(Action::Close);}
                if busy{if ui.button("Cancel waiting").clicked(){action=Some(Action::Cancel);}}
                else if self.file_pending{ui.spinner();ui.label("File chooser open…");}
                else if self.locked{
                    if self.report.as_ref().is_some_and(|r|r.unknown)&&ui.button("Browse to reconcile").clicked(){action=Some(Action::Hide);}
                    if self.report.as_ref().is_some_and(|r|r.unknown&&r.failed_range.is_some())&&ui.button("Refresh affected items").clicked(){action=Some(Action::Reconcile);}
                }else{
                    if ui.button(if self.importing{"Choose file…"}else{"Choose destination…"}).clicked(){pick=true;}
                    if self.importing{
                        let enabled=!safe&&self.confirmed&&self.preview.as_ref().is_some_and(|preview|!preview.weak_identity||self.timestamp_accepted);
                        if ui.add_enabled(enabled,crate::controls::primary_button(ui,"Import new items")).clicked(){action=self.preview.as_ref().map(|p|Action::Import(p.id.clone()));}
                    }else if ui.add_enabled(self.confirmed&&self.destination.is_some(),crate::controls::primary_button(ui,"Export all pages")).clicked(){
                        let request=if self.full_table{db::Request{table:self.table.name.clone(),index:None,mode:db::Mode::Scan,parameters:"{}".into(),limit:500,cursor:None}}else{self.query.clone().unwrap()};
                        action=Some(Action::Export(request,self.destination.clone().unwrap()));
                    }
                }
            });
        });
        if pick {
            self.pick(ctx);
        }
        #[cfg(test)]
        ctx.data_mut(|d| {
            d.insert_temp(egui::Id::new("dynamo-transfer-bounds"), modal.response.rect)
        });
        #[cfg(not(test))]
        let _ = modal;
        action
    }
}

#[cfg(any(test, feature = "qa"))]
pub fn fixture(mut table: db::Table, scene: &str) -> Editor {
    let importing = !scene.contains("export");
    table.id = "native-fixture-table-id".into();
    if scene.contains("custom") {
        table.id.clear();
        table.creation_time = Some("1790000000e0".into());
        table.custom_identity_allowed = true;
    }
    let query=db::Request{table:table.name.clone(),index:Some("status-created_at".into()),mode:db::Mode::Query,parameters:serde_json::json!({"KeyConditionExpression":"#status = :value","ExpressionAttributeNames":{"#status":"status"},"ExpressionAttributeValues":{":value":{"S":"pending"}}}).to_string(),limit:500,cursor:None};
    let mut editor = Editor::new(table, Some(query), importing);
    if importing {
        let weak_identity = editor.table.id.is_empty();
        editor.prepared(Preview{id:"native-private-snapshot".into(),source:"orders-archive.jsonl".into(),table:editor.table.name.clone(),rows:1205,batches:13,bytes:248_904,digest:"8a1c0f37d1c2ae04b2606ef99bc531df10b43b6784029c2d9312e5c51ac774e0".into(),keys:(0..20).map(|n|serde_json::json!({"account_id":{"S":"account_001"},"order_id":{"S":format!("order_{n:06}")}}).to_string()).collect(),weak_identity});
        editor.timestamp_accepted = scene.contains("custom-review");
        if scene.contains("unknown") || scene.contains("partial") {
            editor.imported(Report{acknowledged:100,batches:1,failed_range:Some((101,200)),unknown:scene.contains("unknown"),message:if scene.contains("unknown"){"Connection closed before transaction acknowledgement. This batch may have committed.".into()}else{"Transaction rejected because a primary key already exists. No items in this batch were written.".into()}});
        }
    } else {
        editor.destination = Some(PathBuf::from("/Users/example/Exports/orders.jsonl"));
        editor.full_table = scene.contains("scan");
    }
    editor
}

#[cfg(test)]
#[path = "dynamodb_transfer_view_tests.rs"]
mod tests;
