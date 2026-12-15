//! The handle a command opens before it can do anything with a repository.
//!
//! Finding the root, reading `REPO.buri`, and loading every package happen
//! once, here, so that a command is written against a loaded graph rather than
//! against a directory. The source map and the diagnostics travel with it for
//! the same reason: every diagnostic the toolchain prints leaves through
//! `Session::emit`, which is why `--error-format=json` is one decision taken
//! in one place rather than a flag each command has to remember.

use crate::build::sources::Listing;
use crate::build::workspace::{find_root, Pattern, TargetId, Workspace};
use crate::commands::arguments::{ErrorFormat, Flags};
use crate::diagnostics::{Diagnostics, SourceMap};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// How diagnostics are rendered.
///
/// Colour belongs to the human renderer and nowhere else — JSON carries its own
/// rendering, and an escape sequence in it would corrupt the stream. Putting the
/// flag inside the `Human` variant is what makes "colour, in JSON" a thing that
/// cannot be written down, rather than a correlation one line of `open` has to
/// keep enforcing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rendering {
    Human { color: bool },
    Json,
}

#[derive(Clone)]
pub struct Session {
    pub root: PathBuf,
    pub map: SourceMap,
    /// Parses, kept for the life of the command. A command analyses one target
    /// at a time and every target imports the standard library, so without
    /// this the same files are lexed and parsed once per target.
    pub parsed: crate::parsing::parser::Cache,
    pub diagnostics: Diagnostics,
    /// Shared rather than owned, so that a session is cheap to copy: the
    /// graph is read-only once loaded.
    pub workspace: std::sync::Arc<Workspace>,
    pub rendering: Rendering,
}

/// Finds the repository root, reads `REPO.buri`, and loads every package.
pub fn open(flags: &Flags) -> Result<Session, String> {
    open_at(&root_of_cwd()?, flags)
}

/// The repository the process is standing in.
///
/// A command finds its repository from where it was run, and that is the whole
/// of it. Its own function because `build::sources` asks the same question for
/// a caller that keeps the repository between commands.
pub fn root_of_cwd() -> Result<PathBuf, String> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    find_root(&cwd).ok_or_else(|| {
        "not in a Buri repository: no REPO.buri in this directory or any above it".into()
    })
}

/// The same, for a root that is already known.
///
/// A command finds its repository from where it was run, and that is the whole
/// of what `open` does. The language server cannot: an editor may hold two
/// repositories open at once, so it keeps the roots the client named and asks
/// for the one that owns the file each request is about.
pub fn open_at(root: &std::path::Path, flags: &Flags) -> Result<Session, String> {
    open_with(root, flags, &Listing::of(root))
}

/// [`open_at`], finding the packages in `listing`, a walk of `root` the
/// caller already has.
pub fn open_with(
    root: &std::path::Path,
    flags: &Flags,
    listing: &Listing,
) -> Result<Session, String> {
    let mut session = open_graph_with(root, flags, listing)?;
    // A `generators` entry names a program, and running it needs a session to
    // build the tool with — so it cannot happen while the graph is loading, and
    // it has to happen before anything analyses a module a generator produced.
    // Here, because this is where a repository becomes something to ask
    // questions of. `build::sources` runs them again with the editor's unsaved
    // text, and a rule whose inputs have not moved since is a lookup.
    crate::build::generators::prepare(&mut session, flags, &crate::build::sources::Overlay::new());
    Ok(session)
}

/// The graph alone: [`open_at`] without running any generator. The caller
/// runs the ones it needs before analysing anything
/// ([`crate::build::generators::prepare_for`]).
///
/// With the walk of the repository it found the packages in, for the lint
/// records to read the sources off rather than walking it again.
pub fn open_graph_listed(
    root: &std::path::Path,
    flags: &Flags,
) -> Result<(Session, Rc<Listing>), String> {
    let listing = Rc::new(Listing::of(root));
    Ok((open_graph_with(root, flags, &listing)?, listing))
}

fn open_graph_with(
    root: &std::path::Path,
    flags: &Flags,
    listing: &Listing,
) -> Result<Session, String> {
    let root = root.to_path_buf();
    let mut map = SourceMap::new();
    let mut diagnostics = Diagnostics::new();
    let workspace = Workspace::load_listed(&root, &mut map, &mut diagnostics, listing)
        .map_err(|e| e.to_string())?;
    let rendering = match flags.error_format {
        ErrorFormat::Json => Rendering::Json,
        ErrorFormat::Human => Rendering::Human {
            color: flags
                .color
                .unwrap_or_else(|| std::env::var("NO_COLOR").is_err()),
        },
    };
    // `--dense` means the same thing here as it does for `buri docs`: the
    // headings and the code, none of the prose.
    crate::diagnostics::print_bodies(!flags.dense);
    Ok(Session {
        root,
        map,
        parsed: crate::parsing::parser::Cache::new(),
        diagnostics,
        workspace: std::sync::Arc::new(workspace),
        rendering,
    })
}

