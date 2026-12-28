//! Pure YAML/TAPI `.tbd` symbol sanitization, flow-list bracket-depth
//! tracking, and BSD `ar`/FAT archive member bounds checking extracted to
//! Lean 4 via Hax and called directly by `cli/src/build/libsystem.rs`.

/// Returns `true` iff `bytes` is non-empty and contains no byte that could
/// break out of or corrupt a YAML/TAPI single-quoted flow-list scalar
/// (`'`, `\r`, `\n`, or `\0`).
#[inline]
pub fn is_safe_tbd_single_quoted_symbol(bytes: &[u8]) -> bool {
    let mut safe = !bytes.is_empty();
    let mut idx: usize = 0;
    while let Some(&b) = bytes.get(idx) {
        let forbidden = (b == b'\'') | (b == b'\r') | (b == b'\n') | (b == 0);
        safe &= !forbidden;
        idx = idx.saturating_add(1);
    }
    safe
}

/// Advances a YAML flow-list bracket nesting `depth` by a single `byte`:
/// increments (saturating) on `b'['`, decrements (saturating at `0`, never
/// underflowing) on `b']'`, and leaves `depth` unchanged otherwise.
#[inline]
pub fn step_bracket_depth(depth: usize, byte: u8) -> usize {
    match byte {
        b'[' => depth.saturating_add(1),
        b']' => depth.saturating_sub(1),
        _ => depth,
    }
}

/// Validates a BSD `ar` member (or FAT slice) body starting at `pos` with byte
/// length `size` inside a buffer of length `file_len`, returning
/// `Some((end, next_pos))` where `end = pos + size <= file_len` and
/// `next_pos = end + (size & 1)` advances to the 2-byte even-aligned next
/// member.
#[inline]
#[expect(
    clippy::match_bool,
    clippy::manual_map,
    reason = "explicit match for clean LLVM branch coverage and closure-free Hax extraction"
)]
pub fn checked_ar_member_span(pos: usize, size: usize, file_len: usize) -> Option<(usize, usize)> {
    match pos.checked_add(size) {
        None => None,
        Some(end) => match end <= file_len {
            false => None,
            true => match end.checked_add(size & 1) {
                None => None,
                Some(next) => Some((end, next)),
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_tbd_symbol_rejects_empty_quote_newlines_and_nul() {
        assert!(is_safe_tbd_single_quoted_symbol(b"_printf"));
        assert!(is_safe_tbd_single_quoted_symbol(b"$ld$hide$os10.0$_old"));
        assert!(!is_safe_tbd_single_quoted_symbol(b""));
        assert!(!is_safe_tbd_single_quoted_symbol(b"_a'b"));
        assert!(!is_safe_tbd_single_quoted_symbol(b"_a\nb"));
        assert!(!is_safe_tbd_single_quoted_symbol(b"_a\rb"));
        assert!(!is_safe_tbd_single_quoted_symbol(b"_a\0b"));
    }

    #[test]
    fn bracket_depth_steps_without_underflow_or_overflow() {
        assert_eq!(step_bracket_depth(0, b'['), 1);
        assert_eq!(step_bracket_depth(1, b']'), 0);
        assert_eq!(step_bracket_depth(0, b']'), 0);
        assert_eq!(step_bracket_depth(usize::MAX, b'['), usize::MAX);
        assert_eq!(step_bracket_depth(3, b'a'), 3);
    }

    #[test]
    fn checked_ar_member_span_checks_bounds_and_alignment() {
        assert_eq!(checked_ar_member_span(68, 10, 100), Some((78, 78)));
        assert_eq!(checked_ar_member_span(68, 11, 100), Some((79, 80)));
        assert_eq!(checked_ar_member_span(68, 33, 100), None);
        assert_eq!(checked_ar_member_span(usize::MAX, 1, usize::MAX), None);
        assert_eq!(checked_ar_member_span(usize::MAX - 1, 1, usize::MAX), None);
    }
}
