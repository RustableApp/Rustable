# SQL Server adapter

SQL Server uses the shared SQL editor, result grid, connection manager, credentials
store, and independent worker thread. Connections require TLS with certificate and
hostname verification. A custom root CA can be selected; there is no certificate
verification bypass. Authentication currently supports SQL Server username/password.
Windows integrated authentication, Entra authentication, named-instance discovery,
and SSH forwarding are not yet implemented.

## Implemented behavior

- Native TDS through Tiberius 0.13 with verified Rustls, retaining the session connection.
- Schemas, table/view catalogs and column metadata in one catalog exchange.
- Browsing, paging, sorting and typed column filters with bracket-quoted identifiers.
- T-SQL batch execution, multiple result grids and empty-result column metadata.
- GO separators outside comments/quoted identifiers/strings, preserving local
  variables and BEGIN/END blocks. GO repeat counts are deliberately rejected.
- Ordinary batches retain temporary tables and session settings. Module definitions
  run through sp_executesql because SQL Server requires them first in their batch.
- Explicit transactions publish actual XACT_STATE/transaction depth. Normal query
  execution captures status and the final statement's affected-row count in the
  same response; no describe, health check or separate status request is sent.
- Attention cancellation requests server acknowledgement before reusing the
  session. A cancelled write may already have completed and is never replayed.

Index and trigger inspectors now load on demand in one combined catalog exchange.
Index descriptions show key order, included columns, uniqueness, filters and disabled
state; they explicitly are catalog descriptions, not complete recreation scripts.
Trigger definitions surface unavailable/encrypted definitions without pretending
that the trigger is absent. Opening ordinary table data adds no detail request.

Reviewed table inserts, updates and deletes are implemented through the shared
grid and review dialog; see [reviewed-edit evidence](design/SQLSERVER-REVIEWED-EDITS.md).
Full-table CSV/JSON/SQL INSERT exports now stream beyond preview limits; see
[export evidence](design/SQLSERVER-TABLE-EXPORTS.md). CSV imports, foreign-key
inspectors and table DDL scripting are not yet implemented. Module definitions require VIEW DEFINITION
permission. Result-derived cells are read-only. Catalogs exceeding 5,000 columns
currently require a narrower scope rather than showing a partial catalog as complete.

## Latency budget and exception paths

One ordinary batch = one TDS batch exchange, including empty-result metadata and
transaction state. Catalog refresh and loaded-table browse each use one exchange.
TLS/login setup is additional on first connection. A script with N GO batches has
N sequential exchanges because later batches depend on earlier session state.

On cancellation or transport/protocol failure, the driver sends Attention and
waits for acknowledgement, then reads authoritative transaction state. Failed or
missing acknowledgement closes the connection and explicitly requires reconnect;
any temporary tables/session settings are lost. This
exceptional path can add two exchanges; no normal completion teardown is sent.
A batch containing RETURN can bypass appended status, so that path performs one
additional status exchange. SQL Server's client API does not expose authoritative
transaction state from DONE tokens; reusing the connection without that state
could lose an active/failed transaction or misreport a write. Both additional
paths are confined to explicit control flow/errors/cancellation. These costs
have not yet been measured against a live SQL Server fixture under delayed networking.

## Safety and bounds

SQL Server has no general session read-only switch. Safe mode requires a parsed
SELECT-only script; it blocks SELECT INTO, sequence increments, remote queries,
and writes. It allows a conservative list of known read-only built-in functions;
user-defined/qualified function calls require Safe mode off. Server permissions
remain an independent boundary. All batches are validated before sending the
first one in Safe mode.

Each operation generates random status/error column names. Only exact internal
column lists receive reserved status space, capped at one row; user aliases cannot
bypass result limits. At most 128 batches/result sets and 512 columns are admitted.
Stored results across a script are bounded at 16 MiB, with at most 5,000 rows per
grid. A 32 MiB wire budget stops oversized values before the TDS decoder can keep
allocating. Oversized wire results fail visibly; cell text is never silently
shortened using SET TEXTSIZE. Use TOP, paging, or explicit columns for large data.

