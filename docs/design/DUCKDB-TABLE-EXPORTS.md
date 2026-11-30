# DuckDB full-table export slice

Implemented and verified in the focused embedded-engine tests. This uses the existing export dialogs and shared atomic row writers; it does not enable DuckDB external access or run server-side COPY to arbitrary paths.

The operation reads fresh table metadata, apply the selected filter/sort, and stream every matching row through Arrow batches. Browse offset/page size must not limit a full-table export. Empty exports retain headers/valid JSON structure. Values are bounded per cell/row, with no whole-result collection. CSV and JSON use existing Rustable conventions: exact DECIMAL values remain decimal text (JSON strings), and BLOBs retain bytes through the shared encoder. SQL omits generated columns and uses DuckDB-specific BLOB/NUL-text construction instead of the incompatible SQLite/PostgreSQL literal variants.

DuckDB documents [from_hex and decode](https://duckdb.org/docs/current/sql/functions/blob). The current [BLOB type documentation](https://duckdb.org/docs/2.0/sql/data_types/blob) specifically introduces SQL `X'…'` BLOB literals in DuckDB2.0; Rustable's bundled1.2 engine therefore requires real roundtrip validation and the older explicit conversion functions. Other dialect encodings must remain unchanged.

A read-only owned transaction binds metadata and rows to one operation and prevent hidden side effects in views/generated expressions. Existing explicit transactions are refused rather than silently committed. Cancellation interrupts native work and prevents publication; the watcher must finish before rollback. Shared same-directory staging preserves any prior complete destination on encoding, query, cancellation or cleanup errors.

Destination validation rejects the open database, attached database paths, WAL files, and live temporary-directory contents, including symlink/hardlink aliases. DuckDB's [files-created documentation](https://duckdb.org/docs/current/operations_manual/footprint_of_duckdb/files_created_by_duckdb) identifies the WAL and spill-directory ownership. Path metadata is local and bounded; there are no database network exchanges. Atomic publishing must happen only after successful read cleanup.

Focused acceptance: more than one table page in CSV/JSON/SQL with filter/sort; empty outputs; executable SQL roundtrip for exact high-precision DECIMAL, arbitrary BLOB bytes, NUL/Unicode/quotes/backslashes and generated columns; in-flight cancellation preserving a prior destination and allowing connection reuse; oversized-cell rejection; database/WAL/hardlink/symlink rejection; ordinary safe export to a new file. Full database migrations, CSV import and arbitrary query-grid lineage remain separate work.


## Verified implementation

Six focused real-engine export tests passed (1.17 s): all rows beyond paging with restrictive filters/sort; empty CSV/JSON; exact SQL roundtrip; native interruption/oversized-cell atomic failure and reuse; main/attached database, WAL, spill directory and aliases protected; unknown generated metadata fails closed; shared schema+data bundle restores a custom schema, generated column and separate index. Five reviewed-edit regressions passed after sharing the same bounded Arrow decoder, and the existing Safe/spilled-result regression passed. The existing SQLite combined SQL export roundtrip also passed after the additive SQL encoder change.

The shared SQL export changes are limited to adding `Dialect::DuckDb`, choosing `from_hex` for that dialect's BLOBs and `decode(from_hex(...))` for its NUL-containing text. Existing SQLite/PostgreSQL/MySQL branches retain their output. Values are bound/streamed; no DuckDB extension installation or external-access setting changed.

The existing sidebar export dialog also exposes “Include SQL schema” when full-table export is enabled. The DuckDB implementation therefore supplies qualified CREATE TABLE and CREATE SCHEMA definitions plus bounded separate index definitions, deferred until after row inserts. This supports the existing export option; it does not add a schema-edit interface. As the common SQL-bundle header states, external dependencies and permissions are not bundled: referenced user-defined types, sequences/macros and independently referenced tables must already be available or exported separately. This is not a whole-database backup with a cross-table transaction snapshot.

Nested LIST/STRUCT/MAP/UNION values currently fail SQL-insert export explicitly rather than emitting an unverified literal. CSV/JSON preserve their current displayed string representation. JSON exact DECIMAL/HUGEINT values remain strings and BLOBs use byte arrays, following shared export conventions. These representation limits remain explicit; import and schema migration are separate work.
