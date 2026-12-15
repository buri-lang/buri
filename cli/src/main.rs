//! The `buri` toolchain.
//!
//! One binary. It builds, runs, tests, formats, lints, generates build files,
//! answers questions about the graph, and serves its own documentation. There
//! is no second tool to install, no package manager, no task runner, and no
//! configuration of the CLI itself beyond `REPO.buri`.
//!
//! This file is argument handling. Which commands exist, which flags each one
//! takes, and what every one of them means live in `commands::COMMANDS`, so
//! the help text and `buri docs cli` are generated from the same table that
//! dispatches.
#![allow(
    clippy::print_stderr,
    reason = "a malformed invocation is reported by the CLI itself, before there \
              is a session; every diagnostic about a repository still leaves \
              through `Session::emit`"
)]

use buri::commands::{self, arguments};
use std::process::ExitCode;

/// The stack the toolchain runs on.
///
/// Every stage after parsing walks the syntax tree by recursion, so the depth
/// of the tree is stack. The parser bounds that depth — see `MAX_DEPTH` and
/// `MAX_CHAIN` in `parsing::parser` — and this is the other half of the same
/// arrangement: the bound is chosen to sit an order of magnitude under what
/// this reserves, so that a tree the parser accepts is a tree every later
/// stage can walk. A generated protobuf decoder is the case that needs the
/// room; it is one `else if` per field, and a schema with a thousand fields is
/// a thousand-deep tree that is nobody's mistake.
///
/// The reservation is address space rather than memory: pages are committed as
/// they are touched, so a `buri version` that never recurses pays nothing for
/// it. The default main-thread stack is 8 MiB, which a decoder for a schema of
/// six hundred fields overflowed.
const STACK: usize = buri::parallel::STACK;

/// Puts back `SIGCHLD`'s default, which a parent may have turned off.
///
/// Some parents and wrappers start programs with `SIGCHLD` ignored, and an
/// ignored signal stays ignored across `exec`. The kernel then reaps every
/// child the moment it ends, so `wait` has no status to return: a failing test
/// reads as a crash, and a program's exit code is lost. Unlike `SIGINT`, an
/// ignored `SIGCHLD` is not a request anyone makes of the programs `buri`
/// starts, so this also keeps them from inheriting it.
fn restore_sigchld() {
    unsafe extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
    }
    const SIGCHLD: i32 = if cfg!(target_os = "linux") { 17 } else { 20 };
    const SIG_DFL: usize = 0;
    // SAFETY: both arguments are integers and nothing of ours is touched; no
    // thread exists yet.
    unsafe { signal(SIGCHLD, SIG_DFL) };
}

fn main() -> ExitCode {
    restore_sigchld();
    if let Some(code) = buri::build::launcher::serve_if_asked() {
        return code;
    }
    buri::build::spawn::note_ignored_signals();
    // A failed `println!` ends the process, from whichever thread it ran on,
    // before anything unwinds.
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        buri::progress::abandon();
        let payload = info.payload();
        let message = (payload.downcast_ref::<String>().map(String::as_str))
            .or_else(|| payload.downcast_ref::<&str>().copied());
        arguments::failed_print(message.unwrap_or_default());
        report(info);
    }));
    // The work happens on a thread of our own, because the main thread's stack
    // is fixed by the process that started us and cannot be asked for more.
    match std::thread::Builder::new()
        .name("buri".into())
        .stack_size(STACK)
        .spawn(run)
    {
        Ok(worker) => match worker.join() {
            Ok(code) => {
                buri::build::launcher::finish();
                code
            }
            // A panic has already printed its own message; this is the exit
            // status for it, and 101 is what a panicking Rust process exits.
            Err(_) => ExitCode::from(101),
        },
        // No thread to be had is a machine problem rather than an input
        // problem, and there is nowhere to run the command.
        Err(e) => {
            eprintln!("error: cannot start the toolchain: {e}");
            ExitCode::from(70)
        }
    }
}

