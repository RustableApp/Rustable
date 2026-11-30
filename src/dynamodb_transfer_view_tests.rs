use super::*;
fn table() -> db::Table {
    db::Table {
        name: "orders".into(),
        id: "qa-id".into(),
        ..Default::default()
    }
}
fn preview() -> Preview {
    Preview {
        id: "snapshot1".into(),
        source: "orders.jsonl".into(),
        table: "orders".into(),
        rows: 205,
        batches: 3,
        bytes: 20_000,
        digest: "a".repeat(64),
        weak_identity: false,
        keys: vec![r#"{"pk":{"N":"12345678901234567890123456789012345678"}}"#.into()],
    }
}
fn frame(
    ctx: &egui::Context,
    editor: &mut Editor,
    events: Vec<egui::Event>,
    safe: bool,
) -> (egui::FullOutput, Option<Action>) {
    let mut action = None;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(500., 760.),
            )),
            events,
            ..Default::default()
        },
        |ctx| {
            action = editor.show(ctx, false, safe);
        },
    );
    (output, action)
}
fn text_position(shapes: &[egui::epaint::ClippedShape], prefix: &str) -> egui::Pos2 {
    fn find(shape: &egui::Shape, prefix: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.job.text.starts_with(prefix) => {
                Some(text.pos + egui::vec2(4., 6.))
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, prefix)),
            _ => None,
        }
    }
    shapes
        .iter()
        .find_map(|shape| find(&shape.shape, prefix))
        .expect(prefix)
}
fn click(pos: egui::Pos2) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}
#[test]
fn replacement_file_invalidates_previous_review_and_safe_mode_blocks_apply() {
    let ctx = egui::Context::default();
    let mut editor = Editor::new(table(), None, true);
    editor.prepared(preview());
    editor.confirmed = true;
    for _ in 0..3 {
        frame(&ctx, &mut editor, vec![], true);
    }
    let (output, _) = frame(&ctx, &mut editor, vec![], true);
    let pos = text_position(&output.shapes, "Import new items");
    let (_, action) = frame(&ctx, &mut editor, click(pos), true);
    assert!(!matches!(action, Some(Action::Import(_))));
    editor
        .files_tx
        .send(Some(PathBuf::from("replacement.jsonl")))
        .unwrap();
    let (_, action) = frame(&ctx, &mut editor, vec![], false);
    assert!(matches!(action, Some(Action::Stage(_))));
    assert!(editor.preview.is_none());
    assert!(!editor.confirmed);
    assert!(!editor.may_import("snapshot1"));
}
#[test]
fn full_scan_export_requires_fresh_scope_confirmation() {
    let ctx = egui::Context::default();
    let query = db::Request {
        table: "orders".into(),
        index: Some("status-index".into()),
        mode: db::Mode::Query,
        parameters: r##"{"KeyConditionExpression":"#pk=:pk"}"##.into(),
        limit: 100,
        cursor: None,
    };
    let mut editor = Editor::new(table(), Some(query), false);
    editor.confirmed = true;
    editor.destination = Some(PathBuf::from("out.jsonl"));
    for _ in 0..3 {
        frame(&ctx, &mut editor, vec![], false);
    }
    let (output, _) = frame(&ctx, &mut editor, vec![], false);
    let pos = text_position(&output.shapes, "Full base table");
    frame(&ctx, &mut editor, click(pos), false);
    assert!(editor.full_table);
    assert!(!editor.confirmed);
    let rect = ctx
        .data(|d| d.get_temp::<egui::Rect>(egui::Id::new("dynamo-transfer-bounds")))
        .unwrap();
    assert!(rect.bottom() <= 760.0 && rect.left() >= 0.0);
}
#[test]
fn unknown_batch_keeps_review_until_explicit_reconciliation() {
    let mut editor = Editor::new(table(), None, true);
    editor.prepared(preview());
    editor.confirmed = true;
    assert!(editor.may_import("snapshot1"));
    editor.imported(Report {
        acknowledged: 100,
        batches: 1,
        failed_range: Some((101, 200)),
        unknown: true,
        message: "Connection lost".into(),
    });
    assert!(!editor.can_close());
    assert!(!editor.may_import("snapshot1"));
    assert!(editor.staged());
    editor.reconciled = true;
    assert!(editor.can_close());
    assert!(!editor.may_import("snapshot1"));
}

#[test]
fn transfer_review_and_outcome_modals_keep_actions_inside_viewport() {
    for width in [500.0, 1280.0] {
        for scene in [
            "transfer-import",
            "transfer-import-custom-review",
            "transfer-export-query",
            "transfer-export-scan",
            "transfer-unknown",
            "transfer-partial",
        ] {
            let ctx = egui::Context::default();
            let mut editor = fixture(table(), scene);
            for _ in 0..3 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 760.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        editor.show(ctx, false, false);
                    },
                );
            }
            let rect = ctx
                .data(|data| data.get_temp::<egui::Rect>(egui::Id::new("dynamo-transfer-bounds")))
                .unwrap();
            assert!(
                rect.min.x >= 0.0 && rect.max.x <= width + 1.0,
                "{scene}: {rect:?}"
            );
            assert!(
                rect.min.y >= 0.0 && rect.max.y <= 761.0,
                "{scene}: {rect:?}"
            );
        }
    }
}
