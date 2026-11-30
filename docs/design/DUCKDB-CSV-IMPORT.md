# DuckDB reviewed CSV import

The shared CSV window now supports writable DuckDB connections. It captures an immutable source snapshot, previews bounded rows, maps source columns to fresh destination metadata, shows a parameterized import command and named source samples, and requires explicit confirmation with Safe mode off. The existing shared SQL window and protection flow remain in use.

## Execution and fidelity

The database worker owns one transaction, refreshes the current table metadata inside it, validates the reviewed columns and generated-column flags, and reuses cached bound INSERT statements in batches of at most 64 rows and 32,767 parameters. Batches retain at most about 1 MiB of source text, except a single record may reach the shared 2 MiB record limit. The CSV visitor streams records with its existing 2 MiB per-record and 2,048-column bounds; it does not retain the complete file. Duplicate source rows are not deduplicated. Constraints apply to each inserted row. Unmapped columns retain database defaults; generated columns cannot be mapped.

Exact integer and DECIMAL conversion is checked without passing through floating point. Nonzero excess decimal scale, precision overflow, fractional integers, integer overflow, and unsigned negative numbers are rejected before insertion. FLOAT/DOUBLE remain approximate database types; implicit overflow and underflow to zero are rejected, while explicit NaN/infinity are allowed. BLOB columns accept even-length hexadecimal text, matching Rustable's CSV export; the reviewed SQL explicitly uses `from_hex(?)`. Text remains UTF-8 text, including embedded NUL. UUID and enum labels are validated by the engine.

Dates currently require ISO YYYY-MM-DD. Time/timestamp input requires seconds, respects the destination's fractional precision, and rejects timezone offsets for timezone-free types instead of silently dropping them. The database validates actual calendar/time ranges. Nested values, intervals and other unverified conversions fail clearly. This is an explicit import type boundary, not a claim that every DuckDB type has a complete editor.

A schema mismatch, invalid record, constraint error or observed cancellation rolls back all inserted rows. A scoped interrupt watcher uses the actual operation flag and is joined before cleanup/finalization, so an old cancellation cannot interrupt a later operation. Cancellation arriving after finalization begins does not turn a confirmed commit into a failure. A commit error is reported as unconfirmed and never automatically replayed. Sequence counters or other nontransactional effects of user-defined defaults are not promised to roll back.

No remote exchanges are added: DuckDB is embedded. Existing PostgreSQL/MySQL CSV execution and protocol paths are unchanged. No `COPY` filesystem access or external-access setting is enabled.

## Verification

Five focused tests passed from the native shared executable on 2026-11-29:

- 1,200-row import and actual shared CSV export/import roundtrip, exact DECIMAL(38,8), hexadecimal BLOB, reordered columns, defaults and generated readback.
- Invalid second records, constraint violations, generated mapping and schema changes leave no inserted rows.
- Cancellation waits until an observer sees sequence progress from at least two real batches, then verifies rollback of all inserted rows and successful connection reuse; an existing user transaction is refused.
- NUL/Unicode text, NULL mapping and timestamp fidelity are verified; malformed records and nonzero excess timestamp precision roll back prior rows.
- Exact numeric boundaries and temporal precision/Unicode rejection.

Float-underflow edges also pass. The final five-test suite took 1.61 seconds in debug after batching, versus 7.00 seconds for the earlier four-test single-row implementation. These functional test durations are not a controlled release benchmark. Native capture scenes are `import-preview`, `import-review`, and `import-saved` using `RUSTABLE_DUCKDB_EDIT_CAPTURE` and `RUSTABLE_DUCKDB_EDIT_SCENE`. They use an actual disposable DuckDB file, the captured CSV worker path, current table metadata, shared review UI and real imported readback. Native captures were inspected at `target/connection-expansion-review/duckdb-import/preview-1100.png` (dark), `review-760-light.png` (narrow light), and `saved-1100.png` (dark). The preview mapping and narrow review command/source rows/confirmation controls fit. Actual confirmation imported two rows and read back default/generated values. The saved grid retains the existing shared default-width limitation: long names and exact decimals are truncated until the user fits columns; this capture does not claim that general grid behavior is fixed.

## Next schema/index slice

Do not enable the broad schema-edit capability yet. First add on-demand current-table index and constraint details from DuckDB's own catalog, preserving schema-qualified names and expressions. Then extend the existing reviewed `ChangePlan` pipeline with explicit create/drop-index plans, validate identifiers and current definitions again inside the owned transaction, and test rollback/reconnect behavior using the embedded engine. Unique indexes must fail atomically on duplicate existing rows.

Column/table DDL requires a separate capability audit: DuckDB's ALTER restrictions, dependencies, generated expressions and table-rebuild behavior must be reflected in the review. No SQLite-style rebuild can be silently reused. Preserve constraints, sequences/default dependencies and foreign keys; reject transformations whose preservation cannot be proven. The current SQL bundle exporter is not a general schema migration engine.
