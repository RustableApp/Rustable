# Oracle, Dameng and Vertica JDBC bridge

Rustable uses one Java process per JDBC connection, owned by the database worker.
It keeps the JDBC connection open, returns execution metadata with rows, and does
not start a new process, ping the database, or describe the statement separately
for each query. The normal SQL workspace displays the results.

## Build with managed tooling

Java and Maven are project-local mise tools. Do not run an unmanaged installer or
accept a macOS Java installation prompt.

```sh
mise install java maven
mise exec -- mvn -f tools/jdbc/pom.xml -Pdrivers package
mise exec -- cargo run
```

Outputs:

- `tools/jdbc/target/rustable-jdbc.jar`: bridge plus Gson (shaded).
- `tools/jdbc/target/drivers/oracle.jar`: Oracle JDBC Thin, no OCI client required.
- `tools/jdbc/target/drivers/dameng.jar` (DmJdbcDriver11 8.1.5.45).
- `tools/jdbc/target/drivers/vertica.jar`: Vertica JDBC.

The `drivers` Maven profile downloads pinned official Maven artifacts; the bridge
has no download/install behavior at runtime. Distribution must include the driver
licenses and a compatible Java runtime, or expose explicit runtime paths. A
successful bridge build is not evidence that an app bundle contains Java/drivers.

Development builds find `JAVA_HOME/bin/java` from mise and these build outputs.
Packaged builds look under `Contents/Resources/jdbc/`, including
`runtime/bin/java`. Absolute Java/bridge/driver path overrides support user-managed
runtimes. A missing runtime produces a setup error before sending credentials.

`mise run build-jdbc` builds a private runtime and stages it with all three drivers,
the bridge and notices under `target/jdbc`. `mise run bundle` and the cross-platform
release packaging script include this directory (beside the executable on Windows
and Linux). The runtime module list includes all modules reported by Java 21
`jdeps --ignore-missing-deps --multi-release 21 --print-module-deps` on the original
bridge, Oracle and Vertica JARs, plus extended character sets for DM8, cryptography, DNS, authentication, ZIP and unsupported compatibility
providers. It is architecture-specific and must be built on the release target.
This staging check does not replace live driver/TLS verification.

## Dameng DM8 preview

Choose **New → Dameng DM8** (search for `dm8` or `达梦`). The default endpoint
is `127.0.0.1:5236`. Both `localhost` and `127.0.0.1` connect to that IPv4
loopback address. Direct remote hosts and JDBC TLS are disabled until server
identity verification can be established. For a remote DM8 instance use an
independently verified SSH tunnel terminating on the database host, and enter
the local forwarded port. The JDBC leg is plaintext.

