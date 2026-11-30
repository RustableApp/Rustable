# Automatic widths after empty results

The SQL Server native CSV walkthrough exposed narrow columns after importing into
an initially empty table. The underlying shared grid treated every previous
width on an unprofiled connection as a manual override. That prevented newly
measured content widths from replacing header-only widths.

The source fix stores temporary per-column overrides only after actual resize or
Fit intent. Automatic columns follow the existing bounded content measurement
and result-allocation cache. Saved-profile behavior is unchanged. Temporary
widths are scoped to the existing grid/tab/column identity and never create saved
connection preferences. No catalog scans, network calls or new full-result
measurements enter the rendering path.

Three focused rendering tests passed:
- Empty unprofiled result becomes populated, expanding automatic widths; a manual
  width survives the next allocation while other columns remain automatic.
- Existing saved-profile content defaults and manual-width precedence.
- Actual Fit action measures untruncated values and retains its resulting widths.

The required same-machine release comparison completed successfully against
`8aa131a7e7de2702ad48641bf4189a536cb726df`, using five alternating paired runs:
all 19 shared grid/sidebar/workspace metrics passed. The largest median p95
increase was 5.9% (20-item sidebar); grid layout increased at most 3.1%.
Command: `mise exec -- python3 scripts/ui-performance.py --base 8aa131a7e7de2702ad48641bf4189a536cb726df --output target/ui-performance-connector-grid-refresh`.
Raw logs, environment, results and summary remain in that output directory.
The immutable candidate test binary has SHA256
`d97382206632f14f26399b25964a03b05ac9824032434bffd53178686ee6462b`.
This comparison covers CPU layout/tessellation, not native input-to-present,
GPU frame pacing, mixed-DPI or multi-monitor interactions.

The candidate-only `grid_content_refresh_frame_benchmark` passed five release
runs for 2/120 columns, alternating empty/populated 64-row samples with 20 warmup
and 160 measurement frames, 1200x800 viewport, first use and a synthetic idle jump.
It excludes allocation of the supplied fixture. This new correctness behavior
has no equivalent passing baseline; its absolute measurements are recorded in
`candidate-only-summary.md` and the raw workload logs. macOS Mail/Storage
management was active at the initial process snapshot for these absolute runs.
The table-creation modal workload also passed five release runs in the same
candidate-only checkpoint. The actual imported grid was recaptured and inspected in
`target/connection-expansion-review/sqlserver-import/saved-final-1100.png`: names,
exact decimals, binary preview, defaults and generated values now fit their
automatically measured columns after the empty-to-populated transition. This
uses the actual import worker, without injected widths. Review-caption native
verification remains pending.
