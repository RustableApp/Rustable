# HTTPS SQL service adapters

ClickHouse, remote libSQL/Turso, and Cloudflare D1 use the shared SQL workspace.
These adapters support connection testing, saved profiles with credentials held
separately, catalog refresh, definitions, SQL execution, and bounded read-only
row browsing with paging, sorting, and column filters. They do not yet support
inline grid edits, full-table export, CSV import, schema switching, explicit
transactions, or persistent session settings. Submit one SQL statement at a time.
Do not describe those remaining capabilities as complete.

## Protocol and latency

ClickHouse and D1 execute, catalog and browse use **one HTTP exchange**, including
empty-result column metadata. libSQL uses **two sequential exchanges in Safe
mode**, and one with Safe mode off. There is no routine ping. HTTP/TLS setup is
additional on first use or after the server closes its connection. Writes are
never automatically retried.

- ClickHouse uses POST with JSONCompact output, server read-only enforcement in
  Safe mode, a server execution deadline, and bounded result settings. The grid
  retains column metadata even when no rows match. Use an HTTPS HTTP-interface
  endpoint (usually port 8443), not its native TCP port.
- libSQL uses Hrana HTTP `/v2/pipeline`. Safe mode first validates a single query
  with a recursive AST guard that permits only known SQLite built-in functions,
  then sends `describe` plus `close`. Only explicit server `is_readonly: true`
  and confirmed closure allow the second request, `execute` plus `close`.
  Both requests use fresh streams at the configured endpoint. Server `base_url`
  routing hints are never followed or sent credentials. HTTP connections remain
  pooled. This works without depending on a regional stream's baton routing.
  Classification is not a runtime authorizer: a view, replaced built-in function,
  or concurrent schema change can affect behavior between classification and
  execution. Use server-enforced read-only credentials for a permission boundary.
  The protocol has no execute-readonly flag or condition on a describe result;
  retained streams do not retain prepared statements/schema locks. There is no
  safe schema-blind classification cache. The extra dependent exchange is therefore
  intentional; the old single-request `PRAGMA query_only=ON` was rejected by the
  actual official server and has been removed. Missing/false classification or
  failed closure refuses execution. On cancellation, close is already queued in
  the submitted pipeline; a transport failure cannot confirm server cleanup.
- D1 uses Cloudflare's `/raw` endpoint, which preserves ordered and duplicate
  column names even for empty results. Account ID and database UUID are distinct
  fields; a scoped API token belongs in the secret field. D1 has no read-only
  request switch. Safe mode conservatively accepts one parsed SQLite query and
  rejects mutation/extension functions; D1 does not load arbitrary extensions.
  Restricted D1 Read tokens provide an additional server permission boundary.

Result bodies are capped at 16 MiB; displayed grids at 5,000 rows and 4,096
columns. Table pages fetch one extra row to determine whether another page exists.
Larger SQL results should use explicit LIMIT/column selection. Catalogs over
5,000 objects report a scope error instead of silently hiding remaining objects.

Cancellation is observed on the worker's async runtime within a 40 ms polling
interval, dropping the transport future without spawning detached request
threads. Dropping an HTTP request is **not** proof the server stopped executing.
An uncertain non-safe request marks the session disconnected and requires
reconnection; the error explicitly asks users to verify writes before retrying.

HTTPS verifies certificates and hostnames. Only localhost development endpoints
permit unencrypted HTTP. Redirects are disabled, URL credentials/query strings
are rejected before saving profiles, and errors do not expose authentication
headers. Config secrets are zeroized on drop.

## Validation and limits

Focused protocol fixtures cover one-exchange ClickHouse/D1 and unsafe libSQL,
Safe libSQL's description gate, false/missing classification, ignored cross-origin
routing hints, stream closure and bounded cancellation. Decoding covers empty and
duplicate columns, large integers and BLOBs. Run `mise exec -- cargo test --lib
db::service_sql` for these local checks.

