//! Pure HTTP local dev-server path sanitization and MIME content-type
//! classification extracted to Lean 4 via Hax and called directly by
//! `cli/src/commands/serve.rs`.

/// Known MIME content types served by `buri run`'s local dev server.
#[cfg_attr(not(hax), derive(Debug))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ContentType {
    Html,
    Css,
    JavaScript,
    Json,
    Png,
    Svg,
    Woff2,
    OctetStream,
}

/// Decodes a single ASCII hexadecimal digit into `0..16`.
#[allow(
    clippy::manual_range_contains,
    reason = "explicit comparisons extract cleanly to Lean 4 via Hax without RangeInclusive"
)]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on hex decoding"
)]
#[inline]
pub fn hex_nibble(byte: u8) -> Option<u8> {
    match (byte >= b'0') & (byte <= b'9') {
        true => Some(byte.wrapping_sub(b'0')),
        false => match (byte >= b'a') & (byte <= b'f') {
            true => Some(byte.wrapping_sub(b'a').wrapping_add(10)),
            false => match (byte >= b'A') & (byte <= b'F') {
                true => Some(byte.wrapping_sub(b'A').wrapping_add(10)),
                false => None,
            },
        },
    }
}

fn hex_nibble_at(raw: &[u8], idx: usize) -> Option<u8> {
    match raw.get(idx) {
        Some(&b) => hex_nibble(b),
        None => None,
    }
}

/// Percent-decodes `%XX` sequences in `raw` (stopping before `?` or `#` when
/// `stop_at_query` is true), keeping malformed or stray `%` bytes verbatim.
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on percent decoding"
)]
#[inline(never)]
pub fn percent_decode_bytes(raw: &[u8], stop_at_query: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut idx: usize = 0;
    let mut done = false;
    while !done {
        match raw.get(idx) {
            None => {
                done = true;
            }
            Some(&byte) => match stop_at_query & ((byte == b'?') | (byte == b'#')) {
                true => {
                    done = true;
                }
                false => match byte == b'%' {
                    true => {
                        let hi = hex_nibble_at(raw, idx.saturating_add(1));
                        let lo = hex_nibble_at(raw, idx.saturating_add(2));
                        match (hi, lo) {
                            (Some(h), Some(l)) => {
                                out.push((h << 4) | l);
                                idx = idx.saturating_add(3);
                            }
                            _ => {
                                out.push(byte);
                                idx = idx.saturating_add(1);
                            }
                        }
                    }
                    false => {
                        out.push(byte);
                        idx = idx.saturating_add(1);
                    }
                },
            },
        }
    }
    out
}

#[cfg_attr(not(hax), derive(Debug))]
#[derive(Clone, Copy, PartialEq, Eq)]
struct PathScanState {
    seg_len: usize,
    seg_all_dots: bool,
    seg_has_dot: bool,
    last_has_dot: bool,
    safe: bool,
}

#[inline]
fn finish_segment(state: PathScanState) -> PathScanState {
    if (state.seg_len == 2) & state.seg_all_dots {
        PathScanState {
            seg_len: 0,
            seg_all_dots: true,
            seg_has_dot: false,
            last_has_dot: state.last_has_dot,
            safe: false,
        }
    } else if (state.seg_len > 0) & !((state.seg_len == 1) & state.seg_all_dots) {
        PathScanState {
            seg_len: 0,
            seg_all_dots: true,
            seg_has_dot: false,
            last_has_dot: state.seg_has_dot,
            safe: state.safe,
        }
    } else {
        PathScanState {
            seg_len: 0,
            seg_all_dots: true,
            seg_has_dot: false,
            last_has_dot: state.last_has_dot,
            safe: state.safe,
        }
    }
}

#[inline]
fn step_path_byte(state: PathScanState, byte: u8) -> PathScanState {
    let safe_byte = !((byte == 0) | (byte == b'\\') | (byte == b':'));
    let next_safe = state.safe & safe_byte;
    if byte == b'/' {
        finish_segment(PathScanState {
            safe: next_safe,
            ..state
        })
    } else {
        let is_dot = byte == b'.';
        PathScanState {
            seg_len: state.seg_len.saturating_add(1),
            seg_all_dots: state.seg_all_dots & is_dot,
            seg_has_dot: state.seg_has_dot | is_dot,
            last_has_dot: state.last_has_dot,
            safe: next_safe,
        }
    }
}

/// Validates an already-decoded request path:
/// - rejects any NUL (`0x00`), backslash (`\`), or colon (`:`) byte
/// - rejects any `/`-delimited `..` traversal segment
/// - returns `Some(last_has_dot)` when safe, where `last_has_dot` indicates
///   whether the final non-empty, non-`.` path segment contains `.` (used for
///   SPA fallback routing).
#[inline(never)]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on path validation"
)]
pub fn validate_decoded_path(bytes: &[u8]) -> Option<bool> {
    let mut idx: usize = 0;
    let mut state = PathScanState {
        seg_len: 0,
        seg_all_dots: true,
        seg_has_dot: false,
        last_has_dot: false,
        safe: true,
    };

    while let Some(&byte) = bytes.get(idx) {
        state = step_path_byte(state, byte);
        idx = idx.saturating_add(1);
    }

    let final_state = finish_segment(state);
    match final_state.safe {
        true => Some(final_state.last_has_dot),
        false => None,
    }
}

