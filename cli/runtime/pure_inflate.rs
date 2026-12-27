#![forbid(unsafe_code)]

//! Pure, zero-dependency DEFLATE output-cap and LZ77 back-reference validation
//! predicates shared between `cli/runtime/image.rs` and `crates/kernel`
//! (extracted to Lean 4 via Hax).

/// Whether appending `add_len` bytes to a buffer of length `current_len` stays
/// within `cap` without integer overflow.
#[inline]
pub fn can_append_within_cap(current_len: usize, add_len: usize, cap: usize) -> bool {
    match current_len.checked_add(add_len) {
        Some(next_len) => next_len <= cap,
        None => false,
    }
}

/// Whether an LZ77 back-reference copy of `length` bytes from `dist` bytes back
/// into a buffer of length `out_len` is in-bounds and stays within `cap` without
/// integer overflow.
#[inline]
pub fn validate_lz77_copy(out_len: usize, dist: usize, length: usize, cap: usize) -> bool {
    (dist > 0) & (dist <= out_len) & can_append_within_cap(out_len, length, cap)
}