Focused unit checks currently cover GO boundaries, quoted identifiers, safe-mode
mutation/function rejection, aggregate result budgets and conservative transaction
states. The pinned official SQL Server2022 CU28 fixture (16.0.4325.4) passed verified
custom-CA TLS, rejection without that CA, hostname mismatch rejection, native DML
counts, exact decimal/Unicode/BLOB values, empty metadata, catalog/browse, explicit
rollback, temp-table persistence and query-error reuse.

The actual fixture exposed macOS native-TLS connection failure; switching Tiberius
to verified Rustls passed the positive and negative certificate cases. No system
trust/keychain change or certificate bypass was used. Cancellation of WAITFOR
returned in215.8ms; Tiberius did not confirm a DONE Attention acknowledgement, so
the adapter correctly closed the session and required an explicit fresh verified
connection. It did not reuse the uncertain session or replay any SQL. This native
failure/recovery path is retained in regression coverage and the raw logs.
[Fixture commands](../tools/database-fixtures/sqlserver.md) document the setup.
The engine ran under existing OrbStack x86 translation on an ARM Mac: functional
evidence only, not Microsoft-supported production or native-performance evidence.
Delayed-network SQLServer timing remains unmeasured.

References: [Tiberius](https://docs.rs/tiberius/0.13.0/tiberius/),
[Tiberius cancellation](https://docs.rs/tiberius/0.13.0/tiberius/struct.Client.html#method.cancel_query),
[Tiberius TLS configuration](https://docs.rs/tiberius/0.13.0/tiberius/struct.Config.html).

The script-wide retained-result bound includes column header allocation, even for
empty grids across GO batches, and admits at most 128 retained grids total. Hitting
that bound stops later batches and reports that the current batch already ran;
it never retries writes. Catalog SQL requests TOP(5001), avoiding unbounded draining
of a catalog that the UI cannot represent. A pre-existing cancellation flag exits
before dispatch, without sending Attention to an idle connection.

The final native rerun also verifies INSERT...OUTPUT returns both its row and
accurate affected count; previously that count was only attached to results
without rows. Cancellation returned218.4ms on this rerun, followed by the same
explicit disconnect and verified fresh connection. This test does not claim
transparent recovery of session-local state after unacknowledged cancellation.

## On-demand inspector qualification

The actual SQL Server2022 CU28 fixture passed the new combined index/trigger
metadata path: primary key identification, descending key order, INCLUDE columns,
filtered index metadata, and actual trigger source. Browse remains one exchange
with `details_loaded=false`; opening details sends one combined batch, both on
first use and refresh. No new sequential request is added to catalog or data
browsing; primary-key/default/identity/computed column metadata is included in the
existing catalog query. Two parser checks reject incomplete results and preserve
triggers whose definitions are unavailable. Evidence:
`target/connection-expansion/sqlserver-details/live.log`. This is functional verification;
new inspector screenshots and delayed-network timing remain pending.

### Precise catalog metadata

The catalog now retains string/binary lengths, Unicode character lengths, decimal
precision/scale, fractional temporal precision and schema-qualified alias types.
Identity, computed, rowversion and temporal/ledger generated columns are marked
server-generated. This still uses the existing single catalog exchange; no
per-column lookup or extra status query was introduced. The extended catalog uses
SQL Server 2016+ `generated_always_type` metadata. The existing official 2022
fixture passes precision/generated-column assertions, including rowversion and
temporal row-start/end columns.

Catalog semantics follow [Microsoft sys.columns documentation](https://learn.microsoft.com/en-us/sql/relational-databases/system-catalog-views/sys-columns-transact-sql?view=sql-server-ver17).


The reviewed-edit execution foundation also passed actual SQL Server bound-value
roundtrips for minimum signed64-bit integer, float, Unicode/NUL/SQL-looking text,
binary, NULL and exact38-digit decimal. Oversized parameter counts/non-finite
floats reject before dispatch, explicit transaction state survives bound queries,
and cancellation/session recovery regression still passes. All three live tests
pass in1.00s; evidence is
`target/connection-expansion/sqlserver-details/precise-metadata-and-bound-values.log`.
This historical checkpoint verified the binding foundation. Subsequent native
review/save/readback and nine live tests now cover the implemented grid mutation
workflow; current evidence and remaining gates are tracked in the linked
reviewed-edit document.
