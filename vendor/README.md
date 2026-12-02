# PostgreSQL streaming and pipeline patches

These are the crates.io sources of `postgres 0.19.14` and `tokio-postgres
0.7.18`, from the upstream [rust-postgres project](https://github.com/rust-postgres/rust-postgres).
Both retain their original MIT and Apache-2.0 licenses in their directories.
Cargo patches crates.io to these local copies; the lockfile still pins all
transitive dependencies.

Local changes:

- `tokio-postgres/src/copy_in.rs`: COPY startup uses Flush after Bind/Execute;
  CopyDone/CopyFail supplies the single Sync boundary. An initial Sync followed
  by CopyFail's Sync produced two ReadyForQuery responses when the server
  rejected COPY before entering copy mode (reproduced with RLS). This desynchronized
  subsequent rollback responses and masked the original server error. The live
  `copy_import_permissions_rls_and_partitions` regression verifies the original
  RLS error, zero partial writes and connection reuse after rejection.

- `tokio-postgres/src/query.rs`: `RowStream::columns()` exposes existing
  statement metadata. Typed queries describe a named statement and resolve its
  types before executing it. Resolving an uncached custom type after Execute
  deadlocked when unread rows filled the bounded response channel and blocked
  the type lookup response. This adds a description round trip, retains bounded
  streaming, and does not execute the user's SQL twice. The live
  `uncached_custom_type_with_large_rows_does_not_stall` regression reproduces
  the original hang with 20 enum-bearing rows containing large text values.
  `query_typed_with_prefix` executes prefixes with Bind/Execute in one Sync
  group so setup failure skips execution. Rustable's two idempotent SET LOCAL
  safeguards also run during description; arbitrary prefixes run only once.
- `query_typed_bounded_with_prefix` remains the bounded single-exchange API:
  safeguards, unnamed Parse/Describe/Bind/Execute, then Sync. Built-in and cached
  types stream immediately. Uncached types drain execution first, retaining only
  the configured row/byte budget, then resolve catalog metadata and decode those
  rows. Overflow is exposed by `RowStream::truncated` / `RowIter::truncated`.
  This avoids type-lookup deadlocks without replaying SQL; the general typed API
  retains its describe-first behavior. Live tests cover cold enum results larger
  than the response channel, truncation, INSERT RETURNING without replay, cached
  decoding and empty custom-type results.
- `query_typed_raw_spooled_with_prefix` is the desktop editor's complete-result
  API (sync and async clients). It sends the same prefix/Parse/Describe/Bind/
  Execute/Sync group as the bounded API. Built-in and cached types stream
  immediately; cold custom types drain to a private temporary file after the
  memory budget is reached, then resolve types and decode the saved wire rows.
  The statement is never replayed. The spill API performs synchronous temporary
  file I/O and is only suitable on a dedicated database worker, never a UI thread
  or shared async executor. Files close/delete on completion, error or cancellation.
  Storage failures drain the original response before returning an explicit error.
  Raw rows over 64 MiB fail explicitly after draining; the bounded API remains
  available and its truncation tests are retained. Cold and warm large-result
  tests include INSERT RETURNING and explicit transactions.
- `tokio-postgres/src/client.rs`: additive `query_typed_raw_with_prefix` and
  `transaction_status` APIs; tracks outstanding requests alongside status.
- `tokio-postgres/src/codec.rs`: reads the terminal ReadyForQuery status from
  a completed response without scanning or cloning result rows.
- `tokio-postgres/src/connection.rs`: records server status once per completed
  wire response, sharing atomics with the client.
- `tokio-postgres/src/connect_raw.rs`: initializes the shared status state.
- `postgres/src/row_iter.rs`: `RowIter::columns()` forwards the metadata accessor.
- `postgres/src/client.rs`: additive synchronous `query_typed_raw_with_prefix`
  and `transaction_status` APIs. `query_typed_raw_with_metadata` polls a small
  metadata query and a streaming data query together on the same connection,
  preserving the metadata response when the data query fails. Table browsing
  has a separate `query_text_with_metadata` path: parameterized Parse/Bind
  (text result format)/Describe portal/Execute/Sync, pipelined with fresh editing
  metadata. Sidebar column/primary-key hints permit first loads in one exchange.
  `SimpleColumn::type_oid` validates the returned shape without resolving custom
  types. Both responses drain concurrently and retained rows are byte/row bounded
  using `SimpleQueryRow::storage_size`; a truncated page leaves the connection
  usable. Text decoding preserves exact numeric text, NULL and bytea (hex/escape).
  Unknown relations and explicit transactions retain the metadata-first path.
  Index/trigger definitions are loaded separately on demand.
  The metadata query returns only built-in wire types. Fresh schema validation,
  stale-shape retries (autocommit only), and separate Sync boundaries remain;
  an erroneous speculative query cannot discard the fresh catalog response.
- `postgres/src/cancel_token.rs`: additive `cancel_query_with_timeout` wraps the
  entire cancellation connection/TLS/send future in a deadline. `false` means
  timeout; `true` means sent, never confirmed server cancellation. Rustable uses
  two seconds so cancellation-thread cleanup cannot hang in TLS negotiation.

Rustable pipelines SET LOCAL standard_conforming_strings (and, in Safe mode,
SET LOCAL transaction_read_only) with execution of the parameter-free editor query in one
exchange, including description of the editor query. Each prefix is a separate
Parse/Bind/Execute operation, with a single Sync
after the final query. PostgreSQL's extended-protocol error handling skips the
remaining operations until Sync if any setup command fails. This is essential:
concurrently sending separate setup/query requests, each with its own Sync,
could execute the query without its intended safeguards after setup failure.

The editor uses PostgreSQL autocommit by default. It sends no implicit explicit
BEGIN/COMMIT wrapper. SET LOCAL applies within the implicit transaction covering
this Sync group, and resets when that transaction ends. Unsafe mode permits
user-written transaction commands; explicit transactions remain open across
runs until the user commits or rolls back. Recovery statements bypass the SET
prefix so an aborted explicit transaction can still be rolled back.

Editor results retain binary typed decoding and bounded streaming (bounded buffering
while resolving uncached custom types). The metadata
accessors preserve headers for zero-row results without re-preparing or
re-running queries after execution. Cancellation follows PostgreSQL semantics:
a cancelled in-flight statement rolls back, but an already completed autocommit
cannot be undone by a later cancellation request.

Table-edit/save and export helpers must not nest their own transaction inside
an explicit SQL transaction. They inspect actual server ReadyForQuery status
(I idle, T active transaction, E failed transaction) and refuse unless idle.
The accessor returns unknown while requests are outstanding, avoiding stale
idle state after a split error response. Only these guarded operations drain
an unknown state using protocol Sync; that does not commit or roll back an
explicit transaction and adds no exchange to editor queries. Queued prepared
statement Close requests are included in this tracking.

When updating these crates, preserve these APIs or remove the patches once
upstream provides equivalent capabilities. Run the opted-in disposable
PostgreSQL tests, particularly
`pipelined_setup_failure_skips_query_and_cancellation_rolls_back` and
`editor_single_exchange_query_preserves_headers_safety_and_recovery`, and
`editor_autocommit_and_explicit_transactions_follow_postgres`.

Repeat table browsing in autocommit uses the paired-query API. Unlike editor
safety prefixes, these are independent read requests with separate Syncs. The
server executes them sequentially, but sending both without awaiting metadata
removes one client/network wait. The previous catalog row is only a speculative
query-shape hint: fresh canonical names and complete column metadata must match
before any rows are published. Changed shapes discard the speculative result
and retry through the fresh sequential path. This fast path is disabled inside
explicit transactions and while transaction status is unknown. It does not open
a second session or cache displayed metadata across refreshes.

The synchronous `postgres::Transaction::query_typed_raw_bounded_with_prefix`
forwards the existing async client API on the transaction connection. Generated
edit saves use it for LOCK followed by fresh metadata in one Sync group, and for
single-exchange original-row checks. Prefix failure skips the following query;
the transaction guard still rolls back on errors. Metadata and checks return only
built-in types and are drained before the next operation. Writes use the existing
`execute_typed`; commit remains separate until all affected-row counts and the
cancellation flag have been checked. See `docs/EDIT-TRANSACTION-PERFORMANCE.md`
for protocol counts and concurrency/cancellation tests.

## eframe checked persistence

### macOS resize presentation

`src/native/glow_integration.rs`: after glutin attaches the OpenGL context, set
the layer-backed NSView's contents placement to `TopLeft`. AppKit's default
`ScaleAxesIndependently` stretches the cached framebuffer during title-bar
zoom/fill animations, even when intermediate resize events are painted. Keep
cached text and cells at their original scale between fresh frames. This is a
one-time setting for each viewport; AppKit retains ownership of the backing scale,
layer and redraw policy. Do not disable layer backing (glutin requires it for
context attachment stability) or override the scale for mixed-DPI displays.

`src/native/run.rs`: after a macOS `Resized` event updates the backend surface
and egui input, honor its `RepaintNow` by laying out and presenting synchronously
before returning to AppKit. Previously only Windows painted synchronously;
macOS queued a later redraw. Painting promptly complements the contents-placement
fix; synchronous painting alone did not resolve the reported stretch. The change
is restricted to resize events requesting
an immediate paint. Ordinary input, zero-sized surfaces and other platforms keep
their existing scheduling. Consume any due repaint for that window, preserve
future deadlines, and use
the paint result to schedule further work, rather than adding a redundant redraw
or an animation timer. Both root and secondary viewports use this dispatch path.

`src/native/glow_integration.rs` also flushes the implicit Core Animation
transaction after a successful swap whose framebuffer size changed. Intermediate
resize layouts and inspector widths were correct, but AppKit could retain the old
contents until zoom completed. The user verified that this size-change-only flush
makes the center grid grow throughout title-bar zoom/restore. It runs for root and
immediate viewports, skips the first frame and unchanged-size frames, and adds no
repaint requests or timers. The macOS-only QuartzCore dependency uses the existing
objc2 0.5 ecosystem. Native frame timing and mixed-DPI coverage remain outstanding.

Native acceptance requires title-bar double-click zoom/restore, edge dragging,
idle settling, secondary windows, and mixed-DPI move/snap/reconnect checks.
The headless UI suite measures layout/tessellation only, not this AppKit path.
Use `RUSTABLE_UI_PREVIEW=1 mise exec -- cargo run --locked --features qa` for a
disposable SQLite table. Shrink the window, then double-click its title bar to
fill the screen; repeat in both directions and with ordinary edge dragging.
Text and cell heights must retain their scale throughout the transition, not
just after it. Leave it idle afterwards and verify that repaints settle.
See `docs/UI-PERFORMANCE.md` for the November 12 validation scope and limitations.

### Native OpenGL context recovery

`src/native/glow_integration.rs`: the context-switch fast path now requires
both `PossiblyCurrentGlContext::is_current()` and `Surface::is_current()`.
In glutin 0.32.3's macOS backend the latter only compares the attached NSView;
it does not establish that the context is current on the calling thread.
An AppKit callback can leave the attachment intact while clearing/changing
the thread's current context. Skipping the rebind then makes `glGenTextures`
return zero, causing egui_glow's texture allocation unwrap to abort in a native
callback. Both ordinary and immediate viewport painting use this helper.
The Windows always-rebind workaround is unchanged.

Run `mise exec -- cargo run --locked --example macos_gl_context_recovery` on
macOS with a graphical session. It queues fresh textures, clears the actual
CGL thread context before paint, and verifies four successful paint callbacks
with a current context and no GL error. Before this patch it reproduces the
exact egui_glow 0.33.3 painter.rs:514 panic and non-unwinding SIGABRT observed
in Sentry RUSTABLE-2; after the patch it exits successfully. This establishes
the missing-context failure and recovery, not the precise OS sleep/wake event
that cleared the context on the affected machine.

`eframe 0.33.3` retains its upstream MIT/Apache licenses. The additive
`Storage::flush_and_wait` method defaults to an unsupported error. Native
FileStorage joins any earlier writer, writes the latest snapshot to a same-directory
temporary file, syncs it, atomically replaces the state file, and syncs the parent
on Unix. Errors reach the caller; success never means only that a thread started.
Rustable uses this barrier before releasing Sparkle's deferred restart. Normal
periodic autosaves retain upstream behavior. tempfile provides atomic replacement.

Regression checks:

```sh
mise exec -- cargo test --manifest-path vendor/eframe/Cargo.toml --no-default-features --features persistence,glow,x11,wayland,default_fonts checked_persistence_tests
```

## egui_extras table interaction corrections

`egui_extras 0.33.3` retains upstream MIT/Apache licenses. The table divider
continues to paint through the body, but its resize interaction rectangle covers
only the header, with horizontal grab padding. Existing header drags can continue
outside the header. Rustable's grid interaction regression checks both body
non-resizing and persisted header resizing.

Table row hover capture uses `Response::contains_pointer()` instead of `hovered()`.
Child text may own hover while the enclosing row still contains the pointer; the
row highlight must remain continuous across that text. Clipping/layer hit testing
is preserved. `controls::table_hover_tests::row_hover_survives_pointer_over_child_text`
protects this behavior; the shared SQL-grid and Redis UI benchmarks cover the path.

## MySQL protocol transaction status

`mysql 28.0.4` is copied from crates.io, retaining its upstream MIT/Apache-2.0
licenses and source from https://github.com/blackbeam/rust-mysql-simple.
The additive `Conn::transaction_status() -> Option<bool>` reports the protocol's
`SERVER_STATUS_IN_TRANS` bit after a consumed OK/EOF packet. A separate validity
flag is cleared when sending a command and on server ERR packets, so errors
cannot masquerade as idle or retain an earlier successful state. Read it only
after draining all result sets. Transport errors must still mark the app's
connection disconnected; an unknown status is not permission to replace it.

Upstream `ping()` discards its response. Our patch parses that OK packet so a
caller can refresh unknown transaction status without starting, committing or
rolling back a transaction. This extra exchange is needed after an error, not
on every successful read. A failed refresh must leave connection state unknown
or disconnected. The existing status flags and result-set parsing are unchanged.

The opted-in `sql::mysql::server_tests` test verifies both MySQL and MariaDB:
idle/read, explicit transaction, failed statement -> unknown -> ping -> active,
rollback, implicit DDL commit, and server-killed connection -> unknown. Run via
tools/database-fixtures/README.md. Preserve these semantics when updating the
vendored crate, or remove the patch when upstream exposes an equivalent API.

### MySQL TCP destination separate from TLS peer

The additive `OptsBuilder::tcp_destination(Option<SocketAddr>)` overrides only the
TCP address/port, retaining `ip_or_hostname` for TLS peer verification. This is
needed for SSH forwarding: connecting to loopback must not verify the database
certificate against loopback or disable verification. Setting an override disables
implicit local socket probing; an explicitly configured socket still wins.
Default options and direct connections are unchanged. The patch does not expose
URL parsing for the override or alter TLS verification settings.

Rustable's opted-in `connection::mysql_tests::live_tls` tests cover direct and
transport-override connections against both fixture engines: a deliberately wrong
configured TCP port proves the override is used, a localhost-only certificate
proves the peer name is retained despite the IP destination, wrong-peer.invalid
must fail hostname verification (not DNS), and an untrusted CA must still fail.


## egui 0.33.3: same-frame table wheel input

`vendor/egui` is the crates.io egui 0.33.3 source, retaining the upstream
MIT/Apache-2.0 licenses. Changes to `src/containers/scroll_area.rs`:
`ScrollArea::wheel_before_layout` is an opt-in path that applies wheel input
before creating the content UI, using the previous measured content extent.
It clamps offsets, clears animated targets/drag momentum, respects clipping,
disabled UI and dragging, and consumes only the enabled axis. The ordinary
end-of-layout wheel path remains the default and the first-layout fallback.
Do not opt in for a parent whose children consume wheel input on the same axis.

`egui_extras::TableBuilder::wheel_before_layout` forwards this option to the
vertical body. Rustable enables it only for its data grid's horizontal area
and vertical table body. It replaces the temporary repeated `request_discard`
approach, eliminating the extra layout pass and egui's red performance warning.
Production-grid tests cover both axes, isolated/continuous line and precise
point events, same-frame painted movement, one pass and no residual motion.

`src/input_state/mod.rs`: additive `set_scroll_delta_without_smoothing` replaces
native deltas and clears the otherwise private interpolation accumulator. Zoom
smoothing is left unchanged. Replacing only the public smooth delta stopped
visible animation but left the old accumulator requesting invisible repaint
frames; the idle-repaint regression reproduced that and now passes.

Compiler compatibility cleanup: stroke-width literals explicitly use `f32`
(including the debug painting paths), avoiding the newer compiler's
`float_literal_f32_fallback` future-incompatibility warning. The scene module
no longer imports the legacy `core::f32` module, so `f32::EPSILON` resolves to
the primitive's associated constant. Numeric values and rendering behavior
are unchanged; no warning lints are suppressed.

### Cell editor undo availability

`egui::text_edit::TextEditState` exposes undo availability under the existing
undoer lock without cloning retained text history.
`has_text_undo` inspects retained text states without copying the history and
ignores cursor-only undo points when deciding whether to hand off to table Undo.
`has_redo` retains text Redo until it is exhausted. These accessors run only for
explicit shortcut events.

### Text editor indentation and undo grouping

The shared `egui::TextEdit` indents selected logical lines without deleting them;
Shift+Tab removes a tab or up to `TAB_SIZE` leading spaces. Selection direction
and Unicode character offsets are preserved. A selection ending at the next
line's start excludes that line. Block edits respect character limits atomically
and rebuild the buffer in one linear pass, rather than shifting it per line.

Text history compares text, retaining cursor snapshots for restoration without
creating cursor-only undo steps or clearing redo on navigation. Typing coalesces
within words and deletion coalesces by direction; selection replacement, paste,
cut, newline and indentation have explicit boundaries. Navigation, a one-second
pause and programmatic edits break coalescing. IME preedit is retained as one
composition through commit, including pauses. The existing 100-checkpoint bound
is preserved. This is a shared editor policy inspired by native editing, not an
AppKit undo manager or a claim of identical grouping in every macOS application.

`src/editor.rs` exercises real focused TextEdit events, selection, Unicode,
immediate undo/redo, navigation, replacement, limits and composition. The query
layout performance fixture also measures typing/undo/redo on identical content
in both revisions; block indentation has a candidate-only workload because the
baseline destroys the selected text.

### Compact field caret height

`egui::TextEdit::cursor_vertical_padding` controls the extra caret height above
and below the text row. Its default preserves upstream behavior. The inspector
field editor opts into zero extra height; hover and focused carets use the same
geometry. Text layout, selection and other editors are unchanged.

### Modal editor hooks

`egui::TextEdit::keep_focus_on_escape` sets the existing `EventFilter::escape`
flag, so a focused editor keeps focus when Escape is pressed instead of the
focus manager clearing it at the start of the pass. Disabled by default; the SQL
editor enables it only while Vim key bindings are on. `TextEditUndoer` is
re-exported from `egui::text_edit` so Vim commands can checkpoint and restore
the editor's own history. Neither change alters layout or event handling for
other editors.

### Drag-selection edge scrolling

Upstream scrolls to the caret only on frames where the selection changes, and
schedules no frames while the pointer is held still, so a drag selection could
not extend past the visible part of a multiline editor inside a `ScrollArea`.
While a multiline `TextEdit` is being dragged with the pointer above or below its
clip rect, it now scrolls the enclosing area by 240–3000 points per second
(proportional to the overshoot, using `stable_dt`) and requests a repaint. The
selection then follows the pointer on each frame. Nothing runs when the pointer is
inside the clip rect or the button is released, so idle repaint is unchanged.
Outside a scroll area the delta has no target; repaints continue only while that
drag is held outside the widget.

- `egui/src/style.rs` and `text_selection/visuals.rs`: opt-in
  `Selection::preserve_text_color` skips recoloring selected glyphs, retaining SQL
  syntax colors over the selection background. Disabled by default; Rustable
  enables it only inside the SQL editor. No extra layout or paint pass.

### Bounded PostgreSQL saved-row reads

`postgres::Client::query_text_bounded` wraps the existing `query_text_raw`
single-exchange API for post-save row refreshes. It accepts bound parameters,
returns text-format results without custom-type catalog lookups, and drains rows
beyond the caller's row/byte limit. Rustable rejects truncated refreshes and marks
the result stale; a committed write is never retried because refresh failed.
See `docs/QUERY-RESULT-EDITING.md` for latency costs and regression coverage.

The PostgreSQL cancellation tokens expose `process_id()` from the existing startup
handshake. The query monitor uses it to select this workspace’s running query;
this accessor performs no network I/O and does not expose the cancellation secret.

# Redis native TLS handshake deadline

`redis/` is the crates.io source of `redis 1.8.1` from
[redis-rs](https://github.com/redis-rs/redis-rs), retaining its BSD-3-Clause license.
The native TLS patch in `src/connection.rs` wraps its
TCP stream during connection establishment with an absolute I/O deadline. Each
handshake read/write receives the remaining socket timeout; TCP address attempts
in the native TLS branch share that deadline. The wrapper disables its deadline
after the handshake, leaving the existing authentication deadline and established
connection read/write timeouts in control. Certificate/hostname verification is
unchanged. No extra command, preflight, retry, or network exchange is added.

Upstream applied the connection timeout only after `ActualConnection::new`, which
could wait indefinitely inside the native TLS handshake. Reproduced while a
cluster connection tried TLS against the disposable plaintext Redis fixture.
Tests: `redis_cluster::tests::stalled_native_tls_handshake_obeys_connection_deadline`
and `discovered_nodes_preserve_tls_identity_and_never_fall_back_to_plaintext`.
DNS resolution remains the platform's synchronous resolver and is not made
interruptible by this patch. The separate streaming transport is unchanged.

### Opt-in bounded synchronous Redis replies

`Connection::req_packed_commands_bounded` accepts a packed RESP2 batch and one
byte budget per expected reply (1–1,000 replies, at most 16 MiB each and 64 MiB
aggregate input budget). The reply-count limit supports a 200-key Analyze metadata pipeline (600
scalar replies) and a full 50-index Search metadata page without serialized
sub-batches. `recv_response_bounded` exposes the same parser/close behavior for
Cluster fan-out: send all node requests first, then receive each bounded reply.
Ordinary Cluster reads retain their existing path; Analyze opts into limits,
including redirected metadata reads. It sends the batch once, consumes every server
error value normally, and closes the connection on parse/transport failure.
Callers must provide a clean request boundary and the exact response count;
RESP3, Pub/Sub and outstanding timed-out responses are rejected. Limits include
decoder read-ahead bytes, so they are conservative. Ordinary request methods are
unchanged. The bounded parser uses the existing nesting restriction and combine's
capped collection preallocation; its byte budget bounds input before full decoding.
Do not retry writes after an uncertain outcome. Initial protocol coverage lives
in `redis_session::tests::bounded_responses_preserve_one_exchange_and_close_on_limit`.
Element-based similarity search now uses this API, including pipelined ASKING
and VSIM. Application sessions discard ordinary parse-failed connections before
a later bounded request. Redirect, overflow and parser-cleanup tests pass; bounded
TLS and further batch-error coverage remain in progress.

### Synchronous Redis over verified SSH

`Client::get_connection_via` overrides only the TCP dial endpoint. TLS SNI and
certificate hostname checks still use the original `ConnectionInfo` host. The
existing setup/authentication deadline and command sequence are retained.
`Connection::retain_transport` owns the tunnel lease through connection drop,
including connections transferred into Sentinel/Cluster routing. Dedicated
streaming connections own the same lease through their transport wrapper.

SSH adds gateway authentication and forwarding setup on cold connection creation;
it adds no Redis protocol exchanges. Warm query paths retain the same connection
and do not create tunnels, ping, or do extra setup. Each newly connected topology
endpoint owns its own tunnel, subject to existing connection bounds. The existing
OpenSSH transport rejects unknown/changed host keys and cleans up private masters.
Coverage: `ssh_tunnel::tests::config_alias_live_forward_and_drop_cleanup` and the
forwarded-hostname cases in `redis_session::tests::live_mutual_tls_client_identity`.

## epaint 0.33.3: immutable shared layout jobs

Source: crates.io epaint 0.33.3, package checksum
`009d0dd3c2163823a0abdb899451ecbc78798dec545ee91b43aff1fa790bab62`, from the same
MIT/Apache-2.0 egui release already vendored here. License files are copied from
that egui release. Both native and browser manifests patch this exact version.

`FontsView::layout_job_shared(Arc<LayoutJob>)` accepts a cached immutable job
without cloning its text/format sections on every hit. Owned `layout_job` and the
new API enter the same generic cache path; owned cache hits still avoid an Arc
allocation. Shared cache misses retain the caller's Arc. Fractional wrap widths
use copy-on-write normalization, leaving the caller's job unchanged. Font/atlas
invalidation, DPI keys, child-paragraph cache liveness and eviction are unchanged.
Rustable keeps separate frame-evicted syntax and prepared-layout caches, so resize
does not tokenize unchanged SQL again. The only unrelated source adjustment is
an explicit `2.0_f32` literal in tessellator debug drawing for Rust 1.99's
float-literal-f32-fallback lint. Tests in `src/sql_highlight.rs` cover owned/shared
cache equivalence, ownership, fractional widths, font replacement, DPI, theme,
editor style, text and preview/wrap changes. Release performance and native
profiling evidence is tracked in `docs/UI-PERFORMANCE.md`.

### Opt-in SQL editor Enter indentation and parentheses

`TextEdit::auto_indent(true)` carries leading tabs/spaces onto a new line.
`TextEdit::parenthesis_pairing(predicate)` pairs typed `(`, wraps selections,
overtype-skips an adjacent `)`, and deletes empty `()` together. Enter inside an
empty pair creates an indented inner line and aligns the closing parenthesis.
Both features are enabled only for the SQL query editor; ordinary fields retain
the existing input path. Paste and IME composition are not paired. Pairing uses
the existing event-loop undo boundaries rather than rewriting input afterward;
selection wrapping, pair deletion and indented newline edits are atomic.

The predicate receives the SQL prefix only for an actual delimiter edit. Rustable
uses an allocation-free, dialect-aware lexical scan to exclude strings, quoted
identifiers, line/block comments, PostgreSQL dollar-quoted bodies and MySQL
mode-dependent escaping. It does not scan documents during idle frames or normal
word typing. Tests live in `src/editor_assist_tests.rs`, including Unicode,
selection, undo/redo, literal typing groups, paste, IME and character limits.

### Progressive table results

`postgres::Client::query_text_stream_with_metadata` and `TextRowIter` expose the
existing pipelined text response without buffering the complete page. Both
requests are submitted together; the metadata result (built-in types only) is
returned before the caller consumes/exposes data rows. The application validates
fresh catalog shape and RowDescription before decoding rows and bounds its page
collector while draining the remainder. Text results never resolve custom types.
The older bounded buffering API remains available. This adds no Sync boundary,
preparation, metadata lookup or cleanup request.

### Explicit unverified Redis TLS (issue #17)

The native TLS connector's `insecure` flag now disables server certificate and
hostname verification only. It keeps SNI enabled and continues applying client
certificates. Previously the early return silently discarded mTLS identity and
also disabled SNI. Verified mode retains its existing trust and hostname checks.
Rustable sets this flag only for the explicit “Require TLS (unverified)” mode;
there is no automatic downgrade or plaintext retry.

Both ordinary and streaming Redis connections use exact logical host/port →
127.0.0.1/local-port mappings for existing port forwards. The existing
`get_connection_via` API preserves the logical TLS hostname and Redis setup
pipeline. Cluster redirects, reconnects and Sentinel discovery/primary connections
retain the mappings and their respective TLS policies. A forward is not a new
SSH tunnel; built-in SSH and existing local forwards are mutually exclusive.

Cold established-TCP Redis setup remains one pipelined exchange (authentication
when configured plus CLIENT SETINFO), then PING, then SELECT or CLUSTER SHARDS:
three Redis exchanges for ordinary standalone/Cluster startup, before and after.
Raw connections retain one setup exchange; newly routed Cluster connections retain
setup + PING. Sentinel keeps its existing discovery exchanges and pipelined
ROLE/SELECT validation. TLS handshake exchanges depend on negotiated TLS version
and resumption; verified TLS is unchanged and the new unverified mode still
requires TLS. Mapping lookup and verification policy add zero exchanges. Existing
warm command routing, cancellation, cleanup, deadlines and write-replay policy
are unchanged. PostgreSQL and MySQL/MariaDB execution paths are untouched.

Disposable coverage: `scripts/test-redis-mtls.sh` exercises verified/unverified
TLS, hostname rejection, client identity, reconnect, raw/node and streaming paths.
Its `tls-sni.py` fixture requires SNI and client authentication. The Cluster script
publishes local ports 17430–17432 for advertised ports 16430–16432, exercising
mappings on MOVED and reconnect. The Sentinel script verifies independent trust
policies for discovery and primary connections, including MONITOR/SUBSCRIBE.
Set `RUSTABLE_TLS_IMAGE=valkey/valkey:8-alpine`, `RUSTABLE_TLS_SERVER=valkey-server`
and `RUSTABLE_TLS_CLI=valkey-cli` to run the mTLS and Cluster scripts with Valkey.

### PostgreSQL generated-edit initialization

The synchronous and asynchronous transaction builders expose `start_with_batch`.
It sends START TRANSACTION plus a trusted initialization batch in one Query
message. Callers must not put transaction control in that batch. Success returns
the normal rollback-on-drop transaction; failure drains ROLLBACK before returning
(the cancellation/drop guard remains active while awaiting the response). No
automatic commit or replay is added. Rustable uses this only for generated edit
guards/writes, then checks cancellation and explicitly commits in a separate
exchange. See `docs/EDIT-SERVER-CHECKS-PERFORMANCE.md` for ordering, fallback,
protocol-count tests and failure injection.

## Shared native click handling

`winit` 0.30.13 and `egui-winit` 0.33.3 are vendored from their crates.io
packages, retaining the upstream licenses. Their minimal integration patch adds
`WindowEvent::MouseInput::click_count: Option<u32>` and forwards it, alongside
the exact accepted mouse event, to egui's `Event::PointerClickCount`. Touch and
backends without native counts use `None`. Do not query AppKit's `currentEvent`
from a rendering/input hook: winit queues events and the current OS event can
already be different when egui processes a frame.

- macOS: `view.rs::mouse_click` forwards the originating `NSEvent.clickCount`.
  AppKit owns cadence, position tolerance and current system settings. This also
  avoids classifying OS events using rendering-frame timestamps.
- Windows: the window class requests `CS_DBLCLKS`; left/right/middle/X double-click
  messages are handled as presses with a native count. The per-window sequence
  extends pairs to triples using `GetMessageTime`, `GetDoubleClickTime` and the
  system double-click rectangle in physical pixels, and resets on focus loss.
- Linux/other integrations: there is no native count exposed by these winit
  backends. The shared fallback requires each consecutive press to meet the
  configured interval and distance, with the same button. This fixes false
  triples/button/position mixing, but does not claim exact GNOME/KDE/Wayland
  preference parity. Native Windows and Linux runtime validation requires those
  platforms; a macOS/headless pass is not evidence of that validation.
- `egui::PointerState`: classifies on press and retains the result through release;
  focus loss, pointer departure and completed drags break sequences. Fallback counts keep
  increasing instead of becoming permanently triple-clicks; native counts retain
  their platform semantics (including Windows double-click pairs). Native counts take
  precedence over fallback timing/distance.
- `egui::interaction`: bounds each sequence to its target widget. `Response`
  double/triple-click queries use this shared result, including union responses
  in connection rows. The workspace helper retains only the semantic cell/tab
  identity guard for recycled widgets; it has no independent timer/pair counter.
- `egui::TextCursorState`: selects words/lines on primary mouse-down and extends
  double/triple-click drags by word/line. Word dragging walks Unicode boundaries
  without reversing/cloning the whole text buffer. Secondary clicks preserve selection.

Regression coverage is in `src/native_click_tests.rs`, the existing connection
manager and workspace interaction tests, and the identical baseline/candidate
workload `src/click_benchmark.rs` (`scripts/ui-performance.py --native-clicks`).

## Compatible-product text prefixes

The additive `query_text_raw_with_prefix` (async) and
`query_text_bounded_with_prefix` (sync) APIs support the separate Redshift,
CockroachDB and Greenplum adapters. They send non-row-returning setup prefixes
and a text-result query in a single Sync group. Setup failure skips execution;
custom type OIDs are retained without catalog lookup. Prefix command responses
are consumed before exposing the query metadata/rows. Existing PostgreSQL text
and typed call sites remain unchanged. The shared text stream additionally
accepts NoData from portal descriptions for DML/transaction statements, consuming
the following completion in the same response without another Sync. See
`docs/PG-COMPATIBLE-DRIVERS.md` and
`db::postgres::compatible_tests::compatible_text_protocol_and_wan_budget` for
exchange-count, empty/custom-type and failed-prefix checks.

### CockroachDB owned read-only text query

`query_text_raw_read_only` and `query_text_bounded_read_only` add an idle-session
API for CockroachDB: BEGIN READ ONLY, string-mode setup, the bound query and
ROLLBACK share one Sync. The generated suffix responses are consumed only for
this new API; existing streams keep suffix handling disabled. Callers must reject
use inside user transactions and issue error-only rollback when the server skips
the suffix after ErrorResponse. Actual CockroachDB tests disproved the previous
SET LOCAL-only assumption and verify enforcement plus one-exchange latency; see
`docs/PG-COMPATIBLE-DRIVERS.md`. This is additive; normal PostgreSQL call sites
continue using their existing APIs.

### Redshift/Greenplum owned read-only wrappers

The compatible adapters now also use owned BEGIN READ ONLY/query/ROLLBACK for
Redshift and Greenplum, refusing Safe operations inside existing user transactions.
Redshift's documented read-only transaction support replaces an unverified
implicit-Sync assumption about `SET LOCAL readonly`. Additive
`query_text_raw_read_only_without_string_setup` and
`query_text_bounded_read_only_without_string_setup` omit only PostgreSQL's
unsupported string-mode setting for Redshift. Greenplum uses the original owned
wrapper with string setup. Every healthy operation still has one Sync; only
errors need separate rollback. Existing native PostgreSQL calls remain unchanged.
Protocol coverage is `owned_readonly_compatible_wrappers_gate_mutations_and_cleanup`;
actual Redshift/Greenplum deployments are not claimed tested.

### MySQL abort-only socket handles

`Conn::shutdown_handle` returns a cached opaque Arc-backed clone of the actual TCP
socket; it exposes only peer address and shutdown, never reads/writes or TLS bypass.
`Conn::new_with_socket_hook` registers sockets before TLS/authentication so a
cancellation watchdog can stop stalled setup as well as the primary read. The
existing `Conn::new` delegates with an empty hook. The shared Rustable cancellation
helper scopes and joins all workers, gates KILL dispatch against completion, and
invalidates an aborted session without replay. No healthy SQL request or cleanup
exchange is added. Rustable's connection options explicitly disable automatic
Unix-socket fallback. See `src/db/mysql/cancellation.rs` for protocol/failure tests.

The TLS adapter explicitly selects the crate's configured crypto provider for
both ClientConfig and WebPkiServerVerifier. This avoids a process panic when other
connectors enable another rustls provider in the same dependency graph; CA/hostname
verification and client certificates remain unchanged. No global provider is set.

## Scylla 1.10.0 routing metadata bounds

`vendor/scylla` is the crates.io `scylla 1.10.0` source (upstream commit
`c241e54c3b0a0316e5a9828fecafd4e293e7ea5a`, crate path `scylla`), retaining its
Apache-2.0 license and package provenance. The additive local option
`SessionBuilder::schema_metadata_name_limits` defaults to `None`, preserving
upstream behavior. When enabled, a shared per-refresh budget counts distinct
keyspace/table-or-view identities across partitioner, table and view fetching,
and conservatively charges retained name/map bytes before insertion. It rejects
oversized metadata without publishing the partial refresh. The same budget spans
all three stages, rather than resetting separately for each map.

Rustable pairs this option with minimal native schema metadata and its own bounded
column/key catalog, preserving driver token/tablet routing. These checks bound
retained routing names and application column metadata; they do not claim to bound
all SDK memory, topology data, or response frames before driver decoding. The
full-column/UDT fetch mode retains upstream behavior outside this routing-name
budget. Local changes are confined to configuration plumbing, one error variant,
the shared budget helper, and checks in the existing metadata collectors. No retry,
TLS, serialization, routing or query execution behavior is changed by the patch.

The initial connection path normally tolerates schema-fetch failures by using
dummy metadata. The local patch treats only `SchemaNameBudgetExceeded` as a hard
failure so an explicitly configured limit cannot silently remove routing/schema
information. Real Cassandra 5.0.9 low-count and low-byte limits exercise this branch;
the first failing run and corrected pass are retained in the connection-expansion
Cassandra qualification artifacts. Ordinary metadata errors keep upstream behavior.

Transaction-finalization and exceptional export synchronization use the same
abort handle without opening a KILL channel. This preserves COMMIT/ROLLBACK
semantics and bounds cancellation while a confirmation response is stalled.
Completion joins the scoped watcher before connection reuse. Deadlines apply per
blocking phase, not as a claim of a two-second whole-operation deadline; no healthy
transaction exchange was added. Real withheld COMMIT/ROLLBACK/metadata tests live
in `src/db/mysql/transport_tests.rs`.

## AWS config 1.13.4 credential-process lifecycle

`aws-config` is pinned to the upstream crates.io 1.13.4 package (Apache-2.0).
The profile/default-chain and nested assume-role resolution are unchanged. The
external credential-process runner uses bounded concurrent pipes (128 KiB stdout,
64 KiB stderr), a 20-second deadline, process-wrap 10.0.1 Unix process groups or
Windows Job Objects, and joined cancellation cleanup on an isolated worker.
Credential output is zeroized and command/output text is excluded from diagnostics.
See `aws-config/RUSTABLE-PATCH.md` for changed files, limitations and provenance;
`docs/design/AWS-CREDENTIAL-SOURCES.md` records the integration qualification.

## Tiberius 0.13.0 Attention message boundaries

Pinned published package and both upstream licenses are retained under `tiberius`.
Attention draining now crosses non-acknowledging TDS message boundaries, without
changing ordinary result completion. Interrupted partial-token decoding poisons
the connection rather than attempting unsafe reuse. Missing/malformed ACK remains
an error; Rustable retains its bounded recovery wait and disconnect fallback.
See `tiberius/RUSTABLE-PATCH.md` for exact provenance, protocol references and tests.
