//! Pure build-tool recursion-depth guard and plain generator-anchor scanner
//! extracted to Lean 4 via Hax and called directly by
//! `cli/src/build/{tools,generators}.rs`.

/// Maximum allowed nesting depth for untrusted tool `core/format` JSON docs.
pub const MAX_TOOL_DOC_DEPTH: usize = 256;

/// Advances tool-doc recursion depth by one if `depth < max_depth`, returning
/// `None` once `max_depth` has been reached.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "avoid short-circuit/if branch coverage gaps"
)]
pub fn enter_doc_depth(depth: usize, max_depth: usize) -> Option<usize> {
    match depth < max_depth {
        true => depth.checked_add(1),
        false => None,
    }
}

/// Checks whether `lit` matches `bytes` starting at `at`, returning
/// `(at.saturating_add(lit.len()), matched)`.
#[inline]
#[expect(
    clippy::while_let_loop,
    reason = "avoid uncovered branch-coverage counters on loop condition"
)]
fn match_literal(bytes: &[u8], at: usize, lit: &[u8]) -> (usize, bool) {
    let mut i: usize = 0;
    let mut ok = true;
    loop {
        let expected = match lit.get(i) {
            Some(&expected) => expected,
            None => break,
        };
        let (_, matched) = match_byte(bytes, at.saturating_add(i), expected);
        ok &= matched;
        i = i.saturating_add(1);
    }
    (at.saturating_add(lit.len()), ok)
}

/// Checks whether `bytes` has a single byte `expected` at `at`, returning
/// `(at.saturating_add(1), matched)`.
#[inline]
fn match_byte(bytes: &[u8], at: usize, expected: u8) -> (usize, bool) {
    let next = at.saturating_add(1);
    match bytes.get(at) {
        Some(&b) => (next, b == expected),
        None => (next, false),
    }
}

/// Advances past up to 19 ASCII decimal digits at `at`, returning
/// `(at.saturating_add(digits), 1 <= digits <= 18)`.
#[inline]
#[expect(
    clippy::match_bool,
    clippy::while_let_loop,
    clippy::manual_range_contains,
    reason = "avoid short-circuit/if branch coverage gaps and RangeInclusive for Hax"
)]
fn scan_digits(bytes: &[u8], at: usize) -> (usize, bool) {
    let mut count: usize = 0;
    loop {
        match count < 19 {
            true => {}
            false => break,
        }
        match bytes.get(at.saturating_add(count)) {
            Some(&b) => match (b >= b'0') & (b <= b'9') {
                true => count = count.saturating_add(1),
                false => break,
            },
            None => break,
        }
    }
    (at.saturating_add(count), (count >= 1) & (count <= 18))
}

/// Advances from `at` up to the first `"` or `\` byte, returning
/// `(stop_pos, stopped_at_quote)`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "avoid short-circuit/if branch coverage gaps"
)]
fn scan_unescaped(bytes: &[u8], at: usize) -> (usize, bool) {
    let mut pos = at;
    loop {
        match bytes.get(pos) {
            Some(&b) => match (b == b'"') | (b == b'\\') {
                true => return (pos, b == b'"'),
                false => pos = pos.saturating_add(1),
            },
            None => return (pos, false),
        }
    }
}

