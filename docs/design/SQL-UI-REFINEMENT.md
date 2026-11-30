# SQL workspace refinement — active implementation

This is an implementation checkpoint, not release approval. User review identified
the following requirements; each needs actual native screenshots before closure.

| Requirement | Current source / remaining evidence |
| --- | --- |
| Structure widths follow content with sane maxima | `structure_widths.rs` measures a bounded sample, caches text widths, caps automatic widths at 320px (240px types, 100px nullable, 160px keys). Manual resizing retained in session state. Native and performance checks pending. |
| Index and Triggers fill the viewport consistently | Both use the shared full-height stripe/divider painter and 22px rows; Triggers is a virtualized list opening highlighted definitions. Native empty/populated checks pending. |
| Add column is inline | Pending draft and staged columns appear in Structure with shared green pending styling. Save stages the draft; invalid input remains editable. Navigation/close guards include the draft. Native typing/save/discard checks pending. |
| Create index and Edit column properties polish | Shared centered modal, 16px inset, framed fields and Cancel/Stage footer; ordered index columns in a bounded table. Focused tests/native captures pending. |
| SQL highlighting in definitions | Shared cached SQL editor layout applied to the definition viewer; Copy retains original SQL. Theme/copy checks pending. |
| Native menu discovery | File/Edit/View/Query/Database command routing and enabled states implemented. Actual AppKit interaction checks pending. |
| Retain original branding | Experimental tracked artwork and generator restored from HEAD; original experiment archived under `target/logo-experiment-backup`. Database connector icons retained. Rebuilt binary/package must pick up restored artwork. |

## Performance checkpoint before these changes

The combined CSV/table/document snapshot executable is retained at
`target/ui-performance-connector-polish/candidate-tests`, SHA256
`ec11b932c87c9dc67c1c74c06005306556e79c493834479b791fbedd8492f887`.
Its PR-base run completed five alternating pairs. CSV 1100px/four-column p95 rose
from 0.0478ms to 0.0538ms (+12.6%): a regression requiring investigation, not a pass.
Three faster shared scenarios were noisy and therefore inconclusive. Other cases
passed. Raw results are retained in that directory. These results do not cover
the subsequent Structure/menu/inline-column changes described above.

Five candidate-only runs each of table creation, document management and continuous
document typing completed (90 structured records in `supplemental/results.json`).
They establish functional execution and absolute CPU costs, not equivalence to a
baseline. The shared Structure fixture is in `src/structure_ui_tests.rs` for a
subsequent identical-workload base comparison.

Elasticsearch is now running for the user's manual review on loopback port49200.
Do not stop or recreate it as routine fixture cleanup. Further isolated timing
comparisons must account for that active service rather than claiming a quiet host.
