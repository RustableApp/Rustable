# Opt-in native ARM SQL service fixtures

Run these fixtures one at a time, outside performance measurements. All endpoints
are fixed loopback ports; tests require explicit environment opt-ins and cannot
be redirected to a user's server. Container removal discards fixture data. These
are functional checks with TLS disabled, not authentication/TLS or WAN benchmarks.
No live pass is claimed until execution is recorded in the expansion ledger.

## ClickHouse

Official image `clickhouse/clickhouse-server:25.8.12.129` includes ARM64, verified
via the [Docker Hub tag API](https://hub.docker.com/v2/repositories/clickhouse/clickhouse-server/tags/25.8.12.129).
The small read-only configuration mount limits background scheduling threads;
it contains no host secrets. Public test credentials apply only to loopback48123.

```sh
docker compose -f tools/database-fixtures/clickhouse.yaml up -d --wait
RUSTABLE_CLICKHOUSE_QA=1 mise exec -- cargo test --lib db::service_sql::live_tests::clickhouse_native_http_readonly_catalog_and_browse -- --ignored --nocapture
docker compose -f tools/database-fixtures/clickhouse.yaml down -v
```

Checks actual HTTP JSONCompact metadata and values, empty headers, exact decimal
text, catalog/definition/browse, server-enforced readonly rejection (bypassing the
client classifier), and explicit resource-overflow failure.

## CockroachDB

Official image `cockroachdb/cockroach:v25.4.21` lists ARM64 in its
[published tags](https://hub.docker.com/r/cockroachdb/cockroach/tags).
The fixture uses an insecure single node, a bounded memory store, and port54330.

```sh
docker compose -f tools/database-fixtures/cockroach.yaml up -d --wait
RUSTABLE_COCKROACH_QA=1 mise exec -- cargo test --lib db::postgres::compatible_tests::cockroach_native_catalog_readonly_and_transactions -- --ignored --nocapture
docker compose -f tools/database-fixtures/cockroach.yaml down -v
```

Checks the real compatible protocol path, catalog/browse/definition, exact decimal
text, empty headers, explicit rollback and native owned-transaction read-only rejection
inside the failure-gated extended-protocol Sync group. PostgreSQL simulation alone
does not establish CockroachDB behavior.

## Optional libSQL

The [official package](https://github.com/orgs/tursodatabase/packages/container/package/libsql-server)
provides commit `3ec6803` and ARM64 manifest
`sha256:e45e70a707310272d3ce58fae6a7d8e420074da21022f594bbb3529e5e9d8ff4`.
The fixture pins both, uses loopback48081, and has no configured authentication.

```sh
docker compose -f tools/database-fixtures/libsql.yaml up -d
# Wait for the HTTP service to accept connections before running the test.
RUSTABLE_LIBSQL_QA=1 mise exec -- cargo test --lib db::service_sql::live_tests::libsql_native_hrana_readonly_and_catalog -- --ignored --nocapture
docker compose -f tools/database-fixtures/libsql.yaml down -v
```

Checks actual Hrana description classification and per-request stream closure,
persistent schema/data, empty headers, BLOB decoding and catalog/browse. Safe mode
uses describe+close then execute+close (two exchanges); no unsupported PRAGMA is
sent. The classifier is not a runtime authorizer; use read-only credentials for a
server permission boundary.
It does not establish Turso cloud token authentication or replica behavior.

For a serial 30 ms HTTP-delay comparison against equivalent Safe-off SELECT:

```sh
mise exec -- python3 tools/database-fixtures/libsql-delay-proxy.py
# In another shell, with the fixture still running:
RUSTABLE_LIBSQL_QA=1 mise exec -- cargo test --lib db::service_sql::live_tests::libsql_native_delayed_classification_budget -- --ignored --nocapture
```

The fixed loopback48082 proxy forwards only to disposable loopback48081, adds
15 ms each direction, and emits one JSON line per actual HTTP request. Stop it
with Ctrl-C afterwards. The test checks equal results, cold and warm timings,
failed description closure and subsequent successful reuse. Protocol fixtures
separately cover cancellation with close already queued; cancellation is not a
claim that server execution has stopped.
