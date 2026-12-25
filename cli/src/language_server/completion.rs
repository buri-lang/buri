//! What could be written where the cursor is.
//!
//! Completion is the one request an editor sends on almost every keystroke, so
//! everything here is a read of what the analysis already holds and nothing
//! here resolves a name twice. `ModuleScope` is the list of what a module can
//! say unqualified; a checked `Body` is the list of what is bound inside a
//! function; `Tables` holds every field, variant and method of a type. Those
//! three are the whole of the answer, and each is one scan of one table rather
//! than a question asked once per candidate — the rule
//! [`super::symbols::Resolver`] exists for.
//!
//! **The buffer is mid-keystroke, always.** A file being typed into is a file
//! that does not parse and often does not check, so nothing here may depend on
//! either succeeding: a file the analysis could not load at all falls back to
//! the words the lexer can still see in it, and a context with no candidates
//! answers with an empty list rather than with a guess.
//!
//! Where the cursor is decides what is offered, and there are seven places
//! here: a module path, an import clause, a member after a `.`, a variant
//! after a bare `.`, a field name inside a struct literal's braces, a written
//! type, and ordinary code. A `BUILD.buri` has an eighth, which is
//! [`super::build_files`]'s answer rather than this one's.

use super::convert::{self, Position};
use super::state::Analyzed;
use super::symbols::{self, Symbol};
use crate::compiler::modules::ModuleData;
use crate::compiler::semantics::resolve::{ModuleScope, Sym};
use crate::compiler::semantics::typed;
use crate::compiler::semantics::types::{self as types, ModuleId, Ty, TyConId, VariantId};
use crate::compiler::standard_library;
use crate::diagnostics::{FileId, Span};
use crate::json::Value;
use crate::parsing::flat::{ExprId, ExprView, Tree, TypeId, TypeView};
use crate::parsing::lexer::Keyword;
use std::path::Path;

/// Everything the cursor could be completing.
///
/// The tests run in the order of how much is known: a string being typed is
/// unambiguous, a `.` says what kind of name follows it, and ordinary code is
/// what is left over.
pub fn completion(analyzed: &Analyzed, path: &Path, text: &str, position: Position) -> Value {
    let offset = convert::offset_of(text, position) as usize;
    // `offset_of` clamps into the text and onto a character boundary.
    let before_cursor = text.get(..offset).unwrap_or_default();
    let line = before_cursor.rsplit('\n').next().unwrap_or(before_cursor);
    let cursor = offset as u32;

    // An odd number of quotes before the cursor means the cursor is inside
    // one. Counting is what distinguishes `from "core/st|` — still typing the
    // path — from `from "core/str" |`, where the string is closed and the
    // answer is a different one.
    let inside_string = line.bytes().filter(|c| *c == b'"').count() % 2 == 1;
    if inside_string && line.trim_start().starts_with("from") {
        let prefix = line.rsplit('"').next().unwrap_or(line);
        let from = cursor.saturating_sub(prefix.len() as u32);
        return module_paths(analyzed, path, text, prefix, (from, cursor));
    }

    // Inside the `{ … }` of `from "path" import { … }`.
    if !inside_string && line.contains("import") && line.rfind('{') > line.rfind('}') {
        if let Some(p) = line.split('"').nth(1) {
            let typed = partial_name(line);
            let from = cursor.saturating_sub(typed.len() as u32);
            return exported_names(analyzed, path, p, typed, text, (from, cursor));
        }
    }
    // A literal is prose and a comment is prose. Neither is a place a name
    // goes, and completing inside one is offering to corrupt a sentence.
    if inside_string || in_a_comment(line) {
        return Value::Array(Vec::new());
    }

    Value::Array(in_source(analyzed, path, text, cursor))
}

/// The run of name characters immediately before the cursor — what an accepted
/// item replaces.
fn partial_name(line: &str) -> &str {
    let start = line
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
        .last()
        .map_or(line.len(), |(i, _)| i);
    line.get(start..).unwrap_or("")
}

/// Whether a `//` opened a comment on this line before the cursor. A `//`
/// inside a string is a label — `from "//lib/money"` — and not one.
fn in_a_comment(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut quoted = false;
    for (i, c) in bytes.iter().enumerate() {
        match c {
            b'"' => quoted = !quoted,
            b'/' if !quoted && bytes.get(i.saturating_add(1)) == Some(&b'/') => return true,
            _ => {}
        }
    }
    false
}

// ---------------------------------------------------------------------------
// Ordinary code
// ---------------------------------------------------------------------------

