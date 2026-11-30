# DynamoDB table and index management

Implemented slice: purpose-built metadata and reviewed operations through
DynamoDB's existing bounded worker. The table list remains the navigation source;
management does not run Scan or fetch items.

Primary API references:

- [CreateTable](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_CreateTable.html)
- [UpdateTable](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_UpdateTable.html)
- [DeleteTable](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_DeleteTable.html)
- [Online GSI operations](https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/GSI.OnlineOps.html)

Implemented workflow:

1. Metadata view shows typed primary keys, billing mode/capacity, deletion
   protection and indexes with projection/status. Reuse the already fetched
   DescribeTable response; an explicit Refresh sends one DescribeTable exchange.
2. Create table: name, typed partition key and optional sort key, on-demand or
   provisioned capacity, explicit review and confirmation. No automatic index
   creation or guessed provisioned capacity.
3. Manage existing table: reviewed capacity/deletion-protection changes; add or
   delete one global secondary index per operation with typed key/projection
   settings. Local secondary indexes cannot be added to existing tables.
4. Delete table: exact typed table-name confirmation, explicit data/index loss
   scope, Safe mode checked at dispatch. Do not silently disable deletion
   protection or retry ResourceInUse failures.

CreateTable/UpdateTable/DeleteTable acknowledge asynchronous work. Show returned
CREATING/UPDATING/DELETING state; do not equate acceptance with completed work.
Refresh status only on user action, and do not offer a non-ACTIVE index for Query.
Existing table primary keys and index key definitions are immutable; replacement
is a distinct create/delete operation, never a misleading edit form.

Before changing an existing resource, reuse a current metadata snapshot or perform
one explicit DescribeTable on opening management when absent. Each reviewed write
is one API exchange; there is no routine ping, follow-up polling or implicit Scan.
DynamoDB DDL APIs do not provide an optimistic revision condition: disclose that
reviewed state can change concurrently, preserve deterministic conflict errors and
require explicit state reconciliation after an unknown transport outcome.

Validation evidence:

- Payload/schema/capacity/projection validation tests pass. Workspace tests cover
  Safe mode dispatch, acknowledgement after cancellation, and modal bounds at
  500 and 1280 points. Explicit absent-table reconciliation clears stale rows
  and selection while retaining query drafts.
- Disposable DynamoDB Local 3.3.2 lifecycle passed in 2.31 seconds: create,
  add INCLUDE GSI, switch table/GSI to provisioned capacity, delete GSI,
  reject protected table deletion, explicitly disable protection, then delete.
  Logs are in `target/connection-expansion/dynamo-management/`; fixture removed.
- Six actual native views inspected in `target/connection-expansion-review/`
  under `dynamo-management-table-*.png`: metadata, create, create review (light),
  GSI review, deletion confirmation, and unknown outcome. Narrow review content
  scrolls above fixed confirmation/apply controls.
- New release CPU workload `dynamodb_management_frame_benchmark` covers metadata,
  actual focused typing, reviewed GSI JSON, and unknown outcome at 500/1280 points,
  including first and post-idle frames. Timing qualification is pending.

Cloud billing, IAM, and asynchronous GSI backfill timing are not qualified by
DynamoDB Local. Local indexes at table creation and TTL are implemented in the extension below;
backups, streams, and tags remain subsequent functional-depth work.

## Local indexes at creation (next validation checkpoint)

Create-table form now includes up to five local indexes, each with its own typed
sort key and projection. The table partition key is reused, capacity is shared,
and attribute definitions are deduplicated with type conflicts rejected. INCLUDE
entries count toward the combined 100-entry projection budget. The UI explains
immutable lifetime and the 10 GB item-collection consequence. Source and fixture
are implemented; the extended Local lifecycle and native form capture are pending.
See [AWS local-index guidance](https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/LSI.html).

TTL planning uses a separate explicit details action because TTL metadata is absent
from DescribeTable: one DescribeTimeToLive exchange on opening/refresh, one reviewed
UpdateTimeToLive write. It must not add a request to normal table browsing. AWS TTL
transitions can take an hour and expired-item removal is asynchronous; no automatic
write replay or polling. See [UpdateTimeToLive](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_UpdateTimeToLive.html).

