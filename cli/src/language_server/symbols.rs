//! What the cursor is pointing at.
//!
//! Hover and go-to-definition ask one question and differ only in what they do
//! with the answer: one renders the declaration, the other returns its span. So
//! the question is asked once, here, and both read the same result. References
//! asks it once too and then asks the opposite one — where else is this name
//! written — off the same enumeration of what each piece of syntax names.
//! Everything read here was already computed: the flat tree holds every type
//! and pattern the source wrote, `Tables` holds every declaration's span, and a
//! checked body holds every resolved use, so there is still no index of our own.
//!
//! Everything else that needs to know what a name refers to reads the same
//! three answers: highlights and rename take the reference scan, type
//! definition takes the symbol's type, and signature help takes its signature.
//! One resolver means no two requests can disagree about what the cursor is on.

use super::state::Analyzed;
use crate::compiler::modules::ModuleData;
use crate::compiler::semantics::resolve::{Checked, Sym};
use crate::compiler::semantics::typed::{self, ExprKind};
use crate::compiler::semantics::types::{
    self, AstRef, ConstId, ContextDeclId, FnId, MethodId, ModuleId, Tables, TraitId, Ty, TyConId,
    VariantId,
};
use crate::diagnostics::{FileId, Span};
use crate::formatting;
use crate::parsing::flat::{self, ExprId, ExprView, Location, TypeId, TypeView};
use crate::parsing::lexer::TokenKind;
use crate::parsing::tree::{self, ImportClause, Item};
use std::path::Path;

/// A declaration the source is able to name.
#[derive(Clone)]
pub enum Symbol {
    Function(FnId),
    Type(TyConId),
    Trait(TraitId),
    TraitMethod {
        trait_id: TraitId,
        method: MethodId,
    },
    Const(ConstId),
    Context(ContextDeclId),
    /// A field of a struct, or of an enum variant's record payload.
    Field {
        con: TyConId,
        variant: Option<VariantId>,
        index: usize,
    },
    Variant {
        con: TyConId,
        index: VariantId,
    },
    /// A whole module, named by an import path or by a namespace alias.
    Module(ModuleId),
    /// A local or a parameter. Carried by value because it lives in a function
    /// body rather than in the tables, and there is no id that outlives the
    /// walk that found it.
    Local {
        name: String,
        ty: Ty,
        span: Span,
        parameter: bool,
    },
    /// A generic parameter — the `T` of `struct Pair<A, B>` or of
    /// `fn describe<C: Allocator>`. Carried by value for a local's reason: it is
    /// written in a signature and the tables keep it under the declaration
    /// that introduced it rather than under an id of its own. `span` is where
    /// it was declared, at a use as well as at the declaration.
    Generic {
        name: String,
        span: Span,
    },
}

/// A symbol, and the span of the text that named it.
pub struct Found {
    pub symbol: Symbol,
    /// What to highlight: the name under the cursor, not the declaration.
    pub span: Span,
}

/// The symbol the offset names, wherever it was written.
///
/// The three sources are tried in the order that makes the narrower answer
/// win. A written type or an import clause is syntax the typed tree never
/// keeps, so it is asked first; a declaration's own name comes next; and a use
/// inside a body last, because a body's outermost expression covers the type
/// annotations written inside it.
///
/// The one string that names anything is an import path, and the import scan
/// is what knows it. Everything after that scan is fenced out of a literal:
/// the words inside `test "counter increments"` are a sentence, and a reader
/// pointing at one is pointing at prose, not at a name that happens to be
/// spelled the same.
pub fn at(analyzed: &Analyzed, path: &Path, text: &str, offset: u32) -> Option<Found> {
    Resolver::of(analyzed, path, text)?.at(offset)
}

/// One buffer, prepared for as many questions as a caller has about it.
///
/// [`at`] is this with a batch of one. Two of the three sources do not depend
/// on the offset — the literal fence is a lex of the whole buffer, and the
/// names a module's syntax writes are a scan of the whole module — so a caller
/// asking about every identifier in a file paid both of them once per
/// identifier. `semanticTokens` is that caller, and this is what makes it one
/// lex and one scan for the request rather than one of each per name.
///
/// It is the same resolver either way: [`Resolver::at`] is the body [`at`] had,
/// with the two hoisted answers read from fields instead of recomputed.
pub struct Resolver<'a> {
    analyzed: &'a Analyzed,
    text: &'a str,
    file: FileId,
    /// Every name this module's syntax writes, in the order the scan offers
    /// them — a written type or an import clause, which the typed tree keeps
    /// nowhere.
    written: Vec<(Span, Symbol)>,
    /// Written type-path segments that did not resolve (e.g. cyclic aliases or
    /// unknown types), so hovering them returns `None` instead of falling
    /// through to an enclosing parameter span.
    unresolved_types: Vec<Span>,
    /// The string and character literals, as half-open ranges.
    literals: Vec<(u32, u32)>,
    /// The leading segment of every qualified name, where it names a module.
    qualifiers: Vec<(Span, Symbol)>,
}

impl<'a> Resolver<'a> {
    pub fn of(analyzed: &'a Analyzed, path: &Path, text: &'a str) -> Option<Self> {
        let file = analyzed
            .session
            .map
            .find(&analyzed.session.workspace.rel_of(path))?;
        let module = analyzed
            .analysis
            .loaded
            .modules
            .iter()
            .find(|m| m.file == file)?;
        let mut written = Vec::new();
        let mut unresolved_types = Vec::new();
        written_names_collecting_unresolved(
            analyzed,
            module,
            &mut |span, symbol| written.push((span, symbol)),
            &mut unresolved_types,
        );
        let mut qualifiers = Vec::new();
        qualifier_names(analyzed, module, &mut |span, symbol| {
            qualifiers.push((span, symbol))
        });
        Some(Self {
            analyzed,
            text,
            file,
            written,
            unresolved_types,
            literals: literals(text, file),
            qualifiers,
        })
    }

    /// The symbol one offset names.
    pub fn at(&self, offset: u32) -> Option<Found> {
        if let Some((span, symbol)) = self.written.iter().find(|(s, _)| covers(*s, offset)) {
            return Some(Found {
                symbol: symbol.clone(),
                span: *span,
            });
        }
        if self.unresolved_types.iter().any(|s| covers(*s, offset)) {
            return None;
        }
        // Open at both ends: the quotes themselves are the literal's, and a
        // cursor on one is on the literal rather than beside it.
        if self
            .literals
            .iter()
            .any(|(start, end)| *start < offset && offset < *end)
        {
            return None;
        }
        let found = declared_here(self.analyzed, self.file, offset)
            .or_else(|| in_a_body(self.analyzed, self.file, self.text, offset))
            .map(|found| self.at_the_name(found));
        self.qualifier(offset, found.as_ref()).or(found)
    }

    /// A declaration found by its whole extent, `price: I64` or `n: Nope`,
    /// answers with the name it declares.
    fn at_the_name(&self, mut found: Found) -> Found {
        if found.span == declaration(self.analyzed, &found.symbol) {
            found.span = declaration_name(self.analyzed, &found.symbol);
        }
        found
    }

    /// The module a qualified name's leading segment names.
    ///
    /// Asked after the body and only when the body's answer is not the word
    /// under the cursor: the checked expression covering `list.range(…)`
    /// answers about the call, and at `list` that answer is the callee. A
    /// local may shadow an alias, and then the same offset really is the
    /// local — which is what the name comparison keeps.
    fn qualifier(&self, offset: u32, found: Option<&Found>) -> Option<Found> {
        let (span, symbol) = self.qualifiers.iter().find(|(s, _)| covers(*s, offset))?;
        let written = self.text.get(span.start as usize..span.end as usize)?;
        if found
            .and_then(|f| name(self.analyzed, &f.symbol))
            .as_deref()
            == Some(written)
        {
            return None;
        }
        Some(Found {
            symbol: symbol.clone(),
            span: *span,
        })
    }
}

/// Where the strings and the character literals are.
///
/// Asked of the lexer rather than of a scan for quotes, so that the hole in
/// `"${total(x)}"` is code again — a template's segments are their own tokens
/// and the expression between them is not one of them.
fn literals(text: &str, file: FileId) -> Vec<(u32, u32)> {
    let lexed = crate::parsing::lexer::lex(text, file);
    (0..lexed.tokens.len())
        .filter(|i| {
            matches!(
                lexed.tokens.kind(*i),
                TokenKind::Str
                    | TokenKind::Char
                    | TokenKind::TemplateHead
                    | TokenKind::TemplateSpan
                    | TokenKind::TemplateTail
            )
        })
        .map(|i| {
            let span = lexed.tokens.span(i);
            (span.start, span.end)
        })
        .collect()
}

