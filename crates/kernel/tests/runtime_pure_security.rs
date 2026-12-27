use buri_kernel::pure_http::{
    ascii_to_lower, combine_http_content_length, eq_ignore_ascii_case_bytes,
    is_forbidden_response_header, is_safe_header_byte, is_safe_header_bytes,
    validate_framing_exclusivity, verify_chunk_crlf,
};
use buri_kernel::pure_inflate::{can_append_within_cap, validate_lz77_copy};

#[test]
fn pure_http_forbidden_response_headers_case_insensitive() {
    assert!(is_forbidden_response_header(b"content-length"));
    assert!(is_forbidden_response_header(b"Content-Length"));
    assert!(is_forbidden_response_header(b"CONTENT-LENGTH"));
    assert!(is_forbidden_response_header(b"cOnTeNt-LeNgTh"));

    assert!(is_forbidden_response_header(b"connection"));
    assert!(is_forbidden_response_header(b"Connection"));
    assert!(is_forbidden_response_header(b"CONNECTION"));

    assert!(is_forbidden_response_header(b"transfer-encoding"));
    assert!(is_forbidden_response_header(b"Transfer-Encoding"));
    assert!(is_forbidden_response_header(b"TRANSFER-ENCODING"));

    assert!(!is_forbidden_response_header(b"content-type"));
    assert!(!is_forbidden_response_header(b"x-content-length"));
    assert!(!is_forbidden_response_header(b"content-length-extra"));
    assert!(!is_forbidden_response_header(b""));
}

#[test]
fn pure_http_safe_header_bytes_rejects_cr_lf_nul() {
    assert!(is_safe_header_bytes(b"text/plain; charset=utf-8"));
    assert!(is_safe_header_bytes(b""));
    assert!(!is_safe_header_bytes(b"foo\r\nEvil: 1"));
    assert!(!is_safe_header_bytes(b"foo\rbar"));
    assert!(!is_safe_header_bytes(b"foo\nbar"));
    assert!(!is_safe_header_bytes(b"foo\0bar"));
    assert!(!is_safe_header_byte(b'\r'));
    assert!(!is_safe_header_byte(b'\n'));
    assert!(!is_safe_header_byte(0));
    assert!(is_safe_header_byte(b' '));
}

#[test]
fn pure_http_combine_content_length_and_framing_exclusivity() {
    assert_eq!(combine_http_content_length(None, 42), Some(42));
    assert_eq!(combine_http_content_length(Some(42), 42), Some(42));
    assert_eq!(combine_http_content_length(Some(42), 43), None);
    assert_eq!(combine_http_content_length(Some(0), 1), None);

    assert!(validate_framing_exclusivity(false, false));
    assert!(validate_framing_exclusivity(true, false));
    assert!(validate_framing_exclusivity(false, true));
    assert!(!validate_framing_exclusivity(true, true));
}

#[test]
fn pure_http_verify_chunk_crlf_checks_exact_terminator_and_bounds() {
    assert!(verify_chunk_crlf(b"hello\r\n0\r\n\r\n", 5));
    assert!(!verify_chunk_crlf(b"hello\rX0\r\n\r\n", 5));
    assert!(!verify_chunk_crlf(b"helloX\n0\r\n\r\n", 5));
    assert!(!verify_chunk_crlf(b"hello\r", 5));
    assert!(!verify_chunk_crlf(b"hello", 5));
    assert!(!verify_chunk_crlf(b"\r\n", usize::MAX));
    assert_eq!(ascii_to_lower(b'A'), b'a');
    assert_eq!(ascii_to_lower(b'Z'), b'z');
    assert_eq!(ascii_to_lower(b'-'), b'-');
    assert!(eq_ignore_ascii_case_bytes(b"AbC-1", b"abc-1"));
    assert!(!eq_ignore_ascii_case_bytes(b"abc", b"abcd"));
}

#[test]
fn pure_inflate_cap_and_lz77_copy_never_overshoot_or_overflow() {
    assert!(can_append_within_cap(100, 58, 158));
    assert!(!can_append_within_cap(100, 258, 158));
    assert!(!can_append_within_cap(usize::MAX, 1, usize::MAX));
    assert!(can_append_within_cap(usize::MAX, 0, usize::MAX));

    assert!(validate_lz77_copy(10, 1, 5, 15));
    assert!(validate_lz77_copy(10, 10, 5, 15));
    assert!(!validate_lz77_copy(10, 0, 5, 15));
    assert!(!validate_lz77_copy(10, 11, 5, 15));
    // P0-16 regression: LZ77 match of 258 bytes when out_len == cap must be rejected
    assert!(!validate_lz77_copy(100, 1, 258, 100));
    assert!(!validate_lz77_copy(100, 1, 258, 357));
    assert!(validate_lz77_copy(100, 1, 258, 358));
    assert!(!validate_lz77_copy(usize::MAX - 10, 1, 258, usize::MAX));
}
