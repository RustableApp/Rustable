//! Focused-window native commands use the same guarded operations as the UI.
use super::*;
use crate::native_menu::commands::{Command, State};
impl Rustable {
    fn native_menu_state(&self, ctx: &egui::Context) -> State {
        use Command::*;
        let mut state = State::default();
        let specialized = self.redis_workspace.is_some()
            || self.document_workspace.is_some()
            || self.dynamodb_workspace.is_some()
            || self.influx_workspace.is_some()
            || self.cassandra_workspace.is_some();
        let modal = self.settings_open
            || self.protection.modal_open()
            || self.dialog_owns_workspace_shortcuts()
            || self.destructive_confirm.is_some()
            || self.review.is_some()
            || self.close_table_confirmation.is_some()
            || crate::session_windows::close_confirmation_open(ctx);
        let modal = modal || self.matrix_interaction_locked() || self.matrix_connector_open();
        let sql = !self.connections && !specialized && !modal;
        let idle = self.pending.is_none();
        let text = ctx.wants_keyboard_input();
        for command in [Cut, Copy, Paste, SelectAll] {
            state.allow(command, text);
        }
        // Text undo remains available inside dialogs; staged row undo is routed
        // through the existing shortcut handler only in the SQL workspace.
        state.allow(Undo, text || (sql && !self.changes.is_empty()));
        state.allow(Redo, text || sql);
        state.allow(Connections, !modal);
        state.allow(
            Close,
            !self.settings_open
                && !self.protection.modal_open()
                && !crate::session_windows::close_confirmation_open(ctx)
                && (!modal || self.connections),
        );
        state.allow(OpenScript, sql && idle);
        state.allow(Save, sql && idle);
        state.allow(SaveAs, sql && idle && self.view == View::Query);
        for command in [Sidebar, QueryEditor, Navigator, NewQuery] {
            state.allow(command, sql && idle);
        }
        let document_ready = !modal
            && self
                .document_workspace
                .as_ref()
                .is_some_and(|workspace| workspace.native_query_ready());
        state.allow(
            RunCurrent,
            (sql && idle && self.view == View::Query) || document_ready,
        );
        state.allow(RunAll, sql && idle && self.view == View::Query);
        state.allow(SelectStatement, sql && self.view == View::Query);
        state.allow(
            Cancel,
            (sql && self.pending.is_some())
                || (!modal
                    && self
                        .document_workspace
                        .as_ref()
                        .is_some_and(|workspace| workspace.busy())),
        );
        for command in [RefreshView, RefreshCatalog] {
            state.allow(command, (sql && idle) || document_ready);
        }
        state.allow(
            CreateTable,
            sql && self.can_create_table() && self.create_table.is_none(),
        );
        state.allow(
            AddColumn,
            sql && idle
                && !self.safe
                && self.supports_schema_changes()
                && self.add_column.is_none(),
        );
        state.allow(
            CreateIndex,
            sql && idle
                && !self.safe
                && self.supports_index_changes()
                && self.index_draft.is_none()
                && self
                    .columns
                    .iter()
                    .any(|column| self.engine != "DuckDB" || !column.generated),
        );
        state.allow(
            ReviewChanges,
            sql && idle
                && (!self.changes.is_empty() || self.edit.is_some() || self.add_column.is_some()),
        );
        state.allow(
            DiscardChanges,
            sql && idle
                && (!self.changes.is_empty() || self.edit.is_some() || self.add_column.is_some()),
        );
        state.allow(CompareRows, sql && self.can_compare_rows());
        if !self.prefs.sidebar_hidden {
            state.checked |= Sidebar.bit();
        }
        if self.transposed.is_some() {
            state.checked |= CompareRows.bit();
        }
        state
    }
    pub(super) fn native_menu_frame(&mut self, ctx: &egui::Context) {
        let state = self.native_menu_state(ctx);
        crate::native_menu::publish(ctx, state);
        // Bound work even if a user queues many menu selections before repaint.
        for _ in 0..8 {
            let Some(command) = crate::native_menu::take_command(ctx.viewport_id()) else {
                break;
            };
            // Focus, modal and busy state can change after AppKit validation.
            if !ctx.input(|input| input.focused) || !self.native_menu_state(ctx).permits(command) {
                continue;
            }
            self.run_native_command(ctx, command);
        }
        crate::native_menu::publish(ctx, self.native_menu_state(ctx));
    }
    fn run_native_command(&mut self, ctx: &egui::Context, command: Command) {
        use Command::*;
        {
            match command {
                Connections => {
                    if self.child_window {
                        self.manager_requested = true;
                    } else {
                        self.connections = true;
                    }
                }
                OpenScript => self.script_dialog(ctx, false),
                Save => {
                    if self.view == View::Query && self.changes.is_empty() && self.edit.is_none() {
                        self.save_query_file(ctx, false);
                    } else {
                        self.save_changes(false);
                    }
                }
                SaveAs => self.save_query_file(ctx, true),
                Close => {
                    if self.connections
                        || self.document_workspace.is_some()
                        || self.redis_workspace.is_some()
                        || self.dynamodb_workspace.is_some()
                        || self.influx_workspace.is_some()
                        || self.cassandra_workspace.is_some()
                    {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    } else {
                        self.close_active_tab_or_window(ctx);
                    }
                }
                Cut => ctx.input_mut(|input| input.events.push(egui::Event::Cut)),
                Copy => ctx.input_mut(|input| input.events.push(egui::Event::Copy)),
                // AppKit routes ⌘V to this menu item, so the keystroke never
                // reaches egui. Deliver the paste in this frame, before widgets
                // run, like Cut/Copy. ViewportCommand::RequestPaste is not used:
                // eframe reads the clipboard only after the following frame and
                // then waits for unrelated input before delivering the text.
                Paste => queue_paste(ctx, crate::native_menu::clipboard_text()),
                Undo | Redo | SelectAll => {
                    let key = if command == SelectAll {
                        egui::Key::A
                    } else {
                        egui::Key::Z
                    };
                    let modifiers = if command == Redo {
                        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT
                    } else {
                        egui::Modifiers::COMMAND
                    };
                    ctx.input_mut(|input| {
                        input.events.push(egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers,
                        })
                    });
                }
                Sidebar => self.prefs.sidebar_hidden = !self.prefs.sidebar_hidden,
                QueryEditor => self.show_query(),
                Navigator => self.open_navigator(false),
                NewQuery => self.new_tab(),
                RunCurrent => {
                    if let Some(workspace) = &mut self.document_workspace {
                        workspace.native_run();
                    } else {
                        self.run_query(false);
                    }
                }
                RunAll => self.run_query(true),
                SelectStatement => self.tabs[self.tab].select_statement = true,
                CompareRows => self.toggle_transpose(),
                Cancel => {
                    if let Some(workspace) = &mut self.document_workspace {
                        workspace.native_cancel();
                    } else {
                        self.request_query_cancel(ctx);
                    }
                }
                CreateTable => {
                    self.create_table = Some(sql_schema_editor::TableDraft::new(
                        self.schemas
                            .selected
                            .clone()
                            .unwrap_or_else(|| "main".into()),
                    ))
                }
                AddColumn => {
                    if self.finish_cell_edit()
                        && self.add_column.is_none()
                        && self.supports_schema_changes()
                    {
                        self.view = View::Structure;
                        self.add_column = Some(ColumnDraft {
                            table: self.browse.table.clone(),
                            name: String::new(),
                            data_type: "TEXT".into(),
                            not_null: false,
                            default_kind: 0,
                            default_text: String::new(),
                            error: None,
                        });
                        ctx.data_mut(|data| {
                            data.insert_temp(egui::Id::new("reveal-inline-column"), true);
                            data.insert_temp(egui::Id::new("focus-inline-column"), true);
                        });
                    }
                }
                CreateIndex => {
                    if self.finish_cell_edit()
                        && self.index_draft.is_none()
                        && self.supports_index_changes()
                    {
                        let available_columns: Vec<_> = self
                            .columns
                            .iter()
                            .filter(|column| self.engine != "DuckDB" || !column.generated)
                            .map(|column| column.name.clone())
                            .collect();
                        let first = available_columns.first().cloned().unwrap_or_default();
                        self.index_draft = Some(IndexDraft {
                            table: self.browse.table.clone(),
                            name: format!("{}_{}_idx", self.current_table_name(), first),
                            available_columns,
                            keys: vec![(first, false)],
                            unique: false,
                        });
                    }
                }
                RefreshView => {
                    if let Some(workspace) = &mut self.document_workspace {
                        workspace.native_refresh(false);
                    } else {
                        self.refresh_current_view();
                    }
                }
                RefreshCatalog => {
                    if let Some(workspace) = &mut self.document_workspace {
                        workspace.native_refresh(true);
                    } else {
                        self.refresh_schema();
                    }
                }
                ReviewChanges => self.preview_changes(),
                DiscardChanges => self.discard_changes(),
            }
        }
    }
}

