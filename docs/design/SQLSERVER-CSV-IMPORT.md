# SQL Server reviewed CSV import

The backend now streams the retained CSV snapshot through bounded parameter
batches in one owned transaction. The UI capability is enabled after genuine temporal/code-page tests and the
native mapping/review/import/readback flow passed.

The genuine SQL Server2022 CU28 fixture passed the focused import test in1.15s:
70 rows across batches, exact decimal/Unicode/binary values and computed columns,
duplicate-key rollback of prior batches, truncation rejection despite an existing
ANSI_WARNINGS OFF session, restoration of that setting, explicit user transaction
refusal and changed-schema rejection. Evidence:
`target/connection-expansion/sqlserver-details/csv-import-live.log`.

## Execution and safety

Authoritative destination columns and schema signature are refreshed before
consuming the immutable CSV snapshot. Identity/generated mappings and duplicate
or missing destination columns are rejected. Each batch is at most64rows, bounded
by2,100parameters and approximately1MiB source data (one parser-bounded record may
exceed that batching threshold). Values remain bound; table/column identities
come from verified catalog metadata. Schema signatures are checked per batch and
before commit. A failed conversion, server statement or cancellation rolls back
all batches. Unknown outcomes are never automatically replayed.

The transaction begins in the same SQL batch as catalog/signature metadata.
Opening it inside the first sp_executesql RPC initially failed actual testing
with SQLServer error266: procedure return changed transaction nesting. Moving
BEGIN into the existing catalog batch fixed that without an extra exchange.
The original failure log is retained for this protocol constraint.

Healthy exchange budget: one catalog/transaction setup batch, one bound RPC per
bounded insert batch, and one final schema-check/commit batch. There are no
per-row queries, routine pings, preparation or description exchanges. Error-only
rollback is bounded and ignores an already-set cancellation flag; an unconfirmed
rollback closes the connection. ANSI_WARNINGS is enabled/restored within each
write batch to prevent silent destination string truncation.

## Remaining work

The next source checkpoint adds exact exponent normalization without floating
point, ISO temporal parsing with precision/range/offset checks, and actual
column-collation code-page round-trip guards inside each existing insert batch.
Catalog collation metadata travels in the existing catalog response and is
cached only for loaded columns; no extra query or exchange is introduced. Encoded
byte lengths are checked before insertion, including UTF-8 destinations. Unicode
length checks count UTF-16 units, so supplementary characters cannot be silently
split. Three focused conversion tests passed, followed by two genuine import tests
in1.08s covering exponent input, temporal precision/offsets, Latin and UTF-8
collations, rejected lossy substitutions and byte-length overflow. The first
collation run caught T-SQL rejecting bracketed COLLATE names; names now use a
validated bounded catalog token. Evidence:
`target/connection-expansion/sqlserver-details/csv-import-types-live.log`.

Temporal rules follow Microsoft documentation:
[datetime](https://learn.microsoft.com/en-us/sql/t-sql/data-types/datetime-transact-sql?view=sql-server-ver17),
[datetimeoffset](https://learn.microsoft.com/en-us/sql/t-sql/data-types/datetimeoffset-transact-sql?view=sql-server-ver17).
Legacy datetime accepts its documented .000/.003/.007 display increments;
smalldatetime rejects nonzero seconds instead of rounding them to minutes.
Actual native preview, compact light review and import/save/readback passed;
screenshots under `target/connection-expansion-review/sqlserver-import/` were
inspected. The saved fixture confirms default values and computed columns. A
review-caption refinement and the shared empty-table-to-populated-table width
behavior remain visual follow-ups; the import capability is now enabled. Add in-flight cancellation coverage,
integrate the shared preview/review SQL dispatch and inspect actual screenshots.
Measure delayed-network batching before release qualification.
