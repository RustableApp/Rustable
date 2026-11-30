# Full document query export

## Gap and next slice

The current document workspace supports bounded browsing, individual Copy JSON,
reviewed CRUD and resource/index creation. It has no file export/import request or
UI. Repeating browse pages is not a full export: Elasticsearch browsing enforces
the 10,000-hit result window and Mongo browsing uses offsets. The next slice is an actual
streaming export of all matching documents, including the native review/progress/
cancel/completion workflow. Import remains a following implementation task.

The [Compass workflow](https://www.mongodb.com/docs/compass/import-export/) exposes
filtered collection export and canonical Extended JSON for type preservation.
Rustable should adopt clear scope and format selection, not copy Compass branding.

## Contract and UI

New `document_export.rs` holds frozen request/report/progress contracts, atomic
output and bounded encoders; `document_export_backend.rs` owns network traversal;
`document_export_view.rs` owns the shared-style review and progress view. Small
worker/workspace hooks integrate this without changing ordinary browsing requests.

The action freezes the last executed query and target, with a clear distinction
from an unexecuted editor draft. Review shows **all matching documents**, format,
destination, explicit replacement consent where necessary, query and consistency
semantics. Page size/offset is not an export limit. Exported documents and bytes
are separate from an optional server-reported exact total; an unknown total stays
unknown. No count preflight is added. Progress snapshots are bounded and throttled;
no per-row UI messages, file IO or JSON preparation runs on the UI thread.

Mongo output is one canonical Extended JSON document per line. Elasticsearch
output is one envelope per line with `_index`, `_id`, optional `_routing`, and
exact `_source`. Source numbers and string escapes never round-trip through f64.
Only insignificant whitespace is removed for NDJSON framing. BSON canonical
encoding streams containers, large strings and binary data rather than building
another whole-document Value/String. Plain serde serialization of BSON is not
canonical because its integer variants become plain JSON numbers.

Use sibling temporary output, flush and sync, then publish atomically only after
successful complete data traversal. Cancellation/errors remove the temporary
file and preserve an existing destination. Explicit approved replacement uses
atomic replacement; otherwise publication must not clobber a new/existing file.
If cancellation arrives after complete publication, report Saved with its exact
path, not a false Cancelled state. File/transport errors must never label a partial
file complete. Destination metadata and file-picker work stay off the UI thread.

## Elasticsearch protocol

Use [PIT plus search_after](https://www.elastic.co/docs/reference/elasticsearch/rest-apis/paginate-search-results)
for stable deep pagination. The sequence is open PIT, N search responses, then
close the latest PIT. Open/close add 2 exchanges only to explicit export, justified
by snapshot consistency beyond 10,000 hits and server-resource cleanup. No describe/count/
health request is added. Keep a validated bounded PIT token and last sort tuple,
not all prior cursors. Preserve the query's supported semantics and reject
unsupported aggregation/collapse/early-termination constructs rather than silently
exporting a different set. Review must disclose full-source output and paging
controls managed by export. Never fabricate source when `_source` is unavailable.

PIT requests disallow partial shard results. Any timeout, early termination,
failed shard, missing source or malformed/repeated continuation fails the export.
Use the latest returned PIT ID. An expired PIT fails the job without opening a
replacement snapshot or concatenating different snapshots. A bounded independent
close attempt runs after success, error or cancellation. A failed/rejected close
is a distinct cleanup warning; it does not mean the completed data is incomplete.
Incomplete data is never published even if cleanup succeeds. Unknown PIT-open
outcomes cannot be closed by ID and are reported as relying on the short keepalive
expiry; no open request is blindly replayed.

The [close API](https://www.elastic.co/docs/api/elasticsearch/v9/operation/operation-close-point-in-time)
requires early release because retained PITs consume resources; TTL expiry is a
fallback, not a claim of successful cleanup. Bounded per-response memory and IO
waits remain explicit. Oversize documents/pages fail with an actionable message,
not truncation or a false successful export.

## MongoDB protocol and lifecycle

Reuse the connected driver's pool: one find, then getMore responses until cursor
exhaustion; no offset queries or count preflight. The driver's cursor preserves
server/pool pinning. Normal exhaustion has no extra cleanup exchange. Early exit
drops the cursor, whose documented asynchronous cleanup sends killCursors. Keep
the owning runtime alive for cleanup; transport loss must not be reported as an
acknowledged server close. Do not manually issue getMore against arbitrary selected
servers or race a second kill against the SDK's cursor owner.

An ordinary cursor is **not a point-in-time snapshot**. Concurrent updates can
cause omissions or repeated documents; the review and final report must say so.
Do not add an unbounded global ID set or claim that deduplication creates snapshot
semantics. Snapshot reads are a distinct later mode with topology/version and
retention requirements. See [MongoDB consistency documentation](https://www.mongodb.com/docs/manual/core/read-isolation-consistency-recency/)
and [Rust cursor lifecycle](https://www.mongodb.com/docs/drivers/rust/current/crud/query/cursor/).

The existing 30-second wrapper around an entire Mongo operation is unsuitable for
a full export. A single owned export task needs per-request bounds, cancellation
between documents/batches and a bounded drain path for an already dispatched SDK
future (the driver forbids abandoning an in-flight operation). UI cancellation
must remain responsive, but no job may publish after it has been marked incomplete.
No detached task accumulation or per-row repaint is permitted. Ordinary browsing
must retain its existing budgets and remain usable when no export is active.

## Qualification

Focused protocol fixtures: exact numeric/source/routing output, multiple pages,
PIT expiry, rotated IDs, rejected close, missing source, partial search and lost
transport; no incomplete publication or count request. Actual disposable Mongo
and Elasticsearch exports must exceed a browse page and include empty sets,
canonical numeric/date/binary values, cancellation and file errors. Count final
records and compare exact values, not only filenames. Measure exchange counts and
simulated RTT for the explicit export path; distinguish PIT setup/cleanup from
per-page work. Native compact/wide/light/dark review/progress/completion captures
and matching serial release CPU workloads qualify the new UI independently.

Current status: initial contracts/encoder/atomic-file module is prepared but
unregistered during the shared release checkpoint. No export capability is claimed
implemented or qualified yet.
