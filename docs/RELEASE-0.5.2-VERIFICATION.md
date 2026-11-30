# v0.5.2 release verification

Published as GitHub release `463638800`
([v0.5.2](https://github.com/RustableApp/Rustable/releases/tag/v0.5.2)) and
marked latest. GitHub reports `published_at` as `2026-11-30T16:31:16Z`. The
release body is [RELEASE-0.5.2.md](RELEASE-0.5.2.md). The immutable annotated tag
points to `74b858f79cec252d4f3462f24912847526d90fac`, with matching Cargo
version and root/browser lockfiles.

v0.5.2 is a hotfix for a macOS regression introduced in 0.5.0. The native Edit
menu's ⌘V key equivalent requested the paste through eframe. eframe read the
clipboard only after the following frame and then waited for unrelated input
before delivering it, so pasting into the SQL editor appeared to do nothing.
The menu now reads the general pasteboard and delivers the paste in the same
frame. Windows and Linux are unchanged.

Signed-release run `46439943134` passed on every job: browser, macOS,
Ubuntu, Windows and draft. Main CI run `46439940024` for the same commit passed
on every platform. All packages came from that release run and tag.

## Package checks

- All six payload checksums in `SHA256SUMS` matched.
- All seven local SHA-256 hashes matched GitHub's uploaded asset digests.
- macOS app (DMG and ZIP):
  - Passed deep strict code signing and stapled-ticket validation.
  - Gatekeeper accepted the app as "Notarized Developer ID".
  - `CFBundleShortVersionString` is `0.5.2`.
  - The executable imports `NSPasteboardTypeString`, confirming the fix shipped.
- macOS DMG: passed `hdiutil verify` and stapled-ticket validation.
- Updater feed:
  - Advertises version 0.5.2 and carries a Sparkle Ed25519 signature.
  - Its enclosure URL is the versioned v0.5.2 ZIP and its length matches it (91,130,443 bytes).
  - The Sparkle signature was not independently re-verified locally.
- The Linux x64 and Windows x64 app executables embed `Rustable 0.5.2` and no `Rustable 0.5.1`.
- The versioned DMG URL returned HTTP 200.
- `latest/download` redirects to v0.5.2. The latest updater feed and `SHA256SUMS` are byte-identical to the verified files.

## Local checks before tagging

- Passed: `cargo fmt --check`, strict Clippy, and 1,216 tests (0 failed, 349 ignored).
- New unit test `menu_paste_reaches_the_focused_editor_in_the_same_frame` covers same-frame delivery, CRLF normalization and the empty-clipboard no-op.
- Packaging: 8 helper tests and 5 `test-package-release.py` tests passed.
- Native acceptance: in a local macOS build with the fix, ⌘V pasted into the SQL editor immediately (confirmed by the user).
- No database execution or protocol paths changed, so the PostgreSQL latency benchmarks were not rerun. The change runs once per paste command and adds no per-frame work.

## Website and demo

Website content commit `b9c155b` changes the download line to v0.5.2. The connector copy saying these connectors are new in 0.5.1 stays, because it is still accurate.

The browser demo was extracted unchanged from this release's `Rustable-wasm-demo.tar.gz`. Its `BUILD.txt` shows version 0.5.2, commit `74b858f`, and no modified tracked files.

- Deployment: Cloudflare version `379b8a77-e919-461f-a308-60e8f27ee62b` serves it.
- Site tests: all 18 passed.
- Live checks:
  - The landing page and connector pages show v0.5.2.
  - Live `BUILD.txt` matches the release.
  - Public WASM SHA-256 is `250e8c7cc57d94ff38acd1a5837009bc60f8f86defa1d7c69145a79ebdc4ec8b`, matching the release archive.
  - COOP/COEP and CSP headers are intact.
  - The live demo started, loaded the sample tables, and `SELECT 52 AS release_check;` returned one row containing 52.

## Not verified

- Native ⌘V in the signed release build. It was verified only in the local build before tagging.
- Installed Sparkle 0.5.1-to-0.5.2 upgrade.
- Native Windows/Linux GUI acceptance.
- Intel Mac.
- 60/120 Hz input-to-present timing and mixed-DPI/window-management checks.
