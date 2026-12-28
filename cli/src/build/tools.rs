//! `tool` rules: programs the build runs on a language's files.
//!
//! ```text
//! tool {                      // tools/lines/BUILD.buri
//!     check {}
//!     format {}
//! }
//! ```
//!
//! A tool's `tool.buri` exports one function per block, and has no `main`. To
//! run one, the build writes a `main` that calls `core/tool`'s `serve` with the
//! tool's entry points ([`harness`]), compiles it to an executable for this
//! machine once per key, and hands it one line of JSON on standard input:
//!
//! ```text
//! -> {"entry":"check","inputs":[{"path":"lib/a.lines","language":"lines","value":"..."}],"files":[]}
//! <- {"diagnostics":[...],"needs":[]}
//! ```
//!
//! An answer that `needs` a file is asked again with that file in `files`, and
//! every path needed so far in `asked`. A `generate` answer that needs a path
//! not in `asked` leaves its modules out, since only the last answer's are read.
//! Every exchange is cached under the tool's program key and the request, so
//! editing the tool, the file, or a file it read asks again, and nothing else
//! does.
//!
//! The toolchain's own tools are `json`, whose entry points are native
//! ([`crate::languages::json`]), and `proto` and `textproto`, whose
//! `check` and `generate` are Buri programs like any other tool and whose
//! `format` is native ([`crate::languages::proto`],
//! [`crate::languages::textproto`]).

use crate::build::buildfile::{self, Output, Spanned};
use crate::build::cache::{Action, ActionKey, Cache, KeyBuilder};
use crate::build::session::Session;
use crate::build::workspace::{RuleKind, TargetId, Workspace};
use crate::commands::arguments::Flags;
use crate::diagnostics::{Diagnostic, Span};
use crate::json::Value;
use crate::languages::{Finding, Kind, Language, Said};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The entry points a tool may export, one per block.
pub const ENTRY_POINTS: [&str; 3] = ["check", "format", "generate"];

/// The built-in JSON tool: `check`, `format` and `generate`, in-tree.
///
/// A built-in tool has a bare name and a repository one is a `//label`, as
/// with platforms.
pub const JSON: &str = "json";

/// The built-in `.proto` tool: `check`, `format` and `generate`.
pub const PROTO: &str = "proto";

/// The built-in text format tool: `check`, `format` and `generate`.
pub const TEXTPROTO: &str = "textproto";

/// What a tool name refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    /// A `tool` rule in this repository.
    Repo(TargetId),
    Json,
    Proto,
    Textproto,
}

/// Why a name names no tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unresolved {
    /// A `//label` naming a binary, which is what a generator used to be.
    Binary,
    Nothing,
}

/// The tool a name refers to.
pub fn resolve(workspace: &Workspace, name: &str) -> Result<Tool, Unresolved> {
    match name {
        JSON => return Ok(Tool::Json),
        PROTO => return Ok(Tool::Proto),
        TEXTPROTO => return Ok(Tool::Textproto),
        _ => {}
    }
    let path = name.strip_prefix("//").ok_or(Unresolved::Nothing)?;
    let package = workspace.package_by_path(path).ok_or(Unresolved::Nothing)?;
    if let Some(tool) = workspace.target(package, RuleKind::Tool) {
        return Ok(Tool::Repo(tool));
    }
    Err(if workspace.package(package).has_binary() {
        Unresolved::Binary
    } else {
        Unresolved::Nothing
    })
}

impl Tool {
    /// Whether the tool has the entry point `entry`.
    pub fn provides(self, workspace: &Workspace, entry: &str) -> bool {
        match self {
            Tool::Repo(t) => workspace
                .package(t.package)
                .build
                .tool()
                .is_some_and(|r| r.block(entry).is_some()),
            Tool::Json | Tool::Proto | Tool::Textproto => ENTRY_POINTS.contains(&entry),
        }
    }

    /// The name a diagnostic calls it by.
    pub fn name(self, workspace: &Workspace) -> String {
        match self {
            Tool::Repo(t) => workspace.label(t),
            Tool::Json => JSON.to_string(),
            Tool::Proto => PROTO.to_string(),
            Tool::Textproto => TEXTPROTO.to_string(),
        }
    }
}

// ---------------------------------------------------------------------------
// What the graph can say before anything runs
// ---------------------------------------------------------------------------

/// Every tool reference in the repository that names nothing usable: a
/// `generators` entry's `tool`, and a language's `check`, `format` and
/// `generate`. Each names a tool with the entry point of that name.
pub fn validate(workspace: &Workspace) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for id in workspace.ids() {
        let build = &workspace.package(id).build;
        let generators = build
            .library()
            .into_iter()
            .flat_map(|l| l.generators.iter());
        for g in generators.chain(build.binary().into_iter().flat_map(|b| b.generators.iter())) {
            refer(workspace, &g.tool, "generate", true, &mut out);
            accepted(workspace, g, &mut out);
        }
        if let Some(rule) = build.tool() {
            contracts(workspace, rule, &mut out);
        }
    }
    for language in &workspace.repo.languages.all {
        let Some(tools) = language.tools() else {
            continue;
        };
        for entry in ENTRY_POINTS {
            if let Some(named) = tools.named(entry) {
                refer(workspace, named, entry, false, &mut out);
            }
        }
        if let Some(named) = tools.generate.as_ref().filter(|g| g.value == JSON) {
            out.push(
                Diagnostic::templated("json-generate-unsupported", named.span)
                    .with_bind("language", language.name.as_str())
                    .with_bind(
                        "extensions",
                        language
                            .extensions
                            .iter()
                            .map(|e| format!("`{}`", e.value))
                            .collect::<Vec<_>>()
                            .join(", "),
                    ),
            );
        }
    }
    out
}

/// Every input of a `generators` entry whose tool has a contract is in a
/// language the contract lists.
fn accepted(workspace: &Workspace, g: &buildfile::Generator, out: &mut Vec<Diagnostic>) {
    let Ok(Tool::Repo(t)) = resolve(workspace, &g.tool.value) else {
        return;
    };
    let accepts = workspace.rule(t).accepts("generate");
    if accepts.is_empty() {
        return;
    }
    let listed = accepts
        .iter()
        .map(|a| format!("`{}`", a.language.value))
        .collect::<Vec<_>>()
        .join(", ");
    for input in &g.inputs {
        let language = workspace
            .repo
            .languages
            .of(&input.value)
            .map(|l| l.name.clone());
        if accepts
            .iter()
            .any(|a| Some(&a.language.value) == language.as_ref())
        {
            continue;
        }
        out.push(
            Diagnostic::templated("input-not-accepted", input.span)
                .with_bind("input", input.value.as_str())
                .with_bind(
                    "language",
                    language.map_or("no language".to_string(), |l| format!("`{l}`")),
                )
                .with_bind("tool", g.tool.value.as_str())
                .with_bind("accepted", listed.as_str()),
        );
    }
}