/// Scans one compact plain anchor object
/// `{"start":N,"end":N,"file":"...","span":{"start":N,"end":N}}` starting at
/// `at`, returning `(end, matched)`.
#[inline]
fn plain_anchor(bytes: &[u8], at: usize) -> (usize, bool) {
    let (at, a) = match_literal(bytes, at, br#"{"start":"#);
    let (at, b) = scan_digits(bytes, at);
    let (at, c) = match_literal(bytes, at, br#","end":"#);
    let (at, d) = scan_digits(bytes, at);
    let (at, e) = match_literal(bytes, at, br#","file":""#);
    let (at, f) = scan_unescaped(bytes, at);
    let (at, g) = match_literal(bytes, at, br#"","span":{"start":"#);
    let (at, h) = scan_digits(bytes, at);
    let (at, i) = match_literal(bytes, at, br#","end":"#);
    let (at, j) = scan_digits(bytes, at);
    let (at, k1) = match_byte(bytes, at, b'}');
    let (at, k2) = match_byte(bytes, at, b'}');
    (at, a & b & c & d & e & f & g & h & i & j & k1 & k2)
}

/// Returns the byte length of a compact JSON array of one or more plain
/// generator anchors starting at offset 0 of `bytes`, or `None` if `bytes`
/// does not start with such an array.
///
/// Whenever `Some(len)` is returned, `1 <= len <= bytes.len()` and
/// `bytes[len - 1] == b']'`.
#[inline(never)]
#[expect(
    clippy::match_bool,
    reason = "avoid short-circuit/if branch coverage gaps"
)]
pub fn plain_anchors(bytes: &[u8]) -> Option<usize> {
    let mut at: usize = 0;
    let mut before: u8 = b'[';
    loop {
        match bytes.get(at) {
            Some(&b) => match b == before {
                true => {}
                false => return None,
            },
            None => return None,
        }
        let (end, plain) = plain_anchor(bytes, at.saturating_add(1));
        match plain {
            true => {}
            false => return None,
        }
        at = end;
        match bytes.get(at) {
            Some(&b) => match b == b']' {
                true => return Some(at.saturating_add(1)),
                false => {}
            },
            None => return None,
        }
        before = b',';
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enter_doc_depth_enforces_limit() {
        assert_eq!(enter_doc_depth(0, MAX_TOOL_DOC_DEPTH), Some(1));
        assert_eq!(enter_doc_depth(255, MAX_TOOL_DOC_DEPTH), Some(256));
        assert_eq!(enter_doc_depth(256, MAX_TOOL_DOC_DEPTH), None);
        assert_eq!(enter_doc_depth(512, MAX_TOOL_DOC_DEPTH), None);
        assert_eq!(enter_doc_depth(usize::MAX, usize::MAX), None);
    }

    #[test]
    fn plain_anchors_accepts_compact_and_rejects_malformed() {
        let one = br#"[{"start":0,"end":4,"file":"a.proto","span":{"start":7,"end":11}}]"#;
        assert_eq!(plain_anchors(one), Some(one.len()));

        let two_with_tail = br#"[{"start":0,"end":4,"file":"a.proto","span":{"start":7,"end":11}},{"start":12,"end":20,"file":"b.proto","span":{"start":1,"end":2}}],"extra":1"#;
        let expected_len = two_with_tail.len() - br#","extra":1"#.len();
        assert_eq!(plain_anchors(two_with_tail), Some(expected_len));

        // Empty array, wrong opener, and empty input are rejected.
        assert_eq!(plain_anchors(b""), None);
        assert_eq!(plain_anchors(b"{}"), None);
        assert_eq!(plain_anchors(b"[]"), None);

        // Escaped filename is rejected (handled by fallback reader).
        let escaped = br#"[{"start":0,"end":4,"file":"a\"b.proto","span":{"start":7,"end":11}}]"#;
        assert_eq!(plain_anchors(escaped), None);

        // Unterminated filename is rejected.
        let unterminated = br#"[{"start":0,"end":4,"file":"a.proto"#;
        assert_eq!(plain_anchors(unterminated), None);

        // 19-digit integer is rejected (may overflow i64).
        let huge_num =
            br#"[{"start":1234567890123456789,"end":4,"file":"a.proto","span":{"start":7,"end":11}}]"#;
        assert_eq!(plain_anchors(huge_num), None);

        // Truncated right after an anchor (missing `]` / `,`).
        let truncated = br#"[{"start":0,"end":4,"file":"a.proto","span":{"start":7,"end":11}}"#;
        assert_eq!(plain_anchors(truncated), None);

        // Truncated inside digits.
        let trunc_digits = br#"[{"start":12"#;
        assert_eq!(plain_anchors(trunc_digits), None);

        // Wrong separator after first anchor.
        let bad_sep = br#"[{"start":0,"end":4,"file":"a.proto","span":{"start":7,"end":11}}x"#;
        assert_eq!(plain_anchors(bad_sep), None);
    }
}
