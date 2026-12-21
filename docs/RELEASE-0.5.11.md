# Rustable 0.5.11

Follow foreign keys directly from joined SQL results in SQLite, PostgreSQL, MySQL and MariaDB. Click the arrow beside a foreign-key value to open a filtered table preview. Your query and results stay open.

Rustable uses the column origins returned by the database, so arrows work with wildcards, aliases and duplicate column names without extra database requests. Joined results remain read-only.

For composite keys, include every key column. Rustable skips ambiguous composite keys in self-joins. Single-column keys work in self-joins.