/// A tool's `accepts` entries each name a language with a `generate`, once.
fn contracts(workspace: &Workspace, rule: &buildfile::Tool, out: &mut Vec<Diagnostic>) {
    let languages = &workspace.repo.languages;
    let mut seen: Vec<&buildfile::Accepts> = Vec::new();
    for entry in ["check", "generate"] {
        let mut here: BTreeSet<&str> = BTreeSet::new();
        for a in rule.accepts(entry) {
            let name = a.language.value.as_str();
            let twice = !here.insert(name)
                || seen.iter().any(|b| {
                    b.language.value == name && b.type_schema.value != a.type_schema.value
                });
            if twice {
                out.push(
                    Diagnostic::templated("accepts-duplicate-language", a.language.span)
                        .with_bind("language", name),
                );
                continue;
            }
            seen.push(a);
            match languages.named(name) {
                None => {
                    let known = languages
                        .all
                        .iter()
                        .map(|l| format!("`{}`", l.name))
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push(
                        Diagnostic::templated("accepts-unknown-language", a.language.span)
                            .with_bind("language", name)
                            .with_bind("known", known),
                    );
                }
                Some(l) if matches!(l.kind, Kind::Proto) => out.push(
                    Diagnostic::templated("proto-contract-unsupported", a.language.span)
                        .with_bind("tool_entry", entry),
                ),
                Some(l) if l.tools().is_some_and(|t| t.generate.is_none()) => out.push(
                    Diagnostic::templated("accepts-missing-generate", a.language.span)
                        .with_bind("language", name),
                ),
                Some(_) => {}
            }
        }
    }
}

fn refer(
    workspace: &Workspace,
    named: &Spanned<String>,
    entry: &str,
    generator: bool,
    out: &mut Vec<Diagnostic>,
) {
    match resolve(workspace, &named.value) {
        Ok(tool) if tool.provides(workspace, entry) => {}
        Ok(_) => out.push(
            Diagnostic::templated("tool-missing-entry-point", named.span)
                .with_bind("tool", named.value.as_str())
                .with_bind("entry", entry),
        ),
        Err(Unresolved::Binary) if generator => out.push(
            Diagnostic::templated("generator-not-tool", named.span)
                .with_bind("tool", named.value.as_str()),
        ),
        Err(_) => out.push(
            Diagnostic::templated("unknown-tool", named.span)
                .with_bind("tool", named.value.as_str()),
        ),
    }
}

/// What `tool.buri` has to say about its `BUILD.buri`: every block has its
/// exported function and every exported entry point its block, and `ctx` is
/// bounded by `Allocator` alone.
///
/// Under a contract the entry point's request is typed: `roots` answers the
/// root type the module `<label>/<language>` declares, and the request must be
/// `CheckRequest<Root>` or `GenerateRequest<Root>` with `Root` imported from it.
pub fn contract(
    module: &crate::parsing::tree::Module,
    tool: &buildfile::Tool,
    label: &str,
    roots: &dyn Fn(&str) -> Option<String>,
) -> Vec<Diagnostic> {
    use crate::parsing::tree::{Item, ParamKind};
    let tree = &module.tree;
    let mut out = Vec::new();
    let exported: BTreeMap<&str, &crate::parsing::tree::FnDecl> = module
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Fn(f) if f.exported => Some((tree.name(f.name), f)),
            _ => None,
        })
        .filter(|(name, _)| ENTRY_POINTS.contains(name))
        .collect();
    for entry in ENTRY_POINTS {
        match (tool.block(entry), exported.get(entry)) {
            (Some(block), None) => out.push(
                Diagnostic::templated("tool-entry-point-not-exported", block)
                    .with_bind("entry", entry),
            ),
            (None, Some(f)) => out.push(
                Diagnostic::templated("tool-missing-block", f.name.span).with_bind("entry", entry),
            ),
            _ => {}
        }
    }
    for (entry, f) in &exported {
        if let Some(d) = request_type(module, tool, label, roots, entry, f) {
            out.push(d);
        }
    }
    for (entry, f) in &exported {
        let ctx = tree
            .list(f.params)
            .iter()
            .find(|p| p.kind == ParamKind::CtxParam)
            .or(tree.list(f.params).first());
        let Some(head) = ctx
            .and_then(|p| p.written_type())
            .and_then(|t| tree.type_head(t))
        else {
            continue;
        };
        let Some(generic) = tree
            .list(f.generics)
            .iter()
            .find(|g| tree.name(g.name) == head)
        else {
            continue;
        };
        for bound in tree.type_list(generic.bounds) {
            let effect = tree.type_head(*bound).unwrap_or_default();
            if effect != "Allocator" {
                out.push(
                    Diagnostic::templated("tool-effect-unavailable", tree.type_span(*bound))
                        .with_bind("entry", *entry)
                        .with_bind("effect", effect),
                );
            }
        }
    }
    out
}

/// What is wrong with an entry point's request type under a contract, if
/// anything.
fn request_type(
    module: &crate::parsing::tree::Module,
    tool: &buildfile::Tool,
    label: &str,
    roots: &dyn Fn(&str) -> Option<String>,
    entry: &str,
    f: &crate::parsing::tree::FnDecl,
) -> Option<Diagnostic> {
    use crate::parsing::flat::TypeView;
    use crate::parsing::tree::{ImportClause, Item};
    let accepts = tool.accepts(entry);
    let first = accepts.first()?;
    let tree = &module.tree;
    let request = tree.list(f.params).get(1)?.written_type()?;
    let head = match entry {
        "check" => "CheckRequest",
        _ => "GenerateRequest",
    };
    let wanted: Vec<(String, String)> = accepts
        .iter()
        .filter_map(|a| {
            let path = format!("{label}/{}", a.language.value);
            Some((roots(&path)?, path))
        })
        .collect();
    // A module that did not generate is reported where it failed.
    let (root, path) = wanted.first().cloned()?;
    let imports = || {
        module.items.iter().filter_map(|i| match i {
            Item::Import(import) => Some(import),
            _ => None,
        })
    };
    let names_root = |arg| match tree.ty(arg) {
        TypeView::Named {
            path: segments,
            args: [],
            ..
        } => {
            let segments: Vec<&str> = segments.iter().map(|s| tree.text(*s)).collect();
            wanted.iter().any(|(root, path)| {
                imports().filter(|i| &i.path == path).any(|i| {
                    match (&i.clause, segments.as_slice()) {
                        (ImportClause::Named(specs), [name]) => tree
                            .list(*specs)
                            .iter()
                            .any(|s| tree.name(s.local()) == *name && tree.name(s.name) == root),
                        (ImportClause::Namespace(ns), [q, name]) => {
                            tree.name(*ns) == *q && name == root
                        }
                        _ => false,
                    }
                })
            })
        }
        _ => false,
    };
    let ok = match tree.ty(request) {
        TypeView::Named { args: [arg], .. } => {
            tree.type_head(request) == Some(head) && names_root(*arg)
        }
        _ => false,
    };
    if ok {
        return None;
    }
    Some(
        Diagnostic::templated("tool-request-mismatch", tree.type_span(request))
            .with_bind("entry", entry)
            .with_bind("expected", format!("{head}<{root}>"))
            .with_bind("module", path)
            .with_bind("language", first.language.value.as_str()),
    )
}

