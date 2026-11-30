# SingleStore connector

The desktop connector uses the shared SQL editor with a dedicated MySQL-wire
adapter, verified TLS/SSH, persisted address settings and keychain credentials.
It supports SQL scripts, database selection, catalog columns, table/view browsing,
filters, sorting, paging and SHOW CREATE definitions. Grids are read-only;
reviewed cell edits, CSV import and full-table export are not implemented in this
adapter. The shared workspace can export the rows already loaded into a result.

SingleStore is not treated as an ordinary MySQL server. The adapter does not set
MySQL session_track_system_variables or assume START TRANSACTION READ ONLY is
supported. Safe mode checks the parsed statement recursively, rejecting mutations,
locking reads, session assignment, executable comments, unknown/qualified/quoted
functions and table functions. A read-only database account provides server-side
permission enforcement; client checks are not a substitute for database permissions.

Established-connection editor statements use one COM_QUERY exchange containing
the user statement and a random-nonce session SQL-mode/database metadata suffix.
Catalog loading batches databases and column metadata in one exchange; browsing
uses one exchange with cached columns. There is no routine ping, preparation,
separate describe or cancellation-worker teardown exchange. After an error skips
the suffix, the next operation first refreshes session metadata (one exceptional
extra exchange) so parsing cannot use stale SQL modes. Mutations are never replayed.
Cancellation opens a MySQL control connection only when requested. If control
setup or KILL QUERY fails, the helper shuts down the exact control and primary
sockets. A two-second watchdog also bounds a trickling control handshake or a
stalled KILL; it starts only after cancellation. Both scoped workers join before
the primary can be reused or dropped, and completion prevents a later KILL.
An aborted session is disconnected and requires explicit reconnection, with a
warning to verify submitted writes before retrying. Nothing is replayed, and
cancellation does not undo statements that already committed. Socket shutdown does
not guarantee immediate server-side termination or rollback: the SingleStore
fixture returned to the client in 4.94 ms while its active SLEEP finished before
the transaction was discarded. Successful graceful
KILL retains the existing transaction cleanup path. The control connection uses
the established TCP peer while preserving the configured TLS hostname/CA and SSH
routing. Healthy operations add no control connection or protocol exchange. Explicit
COMMIT/ROLLBACK/XA finalization uses a socket-only cancellation deadline instead
of KILL. Deadlines apply per blocking phase; graceful query cancellation followed
by rollback can take two bounded phases, so no global two-second operation limit
is claimed.

Results retain at most 5,000 rows per grid and 16 MiB per script, 512 columns,
128 statements and bounded result sets. Excess rows are drained, preserving
protocol synchronization. Empty-result headers and DML affected counts come from
the original response. Truncated grids explicitly indicate incomplete results.

References:
- [SingleStore BEGIN](https://docs.singlestore.com/db/v9.0/reference/sql-reference/data-manipulation-language-dml/begin/)
- [SingleStore engine variables](https://docs.singlestore.com/db/v9.0/reference/configuration-reference/engine-variables/list-of-engine-variables/)

The opt-in live smoke test passed against SingleStore 9.0.9, official development
image 0.2.62, on 2026-11-29: password authentication, session metadata, empty
headers, affected counts, catalog, browsing/definitions, safe-mode refusal,
explicit transaction rollback, SQL-mode changes and error recovery. The server
accepted ANSI_QUOTES and silently omitted NO_BACKSLASH_ESCAPES; the driver
correctly follows the returned mode rather than assuming MySQL compatibility.

Image 0.2.90 could not start on this Docker host (x86-64-v3 CPU requirement), so
the fixture pins 0.2.62, from before the AlmaLinux 10 base-image change. Both image
digests, failure logs and passing test output are retained under
`target/connection-expansion/driver-checks/singlestore/`. The test container and
network were removed afterward. This was an emulated loopback functional check
with TLS disabled, not a latency benchmark. TLS/SSH, distributed transactions,
other server versions and complete dialect parity remain unverified.

First-script session mode is read before parsing if no prior catalog response has
provided it. The ordinary initial catalog still supplies mode in its existing
COM_QUERY response, so catalog-first startup and warm queries add no exchange.
Direct editor-first use needs one initial session-metadata exchange to distinguish
ANSI_QUOTES/backslash rules safely. Reusing a guessed default could split the very
first script incorrectly. Cancellation already requested before that bootstrap
returns without issuing metadata SQL. The disposable smoke includes a nondefault
ANSI_QUOTES first connection and a backslash-ending quoted identifier.

A dedicated ignored first-script latency workload uses a packet-aware proxy to
add15ms before each COM_QUERY and15ms before its first response packet. It counts
actual commands (not TCP chunks), compares identical SELECT42 results with unknown
then known mode, and excludes connection/authentication setup from both clocks.
Nine independent connections provide first-use reporting and seven measured pairs
after two warmups. The expected correctness cost is two initial commands versus
one warm command; this is not a comparison with an unsafe guessed-mode baseline.
Run serially with only the disposable SingleStore43321 fixture active:

```sh
RUSTABLE_SINGLESTORE_QA=1 mise exec -- cargo test --lib db::mysql::singlestore::latency_tests::first_script_mode_bootstrap_has_one_initial_exchange -- --ignored --nocapture
```

Measured serially on the same Mac/Docker host with the pinned 9.0.9 fixture and
current debug executable: seven measured pairs after two warmups gave first-script
p50 80.5 ms / p95 87.0 ms and known-mode p50 39.7 ms / p95 43.2 ms. Actual counts
were two versus one COM_QUERY; the one-time setup cost was 40.8 ms at 30 ms
simulated RTT. The very first pair was 112.3 versus 43.6 ms, reported separately
rather than hidden in warmups. The measured setup is required before parsing
mode-dependent delimiters; it cannot be safely batched after the user SQL, and
validated mode from the initial catalog or prior response removes the wait.
This is a correctness comparison, not a claim that the prior guessed-mode path
was equivalent. Logs are in
`target/connection-expansion/driver-checks/release-review/singlestore-first-script-wan.log`.

The shared cancellation fallback passed real MySQL 8.4.13 plain and verified TLS
checks and SingleStore 9.0.9 failed-control authentication/transaction checks.
MySQL's graceful cancellation after a first write still rolls back and preserves
the original session. Local protocol tests also cover a stalled handshake,
trickling handshake exceeding the overall two-second limit, and completion racing
control setup without sending a late KILL. These do not claim actual SingleStore
TLS/SSH or distributed-cluster cancellation certification.
