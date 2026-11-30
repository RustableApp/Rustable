# PostgreSQL-protocol product adapters

Amazon Redshift, CockroachDB, and Greenplum have distinct profiles and adapters.
They reuse PostgreSQL TLS identity checking, SSH transport and cancellation, but
not PostgreSQL's modern system-catalog queries. Catalogs use information_schema
with schemas and selected-schema columns returned together. The SQL editor and
read-only table browser use text protocol results so custom/vendor types do not
trigger pg_type lookups or binary-decoding assumptions.

## Product differences

| Product | Default port/database | SQL handling | Server Safe mode |
| --- | --- | --- | --- |
| Amazon Redshift | 5439 / dev | Redshift strings always interpret backslashes; dedicated splitting and Redshift parser/filter escaping | Owned `BEGIN READ ONLY`, query and `ROLLBACK`, idle sessions only |
| CockroachDB | 26257 / defaultdb | PostgreSQL syntax and wire protocol; no automatic transaction retries | Owned `BEGIN READ ONLY`, query and `ROLLBACK`, idle sessions only |
| Greenplum | 5432 / postgres | PostgreSQL syntax with portable catalogs instead of recent attgenerated/attidentity assumptions | Owned `BEGIN READ ONLY`, query and `ROLLBACK`, idle sessions only |