/// The root type a contract module declares: what its `decode` returns.
pub fn root_of(text: &str) -> Option<String> {
    use crate::parsing::flat::TypeView;
    use crate::parsing::tree::Item;
    let parsed = crate::parsing::parser::parse(text, crate::diagnostics::FileId(0));
    let tree = &parsed.module.tree;
    parsed.module.items.iter().find_map(|i| match i {
        Item::Fn(f) if f.exported && tree.name(f.name) == "decode" => match tree.ty(f.ret) {
            TypeView::Named { args: [ok, _], .. } => tree.type_head(*ok).map(str::to_string),
            _ => None,
        },
        _ => None,
    })
}

// ---------------------------------------------------------------------------
// Contracts
// ---------------------------------------------------------------------------

/// One `accepts` entry, as the tools that read it see it: opaque text, and
/// the tool's package for a relative path.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Contract {
    /// Repository-relative; empty for the root package.
    pub package: String,
    pub type_schema: String,
}

impl Contract {
    /// The contract the tool's entry point `entry` has for `language`.
    pub fn of(workspace: &Workspace, tool: Tool, entry: &str, language: &str) -> Option<Contract> {
        let Tool::Repo(t) = tool else { return None };
        let package = workspace.package(t.package);
        let rule = package.build.tool()?;
        let a = rule
            .accepts(entry)
            .iter()
            .find(|a| a.language.value == language)?;
        Some(Contract {
            package: package.path.clone(),
            type_schema: a.type_schema.value.clone(),
        })
    }

    /// `type_schema` as a JSON Schema's repository path: relative to the
    /// tool's package, or a `//` path. `None` for one outside the repository.
    pub fn json_path(&self) -> Option<String> {
        let text = &self.type_schema;
        if crate::languages::json::schema::has_scheme(text) {
            return None;
        }
        crate::languages::json::schema::local_path(&self.build_file(), text)
    }

    /// What tells two contracts apart: the schema a JSON one names, the
    /// schema and message a text format one names, or the text and package of
    /// any other.
    pub fn identity(&self, kind: &Kind) -> String {
        let named = match kind {
            Kind::BuiltIn(_) => self.json_path().map(|path| format!("//{path}")),
            Kind::Textproto => self
                .type_schema
                .rsplit_once(':')
                .and_then(|(file, message)| {
                    let path =
                        crate::languages::json::schema::local_path(&self.build_file(), file)?;
                    Some(format!("//{path}:{message}"))
                }),
            Kind::Proto | Kind::Custom(_) => None,
        };
        named.unwrap_or_else(|| format!("{}:{}", self.package, self.type_schema))
    }

    /// The tool's `BUILD.buri`, which a relative `type_schema` is read from.
    fn build_file(&self) -> String {
        match self.package.is_empty() {
            true => "BUILD.buri".to_string(),
            false => format!("{}/BUILD.buri", self.package),
        }
    }

    pub fn value(&self) -> Value {
        Value::object(vec![
            ("text", Value::str(&self.type_schema)),
            ("package", Value::str(&self.package)),
        ])
    }
}