/// The candidates for a cursor in a `.buri` source.
fn in_source(analyzed: &Analyzed, path: &Path, text: &str, cursor: u32) -> Vec<Value> {
    let (prefix, from) = word_before(text, cursor);
    let replacing = (from, cursor);
    let uri = convert::uri_of(path);

    // A `.` after a digit is a decimal point, and what follows it is digits.
    let before = text.get(..from as usize).unwrap_or("");
    if let Some(number) = before.strip_suffix('.') {
        if number.ends_with(|c: char| c.is_ascii_digit()) {
            return Vec::new();
        }
    }

    // `x.fie` and `.Var` are two questions, and which one this is depends on
    // whether anything precedes the dot.
    if let Some(dot) = dot_before(text, from) {
        let (receiver, receiver_at) = word_before(text, dot);
        let found = receiver_symbol(analyzed, path, text, (receiver, receiver_at), dot);
        let members = match found {
            // `list.map` — a namespace, whose members are what the module it
            // names publishes.
            Some(Symbol::Module(id)) => module_members(analyzed, id),
            // `Color.Red` — the type's own variants. A type is not a value, so
            // its fields and its methods are not reachable through it.
            Some(Symbol::Type(con)) => variants(analyzed, con),
            Some(symbol) => match symbols::type_of(analyzed, &symbol) {
                Some(con) => members_of(analyzed, con, module_id(analyzed, path)),
                None => Vec::new(),
            },
            // A bare `.` completes a variant of whatever type is expected
            // here — the inferred-variant form, which is the one place a name
            // is written with no receiver at all.
            None if receiver.is_empty() => match expected_enum(analyzed, path, text, dot) {
                Some(con) => variants(analyzed, con),
                None => Vec::new(),
            },
            // A receiver that resolves to nothing: the file does not check
            // that far yet, and every name in the repository is not the answer
            // to "what is on this value".
            None => Vec::new(),
        };
        return rendered(analyzed, members, prefix, text, replacing, &uri, None);
    }

    let Some((module, scope)) = module_scope(analyzed, path) else {
        // No analysis of this file at all: one too broken to load, or one no
        // target declares yet. The buffer itself is still a list of names.
        return lexical(text, prefix, replacing, &uri);
    };

    // Inside a struct literal's braces, where a field name goes. The list is
    // the type's own fields and nothing else — a name from the module's scope
    // written there is not a value, it is a field that does not exist — so
    // this answers on its own rather than adding to what follows, and a
    // literal with every field already given answers with nothing.
    if let Some(literal) = literal_at(analyzed, path, text, cursor) {
        if literal.naming {
            let fields = unwritten_fields(analyzed, &literal, module_id(analyzed, path));
            return rendered(analyzed, fields, prefix, text, replacing, &uri, None);
        }
    }

    // A written type is the one context where a value would not typecheck, so
    // it is the one context that offers no values.
    let module_path = module.path.as_str();
    if in_a_type(module, cursor) {
        let named = scope
            .visible()
            .filter_map(|(name, sym)| Some((name.to_string(), symbols::symbol_of(sym)?)))
            .filter(|(_, symbol)| {
                matches!(
                    symbol,
                    Symbol::Type(_) | Symbol::Trait(_) | Symbol::Module(_)
                )
            })
            .chain(primitives(analyzed))
            .chain(namespaces(scope))
            .collect();
        let items = rendered(
            analyzed,
            named,
            prefix,
            text,
            replacing,
            &uri,
            Some(module_path),
        );
        return or_lexical(items, text, prefix, replacing, &uri);
    }

    let mut candidates = locals_at(analyzed, module.file, cursor);
    candidates.extend(
        scope
            .visible()
            .filter_map(|(name, sym)| Some((name.to_string(), symbols::symbol_of(sym)?)))
            // Traits are never values in expression scope.
            .filter(|(_, symbol)| !matches!(symbol, Symbol::Trait(_))),
    );
    candidates.extend(namespaces(scope));
    // A `..spread` is a value: no type, trait or generic is written there.
    let before = text.get(..from as usize).unwrap_or("").trim_end();
    if before.ends_with("..") {
        candidates.retain(|(_, symbol)| {
            matches!(
                symbol,
                Symbol::Function(_) | Symbol::Const(_) | Symbol::Local { .. } | Symbol::Module(_)
            )
        });
    }
    let mut items = rendered(
        analyzed,
        candidates,
        prefix,
        text,
        replacing,
        &uri,
        Some(module_path),
    );
    items.extend(keywords(prefix, text, replacing));
    or_lexical(items, text, prefix, replacing, &uri)
}

/// The words in the buffer, where the analysis found nothing.
///
/// A file that loads and does not check has a scope with the module's own
/// declarations in it and nothing about the half-written function the cursor
/// is in — so a name bound two lines up is invisible exactly when it is being
/// referred to. The lexer still sees it.
fn or_lexical(
    items: Vec<Value>,
    text: &str,
    prefix: &str,
    replacing: (u32, u32),
    uri: &str,
) -> Vec<Value> {
    if items.is_empty() {
        return lexical(text, prefix, replacing, uri);
    }
    items
}

/// What the receiver of a `.` refers to.
///
/// The name is looked up before the typed tree is, and that order is the whole
/// point. `money.la` is a field access to a field that does not exist yet, so
/// the checker replaced the whole access — receiver included — with an error,
/// and asking the typed tree what `money` is answers nothing exactly when the
/// answer is wanted. A parameter's type is on its declaration and a module's
/// names are in its scope, and neither depends on the body checking.
///
/// The tree is still asked afterwards, because it is what knows the receivers
/// that are not a name: `fromCents(1).` and `money.label.` resolve there and
/// nowhere else.
fn receiver_symbol(
    analyzed: &Analyzed,
    path: &Path,
    text: &str,
    receiver: (&str, u32),
    dot: u32,
) -> Option<Symbol> {
    let (name, at) = receiver;
    if name.is_empty() {
        return None;
    }
    if let Some((module, scope)) = module_scope(analyzed, path) {
        // The innermost binding of the name wins, which for a shadowed one is
        // the last the body recorded.
        if let Some((_, symbol)) = locals_at(analyzed, module.file, dot)
            .into_iter()
            .rev()
            .find(|(n, _)| n == name)
        {
            return Some(symbol);
        }
        if let Some(symbol) = scope.name(name).and_then(symbols::symbol_of) {
            return Some(symbol);
        }
        // A namespace alias is kept in its own map rather than among the
        // names, because it is not one: nothing may be written unqualified.
        if let Some(id) = scope.namespaces.get(name) {
            return Some(Symbol::Module(*id));
        }
    }
    symbols::Resolver::of(analyzed, path, text)?
        .at(at)
        .map(|f| f.symbol)
}

/// The run of `[A-Za-z0-9_]` ending at `at`, and where it starts.
fn word_before(text: &str, at: u32) -> (&str, u32) {
    // Every offset asked about is the cursor's or a word's start before it.
    let before = text.get(..at as usize).unwrap_or_default();
    let start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
        .last()
        .map_or(before.len(), |(i, _)| i);
    (before.get(start..).unwrap_or(""), start as u32)
}

/// The offset of the `.` immediately before `at`, if there is one.
///
/// Immediately: `x .f` is not a member access anybody writes. A `.` after
/// another `.` is the end of a `..spread` or a range, and what follows it is a
/// value. A `.` after a digit never gets here: it is a number, and the caller
/// has already answered it.
fn dot_before(text: &str, at: u32) -> Option<u32> {
    let before = text.get(..at as usize)?;
    let dot = before.strip_suffix('.')?;
    (!dot.ends_with('.')).then_some(dot.len() as u32)
}

/// The module the file holds, if the analysis loaded one.
fn module_id(analyzed: &Analyzed, path: &Path) -> Option<ModuleId> {
    let file = analyzed
        .session
        .map
        .find(&analyzed.session.workspace.rel_of(path))?;
    analyzed
        .analysis
        .loaded
        .modules
        .iter()
        .find(|m| m.file == file)
        .map(|m| m.id)
}

/// The path and the scope of the module the file holds, if the analysis loaded
/// one.
fn module_scope<'a>(
    analyzed: &'a Analyzed,
    path: &Path,
) -> Option<(&'a ModuleData, &'a ModuleScope)> {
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
    let scope = analyzed.analysis.checked.scopes.get(module.id);
    Some((module, scope))
}

