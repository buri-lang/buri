//! `buri run`.
//!
//! Builds exactly one binary and executes it outside the sandbox, with the
//! real environment and the real filesystem. That is the point of the command:
//! it is the one that produces a program with authority.
//!
//! **A page is the one output with no process to start**, and it is the one
//! output a person most wants to look at. A page is any output whose platform
//! ships an `index.html` beside its entries, `web` or a repository's own. So
//! `run` builds it and serves the output directory on a local port, answering
//! the files there as themselves and `index.html` for every other path — which
//! is what lets the page's own router see the address the reader typed.
//! `commands/serve.rs` is that server; this file is where the command decides
//! it is what `run` means here.
#![allow(
    clippy::print_stderr,
    reason = "a `buri run` that has nothing to run is a complaint about the \
              invocation, and this command's own output; diagnostics still leave \
              through `Session::emit`"
)]

use crate::build::actions;
use crate::build::buildfile::Output;
use crate::build::session;
use crate::build::session::Session;
use crate::build::workspace::{Rule, RuleKind, TargetId};
use crate::commands::arguments;
use crate::commands::serve;
use crate::commands::watch;

pub fn command_run(args: &arguments::Args) -> i32 {
    let (mut session, targets) =
        match session::open_and_resolve_to_build(&args.flags, &args.targets) {
            Ok(both) => both,
            Err(c) => return c as i32,
        };
    // A graph that does not describe the code runs nothing, as it builds
    // nothing.
    let graph = crate::commands::lint::graph_errors(&mut session, &targets, None);
    if session.print(&graph) {
        return 1;
    }
    // Each binary with its outputs, which it always has: one it declares no
    // output for still builds for the host.
    let binaries: Vec<(TargetId, (Output, Vec<Output>))> = targets
        .iter()
        .filter_map(|&t| match session.workspace.rule(t) {
            Rule::Binary(bin) => Some((t, actions::outputs_of(bin))),
            Rule::Library(_) | Rule::Tool(_) => None,
        })
        .collect();
    let [(target, (first, rest))] = binaries.as_slice() else {
        eprintln!(
            "error: `buri run` takes exactly one binary, and this matched {}",
            binaries.len()
        );
        // With no argument the match is the whole repository, so the several it
        // found are the choice the user has to make; naming them is the fix.
        if let Some((first, _)) = binaries.first() {
            let labels: Vec<String> = binaries
                .iter()
                .map(|&(t, _)| session.workspace.label(t))
                .collect();
            eprintln!("  = matched: {}", labels.join(", "));
            eprintln!(
                "  = fix: name one, as in `buri run {}`",
                session.workspace.label(*first)
            );
        } else {
            eprintln!("  = fix: name a package that declares a binary, as in `buri run //cmd/app`");
        }
        return 2;
    };
    let target = *target;
    let declared = std::iter::once(first).chain(rest);
    // `--output` keeps the outputs it names, and can name none of them.
    let (pick, others): (&Output, Vec<Output>) = match args.flags.output.as_deref() {
        None => (first, rest.clone()),
        Some(selector) => {
            let mut picked = declared.clone().filter(|o| o.matches_selector(selector));
            let Some(pick) = picked.next() else {
                let names: Vec<String> = declared.map(Output::dir).collect();
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                return crate::commands::build::no_output_matches(selector, &names, &first.dir());
            };
            (pick, picked.cloned().collect())
        }
    };
    let outputs: Vec<Output> = std::iter::once(pick.clone()).chain(others).collect();
    let Some(output) = choose(&outputs, &args.flags, &|o| actions::is_page(o)) else {
        // `choose` takes any output that starts itself, so every one left is
        // an entry a `js` file calls: the platform's own host calls in.
        let hosted = pick;
        let custom = hosted
            .custom
            .as_ref()
            .map(|c| (c.label.value.clone(), c.point.clone()));
        let (platform, entry) = custom.unwrap_or_default();
        let d = crate::diagnostics::Diagnostic::templated("entry-not-runnable", hosted.span)
            .with_bind("target", session.workspace.label(target))
            .with_bind("platform", platform)
            .with_bind("entry", entry);
        let mut diagnostics = crate::diagnostics::Diagnostics::new();
        diagnostics.push(d);
        session.print(&diagnostics);
        return 2;
    };
    // A page has no process to start, so `run` serves it instead.
    if actions::is_page(&output) {
        return serve_page(session, target, &output, args);
    }
    // And the two flags that belong to that server are refused on everything
    // else, before a line is compiled: each is about the invocation rather
    // than about the code, and a flag quietly ignored is a loop that never
    // happened with nothing said about it.
    let serving_flag = if args.flags.watch {
        Some("watch")
    } else {
        args.flags.port.map(|_| "port")
    };
    if let Some(flag) = serving_flag {
        eprintln!(
            "error: `buri run` takes `--{flag}` only for a page, and {} runs its {} output as a \
             process",
            session.workspace.label(target),
            output.platform_label()
        );
        eprintln!(
            "  = a page is served over HTTP, so a rebuild is what the next request answers from; \
             a program with a process of its own is started once"
        );
        eprintln!(
            "  = fix: drop `--{flag}`, or name a page — `--output=web` picks one where a binary \
             declares a page beside a native output"
        );
        return 2;
    }

    // What follows this asks whether the artifact is a process or a module a
    // JavaScript runtime is handed, and everything that reaches here is one or
    // the other.
    let native = output.platform().is_native();

    let artifact = match actions::build_target(&mut session, target, &output, &args.flags) {
        Ok(a) => a,
        Err(diagnostics) => {
            session.print(&diagnostics);
            return 1;
        }
    };

    // A native artifact for another machine builds here — a Linux one builds
    // on any host — but cannot start here, and handed to the operating system
    // anyway it is run as a shell script.
    if native && !starts_here(&output) {
        eprintln!(
            "error: {} built its {} output, which is for another machine and cannot start on this one",
            session.workspace.label(target),
            output.dir()
        );
        eprintln!("  = fix: run it on the machine it is for, or pick this machine's output with `--output`");
        return 2;
    }

    // Outside the sandbox, with the real environment and the real filesystem.
    // That is the point of `run`: it is the one command that produces a
    // program with authority.
    //
    // A native artifact *is* the process; a JavaScript one is a module a
    // runtime has to be handed. That is the whole difference between the two
    // here, and it is one word of the command line.
    let mut command = if native {
        std::process::Command::new(&artifact.path)
    } else {
        let engine = crate::commands::test::js_runtime();
        let mut c = std::process::Command::new(&engine);
        crate::build::js_stack::engine(&mut c, &engine);
        crate::build::spawn::pass_ignored_signals(c.arg(&artifact.path));
        c
    };
    command.args(&args.passthrough);
    match stopping::start(&mut command) {
        Ok(mut child) => match stopping::wait(&mut child) {
            Ok(stopped) => stopping::status(&stopped),
            Err(e) => {
                eprintln!("error: cannot wait for the artifact to end: {e}");
                1
            }
        },
        Err(e) => {
            eprintln!("error: cannot execute the artifact: {e}");
            if !native {
                eprintln!("  = `buri run` needs a JavaScript runtime; install bun, or set BURI_JS");
            }
            2
        }
    }
}