/// The modules a tool's contracts become, `(language, module path)`, for one
/// entry point.
fn typed(workspace: &Workspace, t: TargetId, entry: &str) -> Vec<(String, String)> {
    let package = workspace.package(t.package);
    workspace
        .rule(t)
        .accepts(entry)
        .iter()
        .map(|a| {
            (
                a.language.value.clone(),
                package.module_path(&a.language.value),
            )
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The program a tool is
// ---------------------------------------------------------------------------

/// The `main` the build writes for a tool: `serve`, over the entry points
/// `module` exports and `provides` says it has.
///
/// An entry point with a contract takes typed values: its closure reads each
/// input through `decode` from the module `typed` names for its language,
/// before the entry point sees it.
pub fn harness(
    module: &str,
    provides: &dyn Fn(&str) -> bool,
    typed: &dyn Fn(&str) -> Vec<(String, String)>,
) -> String {
    let mut fields = String::new();
    let mut imports: Vec<String> = Vec::new();
    for entry in ENTRY_POINTS {
        let modules = typed(entry);
        let value = match (provides(entry), modules.is_empty()) {
            (false, _) => ".None".to_string(),
            (true, true) => format!(".Some(fn(c, request) => entry.{entry}(c, request))"),
            (true, false) => {
                let mut arms = String::new();
                for (language, path) in modules {
                    let alias = match imports.iter().position(|p| *p == path) {
                        Some(i) => format!("typed{i}"),
                        None => {
                            imports.push(path);
                            format!("typed{}", imports.len().saturating_sub(1))
                        }
                    };
                    arms.push_str(&format!(
                        "                    \"{language}\" => {alias}.decode(c2, text),\n"
                    ));
                }
                let (request, failed) = match entry {
                    "check" => (
                        "tool.CheckRequest { inputs: inputs, files: request.files }",
                        "tool.Checked { diagnostics: diagnostics, needs: [] }",
                    ),
                    _ => (
                        "tool.GenerateRequest { inputs: inputs, typesOf: request.typesOf, files: request.files }",
                        "tool.Generated { modules: [], diagnostics: diagnostics, needs: [] }",
                    ),
                };
                format!(
                    ".Some(fn(c, request) => {{\n\
                     \x20           let read = fn(c2, language, text) => {{\n\
                     \x20               match (language) {{\n{arms}\
                     \x20                   _ => .Err(\"no contract reads this language\"),\n\
                     \x20               }}\n\
                     \x20           }};\n\
                     \x20           match (tool.typed(c, request.inputs, read)) {{\n\
                     \x20               .Ok(inputs) => entry.{entry}(c, {request}),\n\
                     \x20               .Err(diagnostics) => {failed},\n\
                     \x20           }}\n\
                     \x20       }})"
                )
            }
        };
        fields.push_str(&format!("        {entry}: {value},\n"));
    }
    let typed_imports: String = imports
        .iter()
        .enumerate()
        .map(|(i, p)| format!("from \"{p}\" import * as typed{i};\n"))
        .collect();
    format!(
        "from \"platform/effect\" import {{ Allocator, Stdin, Stdout }};\n\
         from \"core/tool\" import * as tool;\n\
         from \"native\" import {{ NativeHost }};\n\
         from \"{module}\" import * as entry;\n\
         {typed_imports}\
         \n\
         export fn main(host: NativeHost): Result<(), Str> {{\n\
         \x20   let ctx = context {{\n\
         \x20       Allocator: host.alloc,\n\
         \x20       Stdin: host.stdin,\n\
         \x20       Stdout: host.stdout,\n\
         \x20   }};\n\
         \x20   tool.serve(ctx, tool.Entries {{\n{fields}    }})\n\
         }}\n"
    )
}

/// What a runnable tool is compiled from: the module it imports, the package
/// its `main` stands in, and that `main`.
fn source(workspace: &Workspace, tool: Tool) -> Option<Source> {
    match tool {
        Tool::Repo(t) => Some(repo_source(workspace, t)),
        // `format` is in-tree, so the program serves the other two. Each is the
        // standard library module of its name under `std/`.
        Tool::Proto => Some((
            None,
            "(std/proto main)".to_string(),
            harness("std/proto", &|e| e != "format", &|_| Vec::new()),
        )),
        Tool::Textproto => Some((
            None,
            "(std/textproto main)".to_string(),
            harness("std/textproto", &|e| e != "format", &|_| Vec::new()),
        )),
        Tool::Json => None,
    }
}

/// [`source`], for a tool of this repository.
fn repo_source(workspace: &Workspace, t: TargetId) -> Source {
    let package = workspace.package(t.package);
    let module = package.module_path("tool.buri");
    let main = harness(&module, &|e| Tool::Repo(t).provides(workspace, e), &|e| {
        typed(workspace, t, e)
    });
    (Some(t.package), package.module_path("(tool main)"), main)
}

/// The package a tool's `main` stands in, that `main`'s module path, and its text.
type Source = (Option<crate::build::workspace::PackageId>, String, String);

/// The key of the program a tool is: its `main`, and — for a tool of this
/// repository — the `link` key of everything it is compiled from. Computed
/// without building anything, so a cached answer costs no compile.
///
/// A module of the tool's closure that no rule lists is part of the program
/// too, and the `link` key can't see it. The files the last compile read that
/// way are kept in the cache, and while they hold the bytes they did,
/// their digests finish the key. When they don't, or nothing was kept, the
/// tool is compiled here to learn them. With none, the key is the one above.
pub fn program_key(session: &Session, tool: Tool) -> ActionKey {
    let base = base_key(session, tool);
    let Tool::Repo(t) = tool else { return base };
    let cache = crate::build::cache::Cache::open(&session.root);
    let kept = ActionKey::of(format!("tool reads\n{}", base.as_str()).as_bytes());
    if let Some((reads, _)) = cache
        .get(&kept)
        .as_deref()
        .and_then(|r| crate::build::actions::held_record(&session.root, r))
    {
        return finished(&base, &reads);
    }
    let Ok(mut compiled) = compile(session, tool, repo_source(&session.workspace, t)) else {
        return base;
    };
    let read = compiled
        .map
        .paths()
        .map(Path::to_path_buf)
        .collect::<Vec<_>>();
    let reads = crate::build::actions::encode_reads(
        session,
        &crate::build::actions::tool_unkeyed_reads(session, t, read.iter().map(PathBuf::as_path)),
    );
    let key = finished(&base, &reads);
    let _ = link(
        session,
        tool,
        &mut compiled,
        &artifact_path(session, tool, &key),
    );
    cache.put(&kept, &crate::build::actions::with_reads(&reads, b""));
    key
}

/// [`program_key`] before the files no rule lists.
///
/// A tool is built the same way whatever the build it runs for: for this
/// machine, by the development backend. So its key holds neither the build's
/// mode nor its outputs' platforms.
fn base_key(session: &Session, tool: Tool) -> ActionKey {
    let flags = Flags::default();
    let mut k = KeyBuilder::new(Action::Link, flags.mode);
    k.platform(buildfile::host_native_platform(), None);
    let name = tool.name(&session.workspace);
    k.rule_identity(&name, "tool", &[]);
    if let Some((_, _, main)) = source(&session.workspace, tool) {
        k.input("main", main.as_bytes());
    }
    if let Tool::Repo(t) = tool {
        k.dependency(&crate::build::actions::action_key(
            session,
            t,
            &host_output(),
            &flags,
            Action::Link,
        ));
    }
    k.finish()
}

/// The output a tool's program is built as: this machine's.
fn host_output() -> Output {
    Output::for_platform(buildfile::host_native_platform(), Span::NONE)
}

/// `base` with the digests of the files no rule lists, or `base` with none.
fn finished(base: &ActionKey, reads: &str) -> ActionKey {
    if reads.is_empty() {
        return base.clone();
    }
    ActionKey::of(format!("{}\n{reads}", base.as_str()).as_bytes())
}

/// Where the executable of `tool`'s program under `key` is kept: the
/// repository's own tools in the repository, and the toolchain's in the home,
/// since their program is the same in every repository.
fn artifact_path(session: &Session, tool: Tool, key: &ActionKey) -> PathBuf {
    let home = match tool {
        Tool::Repo(_) => None,
        _ => crate::build::runtime_cross::buri_home().ok(),
    };
    home.unwrap_or_else(|| session.root.join(".buri/out"))
        .join("tools")
        .join(key.as_str())
}

/// A tool's program, checked and monomorphized, and the sources it read.
struct Compiled {
    program: crate::compiler::middle::monomorphize::Program,
    analysis: crate::compiler::driver::Analysis,
    map: crate::diagnostics::SourceMap,
}

/// Compiles a tool's program up to the code generator.
fn compile(
    session: &Session,
    tool: Tool,
    (package, main_name, main): Source,
) -> Result<Compiled, Failed> {
    let name = tool.name(&session.workspace);
    if let Some((t, why)) = broken_contract(&session.workspace, tool) {
        return Err(Failed {
            why: format!("the tool does not build: {why}"),
            fault: Some(Arc::new(Fault {
                tool: name,
                report: Report::Contract(t),
            })),
        });
    }
    if let Tool::Repo(t) = tool {
        let failed = session
            .workspace
            .generated
            .outcome(t)
            .is_some_and(|o| !o.diagnostics.is_empty() || !o.findings.is_empty());
        if failed {
            return Err(Failed {
                why: format!("its contract's types did not generate; `buri build {name}` says why"),
                fault: Some(Arc::new(Fault {
                    tool: name,
                    report: Report::Generated(t),
                })),
            });
        }
    }
    let mut map = crate::diagnostics::SourceMap::new();
    let (program, analysis) = crate::compiler::driver::monomorphize_snippet(
        Some(&session.workspace),
        package,
        &mut map,
        &main_name,
        &main,
        Some(buildfile::host_native_platform()),
    )
    .map_err(|d| does_not_build(&name, &map, d))?;
    Ok(Compiled {
        program,
        analysis,
        map,
    })
}

/// Generates the code of a compiled tool and links it into the executable at
/// `path`, settled so macOS checks its first launch once per bytes.
fn link(session: &Session, tool: Tool, compiled: &mut Compiled, path: &Path) -> Result<(), Failed> {
    crate::build::create_parent(path);
    crate::build::actions::link_for_host(
        &session.root,
        &tool.name(&session.workspace),
        &Flags::default(),
        &mut compiled.program,
        &compiled.analysis.checked.tables,
        path,
    )
    .map_err(|d| does_not_build(&tool.name(&session.workspace), &compiled.map, d))?;
    crate::build::programs::settle(path);
    Ok(())
}

/// Why a tool did not answer: the note a `tool-failed` carries, and, for a
/// tool of the repository, the one report it makes however many asks failed.
#[derive(Clone)]
pub struct Failed {
    pub why: String,
    pub fault: Option<Arc<Fault>>,
}

impl From<String> for Failed {
    fn from(why: String) -> Failed {
        Failed { why, fault: None }
    }
}

impl Failed {
    /// The failure of an ask of `tool`'s `entry`, where the tool is one of the
    /// repository's and nothing more particular says where it is reported: a
    /// `tool-failed` at the tool's block for that entry, in its `BUILD.buri`.
    fn at_tool(mut self, workspace: &Workspace, tool: Tool, entry: &str) -> Failed {
        if let (None, Tool::Repo(t)) = (&self.fault, tool) {
            let rule = workspace.package(t.package).build.tool();
            let at = rule.map_or(Span::default(), |r| r.block(entry).unwrap_or(r.span));
            self.fault = Some(Arc::new(Fault {
                tool: tool.name(workspace),
                report: Report::Failed {
                    why: self.why.clone(),
                    at,
                },
            }));
        }
        self
    }
}

/// A tool that failed for every ask alike, and where that is reported. One
/// broken tool is one mistake, however many files or `generators` entries it
/// failed on, so it is reported once, at the tool, rather than at each.
#[derive(Clone, Debug)]
pub struct Fault {
    /// The tool, as [`Tool::name`] spells it.
    pub tool: String,
    pub report: Report,
}

/// What a tool's fault has to say, wherever it is reported.
#[derive(Clone)]
pub enum Report {
    /// What compiling the program reported, spanned against `map`.
    Compiled {
        diagnostics: Vec<Diagnostic>,
        map: crate::diagnostics::SourceMap,
    },
    /// The tool's blocks and exports disagree: what [`contract_of`] says.
    Contract(TargetId),
    /// The types of the tool's contract did not generate: what the tool's own
    /// generation reported.
    Generated(TargetId),
    /// The tool did not answer, for no reason its source shows: one
    /// `tool-failed` at the tool's block, `at`, with a note for each way it
    /// failed, `why` among them.
    Failed { why: String, at: Span },
}

impl std::fmt::Debug for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Report").finish_non_exhaustive()
    }
}

/// What a note says about a tool whose program did not build, and what the
/// build said where every span of its diagnostics points into a file of the
/// repository. One that points into the `main` the build wrote for the tool
/// has no source to be reported at, so the note is all there is.
fn does_not_build(
    tool: &str,
    map: &crate::diagnostics::SourceMap,
    d: crate::diagnostics::Diagnostics,
) -> Failed {
    fn spans(d: &Diagnostic) -> impl Iterator<Item = &Span> {
        let secondary = d.secondary_spans.iter().map(|s| &s.span);
        std::iter::once(&d.span)
            .chain(secondary)
            .chain(d.edits.iter().map(|e| &e.at))
    }
    let on_disk = |span: &Span| !map.get(span.file).abs_path.as_os_str().is_empty();
    let (why, in_repository) = match d.items.first() {
        Some(first) => (
            format!("the tool does not build: {}", map.render(first, false)),
            d.items.iter().flat_map(spans).all(on_disk),
        ),
        None => ("the tool does not build".to_string(), false),
    };
    let fault = in_repository.then(|| {
        Arc::new(Fault {
            tool: tool.to_string(),
            report: Report::Compiled {
                diagnostics: d.items,
                map: map.clone(),
            },
        })
    });
    Failed { why, fault }
}

/// The executable a tool is built to, once per [`program_key`] and kept.
pub fn artifact(session: &Session, tool: Tool) -> Result<PathBuf, Failed> {
    let name = tool.name(&session.workspace);
    let Some(source) = source(&session.workspace, tool) else {
        return Err(format!("`{name}` runs in-tree and has no program").into());
    };
    let path = artifact_path(session, tool, &program_key(session, tool));
    if path.is_file() {
        return Ok(path);
    }
    let mut compiled = compile(session, tool, source)?;
    link(session, tool, &mut compiled, &path)?;
    Ok(path)
}

/// The first thing [`contract`] says about a tool, so a tool whose blocks and
/// exports disagree is refused in those words rather than in the words of the
/// `main` that could not call it.
fn broken_contract(workspace: &Workspace, tool: Tool) -> Option<(TargetId, String)> {
    let Tool::Repo(t) = tool else { return None };
    let mut map = crate::diagnostics::SourceMap::new();
    contract_of(workspace, t, &mut map)
        .first()
        .map(|d| (t, d.message.clone()))
}

/// What [`contract`] says about the tool `t`, with its `tool.buri` read into
/// `map`.
pub fn contract_of(
    workspace: &Workspace,
    t: TargetId,
    map: &mut crate::diagnostics::SourceMap,
) -> Vec<Diagnostic> {
    let mut read = || {
        let package = workspace.package(t.package);
        let rule = package.build.tool()?;
        let disk = package.dir.join("tool.buri");
        let file = map.load(&workspace.rel_of(&disk), &disk).ok()?;
        let parsed = crate::parsing::parser::parse(map.text(file), file);
        let roots = |path: &str| {
            workspace
                .generated
                .module(path)
                .and_then(|m| root_of(&m.text))
        };
        Some(contract(&parsed.module, rule, &package.label(), &roots))
    };
    read().unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Asking a tool
// ---------------------------------------------------------------------------

/// One question for one entry point: the request's fields besides `entry` and
/// `files`, and the name the answer is filed under.
pub struct Ask<'a> {
    pub tool: Tool,
    pub entry: &'static str,
    pub fields: Vec<(&'static str, Value)>,
    pub label: &'a str,
}

/// A tool's answer, after every `needs` it had was met.
pub struct Answer {
    /// What the last exchange was cached under: the tool, and the request
    /// with every file it read.
    pub key: ActionKey,
    pub value: Value,
    /// A `generate`'s modules, where they were read straight from the line
    /// ([`crate::build::generators::read_answer`]); otherwise they are in
    /// `value`.
    pub modules: Option<Vec<crate::build::generators::GeneratedModule>>,
    /// Every path the tool asked for, found or not.
    pub asked: BTreeSet<String>,
    /// Paths it asked for that are not in the repository.
    pub outside: Vec<String>,
}

/// One `{path, language, value}` input.
pub fn input(path: &str, language: &str, text: &str) -> Value {
    Value::object(vec![
        ("path", Value::str(path)),
        ("language", Value::str(language)),
        ("value", Value::str(text)),
    ])
}

/// One input under a contract: its `typeSchema`, and its value as the
/// language's `decode` reads it. For the JSON languages that is the value as
/// strict JSON, so JSON5 and comments never reach a decoder.
pub fn typed_input(
    languages: &crate::languages::Languages,
    path: &str,
    text: &str,
    contract: &Contract,
) -> Value {
    let language = languages.of(path);
    let value = match language.and_then(Language::dialect) {
        Some(dialect) => {
            crate::languages::json::strict(text, dialect).unwrap_or_else(|| text.to_string())
        }
        None => text.to_string(),
    };
    Value::object(vec![
        ("path", Value::str(path)),
        ("language", Value::str(language.map_or("", |l| &l.name))),
        ("typeSchema", contract.value()),
        ("value", Value::str(&value)),
    ])
}

/// Asks, and asks again for as long as the answer needs files it has not
/// been handed. A path that names no file is left out of `files`, and a tool
/// that asks for nothing new has its answer.
///
/// A tool of the repository that fails is reported at the tool, once, however
/// many asks it failed.
pub fn exchange(
    session: &Session,
    ask: &Ask<'_>,
    read: &dyn Fn(&str) -> Option<String>,
    flags: &Flags,
) -> Result<Answer, Failed> {
    exchanged(session, ask, read, flags)
        .map_err(|f| f.at_tool(&session.workspace, ask.tool, ask.entry))
}

fn exchanged(
    session: &Session,
    ask: &Ask<'_>,
    read: &dyn Fn(&str) -> Option<String>,
    flags: &Flags,
) -> Result<Answer, Failed> {
    let program = program_key(session, ask.tool);
    let cache = Cache::open(&session.root);
    let mut files: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut outside: Vec<String> = Vec::new();
    // Each round reads at least one file it had not, and a repository holds
    // finitely many; the bound is for a tool whose names never repeat.
    for _round in 0..64 {
        let request = request(ask, &files, &outside);
        let action = match ask.entry {
            "generate" => Action::Generate,
            "format" => Action::Format,
            _ => Action::Check,
        };
        let mut k = KeyBuilder::new(action, flags.mode);
        k.rule_identity(ask.label, ask.entry, &[]);
        k.dependency(&program);
        k.input("request", request.as_bytes());
        let key = k.finish();
        let cached = match flags.force {
            true => None,
            false => cache.get(&key).and_then(|b| String::from_utf8(b).ok()),
        };
        let ran = cached.is_none();
        let line = match cached {
            Some(line) => line,
            None => {
                crate::build::generators::run_artifact(&artifact(session, ask.tool)?, &request)?
            }
        };
        let (value, modules) = crate::build::generators::read_answer(&line)
            .map_err(|e| format!("the tool's answer is not JSON: {e}"))?;
        if ran {
            cache.put(&key, line.as_bytes());
        }
        let mut fresh = false;
        for need in value
            .get("needs")
            .and_then(Value::as_array)
            .unwrap_or_default()
        {
            let Some(need) = need.as_str() else { continue };
            if files.contains_key(need) || outside.iter().any(|o| o == need) {
                continue;
            }
            // A path new to this exchange is asked about again, even one that
            // leaves the repository: an answer that needs a path its request
            // did not list as asked is written without its modules.
            fresh = true;
            match local(need) {
                Some(rel) => {
                    files.insert(need.to_string(), read(&rel));
                }
                None => outside.push(need.to_string()),
            }
        }
        if !fresh {
            let asked = files.into_keys().collect();
            return Ok(Answer {
                key,
                value,
                modules,
                asked,
                outside,
            });
        }
    }
    Err("the tool kept asking for more files".to_string().into())
}

/// One round's request line: `entry`, the ask's fields, each file handed so
/// far as a `[path, text]` pair, and after the first round `asked`, every path
/// an earlier answer needed, found or not. Written as [`Value::object`] of them
/// writes, in key order with a later field over an earlier one of its name.
/// Written straight from the ask, so a round copies none of its inputs.
fn request(ask: &Ask<'_>, files: &BTreeMap<String, Option<String>>, outside: &[String]) -> String {
    use crate::diagnostics::json_str_into;
    enum Field<'v> {
        Asked,
        Entry,
        Value(&'v Value),
        Files,
    }
    let mut fields = BTreeMap::new();
    if !files.is_empty() || !outside.is_empty() {
        fields.insert("asked", Field::Asked);
    }
    fields.insert("entry", Field::Entry);
    fields.extend(ask.fields.iter().map(|(k, v)| (*k, Field::Value(v))));
    fields.insert("files", Field::Files);
    let mut out = String::new();
    out.push('{');
    for (i, (key, field)) in fields.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        json_str_into(&mut out, key);
        out.push(':');
        match field {
            Field::Asked => {
                let asked: BTreeSet<&str> =
                    files.keys().chain(outside).map(String::as_str).collect();
                out.push('[');
                for (i, path) in asked.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    json_str_into(&mut out, path);
                }
                out.push(']');
            }
            Field::Entry => json_str_into(&mut out, ask.entry),
            Field::Value(v) => v.write(&mut out),
            Field::Files => {
                out.push('[');
                let present = files.iter().filter_map(|(p, t)| Some((p, t.as_ref()?)));
                for (i, (path, text)) in present.enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push('[');
                    json_str_into(&mut out, path);
                    out.push(',');
                    json_str_into(&mut out, text);
                    out.push(']');
                }
                out.push(']');
            }
        }
    }
    out.push('}');
    out
}

