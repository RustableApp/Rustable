<!-- Current scope correction: the user cleared persistent goal tracking but
requested continued functional implementation. The previous read-oriented
checkpoint is not feature completion. See CONNECTION-EXPANSION.md functional-depth
correction for the active implementation slices and full-family backlog. -->

# Connector production design and functional-depth work

This work expands the active connector release-quality goal; it is not a new
completion checkpoint. User direction on 2026-11-29 explicitly requires research
and layout/styling planning based on prominent existing database applications,
implementation of the resulting improvements, and screenshots throughout.

## Required outcomes

- All 24 connector identities have an evidence-backed workflow/layout decision.
- Relational and warehouse connectors reuse the SQL workspace wherever suitable.
- Document, search, key/value, partition and time-series workflows have purposeful
  layouts, using Rustable's shared controls, typography, colors and interaction rules.
- Elasticsearch query/results and document inspector start at **equal widths**
  after excluding the navigation sidebar. The divider remains adjustable; compact
  windows can stack panes to retain usable controls. MongoDB follows this shared
  document layout where appropriate.
- Research produces implemented, reviewed improvements, not merely a comparison
  document or a list of features other applications have.
- Screenshots cover real app routes, wide/laptop/narrow widths, both themes and
  representative nested/long data. Share selected captures directly in chat.
- Preserve latency, bounded rendering, keyboard behavior, drafts, cancellation,
  safety, TLS verification and explicit Preview limitations. No publication is
  authorized by this goal.

## Parallel workstreams

| Workstream | Research and decisions | Coverage |
| --- | --- | --- |
| SQL and warehouse | TablePlus, DataGrip, DBeaver, vendor query tools; shared editor/grid and purposeful differences | PostgreSQL, MySQL, MariaDB, SingleStore, SQL Server, SQLite, DuckDB, libSQL, D1, CockroachDB, Redshift, Greenplum, Oracle, Vertica, ClickHouse, BigQuery, Snowflake, Athena |
| Documents and search | MongoDB Compass, Kibana Console/Discover; query/filter, list/table/JSON, detail inspection | MongoDB, Elasticsearch |
| Specialized data models | RedisInsight, DynamoDB tools, Influx explorers, Cassandra tools; explicit model-specific operations | Redis, DynamoDB, InfluxDB, Cassandra |
| Integration and review | Common design language, capability honesty, screenshots, prioritized implementation and release checks | All 24 |

Detailed findings live beside this plan in the SQL, document and specialized
research documents. Each recommendation must cite an observed reference, explain
the user problem in Rustable, and distinguish observed facts from our design choice.

## Initial reference findings

