# Rustable 0.5.5

Rustable 0.5.5 fixes Select All and Edit-menu undo/redo shortcuts when Vim key bindings are enabled in the SQL query editor.

- **Select All** (`⌘A` on macOS, `Ctrl+A` on Windows and Linux, and **Edit ▸ Select All**) now works in Normal, Visual, and Visual Line modes instead of only Insert mode, selecting the entire query (including trailing newlines) and immediately entering `VISUAL` mode so both clipboard shortcuts (`⌘C`, `⌘X`, `⌘V`) and Vim operators (`y`, `d`, `c`, `Esc`) act on the full buffer.
- **Undo** and **Redo** (`⌘Z` and `⇧⌘Z` / **Edit ▸ Undo** and **Redo**) now pass through in Normal and Visual modes too, sharing history with `u` and `Ctrl+R`.
- External selections and edits (`⌘V`, `⌘X`, `⌘Z`, and pointer selection) now reconcile the Vim mode badge and block cursor on the same frame.

## Scope and limitations

Vim key bindings apply only to the SQL query editor. All 0.5.4 connector capabilities and limitations otherwise apply: see the [0.5.4 release notes](https://github.com/RustableApp/Rustable/releases/tag/v0.5.4).
