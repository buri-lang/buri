//! Pure LSP message framing header parsing, content-length validation, and
//! protocol lifecycle state machine extracted to Lean 4 via Hax and called
//! directly by `cli/src/language_server/{mod.rs, state.rs}`.

/// Maximum permitted LSP message body length in bytes (64 MiB).
pub const MAX_LSP_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// Lowercases an ASCII uppercase letter `A..=Z` to `a..=z`.
#[allow(
    clippy::manual_range_contains,
    reason = "explicit comparisons extract cleanly to Lean 4 via Hax without RangeInclusive"
)]
#[inline]
pub fn ascii_lower_byte(byte: u8) -> u8 {
    if (byte >= b'A') & (byte <= b'Z') {
        byte.wrapping_add(32)
    } else {
        byte
    }
}

/// Whether `byte` is ASCII horizontal/line whitespace (`' '`, `'\t'`, `'\r'`, `'\n'`).
#[inline]
pub fn is_ascii_header_ws(byte: u8) -> bool {
    (byte == b' ') | (byte == b'\t') | (byte == b'\r') | (byte == b'\n')
}

fn lower_byte_at_eq(line: &[u8], idx: usize, expected: u8) -> bool {
    match line.get(idx) {
        Some(&b) => ascii_lower_byte(b) == expected,
        None => false,
    }
}

fn has_ascii_prefix_ignore_case(line: &[u8], prefix: &[u8]) -> bool {
    let mut ok = line.len() >= prefix.len();
    let mut idx: usize = 0;
    while let Some(&expected) = prefix.get(idx) {
        ok &= lower_byte_at_eq(line, idx, expected);
        idx = idx.saturating_add(1);
    }
    ok
}

/// Whether `line` starts with an ASCII case-insensitive `Content-Length:` prefix.
pub fn is_content_length_header(line: &[u8]) -> bool {
    has_ascii_prefix_ignore_case(line, b"content-length:")
}

/// Parses a `Content-Length: <usize>` header line (case-insensitive ASCII
/// prefix, trimming surrounding ASCII whitespace, checked decimal `usize`).
#[allow(
    clippy::manual_range_contains,
    reason = "explicit comparisons extract cleanly to Lean 4 via Hax without RangeInclusive"
)]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on header parsing"
)]
#[inline(never)]
pub fn parse_content_length_header(line: &[u8]) -> Option<usize> {
    match is_content_length_header(line) {
        false => return None,
        true => {}
    }
    let mut idx: usize = 15;
    let mut skipping_leading = true;
    while skipping_leading {
        match line.get(idx) {
            Some(&b) => match is_ascii_header_ws(b) {
                true => {
                    idx = idx.saturating_add(1);
                }
                false => {
                    skipping_leading = false;
                }
            },
            None => {
                skipping_leading = false;
            }
        }
    }

    let mut value: usize = 0;
    let mut saw_digit = false;
    let mut overflow = false;
    let mut reading_digits = true;
    while reading_digits {
        match line.get(idx) {
            Some(&b) => match (b >= b'0') & (b <= b'9') {
                true => {
                    saw_digit = true;
                    let digit = b.wrapping_sub(b'0') as usize;
                    match value.checked_mul(10) {
                        Some(scaled) => match scaled.checked_add(digit) {
                            Some(next_val) => {
                                value = next_val;
                            }
                            None => {
                                overflow = true;
                            }
                        },
                        None => {
                            overflow = true;
                        }
                    }
                    idx = idx.saturating_add(1);
                }
                false => {
                    reading_digits = false;
                }
            },
            None => {
                reading_digits = false;
            }
        }
    }

    let mut trailing_ok = true;
    while let Some(&b) = line.get(idx) {
        trailing_ok &= is_ascii_header_ws(b);
        idx = idx.saturating_add(1);
    }

    match saw_digit & !overflow & trailing_ok {
        true => Some(value),
        false => None,
    }
}

/// Combines a newly parsed `Content-Length` value with any previous value seen
/// in the same header block, enforcing `next <= max_bytes` and rejecting
/// conflicting duplicate headers (`prev == Some(existing)` with `existing != next`).
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on content-length checks"
)]
#[inline]
pub fn combine_content_length(prev: Option<usize>, next: usize, max_bytes: usize) -> Option<usize> {
    match next > max_bytes {
        true => None,
        false => match prev {
            None => Some(next),
            Some(existing) => match existing == next {
                true => Some(next),
                false => None,
            },
        },
    }
}

/// Out-of-order lifecycle transition errors.
#[cfg_attr(not(hax), derive(Debug))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LifecycleError {
    AlreadyInitialized,
    NotInitialized,
    AlreadyShuttingDown,
}

/// Where the language server is in the LSP 3.17 protocol lifecycle.
#[cfg_attr(not(hax), derive(Debug))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lifecycle {
    /// Nothing has been agreed yet. Only `initialize` is accepted.
    New,
    /// `initialize` has been answered and ordinary requests may be served.
    Running,
    /// `shutdown` has been answered. Only `exit` is accepted now.
    ShuttingDown,
    /// `exit` has arrived and the loop is over. `orderly` is false when it
    /// came without a `shutdown` before it, which the protocol says is a
    /// non-zero exit.
    Exited { orderly: bool },
}

