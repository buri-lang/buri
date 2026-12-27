#![forbid(unsafe_code)]

//! Pure, zero-dependency HTTP framing, header-safety, and chunk-CRLF
//! validation predicates shared between `cli/runtime/{net,http}.rs` and
//! `crates/kernel` (extracted to Lean 4 via Hax).

/// Lowercases an ASCII uppercase letter (`A`..=`Z`), leaving all other bytes unchanged.
#[allow(
    clippy::manual_range_contains,
    reason = "explicit comparisons extract cleanly to Lean 4 via Hax without RangeInclusive"
)]
#[inline]
pub fn ascii_to_lower(byte: u8) -> u8 {
    if (byte >= b'A') & (byte <= b'Z') {
        byte.wrapping_add(32)
    } else {
        byte
    }
}

/// Helper reading a byte from a slice without returning a borrow.
#[allow(
    clippy::manual_map,
    reason = "explicit match avoids closures for Hax/Aeneas extraction"
)]
#[inline]
fn slice_get_u8(slice: &[u8], idx: usize) -> Option<u8> {
    match slice.get(idx) {
        Some(&b) => Some(b),
        None => None,
    }
}

/// ASCII case-insensitive byte-slice equality.
#[inline]
pub fn eq_ignore_ascii_case_bytes(left: &[u8], right: &[u8]) -> bool {
    let mut ok = left.len() == right.len();
    let mut idx: usize = 0;
    while let Some(&lb) = left.get(idx) {
        match slice_get_u8(right, idx) {
            Some(rb) => ok &= ascii_to_lower(lb) == ascii_to_lower(rb),
            None => ok = false,
        }
        idx = idx.saturating_add(1);
    }
    ok
}

/// Whether a response header name is transport-owned and must be stripped
/// regardless of ASCII casing (`content-length`, `connection`, `transfer-encoding`).
#[inline]
pub fn is_forbidden_response_header(name: &[u8]) -> bool {
    eq_ignore_ascii_case_bytes(name, b"content-length")
        | eq_ignore_ascii_case_bytes(name, b"connection")
        | eq_ignore_ascii_case_bytes(name, b"transfer-encoding")
}

/// Whether a single byte is safe in an HTTP/1.1 header name or value
/// (rejects CR `\r`, LF `\n`, and NUL `\0` to prevent response splitting).
#[inline]
pub fn is_safe_header_byte(byte: u8) -> bool {
    (byte != b'\r') & (byte != b'\n') & (byte != 0)
}

/// Whether every byte in `bytes` is safe in an HTTP/1.1 header name or value.
#[inline]
pub fn is_safe_header_bytes(bytes: &[u8]) -> bool {
    let mut ok = true;
    let mut idx: usize = 0;
    while let Some(&byte) = bytes.get(idx) {
        ok &= is_safe_header_byte(byte);
        idx = idx.saturating_add(1);
    }
    ok
}

/// Combines a previously seen `Content-Length` value with a newly parsed one
/// per RFC 9112 §6.3: identical duplicates are accepted, conflicting values are rejected.
#[inline]
pub fn combine_http_content_length(prev: Option<usize>, next: usize) -> Option<usize> {
    match prev {
        None => Some(next),
        Some(existing) => {
            if existing == next {
                Some(existing)
            } else {
                None
            }
        }
    }
}

/// Enforces RFC 9112 §6.3 framing exclusivity: a message must never carry both
/// `Content-Length` and `Transfer-Encoding`.
#[inline]
pub fn validate_framing_exclusivity(has_content_length: bool, has_transfer_encoding: bool) -> bool {
    !(has_content_length & has_transfer_encoding)
}

/// Verifies that `data` has a `\r\n` terminator immediately at byte offset `pos`.
#[inline]
pub fn verify_chunk_crlf(data: &[u8], pos: usize) -> bool {
    match pos.checked_add(1) {
        Some(next) => match (slice_get_u8(data, pos), slice_get_u8(data, next)) {
            (Some(b0), Some(b1)) => (b0 == b'\r') & (b1 == b'\n'),
            _ => false,
        },
        None => false,
    }
}
