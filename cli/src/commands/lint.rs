//! `buri lint`.
//!
//! Checks that type checking does not cover. One catalogue, one severity —
//! every finding is a warning, and what it says is the same in every
//! repository.
//!
//! What a repository decides is in `REPO.buri`'s `lint` block, and it decides
//! it in one place, out loud, for the whole repository: the catalogue can run
//! during `buri build` and `buri test` (`check_during_build`), a finding can
//! fail the command that reported it (`fail_on_finding`), and a rule can be
//! turned off by name (`rules`). There is still no per-file suppression
//! comment and no per-directory exemption — a rule is off for the repository or
//! it is on, which is what keeps "is this rule on here" a question one file
//! answers, and what makes turning one off a diff somebody reviews.
//!
//! A rule this repository has turned off is dropped from the report rather
//! than downgraded, and every command that prints a report says which rules
//! those were: a finding that is silently absent is worse than one that was
//! never written, because nothing on the screen says a check did not run.
//!
//! **What the catalogue is asked about is every source a rule declares**: the
//! library's or the binary's own, the `test { sources }` beside them, and the
//! `testing { sources }` a suite imports. A suite is code, so a suite is
//! linted, and `--fix` rewrites a test source like any other. Two rules answer
//! differently in a test source and each says why at its own definition —
//! `check_dead_code`, because a test source exports nothing and a `test`
//! declaration is a root, and `check_ctx_rebindings`, because a context may be
//! built there.
//!
//! The report is not only the catalogue: whatever the checker said about the
//! target's whole closure rides along with it (see `one_target`), which is
//! how a type error in a test source reaches a terminal that only ever runs
//! `buri lint`. `buri build` compiles no test source at all, so on that half of
//! a repository this command is the only one that speaks.
#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "what `--fix` rewrote, and what it declined to rewrite, is this \
              command's output; every finding itself still leaves through \
              `Session::emit`"
)]
#![allow(
    clippy::arithmetic_side_effects,
    reason = "the arithmetic here counts findings and files that already exist, \
              and walks forward through a string that bounds the offset"
)]

use crate::build::session::{self, Session};
use crate::build::workspace::{PackageId, Rule, RuleKind, TargetId};
use crate::commands::arguments;
use crate::compiler::modules::{ModuleData, PerModule, Unit};
use crate::compiler::semantics::typed;
use crate::compiler::semantics::types::{ConstId, FnId, ModuleId, TyConId};
use crate::diagnostics::{Diagnostic, Diagnostics, FileId, Span};
use crate::parsing::lexical::Lexical;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Checks that type checking does not cover. Every check runs, every finding is
/// a warning, and nothing silences one; `REPO.buri`'s `lint` block may only ask
/// for them sooner or harder.
pub fn command_lint(args: &arguments::Args) -> i32 {
    let code = lint_all(args);
    if crate::profile::enabled() {
        eprintln!(
            "targets linted {}",
            LINTED.load(std::sync::atomic::Ordering::Relaxed)
        );
    }
    code
}

/// The targets this command analysed rather than answered from a lint record:
/// `targets linted` in a `BURI_PROFILE` report.
static LINTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn lint_all(args: &arguments::Args) -> i32 {
    let (mut session, diagnostics, regenerable) = match collect_findings(args) {
        Ok(v) => v,
        Err(code) => return code,
    };

    if args.flags.fix {
        let Fixes { applied, unwritten } = apply_fixes(&mut session, &diagnostics, regenerable);
        if applied > 0 {
            println!(
                "fixed {applied} finding{}",
                if applied == 1 { "" } else { "s" }
            );
        }
        if unwritten > 0 {
            eprintln!(
                "error: found {unwritten} fix{} but couldn't write {}",
                if unwritten == 1 { "" } else { "es" },
                if unwritten == 1 { "it" } else { "them" }
            );
        }
        if applied == 0 && unwritten == 0 {
            println!("nothing to fix");
        }
        let code = if applied > 0 {
            // Everything is computed again from the files on disk rather than
            // subtracted from what was just reported: an edit can uncover a
            // finding the first pass could not see, and a count arrived at by
            // arithmetic is one nobody can check.
            let (mut session, diagnostics, _) = match collect_findings(args) {
                Ok(v) => v,
                Err(code) => return code,
            };
            report_findings(&mut session, &diagnostics)
        } else {
            report_findings(&mut session, &diagnostics)
        };
        // A failed write exits `2`, as it does in `buri gen`: the findings are
        // still reported, but the run did not do what it was asked.
        return if unwritten > 0 { 2 } else { code };
    }

    report_findings(&mut session, &diagnostics)
}

/// What `--fix` did: findings it answered on disk, and findings it had an
/// answer for but could not write.
struct Fixes {
    applied: usize,
    unwritten: usize,
}

/// Opens the repository and runs every check, in the order a reader would.
fn collect_findings(args: &arguments::Args) -> Result<(Session, Diagnostics, Regenerable), i32> {
    let (mut session, targets, listing) =
        session::open_and_resolve_listed(&args.flags, &args.targets).map_err(i32::from)?;

    let (diagnostics, regenerable) =
        findings_and_regenerable(&mut session, &targets, &args.flags, Vec::new(), listing);
    Ok((session, diagnostics, regenerable))
}

/// Every check `buri lint` runs, over the targets given.
///
/// Public because the language server reports the same findings the command
/// does — an editor that showed only type errors would be showing half of what
/// the toolchain knows, and the half that is easier to notice at the terminal.
pub fn findings_for(
    session: &mut Session,
    targets: &[TargetId],
    flags: &arguments::Flags,
) -> Diagnostics {
    findings_reusing(session, targets, flags, Vec::new())
}

/// [`findings_for`], reading a target's analysis from `analyses` where the
/// caller already has one of the same unit [`analysis_of`] would load.
///
/// `buri test` has: a suite compiled on its own is analysed as exactly that
/// unit, with the standard library's bodies checked too, which changes nothing
/// a rule reports — every rule asks about the repository's own modules.
pub fn findings_reusing(
    session: &mut Session,
    targets: &[TargetId],
    flags: &arguments::Flags,
    analyses: Vec<(TargetId, crate::compiler::driver::Analysis)>,
) -> Diagnostics {
    let listing = std::rc::Rc::new(crate::build::sources::Listing::of(&session.root));
    findings_and_regenerable(session, targets, flags, analyses, listing).0
}

/// [`findings_reusing`], and the packages `--fix` regenerates a build file for.
/// `listing` is a walk of the repository.
fn findings_and_regenerable(
    session: &mut Session,
    targets: &[TargetId],
    flags: &arguments::Flags,
    analyses: Vec<(TargetId, crate::compiler::driver::Analysis)>,
    listing: std::rc::Rc<crate::build::sources::Listing>,
) -> (Diagnostics, Regenerable) {
    let store = super::lint_cache::Store::open(&session.root, flags, listing);
    let linting = Linting::before_build(session, targets, store).unwrap_or_else(|| {
        crate::build::generators::prepare(session, flags, &crate::build::sources::Overlay::new());
        Linting::start(session, targets, flags)
    });
    linting.finish(session, targets, analyses, None)
}

/// The lint records a run answers targets from, read before any target is
/// analysed, so that every target they can't answer is analysed in one
/// compilation rather than one each.
///
/// `buri build` reads them before it checks anything, and checks the targets
/// they can't answer in its own compilation ([`Linting::units`]).
pub struct Linting {
    store: super::lint_cache::Store,
    recalled: Vec<Option<super::lint_cache::Parts>>,
}

impl Linting {
    /// `None` where the catalogue would run generators the build doesn't,
    /// which waits for a build that holds.
    pub fn before_build(
        session: &mut Session,
        targets: &[TargetId],
        mut store: super::lint_cache::Store,
    ) -> Option<Linting> {
        (crate::build::generators::all_prepared(&session.workspace)
            || !needs_every_generator(session, targets, &store.listing()))
        .then(|| Linting::recall(session, targets, store))
    }

    fn start(session: &mut Session, targets: &[TargetId], flags: &arguments::Flags) -> Linting {
        let store = super::lint_cache::Store::open(
            &session.root,
            flags,
            std::rc::Rc::new(crate::build::sources::Listing::of(&session.root)),
        );
        Linting::recall(session, targets, store)
    }

    fn recall(
        session: &mut Session,
        targets: &[TargetId],
        mut store: super::lint_cache::Store,
    ) -> Linting {
        let recalled: Vec<_> = targets
            .iter()
            .map(|target| store.recall(session, *target))
            .collect();
        // A target no record answers is linted, so its files' parses keep
        // what the token rules read.
        session.parsed.lexical = recalled.iter().any(Option::is_none);
        Linting { store, recalled }
    }

    /// The units of the targets no record answers.
    pub fn units(&self, targets: &[TargetId]) -> Vec<Unit> {
        targets
            .iter()
            .zip(&self.recalled)
            .filter(|(_, parts)| parts.is_none())
            .map(|(target, _)| unit(*target))
            .collect()
    }

    /// Every check over `targets`, reading a target's analysis from
    /// `analyses`, or from `shared`, a compilation of [`Linting::units`], where
    /// either has it.
    pub fn finish(
        self,
        session: &mut Session,
        targets: &[TargetId],
        mut analyses: Vec<(TargetId, crate::compiler::driver::Analysis)>,
        shared: Option<crate::compiler::driver::Shared>,
    ) -> (Diagnostics, Regenerable) {
        let Linting {
            mut store,
            recalled,
        } = self;
        let unanswered: Vec<TargetId> = targets
            .iter()
            .zip(&recalled)
            .filter(|(target, parts)| {
                parts.is_none() && !analyses.iter().any(|(t, _)| t == *target)
            })
            .map(|(target, _)| *target)
            .collect();
        let shared = match shared {
            Some(shared) => Some(Shared::over(shared)),
            None => Shared::of(session, &unanswered),
        };
        let mut diagnostics = Diagnostics::new();
        let mut packages = Packages::listed(store.listing());
        let mut spoken = Spoken::default();
        let mut regenerable = Regenerable::default();
        for (target, recalled) in targets.iter().zip(recalled) {
            let before = diagnostics.items.len();
            if let Some(parts) = recalled {
                store.reused(session, *target);
                replay(session, *target, parts, &mut packages, &mut diagnostics);
                regenerable.note(session, *target, &diagnostics, before);
                continue;
            }
            let alone;
            let part = match analyses.iter().position(|(t, _)| t == target) {
                Some(i) => {
                    alone = analyses.swap_remove(i).1;
                    Part::whole(&alone)
                }
                None => match shared.as_ref().and_then(|shared| shared.part(*target)) {
                    Some(part) => part,
                    None => {
                        alone = analysis_of(session, *target);
                        Part::whole(&alone)
                    }
                },
            };
            LINTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let marks = one_target(
                session,
                *target,
                &part,
                &mut packages,
                &mut spoken,
                &mut diagnostics,
            );
            let closure = part.reads(&session.workspace);
            store.remember(session, *target, &closure, &marks.parts(&diagnostics));
            regenerable.note(session, *target, &diagnostics, before);
        }
        store.flush(session);
        check_cycles(session, None, &mut diagnostics);

        keep_what_the_repository_runs(session, &mut diagnostics);
        promote(session, &mut diagnostics);
        diagnostics.sort(&session.map);
        (diagnostics, regenerable)
    }
}

/// The packages whose build file answers a finding of theirs (`REGENERABLE`).
#[derive(Default)]
pub struct Regenerable(BTreeSet<PackageId>);

impl Regenerable {
    /// A regenerable finding is about the package its file is in: a source's
    /// import, or the build file itself. A dependency's import can surface in
    /// a dependent's pass, so the file says whose it is.
    fn note(
        &mut self,
        session: &Session,
        target: TargetId,
        diagnostics: &Diagnostics,
        from: usize,
    ) {
        let added = diagnostics.items.get(from..).unwrap_or_default();
        self.0.extend(
            added
                .iter()
                .filter(|d| d.code.as_deref().is_some_and(|c| REGENERABLE.contains(&c)))
                .map(|d| {
                    session
                        .workspace
                        .package_of_file(session.map.name(d.span.file))
                        .unwrap_or(target.package)
                }),
        );
    }
}

/// A recalled target's findings, put back in the order they were found in,
/// with the package rules asked afresh.
///
/// Through `push` rather than by concatenation, so that the deduplication a
/// cold run applied — one error in a shared module, reported by every target
/// whose closure holds it — applies here to the same effect.
fn replay(
    session: &Session,
    target: TargetId,
    parts: super::lint_cache::Parts,
    packages: &mut Packages,
    diagnostics: &mut Diagnostics,
) {
    diagnostics.extend(parts.analysis);
    packages.ask(session, target.package, diagnostics);
    diagnostics.extend(parts.target);
}

/// The same rules over one target, with its analysis already in hand.
///
/// The dependency and hygiene rules are read off a `driver::analyze` of the
/// target's closure, and a caller that has just run one — the language server
/// has, for the diagnostics it reports from the same pass — would otherwise pay
/// for the closure a second time.
///
/// The batch form above is not written in terms of this one, and that is the
/// point of having both: the package rules are asked once per *package*, so a
/// loop over targets would ask twice for a package holding a library and a
/// binary, and `buri lint` would print each of their findings twice.
pub fn findings_for_target(
    session: &Session,
    target: TargetId,
    analysis: &crate::compiler::driver::Analysis,
) -> Diagnostics {
    findings_in(session, target, &Part::whole(analysis))
}

/// [`findings_for_target`] over a target's share of an analysis.
fn findings_in(session: &Session, target: TargetId, part: &Part<'_>) -> Diagnostics {
    let mut diagnostics = Diagnostics::new();
    let _ = one_target(
        session,
        target,
        part,
        &mut Packages::default(),
        &mut Spoken::default(),
        &mut diagnostics,
    );
    check_cycles(session, None, &mut diagnostics);

    keep_what_the_repository_runs(session, &mut diagnostics);
    promote(session, &mut diagnostics);
    diagnostics.sort(&session.map);
    diagnostics
}

/// What one target's own analysis reports, what [`findings_for_target`] adds
/// to it, and the files the analysis read
/// ([`crate::build::sources::closure_of`]).
pub struct Report {
    pub target: TargetId,
    pub analysis: Vec<Diagnostic>,
    /// `None` where the caller did not ask for the rules.
    pub findings: Option<Diagnostics>,
    pub closure: Vec<PathBuf>,
}

/// [`Report`]s for several targets, analysed as one compilation where that
/// gives each the answer its own analysis would ([`Shared`]).
///
/// The language server's workspace sweep. `stop` is asked between targets, and
/// the targets after one it says yes to are left out.
pub fn reports(
    session: &mut Session,
    targets: &[TargetId],
    rules: bool,
    stop: impl Fn() -> bool,
) -> Vec<Report> {
    let mut shared = None;
    let mut out = Vec::new();
    for target in targets {
        if stop() {
            break;
        }
        // Compiled at the first target rather than before it, so a sweep
        // stopped before it started costs nothing.
        let shared = &*shared.get_or_insert_with(|| Shared::of(session, targets));
        let alone;
        let part = match shared.as_ref().and_then(|shared| shared.part(*target)) {
            Some(part) => part,
            None => {
                alone = analysis_of(session, *target);
                Part::whole(&alone)
            }
        };
        out.push(Report {
            target: *target,
            analysis: part.reported().to_vec(),
            findings: rules.then(|| findings_in(session, *target, &part)),
            closure: part.closure(&session.workspace),
        });
    }
    out
}

/// The whole front end over one target's closure, as the rules below ask about
/// it: no output, and the tests included.
///
/// The standard library's own bodies are not checked
/// (`driver::analyze_program`). Every rule below asks about a file the
/// repository wrote — the report names a line a person can open — so a body
/// that ships inside this binary was never going to appear in one. The
/// language server's lint pass rides the same analysis, which is what keeps
/// the two reports the same set.
pub fn analysis_of(session: &mut Session, target: TargetId) -> crate::compiler::driver::Analysis {
    crate::compiler::driver::analyze_program(
        Some(&session.workspace),
        &mut session.map,
        &mut session.parsed,
        &unit(target),
    )
}

/// One target as lint compiles it, tests included. A lint is not a build, so
/// it does not refuse a program for an output it was not asked about. See
/// `Unit::platform`.
fn unit(target: TargetId) -> Unit {
    Unit {
        target: Some(target),
        platform: None,
        entry: None,
        with_tests: true,
    }
}

/// One target's share of an analysis: the modules its own compilation would
/// hold, and what that compilation would have reported.
///
/// An analysis of one target is all of it. One of several ([`Shared`]) holds
/// every target's closure, and a rule asking about one target must not read
/// another's: a binary's own compilation does not hold its library's test
/// sources, and a dependent's code is not a use of its dependency's types as
/// far as the dependency's own pass can see.
pub(crate) struct Part<'a> {
    whole: &'a crate::compiler::driver::Analysis,
    /// By module index; `None` where the analysis is this target's alone.
    holds: Option<&'a PerModule<bool>>,
    reported: &'a [Diagnostic],
    generated_rules: &'a [TargetId],
    index: std::rc::Rc<Index>,
}

/// Where each package's modules and each module's bodies are in an analysis,
/// so that a target's rules read its own package rather than walking
/// everything the analysis loaded, once per rule.
struct Index {
    /// In load order.
    by_package: std::collections::BTreeMap<PackageId, Vec<ModuleId>>,
    /// By module, in id order.
    bodies: std::collections::BTreeMap<ModuleId, Vec<FnId>>,
    /// Every function, body or not, by module, in id order.
    fns: std::collections::BTreeMap<ModuleId, Vec<FnId>>,
    /// Every type, by the module declaring it, in id order.
    tycons: std::collections::BTreeMap<ModuleId, Vec<TyConId>>,
    /// Every test, by module, as its place in `checked.tests`, in order.
    tests: std::collections::BTreeMap<ModuleId, Vec<usize>>,
    /// The types some `derive` reads every field of. Every target of the
    /// analysis asks the same question, so it is answered once.
    derived: BTreeSet<TyConId>,
    /// Each module-level constant, under every package whose types its value
    /// builds, matches, reads or holds, in id order: the only constants
    /// whose [`Census`] can say anything about that package's types. Worked
    /// out at the first [`Census`] that asks.
    consts: std::cell::OnceCell<std::collections::BTreeMap<PackageId, Vec<ConstId>>>,
}

impl Index {
    fn of(analysis: &crate::compiler::driver::Analysis) -> Index {
        use std::collections::BTreeMap;
        let mut by_package: BTreeMap<PackageId, Vec<ModuleId>> = BTreeMap::new();
        for m in &analysis.loaded.modules {
            if let Some(pkg) = m.pkg {
                by_package.entry(pkg).or_default().push(m.id);
            }
        }
        let tables = &analysis.checked.tables;
        let mut bodies: BTreeMap<ModuleId, Vec<FnId>> = BTreeMap::new();
        for (fid, _) in &analysis.checked.bodies {
            bodies
                .entry(tables.fn_info(fid).module)
                .or_default()
                .push(fid);
        }
        let mut fns: BTreeMap<ModuleId, Vec<FnId>> = BTreeMap::new();
        for (fid, f) in tables.fns.entries() {
            fns.entry(f.module).or_default().push(fid);
        }
        let mut tycons: BTreeMap<ModuleId, Vec<TyConId>> = BTreeMap::new();
        for (id, con) in tables.tycons.entries() {
            tycons.entry(con.module).or_default().push(id);
        }
        let mut tests: BTreeMap<ModuleId, Vec<usize>> = BTreeMap::new();
        for (i, case) in analysis.checked.tests.iter().enumerate() {
            tests.entry(case.module).or_default().push(i);
        }
        let mut derived = BTreeSet::new();
        for ((_, con), imp) in &tables.impls {
            if imp.is_derived() {
                derived.insert(*con);
            }
        }
        Index {
            by_package,
            bodies,
            fns,
            tycons,
            tests,
            derived,
            consts: std::cell::OnceCell::new(),
        }
    }

    /// The constants whose value says something about `package`'s types.
    fn consts_about(
        &self,
        analysis: &crate::compiler::driver::Analysis,
        package: PackageId,
    ) -> &[ConstId] {
        let by_package = self.consts.get_or_init(|| {
            let mut by_package: std::collections::BTreeMap<PackageId, Vec<ConstId>> =
                std::collections::BTreeMap::new();
            let tables = &analysis.checked.tables;
            for (id, value) in analysis.checked.consts_as_written() {
                let mut census = Census::default();
                census.walk(value);
                let packages: BTreeSet<PackageId> = census
                    .touched()
                    .filter_map(|con| analysis.loaded.modules.owner(tables.tycon(con).module)?.pkg)
                    .collect();
                for package in packages {
                    by_package.entry(package).or_default().push(id);
                }
            }
            by_package
        });
        by_package.get(&package).map_or(&[], Vec::as_slice)
    }
}

impl std::ops::Deref for Part<'_> {
    type Target = crate::compiler::driver::Analysis;

    fn deref(&self) -> &crate::compiler::driver::Analysis {
        self.whole
    }
}

impl<'a> Part<'a> {
    fn whole(analysis: &'a crate::compiler::driver::Analysis) -> Part<'a> {
        Part {
            whole: analysis,
            holds: None,
            reported: &analysis.diagnostics.items,
            generated_rules: &analysis.loaded.generated_rules,
            index: std::rc::Rc::new(Index::of(analysis)),
        }
    }

    /// The modules of `own` this target's own compilation holds, in load order.
    fn package_modules(&self, own: PackageId) -> Vec<&'a ModuleData> {
        let whole = self.whole;
        self.index
            .by_package
            .get(&own)
            .into_iter()
            .flatten()
            .filter(|m| self.holds(**m))
            .map(|m| whole.loaded.module(*m))
            .collect()
    }

    /// The checked bodies declared in `modules`, in id order.
    fn bodies_of(
        &self,
        modules: &BTreeSet<ModuleId>,
    ) -> Vec<(FnId, &'a std::sync::Arc<typed::Body>)> {
        let whole = self.whole;
        let mut fids: Vec<FnId> = modules
            .iter()
            .flat_map(|m| self.index.bodies.get(m).into_iter().flatten().copied())
            .collect();
        fids.sort_unstable();
        fids.into_iter()
            .filter_map(|f| whole.checked.body_as_written(f).map(|b| (f, b)))
            .collect()
    }

    fn holds(&self, module: ModuleId) -> bool {
        self.holds.is_none_or(|holds| *holds.get(module))
    }

    /// Every function declared in `modules`, body or not, in id order.
    fn fns_of(&self, modules: &BTreeSet<ModuleId>) -> Vec<FnId> {
        Self::in_id_order(modules, &self.index.fns)
    }

    /// Every type declared in `modules`, in id order.
    fn tycons_of(&self, modules: &BTreeSet<ModuleId>) -> Vec<TyConId> {
        Self::in_id_order(modules, &self.index.tycons)
    }

    /// The tests declared in `modules`, in the order the analysis lists them.
    fn tests_of(
        &self,
        modules: &BTreeSet<ModuleId>,
    ) -> Vec<&'a crate::compiler::semantics::resolve::TestCase> {
        let whole = self.whole;
        Self::in_id_order(modules, &self.index.tests)
            .into_iter()
            .filter_map(|i| whole.checked.tests.get(i))
            .collect()
    }

    fn in_id_order<T: Copy + Ord>(
        modules: &BTreeSet<ModuleId>,
        by_module: &std::collections::BTreeMap<ModuleId, Vec<T>>,
    ) -> Vec<T> {
        let mut ids: Vec<T> = modules
            .iter()
            .flat_map(|m| by_module.get(m).into_iter().flatten().copied())
            .collect();
        ids.sort_unstable();
        ids
    }

    /// The modules this target's own compilation holds, in load order.
    fn modules(&self) -> impl Iterator<Item = &'a ModuleData> + '_ {
        let whole = self.whole;
        whole
            .loaded
            .modules
            .iter()
            .filter(move |m| self.holds(m.id))
    }

    /// What this target's own compilation reported, in the order it sorts in.
    fn reported(&self) -> &'a [Diagnostic] {
        self.reported
    }

    /// The files this target's own compilation read
    /// ([`crate::build::sources::closure_of`]).
    fn closure(&self, workspace: &crate::build::workspace::Workspace) -> Vec<PathBuf> {
        crate::build::sources::closure_over(workspace, self.generated_rules, self.modules())
    }

    /// The files of [`Part::closure`], in no order and perhaps repeated: what
    /// a lint record keeps, which numbers and sorts them itself.
    fn reads(&self, workspace: &crate::build::workspace::Workspace) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for rule in self.generated_rules {
            files.extend(
                crate::build::generators::worked_out_from(workspace, *rule)
                    .iter()
                    .cloned(),
            );
        }
        for module in self.modules() {
            match &module.disk {
                Some(disk) => files.push(disk.clone()),
                None => {
                    if let Some(owner) = workspace.generated.owner(&module.path) {
                        files.extend(
                            crate::build::generators::worked_out_from(workspace, owner)
                                .iter()
                                .cloned(),
                        );
                    }
                }
            }
        }
        files
    }
}

