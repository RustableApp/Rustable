# SQL Server index management: integration qualification

SQL Server now uses the shared index inspector, ordered-key/uniqueness editor,
and review dialog for CREATE NONCLUSTERED INDEX and DROP INDEX. Row edits and
index changes are staged separately; constraint-backed indexes cannot be dropped
through the ordinary index action. Safe mode and existing review protections apply.

Review refreshes scoped metadata and schema signatures in one catalog batch.
Apply combines stable-order table locking, signature validation and DDL in one
owned transaction and SQL batch. It refuses a user transaction, rolls back the
whole batch on a statement failure, and never automatically retries an uncertain
write. Index DDL changes the signature, so the row-edit post-write equality check
is not reused. Healthy network budget: one review exchange, one apply exchange;
only error recovery adds status/rollback exchanges. Delayed-network measurement
is still pending.

The identity guard performs a real TOP(1) scan with TABLOCK/HOLDLOCK, retaining
shared table locks even on empty tables. These prevent schema replacement during
validation/apply while allowing concurrent reads. DDL upgrades locks as required.
[Microsoft's CREATE INDEX documentation](https://learn.microsoft.com/en-us/sql/t-sql/statements/create-index-transact-sql?view=sql-server-ver17)
distinguishes offline nonclustered creation's shared lock from operations needing
schema-modification locks. The initial stronger exclusive guard was replaced
after genuine-fixture evidence established the shared guard's behavior.

## Verified

The integrated public plan/apply dispatch passed both genuine SQL Server tests
in 3.90 seconds, recorded in
`target/connection-expansion/sqlserver-details/index-integrated-live.log`:

- Create/drop and ordered keys; unique failure rolls back an earlier creation.
- Constraint protection and stale-schema rejection.
- Writer-session shared lock observation on empty and populated tables, successful
  concurrent reads, and rejected competing DROP during the guarded interval.

The shared pending-kind regression passed in 0.10 seconds
(`index-ui-gating.log`), covering DuckDB and SQL Server separation and preserving
existing PostgreSQL behavior. A preliminary independent SQL fixture probe is
retained in `shared-index-lock-probe.json`. Its first exploratory attempt assumed
one lock partition and failed; the corrected probe and integrated tests do not
make that assumption. The initial exclusive-lock tests are separately retained
in `index-initial-live.log` and do not qualify the final shared guard.

## Remaining release gates

Uncertain transport outcomes and concurrent lock-upgrade/deadlock recovery;
measured delayed-network budget; native narrow/wide light/dark review and saved
inspector captures. Online/resumable index administration requires distinct
transaction/edition handling and is not implemented by this offline workflow.
The preceding shared UI benchmark snapshot predates these controls; it is not
qualification evidence for the new index interaction.

### Cancellation finding and native progress

The stronger after-first-DDL cancellation test initially failed the intended
reusable-session assertion: Attention draining stopped at a complete response
message before the separate acknowledgement, so the driver safely disconnected.
`target/connection-expansion/sqlserver-details/index-cancellation-diagnostic.log`
retains that original failure. The patched test now passes in 1.28 seconds,
including strict Idle state, rollback of the first actual CREATE INDEX, retained
user cancellation and released locks. No assertion was weakened.

The local Tiberius patch is based on the verified published crates.io 0.13.0 package
SHA-256 `e07324791de2bdaed058af4aa433a0b5ec5c0beac407a9797419c19805df2415`,
with both upstream MIT and Apache-2.0 licenses retained. See
[the patch record](../../vendor/tiberius/RUSTABLE-PATCH.md) for exact source
provenance (the published package reports dirty Git metadata), changed files and
protocol references. [MS-TDS 4.19.2](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-tds/f8aa004e-bf76-4f94-bd5b-39597a888146)
allows a final ordinary DONE before DONE_ATTN. The dedicated Attention drain now
continues across those message boundaries, while ordinary result completion is
unchanged. It still requires a genuine acknowledgement within the caller's
existing deadline. Interrupted partial-token decodes now poison the connection;
a wait before consuming the first token byte remains recoverable.

Framed tests pass for multi-message acknowledgement, an already-consumed prior
response, missing/malformed acknowledgement rejection, unchanged ordinary message
completion, and manually polled partial-token cancellation. The four new Attention
cases plus four existing Attention tests pass; the separate partial-token case
passes. Actual SQL Server 2022 TLS/catalog/transaction/error/reuse checks pass in
0.87 seconds (WAITFOR cancellation 213 ms, Idle), and reviewed-row cancellation/no
replay passes in 0.76 seconds. Evidence is under
`target/connection-expansion/sqlserver-details/attention-protocol/`:
`attention.log`, `partial-token.log`, and
`live-{index-cancel,healthy-error,row-cancel}.log`.

No healthy-path server exchange was added: review remains one exchange and apply
one exchange. Attention and authoritative transaction-state recovery remain
exceptional paths only. These are correctness and local functional timings,
not delayed-network latency qualification. Full unknown transport-outage handling,
deadlock scenarios and delayed-network measurement remain separate release gates.

Actual native create/apply/readback succeeded in `sqlserver-index/saved-1100.png`.
The light draft exposed a borderless name input and weak staging action. Shared
input framing and primary Stage styling are applied; follow-up inspection caught
an excessively tall footer from unconstrained horizontal layout. The corrected
footer is being rebuilt for another actual capture. Visual work is not yet done.