/// Where the symbol was declared.
pub fn declaration(analyzed: &Analyzed, symbol: &Symbol) -> Span {
    let tables = &analyzed.analysis.checked.tables;
    match symbol {
        Symbol::Function(id) => tables.fn_info(*id).span,
        Symbol::Type(id) => tables.tycon(*id).span,
        Symbol::Trait(id) => tables.trait_(*id).span,
        Symbol::TraitMethod { trait_id, method } => {
            tables.trait_(*trait_id).methods.get(*method).span
        }
        Symbol::Const(id) => tables.const_(*id).span,
        Symbol::Context(id) => tables.ctx_decl(*id).span,
        Symbol::Field {
            con,
            variant,
            index,
        } => field_info(tables, *con, *variant, *index).map_or(Span::NONE, |f| f.span),
        Symbol::Variant { con, index } => tables.tycon(*con).variant(*index).span,
        // The top of the file: a module has no name of its own to point at.
        Symbol::Module(id) => Span::point(analyzed.analysis.loaded.module(*id).file, 0),
        Symbol::Local { span, .. } | Symbol::Generic { span, .. } => *span,
    }
}

/// The span of the *name* a declaration writes, rather than of the whole
/// declaration.
///
/// For most kinds the two are one thing: a table entry's span is the name it
/// declares. Three are not — a field's span is `export price: I64`, a variant's
/// is `OnHand { count: I64 }` and a trait method's is its whole signature — and
/// an edit that replaced any of those with a name would not leave a file that
/// parses. So those three go back to the syntax, where the name is its own
/// node.
///
/// [`declaration`] is deliberately left as it is: pointing an editor at a whole
/// field declaration is what you want to *read*, and narrowing to the name is
/// what you need to *write*.
pub fn declaration_name(analyzed: &Analyzed, symbol: &Symbol) -> Span {
    let tables = &analyzed.analysis.checked.tables;
    let narrowed = match symbol {
        Symbol::Field {
            con,
            variant,
            index,
        } => field_syntax(analyzed, *con, *variant, *index).map(|(_, f)| f.name.span),
        Symbol::Variant { con, index } => {
            let info = tables.tycon(*con);
            match declaration_syntax(analyzed, info.module, info.span) {
                Some((t, Item::Enum(d))) => {
                    t.list(d.variants).get(index.index()).map(|v| v.name.span)
                }
                _ => None,
            }
        }
        Symbol::TraitMethod { trait_id, method } => {
            let info = tables.trait_(*trait_id);
            match declaration_syntax(analyzed, info.module, info.span) {
                Some((t, Item::Trait(d))) => {
                    t.list(d.methods).get(method.index()).map(|m| m.name.span)
                }
                _ => None,
            }
        }
        // A parameter's binding covers `name: Type`; the name comes first.
        Symbol::Local { name, span, .. } => Some(Span {
            end: span.end.min(span.start.saturating_add(name.len() as u32)),
            ..*span
        }),
        _ => None,
    };
    narrowed.unwrap_or_else(|| declaration(analyzed, symbol))
}

/// The whole declaration, rather than the name it writes.
///
/// [`declaration`] points at the name, which is where a jump should land. The
/// protocol's `range` on a hierarchy item is the other one — everything the
/// declaration covers, with the name in its `selectionRange` inside it.
pub fn declaration_extent(analyzed: &Analyzed, symbol: &Symbol) -> Span {
    let tables = &analyzed.analysis.checked.tables;
    let whole = match symbol {
        Symbol::Type(id) => {
            let con = tables.tycon(*id);
            declaration_syntax(analyzed, con.module, con.span).map(|(_, item)| item.span())
        }
        Symbol::Trait(id) => {
            let info = tables.trait_(*id);
            declaration_syntax(analyzed, info.module, info.span).map(|(_, item)| item.span())
        }
        // A `test` has no `FnDecl`, and its table span is already the whole
        // block — so it falls through to [`declaration`], which is right.
        Symbol::Function(id) => function_syntax(analyzed, *id).map(|(_, d)| d.span),
        Symbol::Const(id) => {
            let info = tables.const_(*id);
            declaration_syntax(analyzed, info.module, info.span).map(|(_, item)| item.span())
        }
        _ => None,
    };
    whole.unwrap_or_else(|| declaration(analyzed, symbol))
}

/// The name the source spells for a symbol, where it has one.
///
/// A module has none: it is named by a path, and what a path names is a file.
/// That is why rename refuses one — and why this returns an `Option` rather
/// than an empty string, which would silently match nothing.
pub fn name(analyzed: &Analyzed, symbol: &Symbol) -> Option<String> {
    let tables = &analyzed.analysis.checked.tables;
    match symbol {
        Symbol::Function(id) => Some(tables.fn_info(*id).name.clone()),
        Symbol::Type(id) => Some(tables.tycon(*id).name.clone()),
        Symbol::Trait(id) => Some(tables.trait_(*id).name.clone()),
        Symbol::TraitMethod { trait_id, method } => {
            Some(tables.trait_(*trait_id).methods.get(*method).name.clone())
        }
        Symbol::Const(id) => Some(tables.const_(*id).name.clone()),
        Symbol::Context(id) => Some(tables.ctx_decl(*id).name.clone()),
        Symbol::Field {
            con,
            variant,
            index,
        } => field_info(tables, *con, *variant, *index).map(|f| f.name.clone()),
        Symbol::Variant { con, index } => Some(tables.tycon(*con).variant(*index).name.clone()),
        Symbol::Module(_) => None,
        Symbol::Local { name, .. } | Symbol::Generic { name, .. } => Some(name.clone()),
    }
}

/// The type constructor a symbol's value has, for `textDocument/typeDefinition`.
///
/// "The type of this" is a different question from "where is this", and for
/// most kinds the answer is a step sideways: a local's type, a field's type, a
/// call's return type. For a type itself it is the type — asking a struct name
/// for its type definition and being sent nowhere would be a worse answer than
/// being sent to itself.
pub fn type_of(analyzed: &Analyzed, symbol: &Symbol) -> Option<TyConId> {
    let tables = &analyzed.analysis.checked.tables;
    match symbol {
        Symbol::Type(id) => Some(*id),
        Symbol::Variant { con, .. } => Some(*con),
        Symbol::Local { ty, .. } => ty.head(),
        Symbol::Const(id) => tables.const_(*id).ty.head(),
        Symbol::Field {
            con,
            variant,
            index,
        } => field_info(tables, *con, *variant, *index)?.ty.head(),
        Symbol::Function(id) => tables.fn_info(*id).ret.head(),
        Symbol::TraitMethod { trait_id, method } => {
            tables.trait_(*trait_id).methods.get(*method).ret.head()
        }
        // A trait is not a type, a context is a value of no nameable type, a
        // module is neither, and a generic parameter stands for whichever type
        // the caller chose rather than for one of its own.
        Symbol::Trait(_) | Symbol::Context(_) | Symbol::Module(_) | Symbol::Generic { .. } => None,
    }
}