/// Several targets analysed as one compilation, and what each one's own
/// compilation would have held.
///
/// A library twenty targets depend on is loaded and checked once here rather
/// than once per dependent, which made `buri lint` quadratic in the depth of
/// a repository's dependency graph.
///
/// **The answer has to be the one each target's own analysis gives**, so this
/// is used only where that holds, and [`Shared::of`] declines anywhere else,
/// leaving each target to [`analysis_of`]:
///
/// - **Checking a module does not depend on what else is loaded.** A name
///   resolves through the module's imports, and a method through its
///   receiver's type, whose `impl`s can only be in the type's own module
///   (`impl-outside-type-module`), so in the compilation of anything that can
///   name the type.
/// - **Loading reported nothing but parse errors.** A parse error is a fact
///   about one file. Everything else the loader says can depend on the order
///   modules were reached in, is said once per compilation
///   (a generator's diagnostics), or sits in a build file several targets
///   share.
/// - **Every module was loaded in the role each target would load it in.** The
///   role is decided where a module is first reached, and the import rules
///   read it, so a test source that something also imports could come out
///   differently.
/// - **Every diagnostic lands in a module's file**, which is how it is handed
///   to the targets whose closure holds that module.
/// - **Each binary's entries are its own.** The checker decides which
///   functions may build a context per entry module, so several binaries share
///   one compilation.
struct Shared {
    shared: crate::compiler::driver::Shared,
    index: std::rc::Rc<Index>,
}

impl Shared {
    fn of(session: &mut Session, targets: &[TargetId]) -> Option<Shared> {
        let units: Vec<Unit> = targets.iter().map(|t| unit(*t)).collect();
        crate::compiler::driver::shared(
            &session.workspace,
            &mut session.map,
            &mut session.parsed,
            &units,
            crate::compiler::driver::Checking::Repository,
        )
        .map(Shared::over)
    }

    fn over(shared: crate::compiler::driver::Shared) -> Shared {
        let index = std::rc::Rc::new(Index::of(&shared.analysis));
        Shared { shared, index }
    }

    fn part(&self, target: TargetId) -> Option<Part<'_>> {
        let share = self.shared.shares.get(&(target, true))?;
        Some(Part {
            whole: &self.shared.analysis,
            holds: Some(&share.holds),
            reported: &share.reported,
            generated_rules: &share.generated_rules,
            index: std::rc::Rc::clone(&self.index),
        })
    }
}

/// Where `dead-code` has spoken so far in a report, which
/// [`check_unused_declarations`] stays quiet about.
///
/// Kept as the report grows rather than read off it per target, because
/// reading the whole report once per target is quadratic in the number of
/// targets.
#[derive(Default)]
struct Spoken {
    /// How much of the report `spans` has read.
    read: usize,
    spans: BTreeSet<(u32, u32, u32)>,
}

impl Spoken {
    fn catch_up(&mut self, diagnostics: &Diagnostics) {
        let fresh = diagnostics.items.get(self.read..).unwrap_or_default();
        self.spans.extend(fresh.iter().filter_map(dead_code_at));
        self.read = diagnostics.items.len();
    }

    /// Whether `dead-code` has spoken at a span, counting what the report has
    /// gained since the last [`Spoken::catch_up`].
    fn with(&self, diagnostics: &Diagnostics) -> impl Fn(&(u32, u32, u32)) -> bool + '_ {
        let fresh: BTreeSet<(u32, u32, u32)> = diagnostics
            .items
            .get(self.read..)
            .unwrap_or_default()
            .iter()
            .filter_map(dead_code_at)
            .collect();
        move |at| self.spans.contains(at) || fresh.contains(at)
    }
}

fn dead_code_at(d: &Diagnostic) -> Option<(u32, u32, u32)> {
    (d.code.as_deref() == Some("dead-code")).then_some((d.span.file.0, d.span.start, d.span.end))
}

/// Where in the report one target's three kinds of finding ended up.
///
/// Positions rather than three sinks of their own, because the report
/// deduplicates: an error in a module two targets share is reported once, and
/// slicing what one pass actually added is the only way to write down the same
/// thing it added.
struct Marks {
    start: usize,
    analysis_end: usize,
    package_end: usize,
}

impl Marks {
    fn parts(&self, diagnostics: &Diagnostics) -> super::lint_cache::Parts {
        let cut =
            |from: usize, to: usize| diagnostics.items.get(from..to).unwrap_or_default().to_vec();
        super::lint_cache::Parts {
            analysis: cut(self.start, self.analysis_end),
            target: cut(self.package_end, diagnostics.items.len()),
        }
    }
}

/// Every rule that is about one target, in the order they are asked.
fn one_target(
    session: &Session,
    target: TargetId,
    analysis: &Part<'_>,
    packages: &mut Packages,
    spoken: &mut Spoken,
    diagnostics: &mut Diagnostics,
) -> Marks {
    spoken.catch_up(diagnostics);
    let start = diagnostics.items.len();
    // What the analysis found is part of the report, and it never displaces the
    // rest of it: a target that does not type check is still a target with an
    // import nothing uses, and the two are found by different questions.
    diagnostics.extend(analysis.reported().iter().cloned());
    let analysis_end = diagnostics.items.len();
    packages.ask(session, target.package, diagnostics);
    let package_end = diagnostics.items.len();
    // `lint` is not building, so it checks a binary against the platforms
    // its own `outputs` name, and a library against the question TAGS.md
    // asks at the target: can it be built at all?
    crate::build::actions::check_visibility(session, target, diagnostics);
    crate::build::actions::check_tags(session, target, diagnostics);
    check_target_platforms(session, target, diagnostics);
    check_hygiene(session, target, analysis, spoken, diagnostics);
    Marks {
        start,
        analysis_end,
        package_end,
    }
}

/// The build graph's own errors over `targets`: a file no rule lists or two
/// rules list, a dependency named twice or naming its own package, and a cycle
/// among the targets they reach. `buri build` and `buri test` stop on these
/// before compiling anything; `buri lint` reports them with its findings.
///
/// `listing` is the repository's, when the caller holds one, to read each
/// package's files from rather than walking its directories.
pub fn graph_errors(
    session: &Session,
    targets: &[TargetId],
    listing: Option<&crate::build::sources::Listing>,
) -> Diagnostics {
    let mut diagnostics = Diagnostics::new();
    // A file only a check elsewhere reads looks unlisted until every
    // generator has run, and a build runs only its own. One that failed may
    // not have read all it would, such as the schema a broken input names.
    let ws = &session.workspace;
    let every_file = crate::build::generators::all_prepared(ws)
        && !ws.targets().into_iter().any(|t| ws.generated.failed(t));
    let packages: BTreeSet<PackageId> = targets.iter().map(|t| t.package).collect();
    for package in packages {
        let (sources, declared) = declared_sources(session, package);
        check_duplicate_sources(&sources, &mut diagnostics);
        report_unlisted(
            session,
            package,
            &declared,
            every_file,
            listing,
            &mut diagnostics,
        );
        check_listed_dependencies(session, package, &mut diagnostics);
    }
    let reached: BTreeSet<TargetId> = targets
        .iter()
        .flat_map(|t| session.workspace.shared_closure(*t).to_vec())
        .chain(targets.iter().copied())
        .collect();
    check_cycles(session, Some(&reached), &mut diagnostics);
    diagnostics.sort(&session.map);
    diagnostics
}

/// The packages whose rules a run has asked, and the repository's listing
/// they read their files from, when the run has one.
#[derive(Default)]
struct Packages {
    seen: BTreeSet<PackageId>,
    listing: Option<std::rc::Rc<crate::build::sources::Listing>>,
}

impl Packages {
    fn listed(listing: std::rc::Rc<crate::build::sources::Listing>) -> Packages {
        Packages {
            seen: BTreeSet::new(),
            listing: Some(listing),
        }
    }

    /// The package rules, the first time a target of `package` asks.
    fn ask(&mut self, session: &Session, package: PackageId, diagnostics: &mut Diagnostics) {
        if self.seen.insert(package) {
            package_rules(session, package, self.listing.as_deref(), diagnostics);
        }
    }
}

/// The rules asked once per package rather than once per target.
///
/// Never remembered between runs: `unused-source` reads the package's
/// directory, which no file in a closure stands for, and the walk costs less
/// than proving it has not moved would (buri-lang/buri#281).
fn package_rules(
    session: &Session,
    package: PackageId,
    listing: Option<&crate::build::sources::Listing>,
    diagnostics: &mut Diagnostics,
) {
    check_sources_declared(session, package, listing, diagnostics);
    check_listed_dependencies(session, package, diagnostics);
    check_test_suites(session, package, diagnostics);
}

/// `rules`: drops every finding from a rule this repository has turned off.
///
/// Here, on the way out, rather than at each of the twenty-odd emission sites:
/// a rule is a code, the report is the one place every code passes through,
/// and a check that had to remember to ask would be a check that could forget.
/// It is also what makes the answer the same in the editor and at the terminal
/// — [`findings_for_target`] is the language server's route and it comes
/// through here too — and what makes a record from the lint cache safe: a
/// record holds what the catalogue found, and what this repository listens to
/// is applied after it is read back, so no verdict can be stale with respect
/// to a rule that has since been turned off or back on.
///
/// Only codes the catalogue names. A type error riding along in the same
/// `Diagnostics` is not a lint finding and is nobody's to drop: `rules` says
/// which of *these* checks run, not which errors a build may ignore.
fn keep_what_the_repository_runs(session: &Session, diagnostics: &mut Diagnostics) {
    let rules = &session.workspace.repo.lint.rules;
    let before = diagnostics.items.len();
    diagnostics.items.retain(|d| match d.code.as_deref() {
        Some(code) => crate::documentation::lints::find(code).is_none() || rules.enabled(code),
        None => true,
    });
    crate::profile::work(
        crate::profile::Work::FindingsMadeForRulesOff,
        before - diagnostics.items.len(),
    );
}

/// The line a command prints when this repository is not running the whole
/// catalogue, and `None` when it is.
///
/// Printed by every command that reports findings, because the alternative is
/// a clean report that is clean for a reason nothing on the screen gives. The
/// smaller side is the one listed: with the default `ENABLED` that is the
/// rules that were turned off, and under `default: DISABLED` it is the ones
/// left running, because listing twenty-three names to say "two rules ran" is
/// a line nobody reads.
pub fn rules_note(session: &Session) -> Option<String> {
    let rules = &session.workspace.repo.lint.rules;
    if rules.nothing_turned_off() {
        return None;
    }
    let all = crate::documentation::lints::LINTS.len();
    let off = rules.disabled();
    if off.len() * 2 <= all {
        return Some(format!(
            "REPO.buri turns off {} of {all} lint rules: {}",
            off.len(),
            off.join(", ")
        ));
    }
    let on: Vec<&str> = crate::documentation::lints::LINTS
        .iter()
        .map(|l| l.code)
        .filter(|code| rules.enabled(code))
        .collect();
    Some(format!(
        "REPO.buri runs {} of {all} lint rules: {}",
        on.len(),
        on.join(", ")
    ))
}

/// `fail_on_finding`: every finding from the catalogue becomes an error.
///
/// It happens here rather than at each caller so that the editor squiggles the
/// same colour the terminal prints, and only for codes the catalogue names —
/// the analysis errors that ride along in the same `Diagnostics` are already
/// errors and are nobody's to promote.
fn promote(session: &Session, diagnostics: &mut Diagnostics) {
    if !session.workspace.repo.lint.fail_on_finding {
        return;
    }
    for d in &mut diagnostics.items {
        // Every page in the catalogue says `warning`, so a known code is one
        // this raises.
        if d.code
            .as_deref()
            .is_some_and(|c| crate::documentation::lints::find(c).is_some())
        {
            d.severity = crate::diagnostics::Severity::Error;
        }
    }
}

/// Prints every finding, and answers with the exit code.
///
/// Any finding at all is a nonzero exit. Severity does not gate it: running the
/// linter is itself the request to be told, and a report that exits zero is one
/// no script can act on. Whether a finding blocks `buri build` or `buri test` is
/// a different question, and the repository answers it in `REPO.buri`'s `lint`
/// block rather than here.
fn report_findings(session: &mut Session, diagnostics: &Diagnostics) -> i32 {
    for d in &diagnostics.items {
        session.emit(d);
    }
    // Before the count rather than after it: "no findings" under a repository
    // that turned rules off is a sentence about a smaller catalogue, and the
    // line that says which one has to be read first for the count to mean
    // anything.
    if let Some(note) = rules_note(session) {
        println!("{note}");
    }
    if diagnostics.items.is_empty() {
        println!("no findings");
        return 0;
    }
    1
}

/// The three findings whose answer is a build file that describes the code.
///
/// These are never byte-edited. `buri gen` already writes exactly this file,
/// preserving `tags`, `visibility`, `outputs` and comments, so calling it is
/// the only way `lint --fix` and `gen` cannot end up disagreeing about what a
/// package's `BUILD.buri` should say.
const REGENERABLE: &[&str] = &["missing-dependency", "unused-source", "duplicate-source"];

fn regenerate_build_files(session: &mut Session, packages: Regenerable) -> Fixes {
    let mut fixed = Fixes {
        applied: 0,
        unwritten: 0,
    };
    for package in packages.0 {
        match crate::build::regenerate::regenerate(session, package) {
            Ok(Some(update)) => {
                let path = session.workspace.package(package).build_path.clone();
                if let Err(err) = std::fs::write(&path, &update.text) {
                    eprintln!("error: writing {}: {err}", path.display());
                    fixed.unwritten += 1;
                    continue;
                }
                println!(
                    "updated {}",
                    session.workspace.file_in(package, "BUILD.buri")
                );
                for line in &update.summary {
                    println!("  {line}");
                }
                fixed.applied += 1;
            }
            Ok(None) => {}
            Err(d) => session.emit(&d),
        }
    }
    fixed
}

/// Applies every finding that carries a byte edit, and returns how many
/// **findings** were answered, and how many had an answer that could not be
/// written.
///
/// Findings and not edits, which used to be the same number and is not any
/// more: `unused-context` deletes a parameter and the argument at every call
/// site, so one finding is one edit plus one per caller. Counting the edits
/// made `--fix` announce more findings than the report above it had listed.
///
/// Per file, descending by offset so earlier edits keep their offsets, and
/// **refusing the whole file** on any overlap rather than guessing which of two
/// answers was meant. The result is run through `formatting::source`, which returns
/// `None` for anything that does not parse — the same guard the formatter uses
/// on itself — and a file that fails it is left exactly as it was.
fn apply_fixes(
    session: &mut Session,
    diagnostics: &Diagnostics,
    regenerable: Regenerable,
) -> Fixes {
    use std::collections::BTreeMap;
    // The finding each edit came from, so that a file written out can say which
    // findings it answered rather than how many byte ranges it moved.
    let mut by_file: BTreeMap<u32, (Vec<crate::diagnostics::Edit>, BTreeSet<usize>)> =
        BTreeMap::new();
    for (i, d) in diagnostics.items.iter().enumerate() {
        for e in &d.edits {
            let row = by_file.entry(e.at.file.0).or_default();
            // Two findings answered by one edit is one edit, not an overlap.
            // `unused-context-bound` is where that happens: a bound list is one
            // piece of text with shared separators, so removing two of its
            // elements is a single rewrite, and each of the findings about
            // that parameter carries it. Applying it once answers both, and
            // the count below says two because two findings went away.
            if !row
                .0
                .iter()
                .any(|had| had.at == e.at && had.replacement == e.replacement)
            {
                row.0.push(e.clone());
            }
            row.1.insert(i);
        }
    }

    let mut answered: BTreeSet<usize> = BTreeSet::new();
    let mut unanswered: BTreeSet<usize> = BTreeSet::new();
    let regenerated = regenerate_build_files(session, regenerable);
    for (file, (edits, findings)) in by_file {
        let id = crate::diagnostics::FileId(file);
        // Sorting, overlap, bounds and character boundaries are all settled
        // here, once, so that the application below cannot fail.
        let edits = match crate::diagnostics::EditSet::new(id, session.map.text(id), edits) {
            Ok(set) => set,
            Err(why) => {
                eprintln!(
                    "warning: {} has {why}, so none were applied",
                    session.map.name(id)
                );
                continue;
            }
        };

        let text = edits.apply(session.map.text(id));
        // Parsed, not formatted. The guard a rewriting tool owes its user is
        // "what I wrote is still a program", and that is what parsing answers.
        // Running the result through the formatter would answer it too, and
        // would also reformat everything the fix did not touch — which turns
        // one deliberate edit into a diff nobody asked for.
        if !crate::parsing::parser::parse(&text, id).errors.is_empty() {
            eprintln!(
                "warning: fixing {} would not parse, so it was left alone",
                session.map.name(id)
            );
            continue;
        }
        let path = session.map.get(id).abs_path.clone();
        if let Err(err) = std::fs::write(&path, &text) {
            eprintln!("error: writing {}: {err}", path.display());
            unanswered.extend(findings);
            continue;
        }
        answered.extend(findings);
    }
    Fixes {
        applied: regenerated.applied + answered.len(),
        unwritten: regenerated.unwritten + unanswered.difference(&answered).count(),
    }
}

/// `unsatisfiable-target`. A target whose closure admits no platform at all is
/// reported at the target itself, before any binary asks for it: otherwise the
/// mistake surfaces as a confusing failure in whichever binary happens to reach
/// it first. A target that merely refuses one platform is `platform-violation`,
/// reported by `actions::check_platform` below.
fn check_target_platforms(session: &Session, target: TargetId, diagnostics: &mut Diagnostics) {
    let allowed = session.workspace.platforms(target);
    if allowed.is_empty() {
        let label = session.workspace.label(target);
        let span = session
            .workspace
            .tags(target)
            .first()
            .map(|t| t.span)
            .unwrap_or(Span::point(
                session.workspace.package(target.package).build_file_id,
                0,
            ));
        diagnostics
            .push(Diagnostic::templated("unsatisfiable-target", span).with_bind("target", label));
        return;
    }
    let Rule::Binary(bin) = session.workspace.rule(target) else {
        return;
    };
    for output in &bin.outputs {
        let p = output.output_platform();
        if !allowed.contains(&p) {
            crate::build::actions::check_platform(session, target, &p, diagnostics);
        }
    }
}

/// `empty-test-suite`. A `test` block that declares no sources is a claim that
/// something is tested, backed by nothing — and it reads as coverage in every
/// tool that walks the build graph. Writing the block is the deliberate act, so
/// the empty one is a leftover rather than a decision.
fn check_test_suites(session: &Session, package: PackageId, diagnostics: &mut Diagnostics) {
    let p = session.workspace.package(package);
    let mut report = |suite: Option<&crate::build::buildfile::TestSuite>, rule: &str| {
        let Some(suite) = suite else { return };
        if !suite.sources.is_empty() {
            return;
        }
        diagnostics
            .push(Diagnostic::templated("empty-test-suite", suite.span).with_bind("rule", rule));
    };
    if let Some(l) = p.build.library() {
        report(l.test.as_ref(), "library");
    }
    if let Some(b) = p.build.binary() {
        report(b.test.as_ref(), "binary");
    }
}

/// `redundant-dependency`: an entry in `dependencies` that names the package
/// itself, or names a package a second time. Neither adds an edge, so the
/// graph is the same with the entry gone.
fn check_listed_dependencies(session: &Session, package: PackageId, diagnostics: &mut Diagnostics) {
    let own = session.workspace.package(package).label();
    for target in session.workspace.targets_of(package) {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for dep in session.workspace.declared_deps(target) {
            let fault = if dep.value == own {
                "depends on itself".to_string()
            } else if seen.insert(&dep.value) {
                continue;
            } else {
                format!("lists {} more than once", dep.value)
            };
            diagnostics.push(
                Diagnostic::templated("redundant-dependency", dep.span)
                    .with_bind("target", own.as_str())
                    .with_bind("fault", fault),
            );
        }
    }
}

/// `unused-source` and `duplicate-source`: every `.buri` file in a package
/// must appear in exactly one rule. A file that appears in none belongs to no
/// library and no binary, so nothing ever builds it.
fn check_sources_declared(
    session: &Session,
    package: PackageId,
    listing: Option<&crate::build::sources::Listing>,
    diagnostics: &mut Diagnostics,
) {
    let (sources, declared) = declared_sources(session, package);
    check_duplicate_sources(&sources, diagnostics);
    report_unlisted(session, package, &declared, true, listing, diagnostics);
}

/// `duplicate-source`: a file listed more than once in a `sources`, at each
/// extra listing, pointing back at the first. A generator's input is read as
/// text rather than built, whatever it wears: two generators may read one
/// file, and a module may be handed to one as well.
fn check_duplicate_sources(sources: &[(String, Span)], diagnostics: &mut Diagnostics) {
    for (i, (name, span)) in sources.iter().enumerate() {
        if let Some((_, first_span)) = sources.iter().take(i).find(|(first, _)| first == name) {
            diagnostics.push(
                Diagnostic::templated("duplicate-source", *span)
                    .with_bind("source", name.as_str())
                    .with_secondary_span(*first_span, "first listed here"),
            );
        }
    }
}

/// Every file a rule of the package lists, with where it is listed: the
/// files its `sources` lists name, and then those together with its
/// generators' inputs.
/// Files, each with where it is listed.
type Listed = Vec<(String, Span)>;

fn declared_sources(session: &Session, package: PackageId) -> (Listed, Listed) {
    let p = session.workspace.package(package);
    let mut sources: Vec<(String, Span)> = Vec::new();
    let mut inputs: Vec<(String, Span)> = Vec::new();
    let push = |list: &[crate::build::buildfile::Spanned<String>],
                out: &mut Vec<(String, Span)>| {
        for x in list {
            out.push((x.value.clone(), x.span));
        }
    };
    if let Some(lib) = p.build.library() {
        push(&lib.sources, &mut sources);
        // A generator's input is declared by the entry that hands it over.
        // Without this every one of them is a file no rule lists.
        for g in &lib.generators {
            push(&g.inputs, &mut inputs);
        }
        if let Some(t) = &lib.test {
            push(&t.sources, &mut sources);
        }
        if let Some(t) = &lib.testing {
            push(&t.sources, &mut sources);
        }
    }
    if let Some(bin) = p.build.binary() {
        push(&bin.sources, &mut sources);
        for g in &bin.generators {
            push(&g.inputs, &mut inputs);
        }
        if let Some(t) = &bin.test {
            push(&t.sources, &mut sources);
        }
    }
    if let Some(tool) = p.build.tool() {
        push(&tool.sources, &mut sources);
        if let Some(t) = &tool.test {
            push(&t.sources, &mut sources);
        }
    }
    let declared = sources.iter().cloned().chain(inputs).collect();
    (sources, declared)
}

/// The files of a package no rule lists, which `unused-source` reports: a
/// `.buri` file, or a file wearing an extension one of the package's
/// generators reads that is neither an input nor a schema a check read.
fn unlisted_files(
    session: &Session,
    package: PackageId,
    declared: &[(String, Span)],
    listing: Option<&crate::build::sources::Listing>,
) -> Vec<String> {
    let p = session.workspace.package(package);
    let mut on_disk = unclaimed(p, declared, package_files(session, package, listing));
    if on_disk.is_empty() {
        return on_disk;
    }
    // A schema an input is checked against is read by the build, so it
    // belongs to whichever rule lists that input.
    let schemas: BTreeSet<String> = session
        .workspace
        .targets()
        .into_iter()
        .filter_map(|t| session.workspace.generated.outcome(t))
        .flat_map(|o| o.reads)
        .collect();
    on_disk.retain(|rel| !schemas.contains(&session.workspace.rel_of(&p.dir.join(rel))));
    on_disk
}

/// The files of [`package_files`] no rule lists, before asking whether a
/// check elsewhere reads one.
fn unclaimed(
    p: &crate::build::workspace::Package,
    declared: &[(String, Span)],
    mut on_disk: Vec<String>,
) -> Vec<String> {
    // The entry points are named by the rule kind rather than listed, so one
    // is claimed only where its rule is: a `main.buri` beside only a library
    // is a file nothing builds. A `testing/` directory without its block is
    // `undeclared-testing-surface`'s to report, whatever it holds.
    let testing_block = p.build.library().is_some_and(|l| l.testing.is_some());
    let mut known: BTreeSet<String> = declared.iter().map(|(n, _)| n.clone()).collect();
    for (name, here) in [
        ("lib.buri", p.has_library()),
        ("main.buri", p.has_binary()),
        ("tool.buri", p.has_tool()),
        ("testing/lib.buri", testing_block),
    ] {
        if here {
            known.insert(name.into());
        }
    }
    on_disk.retain(|rel| !known.contains(rel) && (testing_block || !rel.starts_with("testing/")));
    on_disk
}

/// Every file in a package `unused-source` could report, package-relative and
/// sorted: from `listed`, the repository's listing, where it holds them all,
/// and otherwise from one walk of the package's directory, which `listed`
/// keeps.
///
/// The listing holds every `.buri` and `.proto`, so a package whose generators
/// read another extension is walked, and so is one holding a directory the
/// listing skipped, such as `node_modules`.
fn package_files(
    session: &Session,
    package: PackageId,
    listed: Option<&crate::build::sources::Listing>,
) -> Vec<String> {
    let p = session.workspace.package(package);
    let extensions = generator_extensions(session, package);
    match listed {
        Some(listed)
            if extensions.is_empty() && !listed.skipped.iter().any(|s| s.starts_with(&p.dir)) =>
        {
            listed_files(session, p, listed)
        }
        Some(listed) => (listed.walked.borrow_mut().entry(p.dir.clone()))
            .or_insert_with(|| listing(&p.dir, &extensions))
            .clone(),
        None => listing(&p.dir, &extensions),
    }
}

