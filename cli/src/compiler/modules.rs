//! Loading a compilation: which modules a target is made of, and where each
//! one comes from.
//!
//! A source file is a module, named by its path from the repository root.
//! Loading follows imports, and the restrictions on which module may import
//! which — the library boundary, `platform/host`, and the `testing` segment — are
//! checked here, where the import line is.

use crate::build::buildfile::Platform;
use crate::build::workspace::{
    is_test_only_path, ModuleKind, ModuleLocation, Rule, RuleKind, TargetId, Workspace,
};
use crate::compiler::semantics::types::ModuleId;
use crate::compiler::standard_library;
use crate::diagnostics::{Diagnostic, Diagnostics, SourceMap, Span};
use crate::hash::Map as HashMap;
use crate::parsing::tree;
use std::path::PathBuf;

// The data a compilation is made of is `buri-semantics`'s; loading it is here.
pub use buri_semantics::compiler::modules::*;

pub struct Loader<'a> {
    ws: Option<&'a Workspace>,
    map: &'a mut SourceMap,
    diags: &'a mut Diagnostics,
    /// Parses, shared with every other analysis in this process.
    cache: &'a mut crate::parsing::parser::Cache,
    modules: Modules,
    by_path: HashMap<String, ModuleId>,
    /// The rules whose generated modules this compilation has loaded.
    generated_rules: std::collections::BTreeSet<TargetId>,
    /// The tools whose fault this compilation has reported.
    broken_tools: std::collections::BTreeSet<String>,
    /// The rules whose generators' outcome this compilation has reported.
    reported_rules: std::collections::BTreeSet<TargetId>,
    /// The files this compilation could not read and has said so: a second
    /// load of one, through an import, says nothing more.
    unreadable: std::collections::BTreeSet<String>,
    /// The packages, by label, whose missing root file this compilation has
    /// reported, with the file: an import of one says nothing more.
    rootless: std::collections::BTreeSet<(String, &'static str)>,
    /// The packages found to have a root file, with the file: each unit of a
    /// batch asks about every library it reaches.
    rooted: crate::hash::Set<(crate::build::workspace::PackageId, &'static str)>,
    /// See [`Loaded::platform`].
    platform: Option<Platform>,
    /// See [`Loaded::entry`].
    entry: Option<String>,
    test_sources: Vec<ModuleId>,
    /// See [`Loaded::custom`].
    custom: Option<crate::build::buildfile::CustomPlatform>,
    /// What each module path an import wrote resolved to. Resolving asks the
    /// disk whether the file is there, and one import line asked three times.
    resolved: HashMap<String, std::rc::Rc<Result<ModuleLocation, String>>>,
    /// Files read and parsed ahead of the walk, by their path from the
    /// repository root — see [`Loader::prefetch`].
    prefetched: HashMap<
        String,
        (
            crate::diagnostics::SourceText,
            crate::parsing::parser::Parsed,
        ),
    >,
    /// Each module's re-exports not loaded yet: none for a module outside
    /// the standard library, whose re-exports don't wait. See
    /// [`Loader::load_imports`].
    waiting: HashMap<ModuleId, Vec<tree::ReExport>>,
    /// See [`Loaded::refused`].
    refused: crate::hash::Set<(String, String)>,
}

/// The file id a file is parsed under before the walk reaches it and the
/// source map gives it its own. No map holds this many files.
const UNFILED: crate::diagnostics::FileId = crate::diagnostics::FileId(u32::MAX - 1);

impl<'a> Loader<'a> {
    pub fn new(
        ws: Option<&'a Workspace>,
        map: &'a mut SourceMap,
        diags: &'a mut Diagnostics,
        cache: &'a mut crate::parsing::parser::Cache,
    ) -> Loader<'a> {
        Loader {
            ws,
            map,
            diags,
            cache,
            modules: Modules::default(),
            by_path: HashMap::default(),
            generated_rules: std::collections::BTreeSet::new(),
            broken_tools: std::collections::BTreeSet::new(),
            reported_rules: std::collections::BTreeSet::new(),
            unreadable: std::collections::BTreeSet::new(),
            rootless: std::collections::BTreeSet::new(),
            rooted: Default::default(),
            test_sources: Vec::new(),
            platform: None,
            entry: None,
            custom: None,
            resolved: HashMap::default(),
            prefetched: HashMap::default(),
            waiting: Default::default(),
            refused: Default::default(),
        }
    }

    /// A loader whose compilation opens with `snapshot`'s modules, already
    /// loaded and in the order they load in.
    ///
    /// Every entry point loads those modules first, so asking for one of them
    /// here is a lookup and everything else loads after them, under the ids a
    /// loader starting from nothing would mint. See `compiler::snapshot`.
    pub fn seeded(
        ws: Option<&'a Workspace>,
        map: &'a mut SourceMap,
        diags: &'a mut Diagnostics,
        cache: &'a mut crate::parsing::parser::Cache,
        snapshot: &crate::compiler::snapshot::Snapshot,
    ) -> Loader<'a> {
        let mut loader = Loader::new(ws, map, diags, cache);
        for &index in &snapshot.standard {
            loader.map.standard(index);
        }
        loader.modules = snapshot.modules.clone();
        loader.by_path = snapshot.by_path.clone();
        loader
    }

    pub fn finish(self) -> Loaded {
        Loaded {
            modules: self.modules,
            by_path: self.by_path,
            test_sources: self.test_sources,
            platform: self.platform,
            entry: self.entry,
            generated_rules: self.generated_rules.into_iter().collect(),
            custom: self.custom,
            refused: self.refused,
        }
    }

    /// Loads every module of a unit: the target's entry point, its declared
    /// sources, and everything they import.
    pub fn load_unit(&mut self, unit: &Unit) {
        // Every unit batched into one compilation carries the same, `None`:
        // a batch builds no output (`analyze_all` batches test suites, `shared`
        // lint and build checks). Only a compilation of one unit has `Some`.
        self.platform = unit.platform;
        self.entry = unit.entry.clone();
        // The modules that define the built-in types, and no others. A method
        // needs no import (SPEC 6.7.3), so `[T]`'s and `Str`'s defining modules
        // have to be present for `xs.map(...)` and `s.trim()` to resolve in a
        // program that never names them. The rest of the standard library
        // declares methods only on its own types, which a program cannot have
        // without importing the module that declares them — so it loads on
        // import, and nothing pays to parse `core/crypto` to compile a program
        // that has never heard of it.
        self.load_builtin_modules();
        let (Some(ws), Some(target)) = (self.ws, unit.target) else {
            return;
        };
        let pkg = ws.package(target.package);
        // Before anything can import one: a library this target depends on,
        // however far down, is part of it whether imported or not. Every
        // member but the target itself is a library.
        for &member in ws.shared_closure(target).iter() {
            if member != target {
                let span = || ws.named_at(member).unwrap_or(Span::NONE);
                self.check_root(ws, member.package, "lib.buri", "library", span);
            }
        }
        match ws.rule(target) {
            Rule::Library(lib) => {
                self.check_testing_surface_declared(ws, target);
                self.load_root(ws, target, "lib.buri", "library");
                self.load_closure_generators(ws, target);
                for src in &lib.sources {
                    self.load_package_source(ws, target, &src.value, Role::Source, src.span);
                }
                if let Some(testing) = &lib.testing {
                    self.load_path(
                        &pkg.module_path("testing/lib.buri"),
                        Role::TestOnly,
                        Span::NONE,
                    );
                    for src in &testing.sources {
                        self.load_package_source(ws, target, &src.value, Role::TestOnly, src.span);
                    }
                }
                if unit.with_tests {
                    for src in lib.test.iter().flat_map(|t| t.sources.iter()) {
                        if let Some(id) = self.load_package_source(
                            ws,
                            target,
                            &src.value,
                            Role::TestSource,
                            src.span,
                        ) {
                            self.test_sources.push(id);
                        }
                    }
                }
            }
            Rule::Binary(bin) => {
                // A `testing/` surface belongs to the library rule. A package
                // that has no library rule still has the directory, and
                // nothing else would look at it, so the binary asks on its
                // behalf — and only then, so a package with both rules is not
                // told twice.
                if !pkg.has_library() {
                    self.check_testing_surface_declared(ws, target);
                }
                self.load_closure_generators(ws, target);
                // The output being built, when it names a repository platform:
                // its entry is checked against that platform's declaration.
                if let (Some(platform), Some(entry), None) =
                    (unit.platform, &unit.entry, &self.custom)
                {
                    self.custom = ws
                        .declared_entries(target.package)
                        .into_iter()
                        .find(|e| e.platform == platform && e.name == *entry && e.custom.is_some())
                        .and_then(|e| e.custom);
                }
                // Every repository platform an output names is part of the
                // binary, imported or not: its entries are what the binary's
                // own are checked against.
                for output in ws.custom_platform_outputs(target) {
                    let platform = output.platform;
                    let span = output.label.span;
                    if self.check_root(ws, platform.package, "platform.buri", "platform", || span) {
                        self.load_path(&platform.label, Role::Source, Span::NONE);
                    }
                }
                // The binary's own rule names main.buri: nothing can depend on
                // a binary, so nothing else does.
                if self.check_root(ws, target.package, "main.buri", "binary", || bin.span) {
                    self.load_path(&pkg.module_path("main.buri"), Role::Entry, Span::NONE);
                }
                for src in &bin.sources {
                    self.load_package_source(ws, target, &src.value, Role::Source, src.span);
                }
                if unit.with_tests {
                    for src in bin.test.iter().flat_map(|t| t.sources.iter()) {
                        if let Some(id) = self.load_package_source(
                            ws,
                            target,
                            &src.value,
                            Role::TestSource,
                            src.span,
                        ) {
                            self.test_sources.push(id);
                        }
                    }
                }
            }
            Rule::Tool(tool) => {
                self.load_closure_generators(ws, target);
                // A source rather than an entry: `tool.buri` has no `main` and
                // builds no context. The toolchain writes the `main` that calls
                // it, when it runs the tool.
                let root = self.load_root(ws, target, "tool.buri", "tool");
                let ast = root
                    .map(|r| self.modules.get(r))
                    .map(|m| std::sync::Arc::clone(&m.ast));
                // Once per compilation: a batch names each target once.
                if let Some(ast) = ast {
                    let roots = |path: &str| {
                        ws.generated
                            .module(path)
                            .and_then(|m| crate::build::tools::root_of(&m.text))
                    };
                    self.diags.extend(crate::build::tools::contract(
                        &ast,
                        tool,
                        &pkg.label(),
                        &roots,
                    ));
                }
                for src in &tool.sources {
                    self.load_package_source(ws, target, &src.value, Role::Source, src.span);
                }
                if unit.with_tests {
                    for src in tool.test.iter().flat_map(|t| t.sources.iter()) {
                        if let Some(id) = self.load_package_source(
                            ws,
                            target,
                            &src.value,
                            Role::TestSource,
                            src.span,
                        ) {
                            self.test_sources.push(id);
                        }
                    }
                }
            }
        }
    }

    /// A library's `lib.buri` or a tool's `tool.buri`. One that doesn't exist is
    /// reported where a build file names the rule, since the rule itself names
    /// no file, and by its path alone when nothing names it.
    fn load_root(
        &mut self,
        ws: &Workspace,
        target: TargetId,
        root: &'static str,
        kind: &str,
    ) -> Option<ModuleId> {
        let span = || ws.named_at(target).unwrap_or(Span::NONE);
        let path = ws.package(target.package).module_path(root);
        self.check_root(ws, target.package, root, kind, span)
            .then(|| self.load_path(&path, Role::Source, Span::NONE))
            .flatten()
    }

    /// Whether `package` has the root file `root`. One that doesn't is
    /// reported at `span`, which is only worked out then: finding where the
    /// build files name a target walks every target's dependencies.
    fn check_root(
        &mut self,
        ws: &Workspace,
        package: crate::build::workspace::PackageId,
        root: &'static str,
        kind: &str,
        span: impl FnOnce() -> Span,
    ) -> bool {
        if self.rooted.contains(&(package, root)) {
            return true;
        }
        let pkg = ws.package(package);
        if self.resolve(ws, &pkg.module_path(root)).is_ok() {
            self.rooted.insert((package, root));
            return true;
        }
        self.rootless.insert((pkg.label(), root));
        let (problem, fix) = ws.missing_root(package, root, kind);
        self.diags.push(
            Diagnostic::templated("unknown-module", span())
                .with_bind("problem", problem)
                .with_fix(fix),
        );
        false
    }

    /// The prelude's modules are in scope in every module, so they are always
    /// part of a compilation whether or not anything imports them.
    fn load_prelude(&mut self) {
        for path in standard_library::prelude_modules() {
            self.load_std(path, Span::NONE);
        }
    }

    /// The modules a compilation always needs: the prelude, and the defining
    /// module of every built-in type. See `standard_library::EAGER_MODULES`.
    pub fn load_builtin_modules(&mut self) {
        self.load_prelude();
        for path in standard_library::eager_modules() {
            self.load_std(path, Span::NONE);
        }
    }

    /// One standard library module by path, with its imports and everything
    /// it re-exports.
    pub fn load_std_module(&mut self, path: &str) {
        if let Some(id) = self.load_std(path, Span::NONE) {
            self.wake(id, None);
        }
    }

    /// Every standard library module, for the toolchain's own self-check.
    pub fn load_all_std(&mut self) {
        self.load_prelude();
        for m in standard_library::MODULES {
            self.load_std(m.path, Span::NONE);
        }
    }

    /// Loads a module from text rather than from disk.
    ///
    /// This is what lets a fenced block in a document be compiled in-process:
    /// the documentation examples are real modules, checked by the real
    /// checker against the real standard library, with no temporary directory
    /// and no second process. `name` is what diagnostics will call the module,
    /// so callers pass the document's path and remap the line afterwards.
    ///
    /// `Role::Std` parses with bodyless declarations allowed, which is how a
    /// document can show a signature without inventing an implementation for
    /// it.
    ///
    /// The module belongs to `pkg` when there is one.
    ///
    /// Documentation about a library shows the library's *own* files —
    /// `cents.buri` importing its neighbour — and those imports are legal only
    /// from inside the package. Saying which package the example belongs to is
    /// what lets such a block be compiled rather than merely displayed.
    ///
    /// `path` is one nothing has loaded yet: a generated module's is looked up
    /// before it gets here, a snippet's is its origin and a tool's `main` is
    /// `(tool main)`, which no import names.
    pub fn load_source_in(
        &mut self,
        path: &str,
        role: Role,
        text: String,
        pkg: Option<crate::build::workspace::PackageId>,
    ) -> Option<ModuleId> {
        // Generated text has no file on disk, so the module path is its whole
        // identity — and a map kept between compilations (`build::sources`)
        // already holds the last one. Adding unconditionally minted a fresh id
        // for the same module on every analysis, which re-parsed it and left
        // the old entry in the map for good.
        let file = match self.map.find(path) {
            Some(id) if self.map.text(id) == text => id,
            Some(id) => {
                self.map
                    .replace(std::collections::HashMap::from([(id, text)]));
                self.cache.forget(id);
                id
            }
            None => self.map.add(path.to_string(), PathBuf::new(), text),
        };
        let bodyless = matches!(role, Role::Std | Role::Platform);
        let (ast, errors) = self.cache.parse(self.map.shared_text(file), file, bodyless);
        self.diags.extend(errors.iter().cloned());
        let id = self.modules.push(|id| ModuleData {
            id,
            path: path.to_string(),
            file,
            role,
            ast,
            pkg,
            disk: None,
        });
        self.by_path.insert(path.to_string(), id);
        self.load_imports(id);
        Some(id)
    }

    /// The `testing` block is required when the directory is there
    /// (BUILD-FILES.md:194-196).
    ///
    /// Nothing else can ask this. `unused-source` walks the files and
    /// finds the ones inside `testing/` — but `testing/lib.buri` is an entry
    /// point, so it is in the known set unconditionally, and a `testing/`
    /// directory holding nothing but its own entry point passed with no block
    /// at all. The surface was then invisible: no target compiled it, and
    /// `//pkg/testing` resolved to a file the build had never heard of.
    fn check_testing_surface_declared(&mut self, ws: &Workspace, target: TargetId) {
        let pkg = ws.package(target.package);
        let dir = pkg.dir.join("testing");
        if !dir.is_dir() {
            return;
        }
        // A `testing/` that carries its own BUILD.buri is a package of its
        // own, and its files are that package's business.
        if ws.owning_package(&dir.join("x")) != Some(target.package) {
            return;
        }
        if pkg.build.library().is_some_and(|l| l.testing.is_some()) {
            return;
        }
        self.diags.push(
            Diagnostic::templated("undeclared-testing-surface", ws.rule(target).keyword())
                .with_bind("package", pkg.label())
                .with_bind("build_file", ws.file_in(target.package, "BUILD.buri")),
        );
    }

    /// A source listed in a rule, named by its package-relative path.
    fn load_package_source(
        &mut self,
        ws: &Workspace,
        target: TargetId,
        rel: &str,
        role: Role,
        span: Span,
    ) -> Option<ModuleId> {
        let pkg = ws.package(target.package);
        // An entry point is named by the rule kind rather than listed
        // (BUILD-FILES.md:140-144, 194-196). Listing one says nothing the rule
        // did not already say, and it reads as though the rule could be
        // written without it — which is not a state the build system wants to
        // have a diagnostic for.
        if is_entry_point(rel) {
            self.diags
                .push(Diagnostic::templated("entry-point-listed", span).with_bind("source", rel));
            return None;
        }
        let disk = pkg.dir.join(rel);
        if !disk.is_file() {
            self.diags.push(
                Diagnostic::templated("unknown-source", span)
                    .with_bind("source", rel)
                    .with_bind("field", "sources"),
            );
            return None;
        }
        // The path *is* the file, so nothing is stripped: what a rule listed
        // in `sources` and what an import writes are one string.
        let path = pkg.module_path(rel);
        let rel = ws.rel_of(&disk);
        self.load_file(&path, &rel, disk, role, span)
    }

    /// Every rule in this target's closure that declares a generator.
    ///
    /// Over the closure rather than over the target, because a dependency's
    /// generated modules are what the dependent is built from: a library whose
    /// generator failed has to say so wherever it is compiled into something,
    /// not only when that library is the target named on the command line.
    fn load_closure_generators(&mut self, ws: &Workspace, target: TargetId) {
        for &member in ws.shared_closure(target).iter() {
            self.load_generators(ws, member);
        }
    }

    /// Everything one rule's `generators` produced: the diagnostics the run
    /// collected, then a module per entry the generator named.
    ///
    /// The work happened in the build layer — `generators::prepare`, at the one
    /// door every command opens a repository through — because the front end
    /// can neither build nor spawn a tool. What arrives here is data.
    fn load_generators(&mut self, ws: &Workspace, target: TargetId) {
        if crate::build::generators::declared(ws, target).is_empty()
            && !crate::build::generators::has_contracts(ws, target)
        {
            return;
        }
        // Once per rule per compilation. `analyze_all` batches units and every
        // unit asks about its whole closure, so without this a library two
        // targets both depend on reports its generator's diagnostics twice.
        if !self.generated_rules.insert(target) {
            return;
        }
        // Before anything the run produced: a tool built from the target that
        // declares it is a cycle, and saying so is the whole answer.
        if let Some((generator, path)) = crate::build::generators::cycle_of(ws, target) {
            self.diags.push(
                Diagnostic::templated("circular-generator", generator.tool.span)
                    .with_bind("tool", generator.tool.value.as_str())
                    .with_bind("target", ws.label(target))
                    .with_bind("path", crate::build::generators::cycle_sentence(ws, &path)),
            );
            return;
        }
        self.report_outcome(ws, target);
        let pkg = ws.package(target.package);
        for module in ws.generated.outcome(target).iter().flat_map(|o| &o.modules) {
            let path = pkg.module_path(&module.name);
            self.load_generated(&path, Role::Source);
        }
    }

    /// What one rule's generators reported, once per compilation: by the rule
    /// itself, or by a rule whose tool's contract types are this rule's.
    fn report_outcome(&mut self, ws: &Workspace, target: TargetId) {
        if !self.reported_rules.insert(target) {
            return;
        }
        let Some(outcome) = ws.generated.outcome(target) else {
            return;
        };
        for (d, span) in &outcome.diagnostics {
            let reported = self.generator_diagnostic(d, *span);
            self.diags.push(reported);
        }
        for fault in &outcome.broken_tools {
            if !self.broken_tools.insert(fault.tool.clone()) {
                continue;
            }
            match &fault.report {
                crate::build::tools::Report::Compiled { diagnostics, map } => {
                    for d in diagnostics {
                        let reported = self.refiled(map, d);
                        self.diags.push(reported);
                    }
                }
                crate::build::tools::Report::Contract(t) => {
                    let found = crate::build::tools::contract_of(ws, *t, self.map);
                    self.diags.extend(found);
                }
                crate::build::tools::Report::Generated(t) => self.report_outcome(ws, *t),
                crate::build::tools::Report::Failed { at, .. } => {
                    let mut whys = ws.generated.failures_of(&fault.tool).into_iter();
                    let mut reported = Diagnostic::templated("tool-failed", *at)
                        .with_bind("tool", fault.tool.clone())
                        .with_bind("why", whys.next().unwrap_or_default());
                    for why in whys {
                        reported = reported.with_note(why);
                    }
                    self.diags.push(reported);
                }
            }
        }
        for (finding, entry) in &outcome.findings {
            let origin = crate::build::generators::Origin {
                file: finding.file.clone(),
                span: finding.span,
            };
            let span = self.generator_origin(Some(&origin)).unwrap_or(*entry);
            self.diags.push(finding.diagnostic(span));
        }
    }

    /// One diagnostic a generator reported, as one this toolchain prints.
    ///
    /// A code the catalogue knows prints under that code with the generator's
    /// own sentence, which is what keeps every `proto-*` page working when the
    /// `.proto` reader is a generator. A code it does not know prints under
    /// `tool-diagnostic`, naming the code the generator asked for — a
    /// generator cannot invent a page, and a diagnostic with no page has no
    /// wording anybody can hold it to.
    fn generator_diagnostic(
        &mut self,
        d: &crate::build::generators::Diagnostic,
        entry: Span,
    ) -> Diagnostic {
        let span = self.generator_origin(d.origin.as_ref()).unwrap_or(entry);
        // The two the loader raises itself, whose wording is their page's.
        if d.code == "tool-failed" {
            return Diagnostic::templated("tool-failed", span)
                .with_bind("tool", d.message.clone())
                .with_bind("why", d.note.clone().unwrap_or_default());
        }
        if d.code == "unknown-source" {
            return Diagnostic::templated("unknown-source", span)
                .with_bind("source", d.message.clone())
                .with_bind("field", "generators");
        }
        // An input the operating system would not hand over: the message is
        // already the whole sentence, and there is no page behind it.
        if d.code == crate::build::generators::UNREADABLE {
            let mut reported = Diagnostic::error(span, d.message.clone());
            reported.fix = d.fix.clone();
            return reported;
        }
        if d.code == "generator-duplicate-module" {
            let mut reported = Diagnostic::templated("generator-duplicate-module", span)
                .with_bind("module", d.message.clone());
            reported.notes.extend(d.note.clone());
            return reported;
        }
        let known = crate::documentation::page_of_code(&d.code).is_some();
        let mut reported = match known {
            true => Diagnostic::error(span, d.message.clone()).with_code(d.code.clone()),
            false => Diagnostic::templated("tool-diagnostic", span)
                .with_bind("code", d.code.clone())
                .with_bind("message", d.message.clone()),
        };
        if let Some(note) = &d.note {
            reported = reported.with_note(note.clone());
        }
        if let Some(fix) = &d.fix {
            reported = reported.with_fix(fix.clone());
        }
        reported
    }

    /// The span a generator's origin names, once the file it names is in the
    /// source map.
    ///
    /// `None` when the generator named a file this repository does not have,
    /// which leaves the diagnostic on the `generators` entry rather than on a
    /// position nobody can open.
    fn generator_origin(
        &mut self,
        origin: Option<&crate::build::generators::Origin>,
    ) -> Option<Span> {
        let origin = origin?;
        let ws = self.ws?;
        let disk = ws.root.join(&origin.file);
        let file = self.map.load(&origin.file, &disk).ok()?;
        let len = self.map.text(file).len();
        let start = origin.span.0.min(len);
        let end = origin.span.1.min(len).max(start);
        Some(Span::new(file, start, end))
    }

    /// `d`, spanned against `from`, as the same diagnostic spanned against
    /// this compilation's map: a tool's build reports against a map of its
    /// own, on the same files.
    fn refiled(&mut self, from: &SourceMap, d: &Diagnostic) -> Diagnostic {
        let mut d = d.clone();
        let map = &mut *self.map;
        let mut refile = |span: &mut Span| {
            let file = from.get(span.file);
            span.file = map.find(&file.name).unwrap_or_else(|| {
                map.add(file.name.clone(), file.abs_path.clone(), file.text.clone())
            });
        };
        refile(&mut d.span);
        for s in &mut d.secondary_spans {
            refile(&mut s.span);
        }
        for e in &mut d.edits {
            refile(&mut e.at);
        }
        d
    }

    /// A module a generator produced. Its text comes from the store, and it
    /// goes through `load_source_in` — the same seam a `.proto` module and a
    /// documented fence take, so the real parser and the real checker see it.
    fn load_generated(&mut self, path: &str, role: Role) -> Option<ModuleId> {
        if let Some(id) = self.by_path.get(path) {
            return Some(*id);
        }
        let ws = self.ws?;
        let module = ws.generated.module(path)?;
        let pkg = ws.generated.owner(path).map(|t| t.package);
        self.load_source_in(path, role, module.text.clone(), pkg)
    }

    fn load_std(&mut self, path: &str, span: Span) -> Option<ModuleId> {
        if let Some(id) = self.by_path.get(path) {
            return Some(*id);
        }
        // `platform/effect` is what the table holds and `platform/effect/lib.buri`
        // names the same module the long way round. The module is keyed by the
        // canonical spelling, so the two cannot become two.
        let Some((index, module)) = standard_library::find_index(path)
            .and_then(|i| standard_library::MODULES.get(i).map(|m| (i, m)))
        else {
            let diagnostic = Diagnostic::templated("unknown-module", span)
                .with_bind("problem", format!("there is no module \"{path}\""))
                .with_fix(format!(
                    "check the path; the standard library's modules are all {}",
                    standard_library::roots_phrase()
                ));
            self.diags.push(diagnostic);
            return None;
        };
        let written = path;
        let path = module.path;
        if let Some(id) = self.by_path.get(path) {
            let id = *id;
            self.alias(written, id);
            return Some(id);
        }
        let file = self.map.standard(index);
        let (ast, errors) = self.cache.parse(self.map.shared_text(file), file, true);
        self.diags.extend(errors.iter().cloned());
        let role = if standard_library::is_platform_module(path) {
            Role::Platform
        } else {
            Role::Std
        };
        let id = self.modules.push(|id| ModuleData {
            id,
            path: path.to_string(),
            file,
            role,
            ast,
            pkg: None,
            disk: None,
        });
        self.by_path.insert(path.to_string(), id);
        self.alias(written, id);
        self.load_imports(id);
        Some(id)
    }

    /// Records that `written` reaches the module already loaded as `id`.
    ///
    /// A module has one identity — one [`ModuleData`], one canonical path —
    /// and two legal spellings, because which one an import writes depends on
    /// whether it crosses a package boundary. `by_path` is therefore every
    /// spelling that reaches a module rather than one key per module: the
    /// resolver looks a module up by the string in the import line, and both
    /// strings have to land on the same module or the types they carry are
    /// not the same types.
    /// [`Workspace::resolve_module`], once per path for this load.
    fn resolve(
        &mut self,
        ws: &Workspace,
        path: &str,
    ) -> std::rc::Rc<Result<ModuleLocation, String>> {
        if let Some(hit) = self.resolved.get(path) {
            return std::rc::Rc::clone(hit);
        }
        let found = std::rc::Rc::new(ws.resolve_module(path));
        self.resolved
            .insert(path.to_string(), std::rc::Rc::clone(&found));
        found
    }

    fn alias(&mut self, written: &str, id: ModuleId) {
        if !self.by_path.contains_key(written) {
            self.by_path.insert(written.to_string(), id);
        }
    }

    /// Loads by module path, resolving through the workspace.
    fn load_path(&mut self, path: &str, role: Role, span: Span) -> Option<ModuleId> {
        if let Some(id) = self.by_path.get(path) {
            return Some(*id);
        }
        if standard_library::is_std_path(path) {
            return self.load_std(path, span);
        }
        let Some(ws) = self.ws else {
            self.diags.push(
                Diagnostic::templated("module-outside-repository", span).with_bind("path", path),
            );
            return None;
        };
        // `m.path` rather than `path`: two spellings reach one file — a module
        // is `//lib/money` from outside and `//lib/money/lib.buri` from inside
        // — and the module is keyed by the file, so the two cannot become two
        // copies of everything the file declares.
        let resolved = self.resolve(ws, path);
        match &*resolved {
            Ok(ModuleLocation::InPackage(m)) => {
                let id = match m.kind {
                    ModuleKind::Generated => self.load_generated(&m.path, role),
                    _ => self.load_file(&m.path, &m.rel, m.file.clone(), role, span),
                };
                if let Some(id) = id {
                    self.alias(path, id);
                }
                id
            }
            Ok(ModuleLocation::Std { .. }) => self.load_std(path, span),
            Err(msg) => {
                // The resolver says which of the several ways a path can fail
                // to name a file this one took, so the whole sentence is bound.
                // A module a `generators` entry did not produce has the reason
                // reported where the entry or its input is written; a
                // second one here would only repeat them.
                // Nor is a root file already reported missing at the build
                // file that needs it.
                let reported = ["lib.buri", "platform.buri"]
                    .into_iter()
                    .any(|root| self.rootless.contains(&(path.to_string(), root)));
                // Nor is a module in a package whose generator failed: that
                // failure is reported, and is likely why the module is missing.
                let generator_failed = ws
                    .package_of_file(path.trim_start_matches("//"))
                    .is_some_and(|p| ws.targets_of(p).any(|t| ws.generated.failed(t)));
                if msg != crate::build::workspace::GENERATED_NOTHING
                    && !reported
                    && !generator_failed
                {
                    self.diags.push(
                        Diagnostic::templated("unknown-module", span)
                            .with_bind("problem", msg.clone())
                            .with_fix(
                                "create the file the path names, or correct the path — a module \
                                 path maps to exactly one file, with no search",
                            ),
                    );
                }
                None
            }
        }
    }

    /// Loads the file `rel`, at `disk`, as the module `path`. `rel` is the
    /// file's path from the repository root, which the caller already has.
    pub(crate) fn load_file(
        &mut self,
        path: &str,
        rel: &str,
        disk: PathBuf,
        role: Role,
        span: Span,
    ) -> Option<ModuleId> {
        if let Some(id) = self.by_path.get(path) {
            return Some(*id);
        }
        MODULES_LOADED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let ahead = match self.map.find(rel) {
            None => self.prefetched.remove(rel),
            Some(_) => None,
        };
        let (file, ahead) = match ahead {
            Some((text, parsed)) => (self.map.add(rel, disk.clone(), text), Some(parsed)),
            None => match self.map.load(rel, &disk) {
                Ok(f) => (f, None),
                Err(e) => {
                    if self.unreadable.insert(rel.to_string()) {
                        self.diags.push(
                            Diagnostic::error(span, format!("cannot read {rel}: {e}"))
                                .with_fix("check the file exists and is readable"),
                        );
                    }
                    return None;
                }
            },
        };
        // A repository platform's `platform.buri` declares its entries and its
        // production structs' methods without a body.
        let bodyless = self.is_platform_surface(path);
        let (ast, errors) = match ahead {
            Some(mut parsed) => {
                parsed.module.refile(file);
                for e in &mut parsed.errors {
                    e.refile(file);
                }
                self.cache.adopt(file, parsed)
            }
            None => self.cache.parse(self.map.shared_text(file), file, bodyless),
        };
        self.diags.extend(errors.iter().cloned());

        let pkg = self.ws.and_then(|ws| ws.package_of_file(rel));
        let id = self.modules.push(|id| ModuleData {
            id,
            path: path.to_string(),
            file,
            role,
            ast,
            pkg,
            disk: Some(disk),
        });
        self.by_path.insert(path.to_string(), id);

        self.load_imports(id);
        Some(id)
    }

    /// Loads everything a module imports, checking each import line against
    /// the rules that govern where a path may be named from.
    ///
    /// A standard library module's re-exports wait: each loads when an import
    /// of the module names something it re-exports ([`wants`]).
    /// `platform/effect/testing` re-exports the headless renderer, and every
    /// test that takes an allocator imports it, so a test that renders
    /// nothing loads none of `ui/`. Unless [`load_every_reexport`] was
    /// called: then they load at once, as everything else does.
    fn load_imports(&mut self, id: ModuleId) {
        let importer = self.modules.get(id);
        let waits = || {
            importer.file.is_standard()
                && !EVERY_REEXPORT.load(std::sync::atomic::Ordering::Relaxed)
        };
        let imports: Vec<(String, Span, Wanted)> = importer
            .ast
            .items
            .iter()
            .filter_map(|item| match item {
                tree::Item::Import(i) => Some((
                    i.path.clone(),
                    i.path_span,
                    wanted(&importer.ast.tree, specs(&i.clause)),
                )),
                tree::Item::ReExport(r) if !waits() => Some((
                    r.path.clone(),
                    r.path_span,
                    wanted(&importer.ast.tree, Some(r.specs)),
                )),
                _ => None,
            })
            .collect();

        let role = importer.role;
        let importer_path = importer.path.clone();
        let importer_pkg = importer.pkg;
        self.prefetch(imports.iter().map(|(path, _, _)| path.as_str()));

        for (path, span, wanted) in imports {
            self.load_import(&importer_path, importer_pkg, role, &path, span, wanted);
        }
    }

    /// Loads the module one import or re-export of `importer_path` names, and
    /// the re-exports of it that `wanted` needs.
    fn load_import(
        &mut self,
        importer_path: &str,
        importer_pkg: Option<crate::build::workspace::PackageId>,
        role: Role,
        path: &str,
        span: Span,
        wanted: Wanted,
    ) {
        // The names an import binds travel with it, because one of the
        // restrictions below has to say what to re-export, and a fix that names
        // the symbol is the difference between a rule and an instruction.
        let names = wanted.as_deref().unwrap_or_default();
        if !self.check_import_legality(importer_path, importer_pkg, role, path, span, names) {
            self.refused
                .insert((importer_path.to_string(), path.to_string()));
            return;
        }
        // What a module imports is loaded in the role its own path
        // implies, not in the importer's role.
        let target_role = self.role_for(path);
        let target = self.load_path(path, target_role, span);
        // Only the standard library's re-exports wait.
        if let Some(target) = target.filter(|_| matches!(target_role, Role::Std | Role::Platform)) {
            self.wake(target, wanted.as_deref());
        }
        // Only a module of the program's own that imports from `ui/` can
        // hand a node a style that `classify` names at run time.
        if !matches!(role, Role::Std | Role::Platform) && path.starts_with("ui/") {
            self.load_std(standard_library::CLASSIFY_MODULE, Span::NONE);
        }
    }

    /// Loads the waiting re-exports of the standard library module `id` that
    /// an import wanting `wanted` of it needs.
    fn wake(&mut self, id: ModuleId, names: Option<&[String]>) {
        let module = self.modules.get(id);
        let t = &module.ast.tree;
        let waiting = self.waiting.entry(id).or_insert_with(|| {
            let std = module.file.is_standard();
            (reexports_of(module).into_iter())
                .filter(|_| std)
                .cloned()
                .collect()
        });
        // Most imports wake nothing, and then nothing here allocates.
        let woken: Vec<tree::ReExport> = waiting.extract_if(.., |r| wants(t, r, names)).collect();
        for r in woken {
            let module = self.modules.get(id);
            let names = wanted(&module.ast.tree, Some(r.specs));
            let (path, role, pkg) = (module.path.clone(), module.role, module.pkg);
            self.load_import(&path, pkg, role, &r.path, r.path_span, names);
        }
    }

    /// Reads and parses, side by side, the files `paths` name that this load
    /// has not reached, so that loading each in turn finds it parsed.
    ///
    /// The walk itself is unchanged: it still loads each module in order, and
    /// each file gets the id it always got, when it gets there. What it is
    /// handed is a parse under [`UNFILED`], moved to that id, which is what
    /// parsing it there gives — `Module::refile` is held to that. A path the
    /// walk never loads, because its import is refused, costs a parse and
    /// nothing else; one that cannot be read is left for the walk to report.
    fn prefetch<'p>(&mut self, paths: impl Iterator<Item = &'p str>) {
        let Some(ws) = self.ws else { return };
        let mut wanted: Vec<(PathBuf, String, bool)> = Vec::new();
        let mut seen = crate::hash::Set::default();
        for path in paths {
            if self.by_path.contains_key(path) {
                continue;
            }
            let resolved = self.resolve(ws, path);
            let Ok(ModuleLocation::InPackage(m)) = &*resolved else {
                continue;
            };
            if m.kind == ModuleKind::Generated
                || self.by_path.contains_key(&m.path)
                || self.prefetched.contains_key(&m.rel)
                || self.map.find(&m.rel).is_some()
                || !seen.insert(m.rel.clone())
            {
                continue;
            }
            let bodyless = self.is_platform_surface(&m.path);
            wanted.push((m.file.clone(), m.rel.clone(), bodyless));
        }
        // One file is no faster read beside nothing.
        if wanted.len() < 2 {
            return;
        }
        let lexical = self.cache.lexical;
        let one = |i: usize| {
            let (disk, _, bodyless) = wanted.get(i)?;
            let text = crate::diagnostics::SourceText::from(SourceMap::read(disk).ok()?);
            let parsed = if *bodyless {
                crate::parsing::parser::parse_stdlib_shared(&text, UNFILED, lexical)
            } else {
                crate::parsing::parser::parse_shared(&text, UNFILED, lexical)
            };
            Some((text, parsed))
        };
        // A third of the cores. On twelve, four lanes take the CPU one did and
        // six take half again as much, for a sixth less wall time: opening
        // files and faulting in fresh memory meet in the kernel's locks, and
        // the extra lanes land on efficiency cores. Each lane takes every
        // `lanes`-th file, so one large file doesn't leave one lane running
        // long after the rest.
        let lanes = (crate::parallel::cores() / 3).clamp(1, wanted.len());
        let done = crate::parallel::map(lanes, |lane| {
            (lane..wanted.len())
                .step_by(lanes)
                .map(|i| (i, one(i)))
                .collect::<Vec<_>>()
        });
        for (i, ahead) in done.into_iter().flatten() {
            if let (Some((_, rel, _)), Some(ahead)) = (wanted.get(i), ahead) {
                self.prefetched.insert(rel.clone(), ahead);
            }
        }
    }

    /// The role a module is loaded in when something imports it.
    ///
    /// A module's role is a property of the module, not of whoever named it,
    /// so this asks the path and the workspace rather than the importer. The
    /// case that matters is a binary's entry point: `main.buri` is an `Entry`
    /// wherever it is reached from, and the only thing that may reach it is
    /// that binary's own test sources (TESTING.md, "Testing a binary"). Loaded
    /// as ordinary `Source` it would have its `context` rejected — the thing
    /// an entry point exists to do, besides taking its platform's host.
    ///
    /// In a real build this was latent, because `load_unit` pre-loads the
    /// entry point as `Role::Entry` before anything can import it. A test
    /// binary compiled on its own, or a documentation example standing in the
    /// package, reaches it here first.
    fn role_for(&mut self, path: &str) -> Role {
        if standard_library::is_std_path(path) {
            return if standard_library::is_platform_module(path) {
                Role::Platform
            } else {
                Role::Std
            };
        }
        if is_test_only_path(path) {
            return Role::TestOnly;
        }
        if let Some(ws) = self.ws {
            let resolved = self.resolve(ws, path);
            let entry = matches!(
                &*resolved,
                Ok(ModuleLocation::InPackage(m)) if m.kind == ModuleKind::BinaryEntry
            );
            if entry {
                return Role::Entry;
            }
        }
        Role::Source
    }

    /// Whether a test-only module stands in an effect package: an effect's
    /// testing surface whose path does not say so, as a documented example's.
    fn effect_testing_module(
        &self,
        role: Role,
        pkg: Option<crate::build::workspace::PackageId>,
    ) -> bool {
        let (Some(ws), Some(pkg)) = (self.ws, pkg) else {
            return false;
        };
        role == Role::TestOnly && ws.package(pkg).path.starts_with("platform/effect/")
    }

    /// Whether a module path is a repository platform's `platform.buri`.
    fn is_platform_surface(&mut self, path: &str) -> bool {
        let Some(ws) = self.ws else { return false };
        path.ends_with("/platform.buri")
            && matches!(
                &*self.resolve(ws, path),
                Ok(ModuleLocation::InPackage(m)) if m.kind == ModuleKind::PlatformSurface
            )
    }

    /// The import restrictions. Each one is visible in the import line, which
    /// is where the person writing it is looking.
    fn check_import_legality(
        &mut self,
        importer_path: &str,
        importer_pkg: Option<crate::build::workspace::PackageId>,
        role: Role,
        path: &str,
        span: Span,
        names: &[String],
    ) -> bool {
        if path.starts_with('.') {
            self.diags
                .push(Diagnostic::templated("relative-import", span).with_bind("path", path));
            return false;
        }

        // `platform/host` names the backends' production structs, which a
        // platform lists as its host type's fields, so only a `platform.buri`
        // may name them. Everything else takes its platform's host as its
        // entry's parameter, which is where authority enters a program. Asked
        // of the canonical spelling, so that naming the surface file the long
        // way round is not a way past the gate.
        if standard_library::canonical(path) == Some(standard_library::HOST_STRUCTS_MODULE)
            && standard_library::find(importer_path).is_none()
            && !self.is_platform_surface(importer_path)
        {
            self.diags.push(
                Diagnostic::templated("host-import-outside-platform", span)
                    .with_bind("path", standard_library::HOST_STRUCTS_MODULE),
            );
            return false;
        }

        // An internal module is the library's own: the compiler loads it, or
        // another standard library module imports it, and nothing else does.
        if let Some(module) = standard_library::find(path)
            .filter(|m| m.internal && standard_library::find(importer_path).is_none())
        {
            self.diags.push(
                Diagnostic::templated("internal-std-import", span).with_bind("path", module.path),
            );
            return false;
        }

        // A path containing a `testing` segment is importable only from a test
        // source — or from another test-only module.
        //
        // The importer's own path is asked as well as its role, because the two
        // answer for different modules. A repository's `testing/` source is
        // `Role::TestOnly` and the role settles it; a standard-library one is
        // `Std` or `Platform`, since that is what lets it declare an operation
        // the runtime supplies, and its path is the only thing that says it is
        // test-only. `core/testing/check` reports through `core/testing/assert`
        // and is the module that needed this. It grants nothing new: a module
        // with a `testing` segment is already out of reach of a library source,
        // so what it may import is a question about test sources only.
        if is_test_only_path(path) && !role.is_test_context() && !is_test_only_path(importer_path) {
            // The second note names the importer, which the page cannot.
            self.diags.push(
                Diagnostic::templated("test-only-import", span)
                    .with_note(format!("{importer_path} is not one")),
            );
            return false;
        }

        // `core/platforms/testing/state` narrows the rule above to an effect's
        // testing surface. An ordinary test has its own values and needs none.
        if standard_library::canonical(path) == Some(standard_library::PLATFORM_STATE_MODULE)
            && !standard_library::is_effect_testing_path(importer_path)
            && !self.effect_testing_module(role, importer_pkg)
        {
            self.diags.push(
                Diagnostic::templated("platform-testing-only-import", span)
                    .with_note(format!("{importer_path} is not one")),
            );
            return false;
        }

        let Some(ws) = self.ws else { return true };
        if !path.starts_with("//") {
            return true;
        }

        // A `//...` path always resolves inside this repository, so there is no
        // `core/` case to skip past here.
        let resolved = self.resolve(ws, path);
        let loc = match &*resolved {
            Ok(ModuleLocation::InPackage(loc)) => loc,
            // A schema in another package, or a module its stopped generator
            // would have written, is internal to that package whether or not
            // its generator ran in this build. `load_path` keeps quiet about
            // the second, so without this the import would go unreported.
            Err(msg) => {
                let rest = path.trim_start_matches("//");
                let schema = rest.ends_with(".proto") && ws.root.join(rest).is_file();
                let stopped = msg == crate::build::workspace::GENERATED_NOTHING;
                let owner = ws
                    .package_of_file(rest)
                    .filter(|p| Some(*p) != importer_pkg && (schema || stopped));
                if let Some(owner) = owner {
                    self.diags.push(internal_import(ws, owner, path, span));
                    return false;
                }
                // `load_path` reports every other resolution failure itself.
                return true;
            }
            Ok(_) => return true,
        };

        // An app's code reaches its own app and shared packages, and shared
        // code reaches no app. Asked of every module, generated and test-only
        // alike, because each one's package says where it belongs. The module
        // still loads, so the names it brings are not reported again as
        // unknown.
        if let Some(from) = importer_pkg {
            let refusal = crate::build::workspace::reach_refusal(
                ws.package(from),
                ws.package(loc.package),
                "imports",
                span,
            );
            self.diags.extend(refusal);
        }

        // A test source is not a module anybody can name. Test sources are
        // compiled independently — one test binary each — so there is nothing
        // for an import to resolve to, whoever writes it (TESTING.md, "What a
        // test can reach").
        if is_declared_test_source(ws, loc.package, &loc.path) {
            self.diags
                .push(Diagnostic::templated("test-source-import", span).with_bind("path", path));
            return false;
        }

        // A surface is named as a module — `//lib/money`, `//lib/money/testing`
        // — wherever it is written, including from inside the package that
        // owns it: a suite reaches its own library the way its dependents do.
        // Every other module is a file, and its path is that file's name.
        //
        // So the check is on the *kind*, and the same-package guard is only
        // about which diagnostic gets to speak: from outside, a path naming a
        // module inside another package is `internal-import`, and telling its
        // writer to add `.buri` would be telling them to write a different
        // error.
        //
        // The fix is read off the resolver rather than guessed. One textual
        // rule cannot produce both answers: in a repository holding
        // `lib/money/cents.buri` and `cmd/app/main.buri`, `//lib/money/cents`
        // means `cents.buri` while `//cmd/app/main` means `main.buri`, and
        // only the layout says which.
        //
        // A generated module is the third thing that names itself: it has no
        // file, and the name is whatever the generator called it. Telling its
        // importer to add `.buri` would name a file that will never exist.
        let names_itself = matches!(
            loc.kind,
            ModuleKind::LibrarySurface
                | ModuleKind::TestingSurface
                | ModuleKind::Generated
                | ModuleKind::PlatformSurface
        );
        if Some(loc.package) == importer_pkg
            && !names_itself
            && !crate::build::workspace::names_a_file(path)
        {
            let d = Diagnostic::templated("import-missing-extension", span)
                .with_bind("path", path)
                .with_fix(format!("write \"{}\"", loc.path))
                .with_edit(span.inside_quotes(), &loc.path);
            self.diags.push(d);
            return false;
        }

        match loc.kind {
            // A `//pkg/inner` import resolves only inside `//pkg`. A
            // generated module is one of these: it belongs to the rule that
            // declared the generator, and reaches the outside world the way
            // every other internal module does — through `lib.buri`.
            ModuleKind::Internal | ModuleKind::Generated => {
                if Some(loc.package) != importer_pkg {
                    self.diags
                        .push(internal_import(ws, loc.package, path, span));
                    return false;
                }
                // Inside the package, every other module may reach it — but a
                // test source may not. A test reaches its library the way a
                // dependent does, and that is the rule that confines a suite to
                // the public surface (TESTING.md:105-130). The importer is in
                // `loc.package`: the check above returned otherwise.
                if is_declared_test_source(ws, loc.package, importer_path) {
                    let owner = ws.package(loc.package).label();
                    // The names the import asked for, already spelled as a
                    // phrase — the page has no way to list them.
                    let what = match names {
                        [] => "what the test needs".to_string(),
                        [one] => format!("`{one}`"),
                        many => format!("`{}`", many.join("`, `")),
                    };
                    self.diags.push(
                        Diagnostic::templated("test-internal-import", span)
                            .with_bind("test_source", source_file_of(importer_path))
                            .with_bind("owner", owner.as_str())
                            .with_bind("exports", what)
                            .with_bind("library_file", ws.file_in(loc.package, "lib.buri")),
                    );
                    return false;
                }
                // Inside one package, the boundary is still there: it belongs
                // to the *rule*, not to the directory (BUILD-FILES.md:301-308).
                // A binary's sources reach the library beside them only
                // through `//pkg`, and a library may not reach the binary at
                // all. Asking which package the importer is in answered the
                // first question with "yes, it is right there", which is
                // exactly the case the two rules are about.
                let rule_of = |pkg: Option<crate::build::workspace::PackageId>, p: &str| {
                    ws.rule_of_module(pkg?, p)
                };
                // `loc.path` and not `path`: this asks which *file* a rule
                // owns, so it needs the module's canonical path rather than
                // the string somebody typed. An extensionless spelling would
                // otherwise find no file and skip the check in silence.
                let importer_rule = rule_of(importer_pkg, importer_path);
                let target_rule = rule_of(Some(loc.package), &loc.path);
                if let (Some(from), Some(to)) = (importer_rule, target_rule) {
                    if from != to {
                        let owner = ws.package(loc.package).label();
                        let importer_file = source_file_of(importer_path);
                        let d = match to {
                            RuleKind::Library => {
                                Diagnostic::templated("binary-internal-import", span)
                                    .with_bind("path", path)
                                    .with_bind("owner", owner.as_str())
                                    .with_bind("library_file", ws.file_in(loc.package, "lib.buri"))
                                    .with_bind("surface", ws.import_path(loc.package, "lib.buri"))
                                    .with_bind("importer_file", importer_file)
                                    .with_bind("rule", from.name())
                            }
                            RuleKind::Binary => Diagnostic::templated("binary-source-import", span)
                                .with_bind("path", path)
                                .with_bind("owner", owner.as_str())
                                .with_bind("importer_file", importer_file)
                                .with_bind("rule", from.name()),
                            RuleKind::Tool => Diagnostic::templated("tool-source-import", span)
                                .with_bind("path", path)
                                .with_bind("owner", owner.as_str())
                                .with_bind("importer_file", importer_file)
                                .with_bind("rule", from.name()),
                        };
                        self.diags.push(d);
                        return false;
                    }
                }
            }
            // A binary's entry point is importable only from that binary's own
            // test sources.
            ModuleKind::BinaryEntry => {
                let same_package = Some(loc.package) == importer_pkg;
                if !same_package || !role.is_test_context() {
                    self.diags.push(
                        Diagnostic::templated("binary-entry-import", span).with_bind("path", path),
                    );
                    return false;
                }
            }
            _ => {}
        }

        // A legal import of another package's library is still a use the
        // importing rule has to declare. Not where the import already crossed
        // an app: declaring it would not make it legal.
        if let Some(from) =
            importer_pkg.filter(|f| *f != loc.package && loc.kind != ModuleKind::PlatformSurface)
        {
            let target = ws
                .rule_of_module(from, importer_path)
                .and_then(|kind| ws.target(from, kind));
            if let Some(target) = target.filter(|t| ws.undeclared(*t, loc.package, &loc.path)) {
                self.diags.push(ws.missing_dependency(
                    target,
                    span,
                    source_file_of(importer_path).as_str(),
                    "imports",
                    &ws.module_label(loc.package, &loc.path),
                ));
            }
        }
        true
    }
}

