//! Pure, zero-allocation repository-relative path guard extracted to Lean 4
//! via Hax and called directly by `cli/` and `crates/project`.
//!
//! Rejects path-traversal escapes across POSIX and Windows: empty paths,
//! leading/trailing/empty `/` segments, `.` and `..` segments, backslashes
//! (`\`), NUL bytes (`\0`), and colons (`:`, Windows drive letters / NTFS ADS).

/// Whether `byte` is forbidden anywhere in a repository-relative path:
/// - `b'\\'` (Windows path separator / escape bypass)
/// - `0` (NUL byte truncation)
/// - `b':'` (Windows drive letter / NTFS alternate data stream)
#[inline]
pub fn is_forbidden_path_byte(byte: u8) -> bool {
    (byte == b'\\') | (byte == 0) | (byte == b':')
}

/// Whether `byte` is a backslash (`\`) or NUL (`\0`).
#[inline]
pub fn is_backslash_or_nul(byte: u8) -> bool {
    (byte == b'\\') | (byte == 0)
}

/// Returns `true` if `bytes` contains any forbidden path byte (`\`, `\0`, `:`).
#[inline]
pub fn has_forbidden_path_bytes(bytes: &[u8]) -> bool {
    let mut found = false;
    let mut idx: usize = 0;
    while let Some(&byte) = bytes.get(idx) {
        found |= is_forbidden_path_byte(byte);
        idx = idx.saturating_add(1);
    }
    found
}

/// Returns `true` if `bytes` contains a backslash (`\`) or NUL byte (`\0`).
#[inline]
pub fn has_backslash_or_nul(bytes: &[u8]) -> bool {
    let mut found = false;
    let mut idx: usize = 0;
    while let Some(&byte) = bytes.get(idx) {
        found |= is_backslash_or_nul(byte);
        idx = idx.saturating_add(1);
    }
    found
}

#[inline]
fn is_invalid_segment(seg_len: usize, seg_all_dots: bool) -> bool {
    (seg_len == 0) | (seg_all_dots & ((seg_len == 1) | (seg_len == 2)))
}

/// Validates that `bytes` is a safe repository-relative path that cannot
/// escape its root directory on POSIX or Windows:
/// - non-empty
/// - no leading `/`, trailing `/`, or empty `//` segments
/// - no forbidden bytes (`\`, `\0`, `:`)
/// - no `.` or `..` path segments
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on path byte classification"
)]
pub fn is_safe_relative_path(bytes: &[u8]) -> bool {
    let mut ok = true;
    let mut seg_len: usize = 0;
    let mut seg_all_dots = true;
    let mut idx: usize = 0;
    while let Some(&byte) = bytes.get(idx) {
        ok &= !is_forbidden_path_byte(byte);
        match byte == b'/' {
            true => {
                ok &= !is_invalid_segment(seg_len, seg_all_dots);
                seg_len = 0;
                seg_all_dots = true;
            }
            false => {
                seg_len = seg_len.saturating_add(1);
                seg_all_dots &= byte == b'.';
            }
        }
        idx = idx.saturating_add(1);
    }
    ok &= !is_invalid_segment(seg_len, seg_all_dots);
    ok
}

/// Validates that `bytes` is a safe POSIX-style repository-relative path
/// (allowing `:` as in RFC 3986 relative references such as `1a:x` or `a_b:c`):
/// - non-empty
/// - no leading `/`, trailing `/`, or empty `//` segments
/// - no backslash (`\`) or NUL (`\0`) bytes
/// - no `.` or `..` path segments
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on path byte classification"
)]
pub fn is_safe_posix_relative_path(bytes: &[u8]) -> bool {
    let mut ok = true;
    let mut seg_len: usize = 0;
    let mut seg_all_dots = true;
    let mut idx: usize = 0;
    while let Some(&byte) = bytes.get(idx) {
        ok &= !is_backslash_or_nul(byte);
        match byte == b'/' {
            true => {
                ok &= !is_invalid_segment(seg_len, seg_all_dots);
                seg_len = 0;
                seg_all_dots = true;
            }
            false => {
                seg_len = seg_len.saturating_add(1);
                seg_all_dots &= byte == b'.';
            }
        }
        idx = idx.saturating_add(1);
    }
    ok &= !is_invalid_segment(seg_len, seg_all_dots);
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_clean_relative_paths() {
        for path in [
            "Cargo.toml",
            "fonts/a.ttf",
            "lib/counter/lib.buri",
            ".hidden",
            "dir/.hidden",
            "..leading-dots",
            "a/.../b",
            "a.buri",
        ] {
            assert!(
                is_safe_relative_path(path.as_bytes()),
                "expected safe path: {path}"
            );
            assert!(
                !has_forbidden_path_bytes(path.as_bytes()),
                "expected no forbidden bytes: {path}"
            );
        }
    }

    #[test]
    fn rejects_traversal_and_unsafe_paths() {
        for path in [
            "",
            "/",
            "/etc/passwd",
            "a/",
            "a//b",
            ".",
            "..",
            "./a",
            "../outside.buri",
            "a/./b",
            "a/../b",
            "a/.",
            "a/..",
            "a\\b",
            "a\\..\\b",
            "C:/Windows/win.ini",
            "foo:bar",
            "a\0b",
            "\0",
        ] {
            assert!(
                !is_safe_relative_path(path.as_bytes()),
                "expected unsafe path to be rejected: {path:?}"
            );
        }

        assert!(has_forbidden_path_bytes(b"a\\b"));
        assert!(has_forbidden_path_bytes(b"a\0b"));
        assert!(has_forbidden_path_bytes(b"C:/foo"));
        assert!(!has_forbidden_path_bytes(b"../shared/schema.json"));
    }

    #[test]
    fn posix_relative_path_allows_colon_and_rejects_traversal_backslash_nul() {
        for path in [
            "Cargo.toml",
            "1a:x",
            "a_b:c",
            "dir/1a:x",
            "foo:bar/baz.json",
            ".hidden",
            "..leading-dots",
        ] {
            assert!(
                is_safe_posix_relative_path(path.as_bytes()),
                "expected safe posix path: {path}"
            );
            assert!(
                !has_backslash_or_nul(path.as_bytes()),
                "expected no backslash or nul: {path}"
            );
        }

        for path in [
            "",
            "/",
            "/etc/passwd",
            "a/",
            "a//b",
            ".",
            "..",
            "./a",
            "../outside.json",
            "a/./b",
            "a/../b",
            "a/.",
            "a/..",
            "a\\b",
            "a\\..\\b",
            "a\0b",
            "\0",
        ] {
            assert!(
                !is_safe_posix_relative_path(path.as_bytes()),
                "expected unsafe posix path to be rejected: {path:?}"
            );
        }

        assert!(has_backslash_or_nul(b"a\\b"));
        assert!(has_backslash_or_nul(b"a\0b"));
        assert!(!has_backslash_or_nul(b"1a:x"));
        assert!(!has_backslash_or_nul(b"a_b:c"));
        assert!(!has_backslash_or_nul(b"../shared/schema.json"));
    }
}
