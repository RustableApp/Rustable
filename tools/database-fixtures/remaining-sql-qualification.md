# Remaining SQL Docker qualification

Research date: 2026-11-29. Use only disposable fixture data. No cloud account or license registration was performed.

## Genuine Greenplum

`greenplum.yaml` pins the ARM64 manifest of third-party `woblerr/greenplum:7.1.0-ubuntu22.04-v0.14`. The [maintainer's Dockerfile](https://github.com/woblerr/docker-greenplum/blob/master/docker/greenplum/ubuntu22.04/7/Dockerfile) builds Greenplum source 7.1.0 from its upstream-source mirror; this is a real coordinator and two segments, not PostgreSQL with a substituted version string. [Upstream source is archived](https://github.com/greenplum-db/gpdb-archive). This qualification cannot certify newer commercial Broadcom releases or third-party image supply-chain support.

Run with existing mise-managed Docker and Rust tooling:

```sh
mise exec -- docker compose -p rustable-greenplum-qa -f tools/database-fixtures/greenplum.yaml up -d
mise exec -- docker compose -p rustable-greenplum-qa -f tools/database-fixtures/greenplum.yaml logs -f
# Wait for the post-initialization restart and "ready to accept connections".
RUSTABLE_GREENPLUM_QA=1 mise exec -- cargo test --lib genuine_greenplum_catalog_browse_safety_transactions_and_cancel -- --ignored --nocapture
mise exec -- docker compose -p rustable-greenplum-qa -f tools/database-fixtures/greenplum.yaml down -v
```

The fixture exposes only loopback port 43323, limits the container to 2 CPUs/4 GiB and uses fake credentials. Use the default isolated project bridge, not `internal: true`: the local Docker backend suppressed host port publication on an internal-only network. Initialization takes approximately one minute. The test requires the expected genuine server version before creating its disposable table/function. It checks catalog, browse, empty result headers, Unicode/decimal fidelity, actual server refusal of a hidden write during Safe execution, explicit rollback, error recovery, cancellation and reuse. This is functional qualification, not performance/TLS/production-scale certification.

Actual run evidence belongs in `target/connection-expansion/connector-live/greenplum/`; retain native test output, server logs and container inspect before teardown. The first native test correctly returned typed `Integer(1)` for COUNT; an erroneous test expectation was corrected without changing production code.

## Vertica: blocked on a legitimate license

The [official container repository](https://github.com/vertica/vertica-containers) still has historical CE instructions, but the [maintainer's December 2025 explanation](https://github.com/vertica/vertica-containers/issues/64#issuecomment-3642999968) supersedes them: free anonymous CE was withdrawn in favor of a registered time-limited trial or technology-program license. Both historical `vertica/vertica-ce` and `opentext/vertica-ce` Docker Hub repository endpoints returned 404 during this investigation.

An official ARM64 `opentext/vertica-k8s:26.2.0-5-multiarch` manifest exists (`sha256:55e46a08dfb795c09eabc071a84a31b38a6e720a8736f76fb591eb4c8bf19b14`), but public image availability does not supply a license. It was not pulled or started. Do not substitute an unofficial old CE mirror, bypass license checks, register accounts or incur cloud charges. Existing packaged JDBC loading and closed-loopback connection-error checks are useful packaging evidence, not live Vertica qualification.

## What local cloud emulators establish

| Connector | Local option and boundary |
|---|---|
| BigQuery | [goccy emulator](https://github.com/goccy/bigquery-emulator) uses ZetaSQL analysis with embedded SQLite execution. Useful REST/protocol fixtures; not genuine BigQuery IAM, jobs, cost accounting or managed-engine semantics. |
| Snowflake | [Official Snowpark local testing](https://docs.snowflake.com/en/developer-guide/snowpark/python/testing-locally) emulates DataFrame operations, not Rustable's SQL API; raw `Session.sql` is unsupported. [LocalStack's Snowflake service](https://docs.localstack.cloud/snowflake/getting-started/local-development/) is an emulator, not a locally licensed Snowflake warehouse. |
| Athena | [LocalStack Athena](https://docs.localstack.cloud/aws/services/athena/) provisions Presto/Hive for local API emulation. It cannot certify AWS workgroup enforcement, permissions, billing, asynchronous cancellation or exact engine parity. |
| Redshift | [LocalStack Redshift](https://docs.localstack.cloud/aws/services/redshift/) is API/engine emulation. Neither it nor Rustable's PostgreSQL protocol fixture is a genuine Redshift cluster. Do not label a PostgreSQL test as product certification. |
| D1 | [Cloudflare local development](https://developers.cloudflare.com/d1/best-practices/local-development/) explicitly uses the same D1 version via Wrangler/Miniflare/workerd. This is stronger engine evidence than a generic SQLite substitute, but its Workers binding does not expose the authenticated Cloudflare account/database management REST endpoint Rustable uses. A custom bridge would qualify that bridge, not remote REST authorization or service behavior. |

For those cloud connectors, retain bounded exact-wire response fixtures and explicit Preview status. Genuine provider qualification requires an authorized provider environment; disposable Docker alone cannot establish it. No emulator should be represented as a production provider or used to erase this evidence gap.

## Recorded result

2026-11-29: the ignored genuine Greenplum native smoke passed all checks in 0.33 s using the pinned ARM64 image. The live server reported `PostgreSQL 12.12 (Greenplum Database 7.1.0 build dev) ... aarch64-unknown-linux-gnu`. The test's cancellation path completed before its 4-second bound and the same connection successfully executed a subsequent Safe query. No driver production code changed. The owned container, anonymous volumes and test network were removed afterward. This removes the absence-of-any-genuine-Greenplum-test gap; it does not establish TLS, WAN performance, distributed production load, or compatibility with other Greenplum releases. Keep those limits explicit when deciding Preview status.

### Greenplum TLS follow-up

The same pinned genuine engine passed a focused TLS test on 2026-11-29 (0.41 s):

- Public `CompatibleDriver::open` with explicit encryption-only `Require` connected and server `pg_stat_ssl` confirmed encryption.
- Public `VerifyCa` and `VerifyFull` rejected the untrusted disposable certificate using default platform trust.
- An isolated test connector added only the fixture CA, succeeded with matching `localhost`, and rejected `127.0.0.1` against the DNS-only certificate. Hostname verification was not disabled.
- That verified client and TLS connector were placed into the same production CompatibleDriver for Safe execution, catalog loading, cancellation and same-session recovery.

This is transport identity and driver-operation evidence. The PostgreSQL-compatible profile does **not** currently expose a custom CA option: the positive private-CA case used a test-only injection, not a supported profile configuration. No system trust/keychain was modified. No production code changed. TLS is no longer entirely untested, but this does not certify other Greenplum versions, commercial releases, WAN performance, or segment-to-segment encryption.

Reproduction (after the ordinary fixture has completed initialization):

```sh
mise exec -- sh tools/database-fixtures/generate-tls.sh /tmp/rustable-greenplum-new-certs
mise exec -- sh tools/database-fixtures/greenplum-enable-tls.sh rustable-greenplum-qa-greenplum-1 /tmp/rustable-greenplum-new-certs
RUSTABLE_GREENPLUM_QA=1 RUSTABLE_GREENPLUM_TEST_CA=/tmp/rustable-greenplum-new-certs/ca.pem mise exec -- cargo test --lib genuine_greenplum_tls_identity_and_verified_safe_query -- --ignored --nocapture
mise exec -- docker compose -p rustable-greenplum-qa -f tools/database-fixtures/greenplum.yaml down -v
```

Use a fresh certificate directory; fixture certificates expire after two days. Actual evidence: `target/connection-expansion/connector-live/greenplum/native-tls.log`, `tls-setup.log`, `tls-container-inspect.json`, and `tls-server-logs/`. The TLS fixture container, volumes and network were removed after verification.