/// The symbol as an editor should read it: the signature the formatter would
/// print, and the `///` lines written above it.
pub fn describe(analyzed: &Analyzed, symbol: &Symbol) -> (String, Vec<String>) {
    let tables = &analyzed.analysis.checked.tables;
    match symbol {
        Symbol::Function(id) => match function_syntax(analyzed, *id) {
            Some((t, d)) => (formatting::signature(t, d), t.docs(d.docs)),
            // The primitives' methods are supplied by the runtime and have no
            // syntax anywhere, so the table entry is the whole of what is known.
            None => (function_from_table(tables, *id), Vec::new()),
        },
        Symbol::Type(id) => {
            let con = tables.tycon(*id);
            match declaration_syntax(analyzed, con.module, con.span) {
                Some((t, Item::Struct(d))) => (
                    format!(
                        "struct {}{}",
                        t.name(d.name),
                        formatting::generics(t, t.list(d.generics))
                    ),
                    t.docs(d.docs),
                ),
                Some((t, Item::Enum(d))) => (
                    format!(
                        "enum {}{}",
                        t.name(d.name),
                        formatting::generics(t, t.list(d.generics))
                    ),
                    t.docs(d.docs),
                ),
                Some((t, Item::TypeAlias(d))) => (
                    format!(
                        "type {} = {}",
                        t.name(d.name),
                        formatting::type_text(t, d.ty)
                    ),
                    t.docs(d.docs),
                ),
                _ => (con.name.clone(), Vec::new()),
            }
        }
        Symbol::Trait(id) => {
            let info = tables.trait_(*id);
            // The checker adds a trait only for a `trait` or `effect` item,
            // under that item's name span.
            match trait_syntax(analyzed, info.module, info.span) {
                Some((t, d)) => (
                    format!(
                        "{} {}{}",
                        if d.is_effect { "effect" } else { "trait" },
                        t.name(d.name),
                        formatting::generics(t, t.list(d.generics))
                    ),
                    t.docs(d.docs),
                ),
                None => (info.name.clone(), Vec::new()),
            }
        }
        Symbol::TraitMethod { trait_id, method } => {
            let info = tables.trait_(*trait_id);
            let declared = match declaration_syntax(analyzed, info.module, info.span) {
                Some((t, Item::Trait(d))) => t.list(d.methods).get(method.index()).map(|m| (t, m)),
                _ => None,
            };
            match declared {
                Some((t, m)) => (formatting::signature(t, m), t.docs(m.docs)),
                None => {
                    let m = info.methods.get(*method);
                    (
                        format!(
                            "fn {}: {}",
                            types::call_signature(tables, &m.name, &m.generics, &m.params),
                            types::show(tables, None, &m.generics, &m.ret)
                        ),
                        Vec::new(),
                    )
                }
            }
        }
        Symbol::Const(id) => {
            let info = tables.const_(*id);
            let ast = types::AstRef::Item {
                module: info.module,
                item: info.item,
            };
            match item_syntax(analyzed, ast) {
                Some((t, Item::Let(d))) => (
                    format!("let {}: {}", t.name(d.name), formatting::type_text(t, d.ty)),
                    t.docs(d.docs),
                ),
                _ => (
                    format!(
                        "let {}: {}",
                        info.name,
                        types::show(tables, None, &[], &info.ty)
                    ),
                    Vec::new(),
                ),
            }
        }
        Symbol::Context(id) => {
            let info = tables.ctx_decl(*id);
            let ast = types::AstRef::Item {
                module: info.module,
                item: info.item,
            };
            match item_syntax(analyzed, ast) {
                Some((t, Item::Context(d))) => {
                    (format!("context {}", t.name(d.name)), t.docs(d.docs))
                }
                _ => (format!("context {}", info.name), Vec::new()),
            }
        }
        Symbol::Field {
            con,
            variant,
            index,
        } => {
            let fallback = match field_info(tables, *con, *variant, *index) {
                Some(f) => format!("{}: {}", f.name, types::show(tables, None, &[], &f.ty)),
                None => String::new(),
            };
            match field_syntax(analyzed, *con, *variant, *index) {
                // Who may read the field is not part of what it is: a hover
                // shows no `export` on a function either.
                Some((t, d)) => {
                    let written = formatting::field_decl(t, d);
                    let shown = written.strip_prefix("export ").unwrap_or(&written);
                    (shown.to_string(), t.docs(d.docs))
                }
                None => (fallback, Vec::new()),
            }
        }
        Symbol::Variant { con, index } => {
            let info = tables.tycon(*con);
            let declared = match declaration_syntax(analyzed, info.module, info.span) {
                Some((t, Item::Enum(d))) => t.list(d.variants).get(index.index()).map(|v| (t, v)),
                _ => None,
            };
            match declared {
                Some((t, v)) => (formatting::variant(t, v), t.docs(v.docs)),
                None => (info.variant(*index).name.clone(), Vec::new()),
            }
        }
        Symbol::Module(id) => {
            let m = analyzed.analysis.loaded.module(*id);
            (format!("\"{}\"", m.path), m.ast.tree.docs(m.ast.docs))
        }
        // A type that did not resolve has nothing to show but what the source
        // wrote: `a: Nope` for a parameter or an annotated `let`, else the name.
        Symbol::Local { name, ty, span, .. } if ty.has_error() => {
            if let Some(annotation) = let_annotation(analyzed, *span) {
                return (format!("{name}: {annotation}"), Vec::new());
            }
            let file = analyzed.session.map.get(span.file);
            let written = file.text.get(span.start as usize..span.end as usize);
            (written.unwrap_or(name).to_string(), Vec::new())
        }
        Symbol::Local { name, ty, .. } => (
            format!("{name}: {}", types::show(tables, None, &[], ty)),
            Vec::new(),
        ),
        // The bounds are written beside it and a reader can see them; the name
        // is the whole of what this symbol knows.
        Symbol::Generic { name, .. } => (name.clone(), Vec::new()),
    }
}

/// What a generic function's parameters stand for at the call the offset is
/// in: "with `B = I64`, `T = Item`". `None` for a function with no generics,
/// or where no checked call to it holds the offset.
pub fn instantiation(analyzed: &Analyzed, file: FileId, offset: u32, id: FnId) -> Option<String> {
    let tables = &analyzed.analysis.checked.tables;
    let mut calls: Vec<(Span, &[Ty])> = Vec::new();
    for body in analyzed
        .analysis
        .checked
        .bodies_as_written()
        .map(|(_, body)| body)
    {
        if body.expr.span.file != file || !within(body.expr.span, offset) {
            continue;
        }
        typed::walk(&body.expr, &mut |e| {
            let (func, written) = match &e.kind {
                ExprKind::CallFn { func, args } => (func, Some(args.len())),
                ExprKind::FnRef(func) => (func, None),
                _ => return,
            };
            if func.id != id {
                return;
            }
            // A call still being typed has arguments missing, and what the
            // checker settled its generics to is a guess.
            if written.is_some_and(|n| n != tables.fn_info(id).params.len()) {
                return;
            }
            calls.push((e.span, &func.targs));
        });
    }
    let (_, (_, targs)) = narrowest_span(calls.into_iter(), |(span, _)| *span, offset)?;
    let generics = &tables.fn_info(id).generics;
    let pairs: Vec<String> = generics
        .iter()
        .zip(targs.iter())
        .map(|(g, ty)| format!("`{} = {}`", g.name, types::show(tables, None, &[], ty)))
        .collect();
    (!pairs.is_empty()).then(|| format!("with {}", pairs.join(", ")))
}

/// A struct as a hover shows it: its fields, or its tuple's types. Read from
/// another module, only the exported ones; a hidden tuple position is `_`.
pub fn struct_shape(analyzed: &Analyzed, con: TyConId, from: Option<ModuleId>) -> Option<String> {
    let info = analyzed.analysis.checked.tables.tycon(con);
    let Some((t, Item::Struct(d))) = declaration_syntax(analyzed, info.module, info.span) else {
        return None;
    };
    let own = from == Some(info.module);
    let head = format!(
        "struct {}{}",
        t.name(d.name),
        formatting::generics(t, t.list(d.generics))
    );
    Some(match &d.body {
        tree::StructBody::Record(fields) => {
            let shown: Vec<String> = t
                .list(*fields)
                .iter()
                .filter(|f| f.exported || own)
                .map(|f| {
                    format!(
                        "    {}: {},\n",
                        t.name(f.name),
                        formatting::type_text(t, f.ty)
                    )
                })
                .collect();
            if shown.is_empty() {
                head
            } else {
                format!("{head} {{\n{}}}", shown.concat())
            }
        }
        tree::StructBody::Tuple(fields) => {
            let fields = t.list(*fields);
            if fields.iter().all(|f| !(f.exported || own)) {
                return Some(head);
            }
            let shown: Vec<String> = fields
                .iter()
                .map(|f| {
                    if f.exported || own {
                        formatting::type_text(t, f.ty)
                    } else {
                        "_".to_string()
                    }
                })
                .collect();
            format!("{head}({})", shown.join(", "))
        }
    })
}

/// The type a `let` wrote for the one name it binds at `name`. A local's span
/// is only its name, so the annotation beside it is the syntax's to give.
fn let_annotation(analyzed: &Analyzed, name: Span) -> Option<String> {
    let module = analyzed
        .analysis
        .loaded
        .modules
        .iter()
        .find(|m| m.file == name.file)?;
    let tree = &module.ast.tree;
    statement_blocks(module).into_iter().find_map(|block| {
        let data = tree.block(block);
        tree.stmts_at(data.stmts_start, data.stmts_len)
            .iter()
            .find_map(|stmt| {
                let ty = tree.opt_type(stmt.ty)?;
                match tree.pat(tree.opt_pat(stmt.pattern)?) {
                    flat::PatView::Bind { name_span, .. } if name_span == name => {
                        Some(formatting::type_text(tree, ty))
                    }
                    _ => None,
                }
            })
    })
}

/// Every block in a module, which is every place a statement can be: a body,
/// a `Block` expression or an `if`'s consequent.
pub(super) fn statement_blocks(module: &ModuleData) -> Vec<flat::BlockId> {
    let tree = &module.ast.tree;
    let mut blocks = Vec::new();
    for item in &module.ast.items {
        match item {
            Item::Fn(d) => blocks.extend(d.body),
            Item::Impl(d) => blocks.extend(tree.list(d.methods).iter().filter_map(|m| m.body)),
            Item::Trait(d) => blocks.extend(tree.list(d.methods).iter().filter_map(|m| m.body)),
            Item::Test(d) => blocks.push(d.body),
            _ => {}
        }
    }
    for index in 0..tree.nodes().len() {
        if let ExprView::Block { block, .. } | ExprView::If { then: block, .. } =
            tree.expr(ExprId(index as u32))
        {
            blocks.push(block);
        }
    }
    blocks
}

/// A callable's signature, with the extent of each parameter inside the label.
///
/// The protocol lets a parameter be named by a substring of the label or by a
/// pair of offsets into it. Offsets, because a substring match would pick the
/// wrong `x` in `fn f(x: X, y: x)` and there would be no way to tell.
pub struct Signature {
    pub label: String,
    /// UTF-16 offsets into `label`, one per parameter a call site writes —
    /// `self` is the receiver rather than an argument, so it is not one.
    pub parameters: Vec<(u32, u32)>,
    pub docs: Vec<String>,
}