/// Builds the page and answers requests for it until the process is stopped.
///
/// The order is the contract. **The port is taken before anything is
/// compiled**, so a port that is already in use is a refusal a reader gets at
/// once rather than after a build; **the address is printed once, before
/// anything blocks**, so a script and a person both know when to open it. Under
/// `--watch` it is printed from the loop's arming callback instead, which is
/// the instant the declared set has been stamped — an edit made after reading
/// that line is therefore an edit the next pass sees, rather than one racing
/// the stamp.
fn serve_page(
    mut session: Session,
    target: TargetId,
    output: &Output,
    args: &arguments::Args,
) -> i32 {
    let asked = args.flags.port.unwrap_or(serve::DEFAULT_PORT);
    let listener = match serve::bind(asked) {
        Ok(listener) => listener,
        Err(why) => {
            eprintln!("error: {why}");
            eprintln!(
                "  = fix: stop what is holding it, or name another with `--port=<port>`; \
                 `--port=0` takes whatever is free"
            );
            return 2;
        }
    };
    // What `--port=0` resolved to. Asking the listener rather than remembering
    // what was requested is the whole reason a test can use it.
    let port = listener
        .local_addr()
        .map_or(asked, |address| address.port());

    let artifact = match build_page(&mut session, target, output, &args.flags) {
        Ok(artifact) => artifact,
        Err(diagnostics) => {
            session.print(&diagnostics);
            return 1;
        }
    };
    let label = session.workspace.label(target);
    #[cfg(feature = "test-hooks")]
    BUILT.held();
    let page = match serve::Page::beside(&artifact.path) {
        Ok(page) => std::sync::Arc::new(page),
        Err(why) => {
            eprintln!("error: {label} has no page to serve: {why}");
            eprintln!("  = fix: build it again with `buri build {label}`");
            return 2;
        }
    };

    if !args.flags.watch {
        crate::commands::interrupt::listen();
        serve::announce(&label, port);
        serve::serve(&listener, &page);
        return crate::commands::interrupt::asked().unwrap_or(0);
    }

    // The set this build's keys were computed from, which is the loop's
    // opening set: the pass that produced it has already run, so pass 1 is the
    // one that hands it over and says nothing.
    let opening = watch::inputs(&session, &[target]);
    let root = session.root.clone();
    drop(session);
    let mut sources = crate::build::sources::Sources::at(&root, args.flags.clone());
    // Answering before the address is printed is harmless: nobody has it yet
    // under `--port=0`, and the page is already built.
    let serving = std::sync::Arc::clone(&page);
    let server = std::thread::spawn(move || serve::serve(&listener, &serving));
    let code = watch::Watch::on(root, args.flags.explain).drive_armed(
        |trigger| {
            if trigger.pass == 1 {
                return watch::Pass {
                    code: 0,
                    inputs: opening.clone(),
                    output: String::new(),
                    quiet: true,
                };
            }
            rebuild(&mut sources, args, &page)
        },
        |pass| {
            if pass == 1 {
                serve::announce(&label, port);
            }
        },
    );
    // The loop ends only on a signal, which stops the server too.
    let _ = server.join();
    code
}