/// Whether the cursor is inside a type the source wrote.
///
/// Asked of the syntax rather than guessed from the character before the
/// cursor: a `:` introduces a type in `let total: I64` and a value in
/// `Money { cents: 4 }`, and only the parser knows which of the two it read.
fn in_a_type(module: &ModuleData, cursor: u32) -> bool {
    let tree = &module.ast.tree;
    (0..tree.type_nodes().len()).any(|index| {
        // The module's own tree holds only spans in its own file.
        let TypeView::Named { span, .. } = tree.ty(TypeId(index as u32)) else {
            return false;
        };
        covers(span, cursor)
    })
}

/// Every local and parameter bound before the cursor in the function the
/// cursor is in.
///
/// "Before" rather than "in scope": a binding is written above its uses, and
/// deciding scope exactly would mean re-walking the block structure of a body
/// the checker already flattened. A name from a sibling block is a row a
/// reader ignores; leaving out the one they are about to type is the failure
/// this request has.
fn locals_at(analyzed: &Analyzed, file: FileId, cursor: u32) -> Vec<(String, Symbol)> {
    let mut out = Vec::new();
    for body in analyzed
        .analysis
        .checked
        .bodies_as_written()
        .map(|(_, body)| body)
    {
        if body.expr.span.file != file || !covers(body.expr.span, cursor) {
            continue;
        }
        for (id, local) in body.locals.entries() {
            // A parameter is in scope throughout, wherever its own span is.
            let parameter = body.params.contains(&id);
            if !parameter && local.span.start > cursor {
                continue;
            }
            // Only a parameter can be declared elsewhere: the ones the
            // compiler declares for itself have no span.
            let symbol = Symbol::Local {
                name: local.name.to_string(),
                ty: local.ty,
                span: local.span,
                parameter,
            };
            out.push((local.name.to_string(), symbol));
        }
    }
    out
}

/// The enum a bare `.` is completing a variant of.
///
/// Three things say what is expected there and all three are already computed:
/// a struct literal says it with the declared type of the field whose value is
/// being written, a `match` says it with its scrutinee, and every other
/// position says it with the type the checker gave the expression the cursor
/// is inside. Where none answers, the source may still have written the type
/// down — and where nothing has, there is no expected type, and every variant
/// in the repository is not one.
///
/// The field's declaration comes first because it is the one of the three that
/// does not need the buffer to check: `Item { stock: .Ou }` names no variant
/// that exists, so the checker replaced the value with an error and has
/// nothing left to say about a position whose type was never in doubt.
fn expected_enum(analyzed: &Analyzed, path: &Path, text: &str, cursor: u32) -> Option<TyConId> {
    field_enum(analyzed, path, text, cursor)
        .or_else(|| written_field_enum(analyzed, path, text, cursor))
        .or_else(|| call_arg_enum(analyzed, path, text, cursor))
        .or_else(|| checked_enum(analyzed, path, cursor))
        .or_else(|| annotated_enum(analyzed, path, text, cursor))
}

/// The enum expected by the parameter of an enclosing call `callee(..., .)`.
fn call_arg_enum(analyzed: &Analyzed, path: &Path, text: &str, cursor: u32) -> Option<TyConId> {
    let (_, scope) = module_scope(analyzed, path)?;
    let before = text.get(..cursor as usize)?;
    // Walk backward to the enclosing unmatched `(` counting top-level commas.
    let mut depth = 0u32;
    let mut arg_index = 0usize;
    let mut open = None;
    for (idx, ch) in before.char_indices().rev() {
        match ch {
            ')' | ']' | '}' => depth = depth.saturating_add(1),
            '(' | '[' | '{' if depth > 0 => depth = depth.saturating_sub(1),
            ',' if depth == 0 => arg_index = arg_index.saturating_add(1),
            '(' if depth == 0 => {
                open = Some(idx);
                break;
            }
            _ => {}
        }
    }
    let open = open?;
    let head = before.get(..open)?.trim_end();
    let callee = trailing_name(head);
    if callee.is_empty() {
        return None;
    }
    let fn_id = match scope.name(callee)? {
        Sym::Fn(id) => *id,
        _ => return None,
    };
    let tables = &analyzed.analysis.checked.tables;
    let info = tables.fn_info(fn_id);
    let param = info.params.get(arg_index)?;
    let con = param.ty.head()?;
    (!tables.tycon(con).variants().is_empty()).then_some(con)
}

/// The enum a struct literal's field is declared to hold, where the cursor is
/// writing that field's value as a bare `.variant` and nothing else.
///
/// "And nothing else" is the whole of the restriction: `Item { stock: f(.A) }`
/// is a call whose parameter decides what `.A` may be, and the field's own
/// type is the wrong answer there. So the field's value has to *be* the
/// inferred-variant expression for this to speak at all, and every other shape
/// is left to the checker, which knows about calls.
fn field_enum(analyzed: &Analyzed, path: &Path, text: &str, cursor: u32) -> Option<TyConId> {
    let literal = literal_at(analyzed, path, text, cursor)?;
    let field = literal.variant_of?;
    let tables = &analyzed.analysis.checked.tables;
    let declared = declared_fields(tables, literal.con, literal.variant);
    let con = declared.iter().find(|f| f.name == field)?.ty.head()?;
    (!tables.tycon(con).variants().is_empty()).then_some(con)
}