/// The files of [`listing`] for a package, read off the repository's listing:
/// each under the package's directory but in no package below it, less the
/// build files.
fn listed_files(
    session: &Session,
    p: &crate::build::workspace::Package,
    listed: &crate::build::sources::Listing,
) -> Vec<String> {
    let start = listed.files.partition_point(|f| f < &p.dir);
    let below = |dir: &str| match p.path.as_str() {
        "" => dir.to_string(),
        own => format!("{own}/{dir}"),
    };
    listed
        .files
        .get(start..)
        .unwrap_or_default()
        .iter()
        .map_while(|f| f.strip_prefix(&p.dir).ok())
        .map(|rel| rel.to_string_lossy().into_owned())
        .filter(|rel| {
            !rel.match_indices('/').any(|(at, _)| {
                rel.get(..at)
                    .and_then(|dir| session.workspace.package_by_path(&below(dir)))
                    .is_some()
            })
        })
        .filter(|rel| {
            !crate::build::regenerate::is_configuration(rel.rsplit('/').next().unwrap_or_default())
        })
        .collect()
}

/// What a package's generator inputs wear. A generator reads whatever it
/// likes, so "every file belongs to a rule" cannot be asked of every file on
/// disk — a README is nobody's. It can be asked of a file wearing an extension
/// a generator in *this package* already reads: something declares `.units`
/// here, so a second `.units` that nothing declares is an oversight rather
/// than a document.
pub fn generator_extensions(session: &Session, package: PackageId) -> BTreeSet<String> {
    let mut extensions: BTreeSet<String> = BTreeSet::new();
    for target in session.workspace.targets_of(package) {
        for input in crate::build::generators::inputs(&session.workspace, target) {
            if let Some((_, ext)) = input.rsplit_once('.') {
                extensions.insert(ext.to_string());
            }
        }
    }
    extensions
}

/// The files under a package directory `unused-source` could report: every
/// `.buri` but `BUILD.buri`, every `.proto`, and every file wearing one of
/// `extensions`. Package-relative and sorted, from one listing of each
/// directory; nothing is read. `buri test --watch` lists the same way, so it
/// wakes exactly when this answer moves (buri-lang/buri#285).
pub fn listing(dir: &Path, extensions: &BTreeSet<String>) -> Vec<String> {
    let mut on_disk = Vec::new();
    collect_package_sources(dir, "", extensions, &mut on_disk);
    on_disk
}

thread_local! {
    static LISTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many directories [`listing`] has read on this thread.
pub fn directories_listed() -> usize {
    LISTED.with(std::cell::Cell::get)
}

/// What the package rules read that no file in a target's closure stands for,
/// so that a remembered answer holding them can be keyed on it too
/// (buri-lang/buri#281).
///
/// A hash of the names [`package_files`] walks to, which moves when a file
/// appears or goes away. And, when a file no rule of the package lists is not
/// a `.buri`, every file each generator rule is worked out from: whether a
/// check elsewhere reads it as a schema is then part of the answer.
pub fn package_reads(session: &Session, package: PackageId) -> (u64, Vec<PathBuf>) {
    use std::hash::Hasher;
    let on_disk = package_files(session, package, None);
    let mut hasher = crate::hash::FxHasher::default();
    for rel in &on_disk {
        hasher.write(rel.as_bytes());
        hasher.write_u8(0);
    }
    let mut files = Vec::new();
    if unclaimed(
        session.workspace.package(package),
        &declared_sources(session, package).1,
        on_disk,
    )
    .iter()
    .any(|rel| !rel.ends_with(".buri"))
    {
        for target in session.workspace.targets() {
            files.extend(
                crate::build::generators::worked_out_from(&session.workspace, target)
                    .iter()
                    .cloned(),
            );
        }
        files.sort();
        files.dedup();
    }
    (hasher.finish(), files)
}

/// Whether [`unlisted_files`] over these targets' packages has to know what
/// every generator in the repository reads.
///
/// A file a generator's check reads is listed by the rule that read it, and
/// `buri build` and `buri test` run only the generators of what they build
/// (`generators::prepare_for`), so a package's schema read by a rule outside
/// that set would look unlisted. Only a file that is not a `.buri` can be one,
/// so a package with none of those unlisted needs nothing more.
pub fn needs_every_generator(
    session: &Session,
    targets: &[TargetId],
    listing: &crate::build::sources::Listing,
) -> bool {
    targets.iter().any(|t| {
        unlisted_files(
            session,
            t.package,
            &declared_sources(session, t.package).1,
            Some(listing),
        )
        .iter()
        .any(|rel| !rel.ends_with(".buri"))
    })
}

/// `unused-source` for each file [`unlisted_files`] names, or only for each
/// `.buri` one unless `every_file`.
fn report_unlisted(
    session: &Session,
    package: PackageId,
    declared: &[(String, Span)],
    every_file: bool,
    listing: Option<&crate::build::sources::Listing>,
    diagnostics: &mut Diagnostics,
) {
    let p = session.workspace.package(package);
    for rel in unlisted_files(session, package, declared, listing) {
        if !every_file && !rel.ends_with(".buri") {
            continue;
        }
        // Which field a file belongs in follows from what it is, and the fix
        // has to say which — the rule is the same rule ("everything is
        // declared"), so the code is the same code. Anything that is not a
        // `.buri` is nobody's but a generator's, a schema included.
        let field = if rel.ends_with(".buri") {
            "sources"
        } else {
            "generators"
        };
        // And who makes the edit follows from the field. `buri gen` rewrites
        // `sources`; it never writes `generators`, because nothing tells it
        // which generator owns a file. A fix that offered `buri gen` for both
        // sent a reader to a command that would leave the file exactly as it
        // found it.
        let how = if field == "sources" {
            format!("`buri gen //{}` does this automatically", p.path)
        } else {
            "`buri gen` leaves `generators` alone, so write the entry by hand".to_string()
        };
        diagnostics.push(
            Diagnostic::templated("unused-source", Span::point(p.build_file_id, 0))
                .with_bind("file", session.workspace.file_in(package, &rel))
                .with_bind("field", field)
                .with_bind("how", how),
        );
    }
}

/// Every source under `dir`, as `prefix` followed by its path from `dir`. A
/// directory that can't be read holds none.
fn collect_package_sources(
    dir: &Path,
    prefix: &str,
    extensions: &BTreeSet<String>,
    out: &mut Vec<String>,
) -> Option<()> {
    let entries = std::fs::read_dir(dir).ok()?;
    LISTED.with(|n| n.set(n.get().saturating_add(1)));
    crate::profile::work(crate::profile::Work::PackageDirectoriesListed, 1);
    // Whether an entry is a directory comes with the listing, so only a
    // symbolic link is asked about what it points at.
    let mut items: Vec<(PathBuf, Option<bool>)> = entries
        .filter_map(Result::ok)
        .map(|e| {
            let kind = e.file_type().ok().filter(|t| !t.is_symlink());
            (e.path(), kind.map(|t| t.is_dir()))
        })
        .collect();
    items.sort();
    for (p, dir) in items {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if name.starts_with('.') {
            continue;
        }
        if dir.unwrap_or_else(|| p.is_dir()) {
            // A subdirectory with its own BUILD.buri is a different package,
            // and one with its own REPO.buri a different repository.
            if p.join("BUILD.buri").is_file() || crate::build::workspace::is_root(&p) {
                continue;
            }
            collect_package_sources(&p, &format!("{prefix}{name}/"), extensions, out);
        } else if !crate::build::regenerate::is_configuration(&name)
            && p.extension().is_some_and(|x| {
                x == "buri" || x == "proto" || extensions.contains(&x.to_string_lossy().to_string())
            })
        {
            out.push(format!("{prefix}{name}"));
        }
    }
    Some(())
}

/// The modules this package owns, which is what separates "my code" from
/// everything the analysis loaded to check it.
///
/// Four checks ask this and every one of them wants the same set, so it is one
/// function: a lint that walked a dependency's bodies would report findings
/// against code the author cannot edit.
///
/// **A test source and a `testing/` helper are in it.** [`analysis_of`] loads a
/// target with `with_tests`, and a suite is the package's own code as much as
/// the library is — so every rule that asks this set asks it of all three kinds
/// of file, and nothing here sorts them. The two rules that answer differently
/// in a test source say so themselves: [`check_dead_code`] and
/// [`check_ctx_rebindings`].
fn modules_of(
    analysis: &Part<'_>,
    own: PackageId,
) -> BTreeSet<crate::compiler::semantics::types::ModuleId> {
    analysis
        .package_modules(own)
        .into_iter()
        .map(|m| m.id)
        .collect()
}

/// [`modules_of`], less the ones nobody can edit. The shape rules all end in
/// "rewrite this", which is not an instruction a generated module can be given.
fn editable_modules_of(
    analysis: &Part<'_>,
    own: PackageId,
) -> BTreeSet<crate::compiler::semantics::types::ModuleId> {
    analysis
        .package_modules(own)
        .into_iter()
        .filter(|m| !is_generated(m))
        .map(|m| m.id)
        .collect()
}

/// What an analysis could not vouch for, so that a target with a type error is
/// still linted everywhere the error cannot reach.
///
/// The checker stops where a body stops making sense: the expression it failed
/// on becomes a leaf and everything written under it is gone from the typed
/// tree. A rule reading that tree would then call a name unused because its
/// only use sat in the part that went missing. So the rules that read it ask
/// here first and stay silent for exactly the broken body, rather than the
/// whole target — which is what the early return this replaced did.
///
/// **The two questions are separate, and each is answered by the evidence that
/// belongs to it.** A body is unreadable when an error lands *in* it: that is
/// the thing that truncates the typed tree, and nothing else does. A module is
/// unreadable when its account of *what reaches what* is short: the parser
/// skipped a declaration, or an error landed on one of the imports and
/// re-exports that account is made of. That account is what [`check_dead_code`]
/// reads, and it is the only thing the module set is asked about.
///
/// Neither question is answered by where an error happens to sit. That is what
/// this used to do, and it was wrong twice over: a recovered missing `;` on an
/// import silenced `unused-variable` in a function twenty lines below it, and
/// `circular-type-alias` — an error on a declaration the parser read whole —
/// silenced every lint in its module. Both errors leave a complete AST and a
/// complete scope behind them, so neither is a reason to stop reading anything.
/// A position is not a kind, and only a kind can say what was lost.
///
/// The same goes for a separator the parser wrote in for the author: a struct
/// literal missing the `,` before its last field is a body with every field in
/// it, so its findings stand.
#[derive(Default)]
struct Unchecked {
    /// Modules whose imports and re-exports are not the whole account of what
    /// they reach: an [`Item::Error`] among their items is a run of
    /// declarations the parser skipped, and an error landing on an import or a
    /// re-export is a line of that account that did not resolve. Either way a
    /// rule that reads one module's imports to justify another module's export
    /// cannot run at all.
    ///
    /// Nothing else is here, however far from a body it sits: an alias that
    /// closes a cycle, a field whose type did not check, a signature that did
    /// not. Each of those is one declaration the reader can see is wrong, and
    /// none of them says anything about what reaches what.
    ///
    /// This set answers `dead-code`'s question and no other. It does **not**
    /// reach the bodies: a module error is not a reason to stop reading a
    /// function that checked.
    ///
    /// [`Item::Error`]: crate::parsing::tree::Item::Error
    modules: BTreeSet<ModuleId>,
    /// Functions whose body cannot be read, which is an error inside it — in
    /// the body or in the signature above it.
    ///
    /// A name the parser skipped, or one an unresolved import never bound, is
    /// reached here the same way: a body that uses it gets `unknown-name`
    /// at the use, which is an error inside that body. So the bodies that lost
    /// something say so themselves, and the ones that did not are read.
    /// Each one's expression, for [`Unchecked::unreadable`].
    bodies: std::collections::BTreeMap<FnId, Span>,
    /// Where those bodies are, for the rules that hold a span rather than a
    /// function.
    ranges: Vec<Span>,
    /// Files where the parser lost its place, by where: an unclosed delimiter
    /// or a token it could not use. What follows is read as something it was
    /// not — a function runs on into the next one, a type ends early — so what
    /// the text after that point uses is in doubt, and the parse error is the
    /// whole of what is said about it. A recovered `;` or `,` is not here: the
    /// parser stayed where it was, and the tree is the one written.
    lost: std::collections::BTreeMap<crate::diagnostics::FileId, (u32, u32)>,
}

impl Unchecked {
    fn of(analysis: &crate::compiler::driver::Analysis) -> Unchecked {
        use crate::diagnostics::FileId;
        let mut unchecked = Unchecked::default();
        // By file. Most of a compilation is code the repository merely reads,
        // so a body in a file nothing is wrong with has to cost a lookup
        // rather than a scan.
        let mut errors: std::collections::BTreeMap<FileId, Vec<Span>> =
            std::collections::BTreeMap::new();
        // The same, less the separators the parser wrote in for the author.
        // A body holding only those has every expression it was written with,
        // so nothing under them is missing from the typed tree. One with no
        // edit is a separator the parser could only guess at, and is not.
        let mut truncating: std::collections::BTreeMap<FileId, Vec<Span>> =
            std::collections::BTreeMap::new();
        for d in &analysis.diagnostics.items {
            if !d.span.is_none() {
                errors.entry(d.span.file).or_default().push(d.span);
                if d.edits.is_empty()
                    || !matches!(
                        d.code.as_deref(),
                        Some("missing-comma" | "missing-semicolon" | "missing-arrow")
                    )
                {
                    truncating.entry(d.span.file).or_default().push(d.span);
                }
                if matches!(
                    d.code.as_deref(),
                    Some("unclosed-delimiter" | "unexpected-token")
                ) {
                    // Where the delimiter was opened is inside the body that
                    // never closed, and the error itself is past its end.
                    let mut from = d.span.start;
                    for s in d
                        .secondary_spans
                        .iter()
                        .filter(|s| s.span.file == d.span.file)
                    {
                        errors.entry(s.span.file).or_default().push(s.span);
                        truncating.entry(s.span.file).or_default().push(s.span);
                        from = from.min(s.span.start);
                    }
                    let kept = unchecked
                        .lost
                        .entry(d.span.file)
                        .or_insert((from, d.span.end));
                    *kept = (kept.0.min(from), kept.1.max(d.span.end));
                }
            }
        }
        if errors.is_empty() {
            return unchecked;
        }

        // A function's whole declaration, from its name to the end of its
        // body: an error on a parameter's type is as much a reason not to read
        // the body as one inside it.
        for (fid, body) in analysis.checked.bodies_as_written() {
            let info = analysis.checked.tables.fn_info(fid);
            let Some(in_file) = truncating.get(&info.span.file) else {
                continue;
            };
            let extent = extent_of(info, body);
            if in_file
                .iter()
                .any(|e| e.start <= extent.end && e.end >= extent.start)
            {
                unchecked.bodies.insert(fid, body.expr.span);
                unchecked.ranges.push(extent);
            }
        }

        // A module whose account of what reaches what is in doubt. The set is
        // read by one rule, `check_dead_code`, and that rule reads exactly
        // three things in a module: its imports, its re-exports, and whatever
        // the parser could not turn into either. So those three are what is
        // asked about, and nothing else in the file is:
        //
        // * an `Item::Error` — the run of source the parser skipped, which
        //   could have held the import that reaches the export in question;
        // * an error landing on an import or a re-export — the list is there
        //   but one of its lines did not resolve, so what it reaches is a
        //   shorter list than the author wrote. A half-typed
        //   `import { Zz` in an editor is this, and without it the name it
        //   used to reach lights up as dead while the line is being written.
        //
        // An error on a function, a struct or an alias is not here however far
        // from a body it sits. None of those says anything about what reaches
        // anything, which is the only question this answers.
        //
        // Only files something is already wrong with are looked at, which is
        // what keeps this a lookup per module rather than a walk of every item
        // in the standard library.
        for m in &analysis.loaded.modules {
            let Some(in_file) = errors.get(&m.file) else {
                continue;
            };
            let doubtful = m.ast.items.iter().any(|i| {
                use crate::parsing::tree::Item;
                match i {
                    Item::Error(_) => true,
                    Item::Import(_) | Item::ReExport(_) => {
                        let at = i.span();
                        in_file
                            .iter()
                            .any(|e| e.start <= at.end && e.end >= at.start)
                    }
                    _ => false,
                }
            });
            if doubtful {
                unchecked.modules.insert(m.id);
            }
        }
        unchecked
    }

    fn body(&self, function: FnId) -> bool {
        self.bodies.contains_key(&function)
    }

    fn module(&self, module: ModuleId) -> bool {
        self.modules.contains(&module)
    }

    /// Whether a span sits in a body that did not check.
    ///
    /// Where it starts says so: a declaration either sits inside a body or
    /// encloses it, and one that encloses it starts before it.
    fn at(&self, span: Span) -> bool {
        self.ranges
            .iter()
            .any(|r| ((r.file, r.start)..=(r.file, r.end)).contains(&(span.file, span.start)))
    }

    /// The text of `m` the toolchain could not read: the bodies that did not
    /// check, the runs of source the parser skipped, and where it lost its
    /// place.
    ///
    /// A body is its *expression* and not its declaration extent: a signature
    /// is text the parser read whole and it holds no reads, so a type named in
    /// the signature of a function whose body broke is not in doubt — only
    /// what was written inside the body is.
    fn unreadable(&self, lexes: &Lexes<'_>, m: &ModuleData) -> Vec<Span> {
        use crate::parsing::tree::Item;
        let mut unreadable: Vec<Span> = self
            .bodies
            .values()
            .copied()
            .filter(|at| at.file == m.file)
            .collect();
        unreadable.extend(m.ast.items.iter().filter_map(|i| match i {
            Item::Error(at) => Some(*at),
            _ => None,
        }));
        let Some((from, to)) = self.lost.get(&m.file).copied() else {
            return unreadable;
        };
        // Where the parser lost its place, nothing up to the next declaration
        // it read whole is known to be what the author wrote.
        // A place lost right after an `export` was lost at the start of a
        // declaration, and the declaration read after the mistake is whole but
        // for that word. Whether it was published is what the mistake hid, so
        // it is not read whole either.
        let lexed = lexes.of(m.file);
        let orphaned = (0..lexed.tokens.len())
            .take_while(|i| lexed.tokens.span(*i).end <= from)
            .last()
            .is_some_and(|i| lexed.tokens.text(i) == "export");
        let resumed = m
            .ast
            .items
            .iter()
            .filter(|i| !matches!(i, Item::Error(_)) && i.span().start >= to)
            .map(|i| i.span().start as usize)
            .nth(usize::from(orphaned))
            .unwrap_or(lexes.text(m.file).len());
        unreadable.push(Span::new(m.file, from as usize, resumed));
        unreadable
    }
}

/// What a module's text alone decides, kept from one lint pass to the next.
///
/// The language server lints a target again on every edit, and every module
/// but the edited one comes back with the text it had. The rules here read
/// nothing but that text and its parse, so what they found is kept under the
/// text, and what two more rules read of its identifiers is kept beside it.
struct Text {
    /// What the text was, in the terms `build::sources` asks whether a file
    /// moved: its length and a hash of its bytes.
    length: usize,
    hash: u64,
    role: crate::compiler::modules::Role,
    /// Whether the repository runs `no-comments`. Every ordinary comment is
    /// one of its findings, so they are made only where they will be heard.
    comments: bool,
    /// `duplicate-import`, `todo-comment`, `no-comments`,
    /// `stranded-doc-comment`, `hand-rolled-hex-digits`,
    /// `time-unit-conversion`, `parameter-count` and `oversized-function`, in
    /// the order they are asked.
    findings: Vec<Diagnostic>,
    /// The imported names also written outside every `import` statement:
    /// what [`check_unused_imports`] asks each imported name about.
    used: crate::hash::Set<String>,
    /// One token for each name written anywhere but a type's mention of itself
    /// ([`Owned`]): what [`Names::of`] counts as written when nothing in the
    /// module is in doubt.
    undeclared: Vec<Span>,
}

thread_local! {
    /// The latest [`Text`] per file, by the file's id and name in its map.
    static TEXTS: std::cell::RefCell<
        crate::hash::Map<(crate::diagnostics::FileId, String), std::rc::Rc<Text>>,
    > = std::cell::RefCell::default();
}

impl Text {
    fn of(lexes: &Lexes<'_>, m: &ModuleData) -> std::rc::Rc<Text> {
        let source = lexes.text(m.file);
        let hash = lexes.session.map.get(m.file).content_hash();
        let key = (m.file, lexes.session.map.name(m.file).to_string());
        let kept = TEXTS.with(|texts| texts.borrow().get(&key).cloned());
        let comments = (lexes.session.workspace.repo.lint.rules).enabled("no-comments");
        let now = (source.len(), hash, &m.role, comments);
        if let Some(kept) = kept.filter(|k| (k.length, k.hash, &k.role, k.comments) == now) {
            return kept;
        }
        let mut found = Diagnostics::new();
        check_duplicate_imports(m, &mut found);
        let lexical = lexes.lexical(m);
        check_warning_comments(source, &lexical, m, &mut found);
        if comments {
            check_comments(&lexical, m, &mut found);
        }
        check_stranded_docs(m, &mut found);
        check_hex_digit_tables(&lexical, m, &mut found);
        check_time_unit_conversions(source, &lexical, m, &mut found);
        check_function_shapes(lexes.session, m, &mut found);
        let idents = &lexical.idents;
        // An identifier inside an import statement is the binding, not a use.
        let imports: Vec<Span> = m
            .ast
            .items
            .iter()
            .filter_map(|item| match item {
                crate::parsing::tree::Item::Import(i) => Some(i.span),
                _ => None,
            })
            .collect();
        let owned = Owned::of(m);
        let mut undeclared = Vec::new();
        // Each name once, with whether it is written outside an import and
        // whether it has its token in `undeclared`: one lookup an identifier.
        let mut names = Spellings::new(source, idents.len());
        // Tallied here and counted once a module, so a profiled run's loop
        // carries no call an identifier.
        let mut compared = 0usize;
        for at in idents_of(&lexical, m.file) {
            names.entry(at, |name, (used, seen)| {
                if !*used
                    && !imports
                        .iter()
                        .any(|i| at.start >= i.start && at.end <= i.end)
                {
                    *used = true;
                }
                if !*seen && !owned.declares(name, at, &mut compared) {
                    *seen = true;
                    undeclared.push(at);
                }
            });
        }
        crate::profile::work(crate::profile::Work::NamesLookedUpForLint, idents.len());
        crate::profile::work(crate::profile::Work::DeclarationsCompared, compared);
        // Only an imported name is ever asked about, so only those are kept.
        let tree = &m.ast.tree;
        let used = (m.ast.items.iter())
            .filter_map(|item| match item {
                crate::parsing::tree::Item::Import(i) => Some(&i.clause),
                _ => None,
            })
            .flat_map(|clause| match clause {
                crate::parsing::tree::ImportClause::Named(specs) => (tree.list(*specs).iter())
                    .map(|sp| tree.name(sp.local()))
                    .collect(),
                crate::parsing::tree::ImportClause::Namespace(n) => vec![tree.name(*n)],
            })
            .filter(|name| names.used(name))
            .map(str::to_string)
            .collect::<crate::hash::Set<String>>();
        crate::profile::work(crate::profile::Work::NamesKeptForUnusedImports, used.len());
        let read = std::rc::Rc::new(Text {
            length: source.len(),
            hash,
            role: m.role,
            comments,
            findings: found.items,
            used,
            undeclared,
        });
        TEXTS.with(|texts| texts.borrow_mut().insert(key, std::rc::Rc::clone(&read)));
        read
    }
}

/// Each name a module's identifiers spell once, with two flags: what
/// [`Text::of`] keeps an identifier at a time.
///
/// Open addressing, keyed by a name's first and last few bytes and its
/// length, so a lookup reads two words of the name before comparing it whole.
/// A general map hashes every byte. The table has a slot for each identifier,
/// rounded up to a power of two, and a module repeats most of its names, so
/// few slots are full and a probe is short.
struct Spellings<'s> {
    source: &'s str,
    /// Where a name starts and ends in `source`, and its flags. An empty
    /// slot ends at 0, which no identifier does.
    slots: Vec<(u32, u32, (bool, bool))>,
}

impl<'s> Spellings<'s> {
    fn new(source: &'s str, names: usize) -> Spellings<'s> {
        let slots = vec![(0, 0, (false, false)); names.next_power_of_two()];
        Spellings { source, slots }
    }

    /// Where `name` is or goes.
    fn slot(&self, name: &str) -> usize {
        // Two loads of a name's ends, which overlap in a short name.
        let bytes = name.as_bytes();
        let ends = match (bytes.first_chunk::<8>(), bytes.last_chunk::<8>()) {
            (Some(first), Some(last)) => {
                u64::from_le_bytes(*first) ^ u64::from_le_bytes(*last).rotate_left(29)
            }
            _ => match (bytes.first_chunk::<4>(), bytes.last_chunk::<4>()) {
                (Some(first), Some(last)) => {
                    u64::from(u32::from_le_bytes(*first)) << 32
                        | u64::from(u32::from_le_bytes(*last))
                }
                _ => (bytes.iter()).fold(0, |key, b| key << 8 | u64::from(*b)),
            },
        };
        let key = ends ^ bytes.len() as u64;
        let mask = self.slots.len() - 1;
        let mut at = (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32) as usize & mask;
        while let Some(&(start, end, _)) = self.slots.get(at).filter(|s| s.1 != 0) {
            if self.source.as_bytes().get(start as usize..end as usize) == Some(bytes) {
                break;
            }
            at = (at + 1) & mask;
        }
        at
    }

    /// Hands `f` the name the identifier at `at` spells and its flags:
    /// whether it is written outside an import, and whether it has its token
    /// in `undeclared`.
    fn entry(&mut self, at: Span, mut f: impl FnMut(&str, (&mut bool, &mut bool))) {
        let name = self
            .source
            .get(at.start as usize..at.end as usize)
            .unwrap_or("");
        let slot = self.slot(name);
        (self.slots.get_mut(slot).into_iter()).for_each(|slot| {
            if slot.1 == 0 {
                *slot = (at.start, at.end, (false, false));
            }
            let (used, seen) = &mut slot.2;
            f(name, (used, seen));
        });
    }

    /// Whether `name` is written outside an import. An empty slot's flags
    /// are both false.
    fn used(&self, name: &str) -> bool {
        self.slots.get(self.slot(name)).is_some_and(|s| s.2 .0)
    }
}

/// Where each identifier token of `file` is. What it says is the text under
/// it.
fn idents_of(lexical: &Lexical, file: FileId) -> impl Iterator<Item = Span> + '_ {
    (lexical.idents.iter()).map(move |at| Span::new(file, at.start as usize, at.end as usize))
}

