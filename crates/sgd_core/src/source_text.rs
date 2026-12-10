//! Text of a file for syntax colouring, decoded as the C# app decodes it: a .NET `StreamReader` over UTF-8 with byte
//! order marks honoured (`Process.StandardOutput` for `cat-file blob`, the cat-file helper's answer and the working
//! file all read this way). A UTF-8 mark is dropped; a UTF-16 or UTF-32 mark selects that encoding; anything else is
//! UTF-8 with invalid bytes replaced. Text that still holds a NUL character is not a source (binary).

/// Decodes `bytes` as `StreamReader(…, Encoding.UTF8, detectEncodingFromByteOrderMarks: true)` does.
pub(crate) fn decode(bytes: &[u8]) -> String {
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        [0xFF, 0xFE, 0x00, 0x00, rest @ ..] => utf32(rest, u32::from_le_bytes),
        [0x00, 0x00, 0xFE, 0xFF, rest @ ..] => utf32(rest, u32::from_be_bytes),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// The decoded text, or None when it holds a NUL character (C#: `text.Contains('\0') ? null : text`).
pub(crate) fn syntax_source(bytes: &[u8]) -> Option<String> {
    let text = decode(bytes);
    if text.contains('\0') { None } else { Some(text) }
}

fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> String {
    let units = bytes.as_chunks::<2>().0.iter().map(|pair| unit(*pair));
    let mut text: String = char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
    if !bytes.len().is_multiple_of(2) {
        text.push(char::REPLACEMENT_CHARACTER);
    }
    text
}

fn utf32(bytes: &[u8], unit: fn([u8; 4]) -> u32) -> String {
    let mut text: String = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|four| char::from_u32(unit(*four)).unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    if !bytes.len().is_multiple_of(4) {
        text.push(char::REPLACEMENT_CHARACTER);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_order_marks_choose_the_encoding_and_are_dropped() {
        assert_eq!(decode(b"\xEF\xBB\xBFhi\n"), "hi\n");
        assert_eq!(decode(&[0xFF, 0xFE, b'h', 0, b'i', 0]), "hi");
        assert_eq!(decode(&[0xFE, 0xFF, 0, b'h', 0, b'i']), "hi");
        assert_eq!(decode(&[0xFF, 0xFE, 0, 0, b'h', 0, 0, 0]), "h");
        assert_eq!(decode(&[0, 0, 0xFE, 0xFF, 0, 0, 0, b'h']), "h");
        assert_eq!(decode(b"plain \xFF text"), "plain \u{FFFD} text");
        assert_eq!(decode(&[0xFF, 0xFE, b'h']), "\u{FFFD}");
    }

    #[test]
    fn a_nul_character_after_decoding_means_binary() {
        assert_eq!(syntax_source(&[1, 0, 2]), None);
        assert_eq!(syntax_source(&[0xFF, 0xFE, b'h', 0, b'i', 0]).as_deref(), Some("hi"));
        assert_eq!(syntax_source(&[0xFF, 0xFE, 0, 0]).as_deref(), Some(""));
    }
}