/// `BURI_PROFILE`'s allocation column (`buri::profile`). Off by default: it is
/// a thread-local increment on every allocation.
#[cfg(feature = "alloc-counter")]
#[global_allocator]
static COUNTING: buri::profile::Counting = buri::profile::Counting;

/// Per-thread size classes for small blocks (`buri::allocator`).
#[cfg(not(feature = "alloc-counter"))]
#[global_allocator]
static ALLOCATOR: buri::allocator::Allocator = buri::allocator::Allocator;

fn run() -> ExitCode {
    let started = std::time::Instant::now();
    let code = {
        let _phase = buri::profile::enter(buri::profile::Phase::Other);
        command()
    };
    if let Some(report) = buri::profile::report(started) {
        eprint!("{report}");
    }
    buri::build::link::settle();
    code
}

fn command() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match arguments::parse(&argv) {
        Ok(a) => a,
        Err(msg) => {
            if msg.is_empty() {
                arguments::out(&commands::usage());
                return ExitCode::from(if argv.is_empty() { 2 } else { 0 });
            }
            // One line saying where the command's flags are, rather than every
            // command's usage around the one mistake.
            eprintln!("error: {msg}");
            let named = argv.iter().find(|a| !a.starts_with('-'));
            match named.and_then(|n| commands::find(n)) {
                Some(c) => eprintln!("  = `buri docs cli {}` lists what it takes", c.name),
                None => eprintln!("  = `buri help` lists the commands"),
            }
            return ExitCode::from(2);
        }
    };

    // The retain and release counter exists only in a toolchain built for
    // measurement (`rc-counts` in Cargo.toml), so any other refuses the switch
    // rather than build a program that counts nothing.
    #[cfg(not(feature = "rc-counts"))]
    if std::env::var_os("BURI_RC_COUNTS").is_some() {
        eprintln!("error: BURI_RC_COUNTS needs a toolchain built with `--features rc-counts`");
        eprintln!("  = only the instruction benchmark builds one; unset BURI_RC_COUNTS");
        return ExitCode::from(2);
    }

    // Test hook: lets an end-to-end test see the internal-error report, which
    // otherwise only a compiler bug reaches.
    #[cfg(feature = "test-hooks")]
    buri::hold::progress();
    #[cfg(feature = "test-hooks")]
    buri::diagnostics::invariant(
        std::env::var_os("BURI_INTERNAL_ERROR_TEST").is_none(),
        "BURI_INTERNAL_ERROR_TEST asked for an internal error",
    );
    // Test hook: the same for a panic, which only a compiler bug reaches too.
    #[cfg(feature = "test-hooks")]
    #[expect(clippy::panic, reason = "a panic is what this hook is for")]
    if std::env::var_os("BURI_PANIC_TEST").is_some() {
        // How this build ends a panic, so the test knows which ending to see.
        #[cfg(panic = "abort")]
        const ENDING: &str = "abort";
        #[cfg(not(panic = "abort"))]
        const ENDING: &str = "unwind";
        panic!(
            "BURI_PANIC_TEST asked for a panic in {} (panic = {ENDING})",
            args.command
        );
    }

    if matches!(args.command.as_str(), "help" | "--help" | "-h") {
        arguments::out(&commands::usage());
        return ExitCode::from(0);
    }

    let Some(command) = commands::find(&args.command) else {
        eprintln!("error: there is no command `{}`", args.command);
        let names: Vec<&str> = commands::COMMANDS.iter().map(|c| c.name).collect();
        if let Some(near) = buri::build::buildfile::nearest(&args.command, &names) {
            eprintln!("  = did you mean `buri {near}`?");
        }
        eprintln!();
        eprint!("{}", commands::usage());
        return ExitCode::from(2);
    };

    ExitCode::from((command.run)(&args) as u8)
}