/// What the token rules read of a module: kept by its parse, or read off a
/// lex of its text here.
enum Facts<'m> {
    Kept(&'m Lexical),
    Lexed(std::rc::Rc<Lexical>),
}

impl std::ops::Deref for Facts<'_> {
    type Target = Lexical;

    fn deref(&self) -> &Lexical {
        match self {
            Facts::Kept(kept) => kept,
            Facts::Lexed(lexed) => lexed,
        }
    }
}

/// The text of each file, and its tokens where the parse kept none of them.
///
/// The token rules read what the parse kept of the tokens ([`Lexical`]), where
/// the build asked it to ([`Cache::lexical`]). A file is lexed again, once,
/// where it did not, and where [`Unchecked::unreadable`] asks for the token
/// before the place the parser lost, which nothing kept.
///
/// [`Cache::lexical`]: crate::parsing::parser::Cache::lexical
struct Lexes<'s> {
    session: &'s Session,
    by_file: std::cell::RefCell<
        std::collections::BTreeMap<FileId, std::rc::Rc<crate::parsing::lexer::Lexed<'s>>>,
    >,
    facts: std::cell::RefCell<std::collections::BTreeMap<FileId, std::rc::Rc<Lexical>>>,
}

impl<'s> Lexes<'s> {
    fn new(session: &'s Session) -> Lexes<'s> {
        Lexes {
            session,
            by_file: std::cell::RefCell::default(),
            facts: std::cell::RefCell::default(),
        }
    }

    fn text(&self, file: FileId) -> &'s str {
        self.session.map.text(file)
    }

    fn of(&self, file: FileId) -> std::rc::Rc<crate::parsing::lexer::Lexed<'s>> {
        let mut by_file = self.by_file.borrow_mut();
        let lexed = by_file.entry(file).or_insert_with(|| {
            crate::profile::work(crate::profile::Work::FilesLexedForLint, 1);
            std::rc::Rc::new(crate::parsing::lexer::lex(
                self.session.map.text(file),
                file,
            ))
        });
        std::rc::Rc::clone(lexed)
    }

    fn lexical<'m>(&self, m: &'m ModuleData) -> Facts<'m> {
        if let Some(kept) = &m.ast.lexical {
            return Facts::Kept(kept);
        }
        let mut facts = self.facts.borrow_mut();
        let lexed = (facts.entry(m.file))
            .or_insert_with(|| std::rc::Rc::new(Lexical::of(&self.of(m.file))));
        Facts::Lexed(std::rc::Rc::clone(lexed))
    }
}

fn check_hygiene(
    session: &Session,
    target: TargetId,
    analysis: &Part<'_>,
    spoken: &Spoken,
    diagnostics: &mut Diagnostics,
) {
    let own = target.package;
    let unchecked = Unchecked::of(analysis);
    let mine = modules_of(analysis, own);
    let (census, held, walked) = Census::of(analysis, own, &mine, &unchecked);
    let Walked {
        unused,
        ignored,
        discards,
        nested,
        contexts,
    } = walked;
    let lexes = Lexes::new(session);
    for m in analysis.package_modules(own) {
        if !is_generated(m) {
            let text = Text::of(&lexes, m);
            check_unused_imports(&lexes, &text, analysis, &unchecked, m, &held, diagnostics);
            // A function that ran on into the next one is long by the mistake.
            diagnostics.extend(
                text.findings
                    .iter()
                    .filter(|d| {
                        !(d.code.as_deref() == Some("oversized-function") && unchecked.at(d.span))
                    })
                    .cloned(),
            );
        }
    }
    check_dead_code(session, target, analysis, &unchecked, &held, diagnostics);
    check_unused_declarations(
        session,
        &lexes,
        target,
        analysis,
        (&mine, &census),
        (&unchecked, spoken),
        diagnostics,
    );
    check_ctx_rebindings(own, analysis, &unchecked, diagnostics);
    let shared = (&unchecked, &contexts);
    check_unused_contexts(session, &lexes, target, analysis, shared, diagnostics);
    check_unused_context_bounds(session, target, analysis, &contexts, diagnostics);
    check_discarded_results(ignored, diagnostics);
    check_hand_rolled_discards(discards, diagnostics);
    check_hand_rolled_comparators(session, own, analysis, &unchecked, diagnostics);
    check_unused_variables(unused, diagnostics);
    check_deep_nesting(nested, diagnostics);
    check_tests_assert(own, analysis, &unchecked, diagnostics);
    check_test_titles(own, analysis, diagnostics);
}

/// The three limits the shape rules hold code to. None of them is configurable,
/// so each sits above the whole of this repository's Buri — standard library,
/// conformance corpus and worked monorepo — and a program that crosses one has
/// crossed it for a reason rather than by writing ordinary code.
///
/// The numbers reach the reader through the pages' `{limit}`, so there is one
/// of each rather than one here and one in a sentence that can drift from it.
const MAXIMUM_FUNCTION_LINES: usize = 40;
const MAXIMUM_PARAMETERS: usize = 5;
const MAXIMUM_NESTING: usize = 4;

/// `oversized-function` and `parameter-count`, both read off the
/// declaration rather than the body: the two questions are about the shape a
/// reader meets, and that is what is written down.
///
/// A `test` block is not a function for either rule. A suite is a list of
/// assertions, and its length is the number of cases rather than the number of
/// things it does. A table inside a body is not its length either, for the same
/// reason one step down: see [`tables_of`].
fn check_function_shapes(session: &Session, m: &ModuleData, diagnostics: &mut Diagnostics) {
    use crate::parsing::tree::{Item, ParamKind};
    let file = session.map.get(m.file);
    let tables = std::cell::OnceCell::new();
    let mut check = |d: &crate::parsing::tree::FnDecl| {
        let name = m.ast.tree.name(d.name);
        // `self` is the receiver and `ctx` is the effect budget. Neither is
        // data a caller assembled, so neither is counted.
        let parameters = m
            .ast
            .tree
            .list(d.params)
            .iter()
            .filter(|p| p.kind == ParamKind::Normal)
            .count();
        if parameters > MAXIMUM_PARAMETERS {
            diagnostics.push(
                Diagnostic::templated("parameter-count", d.name.span)
                    .with_bind("name", name)
                    .with_bind("count", parameters.to_string())
                    .with_bind("limit", MAXIMUM_PARAMETERS.to_string()),
            );
        }
        let Some(body) = d.body else { return };
        let span = m.ast.tree.block_span(body);
        let whole = file.line(span.end) - file.line(span.start) + 1;
        // A table only takes lines off, so a body within the limit is within
        // it whatever its tables hold, and most modules never read theirs.
        if whole <= MAXIMUM_FUNCTION_LINES {
            return;
        }
        let tables = tables.get_or_init(|| tables_of(m, file));
        // The tables are apart and in order, so the ones inside the body are
        // a run starting at the first that starts inside it.
        let first = tables.partition_point(|(at, _)| at.start < span.start);
        let counted: usize = tables
            .get(first..)
            .unwrap_or_default()
            .iter()
            .take_while(|(at, _)| at.start <= span.end)
            .filter(|(at, _)| at.end <= span.end)
            .map(|(_, rows)| rows)
            .sum();
        let lines = whole - counted;
        if lines > MAXIMUM_FUNCTION_LINES {
            diagnostics.push(
                Diagnostic::templated("oversized-function", d.name.span)
                    .with_bind("name", name)
                    .with_bind("lines", lines.to_string())
                    .with_bind("limit", MAXIMUM_FUNCTION_LINES.to_string()),
            );
        }
    };
    for item in &m.ast.items {
        match item {
            Item::Fn(d) => check(d),
            Item::Impl(d) => m.ast.tree.list(d.methods).iter().for_each(&mut check),
            Item::Trait(d) => m.ast.tree.list(d.methods).iter().for_each(&mut check),
            _ => {}
        }
    }
}

/// Every table in the module, with the lines it costs beyond the one it counts
/// as — which is what [`check_function_shapes`] takes off a body's length.
///
/// A table is an array literal or a `match`, and its length is the set's rather
/// than the function's: one row per member, no responsibility boundary anywhere
/// in it, and — over a closed enum — no legal way to split it either.
///
/// The outermost one wins. A table written inside another is already inside the
/// one line that one counts as, so it is not taken off twice.
///
/// Once per module rather than once per function: a module's nodes are one flat
/// array, so a walk per body would read the whole file for every declaration in
/// it, and the language server lints on every keystroke. And only for a module
/// with a body longer than the limit, which is the only one it can change.
fn tables_of(m: &ModuleData, file: &crate::diagnostics::SourceFile) -> Vec<(Span, usize)> {
    use crate::parsing::flat::{ExprId, Kind};
    let tree = &m.ast.tree;
    crate::profile::work(crate::profile::Work::NodesReadForTables, tree.nodes().len());
    let mut spans: Vec<Span> = (0..tree.nodes().len())
        .map(|i| ExprId(i as u32))
        .filter(|id| matches!(tree.kind(*id), Kind::Array | Kind::Match))
        .map(|id| tree.span(id))
        .collect();
    spans.sort_by_key(|at| (at.start, std::cmp::Reverse(at.end)));
    let mut out: Vec<(Span, usize)> = Vec::new();
    let mut inside = 0;
    for at in spans {
        if at.start < inside {
            continue;
        }
        inside = at.end;
        out.push((at, file.line(at.end) - file.line(at.start)));
    }
    out
}

/// `duplicate-import`. Two statements naming one module are a pair that drifts:
/// the second is easy to miss, so an edit lands on one of them and the top of
/// the file stops being the whole account of what the file borrows.
///
/// Only two named clauses. A statement carries one clause, so a namespace
/// import cannot be merged into a named one and there is no fix to offer.
fn check_duplicate_imports(m: &ModuleData, diagnostics: &mut Diagnostics) {
    use crate::parsing::tree::{ImportClause, Item};
    let mut first: std::collections::BTreeMap<&str, Span> = std::collections::BTreeMap::new();
    for item in &m.ast.items {
        let Item::Import(i) = item else { continue };
        if !matches!(i.clause, ImportClause::Named(_)) {
            continue;
        }
        match first.get(i.path.as_str()) {
            Some(at) => diagnostics.push(
                Diagnostic::templated("duplicate-import", i.path_span)
                    .with_bind("module", i.path.as_str())
                    .with_secondary_span(*at, "first imported here"),
            ),
            None => {
                first.insert(i.path.as_str(), i.path_span);
            }
        }
    }
}

/// The markers a comment uses to say the code is not finished.
///
/// `XXX` is deliberately not one of them: it is how a hexadecimal escape is
/// spelled in prose, and `\uXXXX` appears in this repository's own comments.
const WARNING_MARKERS: &[&str] = &["TODO", "FIXME", "HACK"];

/// `todo-comment`. The markers are found in comments, ordinary and doc ones,
/// which is what makes the rule about comments rather than about text: a
/// `TODO` inside a string literal is inside a token and is never looked at.
///
/// Only the comments are searched, each on its own: the parse kept where each
/// one is ([`Lexical`](crate::parsing::lexical::Lexical)), so nothing is lexed
/// again, and the code between them, most of a file, is never read.
fn check_warning_comments(
    text: &str,
    lexical: &Lexical,
    m: &ModuleData,
    diagnostics: &mut Diagnostics,
) {
    let mut found: Vec<(usize, &'static str)> = Vec::new();
    let bytes = text.as_bytes();
    let mut searched = 0usize;
    for at in lexical.comments.iter().chain(&lexical.docs) {
        let from = at.start as usize;
        let comment = bytes.get(from..at.end as usize).unwrap_or_default();
        searched += comment.len();
        for (offset, marker) in markers_in(comment) {
            let start = from + offset;
            let end = start + marker.len();
            // A whole word of its comment, so `HACKATHON` is prose rather
            // than a marker.
            let is_word =
                |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            let before = text.get(..start).and_then(|b| b.chars().next_back());
            let after = text.get(end..).and_then(|a| a.chars().next());
            if !is_word(before) && !is_word(after) {
                found.push((start, marker));
            }
        }
    }
    crate::profile::work(crate::profile::Work::BytesSearchedForMarkers, searched);

    found.sort_unstable();
    for (offset, marker) in found {
        diagnostics.push(
            Diagnostic::templated(
                "todo-comment",
                Span::new(m.file, offset, offset + marker.len()),
            )
            .with_bind("marker", marker),
        );
    }
}

/// `no-comments`: one finding per ordinary comment, at its span. Asked only
/// where the repository runs the rule, which is off by default: in most
/// repositories every one of these findings would be dropped on the way out.
///
/// Read off the lexer's trivia, which is the one place a doc comment is told
/// apart: a `///` or `//!` line never becomes a [`Comment`], so it is never
/// seen here. A string is a token, so nothing inside one is either.
///
/// [`Comment`]: crate::parsing::lexer::Comment
fn check_comments(lexical: &Lexical, m: &ModuleData, diagnostics: &mut Diagnostics) {
    for at in &lexical.comments {
        let span = Span::new(m.file, at.start as usize, at.end as usize);
        diagnostics.push(Diagnostic::templated("no-comments", span));
    }
}

/// `stranded-doc-comment`: a `///` the parser handed to no declaration, field
/// or variant, with the edit that makes it the `//` comment `buri format`
/// prints it as.
fn check_stranded_docs(m: &ModuleData, diagnostics: &mut Diagnostics) {
    for marker in &m.ast.stranded_docs {
        diagnostics
            .push(Diagnostic::templated("stranded-doc-comment", *marker).with_edit(*marker, "//"));
    }
}

/// Where each marker starts in `bytes`, first to last.
///
/// Eight bytes at a time: a word holding none of the markers' first letters,
/// which is nearly every word, is passed over whole.
fn markers_in(bytes: &[u8]) -> Vec<(usize, &'static str)> {
    const ONES: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    // A byte of `word` that is `byte` becomes a zero, and a zero byte gets its
    // high bit set; a set bit can follow a true one spuriously, which only
    // costs the eight bytes a closer look.
    let holds = |word: u64, byte: u8| {
        let x = word ^ (ONES * u64::from(byte));
        x.wrapping_sub(ONES) & !x & HIGH != 0
    };
    let mut out = Vec::new();
    let mut look = |from: usize, to: usize| {
        for at in from..to {
            for marker in WARNING_MARKERS {
                if bytes
                    .get(at..)
                    .is_some_and(|rest| rest.starts_with(marker.as_bytes()))
                {
                    out.push((at, *marker));
                }
            }
        }
    };
    let (words, _) = bytes.as_chunks::<8>();
    for (i, word) in words.iter().enumerate() {
        let word = u64::from_le_bytes(*word);
        if WARNING_MARKERS
            .iter()
            .any(|m| m.as_bytes().first().is_some_and(|&b| holds(word, b)))
        {
            look(i * 8, i * 8 + 8);
        }
    }
    look(words.len() * 8, bytes.len());
    out
}

/// `hand-rolled-hex-digits`. A program that writes the digits out has written the
/// half of a hexadecimal encoder that `core/character` already is, and the half
/// underneath it — the shift, the mask, the index — comes with it every time.
///
/// Read off the tokens rather than off the tree, for `todo-comment`'s
/// reason turned around: this is about a *literal*, and a literal is one token
/// whether or not the declaration around it type-checked. Two shapes are the
/// table, and they are the two ways to write a sequence of characters down: a
/// string of them, and a list of character literals.
///
/// **Nothing else is the table.** Sixteen characters in that order are not a
/// coincidence anybody has to weigh — the run has to match digit for digit, in
/// one case, with nothing between them but the commas of a list.
///
/// The parse finds them, while the tokens are in hand
/// ([`Lexical::hex_tables`](crate::parsing::lexical::Lexical::hex_tables)).
fn check_hex_digit_tables(lexical: &Lexical, m: &ModuleData, diagnostics: &mut Diagnostics) {
    for at in &lexical.hex_tables {
        let span = Span::new(m.file, at.start as usize, at.end as usize);
        diagnostics.push(Diagnostic::templated("hand-rolled-hex-digits", span));
    }
}

/// The unit a name spells, and what to call it in a message.
///
/// Longest first, so `MILLISECONDS` is read as milliseconds rather than as the
/// `SECONDS` inside it.
const TIME_UNITS: &[(&str, &str)] = &[
    ("NANOSECONDS", "nanoseconds"),
    ("NANOSECOND", "nanoseconds"),
    ("NANOS", "nanoseconds"),
    ("MICROSECONDS", "microseconds"),
    ("MICROSECOND", "microseconds"),
    ("MICROS", "microseconds"),
    ("MILLISECONDS", "milliseconds"),
    ("MILLISECOND", "milliseconds"),
    ("MILLIS", "milliseconds"),
    ("SECONDS", "seconds"),
    ("SECOND", "seconds"),
    ("SECS", "seconds"),
    ("MINUTES", "minutes"),
    ("MINUTE", "minutes"),
    ("MINS", "minutes"),
    ("HOURS", "hours"),
    ("HOUR", "hours"),
    ("DAYS", "days"),
    ("DAY", "days"),
];

/// The units a thousand steps down through, largest first: a count in one
/// times a thousand is a count in the next.
const THOUSANDS: &[&str] = &["seconds", "milliseconds", "microseconds", "nanoseconds"];

/// `time-unit-conversion`. Two shapes, one rule: a constant whose *name* is a
/// conversion between two units of time, and a count of a unit multiplied out
/// to a smaller one in place.
///
/// **Both are held to a name.** A `let` fires only where the identifier reads
/// `<UNIT>_PER_<UNIT>` out of the vocabulary above, and a multiplication by a
/// thousand or a million only where the other operand is an identifier that
/// names a unit with a smaller one that far below it. A bare `1_000_000` is a
/// million of something and this rule does not guess which, which is why a
/// `PPM_DENOMINATOR` and a test asserting `a / 1000000` are not findings.
fn check_time_unit_conversions(
    text: &str,
    lexical: &Lexical,
    m: &ModuleData,
    diagnostics: &mut Diagnostics,
) {
    use crate::parsing::lexical::Time;
    let span =
        |at: crate::parsing::flat::Location| Span::new(m.file, at.start as usize, at.end as usize);
    let spelled = |at: crate::parsing::flat::Location| {
        text.get(at.start as usize..at.end as usize).unwrap_or("")
    };
    // Each place the parse noted where a name can spell one
    // ([`Lexical::times`](crate::parsing::lexical::Lexical::times)), in order.
    for time in &lexical.times {
        let found = match *time {
            // `let NANOSECONDS_PER_MILLISECOND = ...`: the name is the
            // conversion, and `core/time` exports that constant under that
            // name already.
            Time::Named(name) => conversion_named(spelled(name)).map(|units| (span(name), units)),
            Time::Product {
                count,
                steps,
                span: product,
            } => multiplied_out(spelled(count), steps).map(|units| (span(product), units)),
        };
        if let Some((span, units)) = found {
            diagnostics.push(
                Diagnostic::templated("time-unit-conversion", span).with_bind("units", units),
            );
        }
    }
}

/// The conversion a count of the unit `count` names, multiplied by a thousand
/// `steps` times, spells, as "<from> to <to>".
fn multiplied_out(count: &str, steps: u8) -> Option<String> {
    let from = unit_named(count)?;
    let at = THOUSANDS.iter().position(|u| *u == from)?;
    let to = THOUSANDS.get(at + usize::from(steps))?;
    Some(format!("{from} to {to}"))
}

/// The unit one word of a name spells: `IDLE_TIMEOUT_MILLIS` and
/// `startedNanos` each have one, and `SECONDARY` does not.
fn unit_named(name: &str) -> Option<&'static str> {
    // A word ends at `_` and where a lowercase letter meets an uppercase one.
    let mut words: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if c == '_' || c.is_ascii_uppercase() && prev_lower {
            words.push(std::mem::take(&mut word));
        }
        prev_lower = c.is_ascii_lowercase();
        if c != '_' {
            word.push(c.to_ascii_uppercase());
        }
    }
    words.push(word);
    words.iter().find_map(|word| {
        let exact = TIME_UNITS.iter().find(|(k, _)| k == word).map(|(_, u)| *u);
        let prefixed = || {
            [
                ("NANO", "nanoseconds"),
                ("MICRO", "microseconds"),
                ("MILLI", "milliseconds"),
            ]
            .into_iter()
            .find(|(p, _)| word.starts_with(p))
            .map(|(_, u)| u)
        };
        exact.or_else(prefixed)
    })
}

/// The conversion a name spells, as "<from> to <to>", or `None` where the name
/// is not `<UNIT>_PER_<UNIT>`.
///
/// `NANOSECONDS_PER_MILLISECOND` is how many nanoseconds one millisecond holds, so it
/// converts milliseconds *to* nanoseconds: the half after `_PER_` is what a
/// caller has, and the half before it is what the multiply gives back.
fn conversion_named(name: &str) -> Option<String> {
    // Nearly every `let` names no conversion, and is turned away before its
    // name is copied.
    if !name
        .as_bytes()
        .windows(5)
        .any(|w| w.eq_ignore_ascii_case(b"_PER_"))
    {
        return None;
    }
    let upper = name.to_ascii_uppercase();
    let (numerator, denominator) = upper.split_once("_PER_")?;
    let unit = |part: &str| TIME_UNITS.iter().find(|(k, _)| *k == part).map(|(_, u)| *u);
    let (to, from) = (unit(numerator)?, unit(denominator)?);
    Some(format!("{from} to {to}"))
}

/// `unused-variable`. A `let` names a value for the code below it, so a name
/// nothing below reads is a `let` that names nothing.
///
/// Only `let`. A binding in a `match` arm or a lambda's parameter list is part
/// of a shape being described rather than a name introduced for later, and
/// asking whether one is read is a different question.
fn check_unused_variables(mut found: Vec<(Span, String)>, diagnostics: &mut Diagnostics) {
    // `bodies` is a map, so the order findings are met in is not the order they
    // are written in. Sorting here makes one run's report the same as the next.
    found.sort_by_key(|(span, _)| (span.file.0, span.start));
    for (span, name) in found {
        diagnostics.push(Diagnostic::templated("unused-variable", span).with_bind("name", name));
    }
}

/// `deep-nesting`. Every enclosing branch is a condition the reader has to hold
/// while reading the innermost one, and past a handful nobody holds them all.
fn check_deep_nesting(mut found: Vec<(Span, usize)>, diagnostics: &mut Diagnostics) {
    found.sort_by_key(|(span, _)| (span.file.0, span.start));
    for (span, depth) in found {
        diagnostics.push(
            Diagnostic::templated("deep-nesting", span)
                .with_bind("depth", depth.to_string())
                .with_bind("limit", MAXIMUM_NESTING.to_string()),
        );
    }
}

/// `test-title-newline`. A title spanning lines is legal and reported — the
/// runner escapes it, so the one-line-per-`FAIL` shape holds — but the report
/// then shows `\n` where the author meant a line break, and nothing else in the
/// output is prose that wraps.
///
/// A warning rather than an error, because it is a matter of taste about the
/// text and not a rule about the program: `duplicate-test` is the rule.
fn check_test_titles(own: PackageId, analysis: &Part<'_>, diagnostics: &mut Diagnostics) {
    let mine = modules_of(analysis, own);
    for case in analysis.tests_of(&mine) {
        if !case.name.contains('\n') {
            continue;
        }
        diagnostics.push(
            Diagnostic::templated("test-title-newline", case.span)
                .with_bind("quoted_title", format!("{:?}", case.name)),
        );
    }
}

