# Document management visual audit

Reviewed actual native captures against `docs/UI-STYLE-GUIDE.md`. This audit
covers document inspector panes, not the separate modal table/CSV redesigns.
Pane padding should remain aligned with the query workspace; modal 16 px padding
must not be applied indiscriminately to every inspector.

| Evidence | Concrete issue | Correction |
| --- | --- | --- |
| `target/document-write-review/management/elastic-review.png` | Name/options blend into the background; reviewed input is disabled-gray; the creation action has the same visual priority as Back. | Use the theme's neutral input stroke, readable readonly review text and shared primary action colors. |
| `target/document-write-review/management/mongo-review-compact.png` | Header, close action, fields and action row run together with only normal 3 px item spacing. An unavailable Inspect button distracts from the review. | Add restrained section gaps/dividers; show Inspect only where it can operate. |
| `target/document-write-review/index/edit-compact-final.png` | Ordered key rows have weak input boundaries; scrolling hides later options without an idle scroll cue; Review is visually secondary. | Visible themed fields, thin persistent scrollbar and primary Review, while keeping the action row outside the bounded scroll area. |
| `target/document-write-review/index/saved-final.png` | Submitted/server segments and acknowledged readback are clear; the default post-sidebar halves are equal. | Preserve this structure and precise state wording. |
| `target/document-write-review/index/timeseries/consent.png` and `review.png` | The name-bound warning and consent are visible before execution; long warning text needs its own space rather than joining field labels. | Retain the warning on review and separate header/body/action groups. |
| `target/document-write-review/elasticsearch-edit.png` | Apply looks like secondary actions, and field edges are visually weak. | Reuse the same shared document form styling and primary Apply. |

Corrections are isolated to `document_editor.rs`, `document_resource_view.rs`
and `document_index_view.rs`. They add no network work and preserve bounded
editors/scrolling and the equal split. Source has been updated; final native
compact/wide light/dark verification and the matching release management workload
remain acceptance gates, not inferred from these older screenshots.

The useful shared rule is hierarchy: identify the target, group the editable or
reviewed content, then clearly separate the primary action. Merely making every
control fit is insufficient. Use existing semantic borders/colors and controls;
do not add another panel theme or turn every helper line into a warning.

The updated native batch is retained under `target/document-write-review/polish/`:
`index-compact.png`, `index-review-light.png`, `resource-review-compact.png` and
`document-edit.png`. The first three use actual MongoDB fixture metadata/review;
the Elasticsearch new-document image is an explicit synthetic UI fixture. These
were inspected at full size: primary actions and complete section hierarchy now
read clearly; the index scrollbar is visible at idle; compact Review/Apply stays
outside the bounded field viewport; light-theme review keeps readable exact JSON.

The inspection also found two final details, now corrected in source: the compact
resource options border was clipped with its scrolling contents, so an outer frame
now encloses the viewport; Elasticsearch ID/routing fields had different starting
positions, so they now share aligned form columns. Their final recaptures are
queued for the next shared QA snapshot. No backend behavior was changed.

Final QA recaptures `polish/resource-review-compact-final.png` and
`polish/document-edit-final.png` were inspected: the options viewport has a complete
border with inset text and a reachable separated action row; document identity
inputs align and fill their available column. The Mongo fixture was then removed.
Source is frozen for the combined release workload snapshot. These screenshots
qualify the stated visual corrections, not CPU responsiveness or every platform.
