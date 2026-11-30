# Specialized connector interaction review

Reviewed 2026-11-29. This is a concrete implementation plan, not a claim of feature
parity or completed work. The SQL window remains Rustable's visual reference;
engine-specific tools inform workflows, not colors, spacing, icons or typography.
See [UI style guide](../UI-STYLE-GUIDE.md) and
[connection implementation evidence](../CONNECTION-EXPANSION.md).

## Evidence and limits

| Reference | Observed pattern | Evidence quality |
| --- | --- | --- |
| [Redis Insight overview](https://redis.io/docs/latest/develop/tools/insight/) | Key browser, namespace grouping, type-specific value formats; command help and Workbench are distinct workflows. | Current official documentation reviewed. Its linked Browser PNG returned HTTP 403; no claim of fresh visual inspection of that image. |
| [NoSQL Workbench operations](https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/workbench.querybuilder.operationbuilder.api.html) | Query starts with partition equality and optional sort operator; projection/conditions are secondary controls; Scan is a separate operation. | Current official workflow documentation, with no application screenshot on the retrieved page. |
| [Workbench operation builder update](https://aws.amazon.com/about-aws/whats-new/2024/04/nosql-workbench-amazon-dynamo-db-operation-builder-user-interface/) | AWS explicitly increased item-viewing space and reduced filtering steps. | Dated April 2024 announcement, useful rationale rather than a claim about today's precise geometry. |
| [AWS Workbench worked example](https://aws.amazon.com/blogs/database/data-modeling-with-nosql-workbench-for-amazon-dynamodb/) | Required partition input, optional sort key, advanced expressions/parameters; results are an attribute table. | April 2020 official article; query-builder and result screenshots actually inspected. Historical visual reference, corroborated by current workflow docs. |
| [InfluxDB 2 Data Explorer](https://docs.influxdata.com/influxdb/v2/query-data/execute-queries/data-explorer/) | Time range, generated Flux, explicit Submit/Cancel, graph/raw-table alternatives. | Official legacy-version documentation and linked screenshot visually inspected. The screenshot itself shows 2020 sample data; not a current InfluxDB 3 screenshot. |
| [InfluxDB 3 Explorer getting started](https://docs.influxdata.com/influxdb3/explorer/get-started/) | Schema selection generates SQL; time range is adjacent to query; Table/Line/Bar results. | Current official documentation reviewed; version-specific differences retained. |
| [DataStax Studio notebook cells](https://docs.datastax.com/en/dse/6.9/managing/tools/studio/notebook-cells.html) | Local cell execution, schema assistance and bounded result navigation. | Official DSE documentation reviewed. Linked content-assistance screenshot inspected: editor/results/paging hierarchy, but it is a Gremlin example, not proof of Cassandra explorer behavior. |

No third-party product was installed or connected to a user's database. Research
images were inspected locally from the linked official sources; they are not
redistributed in this repository. Native Rustable screenshots remain the actual
design acceptance evidence.

Inspected reference artifacts are retained under
`target/connection-expansion/design-references/`: `dynamo-query-2020.png`,
`dynamo-results-2020.png`, `influx-explorer.png`, `influx-raw.png`, and
`studio-assistance.png`. `sources.json` records fetched asset URLs. The current
Redis Search documentation's separate index-list image also returned 403; neither
denial was bypassed. Current Redis workflow conclusions are documentation-based.

## Shared interaction contract

Keep the connection toolbar, searchable resource sidebar, bounded content surface
and temporary Copy confirmation consistent with SQL/Redis. Resource selection
must not silently run an expensive scan. Explicit Run owns execution; changing a
draft must not relabel old results as new results. Preserve loaded data on failed
requests/cancel, with a clear last-executed indicator.

The document workspace now defaults to equal query/results and JSON-inspector
width **after subtracting the sidebar**. Its splitter remains resizable; a 360px
query minimum wins on constrained windows, and narrow windows stack the inspector.
The former 520px default cap was removed so large monitors actually get an equal
split. Mongo ObjectIds are compact only when canonical; composite IDs and full
Extended JSON remain faithful. Previews prioritize useful fields off the UI thread.

The initial audit identified missing keyboard navigation: Cmd/Ctrl+Enter worked,
but document/Dynamo selection depended on clicking rows and inspector reopening
required another row click. This has since been implemented through shared
focus-scoped navigation and a visible inspector action. The design requirement was a
focusable results region, Up/Down/Home/End within loaded rows, Enter to inspect,
and a visible Inspect action when a row remains selected after closing. Keep these
keys local to the results region: typing/selection in JSON editors must retain
normal behavior. Selection must scroll into view without fetching another page.
Do not make Escape globally discard drafts or close the connection.

## Redis: preserve the mature purpose-built workspace

Current ownership is `redis_workspace.rs`, with separate command, value, search,
stream and analysis components. Preserve the existing browser/editor distinction;
Redis Insight's namespace and formatter workflow supports that choice. Do not add
a second SQL-style editor merely for connector uniformity.

Next audit should follow a key through filter → selection → type-specific value →
edit/copy → refresh. Verify namespace search says whether it searches loaded keys
or the database; do not issue commands on every keystroke. Key actions remain near
the key heading, value actions near the value. Empty database, no loaded matches,
permission errors and deleted/expired selection must have different messages.
Existing command help/completion should remain bounded and must never consume
Cmd/Ctrl+Enter. This is a targeted consistency audit, not a request for new Redis
administration features.

## DynamoDB: make normal Query easy, keep advanced JSON available

Current `dynamodb_workspace.rs` already separates Query and Scan, shows primary/GSI/
LSI key schema, generates partition equality, and keeps an explicit scan action.
It exposes DynamoDB AttributeValue JSON faithfully and reports evaluated items and
capacity rather than inventing a total matching-row count.

Priority adaptation from Workbench: extend the compact key builder with an optional
sort-key operator/value row using selected index metadata. Keep projection and
filter expression under an Advanced disclosure. Retain an explicit generated-request
preview and advanced JSON editor; switching modes must preserve each draft and
must not overwrite a manually edited request without an explicit action. Validate
number/base64/key types locally and show errors by the relevant field before Run.

The historical Workbench query screenshot confirms the progressive structure:
one required partition field, optional sort key, then filter/projection and other
parameters. It also devotes almost a whole page to configuration. Rustable should
retain the structure but collapse advanced options so results remain visible;
copying that form's height would repeat the laptop-height problem just fixed.

The initial fixed 360px inspector and viewport-based breakpoint have been replaced
with the shared content-width-aware adjustable splitter and equal-width default. At narrow width prioritize Query controls, at least one complete
result row, and the entire paging footer. A blank filtered page with a continuation
must still offer Next and explain that zero matching items does not mean the scan
is exhausted. Copy remains complete typed JSON; display formatting must not round
38-digit numbers. Do not add automatic Scan, automatic counts, write controls or
PartiQL merely to match another tool's feature list.

## InfluxDB: time and chart interpretation first

Current `influx_workspace.rs` provides explicit protocol version, measurement,
UTC time range, generated query, a bounded numeric series chart and raw rows.
InfluxDB 2 and 3 have distinct languages; retain generated safe Flux for v2 and
explicit version handling. The InfluxDB 3 documentation's SQL schema workflow is
not evidence that Flux belongs in v3.

The implemented shared Table/Chart/Both choice lets the selected result view
use available space instead of always reserving 150px for a chart. Keep measurement/time inputs and Run
fixed; make results own the remaining space. The inspected Influx reference makes
time controls and raw-data access visible beside the chart workflow. Adapt that
hierarchy to Rustable density, without copying its oversized controls or colors.

Chart labels must identify selected numeric field, tags/series and time zone;
show units only when known, never inferred from a field name. Preserve exact raw
values and explain chart sampling/caps. Distinguish no matching rows from rows
without numeric time series. Empty and invalid ranges need local actionable copy.
Future tag/field selection should use explicit bounded metadata loading, not
network calls per keystroke. Native v1/v2/v3 fixtures must qualify any query-generation
change, including cold/warm request counts.

## Cassandra: partition-first exploration with visible schema

Current `cassandra_workspace.rs` requires every typed partition component, shows
clustering order, exposes generated parameterized CQL, and never scans on selection.
Keep that safety model. Studio's schema assistance and editor/result hierarchy
suggest a compact key/schema area and a collapsible query explanation; they do
not justify copying its notebook model or enabling arbitrary CQL in this explorer.

Immediate refinement: type-specific examples and inline validation for partition
values, a clear explanation for unsupported UDT/composite key types, and a narrow
schema detail disclosure for clustering columns. A successful empty partition
should say no rows matched the supplied key, rather than imply an empty table.
Results need the shared focus/selection behavior where cell inspection is useful.
Paging keeps the current partition and executed parameters even if the draft changes.
The retained-history boundary is distinct from the database's first page.

A separate CQL editor is a later capability requiring grammar, safe-mode,
completion, statement selection and native protocol qualification. It should reuse
SQL editor mechanics once those semantics are implemented, not appear as a working
tab ahead of the backend. Do not enable ALLOW FILTERING or token-range scans as
default browsing behavior. Preserve the new bounded owned schema and native routing
name budgets; UI convenience must not reload full metadata per action.

## Prioritized implementation and acceptance

1. **Results focus and inspector discoverability.** Document and Dynamo first;
   reuse one small focus/navigation helper if semantics match. Test focus isolation,
   offscreen selection, close/reopen, page replacement and preserved failed-page
   selection. Capture real app routes at 1280×760, 960×640 and 500×760 in both themes.
2. **Dynamo normal Query workflow.** Add typed optional sort conditions and advanced
   disclosure, then content-aware inspector geometry. Use reserved-name, numeric,
   binary, index-switch and empty-continuation fixtures; preserve exact API requests.
3. **Influx result modes.** Reallocate vertical space between chart and raw table;
   improve series/time labels without inventing units or executing new queries on
   mode changes. Check short-window controls and zero/nonnumeric results.
4. **Cassandra key guidance.** Add local validation/examples and schema context;
   no new round trips. Verify composite key focus order and unsupported-type copy.
5. **Redis consistency pass.** Exercise existing specialized flows using the same
   keyboard, copy, empty/error and layout standards; change only demonstrated gaps.

Implementation status after the first researched increments:

- Document and Dynamo keyboard row navigation, explicit inspector reopening,
  equal-width defaults and reset controls are implemented. Actual text-click tests
  caught selectable child labels stealing row clicks; display labels now leave
  selection to the row, while inspector text remains selectable. Focus survives
  inspector layout changes. Native P0 views were inspected at narrow/wide widths.
- Dynamo key labels now prioritize the varying sort-key value for Query results;
  summaries omit duplicate key attributes. Work happens in the bounded worker,
  keeps typed scalar precision, and retains full item JSON. The six focused
  workspace tests passed; the improved wide screenshot was inspected.
- Influx Table/Chart/Both controls and honest UTC/raw-value labeling are implemented.
  Mode switching preserves results and does not query. Native narrow Chart inspection
  caught an expanding series selector; truncation fixed it, the stronger geometry test
  passed, and `verified-influx-chart-500.png` confirms contained controls and footer.
  A dedicated ignored release workload exercises mode switching and first-after-idle.
- Cassandra cached inline validation and type-specific examples use the existing
  native binding parser. The focused test passed; inspected
  `builder-cassandra-invalid-500.png` shows the invalid UUID draft alongside preserved
  prior results with valid UUID keys and contained paging/copy controls.
- Dynamo now has a typed normal Query builder with optional sort conditions,
  generated-request disclosure, and a separate preserved advanced JSON draft.
  Aliased names and typed values preserve exact numeric precision; local validation
  checks Dynamo numeric precision/range, UTF-8 key byte limits and canonical base64.
  Eight focused tests passed before the final disabled-invalid-Apply polish and
  explicit exponent-boundary additions. Inspected `builder-dynamo-between-1280.png`
  and normal/Between/Advanced 500px captures confirm usable controls and visible
  paging. Results retain last-executed parameters while the draft changes. A separate
  ignored release workload covers normal/Between/Advanced mode switching.
- Redis consistency review completed, including corrected copy-feedback identity
  and native captures. Nine dedicated release workload functions passed five
  serial runs across 22 cases, including these new interactions. Final shared
  PR-base comparison passes 28 cases; the later logo picker has a separately
  documented accepted cost. See `../UI-PERFORMANCE.md` and the implementation
  ledger for raw artifact locations, measured scope and limits.

After each remaining implementation, run
the affected release UI workloads serially, add keyboard/mode-switch workloads,
inspect p50/p95/p99/max and first-after-idle, and retain raw artifacts. Native
60/120Hz, mixed-DPI and input-to-present evidence remain separate from CPU timings.