/// Strips `?` query / `#` fragment, percent-decodes `%XX`, and validates the
/// resulting path against directory traversal (`..`), backslashes (`\`), NUL
/// bytes (`\0`), and colons (`:`).
///
/// Returns `Some((decoded_bytes, last_segment_has_dot))` when safe, or `None`
/// when refused.
#[allow(
    clippy::manual_map,
    reason = "explicit match avoids closures for clean Hax Lean 4 extraction"
)]
pub fn sanitize_serve_path(raw: &[u8]) -> Option<(Vec<u8>, bool)> {
    let decoded = percent_decode_bytes(raw, true);
    match validate_decoded_path(&decoded) {
        Some(last_has_dot) => Some((decoded, last_has_dot)),
        None => None,
    }
}

fn byte_at_eq(rhs: &[u8], idx: usize, expected: u8) -> bool {
    match rhs.get(idx) {
        Some(&b) => expected == b,
        None => false,
    }
}

fn bytes_eq(lhs: &[u8], rhs: &[u8]) -> bool {
    let mut eq = lhs.len() == rhs.len();
    let mut idx: usize = 0;
    while let Some(&a) = lhs.get(idx) {
        eq &= byte_at_eq(rhs, idx, a);
        idx = idx.saturating_add(1);
    }
    eq
}

/// Maps a file extension byte slice to its [`ContentType`].
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on extension classification"
)]
pub fn classify_content_type(ext: &[u8]) -> ContentType {
    match ext.len() {
        2 => match bytes_eq(ext, b"js") {
            true => ContentType::JavaScript,
            false => ContentType::OctetStream,
        },
        3 => match bytes_eq(ext, b"css") {
            true => ContentType::Css,
            false => match bytes_eq(ext, b"mjs") {
                true => ContentType::JavaScript,
                false => match bytes_eq(ext, b"png") {
                    true => ContentType::Png,
                    false => match bytes_eq(ext, b"svg") {
                        true => ContentType::Svg,
                        false => ContentType::OctetStream,
                    },
                },
            },
        },
        4 => match bytes_eq(ext, b"html") {
            true => ContentType::Html,
            false => match bytes_eq(ext, b"json") {
                true => ContentType::Json,
                false => ContentType::OctetStream,
            },
        },
        5 => match bytes_eq(ext, b"woff2") {
            true => ContentType::Woff2,
            false => ContentType::OctetStream,
        },
        _ => ContentType::OctetStream,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_serve_path_blocks_traversal_and_special_bytes() {
        assert_eq!(sanitize_serve_path(b"/../../etc/passwd"), None);
        assert_eq!(sanitize_serve_path(b"/%2e%2e/etc/passwd"), None);
        assert_eq!(sanitize_serve_path(b"/%2E%2E/etc/passwd"), None);
        assert_eq!(sanitize_serve_path(b"/a/.."), None);
        assert_eq!(sanitize_serve_path(b".."), None);
        assert_eq!(sanitize_serve_path(b"/a\\b"), None);
        assert_eq!(sanitize_serve_path(b"/a%5cb"), None);
        assert_eq!(sanitize_serve_path(b"/a\0b"), None);
        assert_eq!(sanitize_serve_path(b"/a%00b"), None);
        assert_eq!(sanitize_serve_path(b"/C:/Windows"), None);
        assert_eq!(sanitize_serve_path(b"/a%3ab"), None);
    }

    #[test]
    fn sanitize_serve_path_accepts_routes_and_assets() {
        assert_eq!(sanitize_serve_path(b"/"), Some((b"/".to_vec(), false)));
        assert_eq!(
            sanitize_serve_path(b"/components/button?page=2#top"),
            Some((b"/components/button".to_vec(), false))
        );
        assert_eq!(
            sanitize_serve_path(b"/main.css?v=1"),
            Some((b"/main.css".to_vec(), true))
        );
        assert_eq!(
            sanitize_serve_path(b"/a%20b/100%"),
            Some((b"/a b/100%".to_vec(), false))
        );
        assert_eq!(
            sanitize_serve_path(b"/assets/logo.png/."),
            Some((b"/assets/logo.png/.".to_vec(), true))
        );
    }

    #[test]
    fn classify_content_type_matches_all_extensions() {
        assert_eq!(classify_content_type(b"html"), ContentType::Html);
        assert_eq!(classify_content_type(b"css"), ContentType::Css);
        assert_eq!(classify_content_type(b"mjs"), ContentType::JavaScript);
        assert_eq!(classify_content_type(b"js"), ContentType::JavaScript);
        assert_eq!(classify_content_type(b"json"), ContentType::Json);
        assert_eq!(classify_content_type(b"png"), ContentType::Png);
        assert_eq!(classify_content_type(b"svg"), ContentType::Svg);
        assert_eq!(classify_content_type(b"woff2"), ContentType::Woff2);
        assert_eq!(classify_content_type(b""), ContentType::OctetStream);
        assert_eq!(classify_content_type(b"bin"), ContentType::OctetStream);
    }
}