/// The enum a struct literal's field is declared to hold, read off the text
/// where the `.` is the field's whole value.
///
/// `Delivery { payment: . }` does not parse, so [`field_enum`] has no literal
/// to read. The head and the field name are still written before the cursor:
/// the field is the name before the `:`, and the head is the name before the
/// innermost `{` still open.
fn written_field_enum(
    analyzed: &Analyzed,
    path: &Path,
    text: &str,
    cursor: u32,
) -> Option<TyConId> {
    let before = text.get(..cursor as usize)?.trim_end();
    let before = before.strip_suffix(':')?.trim_end();
    let field = trailing_name(before);
    let before = before.strip_suffix(field)?.trim_end();
    if field.is_empty() || !(before.ends_with('{') || before.ends_with(',')) {
        return None;
    }
    let mut depth = 0u32;
    let open = before.rfind(|c: char| match c {
        '}' | ')' | ']' => {
            depth = depth.saturating_add(1);
            false
        }
        '{' | '(' | '[' if depth > 0 => {
            depth = depth.saturating_sub(1);
            false
        }
        c => c == '{',
    })?;
    let head = before.get(..open)?.trim_end();
    let spelled = head
        .rsplit(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
        .next()?;
    let (outer, inner) = match spelled.split_once('.') {
        Some((outer, inner)) => (outer, Some(inner)),
        None => (spelled, None),
    };
    let (con, variant) = named_head(analyzed, path, outer, inner)?;
    let tables = &analyzed.analysis.checked.tables;
    let declared = declared_fields(tables, con, variant);
    let con = declared.iter().find(|f| f.name == field)?.ty.head()?;
    (!tables.tycon(con).variants().is_empty()).then_some(con)
}

/// The name the text ends with.
fn trailing_name(text: &str) -> &str {
    let start = text
        .char_indices()
        .rev()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_'))
        .map_or(0, |(i, c)| i.saturating_add(c.len_utf8()));
    text.get(start..).unwrap_or("")
}

/// The enum the type annotation on this line names.
///
/// `let paid: Status = .` does not parse — a `.` with no name after it is not
/// an expression — so the checker has nothing to say about it, and the whole
/// point of the inferred-variant form is that this is where it is written. The
/// annotation is still there in the syntax, and the nearest one that ends
/// before the cursor on the same line is the type being built.
fn annotated_enum(analyzed: &Analyzed, path: &Path, text: &str, cursor: u32) -> Option<TyConId> {
    let (_, scope) = module_scope(analyzed, path)?;
    let before = text.get(..cursor as usize)?;
    let line = before.rsplit('\n').next()?;
    // Read rather than parsed, because the statement this is in does not
    // parse: a `.` with no name after it is not an expression, so the syntax
    // that would hold the annotation was never built.
    let annotated = line.rsplit_once(':')?.1;
    let written = annotated.trim_start();
    let name: String = written
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    let Some(Sym::Ty(con)) = scope.name(&name) else {
        return None;
    };
    let has_variants = !analyzed
        .analysis
        .checked
        .tables
        .tycon(*con)
        .variants()
        .is_empty();
    has_variants.then_some(*con)
}

/// The enum the checker expects here, where it checked this far.
fn checked_enum(analyzed: &Analyzed, path: &Path, cursor: u32) -> Option<TyConId> {
    let file = analyzed
        .session
        .map
        .find(&analyzed.session.workspace.rel_of(path))?;
    let tables = &analyzed.analysis.checked.tables;
    let mut offered: Vec<(Span, Ty)> = Vec::new();
    for body in analyzed
        .analysis
        .checked
        .bodies_as_written()
        .map(|(_, body)| body)
    {
        if body.expr.span.file != file || !covers(body.expr.span, cursor) {
            continue;
        }
        typed::walk(&body.expr, &mut |e| {
            // A `match` arm is a pattern rather than an expression, so the
            // whole `match` is the narrowest node covering one — and its own
            // type is the type of the arms' results, not of what is matched.
            if let typed::ExprKind::Match { scrutinee, .. } = &e.kind {
                if scrutinee.span.end <= cursor {
                    offered.push((e.span, scrutinee.ty));
                    return;
                }
            }
            offered.push((e.span, e.ty));
        });
    }
    // The narrowest enum-typed node holding the cursor; the first of equally
    // narrow ones wins.
    offered
        .into_iter()
        .filter(|(span, _)| covers(*span, cursor))
        .filter_map(|(span, ty)| Some((span.end.saturating_sub(span.start), ty.head()?)))
        .filter(|(_, con)| !tables.tycon(*con).variants().is_empty())
        .min_by_key(|(width, _)| *width)
        .map(|(_, con)| con)
}

fn covers(span: Span, offset: u32) -> bool {
    span.start <= offset && offset <= span.end
}

// ---------------------------------------------------------------------------
// Struct literals
// ---------------------------------------------------------------------------

/// Where inside a `Item { … }` the cursor is.
///
/// Read off the tree the parser built rather than off the characters around
/// the cursor, because the characters do not distinguish the two positions
/// this exists to tell apart: the `:` in `Item { stock: x }` introduces a
/// value and the one in `let stock: Item` introduces a type, and `{` after a
/// name is a literal in an expression and a block after a `fn`. The parser
/// already decided, and its list recovery means a literal missing its `}` or
/// its separators is still a literal with fields in it — which is the state a
/// buffer is in for every keystroke but the last.
struct Literal {
    /// The type being built.
    con: TyConId,
    /// The variant of it, for the record form `Stock.OnHand { count: 1 }`. A
    /// variant has a field list of its own, and it is a different one.
    variant: Option<VariantId>,
    /// The field names already written, less the one the cursor is on — a
    /// half-typed `pri` is not a field this literal has given.
    given: Vec<String>,
    /// Whether the cursor is where a field name goes: inside the braces, and
    /// in neither the head, the `..spread`, nor any field's value.
    naming: bool,
    /// The field whose value is the bare `.variant` the cursor is inside.
    variant_of: Option<String>,
}

/// The innermost struct literal the cursor is inside, and where in it.
///
/// Innermost by span width, so `Outer { inner: Inner { … } }` answers about
/// `Inner` — the same rule [`checked_enum`] picks an expected type by.
fn literal_at(analyzed: &Analyzed, path: &Path, text: &str, cursor: u32) -> Option<Literal> {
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
    let tree = &module.ast.tree;
    let mut best = None;
    for index in 0..tree.nodes().len() {
        let ExprView::StructLit {
            span,
            head,
            spread,
            fields,
        } = tree.expr(ExprId(index as u32))
        else {
            continue;
        };
        // The module's own tree holds only spans in its own file.
        if !covers(span, cursor) {
            continue;
        }
        let width = span.end.saturating_sub(span.start);
        if best.is_none_or(|(w, _, _, _)| width < w) {
            best = Some((width, head, spread, fields));
        }
    }
    let (_, head, spread, fields) = best?;
    // The anonymous `{ … }` has no head to read a type off, and the only
    // thing that says what it builds is the type it is being checked
    // against — which, in a literal being typed into, is the type of an
    // expression the checker has already replaced with an error. That is the
    // same reason `head_type` does not answer for a bare `.OnHand { … }`, and
    // an anonymous literal is the case where it is the whole head rather than
    // half of it. The cursor falls through to ordinary code completion.
    let head = head?;
    let (con, variant) = head_type(analyzed, path, tree, head)?;

    // The head names the type, and the cursor on it is completing a type name
    // rather than a field. The `{` is what separates the two, and a cursor
    // that has not passed one is still in the head's half of the literal —
    // which matters because the head's span ends at its last character and the
    // space after it belongs to neither.
    let opened = text
        .get(tree.span(head).end as usize..cursor as usize)
        .is_some_and(|between| between.contains('{'));
    let mut naming = opened;
    if spread.is_some_and(|s| covers(tree.span(s), cursor)) {
        naming = false;
    }
    let mut given = Vec::new();
    let mut variant_of = None;
    for init in fields {
        let name = tree.span_of(init.name);
        let written = text
            .get(name.start as usize..name.end as usize)
            .unwrap_or("");
        if covers(name, cursor) {
            continue;
        }
        if let Some(value) = tree.opt(init.value) {
            if covers(tree.span(value), cursor) {
                naming = false;
                if let ExprView::DotVariant { .. } = tree.expr(value) {
                    variant_of = Some(written.to_string());
                }
            }
        }
        given.push(written.to_string());
    }
    Some(Literal {
        con,
        variant,
        given,
        naming,
        variant_of,
    })
}

/// The type a literal's head names, and the variant of it where the head names
/// one.
///
/// The module's scope rather than the checked tree, for the same reason
/// [`receiver_symbol`] looks a receiver up before it asks the typed tree: a
/// literal being typed into is a literal with a field that does not exist yet,
/// so the checker replaced it with an error and has nothing to say about what
/// was being built. The name it was built from is still written down.
///
/// A head written as a bare `.OnHand { … }` is the one shape this does not
/// answer: which enum that is is the *expected* type of the head, and asking
/// for it from inside the literal the head belongs to would be asking this
/// question again.
fn head_type(
    analyzed: &Analyzed,
    path: &Path,
    tree: &Tree,
    head: ExprId,
) -> Option<(TyConId, Option<VariantId>)> {
    match tree.expr(head) {
        ExprView::Ident { name, .. } => named_head(analyzed, path, name, None),
        // `List<I64> { … }` — the arguments say nothing about which fields the
        // type has, so the base is the whole of the question.
        ExprView::Generic { base, .. } => head_type(analyzed, path, tree, base),
        // Two shapes share this one: `catalog.Item { … }` through a namespace
        // import, and `Stock.OnHand { … }`, an enum's record variant.
        ExprView::Field { base, name, .. } => {
            let ExprView::Ident { name: outer, .. } = tree.expr(base) else {
                return None;
            };
            named_head(analyzed, path, outer, Some(name))
        }
        _ => None,
    }
}

/// The type a literal head spelled `outer` or `outer.inner` names: a type, a
/// type through a namespace import, or an enum's record variant.
fn named_head(
    analyzed: &Analyzed,
    path: &Path,
    outer: &str,
    inner: Option<&str>,
) -> Option<(TyConId, Option<VariantId>)> {
    let (_, scope) = module_scope(analyzed, path)?;
    let Some(name) = inner else {
        return match scope.name(outer) {
            Some(Sym::Ty(con)) => Some((*con, None)),
            _ => None,
        };
    };
    if let Some(id) = scope.namespaces.get(outer) {
        let exports = &analyzed.analysis.checked.scopes.get(*id).exports;
        return match exports.get(name) {
            Some(Sym::Ty(con)) => Some((*con, None)),
            _ => None,
        };
    }
    let Some(Sym::Ty(con)) = scope.name(outer) else {
        return None;
    };
    let index = analyzed
        .analysis
        .checked
        .tables
        .tycon(*con)
        .variant_index(name)?;
    Some((*con, Some(index)))
}

/// The fields a literal has not written yet.
///
/// Not the fields it *must* write: an `Option` field may be left out (SPEC
/// 5.6) and is still offered, because elidable is not the same as gone — a
/// literal that leaves `note` out is complete, and a reader who wants to say
/// `.Some(\"…\")` has to be able to reach the name. Nothing here distinguishes
/// the two, and the detail text is the field's declaration as
/// `symbols::describe` renders it — `export note: Option<Str>` — which says
/// what the field is and claims nothing about whether it is required.
///
/// A field the declaring module did not export is left out of a literal
/// written anywhere else, the same rule [`members_of`] reads by: offering one
/// is offering a `private-field`.
fn unwritten_fields(
    analyzed: &Analyzed,
    literal: &Literal,
    from: Option<ModuleId>,
) -> Vec<(String, Symbol)> {
    let tables = &analyzed.analysis.checked.tables;
    let (con, variant) = (literal.con, literal.variant);
    let declaring = tables.tycon(con).module;
    declared_fields(tables, con, variant)
        .iter()
        .enumerate()
        .filter(|(_, f)| f.exported || from == Some(declaring))
        .filter(|(_, f)| !literal.given.contains(&f.name))
        .map(|(index, f)| {
            (
                f.name.clone(),
                Symbol::Field {
                    con,
                    variant,
                    index,
                },
            )
        })
        .collect()
}

/// The field list a literal of this shape writes: a struct's own, or a record
/// variant's, which is a different list under the same type.
fn declared_fields(
    tables: &types::Tables,
    con: TyConId,
    variant: Option<VariantId>,
) -> &[types::FieldInfo] {
    match variant {
        Some(v) => tables.tycon(con).variant(v).fields.as_slice(),
        None => tables.tycon(con).fields().as_slice(),
    }
}

// ---------------------------------------------------------------------------
// What a type and a module offer
// ---------------------------------------------------------------------------

/// The fields and the methods a value of this type has.
///
/// A field the declaring module did not export is left out of a list read
/// anywhere else: offering it would be offering a `private-field`, which is a
/// diagnostic rather than a completion. Inside that module it is an ordinary
/// field, and leaving it out there would be hiding what the file is about.
fn members_of(analyzed: &Analyzed, con: TyConId, from: Option<ModuleId>) -> Vec<(String, Symbol)> {
    let tables = &analyzed.analysis.checked.tables;
    let declaring = tables.tycon(con).module;
    let mut out: Vec<(String, Symbol)> = tables
        .tycon(con)
        .fields()
        .iter()
        .enumerate()
        .filter(|(_, f)| f.exported || from == Some(declaring))
        .map(|(index, f)| {
            (
                f.name.clone(),
                Symbol::Field {
                    con,
                    variant: None,
                    index,
                },
            )
        })
        .collect();
    // An effect's methods are not offered, because they are not callable here:
    // an effect is performed by handing the context to a function
    // (SPEC 10.2), so `host.stdout.` has nothing on it and completing
    // `println` there would be offering a line that does not compile. The two
    // layers that may still write the method form are the standard library and
    // the body of an `impl` supplying the effect, and neither is a file this
    // server edits.
    let effectful = |trait_id: types::TraitId| tables.trait_(trait_id).is_effect;
    let methods: Vec<(String, types::FnId)> = tables
        .methods_of(con)
        .map(|(name, id)| (name.to_string(), id))
        .collect();
    for (name, id) in methods {
        if tables
            .fn_info(id)
            .impl_of
            .is_some_and(|(t, _)| effectful(t))
        {
            continue;
        }
        out.push((name, Symbol::Function(id)));
    }
    // What the traits add. A trait method is called through the receiver like
    // an inherent one, and leaving them out hides every operator.
    for trait_id in tables.traits_of_con(con) {
        if effectful(*trait_id) {
            continue;
        }
        for (method, m) in tables.trait_(*trait_id).methods.entries() {
            out.push((
                m.name.clone(),
                Symbol::TraitMethod {
                    trait_id: *trait_id,
                    method,
                },
            ));
        }
    }
    out
}

/// The namespace aliases the file imported. Kept out of `names` by the
/// resolver, because nothing may be written under one unqualified — but the
/// alias itself is a name a reader types, and `list.` is what follows it.
fn namespaces(scope: &ModuleScope) -> impl Iterator<Item = (String, Symbol)> + '_ {
    scope
        .namespaces
        .iter()
        .map(|(name, id)| (name.clone(), Symbol::Module(*id)))
}

