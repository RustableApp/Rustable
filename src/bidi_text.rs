//! Display-only Arabic-script joining and right-to-left ordering.
//!
//! egui places one glyph per `char`, left to right. Read-only views pass their
//! text through here first. Never use the result for copying, saving or editing.
use eframe::egui::{self, FontId};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use unicode_bidi::BidiInfo;

/// Returns `text` in the order, and with the letter forms, it should be drawn in.
pub(crate) fn display(text: &str) -> Cow<'_, str> {
    if !needs_display_order(text) {
        return Cow::Borrowed(text);
    }
    let mut shown = String::with_capacity(text.len() * 2);
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            shown.push('\n');
        }
        reorder_into(&shape(line), &mut shown);
    }
    Cow::Owned(shown)
}

/// [`display`] for one line, shortened from its logical end to fit `max_width`.
/// egui would cut the drawn right edge, which is the start of Arabic text.
/// Other text is returned as is, for egui to truncate.
pub(crate) fn fit<'a>(ui: &egui::Ui, text: &'a str, font: &FontId, max_width: f32) -> Cow<'a, str> {
    cached(ui, text, font, max_width, false, |width| {
        let (line, more) = match text.split_once('\n') {
            Some((line, _)) => (line, true),
            None => (text, false),
        };
        let whole = display(line);
        if !more && width(&whole) <= max_width {
            return whole.into_owned();
        }
        let shortened = |end: usize| {
            let cut = format!("{}…", line[..end].trim_end());
            display(&cut).into_owned()
        };
        shortened(longest_prefix(line, |end| {
            width(&shortened(end)) <= max_width
        }))
    })
}

/// [`display`] with line breaks chosen before reordering, so lines read downwards.
pub(crate) fn wrap<'a>(
    ui: &egui::Ui,
    text: &'a str,
    font: &FontId,
    max_width: f32,
) -> Cow<'a, str> {
    cached(ui, text, font, max_width, true, |width| {
        let mut lines = Vec::new();
        for paragraph in text.split('\n') {
            // Every wrapped line keeps the direction of its whole paragraph.
            let rtl = BidiInfo::new(paragraph, None)
                .paragraphs
                .first()
                .is_some_and(|p| p.level.is_rtl());
            let mark = if rtl { "\u{200F}" } else { "" };
            let drawn = |line: &str| display(&format!("{mark}{}", line.trim_end())).into_owned();
            let fits = |line: &str| width(&drawn(line)) <= max_width;
            let mut line = String::new();
            for mut word in paragraph.split_inclusive(' ') {
                if !line.is_empty() && !fits(&format!("{line}{word}")) {
                    lines.push(drawn(&line));
                    line.clear();
                }
                // A word wider than a whole line is split between letters.
                while line.is_empty() && !fits(word) {
                    let mut end = longest_prefix(word, |end| fits(&word[..end]));
                    if end == 0 {
                        end = word.chars().next().map_or(word.len(), char::len_utf8);
                    }
                    lines.push(drawn(&word[..end]));
                    word = &word[end..];
                }
                line.push_str(word);
            }
            lines.push(drawn(&line));
        }
        lines.join("\n")
    })
}

/// End of the longest prefix accepted by `fits`, never separating a mark.
fn longest_prefix(text: &str, fits: impl Fn(usize) -> bool) -> usize {
    let ends: Vec<usize> = text
        .char_indices()
        .filter(|&(_, c)| !is_mark(c))
        .map(|(start, _)| start)
        .chain([text.len()])
        .collect();
    let count = ends.partition_point(|&end| fits(end));
    ends[..count].last().copied().unwrap_or(0)
}

/// Results for the last two frames, so scrolled-away text is forgotten.
#[derive(Clone, Default)]
struct Cache {
    pass: u64,
    current: HashMap<u64, Arc<str>>,
    previous: HashMap<u64, Arc<str>>,
}

