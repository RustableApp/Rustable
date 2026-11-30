# CSV preview layout

The preview now follows the shared centered modal and SQL control conventions:
16px outer padding, restrained section spacing, one file/size/encoding row,
a destination/parsing surface, a bordered mapping grid, and a separate primary
Review/Cancel footer. Source names sit above destination selectors. Selectors
have visible field backgrounds and borders in both themes. Preview counts belong
to the grid footer. Wide views distribute spare width across columns; narrow
views retain readable minimum widths and an explicit horizontal scrollbar.

Row/column virtualization and the existing worker snapshot/review pipeline are
preserved. No parsing, file reads or network requests moved into rendering.
Long displayed values stay bounded with bounded hover text. Preview height is
limited to leave room for the footer, including wrapped controls on narrow views.

The new CSV layout/scroll workload covers4/256columns and100rows at500/1100px,
with first-use and after-idle samples. Debug functional checks passed after an
initial500px bounds failure exposed insufficient footer reservation; that failure
is retained in `target/connection-expansion/ui-polish/csv-initial-bounds-failure.log`
and the corrected pass in `csv-bounds-pass.log` in the same directory. These timings are not release performance
qualification. The release comparison remains pending the shared serial gate.

Final native captures were personally inspected in
`target/connection-expansion-review/sqlserver-import/preview-tight-1100.png`
and `preview-tight-760-light.png`. Header/rows align within the bordered surface;
light/narrow uses horizontal scrolling for readable column widths, and footer
actions remain fully visible. These use the actual disposable SQL Server worker,
not a rendered mockup. Four existing review keyboard/failure-state checks also passed on the final
modal source (`target/connection-expansion/ui-polish/csv-keyboard-final.log`);
the fixture-dependent MySQL case was ignored, not claimed passed. Release CPU comparison remains open.

The final spacing correction removes unconditional scrollbar rails and vertical
item spacing inside the table surface. Scrollbars appear only when content needs
them; the count footer follows the last visible row or necessary horizontal rail
with one divider. Both final captures above were inspected after this correction.
The release comparison uses an identical SQLite fixture on the base and candidate,
with candidate-only modal-bound assertions outside the timed interval. It covers
both four and 256 columns, 100 rows, scrolling, first use and interaction after idle.
