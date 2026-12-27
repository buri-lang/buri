//! Pure package-pattern, visibility-prefix, and workspace reachability policy
//! kernels extracted to Lean 4 via Hax and called directly by
//! `crates/project/src/build/workspace.rs` and `cli/src/build/workspace.rs`.

/// Ownership domain of a package for workspace reachability isolation.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug, Hash))]
pub enum PkgKind {
    /// A shared package outside `apps/` (libraries, platforms, tools).
    Shared,
    /// A package under `apps/<name>/`, identified by its app identifier.
    App(u32),
    /// A test-only context outside an application.
    Test,
}

/// Reason a dependency or import edge is refused by workspace isolation policy.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug, Hash))]
pub enum ReachRefusal {
    /// A shared (or non-app test) package may not reach an application package.
    SharedDependsOnApp,
    /// One application package may not reach a different application package.
    CrossAppDependency,
}

#[inline]
fn byte_at_eq(rhs: &[u8], idx: usize, expected: u8) -> bool {
    match rhs.get(idx) {
        Some(&b) => expected == b,
        None => false,
    }
}

/// Byte-for-byte prefix check: whether `path` starts with `prefix`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on length pre-check"
)]
fn bytes_prefix_eq(prefix: &[u8], path: &[u8]) -> bool {
    match prefix.len() > path.len() {
        true => false,
        false => {
            let mut idx: usize = 0;
            let mut matched = true;
            while let Some(&p) = prefix.get(idx) {
                matched &= byte_at_eq(path, idx, p);
                idx = idx.saturating_add(1);
            }
            matched
        }
    }
}

/// Exact package-pattern match: `pattern == package` byte-for-byte.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on length pre-check"
)]
pub fn pattern_matches_exact(pattern: &[u8], package: &[u8]) -> bool {
    match pattern.len() == package.len() {
        true => bytes_prefix_eq(pattern, package),
        false => false,
    }
}

/// Path-segment-boundary prefix match: `path` equals `prefix` or starts with
/// `prefix` immediately followed by `'/'`.
///
/// Enforces a `'/'` segment boundary so `"app"` never matches `"app2"`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on prefix boundary checks"
)]
pub fn package_prefix_matches(prefix: &[u8], path: &[u8]) -> bool {
    match bytes_prefix_eq(prefix, path) {
        false => false,
        true => match path.len() == prefix.len() {
            true => true,
            false => byte_at_eq(path, prefix.len(), b'/'),
        },
    }
}

/// Recursive package-pattern and visibility match (`//<prefix>/...`).
///
/// An empty prefix (`b""`) coherently matches every package (including the root
/// package `b""`) across both `Pattern::matches` and `Visibility::allows`.
/// A non-empty prefix matches iff `package` equals `prefix` or starts with
/// `prefix` followed by `'/'`.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on empty-prefix check"
)]
pub fn pattern_matches_recursive(prefix: &[u8], package: &[u8]) -> bool {
    match prefix.is_empty() {
        true => true,
        false => package_prefix_matches(prefix, package),
    }
}

/// Pure reachability/isolation decision between package ownership domains.
///
/// - `Shared` (and non-app `Test`) never reach `App(_)`.
/// - `App(a)` reaches `App(b)` iff `a == b`.
/// - Reaching `Shared` or `Test` is always allowed by app-isolation policy.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on app-id equality"
)]
pub fn check_pkg_reach(from: PkgKind, to: PkgKind) -> Result<(), ReachRefusal> {
    match (from, to) {
        (PkgKind::Shared, PkgKind::App(_)) | (PkgKind::Test, PkgKind::App(_)) => {
            Err(ReachRefusal::SharedDependsOnApp)
        }
        (PkgKind::App(a), PkgKind::App(b)) => match a == b {
            true => Ok(()),
            false => Err(ReachRefusal::CrossAppDependency),
        },
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_and_recursive_matching_enforce_slash_boundary() {
        assert!(pattern_matches_exact(b"lib/money", b"lib/money"));
        assert!(!pattern_matches_exact(b"lib/money", b"lib/money2"));
        assert!(!pattern_matches_exact(b"lib/money", b"lib/money/sub"));

        // Empty prefix matches everything coherently.
        assert!(pattern_matches_recursive(b"", b""));
        assert!(pattern_matches_recursive(b"", b"lib"));
        assert!(pattern_matches_recursive(b"", b"apps/web"));

        // Non-empty prefix enforces `/` boundary.
        assert!(pattern_matches_recursive(b"app", b"app"));
        assert!(pattern_matches_recursive(b"app", b"app/web"));
        assert!(!pattern_matches_recursive(b"app", b"app2"));
        assert!(!pattern_matches_recursive(b"app", b"ap"));
        assert!(!package_prefix_matches(b"app", b"app2"));
        assert!(package_prefix_matches(b"app", b"app"));
        assert!(package_prefix_matches(b"app", b"app/sub"));
    }

    #[test]
    fn pkg_reach_enforces_app_isolation() {
        assert_eq!(check_pkg_reach(PkgKind::Shared, PkgKind::Shared), Ok(()));
        assert_eq!(check_pkg_reach(PkgKind::Shared, PkgKind::Test), Ok(()));
        assert_eq!(
            check_pkg_reach(PkgKind::Shared, PkgKind::App(1)),
            Err(ReachRefusal::SharedDependsOnApp)
        );
        assert_eq!(
            check_pkg_reach(PkgKind::Test, PkgKind::App(1)),
            Err(ReachRefusal::SharedDependsOnApp)
        );
        assert_eq!(check_pkg_reach(PkgKind::App(1), PkgKind::Shared), Ok(()));
        assert_eq!(check_pkg_reach(PkgKind::App(1), PkgKind::App(1)), Ok(()));
        assert_eq!(
            check_pkg_reach(PkgKind::App(1), PkgKind::App(2)),
            Err(ReachRefusal::CrossAppDependency)
        );
    }
}