fn cached<'a>(
    ui: &egui::Ui,
    text: &'a str,
    font: &FontId,
    max_width: f32,
    wrapped: bool,
    compute: impl FnOnce(&dyn Fn(&str) -> f32) -> String,
) -> Cow<'a, str> {
    if !needs_display_order(text) {
        return Cow::Borrowed(text);
    }
    let ctx = ui.ctx();
    let scale = ctx.pixels_per_point().to_bits();
    let key = egui::util::hash((text, font, max_width.to_bits(), scale, wrapped));
    let pass = ctx.cumulative_pass_nr();
    let id = egui::Id::new("bidi-text-cache");
    let hit = ctx.data_mut(|data| {
        let cache = data.get_temp_mut_or_default::<Cache>(id);
        if cache.pass != pass {
            cache.pass = pass;
            cache.previous = std::mem::take(&mut cache.current);
        }
        let hit = cache
            .current
            .get(&key)
            .or_else(|| cache.previous.get(&key))
            .cloned();
        if let Some(hit) = &hit {
            cache.current.insert(key, hit.clone());
        }
        hit
    });
    let shown = hit.unwrap_or_else(|| {
        // Measured outside `data_mut`: font layout takes the same context lock.
        let shown: Arc<str> = compute(&|line: &str| {
            ui.fonts_mut(|fonts| {
                fonts
                    .layout_no_wrap(line.to_owned(), font.clone(), egui::Color32::WHITE)
                    .size()
                    .x
            })
        })
        .into();
        ctx.data_mut(|data| {
            let cache = data.get_temp_mut_or_default::<Cache>(id);
            cache.current.insert(key, shown.clone());
        });
        shown
    });
    Cow::Owned(shown.to_string())
}

/// `on_hover_text` for the full value behind a shortened one.
pub(crate) fn hover(response: egui::Response, text: &str) -> egui::Response {
    if !needs_display_order(text) {
        return response.on_hover_text(text);
    }
    response.on_hover_ui(|ui| {
        let font = egui::TextStyle::Body.resolve(ui.style());
        let shown = wrap(ui, text, &font, ui.available_width());
        ui.label(shown.into_owned());
    })
}

/// Cheap gate so that other text costs one scan and no allocation.
pub(crate) fn needs_display_order(text: &str) -> bool {
    // Every right-to-left letter is at least two bytes, starting at 0xD6 or above.
    text.bytes().any(|byte| byte >= 0xD6)
        && text.chars().any(|c| {
            matches!(c, '\u{0590}'..='\u{08FF}' | '\u{FB1D}'..='\u{FDFF}' | '\u{FE70}'..='\u{FEFC}')
        })
}

/// Marks that sit on the preceding letter and are invisible to joining.
fn is_mark(c: char) -> bool {
    matches!(c,
        '\u{0300}'..='\u{036F}'
        | '\u{0591}'..='\u{05BD}' | '\u{05BF}' | '\u{05C1}' | '\u{05C2}'
        | '\u{05C4}' | '\u{05C5}' | '\u{05C7}'
        | '\u{0610}'..='\u{061A}' | '\u{064B}'..='\u{065F}' | '\u{0670}'
        | '\u{06D6}'..='\u{06DC}' | '\u{06DF}'..='\u{06E4}' | '\u{06E7}' | '\u{06E8}'
        | '\u{06EA}'..='\u{06ED}' | '\u{08D3}'..='\u{08E1}' | '\u{08E3}'..='\u{08FF}'
        | '\u{FE00}'..='\u{FE0F}')
}

/// Tatweel and zero-width joiner connect on both sides without changing shape.
fn is_join_causing(c: char) -> bool {
    matches!(c, '\u{0640}' | '\u{200D}')
}

fn forms(c: char) -> Option<&'static [char; 4]> {
    FORMS
        .binary_search_by_key(&c, |(base, _)| *base)
        .ok()
        .map(|index| &FORMS[index].1)
}

