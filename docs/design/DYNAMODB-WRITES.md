# DynamoDB reviewed item writes

Scope: create, edit and delete individual typed JSON items, through the existing
bounded worker and shared inspector styling. No implicit Scan or bulk writes.

AWS NoSQL Workbench separates Put/Update/Delete in its operation builder:
https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/workbench.querybuilder.operationbuilder.api.html
AWS conditional writes operate atomically on named attributes:
https://docs.aws.amazon.com/amazondynamodb/latest/developerguide/Expressions.ConditionExpressions.html
https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_UpdateItem.html

- Create: typed JSON review; conditional PutItem requires the primary key absent.
- Edit/delete: explicit strongly consistent GetItem before opening review, using
  base table primary keys even when browsing a secondary index/projected result.
  This adds one exchange only when starting a mutation. It avoids treating partial
  index attributes or stale eventually consistent pages as the edit snapshot.
- Edit: UpdateItem patches only changed top-level attributes. Conditions compare
  original touched values, or absence for added fields. Unchanged fields and
  concurrent unrelated additions are preserved. Primary keys cannot change.
- Delete: conditions compare every observed attribute, plus existence. DynamoDB
  cannot condition the complete top-level map against an original snapshot;
  concurrently added attributes cannot be detected and will also be deleted.
  The confirmation states this limitation rather than claiming full-item locking.
- A reviewed write is one signed API exchange, cold/warm alike. No ping, retries,
  automatic replay, or implicit follow-up Scan. Transport failure/cancellation
  after dispatch has unknown outcome; retain draft, block resubmission until an
  explicit strongly consistent reload/reconciliation. HTTP success is retained
  even if cancellation raced the response.
- JSON retains AttributeValue types and exact number strings. Bounded parser,
  depth, item/request/expression limits; no whole-result work per frame.

Acceptance: local payload/type/conflict tests, real DynamoDB Local conditional
create/update/delete/conflict verification, timeout/cancellation unknown-state
checks, actual native review/editor screenshots, then coordinated release UI
workload for the new editing/review interaction. These checks are pending until
recorded below; read-only benchmark evidence does not qualify editing.

## Qualification checkpoint

- Focused current debug executable: 17 Dynamo tests passed, five opt-in workloads
  ignored. Coverage includes conditional payloads, exact numeric strings,
  duplicate JSON rejection, lost acknowledgement with no retry, explicit conflict
  classification, cancellation races, modal shortcut isolation, and oversized
  Unicode paste rollback. The separate Safe mode/close guard test passed in the release executable;
  the global app close guard also passed.
- DynamoDB Local 3.3.2 ARM64: real conditional create, conflicting create,
  patch preserving a concurrent unrelated addition, immutable exact 38-digit key,
  stale patch/delete conflicts and successful delete passed in 0.59 seconds.
  This is functional qualification, not a WAN latency benchmark. The disposable
  container and network were removed afterward.
- Raw test/server/image evidence: `target/connection-expansion/dynamo-writes/`.
- Actual native dark 500-point review/delete/unknown-outcome/default-safe scenes
  and light 1280-point typed editor were inspected. Fixed footers remain visible;
  before/after values and the delete limitation are readable. Images are under
  `target/connection-expansion-review/verified-mutation-dynamo-*.png`.
- New item editor CPU workload covers typing, review, reconciliation and first
  use/after idle at narrow/wide widths. Release measurements are recorded below; older
  read-only timings do not qualify this workflow. Native input-to-present timing,
  120 Hz/mixed-DPI interaction and AWS production authentication remain unmeasured.

Safe mode defaults on and is checked again at dispatch. Window-close guards retain
pending drafts and unknown outcomes; pending writes cannot be discarded. Oversized
pastes reject the entire insertion and restore the previous draft, including any
selected text, rather than silently truncating. Item preview rows are not silently
refreshed after a write: the successful outcome explains that the visible query
results must be refreshed explicitly.

## Release CPU checkpoint

Five alternating baseline/candidate runs on Apple M4 Max, macOS-27.2.1-arm64-arm-64bit-Mach-O; release profile, headless egui at 1×, 760-point height. Workspace/editor use 20 warmups + 160 samples; query builder uses 20 + 180. Baseline is the preserved pre-mutation logo/Greenplum-qualified release executable (SHA-256 `99b8f4c59a9634b052abc87760cc72ab012f72a6f41f52a5fad3ff5f9133fd73`), candidate `ef0f1da634499fccbb47220737a2525395dcebb388149e2ab4df6dfec78427dd`. Shared workloads retain identical fixture/input logic; the added controls are included in candidate cost.

| Scenario | Baseline p95 ms | Candidate p95 ms | Change |
|---|---:|---:|---:|
| dynamodb/query-builder/1280 | 0.081458 | 0.083709 | +2.76% |
| dynamodb/query-builder/500 | 0.064250 | 0.069917 | +8.82% |
| dynamodb/query-builder/760 | 0.067750 | 0.070708 | +4.37% |
| dynamodb/workspace/1280 | 0.080291 | 0.083458 | +3.94% |
| dynamodb/workspace/500 | 0.065917 | 0.067750 | +2.78% |
| dynamodb/workspace/760 | 0.066291 | 0.068583 | +3.46% |

All six shared comparisons remain below the unchanged 10% investigation threshold. New editor workloads have no prior equivalent and are absolute measurements:

| Editor width | p50 ms | p95 ms | p99 ms | Median run maximum ms |
|---|---:|---:|---:|---:|
| dynamodb/item-editor/1280 | 0.090458 | 0.111625 | 0.126708 | 0.153167 |
| dynamodb/item-editor/500 | 0.074458 | 0.097792 | 0.112167 | 0.154291 |

The editor workload cycles typed input, review and unknown-outcome scenes with first-use/after-idle records. These are small representative documents, not near-budget 512 KiB input qualification. Raw sorted samples, p50/p95/p99/max, first/idle logs, toolchain/platform and binary hashes are retained in `target/connection-expansion/dynamo-writes/ui/`. No competing build, fixture work or benchmarks ran during timings. CPU work is not native input-to-present latency.
