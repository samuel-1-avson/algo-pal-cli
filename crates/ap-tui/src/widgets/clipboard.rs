//! Copy to the system clipboard over OSC 52.
//!
//! [`payload`] turns a view into plain 7-bit ASCII: glyphs take the same stand-ins
//! as `:ascii`, and control characters other than newline and tab are dropped, so
//! a chart or log pastes cleanly into any editor. [`osc52`] frames that text as the
//! terminal escape that asks the terminal to set the clipboard. Terminals that
//! ignore OSC 52 show nothing, so the confirmation toast is the only feedback there.
//! Nothing here reads the clipboard or the clock.

// Base64 indices are masked to six bits before every cast, so none of them truncate.
#![allow(clippy::cast_possible_truncation)]

use std::io::{self, Write};

use crate::render::ascii_fallback;

/// Largest payload sent in one escape. Many terminals cap OSC 52 near 100 KB, and
/// a larger copy is cut at a whole line so the box alignment survives.
pub const MAX_PAYLOAD_BYTES: usize = 64 * 1024;

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with `=` padding (RFC 4648 section 4).
#[must_use]
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied();
        let third = chunk.get(2).copied();
        let word = (u32::from(first) << 16)
            | (u32::from(second.unwrap_or(0)) << 8)
            | u32::from(third.unwrap_or(0));
        for shift in [18, 12, 6, 0] {
            let index = ((word >> shift) & 0x3f) as usize;
            out.push(char::from(BASE64_ALPHABET[index]));
        }
        if second.is_none() {
            out.replace_range(out.len() - 2.., "==");
        } else if third.is_none() {
            out.replace_range(out.len() - 1.., "=");
        }
    }
    out
}

/// The OSC 52 sequence that copies `text` to the clipboard (`c` selection), ended
/// with BEL.
#[must_use]
pub fn osc52(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", base64_encode(text.as_bytes()))
}

/// Writes the OSC 52 sequence to standard output and flushes it.
///
/// # Errors
///
/// Returns the I/O error when standard output cannot be written.
pub fn write_osc52(text: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(osc52(text).as_bytes())?;
    out.flush()
}

/// Plain 7-bit ASCII. Newline and tab survive; other control characters are
/// dropped; every other glyph becomes its `:ascii` stand-in.
#[must_use]
pub fn plain_ascii(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\n' | '\t' => out.push(character),
            '\r' => {}
            other if other.is_ascii() && !other.is_ascii_control() => out.push(other),
            other if other.is_control() => {}
            other => out.push_str(ascii_fallback(other)),
        }
    }
    out
}

/// The text to copy: plain ASCII, cut at a whole line once it passes
/// [`MAX_PAYLOAD_BYTES`].
#[must_use]
pub fn payload(text: &str) -> String {
    let ascii = plain_ascii(text);
    if ascii.len() <= MAX_PAYLOAD_BYTES {
        return ascii;
    }
    let mut kept = String::new();
    for line in ascii.split_inclusive('\n') {
        if kept.len() + line.len() > MAX_PAYLOAD_BYTES {
            break;
        }
        kept.push_str(line);
    }
    kept
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::{MAX_PAYLOAD_BYTES, base64_encode, osc52, payload, plain_ascii};

    #[test]
    fn base64_matches_the_rfc_4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn osc52_frames_the_base64_payload_on_the_clipboard_selection() {
        assert_eq!(osc52("hi"), "\x1b]52;c;aGk=\x07");
        assert_eq!(osc52(""), "\x1b]52;c;\x07");
    }

    #[test]
    fn plain_ascii_maps_glyphs_and_keeps_layout_characters() {
        assert_eq!(plain_ascii("▲ up │\n\tdone"), "^ up |\n\tdone");
        assert_eq!(plain_ascii("a\u{7}b\rc"), "abc", "bell and CR are dropped");
        assert!(plain_ascii("╭─╮ ░▒▓ ⠿ é ★").is_ascii());
    }

    #[test]
    fn payload_cuts_at_a_whole_line_under_the_cap() {
        let line = "x".repeat(99) + "\n";
        let big = line.repeat(MAX_PAYLOAD_BYTES / 100 + 10);
        let cut = payload(&big);
        assert!(cut.len() <= MAX_PAYLOAD_BYTES);
        assert!(cut.ends_with('\n'), "keeps whole lines");
        assert_eq!(payload("small\n"), "small\n");
    }
}
