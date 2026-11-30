# DynamoDB file transfer

Implementation plan: ordinary data portability precedes additional recovery,
streams and tagging administration. Use UTF-8 DynamoDB typed JSON Lines (one
AttributeValue map per line), preserving strings, exact numbers, binary values,
sets and nested documents. Exported files can be imported without type inference.

Export offers two explicit scopes: all pages of the current Query, including its
index projection, or a base-table full Scan. Index query exports must identify
projected attributes rather than claiming complete items. Scan requires explicit
review of read-capacity cost. Each page is one request; continue across empty
filtered pages until LastEvaluatedKey is absent. No metadata ping between pages.
Files stream to a sibling temporary file and publish atomically after successful
completion; cancelled/failed exports preserve the old destination. A multi-page
Query/Scan is not a point-in-time snapshot even with strongly consistent reads.
[Query](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_Query.html),
[Scan](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_Scan.html).

Import stages and validates an immutable private file snapshot before review,
with bounded per-line parsing, total disk usage and record count. Preview shows
source/table identity, exact primary keys, counts and create-only policy. It never
silently overwrites existing items. Conditional Put actions are grouped into
TransactWriteItems batches: at most 100 items and conservatively bounded serialized
size below the 4 MB service limit. Each batch is atomic; the entire multi-batch file
is not. Show acknowledged counts, failed/unknown batch row range, and retain the
state rather than automatically replaying writes. Include a fresh per-batch client
request token, but do not treat its 10-minute idempotency window as permission to
retry. [TransactWriteItems](https://docs.aws.amazon.com/amazondynamodb/latest/APIReference/API_TransactWriteItems.html).

Before import dispatch, one explicit DescribeTable verifies the selected resource
identity and key schema. That dependency cannot be folded into the transaction:
DynamoDB conditions cannot compare TableId. This reduces stale-review risk but is
not an atomic table-identity lock. Budget: one preflight metadata exchange plus
one exchange per transaction batch, no per-item ping/read. Cold credentials may
require the configured provider's external exchanges independently. Local delayed
protocol evidence should verify request counts before completion is claimed.

## Implemented checkpoint

The native Transfer menu now exposes reviewed Query export, explicit base-table
Scan export, and create-only import. Parsing, hashing, private snapshot staging,
file dialogs and network operations stay off the UI thread. Export publication
uses a sibling temporary file; import review retains at most 20 complete primary
keys. Limits are 1 MiB per typed JSON record, 1 GiB staged input, 100,000 records,
and 100 actions / 3 MiB serialized payload per transaction. This is a bounded
interchange format, not the AWS S3 import envelope or an inferred CSV format.
Present sparse-index keys are validated for their declared scalar type and key
length before any transaction. Numeric set aliases (for example 1 and 1.0) are
rejected as duplicates without floating-point conversion. The existing metadata
preflight also checks index key schemas. Service-side item-size, throughput and
account limits still apply.

A replacement source invalidates the previous review and worker snapshot. Safe
mode is enforced again at import dispatch. A completed transaction remains
acknowledged after late cancellation; a transport failure retains acknowledged
rows and the uncertain batch range. Reapplying the retained snapshot never
resends transactions. Explicit reconciliation uses one strongly consistent
BatchGetItem for the uncertain batch, reports incomplete/unprocessed keys, and
compares current typed values without claiming historical ownership of a write.
If the worker has disconnected, the retained outcome can be hidden to browse and
reconnect; mutations remain blocked until the user explicitly records their
manual reconciliation. No automatic retries, Scan, or item overwrite occur.

AWS tables require their genuine TableId. DynamoDB Local 3.3.2 omits that field;
an explicitly configured non-AWS endpoint can instead use genuine creation time
plus primary-key schema, only after a visible lower-assurance acknowledgement.
AWS endpoint families cannot enable this fallback, and malformed/present IDs or
UUID mismatches never silently fall back. Timestamps are not immutable identity:
replacement with the same timestamp/schema may escape detection. Both modes are
preflight checks, not atomic protection against replacement after the check.

## Validation evidence

Ordinary protocol tests cover immutable input, exact 38-digit values and binary,
duplicate numeric primary keys, per-batch conditional rejection, cancelled and
unknown progress, resource replacement, empty-page export continuation, and
preservation of an existing destination on failure. Actual HTTP/signing tests
observe exactly one metadata preflight plus three transaction exchanges for 205
items; with 40 ms injected response delay the full path was approximately
188–198 ms. These are functional exchange-count checks, not a competitive latency
benchmark. Credential acquisition may add its own cold-path exchanges.

The pinned disposable DynamoDB Local 3.3.2 fixture passed a 1,005-item import,
conditional duplicate rejection, paged full-table export, exact decimal/binary
verification and reimport, followed by a genuine drop/recreate timestamp mismatch
that rejected dispatch. The first run honestly rejected missing TableId; the
successful run explicitly opted into the custom-endpoint contract above.
Evidence: `target/connection-expansion/dynamo-transfer/live-custom-identity.log`
and `server.log`. The fixture and its network were removed. Local does not qualify
AWS IAM, service transaction-conflict behavior, throughput or asynchronous cloud
administration. Native transfer screenshots and release CPU measurements remain
pending at this checkpoint; no performance or visual completion claim is made.

Native review subsequently covered import review, custom-endpoint consent, Query
export, explicit Scan export, uncertain outcome and partial rejection at 500 and
1280 logical pixels across dark/light themes. Artifacts are
`target/connection-expansion-review/dynamo-final-transfer-*.png`. Review prompted
an explicit source summary surface, separate policy/identity sections and an
outcome-first layout after dispatch. A final narrow correction makes overflowing
review content visibly scrollable and labels post-dispatch dismissal “Close
outcome” rather than implying that acknowledged writes can be discarded. Its
compact recaptures were inspected successfully: `dynamo-verified-transfer-import-custom-review-500.png`
and `dynamo-verified-transfer-unknown-500.png` in the same artifact directory.
The new release CPU workload remains pending the coordinated shared snapshot.

The latest shared debug checkpoint passed 15 focused tests (nine transfer backend,
four actual UI/geometry, two typed mutation tests); the disposable live test is
opt-in and its separately recorded successful run is not counted in those 15.

## Release CPU qualification

Five serial alternating runs on Apple M4 Max/macOS 27.2.1 with Rust1.99.1 release,
scale1 and760-point viewport height. Equivalent read/query workloads used the
preserved pre-transfer management candidate SHA
`59ce8da11365d28611d5f6e4bc55cd648b88bdefe83be2691bffee011224023b` and immutable
candidate `ec11b932c87c9dc67c1c74c06005306556e79c493834479b791fbedd8492f887`.
All six median p95 comparisons were below10%; the largest increase was9.68%
(500-point workspace,0.072334→0.079334ms). This narrowly passes the unchanged
threshold; it is not described as no increase.

The new transfer workload has no prior equivalent. It renders six real review/
outcome views, scrolls at500/1280 widths, and measures340 frames after20 warmups.
Median summaries across five runs:

| Width | p50 | p95 | p99 | Median maximum |
|---|---:|---:|---:|---:|
|500|0.079250ms|0.093375ms|0.128958ms|0.212958ms|
|1280|0.095791ms|0.111000ms|0.141250ms|0.238750ms|

First-use/post-idle frames are retained in raw logs (run0:1.298167/0.076584ms at500,
0.778375/0.082958ms at1280). Scope is CPU layout+tessellation only, not network
latency, input-to-display or60/120Hz presentation. Raw results, per-run logs,
hardware/toolchain and binary hashes are in
`target/connection-expansion/dynamo-transfer/ui/`.