fn joins_previous(c: char) -> bool {
    is_join_causing(c) || forms(c).is_some()
}

fn joins_next(c: char) -> bool {
    is_join_causing(c) || forms(c).is_some_and(|f| f[INITIAL] != '\0' && f[MEDIAL] != '\0')
}

/// Substitutes contextual presentation forms, still in logical order.
fn shape(line: &str) -> String {
    // U+06C2 has no presentation forms of its own, but its parts do.
    let chars: Vec<char> = line
        .replace('\u{06C2}', "\u{06C1}\u{0654}")
        .chars()
        .collect();
    let next_letter = |from: usize| (from..chars.len()).find(|&i| !is_mark(chars[i]));
    let mut shaped = String::with_capacity(line.len() * 2);
    let mut connected = false;
    let mut absorbed = None;
    for (index, &c) in chars.iter().enumerate() {
        if absorbed == Some(index) {
            continue;
        }
        if is_mark(c) {
            shaped.push(c);
            continue;
        }
        let before = connected && joins_previous(c);
        let next = next_letter(index + 1);
        if c == '\u{0644}' {
            let ligature = next.and_then(|i| {
                let isolated = match chars[i] {
                    '\u{0622}' => '\u{FEF5}',
                    '\u{0623}' => '\u{FEF7}',
                    '\u{0625}' => '\u{FEF9}',
                    '\u{0627}' => '\u{FEFB}',
                    _ => return None,
                };
                Some((i, isolated))
            });
            if let Some((alef, isolated)) = ligature {
                // The final form always follows the isolated one.
                shaped.extend(char::from_u32(isolated as u32 + u32::from(before)));
                absorbed = Some(alef);
                connected = false;
                continue;
            }
        }
        let after = joins_next(c) && next.is_some_and(|i| joins_previous(chars[i]));
        let form = forms(c).map(|forms| {
            forms[match (before, after) {
                (false, false) => ISOLATED,
                (true, false) => FINAL,
                (false, true) => INITIAL,
                (true, true) => MEDIAL,
            }]
        });
        shaped.push(form.filter(|&f| f != '\0').unwrap_or(c));
        connected = joins_next(c);
    }
    shaped
}

