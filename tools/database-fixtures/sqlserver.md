# Disposable SQL Server with verified TLS

The official SQL Server2022 CU28 Ubuntu22.04 image is pinned by digest in
`sqlserver.yaml`. It uses4CPUs,4GiB, loopback43322 and fixture-only credentials.
No database volume survives teardown. Generate a temporary CA and a leaf
certificate valid for `localhost` only (nothing is added to system trust):

```sh
mise exec -- python3 tools/database-fixtures/sqlserver-tls.py
docker compose -f tools/database-fixtures/sqlserver.yaml up -d
# Wait for "SQL Server is now ready for client connections" in logs.
RUSTABLE_SQLSERVER_QA=1 mise exec -- cargo test --lib db::sqlserver::live_tests::native_tls_catalog_transactions_cancellation_and_reuse -- --ignored --nocapture
docker compose -f tools/database-fixtures/sqlserver.yaml down -v
```

The image runs as root only inside this disposable test container to read its
read-only mounted fixture certificates. This is not a production deployment
example. Generated keys/configuration live under
`target/connection-expansion/sqlserver-tls/`, not source control or the keychain.
The driver trusts the CA only for that one connection configuration.

Checks include trusted TLS, rejection without that CA, rejection of127.0.0.1
because the certificate covers onlylocalhost, actual empty/result metadata,
Unicode/decimal/BLOB values, catalog and browsing, affected rows, explicit
transaction rollback, temp-table persistence, query-error recovery and bounded
Attention cancellation followed by connection reuse.

[Microsoft supports SQL Server containers only on x86-64 Linux hosts](https://learn.microsoft.com/en-us/sql/linux/install-upgrade/setup?view=sql-server-ver16).
Running this image via OrbStack's existing x86 translation on an ARM Mac can
provide functional evidence; it does not establish production support or native
performance. Do not install or alter host emulation tooling for this fixture.
Certificate configuration follows [Microsoft's TLS settings](https://learn.microsoft.com/sql/linux/sql-server-linux-configure-mssql-conf).
