//! Bounded, cached initial sizing for the shared SQL Structure table.
use crate::db::Column;
use eframe::egui;
use std::hash::{Hash, Hasher};

pub(super) const HEADINGS: [&str; 5] = ["Column name", "Data type", "Nullable", "Default", "Key"];
pub(super) const MAXIMUM: [f32; 5] = [320.0, 240.0, 100.0, 320.0, 160.0];
const SAMPLE: usize = 128;

pub(super) fn content(ui: &egui::Ui, columns: &[Column]) -> [f32; 5] {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    columns.len().hash(&mut hash);
    for column in columns.iter().take(SAMPLE) {
        for text in [&column.name, &column.data_type, &column.default] {
            // Only the bounded prefix participates in measurement or invalidation.
            text.as_bytes()[..text.len().min(512)].hash(&mut hash);
        }
        (column.not_null, column.pk, column.generated).hash(&mut hash);
    }
    let body = egui::TextStyle::Body.resolve(ui.style());
    let mono = egui::TextStyle::Monospace.resolve(ui.style());
    body.size.to_bits().hash(&mut hash);
    mono.size.to_bits().hash(&mut hash);
    ui.ctx().pixels_per_point().to_bits().hash(&mut hash);
    let signature = hash.finish();
    let id = ui.make_persistent_id("structure-content-widths");
    if let Some((previous, widths)) = ui.ctx().data(|data| data.get_temp::<(u64, [f32; 5])>(id))
        && previous == signature
    {
        return widths;
    }
    let widths = ui.fonts_mut(|fonts| {
        let measure = |fonts: &mut egui::epaint::FontsView<'_>, text: &str, font: egui::FontId| {
            fonts
                .layout_no_wrap(text.chars().take(128).collect(), font, egui::Color32::WHITE)
                .size()
                .x
        };
        let mut widths: [f32; 5] =
            std::array::from_fn(|i| measure(fonts, HEADINGS[i], body.clone()) + 18.0);
        for column in columns.iter().take(SAMPLE) {
            let values = [
                column.name.as_str(),
                column.data_type.as_str(),
                if column.not_null || column.pk {
                    "NO"
                } else {
                    "YES"
                },
                column.default.as_str(),
                if column.pk {
                    "PRIMARY KEY"
                } else if column.generated {
                    "GENERATED"
                } else {
                    ""
                },
            ];
            for (i, value) in values.into_iter().enumerate() {
                let font = if matches!(i, 0 | 1 | 3) {
                    mono.clone()
                } else {
                    body.clone()
                };
                let padding = if i == 2 { 30.0 } else { 12.0 };
                widths[i] = widths[i].max(measure(fonts, value, font) + padding);
            }
        }
        std::array::from_fn(|i| widths[i].clamp(60.0, MAXIMUM[i]).ceil())
    });
    ui.ctx()
        .data_mut(|data| data.insert_temp(id, (signature, widths)));
    widths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_sizes_short_fields_caps_expressions_and_refreshes_metadata() {
        let ctx = egui::Context::default();
        let mut columns = vec![Column {
            name: "unit_price_cents".into(),
            data_type: "INTEGER".into(),
            not_null: true,
            default: String::new(),
            pk: false,
            generated: false,
        }];
        let mut measured = [0.0; 5];
        let mut frame = |columns: &[Column]| {
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| measured = content(ui, columns));
            });
            measured
        };
        let short = frame(&columns);
        assert!(short[0] > short[1]);
        assert!(short[1] < 150.0 && short[3] < 100.0);
        assert_eq!(frame(&columns), short);
        columns[0].default = "very_long_expression_".repeat(1000);
        let long = frame(&columns);
        assert_eq!(long[3], MAXIMUM[3]);
        assert_eq!(long[0], short[0]);
        columns[0].default.clear();
        assert_eq!(frame(&columns), short);
    }
}