/// `dead-code`. Production code is reached from a library's surface or from a
/// binary's `main`. Inside a library, `export` means "visible to the rest of
/// this library" and `lib.buri` decides what leaves it, so an `export` that
/// `lib.buri` does not re-export and no sibling module imports is reached by
/// nothing at all — it is dead, whatever the word in front of it says.
///
/// Only module-level items. A field's or a variant's `export` is about the
/// shape of a type, and asking whether it is "reached" is a different question.
///
/// **A `testing/` module is asked the same question against its own surface.**
/// Test-only code is code, and an `export` under `testing/` that
/// `testing/lib.buri` does not carry and no module beside it imports is
/// reached by nothing either — a fake nobody can name is a fake nobody uses.
/// The only thing that changes is which file the fix names. What keeps a live
/// helper quiet is the ordinary evidence: a test source importing
/// `//lib/money/testing` names what it takes, and every one of those names
/// lands in `wanted` below, so a fixture a suite in this package uses is used.
///
/// **A test source is not asked, and cannot be.** A test source may not
/// `export` (TESTING.md, "What a test can reach"), so there is no declaration
/// in one for this rule to have an opinion about — and a `test` declaration is
/// a root by definition: the runner reaches it, and nothing in the program has
/// to.
fn check_dead_code(
    session: &Session,
    target: TargetId,
    analysis: &Part<'_>,
    unchecked: &Unchecked,
    held: &Held,
    diagnostics: &mut Diagnostics,
) {
    // A binary has no surface — nothing may import its modules — so the rule
    // does not apply to one.
    if target.kind != RuleKind::Library {
        return;
    }
    let own = target.package;
    // What reaches an export is written at the top of a module — `lib.buri`'s
    // re-exports, and what a sibling imports — so one module of the package
    // the parser did not read whole is enough to make a live name look
    // unreached: the import that reaches it may be in the run of declarations
    // the parser skipped, and a name nothing in the tree mentions is not a
    // name nothing uses.
    if modules_of(analysis, own)
        .iter()
        .any(|m| unchecked.module(*m))
    {
        return;
    }
    let Some(surface) = analysis.checked.surfaces.get(&own) else {
        return;
    };
    let surface: BTreeSet<&str> = surface.iter().map(String::as_str).collect();
    let testing = testing_surface(session, analysis, own);
    let testing: Option<BTreeSet<&str>> = testing
        .as_ref()
        .map(|names| names.iter().map(String::as_str).collect());

    // What a sibling module inside the same package imports or re-exports, and
    // which sibling modules are taken whole by `import * as x`. A namespace
    // import reaches every name its target exports, so the rule cannot say
    // anything about that one module — but it still applies to the others.
    let mut wanted: BTreeSet<&str> = BTreeSet::new();
    let mut taken_whole: BTreeSet<&str> = BTreeSet::new();
    let mut resolved = 0;
    for m in analysis.package_modules(own) {
        for item in &m.ast.items {
            let (path, specs) = match item {
                crate::parsing::tree::Item::Import(i) => match &i.clause {
                    crate::parsing::tree::ImportClause::Named(sp) => (&i.path, sp),
                    crate::parsing::tree::ImportClause::Namespace(_) => {
                        taken_whole.insert(i.path.as_str());
                        continue;
                    }
                },
                crate::parsing::tree::Item::ReExport(r) => (&r.path, &r.specs),
                _ => continue,
            };
            // Only a path into this package can be answered here, and which
            // package a path is in needs no disk; whether the file is there
            // does, and is asked only of those.
            if session.workspace.package_of_path(path) != Some(own) {
                continue;
            }
            resolved += 1;
            if session.workspace.resolve_module(path).is_err() {
                continue;
            }
            for sp in m.ast.tree.list(*specs) {
                wanted.insert(m.ast.tree.name(sp.name));
            }
        }
    }
    crate::profile::work(crate::profile::Work::ImportsResolvedForDeadCode, resolved);

    for m in analysis.package_modules(own) {
        // A surface file is the answer rather than the question: `lib.buri` and
        // the `testing/lib.buri` beside it publish what they declare as much as
        // what they re-export, so a declaration in one is on the surface by
        // construction and `published` below exempts it.
        //
        // Which file decides whether this module's exports leave the package.
        // A test source has neither: it exports nothing and nothing may import
        // it, so there is no declaration here to ask about.
        let (published, decides) = match m.role {
            crate::compiler::modules::Role::Source => (&surface, "lib.buri"),
            crate::compiler::modules::Role::TestOnly => match &testing {
                Some(names) => (names, "testing/lib.buri"),
                None => continue,
            },
            _ => continue,
        };
        // A generated module is not a file anybody can edit, so neither of the
        // two fixes this rule offers exists for one. A `.proto` schema exports
        // the whole of what it declares — that is what a schema *is* — and
        // `lib.buri` re-exports the part of it the library means to publish.
        if is_generated(m) {
            continue;
        }
        if taken_whole.contains(m.path.as_str()) {
            continue;
        }
        for item in &m.ast.items {
            let Some((name, span)) = exported_name(&m.ast.tree, item) else {
                continue;
            };
            if published.contains(name)
                || wanted.contains(name)
                || held.elsewhere(analysis, m.id, name)
            {
                continue;
            }
            let lib = session.workspace.file_in(own, decides);
            diagnostics.push(
                Diagnostic::templated("dead-code", span)
                    .with_bind("name", name)
                    .with_bind("library_file", lib),
            );
        }
    }
}

/// `unused-type`, `unused-field` and `unused-variant`: the shapes a package
/// declares and never uses.
///
/// **A type is used two ways, and the union of them is the answer.** It is used
/// when the package's own code *writes its name down* somewhere that is not its
/// own declaration or an `impl`/`derive` block written about it, and it is used
/// when a body *builds or matches a value of it* without naming it at all.
/// Neither half is enough on its own: the name scan cannot see a `.Variant`
/// shorthand or an anonymous struct literal, which name nothing, and the typed
/// tree cannot see a type mentioned only in an alias nobody expands. Their
/// union over-approximates use, which is the safe direction for a rule nobody
/// can turn off — the trade [`check_unused_imports`] already makes, and for the
/// same reason.
///
/// A type's own `impl` and `derive` blocks are not uses of it. They describe
/// the shape rather than reach for it, and without that a dead type with a
/// method on it would never be reported. The exclusion is by name and by
/// extent, so the *other* names those blocks mention are ordinary uses.
///
/// **A field is used when something reads it**, which is `s.field` or a pattern
/// that binds it. Filling one in at a literal is a write: a field every literal
/// supplies and nothing ever consults is the finding, which is why
/// `Option`-field elision changes nothing here — a field the author no longer
/// has to write is still a field nobody reads. A `derive` reads every field at
/// once and leaves no projection behind to find, and it counts: it is a fold
/// over the whole type definition (SPEC 5.12.3). `S { f: _ }` is a mention rather
/// than a read — that is how a reader says they do not need it, and it is what
/// `_` says in a `let`.
///
/// **A variant is used when something builds it or names it in a pattern.** A
/// `_` arm names no variant, so an enum matched only by wildcard has nothing
/// keeping its variants alive; `.Increment` names one without naming its enum,
/// which is why the evidence is the typed tree rather than the token. A
/// `derive` does *not* rescue a variant, and the asymmetry with a field is the
/// question rather than an inconsistency: a derived fold reads every field's
/// *value*, and it puts a value into no *case*.
///
/// **What is exempt is what the repository cannot see the whole of.** A name
/// `lib.buri` puts on the library's surface is public API — a consumer outside
/// this repository may name it, build it and read it — so a surfaced type, the
/// *exported* fields of one, and the variants of one are not reported. That is
/// the stance [`check_dead_code`] already takes, and it is what makes a
/// package-local census a complete one: a type the surface does not carry is
/// visible only inside its own package, and the package is entirely in front of
/// this analysis. A non-exported field is private to its declaring module even
/// on a published type, so it is still asked about. A binary has no surface at
/// all, and nothing in one is exempt.
///
/// **A shape declared under `testing/` is measured against the testing
/// surface**, which is `testing/lib.buri`. The reasoning is the same one word
/// for word — a name that file carries may be built and read by a test suite
/// in a package this analysis never loaded — and the two surfaces are kept
/// apart rather than merged so that a name on one of them cannot exempt a
/// declaration the other publishes.
///
/// **One finding per dead shape.** A type nothing uses has no read fields and
/// no matched variants by construction, so it is reported once rather than once
/// per member. For the same reason a declaration [`check_dead_code`] has
/// already reported is left alone: "nothing reaches this export" is the
/// stronger claim and the one carrying the `lib.buri` fix, and that rule is
/// asked first so that this one can see what it said.
///
/// **What silences it, and how far.** Two different doubts, and each is scoped
/// to what it actually costs.
///
/// A module whose account of what it reaches is short — an [`Unchecked`] module
/// — puts the library's *surface* in doubt, and the surface is the whole of
/// what an unresolved `export` line can cost this rule. A name that line may
/// have published is a name that may be exempt, so nothing is reported about
/// any **exported** declaration while the doubt stands. It reaches no further
/// than that, and the reason is worth stating: a declaration the parser skipped
/// and an import that did not resolve are both still *text*, and this rule's
/// other half reads text — a use inside either is counted like any other. What
/// cannot be recovered from the text is which names `lib.buri` meant to
/// publish, and a name with no `export` on it was never one of them.
///
/// A body that did not check is narrower than that, and this is where the rule
/// parts company with `check_dead_code`. The checker stops where a body stops
/// making sense, so the reads written under that point are gone from the typed
/// tree — but they are still *in the file*, and the lexer can see them. So the
/// doubt is per name rather than per package: an identifier appearing inside a
/// body that did not check, or in a run of declarations the parser skipped, is
/// a name that might be used there, and the type, field or variant it could be
/// naming is left alone. A name that appears nowhere in the unreadable text is
/// a name that text does not use, and the finding stands.
///
/// A type's own name doubts its members too: what a broken region holds might
/// be the `derive` that reads every field at once, and that line names the type
/// rather than any field of it.
fn check_unused_declarations(
    session: &Session,
    lexes: &Lexes<'_>,
    target: TargetId,
    analysis: &Part<'_>,
    (mine, census): (&BTreeSet<ModuleId>, &Census),
    (unchecked, spoken): (&Unchecked, &Spoken),
    diagnostics: &mut Diagnostics,
) {
    use crate::compiler::semantics::types::{StructForm, TyDef};

    let own = target.package;
    let tables = &analysis.checked.tables;
    let surface_in_doubt = mine.iter().any(|m| unchecked.module(*m));

    // What `dead-code` has already said, which is why it is asked first (see
    // `check_hygiene`). "Nothing reaches this export" is the stronger claim and
    // it is the one carrying the `lib.buri` fix, so a declaration it has spoken
    // about is left alone here — a reader meeting two warnings on one `struct`
    // has to work out that they are the same news.
    let spoken_for = spoken.with(diagnostics);

    let names = Names::of(lexes, analysis, mine, unchecked);
    let reportable = editable_modules_of(analysis, own);
    // A package with no library has no surface, and nothing in it is exempt.
    let surface = analysis.checked.surfaces.get(&own);
    // A shape declared under `testing/` is published by `testing/lib.buri`
    // rather than by `lib.buri`, and the consumer that justifies it is another
    // package's test suite — which this analysis never loaded. So the testing
    // surface exempts exactly as the library's does; without it, a fixture
    // written for somebody else's suite is reported as a field nothing reads.
    let testing = testing_surface(session, analysis, own);
    let published = |module: ModuleId, name: &str| -> bool {
        let role = analysis.loaded.modules.owner(module).map(|m| m.role);
        match role {
            Some(crate::compiler::modules::Role::TestOnly) => {
                testing.as_ref().is_some_and(|names| names.contains(name))
            }
            _ => surface.is_some_and(|names| names.contains(name)),
        }
    };

    let carried = carried_by_surface(analysis, mine, |module, name| {
        surface_in_doubt || published(module, name)
    });

    for id in analysis.tycons_of(&reportable) {
        let con = tables.tycons.get(id);
        if spoken_for(&(con.span.file.0, con.span.start, con.span.end))
            || names.doubted.contains(con.name.as_str())
        {
            continue;
        }
        // Published, or possibly published: either way this rule does not ask
        // about it, and neither does it ask about the exported fields and the
        // variants underneath, which are the shape a consumer reaches through.
        let exempt = con.exported && (surface_in_doubt || published(con.module, con.name.as_str()));
        // A type the surface only carries is one a consumer can hand in with
        // any case of it, so its variants are as public as the surface's own.
        let any_case = exempt || carried.contains(&id);
        if !census.built.contains(id) && !names.written.contains(con.name.as_str()) {
            if !exempt {
                diagnostics.push(
                    Diagnostic::templated("unused-type", con.span)
                        .with_bind("name", con.name.as_str()),
                );
            }
            continue;
        }
        match &con.def {
            // A tuple struct's fields have no names to report and no
            // declarations of their own to point at; `.0` is the whole of what
            // a reader writes, and the type is the finding.
            TyDef::Struct {
                fields,
                form: StructForm::Record,
            } => {
                // A `derive` is a fold over one type definition, so a type
                // that derives anything has every field of it read.
                if analysis.index.derived.contains(&id) {
                    continue;
                }
                for (i, f) in fields.iter().enumerate() {
                    if (exempt && f.exported)
                        || census.read.contains(&(id, i))
                        || names.doubted.contains(f.name.as_str())
                    {
                        continue;
                    }
                    diagnostics.push(
                        Diagnostic::templated("unused-field", f.span)
                            .with_bind("type", con.name.as_str())
                            .with_bind("name", f.name.as_str()),
                    );
                }
            }
            TyDef::Enum { variants } if !any_case => {
                for (i, v) in variants.entries() {
                    if census.variants.contains(&(id, i)) || names.doubted.contains(v.name.as_str())
                    {
                        continue;
                    }
                    diagnostics.push(
                        Diagnostic::templated("unused-variant", v.span)
                            .with_bind("type", con.name.as_str())
                            .with_bind("name", v.name.as_str()),
                    );
                }
            }
            _ => {}
        }
    }
}

/// The package's types a consumer can reach: the ones the surface names, and
/// every type their exported fields, their variants and the signatures of the
/// surface's functions and of its types' exported methods carry. A consumer
/// can hand an exported `apply(s: Step)` any case of `Step`, so its variants
/// are as public as the function.
fn carried_by_surface(
    analysis: &Part<'_>,
    mine: &BTreeSet<ModuleId>,
    published: impl Fn(ModuleId, &str) -> bool,
) -> BTreeSet<crate::compiler::semantics::types::TyConId> {
    use crate::compiler::semantics::intern::{Ty, TyKindIn};
    use crate::compiler::semantics::types::TyDef;
    let tables = &analysis.checked.tables;
    let mut carried = BTreeSet::new();
    let mut pending: Vec<Ty> = Vec::new();
    for id in analysis.tycons_of(mine) {
        let con = tables.tycons.get(id);
        if con.exported && published(con.module, con.name.as_str()) {
            pending.push(Ty::con(id, []));
        }
    }
    let fns = analysis.fns_of(mine);
    let mut signed: BTreeSet<FnId> = BTreeSet::new();
    loop {
        while let Some(ty) = pending.pop() {
            match ty.kind() {
                TyKindIn::Con(id, args) => {
                    pending.extend(args.iter().copied());
                    if !carried.insert(*id) {
                        continue;
                    }
                    match &tables.tycons.get(*id).def {
                        TyDef::Struct { fields, .. } => {
                            pending.extend(fields.iter().filter(|f| f.exported).map(|f| f.ty));
                        }
                        TyDef::Enum { variants } => {
                            for (_, v) in variants.entries() {
                                pending.extend(v.fields.iter().map(|f| f.ty));
                            }
                        }
                        TyDef::Prim(_) => {}
                    }
                }
                TyKindIn::Array(elem) => pending.push(*elem),
                TyKindIn::Tuple(elems) => pending.extend(elems.iter().copied()),
                TyKindIn::Fn(params, ret) => {
                    pending.extend(params.iter().copied());
                    pending.push(*ret);
                }
                _ => {}
            }
        }
        let before = signed.len();
        for &fid in &fns {
            let f = tables.fns.get(fid);
            if !f.exported || signed.contains(&fid) {
                continue;
            }
            let reached = match f.self_ty {
                Some(owner) => carried.contains(&owner),
                None => published(f.module, f.name.as_str()),
            };
            if reached {
                signed.insert(fid);
                pending.extend(f.params.iter().map(|p| p.ty));
                pending.push(f.ret);
            }
        }
        if signed.len() == before {
            return carried;
        }
    }
}

/// What the package's own text says, in one pass of the lexer over it.
///
/// Deliberately syntactic, exactly as [`check_unused_imports`] is. Reading
/// tokens is what makes it total — there is no type position it can forget —
/// and a name that happens to be spelled the same as something else silences a
/// finding rather than producing a wrong one. It is also what survives a
/// mistake: a declaration the parser skipped and a body the checker stopped
/// inside are both still text, and the lexer reads them the same as the rest.
///
/// A generated module is not scanned. It declares and uses the types of one
/// schema and nothing else, so there is no hand-written type whose only use
/// could be inside one, and none of its own declarations is reported.
struct Names<'s> {
    /// Every name written down somewhere that is not the declaration of a type
    /// of that name, nor an `impl` or `derive` block about one.
    written: crate::hash::Set<&'s str>,
    /// Every name written down inside text the checker or the parser could not
    /// read: a body that did not check, or a run of declarations the parser
    /// skipped. Nothing is reported about one of these, because the use that
    /// would have answered for it may be exactly what went missing.
    doubted: crate::hash::Set<&'s str>,
}

impl<'s> Names<'s> {
    fn of(
        lexes: &Lexes<'s>,
        analysis: &crate::compiler::driver::Analysis,
        mine: &BTreeSet<ModuleId>,
        unchecked: &Unchecked,
    ) -> Names<'s> {
        let mut names = Names {
            written: crate::hash::Set::default(),
            doubted: crate::hash::Set::default(),
        };
        for m in &analysis.loaded.modules {
            if !mine.contains(&m.id) || is_generated(m) {
                continue;
            }
            let unreadable = unchecked.unreadable(lexes, m);
            let read = Text::of(lexes, m);
            let text = lexes.text(m.file);
            let name_at = |at: Span| text.get(at.start as usize..at.end as usize).unwrap_or("");
            // Nothing in doubt: what the module writes is what its text says,
            // and the text kept that from the last pass.
            if unreadable.is_empty() {
                names
                    .written
                    .extend(read.undeclared.iter().map(|at| name_at(*at)));
                continue;
            }
            let owned = Owned::of(m);
            let mut compared = 0usize;
            for at in idents_of(&lexes.lexical(m), m.file) {
                let name = name_at(at);
                if unreadable
                    .iter()
                    .any(|r| at.start >= r.start && at.end <= r.end)
                {
                    names.doubted.insert(name);
                }
                if !owned.declares(name, at, &mut compared) {
                    names.written.insert(name);
                }
            }
            crate::profile::work(crate::profile::Work::DeclarationsCompared, compared);
        }
        names
    }
}

/// The types a module declares, each with the extent its own mentions of
/// itself sit in: a type's declaration, its `impl` blocks, and the type a
/// `derive` is for.
struct Owned<'m> {
    /// By start. Each is inside one item, and items do not overlap.
    by_start: Vec<(&'m str, Span)>,
}

impl<'m> Owned<'m> {
    fn of(m: &'m ModuleData) -> Owned<'m> {
        use crate::parsing::tree::Item;
        let mut owned: Vec<(&str, Span)> = Vec::new();
        for item in &m.ast.items {
            match item {
                Item::Struct(d) => owned.push((m.ast.tree.name(d.name), d.span)),
                Item::Enum(d) => owned.push((m.ast.tree.name(d.name), d.span)),
                // The whole block: a type's methods are part of the shape,
                // so the constructor an unused type calls inside its own
                // `impl` is not a use of it.
                Item::Impl(d) => {
                    owned.extend(m.ast.tree.type_head(d.self_ty).map(|name| (name, d.span)))
                }
                // Only the type the `derive` is *for*. The traits it names
                // are uses of those traits like any other mention.
                Item::Derive(d) => {
                    let span = m.ast.tree.type_span(d.self_ty);
                    owned.extend(m.ast.tree.type_head(d.self_ty).map(|name| (name, span)));
                }
                _ => {}
            }
        }
        owned.sort_by_key(|(_, range)| (range.start, range.end));
        Owned { by_start: owned }
    }

    /// Whether the token `name` at `at` is a type's mention of itself.
    /// Each declaration compared is tallied in `compared`.
    fn declares(&self, name: &str, at: Span, compared: &mut usize) -> bool {
        // Declarations do not overlap, so the one that can hold a token is
        // the last to start at or before it.
        let after = self.by_start.partition_point(|(_, range)| {
            *compared += 1;
            range.start <= at.start
        });
        after
            .checked_sub(1)
            .and_then(|i| self.by_start.get(i))
            .is_some_and(|(owner, range)| *owner == name && at.end <= range.end)
    }
}

/// A set of type constructors, asked and added to once for every expression
/// a census walks: a bit an id says whether it is in, and the ids list in the
/// order they came.
#[derive(Default)]
struct Cons {
    bits: Vec<u64>,
    ids: Vec<TyConId>,
}

impl Cons {
    fn insert(&mut self, con: TyConId) {
        let (word, bit) = (con.index() / 64, 1u64 << (con.index() % 64));
        if self.bits.len() <= word {
            self.bits.resize(word + 1, 0);
        }
        let ids = &mut self.ids;
        self.bits
            .get_mut(word)
            .filter(|w| **w & bit == 0)
            .into_iter()
            .for_each(|w| {
                *w |= bit;
                ids.push(con);
            });
    }

    fn contains(&self, con: TyConId) -> bool {
        let (word, bit) = (con.index() / 64, 1u64 << (con.index() % 64));
        self.bits.get(word).is_some_and(|w| w & bit != 0)
    }

    fn iter(&self) -> impl Iterator<Item = TyConId> + '_ {
        self.ids.iter().copied()
    }
}

/// What a package's own bodies do with the types the package declares.
///
/// Read by [`check_unused_declarations`], and the half of its question the
/// tokens cannot answer: what is built or matched without being written down,
/// and which fields are read.
#[derive(Default)]
struct Census {
    /// Types a value of which is built, matched, or held by an expression.
    built: Cons,
    /// `(type, field)` read: projected out, or bound by a pattern.
    read: crate::hash::Set<(crate::compiler::semantics::types::TyConId, usize)>,
    /// `(type, variant)` built or named by a pattern.
    variants: crate::hash::Set<(
        crate::compiler::semantics::types::TyConId,
        crate::compiler::semantics::types::VariantId,
    )>,
    /// The type the body being walked belongs to, whose own mentions of itself
    /// are not uses of it. See [`check_unused_declarations`].
    owner: Option<crate::compiler::semantics::types::TyConId>,
    /// Every type the body being walked holds a value of, its own included:
    /// what [`Held`] keeps for the body's module. `None` outside a body.
    holding: Option<Cons>,
    /// The types the body being walked has mentioned, each of which says the
    /// same thing the next time: see [`Mentioned`].
    mentioned: Mentioned,
}

/// The types a body has mentioned, as far as a fixed table remembers them.
///
/// A slot a type's identity picks holds the last type there and the body that
/// mentioned it, so a body starts with nothing remembered without clearing
/// anything. Two types that share a slot evict each other, and the one evicted
/// is read again the next time: reading a type adds what it already added, so
/// forgetting costs time and never changes an answer. Empty until a body is
/// walked, because a census of a constant alone mentions too little to pay
/// for the table.
#[derive(Default)]
struct Mentioned {
    slots: Vec<(usize, u32)>,
    /// Which body is being walked, counting from 1.
    body: u32,
}

impl Mentioned {
    const SLOTS: usize = 1024;

    /// Forgets every type, for the next body.
    fn next_body(&mut self) {
        self.slots.resize(Self::SLOTS, (0, 0));
        self.body += 1;
    }

    /// Whether `ty` is new to this body, remembering it.
    fn first(&mut self, ty: crate::compiler::semantics::types::Ty) -> bool {
        let key = (ty.identity(), self.body);
        // The identity is an address, so its low bits are alignment.
        let at = (key.0 >> 4) % Self::SLOTS;
        let Some(slot) = self.slots.get_mut(at) else {
            return true;
        };
        std::mem::replace(slot, key) != key
    }
}

