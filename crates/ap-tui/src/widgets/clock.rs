//! Block-digit clock text for the status bar.
//!
//! Ports `renderCompactBlockTime` from `lib/terminal/ascii-clock.ts`. Every
//! digit is exactly three cells wide and the colon one, so the three rows align
//! in any monospaced font. The font tables are the reference's; an unknown
//! character falls back to the dash glyph, exactly as the reference does.

// The module is named after its central widget.
#![allow(clippy::module_name_repetitions)]

/// Three-row compact font using half and full blocks.
const COMPACT_UNICODE_FONT: [(char, [&str; 3]); 13] = [
    ('0', ["█▀█", "█ █", "█▄█"]),
    ('1', ["▄█ ", " █ ", "▄█▄"]),
    ('2', ["▀▀█", "█▀▀", "█▄▄"]),
    ('3', ["▀▀█", " ▀█", "▄▄█"]),
    ('4', ["█ █", "▀▀█", "  █"]),
    ('5', ["█▀▀", "▀▀█", "▄▄█"]),
    ('6', ["█▀▀", "█▀█", "█▄█"]),
    ('7', ["▀▀█", "  █", "  █"]),
    ('8', ["█▀█", "█▀█", "█▄█"]),
    ('9', ["█▀█", "▀▀█", "▄▄█"]),
    (':', ["▄", " ", "▀"]),
    ('-', ["   ", "▀▀▀", "   "]),
    (' ', [" ", " ", " "]),
];

/// Three-row compact font using only `#`, `.` and spaces.
const COMPACT_ASCII_FONT: [(char, [&str; 3]); 13] = [
    ('0', ["###", "# #", "###"]),
    ('1', [" # ", " # ", "###"]),
    ('2', ["###", " ##", "###"]),
    ('3', ["###", " ##", "###"]),
    ('4', ["# #", "###", "  #"]),
    ('5', ["###", "## ", "###"]),
    ('6', ["#  ", "###", "###"]),
    ('7', ["###", "  #", "  #"]),
    ('8', ["###", "###", "###"]),
    ('9', ["###", "###", "  #"]),
    (':', [".", " ", "."]),
    ('-', ["   ", "---", "   "]),
    (' ', [" ", " ", " "]),
];

/// Renders a three-row compact block-digit string such as `14:28`.
///
/// Rows are joined with `\n`; glyphs within a row are separated by one space,
/// so the output width is `4 * chars - 1` cells for the fixture's font.
#[must_use]
pub fn render_compact_block_time(text: &str, strict_ascii: bool) -> String {
    let font = if strict_ascii {
        &COMPACT_ASCII_FONT
    } else {
        &COMPACT_UNICODE_FONT
    };
    let dash = glyph(font, '-').unwrap_or(["   ", "   ", "   "]);
    let rows = text.chars().fold(
        [Vec::new(), Vec::new(), Vec::new()],
        |mut rows, character| {
            let glyph = glyph(font, character).unwrap_or(dash);
            for (row, segment) in rows.iter_mut().zip(glyph) {
                row.push(segment);
            }
            rows
        },
    );
    rows.map(|row| row.join(" ")).join("\n")
}

/// Looks one character up in a font table.
fn glyph<'a>(font: &[(char, [&'a str; 3])], character: char) -> Option<[&'a str; 3]> {
    font.iter()
        .find(|(key, _)| *key == character)
        .map(|(_, glyph)| *glyph)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::render_compact_block_time;

    #[test]
    fn compact_clock_matches_the_reference_fonts() {
        assert_eq!(
            render_compact_block_time("12:34", false),
            "▄█  ▀▀█ ▄ ▀▀█ █ █\n █  █▀▀    ▀█ ▀▀█\n▄█▄ █▄▄ ▀ ▄▄█   █"
        );
        assert_eq!(
            render_compact_block_time("12:34", true),
            " #  ### . ### # #\n #   ##    ## ###\n### ### . ###   #"
        );
    }

    #[test]
    fn unknown_characters_fall_back_to_the_dash_glyph() {
        let fallback = render_compact_block_time("x", true);
        assert_eq!(fallback, render_compact_block_time("-", true));
        assert_eq!(fallback.lines().count(), 3);
    }
}
