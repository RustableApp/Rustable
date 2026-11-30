# Rustable 0.5.1

Rustable 0.5.1 is the first published release of the 0.5 series; 0.5.0 was tagged but never published. This release expands database connectivity and adds dedicated workspaces for document, key-value and time-series databases while retaining the familiar SQL workspace for relational engines.

- Expanded connection picker with database icons and connection-specific settings.
- New SQL and cloud database adapters, including DuckDB, SQL Server and Cloudflare D1, with capabilities appropriate to each engine.
- MongoDB, Elasticsearch and DynamoDB document/item workflows, including guarded editing where supported.
- Improved table creation, CSV preview, inline column creation, index editing and metadata grids. Table definitions use SQL highlighting.
- Expanded native menus make commands and shortcuts easier to discover.
- Connection, cancellation, TLS and exact-value handling improvements.
- Retains the original Rustable application logo.
- Release packaging now fetches pinned language-server sources for license notices instead of relying on a warm build cache, and Windows builds pass strict lint checks.

## Scope and limitations

Capabilities vary by connector; unavailable grid editing and import operations remain disabled. D1 supports SQL execution and exact-value browsing, but reviewed grid CRUD/import are not yet enabled. Hosted cloud and licensed database integrations have not all been qualified against production services. See the driver capability documentation for details.

The separate Kibana-style Elasticsearch Console and full document export are unfinished and are not included as supported functionality. The Elasticsearch workspace still includes its JSON search editor.

## Validation notes

Release assets are published only after platform builds, tests, signing and artifact verification. Local UI measurements found a CSV preview p95 increase of approximately 6 microseconds (12.6%) for the four-column fixture; this remains a recorded regression, not a performance pass. Final native interaction and cross-platform qualification are limited to the checks recorded in the release process.
