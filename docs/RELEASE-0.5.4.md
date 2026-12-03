# Rustable 0.5.4

Rustable 0.5.4 lets you connect to a server without naming a database first.

- PostgreSQL connections no longer require a database name. Leave **Database** empty and Rustable connects to the server's `postgres` maintenance database, then opens the database picker so you can choose one.
- Choosing a database from that picker switches the window to it. The temporary `postgres` connection is closed rather than kept as a second open database. If you pick `postgres`, it stays open as your workspace. If the temporary connection has running work, an open transaction or unsaved edits, it is kept instead of being closed.
- MySQL, MariaDB and SingleStore connections with an empty database also open the database picker right after connecting.
- The Database field for PostgreSQL, MySQL, MariaDB and SingleStore now shows placeholder text explaining that it is optional.

## Scope and limitations

Leaving the database empty requires the server to allow connections to its `postgres` database. Some managed services remove or restrict it; name a database in those profiles. PostgreSQL-compatible engines (such as CockroachDB and Redshift) and SQL Server still require a database name.

All 0.5.1 connector capabilities and limitations otherwise apply: see the [0.5.1 release notes](https://github.com/RustableApp/Rustable/releases/tag/v0.5.1).