impl Lifecycle {
    /// Pure transition for `initialize`.
    #[inline]
    pub fn initialize_step(self) -> Result<Lifecycle, LifecycleError> {
        match self {
            Lifecycle::New => Ok(Lifecycle::Running),
            Lifecycle::Running | Lifecycle::ShuttingDown | Lifecycle::Exited { .. } => {
                Err(LifecycleError::AlreadyInitialized)
            }
        }
    }

    /// Pure transition for `shutdown`.
    #[inline]
    pub fn shutdown_step(self) -> Result<Lifecycle, LifecycleError> {
        match self {
            Lifecycle::New => Err(LifecycleError::NotInitialized),
            Lifecycle::Running => Ok(Lifecycle::ShuttingDown),
            Lifecycle::ShuttingDown | Lifecycle::Exited { .. } => {
                Err(LifecycleError::AlreadyShuttingDown)
            }
        }
    }

    /// Pure transition for `exit`. `Exited` is absorbing; otherwise `orderly`
    /// is true iff the prior state was `ShuttingDown`.
    #[inline]
    pub fn exit_step(self) -> Lifecycle {
        match self {
            Lifecycle::ShuttingDown => Lifecycle::Exited { orderly: true },
            Lifecycle::Exited { orderly } => Lifecycle::Exited { orderly },
            Lifecycle::New | Lifecycle::Running => Lifecycle::Exited { orderly: false },
        }
    }

    /// Mutating `initialize` transition.
    #[inline]
    pub fn initialize(&mut self) -> Result<(), LifecycleError> {
        match self.initialize_step() {
            Ok(next) => {
                *self = next;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    /// Mutating `shutdown` transition.
    #[inline]
    pub fn shutdown(&mut self) -> Result<(), LifecycleError> {
        match self.shutdown_step() {
            Ok(next) => {
                *self = next;
                Ok(())
            }
            Err(err) => Err(err),
        }
    }

    /// Mutating `exit` transition.
    #[inline]
    pub fn exit(&mut self) {
        *self = self.exit_step();
    }

    /// Whether the server may answer ordinary requests: after `initialize`,
    /// and before `shutdown`.
    #[inline]
    pub fn is_running(self) -> bool {
        matches!(self, Lifecycle::Running)
    }

    /// The process exit code, once `exit` has arrived (`0` if orderly, `1` otherwise).
    #[inline]
    pub fn exit_code(self) -> Option<i32> {
        match self {
            Lifecycle::Exited { orderly: true } => Some(0),
            Lifecycle::Exited { orderly: false } => Some(1),
            Lifecycle::New | Lifecycle::Running | Lifecycle::ShuttingDown => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_content_length_handles_case_whitespace_and_errors() {
        assert_eq!(parse_content_length_header(b"Content-Length: 42"), Some(42));
        assert_eq!(
            parse_content_length_header(b"content-length:   0  "),
            Some(0)
        );
        assert_eq!(
            parse_content_length_header(b"CONTENT-LENGTH:\t1024\r"),
            Some(1024)
        );
        assert_eq!(parse_content_length_header(b"Content-Type: json"), None);
        assert_eq!(parse_content_length_header(b"Content-Length:"), None);
        assert_eq!(parse_content_length_header(b"Content-Length:   "), None);
        assert_eq!(parse_content_length_header(b"Content-Length: -1"), None);
        assert_eq!(parse_content_length_header(b"Content-Length: 12 34"), None);
        assert_eq!(parse_content_length_header(b"Content-Length: 12px"), None);
        assert_eq!(
            parse_content_length_header(b"Content-Length: 999999999999999999999999"),
            None
        );
    }

    #[test]
    fn combine_content_length_enforces_bound_and_consistency() {
        assert_eq!(combine_content_length(None, 100, 1000), Some(100));
        assert_eq!(combine_content_length(Some(100), 100, 1000), Some(100));
        assert_eq!(combine_content_length(Some(100), 200, 1000), None);
        assert_eq!(combine_content_length(None, 1001, 1000), None);
        assert_eq!(combine_content_length(Some(1000), 1000, 1000), Some(1000));
    }

    #[test]
    fn lifecycle_transitions_and_absorbing_exited() {
        let mut lc = Lifecycle::New;
        assert!(!lc.is_running());
        assert_eq!(lc.exit_code(), None);
        assert_eq!(lc.shutdown(), Err(LifecycleError::NotInitialized));
        assert_eq!(lc.initialize(), Ok(()));
        assert!(lc.is_running());
        assert_eq!(lc.initialize(), Err(LifecycleError::AlreadyInitialized));
        assert_eq!(lc.shutdown(), Ok(()));
        assert!(!lc.is_running());
        assert_eq!(lc.shutdown(), Err(LifecycleError::AlreadyShuttingDown));
        lc.exit();
        assert_eq!(lc, Lifecycle::Exited { orderly: true });
        assert_eq!(lc.exit_code(), Some(0));
        // Exited is absorbing:
        assert_eq!(lc.initialize(), Err(LifecycleError::AlreadyInitialized));
        assert_eq!(lc.shutdown(), Err(LifecycleError::AlreadyShuttingDown));
        lc.exit();
        assert_eq!(lc, Lifecycle::Exited { orderly: true });
        assert_eq!(lc.exit_code(), Some(0));

        // Disorderly exit from Running:
        let mut lc2 = Lifecycle::Running;
        lc2.exit();
        assert_eq!(lc2, Lifecycle::Exited { orderly: false });
        assert_eq!(lc2.exit_code(), Some(1));
        lc2.exit();
        assert_eq!(lc2, Lifecycle::Exited { orderly: false });
    }
}