/// A repository path, or `None` for one that leaves the repository: a URL, an
/// absolute path, or one that climbs out with `..`.
fn local(path: &str) -> Option<String> {
    let rest = path.strip_prefix("//").unwrap_or(path);
    if rest.is_empty() || rest.starts_with('/') || rest.contains(':') || rest.contains('\\') {
        return None;
    }
    let mut out: Vec<&str> = Vec::new();
    for segment in rest.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                out.pop()?;
            }
            s => out.push(s),
        }
    }
    (!out.is_empty()).then(|| out.join("/"))
}

// ---------------------------------------------------------------------------
// Checking and formatting a file
// ---------------------------------------------------------------------------

/// One file's check, whoever checks its language.
pub struct Checked {
    pub key: ActionKey,
    pub findings: Vec<Finding>,
    /// Every other repository path the check looked for, found or not.
    pub asked: BTreeSet<String>,
    /// The checking tool's fault, reported once at the tool rather than as a
    /// finding in each file it checks.
    pub fault: Option<Arc<Fault>>,
}

/// Checks one file a rule references, keyed and cached. `None` for a file in
/// no language, or in one no tool checks.
///
/// `contract` is the one a tool reading the file holds it to, if any: the
/// language's check then checks against its `type_schema`.
pub fn check_file(
    session: &Session,
    rel: &str,
    text: &str,
    contract: Option<&Contract>,
    read: &dyn Fn(&str) -> Option<String>,
    flags: &Flags,
) -> Option<Checked> {
    let languages = &session.workspace.repo.languages;
    let language = languages.of(rel)?;
    let (tool, name) = match &language.kind {
        Kind::BuiltIn(_) => {
            return Some(check_json(
                session, language, rel, text, contract, read, flags,
            ))
        }
        Kind::Proto => (Tool::Proto, PROTO.to_string()),
        Kind::Textproto => (Tool::Textproto, TEXTPROTO.to_string()),
        Kind::Custom(tools) => {
            let named = tools.check.as_ref()?;
            (
                resolve(&session.workspace, &named.value).ok()?,
                named.value.clone(),
            )
        }
    };
    if tool == Tool::Json {
        return Some(check_json(
            session, language, rel, text, contract, read, flags,
        ));
    }
    // A check reads the file's own text, and the contract beside it.
    let mut fields = vec![
        ("path", Value::str(rel)),
        ("language", Value::str(&language.name)),
    ];
    if let Some(c) = contract {
        fields.push(("typeSchema", c.value()));
    }
    fields.push(("value", Value::str(text)));
    let one = Value::object(fields);
    let ask = Ask {
        tool,
        entry: "check",
        fields: vec![("inputs", Value::Array(vec![one]))],
        label: rel,
    };
    let answer = exchange(session, &ask, read, flags).and_then(|a| {
        let diagnostics = crate::build::generators::diagnostics(&a.value)
            .map_err(|why| Failed::from(why).at_tool(&session.workspace, tool, "check"))?;
        Ok((diagnostics, a))
    });
    Some(match answer {
        Ok((diagnostics, answer)) => {
            let mut findings: Vec<Finding> = diagnostics
                .into_iter()
                .map(|d| {
                    let (file, span) = d
                        .origin
                        .map_or((rel.to_string(), (0, 0)), |o| (o.file, o.span));
                    Finding {
                        code: d.code,
                        file,
                        span,
                        binds: Vec::new(),
                        said: Some(Box::new(Said {
                            message: d.message,
                            note: d.note,
                            fix: d.fix,
                        })),
                    }
                })
                .collect();
            findings.extend(answer.outside.iter().map(|p| {
                Finding::new(
                    "needs-outside-repository",
                    rel,
                    (0, 0),
                    vec![("path", p.clone())],
                )
            }));
            Checked {
                key: answer.key,
                findings,
                asked: answer.asked,
                fault: None,
            }
        }
        Err(failed) => {
            let mut k = KeyBuilder::new(Action::Check, flags.mode);
            k.rule_identity(rel, "failed", &[]);
            k.input(rel, text.as_bytes());
            // Only a toolchain tool has no fault of its own to report.
            let why = failed.why;
            let findings = failed
                .fault
                .is_none()
                .then(|| {
                    Finding::new(
                        "tool-failed",
                        rel,
                        (0, 0),
                        vec![("tool", name), ("why", why)],
                    )
                })
                .into_iter()
                .collect();
            Checked {
                key: k.finish(),
                findings,
                asked: BTreeSet::new(),
                fault: failed.fault,
            }
        }
    })
}