impl Census {
    /// What `own`'s bodies, `mine`, and the target's constants do with
    /// `own`'s types. Only `own`'s types are asked about, so a constant whose
    /// value says nothing about them is not walked.
    ///
    /// One walk of the bodies answers [`Held`] too, which is the same walk
    /// with nobody's own mentions left out, and [`Walked`]: every other rule
    /// that reads a body a node at a time.
    fn of<'a>(
        analysis: &Part<'a>,
        own: PackageId,
        mine: &BTreeSet<ModuleId>,
        unchecked: &Unchecked,
    ) -> (Census, Held, Walked<'a>) {
        let mut held: std::collections::BTreeMap<ModuleId, Cons> =
            std::collections::BTreeMap::new();
        let tables = &analysis.checked.tables;
        let mut walk = Walk {
            analysis: analysis.whole,
            census: Census::default(),
            walked: Walked::default(),
            read: Vec::new(),
            bound: Vec::new(),
            ctx: None,
            ctx_read: false,
            bounds: None,
            nodes: 0,
            gave_up: false,
        };
        for (fid, body) in analysis.bodies_of(mine) {
            let info = tables.fn_info(fid);
            let census = &mut walk.census;
            census.owner = info.self_ty;
            census.mentioned.next_body();
            census.holding = Some(held.remove(&info.module).unwrap_or_default());
            // The shape rules ask only what a person can edit, and the rules
            // that count reads only a body that checked.
            let editable = !is_generated(analysis.loaded.module(info.module));
            walk.body(fid, body, editable, editable && !unchecked.body(fid));
            held.insert(info.module, walk.census.holding.take().unwrap_or_default());
        }
        crate::profile::work(crate::profile::Work::NodesWalkedForLint, walk.nodes);
        let Walk {
            mut census, walked, ..
        } = walk;
        census.owner = None;
        census.mentioned.next_body();
        let checked = &analysis.checked;
        // The index lists only constants that have values.
        let about = analysis.index.consts_about(analysis.whole, own);
        for (id, value) in about
            .iter()
            .filter_map(|id| Some((*id, checked.const_as_written(*id)?)))
        {
            // Only this target's: a dependent's constant may build one of this
            // package's types, and the dependent is not this target's code.
            if analysis.holds(tables.const_(id).module) {
                census.walk(value);
            }
        }
        (census, Held { by_module: held }, walked)
    }

    /// Every type something here says anything about.
    fn touched(&self) -> impl Iterator<Item = TyConId> + '_ {
        self.built
            .iter()
            .chain(self.read.iter().map(|(con, _)| *con))
            .chain(self.variants.iter().map(|(con, _)| *con))
    }

    fn walk(&mut self, root: &typed::Expr) {
        typed::walk(root, &mut |e| self.node(e));
    }

    /// What one expression says. `typed::walk` does not descend into
    /// patterns, so the arms and the `let`s are taken here where the
    /// expression carrying them is met.
    fn node(&mut self, e: &typed::Expr) {
        self.mention(&e.ty);
        match &e.kind {
            typed::ExprKind::StructLit { con, .. } | typed::ExprKind::StructUpdate { con, .. } => {
                self.builds(*con)
            }
            typed::ExprKind::EnumLit { con, variant, .. } => {
                self.builds(*con);
                self.variants.insert((*con, *variant));
            }
            typed::ExprKind::Field { base, index } => {
                // A field is read off a struct, which has a head.
                self.read
                    .extend(base.ty.head().map(|con| (con, index.index())));
            }
            typed::ExprKind::Match { arms, .. } => {
                for a in arms {
                    self.pattern(&a.pattern);
                }
            }
            typed::ExprKind::Block { stmts, .. } => {
                for s in stmts {
                    if let typed::Stmt::Let { pattern, .. } = s {
                        self.pattern(pattern);
                    }
                }
            }
            _ => {}
        }
    }

    fn pattern(&mut self, p: &typed::Pattern) {
        self.mention(&p.ty);
        match &p.kind {
            typed::PatKind::Struct { con, fields } => {
                self.builds(*con);
                for f in fields {
                    if !matches!(f.pattern.kind, typed::PatKind::Wild) {
                        self.read.insert((*con, f.index.index()));
                    }
                    self.pattern(&f.pattern);
                }
            }
            typed::PatKind::Variant {
                con,
                variant,
                fields,
            } => {
                self.builds(*con);
                self.variants.insert((*con, *variant));
                for f in fields {
                    self.pattern(&f.pattern);
                }
            }
            typed::PatKind::Tuple(ps) | typed::PatKind::Or(ps) => {
                ps.iter().for_each(|p| self.pattern(p));
            }
            typed::PatKind::Array { elems, .. } => elems.iter().for_each(|p| self.pattern(p)),
            typed::PatKind::Bind { sub: Some(s), .. } => self.pattern(s),
            _ => {}
        }
    }

    fn builds(&mut self, con: TyConId) {
        if let Some(holding) = &mut self.holding {
            holding.insert(con);
        }
        if self.owner != Some(con) {
            self.built.insert(con);
        }
    }

    fn mention(&mut self, ty: &crate::compiler::semantics::types::Ty) {
        if self.mentioned.first(*ty) {
            self.reach(*ty);
        }
    }

    /// Every type constructor a type is written in terms of, itself included,
    /// is built.
    fn reach(&mut self, ty: crate::compiler::semantics::types::Ty) {
        use crate::compiler::semantics::types::TyKind;
        match ty.kind() {
            TyKind::Con(id, args) => {
                self.builds(*id);
                args.iter().for_each(|a| self.reach(*a));
            }
            TyKind::Array(elem) => self.reach(*elem),
            TyKind::Tuple(elems) => elems.iter().for_each(|t| self.reach(*t)),
            TyKind::Fn(params, ret) => {
                params.iter().for_each(|t| self.reach(*t));
                self.reach(*ret);
            }
            TyKind::Var(_)
            | TyKind::Param(_)
            | TyKind::Unit
            | TyKind::Ctx(..)
            | TyKind::SelfTy
            | TyKind::Error => {}
        }
    }
}

/// What one walk of each of a package's bodies says, besides the [`Census`],
/// for the rules that read a body a node at a time. A walk costs about as much
/// as most of these rules do, so they share one rather than taking one each.
///
/// Every body is walked for every rule, and each rule keeps what it found only
/// in the bodies it asks about. So each list is the one the rule's own walk
/// would have made, in the same order.
#[derive(Default)]
struct Walked<'a> {
    /// `unused-variable`: each local a `let` binds and nothing reads, in the
    /// order of the bodies and then of the locals.
    unused: Vec<(Span, String)>,
    /// `ignored-result`: each call to `core/result.ignore`.
    ignored: Vec<Span>,
    /// `hand-rolled-ignore`: each `match` that drops a `Result` by hand.
    discards: Vec<Span>,
    /// `deep-nesting`: each construct past the limit, and how deep it sits.
    nested: Vec<(Span, usize)>,
    /// `unused-context` and `unused-context-bound`: what each body with a
    /// `ctx` parameter that both rules ask about does with it.
    contexts: crate::hash::Map<FnId, Context<'a>>,
}

/// What a body does with its `ctx` parameter: only one an `impl` does not
/// supply, in a body that checked.
struct Context<'a> {
    param: &'a crate::compiler::semantics::types::ParamInfo,
    /// Whether anything in the body names the parameter's local.
    read: bool,
    /// Which of the parameter's bounds the body exercises, where its type is a
    /// type parameter with an effect among its bounds: see [`Bounds`].
    used: BTreeSet<crate::compiler::semantics::types::TraitId>,
}

/// The walk behind [`Walked`], and what it holds about the body it is in.
struct Walk<'a> {
    analysis: &'a crate::compiler::driver::Analysis,
    census: Census,
    walked: Walked<'a>,
    /// One flag a local of the body: whether it is read.
    read: Vec<bool>,
    /// The locals the body's `let`s bind.
    bound: Vec<crate::compiler::semantics::types::LocalId>,
    /// The body's `ctx` parameter's local, where [`Context`] asks about it.
    ctx: Option<crate::compiler::semantics::types::LocalId>,
    ctx_read: bool,
    bounds: Option<Bounds<'a>>,
    nodes: usize,
    /// Whether the body holds an expression the checker gave up on. One with
    /// no error in the body is a use of something a parse error elsewhere left
    /// a guess, a struct cut short say, and the reads under it are lost.
    gave_up: bool,
}

impl<'a> Walk<'a> {
    /// Walks one body. `editable` is whether a person can edit it, which is
    /// what the shape rules ask; `readable` is that and that it checked,
    /// which is what the rules that count reads ask.
    fn body(&mut self, fid: FnId, body: &'a typed::Body, editable: bool, readable: bool) {
        use crate::compiler::semantics::types::{ParamRole, TyKind};
        let tables = &self.analysis.checked.tables;
        let info = tables.fn_info(fid);
        self.read.clear();
        self.read.resize(body.locals.len(), false);
        self.bound.clear();
        self.gave_up = false;
        // An `impl`'s signature is its trait's, so neither context rule asks
        // about one.
        let param = (info.params.iter().zip(&body.params))
            .find(|(p, _)| p.role == ParamRole::Ctx)
            .filter(|_| readable && info.impl_of.is_none());
        self.ctx = param.map(|(_, local)| *local);
        self.ctx_read = false;
        // A type parameter indexes its function's generics.
        self.bounds = param
            .and_then(|(p, _)| match p.ty.kind() {
                TyKind::Param(gi) => info.generics.get(*gi as usize).map(|g| (*gi, g)),
                _ => None,
            })
            .filter(|(_, g)| g.bounds.iter().any(|b| tables.trait_(*b).is_effect))
            .map(|(gi, g)| Bounds::of(body, gi, &g.bounds));
        let (ignored, discards, nested) = (
            self.walked.ignored.len(),
            self.walked.discards.len(),
            self.walked.nested.len(),
        );
        self.visit(&body.expr, 0, false);
        let readable = readable && !self.gave_up;
        if !editable {
            self.walked.ignored.truncate(ignored);
            self.walked.nested.truncate(nested);
        }
        if !readable {
            self.walked.discards.truncate(discards);
            return;
        }
        let mut unread = vec![false; body.locals.len()];
        for local in &self.bound {
            if let (Some(false), Some(flag)) = (
                self.read.get(local.index()).copied(),
                unread.get_mut(local.index()),
            ) {
                *flag = true;
            }
        }
        self.walked.unused.extend(
            (body.locals.iter().zip(&unread))
                .filter(|(_, unread)| **unread)
                .map(|(l, _)| (l.span, l.name.to_string())),
        );
        if let Some((param, _)) = param {
            let context = Context {
                param,
                read: self.ctx_read,
                used: self.bounds.take().map(|b| b.used).unwrap_or_default(),
            };
            self.walked.contexts.insert(fid, context);
        }
    }

    /// Walks `e`, outermost first, at `depth` branch bodies deep for
    /// `deep-nesting`. `reported` is what keeps one deep nest from being one
    /// finding per level: once a construct has been reported, the levels under
    /// it are the same finding.
    fn visit(&mut self, e: &'a typed::Expr, depth: usize, reported: bool) {
        self.nodes += 1;
        self.census.node(e);
        self.node(e);
        match &e.kind {
            typed::ExprKind::If { cond, then, else_ } => {
                self.visit(cond, depth, reported);
                let reported = self.nests(e, depth, reported);
                self.visit(then, depth + 1, reported);
                // `else if` continues a ladder rather than nesting inside one:
                // it is written at the same indentation and read as one
                // decision.
                let deeper = !matches!(else_.kind, typed::ExprKind::If { .. });
                self.visit(else_, depth + usize::from(deeper), reported);
            }
            typed::ExprKind::Match { scrutinee, arms } => {
                self.visit(scrutinee, depth, reported);
                let reported = self.nests(e, depth, reported);
                for a in arms {
                    if let Some(g) = &a.guard {
                        self.visit(g, depth, reported);
                    }
                    self.visit(&a.body, depth + 1, reported);
                }
            }
            // A lambda is a unit of reading of its own — extracting one is the
            // fix `deep-nesting` asks for — so its body starts again at nothing.
            typed::ExprKind::Lambda { body, .. } => self.visit(body, 0, false),
            _ => typed::children(e, &mut |c| self.visit(c, depth, reported)),
        }
    }

    /// Reports `e`, a branch at `depth`, where it is the outermost construct
    /// past the limit, and answers whether the levels under it are reported.
    fn nests(&mut self, e: &typed::Expr, depth: usize, reported: bool) -> bool {
        if depth >= MAXIMUM_NESTING && !reported {
            self.walked.nested.push((e.span, depth + 1));
            return true;
        }
        reported
    }

    fn node(&mut self, e: &'a typed::Expr) {
        match &e.kind {
            typed::ExprKind::Local(local) => {
                self.reads(*local);
                self.ctx_read |= self.ctx == Some(*local);
            }
            // A capture reads the local it captures, whatever the lambda's body
            // then does with it.
            typed::ExprKind::Lambda { captures, .. } => {
                captures.iter().for_each(|local| self.reads(*local))
            }
            typed::ExprKind::Block { stmts, .. } => {
                for s in stmts {
                    if let typed::Stmt::Let { pattern, .. } = s {
                        pattern.binds(&mut self.bound);
                    }
                }
            }
            typed::ExprKind::CallFn { func, .. } => {
                let info = self.analysis.checked.tables.fn_info(func.id);
                let module = || &self.analysis.loaded.module(info.module).path;
                if info.name == "ignore" && module() == "core/result" {
                    self.walked.ignored.push(e.span);
                }
            }
            typed::ExprKind::Match { scrutinee, arms }
                if discards_by_hand(self.analysis, scrutinee, arms) =>
            {
                self.walked.discards.push(e.span);
            }
            typed::ExprKind::Error => self.gave_up = true,
            _ => {}
        }
        if let Some(bounds) = &mut self.bounds {
            bounds.note(self.analysis, e);
        }
    }

    fn reads(&mut self, local: crate::compiler::semantics::types::LocalId) {
        (self.read.get_mut(local.index()).into_iter()).for_each(|flag| *flag = true);
    }
}

/// The types each of a package's modules builds, matches or holds a value of
/// in its own bodies, read off the typed tree by [`Census`].
///
/// It answers the one question a token scan cannot: a module that matches
/// `.Circle(r)` on a field it reads uses the field's enum without writing its
/// name. [`check_dead_code`] counts that as the enum being reached from the
/// module doing it, and [`check_unused_imports`] counts it as a use of an
/// import of the enum's name.
struct Held {
    by_module: std::collections::BTreeMap<ModuleId, Cons>,
}

impl Held {
    /// Whether a module other than `declared_in` holds a value of the type
    /// `declared_in` declares under `name`.
    fn elsewhere(
        &self,
        analysis: &crate::compiler::driver::Analysis,
        declared_in: ModuleId,
        name: &str,
    ) -> bool {
        let tycons = &analysis.checked.tables.tycons;
        self.by_module
            .iter()
            .filter(|(m, _)| **m != declared_in)
            .any(|(_, cons)| {
                cons.iter().any(|con| {
                    let c = tycons.get(con);
                    c.module == declared_in && c.name == name
                })
            })
    }
}

/// A module the toolchain wrote rather than a person: one generated from a
/// `.proto` schema, or one a `generators` entry produced. The hygiene rules ask
/// a person to make an edit, and there is no file here to edit.
///
/// Asked of the module rather than of its path, because a generator names its
/// own modules and the name says nothing: `db` is generated in one repository
/// and a hand-written `db.buri` in the next. What every generated module has in
/// common is the thing the rules actually care about — it belongs to a package,
/// and it came from no file.
///
/// Only ever asked of a package's own modules, so coming from no file is the
/// whole question.
fn is_generated(m: &crate::compiler::modules::ModuleData) -> bool {
    m.disk.is_none()
}

/// The name a module-level item exports, when it exports one.
fn exported_name<'t>(
    t: &'t crate::parsing::flat::Tree,
    item: &crate::parsing::tree::Item,
) -> Option<(&'t str, Span)> {
    use crate::parsing::tree::Item;
    let (exported, name) = match item {
        Item::Fn(d) => (d.exported, d.name),
        Item::Struct(d) => (d.exported, d.name),
        Item::Enum(d) => (d.exported, d.name),
        Item::TypeAlias(d) => (d.exported, d.name),
        Item::Let(d) => (d.exported, d.name),
        Item::Trait(d) => (d.exported, d.name),
        _ => return None,
    };
    exported.then_some((t.name(name), name.span))
}

/// `unused-import`. Deliberately syntactic: a name counts as used if it appears
/// as an identifier token anywhere outside the import statements themselves.
///
/// That over-approximates use, which is the safe direction for a rule nobody
/// can turn off — a shadowed binding or a field with the same spelling silences
/// the finding rather than producing a wrong one. Reading tokens rather than the
/// AST is what makes it total: there is no expression form it can forget.
///
/// The one use a token cannot show is a type this module's bodies build, match
/// or hold a value of without writing its name — `match (drawing.shape)` with
/// `.Circle(r)` arms. An import of that type's name counts as used too, which
/// is [`Held`]'s answer and over-approximates in the same safe direction.
fn check_unused_imports(
    lexes: &Lexes<'_>,
    read: &Text,
    analysis: &crate::compiler::driver::Analysis,
    unchecked: &Unchecked,
    m: &ModuleData,
    held: &Held,
    diagnostics: &mut Diagnostics,
) {
    // Every imported name written outside the import statements. A re-export
    // names what it exports, so it *is* a use.
    let used = &read.used;
    let text = lexes.text(m.file);
    // Where the toolchain could not read, a mistake that took the space from
    // between two tokens has glued them into one word — `match (io` with its
    // first two tokens swapped is `( matchio` — and the use is still written
    // there, at one end of the longer word.
    let unreadable = unchecked.unreadable(lexes, m);
    let glued: Vec<&str> = idents_of(&lexes.lexical(m), m.file)
        .filter(|at| {
            unreadable
                .iter()
                .any(|r| at.start >= r.start && at.end <= r.end)
        })
        .map(|at| text.get(at.start as usize..at.end as usize).unwrap_or(""))
        .collect();
    let written = |name: &str| {
        used.contains(name)
            || glued.iter().any(|word| {
                // The rest is empty only where the word is the name itself.
                let rest = word.strip_prefix(name).or_else(|| word.strip_suffix(name));
                rest.is_some_and(|rest| !rest.is_empty())
            })
    };
    let tycons = &analysis.checked.tables.tycons;
    let held_here: BTreeSet<&str> = held
        .by_module
        .get(&m.id)
        .into_iter()
        .flat_map(Cons::iter)
        .map(|con| tycons.get(con).name.as_str())
        .collect();
    let is_used = |sp: &crate::parsing::tree::ImportSpec| {
        written(m.ast.tree.name(sp.local())) || held_here.contains(m.ast.tree.name(sp.name))
    };

    for item in &m.ast.items {
        let crate::parsing::tree::Item::Import(i) = item else {
            continue;
        };
        let specs: Vec<(&str, Span, bool)> = match &i.clause {
            crate::parsing::tree::ImportClause::Named(specs) => m
                .ast
                .tree
                .list(*specs)
                .iter()
                .map(|sp| (m.ast.tree.name(sp.local()), sp.span, is_used(sp)))
                .collect(),
            crate::parsing::tree::ImportClause::Namespace(n) => {
                let name = m.ast.tree.name(*n);
                vec![(name, n.span, written(name))]
            }
        };
        // One edit per statement, not per name. Two adjacent unused names have
        // overlapping deletions — `A, ` and `, B` share the comma — and the
        // applier refuses on overlap rather than guessing. Rewriting the whole
        // clause has one answer whatever the pattern of unused names is.
        let survivors: Vec<String> = match &i.clause {
            crate::parsing::tree::ImportClause::Named(specs) => m
                .ast
                .tree
                .list(*specs)
                .iter()
                .filter(|sp| is_used(sp))
                .map(|sp| match sp.alias {
                    Some(a) => {
                        format!("{} as {}", m.ast.tree.name(sp.name), m.ast.tree.name(a))
                    }
                    None => m.ast.tree.name(sp.name).to_string(),
                })
                .collect(),
            crate::parsing::tree::ImportClause::Namespace(_) => Vec::new(),
        };
        let rewrite = if survivors.is_empty() {
            // Nothing is left, so the statement goes — and its line with it,
            // or `--fix` leaves a blank line where the import was.
            (i.span.start, line_end(text, i.span.end), String::new())
        } else {
            (
                i.span.start,
                i.span.end,
                format!("from \"{}\" import {{ {} }};", i.path, survivors.join(", ")),
            )
        };

        let mut first = true;
        for (name, span, used) in &specs {
            if *used {
                continue;
            }
            let mut d = Diagnostic::templated("unused-import", *span).with_bind("name", *name);
            // The edit rides on the first finding in the statement; the rest
            // are reported and carry none, because there is one edit between
            // them and it has already been claimed.
            if first {
                d = d.with_edit(
                    Span::new(m.file, rewrite.0 as usize, rewrite.1 as usize),
                    &rewrite.2,
                );
                first = false;
            }
            diagnostics.push(d);
        }
    }
}

/// The offset just past the newline ending the line `at` sits on.
fn line_end(text: &str, at: u32) -> u32 {
    let from = at as usize;
    match text.bytes().skip(from).position(|b| b == b'\n') {
        Some(offset) => (from + offset + 1) as u32,
        // The last line of a file need not end in a newline, and then the end
        // of the line is the end of the text.
        None => text.len() as u32,
    }
}

/// `ctx-rebinding`. `ctx` is the name a function's context arrives under, and
/// a `let` of that name where no context may be built is holding something
/// else — the binding creates no authority, so this is a convention rather
/// than a rule about what a program may do, and a convention is a lint.
///
/// The condition is the checker's: only it knows where a context may be built,
/// so it records the bindings and this reports the ones in the package's own
/// editable code (see [`Checked::ctx_rebindings`]).
///
/// **Which is why it never fires in a test source or under `testing/`, and why
/// that is an answer rather than a skip.** Both are places a context may be
/// *built* (SPEC 11.3), so a `let ctx = …` there is the real thing — the same
/// answer the rule gives inside `main`'s body, for the same reason. There is
/// nothing here that asks what kind of module it is looking at.
///
/// [`Checked::ctx_rebindings`]: crate::compiler::semantics::resolve::Checked::ctx_rebindings
fn check_ctx_rebindings(
    own: PackageId,
    analysis: &Part<'_>,
    unchecked: &Unchecked,
    diagnostics: &mut Diagnostics,
) {
    let mine: BTreeSet<crate::diagnostics::FileId> = analysis
        .package_modules(own)
        .into_iter()
        .filter(|m| !is_generated(m))
        .map(|m| m.file)
        .collect();
    // Where a context may be built is a question about the function's bounds,
    // so a signature that did not check is one this cannot answer.
    let mut found: Vec<Span> = analysis
        .checked
        .ctx_rebindings
        .iter()
        .copied()
        .filter(|span| mine.contains(&span.file) && !unchecked.at(*span))
        .collect();
    found.sort_by_key(|span| (span.file.0, span.start));
    for span in found {
        diagnostics.push(Diagnostic::templated("ctx-rebinding", span));
    }
}