/// Queue clipboard text for the focused widget in the current frame, using the
/// same normalization eframe applies to keyboard paste.
fn queue_paste(ctx: &egui::Context, text: Option<String>) {
    let Some(text) = text.map(|text| text.replace("\r\n", "\n")) else {
        return;
    };
    if !text.is_empty() {
        ctx.input_mut(|input| input.events.push(egui::Event::Paste(text)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn menus_follow_workspace_busy_and_modal_guards() {
        let ctx = egui::Context::default();
        let mut app = Rustable::with_launcher_preferences(&ctx, Preferences::default());
        assert!(!app.native_menu_state(&ctx).permits(Command::RunCurrent));
        app.connections = false;
        app.show_query();
        assert!(app.native_menu_state(&ctx).permits(Command::RunCurrent));
        app.pending = Some(Pending::Query(0));
        assert!(!app.native_menu_state(&ctx).permits(Command::RunCurrent));
        assert!(app.native_menu_state(&ctx).permits(Command::Cancel));
        app.pending = None;
        app.settings_open = true;
        assert!(!app.native_menu_state(&ctx).permits(Command::RunCurrent));
        assert!(!app.native_menu_state(&ctx).permits(Command::DiscardChanges));
        assert!(!app.native_menu_state(&ctx).permits(Command::Connections));
    }
    #[test]
    fn menu_paste_reaches_the_focused_editor_in_the_same_frame() {
        let ctx = egui::Context::default();
        let id = egui::Id::new("menu-paste-editor");
        let mut text = String::from("SELECT ");
        let frame = |paste: Option<String>, text: &mut String| {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                queue_paste(ctx, paste.clone());
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add(egui::TextEdit::multiline(text).id(id));
                });
            });
        };
        frame(None, &mut text);
        ctx.memory_mut(|memory| memory.request_focus(id));
        frame(None, &mut text);
        let mut state = egui::TextEdit::load_state(&ctx, id).expect("editor state");
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(
                egui::text::CCursor::new(7),
            )));
        state.store(&ctx, id);
        frame(Some("1\r\nFROM t".into()), &mut text);
        assert_eq!(
            text, "SELECT 1\nFROM t",
            "pasted text lands without further input"
        );
        frame(Some(String::new()), &mut text);
        frame(None, &mut text);
        assert_eq!(text, "SELECT 1\nFROM t", "empty clipboard is a no-op");
    }
}
