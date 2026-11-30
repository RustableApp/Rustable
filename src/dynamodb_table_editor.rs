//! Purpose-built table metadata and reviewed control-plane forms.
use crate::dynamodb_backend::{
    Key, Table,
    management::{Capacity, Change, IndexDefinition, Plan, Projection},
};
use eframe::egui;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Overview,
    Create,
    Settings,
    Ttl,
    AddIndex,
    DeleteIndex(String),
    DeleteTable,
}
pub enum Action {
    Close,
    Refresh,
    OpenTtl,
    Review(Change),
    Submit,
    Cancel,
    Resume,
}
#[derive(Clone)]
struct KeyInput {
    name: String,
    kind: usize,
}
impl KeyInput {
    fn key(&self, partition: bool) -> Key {
        Key {
            name: self.name.clone(),
            data_type: ["S", "N", "B"][self.kind].into(),
            partition,
        }
    }
}
struct LocalIndexInput {
    name: String,
    sort: KeyInput,
    projection: usize,
    included: String,
}
pub struct Editor {
    pub snapshot: Option<Table>,
    pub mode: Mode,
    pub plan: Option<Plan>,
    pub request_json: String,
    pub error: Option<String>,
    pub status: Option<String>,
    pub locked: bool,
    pub unknown: bool,
    pub reconciled: bool,
    pub table: String,
    confirmation: String,
    confirmed: bool,
    partition: KeyInput,
    sort: KeyInput,
    use_sort: bool,
    on_demand: bool,
    read: u64,
    write: u64,
    protection: bool,
    index_name: String,
    projection: usize,
    included: String,
    index_capacity: Vec<(String, u64, u64)>,
    local_indexes: Vec<LocalIndexInput>,
    ttl: Option<crate::dynamodb_backend::management::Ttl>,
    ttl_enabled: bool,
    ttl_attribute: String,
    key_rows: Vec<[String; 3]>,
    index_rows: Vec<[String; 3]>,
}
impl Editor {
    pub fn new(snapshot: Option<Table>, create: bool) -> Self {
        let table = snapshot
            .as_ref()
            .map(|table| table.name.clone())
            .unwrap_or_default();
        let mut editor = Self {
            snapshot: None,
            mode: if create { Mode::Create } else { Mode::Overview },
            plan: None,
            request_json: String::new(),
            error: None,
            status: None,
            locked: false,
            unknown: false,
            reconciled: false,
            table,
            confirmation: String::new(),
            confirmed: false,
            partition: KeyInput {
                name: String::new(),
                kind: 0,
            },
            sort: KeyInput {
                name: String::new(),
                kind: 0,
            },
            use_sort: false,
            on_demand: true,
            read: 0,
            write: 0,
            protection: true,
            index_name: String::new(),
            projection: 0,
            included: String::new(),
            index_capacity: vec![],
            local_indexes: vec![],
            ttl: None,
            ttl_enabled: false,
            ttl_attribute: String::new(),
            key_rows: vec![],
            index_rows: vec![],
        };
        editor.set_snapshot(snapshot);
        editor
    }
    pub fn open_ttl(&mut self) {
        self.choose(Mode::Ttl);
        self.ttl = None;
    }
    pub fn set_ttl(&mut self, ttl: crate::dynamodb_backend::management::Ttl) {
        if !self.locked {
            self.ttl_enabled = matches!(ttl.status.as_str(), "ENABLED" | "ENABLING");
            self.ttl_attribute = ttl.attribute.clone().unwrap_or_default();
        }
        self.ttl = Some(ttl);
    }
    pub fn set_snapshot(&mut self, snapshot: Option<Table>) {
        self.key_rows = snapshot
            .as_ref()
            .map(|table| {
                table
                    .keys
                    .iter()
                    .map(|key| {
                        [
                            key.name.clone(),
                            if key.partition { "Partition" } else { "Sort" }.into(),
                            key.data_type.clone(),
                        ]
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.index_rows = snapshot
            .as_ref()
            .map(|table| {
                table
                    .indexes
                    .iter()
                    .map(|index| {
                        [
                            index.name.clone(),
                            format!(
                                "{} · {}",
                                if index.global { "Global" } else { "Local" },
                                index.projection
                            ),
                            index.status.clone(),
                        ]
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.snapshot = snapshot;
    }
    pub fn staged(&self) -> bool {
        self.mode != Mode::Overview && (!self.locked || self.unknown || self.error.is_some())
    }
    pub fn can_close(&self) -> bool {
        !self.unknown || self.reconciled
    }
    fn choose(&mut self, mode: Mode) {
        self.mode = mode;
        self.plan = None;
        self.confirmation.clear();
        self.confirmed = false;
        self.error = None;
        self.status = None;
        if self.mode == Mode::Settings
            && let Some(table) = &self.snapshot
        {
            self.on_demand = table.billing_mode == "PAY_PER_REQUEST";
            self.read = table.read_capacity.unwrap_or(0);
            self.write = table.write_capacity.unwrap_or(0);
            self.protection = table.deletion_protection;
            self.index_capacity = table
                .indexes
                .iter()
                .filter(|index| index.global)
                .map(|index| {
                    (
                        index.name.clone(),
                        index.read_capacity.unwrap_or(0),
                        index.write_capacity.unwrap_or(0),
                    )
                })
                .collect();
        }
        if self.mode == Mode::AddIndex {
            self.partition.name.clear();
            self.sort.name.clear();
            self.use_sort = false;
            self.index_name.clear();
            self.read = 0;
            self.write = 0;
            self.projection = 0;
            self.included.clear();
        }
    }
    fn capacity(&self) -> Capacity {
        if self.on_demand {
            Capacity::OnDemand
        } else {
            Capacity::Provisioned {
                read: self.read,
                write: self.write,
            }
        }
    }
    fn keys(&self) -> Vec<Key> {
        let mut keys = vec![self.partition.key(true)];
        if self.use_sort {
            keys.push(self.sort.key(false));
        }
        keys
    }
    fn change(&self) -> Option<Change> {
        Some(match &self.mode {
            Mode::Overview => return None,
            Mode::Ttl => Change::Ttl {
                table: self.table.clone(),
                original: self.ttl.clone()?,
                enabled: self.ttl_enabled,
                attribute: self.ttl_attribute.clone(),
            },
            Mode::Create => Change::Create {
                table: self.table.clone(),
                keys: self.keys(),
                capacity: self.capacity(),
                protection: self.protection,
                local_indexes: self
                    .local_indexes
                    .iter()
                    .map(|index| IndexDefinition {
                        name: index.name.clone(),
                        keys: vec![self.partition.key(true), index.sort.key(false)],
                        projection: match index.projection {
                            1 => Projection::KeysOnly,
                            2 => Projection::Include(
                                index
                                    .included
                                    .lines()
                                    .map(str::trim)
                                    .filter(|name| !name.is_empty())
                                    .map(str::to_owned)
                                    .collect(),
                            ),
                            _ => Projection::All,
                        },
                        capacity: None,
                    })
                    .collect(),
            },
            Mode::Settings => Change::Settings {
                table: self.table.clone(),
                capacity: self.capacity(),
                protection: self.protection,
                index_capacity: self.index_capacity.clone(),
            },
            Mode::AddIndex => Change::AddIndex {
                table: self.table.clone(),
                index: IndexDefinition {
                    name: self.index_name.clone(),
                    keys: self.keys(),
                    projection: match self.projection {
                        1 => Projection::KeysOnly,
                        2 => Projection::Include(
                            self.included
                                .lines()
                                .map(str::trim)
                                .filter(|name| !name.is_empty())
                                .map(str::to_owned)
                                .collect(),
                        ),
                        _ => Projection::All,
                    },
                    capacity: Some(Capacity::Provisioned {
                        read: self.read,
                        write: self.write,
                    }),
                },
            },
            Mode::DeleteIndex(index) => Change::DeleteIndex {
                table: self.table.clone(),
                index: index.clone(),
            },
            Mode::DeleteTable => Change::DeleteTable {
                table: self.table.clone(),
            },
        })
    }
    pub fn may_submit(&self) -> bool {
        !self.locked
            && self.plan.as_ref().is_some_and(|plan| {
                if plan.destructive {
                    self.confirmation == plan.confirmation
                } else {
                    self.confirmed
                }
            })
    }
    pub fn reviewed(&mut self, plan: Plan, json: String) {
        self.plan = Some(plan);
        self.request_json = json;
        self.confirmed = false;
        self.confirmation.clear();
    }
    pub fn resume(&mut self) {
        self.locked = false;
        self.unknown = false;
        self.reconciled = false;
        self.plan = None;
        self.confirmed = false;
        self.confirmation.clear();
        self.status = None;
        self.error = None;
    }
    pub fn show(&mut self, ctx: &egui::Context, busy: bool, safe: bool) -> Option<Action> {
        let mut action = None;
        let mut choose = None;
        let mut input_rejected = false;
        let modal=egui::Modal::new(egui::Id::new("dynamo-table-manager")).show(ctx,|ui|{
            crate::controls::base_spacing(ui.spacing_mut());
            ui.set_width((ctx.content_rect().width()-48.0).clamp(240.0,760.0));
            ui.heading(match &self.mode{Mode::Overview=>"Table details",Mode::Create=>"Create table",Mode::Settings=>"Table settings",Mode::Ttl=>"Time to live",Mode::AddIndex=>"Add global index",Mode::DeleteIndex(_)=>"Delete global index",Mode::DeleteTable=>"Delete table"});
            if self.mode!=Mode::Create{ui.add(egui::Label::new(egui::RichText::new(&self.table).monospace()).truncate()).on_hover_text(&self.table);}
            if let Some(status)=&self.status{ui.label(status);}
            if let Some(error)=&self.error{ui.colored_label(ui.visuals().error_fg_color,error);}
            if self.unknown{ui.colored_label(ui.visuals().warn_fg_color,"Outcome unknown. Refresh this table's state and reconcile; the operation will never be replayed automatically.");}
            egui::ScrollArea::vertical().id_salt("dynamo-management-content").max_height((ctx.content_rect().height()-270.0).max(100.0)).show(ui,|ui|{
                if self.mode==Mode::Overview {
                    if let Some(table)=&self.snapshot {
                        ui.horizontal_wrapped(|ui|{ui.strong(&table.status);ui.weak(&table.billing_mode);if let Some(count)=table.approximate_items{ui.weak(format!("~{count} items"));}});
                        ui.label(if table.deletion_protection{"Deletion protection enabled"}else{"Deletion protection disabled"});
                        if table.billing_mode=="PROVISIONED" {ui.label(format!("Capacity: {} read / {} write units",table.read_capacity.unwrap_or(0),table.write_capacity.unwrap_or(0)));}
                        crate::controls::report_table(ui,"dynamo-primary-keys","Primary key",["Attribute","Role","Type"],&self.key_rows,[false;3],110.0);
                        ui.add_space(8.0);
                        crate::controls::report_table(ui,"dynamo-indexes","Secondary indexes",["Index","Projection","Status"],&self.index_rows,[false;3],180.0);
                        ui.weak("Primary keys and local indexes cannot be changed in place. Metadata is the loaded snapshot; refresh to check current state.");
                        if ui.add_enabled(!busy,egui::Button::new("Time to live…")).clicked(){action=Some(Action::OpenTtl);}
                        ui.add_enabled_ui(!busy&&!safe&&table.status=="ACTIVE",|ui|{
                            ui.horizontal_wrapped(|ui| {
                                if ui.button("Settings").clicked() { choose = Some(Mode::Settings); }
                                if ui.button("Add global index").clicked() { choose = Some(Mode::AddIndex); }
                                if ui.button("Delete table…").clicked() { choose = Some(Mode::DeleteTable); }
                            });
                            if table.indexes.iter().any(|index|index.global) {
                                ui.horizontal_wrapped(|ui| {
                                    egui::ComboBox::from_id_salt("dynamo-delete-index-choice").selected_text(if self.index_name.is_empty(){"Choose global index"}else{&self.index_name}).show_ui(ui,|ui|{for index in table.indexes.iter().filter(|index|index.global){ui.add_enabled_ui(index.status=="ACTIVE",|ui|{ui.selectable_value(&mut self.index_name,index.name.clone(),&index.name);});}});
                                    if ui.add_enabled(!self.index_name.is_empty(),egui::Button::new("Delete index…")).clicked(){choose=Some(Mode::DeleteIndex(self.index_name.clone()));}
                                });
                            }
                        });
                    }else{ui.label("This table is not present in the last refreshed state.");}
                } else if let Some(plan)=&self.plan {
                    for summary in &plan.summary{ui.label(summary);}
                    ui.weak("AWS table operations are asynchronous. Acceptance is not completion; refresh status explicitly. DynamoDB does not provide an optimistic revision condition for these changes.");
                    let mut request=self.request_json.as_str();ui.add(egui::TextEdit::multiline(&mut request).code_editor().desired_width(f32::INFINITY));
                    if self.reconciled{ui.separator();ui.strong("Refreshed state");if self.mode==Mode::Ttl {if let Some(ttl)=&self.ttl {ui.label(format!("{} · {}",ttl.status,ttl.attribute.as_deref().unwrap_or("No attribute")));}}else{ui.label(self.snapshot.as_ref().map(|table|format!("{} · {} · {} indexes",table.status,table.billing_mode,table.indexes.len())).unwrap_or_else(||"Table does not exist".into()));}}
                } else if !self.locked {
                    ui.add_enabled_ui(!busy,|ui|{
                        if self.mode==Mode::Ttl {
                            if let Some(ttl)=&self.ttl {
                                ui.label(format!("Current status: {}",ttl.status));
                                if let Some(attribute)=&ttl.attribute {ui.add(egui::Label::new(format!("Current attribute: {attribute}")).wrap());}
                                let stable=matches!(ttl.status.as_str(),"ENABLED"|"DISABLED");
                                ui.add_enabled_ui(stable,|ui| {
                                    ui.checkbox(&mut self.ttl_enabled,"Automatically delete expired items");
                                    ui.label("TTL Number attribute (Unix epoch seconds)");
                                    ui.add_enabled_ui(ttl.status=="DISABLED",|ui|{input_rejected|=super::item_editor::bounded_field(ui,&mut self.ttl_attribute,"ttl-attribute",255,false).is_err();});
                                });
                                if !stable {ui.weak("TTL is transitioning. Refresh explicitly later; a transition can take up to one hour.");}
                            } else {ui.label("Load TTL status before reviewing a change.");}
                            ui.weak("Expiration uses a top-level Number attribute containing Unix epoch seconds. Expired items are deleted asynchronously and can remain in query results until removed. Enabling TTL can delete existing expired items.");
                        }
                        if self.mode==Mode::Create {ui.label("Table name");input_rejected|=super::item_editor::bounded_field(ui,&mut self.table,"table-name",255,false).is_err();}
                        if matches!(self.mode,Mode::Create|Mode::AddIndex){
                            if self.mode==Mode::AddIndex{ui.label("Index name");input_rejected|=super::item_editor::bounded_field(ui,&mut self.index_name,"index-name",255,false).is_err();}
                            input_rejected|=key_input(ui,"Partition key",&mut self.partition);
                            ui.checkbox(&mut self.use_sort,"Add a sort key");if self.use_sort{input_rejected|=key_input(ui,"Sort key",&mut self.sort);}
                        }
                        if self.mode==Mode::Create {
                            egui::CollapsingHeader::new(format!("Local secondary indexes ({}/5)",self.local_indexes.len())).default_open(!self.local_indexes.is_empty()).show(ui,|ui| {
                                ui.weak("Created with the table only. All local indexes share its partition key and capacity; table plus index data is limited to 10 GB per partition key value.");
                                let mut remove=None;
                                for (position,index) in self.local_indexes.iter_mut().enumerate() {
                                    ui.push_id(position,|ui| {
                                        ui.separator();
                                        ui.horizontal(|ui| {ui.strong(format!("Local index {}",position+1));if ui.button("Remove").clicked(){remove=Some(position);}});
                                        ui.label("Index name");
                                        input_rejected|=super::item_editor::bounded_field(ui,&mut index.name,&format!("local-index-name-{position}"),255,false).is_err();
                                        input_rejected|=key_input(ui,&format!("Local index {} sort key",position+1),&mut index.sort);
                                        egui::ComboBox::from_id_salt("projection").selected_text(["All attributes","Keys only","Include attributes"][index.projection]).show_ui(ui,|ui| {for (choice,label) in ["All attributes","Keys only","Include attributes"].into_iter().enumerate(){ui.selectable_value(&mut index.projection,choice,label);}});
                                        if index.projection==2 {ui.label("Non-key attributes, one per line");input_rejected|=super::item_editor::bounded_field(ui,&mut index.included,&format!("local-index-include-{position}"),32*1024,true).is_err();}
                                    });
                                }
                                if let Some(position)=remove {self.local_indexes.remove(position);}
                                if ui.add_enabled(self.local_indexes.len()<5 && self.use_sort,egui::Button::new("Add local index")).on_disabled_hover_text("A table sort key is required; at most five local indexes.").clicked() {
                                    self.local_indexes.push(LocalIndexInput{name:String::new(),sort:KeyInput{name:String::new(),kind:0},projection:0,included:String::new()});
                                }
                            });
                        }
                        if matches!(self.mode,Mode::Create|Mode::Settings){
                            ui.separator();ui.checkbox(&mut self.on_demand,"On-demand capacity (pay per request)");if !self.on_demand{capacity_inputs(ui,&mut self.read,&mut self.write);}
                            if self.mode==Mode::Settings&&!self.on_demand {for (name,read,write) in &mut self.index_capacity{ui.add(egui::Label::new(egui::RichText::new(name.as_str()).strong()).truncate());capacity_inputs(ui,read,write);}}
                            ui.checkbox(&mut self.protection,"Deletion protection");ui.weak("Capacity changes can affect AWS charges. Review exact values before applying.");
                        }
                        if self.mode==Mode::AddIndex{
                            egui::ComboBox::from_id_salt("dynamo-index-projection").selected_text(["All attributes","Keys only","Include attributes"][self.projection]).show_ui(ui,|ui|{for(i,label)in["All attributes","Keys only","Include attributes"].into_iter().enumerate(){ui.selectable_value(&mut self.projection,i,label);}});
                            if self.projection==2{ui.label("Non-key attributes, one per line");input_rejected|=super::item_editor::bounded_field(ui,&mut self.included,"included-attributes",32*1024,true).is_err();}
                            if self.snapshot.as_ref().is_some_and(|table|table.billing_mode=="PROVISIONED"){capacity_inputs(ui,&mut self.read,&mut self.write);}
                            ui.weak("A global index is built asynchronously and adds storage/read/write costs. Base-table items remain available during backfill.");
                        }
                        if let Mode::DeleteIndex(index)=&self.mode{ui.label(format!("Delete index {index}? Base-table items remain intact."));}
                        if self.mode==Mode::DeleteTable{ui.colored_label(ui.visuals().warn_fg_color,"Deleting a table permanently removes every item and index. Rustable cannot undo this operation.");}
                    });
                }
            });
            if safe{ui.weak("Safe mode blocks changes. Close this view and turn it off in the toolbar to manage resources.");}
            ui.separator();
            if let Some(plan)=&self.plan && !self.locked{
                if plan.destructive{ui.label(format!("Type {} to confirm",plan.confirmation));input_rejected|=super::item_editor::bounded_field(ui,&mut self.confirmation,"confirmation",255,false).is_err();}
                else{ui.checkbox(&mut self.confirmed,"Apply this reviewed table operation");}
            }
            ui.horizontal_wrapped(|ui|{
                if ui.add_enabled(!busy&&self.can_close(),egui::Button::new(if self.staged(){"Discard draft"}else{"Close"})).clicked(){action=Some(Action::Close);}
                if busy{ui.spinner();if ui.button("Cancel waiting").clicked(){action=Some(Action::Cancel);}}
                else if self.locked{
                    if ui.button("Refresh table state").clicked(){action=Some(Action::Refresh);}
                    if self.reconciled&&ui.button("New review").clicked(){action=Some(Action::Resume);}
                }else if self.mode==Mode::Overview{if ui.button("Refresh metadata").clicked(){action=Some(Action::Refresh);}}
                else if self.mode==Mode::Ttl && self.plan.is_none(){
                    if ui.button("Refresh TTL status").clicked(){action=Some(Action::Refresh);}
                    if ui.add_enabled(!safe&&self.ttl.as_ref().is_some_and(|ttl|matches!(ttl.status.as_str(),"ENABLED"|"DISABLED")),egui::Button::new("Review operation")).clicked(){action=self.change().map(Action::Review);}
                }
                else if let Some(plan)=&self.plan{
                    if ui.button("Back to form").clicked(){self.plan=None;self.confirmed=false;}
                    else if ui.add_enabled(!safe&&(if plan.destructive{self.confirmation==plan.confirmation}else{self.confirmed}),egui::Button::new("Apply operation")).clicked(){action=Some(Action::Submit);}
                }else if ui.add_enabled(!safe,egui::Button::new("Review operation")).clicked(){action=self.change().map(Action::Review);}
            });
        });
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("dynamo-table-modal-bounds"),
                modal.response.rect,
            )
        });
        #[cfg(not(test))]
        let _ = modal;
        if let Some(mode) = choose {
            self.choose(mode);
        }
        if input_rejected {
            self.error=Some("Input exceeds its byte limit; the entire insertion was rejected and your previous value preserved.".into());
        }
        action
    }
}
fn key_input(ui: &mut egui::Ui, label: &str, input: &mut KeyInput) -> bool {
    ui.label(label);
    let rejected =
        super::item_editor::bounded_field(ui, &mut input.name, label, 255, false).is_err();
    egui::ComboBox::from_id_salt(label)
        .selected_text(["String", "Number", "Binary"][input.kind])
        .show_ui(ui, |ui| {
            for (i, label) in ["String", "Number", "Binary"].into_iter().enumerate() {
                ui.selectable_value(&mut input.kind, i, label);
            }
        });
    rejected
}
fn capacity_inputs(ui: &mut egui::Ui, read: &mut u64, write: &mut u64) {
    ui.horizontal_wrapped(|ui| {
        ui.label("Read units");
        ui.add(egui::DragValue::new(read).range(0..=i64::MAX as u64));
        ui.label("Write units");
        ui.add(egui::DragValue::new(write).range(0..=i64::MAX as u64));
    });
}

#[cfg(any(test, feature = "qa"))]
pub fn fixture(snapshot: Table, scene: &str) -> Editor {
    let mut editor = Editor::new(Some(snapshot), scene.starts_with("table-create"));
    if scene.starts_with("table-create") {
        editor.table = "audit_events".into();
        editor.partition = KeyInput {
            name: "tenant_id".into(),
            kind: 0,
        };
        editor.use_sort = true;
        editor.sort = KeyInput {
            name: "created_at".into(),
            kind: 1,
        };
        editor.protection = true;
        if scene.contains("local") {
            editor.local_indexes.push(LocalIndexInput {
                name: "updated-local".into(),
                sort: KeyInput {
                    name: "updated_at".into(),
                    kind: 1,
                },
                projection: 1,
                included: String::new(),
            });
        }
    } else if scene.starts_with("table-ttl") {
        editor.open_ttl();
        editor.set_ttl(crate::dynamodb_backend::management::Ttl {
            status: "DISABLED".into(),
            attribute: None,
        });
        editor.ttl_enabled = true;
        editor.ttl_attribute = "expires_at".into();
    } else if scene.starts_with("table-index") {
        editor.choose(Mode::AddIndex);
        editor.index_name = "customer-created_at".into();
        editor.partition = KeyInput {
            name: "customer_id".into(),
            kind: 0,
        };
        editor.use_sort = true;
        editor.sort = KeyInput {
            name: "created_at".into(),
            kind: 0,
        };
        editor.projection = 1;
    } else if scene.starts_with("table-delete") {
        editor.choose(Mode::DeleteTable);
    } else if scene == "table-unknown" {
        editor.choose(Mode::Settings);
        editor.protection = true;
    }
    if scene.ends_with("review") || scene == "table-unknown" {
        let plan = crate::dynamodb_backend::management::prepare(
            &editor.change().unwrap(),
            editor.snapshot.as_ref(),
        )
        .unwrap();
        let json = serde_json::to_string_pretty(&plan.body).unwrap();
        editor.reviewed(plan, json);
    }
    if scene == "table-unknown" {
        editor.locked = true;
        editor.unknown = true;
        editor.error = Some("Connection closed before the table operation acknowledgement.".into());
    }
    editor
}