/// Where a test holds `buri run` between building a page and serving it
/// ([`crate::hold`]), to empty the artifact directory under it.
#[cfg(feature = "test-hooks")]
static BUILT: crate::hold::Point = crate::hold::Point::new("page-built");

/// Where a test lands a signal partway through a rebuild ([`crate::hold`]):
/// each byte held is a signal, raised before the page is built again.
#[cfg(feature = "test-hooks")]
static REBUILDING: crate::hold::Point = crate::hold::Point::new("rebuilding");

/// One pass of the watch loop: build the page again, into the same directory
/// the server is answering out of.
///
/// The lock is held across the rebuild, so a request that lands in the middle
/// of one waits for it rather than reading a file half written — and what it
/// then gets is the new page rather than the old one, which is the answer a
/// reader who just saved wanted anyway. A rebuild that fails leaves the
/// previous artifact where it was and says why: a page you can still reload is
/// better than a blank one.
///
/// A pass served entirely from the cache is silent, which is `buri test
/// --watch`'s rule and the same one: an edit that changed no key changed
/// nothing a reader could reload for.
fn rebuild(
    sources: &mut crate::build::sources::Sources,
    args: &arguments::Args,
    page: &std::sync::Arc<serve::Page>,
) -> watch::Pass {
    // A pass that could not get as far as a build: it says so, and it hands
    // back no input set, which is what makes the loop keep watching the one it
    // already had — including the file whose repair is what it is waiting for.
    let stalled = |code| watch::Pass {
        code,
        inputs: watch::Watched::default(),
        output: String::new(),
        quiet: false,
    };
    sources.begin_round();
    let Ok(opened) = session::resume_or_exit(sources) else {
        return stalled(2);
    };
    let Ok((mut session, targets)) = session::resolve_in(opened, &args.targets) else {
        return stalled(2);
    };
    let binaries: Vec<_> = targets
        .iter()
        .copied()
        .filter(|t| t.kind == RuleKind::Binary)
        .collect();
    // The same choice `command_run` made, made again: a `BUILD.buri` is a
    // declared input, so an edit to one can take the page away — and a loop
    // that kept building whatever it found would serve something nobody asked
    // for out of the directory a page was in.
    let still_a_page = match binaries.as_slice() {
        &[target] => {
            let page = |o: &Output| actions::is_page(o);
            choose(
                &actions::selected_outputs(&session, target, &args.flags),
                &args.flags,
                &page,
            )
            .filter(|output| page(output))
        }
        .map(|output| (target, output)),
        _ => None,
    };
    let Some((target, output)) = still_a_page else {
        eprintln!("error: this no longer names one page; the last build is still being served");
        return stalled(2);
    };
    let inputs = watch::inputs(&session, &[target]);
    // A graph that does not describe the code builds nothing, on a rebuild as
    // on the first build; the last page stays served.
    let graph = crate::commands::lint::graph_errors(&mut session, &targets, None);
    if session.print(&graph) {
        return watch::Pass {
            code: 1,
            inputs,
            output: String::new(),
            quiet: false,
        };
    }
    #[cfg(feature = "test-hooks")]
    REBUILDING.raised();
    let built = {
        let _writing = page.building();
        build_page(&mut session, target, &output, &args.flags)
    };
    match built {
        Ok(artifact) => watch::Pass {
            code: 0,
            inputs,
            output: String::new(),
            quiet: artifact.cached,
        },
        Err(diagnostics) => {
            session.print(&diagnostics);
            watch::Pass {
                code: 1,
                inputs,
                output: String::new(),
                quiet: false,
            }
        }
    }
}