/// `internal-import`: `path` names a module inside `owner`, which only
/// `owner`'s own sources may import.
fn internal_import(
    ws: &Workspace,
    owner: crate::build::workspace::PackageId,
    path: &str,
    span: Span,
) -> Diagnostic {
    Diagnostic::templated("internal-import", span)
        .with_bind("path", path)
        .with_bind("library_file", ws.file_in(owner, "lib.buri"))
        .with_bind("surface", ws.import_path(owner, "lib.buri"))
        .with_bind("owner", ws.package(owner).label().as_str())
}

/// The three package-relative names a rule names by its kind rather than by
/// listing: a library's surface, a binary's entry point, and the `testing`
/// block's surface.
fn is_entry_point(rel: &str) -> bool {
    matches!(rel, "lib.buri" | "main.buri" | "testing/lib.buri")
}

/// The file a `//...` module path names, relative to the repository root:
/// `//lib/money/test/cents.buri` -> `lib/money/test/cents.buri`.
///
/// Since an import names a file this is only the `//` coming off. It is kept
/// as a function because the *reason* is worth a name: prose wants the file,
/// and a path that is not a repository path comes back unchanged rather than
/// being an error.
fn source_file_of(path: &str) -> String {
    path.strip_prefix("//").unwrap_or(path).to_string()
}

