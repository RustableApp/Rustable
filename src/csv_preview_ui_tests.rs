use super::*;

#[test]
#[ignore = "release-mode CSV preview layout and scrolling workload"]
fn csv_preview_frame_benchmark() {
    for width in [500.0, 1100.0] {
        for count in [4, 256] {
            let ctx = egui::Context::default();
            let mut app = Rustable::with_launcher_preferences(&ctx, Preferences::default());
            app.engine = "SQLite".into();
            app.capabilities.csv_import = true;
            app.safe = false;
            let columns: Vec<String> = (0..count).map(|i| format!("field_{i}")).collect();
            let metadata = columns
                .iter()
                .map(|name| Column {
                    name: name.clone(),
                    data_type: "NVARCHAR(100)".into(),
                    not_null: false,
                    default: String::new(),
                    pk: false,
                    generated: false,
                })
                .collect();
            app.csv_mapping =
                csv_mapping::Mapping::new("[dbo].[imports]".into(), metadata, &columns, true);
            app.csv_preview = Some(db::csv_preview::Preview {
                source: Some(std::sync::Arc::new(
                    db::csv_preview::Source::from_bytes("sample.csv".into(), vec![]).unwrap(),
                )),
                options: Default::default(),
                path: "sample.csv".into(),
                columns,
                rows: (0..100)
                    .map(|row| {
                        (0..count)
                            .map(|column| format!("Value {row}/{column}"))
                            .collect()
                    })
                    .collect(),
                more: true,
            });
            let mut samples = Vec::new();
            for frame in 0..180 {
                let start = Instant::now();
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 760.0),
                        )),
                        time: Some(frame as f64 / 120.0 + if frame >= 90 { 30.0 } else { 0.0 }),
                        events: if frame > 10 {
                            vec![
                                egui::Event::PointerMoved(egui::pos2(width * 0.5, 420.0)),
                                egui::Event::MouseWheel {
                                    unit: egui::MouseWheelUnit::Point,
                                    delta: egui::vec2(
                                        if frame % 40 < 20 { -25.0 } else { 25.0 },
                                        -8.0,
                                    ),
                                    modifiers: egui::Modifiers::NONE,
                                },
                            ]
                        } else {
                            vec![]
                        },
                        ..Default::default()
                    },
                    |ctx| app.csv_preview_window(ctx),
                );
                let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                // BEGIN candidate geometry checks (outside timed interval)
                if frame > 2 {
                    let bounds: egui::Rect = ctx
                        .data(|data| data.get_temp(egui::Id::new("csv-preview-bounds")))
                        .unwrap();
                    assert!(
                        ctx.content_rect().expand(1.0).contains_rect(bounds),
                        "CSV modal overflow at {width}px/{count}columns: {bounds:?}"
                    );
                }
                // END candidate geometry checks
                assert_eq!(app.csv_mapping.validate().unwrap(), count);
                assert!(app.csv_review.is_none());
                if frame == 0 || frame == 90 {
                    eprintln!("CSV {width}px/{count}columns frame{frame}: {elapsed:.6}ms");
                }
                if frame >= 20 {
                    samples.push(elapsed);
                }
            }
            samples.sort_by(f64::total_cmp);
            crate::ui_benchmark::report(&format!("csv/preview/{width}/{count}"), &samples);
        }
    }
}
