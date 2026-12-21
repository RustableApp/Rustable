# Rustable 0.5.10

Follow foreign keys directly from SQL results on SQLite, PostgreSQL, MySQL and MariaDB. Click the arrow beside a value to open the matching row in a new, filtered table preview. Your query and results stay open.

This works even when a result is read-only. Select direct columns from one table and include every part of a composite foreign key, in any order. Rustable uses the loaded schema, so showing the arrows adds no network requests when you run a query.

Joins, expressions, column aliases, pinned results and multi-statement scripts do not show arrows. Null, binary and incomplete values cannot be followed.