/// Builds a page and every other entry of its platform, which land in the
/// directory the server answers out of: a page loads the other entries'
/// modules by name. Cached only when every one of them was.
fn build_page(
    session: &mut Session,
    target: TargetId,
    output: &Output,
    flags: &crate::commands::arguments::Flags,
) -> Result<actions::Artifact, crate::diagnostics::Diagnostics> {
    let others: Vec<Output> = actions::selected_outputs(session, target, flags)
        .into_iter()
        .filter(|o| o.dir() == output.dir() && o.entry_point() != output.entry_point())
        .collect();
    let mut artifact = actions::build_target(session, target, output, flags)?;
    for other in &others {
        artifact.cached &= actions::build_target(session, target, other, flags)?.cached;
    }
    Ok(artifact)
}

/// Which of a target's outputs `buri run` executes.
///
/// The host's own platform first, where this toolchain can build and link for
/// it, and JavaScript otherwise, for the one command whose answer a user
/// watches: a repository that declares a native output for this machine gets a
/// native process, and one that declares only `JS` gets what it always got.
///
/// It is a *preference among declared outputs* rather than a default, so
/// nothing here invents an output a rule did not ask for — `selected_outputs`
/// is what supplies one for a binary that declares none, and `--output` has
/// already filtered this list by the time it arrives.
fn choose(
    outputs: &[crate::build::buildfile::Output],
    flags: &crate::commands::arguments::Flags,
    is_page: &dyn Fn(&Output) -> bool,
) -> Option<crate::build::buildfile::Output> {
    // A native entry starts itself: `js-on-a-native-entry` refuses a `js` file
    // on one.
    let runnable = |o: &&crate::build::buildfile::Output| {
        starts_here(o) && actions::native_ready(actions::target_of(o), actions::profile_of(flags))
    };
    outputs
        .iter()
        .find(runnable)
        // Any JavaScript output that starts itself is runnable here, and a
        // page is served. Any other entry a `js` file calls is the exception:
        // its host calls it, so there is nothing to start.
        .or_else(|| {
            outputs
                .iter()
                .find(|o| o.platform().is_javascript() && (starts_itself(o) || is_page(o)))
        })
        // A target that declares only an output this toolchain cannot produce
        // is built anyway, so that the refusal is the build's — which names the
        // platform, the backend and the feature — rather than a sentence this
        // command invented about outputs it can see.
        .or_else(|| outputs.iter().find(|o| starts_itself(o)))
        .cloned()
}

/// Whether an output is a program for this machine: the host's own platform
/// and architecture. A Linux host links any Linux variant, and runs only its
/// own architecture.
fn starts_here(output: &Output) -> bool {
    output.platform() == crate::compiler::driver::host_native_platform()
        && output
            .arch()
            .is_none_or(|a| Some(a) == crate::build::link::host_arch())
}

/// Whether an output's entry starts itself: it does when its platform gives
/// it no `js` file to call it.
fn starts_itself(output: &crate::build::buildfile::Output) -> bool {
    if let Some(custom) = &output.custom {
        return custom.js.is_none();
    }
    crate::build::platforms::bundled(output.platform().bundled())
        .entries
        .iter()
        .find(|e| e.name.value == output.entry_point())
        .is_none_or(|entry| entry.js.is_none())
}