/// The primitives, by every name the language spells them with.
///
/// They are in no module's scope — the checker maps the name straight onto a
/// `Prim` — so a list built from `ModuleScope` alone leaves out `I64`, `Str`
/// and `Bool`, which are the commonest annotations there are.
fn primitives(analyzed: &Analyzed) -> impl Iterator<Item = (String, Symbol)> + '_ {
    let tables = &analyzed.analysis.checked.tables;
    types::Prim::all()
        .iter()
        .map(|p| p.name())
        .chain(["Int", "Float", "Uint", "Byte"])
        .filter_map(|name| Some((name.to_string(), Symbol::Type(builtin(tables, name)?))))
}

/// The type constructor a primitive's name stands for. The same table
/// `Checker::builtin_type` reads, so the two agree about what `Int` is.
fn builtin(tables: &types::Tables, name: &str) -> Option<TyConId> {
    let prim = match name {
        "Int" => types::Prim::I64,
        "Float" => types::Prim::F64,
        "Uint" => types::Prim::U64,
        "Byte" => types::Prim::U8,
        other => *types::Prim::all().iter().find(|p| p.name() == other)?,
    };
    Some(tables.prim_id(prim))
}

/// An enum's variants, for `Color.` and for a bare `.`.
fn variants(analyzed: &Analyzed, con: TyConId) -> Vec<(String, Symbol)> {
    analyzed
        .analysis
        .checked
        .tables
        .tycon(con)
        .variants()
        .entries()
        .map(|(index, v)| (v.name.clone(), Symbol::Variant { con, index }))
        .collect()
}

