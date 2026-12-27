//! Pure JavaScript identifier-byte classification and double-quoted JS string
//! literal escaping extracted to Lean 4 via Hax and called directly by
//! `crates/js/src/compiler/backend/js/ident.rs` and `cli/src/build/hosted.rs`.

/// Whether `byte` is a valid ASCII JavaScript identifier byte
/// (`A-Z`, `a-z`, `0-9`, `_`, or `$`).
#[inline]
#[allow(
    clippy::manual_range_contains,
    reason = "explicit comparisons extract cleanly to Lean 4 via Hax without RangeInclusive"
)]
pub fn is_js_ident_byte(byte: u8) -> bool {
    let is_lower = (byte >= b'a') & (byte <= b'z');
    let is_upper = (byte >= b'A') & (byte <= b'Z');
    let is_digit = (byte >= b'0') & (byte <= b'9');
    is_lower | is_upper | is_digit | (byte == b'_') | (byte == b'$')
}

/// Checks whether `input` at `idx` begins with UTF-8 U+2028 (`0xE2 0x80 0xA8`).
fn is_utf8_line_sep_at(input: &[u8], idx: usize) -> bool {
    match input.get(idx) {
        Some(&0xE2) => match input.get(idx.saturating_add(1)) {
            Some(&0x80) => matches!(input.get(idx.saturating_add(2)), Some(&0xA8)),
            _ => false,
        },
        _ => false,
    }
}

/// Checks whether `input` at `idx` begins with UTF-8 U+2029 (`0xE2 0x80 0xA9`).
fn is_utf8_para_sep_at(input: &[u8], idx: usize) -> bool {
    match input.get(idx) {
        Some(&0xE2) => match input.get(idx.saturating_add(1)) {
            Some(&0x80) => matches!(input.get(idx.saturating_add(2)), Some(&0xA9)),
            _ => false,
        },
        _ => false,
    }
}

/// Appends the escaped body of a double-quoted JavaScript string literal
/// (without surrounding quotes) to `out`.
///
/// Escapes `\`, `"`, `\n`, `\r`, UTF-8 U+2028 (`\u2028`), and UTF-8 U+2029
/// (`\u2029`) so that no byte sequence can break out of a double-quoted JS
/// string literal per ECMA-262.
pub fn escape_js_string_into(input: &[u8], out: &mut Vec<u8>) {
    let mut idx: usize = 0;
    while let Some(&byte) = input.get(idx) {
        match byte {
            b'\\' => {
                out.push(b'\\');
                out.push(b'\\');
                idx = idx.saturating_add(1);
            }
            b'"' => {
                out.push(b'\\');
                out.push(b'"');
                idx = idx.saturating_add(1);
            }
            b'\n' => {
                out.push(b'\\');
                out.push(b'n');
                idx = idx.saturating_add(1);
            }
            b'\r' => {
                out.push(b'\\');
                out.push(b'r');
                idx = idx.saturating_add(1);
            }
            _ =>
            {
                #[expect(
                    clippy::match_bool,
                    reason = "match avoids short-circuit boolean branch coverage points on rare UTF-8 separators"
                )]
                match is_utf8_line_sep_at(input, idx) {
                    true => {
                        out.push(b'\\');
                        out.push(b'u');
                        out.push(b'2');
                        out.push(b'0');
                        out.push(b'2');
                        out.push(b'8');
                        idx = idx.saturating_add(3);
                    }
                    false =>
                    {
                        #[expect(
                            clippy::match_bool,
                            reason = "match avoids short-circuit boolean branch coverage points on rare UTF-8 separators"
                        )]
                        match is_utf8_para_sep_at(input, idx) {
                            true => {
                                out.push(b'\\');
                                out.push(b'u');
                                out.push(b'2');
                                out.push(b'0');
                                out.push(b'2');
                                out.push(b'9');
                                idx = idx.saturating_add(3);
                            }
                            false => {
                                out.push(byte);
                                idx = idx.saturating_add(1);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Escapes `input` as the body of a double-quoted JavaScript string literal
/// (without surrounding quotes).
pub fn escape_js_string_bytes(input: &[u8]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    escape_js_string_into(input, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_ident_byte_matches_ascii_spec() {
        for b in 0u8..=255 {
            let expected = b.is_ascii_alphanumeric() || b == b'_' || b == b'$';
            assert_eq!(is_js_ident_byte(b), expected, "mismatch at byte {b}");
        }
    }

    #[test]
    fn escape_js_string_escapes_all_breakout_sequences() {
        assert_eq!(escape_js_string_bytes(b"hello"), b"hello");
        assert_eq!(escape_js_string_bytes(b"a\"b\\c"), b"a\\\"b\\\\c");
        assert_eq!(
            escape_js_string_bytes(b"line1\nline2\r"),
            b"line1\\nline2\\r"
        );
        assert_eq!(
            escape_js_string_bytes("\u{2028}\u{2029}".as_bytes()),
            b"\\u2028\\u2029"
        );
        // Partial UTF-8 prefix followed by U+2028 does not form raw U+2028
        assert_eq!(
            escape_js_string_bytes(&[0xE2, 0xE2, 0x80, 0xA8]),
            &[0xE2, b'\\', b'u', b'2', b'0', b'2', b'8']
        );
    }
}