Official ARM64 ClickHouse 25.8.12.129 and libSQL commit 3ec6803 (SQLite 3.47.0)
passed disposable live catalog, browse, empty metadata and execution checks.
ClickHouse additionally passed actual server read-only rejection and overflow
failure. libSQL passed description/closure gating, persistent schema/data and
Safe-off reuse. Cloud D1 and Turso authentication/replica routing remain untested.
See [fixture commands](../tools/database-fixtures/sql-services.md).

Official references:

- [ClickHouse HTTP interface](https://clickhouse.com/docs/interfaces/http)
- [Turso HTTP protocol](https://docs.turso.tech/sdk/http/reference)
- [Hrana protocol](https://github.com/tursodatabase/libsql/blob/main/docs/HRANA_3_SPEC.md)
- [Cloudflare D1 raw queries](https://developers.cloudflare.com/api/resources/d1/subresources/database/methods/raw/)

ClickHouse resource overflow fails the request instead of silently returning a partial
result: `result_overflow_mode=throw` applies to its server row/byte limits. Use a
SQL LIMIT or select fewer columns when a query exceeds those limits.

ClickHouse uses its own editor/protection dialect rather than SQLite boundaries.
The allocation-light scanner follows [ClickHouse syntax](https://clickhouse.com/docs/reference/syntax)
and the [upstream lexer](https://github.com/ClickHouse/ClickHouse/blob/master/src/Parsers/Lexer.cpp):
backslash/doubled quote escapes, double/backtick identifiers, nested comments,
heredocs and line comments keep embedded semicolons within their statement.
INSERT FORMAT data is kept with its statement, never selected as independent SQL.
Formatting/completion/protection use sqlparser's ClickHouse dialect; unsupported
syntax is refused by service validation rather than sent using SQLite assumptions.

ClickHouse requests quoted Decimal and 64-bit integer JSON values explicitly so
numbers beyond binary floating-point precision remain exact text in the grid.
The native fixture checks a Decimal(18,4) value with significant fractional digits.

The isolated live libSQL delay test adds 15 ms in each HTTP direction, comparing
identical `SELECT 42 AS answer` results. Cold Safe-off/Safe times were 48.9/95.1 ms;
warm p50 43.4/88.9 ms and p95 48.5/94.8 ms (seven samples after three warmups,
local ARM64 fixture, debug build). Proxy logs confirm one versus two requests per
operation. A failed description takes one closed request and later Safe reuse
takes two. This is an accepted safety cost of server-parsed classification, not
a performance improvement; cloud routing/TLS and production RTT remain unmeasured.
The test and proxy commands are linked in the fixture guide; raw artifacts are
under `target/connection-expansion/driver-checks/sql-services/libsql-*`.

## D1 startup catalog regression

A successful connection test followed by HTTP400 when opening a D1 workspace was traced to the first automatic table browse. Both Test and Open run the same catalog request; after connection the shared SQL window opens the first catalog object. Cloudflare documents that `sqlite_schema` includes its protected `_cf_KV` table, although that table cannot be queried ([official D1 import/export documentation](https://developers.cloudflare.com/d1/best-practices/import-export-data/)). [Cloudflare’s storage implementation](https://github.com/cloudflare/workerd/blob/main/src/workerd/util/sqlite-kv.h) reserves the `_cf_` prefix.

The D1 catalog now excludes that literal prefix, case-insensitively, **before** its object limit and defensively when decoding objects. It preserves real user tables, similarly named `_cfish`/`xcf_users`, and `d1_migrations`. libSQL/ClickHouse catalogs are unchanged. D1 non-success HTTP responses now preserve bounded structured API error codes/messages, redact the active token, strip control characters, and never dump arbitrary proxy bodies or headers. This adds no request or retry.

Focused contract coverage reproduces the original failure using SQLite’s authorizer behind the actual D1 HTTP shape: catalog discovery succeeds but reading `_cf_KV` fails. The corrected actual probe→Open worker→first-browse sequence passes for user tables (three requests), and a protected-only database connects with an empty catalog (two requests, no forbidden browse). The HTTP400 error-code/token-redaction regression also passes. All15 service SQL unit/protocol tests passed with3 live-fixture tests ignored; `/tmp/rustable-d1-open-regressions.log`. This is protocol/authorization-model qualification, not a claim that an agent ran queries against the user’s Cloudflare account.
