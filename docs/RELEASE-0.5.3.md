# Rustable 0.5.3

Rustable 0.5.3 improves the SQL query editor.

- Optional Vim key bindings for the SQL query editor (Settings ▸ Editor ▸ Vim key bindings, off by default). Supports normal, insert, visual and visual-line modes, counts, common motions, operators, text objects, `.` repeat, and `/` with `n`/`N` for find. Undo and redo share history with ⌘Z. ⌘ and ⌥ shortcuts keep working in every mode, so ⌘↩ still runs a query. In normal mode the editor shows a block cursor, and the footer shows the current mode and any pending keys.
- Select Current Query (⇧⌘A, also in Edit ▸ Select Current Query) selects the statement that Run current would execute.
- Redesigned find and replace: a compact box floating in the editor's top-right corner, with an inline match count, previous/next buttons, match options and a replace toggle. The editor no longer shrinks while find is open, and line numbers no longer draw over the find bar.
- Dragging a text selection past the top or bottom of the visible editor now scrolls the editor to extend the selection.

## Scope and limitations

Vim key bindings apply only to the SQL query editor. There are no `:` commands, named registers, macros or marks. The find box can cover the end of the first lines of the editor; scroll or close find to see text under it.

All 0.5.1 connector capabilities and limitations otherwise apply: see the [0.5.1 release notes](https://github.com/RustableApp/Rustable/releases/tag/v0.5.1).