/// **Stopping `buri run` stops the program it started.**
///
/// The artifact is a child process, so a `SIGTERM` that reaches only this
/// command leaves the program running, reparented to `init`, still holding
/// whatever it holds — a port, a lock file, an open write-ahead log — and never
/// told to stop (buri-lang/buri#91). So the signals a program is stopped with
/// are caught here and sent on to the child, and this command exits on the wait
/// for that child: the program's own drain is the bound, and there is no clock
/// here that could cut one short.
///
/// **The program gets the signal once.** A terminal sends `SIGINT` and `SIGHUP`
/// to every process in its foreground group, which is where a child that
/// inherited this process's group already is — and a second one is the
/// operating system's, because `cli/runtime/net.rs` restores the default
/// disposition before it drains. Forwarding blindly would kill, on the second
/// delivery, the server the first was meant to drain. So the group the child
/// runs in decides what is forwarded:
///
///   * with a terminal in front of the command the program keeps this process's
///     group, which is what lets it read that terminal, and only `SIGTERM` —
///     which no terminal generates — is sent on;
///   * with no terminal the program gets a group of its own, so nothing aimed
///     at this one reaches it, and all three are sent on.
///
/// **And it gets it however early it arrives.** The dispositions are taken
/// before the program is spawned rather than after, because `spawn` answers at
/// the fork and the program can be up and announcing itself before this thread
/// runs again; a signal in that window would otherwise find the default
/// disposition and kill this command, which is the orphan again. A signal that
/// beats the child is kept in [`stopping::STATE`] and sent on the moment there
/// is a child to send it to.
mod stopping {
    use std::process::{Child, Command, ExitStatus};
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

    /// `SIGHUP` — the terminal went away. `SIGINT` — a person at one.
    /// `SIGTERM` — a supervisor, a container runtime, an `init`. One, two and
    /// fifteen on both platforms this toolchain admits, and `cli/runtime/net.rs`
    /// writes the second and third on the other side of the C ABI.
    const SIGHUP: i32 = 1;
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;

    /// The three, in the order they are installed.
    const CAUGHT: [i32; 3] = [SIGHUP, SIGINT, SIGTERM];

    /// `SIG_ERR`, which `signal` answers when it will not do what it was asked.
    const SIG_ERR: usize = usize::MAX;

    /// `SIG_DFL`, which is the null handler pointer on both platforms — what
    /// the program is given back before it execs.
    const SIG_DFL: usize = 0;

    // The calls this module makes into the C library, declared rather than
    // depended on — `cli/runtime/net.rs`'s `shutdown` module is the precedent,
    // and the argument is the same one: a dependency for a declaration is a
    // dependency.
    //
    // `signal` rather than `sigaction` because the two platforms lay `struct
    // sigaction` out differently and nothing here needs a field of it, and both
    // give `signal` BSD semantics — the handler stays installed, and the wait
    // on the child is restarted rather than answered `EINTR`, which is what
    // makes the drain the bound and not the signal.
    unsafe extern "C" {
        fn signal(sig: i32, handler: usize) -> usize;
        fn kill(pid: i32, sig: i32) -> i32;
        fn setpgid(pid: i32, pgid: i32) -> i32;
        fn getpgrp() -> i32;
        fn tcgetpgrp(fd: i32) -> i32;
    }

    #[cfg(target_os = "macos")]
    unsafe extern "C" {
        /// The address of this thread's `errno`.
        fn __error() -> *mut i32;
    }

    #[cfg(not(target_os = "macos"))]
    unsafe extern "C" {
        /// The same, spelled the way glibc and musl spell it.
        fn __errno_location() -> *mut i32;
    }

    fn errno_slot() -> *mut i32 {
        #[cfg(target_os = "macos")]
        // SAFETY: a thread-local address, and nothing else.
        unsafe {
            __error()
        }
        #[cfg(not(target_os = "macos"))]
        // SAFETY: as above.
        unsafe {
            __errno_location()
        }
    }

    /// The program's process id once there is one, the signal that arrived
    /// before there was — negated — while there is not, and `0` when there is
    /// neither.
    ///
    /// **One word rather than two, because the handoff is a race and a race
    /// with three outcomes loses signals.** The dispositions are taken *before*
    /// the child is spawned ([`start`] says why), so the handler and the spawn
    /// can run at the same time on different threads and each has to see the
    /// other: a handler that finds a pid signals it, and a spawn that finds a
    /// signal sends it on. Two atomics have a third outcome — each reads the
    /// other's old value, and the program is never told to stop at all — and
    /// one word with a compare-exchange on it does not.
    static STATE: AtomicI32 = AtomicI32::new(0);

    /// Whether the program is in this process's group, which it is exactly when
    /// there is a terminal to share.
    static SHARES_THE_GROUP: AtomicBool = AtomicBool::new(false);

