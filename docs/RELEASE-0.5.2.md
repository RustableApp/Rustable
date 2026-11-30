# Rustable 0.5.2

Rustable 0.5.2 is a hotfix release for macOS.

- Fixes pasting into the SQL editor and other text fields on macOS. Since 0.5.0, ⌘V and Edit ▸ Paste went through the native Edit menu, and pasted text did not appear until the window received other input. Paste now inserts the clipboard text immediately.

Windows and Linux were not affected; this release rebuilds them unchanged apart from the version number. All 0.5.1 features and limitations otherwise apply: see the [0.5.1 release notes](https://github.com/RustableApp/Rustable/releases/tag/v0.5.1).