[Redshift documents BEGIN READ ONLY](https://docs.aws.amazon.com/redshift/latest/dg/r_BEGIN.html)
as granting the transaction read-only permissions. Its official JDBC implementation
uses that transaction mode or session `SET readonly=1`; the adapter now explicitly
owns the read-only transaction instead of assuming the session setting affects the
current implicit Sync group. Redshift omits `standard_conforming_strings`, which
its official metadata implementation says does not exist. CockroachDB/Greenplum
include string-mode setup for correct statement/filter interpretation. No
PostgreSQL-only startup options such as lock_timeout are sent.

BEGIN READ ONLY, optional string setup, user statement and ROLLBACK share one
extended-protocol Sync group. A rejected setup skips the user statement. Error
responses can skip the trailing ROLLBACK, so only that exceptional path issues a
separate cleanup exchange. Safe queries and browsing refuse to run inside a user's
existing transaction; COMMIT/ROLLBACK bypass setup for recovery. There is no
unprotected fallback, automatic replay or change to the established PostgreSQL
driver. Source-supported behavior and protocol simulation do not establish actual
Redshift/Greenplum version compatibility; native certification remains outstanding.

## Exchange budget

Ordinary editor statement, table browse, catalog refresh and schema selection:
**one exchange each on an established connection**, for both cold and warm custom
types. TLS/login are additional at connection creation. A script with N statements
uses N exchanges because statements can depend on preceding writes/session state.
No describe-before-execute, type lookup, routine ping or statement cleanup wait
is added. Exceptional error responses may need a protocol Sync drain before
publishing authoritative transaction state. Cancellation uses the existing
separate cancellation connection only when requested.

The additive vendor APIs encode setup Parse/Bind/Execute, query
Parse/Bind/Describe portal/Execute, owned rollback and one Sync. Redshift uses
`query_text_bounded_read_only_without_string_setup`; CockroachDB/Greenplum use
`query_text_bounded_read_only`. Unsafe/recovery paths retain the prefix API.
Existing PostgreSQL call sites remain unchanged. The shared text stream additionally consumes NoData portal descriptions so transaction/DML statements remain in the same response. Catalogs contain only
text/integer result fields. Returned rows and bytes are bounded and excess rows
are drained, so unread results cannot deadlock type lookups.

## Current scope

Implemented: saved profiles, SQL password authentication, verified TLS/SSH,
catalog/schema browsing, query results including empty metadata, table paging,
sorting/filtering, explicit transactions, cancellation, and view definitions.
CockroachDB uses SHOW CREATE TABLE, and Redshift uses SHOW TABLE for table DDL.

Not implemented: IAM/SSO/cloud credential exchange, inline grid edits, bulk CSV
import/full-table exports, index/foreign-key editing, and product-specific
cluster administration. information_schema limits sidebar discovery to relations
visible there; Redshift external/datashare/late-binding metadata is not yet
expanded through SVV views. Catalogs larger than 5,000 schema/column entries produce an explicit
scope error. Editor rows are bounded to 5,000 per statement and 16 MiB per script;
this differs from PostgreSQL's complete-result disk-spooling path.

The disposable PostgreSQL protocol test validates cold/warm exchange counts,
empty/custom-type results, failed-prefix write exclusion, schema/table loading,
transactions, and 30 ms simulated RTT. It validates the transport contract, not
live Redshift/Greenplum parity. CockroachDB native coverage is recorded below. Product environments still need live
TLS, authentication, catalog privilege, syntax and cancellation verification.

```sh
RUSTABLE_POSTGRES_QA=1 mise exec -- cargo test --lib db::postgres::compatible_tests::compatible_text_protocol_and_wan_budget -- --ignored --nocapture
```

Primary sources:

- [Redshift JDBC connection implementation](https://github.com/aws/amazon-redshift-jdbc-driver/blob/master/src/main/java/com/amazon/redshift/jdbc/RedshiftConnectionImpl.java)
- [Redshift metadata escaping](https://github.com/aws/amazon-redshift-jdbc-driver/blob/master/src/main/java/com/amazon/redshift/jdbc/RedshiftDatabaseMetaData.java)
- [Redshift SET](https://docs.aws.amazon.com/redshift/latest/dg/r_SET.html)
- [Greenplum BEGIN and read-only transaction mode](https://docs-cn.greenplum.org/v6/ref_guide/sql_commands/BEGIN.html)
- [CockroachDB PostgreSQL compatibility](https://www.cockroachlabs.com/docs/stable/developer-basics.html)
- [CockroachDB session variable implementation](https://github.com/cockroachdb/cockroach/blob/master/pkg/sql/vars.go)
- [Greenplum standard strings guidance](https://knowledge.broadcom.com/external/article/434750/gpcheckcat-fails-during-orphanedtoasttab.html)

## Local validation evidence (2026-11-29)

Disposable PostgreSQL on loopback port54329, debug test profile, simulated15 ms
per direction (30 ms RTT),7 measured samples after2 warmups:

| Workload | Median | p95 | Comparison |
| --- | ---: | ---: | --- |
| Compatible text editor | 39.97 ms | 43.63 ms | True one-exchange reference43.12 ms median |
| Existing PostgreSQL browse | 46.9 ms | 47.9 ms | Legacy441.7 ms median |
| Existing PostgreSQL table revisit | 42.9 ms | 47.4 ms | Idle and first-load checks passed |
| Existing PostgreSQL editor, repeat | 40.8 ms | 43.7 ms | One-exchange reference41.0 ms median |
| Existing complete6000-row spooled editor, repeat | 72.1 ms | 75.5 ms | Reference41.3 ms median; **threshold failed** |

The compatible protocol suite and existing browse latency suite passed. The
existing editor suite passes its ordinary-query/readback checks but fails its
complete-result spooling threshold (reference median +25 ms) in two runs (first75.4 ms vs44.8 ms reference,
repeat72.1 ms vs41.3 ms). That typed/spooled implementation was not changed by the
compatible adapter work. The same-machine detached baseline at commit `8aa` reproduced this failure:
75.5 ms versus 45.7 ms reference (+29.8 ms), while ordinary queries passed
(42.8 ms versus 40.3 ms). This is an existing threshold failure, not evidence of
a regression introduced by the compatible adapter; the test is not reported as passing.
Thresholds were not weakened. Raw output is retained under
`target/connection-expansion/driver-checks/`.

## CockroachDB native enforcement correction — 2026-11-29

The first actual CockroachDB 25.4.21 test found that a pipelined
`SET LOCAL transaction_read_only=on` did **not** protect the following statement.
The direct write unexpectedly succeeded; the original failing log is retained.
PostgreSQL simulation did not reveal this product-specific semantic difference.

The corrected CockroachDB Safe mode owns `BEGIN READ ONLY`, a bound text-result
query, and `ROLLBACK` in one extended-protocol Sync group. It rejects Safe mode
queries/browsing inside a user's existing transaction; explicit COMMIT/ROLLBACK
remain available. On query failure the server skips the trailing rollback, so
an exceptional cleanup exchange rolls back the owned transaction. There is no
unprotected retry or automatic write replay. Ordinary PostgreSQL call sites
retain their original protocol paths.

Native ARM CockroachDB 25.4.21 now passes actual server write rejection, exact
decimal text, empty metadata, catalog/definition/browse, explicit rollback,
Safe mode refusal inside a user transaction, error cleanup and subsequent
Safe-mode-off writes. Wire counting confirms one ReadyForQuery group for every
healthy editor/catalog/browse operation, before and after the correction. With
15 ms delay in each direction, protected p50 was 42.8 ms (p95 45.8 ms) versus
a true one-exchange reference p50 of 39.4 ms (7 samples, 2 warmups). The correction
adds no sequential healthy-path RTT. Error-only rollback is necessary because
error recovery skips remaining messages through Sync; it cannot be assumed to
have executed. Native TLS/SSH and distributed-cluster behavior remain unverified.

Evidence: `target/connection-expansion/driver-checks/sql-services/`, including
`cockroach-smoke.log` (original failure), `cockroach-smoke-fixed.log` (pass), image
digest and cleanup output. Own fixture container/network were removed.

The ignored `owned_readonly_compatible_wrappers_gate_mutations_and_cleanup` test
covers Redshift and Greenplum adapter paths on disposable PostgreSQL: cold/warm
empty metadata, one healthy Sync, a data-modifying CTE blocked server-side with
error-only rollback, refusal inside user transactions without sending anything,
and later explicit writes/Safe reads. It is protocol evidence, not native product
certification. Headers and converted grid values share the retained-result budget.

The release-review rerun passed both owned-wrapper adapter paths on disposable
PostgreSQL: catalog/browse/editor each one Sync, mutation failure plus rollback two,
existing-user-transaction refusal zero. Compatible editor p50 was41.1ms versus
39.6ms for the true one-exchange reference (30ms simulated RTT,7 measured samples).
Established PostgreSQL browsing passed: refresh42.8ms, revisit39.8ms, first sidebar
load45.8ms (reference38.0ms), including idle cases. Ordinary indexed editor p50
was37.2ms versus40.0ms reference. The complete-result spool subcase still failed
its unchanged reference+25ms threshold:70.6vs42.4ms (+28.2). The original8aa base
already failed75.5vs45.7ms (+29.8); this is not reported as a pass or attributed to
new compatible wrappers. Raw release-review logs are retained with the fixtures.