/// `unused-context`. A `ctx` parameter is the whole of what a function is
/// allowed to do to the world, so a body that never reads it is a signature
/// saying "this touches the world" over code that does not — and the cost is
/// paid by the callers, every one of which has to be holding a context to make
/// the call.
///
/// **The body is the whole of the evidence, and one question answers it.**
/// There are two ways to use a context — hand it to a callee that asks for one,
/// or hand it to a function-typed parameter — and both read the parameter's
/// local. Performing an *effect* is the first of the two rather than a third of
/// its own: an effect is reached by handing the context to a function
/// (SPEC 10.2), so `io.println(ctx, x)` is an ordinary callee. So the rule is a
/// walk
/// for [`typed::ExprKind::Local`] naming `body.params[ctx_index]`, and it has
/// no other case to forget.
///
/// **There is no lambda-capture arm, and the invariant that makes one
/// unnecessary still holds.** A `ctx` parameter is put into
/// `Infer::effect_locals` by construction — `inference.rs`'s `check_body` does
/// it for every `ParamRole::Ctx` parameter unconditionally, over the comment
/// "`ctx` is one by construction — the `ctx` rule admits nothing else there" —
/// and `expressions.rs`'s lambda checker reports `lambda-captures-effect` for
/// any capture in that set. So a body whose `captures` list holds `ctx` has
/// already failed to check, and is skipped below with every other body that
/// did. [`typed::walk`] descends into a lambda's body regardless, so a read
/// written inside one would be found by the `Local` arm even if the language
/// ever allowed the capture.
///
/// **A body that did not check is answered from its text instead of going
/// quiet**, which is [`names_ctx`]: the tree is truncated at the failure and
/// the file is not, and a context has one spelling. `unused-variable` cannot do
/// that — a local's name is the author's — and this rule can, so it does.
///
/// Two declarations are not asked about:
///
/// * **one with no body.** A trait method's signature, an effect's operation
///   and the standard library's intrinsic declarations have no entry in
///   `checked.bodies` at all, so the loop over the bodies leaves them out by
///   construction rather than by a test.
/// * **one an `impl` supplies** (`impl_of.is_some()`). The signature is the
///   trait's, and an implementation cannot drop a parameter the trait
///   declared. Whether the *trait* needs it is a question about the trait.
fn check_unused_contexts(
    session: &Session,
    lexes: &Lexes<'_>,
    target: TargetId,
    analysis: &Part<'_>,
    (unchecked, contexts): (&Unchecked, &crate::hash::Map<FnId, Context<'_>>),
    diagnostics: &mut Diagnostics,
) {
    use crate::compiler::semantics::types::ParamRole;
    let mine = editable_modules_of(analysis, target.package);
    let mut compiled: std::collections::BTreeMap<ModuleId, bool> =
        std::collections::BTreeMap::new();
    let mut found: Vec<Unused> = Vec::new();
    for (fid, body) in analysis.bodies_of(&mine) {
        let info = analysis.checked.tables.fn_info(fid);
        if info.impl_of.is_some() {
            continue;
        }
        // A body binds a local for every parameter it declares.
        let Some((index, (param, _))) = info
            .params
            .iter()
            .zip(&body.params)
            .enumerate()
            .find(|(_, (p, _))| p.role == ParamRole::Ctx)
        else {
            continue;
        };
        // Once per module: the answer is about the file, and asking it costs a
        // scan of every source the package lists.
        let compiled = *compiled
            .entry(info.module)
            .or_insert_with(|| compiled_by(session, analysis, target, info.module));
        if !compiled {
            continue;
        }
        let lexical = lexes.lexical(analysis.loaded.modules.get(info.module));
        // A body that did not check has lost the reads written under whatever
        // it failed on, so the tree is not the evidence there and the text is.
        let used = if unchecked.body(fid) {
            names_ctx(&lexical, extent_of(info, body), param.span)
        } else {
            contexts.get(&fid).is_some_and(|c| c.read)
        };
        if used {
            continue;
        }
        found.push(Unused {
            param: param.span,
            func: fid,
            index,
            generic: context_type(
                lexes.text(info.span.file),
                &lexical,
                info,
                body,
                param,
                index,
            ),
        });
    }
    let mut edits = context_edits(session, analysis, unchecked, target, &found);
    // `bodies` is a map, so the order findings are met in is not the order they
    // are written in. Sorting here makes one run's report the same as the next.
    found.sort_by_key(|u| (u.param.file.0, u.param.start));
    for Unused {
        param: span,
        func: fid,
        ..
    } in found
    {
        let mut d = Diagnostic::templated("unused-context", span);
        for e in edits.remove(&fid).unwrap_or_default() {
            d = d.with_edit(e.at, &e.replacement);
        }
        diagnostics.push(d);
    }
}

/// A `ctx` parameter the body never reads, as `unused-context` found it.
struct Unused {
    param: Span,
    func: FnId,
    /// The parameter's position, which is the argument's at every call.
    index: usize,
    generic: Generic,
}

/// What becomes of the `ctx` parameter's type parameter once the parameter
/// goes.
enum Generic {
    /// The parameter's type is not one of the function's type parameters.
    None,
    /// Nothing else names it, so it goes too: left behind, a call would have
    /// nothing to determine it, and `()` is no context.
    Drop(Span),
    /// Something else names it, so deleting the parameter may leave calls with
    /// nothing to determine it. The finding stands with nothing applied.
    Shared,
}

/// [`Generic`] for `param`, the `index`th parameter of a function.
fn context_type(
    text: &str,
    lexical: &Lexical,
    info: &crate::compiler::semantics::types::FnInfo,
    body: &typed::Body,
    param: &crate::compiler::semantics::types::ParamInfo,
    index: usize,
) -> Generic {
    use crate::compiler::semantics::types::TyKind;
    let found = match param.ty.kind() {
        TyKind::Param(gi) => info.generics.get(*gi as usize).map(|g| (gi, g)),
        _ => None,
    };
    let Some((gi, generic)) = found else {
        return Generic::None;
    };
    let elsewhere = mentions_param(&info.ret, *gi)
        || info
            .params
            .iter()
            .enumerate()
            .any(|(i, p)| i != index && mentions_param(&p.ty, *gi));
    // A body names a type parameter only in text: an annotation, or type
    // arguments.
    // Only the declaration's own tokens, found by halving: a file of a thousand
    // findings scanned whole for each was quadratic.
    // A type parameter's name is an identifier, so only those are read.
    let extent = extent_of(info, body);
    let idents = &lexical.idents;
    let first = idents.partition_point(|at| at.start < extent.start);
    let named = (idents.get(first..).into_iter().flatten())
        .take_while(|at| at.end <= extent.end)
        .any(|at| {
            !(at.start >= generic.span.start && at.end <= generic.span.end)
                && !(at.start >= param.span.start && at.end <= param.span.end)
                && text.get(at.start as usize..at.end as usize) == Some(generic.name.as_str())
        });
    if elsewhere || named {
        Generic::Shared
    } else {
        Generic::Drop(generic.span)
    }
}

/// A declaration's whole text, from its name to the end of its body.
///
/// [`Unchecked::of`] and `unused-context` both read this region, and for the
/// same reason: an error on a parameter's type is as much a reason not to read
/// the body as one inside it, so the two questions have to be asked about one
/// region.
fn extent_of(info: &crate::compiler::semantics::types::FnInfo, body: &typed::Body) -> Span {
    Span::new(
        info.span.file,
        info.span.start.min(body.expr.span.start) as usize,
        info.span.end.max(body.expr.span.end) as usize,
    )
}

/// Whether the text of a declaration writes `ctx` anywhere but at the parameter
/// itself.
///
/// This is what the rule asks of a body that did not check, and it is why a
/// mistake somewhere in a function costs almost none of this rule's findings.
/// The typed tree is truncated at the expression the checker stopped on, so a
/// use written below it is gone — but **the text is not**, and a context has
/// exactly one spelling. There is no alias for `ctx`, no way to reach it
/// through a name of your own, and no way to capture it into a lambda
/// (`lambda-captures-effect`); writing the word is the whole of what using one
/// looks like. So the token is total evidence where the tree is partial, which
/// is the trade [`check_unused_imports`] already makes and states: reading
/// tokens rather than the tree is what leaves no expression form to forget.
///
/// Only a `ctx` after the parameter counts. Nothing before it in the
/// declaration can be spelled `ctx`, so the parameter's own occurrence is
/// excluded by position rather than by counting, and a signature written
/// across lines is read like any other.
fn names_ctx(lexical: &Lexical, extent: Span, param: Span) -> bool {
    let width = "ctx".len() as u32;
    lexical
        .ctx
        .iter()
        .any(|&start| start >= param.end && start + width <= extent.end)
}

/// Whether the target being linted is the rule that *compiles* this module.
///
/// A package holding a library and a binary is linted twice, and the two passes
/// see different halves of it: the binary's closure holds the library's
/// ordinary sources but not its test sources, and the library's pass holds
/// both. Every other body rule can ignore that, because a finding met twice is
/// deduplicated — but this one carries an edit, and the first pass to report is
/// the one whose edit survives. So the rule that compiles a declaration is the
/// one that answers for it, which is also the only pass that can see every call
/// the fix has to rewrite. The boundary is the rule's rather than the
/// directory's (BUILD-FILES.md: "rules inside a package do not reach into each
/// other"), which is the question [`Workspace::rule_of_file`] answers.
///
/// A file no rule lists is `unused-source`'s business rather than this one's:
/// every pass that can see it answers, and the report deduplicates.
///
/// [`Workspace::rule_of_file`]: crate::build::workspace::Workspace::rule_of_file
fn compiled_by(
    session: &Session,
    analysis: &crate::compiler::driver::Analysis,
    target: TargetId,
    module: ModuleId,
) -> bool {
    let m = analysis.loaded.module(module);
    match session.workspace.rule_of_module(target.package, &m.path) {
        Some(kind) => kind == target.kind,
        None => true,
    }
}

/// The bytes that delete a `ctx` parameter and the argument at every call site,
/// for each `(span, function, parameter index)` the rule found.
///
/// Empty — the finding stands with the page's sentence and nothing to apply —
/// wherever this pass cannot see the whole of the change. `--fix` and an
/// editor's quick fix both write without asking again, so half a rewrite is the
/// one outcome worth refusing: it leaves a repository that does not compile and
/// no longer holds the finding that would explain why.
///
/// The three refusals are each a call site this analysis cannot reach:
///
/// * **the library publishes the name.** A caller may be in a package this
///   analysis never loaded. That is [`check_dead_code`]'s stance and it is here
///   for the same reason — the surface is the whole of what makes a name
///   reachable from outside ("if it is not named in `lib.buri`, it is not
///   reachable from outside the library") — with `testing/lib.buri` counted
///   beside it, because any test source anywhere may import that one.
/// * **something takes the function as a value.** An [`typed::ExprKind::FnRef`]
///   is the function at its `Ty::Fn`, which is the type whatever asked for it
///   declared; deleting the parameter changes that type rather than a call.
/// * **the package did not check whole.** A body that failed has lost the calls
///   written under the failure, and a run of declarations the parser skipped may
///   hold one, so the list of call sites is short by an unknown amount.
///
/// One walk of the package answers every finding. A walk per finding made a
/// file of functions that never read their `ctx` quadratic to lint.
fn context_edits(
    session: &Session,
    analysis: &Part<'_>,
    unchecked: &Unchecked,
    target: TargetId,
    found: &[Unused],
) -> std::collections::BTreeMap<FnId, Vec<crate::diagnostics::Edit>> {
    let own = target.package;
    let tables = &analysis.checked.tables;
    let mut out = std::collections::BTreeMap::new();
    if found.is_empty() {
        return out;
    }
    let mine = editable_modules_of(analysis, own);
    if mine.iter().any(|m| unchecked.module(*m)) {
        return out;
    }
    let published = published_by(session, analysis, own);
    // Each function the fix may still answer for: its parameter's index, and
    // the edits so far, starting with the declaration's own.
    let mut wanted: std::collections::BTreeMap<FnId, (usize, Vec<crate::diagnostics::Edit>)> =
        std::collections::BTreeMap::new();
    // The functions whose type parameter goes too, so a call that writes type
    // arguments would be left with one too many.
    let mut typed_calls: BTreeSet<FnId> = BTreeSet::new();
    for unused in found {
        let info = tables.fn_info(unused.func);
        if published.contains(info.name.as_str()) {
            continue;
        }
        let Some(declaration) = dropped_from_list(session, unused.param) else {
            continue;
        };
        let mut edits = vec![declaration];
        match unused.generic {
            Generic::None => {}
            Generic::Shared => continue,
            Generic::Drop(at) => {
                let Some(generic) = dropped_from_generics(session, at) else {
                    continue;
                };
                edits.push(generic);
                typed_calls.insert(unused.func);
            }
        }
        wanted.insert(unused.func, (unused.index, edits));
    }
    if wanted.is_empty() {
        return out;
    }
    let mut refused: BTreeSet<FnId> = BTreeSet::new();
    for (fid, body) in analysis.bodies_of(&mine) {
        if unchecked.body(fid) {
            return out;
        }
        typed::walk(&body.expr, &mut |e| {
            crate::profile::work(crate::profile::Work::CallSitesSought, 1);
            match &e.kind {
                typed::ExprKind::FnRef(callee) => {
                    if wanted.contains_key(&callee.id) {
                        refused.insert(callee.id);
                    }
                }
                typed::ExprKind::CallFn { func: callee, args } => {
                    let Some((index, edits)) = wanted.get_mut(&callee.id) else {
                        return;
                    };
                    let arg = args.get(*index);
                    if typed_calls.contains(&callee.id)
                        && arg.is_some_and(|a| writes_type_arguments(session, e.span, a.span))
                    {
                        refused.insert(callee.id);
                        return;
                    }
                    match arg.and_then(|a| dropped_from_list(session, a.span)) {
                        Some(edit) => edits.push(edit),
                        None => {
                            refused.insert(callee.id);
                        }
                    }
                }
                _ => {}
            }
        });
    }
    for (func, (_, edits)) in wanted {
        if !refused.contains(&func) {
            out.insert(func, edits);
        }
    }
    out
}

/// Every name the package publishes: its `lib.buri` surface, and the
/// `testing/lib.buri` beside it, which a test source anywhere may import.
fn published_by(session: &Session, analysis: &Part<'_>, own: PackageId) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = analysis
        .checked
        .surfaces
        .get(&own)
        .map(|names| names.iter().cloned().collect())
        .unwrap_or_default();
    out.extend(testing_surface(session, analysis, own).unwrap_or_default());
    out
}

/// What `testing/lib.buri` publishes, and `None` where the package has no such
/// module in this analysis.
///
/// The testing surface is `lib.buri`'s opposite number for the test-only half
/// of a package, and every rule that exempts a published name has to count it:
/// a fake, a fixture or a matcher is written for **somebody else's** test
/// suite, so the reader that justifies it is a package this analysis never
/// loaded. That is exactly [`check_dead_code`]'s stance on `lib.buri`, applied
/// to the file that decides the same question one directory down.
///
/// The distinction between "no testing surface" and "a testing surface that
/// publishes nothing" is the reason for the `Option`: the first is a package
/// with no test-only code at all, and the second is one whose surface is empty
/// on purpose, where every `export` under `testing/` really is unreached.
fn testing_surface(
    session: &Session,
    analysis: &Part<'_>,
    own: PackageId,
) -> Option<BTreeSet<String>> {
    let path = session
        .workspace
        .package(own)
        .module_path("testing/lib.buri");
    let m = analysis
        .package_modules(own)
        .into_iter()
        .find(|m| m.path == path)?;
    let mut out = BTreeSet::new();
    for item in &m.ast.items {
        // Both halves of a surface, as `Checker::compute_surfaces` reads the
        // library's: the names this file re-exports from the modules beside it,
        // and the ones it declares and exports itself.
        match item {
            crate::parsing::tree::Item::ReExport(r) => {
                out.extend(
                    m.ast
                        .tree
                        .list(r.specs)
                        .iter()
                        .map(|sp| m.ast.tree.name(sp.name).to_string()),
                );
            }
            other => {
                if let Some((name, _)) = exported_name(&m.ast.tree, other) {
                    out.insert(name.to_string());
                }
            }
        }
    }
    Some(out)
}

/// One element of a comma-separated list, and the separator that goes with it.
///
/// Deleting `ctx: C` on its own leaves `fn f(, a: Int)`, so the separator is
/// half of the edit — and which separator it is depends on where in the list
/// the element sits: the comma *after* it when there is one, the comma *before*
/// it when the element is last, and neither when it is the only element. The
/// whitespace past a trailing comma goes with it, which is what makes one rule
/// right both for a list written on one line and for a list written down a
/// column.
///
/// The answer is read out of the text rather than off the neighbouring spans,
/// and the reason is the receiver: in `x.f(ctx)` the parameter before `ctx` is
/// `self`, whose span is `x` — three tokens back from the comma this would have
/// to find, with the method's name in between. The text has the punctuation in
/// it and the span table does not.
///
/// `None` when what sits between the element and its separator is anything
/// other than whitespace. That is a comment, near enough always, and this
/// deletes text rather than reformatting it: the one thing it must not do is
/// take a reader's sentence out with the parameter it was written about.
fn dropped_from_list(session: &Session, at: Span) -> Option<crate::diagnostics::Edit> {
    let text = session.map.text(at.file);
    let (start, end) = (at.start as usize, at.end as usize);
    let after = text.get(end..)?;
    let ahead = after.len() - after.trim_start().len();
    let next = after.get(ahead..)?.chars().next()?;
    if next == ',' {
        let past = after.get(ahead + 1..)?;
        let gap = past.len() - past.trim_start().len();
        return Some(deletion(at, start, end + ahead + 1 + gap));
    }
    if next != ')' {
        return None;
    }
    let behind = text.get(..start)?.trim_end();
    if behind.ends_with(',') {
        return Some(deletion(at, behind.len() - 1, end));
    }
    if behind.ends_with('(') {
        return Some(deletion(at, start, end));
    }
    None
}

/// One type parameter and the separator that goes with it, or the whole `<...>`
/// when it is the only one. `None` past anything but whitespace, as
/// [`dropped_from_list`].
fn dropped_from_generics(session: &Session, at: Span) -> Option<crate::diagnostics::Edit> {
    let text = session.map.text(at.file);
    let (start, end) = (at.start as usize, at.end as usize);
    let after = text.get(end..)?;
    let ahead = after.len() - after.trim_start().len();
    let next = after.get(ahead..)?.chars().next()?;
    if next == ',' {
        let past = after.get(ahead + 1..)?;
        let gap = past.len() - past.trim_start().len();
        return Some(deletion(at, start, end + ahead + 1 + gap));
    }
    if next != '>' {
        return None;
    }
    let behind = text.get(..start)?.trim_end();
    if behind.ends_with(',') {
        return Some(deletion(at, behind.len() - 1, end));
    }
    if behind.ends_with('<') {
        return Some(deletion(at, behind.len() - 1, end + ahead + 1));
    }
    None
}

/// Whether a call writes type arguments: a `<` between where the call starts
/// and its `ctx` argument. A `<` in an earlier argument counts too, which only
/// ever refuses a fix.
fn writes_type_arguments(session: &Session, call: Span, arg: Span) -> bool {
    session
        .map
        .text(call.file)
        .get(call.start as usize..arg.start as usize)
        .is_some_and(|t| t.contains('<'))
}

/// A deletion of `from..to` in the file `at` names.
fn deletion(at: Span, from: usize, to: usize) -> crate::diagnostics::Edit {
    crate::diagnostics::Edit {
        at: Span::new(at.file, from, to),
        replacement: String::new(),
    }
}

/// `unused-context-bound`. A `ctx` parameter says a function touches the
/// world; its bounds say which parts of it. A bound the body never exercises
/// is a demand on every caller for a capability the code does not use — and it
/// spreads, because a caller's own signature has to carry the bound to satisfy
/// it.
///
/// **What counts as a use.** The checker records every bound of the
/// signature's type parameters it relied on while checking the body, in
/// [`typed::Body::bounds_used`]: each `satisfies` answered at a `Ty::Param`,
/// and each method `resolve_method` found in a parameter's bounds. That is the
/// lint asking the compiler rather than guessing, so removing a bound this
/// rule reports cannot break the build. It covers the call that asks for a
/// bound directly (`io.println(ctx, x)` instantiates `println<C2: Stdout>` at
/// `C`), and the one that asks for it through an `impl`:
/// `impl<C: Allocator + Clock> Allocator for Wrap<C>` makes
/// `needs(Wrap { inner: ctx })` use `Clock`, at any depth of wrapping.
///
/// On top of that, two uses the checker never needs are stated by policy. A
/// **function-typed parameter** ([`typed::ExprKind::CallValue`]) handed the
/// context gets the whole of `C`, written against `C` as declared, so it uses
/// *every* bound. And a type argument that merely *mentions* the parameter
/// counts every bound its generic asks for (see [`note_targs`]).
///
/// A struct or enum literal carries type arguments too, and nothing today
/// raises an obligation for them — a `TyCon`'s generics are never instantiated
/// — but they are read anyway, so that the rule does not quietly depend on
/// that staying true.
///
/// **What is not asked**, in the order the loop below asks it.
///
/// Three of the five are [`check_unused_contexts`]'s, for its reasons: a
/// declaration with no body (there is no entry in `checked.bodies` at all), an
/// `impl` method (whose generics must match the trait's bound for bound, so a
/// dead bound there is dead on the *trait*), and a `ctx` whose type is not a
/// type parameter, which has no bound list to trim. The scope is narrowed once
/// more, to a parameter carrying at least one `effect`: that is what makes it
/// a context, and `T: Equal` on ordinary data is a different question with a
/// different answer.
///
/// The fourth is the one place this rule is *less* able than that one: **a
/// body that did not check is not asked**. A context has exactly one spelling
/// and a bound has none — it is used through callees whose own bounds name it,
/// and a callee's name is not a token the lexer can recognise as *this* bound
/// — so where the typed tree is truncated there is nothing to answer with. A
/// text fallback became imaginable the day an effect started being reached
/// through a module alias; it is not built, and that is a choice.
///
/// The fifth is a division of labour rather than a doubt: **a context the body
/// never reads at all is [`check_unused_contexts`]'s, and only its.** Every
/// bound on such a parameter is dead by construction, so reporting them here
/// would answer one mistake with one finding plus one per bound — and the edit
/// they carry is the wrong one, because what that signature needs is the
/// parameter taken out rather than its bounds trimmed.
fn check_unused_context_bounds(
    session: &Session,
    target: TargetId,
    analysis: &Part<'_>,
    contexts: &crate::hash::Map<FnId, Context<'_>>,
    diagnostics: &mut Diagnostics,
) {
    use crate::compiler::semantics::types::TyKind;
    let tables = &analysis.checked.tables;
    let mine = editable_modules_of(analysis, target.package);
    let mut found: Vec<(Span, String, String, Vec<crate::diagnostics::Edit>)> = Vec::new();
    for (fid, body) in analysis.bodies_of(&mine) {
        let info = tables.fn_info(fid);
        // Only a body that checked and that an `impl` does not supply.
        let Some(context) = contexts.get(&fid) else {
            continue;
        };
        let param = context.param;
        // A type parameter indexes its function's generics.
        let Some((gi, generic)) = (match param.ty.kind() {
            TyKind::Param(gi) => info.generics.get(*gi as usize).map(|g| (gi, g)),
            _ => None,
        }) else {
            continue;
        };
        if !generic.bounds.iter().any(|b| tables.trait_(*b).is_effect) {
            continue;
        }
        if !context.read {
            continue;
        }
        let used = &context.used;
        if generic.bounds.iter().all(|b| used.contains(b)) {
            continue;
        }
        // The spans come from the declaring module's own syntax tree, so a
        // finding this rule makes always points at a file in `mine` — which is
        // what keeps it out of `core/…`, where a span would defeat the lint
        // cache for the target rather than merely misplace the caret.
        // A method's type parameters are its `impl`'s followed by its own, and
        // a bound on one of the `impl`'s is a demand every method of the block
        // shares, so there is nothing to say about it from one method's body.
        let own = &body.bounds_written;
        let Some(spans) = (*gi as usize)
            .checked_sub(info.generics.len().saturating_sub(own.len()))
            .and_then(|i| own.get(i))
        else {
            continue;
        };
        let bounds: Vec<(Span, bool)> = spans
            .iter()
            .zip(&generic.bounds)
            .map(|(span, b)| (*span, !used.contains(b)))
            .collect();
        let edits = dropped_bounds(session, &bounds);
        let dropped = spans
            .iter()
            .zip(&generic.bounds)
            .filter(|(_, b)| !used.contains(b));
        for (span, bound) in dropped {
            let bound = tables.trait_(*bound).name.clone();
            found.push((*span, bound, generic.name.clone(), edits.clone()));
        }
    }
    // `bodies` is a map, so the order findings are met in is not the order they
    // are written in.
    found.sort_by_key(|(span, _, _, _)| (span.file.0, span.start));
    for (span, bound, param, edits) in found {
        let mut d = Diagnostic::templated("unused-context-bound", span)
            .with_bind("bound", bound)
            .with_bind("param", param);
        for e in edits {
            d = d.with_edit(e.at, &e.replacement);
        }
        diagnostics.push(d);
    }
}

/// Which of a context parameter's bounds a body exercises, for
/// [`check_unused_context_bounds`]: what the checker relied on, plus the uses
/// that rule states by policy, read off the nodes the checker built.
struct Bounds<'a> {
    /// The parameter's type, `Ty::Param(gi)`.
    gi: u32,
    bounds: &'a [crate::compiler::semantics::types::TraitId],
    used: BTreeSet<crate::compiler::semantics::types::TraitId>,
}

impl<'a> Bounds<'a> {
    fn of(
        body: &typed::Body,
        gi: u32,
        bounds: &'a [crate::compiler::semantics::types::TraitId],
    ) -> Bounds<'a> {
        // What the checker relied on, which is what removing a bound would
        // break.
        let used = (body.bounds_used.iter())
            .filter(|(i, _)| *i == gi)
            .map(|(_, t)| *t)
            .collect();
        Bounds { gi, bounds, used }
    }

    fn note(&mut self, analysis: &crate::compiler::driver::Analysis, e: &typed::Expr) {
        use crate::compiler::semantics::types::TyKind;
        let (tables, gi, used) = (&analysis.checked.tables, self.gi, &mut self.used);
        match &e.kind {
            typed::ExprKind::CallTrait {
                trait_id,
                method,
                recv,
                targs,
                ..
            } => {
                // An effect wrapper function may call the method on its
                // context, which uses the bound that declares it.
                if matches!(recv.kind(), TyKind::Param(i) if *i == gi) {
                    used.insert(*trait_id);
                }
                let m = tables.trait_(*trait_id).methods.get(*method);
                note_targs(&m.generics, targs, gi, used);
            }
            // A callee that asks for a context of its own, and a callee taken
            // as a value, which instantiates its generics in the same way.
            // A lint reads the tree before monomorphization, so every callee
            // is a declaration.
            typed::ExprKind::CallFn {
                func: typed::Callee { id, targs },
                ..
            }
            | typed::ExprKind::FnRef(typed::Callee { id, targs }) => {
                note_targs(&tables.fn_info(*id).generics, targs, gi, used);
            }
            // A function-typed parameter, which uses every bound.
            typed::ExprKind::CallValue { args, .. } => {
                if args
                    .iter()
                    .any(|a| matches!(a.ty.kind(), TyKind::Param(i) if *i == gi))
                {
                    used.extend(self.bounds.iter().copied());
                }
            }
            typed::ExprKind::StructLit { con, targs, .. }
            | typed::ExprKind::EnumLit { con, targs, .. } => {
                note_targs(&tables.tycon(*con).generics, targs, gi, used);
            }
            _ => {}
        }
    }
}

/// Every bound a generic item's own list demands of `Ty::Param(gi)`, at one
/// instantiation of it.
///
/// A type argument that merely *mentions* the parameter counts, because a
/// derived implementation is a fold over the type's components: `satisfies`
/// answers `Wrapper<C>: Show` by asking `C: Show`. Reading the mention rather
/// than the whole argument is the conservative direction — it can only hold a
/// bound alive that nothing needed, never delete one that something did.
fn note_targs(
    generics: &[crate::compiler::semantics::types::GenericInfo],
    targs: &[crate::compiler::semantics::types::Ty],
    gi: u32,
    used: &mut BTreeSet<crate::compiler::semantics::types::TraitId>,
) {
    for (g, t) in generics.iter().zip(targs) {
        if mentions_param(t, gi) {
            used.extend(g.bounds.iter().copied());
        }
    }
}

fn mentions_param(t: &crate::compiler::semantics::types::Ty, gi: u32) -> bool {
    use crate::compiler::semantics::types::TyKind;
    match t.kind() {
        TyKind::Param(i) => *i == gi,
        TyKind::Con(_, args) | TyKind::Tuple(args) => args.iter().any(|a| mentions_param(a, gi)),
        TyKind::Array(e) => mentions_param(e, gi),
        TyKind::Fn(params, ret) => {
            params.iter().any(|p| mentions_param(p, gi)) || mentions_param(ret, gi)
        }
        _ => false,
    }
}

/// The bytes that take a set of bounds out of one type parameter's list.
///
/// **One rewrite, not one per bound**, and the separators are why: deleting
/// `FileSystem` from `<C: Allocator + Fs + Io>` has to take a `+` with it, and so does
/// deleting `Io` — the same `+`. Two findings whose edits both claim it are
/// refused as overlapping and neither is applied, so the whole removal is
/// computed once here and every finding about the parameter carries it.
///
/// Each bound comes with whether it goes, and the list is walked as runs of
/// adjacent bounds that go. A run that starts after the
/// first bound takes the separator *before* it (`" + Fs + Io"`); a run that
/// starts at the first and does not reach the last takes the separator *after*
/// (`"Fs + Io + "`); a run that is the whole list takes the colon too, leaving
/// `<C>`. Runs are separated by a bound that stays, so no two of these ranges
/// meet.
///
/// Nothing but the separators may be swallowed. What else sits inside a bound
/// list is a comment — a reader's sentence about the code — and this deletes
/// text rather than reformatting it, so it refuses the whole rewrite instead.
fn dropped_bounds(session: &Session, bounds: &[(Span, bool)]) -> Vec<crate::diagnostics::Edit> {
    let mut edits = Vec::new();
    let spans: Vec<Span> = bounds.iter().map(|(span, _)| *span).collect();
    let mut end = 0;
    // The run: a bound and every one adjacent to it, which is the group whose
    // separators are shared and so cannot be deleted independently.
    for run in bounds.chunk_by(|a, b| a.1 == b.1) {
        let start = end;
        end += run.len();
        let (Some(&(head, true)), Some(&(tail, _))) = (run.first(), run.last()) else {
            continue;
        };
        let text = session.map.text(head.file);
        let before = start.checked_sub(1).and_then(|k| bounds.get(k));
        let (from, to) = match (before, bounds.get(end)) {
            (Some((before, _)), _) => (before.end as usize, tail.end as usize),
            (None, Some((after, _))) => (head.start as usize, after.start as usize),
            (None, None) => {
                // Every bound goes, so the `:` that introduced them goes as well.
                let Some(colon) = text
                    .get(..head.start as usize)
                    .and_then(|before| before.trim_end().strip_suffix(':'))
                else {
                    return Vec::new();
                };
                (colon.trim_end().len(), tail.end as usize)
            }
        };
        if !only_separators(text, from, to, &spans) {
            return Vec::new();
        }
        edits.push(deletion(head, from, to));
    }
    edits
}