The [DM JDBC driver](https://eco.dameng.com/document/dm/zh-cn/app-dev/java-jdbc.html)
connects by host and port. Schema selects the sidebar owner and defaults to the
uppercase username. Enter the exact schema spelling for case-sensitive names.
This setting does not change the session schema for unqualified editor SQL.
The editor uses the Oracle-compatible parser and accepts a subset of DM SQL.
Browsing uses ALL_OBJECTS, quoted identifiers and LIMIT/OFFSET. Safe mode uses
[DM read-only transactions](https://eco.dameng.com/document/dm/zh-cn/pm/management-affairs.html).
Live authentication, querying, cancellation and latency remain unverified.

After `mise run build-jdbc`, check the packaged runtime against a temporary
local listener with `mise exec -- cargo test --lib packaged_dameng_driver_starts_handshake -- --ignored`.
This covers driver startup and a broken connection before authentication.
The private runtime needs `jdk.charsets` because DM initializes EUC-KR even
for UTF-8 connections.

For the opt-in live test, use only a disposable DM8 instance bound to
`127.0.0.1:45236`. Create a fixture account `RUSTABLE_FIXTURE` with password
`RustableFixtureOnly1` and a matching schema. Run the following as that account.

```sql
CREATE TABLE EVENTS (ID INT PRIMARY KEY);
INSERT INTO EVENTS VALUES (1);
INSERT INTO EVENTS VALUES (2);
COMMIT;
```

Run `RUSTABLE_DM8_QA=1 mise exec -- cargo test --lib dameng_catalog_and_browse -- --ignored`
after building the bridge. Discard the instance after testing.

## Transport and safety

Private stdin/stdout pipes carry 4-byte big-endian lengths followed by UTF-8 JSON.
Credentials are sent in the initial frame, never process arguments or persisted
profiles. Requests are capped at 1 MiB, responses at 16 MiB, decoded cell content
at 8 MiB, row counts at 5,000, and JVM heap at 192 MiB. Binary values use lossless
hex across the bridge. Numeric strings preserve decimal precision. Newline logging
cannot accidentally become a protocol frame. Driver stderr is not surfaced.

Only Oracle/Dameng/Vertica driver classes and constructed JDBC URL forms are accepted.
Oracle and Vertica default to certificate and hostname verification. Oracle TCPS with
`oracle.net.ssl_server_dn_match=true`; Vertica `TLSmode=verify-full`. Plaintext is
restricted to loopback endpoints. Custom trust stores,
wallets, SSH tunnels, client certificates and alternative authentication are not
implemented in this initial adapter.

The UI/parser permits one statement per execution. Safe mode accepts SELECT only
and establishes a real server `SET TRANSACTION READ ONLY`, executes the query, then
rolls back before returning. `Connection.setReadOnly` is only a JDBC hint and is
not used as the safety boundary. Each query gets a fresh read-only transaction;
retaining the snapshot across refreshes would show stale data. Explicit session
transactions, procedural blocks, session-changing commands and editable grids are
currently rejected with specific errors.

Cancellation targets the active request ID and `Statement.cancel()`. Query and
network timeouts bound driver operations; Rust closes the subprocess if cancellation
does not finish within five seconds. The Java owner waits for its cancellation
worker before admitting another query. Uncertain writes close the session and are
never retried automatically.

## Latency scope

The bridge itself uses one local IPC request/response per operation. Driver work
is not equivalent to network exchanges: safe SELECT explicitly performs a read-only
transaction setup, statement execution/result fetching, and rollback. Driver
prepare/fetch/cleanup may add exchanges; the exact Oracle/Dameng/Vertica wire counts have
not yet been measured against disposable servers. Fetch size is 500 to match a
normal grid page, with bounded result/heap budgets. Unsafe autocommit statements
omit the read-only setup/rollback, but retain normal JDBC commit semantics.

The extra safe-mode operations are a correctness requirement. Advisory read-only
flags are insufficient, and caching the transaction would retain a stale snapshot.
An Oracle refcursor/PLSQL batching implementation could reduce setup waits, but
must be verified against real drivers and transaction behavior before adoption.
Do not label this path one-exchange based on the number of IPC calls.

## Validation

Maven tests cover framing limits, bounded cell reading, and server-side read-only
setup/cleanup ordering with a JDBC mock. Rust tests cover framing, binary decoding,
and statement safety. These checks do not establish live Oracle/Vertica TLS,
authentication, cancellation behavior or WAN performance. Run disposable-server
integration tests before calling those paths verified.

## Safe function policy

Safe mode also validates the complete SQL AST before sending a request. It permits
only a conservative list of unquoted, unqualified read-only built-in functions,
including calls nested in subqueries and CTEs. Unknown, quoted and schema-qualified
function calls, table-valued/dynamic functions, sequence advancement, explicit row
locks and nested writes are rejected. Some legitimate built-ins therefore require
Safe mode off until their behavior is reviewed. This validation is local and adds
no database exchange.

Oracle documents that autonomous transactions have independent transaction
properties and that SQL-invoked autonomous functions can commit writes. A caller's
READ ONLY transaction alone cannot prevent those effects. See [Oracle autonomous
transactions](https://docs.oracle.com/en/database/oracle/oracle-database/19/lnpls/autonomous-transactions.html).
The AST policy supplements the real read-only transaction; it does not inspect
functions hidden inside server-defined views or policies. Database privileges
remain the security boundary, and Safe mode is not a sandbox for an untrusted
server/schema. Oracle disposable smoke and TLS checks are recorded below; Vertica live validation remains unavailable.

Vertica connection setup pins `STANDARD_CONFORMING_STRINGS TO ON` once, matching
the editor's PostgreSQL-style scanner even when the database default was changed.
This adds one setup statement on each new connection, with a query deadline, and
zero statements to warm execution. A wrong setting could make a quote/semicolon
cross a statement boundary, so relying on a default is unsafe; the driver does
not return a validated setting with ordinary query metadata. This startup cost
has not been measured with a live delayed Vertica connection. The setup ordering
has a focused JDBC mock test. See [Vertica string literal setting](https://docs.vertica.com/24.1.x/en/sql-reference/language-elements/literals/string-literals/unicode-string-literals/).

## Disposable Oracle verification completed

Oracle Free 23.26.4 native ARM64 smoke passed real connect/catalog/browse/filter,
exact NUMBER, DATE/TIMESTAMP/TIMESTAMPTZ, RAW/BLOB/CLOB, NULL/empty results, safe
write denial, explicit unsafe writes and error recovery. Actual TIMESTAMPTZ
access exposed ORA-17004 with character streams; proprietary Oracle temporal
types now use getString and preserve timezone text. Five Maven mock tests pass.

TCPS passed a query with a private localhost fixture certificate and rejected both
a mismatched hostname (ORA-17965) and an untrusted certificate (PKIX failure).
The fixture truststore was isolated; host/system trust was unchanged. See
[fixture setup](../database-fixtures/README.md) and the retained logs under
`target/connection-expansion/connector-live/mongodb-oracle`. Live cancellation,
WAN timing and Vertica remain unverified.
