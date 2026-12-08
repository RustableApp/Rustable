// Candidate-only workload: the transposed view has no equivalent on the base
// revision. It compares transposed frames with the normal grid on the identical
// fixture, so a slowdown shows up as a ratio on one machine in one run.
#[test]
#[ignore = "manual transposed view CPU benchmark"]
fn transposed_view_frame_benchmark() {
    const ROWS: usize = 500;
    const COLUMNS: usize = 120;
    const SELECTED: usize = 20;
    let ctx = egui::Context::default();
    let mut app = Rustable::with_optional_connection(&ctx, Preferences::default(), None, None);
    app.connections = false;
    app.view = View::Data;
    app.table = Arc::new(Grid {
        columns: (0..COLUMNS).map(|c| format!("column_{:03}", (c * 37) % COLUMNS)).collect(),
        rows: (0..ROWS)
            .map(|r| {
                (0..COLUMNS)
                    .map(|c| match c % 3 {
                        0 => Value::Integer((r * c) as i64),
                        1 => Value::Text(format!("value {r}/{c} with some longer text")),
                        _ => Value::Null,
                    })
                    .collect()
            })
            .collect(),
        ..Default::default()
    });
    let mut time = 0.0;
    let mut frame = |app: &mut Rustable, events: Vec<egui::Event>, idle: bool| {
        time += if idle { 30.0 } else { 1.0 / 120.0 };
        let start = std::time::Instant::now();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))),
                time: Some(time),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| app.data_grid(ui));
            },
        );
        let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
        start.elapsed().as_secs_f64() * 1000.0
    };
    let scroll = |dx: f32| vec![egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(dx, -40.0),
        modifiers: egui::Modifiers::NONE,
    }];
    app.row_selection.rows.extend(0..SELECTED);
    frame(&mut app, vec![], false);
    let (mut normal, mut transposed, mut scrolled, mut enter, mut idle, mut selected) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for iteration in 0..180 {
        let measured = iteration >= 20;
        let ms = frame(&mut app, vec![], false);
        if measured { normal.push(ms); }
        let start = std::time::Instant::now();
        app.toggle_transpose();
        frame(&mut app, vec![], false);
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        assert!(app.transposed.is_some(), "selected rows must transpose");
        if measured { enter.push(ms); }
        for _ in 0..4 {
            let ms = frame(&mut app, vec![], false);
            if measured { transposed.push(ms); }
        }
        let ms = frame(&mut app, scroll(-30.0), false);
        if measured { scrolled.push(ms); }
        let ms = frame(&mut app, vec![], iteration == 100);
        if measured { idle.push(ms); }
        // Fields and a cell range selected, as after a drag; painted every frame.
        app.select_transposed(&(0..40).collect::<Vec<_>>(), Some((2, 9)));
        for _ in 0..2 {
            let ms = frame(&mut app, vec![], false);
            if measured { selected.push(ms); }
        }
        app.toggle_transpose();
        assert!(app.transposed.is_none());
        frame(&mut app, vec![], false);
    }
    for (name, mut samples) in [
        ("normal-grid-same-selection", normal),
        ("enter-transposed", enter),
        ("transposed-steady", transposed),
        ("transposed-scroll", scrolled),
        ("transposed-after-idle", idle),
        ("transposed-selected", selected),
    ] {
        samples.sort_by(f64::total_cmp);
        crate::ui_benchmark::report(&format!("grid/transposed/{name}"), &samples);
    }
}