impl Session {
    /// Resolves the target arguments. With none, commands operate on the whole
    /// repository, so where you are standing is not part of what a command
    /// means.
    pub fn resolve_targets(&self, args: &[String]) -> Result<Vec<TargetId>, String> {
        let patterns: Vec<Pattern> = if args.is_empty() {
            vec![Pattern::All]
        } else {
            args.iter()
                .map(|a| Pattern::parse(a))
                .collect::<Result<_, _>>()?
        };

        let mut out = Vec::new();
        for p in &patterns {
            let mut matched = false;
            for t in self.workspace.targets() {
                if p.matches(&self.workspace.package(t.package).path) {
                    out.push(t);
                    matched = true;
                }
            }
            if !matched {
                return Err(match p {
                    Pattern::Package(path) => no_target(&self.root, &format!("//{path}"), path),
                    Pattern::Recursive(path) => {
                        no_target(&self.root, &format!("//{path}/..."), path)
                    }
                    Pattern::All => "this repository declares no targets".into(),
                });
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// Emits everything the session has collected, in source order, and
    /// empties it. `true` when any of it was an error.
    pub fn report(&mut self) -> bool {
        self.diagnostics.sort(&self.map);
        let had_error = self.print(&self.diagnostics);
        self.diagnostics.clear();
        had_error
    }

    /// The same for a set of diagnostics the session does not own, which is
    /// what an analysis hands back. Left in the order it arrived: only the
    /// session's own collection is a mixture of several passes' findings.
    pub fn print(&self, diagnostics: &Diagnostics) -> bool {
        let mut had_error = false;
        for d in &diagnostics.items {
            self.emit(d);
            had_error |= d.is_error();
        }
        had_error
    }

    /// Every diagnostic leaves through here, so the format is chosen once.
    pub fn emit(&self, d: &crate::diagnostics::Diagnostic) {
        self.emit_from(&self.map, d);
    }

    /// [`Session::emit`] against a map other than the session's: one a
    /// program's build read more files into, on a thread of its own.
    #[expect(
        clippy::print_stderr,
        reason = "this is the sink the `print_stderr` lint exists to funnel every diagnostic into; \
                  writing them is what it is for"
    )]
    pub fn emit_from(&self, map: &SourceMap, d: &crate::diagnostics::Diagnostic) {
        // Asked of the diagnostic alone: an explanation is printed with the
        // first of its code only, so a repeat would otherwise differ by it.
        if !first_time(&map.render(d, false)) {
            return;
        }
        let text = match self.rendering {
            Rendering::Human { color } => map.render_with_body(d, color),
            Rendering::Json => format!("{}\n", map.to_json(d)),
        };
        let _above = crate::progress::hold();
        eprint!("{text}");
    }
}

/// The one refusal of a label that names no target, from every command that
/// takes one: the label as written, and a note saying why, from what is on disk
/// at `path` under `root`.
pub fn no_target(root: &Path, label: &str, path: &str) -> String {
    let dir = root.join(path);
    // A repository nested inside this one keeps its targets to itself.
    let nested = Path::new(path)
        .ancestors()
        .filter(|a| !a.as_os_str().is_empty())
        .find(|a| root.join(a).join("REPO.buri").is_file());
    let why = if let Some(inner) = nested {
        let inner = inner.display();
        format!("{inner} is a repository of its own; run buri inside {inner} to reach its targets")
    } else if !dir.is_dir() {
        format!("there is no directory {path}")
    } else if label.ends_with("/...") {
        format!("no rule is declared in {path} or below it")
    } else {
        format!("{path} has no BUILD.buri")
    };
    format!("no target `{label}`\n  = {why}")
}

/// Whether `text` has not been printed yet this round
/// ([`crate::build::actions::begin_round`]). Two targets that check one module
/// find its mistakes twice, and the reader needs each once.
fn first_time(text: &str) -> bool {
    static PRINTED: std::sync::Mutex<(u64, BTreeSet<String>)> =
        std::sync::Mutex::new((0, BTreeSet::new()));
    let round = crate::build::actions::round();
    let mut printed = PRINTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if printed.0 != round {
        *printed = (round, BTreeSet::new());
    }
    printed.1.insert(text.to_string())
}

/// `open`, with the message a command would otherwise repeat.
///
/// Not being in a repository is a problem with the invocation rather than with
/// the code, so it exits 2.
#[expect(
    clippy::print_stderr,
    reason = "a failure to open the repository is a failure to build the Session, so there is no \
              `emit` to route it through yet"
)]
pub fn open_or_exit(flags: &Flags) -> Result<Session, u8> {
    let mut sources = match crate::build::sources::open(flags.clone()) {
        Ok(sources) => sources,
        Err(msg) => {
            eprintln!("error: {msg}");
            return Err(2);
        }
    };
    resume_or_exit(&mut sources)
}

