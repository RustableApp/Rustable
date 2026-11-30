# SQL Server reviewed edits

Reviewed table inserts, merged cell updates and deletes now use the shared SQL
grid, pending colors, review dialog and save controls. The capability is enabled;
qualification of the whole connector expansion remains in progress.

## Implemented behavior

- Native TDS values are bound through one ExecuteSQL RPC. Ordinary editor SQL
  retains its existing batch path, consuming metadata and transaction status in
  the same response without describe, prepare or ping exchanges.
- Review refreshes authoritative column metadata and schema signatures together.
  Signatures cover object identity, columns/types/collations/defaults/generated
  properties, indexes and trigger definitions/state. Data and identity increments
  do not invalidate them. Catalog signature input uses MAX to prevent truncation.
- Updates merge edits to the same original row. Update/delete require a primary
  key and exact original-row guards, including case and trailing-space changes
  under insensitive collations. Sargable primary-key predicates precede binary
  residual guards; a genuine 10,000-row execution plan confirmed an index seek.
- Inserts respect defaults and reject generated-column assignments. Precise
  catalog types retain lengths, precision and scale; browse explicitly projects
  catalog columns so hidden temporal columns remain aligned with row snapshots.
- The save owns an atomic transaction, checks schema before/after writes and
  verifies each expected affected-row count before commit. Existing user
  transactions are refused. XACT_ABORT is restored. Error cleanup rolls back a
  retained owned transaction even when cancellation has already been requested,
  or drops the connection if rollback cannot be confirmed. Writes are not replayed.
- Authoritative table refresh follows acknowledged saves. The native QA exercises
  actual review, confirmation, worker apply and saved-row readback, including a
  computed column. Query-result edits are refused without authoritative lineage.
- Review bounds are 5,000 changes, 2,100 parameters and 16 MiB of bound values.
  Unsupported original-value types fail review explicitly.

## Exchange budget

Established ordinary editor and table browse paths remain one exchange each.
Review preparation is one batch containing columns and signatures. Save is one
bound RPC containing schema checks, writes, row guards, commit and status; the
shared acknowledged-save refresh is one subsequent browse exchange. Only failed
operations that retain an owned transaction require the bounded cleanup request,
with existing cancellation recovery where needed. No routine health check exists.

The latest source scopes review metadata/signatures to touched tables and retains
unrelated cached objects, reducing catalog CPU without another exchange. The focused
live test for quoted names, dropped-object reconciliation and unrelated cached
tables passed against the genuine fixture. Delayed-network save measurements remain
outstanding; localhost timing is not a WAN performance claim.

## Evidence and remaining gates

Eleven genuine SQL Server 2022 CU28 fixture tests passed in 1.26 seconds including
the scoped-catalog refinement and exact SQL export-literal round trips. Coverage includes TLS trust/hostname rejection, bound
Unicode/NUL/binary/decimal values, generated/hidden metadata, schema signatures,
merged edits and defaults, exact conflicts with rollback, schema drift, explicit
transaction refusal, in-flight cancellation, retained-transaction cleanup and
primary-key index seeks. Evidence is retained in
`target/connection-expansion/sqlserver-details/scoped-export-literals-live.log`.

Actual native captures live under
`target/connection-expansion-review/sqlserver-edits/`: `review-1100.png` and
`saved-960-light.png`. Both were visually inspected. They predate the subsequent
index-seek and cleanup refinements. A compact review capture and current combined
build confirmation remain required.

SQL Server 2016+ catalog fields are used, but only 2022 CU28 has been qualified.
The ARM-hosted translated fixture establishes functional evidence, not native
SQL Server performance. Full import/export, schema/index mutation controls,
additional types, older server versions and cross-platform release qualification
remain separate unfinished connector scope.
