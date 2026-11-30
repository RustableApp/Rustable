# Document collection and index management

Research date: 2026-11-29. This extends the working MongoDB/Elasticsearch document
CRUD flow; read-only browsing is not the final architecture.

## Evidence and translation

**Observed:** [Compass collection management](https://www.mongodb.com/docs/compass/collections/)
puts create beside the collection list, keeps collection details associated with
the selected collection, and requires typing the collection name before dropping.
Additional collection options include collation and time-series settings.
[Compass index management](https://www.mongodb.com/docs/compass/indexes/) separates
index definitions/properties from documents and builds compound keys through an
explicit editor. Index usage is node-local, not a global database usage claim.

**Observed:** [Kibana index management](https://www.elastic.co/docs/manage-data/data-store/perform-index-operations)
drills into an index's overview, mappings and settings. It treats data streams and
templates as distinct resources. The
[Elasticsearch get-index API](https://www.elastic.co/docs/api/elasticsearch/operation/operation-indices-get)
returns settings, mappings and aliases in one response; selecting an alias or data
stream can resolve to multiple concrete indices.

**Inference for Rustable:** keep the existing document query/results workflow and
add explicit resource management controls near the selected collection/index.
Use Rustable's surfaces, semantic colors, shared controls and JSON inspector rather
than recreating either competitor's theme. Management must never run on typing or
silently change the selected document query.

## First implementation slice

1. **Inspect selected resource:** an on-demand Details view, including read-only
   exact JSON for MongoDB collection options/index definitions or Elasticsearch
   mappings/settings/aliases. Show resolved concrete index names, resource kind,
   permission errors, missing-resource state and metadata limits explicitly.
   Retain the current query/draft; no metadata request during ordinary browsing.
2. **Create collection/index:** an explicit name and bounded options editor,
   followed by a review showing engine, database/endpoint context, exact target,
   selected options and the fact that server defaults/templates still apply.
   Safe mode must be off before Apply. Acknowledged creation permits Close; errors
   retain the draft. Unknown outcomes disable another Apply and offer read-only
   inspection of the exact name, never automatic replay.
3. **MongoDB index creation:** use selected collection context and an ordered key
   definition, explicit name and reviewed options (unique, sparse, partial filter,
   TTL where valid). Refresh definitions only on request or after an acknowledged
   operation when the same response cannot supply the new definition. Expose
   build status honestly; a local timeout does not mean a server build stopped.

Next slices are named resource deletion, index drop/hide and validation/mapping
changes. They must carry explicit irreversible review, typed target confirmation
and concrete-resource restrictions. They are not permanently excluded. Wildcards,
comma-separated targets and alias-expanded destructive actions must never be
accepted by a single-resource control. Resource identity races during drop need
an explicit design, because the APIs do not generally offer document-style CAS.

## Protocol and safety contract

Create sends one command after review: MongoDB `create` or Elasticsearch `PUT
/{index}`. No preflight existence query and no automatic retry. MongoDB inherits
acknowledged write concern (reject `w=0`); its create-options allowlist cannot
replace the command name, database or write concern. Elasticsearch options are
restricted to the create-index body, with path/name validation independent from
JSON. HTTP success with `acknowledged:false` is not called completed creation.

Details are explicit network work. Elasticsearch needs one get-index exchange.
MongoDB collection options and index definitions are independent and can be
requested concurrently within the existing bounded driver worker; do not add a
sequential statistics query just to decorate the view. First-use driver discovery
remains separate from the established-session exchange budget. All metadata has
response/retained-byte and item limits; JSON preparation runs off the UI thread.

The API references are the [MongoDB create command](https://www.mongodb.com/docs/manual/reference/command/create/)
and [Elasticsearch create-index API](https://www.elastic.co/docs/api/elasticsearch/operation/operation-indices-create).
Server privileges remain authoritative; denied operations show actionable errors
without leaking credentials or pretending Safe mode grants permissions.

## Visual and interaction acceptance

- Same collection sidebar and equal document-pane proportions; Details/Create
  overlays or panels have deliberate headings, one primary action and an obvious
  return to documents.
- Long names truncate with full hover; full reviewed target remains available.
  At 760×640, all review/Apply/Cancel controls remain reachable without unbounded
  table layout.
- Copy JSON/path/value uses shared temporary confirmation. Metadata is prepared
  once per reply, with virtualized rows/tree and no per-frame parsing/cloning.
- Loading, empty, missing, denied, acknowledged and unknown states preserve the
  current selection and staged input. Closing/changing connections protects
  pending management drafts through the same global guard as document drafts.
- Actual disposable-server tests cover create, duplicate name, invalid options,
  permission denial, cancellation/lost acknowledgement and direct reconciliation.
  Native screenshots cover details and staged/acknowledged creation in both
  engines; matching release workloads cover the new editor/review interaction.

### Metadata fetch refinement

MongoDB Options and Indexes will load separately on explicit tab selection. This
keeps the first details view to one command and avoids opening a second pool
connection merely to decorate the screen. Elasticsearch's response already
contains its three metadata sections, so switching those sections is local.
Bounded cursor cleanup, if a metadata response exceeds the display budget, belongs
to that explicit exceptional path rather than ordinary document browsing.

### Implemented checkpoint

The document sidebar now exposes New index/New collection and Details. Creation
uses a 64 KiB options editor, background validation, an immutable review state,
then explicit Apply with Safe mode off. Oversized paste is rejected as a whole,
including selection replacement; a rejected server command preserves the draft.
An unknown response disables another Apply and offers exact-name, primary/server
metadata inspection. The global staged-change guard also protects management
review/unknown states. Ordinary document queries gain no network calls.

Metadata preparation preserves Elasticsearch numeric lexemes and MongoDB
canonical Extended JSON. MongoDB Options/Indexes issue one respective command;
128-entry/2 MiB retained metadata limits are explicit. If a cursor remains after
the bounded batch, the worker closes that owned cursor before returning partial
metadata (one extra exchange only on that exceptional bounded path). MongoDB
creation explicitly carries configured acknowledged write concern and selects
the primary; it does not silently inherit a secondary read preference for writes.

Current local checks: exact one-command create body/path, raw metadata numeric
fidelity, lost acknowledgement with no replay, name/options scope validation and
management close guard pass. Logs are in
`target/document-write-review/management/`. Disposable-server and native
management scene qualification are next; these local checks do not establish
live server compatibility or visual acceptance by themselves.

### Next: ordered MongoDB index builder

The next management operation is a single compound index on the currently selected
collection. Keep ordered key rows (ascending/descending, text or 2dsphere), explicit
index name, unique and sparse toggles, and optional bounded partial-filter JSON.
TTL needs a separate explicit warning/review because it causes automatic document
deletion; show seconds and restrict it to a single appropriate key. Do not expose
an opaque arbitrary command editor as the management path.

The official [createIndexes command](https://www.mongodb.com/docs/manual/reference/command/createindexes/)
accepts an ordered key document and returns build completion; it may wait for a
replica-set commit quorum. Preserve server/default quorum and inherited
acknowledged write concern. One reviewed build is one command; listing existing
indexes is an explicit metadata operation, not a preflight before every build.
[MongoDB index-build guidance](https://www.mongodb.com/docs/manual/core/index-creation/)
requires dropIndexes to terminate an in-progress build. Therefore cancelling the
client wait must never claim that the server build stopped. Keep an unknown state
with Inspect indexes and no automatic replay; an explicit abort/drop operation
needs its own destructive review, not a hidden cancellation side effect.

Disposable Elasticsearch 9.5.6 verification now passes for explicit index creation
with settings/mappings, duplicate-name rejection and direct definition readback.
The test uses the pinned local fixture and a unique disposable name; it does not
use a user database. Evidence: `target/document-write-review/management/elastic-live.log`.

MongoDB 8.0 disposable qualification now passes creation with a validator,
identical-options successful no-op, conflicting-options rejection, primary
collection-options readback and index definitions. MongoDB's documented create
semantics accept an identical existing collection without replacing it; Rustable
reports acknowledgement rather than claiming that a new collection was always
allocated. Evidence: `target/document-write-review/management/mongo-live.log`.
Both disposable fixture containers and their networks were removed afterward.

Actual authenticated worker-driven native review and acknowledged/readback views
were captured and inspected for both engines:
`target/document-write-review/management/{elastic,mongo}-{review,saved}.png`.
`mongo-review-compact.png` covers 760×640: name/options, review navigation and Apply
remain visible. These captures predate the small loaded-state caption correction;
that correction is in the next QA snapshot. No management release CPU measurement
is claimed yet. The earlier focused large-document captures are separately under
`target/document-write-review/focused/` and are synthetic layout fixtures.

### Ordinary MongoDB index builder checkpoint

Implemented ordered keys (ascending/descending/text/2dsphere), unique/sparse,
bounded partial-filter Extended JSON and explicitly acknowledged TTL expiration.
Review retains the target collection UUID from the already-loaded Options
response. Apply sends one createIndexes command with that expected UUID; no
existence-check round trip is added. Known rejection retains editable input;
unknown response preserves the draft and does not replay the build. Current
server definitions can be loaded explicitly after acknowledgement or uncertainty.

Actual MongoDB 8.0 tests passed for ordered keys, TTL consent and server creation,
a stale UUID after drop without implicitly recreating a collection, and rejection
after drop/recreate with a different UUID. Evidence:
`target/document-write-review/index/mongo-live.log`. The lifecycle test separately
checks that worker loss during an index write preserves Unknown and the global
close guard. Native edit/review/readback screens were inspected; a loading-state
split shrink was fixed and its default-width/manual-resize regression passed.
Final saved/compact recapture with the deterministic fixture name is queued after
the shared performance checkpoint. The first repeated capture correctly hit a
same-key-pattern/different-name server conflict; that failed recapture is retained
as evidence and is not counted as success.

### Time-series identity follow-up (not silently equivalent to ordinary indexes)

The [MongoDB 8.0.17 listCollections implementation](https://raw.githubusercontent.com/mongodb/mongo/r8.0.17/src/mongo/db/commands/list_collections.cpp)
does not return a UUID for the logical time-series view. Its
[router createIndexes implementation](https://raw.githubusercontent.com/mongodb/mongo/r8.0.17/src/mongo/s/commands/cluster_create_indexes_cmd.cpp)
rejects collectionUUID on that view namespace. The
[SERVER-85496 correction](https://jira.mongodb.org/browse/SERVER-85496) prevents an
ignored identity condition; it does not make a backing-bucket UUID valid for the
logical namespace. Rustable must not silently use private bucket rewrite flags.

[Viewless time-series catalog changes](https://jira.mongodb.org/browse/SERVER-106176)
introduce a logical collection UUID in newer server layouts. That path needs real
qualification. Legacy time-series needs an explicitly named-operation policy
rather than a false atomic-identity guarantee. Ordinary collection functionality
is shipped as the current slice, with this compatibility work still pending.
The Rust driver exposes SDAM wire-version metadata; MongoDB's
[wire-version specification](https://specifications.readthedocs.io/en/latest/wireversion-featurelist/wireversion-featurelist/)
maps version8 to25 and version9 to29. Reusing discovery metadata may avoid a
routine buildInfo query, but a version check alone cannot solve the legacy view
identity limitation.

The next legacy time-series slice will use an explicit reviewed **name-bound**
operation. It will not retry a failed UUID-protected command without its condition.
The draft must acknowledge that it targets whichever collection currently has
that name, and that public `createIndexes` can create an ordinary collection if
the namespace disappeared. This is an API limitation disclosed before Apply,
not an atomic identity check. A preflight existence query cannot close that race
and would add a sequential exchange, so it is deliberately not proposed.

Only logical `type: "timeseries"` metadata can enable this mode. Physical
`system.buckets` collections must not be treated as logical time-series targets.
If a future logical layout returns a valid UUID, the draft retains UUID protection.
The [official time-series index guide](https://www.mongodb.com/docs/manual/core/timeseries/timeseries-index/)
prohibits unique and text indexes; these unambiguous unsupported choices will be
rejected locally. Field- and version-dependent sparse/partial/TTL rules remain
server-validated, with the submitted definition retained on rejection. Real
MongoDB 8.0 qualification must demonstrate both ordinary time-series creation
and the explicitly acknowledged missing-namespace behavior before acceptance.

The explicit legacy mode is now implemented with a separate identity enum and
mandatory name-bound consent. UUID drafts never fall back to name targeting.
Submitted review JSON and separately loaded server indexes are retained behind
shared segments, including Unknown outcomes, so reconciliation no longer replaces
the submitted definition. MongoDB 8.0 disposable tests passed for logical
time-series indexing, rejection before name-bound consent, and the disclosed
ordinary-collection creation after the namespace is dropped. The ordinary UUID
missing/replacement protection test also still passes. Evidence:
`target/document-write-review/index/timeseries/{model,live}.log` (3 model/lifecycle
checks and 2 actual-server checks). This does not qualify newer viewless
server layouts; native consent/review captures and new management CPU workloads
remain separate acceptance steps.

Final actual native ordinary-index readback now appears in
`target/document-write-review/index/saved-final.png` with the fixed equal split
and separate Submitted definition / Server indexes controls. Actual logical
time-series metadata drives `timeseries/consent.png` and `timeseries/review.png`;
the latter retains the targeting warning beside the reviewed command and Apply.
The 760×640 consent view preserves the explicit acknowledgement and reachable
Review action. Inspection found floating idle scrollbars still transparent despite
AlwaysVisible, so the index field area now uses the shared-theme thin scrollbar
style; compact recapture of that small discoverability correction is pending.
The disposable MongoDB container and network have been removed.
