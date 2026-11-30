# v0.5.1 release verification

Published as GitHub release `462985056`
([v0.5.1](https://github.com/RustableApp/Rustable/releases/tag/v0.5.1)) and
marked latest. GitHub reports `published_at` as `2026-11-30T06:21:21Z`. The
release body is [RELEASE-0.5.1.md](RELEASE-0.5.1.md). The immutable annotated tag
points to `89d5351e8d351bb7877a61d28275c25d94a8f3b0`, with matching Cargo
version and root/browser lockfiles. v0.5.0 was tagged but never published. Its
tag is preserved, and [its record](RELEASE-0.5.0-VERIFICATION.md) explains the
two failures that v0.5.1 fixes: the Windows dead-code lint and the
release-packaging syntaqlite source lookup.

Signed-release run `46357037013` passed on every job: browser, macOS,
Ubuntu, Windows and draft. Main CI run `46349271026` for the same commit passed
on every platform. All packages came from that release run and tag.

## Package checks

- All six payload checksums in `SHA256SUMS` matched.
- All seven local SHA-256 hashes matched GitHub's uploaded asset digests.
- macOS app (ZIP):
  - Passed deep strict code signing and stapled-ticket validation.
  - Gatekeeper accepted it as "Notarized Developer ID" (team `624KJV575U`).
  - `CFBundleShortVersionString` is `0.5.1`.
- macOS DMG:
  - Passed `hdiutil verify` and stapled-ticket validation.
  - Gatekeeper accepted it as a notarized Developer ID disk image.
- Updater feed:
  - Advertises version 0.5.1, embeds these release notes and carries a Sparkle Ed25519 signature.
  - Its enclosure URL and length match the versioned ZIP (91,129,129 bytes).
  - The Sparkle signature was not independently re-verified locally.
- The Linux x64 and Windows x64 packages contain the app, the PostgreSQL language server, syntaqlite, JDBC and license files. Their executables embed `Rustable 0.5.1`.
- All seven versioned asset URLs returned HTTP 200.
- All seven `latest/download` URLs redirect to v0.5.1, after a few minutes of GitHub propagation.
- The latest updater feed and `SHA256SUMS` are byte-identical to the verified files.

## Local checks before tagging

- Passed: `cargo fmt --check`, strict Clippy, and 1,223 tests (0 failed, 349 ignored).
- Packaging: 8 helper tests, 5 `test-package-release.py` tests and 4 `test-build-jdbc.py` tests passed.
- `rustable-package licenses` succeeded with an empty `CARGO_HOME`, which exercises the new pinned-source fetch fallback.
- The browser WASM build reports 109 existing warnings, up from 85 at v0.4.41. They come from the 0.5.0 connector work.
- The pre-existing `tools/package/src/updates.rs` formatting difference is unchanged.
- No database execution or protocol paths changed between 0.5.0 and 0.5.1, so the PostgreSQL latency benchmarks were not rerun.

## Website and demo

Website content commit `7c53207` includes:
- The expanded connector pages, with v0.5.1 download copy.
- The browser demo, extracted unchanged from this release's `Rustable-wasm-demo.tar.gz`. Its `BUILD.txt` shows version 0.5.1, commit `89d5351`, and no modified tracked files.

A local WASM rebuild of the same commit produced different bytes. The site therefore ships the signed-release artifact rather than the local build.

- Deployment: Cloudflare version `1757e0a3-b754-4620-9ffe-946c2525d740` serves it.
- Site tests: all 17 passed.
- Live checks:
  - The landing page and connector pages show v0.5.1, with no remaining v0.4.41 references.
  - Live `BUILD.txt` matches the release.
  - Public WASM SHA-256 is `b897e51637ffbd7b1a8152a5c310435ed866bd772da296acbe142373f8ea207f`, matching the release archive.
  - COOP/COEP, CSP and `x-robots-tag` headers are intact.
  - The live demo started, loaded the sample tables, and `SELECT 51 AS release_check;` returned one row containing 51.

## Not verified

- Native Windows/Linux GUI acceptance.
- Intel Mac.
- Installed Sparkle old-to-new upgrades.
- Touch ID authorization.
- 60/120 Hz input-to-present timing.
- Mixed-DPI/window-management checks.
- Live acceptance for the new connectors against real deployments. The site marks those connectors as Preview.