/// What a namespace import publishes.
fn module_members(analyzed: &Analyzed, module: ModuleId) -> Vec<(String, Symbol)> {
    let scope = analyzed.analysis.checked.scopes.get(module);
    scope
        .exports
        .iter()
        .filter_map(|(name, sym)| Some((name.clone(), symbols::symbol_of(sym)?)))
        .collect()
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

/// The candidates that match what has been typed, as protocol items.
///
/// Sorted by label so the array does not depend on a hash order, and
/// deduplicated: a name is one row however many tables it was found in.
///
/// `module` is the module whose scope holds these names, where one does. It is
/// what makes `completionItem/resolve` able to find the declaration again —
/// nothing here puts a table id on the wire, because an id means something
/// only inside the analysis that minted it and the next request may have a
/// newer one.
fn rendered(
    analyzed: &Analyzed,
    mut candidates: Vec<(String, Symbol)>,
    prefix: &str,
    text: &str,
    replacing: (u32, u32),
    uri: &str,
    module: Option<&str>,
) -> Vec<Value> {
    candidates.retain(|(name, _)| name.starts_with(prefix));
    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    candidates.dedup_by(|a, b| a.0 == b.0);
    candidates
        .iter()
        .map(|(name, symbol)| {
            let (detail, _) = symbols::describe(analyzed, symbol);
            let mut data = vec![("uri", Value::str(uri))];
            if let Some(module) = module {
                data.push(("module", Value::str(module)));
                data.push(("name", Value::str(name)));
            }
            item(
                name,
                completion_kind(analyzed, symbol),
                &detail,
                nearness(symbol),
                text,
                replacing,
                Value::object(data),
            )
        })
        .collect()
}

/// The keywords, offered wherever a name could go.
///
/// Last in the sort: a keyword is four letters a reader types faster than they
/// read a row, and the reason to offer them at all is the reader who does not
/// yet know which words the language has. Not offered for an empty prefix,
/// where they would be twenty-five rows in front of everything.
///
/// Only a keyword the grammar accepts at the cursor: `const` is a declaration
/// and is not offered inside a function body.
fn keywords(prefix: &str, text: &str, replacing: (u32, u32)) -> Vec<Value> {
    if prefix.is_empty() {
        return Vec::new();
    }
    Keyword::ALL
        .iter()
        .map(|k| k.text())
        .filter(|k| k.starts_with(prefix))
        .filter(|k| accepted_at(text, replacing, k))
        // 14 keyword.
        .map(|k| item(k, 14, "", '6', text, replacing, Value::Null))
        .collect()
}

/// Whether the parser accepts `keyword` written over `replacing`: no parse
/// error starts on the keyword itself. What follows it is still unwritten, so
/// an error after it says nothing about the keyword.
fn accepted_at(text: &str, replacing: (u32, u32), keyword: &str) -> bool {
    let head = text.get(..replacing.0 as usize).unwrap_or("");
    let tail = text.get(replacing.1 as usize..).unwrap_or("");
    let written = format!("{head}{keyword}{tail}");
    let start = replacing.0;
    let end = start.saturating_add(keyword.len() as u32);
    crate::parsing::parser::parse(&written, crate::diagnostics::FileId(0))
        .errors
        .iter()
        .all(|e| !(start <= e.span.start && e.span.start < end))
}

/// Every word the buffer holds, for a file the analysis could not load.
///
/// The answer of last resort, and it says so: no kind, no signature, nothing
/// but the words already written. A file mid-rename, or one no `BUILD.buri`
/// lists yet, is still a file somebody is typing in, and the names in front of
/// them beat an empty list.
fn lexical(text: &str, prefix: &str, replacing: (u32, u32), uri: &str) -> Vec<Value> {
    if prefix.is_empty() {
        return Vec::new();
    }
    let mut words: Vec<&str> = text
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| w.starts_with(prefix) && *w != prefix)
        .collect();
    words.sort_unstable();
    words.dedup();
    let mut items: Vec<Value> = words
        .iter()
        // 1 text: a word written here, and nothing more claimed about it.
        .map(|w| {
            item(
                w,
                1,
                "",
                '7',
                text,
                replacing,
                Value::object(vec![("uri", Value::str(uri))]),
            )
        })
        .collect();
    items.extend(keywords(prefix, text, replacing));
    items
}