/// The signature of a callable symbol, for `textDocument/signatureHelp`.
///
/// Read from the syntax where there is any, so that what the editor shows above
/// the cursor is the line the declaration actually wrote; from the tables
/// otherwise, which is the primitives' methods and nothing else.
pub fn signature(analyzed: &Analyzed, symbol: &Symbol) -> Option<Signature> {
    let tables = &analyzed.analysis.checked.tables;
    if let Some((tree, declared)) = callable_syntax(analyzed, symbol) {
        let mut label = format!(
            "fn {}{}(",
            tree.name(declared.name),
            formatting::generics(tree, tree.list(declared.generics))
        );
        let shown = tree
            .list(declared.params)
            .iter()
            .filter(|p| !matches!(p.kind, tree::ParamKind::SelfParam));
        let parameters = parameter_list(
            &mut label,
            shown.map(|p| match p.written_type() {
                Some(ty) => format!("{}: {}", tree.name(p.name), formatting::type_text(tree, ty)),
                None => tree.name(p.name).to_string(),
            }),
        );
        label.push_str(&format!("): {}", formatting::type_text(tree, declared.ret)));
        return Some(Signature {
            label,
            parameters,
            docs: tree.docs(declared.docs),
        });
    }

    let (generics, params, ret, written) = match symbol {
        Symbol::Function(id) => {
            let info = tables.fn_info(*id);
            (&*info.generics, &info.params, &info.ret, info.name.clone())
        }
        Symbol::TraitMethod { trait_id, method } => {
            let m = tables.trait_(*trait_id).methods.get(*method);
            (m.generics.as_slice(), &m.params, &m.ret, m.name.clone())
        }
        _ => return None,
    };
    let mut label = format!("fn {written}(");
    let shown = params
        .iter()
        .filter(|p| p.role != types::ParamRole::SelfParam);
    let parameters = parameter_list(
        &mut label,
        shown.map(|p| format!("{}: {}", p.name, types::show(tables, None, generics, &p.ty))),
    );
    label.push_str(&format!("): {}", types::show(tables, None, generics, ret)));
    Some(Signature {
        label,
        parameters,
        docs: Vec::new(),
    })
}

/// Appends each parameter's text to `label`, comma-separated, and returns where
/// each one sits in it, in UTF-16 offsets.
fn parameter_list(label: &mut String, shown: impl Iterator<Item = String>) -> Vec<(u32, u32)> {
    let mut separator = "";
    shown
        .map(|text| {
            label.push_str(separator);
            separator = ", ";
            let start = utf16_len(label);
            label.push_str(&text);
            (start, utf16_len(label))
        })
        .collect()
}

/// The declaration of a callable symbol, whichever of the two kinds it is.
fn callable_syntax<'a>(
    analyzed: &'a Analyzed,
    symbol: &Symbol,
) -> Option<(&'a flat::Tree, &'a tree::FnDecl)> {
    match symbol {
        Symbol::Function(id) => function_syntax(analyzed, *id),
        Symbol::TraitMethod { trait_id, method } => {
            let info = analyzed.analysis.checked.tables.trait_(*trait_id);
            match declaration_syntax(analyzed, info.module, info.span) {
                Some((t, Item::Trait(d))) => t.list(d.methods).get(method.index()).map(|m| (t, m)),
                _ => None,
            }
        }
        _ => None,
    }
}

fn utf16_len(text: &str) -> u32 {
    text.chars().map(|c| c.len_utf16() as u32).sum()
}

/// Every place the compilation writes `symbol` down.
///
/// The two use sources [`at`] asks — the syntax a module writes, and the names
/// a checked body resolves — read the other way round: instead of keeping the
/// one name that covers an offset, keep every name that resolves to the symbol.
/// Nothing is indexed and nothing is cached; the caller hands in an analysis of
/// the whole repository and this is one pass over it.
///
/// [`at`]'s third source is the declaration, and it is deliberately not here:
/// [`declaration`] already knows where a symbol was declared, and the protocol
/// asks for it separately.
///
/// Every caller drops a span with no file on its way to a location, so one is
/// not filtered here as well.
pub fn references(analyzed: &Analyzed, symbol: &Symbol) -> Vec<Span> {
    let tables = &analyzed.analysis.checked.tables;
    let mut out: Vec<Span> = Vec::new();
    let mut take = |span: Span, found: Symbol| {
        if same(&found, symbol) {
            out.push(span);
        }
    };
    for module in &analyzed.analysis.loaded.modules {
        written_names(analyzed, module, &mut take);
        qualifier_names(analyzed, module, &mut take);
    }
    let checked = &analyzed.analysis.checked;
    for body in checked.bodies_as_written().map(|(_, body)| body) {
        body_names(
            analyzed,
            tables,
            &body.locals,
            &body.params,
            &body.expr,
            &mut take,
        );
    }
    for (_, expr, locals) in consts(checked) {
        body_names(analyzed, tables, locals, &[], expr, &mut take);
    }
    out
}

/// The references that use the symbol: every one but the names an import or a
/// re-export clause writes, which only pass it along.
pub fn uses(analyzed: &Analyzed, symbol: &Symbol) -> Vec<Span> {
    let mut clauses: Vec<Span> = Vec::new();
    for module in &analyzed.analysis.loaded.modules {
        import_names(analyzed, module, &mut |span, _| clauses.push(span));
    }
    let mut spans = references(analyzed, symbol);
    spans.retain(|span| !clauses.contains(span));
    spans
}

/// Every module-level `let`, with its value and the locals it binds inside
/// it. Every constant was checked, and its locals kept with its value.
pub(super) fn consts(
    checked: &Checked,
) -> impl Iterator<Item = (ConstId, &typed::Expr, &typed::Locals)> {
    checked
        .consts_as_written()
        .filter_map(|(id, expr)| Some((id, expr, checked.const_locals.get(&id)?)))
}

/// Whether two symbols are the same declaration. A local is compared by its
/// binding span, which is what confines a local's references to the body that
/// declares it: no other body has a local bound at that position.
pub(super) fn same(a: &Symbol, b: &Symbol) -> bool {
    match (a, b) {
        (Symbol::Function(x), Symbol::Function(y)) => x == y,
        (Symbol::Type(x), Symbol::Type(y)) => x == y,
        (Symbol::Trait(x), Symbol::Trait(y)) => x == y,
        (
            Symbol::TraitMethod { trait_id, method },
            Symbol::TraitMethod {
                trait_id: t,
                method: m,
            },
        ) => trait_id == t && method == m,
        (Symbol::Const(x), Symbol::Const(y)) => x == y,
        (Symbol::Context(x), Symbol::Context(y)) => x == y,
        (
            Symbol::Field {
                con,
                variant,
                index,
            },
            Symbol::Field {
                con: c,
                variant: v,
                index: i,
            },
        ) => con == c && variant == v && index == i,
        (Symbol::Variant { con, index }, Symbol::Variant { con: c, index: i }) => {
            con == c && index == i
        }
        (Symbol::Module(x), Symbol::Module(y)) => x == y,
        (Symbol::Local { span, .. }, Symbol::Local { span: s, .. })
        | (Symbol::Generic { span, .. }, Symbol::Generic { span: s, .. }) => span == s,
        _ => false,
    }
}

/// Every *call* a checked body writes, and what each one resolves to.
///
/// A narrowing of [`body_names`] to the three expression kinds that are a call:
/// a call of a function, a mention of one by name, and a call of a trait
/// method. A call hierarchy asks who calls what, and an import clause naming a
/// function is not a call of it — which is why this is its own scan rather than
/// [`references`] filtered afterwards.
///
/// An operator standing for a trait method writes no name, so [`name_span`]
/// finds none and it is not reported: `a + b` is not a written call of `add`.
pub(super) fn call_names(
    analyzed: &Analyzed,
    locals: &typed::Locals,
    root: &typed::Expr,
    out: &mut impl FnMut(Span, Symbol),
) {
    let tables = &analyzed.analysis.checked.tables;
    typed::walk(root, &mut |e| {
        let is_call = matches!(
            e.kind,
            ExprKind::CallFn { .. } | ExprKind::FnRef(_) | ExprKind::CallTrait { .. }
        );
        if !is_call {
            return;
        }
        let from = after_receiver(e);
        expression_symbols(tables, locals, &[], e, &mut |name, symbol| {
            if let Some(span) = name_span(analyzed, e.span, from, &name) {
                out(span, symbol);
            }
        });
    });
}

/// Every name a checked body writes, expressions and patterns alike.
fn body_names(
    analyzed: &Analyzed,
    tables: &Tables,
    locals: &typed::Locals,
    params: &[types::LocalId],
    root: &typed::Expr,
    out: &mut impl FnMut(Span, Symbol),
) {
    typed::walk(root, &mut |e| {
        let from = after_receiver(e);
        expression_symbols(tables, locals, params, e, &mut |name, symbol| {
            if let Some(span) = name_span(analyzed, e.span, from, &name) {
                out(span, symbol);
            }
        });
        for pattern in patterns_of(e) {
            pattern_names(analyzed, tables, pattern, out);
        }
    });
}

fn pattern_names(
    analyzed: &Analyzed,
    tables: &Tables,
    pattern: &typed::Pattern,
    out: &mut impl FnMut(Span, Symbol),
) {
    pattern_symbols(tables, pattern, &mut |name, symbol| {
        if let Some(span) = name_span(analyzed, pattern.span, pattern.span.start, &name) {
            out(span, symbol);
        }
    });
    for sub in sub_patterns(pattern) {
        pattern_names(analyzed, tables, sub, out);
    }
}

