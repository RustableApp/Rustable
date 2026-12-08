//! Native menu commands mirror existing workspace actions and shortcuts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Command {
    Connections,
    OpenScript,
    Save,
    SaveAs,
    Close,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Sidebar,
    QueryEditor,
    Navigator,
    NewQuery,
    RunCurrent,
    RunAll,
    Cancel,
    CreateTable,
    AddColumn,
    CreateIndex,
    RefreshView,
    RefreshCatalog,
    ReviewChanges,
    DiscardChanges,
    SelectStatement,
    CompareRows,
}
impl Command {
    pub fn bit(self) -> u64 {
        1 << self as u8
    }
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct State {
    pub enabled: u64,
    pub checked: u64,
}
impl State {
    pub fn allow(&mut self, command: Command, enabled: bool) {
        if enabled {
            self.enabled |= command.bit();
        }
    }
    pub fn permits(self, command: Command) -> bool {
        self.enabled & command.bit() != 0
    }
}
pub struct Item {
    pub command: Command,
    pub title: &'static str,
    pub key: &'static str,
    pub shift: bool,
}
const fn item(command: Command, title: &'static str, key: &'static str, shift: bool) -> Item {
    Item {
        command,
        title,
        key,
        shift,
    }
}
use Command::*;
pub static GROUPS: &[(&str, &[Item])] = &[
    (
        "File",
        &[
            item(Connections, "Connections…", "n", false),
            item(OpenScript, "Open SQL Script…", "o", true),
            item(Save, "Save", "s", false),
            item(SaveAs, "Save As…", "s", true),
            item(Close, "Close", "w", false),
        ],
    ),
    (
        "Edit",
        &[
            item(Undo, "Undo", "z", false),
            item(Redo, "Redo", "z", true),
            item(Cut, "Cut", "x", false),
            item(Copy, "Copy", "c", false),
            item(Paste, "Paste", "v", false),
            item(SelectAll, "Select All", "a", false),
            item(SelectStatement, "Select Current Query", "a", true),
        ],
    ),
    (
        "View",
        &[
            item(Sidebar, "Show Sidebar", "", false),
            item(QueryEditor, "Query Editor", "", false),
            item(Navigator, "Navigate to Table…", "p", false),
            item(CompareRows, "Compare Selected Rows", "", false),
        ],
    ),
    (
        "Query",
        &[
            item(NewQuery, "New Query Tab", "t", false),
            item(RunCurrent, "Run Current", "\r", false),
            item(RunAll, "Run All", "\r", true),
            item(Cancel, "Cancel Query", ".", false),
        ],
    ),
    (
        "Database",
        &[
            item(CreateTable, "Create Table…", "", false),
            item(AddColumn, "Add Column", "", false),
            item(CreateIndex, "Create Index…", "", false),
            item(RefreshView, "Refresh Current View", "r", false),
            item(RefreshCatalog, "Refresh Catalog", "r", true),
            item(ReviewChanges, "Review Changes…", "p", true),
            item(DiscardChanges, "Discard Staged Changes", "\u{8}", true),
        ],
    ),
];
pub fn command(tag: isize) -> Option<Command> {
    GROUPS
        .iter()
        .flat_map(|(_, items)| *items)
        .find(|item| tag == 0x52534000 + item.command as isize)
        .map(|item| item.command)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn command_ids_and_shortcuts_are_unambiguous() {
        let mut ids = std::collections::HashSet::new();
        let mut keys = std::collections::HashSet::new();
        for (_, items) in GROUPS {
            for item in *items {
                assert!(ids.insert(item.command as u8));
                assert_eq!(
                    command(0x52534000 + item.command as isize),
                    Some(item.command)
                );
                if !item.key.is_empty() {
                    assert!(keys.insert((item.key, item.shift)));
                }
            }
        }
        assert_eq!(command(0), None);
        assert!(!State::default().permits(Command::RunCurrent));
    }
}