// ---------------------------------------------------------------------------
// Imports
// ---------------------------------------------------------------------------

/// Every module the file could legally import, each in the one form an import
/// of it is written in.
///
/// Three sources, and the difference between them is the import rule rather
/// than a convenience:
///
/// * the standard library, as the module paths its table holds — `core/list`,
///   never `core/list/lib.buri`, because a surface is named as a module;
/// * every package the target declares a dependency on, offered as its
///   **label** and nothing else — that label is the package's surface, and a
///   dependency's inner modules are an `internal-import`, so offering one
///   would be offering an error;
/// * this package: its own surfaces as modules — `//lib/money`,
///   `//lib/money/testing`, which is what a suite writes for the library it is
///   the suite for — and every other file it owns as a file, from the same
///   walk `buri gen` derives `sources` from.
///
/// So the rule is visible in the list itself: a `.buri` on the end means a
/// file inside this package, and no extension means a surface, wherever it
/// lives.
///
/// A path the target does not depend on is left out: offering it would be
/// offering a `missing-dependency`.
///
/// `detail` says which of the three a path came from, because that is the thing
/// a reader cannot see in the path itself.
fn module_paths(
    analyzed: &Analyzed,
    path: &Path,
    text: &str,
    prefix: &str,
    replacing: (u32, u32),
) -> Value {
    let ws = &analyzed.session.workspace;
    let mut out: Vec<(String, Origin)> = standard_library::MODULES
        .iter()
        .filter(|m| !m.internal)
        .map(|m| (m.path.to_string(), Origin::StandardLibrary))
        .collect();
    if let Some(package) = ws.owning_package(path) {
        for t in ws.targets().into_iter().filter(|t| t.package == package) {
            for d in ws.declared_deps(t) {
                // The label *is* the import path. That is the whole of the
                // cross-package rule, and it is why this loop has no spelling
                // to work out: `//lib/ledger` and `//lib/ledger/testing` are
                // both a declared dependency and a module path, and they are
                // the same string in both namespaces.
                out.push((
                    d.value.trim_end_matches('/').to_string(),
                    Origin::Dependency,
                ));
            }
        }
        let own = ws.package(package);
        let mut sources = Vec::new();
        let mut schemas = Vec::new();
        let own_rel = ws.rel_of(path);
        let package_prefix = if own.path.is_empty() {
            String::new()
        } else {
            format!("{}/", own.path)
        };
        crate::build::regenerate::collect(&own.dir, &package_prefix, &mut sources, &mut schemas);
        // This package's own surfaces, as modules. `lib.buri` and
        // `testing/lib.buri` are dropped from the file list below and offered
        // here instead, because a surface is named as a module from inside the
        // package as well as from outside it — which is exactly what a test
        // source reaching its own library writes.
        //
        // A package at the repository root is the exception, and it is the
        // same exception it always was: its label is `//`, which is not a path
        // anybody would type, so its surface stays on the file list as
        // `//lib.buri`.
        let surfaces: &[(&str, String)] = &match own.path.is_empty() {
            true => Vec::new(),
            false => vec![
                ("lib.buri", format!("//{}", own.path)),
                ("testing/lib.buri", format!("//{}/testing", own.path)),
            ],
        };
        for (file, module) in surfaces {
            if own.dir.join(file).is_file() && ws.rel_of(&own.dir.join(file)) != own_rel {
                out.push((module.clone(), Origin::ThisPackage));
            }
        }
        // `collect` leaves out `REPO.buri`: a repository's declaration is not a module.
        for rel in sources.into_iter().chain(schemas) {
            // A test source is a module nobody may name (`test-source-import`),
            // a file may not import itself, and an unlisted stray file is not
            // part of any rule yet.
            let inside = rel.strip_prefix(&package_prefix).unwrap_or(&rel);
            if inside.starts_with("test/")
                || rel == own_rel
                || ws.rule_of_file(package, inside).is_none()
            {
                continue;
            }
            // A surface was offered above, in the form an import of it takes.
            if !own.path.is_empty() && matches!(inside, "lib.buri" | "testing/lib.buri") {
                continue;
            }
            out.push((format!("//{rel}"), Origin::ThisPackage));
        }
    }
    // Sorted by path so the array does not depend on which target was met
    // first; the nearer origin wins where two agree on a path.
    out.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.rank().cmp(&b.1.rank())));
    out.dedup_by(|a, b| a.0 == b.0);
    let uri = convert::uri_of(path);
    Value::Array(
        out.iter()
            .filter(|(m, _)| m.starts_with(prefix))
            .map(|(m, origin)| {
                item(
                    m,
                    // 9 module.
                    9,
                    origin.detail(),
                    origin.rank(),
                    text,
                    replacing,
                    Value::object(vec![("uri", Value::str(&uri)), ("module", Value::str(m))]),
                )
            })
            .collect(),
    )
}

/// Where a module an import could name comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    ThisPackage,
    Dependency,
    StandardLibrary,
}

impl Origin {
    /// What an editor shows in the row, and — as the leading character of
    /// `sortText` — the order the rows come in. Nearest first: the package you
    /// are in, then what it already depends on, then the standard library.
    fn detail(self) -> &'static str {
        match self {
            Origin::ThisPackage => "this package",
            Origin::Dependency => "dependency",
            Origin::StandardLibrary => "standard library",
        }
    }

    fn rank(self) -> char {
        match self {
            Origin::ThisPackage => '0',
            Origin::Dependency => '1',
            Origin::StandardLibrary => '2',
        }
    }
}

/// What a module exports, for the `{ … }` half.
///
/// `detail` is the signature the formatter would print, which is what makes an
/// import clause readable without opening the module. The `///` prose is not
/// here: see [`resolve_completion`].
fn exported_names(
    analyzed: &Analyzed,
    file: &Path,
    module_path: &str,
    prefix: &str,
    text: &str,
    replacing: (u32, u32),
) -> Value {
    let Some(&id) = analyzed.analysis.loaded.by_path.get(module_path) else {
        return Value::Array(Vec::new());
    };
    let scope = analyzed.analysis.checked.scopes.get(id);
    let mut names: Vec<&String> = scope
        .exports
        .keys()
        .filter(|n| n.starts_with(prefix))
        .collect();
    names.sort();
    let uri = convert::uri_of(file);
    Value::Array(
        names
            .iter()
            .map(|n| {
                let sym = scope.exports.get(n.as_str());
                let symbol = sym.and_then(symbols::symbol_of);
                let (kind, rank, detail) = match (&symbol, sym) {
                    (Some(s), _) => (
                        completion_kind(analyzed, s),
                        imported(s),
                        symbols::describe(analyzed, s).0,
                    ),
                    // A method a module put on its surface so that a library's
                    // `lib.buri` can re-export it. It has no entry of its own
                    // to describe — the receiver it hangs off is the whole of
                    // what the name says. 2 is method.
                    (None, Some(Sym::Method(receiver))) => {
                        (2, '1', format!("method on {receiver}"))
                    }
                    // A transparent alias has no table entry to describe, and
                    // it sorts with the types it stands in for. 22 is struct.
                    (None, Some(Sym::Alias(..))) => (22, '0', "type alias".to_string()),
                    // 6 variable — the protocol has no "exported name".
                    _ => (6, '3', String::new()),
                };
                item(
                    n,
                    kind,
                    &detail,
                    rank,
                    text,
                    replacing,
                    Value::object(vec![
                        ("uri", Value::str(&uri)),
                        ("module", Value::str(module_path)),
                        ("name", Value::str(n.as_str())),
                    ]),
                )
            })
            .collect(),
    )
}

