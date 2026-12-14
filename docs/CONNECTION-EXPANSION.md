# Connection expansion

This is an implementation ledger, not a claim that every listed service is supported.
The target is the full TablePlus screenshot supplied on 2026-11-29. MariaDB and
SingleStore are separate product identities despite their shared tile in that screenshot.

[Dameng DM8](../tools/jdbc/README.md#dameng-dm8-preview) is an additional local
JDBC preview outside the original 24-product audit. Its live database checks are pending.

All 24 original identities now have a native connection factory, saved profile, probe and
workspace route. This means implemented access paths, not equivalent feature
coverage or live certification for every product. Several new SQL adapters expose
read-only grids and require explicit editor SQL for writes. AWS adapters now support manual credentials, named profiles and the default
provider chain with refreshable credential caching. Other cloud sign-in/renewal
work remains incomplete. Native screenshots and the initial release CPU comparisons have been
inspected. Release readiness remains under active review; the implementation
checkpoint below is not release approval.

## Release readiness — functional depth and qualification incomplete

The user expanded the active goal to include parallel research into prominent
database GUI applications and implementation of evidence-backed layout/UX
improvements across all 24 identities. See
[the production design plan](design/CONNECTOR-PRODUCTION-DESIGN-PLAN.md).
Elasticsearch query/results and JSON panes must default to equal width, with the
sidebar separate. Continue sharing actual implementation screenshots in chat.

The initial implementation goal was closed prematurely. The release-quality goal is not complete; its remaining genuine-service
qualification requires external test environments. Passing the default library suite alone does not establish readiness.
The following gates must be resolved or explicitly scoped before release:

| Gate | Current evidence / remaining work |
| --- | --- |
| Build and CI | The full design-snapshot library run had 1,089 passes, one new fixture precondition failure and 307 ignored tests; the corrected fixture passed its focused rerun without changing production limits. Final native release build and strict QA/all-target Clippy pass. Final artwork rendering passes in release mode. The browser package passes its locked wasm check. Windows/Linux native builds remain unverified. |
| Cancellation and recovery | Shared HTTP interruption, cloud-job cleanup, Mongo task ownership, UI races/reconnect and JDBC queued cancellation are fixed with focused tests. SQL Server and Mongo/Dynamo real-server checks pass. Shared MySQL/SingleStore bounded fallback and Influx cancellation passed targeted validation. Seven actual MySQL withheld-response paths and healthy session reuse passed; cancellation deadlines are per phase. |
| Response correctness and memory | SQL Server header/affected-row accounting, libSQL closure validation, DuckDB paging/script bounds and SingleStore first-use string mode are fixed. Cloud catalog/cursor retention and Cassandra native schema retention are bounded. Cassandra live cap rejection and typed partition reads pass; cold metadata exchanges decreased from 11 to 7, with one separate bounded catalog exchange. |
| Package contents and execution | Final ARM64 production bundle rebuilt from the verified executable; all artwork notices match source. Disposable sample-query tours pass before and after local ad-hoc signing, all 41 nested Mach-O components verify, and bundled Java JIT runs. Earlier Oracle/Vertica packaged driver framing checks are retained separately. Developer ID signing/notarization and Windows/Linux packaging remain unverified. Final evidence: `target/connection-logo-review/package/`. |
| Usability and responsiveness | Final native light/dark connection captures and all-24 artwork sheets reviewed. Equal-width document layouts, compact scrolling and specialized interactions have retained screenshot/workload evidence. Final 28 shared PR-base CPU cases pass (largest p95 +6.46%); the wider logo picker has a documented accepted +0.00525 ms p95 regression (+11.14%). First-use/tails and rejected experiments are retained. Native presentation timing remains unmeasured. |
| Driver acceptance | Genuine disposable local-engine evidence now includes Greenplum 7.1. Six products still lack genuine service qualification: BigQuery, Snowflake, Athena, Cloudflare D1, Redshift and licensed Vertica. Greenplum remains Preview pending broader compatibility checks; genuine 7.1 functional and focused TLS evidence is recorded. Emulators and protocol fixtures are not represented as genuine-service certification. |

Release work must preserve the existing exchange budgets and safety requirements.
No automatic publication, tag creation or release upload is authorized by this
readiness goal.

## Functional-depth correction

The user clarified that fleshing out every connector includes editing, safe writes,
management and authentication workflows, not merely access/read coverage. The
previous external-only blocker assessment was too narrow: missing provider test
environments do not prevent implementing these capabilities. Existing read-only
limits describe unfinished work, not the desired final product scope.

The user explicitly requested a new persistent goal after the earlier goal was
cleared. That full-scope goal is now active and work continues autonomously.
No publication is authorized. Earlier package/readiness evidence applies to the read-oriented
checkpoint and does not certify the new mutation work below.

The first parallel implementation slices are:

| Owner / slice | Required deliverable | Acceptance evidence |
| --- | --- | --- |
| Document stack | MongoDB and Elasticsearch create/edit/delete with staged JSON, immutable IDs, conflict handling, protected mode and explicit reconciliation after uncertain writes | Actual fixture CRUD/conflict/cancel/recovery, exact types/numbers, native wide/narrow screenshots, relevant CPU/protocol checks |
| DynamoDB stack | Typed item create/patch/delete, immutable keys, strong base-item load, conditional changes, clear limits of delete concurrency protection | DynamoDB Local create/conflict/patch/delete, projected-index safety, no automatic replay, actual native review states |
| SQL editing | DuckDB shared reviewed grid insert/update/delete with authoritative keys/schema, generated-field handling, atomic rollback and typed readback | Genuine embedded-engine defaults/conflicts/rollback/cancel/readback; existing shared review UI exercised |
| Integration | Consistent action placement, save/error/unknown/conflict wording and capability wiring; next-family implementation planning | Review complete workflows rather than backend-only endpoints; honest per-operation feature matrix |

### Remaining implementation scope by family

These are backlog items to implement and verify, not reasons to stop at the current
read-only boundary. A feature may be inapplicable because of actual engine semantics;
that needs a concrete documented workflow alternative, not a generic closed flag.

- Shared SQL: staged row editing, insert/delete, actual schema/index/constraint
  inspection and appropriate management, CSV import/full-table export and reliable
  readback across DuckDB, SQL Server, SingleStore, PostgreSQL-compatible engines,
  HTTP SQL engines, warehouses and JDBC engines. Reuse established SQL controls.
- Documents/search: complete mutation review and conflicts first, then collection/
  index inspection/management and purposeful query/aggregation/API workflows.
- DynamoDB: item mutations first, then table/index metadata and management workflows
  appropriate to the service, without silently performing scans.
- Cassandra: retain the partition explorer and add explicit CQL execution, mutation
  review, schema/index inspection and appropriate management with honest consistency
  and conditional-write semantics.
- InfluxDB: keep version-specific exploration and add query/write/delete workflows
  appropriate to each protocol, with visible time-range/measurement scope.
- Authentication: provider-appropriate credential discovery/sign-in and renewal,
  including temporary AWS credentials, rather than relying solely on manual token
  replacement. Implement bounded background refresh with clear expired-session
  recovery and no replay of uncertain writes.
- Existing PostgreSQL/MySQL/MariaDB/SQLite/Redis workflows remain the integration
  reference and must retain their current safety, responsiveness and capabilities.

Genuine cloud/licensed-service qualification remains an independent gate. Local
Docker/native engines and exact protocol fixtures support ongoing implementation;
they are not substitutes for final provider qualification. Do not describe this
expanded scope as complete based on the older read-oriented package checkpoint.

## Current access coverage

Latest qualification corrections (the older checkpoint rows below retain some
historical follow-ups):

- D1 Test → Open → first browse now excludes the protected `_cf_*` namespace
  before catalog limiting. A SQLite-authorizer HTTP fixture reproduces the original
  HTTP 400 and verifies the fixed open path with user tables and with an empty
  user catalog. Fifteen service-SQL tests pass; three live tests remain ignored.
  The development QA executable has been rebuilt. This is protocol-fixture
  evidence, not a successful connection to the user's Cloudflare account.
- SQL Server reviewed-index cancellation now passes on the disposable server
  after the vendored Tiberius Attention parser correction. The original Idle,
  rollback and released-lock assertions remain intact. Ordinary execution has
  no additional exchanges. Broader WAN/outage qualification remains open; see
  `design/SQLSERVER-INDEX-MANAGEMENT.md` and `../vendor/tiberius/RUSTABLE-PATCH.md`.
- Create-table and CSV-preview native spacing corrections have been inspected.
  The shared release CPU comparison against `8aa131a` is running with identical
  CSV fixtures; it is not yet a pass. See `design/CSV-PREVIEW-LAYOUT.md` and
  `design/DUCKDB-SCHEMA-CHANGES.md` for captures and functional evidence.
- DynamoDB full typed JSONL import/export now has disposable DynamoDB Local
  round-trip evidence, including 1,005 items, duplicate rejection, pagination,
  exact numeric/binary values and recreated-table refusal. AWS service
  qualification and the latest transfer UI CPU gate remain open. See
  `design/DYNAMODB-DATA-TRANSFER.md` for identity guarantees and limitations.
- MongoDB secondary-index management has genuine MongoDB 8 and native visual
  evidence. Time-series name-bound mode is explicit and separately acknowledged;
  it is not represented as UUID protection. The final combined document UI
  CPU gate remains open; see `design/DOCUMENT-MANAGEMENT-VISUAL-AUDIT.md`.

| Connections | Implemented workspace | Important boundaries |
| --- | --- | --- |
| PostgreSQL, MySQL, MariaDB, SQLite, Redis | Existing SQL/editing or Redis workspace | Existing capability limits remain; see the historical driver audit and Redis documentation. |
| Redshift, CockroachDB, Greenplum | Shared SQL, catalog, table paging/filtering/sorting, explicit transactions | Read-only grids; product-specific live-server verification is separate from PostgreSQL-protocol fixture checks. |
| SingleStore | Shared SQL/scripts, catalog, database selection, browse/filter/sort, explicit transactions | Dedicated adapter; conservative client Safe mode; no reviewed grid edits/import/full-table export. |
| SQL Server | Shared T-SQL/GO, catalog/browse, explicit transactions, reviewed grid writes, full streaming CSV/JSON/SQL INSERT export, on-demand index/trigger inspectors | Native TLS, exact conflicts/atomic rollback/cancellation and export live checks pass. CSV atomicity, expanded temporal/collation conversions and actual native import/readback now pass; review caption and retained narrow auto widths are visual follow-ups. Reviewed nonclustered index create/drop now passes real rollback/schema-race/reader tests; native/cancellation/latency qualification remains open. Column/schema mutation, DDL bundles and integrated authentication remain incomplete. |
| DuckDB | Embedded SQL/scripts, catalog/browse, reviewed grid writes, full exports, CSV import, index editing and native column ALTER | Actual engine and native review/save checks pass for these workflows. New reviewed CreateTable/DropColumn source is registered but awaiting first shared compile/qualification. External access defaults off. |
| ClickHouse, libSQL, Cloudflare D1 | Shared SQL and table browsing through service APIs | One statement per request; no cross-request transactions or reviewed grid edits. |
| BigQuery, Snowflake, Athena | Shared SQL with asynchronous job handling and execution notes | Supplied cloud credentials/tokens; no automatic sign-in refresh or explicit transactions. Some table filters/sorts require editor SQL. |
| Oracle, Vertica | Shared SQL, catalog, table paging/filtering/sorting using bundled JDBC runtime | One statement at a time; no procedural blocks, explicit transaction sessions or reviewed grid edits. |
| MongoDB, Elasticsearch | Browser, structured queries, JSON inspection, conditional document mutations, reviewed collection/index creation and on-demand metadata | Real fixture mutation/conflict and resource creation/readback checks pass; actual native resource screenshots inspected. Mongo secondary-index builder is newly registered and pending verification. Large-document focused editing has scoped CPU evidence; final combined release qualification remains open. |
| DynamoDB | Typed queries/Scan, paging, reviewed item mutations, table creation/deletion, capacity/protection, GSI/LSI management and TTL | Manual/profile/default-chain renewal and bounded credential_process implemented. Extended Local lifecycle and native management views pass; equivalent CPU median p95 increases at most4.94%. Full export/import and further administration remain in scope. Delete cannot detect concurrently added unknown attributes without an application revision contract. |
| InfluxDB | Version-specific measurement/time-range explorer, generated queries, chart, table and CSV | Read-only generated InfluxQL/Flux/SQL; arbitrary Flux is not executed. |
| Cassandra | Partition-key browser, generated CQL preview and opaque paging | Complete partition keys required; no arbitrary CQL, automatic scans or ALLOW FILTERING. |

Loaded SQL result export uses the existing shared workspace. Full-table streaming
export, schema editing, index/trigger inspection and reviewed data changes remain
explicitly gated where a new adapter does not implement them. An unavailable
metadata view does not report that a table has no indexes or triggers.

TablePlus import retains its existing PostgreSQL/MySQL/MariaDB/SQLite/Redis format
coverage. Other engines can be created manually; import errors distinguish this
format limitation from availability of the corresponding Rustable connector.

## Embedded DuckDB

DuckDB is compiled into the application. Connections open an existing file or an
explicit `:memory:` session; a mistyped file path does not create a new database.
External file/network access defaults off, extension autoinstall is disabled, and
the engine configuration is locked after connection setup. Results stream through
bounded Arrow conversion into the shared disk-backed result store. Reviewed grid
writes, CSV import, full exports, index editing and column ALTER now reuse the
shared SQL controls; see the current capability table and linked design evidence.

Safe mode accepts a SELECT inside a real engine read-only transaction and refuses
to enter an existing explicit transaction. It rolls back its own transaction after
reading the result. The bundled Rust binding's `is_autocommit()` implementation is
a constant-true stub, so Rustable tracks successful parsed BEGIN/COMMIT/ROLLBACK
commands itself and conservatively marks errors inside explicit transactions as
failed until recovery. No database network exchanges apply to this embedded path.

Three native engine tests passed: schema/empty-result/decimal/null handling and
explicit rollback, hidden sequence mutation rejection plus 10,001-row disk spill,
and interrupt cancellation with subsequent connection recovery. A combined library
run exposed the transaction-state issue before it was corrected; the focused tests
then passed. JDBC runtime staging and its five packaging-helper tests also passed;
Local ad-hoc hardened signing and private runtime execution were verified in the later packaging review. Developer ID signing and notarized distribution remain unverified.

## Architecture

`connector_catalog::Connector` identifies 25 products independently of wire protocols.
`connector_picker::Picker` takes availability from the actual connection factory:
unsupported products can be inspected, but Create stays disabled with a specific reason.
Search recognizes familiar aliases (Turso, Atlas, Azure SQL, MemSQL). Product identities
must survive saving, reopening, imports and window titles; never relabel a warehouse as
PostgreSQL merely because its connection uses a PostgreSQL wire driver.

Keep relational and analytical products on the shared SQL editor and result grid.
Reuse syntax/toolbar/result conventions for CQL, while respecting partition semantics.
Document stores need a collection/index browser, structured filters and JSON inspection.
DynamoDB needs explicit keys and paginated item queries: a full-table scan must be deliberate.
Redis keeps its existing purpose-built workspace. InfluxDB needs explicit query language
and time range; its server versions do not share one interchangeable query protocol.

Authentication belongs to each service: local files, user/password, token, cloud identity,
and MongoDB URI are distinct forms. Persist non-secret settings only. Use the credential
store for secrets, validate HTTPS/server identity and do all network and file IO off-thread.
Avoid arbitrary URL credential leakage, unbounded HTTP bodies, hidden query replays and
claims of transactional support when an HTTP endpoint cannot preserve a session.

## Starting inventory

At baseline `8aa131a7e7de2702ad48641bf4189a536cb726df`, actual profile and workspace
integration exists for PostgreSQL, MySQL, MariaDB, SQLite and Redis. The catalog and
picker are new reusable modules; registering them is separate from enabling a driver.

| Product | Intended workspace | Baseline / next integration |
| --- | --- | --- |
| PostgreSQL | Shared SQL | Existing native driver; preserve one-exchange targets |
| MySQL | Shared SQL | Existing native driver |
| MariaDB | Shared SQL | Existing native driver |
| SQLite | Shared SQL | Existing embedded driver |
| Redis | Keys and command editor | Existing specialized workspace |
| ClickHouse | Shared SQL | HTTP driver and catalog integration |
| libSQL | Shared SQL | Remote HTTP protocol, explicit session constraints |
| Cloudflare D1 | Shared SQL | Account/database identity and scoped API token |
| Elasticsearch | Documents and JSON query | Index list, bounded search and document inspector |
| MongoDB | Documents and structured filter | Collection list, BSON handling and bounded find |
| SingleStore | Shared SQL | MySQL transport with product-specific capabilities |
| CockroachDB | Shared SQL | PostgreSQL transport; audit catalog/edit assumptions |
| Amazon Redshift | Shared SQL | PostgreSQL transport; warehouse catalog adaptation |
| Greenplum | Shared SQL | PostgreSQL transport; version/capability adaptation |
| Microsoft SQL Server | Shared SQL | TDS driver, dialect and authentication integration |
| DuckDB | Shared SQL | Embedded driver, local file lifecycle |
| Cassandra | CQL and partitioned tables | Native driver and partition-aware browser |
| BigQuery | Shared SQL | Google identity, job lifecycle, costs and paging |
| DynamoDB | Keys and items | AWS signing, explicit query versus scan, continuation keys |
| Amazon Athena | Shared SQL | AWS signing, workgroup/output settings, asynchronous jobs |
| InfluxDB | Time series and queries | Explicit version/language capabilities |
| Snowflake | Shared SQL | Account/role/warehouse authentication and job lifecycle |
| Oracle | Shared SQL | Driver/runtime distribution and service authentication |
| Vertica | Shared SQL | Driver/protocol and catalog compatibility investigation |

## Validation ledger

The integrated native library suite passed 1,006 tests with 282 explicitly ignored
fixture/benchmark tests after fixing DuckDB transaction-state tracking and a probe
test helper that copied rather than shared cancellation. Raw output is retained in
`target/connection-expansion/driver-checks/library-tests.log`. Packaging-helper tests
passed five cases; the managed JDBC build passed three Java tests and staged its
runtime successfully. Driver class loading was checked using the private runtime
against a closed loopback port, not a live Oracle/Vertica database.

Subsequent focused checks passed 47 SQL-related tests (54 opt-in tests ignored),
including ClickHouse and Snowflake statement-boundary cases. Their dedicated
scanners account for product-specific escaping, comments and literal forms;
cursor execution must not treat SQL-looking text within a literal as a statement.
The recursive function-safety checks passed two focused cases. The updated JDBC
package passed four Java tests, including one-time Vertica string-mode setup.
The wasm32 library check passed; the new network drivers remain desktop-only.

The final native visual pass inspected wide/dark and narrow/light connection forms,
all 24 picker entries, MongoDB/Elasticsearch authentication variants, and populated,
empty and error states for the specialized explorers. Fixes included a bounded
Cassandra footer, an atomic page-size label, readable GiB annotation alongside
BigQuery's exact-byte budget, settled picker animation in the capture harness, and
bounded expanded JDBC runtime path controls. Representative corrected artifacts
include `final-cassandra-500.png`, `final-influx-500.png`,
`final-form-bigquery-760.png` under `target/connection-expansion-review`.
These are real native rendering captures at 2× scale, not input-to-present timing
measurements. Mixed-DPI displays, monitor reconnect and snapping are untested.

The existing PostgreSQL editor WAN spooling threshold also fails on the unchanged
base: 75.5 ms versus a 45.7 ms reference (29.8 ms overhead, above the unchanged
25 ms limit). Candidate repeats showed similar overhead. Ordinary editor and browse
paths passed their delayed-network checks. Keep this existing spooling issue visible;
it is not evidence that the entire latency suite passed. Base and candidate logs are
retained together under `target/connection-expansion/driver-checks`.

Catalog/picker and document workspace source has been integrated. `cargo check --lib`
and the focused document workspace test passed during the first integration wave.
That test exercised both document engines at 500/760/1280 points with populated,
empty and error states (18 combinations), including retained drafts and visible actions.
Native document screenshots were inspected at 2× scale: Elasticsearch dark 1280,
MongoDB light 760, Elasticsearch error dark 500 and MongoDB empty light 1280.
Artifacts are in `target/connection-expansion-review`. Review identified a partial
last table row and a misleading empty-result message following an error; both were
corrected. Picker captures also exposed a mid-animation capture, so QA now uses a
deterministic clock and waits 20 frames. Updated light/dark captures show the settled picker correctly.
Release CPU measurements are recorded below, and no live cloud-service validation has
been claimed. The new ignored `document_workspace_frame_benchmark` and
`dynamodb_workspace_frame_benchmark` cover 500/760/1280 widths, first use,
selection changes and first interaction after a simulated idle period.
New UI workloads should include narrow/wide, light/dark, filtering, empty state, unavailable
selection, first use and after idle. Compare unchanged workloads against the baseline on
the same machine; measure new scenarios separately if no baseline equivalent exists.

Driver acceptance needs real disposable fixtures where available, bounded results,
empty-result metadata, cancellation, errors and safe mode. Cloud credentials are not
available by assumption; local protocol fixtures can verify serialization and paging
without claiming live service certification. Keep product-specific limitations visible.

## InfluxDB transport and scope

InfluxDB uses an explicit version selector: v1 InfluxQL, v2 Flux, or v3 SQL HTTP
API. The time-series explorer generates read-only measurement/time-range queries;
it does not execute arbitrary Flux (which can write or make external requests).
Identifiers and literals are escaped for each grammar, including Flux `${...}`
interpolation, and timestamps are parsed as RFC3339 before interpolation. v2's
measurement catalog is explicitly scoped to the last 30 days. A token/password is
stored separately from non-secret settings. TLS verification remains enabled.

A catalog refresh is one HTTP request. Each query is one HTTP request with no
preflight ping, metadata call, preparation, cleanup or retry. Connection creation
only configures the client; the first catalog request establishes network identity.
Responses are limited to 16 MiB and 1,000 displayed rows, 128 columns and 16 numeric
chart series. Flux's `limit` applies per table; the client also caps the combined
response, so this is not advertised as a global server row limit. Requests have a
30-second timeout; cancellation is cooperative and an already dispatched read can
finish until that deadline. Result parsing, CSV generation and series grouping run
on a bounded worker. Lines group string tag values to avoid combining distinct
series; string fields can produce additional groups. Charts represent loaded points,
not a server-side aggregate or the entirety of a truncated range.

References: [InfluxDB 2 query API](https://docs.influxdata.com/influxdb/v2/query-data/execute-queries/influx-api/),
[annotated CSV](https://docs.influxdata.com/influxdb/v2/reference/syntax/annotated-csv/),
[Flux string syntax](https://docs.influxdata.com/flux/v0/spec/lexical-elements/),
[InfluxDB 3 API](https://docs.influxdata.com/influxdb3/core/api/query-data/).
Native fixture scenes `influx`, `influx-empty` and `influx-error` use the same
`RUSTABLE_DOCUMENT_CAPTURE` harness. Focused parser/escaping, UI-state and release
CPU benchmark workloads are present. Three parser/escaping tests and nine UI-state
combinations passed (four focused tests). Native populated views at 500/760/1280
points plus empty/error states were inspected at 2× scale. Narrow UTC fields align
on separate rows; errors do not imply a successful empty result. Release CPU
measurements are recorded below. Pinned disposable InfluxDB 1.13.2, 2.10.1 and 3.12.3 Core now pass real catalog, two-tag numeric-series query, empty-window and predispatch cancellation checks; v2 also rejects an invalid token. Local plaintext fixture coverage does not establish TLS coverage.

## Cassandra partition explorer

Cassandra uses the native Scylla Rust driver's Cassandra-compatible CQL protocol.
The initial explorer requires the complete partition key, binds typed values and
never inserts `ALLOW FILTERING` or automatically scans a table. CQL preview shows
the generated read. Composite/collection partition-key values and uncommon scalar
types are explicitly unavailable until their input validation is implemented.
Opaque server continuation tokens retain the executed table/keys; navigation does
not apply newly edited key inputs. Pages request 100 rows with a 100-page history.

The session fetches metadata scoped to the chosen keyspace and reuses that snapshot
for the initial table list and key types. Native startup includes topology/schema
and connection establishment; its precise exchange count has not been measured.
Explicit schema refresh uses the driver's metadata refresh and clears prepared
statements. A first query shape prepares then executes; later executions and pages
reuse a bounded 64-entry prepared cache and call `execute_single_page`, without a
ping or separate schema round trip. Driver retries are disabled. The first prepare
is needed for typed binding/routing and remains cached; no delayed-network Cassandra
measurement is claimed before a disposable fixture is available.

TLS uses an explicit ring provider and verifies the chain and each discovered node's
IP SAN, as required by the driver. A custom CA replaces the public root store; there
is no verification bypass. The UI must explain the IP SAN requirement. Credentials
remain outside serialized settings. Schema and result operations run on a dedicated
bounded worker, with 30-second client deadlines. Decoded result pages above 16 MiB,
1,000 rows or 128 columns are rejected; the native driver must receive the protocol
frame before this response-size check. Queries use one connection per host.

References: [native driver](https://docs.rs/scylla/1.10.0/scylla/),
[TLS identity verification](https://rust-driver.docs.scylladb.com/v1.10.0/connecting/tls.html),
[single-page APIs](https://docs.rs/scylla/1.10.0/scylla/client/session/struct.Session.html).

Cassandra focused validation passed two tests: generated identifier/binding/type
checks and nine narrow/wide populated/empty/error UI combinations. Native fixture
scenes are `cassandra`, `cassandra-empty` and `cassandra-error`. The ignored
`cassandra_workspace_frame_benchmark` exercises first use and a key-input change
after idle. Native populated screenshots at 500/760/1280 points and empty/error
states were inspected at 2× scale. Review fixed footer clipping and narrow helper
text wrapping; the complete result card now stays within the viewport. Release
measurements are recorded below.

Explorer table cells use preformatted 512-character previews. Hover reveals full
values up to 4 KiB; larger values retain the bounded preview to prevent multi-MiB
text layout on pointer movement. Copy CSV retains complete loaded values. This is
an intentional UI bound, separate from each transport's response-size limit.

## Conservative function safety for JDBC and cloud SQL

Oracle/Vertica, BigQuery, Snowflake and Athena now share recursive AST validation
for Safe mode. It permits an explicit conservative list of unquoted, unqualified
read-only built-ins. The traversal checks nested subqueries/CTEs and rejects
unknown/quoted/qualified calls, dynamic or table-valued calls, nested writes,
SELECT INTO, sequence advancement and explicit row locks. Existing engine-specific
statement restrictions remain in place. Rejected legitimate functions require
Safe mode off until reviewed. Validation adds zero network exchanges and does not
change the normal query submission/polling/result path.

This is a deliberate usability restriction: Oracle [autonomous
transactions](https://docs.oracle.com/en/database/oracle/oracle-database/19/lnpls/autonomous-transactions.html)
do not inherit the caller's transaction properties, so a SELECT-invoked function
can commit a write despite a caller READ ONLY transaction. BigQuery [remote
functions](https://docs.cloud.google.com/bigquery/docs/remote-functions) make external
HTTP calls and can repeat requests even after successful responses. Snowflake
[external function guidance](https://docs.snowflake.com/en/sql-reference/external-functions-best-practices)
explicitly describes external state changes and says their absence cannot be
enforced by Snowflake. A SELECT-only top-level check is insufficient for these
explicit calls.

This guard is not a complete security boundary: it cannot inspect functions hidden
in server-defined views or policies, and privileged server objects may perform
work not visible in submitted SQL. Database privileges remain essential. No live
cloud/JDBC sandbox guarantee is claimed. Focused tests exercise builtin queries,
nested and qualified functions, table functions and explicit locks; final test
results are recorded separately by the integration run.

## Bounded MySQL-family cancellation

The shared MySQL/MariaDB/SingleStore helper now retains an opaque shutdown-only
handle for the underlying TCP socket, including TLS. Control sockets register
before TLS/authentication; failed control setup/KILL closes control first, then
primary. A cancellation-only two-second watchdog also stops progress-trickling
handshakes that evade a per-read timeout. Completion and KILL dispatch share a
gate; both workers join before the primary is reused or dropped. The control
connection uses the established peer, preserving TLS hostname/CA and SSH routing.
Rustable explicitly disables automatic Unix-socket fallback. Aborted sessions
require reconnection and report uncertain submitted writes; there is no replay.
Healthy operations retain their request count and do not start a control socket
or deadline worker.

Local protocol tests passed stalled handshakes, overall deadline under trickling
bytes, and completion racing control setup without a late KILL or primary abort.
Actual MySQL rejected-control authentication returned in 21.84 ms with a 120-second
primary read timeout; the in-progress transaction was discarded without replay.
The existing first-write cancellation test passed rollback and same-session reuse.
Trusted TLS (MySQL 8.4.13/TLS_AES_256_GCM_SHA384), wrong CA, wrong hostname and
plaintext rejection passed. Failed control authentication over TLS returned in
20.29 ms; SingleStore 9.0.9 returned in 4.94 ms. The server can still finish the
current computation before discarding an open transaction: the SingleStore test
verified rollback after its SLEEP completed, not immediate server interruption.
Its session/catalog/browse/Safe/explicit rollback/error-reuse smoke also passed.

Serial 30 ms RTT SingleStore timing retained exact cold/warm COM_QUERY counts
2/1. Seven measured pairs after two warmups gave p50 80.5/39.7 ms and p95
87.0/43.2 ms; the first-ever pair was 112.3/43.6 ms. The initial extra exchange
establishes SQL mode before parsing; catalog-first startup and known-mode queries
have no additional exchange. This is the measured correctness cost rather than a
comparison with an equivalent unsafe guessed-mode baseline. No competing builds
or benchmarks ran. All owned containers/networks were removed and raw logs are
under `target/connection-expansion/driver-checks/release-review/`.

The TLS fixture uncovered an actual dependency-graph panic: implicit rustls
provider selection failed when two providers were enabled. The vendored MySQL
adapter now explicitly selects its configured provider for configuration,
certificate verification and URL cipher validation, without global installation
or weakening identity checks. The successful TLS checks above used that fix.

Snowflake uses its own editor/scanner dialect: backslash escapes in singlequoted
strings, doubled quotes in quoted identifiers, literal `$$` strings and Snowflake
line comments remain intact when choosing the statement at the cursor. Parsing,
completion and formatting use `SnowflakeDialect`. See [Snowflake string
constants](https://docs.snowflake.com/en/sql-reference/data-types-text) and
[identifier requirements](https://docs.snowflake.com/en/sql-reference/identifiers-syntax).
Vertica pins standard-conforming strings once at JDBC connection setup to align
server parsing with the editor. This adds a single startup SET operation, no warm
query overhead; live WAN startup measurement remains unavailable.


## Native design and release CPU review (2026-11-29)

Native captures in `target/connection-expansion-review` cover all new connection
families, light/dark forms at 760/1280 logical points, and specialized explorer
populated/empty/error views down to 500 points at 2× scale. Actual image review
fixed Cassandra footer clipping, DynamoDB narrow key/units layout, misleading error
empty states, and expanded JDBC runtime fields pushing Connect offscreen. JDBC
paths now reuse the shared bounded Browse control. BigQuery retains exact integer
billing bytes and also displays a readable binary unit. The picker uses a settled
animation capture. Connection fields and explorer surfaces retain shared typography,
semantic theme colors, table headers, paging and temporary copy confirmation.

Release comparison against `8aa131a7e7de2702ad48641bf4189a536cb726df` passed all
24 metrics across five alternating base/candidate pairs on Apple M4 Max,
macOS 27.2.1 arm64, mise Rust 1.99.1. The candidate is the recorded working tree.
Raw environment, fixtures, samples and comparison are retained in
`target/connection-expansion-ui-performance`. This covers grid scrolling/layout,
workspace selection, sidebar catalogs, query result layouts and editor history.
Largest p95 increase was 4.5% (empty editor results, 0.0361 → 0.0377 ms); all
metrics stayed below the 10% regression gate without threshold changes.

New explorer workloads used the same optimized executable in five serial runs,
500/760/1280 × 760 logical viewports at default headless scale (1×). Documents and
DynamoDB use 20 warmup/160 measured frames; Cassandra and Influx use 20/180.
They exercise selection or draft input after a synthetic 30-second idle jump.
There is no equivalent baseline explorer, so these are absolute measurements,
not comparative passes. The ranges below span the three widths and report medians
of per-run measurements; full p50/p95/p99/max and first/idle samples are retained.

| Explorer | p50 CPU ms | p95 CPU ms | p99 CPU ms | Median maximum ms | First frame ms | After idle ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Documents | 0.051–0.067 | 0.060–0.077 | 0.085–0.100 | 0.098–0.109 | 0.720–1.040 | 0.053–0.073 |
| DynamoDB | 0.053–0.070 | 0.061–0.079 | 0.088–0.101 | 0.091–0.109 | 0.669–1.018 | 0.052–0.071 |
| Cassandra | 0.064–0.072 | 0.070–0.075 | 0.073–0.080 | 0.074–0.081 | 0.380–0.681 | 0.067–0.075 |
| InfluxDB chart/table | 0.123–0.134 | 0.129–0.144 | 0.134–0.146 | 0.138–0.147 | 0.535–0.961 | 0.125–0.142 |

These measurements cover CPU layout/tessellation only. Native frame intervals,
input-to-present timing, 60/120 Hz, mixed-DPI displays, monitor disconnect/reconnect,
and macOS snapping/tiling were not measured. Native screenshots establish layout,
not presentation latency or FPS. No network work occurs in these fixtures.

### New dialect delimiter-input measurement

Oracle, BigQuery and Snowflake delimiter pairing now reuse their byte scanners
with a no-op range sink. The guard allocates neither tokens nor statement ranges;
Oracle alternative-quote delimiters use a stack UTF-8 buffer. Unfinished line
comments and literals suppress automatic pairing. GoogleSQL raw literals now
consume a backslash plus following character when finding their closing quote:
raw changes decoding, not quote termination, as specified by [Google's
lexer](https://github.com/google/googlesql/blob/master/googlesql/parser/googlesql.tm).

Focused SQL tests passed 50 tests (54 ignored). A matching serial input-guard
workload compared the exact previous Tokenizer implementation with actual updated
scanner modules in the same optimized harness (`rustc -O -C lto=fat`, existing
release sqlparser dependency). This is a comparison against the pre-refactor new
feature, not the PR base, which did not support these dialects. Apple M4 Max,
48 GiB host RAM, macOS 27.2.1 (26B131), Rust 1.99.1. Each scenario used 12 warmups
and 120 measured samples, plus first-use and 12 samples after 20 ms idle. Fixtures
were approximately 64/256 KiB scripts ending in code or unfinished comments.
No competing build or database fixture ran during timings. This measures guard
CPU time only: no viewport/scale applies, and input-to-display latency is unmeasured.

For 256 KiB scripts ending in code, p95/p99 milliseconds before → after:

| Dialect | p95 | p99 |
| --- | --- | --- |
| Oracle | 3.0331 → 0.6107 | 3.2752 → 0.7082 |
| BigQuery | 2.2008 → 0.4128 | 2.3375 → 0.4907 |
| Snowflake | 2.4302 → 0.4671 | 2.6011 → 0.4672 |

All 72 raw reports, including p50/max/first-use/after-idle, are retained under
`target/connection-expansion-ui-performance/dialect-pairing/results.jsonl`, with
the standalone source harness alongside. The matching opt-in workload remains
in `src/editor/pairing_benchmark.rs` for future release-mode runs.


Influx live checks exposed two transport assumptions that were corrected before
completion. v2 requests now explicitly ask for `datatype`, `group` and `default`
annotations through the [JSON query dialect](https://docs.influxdata.com/influxdb/v2/api/query/),
so numeric chart series retain their types and tags. v3 Core 3.12.3 rejects an
`Accept: application/jsonl` request header despite the API reference listing it;
using the documented [body `format=jsonl` parameter](https://docs.influxdata.com/influxdb3/core/query-data/execute-queries/influxdb-v3-api/)
returns the requested JSONL successfully. Both fixes retain one HTTP exchange per
catalog/query and all response/time bounds. Original failures and passing reruns,
server logs and image digests are retained in `target/connection-expansion/connector-live`.
The v1 non-root image needs tmpfs UID/GID 1500; fixture ownership is explicit.


Cassandra 5.0.9 passed the actual native-driver smoke fixture: cluster startup,
scoped table/key metadata, a complete composite partition with an injection-shaped
text value bound literally, 100+1 cursor paging, adjacent-partition isolation,
empty results retaining columns, and predispatch cancellation. The fixture uses
explicit local plaintext; TLS-positive and wrong-IP SAN integration checks remain
unrun. All four Cassandra/Influx containers and their owned network were removed
after validation. No user database or external cloud credentials were used.

The saved release benchmark executable is the measured UI snapshot before the
subsequent Influx transport-only fixes. Those fixes do not change rendering or
benchmark fixtures; their focused/native checks used the rebuilt debug executable.

## SingleStore live verification — 2026-11-29

The opt-in fixture on loopback 43321 passed against SingleStore 9.0.9, official
development image 0.2.62. Verified actual password authentication, session suffix,
empty headers, affected counts, catalog, table browsing/definitions, safe-mode
refusal, explicit rollback, SQL-mode updates and error recovery. The server
silently omits NO_BACKSLASH_ESCAPES; the adapter correctly reflects its actual
ANSI_QUOTES,STRICT_ALL_TABLES response. The test expectation was corrected to
check authoritative metadata rather than impose MySQL behavior.

Initial image 0.2.90 failed before SQL startup because this Docker CPU emulation
does not support x86-64-v3. The fixture was pinned to the pre-AlmaLinux 10 image
0.2.62; no host/tool configuration changed. Logs, both image digests and initial
failure remain under `target/connection-expansion/driver-checks/singlestore/`.
Own container and network were removed after the successful run. TLS/SSH,
production distributed behavior and other SingleStore versions remain unverified;
this emulated functional smoke test is not a performance benchmark.

### Native MongoDB and Oracle verification

MongoDB 8.0.38 actual-server smoke passed: connect/authentication, collection
catalog, bounded find/paging, exact Decimal128, Unicode/null values, empty results,
invalid-filter recovery, wrong credentials and pre-cancellation. Native ARM image
pinned to `sha256:7dac4ca4cb659c3b2a265550a04be7d7a3bec739bb41d83f596b018849e2ed54`.

Oracle Free 23.26.4 native ARM smoke passed connect/catalog/browse/filter, exact
NUMBER decimals, Unicode/null/empty metadata, DATE/TIMESTAMP/TIMESTAMPTZ, RAW/BLOB/
CLOB, Safe mode write/function denial, explicit unsafe write/delete and recovery
after server errors. The real driver exposed ORA-17004 for proprietary timestamp
with zone types routed through `getCharacterStream`; the bridge now uses
`getString` for Oracle TIMESTAMPTZ/TIMESTAMPLTZ codes, preserving the zone value.
The staged bridge/runtime was rebuilt and the smoke passed after this fix. An
initial fixture jar-name assumption and an overly strict zero-padded timezone
assertion were also corrected; all failures remain in the logs.

Oracle TCPS verification passed with an isolated generated localhost certificate:
an actual query succeeded with its private truststore, wrong hostname failed with
ORA-17965, and default trust rejected the certificate with a PKIX path failure.
The first TLS setup had no PDB service registration; using local IPC registration
resolved it without changing client verification. Oracle image digest is
`sha256:80a93426507ad712f6920949aebbfdb6e651832bc17631c6e49a864651d6cc6b`.

Both fixtures ran sequentially on loopback with four GiB/two CPU caps and were
removed afterward. These tests establish these actual driver paths and Oracle
TLS identity checks, not Oracle WAN latency, live query cancellation or Vertica
compatibility. Logs are under
`target/connection-expansion/connector-live/mongodb-oracle`.

## ClickHouse and CockroachDB native checks — 2026-11-29

ClickHouse 25.8.12.129 (official ARM image) passed actual HTTP JSONCompact,
empty-result metadata, exact Decimal text, catalog/definition/browse, server
readonly write rejection and resource-overflow failure/recovery. Decimal and
64-bit integer JSON output is explicitly quoted to prevent precision loss.

CockroachDB 25.4.21 (official ARM image) exposed a release-blocking safety defect:
SET LOCAL transaction_read_only did not protect the next extended-protocol
statement. The initial failed test is retained. The corrected adapter owns
BEGIN READ ONLY, bound query and ROLLBACK in one Sync group for idle Safe mode;
it rejects Safe mode inside user transactions and performs error-only rollback
when the server skips the suffix. Actual write rejection, error recovery,
Safe-mode-off reuse, explicit rollback, catalog and browsing now pass.

Actual CockroachDB protocol counting confirms one healthy editor/catalog/browse
exchange. With 15 ms simulated delay per direction, protected p50/p95 were
42.8/45.8 ms, versus one-exchange reference p50 39.4 ms (7 samples, 2 warmups).
No healthy-path RTT was added; the exceptional rollback is required to close a
failed owned transaction. Existing PostgreSQL call sites remain unchanged and
receive a separate regression run after fixture work.

Logs, image digests and cleanup evidence are in
`target/connection-expansion/driver-checks/sql-services/`. Both own containers
and networks were removed. These loopback checks disable TLS; native TLS/SSH,
cloud authentication and distributed topology behavior remain unverified.

### Actual libSQL server correction and verification

The pinned official ARM64 libSQL commit3ec6803 (SQLite3.47.0) rejected the previous
`PRAGMA query_only=ON` setup; the initial failure remains in
`sql-services/libsql-smoke.log`. Removed that unsupported setting. Safe mode now
uses a recursive known-function AST guard followed by actual server
`describe.is_readonly == true`; false/missing classification refuses execution.
Each HTTP request closes its stream: describe+close, then execute+close at the
configured endpoint. No credentials are forwarded to a response base_url. The
Hrana spec limits routing hints to continuation of the same stream and runs close
even when the preceding request fails. Classification does not retain a prepared
statement/schema lock and is not a runtime authorizer; server read-only credentials
remain necessary for a permission boundary, including views/concurrent schema changes.

Final native catalog, browse/BLOB, empty metadata, schema/data persistence and
Safe-off reuse passed. Focused service suite: 11 passed, three opt-in live tests
ignored. Description refusal, cross-origin routing hints and cancellation with
close already queued have protocol coverage. Dropping HTTP is not proof of server
cancellation, and a failed transport cannot confirm close completion.

Safe-off remains one exchange; Safe operations intentionally cost two. Isolated
30ms-delay test: cold48.9/95.1ms, warmp50 43.4/88.9ms, p95 48.5/94.8ms (Safe-off/Safe,
seven samples after three warmups, debug build). Actual proxy counts confirm1vs2;
failed describe closes in one request and subsequent successful Safe reuse takes2.
No classification cache can safely assume unchanged schema; Hrana has no readonly
execute flag or describe-dependent batch condition. The extra RTT is the concrete
cost of checking the server's classification before execution. Logs, immutable
image evidence and request counts are in `driver-checks/sql-services/libsql-*`;
fixture/proxy commands are in `tools/database-fixtures/sql-services.md`. Turso
cloud authentication/replicas and D1 live validation remain unavailable.


Elasticsearch 9.5.6 ARM64 and DynamoDB Local 3.3.2 ARM64 live checks also passed
on 2026-11-29. Elasticsearch exercised index/alias catalog discovery, sorted 2+1
hit pages, exact unsigned integers above 2⁵³, nested Unicode, empty hits, rejected
passwords, scoped API-key authentication and predispatch cancellation. DynamoDB
Local exercised table/partition/index metadata, GSI queries, Query/Scan cursors,
an empty filtered page with continuation, exact 38-digit number strings and binary
attributes, missing-table errors and cancellation. The production AWS transport
signed those local requests; DynamoDB Local does not establish AWS IAM or real
signature rejection, TLS, cloud throttling or regional service behavior.

Both services ran individually with pinned official ARM64 digests, fixed loopback
ports, public fixture credentials and disposable storage. No product correction
was needed for these checks. Test objects, both containers and the owned network
were removed. Evidence is in `target/connection-expansion/search-items-live`;
setup instructions are in `tools/database-fixtures/search-items.md`.

### Final validation checkpoint — 2026-11-29

The final native library suite passed: **1,018 passed, 0 failed, 291 ignored**.
The default native development build and WebAssembly library check passed. The
WebAssembly check emitted 109 warnings; this is not a warning-free build claim.
Opt-in fixture and benchmark results are reported separately above rather than
counted as executed by the default library suite.

After the additive CockroachDB protocol changes, PostgreSQL compatible-path and
browse latency regressions passed again with 30 ms simulated RTT. Compatible
execution p50/p95 was 41.19/46.38 ms (single-exchange reference p50 40.18 ms).
Optimized browsing was 44.7/47.8 ms versus legacy 448.2/464.1 ms; revisit and initial
sidebar loading remained within their budgets.

The editor latency benchmark still fails its existing spooled-result threshold:
6,000 rows took p50 73.6 ms versus 45.3 ms for the reference, exceeding the allowed
25 ms overhead. The unchanged base also failed (75.5 versus 45.7 ms). Ordinary
editor execution passed its comparison at 41.8/46.7 ms versus reference p50
40.2 ms. The spooling failure is retained, not waived or reported as a pass.

Final logs are retained as `target/connection-expansion/driver-checks/rustable-final-*.log`.
All task-owned disposable containers and the temporary baseline worktree were
removed. No user database was used. Source changes remain local and uncommitted.
Cloud accounts listed as unavailable above, signed/notarized packaging, and native
input-to-present/mixed-DPI checks remain unverified; implementation coverage does
not imply live certification or full TablePlus feature parity.

### Adversarial SQL adapter release review

Fixed unsafe libSQL's missing execution-type/stream-closure validation: a submitted
write without explicit close acknowledgement now fails and disconnects; a later
query cannot silently reuse it. Safe mode already validated closure. Fixed SQL
Server's aggregate script budget to charge headers and cap result grids across GO
batches, including empty results; later batches stop once the budget is exhausted.
Catalog SQL now uses TOP(5001). Already-cancelled SQL Server operations return
before sending Attention to an idle connection. PostgreSQL-compatible adapters
charge converted values and headers against the script budget, rather than only
raw protocol row size. These changes add no network exchanges.

Fixed SingleStore's first-editor-script mode bootstrap: when the initial catalog
has not already provided server sql_mode, read it before lexing user SQL. Normal
catalog-first startup and warm requests keep their existing exchange counts;
direct editor-first operation adds one necessary initial metadata exchange.
The real SingleStore9.0.9 fixture passed a deliberately nondefault ANSI_QUOTES
connection with a backslash-ending quoted identifier and a second statement,
then the existing catalog/browse/safety/transaction rollback suite. The disposable
global mode was restored immediately after opening that connection; container and
network were removed. No benchmark was run concurrently or claimed for this rare
bootstrap path. A cancelled session refresh exits before sending SQL.

Focused verification: service12passed, SQLServer3passed, PGcompatible2passed,
SingleStore native1passed. Raw logs: `driver-checks/release-review/`. SQLServer
at this historical checkpoint lacked actual native TDS/TLS/cancellation evidence;
Redshift/Greenplum lacked actual server safety enforcement evidence. SQL Server
and Greenplum were subsequently qualified against genuine fixtures as recorded
below and in `tools/database-fixtures/remaining-sql-qualification.md`. Redshift
remains unqualified; PostgreSQL simulation is not product qualification.

### Real SQL Server qualification

One bounded attempt with pinned official SQLServer2022 CU28 Ubuntu22.04 succeeded
under existing OrbStack x86 translation; actual engine16.0.4325.4. The first
native-TLS run failed to connect with a trusted fixture CA. Tiberius now uses
verified Rustls, which passed trusted-CA connection, missing-CA rejection and
hostname-mismatch rejection without installing host trust. Native DMLcount,
empty metadata, exact decimal/Unicode/BLOB, catalog/browse, transaction rollback,
temp-session persistence and query-error reuse passed. WAITFOR cancellation took
215.8ms; absent confirmed Attention acknowledgement, the driver disconnected with
an explicit reconnect instruction. Fresh verified reconnect confirmed data intact;
no SQL was replayed. Container/network removed, initial failure and finalpass logs
retained under `driver-checks/release-review/`. This closes the previous actual
TDS functional-evidence gap; emulation is not Microsoft-supported production and
no delayed-network performance claim is made.

Service SQL HTTP clients now explicitly disable reqwest retry policy. Source
inspection showed reqwest0.12.28 defaults to up to two protocol-NACK retries;
Rustable's database POSTs opt out explicitly to uphold the no-replay contract.

Redshift/Greenplum Safe paths now use owned read-only transactions, matching the
server-supported BEGIN READ ONLY contract rather than assuming implicit-Sync
session-setting semantics. Healthy setup/query/rollback stays one Sync, errors
alone add cleanup, user transactions are untouched/refused in Safe mode. Redshift
uses an additive wrapper without unsupported PostgreSQL string setup. Native
PostgreSQL call sites remain unchanged; new protocol regression awaits the
combined build/isolated PostgreSQL fixture stage.

### Specialized workspace release audit

The release audit found and fixed a production integration issue that isolated
workspace screenshots did not exercise: the shared app frame still rendered SQL
controls and consumed SQL execution shortcuts before document, DynamoDB, InfluxDB
and Cassandra workspaces. Those workspaces now own their toolbar and execution
shortcut, while Settings and close confirmations suppress execution consistently
with the SQL workspace. The native QA fixture now passes through the actual app
begin/render frame functions. Its explicit light/dark theme is preserved during
app construction. Final integrated native screenshots are pending the shared
build/Clippy and isolated protocol qualification slots; earlier direct-view
screenshots do not establish this routing fix.

All four specialized workspaces now offer an explicit reconnect action that keeps
loaded results and drafts, settle if their worker exits, and retain cancellation
precedence over a queued success. Cassandra catalog refresh preserves matching
partition inputs. Reconnect credentials remain ephemeral zeroizing values outside
serialized profiles. The picker focuses search, navigates only visible matches,
and disables creation when no match is selected. Focused lifecycle, picker and
24-engine profile-roundtrip tests passed; the profile coverage checks secret
markers are absent from serialized profiles, not the behavior of the OS keychain.

BigQuery, Snowflake, Athena, Cloudflare D1, Redshift, Greenplum and Vertica now share
explicit Preview notes in the picker and connection form. Six still lack genuine
service qualification. Greenplum has genuine 7.1 functional evidence, with broader
compatibility checks pending, and its note now states that distinction.
Availability and connection actions are retained;
verification status does not pretend these are unavailable integrations. AWS
forms explain that expired temporary credentials must be replaced manually.
BigQuery forms now disclose that table browsing uses a billed SQL job and requires
a billed-byte cap; LIMIT does not cap scanned bytes. Final screenshots and renewed
release CPU comparisons must cover these additional UI changes before their
visual/performance verification is called complete.

### Release build and embedded-engine audit checkpoint

The combined library run passed 1,040 tests (293 opt-in tests ignored), including
real embedded DuckDB paging, shared script-memory budgeting, row-allocation bounds
and recovery. DuckDB previously omitted the extra-row sentinel for browsing, so
Next could remain disabled despite additional rows. Browsing now fetches one extra
row, returns a resident bounded table page even when the 5,001-row fetch spills,
and preserves empty headers and exact last-page values. Editor scripts now share
one 16 MiB resident budget across results; oversized rows fail before cloning all
cells. The 64 MiB native row-limit regression makes this combined run slower than
the earlier suite (56.69 seconds); it is a deliberate memory-safety check.

Strict native `cargo clippy --locked --all-targets -- -D warnings` passed after
fixing the actual CI diagnostics. The browser package's own locked check initially
failed because its separate lockfile was stale; that lockfile was refreshed and
the package check passed, with the previously reported WebAssembly warnings.
The release application binary and final UI comparison still require completion.

Packaging checks passed six Rust helper tests and four Python archive/replacement
tests. Packages are now assembled in clean staging directories and replace the
previous tree only after all inputs succeed. Stale JDBC/native libraries cannot
leak into an upgraded package; even a failed rollback retains a recoverable backup.
The packaging helper now obtains syntaqlite/tree-sitter through project-local mise
pins rather than installing tools independently. Existing installed tools remain
untouched. CI now exercises archive replacement and builds/tests the JDBC runtime.

An actual macOS bundle was assembled with both language servers, JDBC drivers,
private Java and license inventory using the debug application snapshot. Both JDBC
drivers loaded from that bundle and returned expected connection-refused errors
against an unused loopback port. A local ad-hoc hardened-runtime signature verified
strictly across 41 nested code objects, and private Java started with forced JIT
compilation (`-Xcomp`). This establishes local bundle/runtime compatibility, not
Developer ID signing, notarization, a production app build or a live Vertica query.
The latest Java stage was rebuilt after the queued-cancellation fix: five JUnit
tests passed. Logs remain in `/tmp/rustable-release-*` until final evidence collection.

Release-review isolated PG protocol/latency rerun completed: owned Redshift and
Greenplum wrapper paths PASS (editor/catalog/browse1Sync,errorcleanup2,userTX
refusal0); compatible WANPASS41.1ms vs39.6ms reference. Established PGbrowsePASS
42.8ms refresh,39.8ms revisit,45.8ms firstsidebar (reference38.0ms), idle casespass.
Ordinary editor indexedpath37.2ms vs40.0ms reference; spool remains existingFAIL
70.6vs42.4ms (+28.2,unchanged+25threshold), compared with base8aa75.5vs45.7(+29.8).
PGfixture removed. SQLServer finalnative rerun PASS including INSERT...OUTPUT row
and affectedcount, all TLS rejection checks, cancellation218.4ms and explicit
verified reconnect. This replaced the earlier missing native-evidence limitation.

### Cloud job ownership and bounded continuation state (release review)

Snowflake SQL API submissions now request `async=true`. The [official API
contract](https://docs.snowflake.com/en/developer-guide/sql-api/reference) permits
synchronous submission to wait 45 seconds before returning a handle, exceeding
our 35-second HTTP deadline. Owning the handle promptly is necessary to cancel a
long-running query and avoid an unknown submission outcome. Neither submission
nor writes are automatically replayed. The first status/result GET is immediate;
only subsequent running responses back off. For both first and repeated queries,
this changes a fast synchronous result from one exchange to two (submit then
result); long-running operations already require status exchanges. A returned
complete result is still consumed directly without another request. Configured
service origins remain authoritative: returned status URLs are never followed.
The focused protocol test adds 40 ms to each exchange and checks both first and
repeated execution on the same driver; it is a protocol simulation, not a live
Snowflake performance claim.

BigQuery and Athena continuation strings now reject wrong types, control
characters and values larger than 64 KiB before retaining pagination history.
Returned job identifiers and BigQuery locations are validated before constructing
requests or displaying errors. DynamoDB continuation objects are measured with a
bounded writer before cloning; malformed or oversized server cursors fail the
page instead of silently hiding remaining results. These checks add no network
requests. MongoDB 8.0.38 and DynamoDB Local native smoke checks were rerun after
the cancellable transport changes: both passed, and their disposable containers
and networks were removed. Logs are retained under
`target/connection-expansion/connector-live/release-revalidation/`.

The focused cloud suite passed 12/12. Its debug protocol run measured Snowflake
first execution 103.574 ms and repeated execution 89.451 ms for two injected
40 ms exchanges; BigQuery completed browse took 53.307 ms for one injected
40 ms exchange. These were ordinary parallel test runs, so they establish the
request dependencies and absence of the old fixed first-poll delay, not an
isolated before/after performance comparison. The additional Snowflake exchange
has a simulated network-delay component of 40 ms; a live warehouse comparison
remains unavailable without disposable cloud credentials.

The integrated native capture pass produced 19 screenshots under
`target/connection-expansion-review/integrated-*`: four workspaces at 500 dark
and 760 light points, picker states, all seven Preview forms and DynamoDB's AWS
credentials form. Visual review found two narrow-layout defects that prior
standalone previews masked: document footer controls overlapped count/timing text,
and the DynamoDB bottom inspector covered the paging footer. Document metrics and
navigation now occupy separate rows; DynamoDB's expression viewport shrinks to
reserve result controls. InfluxDB's light chart now uses a contrasting semantic
accent rather than the pale selection background. Targeted recaptures of these
fixes remain pending the final shared build.

DynamoDB and Cassandra previously imposed a hard 100-page browsing limit. Their
navigation now retains a sliding 100-page cursor history while allowing continued
forward browsing, preserving absolute page numbers and disabling Previous only at
the retained boundary. The disabled control explains how to restart from the
beginning. No old row snapshots are retained. Cassandra now rejects opaque paging
tokens larger than 64 KiB before sending or retaining them, matching the bounded
DynamoDB cursor policy. Tests advancing 150 pages, returning to the earliest
retained page, continuing and resetting passed, as did the Cassandra token-bound
regression. Rejected pages leave prior results and navigation intact.

### Dependency security and package freshness

A mise-managed cargo-audit 0.23.0 review found two vulnerabilities already present
on the unchanged base: [RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459.html)
in bundled SQLite, and [RUSTSEC-2026-0592](https://rustsec.org/advisories/RUSTSEC-2026-0592.html)
in URL origin parsing. Native SQLite is now rusqlite 0.41.1/libsqlite3-sys 0.39.1
(SQLite 3.54.1); URL is 2.5.9. The yanked async-executor 1.14.0 was updated to 1.14.1.
Root, browser and packaging lockfiles were refreshed. SQLite API adaptations retain
column metadata and cancellation/serialization semantics. The resulting native
library suite passed 1,047 tests (294 ignored), and the browser package check passed.
The main app lockfile audit reports zero known vulnerabilities and seven maintenance
warnings; it is not a claim that dependency code is free of defects.

The PostgreSQL language-server lockfile received the URL and executor fixes too.
Its advisory-bearing optional SQLite/RSA dependencies are absent from the enabled
build graph. Its linked lru advisory requires `pop()` and a panicking key destructor;
the reviewed upstream uses only get/put with StatementId containing Arc<str>, so
that specific path is unreachable. Evidence and caveats are recorded in
`tools/postgres-language-server/README.md` and `target/connection-expansion/security`.
No blanket advisory ignore was added.

This review exposed stale binary reuse in the packaging helper: it previously
accepted an existing PostgreSQL language-server executable despite source/lockfile
changes. A source/lockfile/compiler fingerprint now governs reuse; bundling rejects
an unverified or stale executable. CI caches the matching marker and `mise run bundle`
builds required language servers. The patched LSP was rebuilt, and seven packaging
helper tests pass, including invalidation on dependency/source/compiler changes.

InfluxDB v1/v2/v3 now use the same interruptible HTTP transport as the other
cloud connectors. Catalog and generated-query paths still issue one request
(first and repeated use); no preflight, cleanup or retry exchange was added.
Cancellation drops a stalled header/body transfer locally while preserving the
ability to make a later explicit request on the same session. The UI wording
states that an already-dispatched server read may continue. TLS uses explicit
ring configuration with trusted roots, hostname verification, no redirects and
no protocol retries. Responses remain capped at 16 MiB with a 30-second deadline.
Transport construction and calls stay in the existing Influx worker thread.

The Influx parser and cancellation protocol suite passed four ordinary tests;
its new cancellation test covers all three API versions with stalled headers
and stalled chunked bodies, observes connection closure, and verifies a later
explicit request succeeds on the same session. Live transport revalidation is
scheduled separately; earlier live runs predate this transport change.

Catalog retention now has cumulative bounds beyond individual response limits:
Athena charges retained object/column structures and text against 16 MiB across
pages and rejects tables above 4,096 columns. BigQuery's 5,000 table IDs are each
bounded to 1,024 bytes. Elasticsearch stops growing its name set at 10,000 entries
before constructing the result, and both document engines reject names above
1,024 bytes. MongoDB's existing cumulative 16 MiB budget includes String storage.
DynamoDB table names are validated at 255 bytes before storage, with the workspace
already capped at 10,000 names; only the currently selected schema is retained.
These bounds introduce no extra database exchanges.

Post-migration live InfluxDB transport revalidation passed against cached
1.13.2, 2.10.1 and 3.12.3 Core fixtures, sequentially. Each verified catalog,
generated reads, empty results and pre-dispatch cancellation; v2 also verified
invalid-token rejection. The separate mock test covers actual in-flight
cancellation. All three containers and their network were removed. Test logs
and cached image digests are retained in
`target/connection-expansion/connector-live/release-revalidation/`. Athena and
document catalog bound tests also passed (2/2).

### Cassandra bounded metadata and protocol qualification

Cassandra no longer asks the native driver to retain every column/UDT definition
in the selected keyspace. Minimal driver metadata preserves token/tablet routing;
a paged `system_schema.columns` query builds owned partition-key metadata with
explicit native CQL types. Composite/UDT partition keys remain unsupported rather
than being guessed as text. Metadata pages are limited to 1,024 rows/16 MiB,
aggregate retained input to 16 MiB/128,000 columns/1,000 tables, identifiers to
1,024 bytes, type descriptions to 4,096 bytes and key positions to 128 components.
A complete validated replacement is committed atomically. Warm reads reuse the
owned schema and existing prepared statements.

The additive Scylla 1.10.0 patch also bounds native routing table/view names across
partitioner/table/view collection: one shared budget counts distinct identities
and conservatively charges intermediate map bytes before retention. Rustable opts
into 1,000 names/16 MiB; upstream defaults remain unlimited. This does not claim to
bound every SDK allocation, topology information or a network frame before native
decoding. A real low-limit test caught Scylla's normal initial-schema-error fallback
to dummy metadata; explicit budget errors now bypass only that fallback and fail
setup clearly. Both count and byte rejection passed against Cassandra 5.0.9, as did
normal catalog/typed partition reads, 100+1 paging, exact injection-shaped values,
empty results and cancellation.

Actual CQLv4 traces on the same seeded disposable server verified the cold native
metadata dependency path fell from 11 exchanges to 7. Explicit routing refresh
plus application catalog fell from 6 to 5 (four native stages plus one bounded
column page). First partition reads remain PREPARE+EXECUTE (two exchanges), and
subsequent pages/empty reads remain one EXECUTE with no catalog lookup. The normal
initial catalog is cached with the old implementation and one bounded page with
the new implementation, implying 11→8 combined metadata exchanges for that path;
the captured fixture directly exercises explicit refresh rather than claiming a
separate first-catalog timing measurement. Additional metadata pages cost one
exchange per 1,024 columns, are bounded, and occur only at startup/explicit refresh.

Three serial pairs with a scheduled 40 ms response delay preserved pipelining.
Median observed connection times were 782.4→600.1 ms, explicit catalog refresh
298.4→247.3 ms, first prepared read 94.0→100.1 ms, warm page 50.93→50.80 ms and empty
read 48.43→49.78 ms. These are small-sample protocol qualification timings, not a
CPU benchmark or broad performance certification. Both executables used debug
test profiles; the preserved baseline has the original full-schema implementation
verified by its symbols, while unrelated SQLite/URL dependency security updates
differ. Raw frames, per-run measurements, SHA/provenance, original failed budget
check, fixed successes and server/image evidence are in
`target/connection-expansion/cassandra-bounds/`. The proxy and disposable fixture
were stopped and removed; no user database or machine trust was changed.

### Final packaging review

The language-server build now explicitly selects the compiler host target and
stages that target's actual output. An existing native binary can no longer mask
a build redirected by Cargo environment/configuration. A real build with
`CARGO_BUILD_TARGET=x86_64-unknown-linux-gnu` on this ARM Mac still produced and
staged the expected ARM Mach-O binary. Compiler identification uses the same mise
Rust selector as the build. The normal-environment build refreshes its fingerprint
after that check. All package platforms validate the fingerprint and syntaqlite
version before replacing an existing package.

JDBC replacement keeps its previous runtime outside automatic temporary cleanup;
failed installation restores it, and failed rollback retains a recoverable backup.
Windows resolves Maven's `mvn.cmd` launcher explicitly. Candidate workflows now
use scripts and tool pins from the selected application source revision, avoiding
mixed-revision packaging. Eight Rust packaging tests and nine Python packaging/
JDBC tests pass; actionlint passes. These checks do not substitute for the pending
production build and platform-specific runtime qualification.

### Cancellation coverage during transaction finalization

The release review found raw metadata-refresh and transaction-finalization calls
outside the query watchdog. MySQL session refresh now uses the same cancellable
metadata path without adding a request. Safe rollback and reviewed-save/CSV
COMMIT/ROLLBACK use a socket-only watchdog: never send KILL while finalizing a
transaction, allow successful cleanup to preserve its session, and disconnect
with unknown-outcome guidance when cancellation interrupts confirmation.
Explicit editor COMMIT/ROLLBACK/XA finalization follows the same policy in MySQL
and SingleStore. The existing exceptional export synchronization ping also uses
socket-only cancellation; no routine ping was added.

The two-second deadline applies to each blocking phase after cancellation, not
to the entire operation: graceful query cancellation followed by rollback can
need two bounded phases (roughly four seconds plus scheduling). Healthy operation
request counts are unchanged. Six real MySQL 8.4.13 withheld-response checks
passed with the primary read timeout set to 120 seconds: reviewed-save and CSV
commit/rollback, Safe rollback, and metadata refresh before user SQL dispatch.
Each returned within three seconds when cancellation was raised during the
stalled phase. Commit tests confirmed one actual committed row without replay;
rollback tests confirmed no row, while the application correctly refused to claim
confirmation from a reply it never received. Existing first-write save and CSV
cancellation tests still passed rollback and reuse of the original session.
Logs are `release-review/mysql-finalization-*.log` under the driver-checks folder.

The exceptional export ping fault test also passed: the real COM_PING OK was
withheld after an atomic-publication failure, and cancellation closed the session
in 2.07 seconds while preserving the original destination directory. The existing
full export/filter/cancellation/destination-preservation smoke passed in 0.21
seconds. Logs are `mysql-finalization-export-ping.log` and
`mysql-finalization-export-regression.log` alongside the other release-review logs.
All seven fault-path checks used disposable MySQL only; fixture cleanup completed.

### Production macOS package qualification

The first full native release build finished in 4m19s. The actual packaging script
assembled the production executable, pinned language servers, freshly staged
private JVM, JDBC drivers, icons and license inventory. The packaged executable
ran the disposable Matrix demo without saved connections or user databases: its
three queries returned 3, 4 and 20 rows. The same tour passed after local ad-hoc
hardened-runtime signing. Strict deep signature verification passed for the app
and its 41 nested Mach-O files. Private Java `-Xcomp --version` passed; Oracle and
Vertica loaded through the packaged bridge and returned their expected framed SQL
connection errors at a reserved, closed loopback port. This validates packaging
and process startup, not live Vertica support or distribution notarization.

These checks precede the final document inspector proportion changes; the revised
production binary and UI performance comparison are being rebuilt. Logs are
`/tmp/rustable-release-production-{build,package,launch,signing,jdbc,signed-launch}.log`.

### Coordinated design release checkpoint — in progress

All three research streams now have implemented and visually reviewed workflow
changes. Document/Elasticsearch panes default to 50/50, share a bounded background
JSON tree, and retain reachable pagination in short windows. DynamoDB has typed
partition/sort conditions with separate advanced drafts. Influx offers Table, Chart
and Both; Cassandra validates typed partition values locally. SQL capabilities
prevent unsupported editing/import/metadata actions; warehouse results retain
immutable submitted context and provider IDs from existing responses. Redis copy
confirmation is scoped to the current key/page/format/item.

The full library run is retained in `/tmp/rustable-design-release-library.log`: the
only failure was a new fixture that intentionally triggered the formatter's compact
fallback, contradicting the test's expansion assumption. The smaller corrected
fixture passed, with its stdout retained in
`target/connection-expansion/driver-checks/release-review/root/document-prepared-budget-recheck.txt`.
No memory limit or assertion was weakened. Strict QA/all-target Clippy passed in
`/tmp/rustable-design-release-clippy-recheck.log`; the browser locked check passed in
`/tmp/rustable-design-release-browser-recheck.log`. Existing browser warnings remain.

The new shared release comparison against `8aa131a7e7de2702ad48641bf4189a536cb726df`
passed all 28 shared metrics with SQL editor and Redis workloads (largest median p95 increase 7.3%), retaining its evidence in
`target/connection-expansion-design-ui-performance/`. Candidate capability snapshots
are omitted only from older baseline fixtures that infer the same behavior directly
from the engine; data, inputs and viewports are unchanged. Nine dedicated workload functions then passed five serial release runs across 22
cases, including compact-tree scrolling, folding, Dynamo query building and Influx
view switching. Raw samples and binary identity are retained under that directory
in `specialized/`; see `docs/UI-PERFORMANCE.md` for representative timings and scope.
The Cassandra picker subtitle was shortened to fit after native review. The
subsequent artwork follow-up and production package refresh are complete, with
updated evidence recorded in the current readiness table and below.

### Genuine Greenplum Docker follow-up

A pinned third-party ARM64 build of genuine Greenplum 7.1 passed catalog, browsing,
Unicode/decimal values, empty headers, server-enforced Safe mode, transactions,
error recovery, cancellation and same-session reuse. No production driver change
was needed. Disposable container/volumes/network were removed. Preview remains:
this does not establish WAN behavior or compatibility with other Greenplum
releases. Focused TLS qualification subsequently passed as recorded below. The reproducible fixture and exact limits are documented in
`tools/database-fixtures/remaining-sql-qualification.md`; raw evidence is in
`target/connection-expansion/connector-live/greenplum/`.

### Final native package checkpoint

The final production build completed successfully. The refreshed ARM64 app bundle
passed actual disposable sample-query tours before and after local ad-hoc signing
(3/4/20 result rows), strict deep signature verification across 41 nested Mach-O
components, and bundled Java JIT startup. Every artwork license/notice/source
record in the bundle is byte-identical to source. Evidence, signed component list
and executable SHA-256 values are retained in
`target/connection-logo-review/package/`. No Developer ID signing, notarization,
publication or release upload occurred.

The final shared UI comparison passes 28 cases. The explicit wider-picker cost and
its investigation remain documented in `docs/UI-PERFORMANCE.md`; do not describe
all performance results as an unconditional pass. Six genuine-service qualification
gaps remain. This package checkpoint does not claim all 24 connectors are production
qualified or that the goal is complete.

### Greenplum TLS follow-up

The genuine 7.1 fixture passed encrypted public-factory connection and rejection
of an untrusted certificate under VerifyCa/VerifyFull. An isolated test-only CA
connector verified localhost, rejected an IP hostname mismatch, and exercised
Safe queries/catalog/cancellation/reuse through the production CompatibleDriver.
No host trust or production source was changed; disposable resources were removed.
The positive private-CA case is test-injected because the profile does not expose
a custom CA option. It is not proof of that unsupported configuration path.
Exact commands, scope and native logs are in
`tools/database-fixtures/remaining-sql-qualification.md`.

### Final scope and blocker audit

The original scope remains all 24 product identities. The final audit found:

- All 24 have connection factories, distinct saved identities, workspace routing and
  bundled logo artwork. Release-mode factory/profile roundtrip and artwork checks
  pass. Read-only and generated-query limits remain explicit, not feature-parity
  claims. Three source-backed GUI research streams informed the implemented layouts.
- Equal post-sidebar document panes, specialized workspaces, shared controls and
  native screenshots are retained. Final Cassandra picker copy and Greenplum form
  were inspected after the artwork integration.
- Final production-source hashes match the accepted manifest and signed bundle
  identity. Native build, strict QA/all-target Clippy (including the later TLS test),
  locked browser check, package launch/signature/JVM/notices checks pass.
- All 28 shared CPU cases pass; the explicitly accepted wider-picker cost and all
  failed/repeated measurements remain recorded. Native input-to-present/mixed-DPI
  evidence is unmeasured. The earlier PostgreSQL spooling threshold failure also
  occurred on the base and remains disclosed; it is not represented as a pass.
- Genuine Greenplum 7.1 functional and focused TLS checks pass; all owned Docker
  resources are removed. No production code or system trust changed for TLS tests.
- BigQuery, Snowflake, Athena, Cloudflare D1, Redshift and Vertica still lack
  genuine-service qualification. The user confirmed no cloud/production environments
  are available and preferred Docker. Research and local fixture work established
  that emulators cannot qualify those hosted APIs; Vertica needs a legitimate
  registered license. These are recurring external blockers, not missing test
  runs that can be completed against the existing local setup.

The full goal must not be marked complete. Resume genuine-service qualification
when authorized disposable provider projects/credential profiles and a legitimate
Vertica test deployment become available. Credentials should be supplied through
local profiles/keychain or environment setup, not committed or posted in chat.
No release publication, Developer ID signing or notarization was performed.

### Functional-depth integration checkpoint

DuckDB reviewed table edits passed five real-engine tests and native worker-driven
review/save/readback (including generated values). DynamoDB conditional item
mutations passed focused checks and DynamoDB Local create/conflict/patch/delete;
review presents typed before/after values. Both retain their established app UI.
These are partial milestones, not completion of the connector expansion.

Global window-close and connection-switch handling now recognizes document and
DynamoDB drafts. Explicit discard is required, and an active specialized operation
blocks replacement. One integration test covers DynamoDB editing/review/uncertain
states; seven existing navigation tests pass (one pre-existing ignored case).
Document live mutation qualification is still in progress. Current native images
are in `target/connection-expansion-review/duckdb-edits/` and
`target/connection-expansion-review/verified-mutation-*.png`.
