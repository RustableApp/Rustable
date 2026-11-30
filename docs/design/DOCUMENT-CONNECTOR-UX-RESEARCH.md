# Document connector UX research and implementation plan

Reviewed 2026-11-29. Scope: Elasticsearch and MongoDB desktop workspaces. This is
a design plan, not a claim that the proposed interactions already exist.

## Decision and evidence boundary

**The index/collection sidebar is separate. The remaining workspace defaults to
50% query/results and 50% document inspector.** The divider is adjustable, with a
visible reset-to-equal action. This comes directly from the user's request, not
from an inferred competitor layout ratio. More JSON should be visible through
better use of space, folding and navigation, not smaller text.

Sources below are official product documentation. Three exact public screenshot
assets linked by those pages were fetched without altered headers or authentication
and visually inspected locally on 2026-11-29. The initial in-app browser attempt
failed (`Browser is not available: iab`), but direct public asset retrieval worked.
No native competitor app was tested. Studio 3T's official search excerpt was
available, but direct article fetch returned 403; no bypass was attempted.

Reference files and access timestamps/URLs/SHA-256 hashes are retained in
`target/connection-expansion/design-references/document-references.json`.

| Visually inspected reference | SHA-256 |
| --- | --- |
| [Compass filter/result](https://www.mongodb.com/docs/compass/_next/static/images/compass/images/querybar/query-filter-success.png) | `8260dface08e3531bd218ef9550686569c88b4e0e167a7ca591a08cb12e10070` |
| [Elastic Console](https://www.elastic.co/docs/explore-analyze/images/kibana-console.png) | `274afd0a0c5a1ed38080c29226e0f8e6da3b76a9bcd6dcfecd7bce2cf7ddd2d4` |
| [Elastic Discover](https://www.elastic.co/docs/explore-analyze/images/kibana-discover-overview.png) | `3ee3200cb701e357ca7aadf44cdd5c4d119b0b97ec9399815a71749e036d9669` |

### Concrete visual observations

- **Compass:** the collection identity and workflow tabs sit above a compact
  filter strip. The document itself occupies most of the lower surface. Nested
  `Object` and `Array` fields have small disclosure chevrons; long scalar text is
  clipped while field names stay aligned. This supports a compact folding tree
  in Rustable. The large Add Data button is inappropriate for our read-only scope.
- **Console:** the screenshot gives request and response approximately equal
  width, separated by a narrow vertical handle. Both are full-height monospace
  surfaces with line numbers and indentation guides. Status and elapsed time sit
  in the response footer rather than consuming a tall heading. This directly
  supports treating JSON as primary working content; the exact 50/50 default
  remains the user's requirement, not a measured universal Console default.
- **Discover:** a selected result stays highlighted while a right-hand Result
  panel shows previous/next navigation, Table/JSON tabs and a field/value search.
  The query, chart, field sidebar and data table remain visible together. Its
  narrow detail flyout and large chart are not the requested Rustable layout;
  borrow selection continuity and inspector navigation, not those proportions.


## Observed product patterns

| Reference | Documented observation | Rustable inference/proposal |
| --- | --- | --- |
| [Compass document views](https://www.mongodb.com/docs/compass/documents/view/) | List, table and JSON presentations serve different inspection tasks; JSON preserves Extended JSON types. Nested objects can expand. Page sizes are explicit. | Keep table scanning and full-fidelity inspection together; provide Tree/JSON in the inspector rather than flattening BSON into ambiguous strings. |
| [Compass query filters](https://www.mongodb.com/docs/compass/query/filter/) | A filter is edited in the query bar and executed with Find. [Official filter screenshot](https://www.mongodb.com/docs/compass/_next/static/images/compass/images/querybar/query-filter-success.png). | Use an explicit Run action and preserve a distinction between draft filters and displayed results. Do not execute while typing or selecting a collection. |
| [Compass sampled schema](https://www.mongodb.com/docs/compass/schema/) | Schema analysis is sampled, distinguishes mixed/missing field types, and can help construct an editable filter. | Start with field discovery from the loaded page, explicitly labeled with its sample size. Treat it as assistance, not a complete collection schema. |
| [MongoDB explain interpretation](https://www.mongodb.com/docs/manual/tutorial/analyze-query-plan/) | Compass offers execution statistics, a visual plan and raw output; examined documents versus returned documents distinguishes scans from efficient access. | An explicit Explain action should show readable metrics plus raw plan JSON. It must not run automatically on each query. |
| [Elastic Console](https://www.elastic.co/docs/explore-analyze/query-filter/tools/console) | Context-aware request completion, explicit execution, JSON response, HTTP status and duration support query iteration. History can insert without executing. [Official Console screenshot](https://www.elastic.co/docs/explore-analyze/images/kibana-console.png). | Use a real JSON editor with local assistance, distinguish document JSON from complete search response, and keep query execution deliberate. Do not copy Console's unrestricted write-capable HTTP surface into a read-only workspace. |
| [Discover layout and results](https://www.elastic.co/docs/explore-analyze/discover/document-explorer) | Areas resize independently; selected fields become table columns. JSON trees support expansion and copying. Saved view settings retain layout. Some JSON-tree features are marked Serverless/Stack Planned in current docs. | Persist layout and selected columns, expose field paths, and preserve metadata separately from source. Do not claim availability across every Kibana release. |
| [Discover workflow](https://www.elastic.co/docs/explore-analyze/discover/discover-get-started) | A result row can open a document detail panel alongside its table. [Official overview screenshot](https://www.elastic.co/docs/explore-analyze/images/kibana-discover-overview.png). | Keep selection visible while inspecting a document; previous/next document navigation should not require closing the inspector. |
| [Studio 3T Explore](https://studio3t.com/knowledge-base/3t-build/3t-web-ide/3t-web-ide-explore/) | The official excerpt describes table/JSON views, summarized nested values, typed BSON presentation, pagination and an explicit count action. | Summarize objects/arrays in table cells, retain exact values in the inspector, and avoid an automatic count round trip. |

These are information-architecture references. Rustable retains the SQL viewer's
spacing, typography, density, semantic colors and Lucide icons in every theme;
it does not adopt MongoDB green, Elastic chrome or Studio 3T's visual theme.

## Current implementation and gaps

Reviewed `src/document_workspace.rs`, `src/document_backend.rs` and
[the UI guide](../UI-STYLE-GUIDE.md).

- Existing strengths: virtual collection/results lists, cached bounded previews,
  readable ObjectId column, explicit Run and Command/Ctrl+Enter, draft-versus-result
  notice, bounded paging, copy confirmation, background I/O, cancellation/reconnect
  that preserve previous results, and explicit read-only labeling.
- At the start of this review the desktop inspector started at 45%, clamped to 300–520 points. This makes
  large windows disproportionately favor the left pane. It appears only after a
  document selection; narrow content below 700 points switched to a bottom panel.
  During this research the catalog agent changed the desktop default to 50% after
  the sidebar and removed the 520-point cap. Verify the resulting geometry; that
  change is implementation progress, not evidence that the rest of this plan shipped.
- The query editor is capped around 130 points high. The inspector displays only
  the first 64 KiB, though Copy JSON preserves the complete prepared document.
  There is no document tree, search-within-document, configurable result fields,
  schema assistance or Explain UI.
- Mongo accepts a find filter, not shell commands or aggregation pipelines.
  Elasticsearch accepts a search body, but owns `size`, `from`, timeout and hit
  tracking. PIT/search_after are rejected. Aggregations generate a visible
  unsupported-output warning; results currently expose document source/fields,
  not the whole search response. The fidelity audit found that passing ES source
  and query numbers through `serde_json::Value` could round long decimals and
  integers beyond u64. The localized `RawValue` implementation now preserves
  request numeric lexemes and returned source/fields numeric lexemes through
  Copy JSON; formatting changes whitespace only. Mongo Extended JSON typed
  numeric strings remain preserved. Cached field counts replace retained parsed
  document Values, and preview/formatting stays off the UI thread. The one-request
  catalog/search protocol fixture verifies exact large-number transport; focused
  tests also cover long decimals, ±400 exponents, 500-hit bounds, and a 600 KiB
  document falling back to complete original JSON. This preserves what the server
  returns; it cannot restore precision already lost by server-side source handling.
  Explain/profile/highlight output must not be
  implied by a generic “raw response” label until preserved and rendered.

## Layout contract

The proposals in this section are Rustable decisions, not competitor observations.

```text
Connection toolbar / read-only status
┌──────────────────┬─────────────────────────────┬─────────────────────────────┐
│ Collections      │ Query toolbar + JSON editor │ Document toolbar             │
│ Search / refresh │ (height adjustable)         │ ID / source / byte count     │
│                  ├─────────────────────────────┤ Tree | JSON · Find · Wrap    │
│ Virtual names    │ Results header              │                             │
│                  │ Virtual result rows         │ Full-height inspector       │
│                  │                             │ Independent scroll          │
│                  ├─────────────────────────────┤                             │
│                  │ Count / duration / paging   │ Copy confirmation footer    │
└──────────────────┴─────────────────────────────┴─────────────────────────────┘
                   ← equal content widths by default; draggable divider →
```

1. Compute equality from the space remaining after sidebar and divider, including
   matching pane padding. Do not include sidebar width in the 50/50 calculation.
   Remove the 520-point maximum. Store a ratio, not an absolute inspector width;
   preserve it through resizing. A reset returns to exactly equal content widths.
2. On first successful nonempty query, select the first document and reveal the
   equal inspector without moving keyboard focus from the query editor. Before
   selection, use the full left area with an obvious Show inspector action; avoid
   a permanently empty right panel. Closing the inspector reclaims its space;
   reopening restores the user's ratio, defaulting to equal on first use.
3. Give each open pane its own scroll region. Query height has a drag handle and
   collapse affordance, allowing more rows without shrinking code typography.
4. If the remaining space cannot support two useful panes (initial design target:
   320 points each), offer Results/Document focus views with a clear Back to
   results control. Preserve selected row, draft, split ratio and scroll position.
   Do not silently retain the old narrow-bottom-panel layout as the desktop default.
5. JSON uses shared code font and syntax colors. Keep ID/source metadata compact;
   wrap toggle, path search and folding make width productive. Distinguish missing,
   null, empty string and empty object. Exact numeric/BSON types survive every view.

## Workflow plan and priorities

| Priority | Implementable change | Backend/performance dependency and honest boundary |
| --- | --- | --- |
| P0 | Equal split, adjustable/resettable ratio, full-height inspector, query-height adjustment and deliberate narrow mode. | UI-only; zero new requests. Test actual pane geometry, not just screenshots. |
| P0 | Focus-scoped Up/Down result selection, Enter to reveal inspector, discoverable Show document toggle and Reset equal split; preserve existing full-document copy. | Reuse loaded row indexes, no per-frame catalog scans or network requests. Handle navigation only while results have keyboard focus; never steal arrows/Enter from the query editor. |
| P1 | Inspector Tree/JSON, find-within-document, wrap control and copy value/path. | Build bounded tree/line index off UI thread; virtualize visible rows. Initially retain the 64 KiB text preview warning. Never call a truncated prefix the complete JSON. |
| P0 | Clear query contract: Mongo Find filter; ES Search DSL. Show effective paging/timeout overrides; contextual examples insert into draft only. | No HTTP verbs, arbitrary endpoints, writes, shell evaluation or auto-run. Reject unsupported result modes before execution or visibly expose their output; retain partial-shard/time-out warnings. |
| P1 | Selectable result fields, nested-value summaries and local field/type discovery. | Derive bounded field paths from already loaded documents with sample label; no keystroke network calls. Limit columns and path depth; preserve SQL-style table virtualization. |
| P1 | Query assistance: local JSON syntax diagnostics with line/column, formatting, field completion and explicit filter-from-value. | Cache metadata off-thread. Generated filter stays editable; explicit Run required. Mongo Extended JSON and ES text-vs-keyword semantics need engine-specific builders. Do not infer an exact-match keyword field from `_source`. |
| P1 | Mongo projection/sort options and ES structured sort/source controls. | Extend typed request model; show generated effective query. Server sorting reruns page one. Clearly distinguish any optional local loaded-row sort. Preserve read-only validation and bounded results. |
| P1 | Error details and request/result context. | Preserve safe error category/code/parse location with credential redaction; don't dump untrusted server bodies. Keep status, duration, selected index and last executed query visible. |
| P2 | On-demand schema/mapping and Explain. | Mongo sampled analysis is not exhaustive; ES mappings can differ across aliases. Explicit bounded request/cache per selection, no routine preflight. Explain execution statistics/profile may execute costly reads; user-triggered only. |
| P2 | Saved query history and full response/aggregation view. | Bounded history; no credentials; explicit retention choice for potentially sensitive query literals. Preserve ES response metadata with a total memory budget before enabling these tabs. |
| Separate capability milestone | Reviewed writes, Mongo aggregation builder, index administration, ES|QL or unrestricted API console. | These need their own authorization/safety/transaction/error UX and live validation. Do not display inert tabs suggesting current support. |

P0 visual polish is necessary but is not a claim of Compass/Kibana feature parity.
P1 makes repeated read workflows practical; P2 expands diagnosis and discovery.
Read-only document exploration remains a valid explicitly scoped production
capability while write/admin work is separately planned.

## Keyboard, accessibility and state behavior

- Command/Ctrl+Enter executes from the query editor even while completion is open.
  Escape dismisses completion before affecting a pane. Tab reaches query actions,
  table, splitter and inspector controls in a predictable order; no keyboard trap.
- While the results surface has focus, Up/Down moves selection and reveals the
  row; Enter opens its document. Query-editor arrow/Enter keys keep their normal
  editing behavior. Inspector reveal is also a visible toolbar action, not only
  a hidden row-click side effect.
  Tree Left/Right collapses/expands, with accessible field name, type and value.
  Splitter is focusable with arrow-key adjustment and a named Reset equal control.
  Every icon has an accessible name and hover help; focus is visible in all themes.
- Before first query: choose collection/index, then a small valid example and Run.
  Empty catalog, filtered sidebar with no matching names, zero query hits and no
  selected document each get distinct text and a relevant next action.
- Loading: keep previous results legible, label them as previous and show an
  in-place loading/cancelling state. Disable competing execution, not local
  inspection/copy. Never label cached results as the newly edited query.
- Invalid JSON: inline line/column help; preserve draft and results. Permission or
  connection error: specific retry/reconnect action, not an empty-success table.
  Partial Elasticsearch results retain warning alongside the result count.
- Cancellation describes local interruption honestly; a server read can continue.
  Mongo's previous operation may still be completing: show the wait/reconnect
  guidance, preserve draft and avoid enqueueing unlimited retries.
- Copy gives temporary in-place check/“Copied” with stable width and then settles.
  Closing inspector leaves no empty reserved pane. Reconnect preserves local work
  and does not automatically rerun queries. No perpetual repaint after idle.

## Visual and performance acceptance

1. Capture actual ES and Mongo workspaces at 1440×900, 1024×768 and a narrow
   760-point window in light/dark and both Solarized themes. At the two desktop
   sizes, default content pane widths differ by at most one logical point after
   subtracting sidebar/divider. Capture drag, reset, close/reopen and resize.
2. Show a realistically nested document with arrays, long strings, Unicode,
   ObjectId, large exact decimal and missing/null fields. At unchanged font size,
   wider JSON lines are visible than with the old 520-point cap. Toolbar actions
   never clip; Copy remains visible; long IDs cannot push controls away.
3. Review table header/stripes/row hover alignment, 10-point outer text inset,
   selection persistence and paging within the table surface against SQL styling.
   Inspect empty/error/loading/partial-result states, not only populated screenshots.
4. Keyboard-only selection, tree navigation, divider adjustment, search, copy and
   Run must work without losing focus unexpectedly. Check text readability and
   focus contrast; a screenshot alone does not establish screen-reader support.
5. Add matching release workloads for split dragging/resizing, JSON scrolling,
   selecting between small and large documents, folding/search and first action
   after idle. Compare the same fixture against the base; retain p50/p95/p99/max
   and investigate repeatable p95 regressions above 10%. Keep network timings
   separate; P0/P1 local assistance must add zero sequential database exchanges.
6. Test bounds using 100 loaded documents, a 16 MiB response, deep/nested data and
   a truncated text preview. Formatting/indexing must remain off the UI thread;
   frame work and delivered-result handling stay bounded. Visual approval waits
   for actual Rustable screenshots and measured interaction evidence.


## First implementation slice after the timing freeze

This is a proposed sequence, not authorization to edit during active benchmarks.
The equal-width change is already landing separately. Keep this first slice about
finding and inspecting loaded documents, not adding new database operations.

**1. Results focus and inspector controls (`document_workspace.rs`).** Give the
results surface a stable focus ID. Mouse selection and Tab can focus it; only that
focus consumes Up/Down/Home/End and Enter. Clamp selection using page length in
constant time and scroll the virtual table to the changed row. Enter reveals the
selected document; a visible Show document control does the same after the pane
was closed. No automatic page fetch when reaching a page edge. Preserve the query
editor's arrow/Enter behavior and global Command/Ctrl+Enter execution. Clear or
clamp selection only when a new page is accepted, not on each repaint.

Add a named Reset split action beside the inspector toggle, restoring half of the
post-sidebar content width. Closing/reopening remembers the adjusted ratio;
resetting does not alter document selection, query text or scroll. Enable reveal
only when a loaded document exists, with an explanatory disabled tooltip. Existing
row clicks continue to work. This is small enough to validate before the tree work.

**2. Bounded folding inspector.** Add Tree alongside the existing JSON view;
retain JSON as a selectable exact-text view and Copy JSON as the full prepared
document. Do not parse a truncated JSON prefix. Prepare structural information from
the authoritative lossless document JSON off the UI thread, only for the selected
document. Use shared immutable ownership rather than cloning a 16 MiB document on
selection. A bounded, latest-selection-wins worker channel carries a generation ID;
ignore stale replies after selection/page/reconnect changes. Initial limits:
8,192 nodes, depth64, 2 MiB derived text/index storage; show an explicit limit row
when exceeded and keep the original full JSON copy available. These are proposed
app budgets to measure, not limits borrowed from Compass.

The collapsed tree shows field, type and short scalar or object/array size.
Expansion state is keyed by stable node IDs and cleared for another document.
Cache the visible-node index on expansion changes; render only visible fixed-height
rows. No recursively rebuilding/syntax-layouting the tree on every frame. Begin
with single-node expand/collapse and Collapse all; defer unbounded Expand all,
full-document search and schema analysis. Preserve BSON wrappers as types without
rewriting stored values. Both keyboard and chevrons operate on the same node state.

**Focused acceptance:** editor arrows never navigate results; selected row remains
visible after keyboard movement; reveal works after close; reset restores equality
at wide/narrow desktop widths; stale tree replies cannot change the current
document; giant/deep documents stay bounded; full-copy bytes remain unchanged.
Capture these interactions in both engines/themes and add matching release
selection/folding/resize workloads. This slice adds zero network exchanges.

## Implemented inspector slice

`json_inspector` and `json_inspector_view` now supply the shared Tree/JSON inspector.
JSON remains the default, with the existing 64 KiB rendering limit; full Copy JSON
uses the complete immutable source. Tree preparation is lazy and runs on one
background worker with one replaceable pending request and one reply slot.
Selection changes cancel stale work. Closing an inspector preserves its current
state; clearing a result page releases its source and derived model.

The model stores exact byte ranges, never floating-point values. It limits source
size to 16 MiB, retained nodes to 8,192, nesting to 64, and derived model/index
storage to 2 MiB. A partial tree is labeled explicitly. Fold state, visible rows,
and node-to-row lookup are cached; rendering visits only visible table rows.
Keyboard arrows select/expand/collapse, Enter toggles, and copy actions use shared
in-place confirmation. Copy path uses RFC 6901 JSON Pointer, including proper
escaping; oversized paths are rejected rather than truncated.

Find is explicit and local. It searches retained field names and scalar JSON
lexemes, including escape sequences, with ASCII-insensitive matching. It does not
claim decoded-string or Unicode case-folded search. Matching is linear, checks
cancellation every 4,096 bytes, and retains at most 1,000 matching node IDs.
Previous/next match reveals ancestors and scrolls to the selected row without a
server request. Neither preparation nor finding adds a database exchange.

Focused model/renderer tests passed for exact large-number copying, escaped paths,
fold/reveal, node/depth/memory limits, cancellation and stale generations, source
release, virtualized 8,000-row rendering, actual pointer/keyboard selection, and
300×260 control clipping. Integrated document layout/navigation tests also passed.
The new ignored release workload measures a 600×560 tree with folding, 40 warmups,
and 200 samples (p50/p95/p99/max). Its measurements and native visual review remain
separate acceptance gates; the functional checks above do not establish frame
latency or visual completion.

The follow-up integration review fixed two navigation issues: a newly selected
large document now reveals the tree root instead of inheriting the prior tree's
scroll offset, and switching JSON/Tree reuses the prepared model and folds.
At short window heights, the query/results area gains an outer scroll fallback
with an explicitly bounded child layout, so paging remains reachable without
laying out the whole result set. The 760×640 tree integration regression verifies
scrolling to Previous/Next while the inspector remains available. Full-document
copy feedback is scoped to the selected source, and disabled oversized-path copy
explains its limit. Focused workspace and inspector tests passed after these fixes.

## Document editing implementation checkpoint (2026-11-29)

The original read-only boundary is no longer the intended product scope. MongoDB
and Elasticsearch now expose staged create, whole-document edit, and single-item
delete. The existing equal-width query/results and document panes are retained.
Safe mode is on initially; turning it off enables staging, and only explicit Apply
sends a write. Delete additionally requires a confirmation checkbox. Navigation,
connection replacement and closing a window protect pending drafts. Acknowledged
writes use “Close editor”, not “Discard draft”; unknown outcomes retain the draft
and require a direct lookup before another edit. Typing never sends a request.

Elasticsearch edits use the search hit's sequence number and primary term, with
custom routing preserved. Create uses `_create`, so an existing ID is not replaced.
Filtered `_source` cannot be edited until the full document is reloaded. Requests
and stored source retain exact JSON numeric lexemes. An acknowledgement is labeled
as such: submitted text is not falsely presented as returned stored source because
an ingest pipeline may change it. Explicit Reload uses realtime document GET,
not a search refresh that could temporarily hide a successful write. See the
[official optimistic concurrency guidance](https://www.elastic.co/docs/reference/elasticsearch/rest-apis/optimistic-concurrency-control)
and [index API](https://www.elastic.co/docs/api/elasticsearch/operation/operation-index).

MongoDB displays canonical Extended JSON to preserve ObjectId, int32/int64,
Decimal128, date and other BSON types. Existing `_id` is immutable. Replace/delete
match the complete original document, including recursive BSON type guards and
simple binary collation. The extra guards are necessary because numeric types can
compare equal and a collection's collation can ignore case differences. Writes
inherit configured acknowledged write concern; `w=0` is explicitly rejected.
Reconciliation reads select the primary even if normal browsing uses a secondary
preference. SDK write retries remain disabled. See the
[official comparison rules](https://www.mongodb.com/docs/manual/reference/bson-type-comparison-order/)
and [driver operation settings](https://www.mongodb.com/docs/drivers/rust/current/crud/configure/).

Editing supports documents up to 256 KiB. Larger documents remain inspectable and
copyable with an explicit editing explanation; content is never truncated to make
it editable. Oversized pasted body content is rejected atomically, including when
it replaces a selection. Reload replaces the retained page with a clearly labeled
direct lookup, rather than allowing repeated creates to grow a results page.

On established connections, each Apply is one server command/exchange, with no
preflight read, health check, implicit reload or automatic retry. Search carries
revision/routing metadata in its existing response. Explicit Reload is a separate
user-requested exchange needed to inspect authoritative server state, including
unknown outcomes and ingest transformations. Cold connection/authentication work
remains the driver's existing setup. Delayed-network write measurements remain a
separate pending gate; localhost timings below are functional evidence only.

Actual disposable Elasticsearch qualification passed routed create, duplicate ID,
exact-decimal replacement, stale replacement/delete conflicts, realtime readback
and delete. Actual MongoDB qualification passed canonical typed values, immutable
ID and duplicate-ID rejection, numeric-type-only and case-only conflicts on a
case-insensitive collection, and conditional deletion. A local lost-ack protocol
fixture verifies exactly one Elasticsearch PUT followed by Unknown, with no
replay. Focused tests cover pre-dispatch cancellation, Safe-mode confirmation,
unacknowledged Mongo writes and oversized selection pastes. Native Elasticsearch
staged/saved screenshots are retained in `target/document-write-review/`; MongoDB
visual and final input/rendering qualification are tracked separately.

The follow-up checkpoint also inspected actual MongoDB staged/saved native captures
(`mongodb-edit.png`, `mongodb-saved.png`) and the compact 760×640 create view.
Focused lifecycle tests passed for a late cancellation after an acknowledged write,
worker loss retaining an Unknown draft, and exact typed-ID reconciliation after an
uncertain MongoDB create. Local protocol testing adds a 40 ms response delay and
verifies one command per Apply: 41.723 ms first use, 50.445/50.407 ms repeated use.
These debug-build samples include client scheduling and are not a full network
simulation or a rendering performance claim. Raw logs are retained under
`target/document-write-review/logs/`. The matching release editor workload is
`document_editor::tests::document_staged_editor_frame_benchmark`; it covers 2 KiB
and 240 KiB staged buffers, cache invalidation and the first changed frame after
idle, with p50/p95/p99/max reporting.

### Continuous editing and focused sections

Five isolated optimized standalone runs measured real text events on every
measured frame. At 240 KiB, editing a small structural line reused egui's paragraph
cache (~0.24 ms p95), while editing inside one giant string paragraph required
reshaping the whole paragraph (~8.7 ms p95). Native sampling attributed most of
the work to font/galley layout, not JSON highlighting (already disabled above
64 KiB). This is why idle-dominated editor p95 was not accepted as typing evidence.

Oversized paragraphs now default to an explicit Focused section mode when opened
for editing. The complete 256 KiB draft is retained and validated/applied intact;
the displayed UTF-8-safe section starts at 32 KiB, with byte/character ranges,
Previous/Next and Copy full JSON. A section can grow to 64 KiB; larger pastes are
rejected atomically with guidance to use Whole JSON. Whole JSON remains available
and preserves full-document editing. Section-local undo resets on section/mode
changes to prevent stale offset edits; this is explained in the UI. Actual pointer,
paste, Undo/Redo, section-switch and full-copy tests pass.

In the same optimized harness, continuous focused editing of a 240 KiB source had
p50 1.075, p95 1.115, p99 1.151 and maximum 1.186 ms. Whole JSON retained its
~8.7 ms large-paragraph cost. These workloads display different amounts of text;
this is an explicit UX tradeoff, not an equivalent-work speedup claim. Production
editor/input/layout/fonts/control code is included, with only unused backend model
adapters substituted. Exact source hashes, build command, sampling profile and
five raw runs live under `target/document-write-review/typing-harness/`. Full-app
release and native focused-section checks remain the final integration gate.
