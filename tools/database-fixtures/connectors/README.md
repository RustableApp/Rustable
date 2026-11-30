# Disposable Cassandra and InfluxDB smoke fixtures

These opt-in containers bind loopback on unique ports, use tmpfs/in-memory storage,
and never mount user data. Public credentials below are local fixtures only.
Pinned official images have ARM64 builds; these files do not install host tooling.
Do not run containers, image pulls, or smoke tests during timing benchmarks.

Start one fixture at a time from the repository root:

```sh
docker compose -f tools/database-fixtures/connectors.compose.yaml --profile cassandra up -d --wait cassandra
RUSTABLE_CASSANDRA_QA=1 mise exec -- cargo test --lib cassandra_backend::tests::live_disposable_partition_pages -- --ignored --nocapture
docker compose -f tools/database-fixtures/connectors.compose.yaml stop cassandra
```

Cassandra is capped at 2 GiB / 2 CPUs, with a 512 MiB JVM heap. First startup can
need a minute. The test refuses all endpoints except 127.0.0.1:43942 and creates
only keyspace `rustable_qa`. Schema setup runs through the real native driver.
The seeded partition has 101 rows to require two pages; an adjacent partition
verifies isolation, and an injection-shaped text key is bound literally. Plaintext
is explicit only for this fixture. Verified TLS and wrong-IP SAN tests remain a
separate requirement; this smoke test does not establish TLS coverage.

Influx versions run independently (use influx1, influx2 or influx3):

```sh
docker compose -f tools/database-fixtures/connectors.compose.yaml --profile influx2 up -d influx2
RUSTABLE_INFLUX_QA=2 mise exec -- cargo test --lib influx_backend::tests::live_disposable_versioned_reads -- --ignored --nocapture
docker compose -f tools/database-fixtures/connectors.compose.yaml stop influx2
```

The test waits up to 60 seconds for local HTTP health, seeds two tagged time-series
points using line protocol, then uses the actual Session catalog and generated
query path. It also checks empty windows and v2 token rejection. v1 uses port 43861,
v2 port 43862 with organization/bucket `rustable_qa` and public fixture token, and
v3 port 43863. v1/v2 caps are 512 MiB, v3 is 1 GiB. The v3 fixture explicitly disables
authentication only on its isolated loopback port. No production endpoint or
external credentials are accepted by these tests. Test output records the server
version/header where available; retain the image ID alongside validation results.

Remove only these fixture containers after testing:

```sh
docker compose -f tools/database-fixtures/connectors.compose.yaml --profile cassandra --profile influx1 --profile influx2 --profile influx3 down
```

Validated on 2026-11-29 against all four pinned ARM64 images: Cassandra 5.0.9
and InfluxDB 1.13.2 / 2.10.1 / 3.12.3 Core passed their native smoke tests.
Image digests, server output and test logs are retained under
`target/connection-expansion/connector-live`. All fixture containers and the owned
network were removed afterward. Influx v1 runs as UID/GID 1500, reflected in its
tmpfs mount ownership. These are local plaintext correctness checks, not TLS or
delayed-network performance claims.

For disposable Cassandra protocol tracing, set `RUSTABLE_CASSANDRA_PORT=43943`
when starting the fixture and run `python3 tools/database-fixtures/cassandra-protocol-proxy.py
--listen 43942 --upstream 43943 --log <artifact.jsonl>`. The existing opt-in live
test still connects to 43942. `--delay-ms 40` schedules each response independently
without serializing pipelined replies. Logs contain fixture CQL and must never be
used for a user's database. Run serially without competing benchmarks, terminate
the proxy afterward and use the same port environment for compose cleanup.
The additional ignored `cassandra_backend::tests::live_disposable_routing_budget`
test requires the partition fixture to be seeded first and verifies native count
and byte caps reject connection setup rather than falling back to dummy metadata.