/// The protocol's `CompletionItemKind` for a declaration, so that an editor's
/// icons say what a name is rather than that it is a name.
pub(super) fn completion_kind(analyzed: &Analyzed, symbol: &Symbol) -> i64 {
    match symbol {
        // 13 enum, 22 struct — the two shapes a type declaration has.
        Symbol::Type(id) => {
            if analyzed
                .analysis
                .checked
                .tables
                .tycon(*id)
                .variants()
                .is_empty()
            {
                22
            } else {
                13
            }
        }
        // 8 interface: the protocol has no trait and no effect, and every
        // server for a language with traits reports this one.
        Symbol::Trait(_) | Symbol::Context(_) => 8,
        // 3 function, 2 method — a function with a `self` is reached through a
        // receiver, and the icon should say so.
        Symbol::Function(id) => {
            if symbols::is_method(&analyzed.analysis.checked.tables, *id) {
                2
            } else {
                3
            }
        }
        Symbol::TraitMethod { .. } => 2,
        // 21 constant, 20 enum member, 5 field, 9 module, 6 variable.
        Symbol::Const(_) => 21,
        Symbol::Variant { .. } => 20,
        Symbol::Field { .. } => 5,
        Symbol::Module(_) => 9,
        Symbol::Local { .. } => 6,
        // 25 type parameter.
        Symbol::Generic { .. } => 25,
    }
}

/// The leading character of `sortText` inside an import clause: types before
/// the functions over them, then the constants, then everything else.
/// Alphabetical order puts every capitalized name above every lowercase one,
/// which is a fact about ASCII rather than about what a reader is looking for.
fn imported(symbol: &Symbol) -> char {
    match symbol {
        Symbol::Type(_) | Symbol::Trait(_) | Symbol::Context(_) | Symbol::Variant { .. } => '0',
        Symbol::Function(_) | Symbol::TraitMethod { .. } => '1',
        Symbol::Const(_) => '2',
        Symbol::Field { .. }
        | Symbol::Module(_)
        | Symbol::Local { .. }
        | Symbol::Generic { .. } => '3',
    }
}

/// The same, in code: nearest first. What is bound in this function beats what
/// the module declares, which beats a type — because the nearer a name was
/// written, the likelier it is the one being typed.
fn nearness(symbol: &Symbol) -> char {
    match symbol {
        Symbol::Local { .. } => '0',
        Symbol::Field { .. } | Symbol::Variant { .. } => '1',
        Symbol::Function(_) | Symbol::TraitMethod { .. } => '2',
        // A generic parameter is written in the signature the cursor is in, so
        // it is as near as a type gets.
        Symbol::Type(_) | Symbol::Trait(_) | Symbol::Context(_) | Symbol::Generic { .. } => '3',
        Symbol::Const(_) => '4',
        Symbol::Module(_) => '5',
    }
}

/// One item, with the range it replaces.
///
/// Every item carries its own `textEdit`, because the client's idea of what a
/// word is is not this language's: a module path holds a `/`, and a client
/// guessing the range from its own word rule replaces the last segment of one
/// and leaves the rest.
pub(super) fn item(
    label: &str,
    kind: i64,
    detail: &str,
    rank: char,
    text: &str,
    replacing: (u32, u32),
    data: Value,
) -> Value {
    let (from, to) = replacing;
    let mut fields = vec![
        ("label", Value::str(label)),
        ("kind", Value::number(kind)),
        ("sortText", Value::str(format!("{rank}{label}"))),
        (
            "textEdit",
            Value::object(vec![
                (
                    "range",
                    Value::object(vec![
                        ("start", convert::position_of(text, from).to_json()),
                        ("end", convert::position_of(text, to).to_json()),
                    ]),
                ),
                ("newText", Value::str(label)),
            ]),
        ),
    ];
    // A name the tables could not describe has no detail, and an empty string
    // is a row with a blank column in it rather than a row with one column.
    if !detail.is_empty() {
        fields.push(("detail", Value::str(detail)));
    }
    if !matches!(data, Value::Null) {
        fields.push(("data", data));
    }
    Value::object(fields)
}

/// `completionItem/resolve`: the `///` prose for the one item a reader is on.
///
/// The list already carries the signature, so what is left is the documentation
/// — and that is the half worth withholding, because attaching it to every item
/// would put every doc comment in a module on the wire to show one of them.
pub fn resolve_completion(analyzed: &Analyzed, item: &Value) -> Value {
    let mut resolved = item.clone();
    let docs = (|| {
        let module_path = item.at("data.module")?.as_str()?;
        let &id = analyzed.analysis.loaded.by_path.get(module_path)?;
        let symbol = match item.at("data.name").and_then(|n| n.as_str()) {
            // A name inside the braces is the export it stands for; a name in
            // code is whatever that module can say unqualified, which is a
            // wider list and includes what it imported.
            Some(name) => {
                let scope = analyzed.analysis.checked.scopes.get(id);
                let sym = scope.exports.get(name).or_else(|| scope.name(name))?;
                symbols::symbol_of(sym)?
            }
            // No name is the path itself, and what a path names is a module.
            None => Symbol::Module(id),
        };
        let (_, docs) = symbols::describe(analyzed, &symbol);
        (!docs.is_empty()).then(|| docs.join("\n"))
    })();
    let (Some(docs), Value::Object(fields)) = (docs, &mut resolved) else {
        return resolved;
    };
    fields.insert(
        "documentation".to_string(),
        Value::object(vec![
            ("kind", Value::str("markdown")),
            ("value", Value::str(docs)),
        ]),
    );
    resolved
}