/// Whether `from..to` holds nothing but bounds, the punctuation that joins
/// them, and space.
fn only_separators(text: &str, from: usize, to: usize, spans: &[Span]) -> bool {
    text.get(from..to).is_some_and(|region| {
        region.char_indices().all(|(offset, c)| {
            let at = from + offset;
            spans
                .iter()
                .any(|s| at >= s.start as usize && at < s.end as usize)
                || c.is_whitespace()
                || c == '+'
                || c == ':'
        })
    })
}

/// `ignored-result`. `let _ = <Result>` is already a hard type error
/// (`result-discarded`), so the only way a `Result` is dropped on purpose is
/// `core/result.ignore` — the greppable escape hatch. This is the grep,
/// promoted to a warning so it appears in a report rather than only when
/// somebody thinks to look.
///
/// **A print is no exception**, and that is the whole of what "must-use is
/// total" costs. `Stdout` and `Stderr` answer `Result<(), IoError>` because a
/// closed pipe is a thing that happens, so nearly every line a program writes
/// is a `Result` and `io.println(ctx, x).ignore()` is a deliberate drop like
/// any other. It is reported like any other: the rule is that somebody
/// decided, and a program whose report is all prints is a program that decided
/// that many times.
fn check_discarded_results(mut found: Vec<Span>, diagnostics: &mut Diagnostics) {
    found.sort_by_key(|span| (span.file.0, span.start));
    for span in found {
        diagnostics.push(Diagnostic::templated("ignored-result", span));
    }
}

// ---------------------------------------------------------------------------
// The rules that name the standard library
// ---------------------------------------------------------------------------

/// Whether a type is the enum `name` declares in `module`.
///
/// By declaring module as well as by name, so that a repository's own `Order`
/// — the language permits one, in a module of its own — is not mistaken for
/// `core/order`'s and told to call a function that would not take it.
fn declared_by(
    analysis: &crate::compiler::driver::Analysis,
    ty: &crate::compiler::semantics::types::Ty,
    module: &str,
    name: &str,
) -> bool {
    let crate::compiler::semantics::types::TyKind::Con(id, _) = ty.kind() else {
        return false;
    };
    let con = analysis.checked.tables.tycon(*id);
    con.name == name
        && analysis
            .loaded
            .modules
            .owner(con.module)
            .is_some_and(|m| m.path == module)
}

/// The expression a block of one tail and no statements is, so that a rule
/// about `if (a < b) { .Less }` reads the same whether the branch was written
/// with braces or without them.
fn tail_of(e: &typed::Expr) -> &typed::Expr {
    match &e.kind {
        typed::ExprKind::Block {
            stmts,
            tail: Some(t),
        } if stmts.is_empty() => tail_of(t),
        _ => e,
    }
}

/// Which variant of `core/order`'s `Order` an expression is, where it is one
/// of the three written down whole.
fn order_variant<'a>(
    analysis: &'a crate::compiler::driver::Analysis,
    e: &typed::Expr,
) -> Option<&'a str> {
    let written = tail_of(e);
    // Only asked of a branch of a function answering `core/order`'s `Order`,
    // so a literal here is one of its three bare variants.
    let typed::ExprKind::EnumLit { con, variant, .. } = &written.kind else {
        return None;
    };
    Some(
        analysis
            .checked
            .tables
            .tycon(*con)
            .variant(*variant)
            .name
            .as_str(),
    )
}

/// A two-operand primitive operation: which operation, at which primitive, on
/// which pair. Every caller asks what the operation *is* before reading the
/// pair, so this does not decide which operations count as comparisons.
type Operands<'a> = (
    typed::PrimOp,
    crate::compiler::semantics::types::Prim,
    &'a typed::Expr,
    &'a typed::Expr,
);

fn prim_operation(e: &typed::Expr) -> Option<Operands<'_>> {
    let typed::ExprKind::Prim { op, prim, args } = &tail_of(e).kind else {
        return None;
    };
    let [lhs, rhs] = &**args;
    Some((*op, *prim, lhs, rhs))
}

/// The `core/order` function that answers a comparison at this primitive,
/// spelled the way the fix line names it.
///
/// Only the primitives the library has an exact comparator for. `order.int`
/// takes an `Int`, so a rule that offered it for a `U8` would be offering a
/// call that does not type-check — which is why the narrower integers, the
/// narrower floats and `Template` are not here.
fn comparator_for(prim: crate::compiler::semantics::types::Prim) -> Option<&'static str> {
    use crate::compiler::semantics::types::Prim;
    match prim {
        Prim::I64 => Some("order.int"),
        Prim::F64 => Some("order.float"),
        Prim::Bool => Some("order.bool"),
        Prim::Char => Some("order.char"),
        Prim::Str => Some("order.str"),
        _ => None,
    }
}

/// Whether two expressions are written the same way, read off the source
/// rather than off the tree.
///
/// The question a comparator asks is "are these the same two operands, in the
/// same order, in both comparisons" — and the text is the answer a reader
/// would give. Two spellings of one value are not the same text and so are not
/// matched, which is the conservative direction: this rule declines rather
/// than guesses.
fn same_text(session: &Session, a: Span, b: Span) -> bool {
    let text = session.map.text(a.file);
    let (left, right) = (
        text.get(a.start as usize..a.end as usize),
        text.get(b.start as usize..b.end as usize),
    );
    match (left, right) {
        (Some(l), Some(r)) => l == r,
        _ => false,
    }
}

/// `hand-rolled-comparator`. A function that answers an `Order` by comparing
/// two primitives with `<` and `>` has written out `core/order`'s own body.
///
/// **The shape is the whole rule, and it is held to the ascending direction.**
/// `if (a < b) { .Less } else if (a > b) { .Greater } else { .Equal }` is
/// `order.int(a, b)`; the same chain with `.Greater` and `.Less` swapped is a
/// *reversed* comparator and means something else, so it is not a finding. A
/// chain with a fourth branch — the `isNotANumber` a total float order needs —
/// is not this shape either, and neither is one whose last branch recurses
/// rather than answering `.Equal`.
///
/// Only the primitives `core/order` has an exact comparator for, and only
/// where both comparisons name the same two operands in the same order: the
/// fix is a call, and a call this cannot spell is one it does not offer.
fn check_hand_rolled_comparators(
    session: &Session,
    own: PackageId,
    analysis: &Part<'_>,
    unchecked: &Unchecked,
    diagnostics: &mut Diagnostics,
) {
    let mine = editable_modules_of(analysis, own);
    let mut found: Vec<(Span, &'static str)> = Vec::new();
    for (fid, body) in analysis.bodies_of(&mine) {
        let info = analysis.checked.tables.fn_info(fid);
        if unchecked.body(fid) {
            continue;
        }
        if !declared_by(analysis, &info.ret, "core/order", "Order") {
            continue;
        }
        let Some(named) = comparator_chain(session, analysis, &body.expr) else {
            continue;
        };
        found.push((info.span, named));
    }
    found.sort_by_key(|(span, _)| (span.file.0, span.start));
    for (span, named) in found {
        diagnostics.push(
            Diagnostic::templated("hand-rolled-comparator", span).with_bind("comparator", named),
        );
    }
}

/// The `core/order` function a body spells out, or `None` where the body is
/// not one of the two chains.
fn comparator_chain(
    session: &Session,
    analysis: &crate::compiler::driver::Analysis,
    body: &typed::Expr,
) -> Option<&'static str> {
    let typed::ExprKind::If { cond, then, else_ } = &tail_of(body).kind else {
        return None;
    };
    let (op, prim, lhs, rhs) = prim_operation(cond)?;
    let named = comparator_for(prim)?;
    let typed::ExprKind::If {
        cond: second,
        then: then2,
        else_: last,
    } = &tail_of(else_).kind
    else {
        return None;
    };
    match op {
        // `if (a < b) { .Less } else if (a > b) { .Greater } else { .Equal }`.
        typed::PrimOp::Lt => {
            let (op2, prim2, lhs2, rhs2) = prim_operation(second)?;
            let same = op2 == typed::PrimOp::Gt
                && prim2 == prim
                && same_text(session, lhs.span, lhs2.span)
                && same_text(session, rhs.span, rhs2.span);
            let spoken = order_variant(analysis, then)? == "Less"
                && order_variant(analysis, then2)? == "Greater"
                && order_variant(analysis, last)? == "Equal";
            (same && spoken).then_some(named)
        }
        // `if (a == b) { .Equal } else if (a) { .Greater } else { .Less }`,
        // which is `order.bool` and only reads as an order at all for a
        // `Bool` — the type is what says `false` is the smaller of the two.
        //
        // The second branch tests one operand alone, and it has to be the
        // *first* one: `a` is the half whose truth decides, and a chain that
        // tested `b` there would be the reverse order. Where the two halves
        // are written the same way there is no first one, and this declines.
        typed::PrimOp::Eq if prim == crate::compiler::semantics::types::Prim::Bool => {
            let same = same_text(session, lhs.span, tail_of(second).span)
                && !same_text(session, rhs.span, tail_of(second).span);
            let spoken = order_variant(analysis, then)? == "Equal"
                && order_variant(analysis, then2)? == "Greater"
                && order_variant(analysis, last)? == "Less";
            (same && spoken).then_some(named)
        }
        // `if (a == b) { .Equal } else if (a > b) { .Greater } else { .Less }`,
        // or `a < b` answering `.Less` second: the same order, asked `==`
        // first. Not for a float, where `NaN` falls through to the last
        // branch and `order.float` answers otherwise.
        typed::PrimOp::Eq if prim != crate::compiler::semantics::types::Prim::F64 => {
            let (op2, prim2, lhs2, rhs2) = prim_operation(second)?;
            let same = prim2 == prim
                && same_text(session, lhs.span, lhs2.span)
                && same_text(session, rhs.span, rhs2.span);
            let (middle, otherwise) = match op2 {
                typed::PrimOp::Gt => ("Greater", "Less"),
                typed::PrimOp::Lt => ("Less", "Greater"),
                _ => return None,
            };
            let spoken = order_variant(analysis, then)? == "Equal"
                && order_variant(analysis, then2)? == middle
                && order_variant(analysis, last)? == otherwise;
            (same && spoken).then_some(named)
        }
        _ => None,
    }
}

/// `hand-rolled-ignore`. The four-line `match` whose every arm answers
/// `()` is `core/result.ignore`, written out.
///
/// The rule exists because the *other* rule created it. `ignored-result`
/// reports `ignore`, so a repository whose gate is "lint clean" is a
/// repository whose authors write this match instead — and the drop is then
/// scattered where only a reader who thought to look would find it, which is
/// the thing `ignored-result` was written to prevent. Both forms are
/// reported, so neither is a way around the other.
///
/// **The shape cannot mean anything else.** Two arms, `.Ok` and `.Err`, no
/// guards, nothing read out of either payload, and both bodies the unit value:
/// nothing is done in either branch and the `Result` is gone. A match that
/// answers anything in either arm is a match that handles something, and is
/// not this.
fn check_hand_rolled_discards(mut found: Vec<Span>, diagnostics: &mut Diagnostics) {
    found.sort_by_key(|span| (span.file.0, span.start));
    for span in found {
        diagnostics.push(Diagnostic::templated("hand-rolled-ignore", span));
    }
}

/// Whether an expression is the two-armed `match` that drops a `Result`.
fn discards_by_hand(
    analysis: &crate::compiler::driver::Analysis,
    scrutinee: &typed::Expr,
    arms: &[typed::Arm],
) -> bool {
    if !declared_by(analysis, &scrutinee.ty, "core/result", "Result") {
        return false;
    }
    let [first, second] = arms else {
        return false;
    };
    // A guard on the second of two arms leaves the first to catch everything,
    // which is `unreachable-arm`, and only a body that checked is asked.
    if first.guard.is_some() {
        return false;
    }
    if !matches!(tail_of(&first.body).kind, typed::ExprKind::Unit)
        || !matches!(tail_of(&second.body).kind, typed::ExprKind::Unit)
    {
        return false;
    }
    // Nothing may be read out of the payload: `.Err(.NotFound)` is a match on
    // which failure it was rather than a drop of it.
    let plain = |f: &typed::FieldPat| {
        matches!(
            f.pattern.kind,
            typed::PatKind::Wild | typed::PatKind::Bind { sub: None, .. }
        )
    };
    let named = |p: &typed::Pattern| matches!(&p.kind, typed::PatKind::Variant { fields, .. } if fields.iter().all(plain));
    // Only a body that checked is asked, so the match is exhaustive: two arms
    // with no guard, each naming a variant, are `.Ok` and `.Err` in some order.
    named(&first.pattern) && named(&second.pattern)
}

/// `test-missing-assertion`. Read syntactically — "the body contains no
/// `assert`" — this fires on every test that asserts through a helper, which
/// is most of the ones worth writing. So it is transitive: a test passes if
/// anything reachable from it calls something that can fail the test.
///
/// A test also passes when something it reaches has a body that did not
/// check: that body has lost whatever it called, so what is reachable from it
/// is not something this can claim to know. Either way the answer is one
/// fact about each function — whether it reaches an assertion or a body that
/// did not check — and the package's tests share their helpers, so the fact
/// is kept from one test to the next and each helper's body is walked once.
fn check_tests_assert(
    own: PackageId,
    analysis: &Part<'_>,
    unchecked: &Unchecked,
    diagnostics: &mut Diagnostics,
) {
    let mine = modules_of(analysis, own);

    // What fails a test, named by module, owner and name rather than by the
    // spelling at the call, so a local alias or a re-export is the same
    // function. Only a library testing module can hold one.
    let asserts = |f: FnId| {
        let info = analysis.checked.tables.fn_info(f);
        let module = analysis.loaded.module(info.module).path.as_str();
        if crate::compiler::standard_library::find(module).is_none() {
            return false;
        }
        let owner = (info.self_ty).map_or("", |con| &analysis.checked.tables.tycon(con).name);
        module == "core/testing/assert"
            || FAILING_TESTING_FUNCTIONS.contains(&(module, owner, info.name.as_str()))
    };

    // Whether a function reaches an assertion or a body that did not check,
    // for each function that is settled.
    let mut known: crate::hash::Map<FnId, bool> = crate::hash::Map::default();
    let mut seen: crate::hash::Set<FnId> = crate::hash::Set::default();
    // The walk is depth first. Each function being walked has where its
    // callees start in `pending`, and whether everything its body names was
    // settled as reaching nothing when its callees were done.
    let mut stack: Vec<(FnId, usize, bool)> = Vec::new();
    let mut pending: Vec<FnId> = Vec::new();
    for case in analysis.tests_of(&mine) {
        let reaches = match known.get(&case.func) {
            Some(reaches) => *reaches,
            None => {
                seen.clear();
                seen.insert(case.func);
                let mut found = asserts(case.func);
                let mut next = Some(case.func);
                while !found {
                    if let Some(f) = next.take() {
                        let start = pending.len();
                        let body = match (unchecked.body(f), analysis.checked.body_as_written(f)) {
                            (false, Some(body)) => body,
                            (lost, _) => {
                                stack.push((f, start, true));
                                found = lost;
                                continue;
                            }
                        };
                        crate::profile::work(crate::profile::Work::BodiesWalkedForAssertions, 1);
                        let mut sure = true;
                        crate::compiler::semantics::typed::walk(&body.expr, &mut |e| {
                            match &e.kind {
                                typed::ExprKind::CallFn { func, .. }
                                | typed::ExprKind::FnRef(func)
                                    if !found =>
                                {
                                    let id = func.id;
                                    match known.get(&id) {
                                        Some(reaches) => found = *reaches,
                                        None if seen.insert(id) => {
                                            found = asserts(id);
                                            pending.push(id);
                                        }
                                        // Named twice here, it is walked once
                                        // as this body's callee. Named by a
                                        // function still being walked, it is
                                        // not settled until the test is.
                                        None => {
                                            sure &= pending
                                                .get(start..)
                                                .is_some_and(|own| own.contains(&id));
                                        }
                                    }
                                }
                                _ => {}
                            };
                        });
                        stack.push((f, start, sure));
                        continue;
                    }
                    let Some(&(f, start, sure)) = stack.last() else {
                        break;
                    };
                    if pending.len() > start {
                        next = pending.pop();
                        continue;
                    }
                    stack.pop();
                    if sure {
                        known.insert(f, false);
                    } else if let Some(caller) = stack.last_mut() {
                        caller.2 = false;
                    }
                }
                if found {
                    // Each function being walked calls the next, down to the
                    // one that named what was found.
                    for (f, _, _) in stack.drain(..) {
                        known.insert(f, true);
                    }
                    pending.clear();
                } else {
                    // Everything reached was walked, and nothing was found.
                    for f in seen.drain() {
                        known.insert(f, false);
                    }
                }
                found
            }
        };
        if reaches {
            continue;
        }
        diagnostics.push(
            Diagnostic::templated("test-missing-assertion", case.span)
                .with_bind("quoted_title", format!("{:?}", case.name)),
        );
    }
}

/// Every function outside `core/testing/assert` (which counts whole) that
/// can fail a test, as module, owner and name.
///
/// The runner's doors are where a test fails. In `platform/effect/testing`,
/// `paint` compares a golden, and the three that add a fault to a plan make a
/// promise the runner checks at the end of the block. Whatever in the
/// library's testing modules reaches a door counts too. A program analysis
/// checks no library body, so the list is written out here and a unit test
/// derives it again from the library.
const FAILING_TESTING_FUNCTIONS: &[(&str, &str, &str)] = &[
    ("core/testing/check", "", "forAll"),
    ("core/testing/check", "", "forAllCtx"),
    ("core/testing/statemachine", "", "explore"),
    ("core/testing/statemachine", "", "exploreSummary"),
    ("platform/effect/testing", "", "describeTaskPlan"),
    ("platform/effect/testing", "TestTasks", "addFault"),
    ("platform/effect/testing", "TestTasks", "faults"),
    ("platform/effect/testing/ui", "", "paint"),
    ("platform/effect/testing/ui", "", "snapshot"),
    ("platform/effect/testing/ui", "", "snapshotWide"),
    ("platform/effect/testing/ui", "Rendered", "snapshot"),
    ("platform/effect/testing/ui", "Rendered", "snapshotWide"),
    ("platform/effect/testing/world", "", "addFsFault"),
    ("platform/effect/testing/world", "", "addNetFault"),
    ("platform/effect/testing/world", "", "describeFsPlan"),
    ("platform/effect/testing/world", "", "describeNetPlan"),
    ("platform/effect/testing/world", "TestFileSystem", "faults"),
    ("platform/effect/testing/world", "TestNetwork", "faults"),
];

/// `circular-dependency`: two packages that depend on each other.
///
/// One diagnostic per cycle, not one per edge in it. A cycle has no first end,
/// so reporting it from each is the same finding written twice — and
/// BUILD-FILES.md:389-390 describes one. The cycle's *members* are its
/// identity: every target mutually reachable with this edge's tail is in it,
/// and that set is the same set whichever edge of the cycle is walked first.
/// So the set is what deduplicates, and the first edge to reach it is the one
/// the diagnostic points at.
fn check_cycles(
    session: &Session,
    within: Option<&BTreeSet<TargetId>>,
    diagnostics: &mut Diagnostics,
) {
    let mut reported: BTreeSet<Vec<TargetId>> = BTreeSet::new();
    for t in session.workspace.targets() {
        if within.is_some_and(|within| !within.contains(&t)) {
            continue;
        }
        for (dep, span) in session.workspace.dep_edges(t) {
            if dep == t {
                continue;
            }
            // A closure is sorted, and shared rather than copied.
            if session
                .workspace
                .shared_closure(dep)
                .binary_search(&t)
                .is_err()
            {
                continue;
            }
            let mut members: Vec<TargetId> = session
                .workspace
                .shared_closure(t)
                .iter()
                .copied()
                .filter(|m| {
                    session
                        .workspace
                        .shared_closure(*m)
                        .binary_search(&t)
                        .is_ok()
                })
                .collect();
            members.sort();
            if !reported.insert(members) {
                continue;
            }
            let a = session.workspace.label(t);
            let b = session.workspace.label(dep);
            diagnostics.push(
                Diagnostic::templated(
                    "circular-dependency",
                    span.unwrap_or(Span::point(
                        session.workspace.package(t.package).build_file_id,
                        0,
                    )),
                )
                .with_bind("target", a)
                .with_bind("other", b),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each spelling keeps its own flags, however its ends and length compare
    /// with another's, in a table small enough that names share slots.
    #[test]
    fn spellings_keep_each_name_apart() {
        let source = "a b ab ba abc abcd abce bbcd abcdefgh abcdefgi abcdefghabcdefgh \
                      abcdefgxabcdefgh x_long_name_here x_long_name_hers";
        let spans: Vec<Span> = (source.split(' '))
            .scan(0usize, |at, word| {
                let span = Span::new(FileId(0), *at, *at + word.len());
                *at += word.len() + 1;
                Some(span)
            })
            .collect();
        let mut names = Spellings::new(source, spans.len());
        for (i, at) in spans.iter().enumerate() {
            names.entry(*at, |_, (used, _)| *used = i % 2 == 0);
        }
        for (i, at) in spans.iter().enumerate() {
            let name = source.get(at.start as usize..at.end as usize).unwrap_or("");
            assert_eq!(names.used(name), i % 2 == 0, "{name}");
            names.entry(*at, |seen_as, (_, seen)| {
                assert_eq!(seen_as, name);
                assert!(!*seen, "{name} is met for the first time");
                *seen = true;
            });
        }
        assert!(!names.used("abcdefgz"), "a name never written");
    }

    /// A function as the library's testing modules and a program both name it:
    /// its module, the type its methods hang off, and its own name.
    fn function_key(
        checked: &crate::compiler::semantics::resolve::Checked,
        loaded: &crate::compiler::modules::Loaded,
        f: FnId,
    ) -> (String, String, String) {
        let info = checked.tables.fn_info(f);
        let owner = info
            .self_ty
            .map(|con| checked.tables.tycon(con).name.clone());
        (
            loaded.module(info.module).path.clone(),
            owner.unwrap_or_default(),
            info.name.clone(),
        )
    }

    /// What the library's testing modules say can fail a test: the doors and
    /// whatever reaches one.
    fn derived() -> BTreeSet<(String, String, String)> {
        let mut map = crate::diagnostics::SourceMap::new();
        let analysis = crate::compiler::driver::analyze_std_testing(&mut map);
        let (checked, loaded) = (&analysis.checked, &analysis.loaded);
        let door = |f: FnId| {
            let (module, _, name) = function_key(checked, loaded, f);
            match module.as_str() {
                "core/testing/assert" => true,
                "platform/effect/testing" => name == "addFault",
                "platform/effect/testing/ui" => name == "paint",
                "platform/effect/testing/world" => {
                    matches!(name.as_str(), "addFsFault" | "addNetFault")
                }
                _ => false,
            }
        };
        let mut failing: BTreeSet<FnId> = checked.tables.fns.ids().filter(|&f| door(f)).collect();
        let mut callers: Vec<(FnId, Vec<FnId>)> = (checked.bodies_as_written())
            .map(|(f, body)| {
                let mut called = Vec::new();
                crate::compiler::semantics::typed::walk(&body.expr, &mut |e| {
                    if let typed::ExprKind::CallFn { func, .. } | typed::ExprKind::FnRef(func) =
                        &e.kind
                    {
                        called.push(func.id);
                    }
                });
                (f, called)
            })
            .collect();
        // Until a pass adds nothing.
        loop {
            let before = failing.len();
            callers.retain(|(f, called)| {
                let fails = called.iter().any(|g| failing.contains(g));
                if fails {
                    failing.insert(*f);
                }
                !fails
            });
            if failing.len() == before {
                break;
            }
        }
        (failing.into_iter())
            .map(|f| function_key(checked, loaded, f))
            .collect()
    }

    #[test]
    fn the_failing_testing_functions_are_what_the_library_derives() {
        let derived: Vec<_> = (derived().into_iter())
            .filter(|(module, _, _)| module != "core/testing/assert")
            .collect();
        let listed: Vec<_> = (FAILING_TESTING_FUNCTIONS.iter())
            .map(|(m, o, n)| (m.to_string(), o.to_string(), n.to_string()))
            .collect();
        let text: String = (derived.iter())
            .map(|(m, o, n)| format!("    ({m:?}, {o:?}, {n:?}),\n"))
            .collect();
        assert_eq!(
            listed, derived,
            "FAILING_TESTING_FUNCTIONS should be:\n{text}"
        );
    }
}