/// `json`'s check, in-tree: keyed on the file and every schema it reads.
fn check_json(
    session: &Session,
    language: &Language,
    rel: &str,
    text: &str,
    contract: Option<&Contract>,
    read: &dyn Fn(&str) -> Option<String>,
    flags: &Flags,
) -> Checked {
    let languages = &session.workspace.repo.languages;
    let schema = contract.map(Contract::json_path);
    let mut k = KeyBuilder::new(Action::Check, flags.mode);
    k.rule_identity(rel, &language.name, &[]);
    k.input(rel, text.as_bytes());
    if let Some(Some(schema)) = &schema {
        k.input("contract", schema.as_bytes());
    }
    let schema = match schema {
        Some(None) => {
            let written = contract.map(|c| c.type_schema.clone()).unwrap_or_default();
            let finding = Finding::new(
                "schema-outside-repository",
                rel,
                (0, 0),
                vec![("schema", written)],
            );
            return Checked {
                key: k.finish(),
                findings: vec![finding],
                asked: BTreeSet::new(),
                fault: None,
            };
        }
        Some(Some(schema)) => Some(schema),
        None => None,
    };
    let check = crate::languages::Check::prepare(languages, rel, text.to_string(), schema, read);
    // And the dialect each schema is read in, which REPO.buri's extensions
    // decide rather than its bytes (buri-lang/buri#281).
    for (path, contents) in &check.reads {
        k.input(path, contents.as_bytes());
        k.input(
            &format!("{path} dialect"),
            format!("{:?}", languages.dialect_of(path)).as_bytes(),
        );
    }
    let key = k.finish();
    let cache = Cache::open(&session.root);
    let cached = match flags.force {
        true => None,
        false => cache
            .get(&key)
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|text| Finding::decode(&text)),
    };
    let findings = match cached {
        Some(found) => found,
        None => {
            let found = check.run(languages);
            cache.put(&key, Finding::encode(&found).as_bytes());
            found
        }
    };
    Checked {
        key,
        findings,
        asked: check.asked,
        fault: None,
    }
}

