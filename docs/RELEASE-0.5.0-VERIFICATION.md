# 0.5.0 verification

## Local release gates

- Final `cargo test --locked`: 1,215 passed, 349 ignored; no failures. Ignored live-service tests are not counted as passed.
- Strict Clippy across all targets and formatting checks passed.
- Package helper: eight tests passed; Python packaging/JDBC checks: nine passed.
- Native QA screenshots inspected: wrapped, highlighted table definition; actual SQLite trigger grid fills the viewport. Images retained locally under `target/release-0.5.0-review`.
- Original application branding retained. Unfinished Elasticsearch Console, document export and DynamoDB recovery draft modules are excluded from the release commit.

## Performance

Structure uses identical release-mode workloads against 8aa131a7 on this machine, at 760/1280 logical pixels with 5/512 columns. Initial five paired runs had three inconclusive scenarios. Seven additional alternating pairs were run using the same compiled binaries; all raw runs are retained. Combining all twelve pairs with the unchanged comparison algorithm passes all sixteen scenarios; largest median p95 increase is 6.49% (0.3932 to 0.4187 ms). Results, machine/toolchain metadata and fixture are under `target/ui-performance-structure-release`, including `combined.json`. This measures CPU layout, not input-to-display latency. Local Elasticsearch remained idle and running throughout both versions.

The earlier CSV preview comparison records a 12.6% p95 increase (0.0478 to 0.0538 ms) for four columns at 1100 pixels. This six-microsecond cost is accepted for the redesigned mapping/preview layout and aligned controls; reverting to the former cramped layout would remove the requested usability improvement. Other noisy cases remain explicitly inconclusive. No thresholds were relaxed. New Elasticsearch/native-menu interactions have not received complete native frame-pacing qualification; multi-display and 120 Hz checks are unavailable in this release session.

## Publication

v0.5.0 was never published. Signed-release run 46344098077 failed packaging on macOS and Linux because the pinned syntaqlite Cargo sources were absent when the binary was restored from the mise tool cache, and main CI run 46342873608 failed strict Clippy on Windows (`supports_safe_mode` unused outside Unix). The v0.5.0 tag is preserved unchanged; both fixes ship in v0.5.1.
