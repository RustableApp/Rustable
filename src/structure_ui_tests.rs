//! Register as a cfg(test) child of app.rs in BOTH comparison snapshots.
//! Fixture and measured path depend only on the existing Structure renderer.
use super::*;

fn fixture(ctx: &egui::Context, count: usize) -> Rustable {
    let mut app = Rustable::with_launcher_preferences(ctx, Preferences::default());
    app.pending = None;
    app.engine = "SQLite".into();
    app.safe = true;
    app.view = View::Structure;
    app.browse.table = "structure_width_fixture".into();
    app.columns = (0..count)
        .map(|index| Column {
            name: match index % 5 {
                0 => format!("id_{index}"),
                1 => format!("customer_name_{index}"),
                2 => format!("customer_created_at_{index}"),
                3 => format!("customer_{}_{}", "attribute_".repeat(12), index),
                _ => format!("customer_note_{index}"),
            },
            data_type: match index % 5 {
                0 => "INTEGER",
                1 => "VARCHAR(255)",
                2 => "TIMESTAMP WITH TIME ZONE",
                3 => "DECIMAL(38, 10)",
                _ => "TEXT",
            }
            .into(),
            not_null: index % 3 == 0,
            default: match index % 5 {
                0 => String::new(),
                1 => "'unknown'".into(),
                2 => "CURRENT_TIMESTAMP".into(),
                3 => format!("'{}'", "bounded long default expression ".repeat(16)),
                _ => "NULL".into(),
            },
            pk: index == 0,
            generated: false,
        })
        .collect();
    app
}
fn click(position: egui::Pos2) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(position),
        egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}
fn frame(
    ctx: &egui::Context,
    app: &mut Rustable,
    width: f32,
    time: f64,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 760.0),
            )),
            time: Some(time),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.structure(ui));
        },
    )
}

#[test]
#[ignore = "release CPU comparison: real Structure rendering, scrolling and search input"]
fn structure_content_width_frame_benchmark() {
    for width in [760.0, 1280.0] {
        for count in [5, 512] {
            let ctx = egui::Context::default();
            crate::scroll_response::install(&ctx);
            let mut app = fixture(&ctx, count);
            let mut samples: [Vec<f64>; 3] = std::array::from_fn(|_| Vec::new());
            let mut typing = Vec::new();
            for index in 0..420 {
                let phase = index / 140;
                let local = (index - 280_usize.min(index)) % 17;
                let events = match phase {
                    0 => Vec::new(),
                    1 => vec![
                        egui::Event::PointerMoved(egui::pos2(width * 0.6, 350.0)),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(0.0, if index % 80 < 40 { -20.0 } else { 20.0 }),
                            modifiers: if index % 70 < 20 {
                                egui::Modifiers::SHIFT
                            } else {
                                egui::Modifiers::NONE
                            },
                        },
                    ],
                    _ if index == 280 => click(egui::pos2(80.0, 28.0)),
                    _ if (1..=8).contains(&local) => {
                        vec![egui::Event::Text("customer"[local - 1..local].into())]
                    }
                    _ if local >= 9 => vec![egui::Event::Key {
                        key: egui::Key::Backspace,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    _ => Vec::new(),
                };
                let started = std::time::Instant::now();
                let output = frame(
                    &ctx,
                    &mut app,
                    width,
                    index as f64 / 120.0 + if index >= 140 { 30.0 } else { 0.0 },
                    events,
                );
                let _ = ctx.tessellate(output.shapes, output.pixels_per_point);
                let elapsed = started.elapsed().as_secs_f64() * 1000.0;
                if index == 0 || index == 140 {
                    eprintln!("Structure {width}px/{count} columns frame{index}: {elapsed:.6}ms");
                }
                if phase == 2 {
                    let length = if local <= 8 { local } else { 16 - local };
                    assert_eq!(
                        app.structure_search,
                        &"customer"[..length],
                        "actual search input at frame {index}"
                    );
                    if local != 0 {
                        typing.push(elapsed);
                    }
                }
                if index >= 20 {
                    samples[phase].push(elapsed);
                }
            }
            for (label, mut values) in ["idle", "scroll", "search"].into_iter().zip(samples) {
                values.sort_by(f64::total_cmp);
                crate::ui_benchmark::report(&format!("structure/{width}/{count}/{label}"), &values);
            }
            typing.sort_by(f64::total_cmp);
            crate::ui_benchmark::report(&format!("structure/{width}/{count}/typing"), &typing);
        }
    }
}

// Geometry/interaction probes stay outside the measured path. Inspect painted
// public UI output, never helper caches or production-only testing hooks.
fn text_position(output: &egui::FullOutput, value: &str) -> Option<egui::Pos2> {
    fn find(shape: &egui::Shape, value: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == value => Some(text.pos),
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, value)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|shape| find(&shape.shape, value))
}
#[test]
fn structure_search_filters_real_rows_and_keeps_header_geometry() {
    let ctx = egui::Context::default();
    let mut app = fixture(&ctx, 5);
    for index in 0..3 {
        frame(&ctx, &mut app, 1280.0, index as f64 / 60.0, vec![]);
    }
    let before = frame(&ctx, &mut app, 1280.0, 0.1, vec![]);
    let headers = ["Column name", "Data type", "Nullable", "Default"];
    let positions: Vec<_> = headers
        .iter()
        .map(|name| text_position(&before, name).expect(name))
        .collect();
    frame(&ctx, &mut app, 1280.0, 0.2, click(egui::pos2(80.0, 28.0)));
    frame(
        &ctx,
        &mut app,
        1280.0,
        0.3,
        vec![egui::Event::Text("customer_name".into())],
    );
    let after = frame(&ctx, &mut app, 1280.0, 0.4, vec![]);
    assert_eq!(app.structure_search, "customer_name");
    assert!(text_position(&after, "customer_name_1").is_some());
    assert!(text_position(&after, "id_0").is_none());
    for (name, before) in headers.into_iter().zip(positions) {
        let after = text_position(&after, name).expect(name);
        assert!(
            (after.x - before.x).abs() < 1.0,
            "search changed {name} width: {before:?} -> {after:?}"
        );
    }
}