/// Where to start looking for the name inside an expression: past the receiver,
/// when there is one.
///
/// Postfix syntax puts the receiver first — `total.of(x)` and `total.count` both
/// begin where the whole expression begins — so a sub-expression starting at the
/// same offset is text the name cannot be in.
fn after_receiver(expr: &typed::Expr) -> u32 {
    let mut from = expr.span.start;
    typed::children(expr, &mut |child| {
        if child.span.start == expr.span.start && child.span.end > from {
            from = child.span.end;
        }
    });
    from
}

/// Where a name is written inside an expression's span.
///
/// The typed tree keeps a span for the whole expression and none for the name
/// in it, so the name is found in the text. An expression that never wrote it —
/// an operator standing for a trait method, a leading-dot variant standing for
/// its enum — is not a reference to it, and yields nothing.
fn name_span(analyzed: &Analyzed, span: Span, from: u32, name: &str) -> Option<Span> {
    let text = &analyzed.session.map.get(span.file).text;
    let start = (from.max(span.start) as usize).min(text.len());
    let end = (span.end as usize).min(text.len());
    let slice = text.get(start..end)?;
    let bytes = slice.as_bytes();
    let part = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut at = 0;
    let mut best: Option<usize> = None;
    while let Some(hit) = slice.get(at..).and_then(|rest| rest.find(name)) {
        let index = at.saturating_add(hit);
        let after = index.saturating_add(name.len());
        let whole = index
            .checked_sub(1)
            .is_none_or(|b| bytes.get(b).is_none_or(|c| !part(*c)))
            && bytes.get(after).is_none_or(|c| !part(*c));
        if whole {
            best = best.or(Some(index));
            // `f: v` in a struct literal or pattern: the label is the field,
            // and a value that happens to be spelled the same is not.
            let label = bytes
                .get(after..)
                .and_then(|rest| rest.iter().find(|b| **b != b' '))
                .is_some_and(|b| *b == b':');
            if label {
                best = Some(index);
                break;
            }
        }
        at = index.saturating_add(1);
    }
    let found = start.saturating_add(best?);
    Some(Span {
        file: span.file,
        start: found as u32,
        end: found.saturating_add(name.len()) as u32,
    })
}

// ---------------------------------------------------------------------------
// Names the typed tree does not keep
// ---------------------------------------------------------------------------

/// Every name one module's syntax writes down, and what each one names.
///
/// Imports come first and written types second, which is the order the cursor
/// wants: an import clause is inside no type and a type is inside no import, so
/// the two never disagree about one offset — and a scan for every use of a
/// symbol wants them both regardless.
fn written_names(analyzed: &Analyzed, module: &ModuleData, out: &mut impl FnMut(Span, Symbol)) {
    import_names(analyzed, module, out);
    let generics = generic_params(module);
    for param in &generics {
        out(
            param.at,
            Symbol::Generic {
                name: param.name.clone(),
                span: param.at,
            },
        );
    }
    written_type_names(analyzed, module, &generics, out, None);
}

/// One generic parameter, and the declaration it is in scope for.
struct GenericParam {
    /// The whole declaration that introduced it, which is where a use of it
    /// may be written.
    scope: Span,
    name: String,
    /// The name's own span, at the declaration.
    at: Span,
}

/// Every generic parameter a module's declarations write.
///
/// A generic is the one written name that is in no scope the checker keeps: it
/// is not a module name, not a table entry, and the elaborated `Ty::Param(i)`
/// it becomes has lost the letter it was spelled with. So it is read back off
/// the syntax, together with the declaration it belongs to — which is what
/// makes a method's `T` and its `impl` head's `T` two different symbols when
/// the method declares its own.
fn generic_params(module: &ModuleData) -> Vec<GenericParam> {
    let tree = &module.ast.tree;
    let mut out = Vec::new();
    let mut take = |scope: Span, params: &[tree::GenericParam]| {
        for p in params {
            out.push(GenericParam {
                scope,
                name: tree.name(p.name).to_string(),
                at: p.name.span,
            });
        }
    };
    for item in &module.ast.items {
        match item {
            Item::Fn(d) => take(d.span, tree.list(d.generics)),
            Item::Struct(d) => take(d.span, tree.list(d.generics)),
            Item::Enum(d) => take(d.span, tree.list(d.generics)),
            Item::TypeAlias(d) => take(d.span, tree.list(d.generics)),
            Item::Trait(d) => {
                take(d.span, tree.list(d.generics));
                for m in tree.list(d.methods) {
                    take(m.span, tree.list(m.generics));
                }
            }
            Item::Impl(d) => {
                take(d.span, tree.list(d.generics));
                for m in tree.list(d.methods) {
                    take(m.span, tree.list(m.generics));
                }
            }
            _ => {}
        }
    }
    out
}

/// The generic parameter a one-segment written type names, if it names one.
///
/// The innermost scope wins, so a method's own `T` shadows the `impl` head's.
fn generic_use<'p>(generics: &'p [GenericParam], name: &str, at: Span) -> Option<&'p GenericParam> {
    generics
        .iter()
        .filter(|g| g.name == name && covers(g.scope, at.start) && g.scope.file == at.file)
        .min_by_key(|g| g.scope.end.saturating_sub(g.scope.start))
}

/// The path of an import, and every name in its clause.
fn import_names(analyzed: &Analyzed, module: &ModuleData, out: &mut impl FnMut(Span, Symbol)) {
    let tree = &module.ast.tree;
    for item in &module.ast.items {
        let (path, path_span, specs, namespace) = match item {
            Item::Import(i) => match &i.clause {
                ImportClause::Named(specs) => (&i.path, i.path_span, tree.list(*specs), None),
                ImportClause::Namespace(n) => (&i.path, i.path_span, &[][..], Some(*n)),
            },
            Item::ReExport(r) => (&r.path, r.path_span, tree.list(r.specs), None),
            _ => continue,
        };
        let Some(id) = analyzed.analysis.loaded.find(path) else {
            continue;
        };
        out(path_span, Symbol::Module(id));
        if let Some(n) = namespace {
            out(n.span, Symbol::Module(id));
        }
        let scope = analyzed.analysis.checked.scopes.get(id);
        for spec in specs {
            let Some(symbol) = scope.exports.get(tree.name(spec.name)).and_then(symbol_of) else {
                continue;
            };
            // The alias and the name it renames stand for the same
            // declaration, so both are the same reference to it.
            out(spec.name.span, symbol.clone());
            if let Some(alias) = spec.alias {
                out(alias.span, symbol);
            }
        }
    }
}

fn written_names_collecting_unresolved(
    analyzed: &Analyzed,
    module: &ModuleData,
    out: &mut impl FnMut(Span, Symbol),
    unresolved: &mut Vec<Span>,
) {
    import_names(analyzed, module, out);
    let generics = generic_params(module);
    written_type_names(analyzed, module, &generics, out, Some(unresolved));
}

/// Every type as it was written: an annotation, a bound, an `impl` head, a
/// `derive` list. None of these survive into a checked body.
fn written_type_names(
    analyzed: &Analyzed,
    module: &ModuleData,
    generics: &[GenericParam],
    out: &mut impl FnMut(Span, Symbol),
    mut unresolved: Option<&mut Vec<Span>>,
) {
    let tree = &module.ast.tree;
    for index in 0..tree.type_nodes().len() {
        let TypeView::Named { path, .. } = tree.ty(TypeId(index as u32)) else {
            continue;
        };
        for (segment, at) in path.iter().enumerate() {
            let span = tree.span_of(*at);
            // A generic parameter shadows everything the module can see, which
            // is why it is asked before the scopes are.
            if path.len() == 1 {
                if let Some(g) = generic_use(generics, tree.text(*at), span) {
                    out(
                        span,
                        Symbol::Generic {
                            name: g.name.clone(),
                            span: g.at,
                        },
                    );
                    continue;
                }
            }
            let Some(symbol) = resolve_path(analyzed, module.id, tree, path, segment) else {
                if let Some(u) = unresolved.as_deref_mut() {
                    u.push(span);
                }
                continue;
            };
            out(span, symbol);
        }
    }
}

/// The namespace an expression qualifies a name with: the `list` of
/// `list.range(…)`.
///
/// The checker resolves the whole of `list.range` to the function and keeps no
/// span for the alias, so an offset on the alias got the call's answer. The
/// syntax still has it, as the `Ident` a field access reads through. Whether
/// that `Ident` really is the alias — rather than a local shadowing it — is
/// [`Resolver::qualifier`]'s question, which is where these are read.
pub(super) fn qualifier_names(
    analyzed: &Analyzed,
    module: &ModuleData,
    out: &mut impl FnMut(Span, Symbol),
) {
    let scope = analyzed.analysis.checked.scopes.get(module.id);
    if scope.namespaces.is_empty() {
        return;
    }
    let tree = &module.ast.tree;
    for index in 0..tree.nodes().len() {
        let ExprView::Field { base, .. } = tree.expr(ExprId(index as u32)) else {
            continue;
        };
        let ExprView::Ident { name, span } = tree.expr(base) else {
            continue;
        };
        if let Some(id) = scope.namespaces.get(name) {
            out(span, Symbol::Module(*id));
        }
    }
}