- [TablePlus editor basics](https://tableplus.com/docs/query-editor/editor-basics)
  places results below its SQL editor and distinguishes current/selected statement
  execution from running all statements. Preserve those familiar SQL conventions.
- [DataGrip data viewer](https://www.jetbrains.com/help/datagrip/data-editor-and-viewer.html)
  reuses its data editor for object data and query results. Keep shared grid behavior
  coherent instead of creating per-vendor table renderers.
- [DBeaver panels](https://dbeaver.com/docs/dbeaver/Panels/)
  provides dedicated detail space alongside data. Rustable's detail panes should
  complement scan-friendly rows rather than repeat opaque ID text.
- [Compass document views](https://www.mongodb.com/docs/compass/documents/view/)
  offers list, JSON and table representations with nested-data inspection. Its
  use of Extended JSON reinforces preserving BSON type information in full views.
- [Elastic Console](https://www.elastic.co/docs/explore-analyze/query-filter/tools/console)
  couples requests with a response panel and execution feedback. Research should
  distinguish a search-hit browser from a general API console before adding controls.
- [Apple split-view guidance](https://developer.apple.com/design/human-interface-guidelines/split-views)
  emphasizes visible selection, usable pane limits and revealing hidden panes.
  Equal document panes are the user's explicit preference, not an alleged industry
  requirement. Adapt navigation and inspectors without replacing Rustable's theme.

## Implementation sequence

1. Finish equal document-pane defaults and inspect the resulting ES/Mongo captures.
2. Collect source-backed research and map actionable gaps across every connector.
3. Prioritize changes by common workflow impact: orientation, query construction,
   readable results, nested values, operation feedback, recovery and keyboard use.
4. Implement cohesive increments with shared components and bounded local work.
5. Review complete views and actual interactions; fix discovered issues before
   treating any connector family as visually complete.
6. Run relevant focused correctness checks and performance comparisons on stable
   snapshots. Reuse existing evidence where code/behavior did not change; avoid
   repeating unrelated tests or claiming earlier snapshots validate new behavior.
7. Rebuild/package the final candidate and record remaining external qualification
   constraints accurately. Production quality is the outcome, not merely compilation.

## Current status

All three research plans are written, with primary-source citations and inspected
reference screenshots where access permitted. Equal-width ES/Mongo layout is
implemented and captured. Implementation is continuing in coordinated slices:

- Root: shared focus-scoped result navigation and document inspector reveal/reset.
- SQL owner: driver capability contract and active warehouse context, derived from
  connected settings without additional network work.
- Specialized owner: Dynamo navigation/inspector parity, then Influx view modes
  and Cassandra typed-key guidance after the current whole-view review.
- Document/backend owner: exact Elasticsearch numeric JSON preservation, then a
  selected-document-only bounded tree/search model prepared off the UI thread.

A stable pre-slice checkpoint passed all 24 shared release CPU comparisons
(maximum p95 increase 5.67%) and five repetitions of each specialized/picker
workload. This is useful baseline evidence, not a claim that subsequent navigation,
context or tree changes have passed their required performance review. Existing
production packaging evidence similarly predates the new design slices. No family
is marked design-complete solely because its research document is written.

### Current implementation review

The shared document workspace now integrates a lazy, background-prepared JSON tree
with bounded virtual rows, explicit local search, keyboard expansion and exact-value
and JSON Pointer copying. Raw JSON remains the default. Replacing a page or
collection releases the obsolete inspector state; closing the inspector retains
its view preference. Compact windows reserve enough inspector height for the tree
controls, subject to native screenshot review.

The SQL capability contract and warehouse context are implemented. Native review
identified abrupt toolbar truncation and tight context-column spacing; these are
being corrected before recapture. BigQuery's billed-byte cap is presented with
human-readable units while retaining its exact value. Influx Table/Chart/Both modes
and Dynamo query-key/preview improvements are implemented and undergoing focused
validation. Cassandra typed-key assistance is the next specialized slice. These
changes still require their stable-snapshot performance and packaging checks.

### Redis consistency audit

A disposable Redis 8.4 Alpine fixture produced ten native 1200×760 layout captures
in `target/connection-expansion-review/redis-design/`; it was removed afterward.
Root inspected the namespace browser, JSON value, legacy edit-dialog fixture and
Workbench captures. The exact large integer remained visible in JSON, the key/value
actions retained their hierarchy, and the bounded results/paging surfaces fit. The
fixture named `json-inline` invokes the legacy edit dialog, so that capture is not
evidence for the production inline JSON edit interaction. Existing interaction
checks independently cover failed inline drafts and navigation blocking.

The focused Redis workspace run passed 29 tests, with six manual/live/benchmark
tests ignored (`/tmp/rustable-redis-design-audit-tests.log`). Source review confirms
explicit server-side Search, local page filtering for appropriate value types,
distinct disconnected/unfinished-scan/empty-result states, and deleted-key feedback.
A copy-confirmation defect was found: changing keys, pages, value format or selected
items could temporarily inherit the previous “Copied” state. Copy controls now use
a response generation and format/item identity. The actual-interaction regression
passed for format changes, same-key replacement and item selection before the prior
confirmation expired; it also verified the issued clipboard text. The affected
release CPU comparison remains pending. No database requests changed.

### Remaining coordinated slices before the next release checkpoint

- DynamoDB: typed optional sort-key conditions, explicit application to advanced
  request JSON, and draft preservation across index changes.
- Warehouses: immutable submitted context and provider IDs attached to individual
  results from metadata already returned by the service; never confuse old results
  with the currently active connection settings.
- Documents: honor Elasticsearch early-termination/window metadata and count the
  actual formatted MongoDB document size against retained-page budgets.
- Integration: native recapture of shared JSON/Tree segments and compact scrolling;
  focused checks, serial PR-base CPU comparison including Redis, dedicated tree/
  compact-scroll/Influx-mode workloads, then refreshed packaging/launch evidence.

The compact document layout now keeps overflow content scrollable with a visible
scrollbar. A focused test verifies that scrolling reaches both paging controls and
retains bounded rows while the inspector stays visible. The added release workload
uses 760×640, an already-prepared tree, repeated scroll inputs, 40 warmups and 200
measured frames, including a synthetic idle jump; it is not yet measured.

### Measured design checkpoint

The stable design snapshot passed all 28 shared PR-base CPU comparisons, with a
maximum median p95 increase of 7.3%. Nine dedicated workload functions completed
five serial release runs across 22 cases; their raw samples include folding,
compact-tree scrolling, key-builder validation and result-mode transitions. These
are CPU measurements, not native display timing. The report and source manifest
are in `target/connection-expansion-design-ui-performance/`; representative values
are recorded in `docs/UI-PERFORMANCE.md`.

Final native review confirmed the compact inspector can scroll to paging controls
and that the shared JSON/Tree segments match the existing app. The Dynamo Advanced
JSON switch is now a visible checkbox. A Cassandra picker subtitle was shortened
to fit after the measured snapshot, without changing rendering behavior. Fresh
PostgreSQL/MySQL/MariaDB/Redis form captures were inspected by the catalog reviewer;
SQLite's QA-only capture route has been added for the next build.

The latest production executable and complete package still require the refreshed
launch/signing/runtime smoke checks. Seven connectors remain explicitly Preview. Six lack genuine service
qualification; Greenplum now has version-specific functional evidence with broader
compatibility checks pending. The user has been asked which disposable
environments or local credential profiles can support that qualification; no
credentials were requested in chat and no user database is used for experiments.

### Connection artwork follow-up

The user requested recognizable image artwork for every connection type, matching
existing PostgreSQL/MySQL/MariaDB/SQLite/Redis imagery. The catalog asset owner is
sourcing bundled vector logos and documenting provenance; the document/UI owner
is integrating one shared mapping into picker and connection headers. Letter
placeholders are not the final design. Existing artwork and Rustable's badge
geometry remain the visual reference. Acceptance requires native light/dark
captures, small-size legibility and a focused release picker workload after the
new assets are integrated. Runtime image downloads are not part of this design.

The user confirmed there are no production/cloud environments and prefers Docker.
Disposable genuine-engine containers are authorized for remaining local
qualification. The warehouse owner is investigating Greenplum and Vertica
availability; cloud-service emulators or PostgreSQL-compatible substitutes cannot
by themselves qualify the corresponding hosted vendor service.

The first native artwork pass rendered all 24 mappings successfully in a QA-only
contact sheet using the actual shared painter at picker/header/saved-row sizes.
Light/dark picker and Elasticsearch/SQLite form captures are under
`target/connection-logo-review/`. Review caught two issues before acceptance:
square-background assets need an inset inside circular badges, and the sourced
VerticaPy wordmark identifies a client library rather than the database. The UI
owner added a proportional inset; the asset owner is correcting Vertica's source.
Final captures and focused release picker comparison remain pending those fixes.
Packaging now copies all artwork licenses/notices and source attribution into
`DatabaseIcons`; eight packaging-helper checks passed.

Docker follow-up qualified genuine Greenplum 7.1.0 on ARM64 using a pinned
third-party source-built image: catalog, browse, typed values, Safe enforcement,
transactions, errors, cancellation and same-session recovery passed. Resources
were removed afterward. This is version-specific functional evidence; TLS/WAN
and current commercial-release coverage are not implied. See
`tools/database-fixtures/remaining-sql-qualification.md` for exact evidence and
cloud/Vertica constraints. No production driver changes were required.

The final native contact sheet now shows the correct official Vertica database
PNG and inset square artwork. All 24 logos were visually inspected, with original
five assets preserved. Light/dark picker and Elasticsearch/SQLite form captures
were refreshed. The PNG uses the shared asynchronous image loader with only PNG
and SVG support enabled, no network loader. The first artwork test incorrectly
assumed every format loads synchronously; its bounded test-only wait now supports
asynchronous PNG decoding. Focused artwork recheck and browser build passed. Picker, saved-row click and
connection-header release comparisons completed with the documented wider-picker
tradeoff below.

Artwork performance review is resolved: loader setup occurs once per containing
view, all 28 shared PR-base cases pass (largest p95 +6.46%), and connection form/list
checks remain below 10%. The 760px picker has an explicitly accepted +0.00525 ms p95
cost (+11.14%) for the requested 24 product logos; alternatives, raw failed clipping
experiment, tails and measurement limits are recorded in `docs/UI-PERFORMANCE.md`.
Strict all-targets QA Clippy passed. Final native captures and the production
bundle refresh passed: disposable launch before/after local ad-hoc signing, strict
signature verification, bundled Java JIT and artwork-notice byte comparison.
Evidence lives in `target/connection-logo-review/package/`. Cloud/licensed-service
qualification gaps remain; no publication or full-goal completion is claimed.

### Final handoff boundary

Implementation, native artwork review and local production-bundle checks are
complete for this checkpoint. The full release-quality objective is not achieved:
six genuine hosted/licensed services still need authorized test environments.
The blocker and exact evidence are recorded in `../CONNECTION-EXPANSION.md`.
Greenplum 7.1 now has focused TLS evidence in addition to functional coverage; the
private-CA positive case is test-injected and does not add profile support.
