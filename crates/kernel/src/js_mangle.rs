//! Pure JavaScript identifier classification, bijective base-54/64 short-name
//! mangling, and ECMA-262 strict-mode reserved-word checking extracted to
//! Lean 4 via Hax and called directly by
//! `crates/js/src/compiler/backend/js/javascript.rs`.

/// Classification returned by [`ident_byte`] for bytes that may start a JS
/// identifier (`a-z`, `A-Z`, `_`, `$`).
pub const IDENT_START: u8 = 2;

/// Classifies an ASCII byte for JS identifier scanning:
/// - `2` (`IDENT_START`) for `a-z`, `A-Z`, `_`, `$`
/// - `1` for `0-9` (valid continuation only)
/// - `0` for all other bytes
#[allow(
    clippy::manual_range_contains,
    reason = "explicit comparisons extract cleanly to Lean 4 via Hax without RangeInclusive"
)]
pub fn ident_byte(byte: u8) -> u8 {
    let is_digit = (byte >= b'0') & (byte <= b'9');
    let is_start = ((byte >= b'a') & (byte <= b'z'))
        | ((byte >= b'A') & (byte <= b'Z'))
        | (byte == b'_')
        | (byte == b'$');
    match (is_digit, is_start) {
        (true, _) => 1,
        (false, true) => IDENT_START,
        (false, false) => 0,
    }
}

/// Maps `0..54` to the 54-byte first-character alphabet (`a-z`, `A-Z`, `_`, `$`).
#[allow(
    clippy::manual_range_contains,
    reason = "explicit comparisons extract cleanly to Lean 4 via Hax"
)]
pub fn first_alphabet_byte(idx: usize) -> u8 {
    match (idx < 26, idx < 52, idx == 52) {
        (true, _, _) => (b'a' as usize).wrapping_add(idx) as u8,
        (false, true, _) => (b'A' as usize).wrapping_add(idx.wrapping_sub(26)) as u8,
        (false, false, true) => b'_',
        (false, false, false) => b'$',
    }
}

/// Exact inverse of [`first_alphabet_byte`] on the 54-byte first alphabet.
#[allow(
    clippy::manual_range_contains,
    reason = "explicit comparisons extract cleanly to Lean 4 via Hax"
)]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on decoder inverse helpers"
)]
pub fn first_alphabet_index(byte: u8) -> Option<usize> {
    match (byte >= b'a') & (byte <= b'z') {
        true => Some(byte.wrapping_sub(b'a') as usize),
        false => match (byte >= b'A') & (byte <= b'Z') {
            true => Some(26usize.wrapping_add(byte.wrapping_sub(b'A') as usize)),
            false => match byte {
                b'_' => Some(52),
                b'$' => Some(53),
                _ => None,
            },
        },
    }
}

/// Maps `0..64` to the 64-byte continuation alphabet (`a-z`, `A-Z`, `_`, `$`, `0-9`).
#[allow(
    clippy::manual_range_contains,
    reason = "explicit comparisons extract cleanly to Lean 4 via Hax"
)]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on rare alphabet ranges"
)]
pub fn rest_alphabet_byte(idx: usize) -> u8 {
    match idx < 54 {
        true => first_alphabet_byte(idx),
        false => (b'0' as usize).wrapping_add(idx.wrapping_sub(54)) as u8,
    }
}

/// Exact inverse of [`rest_alphabet_byte`] on the 64-byte continuation alphabet.
#[allow(
    clippy::manual_range_contains,
    reason = "explicit comparisons extract cleanly to Lean 4 via Hax"
)]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on decoder inverse helpers"
)]
pub fn rest_alphabet_index(byte: u8) -> Option<usize> {
    match first_alphabet_index(byte) {
        Some(first) => Some(first),
        None => match (byte >= b'0') & (byte <= b'9') {
            true => Some(54usize.wrapping_add(byte.wrapping_sub(b'0') as usize)),
            false => None,
        },
    }
}

/// Generates the `n`-th mangled JavaScript identifier as ASCII bytes in
/// mixed-radix bijective order (base 54 for the first byte, bijective base 64
/// for all subsequent bytes).
pub fn short_name_bytes(mut n: usize) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    out.push(first_alphabet_byte(n % 54));
    n /= 54;
    while n > 0 {
        n = n.saturating_sub(1);
        out.push(rest_alphabet_byte(n % 64));
        n /= 64;
    }
    out
}

/// Decodes the bijective base-64 continuation suffix `bytes[1..]`.
fn decode_short_name_tail(bytes: &[u8]) -> Option<usize> {
    decode_short_name_tail_from(bytes, bytes.len(), 0)
}

#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on decoder inverse helpers"
)]
fn decode_short_name_tail_from(bytes: &[u8], idx: usize, high: usize) -> Option<usize> {
    match idx > 1 {
        false => Some(high),
        true => {
            let next_idx = idx.saturating_sub(1);
            match bytes.get(next_idx) {
                None => None,
                Some(&byte) => match rest_alphabet_index(byte) {
                    None => None,
                    Some(digit) => match high.checked_mul(64) {
                        None => None,
                        Some(m) => match m.checked_add(digit) {
                            None => None,
                            Some(s) => match s.checked_add(1) {
                                None => None,
                                Some(next_high) => {
                                    decode_short_name_tail_from(bytes, next_idx, next_high)
                                }
                            },
                        },
                    },
                },
            }
        }
    }
}

/// Decodes a mangled short-name byte slice back to its counter `n` (left
/// inverse of [`short_name_bytes`], proving injectivity of JS mangling).
pub fn decode_short_name(bytes: &[u8]) -> Option<usize> {
    let first = *bytes.first()?;
    let low = first_alphabet_index(first)?;
    let high = decode_short_name_tail(bytes)?;
    high.checked_mul(54)?.checked_add(low)
}