/// A written path, resolved as far as the segment under the cursor.
///
/// Reconstructed against `ModuleScope` rather than replayed through the
/// checker: `resolve_path` there needs a `&mut Checker`, and the scopes it
/// filled in are still sitting in `Checked`.
fn resolve_path(
    analyzed: &Analyzed,
    module: ModuleId,
    tree: &flat::Tree,
    path: &[Location],
    segment: usize,
) -> Option<Symbol> {
    let scope = analyzed.analysis.checked.scopes.get(module);
    let at = path.get(segment)?;
    let name = tree.text(*at);
    let Some(previous) = segment.checked_sub(1) else {
        // A leading segment is a namespace only when something follows it.
        if path.len() > 1 {
            if let Some(id) = scope.namespaces.get(name) {
                return Some(Symbol::Module(*id));
            }
        }
        // A primitive is in no module's scope: the checker maps the name
        // straight onto a `Prim` (`Checker::builtin_type`). Written types are
        // mostly primitives, so without this the commonest annotation in the
        // language — `I64`, `Str`, `Bool` — was the one the cursor learned
        // nothing from.
        return match scope.name(name) {
            Some(sym) => symbol_of(sym),
            None => builtin_type(&analyzed.analysis.checked.tables, name).map(Symbol::Type),
        };
    };
    let head = tree.text(*path.get(previous)?);
    if let Some(id) = scope.namespaces.get(head) {
        let inner = analyzed.analysis.checked.scopes.get(*id);
        return symbol_of(inner.exports.get(name)?);
    }
    // `Color.Red` — the head names the enum and the tail one of its variants.
    if let Some(Sym::Ty(con)) = scope.name(head) {
        let index = analyzed
            .analysis
            .checked
            .tables
            .tycon(*con)
            .variant_index(name)?;
        return Some(Symbol::Variant { con: *con, index });
    }
    None
}

/// A primitive written by name, including the four spellings that are aliases.
/// The same table `Checker::builtin_type` reads, so the two agree about what
/// `Int` is.
fn builtin_type(tables: &Tables, name: &str) -> Option<TyConId> {
    let prim = match name {
        "Int" => types::Prim::I64,
        "Float" => types::Prim::F64,
        "Uint" => types::Prim::U64,
        "Byte" => types::Prim::U8,
        other => *types::Prim::all().iter().find(|p| p.name() == other)?,
    };
    Some(tables.prim_id(prim))
}

/// Whether a function belongs to a type — a method, in the protocol's sense of
/// a member function, rather than a free function.
///
/// The tables spell that two ways and neither alone is the whole test.
/// `FnInfo::self_ty` names the type constructor a method is declared on, but
/// `impl<T> [T]` has no constructor to name, so `core/list`'s methods carry
/// `None` and `counts.len()` read as a free function while `name.len()` read
/// as a method. A `self` parameter is the other half, and it is the one a
/// static method like `Int.maxValue` — declared on a type, reached through no
/// value — does not have.
pub(super) fn is_method(tables: &Tables, id: FnId) -> bool {
    let info = tables.fn_info(id);
    info.self_ty.is_some()
        || info
            .params
            .first()
            .is_some_and(|p| p.role == types::ParamRole::SelfParam)
}

pub(super) fn symbol_of(sym: &Sym) -> Option<Symbol> {
    match sym {
        Sym::Ty(id) => Some(Symbol::Type(*id)),
        Sym::Fn(id) => Some(Symbol::Function(*id)),
        Sym::Trait(id) => Some(Symbol::Trait(*id)),
        Sym::Const(id) => Some(Symbol::Const(*id)),
        Sym::Context(id) => Some(Symbol::Context(*id)),
        // A method is reached through a receiver, never through this name.
        Sym::Method(_) => None,
        // An alias is transparent: it expands to a type that has a symbol of
        // its own, and the alias itself has no table entry to point at.
        Sym::Alias(..) => None,
    }
}

// ---------------------------------------------------------------------------
// Declarations, and uses inside a body
// ---------------------------------------------------------------------------

/// A declaration's own name. Every table entry's span is the name it declares,
/// which is what makes this one scan rather than a walk over the syntax — and
/// what makes it cover an `impl` method, a field and a variant for free.
fn declared_here(analyzed: &Analyzed, file: FileId, offset: u32) -> Option<Found> {
    let tables = &analyzed.analysis.checked.tables;
    let mut best: Option<(u32, Span, Symbol)> = None;
    let mut offer = |span: Span, symbol: Symbol| {
        if span.file != file || span.start > offset || offset > span.end {
            return;
        }
        let width = span.end.saturating_sub(span.start);
        if best.as_ref().is_none_or(|(w, _, _)| width < *w) {
            best = Some((width, span, symbol));
        }
    };
    // Contexts before functions: a `context Name { … }` is lowered to a
    // constructor function that shares the name's span, and the declaration a
    // reader wrote is the context rather than the function generated from it.
    // The contest keeps the first offer at an equal width, so the order is the
    // tie-break.
    for (id, info) in tables.ctx_decls.entries() {
        offer(info.span, Symbol::Context(id));
    }
    for (id, info) in tables.fns.entries() {
        if info.span.file != file || info.span.start > offset || offset > info.span.end {
            continue;
        }
        // Every other table entry's span is the name it declares. A `test` is
        // the exception — its span is the whole block — so leaving it as it is
        // would make a call written inside a test resolve to the test, and a
        // word inside the sentence resolve to it too. Its name is the sentence.
        let named = test_sentence(analyzed, info).unwrap_or(info.span);
        offer(named, Symbol::Function(id));
    }
    for (id, con) in tables.tycons.entries() {
        offer(con.span, Symbol::Type(id));
        for (i, f) in con.fields().iter().enumerate() {
            offer(
                f.span,
                Symbol::Field {
                    con: id,
                    variant: None,
                    index: i,
                },
            );
        }
        for (v, variant) in con.variants().entries() {
            offer(variant.span, Symbol::Variant { con: id, index: v });
            for (i, f) in variant.fields.iter().enumerate() {
                offer(
                    f.span,
                    Symbol::Field {
                        con: id,
                        variant: Some(v),
                        index: i,
                    },
                );
            }
        }
    }
    for (id, info) in tables.traits.entries() {
        offer(info.span, Symbol::Trait(id));
        for (i, m) in info.methods.entries() {
            offer(
                m.span,
                Symbol::TraitMethod {
                    trait_id: id,
                    method: i,
                },
            );
        }
    }
    for (id, info) in tables.consts.entries() {
        offer(info.span, Symbol::Const(id));
    }
    let (_, span, symbol) = best?;
    Some(Found { symbol, span })
}

/// The sentence a `test` declares, for the one table entry whose span is a
/// whole declaration rather than a name.
fn test_sentence(analyzed: &Analyzed, info: &types::FnInfo) -> Option<Span> {
    match item_syntax(analyzed, info.ast)? {
        (_, Item::Test(d)) => Some(d.name_span),
        _ => None,
    }
}

/// The title a `test` is written with, and where it is written.
///
/// The table's name for a test is generated (`test#0`), because a sentence is
/// not an identifier and nothing calls a test by name. What a reader knows it
/// by is the sentence, so anything that shows a test to a reader shows that.
pub(super) fn test_title(analyzed: &Analyzed, id: FnId) -> Option<(String, Span)> {
    let info = analyzed.analysis.checked.tables.fn_info(id);
    match item_syntax(analyzed, info.ast)? {
        (_, Item::Test(d)) => Some((d.name.clone(), d.name_span)),
        _ => None,
    }
}

/// A use inside a checked body.
///
/// The innermost expression covering the offset is the answer or there is
/// none: an outer expression that happens to contain the cursor names
/// something the cursor is not on.
fn in_a_body(analyzed: &Analyzed, file: FileId, text: &str, offset: u32) -> Option<Found> {
    let checked = &analyzed.analysis.checked;
    for (fid, body) in checked.bodies_as_written() {
        if checked.tables.fn_info(fid).span.file != file {
            continue;
        }
        if let Some(found) = in_one_body(analyzed, body, file, text, offset) {
            return Some(found);
        }
    }
    for (id, expr, locals) in consts(checked) {
        if checked.tables.const_(id).span.file != file {
            continue;
        }
        if let Some(found) = narrowest(analyzed, locals, &[], expr, file, text, offset) {
            return Some(found);
        }
    }
    None
}