/// Invisible controls have done their job once shaping and ordering are applied.
fn is_control(c: char) -> bool {
    matches!(c,
        '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

fn mirrored(c: char) -> char {
    match c {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        '‹' => '›',
        '›' => '‹',
        other => other,
    }
}

/// Appends one line in left-to-right drawing order (UAX #9 rules L1–L4).
fn reorder_into(line: &str, shown: &mut String) {
    let info = BidiInfo::new(line, None);
    let Some(paragraph) = info.paragraphs.first() else {
        return;
    };
    let levels = info.reordered_levels_per_char(paragraph, paragraph.range.clone());
    // A letter and its marks move together, so marks still follow their letter.
    let mut clusters: Vec<(u8, usize, usize)> = Vec::new();
    for ((start, c), level) in line.char_indices().zip(levels) {
        match clusters.last_mut() {
            Some(cluster) if is_mark(c) => cluster.2 = start + c.len_utf8(),
            _ => clusters.push((level.number(), start, start + c.len_utf8())),
        }
    }
    let highest = clusters.iter().map(|c| c.0).max().unwrap_or(0);
    for level in (1..=highest).rev() {
        for run in clusters.chunk_by_mut(|a, b| (a.0 >= level) == (b.0 >= level)) {
            if run[0].0 >= level {
                run.reverse();
            }
        }
    }
    for (level, start, end) in clusters {
        shown.extend(
            line[start..end]
                .chars()
                .filter(|&c| !is_control(c))
                .map(|c| if level % 2 == 1 { mirrored(c) } else { c }),
        );
    }
}

const ISOLATED: usize = 0;
const FINAL: usize = 1;
const INITIAL: usize = 2;
const MEDIAL: usize = 3;

/// Generated from the Unicode compatibility decompositions of the Arabic
/// presentation forms: `(letter, [isolated, final, initial, medial])`.
#[rustfmt::skip]
const FORMS: &[(char, [char; 4])] = &[
    ('\u{0622}', ['\u{FE81}', '\u{FE82}', '\0', '\0']),
    ('\u{0623}', ['\u{FE83}', '\u{FE84}', '\0', '\0']),
    ('\u{0624}', ['\u{FE85}', '\u{FE86}', '\0', '\0']),
    ('\u{0625}', ['\u{FE87}', '\u{FE88}', '\0', '\0']),
    ('\u{0626}', ['\u{FE89}', '\u{FE8A}', '\u{FE8B}', '\u{FE8C}']),
    ('\u{0627}', ['\u{FE8D}', '\u{FE8E}', '\0', '\0']),
    ('\u{0628}', ['\u{FE8F}', '\u{FE90}', '\u{FE91}', '\u{FE92}']),
    ('\u{0629}', ['\u{FE93}', '\u{FE94}', '\0', '\0']),
    ('\u{062A}', ['\u{FE95}', '\u{FE96}', '\u{FE97}', '\u{FE98}']),
    ('\u{062B}', ['\u{FE99}', '\u{FE9A}', '\u{FE9B}', '\u{FE9C}']),
    ('\u{062C}', ['\u{FE9D}', '\u{FE9E}', '\u{FE9F}', '\u{FEA0}']),
    ('\u{062D}', ['\u{FEA1}', '\u{FEA2}', '\u{FEA3}', '\u{FEA4}']),
    ('\u{062E}', ['\u{FEA5}', '\u{FEA6}', '\u{FEA7}', '\u{FEA8}']),
    ('\u{062F}', ['\u{FEA9}', '\u{FEAA}', '\0', '\0']),
    ('\u{0630}', ['\u{FEAB}', '\u{FEAC}', '\0', '\0']),
    ('\u{0631}', ['\u{FEAD}', '\u{FEAE}', '\0', '\0']),
    ('\u{0632}', ['\u{FEAF}', '\u{FEB0}', '\0', '\0']),
    ('\u{0633}', ['\u{FEB1}', '\u{FEB2}', '\u{FEB3}', '\u{FEB4}']),
    ('\u{0634}', ['\u{FEB5}', '\u{FEB6}', '\u{FEB7}', '\u{FEB8}']),
    ('\u{0635}', ['\u{FEB9}', '\u{FEBA}', '\u{FEBB}', '\u{FEBC}']),
    ('\u{0636}', ['\u{FEBD}', '\u{FEBE}', '\u{FEBF}', '\u{FEC0}']),
    ('\u{0637}', ['\u{FEC1}', '\u{FEC2}', '\u{FEC3}', '\u{FEC4}']),
    ('\u{0638}', ['\u{FEC5}', '\u{FEC6}', '\u{FEC7}', '\u{FEC8}']),
    ('\u{0639}', ['\u{FEC9}', '\u{FECA}', '\u{FECB}', '\u{FECC}']),
    ('\u{063A}', ['\u{FECD}', '\u{FECE}', '\u{FECF}', '\u{FED0}']),
    ('\u{0641}', ['\u{FED1}', '\u{FED2}', '\u{FED3}', '\u{FED4}']),
    ('\u{0642}', ['\u{FED5}', '\u{FED6}', '\u{FED7}', '\u{FED8}']),
    ('\u{0643}', ['\u{FED9}', '\u{FEDA}', '\u{FEDB}', '\u{FEDC}']),
    ('\u{0644}', ['\u{FEDD}', '\u{FEDE}', '\u{FEDF}', '\u{FEE0}']),
    ('\u{0645}', ['\u{FEE1}', '\u{FEE2}', '\u{FEE3}', '\u{FEE4}']),
    ('\u{0646}', ['\u{FEE5}', '\u{FEE6}', '\u{FEE7}', '\u{FEE8}']),
    ('\u{0647}', ['\u{FEE9}', '\u{FEEA}', '\u{FEEB}', '\u{FEEC}']),
    ('\u{0648}', ['\u{FEED}', '\u{FEEE}', '\0', '\0']),
    ('\u{0649}', ['\u{FEEF}', '\u{FEF0}', '\u{FBE8}', '\u{FBE9}']),
    ('\u{064A}', ['\u{FEF1}', '\u{FEF2}', '\u{FEF3}', '\u{FEF4}']),
    ('\u{0671}', ['\u{FB50}', '\u{FB51}', '\0', '\0']),
    ('\u{0679}', ['\u{FB66}', '\u{FB67}', '\u{FB68}', '\u{FB69}']),
    ('\u{067A}', ['\u{FB5E}', '\u{FB5F}', '\u{FB60}', '\u{FB61}']),
    ('\u{067B}', ['\u{FB52}', '\u{FB53}', '\u{FB54}', '\u{FB55}']),
    ('\u{067E}', ['\u{FB56}', '\u{FB57}', '\u{FB58}', '\u{FB59}']),
    ('\u{067F}', ['\u{FB62}', '\u{FB63}', '\u{FB64}', '\u{FB65}']),
    ('\u{0680}', ['\u{FB5A}', '\u{FB5B}', '\u{FB5C}', '\u{FB5D}']),
    ('\u{0683}', ['\u{FB76}', '\u{FB77}', '\u{FB78}', '\u{FB79}']),
    ('\u{0684}', ['\u{FB72}', '\u{FB73}', '\u{FB74}', '\u{FB75}']),
    ('\u{0686}', ['\u{FB7A}', '\u{FB7B}', '\u{FB7C}', '\u{FB7D}']),
    ('\u{0687}', ['\u{FB7E}', '\u{FB7F}', '\u{FB80}', '\u{FB81}']),
    ('\u{0688}', ['\u{FB88}', '\u{FB89}', '\0', '\0']),
    ('\u{068C}', ['\u{FB84}', '\u{FB85}', '\0', '\0']),
    ('\u{068D}', ['\u{FB82}', '\u{FB83}', '\0', '\0']),
    ('\u{068E}', ['\u{FB86}', '\u{FB87}', '\0', '\0']),
    ('\u{0691}', ['\u{FB8C}', '\u{FB8D}', '\0', '\0']),
    ('\u{0698}', ['\u{FB8A}', '\u{FB8B}', '\0', '\0']),
    ('\u{06A4}', ['\u{FB6A}', '\u{FB6B}', '\u{FB6C}', '\u{FB6D}']),
    ('\u{06A6}', ['\u{FB6E}', '\u{FB6F}', '\u{FB70}', '\u{FB71}']),
    ('\u{06A9}', ['\u{FB8E}', '\u{FB8F}', '\u{FB90}', '\u{FB91}']),
    ('\u{06AD}', ['\u{FBD3}', '\u{FBD4}', '\u{FBD5}', '\u{FBD6}']),
    ('\u{06AF}', ['\u{FB92}', '\u{FB93}', '\u{FB94}', '\u{FB95}']),
    ('\u{06B1}', ['\u{FB9A}', '\u{FB9B}', '\u{FB9C}', '\u{FB9D}']),
    ('\u{06B3}', ['\u{FB96}', '\u{FB97}', '\u{FB98}', '\u{FB99}']),
    ('\u{06BA}', ['\u{FB9E}', '\u{FB9F}', '\0', '\0']),
    ('\u{06BB}', ['\u{FBA0}', '\u{FBA1}', '\u{FBA2}', '\u{FBA3}']),
    ('\u{06BE}', ['\u{FBAA}', '\u{FBAB}', '\u{FBAC}', '\u{FBAD}']),
    ('\u{06C0}', ['\u{FBA4}', '\u{FBA5}', '\0', '\0']),
    ('\u{06C1}', ['\u{FBA6}', '\u{FBA7}', '\u{FBA8}', '\u{FBA9}']),
    ('\u{06C5}', ['\u{FBE0}', '\u{FBE1}', '\0', '\0']),
    ('\u{06C6}', ['\u{FBD9}', '\u{FBDA}', '\0', '\0']),
    ('\u{06C7}', ['\u{FBD7}', '\u{FBD8}', '\0', '\0']),
    ('\u{06C8}', ['\u{FBDB}', '\u{FBDC}', '\0', '\0']),
    ('\u{06C9}', ['\u{FBE2}', '\u{FBE3}', '\0', '\0']),
    ('\u{06CB}', ['\u{FBDE}', '\u{FBDF}', '\0', '\0']),
    ('\u{06CC}', ['\u{FBFC}', '\u{FBFD}', '\u{FBFE}', '\u{FBFF}']),
    ('\u{06D0}', ['\u{FBE4}', '\u{FBE5}', '\u{FBE6}', '\u{FBE7}']),
    ('\u{06D2}', ['\u{FBAE}', '\u{FBAF}', '\0', '\0']),
    ('\u{06D3}', ['\u{FBB0}', '\u{FBB1}', '\0', '\0']),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_without_right_to_left_letters_is_borrowed_unchanged() {
        for text in [
            "",
            "Staff Advances (1220)",
            "日本語 → 🦀",
            "a\nb",
            "\u{FEFF}bom",
        ] {
            assert!(matches!(display(text), Cow::Borrowed(shown) if shown == text));
        }
    }

    #[test]
    fn urdu_letters_join_and_read_right_to_left() {
        // کو: initial keheh, final waw.
        assert_eq!(display("کو"), "\u{FEEE}\u{FB90}");
        // ہے: initial heh goal, final yeh barree.
        assert_eq!(display("ہے"), "\u{FBAF}\u{FBA8}");
        // اس: alef never joins the letter after it.
        assert_eq!(display("اس"), "\u{FEB1}\u{FE8D}");
    }

    #[test]
    fn lam_alef_uses_the_ligature() {
        // سلام
        assert_eq!(display("سلام"), "\u{FEE1}\u{FEFC}\u{FEB3}");
    }

    #[test]
    fn marks_stay_with_their_letter_and_do_not_break_joining() {
        // بَب: beh, fatha, beh.
        assert_eq!(display("ب\u{64E}ب"), "\u{FE90}\u{FE91}\u{64E}");
    }

    #[test]
    fn zero_width_non_joiner_breaks_joining_and_is_not_drawn() {
        assert_eq!(display("ب\u{200C}ب"), "\u{FE8F}\u{FE8F}");
    }

    #[test]
    fn mixed_text_keeps_latin_and_numbers_in_order() {
        assert_eq!(
            display("1121 Bank بینک"),
            "1121 Bank \u{FB8F}\u{FEE8}\u{FBFF}\u{FE91}"
        );
        // Unicode ordering: a number following Arabic text reads to its left.
        assert_eq!(
            display("Bank بینک 1121"),
            "Bank 1121 \u{FB8F}\u{FEE8}\u{FBFF}\u{FE91}"
        );
    }

    #[test]
    fn brackets_are_mirrored_in_right_to_left_text() {
        assert_eq!(display("کو (اس)"), "(\u{FEB1}\u{FE8D}) \u{FEEE}\u{FB90}");
    }

    #[test]
    fn each_line_is_ordered_separately() {
        assert_eq!(display("کو\nہے"), "\u{FEEE}\u{FB90}\n\u{FBAF}\u{FBA8}");
    }

    #[test]
    fn hebrew_is_reordered_without_substitution() {
        assert_eq!(display("אבג"), "גבא");
    }

    fn with_ui(test: impl Fn(&egui::Ui, &FontId, &dyn Fn(&str) -> f32)) {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let font = FontId::monospace(12.0);
                test(ui, &font, &|text| {
                    ui.fonts_mut(|f| {
                        f.layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::WHITE)
                            .size()
                            .x
                    })
                });
            });
        });
    }

    #[test]
    fn fitting_keeps_the_start_of_right_to_left_text() {
        with_ui(|ui, font, width| {
            assert_eq!(fit(ui, "کو", font, 500.0), "\u{FEEE}\u{FB90}");
            let long = "کو ".repeat(40);
            let shown = fit(ui, &long, font, 80.0);
            // Drawn left to right, so the ellipsis is leftmost and the start rightmost.
            assert!(shown.starts_with('…'), "{shown:?}");
            assert!(shown.ends_with('\u{FB90}'), "{shown:?}");
            assert!(
                width(&shown) <= 80.0 && shown.chars().count() > 3,
                "{shown:?}"
            );
        });
    }

    #[test]
    fn fitting_one_line_marks_hidden_lines() {
        with_ui(|ui, font, _| {
            assert_eq!(fit(ui, "کو\nہے", font, 500.0), "…\u{FEEE}\u{FB90}");
        });
    }

    #[test]
    fn fitting_and_wrapping_leave_other_text_to_egui() {
        with_ui(|ui, font, _| {
            let long = "long value ".repeat(40);
            assert!(matches!(fit(ui, &long, font, 80.0), Cow::Borrowed(_)));
            assert!(matches!(wrap(ui, &long, font, 80.0), Cow::Borrowed(_)));
        });
    }

    #[test]
    fn wrapped_right_to_left_text_reads_downwards() {
        with_ui(|ui, font, width| {
            let text = format!("{}ہے", "کو ".repeat(30));
            let shown = wrap(ui, &text, font, 90.0);
            let lines: Vec<&str> = shown.lines().collect();
            assert!(lines.len() > 2, "{lines:?}");
            assert!(lines[0].ends_with('\u{FB90}'), "{lines:?}");
            assert!(
                lines.last().unwrap().starts_with("\u{FBAF}\u{FBA8}"),
                "{lines:?}"
            );
            assert!(lines.iter().all(|line| width(line) <= 90.0), "{lines:?}");
        });
    }

    /// Screenful of Urdu cells: first frame (shape and shorten), then repeats.
    #[test]
    #[ignore = "manual release CPU benchmark"]
    fn right_to_left_grid_frame_benchmark() {
        let font = FontId::monospace(12.0);
        for (name, word) in [("latin", "cash and bank "), ("urdu", "نقد اور بینک ")] {
            let cells: Vec<String> = (0..120)
                .map(|i| format!("{i} {}", word.repeat(3)))
                .collect();
            let (mut cold, mut warm) = (Vec::new(), Vec::new());
            for _ in 0..30 {
                let ctx = egui::Context::default();
                for frame in 0..10 {
                    let started = std::time::Instant::now();
                    let _ = ctx.run(Default::default(), |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            for cell in &cells {
                                std::hint::black_box(fit(ui, cell, &font, 160.0));
                            }
                        });
                    });
                    let elapsed = started.elapsed().as_secs_f64() * 1000.0;
                    if frame == 0 { &mut cold } else { &mut warm }.push(elapsed);
                }
            }
            for (phase, mut times) in [("first frame", cold), ("later frames", warm)] {
                times.sort_by(f64::total_cmp);
                let at = |q: f64| times[((times.len() - 1) as f64 * q) as usize];
                println!(
                    "{name} 120 cells, {phase}: p50={:.3} p95={:.3} p99={:.3} max={:.3} ms",
                    at(0.5),
                    at(0.95),
                    at(0.99),
                    at(1.0)
                );
            }
        }
    }
}