#[test]
fn structure_manual_name_resize_survives_search_and_viewport_change() {
    let ctx = egui::Context::default();
    let mut app = fixture(&ctx, 5);
    for index in 0..3 {
        frame(&ctx, &mut app, 1280.0, index as f64 / 60.0, vec![]);
    }
    let before = frame(&ctx, &mut app, 1280.0, 0.1, vec![]);
    let header = text_position(&before, "Data type").expect("Data type header");
    let boundary = header + egui::vec2(-ctx.style().spacing.item_spacing.x / 2.0, 8.0);
    frame(
        &ctx,
        &mut app,
        1280.0,
        0.2,
        vec![
            egui::Event::PointerMoved(boundary),
            egui::Event::PointerButton {
                pos: boundary,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    let destination = boundary + egui::vec2(60.0, 0.0);
    frame(
        &ctx,
        &mut app,
        1280.0,
        0.3,
        vec![egui::Event::PointerMoved(destination)],
    );
    frame(
        &ctx,
        &mut app,
        1280.0,
        0.4,
        vec![egui::Event::PointerButton {
            pos: destination,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    let after = frame(&ctx, &mut app, 1280.0, 0.5, vec![]);
    let resized = text_position(&after, "Data type").expect("Resized header");
    assert!(
        resized.x > header.x + 40.0,
        "divider drag must resize: {header:?} -> {resized:?}"
    );
    frame(&ctx, &mut app, 1280.0, 0.6, click(egui::pos2(80.0, 28.0)));
    frame(
        &ctx,
        &mut app,
        1280.0,
        0.7,
        vec![egui::Event::Text("customer_name".into())],
    );
    frame(&ctx, &mut app, 1100.0, 0.8, vec![]);
    let restored = frame(&ctx, &mut app, 1280.0, 0.9, vec![]);
    let restored = text_position(&restored, "Data type").expect("Restored header");
    assert!(
        (restored.x - resized.x).abs() < 1.0,
        "manual resize must persist through search/resize"
    );
}
