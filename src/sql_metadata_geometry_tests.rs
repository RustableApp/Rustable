//! Current metadata surfaces, separate from the portable Structure benchmark fixture.
use super::*;
#[test]
fn index_and_trigger_backdrops_fill_the_body_without_a_row_number_gutter() {
    fn stripes(shape: &egui::Shape, color: egui::Color32, found: &mut Vec<egui::Rect>) {
        match shape {
            egui::Shape::Rect(rect) if rect.fill == color => found.push(rect.rect),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    stripes(shape, color, found);
                }
            }
            _ => {}
        }
    }
    for width in [760.0, 1280.0] {
        for triggers in [false, true] {
            let ctx = egui::Context::default();
            let mut app = Rustable::with_launcher_preferences(&ctx, Preferences::default());
            app.browse.table = "customers".into();
            app.pending = None;
            app.indexes = vec![db::Index {
                name: "customers_name_idx".into(),
                unique: false,
                origin: "c".into(),
                partial: false,
                columns: vec!["name".into()],
                ddl: String::new(),
            }];
            app.triggers=vec![Object{name:"customer_name_audit".into(),kind:"trigger".into(),
                schema:None,display_name:None,foreign_keys:vec![],metadata_error:None,columns:vec![],
                ddl:"CREATE TRIGGER customer_name_audit AFTER UPDATE ON customers BEGIN SELECT 1; END".into()}];
            for _ in 0..3 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 760.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            if triggers {
                                app.trigger_view(ui);
                            } else {
                                app.index_view(ui);
                            }
                        });
                    },
                );
                let mut rectangles = Vec::new();
                for shape in &output.shapes {
                    stripes(
                        &shape.shape,
                        ctx.style().visuals.faint_bg_color,
                        &mut rectangles,
                    );
                }
                assert!(
                    rectangles.iter().any(|rect| rect.min.y > 680.0
                        && rect.max.y > 700.0
                        && rect.min.x <= 12.0
                        && rect.max.x >= width - 20.0),
                    "Metadata stripes must span empty body to the bottom, including first column; triggers={triggers}, width={width}: {rectangles:?}"
                );
            }
        }
    }
}
