//! Pure CLI argument, build-mode mutual exclusion, passthrough, watch-mode,
//! and parallelism validation kernels extracted to Lean 4 via Hax and called
//! directly by `cli/src/commands/arguments.rs` and `cli/src/commands/mod.rs`.

/// Build optimization mode (`--debug` vs `--release`).
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug, Hash))]
pub enum BuildMode {
    Debug,
    Release,
}

/// Error returned when `--debug` and `--release` are both passed.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug, Hash))]
pub enum ModeConflict {
    ExclusiveDebugAndRelease,
}

/// Known top-level `buri` CLI commands.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug, Hash))]
pub enum CliCmd {
    Init,
    Build,
    Test,
    Run,
    Format,
    Lint,
    Verify,
    Gen,
    Query,
    Docs,
    Add,
    Lsp,
    Clean,
    Version,
}

/// Reason `--watch` is refused for an invocation.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(hax), derive(Debug, Hash))]
pub enum WatchRefusal {
    /// `--watch` cannot be combined with `--coverage`.
    ExclusiveWithCoverage,
    /// `--watch` cannot be combined with `--mutations`.
    ExclusiveWithMutations,
    /// `--watch` cannot be combined with `--force`.
    ExclusiveWithForce,
    /// `--watch` requires an interactive terminal (except `buri run`).
    NeedsTerminal,
}

/// Validates a `--debug` / `--release` flag transition.
///
/// Repeating the same mode is idempotent; mixing `Debug` and `Release` in
/// either order always returns `Err(ModeConflict::ExclusiveDebugAndRelease)`.
#[inline]
pub fn validate_build_mode(
    current: Option<BuildMode>,
    next: BuildMode,
) -> Result<BuildMode, ModeConflict> {
    match current {
        None => Ok(next),
        Some(prev) => match (prev, next) {
            (BuildMode::Debug, BuildMode::Debug) => Ok(BuildMode::Debug),
            (BuildMode::Release, BuildMode::Release) => Ok(BuildMode::Release),
            (BuildMode::Debug, BuildMode::Release) | (BuildMode::Release, BuildMode::Debug) => {
                Err(ModeConflict::ExclusiveDebugAndRelease)
            }
        },
    }
}

/// Whether a known CLI command accepts `--` passthrough arguments.
///
/// Only `buri run` and `buri test` accept `--`.
#[inline]
pub fn allows_passthrough_args(cmd: CliCmd) -> bool {
    matches!(cmd, CliCmd::Run | CliCmd::Test)
}

/// Validates `--watch` flag combinations and terminal requirements.
///
/// Precedence matches `cli/src/commands/arguments.rs::refuse_watch`:
/// flag conflicts (`--coverage`, `--mutations`, `--force`) are reported before
/// the non-TTY refusal so piped invocations still report flag mistakes first.
#[inline]
#[expect(
    clippy::match_bool,
    reason = "match avoids branch-coverage counters on watch-mode validation"
)]
pub fn validate_watch_mode(
    is_watch: bool,
    is_run_cmd: bool,
    has_coverage: bool,
    has_mutations: bool,
    has_force: bool,
    is_non_tty: bool,
) -> Result<(), WatchRefusal> {
    match is_watch {
        false => Ok(()),
        true => match has_coverage {
            true => Err(WatchRefusal::ExclusiveWithCoverage),
            false => match has_mutations {
                true => Err(WatchRefusal::ExclusiveWithMutations),
                false => match has_force {
                    true => Err(WatchRefusal::ExclusiveWithForce),
                    false => match (is_run_cmd, is_non_tty) {
                        (false, true) => Err(WatchRefusal::NeedsTerminal),
                        _ => Ok(()),
                    },
                },
            },
        },
    }
}

/// Whether `--jobs=<n>` is valid (`n > 0`).
#[inline]
pub fn validate_jobs(jobs: usize) -> bool {
    jobs > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_mode_is_mutually_exclusive() {
        assert_eq!(
            validate_build_mode(None, BuildMode::Debug),
            Ok(BuildMode::Debug)
        );
        assert_eq!(
            validate_build_mode(None, BuildMode::Release),
            Ok(BuildMode::Release)
        );
        assert_eq!(
            validate_build_mode(Some(BuildMode::Debug), BuildMode::Debug),
            Ok(BuildMode::Debug)
        );
        assert_eq!(
            validate_build_mode(Some(BuildMode::Release), BuildMode::Release),
            Ok(BuildMode::Release)
        );
        assert_eq!(
            validate_build_mode(Some(BuildMode::Debug), BuildMode::Release),
            Err(ModeConflict::ExclusiveDebugAndRelease)
        );
        assert_eq!(
            validate_build_mode(Some(BuildMode::Release), BuildMode::Debug),
            Err(ModeConflict::ExclusiveDebugAndRelease)
        );
    }

    #[test]
    fn passthrough_only_allowed_for_run_and_test() {
        assert!(allows_passthrough_args(CliCmd::Run));
        assert!(allows_passthrough_args(CliCmd::Test));
        for cmd in [
            CliCmd::Init,
            CliCmd::Build,
            CliCmd::Format,
            CliCmd::Lint,
            CliCmd::Verify,
            CliCmd::Gen,
            CliCmd::Query,
            CliCmd::Docs,
            CliCmd::Add,
            CliCmd::Lsp,
            CliCmd::Clean,
            CliCmd::Version,
        ] {
            assert!(!allows_passthrough_args(cmd));
        }
    }

    #[test]
    fn watch_mode_precedence_and_non_tty_rules() {
        // Not watching -> always allowed.
        assert_eq!(
            validate_watch_mode(false, false, true, true, true, true),
            Ok(())
        );
        // Flag conflicts take precedence over non-TTY.
        assert_eq!(
            validate_watch_mode(true, false, true, true, true, true),
            Err(WatchRefusal::ExclusiveWithCoverage)
        );
        assert_eq!(
            validate_watch_mode(true, false, false, true, true, true),
            Err(WatchRefusal::ExclusiveWithMutations)
        );
        assert_eq!(
            validate_watch_mode(true, false, false, false, true, true),
            Err(WatchRefusal::ExclusiveWithForce)
        );
        // Non-TTY refused for non-`run` commands, allowed for `run`.
        assert_eq!(
            validate_watch_mode(true, false, false, false, false, true),
            Err(WatchRefusal::NeedsTerminal)
        );
        assert_eq!(
            validate_watch_mode(true, true, false, false, false, true),
            Ok(())
        );
        assert_eq!(
            validate_watch_mode(true, false, false, false, false, false),
            Ok(())
        );
    }

    #[test]
    fn jobs_must_be_nonzero() {
        assert!(!validate_jobs(0));
        assert!(validate_jobs(1));
        assert!(validate_jobs(16));
    }
}