fn in_one_body(
    analyzed: &Analyzed,
    body: &typed::Body,
    file: FileId,
    text: &str,
    offset: u32,
) -> Option<Found> {
    // A binding site and a pattern come first: both sit inside the block or
    // the `match` that holds them, so no expression is ever narrower.
    let bound = narrowest_span(body.locals.entries(), |(_, l)| l.span, offset);
    let mut patterns = Vec::new();
    typed::walk(&body.expr, &mut |e| {
        for pattern in patterns_of(e) {
            all_patterns(pattern, &mut patterns);
        }
    });
    let matched = narrowest_span(patterns.into_iter(), |p| p.span, offset);
    // A pattern that binds a name is the name's declaration; the bind is the
    // narrower and more specific of the two, so it wins a tie.
    let pattern = matched.filter(|(w, _)| bound.as_ref().is_none_or(|(b, _)| w < b));
    if let Some((_, pattern)) = pattern {
        let word = identifier_at(text, offset);
        let named = word.as_ref().map(|(n, _)| n.as_str());
        if let Some(symbol) = symbol_of_pattern(analyzed, pattern, named) {
            // The name the cursor is on, where it spells the symbol; else the
            // whole pattern, which is the construct's own answer.
            let span = match &word {
                Some((w, (start, end))) if name(analyzed, &symbol).as_ref() == Some(w) => Span {
                    start: *start,
                    end: *end,
                    ..pattern.span
                },
                _ => pattern.span,
            };
            return Some(Found { symbol, span });
        }
    }
    if let Some((_, (id, local))) = bound {
        return Some(Found {
            symbol: Symbol::Local {
                name: local.name.to_string(),
                ty: local.ty,
                span: local.span,
                parameter: body.params.contains(&id),
            },
            span: local.span,
        });
    }
    narrowest(
        analyzed,
        &body.locals,
        &body.params,
        &body.expr,
        file,
        text,
        offset,
    )
}

