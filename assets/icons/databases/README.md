# Database identification artwork

These bundled images identify compatible database products; they do not imply vendor
sponsorship or endorsement. Trademark rights remain with their respective owners.
Distribution licenses below cover the source artwork/repositories, not trademark
permission. No generated logos, text monograms, or remote runtime images are used.

## Existing artwork (preserved)

PostgreSQL, SQLite, MySQL, MariaDB and Redis come from Devicon (MIT), commit
`32fe1d3b3f36ad11f90ab94f7db59738139c2bf6`.
[Original sources](https://github.com/devicons/devicon/tree/32fe1d3b3f36ad11f90ab94f7db59738139c2bf6/icons).
The original SVGs are unmodified. See `LICENSE`.

## Added connector artwork

Exact immutable download URLs, commit IDs, filenames and modifications for every
added asset are recorded in `SOURCES.json`. Original set downloaded 2026-11-29. Dameng added 2026-12-13.

| Files | Upstream / distribution license |
| --- | --- |
| dameng | [Mayfly Go](https://github.com/dromara/mayfly-go), Apache 2.0 (`LICENSE-MAYFLY`) |
| sqlserver, cassandra, clickhouse, dynamodb, influxdb, elasticsearch, mongodb, duckdb, oracle | [Devicon](https://github.com/devicons/devicon), same pinned commit as above, MIT (`LICENSE`) |
| singlestore, snowflake, athena, redshift | [SVG Logos](https://github.com/gilbarbara/logos), CC0 (`LICENSE-LOGOS.txt`) |
| bigquery, cockroachdb | [Simple Icons](https://github.com/simple-icons/simple-icons), CC0 (`LICENSE-SIMPLE-ICONS.md`); upstream brand metadata supplies the explicit fills |
| libsql | [libSQL official website](https://github.com/libsql/libsql.github.io), official favicon artwork, Apache-2.0 (`LICENSE-LIBSQL`) |
| cloudflare-d1 | [Cloudflare Docs](https://github.com/cloudflare/cloudflare-docs), official D1 service icon, CC-BY-4.0 (`LICENSE-CLOUDFLARE`); attribution: Cloudflare, Inc. |
| greenplum | [Greenplum official archived repository](https://github.com/greenplum-db/gpdb-archive), Apache-2.0 (`LICENSE-GREENPLUM`, `NOTICE-GREENPLUM`) |
| vertica | [Vertica official Kubernetes operator repository](https://github.com/vertica/vertica-kubernetes), Apache-2.0 (`LICENSE-VERTICA.txt`) |

### Adaptations

- BigQuery and Cockroach Labs use their Simple Icons metadata colors (`#669DF6`
  and `#6933FF`). Cloudflare D1 uses Cloudflare orange (`#F48120`) instead of
  an implicit black fill. Path geometry is unchanged.
- Greenplum retains the original two emblem paths and original green (`#80bc00`);
  the wordmark is removed and the viewBox fits the square emblem. CSS is replaced
  by an explicit fill to work consistently with the embedded SVG renderer.
- Vertica uses the unmodified 800×274 transparent PNG from the official database
  Kubernetes operator repository. This replaces the initially inspected SVG whose
  filename misleadingly suggested database branding but actually said VerticaPy.
  Keep the PNG aspect ratio; do not stretch it or substitute a synthesized V.
- Other new artwork is unchanged. Existing artwork is unchanged.

All SVG files parse as XML and contain no scripts, event handlers, external references,
foreignObject elements, or embedded raster images. Render with preserved aspect
ratio inside the shared database badge. Full-color artwork must not be tinted by
selection/theme colors. Native small-size review is required in both themes.