    /// What the handler owes `sig`: the pid to send it to, or nothing —
    /// because a child in this group has had it already, or because there is no
    /// child yet and [`published`] will send it on.
    ///
    /// **Async-signal-safe**, which is the whole of what a handler may be: a
    /// compare-exchange on an `i32` is lock-free on both platforms this
    /// toolchain admits — `AtomicI32::is_lock_free` is a compile-time `true` on
    /// AArch64 and x86-64 — so nothing here can be interrupted holding a lock
    /// the interrupted thread was already inside.
    #[expect(
        clippy::match_bool,
        reason = "match avoids branch-coverage counters on signal state update"
    )]
    fn remember(sig: i32) -> Option<i32> {
        let mut pid_to_signal = None;
        // No child yet keeps the signal for [`published`]; a child answers it.
        #[allow(
            deprecated,
            reason = "`try_update`, its new name, is newer than this crate's `rust-version`"
        )]
        let _ = STATE.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |seen| {
            let (next, target) = buri_kernel::process_signal::on_signal_in_state(seen, sig);
            pid_to_signal = target;
            match next == seen {
                true => None,
                false => Some(next),
            }
        });
        let child = pid_to_signal?;
        // A terminal's signal has already reached a child in this group, and
        // sending it again is what would kill the drain it started.
        let arrived_already = SHARES_THE_GROUP.load(Ordering::Relaxed) & (sig != SIGTERM);
        match arrived_already {
            true => None,
            false => Some(child),
        }
    }

    /// The child exists: publish its pid, and answer the signal that arrived
    /// while it was being started, if one did.
    ///
    /// A signal recorded here reached a process that did not yet exist, so
    /// sending it on is the program's *first* delivery and not a second one —
    /// including under a terminal, where the group signal the handler saw was
    /// one the child was not there to receive.
    fn published(pid: i32) -> Option<i32> {
        let seen = STATE.swap(pid.max(0), Ordering::Relaxed);
        let (_next, pending_sig) = buri_kernel::process_signal::on_spawn_in_state(seen, pid);
        pending_sig
    }

    /// [`published`], and the `kill` it asks for.
    fn hand_over(pid: i32) {
        if let Some(sig) = published(pid) {
            // SAFETY: an ordinary `kill` on the child just spawned, with the
            // signal that arrived while it was being spawned.
            unsafe { kill(pid, sig) };
        }
    }

    /// The handler. **Everything it does is on POSIX's async-signal-safe list**,
    /// which for one `kill` is the whole of the argument the module header makes
    /// at greater length for the runtime's.
    extern "C" fn forward(sig: i32) {
        let slot = errno_slot();
        // SAFETY: `errno_slot` answers this thread's own `errno`.
        let saved = unsafe { slot.read() };
        if let Some(child) = remember(sig) {
            // SAFETY: an ordinary `kill` on this process's own child.
            unsafe { kill(child, sig) };
        }
        // SAFETY: as above. Restored last, so nothing between the two reads a
        // value this handler produced.
        unsafe { slot.write(saved) };
    }

    /// Whether a terminal is in front of this command.
    ///
    /// `tcgetpgrp` answers the foreground process group of the terminal behind
    /// a descriptor, so a match on any of the three standard ones means a
    /// keystroke reaches this process group — and everything in it.
    fn a_terminal_in_front() -> bool {
        // SAFETY: this reads the calling process's own group and nothing else.
        let group = unsafe { getpgrp() };
        // SAFETY: `tcgetpgrp` reads a descriptor this process holds, and
        // answers -1 for one that is not a terminal.
        (0..3).any(|fd| unsafe { tcgetpgrp(fd) } == group)
    }

    /// Starts the program, and takes the signals that stop it.
    pub fn start(command: &mut Command) -> std::io::Result<Child> {
        use std::os::unix::process::CommandExt as _;

        let shares = a_terminal_in_front();
        // A signal `buri` was started ignoring stays ignored, here and in the
        // program, as it would be had the program been started without `buri`:
        // what `nohup` asks of `buri run` it asks of the program.
        let mut caught = CAUGHT;
        for sig in &mut caught {
            if crate::build::spawn::started_ignoring(*sig) {
                *sig = 0;
            }
        }
        // The program keeps this group where a terminal is shared, and gets a
        // group of its own otherwise.
        // SAFETY: this reads the calling process's own group and nothing else.
        let group = if shares { unsafe { getpgrp() } } else { 0 };
        // **What the program is between the fork and the exec.** The exec is
        // what resets a caught disposition, so until it happens the program is
        // a copy of this process running [`forward`] — and a signal delivered
        // to it there would be *handled*, by a handler holding a copy of
        // [`STATE`] with no child in it, and so swallowed. The three are given
        // back to the operating system first, which is what a program that has
        // not started yet should be stopped by.
        //
        // SAFETY: `signal` and `setpgid` are both on POSIX's
        // async-signal-safe list, which is the whole of what a `pre_exec`
        // closure may call.
        unsafe {
            command.pre_exec(move || {
                for sig in caught.into_iter().filter(|&sig| sig != 0) {
                    signal(sig, SIG_DFL);
                }
                setpgid(0, group);
                Ok(())
            })
        };
        SHARES_THE_GROUP.store(shares, Ordering::Relaxed);
        // **Taken before the child is spawned, and that order is #91 itself.**
        //
        // `spawn` answers as soon as the fork has happened, and the program is
        // then running on its own: it can exec, start its runtime, take its
        // port and announce it before this thread is scheduled again. Taking
        // the dispositions afterwards therefore leaves a window with no upper
        // bound — on a machine with more processes than cores it is however
        // long this thread waits for one — and it is the window a supervisor
        // aims at, because what a supervisor waits for before it stops
        // something is exactly that announcement. A `SIGTERM` landing in it
        // kills `buri run` outright and leaves the program running, reparented
        // to `init` and still holding its port, which is the orphan this whole
        // module exists to prevent.
        //
        // What that order used to buy was a handler that could not find a
        // child to forward to. [`remember`] and [`published`] are the answer to
        // that: the signal is kept in [`STATE`] until there is one, and sent on
        // the moment there is.
        for sig in caught.into_iter().filter(|&sig| sig != 0) {
            // SAFETY: an ordinary `signal` call with a function this module
            // owns. None of the three is a signal that may not be caught.
            let previous = unsafe { signal(sig, forward as *const () as usize) };
            debug_assert!(
                previous != SIG_ERR,
                "SIGHUP, SIGINT and SIGTERM can be caught"
            );
        }
        #[cfg(feature = "test-hooks")]
        SPAWNING.raised();
        let child = crate::build::spawn::start(command)?;
        // Never zero, since `fork` answers that only to the child: `kill(0, …)`
        // is every process in this group, which is the one thing a command
        // that forwards a signal to one child must never do.
        let pid = child.id().cast_signed();
        hand_over(pid);
        #[cfg(feature = "test-hooks")]
        STARTED.raised();
        Ok(child)
    }

    /// Where a test lands a signal before the program exists, and after it does
    /// ([`crate::hold`]). Each byte held is a signal, raised on this thread so
    /// its handler has run before the program is started or waited on.
    #[cfg(feature = "test-hooks")]
    static SPAWNING: crate::hold::Point = crate::hold::Point::new("spawning");
    #[cfg(feature = "test-hooks")]
    static STARTED: crate::hold::Point = crate::hold::Point::new("started");

    /// Waits for the program to stop, however long its own shutdown takes.
    pub fn wait(child: &mut Child) -> std::io::Result<ExitStatus> {
        let stopped = child.wait();
        // A reaped pid is the operating system's to hand out again, and a
        // signal arriving after that must not reach a stranger.
        STATE.store(0, Ordering::Relaxed);
        stopped
    }

    /// What this command exits with: the program's code where it returned one,
    /// and 128 plus the signal where one ended it.
    ///
    /// `ExitStatus::code` is `None` for exactly those, so passing it straight
    /// through would report the same status for a program that was killed and
    /// one that chose to fail.
    pub fn status(stopped: &ExitStatus) -> i32 {
        use std::os::unix::process::ExitStatusExt as _;
        buri_kernel::process_signal::wait_exit_code(stopped.code(), stopped.signal())
    }

    #[cfg(test)]
    mod tests {
        use super::{published, remember, Ordering, SHARES_THE_GROUP, SIGINT, SIGTERM, STATE};

        /// **The program is told to stop exactly once, whichever of the two
        /// wins the race.**
        ///
        /// One test and not three, because [`STATE`] is one word for the whole
        /// process and separate tests would be separate threads sharing it.
        /// The pid is a number and nothing is signalled here: what is being
        /// asserted is which of the two sends it, and that exactly one does.
        #[test]
        fn a_signal_reaches_the_program_however_early_it_arrives() {
            const PROGRAM: i32 = 4242;

            // The handler first: `spawn` has not answered yet, so there is
            // nothing to signal and the signal is kept.
            STATE.store(0, Ordering::Relaxed);
            SHARES_THE_GROUP.store(false, Ordering::Relaxed);
            assert_eq!(remember(SIGTERM), None, "there is no child to signal yet");
            assert_eq!(
                published(PROGRAM),
                Some(SIGTERM),
                "the program is told what arrived while it was starting"
            );

            // The spawn first: the handler finds the pid and sends it itself,
            // and starting has nothing left to send.
            STATE.store(0, Ordering::Relaxed);
            assert_eq!(published(PROGRAM), None, "nothing arrived before the child");
            assert_eq!(
                remember(SIGTERM),
                Some(PROGRAM),
                "the handler signals the program"
            );

            // With a terminal in front of the command a group signal has
            // already reached a running program, and forwarding it would be
            // the second delivery that kills the drain the first started —
            // but one that beat the child is still that child's first.
            STATE.store(0, Ordering::Relaxed);
            SHARES_THE_GROUP.store(true, Ordering::Relaxed);
            assert_eq!(published(PROGRAM), None);
            assert_eq!(
                remember(SIGINT),
                None,
                "the terminal's signal arrived already"
            );
            assert_eq!(
                remember(SIGTERM),
                Some(PROGRAM),
                "no terminal generates a SIGTERM"
            );

            STATE.store(0, Ordering::Relaxed);
            assert_eq!(remember(SIGINT), None, "there is no child to signal yet");
            assert_eq!(
                published(PROGRAM),
                Some(SIGINT),
                "a program that did not exist has not been signalled"
            );

            // Double-signal before spawn: the second signal updates the pending
            // signal and still delivers exactly once when the child spawns.
            STATE.store(0, Ordering::Relaxed);
            SHARES_THE_GROUP.store(false, Ordering::Relaxed);
            assert_eq!(remember(SIGINT), None);
            assert_eq!(remember(SIGTERM), None);
            assert_eq!(published(PROGRAM), Some(SIGTERM));

            // Double-signal after spawn: both forward to the child pid.
            assert_eq!(remember(SIGTERM), Some(PROGRAM));
            assert_eq!(remember(SIGINT), Some(PROGRAM));

            // Guard against pid == 0: `published(0)` never delivers a signal
            // and never publishes a pid that `remember` could forward to.
            STATE.store(0, Ordering::Relaxed);
            assert_eq!(remember(SIGTERM), None);
            assert_eq!(published(0), None);
            assert_eq!(remember(SIGTERM), None);

            STATE.store(0, Ordering::Relaxed);
            SHARES_THE_GROUP.store(false, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::buildfile::{Output, Platform};
    use crate::diagnostics::Span;

    /// What `buri run` picks, in the two states a toolchain can be in.
    ///
    /// The second half is the promise this command owes every existing golden
    /// file: where a native artifact cannot be produced, the command chooses
    /// exactly what it chose before, which is the JavaScript output.
    #[test]
    fn a_native_output_is_preferred_only_where_it_can_be_produced() {
        let flags = crate::commands::arguments::Flags::default();
        let host = crate::compiler::driver::host_native_platform();
        let both = [
            Output::js(Span::NONE),
            Output::for_platform(host, Span::NONE),
        ];
        let ready = actions::native_ready(
            actions::target_of(&Output::for_platform(host, Span::NONE)),
            actions::profile_of(&flags),
        );
        let picked = choose(&both, &flags, &|_| false).map(|o| o.platform());
        assert_eq!(picked, Some(if ready { host } else { Platform::Js }));

        // JavaScript alone is JavaScript, whatever this toolchain can do.
        assert_eq!(
            choose(&[Output::js(Span::NONE)], &flags, &|_| false).map(|o| o.platform()),
            Some(Platform::Js)
        );
        // And nothing declared is nothing to run, which is the caller's to
        // report rather than something to invent an output for.
        assert!(choose(&[], &flags, &|_| false).is_none());
    }

    /// A target that declares only what this toolchain cannot produce is still
    /// handed to the build, so that the refusal names the platform and the
    /// feature rather than the outputs this command could see.
    #[test]
    fn an_unbuildable_output_is_chosen_so_the_build_can_refuse_it() {
        let flags = crate::commands::arguments::Flags::default();
        let cross = if crate::compiler::driver::host_native_platform() == Platform::Macos {
            Platform::Linux
        } else {
            Platform::Macos
        };
        let only = [Output::for_platform(cross, Span::NONE)];
        assert_eq!(
            choose(&only, &flags, &|_| false).map(|o| o.platform()),
            Some(cross)
        );
    }
}
