# SQL Server complete-table exports

Streaming CSV, custom CSV, JSON and SQL INSERT export is implemented in
`src/db/sqlserver/export.rs`. The UI capability is enabled after three focused
genuine SQL Server fixture tests passed in16.14s. Exact SQL literals separately
passed native round trips. Whole-connector release qualification remains active.

## Behavior

The path reuses Rustable's row encoders and atomic same-directory publication.
It exports the full filtered/sorted relation without the browsing page offset or
preview limit. SQL inserts preserve identity values with IDENTITY_INSERT and omit
computed, rowversion and generated temporal columns. CSV and JSON retain all
selected columns. A current catalog entry is required; unexpected or changed
column metadata rejects the export rather than misaligning fields.

One TDS batch carries current generated/identity metadata, the selected rows and
trailing schema-signature validation. This avoids per-page requests and a separate
prepare/describe exchange. The server's normal SELECT isolation applies; no
point-in-time snapshot is promised. Concurrent schema changes fail publication.

The exporter retains one row at a time, bounded to16MiB. BoundedIo keeps a32MiB
undecoded item budget, reset after each delivered metadata/row item rather than
limiting the whole export to32MiB. File writing runs on the database owner worker.
Cancellation, decoding, server or I/O errors leave the destination unchanged. A
failed dispatched stream closes the connection so unread TDS data cannot leak
into the next operation. An active user transaction is refused before dispatch.

## Pending qualification

The focused live test now checks6,001rows beyond the preview limit, ignored page
offset, exact JSON binary values, identity/computed-column SQL round trip, filtered
empty CSV headers and unchanged destination on pre-dispatch cancellation. It is
passed. Additional genuine tests verified a40MiB aggregate export beyond the
32MiB per-response budget, rejected a24MiB single row without replacing the
existing file, cancelled a lock-blocked SELECT without publication and verified
normal post-export session reuse. Logs:
`target/connection-expansion/sqlserver-details/streaming-export-live.log`.

A subsequent refinement keeps a fully drained connection usable when only final
file publication fails; its focused assertion is added and pending the next
fixture pass. Concurrent schema-change qualification remains outstanding. Delayed-network measurements and actual native export
workflow screenshots remain required. Schema-bundle DDL is separate unfinished
work; SQL INSERT output targets an existing table.