/// What formatting one file comes to.
#[derive(Debug, PartialEq, Eq)]
pub enum Formatted {
    /// The canonical text.
    Text(String),
    /// The file does not parse, or its tool would not format it: left alone.
    Refused,
    /// Nothing formats this file's language.
    Unformatted,
}

/// Formats one file in a language this toolchain lays out itself, or `None`
/// for a repository's own language, whose tool does.
pub fn format_in_process(kind: &Kind, text: &str) -> Option<Formatted> {
    let refused = |t: Option<String>| t.map_or(Formatted::Refused, Formatted::Text);
    match kind {
        Kind::BuiltIn(dialect) => Some(refused(crate::languages::json::format(text, *dialect))),
        Kind::Proto => Some(refused(crate::languages::proto::format(text))),
        Kind::Textproto => Some(refused(crate::languages::textproto::format(text))),
        Kind::Custom(_) => None,
    }
}

/// Formats one file in `language`, the one its path is in, through whichever
/// tool formats it.
pub fn format_file(
    session: &Session,
    language: &Language,
    rel: &str,
    text: &str,
    flags: &Flags,
) -> Formatted {
    let refused = |t: Option<String>| t.map_or(Formatted::Refused, Formatted::Text);
    let named = match &language.kind {
        Kind::Custom(tools) => match &tools.format {
            Some(named) => named,
            None => return Formatted::Unformatted,
        },
        // Neither caller sends one: each lays a built-in language out itself.
        kind => return format_in_process(kind, text).unwrap_or(Formatted::Unformatted),
    };
    let tool = match resolve(&session.workspace, &named.value) {
        Ok(Tool::Json) => {
            return refused(crate::languages::json::format(
                text,
                crate::languages::json::Dialect::Json,
            ))
        }
        Ok(Tool::Proto) => return refused(crate::languages::proto::format(text)),
        Ok(Tool::Textproto) => return refused(crate::languages::textproto::format(text)),
        Ok(tool) => tool,
        Err(_) => return Formatted::Unformatted,
    };
    let ask = Ask {
        tool,
        entry: "format",
        fields: vec![("input", input(rel, &language.name, text))],
        label: rel,
    };
    let read = |_: &str| None;
    let Ok(answer) = exchange(session, &ask, &read, flags) else {
        return Formatted::Refused;
    };
    refused(
        answer
            .value
            .get("doc")
            .and_then(doc)
            .map(|d| crate::layout::render(&d)),
    )
}