fn byte_at_eq(rhs: &[u8], idx: usize, expected: u8) -> bool {
    match rhs.get(idx) {
        Some(&b) => expected == b,
        None => false,
    }
}

/// Exact byte-slice equality helper extracted cleanly by Hax.
fn bytes_eq(lhs: &[u8], rhs: &[u8]) -> bool {
    let mut eq = lhs.len() == rhs.len();
    let mut idx: usize = 0;
    while let Some(&a) = lhs.get(idx) {
        eq &= byte_at_eq(rhs, idx, a);
        idx = idx.saturating_add(1);
    }
    eq
}

fn is_js_reserved_2(bytes: &[u8]) -> bool {
    bytes_eq(bytes, b"do")
        | bytes_eq(bytes, b"if")
        | bytes_eq(bytes, b"in")
        | bytes_eq(bytes, b"of")
}

fn is_js_reserved_3(bytes: &[u8]) -> bool {
    bytes_eq(bytes, b"for")
        | bytes_eq(bytes, b"let")
        | bytes_eq(bytes, b"new")
        | bytes_eq(bytes, b"try")
        | bytes_eq(bytes, b"var")
}

fn is_js_reserved_4(bytes: &[u8]) -> bool {
    let a = bytes_eq(bytes, b"case")
        | bytes_eq(bytes, b"else")
        | bytes_eq(bytes, b"enum")
        | bytes_eq(bytes, b"eval")
        | bytes_eq(bytes, b"null");
    let b = bytes_eq(bytes, b"this")
        | bytes_eq(bytes, b"true")
        | bytes_eq(bytes, b"void")
        | bytes_eq(bytes, b"with");
    a | b
}

fn is_js_reserved_5(bytes: &[u8]) -> bool {
    let a = bytes_eq(bytes, b"await")
        | bytes_eq(bytes, b"break")
        | bytes_eq(bytes, b"catch")
        | bytes_eq(bytes, b"class")
        | bytes_eq(bytes, b"const");
    let b = bytes_eq(bytes, b"false")
        | bytes_eq(bytes, b"super")
        | bytes_eq(bytes, b"throw")
        | bytes_eq(bytes, b"while")
        | bytes_eq(bytes, b"yield");
    a | b
}

fn is_js_reserved_6(bytes: &[u8]) -> bool {
    let a = bytes_eq(bytes, b"delete")
        | bytes_eq(bytes, b"export")
        | bytes_eq(bytes, b"import")
        | bytes_eq(bytes, b"public");
    let b = bytes_eq(bytes, b"return")
        | bytes_eq(bytes, b"static")
        | bytes_eq(bytes, b"switch")
        | bytes_eq(bytes, b"typeof");
    a | b
}

fn is_js_reserved_7(bytes: &[u8]) -> bool {
    bytes_eq(bytes, b"default")
        | bytes_eq(bytes, b"extends")
        | bytes_eq(bytes, b"finally")
        | bytes_eq(bytes, b"package")
        | bytes_eq(bytes, b"private")
}

fn is_js_reserved_8_to_10(bytes: &[u8]) -> bool {
    let a = bytes_eq(bytes, b"continue")
        | bytes_eq(bytes, b"debugger")
        | bytes_eq(bytes, b"function")
        | bytes_eq(bytes, b"arguments");
    let b = bytes_eq(bytes, b"interface")
        | bytes_eq(bytes, b"protected")
        | bytes_eq(bytes, b"implements")
        | bytes_eq(bytes, b"instanceof");
    a | b
}

/// Whether `bytes` is a JavaScript keyword, strict-mode reserved word,
/// contextual statement keyword (`of`), or strict-mode forbidden binding
/// (`eval`, `arguments`) that the ES-module mangler must never emit.
pub fn is_js_reserved(bytes: &[u8]) -> bool {
    match bytes.len() {
        2 => is_js_reserved_2(bytes),
        3 => is_js_reserved_3(bytes),
        4 => is_js_reserved_4(bytes),
        5 => is_js_reserved_5(bytes),
        6 => is_js_reserved_6(bytes),
        7 => is_js_reserved_7(bytes),
        #[expect(
            clippy::manual_range_patterns,
            reason = "explicit arm list extracts cleanly to a Lean match in Hax/Aeneas"
        )]
        8 | 9 | 10 => is_js_reserved_8_to_10(bytes),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_name_roundtrips_and_emits_valid_js_idents() {
        for n in 0..5000usize {
            let bytes = short_name_bytes(n);
            assert!(!bytes.is_empty());
            assert_eq!(ident_byte(bytes[0]), IDENT_START);
            for &b in &bytes[1..] {
                assert!(ident_byte(b) >= 1);
            }
            assert_eq!(decode_short_name(&bytes), Some(n));
        }
        assert_eq!(short_name_bytes(0), b"a");
        assert_eq!(short_name_bytes(53), b"$");
        assert_eq!(short_name_bytes(54), b"aa");
    }

    #[test]
    fn js_reserved_blocks_strict_mode_and_es_keywords() {
        for kw in [
            "debugger",
            "arguments",
            "eval",
            "static",
            "public",
            "private",
            "protected",
            "package",
            "interface",
            "implements",
            "let",
            "const",
            "await",
            "yield",
        ] {
            assert!(is_js_reserved(kw.as_bytes()), "expected {kw} reserved");
        }
        assert!(!is_js_reserved(b"a"));
        assert!(!is_js_reserved(b"foo"));
    }
}