/// True when a rule lists this module in its `test.sources`.
///
/// That is the only thing that makes a module a test source (TESTING.md:37-40)
/// — not the directory it sits in and not a flag — so it is also the only thing
/// worth asking. A snippet compiled from a document is named by its origin
/// rather than by a `//...` path, so it is never one, which is what keeps a
/// documented example of a library's own internals compilable.
fn is_declared_test_source(
    ws: &Workspace,
    pkg_id: crate::build::workspace::PackageId,
    path: &str,
) -> bool {
    let Some(rel) = ws.package_relative(pkg_id, path) else {
        return false;
    };
    let build = &ws.package(pkg_id).build;
    let listed =
        |suite: &crate::build::buildfile::TestSuite| suite.sources.iter().any(|s| s.value == rel);
    build
        .library()
        .and_then(|l| l.test.as_ref())
        .is_some_and(listed)
        || build
            .binary()
            .and_then(|b| b.test.as_ref())
            .is_some_and(listed)
}

/// How many repository modules this process's loaders read in, counting a
/// module once per compilation that loads it. `BURI_PROFILE` prints it,
/// because unlike instructions it is the same on every run.
static MODULES_LOADED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// See [`MODULES_LOADED`].
pub fn modules_loaded() -> u64 {
    MODULES_LOADED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Set by [`load_every_reexport`].
static EVERY_REEXPORT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Makes every load of this process load a standard library module's
/// re-exports with the module, rather than when an import names one.
///
/// The language server calls it: an editor completing `import { | }` from
/// `platform/effect/testing` should be offered `render` before anything
/// names it, and an editor's analysis isn't counted in instructions.
pub fn load_every_reexport() {
    EVERY_REEXPORT.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// What an import wants of the module it names: the names it imports, or
/// `None` for a namespace import, which can reach every one.
pub(crate) type Wanted = Option<Vec<String>>;

/// The specifiers an import line lists, or `None` for a namespace import.
pub(crate) type Specs = Option<crate::parsing::flat::List<tree::ImportSpec>>;

/// The specifiers of an import line's clause.
pub(crate) fn specs(clause: &tree::ImportClause) -> Specs {
    match clause {
        tree::ImportClause::Named(specs) => Some(*specs),
        tree::ImportClause::Namespace(_) => None,
    }
}

/// What a line listing `specs` wants of its module: the names, as the module
/// it names spells them.
pub(crate) fn wanted(t: &crate::parsing::flat::Tree, specs: Specs) -> Wanted {
    specs.map(|specs| {
        (t.list(specs).iter())
            .map(|s| t.name(s.name).to_string())
            .collect()
    })
}

/// The re-exports of `module`, in order.
pub(crate) fn reexports_of(module: &ModuleData) -> Vec<&tree::ReExport> {
    (module.ast.items.iter())
        .filter_map(|item| match item {
            tree::Item::ReExport(r) => Some(r),
            _ => None,
        })
        .collect()
}

/// Whether an import wanting `wanted` of a standard library module needs its
/// re-export `r` loaded: a namespace import needs every one, and otherwise it
/// needs those that list a wanted name.
///
/// A name no re-export lists needs none. If the module doesn't declare it
/// either, the import is a mistake, and its diagnostic offers the nearest
/// name a re-export lists without loading it. The loader asks this, and
/// [`crate::compiler::driver`]'s `reach` asks it the same way.
pub(crate) fn wants(
    t: &crate::parsing::flat::Tree,
    r: &tree::ReExport,
    wanted: Option<&[String]>,
) -> bool {
    wanted.is_none_or(|names| {
        (t.list(r.specs).iter()).any(|s| names.iter().any(|n| t.name(s.local()) == n))
    })
}