/// A `core/format` doc, from the tagged arrays `serve` writes.
fn doc(value: &Value) -> Option<crate::layout::Doc> {
    doc_at(value, 0)
}

fn doc_at(value: &Value, depth: usize) -> Option<crate::layout::Doc> {
    use crate::layout::Doc;
    let next_depth = buri_kernel::build_guards::enter_doc_depth(
        depth,
        buri_kernel::build_guards::MAX_TOOL_DOC_DEPTH,
    )?;
    let items = value.as_array()?;
    let (tag, rest) = items.split_first()?;
    let text = |i: usize| rest.get(i).and_then(Value::as_str).map(str::to_string);
    let docs = |i: usize| -> Option<Vec<Doc>> {
        rest.get(i)?
            .as_array()?
            .iter()
            .map(|item| doc_at(item, next_depth))
            .collect()
    };
    Some(match tag.as_str()? {
        "text" => Doc::Text(text(0)?),
        "concat" => Doc::Concat(docs(0)?),
        "line" => Doc::Line,
        "softline" => Doc::SoftLine,
        "hardline" => Doc::HardLine,
        "group" => Doc::Group(docs(0)?),
        "indent" => Doc::Indent(docs(0)?),
        "ifbreak" => Doc::IfBreak(
            Box::new(doc_at(rest.first()?, next_depth)?),
            Box::new(doc_at(rest.get(1)?, next_depth)?),
        ),
        "linesuffix" => Doc::LineSuffix(text(0)?),
        "breakparent" => Doc::BreakParent,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_the_object_of_its_fields() {
        let text = "{\"a\": \"\\u00e9\"}\n\t\u{1}";
        let fields = vec![
            ("inputs", Value::Array(vec![input("a.json", "json", text)])),
            ("typesOf", Value::object(vec![("z", Value::number(1))])),
            ("entry", Value::str("not this one")),
        ];
        let ask = Ask {
            tool: Tool::Json,
            entry: "check",
            fields,
            label: "a.json",
        };
        let files = BTreeMap::from([
            ("b.json".to_string(), Some(text.to_string())),
            ("c.json".to_string(), None),
            ("d.json".to_string(), Some(String::new())),
        ]);
        let outside = ["https://a.example/z.json".to_string()];
        for (found, outside) in [(BTreeMap::new(), &[][..]), (files, &outside[..])] {
            let mut object = vec![("entry", Value::str(ask.entry))];
            let asked: BTreeSet<&str> = found.keys().chain(outside).map(String::as_str).collect();
            if !asked.is_empty() {
                let asked = asked.into_iter().map(Value::str).collect();
                object.push(("asked", Value::Array(asked)));
            }
            object.extend(ask.fields.iter().map(|(k, v)| (*k, v.clone())));
            let present = found.iter().filter_map(|(p, t)| {
                let t = t.as_ref()?;
                Some(Value::Array(vec![Value::str(p), Value::str(t)]))
            });
            object.push(("files", Value::Array(present.collect())));
            assert_eq!(
                request(&ask, &found, outside),
                Value::object(object).to_string()
            );
        }
    }

    #[test]
    fn a_needed_path_stays_in_the_repository() {
        assert_eq!(local("schemas/a.json").as_deref(), Some("schemas/a.json"));
        assert_eq!(
            local("//schemas/./a.json").as_deref(),
            Some("schemas/a.json")
        );
        assert_eq!(
            local("lib/../schemas/a.json").as_deref(),
            Some("schemas/a.json")
        );
        for outside in [
            "../a.json",
            "/etc/passwd",
            "https://example.com/a.json",
            "",
            "lib/..",
        ] {
            assert_eq!(local(outside), None, "{outside}");
        }
    }

    #[test]
    fn every_doc_variant_reads() {
        let written = r#"["group",[["text","["],["indent",[["softline"],["text","1,"],["line"],["text","2"]]],
            ["ifbreak",["text",","],["text",""]],["softline"],["hardline"],["linesuffix"," // a"],["breakparent"],
            ["concat",[]],["text","]"]]]"#;
        let value = crate::json::parse(written).unwrap();
        let read = doc(&value).expect("the doc reads");
        assert!(matches!(read, crate::layout::Doc::Group(ref all) if all.len() == 9));
        assert_eq!(doc(&crate::json::parse(r#"["nonsense"]"#).unwrap()), None);
    }

    #[test]
    fn doc_rejects_nesting_beyond_max_depth() {
        let wrap = |levels: usize| -> Value {
            let mut v = Value::Array(vec![Value::str("line")]);
            for _ in 1..levels {
                v = Value::Array(vec![Value::str("group"), Value::Array(vec![v])]);
            }
            v
        };
        let at_limit = wrap(buri_kernel::build_guards::MAX_TOOL_DOC_DEPTH);
        assert!(doc(&at_limit).is_some());

        let over_limit = wrap(buri_kernel::build_guards::MAX_TOOL_DOC_DEPTH + 1);
        assert_eq!(doc(&over_limit), None);
    }

    #[test]
    fn the_harness_calls_only_what_the_tool_has() {
        let main = harness("//tools/lines/tool.buri", &|e| e == "check", &|_| {
            Vec::new()
        });
        assert!(
            main.contains("check: .Some(fn(c, request) => entry.check(c, request))"),
            "{main}"
        );
        assert!(main.contains("format: .None"), "{main}");
        assert!(
            main.contains("from \"//tools/lines/tool.buri\" import * as entry;"),
            "{main}"
        );
    }
}
