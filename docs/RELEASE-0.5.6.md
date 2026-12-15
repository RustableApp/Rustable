# Rustable 0.5.6

- **Arabic and Urdu results** now display joined letters in reading order in result cells, transposed views and inspector previews. Rustable includes a fallback font and preserves the original text for copying and editing. The first click on a right-to-left inspector preview puts the caret at the end. Active editing and the SQL editor still use logical character order.
- **Compare rows side by side** by selecting multiple rows and pressing Tab or choosing Transpose from the menu. Fields become rows and each selected record gets its own column.
- **Dameng DM8 preview** adds a local JDBC connection at `127.0.0.1:5236` by default. The JDBC connection is plaintext and limited to IPv4 loopback. Live authentication, queries and cancellation remain unverified. See the [DM8 setup guide](https://github.com/RustableApp/Rustable/blob/v0.5.6/tools/jdbc/README.md#dameng-dm8-preview).

Thanks to @shahsani for [multi-row transpose](https://github.com/RustableApp/Rustable/pull/26) and [Arabic and Urdu rendering](https://github.com/RustableApp/Rustable/pull/28).