TTL source is now implemented: read-only status is available in Safe mode; reviewed
changes still require Safe mode off. Enabling requires typed table confirmation,
uses an exact top-level Number attribute name and explains automatic expired-item
deletion. Enabled attributes cannot be renamed without a separate disable;
ENABLING/DISABLING states reject new changes locally. Unknown results retain the
review and reconcile through a fresh TTL-specific request. Payload/transition tests
pass; actual TTL Local qualification and native capture are recorded below. All ten
management scenes have passing modal/footer geometry checks at 500/1280 points.

Projection validation includes the API's 20-entry per-index limit in addition to
100 entries across indexes; see [Projection](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_Projection.html).

## Subsequent recovery work (not implemented)

Keep recovery in a separate metadata subview so ordinary Query/Scan does not gain
requests. Read PITR with DescribeContinuousBackups only on opening/refresh;
UpdateContinuousBackups is one reviewed operation with an explicit 1–35-day recovery
period. Disabling recovery or shortening retained history needs clear consequence
review. Distinguish the overall continuous-backup status from PITR being enabled.
[API reference](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_UpdateContinuousBackups.html).

On-demand backups should use bounded 100-entry ListBackups pages, retaining opaque
ARN cursors under a length cap. A reviewed CreateBackup returns acknowledgement,
not completion; persist the returned ARN and never infer a unique backup from its
friendly name after an unknown outcome. AWS documents an approximate capture
window rather than causal consistency, which belongs in backup review copy.
[ListBackups](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_ListBackups.html),
[CreateBackup](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_CreateBackup.html).

## Extended qualification

DynamoDB Local 3.3.2 extended lifecycle passed in 2.35 seconds: create with a local
index, describe/enable/describe TTL, create GSI, change table/GSI capacity, delete
GSI while retaining LSI, refuse protected deletion, explicitly unprotect and delete.
The disposable fixture and network were removed. Logs: `extended-live.log` and
`extended-server.log` in `target/connection-expansion/dynamo-management/`.

All five focused management tests pass, including 20-attribute projection limits.
Native LSI creation and TTL forms (500 points dark) and both reviews (1280 points
light) were inspected. Controls remain reachable and the footer stays outside
scrolling content. An empty light-theme exact-name confirmation field needed an
explicit placeholder; the corrected native capture is recorded below. TTL server
transition timing and real expired-item deletion are not qualified by Local.

## Release CPU checkpoint

Five serial alternating runs on Apple M4 Max/macOS 27.2.1, Rust 1.99.1 release
thinLTO/codegen-units 1, scale 1, height 760. Pre-management baseline was the preserved
item-write candidate (SHA `ef0f1da634499fccbb47220737a2525395dcebb388149e2ab4df6dfec78427dd`);
new candidate SHA `59ce8da11365d28611d5f6e4bc55cd648b88bdefe83be2691bffee011224023b`.
All six equivalent workspace/query-builder metrics remain below the 10% p95 gate;
maximum median increase 4.94% (760-point query builder). New management workload has
no prior equivalent and is reported absolutely:

| Width | p50 | p95 | p99 | Median max | Worst max |
|---|---:|---:|---:|---:|---:|
|500|0.075833ms|0.096166ms|0.119708ms|0.196834ms|0.197875ms|
|1280|0.090792ms|0.109916ms|0.128167ms|0.186958ms|0.195709ms|

Each run measures 340 frames after 20 warmups across six representative metadata,
form/actual-typing, review, unknown-state, LSI and TTL scenes. Median cold first
frame 1.130250/0.807708ms and post-idle frame 0.072500/0.085958ms (500/1280). This is
CPU layout+tessellation, not input-to-display or 60/120Hz native frame evidence.
Raw samples, first-frame logs, source hashes and environment are retained under
`target/connection-expansion/dynamo-management/ui/`. The final native light TTL
confirmation screenshot includes its visible exact-name placeholder.
