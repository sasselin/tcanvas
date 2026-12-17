//! Fonts: Hanken Grotesk for the interface (Regular, and SemiBold as its own family), then egui's
//! own fonts and the system's symbol fonts as fallbacks. Terminals and diffs keep Hack, egui's
//! monospace font: another one would resize every terminal.

use std::sync::Arc;

use egui::{FontData, FontDefinitions, FontFamily};

/// Family of the interface's semibold text.
pub const STRONG: &str = "ui-strong";

const REGULAR: &[u8] = include_bytes!("../../assets/fonts/HankenGrotesk-Regular.ttf");
const SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/HankenGrotesk-SemiBold.ttf");

/// Signs typed in UI texts (everything else is drawn: see `icons`); a test checks that they exist
/// in the embedded fonts.
pub const UI_SYMBOLS: &str = "+−×·•—…›→↑↓";

/// System fonts tried as a last resort (symbols and rare scripts in terminals).
const SYSTEM_FALLBACKS: &[&str] = &[
    r"C:\Windows\Fonts\seguisym.ttf",
    r"C:\Windows\Fonts\msgothic.ttc",
    // Linux (Debian/Ubuntu paths, then Fedora/Arch ones): symbols Claude Code draws (`⎿`, `⏵`).
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansSymbols2-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansMath-Regular.ttf",
    "/usr/share/fonts/google-noto/NotoSansSymbols2-Regular.ttf",
    "/usr/share/fonts/noto/NotoSansSymbols2-Regular.ttf",
    "/usr/share/fonts/truetype/freefont/FreeMono.ttf",
];

/// The family of semibold text.
pub fn strong() -> FontFamily {
    FontFamily::Name(STRONG.into())
}

/// The fonts built in the app: the result does not depend on the machine.
fn embedded() -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    for (name, bytes) in [("hanken", REGULAR), ("hanken-semibold", SEMIBOLD)] {
        defs.font_data.insert(name.to_owned(), Arc::new(FontData::from_static(bytes)));
    }
    let prop = defs.families.entry(FontFamily::Proportional).or_default();
    prop.insert(1, "Hack".to_owned());
    let fallbacks = prop.clone();
    prop.insert(0, "hanken".to_owned());
    defs.families.insert(strong(), std::iter::once("hanken-semibold".to_owned()).chain(fallbacks).collect());
    defs
}

pub fn install(ctx: &egui::Context) {
    let mut defs = embedded();
    for path in SYSTEM_FALLBACKS {
        let Ok(bytes) = std::fs::read(path) else { continue };
        let name = format!("system:{path}");
        defs.font_data.insert(name.clone(), Arc::new(FontData::from_owned(bytes)));
        for family in [FontFamily::Proportional, strong(), FontFamily::Monospace] {
            defs.families.entry(family).or_default().push(name.clone());
        }
    }
    ctx.set_fonts(defs);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::terminal_card::base_cell;
    use egui::FontId;

    fn in_frame<R>(ctx: &egui::Context, f: impl Fn(&egui::Context) -> R) -> R {
        let mut result = None;
        let mut out = ctx.run_ui(Default::default(), |ui| result = Some(f(ui.ctx())));
        out.textures_delta.clear();
        result.expect("one frame")
    }

    #[test]
    fn strong_text_has_the_same_fallback_glyphs() {
        let ctx = egui::Context::default();
        ctx.set_fonts(embedded());
        in_frame(&ctx, |ctx| {
            for family in [FontFamily::Proportional, strong(), FontFamily::Monospace] {
                for c in UI_SYMBOLS.chars().chain("éÉçœΩ→«»’".chars()) {
                    assert!(ctx.fonts_mut(|f| f.has_glyph(&FontId::new(14.0, family.clone()), c)), "{c:?} missing from {family:?}");
                }
            }
        });
        let defs = embedded();
        assert_eq!(defs.families[&FontFamily::Proportional][1..], defs.families[&strong()][1..], "same fallbacks");
    }

    #[test]
    fn terminal_cell_is_unchanged() {
        let (plain, ours) = (egui::Context::default(), egui::Context::default());
        install(&ours);
        assert_eq!(in_frame(&plain, base_cell), in_frame(&ours, base_cell));
        let sizes = |ctx: &egui::Context| [5.5, 8.25, 12.0, 14.0, 21.0].map(|s| ctx.fonts_mut(|f| (f.glyph_width(&FontId::monospace(s), 'M'), f.row_height(&FontId::monospace(s)))));
        assert_eq!(in_frame(&plain, sizes), in_frame(&ours, sizes), "at every zoom");
    }
}