/// The patterns one expression holds directly. Every pattern in a body hangs
/// off a `match` arm or a `let`, so walking the expressions reaches them all.
pub(super) fn patterns_of(e: &typed::Expr) -> Vec<&typed::Pattern> {
    match &e.kind {
        ExprKind::Match { arms, .. } => arms.iter().map(|a| &a.pattern).collect(),
        ExprKind::Block { stmts, .. } => stmts
            .iter()
            .filter_map(|s| match s {
                typed::Stmt::Let { pattern, .. } => Some(pattern),
                typed::Stmt::Expr(_) => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// A pattern and every pattern nested in it, outermost first.
pub(super) fn all_patterns<'a>(pattern: &'a typed::Pattern, out: &mut Vec<&'a typed::Pattern>) {
    out.push(pattern);
    for sub in sub_patterns(pattern) {
        all_patterns(sub, out);
    }
}

/// The narrowest of `items` whose span holds the cursor, with its width; the
/// first of equally narrow ones wins.
fn narrowest_span<T>(
    items: impl Iterator<Item = T>,
    span: impl Fn(&T) -> Span,
    offset: u32,
) -> Option<(u32, T)> {
    items
        .filter(|item| within(span(item), offset))
        .map(|item| (span(&item).end.saturating_sub(span(&item).start), item))
        .min_by_key(|(width, _)| *width)
}

/// The innermost of `items` around `offset`, in walk order: the first of the
/// narrowest, or the last item sharing its span. A node the checker wrapped
/// around what the source wrote, such as a `Str` passed where a `Template` is
/// wanted, shares its span, and a walk meets the wrapper first and the written
/// expression after it.
pub fn innermost<T: Copy>(items: &[T], span: impl Fn(&T) -> Span, offset: u32) -> Option<T> {
    let (_, first) = narrowest_span(items.iter(), |item| span(item), offset)?;
    let at = span(first);
    items.iter().rfind(|item| span(item) == at).copied()
}

fn sub_patterns(pattern: &typed::Pattern) -> Vec<&typed::Pattern> {
    match &pattern.kind {
        typed::PatKind::Bind { sub, .. } => sub.iter().map(std::convert::AsRef::as_ref).collect(),
        typed::PatKind::Tuple(elems)
        | typed::PatKind::Array { elems, .. }
        | typed::PatKind::Or(elems) => elems.iter().collect(),
        typed::PatKind::Struct { fields, .. } | typed::PatKind::Variant { fields, .. } => {
            fields.iter().map(|f| &f.pattern).collect()
        }
        _ => Vec::new(),
    }
}

/// What a pattern names. A `match` arm writes the variant and the fields it
/// destructures, and neither is anywhere else in the typed tree.
fn symbol_of_pattern(
    analyzed: &Analyzed,
    pattern: &typed::Pattern,
    word: Option<&str>,
) -> Option<Symbol> {
    let mut all = Vec::new();
    pattern_symbols(
        &analyzed.analysis.checked.tables,
        pattern,
        &mut |name, symbol| {
            all.push((name, symbol));
        },
    );
    pick(word, all)
}

/// Every name a pattern writes, most specific first — so that a cursor sitting
/// on none of them still gets the pattern's own answer.
fn pattern_symbols(
    tables: &Tables,
    pattern: &typed::Pattern,
    out: &mut impl FnMut(String, Symbol),
) {
    match &pattern.kind {
        typed::PatKind::Struct { con, fields } => {
            out(tables.tycon(*con).name.clone(), Symbol::Type(*con));
            labelled_fields(
                tables,
                *con,
                None,
                fields.iter().map(|f| f.index.index()),
                out,
            );
        }
        typed::PatKind::Variant {
            con,
            variant,
            fields,
        } => {
            let info = tables.tycon(*con);
            let v = info.variant(*variant);
            out(
                v.name.clone(),
                Symbol::Variant {
                    con: *con,
                    index: *variant,
                },
            );
            out(info.name.clone(), Symbol::Type(*con));
            labelled_fields(
                tables,
                *con,
                Some(*variant),
                fields.iter().map(|f| f.index.index()),
                out,
            );
        }
        // A bind is a declaration rather than a use, and `Body::locals` already
        // holds its span.
        _ => {}
    }
}

/// The written name the cursor is on, or — when it is on none of them — the
/// first, which is the enumeration's own answer for the construct.
fn pick(word: Option<&str>, all: Vec<(String, Symbol)>) -> Option<Symbol> {
    if let Some(w) = word {
        if let Some((_, symbol)) = all.iter().find(|(n, _)| n == w) {
            return Some(symbol.clone());
        }
    }
    all.into_iter().next().map(|(_, symbol)| symbol)
}

fn within(span: Span, offset: u32) -> bool {
    span.start <= offset && offset <= span.end
}

fn narrowest<'a>(
    analyzed: &Analyzed,
    locals: &typed::Locals,
    params: &[types::LocalId],
    root: &'a typed::Expr,
    file: FileId,
    text: &str,
    offset: u32,
) -> Option<Found> {
    let mut walked: Vec<&'a typed::Expr> = Vec::new();
    typed::walk(root, &mut |e| walked.push(e));
    let expr = innermost(&walked, |e| e.span, offset)?;
    let word = identifier_at(text, offset);
    let named = word.as_ref().map(|(n, _)| n.as_str());
    let symbol = symbol_of_expr(analyzed, locals, params, expr, named)?;
    let span = match word {
        Some((_, span)) => Span {
            file,
            start: span.0,
            end: span.1,
        },
        None => expr.span,
    };
    Some(Found { symbol, span })
}

/// What a resolved expression names, if it names anything.
///
/// `word` is the identifier under the cursor. A struct literal and an enum
/// literal need it, because the typed tree keeps a field by index and a
/// variant by number: the name the source wrote is not in it.
fn symbol_of_expr(
    analyzed: &Analyzed,
    locals: &typed::Locals,
    params: &[types::LocalId],
    expr: &typed::Expr,
    word: Option<&str>,
) -> Option<Symbol> {
    let mut all = Vec::new();
    expression_symbols(
        &analyzed.analysis.checked.tables,
        locals,
        params,
        expr,
        &mut |name, symbol| {
            all.push((name, symbol));
        },
    );
    pick(word, all)
}

/// Every name one expression writes, most specific first.
///
/// One expression can write several: `Point { x: 1 }` names the type and the
/// field, and `Color.Red` names the enum and the variant. Which of them a
/// cursor means is decided by the word it is on; a scan for uses wants all of
/// them, so this is the one place that says what an expression names and both
/// readers take their answer from it.
fn expression_symbols(
    tables: &Tables,
    locals: &typed::Locals,
    params: &[types::LocalId],
    expr: &typed::Expr,
    out: &mut impl FnMut(String, Symbol),
) {
    match &expr.kind {
        ExprKind::Local(id) => {
            let l = locals.get(*id);
            out(
                l.name.to_string(),
                Symbol::Local {
                    name: l.name.to_string(),
                    ty: l.ty,
                    span: l.span,
                    parameter: params.contains(id),
                },
            );
        }
        ExprKind::Const(id) => out(tables.const_(*id).name.clone(), Symbol::Const(*id)),
        ExprKind::FnRef(func) | ExprKind::CallFn { func, .. } => {
            out(
                tables.fn_info(func.id).name.clone(),
                Symbol::Function(func.id),
            );
        }
        ExprKind::CallTrait {
            trait_id, method, ..
        } => {
            let m = tables.trait_(*trait_id).methods.get(*method);
            out(
                m.name.clone(),
                Symbol::TraitMethod {
                    trait_id: *trait_id,
                    method: *method,
                },
            );
        }
        ExprKind::StructLit { con, fields, .. } => {
            out(tables.tycon(*con).name.clone(), Symbol::Type(*con));
            labelled_fields(tables, *con, None, 0..fields.len(), out);
        }
        ExprKind::StructUpdate { con, updates, .. } => {
            out(tables.tycon(*con).name.clone(), Symbol::Type(*con));
            labelled_fields(
                tables,
                *con,
                None,
                updates.iter().map(|(index, _)| index.index()),
                out,
            );
        }
        ExprKind::EnumLit {
            con, variant, args, ..
        } => {
            // `Color.Red` — either half may be written, and the leading-dot
            // shorthand writes only the second.
            let info = tables.tycon(*con);
            let v = info.variant(*variant);
            out(
                v.name.clone(),
                Symbol::Variant {
                    con: *con,
                    index: *variant,
                },
            );
            out(info.name.clone(), Symbol::Type(*con));
            // A record variant's payload is written by label, and the label is
            // the field rather than the variant it belongs to.
            labelled_fields(tables, *con, Some(*variant), 0..args.len(), out);
        }
        ExprKind::Field { base, index } => {
            // The checker builds a field access only on a resolved struct type
            // that has the field.
            let field = base
                .ty
                .head()
                .and_then(|con| Some((con, field_info(tables, con, None, index.index())?)));
            field.into_iter().for_each(|(con, info)| {
                out(
                    info.name.clone(),
                    Symbol::Field {
                        con,
                        variant: None,
                        index: index.index(),
                    },
                )
            });
        }
        ExprKind::CtxCall { decl, .. } => {
            let info = tables.ctx_decl(*decl);
            out(info.name.clone(), Symbol::Context(*decl));
        }
        ExprKind::CtxGet { trait_id, .. } => {
            out(
                tables.trait_(*trait_id).name.clone(),
                Symbol::Trait(*trait_id),
            );
        }
        ExprKind::CtxLit { bindings, .. } => {
            for (id, _) in bindings {
                out(tables.trait_(*id).name.clone(), Symbol::Trait(*id));
            }
        }
        _ => {}
    }
}

/// The fields a literal or a pattern writes by name.
///
/// Only a record's are written: a tuple's fields are numbered rather than
/// named, and offering `0` as a name would match the digit in `Point(0, 5)`.
fn labelled_fields(
    tables: &Tables,
    con: TyConId,
    variant: Option<VariantId>,
    indices: impl Iterator<Item = usize>,
    out: &mut impl FnMut(String, Symbol),
) {
    if !is_record(tables, con, variant) {
        return;
    }
    for index in indices {
        if let Some(info) = field_info(tables, con, variant, index) {
            out(
                info.name.clone(),
                Symbol::Field {
                    con,
                    variant,
                    index,
                },
            );
        }
    }
}

/// Whether the payload is written by name rather than by position.
fn is_record(tables: &Tables, con: TyConId, variant: Option<VariantId>) -> bool {
    let info = tables.tycon(con);
    match variant {
        Some(v) => info.variant(v).record,
        None => matches!(
            info.def,
            types::TyDef::Struct {
                form: types::StructForm::Record,
                ..
            }
        ),
    }
}

/// The identifier the offset sits in, and its byte range.
fn identifier_at(text: &str, offset: u32) -> Option<(String, (u32, u32))> {
    let bytes = text.as_bytes();
    let word = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
    // Back to just past the last byte that is no part of a word.
    let start = bytes
        .get(..offset as usize)?
        .iter()
        .rposition(|b| !word(b))
        .map_or(0, |i| i.saturating_add(1));
    let mut end = offset as usize;
    while bytes.get(end).is_some_and(word) {
        end = end.saturating_add(1);
    }
    let text = text.get(start..end)?;
    if text.is_empty() {
        return None;
    }
    Some((text.to_string(), (start as u32, end as u32)))
}

fn covers(span: Span, offset: u32) -> bool {
    span.start <= offset && offset <= span.end
}

// ---------------------------------------------------------------------------
// From a table entry back to the syntax that declared it
// ---------------------------------------------------------------------------

fn module_syntax(analyzed: &Analyzed, module: ModuleId) -> Option<&tree::Module> {
    analyzed
        .analysis
        .loaded
        .modules
        .owner(module)
        .map(|m| m.ast.as_ref())
}

/// The item a declaration's name span belongs to. Every table entry's span is
/// the name it declares, so matching on it is exact.
fn declaration_syntax(
    analyzed: &Analyzed,
    module: ModuleId,
    name: Span,
) -> Option<(&flat::Tree, &Item)> {
    let ast = module_syntax(analyzed, module)?;
    let item = ast.items.iter().find(|item| {
        let declared = match item {
            Item::Fn(d) => d.name.span,
            Item::Struct(d) => d.name.span,
            Item::Enum(d) => d.name.span,
            Item::TypeAlias(d) => d.name.span,
            Item::Let(d) => d.name.span,
            Item::Trait(d) => d.name.span,
            Item::Context(d) => d.name.span,
            _ => return false,
        };
        declared == name
    })?;
    Some((&ast.tree, item))
}

/// The `trait` or `effect` item a trait's name span belongs to.
fn trait_syntax(
    analyzed: &Analyzed,
    module: ModuleId,
    name: Span,
) -> Option<(&flat::Tree, &tree::TraitDecl)> {
    match declaration_syntax(analyzed, module, name)? {
        (t, Item::Trait(d)) => Some((t, d)),
        _ => None,
    }
}

/// The item an [`AstRef`] points at, for the tables that carry one.
fn item_syntax(analyzed: &Analyzed, ast: AstRef) -> Option<(&flat::Tree, &Item)> {
    let (module, index) = ast.item()?;
    let module = module_syntax(analyzed, module)?;
    let item = module.items.get(index as usize)?;
    Some((&module.tree, item))
}

/// The syntax of a function, whether it was written at the top level or inside
/// an `impl` or a `trait`.
fn function_syntax(analyzed: &Analyzed, id: FnId) -> Option<(&flat::Tree, &tree::FnDecl)> {
    let ast = analyzed.analysis.checked.tables.fn_info(id).ast;
    let (tree, item) = item_syntax(analyzed, ast)?;
    match (ast, item) {
        (AstRef::Item { .. }, Item::Fn(d)) => Some((tree, d)),
        (AstRef::Method { sub, .. }, Item::Impl(d)) => {
            tree.list(d.methods).get(sub as usize).map(|m| (tree, m))
        }
        (AstRef::Method { sub, .. }, Item::Trait(d)) => {
            tree.list(d.methods).get(sub as usize).map(|m| (tree, m))
        }
        _ => None,
    }
}

/// A signature for a declaration with no syntax: the primitives' methods.
fn function_from_table(tables: &Tables, id: FnId) -> String {
    let info = tables.fn_info(id);
    format!(
        "fn {}: {}",
        types::call_signature(tables, &info.name, &info.generics, &info.params),
        types::show(tables, None, &info.generics, &info.ret)
    )
}

fn field_info(
    tables: &Tables,
    con: TyConId,
    variant: Option<VariantId>,
    index: usize,
) -> Option<&types::FieldInfo> {
    let con = tables.tycon(con);
    match variant {
        Some(v) => con.variant(v).fields.as_slice().get(index),
        None => con.fields().as_slice().get(index),
    }
}

/// A field's declaration, for its doc comment. Only a record field has one —
/// a tuple field has no name to write a comment above.
fn field_syntax(
    analyzed: &Analyzed,
    con: TyConId,
    variant: Option<VariantId>,
    index: usize,
) -> Option<(&flat::Tree, &tree::FieldDecl)> {
    let info = analyzed.analysis.checked.tables.tycon(con);
    let (tree, item) = declaration_syntax(analyzed, info.module, info.span)?;
    match (variant, item) {
        (None, Item::Struct(d)) => match &d.body {
            tree::StructBody::Record(fields) => tree.list(*fields).get(index).map(|f| (tree, f)),
            tree::StructBody::Tuple(_) => None,
        },
        (Some(v), Item::Enum(d)) => match &tree.list(d.variants).get(v.index())?.payload {
            tree::VariantPayload::Record(fields) => {
                tree.list(*fields).get(index).map(|f| (tree, f))
            }
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The offset of `|`, in the text with the marker removed.
    fn at(marked: &str) -> bool {
        let offset = marked.find('|').expect("the test marks a position") as u32;
        literals(&marked.replace('|', ""), FileId(0))
            .iter()
            .any(|(start, end)| *start < offset && offset < *end)
    }

    #[test]
    fn a_word_inside_a_literal_is_prose_and_a_word_beside_one_is_not() {
        assert!(at(r#"test "coun|ter increments" { }"#));
        assert!(at(r#"let c = 'a|';"#));
        // The sentence's own quotes belong to it; the keyword before them does
        // not, and neither does the brace after.
        assert!(!at(r#"te|st "counter increments" { }"#));
        assert!(!at(r#"test "counter increments" {| }"#));
        // An import path is a string too, which is why the import scan is asked
        // before this fence rather than after it.
        assert!(at(r#"from "//lib/co|unter.buri" import { counter };"#));
    }

    /// A template's segments are literals and the expression between them is
    /// not: `${counter(x)}` is a call somebody may point at.
    #[test]
    fn the_hole_in_a_template_is_code_again() {
        assert!(at(r#"let s = "total ${x}| bar";"#));
        assert!(!at(r#"let s = "total ${co|unter(x)} bar";"#));
    }
}