/// The same, for a caller that keeps its repository between commands.
///
/// `buri test --watch` is the one that does: a pass asks for a session, and
/// every file the last pass read and parsed is already in it. Everything above
/// goes through here too, with a `Sources` that lives for the one command —
/// same work, and one door.
#[expect(
    clippy::print_stderr,
    reason = "the same argument as `open_or_exit` above"
)]
pub fn resume_or_exit(sources: &mut crate::build::sources::Sources) -> Result<Session, u8> {
    match sources.session(&crate::build::sources::Overlay::new()) {
        Ok(session) => Ok(session),
        Err(msg) => {
            eprintln!("error: {msg}");
            Err(2)
        }
    }
}

/// `open_or_exit`, then the two things every command taking targets does next:
/// report what loading the repository found, and resolve the arguments to
/// targets.
///
/// A missing repository and a label naming nothing exit 2: each is a problem
/// with the invocation. A build file that does not parse or does not hold
/// together exits 1, as a source file with an error does.
pub fn open_and_resolve(flags: &Flags, args: &[String]) -> Result<(Session, Vec<TargetId>), u8> {
    open_and_resolve_listed(flags, args).map(|(session, targets, _)| (session, targets))
}

/// [`open_and_resolve`], returning the walk of the repository the session was
/// opened from, for the lint records to read rather than walking it again.
/// The session is opened as [`open_or_exit`] opens one, every generator run.
pub fn open_and_resolve_listed(
    flags: &Flags,
    args: &[String],
) -> Result<(Session, Vec<TargetId>, Rc<Listing>), u8> {
    let (mut session, listing) = open_listed_or_exit(flags)?;
    crate::build::generators::prepare(&mut session, flags, &crate::build::sources::Overlay::new());
    let (session, targets) = resolve_in(session, args)?;
    Ok((session, targets, listing))
}

/// [`open_and_resolve`], running only the generators the targets read
/// ([`crate::build::generators::prepare_for`]). For `buri build` and
/// `buri run`, which read nothing else.
pub fn open_and_resolve_to_build(
    flags: &Flags,
    args: &[String],
) -> Result<(Session, Vec<TargetId>), u8> {
    open_and_resolve_to_build_with(flags, args, |_, _| {})
        .map(|(session, targets, _)| (session, targets))
}

/// [`open_and_resolve_to_build`], handing `resolved` the session and the
/// targets before the generators run, and returning the walk of the
/// repository the session was opened from.
pub fn open_and_resolve_to_build_with(
    flags: &Flags,
    args: &[String],
    resolved: impl FnOnce(&Session, &[TargetId]),
) -> Result<(Session, Vec<TargetId>, Rc<Listing>), u8> {
    let (session, listing) = open_listed_or_exit(flags)?;
    let (mut session, targets) = resolve_in(session, args)?;
    resolved(&session, &targets);
    crate::build::generators::prepare_for(&mut session, flags, &targets);
    Ok((session, targets, listing))
}

/// [`open_graph_listed`] in the repository the process is standing in, with
/// the message a command would otherwise repeat.
#[expect(
    clippy::print_stderr,
    reason = "the same argument as `open_or_exit` above"
)]
fn open_listed_or_exit(flags: &Flags) -> Result<(Session, Rc<Listing>), u8> {
    let opened = root_of_cwd().and_then(|root| open_graph_listed(&root, flags));
    opened.map_err(|msg| {
        eprintln!("error: {msg}");
        2
    })
}

/// The two steps above, over a session that is already open.
#[expect(
    clippy::print_stderr,
    reason = "the same argument as `open_or_exit` above: a target argument that resolves to \
              nothing is not a diagnostic about a source file, so there is no `emit` for it"
)]
pub fn resolve_in(mut session: Session, args: &[String]) -> Result<(Session, Vec<TargetId>), u8> {
    if session.report() {
        return Err(1);
    }
    match session.resolve_targets(args) {
        Ok(targets) => Ok((session, targets)),
        Err(msg) => {
            eprintln!("error: {msg}");
            Err(2)
        }
    }
}
