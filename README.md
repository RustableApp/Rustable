<p><img src="assets/rustable-mark.svg" width="80" alt="Rustable icon"></p>

# Rustable

A native database client with **24 connection types**: SQL databases and warehouses, documents, keys, and time series. Browse your data, write queries, and review supported changes before saving—all in a fast, focused workspace.

[Try the live demo](https://rustable.app/#demo-title) · [Website](https://rustable.app) · [AI & MCP integration](https://rustable.app/ai/) · [Latest release](https://github.com/RustableApp/Rustable/releases/latest)

## Download

- [macOS · Apple Silicon](https://github.com/RustableApp/Rustable/releases/latest/download/Rustable-macos-arm64.dmg)
- [macOS · Intel](https://github.com/RustableApp/Rustable/releases/latest/download/Rustable-macos-x86_64.dmg)
- [Windows · x64](https://github.com/RustableApp/Rustable/releases/latest/download/Rustable-windows-x86_64.zip)
- [Linux · x64 · portable tar.gz](https://github.com/RustableApp/Rustable/releases/latest/download/Rustable-linux-x86_64.tar.gz)

macOS builds are signed and notarized, with automatic updates. Windows and Linux updates are manual.

For Linux x64, look for the `.deb` or `.rpm` on the [release page](https://github.com/RustableApp/Rustable/releases/latest). From the download directory, run `sudo apt install ./Rustable-linux-x86_64.deb` or `sudo dnf install ./Rustable-linux-x86_64.rpm`. Start Rustable from the application menu or run `rustable`. All three Linux formats require glibc 2.39 or newer and OpenSSL 3 libraries.

## Your AI works in your workspace

Connect your AI agent through **MCP** and work together in the same Rustable SQL tabs. Ask it to explore your data, explain your current query, or edit the SQL you already have open. Watch the changes, run queries, and pick up exactly where it leaves off: the SQL and results stay in your workspace, ready to inspect, modify, rerun, or save.

[![AI-created SQL tabs and customer query results in Rustable, using disposable SQLite sample data](assets/ai-workspace.png)](https://rustable.app/ai/)

- **Work on the actual query.** Agents can read existing tabs and selections, edit the same SQL, and stream changes visibly when the client uses progressive edits.
- **Take over when you need to.** Stop or Esc pauses AI access and requests cancellation of an active AI query. Continue editing yourself; Undo AI edit can restore unchanged AI edits.
- **Keep your connection controls.** Access is explicitly enabled per active SQL workspace. Database permissions, Safe mode, and human confirmations still apply. Credentials stay in Rustable; query text and result previews are shared with your AI client and may reach its model provider.

To connect, open **AI → Connect an AI agent… → Copy configuration**, add it to a client that supports local stdio MCP servers, then choose **AI → Enable AI control** in the intended connection’s window. Keep Rustable open; copy the configuration again after restarting.

MCP is available on **macOS and Linux** for **PostgreSQL, SQLite, MySQL, and MariaDB**. Bring your own AI client and model. Windows, browser MCP, Redis agent control, and built-in AI chat are not supported yet. Editing does not automatically execute SQL; stopping does not undo committed database changes.

[See the workflow and screenshots](https://rustable.app/ai/) · [Setup, tools, and boundaries](docs/MATRIX.md)

## A workspace for your databases

- **Keep connections organized.** Groups, environment colors, separate windows, and imports from TablePlus and TablePro.
- **Find what you need.** Ranked fuzzy search, table filters, schema browsing, and clickable foreign-key relationships.
- **Work with SQL.** Multiple editor tabs, completion, query history, saved queries, and result exports.
- **Edit with confidence.** Stage table changes, undo mistakes, and review the SQL before applying them.
- **Browse Redis.** Explore keys and values, run commands, and manage expiration times.
- **Connect securely.** System credential storage, TLS, and SSH tunnels on macOS and Linux.

Built with Rust and egui. You already have a browser; your database client doesn’t need to ship another one.

## Connection types

- **SQL databases:** PostgreSQL, MySQL, MariaDB, SingleStore, SQL Server, SQLite, DuckDB, libSQL, CockroachDB, Oracle, Cloudflare D1, and [Dameng DM8](tools/jdbc/README.md#dameng-dm8-preview) (local preview).
- **Analytics and warehouses:** ClickHouse, Amazon Redshift, BigQuery, Amazon Athena, Snowflake, Greenplum, and Vertica.
- **Specialized workspaces:** MongoDB and Elasticsearch documents, Redis keys, DynamoDB items, Cassandra partitions, and InfluxDB time series.

The expanded connector set is part of **v0.5.1**. Capabilities vary by engine: listing a connection type does not mean every editor, schema, import/export, or authentication workflow is available. BigQuery, Snowflake, Athena, Cloudflare D1, Redshift, Greenplum, and Vertica are marked **Preview** in the app. Greenplum has been tested with 7.1; the other Preview connectors have not yet been verified against live deployments. See [driver capabilities and current limits](docs/DRIVER_CAPABILITIES.md) and [connection expansion status](docs/CONNECTION-EXPANSION.md).

## Try it without installing

The [browser demo](https://rustable.app/#demo-title) includes disposable SQLite and Redis sample data. Explore, query, and edit without connecting to your own databases. Use the desktop app for real server connections.

## Good to know

After changing a SQL database’s schema in another tool, click **Refresh schema** beside the sidebar search, or press **Cmd/Ctrl+Shift+R**. This reloads the catalog and current table without reconnecting. **Cmd/Ctrl+R** refreshes table data; in the SQL editor it refreshes the schema without rerunning your SQL.

Rustable is actively developed and still has rough edges. Support varies by database; see the [driver capabilities](docs/DRIVER_CAPABILITIES.md), [MySQL/MariaDB notes](docs/MYSQL-MARIADB-RELEASE.md), and [Redis guide](docs/REDIS.md).

Export scope depends on the engine and chosen action; exporting results does not automatically export an entire database. On Windows, SSH connections require an external tunnel.

## Feedback and contributing

[Report a bug or request a feature](https://github.com/RustableApp/Rustable/issues). Include your OS, database engine, and steps to reproduce the issue.

Want to build or contribute? See [development setup](docs/DEVELOPMENT.md) and [performance notes](docs/PERFORMANCE.md).

## Star history

<a href="https://www.star-history.com/#RustableApp/Rustable&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=RustableApp/Rustable&amp;type=Date&amp;theme=dark">
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=RustableApp/Rustable&amp;type=Date">
    <img alt="Rustable GitHub star history" src="https://api.star-history.com/svg?repos=RustableApp/Rustable&amp;type=Date" width="800">
  </picture>
</a>

[MIT licensed](LICENSE). Same SQL. Less ceremony.
