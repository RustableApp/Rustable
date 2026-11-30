# Disposable Elasticsearch and DynamoDB Local checks

These fixtures use verified native ARM64 images with pinned digests. Start only
one service at a time, after timing workloads and other fixture groups finish.
No host tools are installed. No user data directories or cloud credentials are
used. Ports bind loopback; storage is tmpfs or in-memory.

```sh
docker compose -f tools/database-fixtures/search-items.compose.yaml --profile elastic up -d --wait elasticsearch
RUSTABLE_ELASTIC_QA=1 mise exec -- cargo test --lib document_backend::elastic_live_tests::disposable_catalog_search_paging_and_authentication -- --ignored --nocapture
docker compose -f tools/database-fixtures/search-items.compose.yaml stop elasticsearch

docker compose -f tools/database-fixtures/search-items.compose.yaml --profile dynamo up -d dynamodb
RUSTABLE_DYNAMO_QA=1 mise exec -- cargo test --lib dynamodb_backend::live_tests::disposable_schema_query_scan_cursor_and_exact_numbers -- --ignored --nocapture
docker compose -f tools/database-fixtures/search-items.compose.yaml --profile elastic --profile dynamo down
```

Elasticsearch 9.5.6 ARM64 is published by [Elastic's registry](https://www.docker.elastic.co/r/elasticsearch/elasticsearch).
The fixture uses 2 GiB / 2 CPUs and a 512 MiB JVM heap. Security stays enabled;
the public local password and generated scoped API key exercise authentication,
including a rejected password. HTTP TLS is disabled only on the isolated fixture.
The test creates a uniquely named index and alias, checks native catalog/search,
bounded offset pages, exact integers above 2⁵³, nested Unicode documents, empty
hits and cancellation, then removes the index/API key. No cluster-wide deletion
or persistent volume is used. `node.store.allow_mmap=false` avoids host sysctl
changes. Positive TLS verification and 403 privilege cases are separate checks.

[DynamoDB Local](https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/DynamoDBLocal.DownloadingAndRunning.html)
3.3.2 has an ARM64 manifest in the official `amazon/dynamodb-local` image index.
The fixture uses 768 MiB / 1 CPU with a 512 MiB heap, `-inMemory -sharedDb`, and
disabled telemetry. The test uses the production SigV4 request transport with
public dummy keys, creates a unique table/GSI, and checks table/key/index metadata,
Query and explicit Scan pages, an empty filtered page that still has a cursor,
exact 38-digit numbers, binary values, errors and predispatch cancellation.
DynamoDB Local does not establish AWS IAM authorization, real signature rejection,
regional service behavior, TLS, cloud throttling or delayed-network performance.

Validated on 2026-11-29: both tests passed against native ARM64 Elasticsearch
9.5.6 and DynamoDB Local 3.3.2. Build, test, server, image and cleanup evidence is
retained in `target/connection-expansion/search-items-live`. Both containers and
the owned network were removed afterward. The tests accept only their explicit
opt-in and hardcoded fixture loopback ports (49200 and 48000).
